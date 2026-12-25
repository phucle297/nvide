//! The core's side of the terminal host process (ADR-0027).

use nvide_ipc::{
    schema::{EditorView, KeyRequest, Role, ViewRequest, ViewSize},
    Client, LocalListener, LocalStream, ProtocolError,
};
use std::{
    env,
    error::Error,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

/// A host that takes longer than this is lost, because the editor waits for it.
const PATIENCE: Duration = Duration::from_secs(1);
/// Keys typed before the host is ready.
const MAX_WAITING_KEYS: usize = 1_024;

/// A running host. Dropping it ends the process and with it the shell.
struct Host {
    child: Child,
    client: Client<LocalStream>,
}

impl Drop for Host {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

enum State {
    Starting(Receiver<Result<Host, String>>),
    Running(Host),
    Ended(String),
}

pub enum Screen {
    Starting,
    /// One pane without a position or header.
    Shown(EditorView),
    /// Why there is no terminal any more.
    Ended(String),
}

pub struct Terminal {
    state: State,
    waiting: Vec<KeyRequest>,
    /// The answer to the last key, if it was not shown yet.
    latest: Option<EditorView>,
}

impl Terminal {
    /// Starts the host in the background, so a slow start never blocks editing.
    pub fn start() -> Self {
        let (sender, receiver) = mpsc::channel();
        let started = thread::Builder::new()
            .name("nvide-terminal-start".to_owned())
            .spawn(move || {
                let host = start_host().map_err(|error| error.to_string());
                // If the terminal was dropped meanwhile, dropping the host stops it.
                let _ = sender.send(host);
            });
        Self {
            state: match started {
                Ok(_) => State::Starting(receiver),
                Err(error) => State::Ended(format!("terminal did not start: {error}")),
            },
            waiting: Vec::new(),
            latest: None,
        }
    }

    pub fn key(&mut self, request: KeyRequest) {
        self.poll();
        if matches!(self.state, State::Running(_)) {
            self.exchange(|client, deadline| client.key_before(&request, deadline));
        } else if self.waiting.len() < MAX_WAITING_KEYS {
            self.waiting.push(request);
        }
    }

    pub fn screen(&mut self, trace_id: u64, size: ViewSize) -> Screen {
        self.poll();
        if self.latest.is_none() {
            let request = ViewRequest {
                trace_id,
                size,
                close: false,
            };
            self.exchange(|client, deadline| client.view_before(&request, deadline));
        }
        match (self.latest.take(), &self.state) {
            (Some(view), _) if view.exit => Screen::Ended(view.message),
            (Some(view), _) => Screen::Shown(view),
            (None, State::Ended(reason)) => Screen::Ended(reason.clone()),
            (None, _) => Screen::Starting,
        }
    }

    /// Notices that the host is ready and sends it the keys that waited.
    fn poll(&mut self) {
        let State::Starting(receiver) = &self.state else {
            return;
        };
        self.state = match receiver.try_recv() {
            Ok(Ok(host)) => State::Running(host),
            Ok(Err(error)) => State::Ended(format!("terminal did not start: {error}")),
            Err(TryRecvError::Disconnected) => State::Ended("terminal did not start".to_owned()),
            Err(TryRecvError::Empty) => return,
        };
        for request in std::mem::take(&mut self.waiting) {
            self.exchange(|client, deadline| client.key_before(&request, deadline));
        }
    }

    fn exchange(
        &mut self,
        ask: impl FnOnce(&mut Client<LocalStream>, Instant) -> Result<EditorView, ProtocolError>,
    ) {
        let State::Running(host) = &mut self.state else {
            return;
        };
        match ask(&mut host.client, Instant::now() + PATIENCE) {
            Ok(view) => self.latest = Some(view),
            Err(error) => {
                self.latest = None;
                self.state = State::Ended(format!("terminal lost: {error}"));
            }
        }
    }
}

fn start_host() -> Result<Host, Box<dyn Error>> {
    let program = match env::var_os("NVIDE_TERM_BIN") {
        Some(path) => PathBuf::from(path),
        None => nvide_ipc::sibling_executable("nvide-term")?,
    };
    let endpoint = nvide_ipc::local_endpoint()?;
    let listener = LocalListener::bind(&endpoint)?;
    let mut child = Command::new(program)
        .arg("--endpoint")
        .arg(&endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    let client = listener
        .accept()
        .map_err(ProtocolError::from)
        .and_then(|stream| Client::connect(stream, Role::Core));
    match client {
        Ok(client) => Ok(Host { child, client }),
        Err(error) => {
            stop(&mut child);
            Err(error.into())
        }
    }
}
