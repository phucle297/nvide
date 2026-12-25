use nvide_ipc::schema::{EditorView, KeyCode, KeyRequest, Role, ViewRequest, ViewSize};
use std::{
    error::Error,
    process::Command,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(20);

struct Host {
    child: std::process::Child,
    client: nvide_ipc::Client<nvide_ipc::LocalStream>,
    size: ViewSize,
}

impl Host {
    fn start() -> Result<Self, Box<dyn Error>> {
        let endpoint = nvide_ipc::local_endpoint()?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let child = Command::new(env!("CARGO_BIN_EXE_nvide-term"))
            .arg("--endpoint")
            .arg(&endpoint)
            .env("SHELL", "/bin/sh")
            .spawn()?;
        Ok(Self {
            child,
            client: nvide_ipc::Client::connect(listener.accept()?, Role::Core)?,
            size: ViewSize {
                rows: 12,
                columns: 60,
            },
        })
    }

    fn enter(&mut self, text: &str) -> Result<(), Box<dyn Error>> {
        for (code, text) in [(KeyCode::Text, text), (KeyCode::Enter, "")] {
            self.client.key(&KeyRequest {
                trace_id: 5,
                size: self.size,
                code,
                text: text.to_owned(),
                ctrl: false,
            })?;
        }
        Ok(())
    }

    fn view_until(
        &mut self,
        passes: impl Fn(&EditorView) -> bool,
    ) -> Result<EditorView, Box<dyn Error>> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let view = self.client.view(&ViewRequest {
                trace_id: 6,
                size: self.size,
                close: false,
            })?;
            if passes(&view) {
                return Ok(view);
            }
            if Instant::now() > deadline {
                return Err(format!("the expected screen did not come: {view:?}").into());
            }
            std::thread::sleep(Duration::from_millis(view.refresh_ms.into()));
        }
    }
}

/// Finds output, not the typed command. A prompt can share its line.
fn has_output(view: &EditorView, text: &str) -> bool {
    let mut lines = view.panes[0].lines.iter();
    lines.any(|line| line.contains(text) && !["40+2", "printf"].iter().any(|c| line.contains(c)))
}

#[test]
fn a_shell_runs_resizes_and_ends() -> Result<(), Box<dyn Error>> {
    let mut host = Host::start()?;
    host.enter(if cfg!(windows) {
        "set /a 40+2"
    } else {
        "echo $((40+2))"
    })?;
    let view = host.view_until(|view| has_output(view, "42"))?;
    assert_eq!(view.panes[0].lines.len(), 12);
    assert!(!view.exit);

    host.size.rows = 8;
    let view = host.view_until(|_| true)?;
    assert_eq!(view.panes[0].lines.len(), 8);
    if cfg!(unix) {
        host.enter("stty size")?;
        host.view_until(|view| has_output(view, "8 60"))?;
        host.enter("printf '\\033[31mred\\033[0m\\n'")?;
        host.view_until(|view| has_output(view, "red") && !view.panes[0].colors.is_empty())?;
    }

    host.enter("exit")?;
    let view = host.view_until(|view| view.exit)?;
    assert!(
        view.message.starts_with("terminal exited"),
        "{}",
        view.message
    );
    Ok(())
}

#[test]
fn the_host_ends_with_its_core() -> Result<(), Box<dyn Error>> {
    let mut host = Host::start()?;
    host.view_until(|_| true)?;
    drop(host.client);
    let deadline = Instant::now() + PATIENCE;
    while host.child.try_wait()?.is_none() {
        assert!(Instant::now() < deadline, "the host outlived its core");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
