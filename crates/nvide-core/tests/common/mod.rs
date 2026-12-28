//! What the tests with a real core process share.
#![allow(dead_code)]

use nvide_ipc::schema;
use std::{
    error::Error,
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(1);

pub type UiClient = nvide_ipc::Client<nvide_ipc::LocalStream>;

pub const SIZE: schema::ViewSize = schema::ViewSize {
    rows: 30,
    columns: 80,
};

pub fn press(
    client: &mut UiClient,
    code: schema::KeyCode,
    text: &str,
    ctrl: bool,
) -> Result<schema::EditorView, nvide_ipc::ProtocolError> {
    client.key(&schema::KeyRequest {
        trace_id: 1,
        size: SIZE,
        code,
        text: text.to_owned(),
        ctrl,
    })
}

/// Asks for views as the UI does until one passes.
pub fn view_until(
    client: &mut UiClient,
    passes: impl Fn(&schema::EditorView) -> bool,
) -> Result<schema::EditorView, Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let view = client.view(&schema::ViewRequest {
            trace_id: 1,
            size: SIZE,
            close: false,
        })?;
        if passes(&view) {
            return Ok(view);
        }
        if Instant::now() > deadline {
            return Err(format!("the expected view did not come: {view:?}").into());
        }
        std::thread::sleep(Duration::from_millis(view.refresh_ms.max(10).into()));
    }
}

/// Uses `config` as the user's configuration home, so tests never read the real one.
pub fn core_command(endpoint: &str, config: &Path) -> Command {
    let state = config.join(format!("state-{}", std::process::id()));
    let id = NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed);
    core_command_with_state(endpoint, config, &state.join(id.to_string()))
}

pub fn core_command_with_state(endpoint: &str, config: &Path, state: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nvide-core"));
    command
        .arg("--endpoint")
        .arg(endpoint)
        .env("APPDATA", config)
        .env("XDG_CONFIG_HOME", config)
        // Nothing a test does may reach the sessions of the person who runs it.
        .env("LOCALAPPDATA", state)
        .env("XDG_STATE_HOME", state);
    command
}

pub fn test_endpoint(label: &str) -> Result<String, Box<dyn Error>> {
    let id = NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed);
    let name = format!("nvide-core-test-{}-{label}", std::process::id());
    if cfg!(windows) {
        Ok(name)
    } else {
        Ok(std::env::temp_dir()
            .join(format!("nvc-{}-{id}.sock", std::process::id()))
            .into_os_string()
            .into_string()
            .map_err(|_| "test IPC path is not UTF-8")?)
    }
}
