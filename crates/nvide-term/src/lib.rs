//! One shell in a PTY and the screen it draws (ADR-0027).

mod screen;

use nvide_ipc::schema::{EditorView, KeyRequest, Mode, ViewSize};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use screen::Screen;
use std::{
    io::{self, Read},
    sync::{
        mpsc::{self, SyncSender},
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

/// Input the program has not read yet. More is dropped, so a stuck program cannot use up memory.
const MAX_QUEUED_INPUTS: usize = 4_096;
/// How long a key waits for its echo, so that most echoes are in the same answer.
const ECHO_PATIENCE: Duration = Duration::from_millis(5);
/// How long after the program ends its last output may still arrive.
const DRAIN_PATIENCE: Duration = Duration::from_millis(200);
const BUSY_REFRESH_MS: u16 = 16;
const IDLE_REFRESH_MS: u16 = 100;
const BUSY_TIME: Duration = Duration::from_secs(1);

struct State {
    screen: Screen,
    /// Counts output, so a waiter can tell that something arrived.
    version: u64,
    changed: Instant,
    output_ended: bool,
    exited: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    arrived: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Terminal {
    shared: Arc<Shared>,
    master: Box<dyn MasterPty + Send>,
    input: SyncSender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    size: ViewSize,
}

impl Terminal {
    pub fn start(mut command: CommandBuilder, size: ViewSize) -> io::Result<Self> {
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let pair = portable_pty::native_pty_system()
            .openpty(pty_size(size))
            .map_err(other)?;
        let mut child = pair.slave.spawn_command(command).map_err(other)?;
        // Output ends when the last copy of the slave closes, so keep none here.
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader().map_err(other)?;
        let mut writer = pair.master.take_writer().map_err(other)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                screen: Screen::new(size),
                version: 0,
                changed: Instant::now(),
                output_ended: false,
                exited: None,
            }),
            arrived: Condvar::new(),
        });

        // Writing blocks while the program does not read, so it has its own thread.
        let (input, queue) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_INPUTS);
        spawn("nvide-term-input", move || {
            for bytes in queue {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })?;
        let (output, replies) = (Arc::clone(&shared), input.clone());
        spawn("nvide-term-output", move || {
            read_output(&mut *reader, &output, &replies);
        })?;
        let ended = Arc::clone(&shared);
        spawn("nvide-term-wait", move || {
            let result = child.wait();
            let state = ended.lock();
            // Windows never ends the output, and a background job can hold it open elsewhere.
            let waited = ended
                .arrived
                .wait_timeout_while(state, DRAIN_PATIENCE, |state| !state.output_ended);
            let mut state = waited.unwrap_or_else(PoisonError::into_inner).0;
            state.exited = Some(match result {
                Ok(status) if status.success() => "terminal exited".to_owned(),
                Ok(status) => format!("terminal exited: {status}"),
                Err(error) => format!("terminal lost: {error}"),
            });
        })?;
        Ok(Self {
            shared,
            master: pair.master,
            input,
            killer,
            size,
        })
    }

    pub fn key(&mut self, request: &KeyRequest) -> EditorView {
        self.resize(request.size);
        {
            let mut state = self.shared.lock();
            let before = state.version;
            let bytes = state.screen.key(request);
            if !bytes.is_empty() {
                let _ = self.input.try_send(bytes);
                let arrived = &self.shared.arrived;
                let echo = |state: &mut State| state.version == before;
                drop(arrived.wait_timeout_while(state, ECHO_PATIENCE, echo));
            }
        }
        self.view(request.trace_id, request.size)
    }

    pub fn view(&mut self, trace_id: u64, size: ViewSize) -> EditorView {
        self.resize(size);
        let mut state = self.shared.lock();
        let refresh_ms = if state.changed.elapsed() < BUSY_TIME {
            BUSY_REFRESH_MS
        } else {
            IDLE_REFRESH_MS
        };
        EditorView {
            trace_id,
            version: state.version,
            panes: vec![state.screen.draw()],
            mode: Mode::Terminal,
            title: state.screen.title(),
            dirty: false,
            message: state.exited.clone().unwrap_or_default(),
            command_line: String::new(),
            line: 0,
            column: 0,
            exit: state.exited.is_some(),
            refresh_ms,
        }
    }

    fn resize(&mut self, size: ViewSize) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.shared.lock().screen.resize(size);
        // The program keeps its old size if this fails, which only looks wrong.
        let _ = self.master.resize(pty_size(size));
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}

fn read_output(reader: &mut dyn Read, shared: &Shared, replies: &SyncSender<Vec<u8>>) {
    let mut buffer = [0; 16 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // Linux reports the end of a PTY as an I/O error.
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let mut state = shared.lock();
        let reply = state.screen.feed(&buffer[..read]);
        state.version += 1;
        state.changed = Instant::now();
        drop(state);
        shared.arrived.notify_all();
        if !reply.is_empty() {
            let _ = replies.try_send(reply);
        }
    }
    shared.lock().output_ended = true;
    shared.arrived.notify_all();
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(drop)
}

fn pty_size(size: ViewSize) -> PtySize {
    PtySize {
        rows: size.rows.max(1),
        cols: size.columns.max(2),
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
