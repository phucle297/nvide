//! The core's side of the terminal host process (ADR-0027).

use crate::host::Host;
use nvide_ipc::{
    schema::{EditorView, KeyRequest, ViewRequest, ViewSize},
    Client, LocalStream, ProtocolError,
};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

/// A host that takes longer than this is lost, because the editor waits for it.
const PATIENCE: Duration = Duration::from_secs(1);
/// Keys typed before the host is ready.
const MAX_WAITING_KEYS: usize = 1_024;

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
                let host = Host::start("nvide-term", "NVIDE_TERM_BIN", None)
                    .map_err(|error| error.to_string());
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
