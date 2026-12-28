//! Runs a core, its language host, and a fake server as real processes.

mod common;
#[path = "../../nvide-lang/tests/fake_server/mod.rs"]
mod fake_server;

use common::*;
use nvide_ipc::schema;
use std::{error::Error, path::Path, time::Duration};

fn main() -> Result<(), Box<dyn Error>> {
    // The host finds a copy of this program under the name of a server.
    let name = std::env::current_exe()?;
    if name.file_stem().is_some_and(|name| name == "rust-analyzer") {
        return Ok(fake_server::run()?);
    }
    a_trusted_project_shows_problems_and_survives_losing_the_language_host()
}

fn a_trusted_project_shows_problems_and_survives_losing_the_language_host(
) -> Result<(), Box<dyn Error>> {
    // `cargo test --workspace` builds the host. A single-package run does not.
    let exe = std::env::consts::EXE_SUFFIX;
    let host =
        Path::new(env!("CARGO_BIN_EXE_nvide-core")).with_file_name(format!("nvide-lang{exe}"));
    assert!(host.is_file(), "run `cargo build -p nvide-lang` first");
    let root = std::env::temp_dir().join(format!("nvide-language-{}", std::process::id()));
    let (project, programs) = (root.join("project"), root.join("programs"));
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(&programs)?;
    std::fs::copy(
        std::env::current_exe()?,
        programs.join(format!("rust-analyzer{exe}")),
    )?;
    std::fs::write(project.join("a.rs"), "one\n")?;

    let endpoint = test_endpoint("language")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut paths = vec![programs];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut child = core_command(&endpoint, &root.join("state"))
        .env("PATH", std::env::join_paths(paths)?)
        .spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    client.open(&schema::OpenRequest {
        trace_id: 1,
        size: SIZE,
        path: project.display().to_string(),
    })?;
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    assert!(view.message.contains(":trust"), "{}", view.message);

    press(&mut client, schema::KeyCode::Text, ":trust", false)?;
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    assert!(
        view.message.contains("programs may run"),
        "{}",
        view.message
    );
    // The server reports the text it knows, so this also checks what it was sent.
    let problem = |view: &schema::EditorView| view.panes[1].colors.first().map(|c| c.span.end);
    view_until(&mut client, |view| problem(view) == Some(2))?;
    press(&mut client, schema::KeyCode::Text, "i😀", false)?;
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    let knows = |text: &'static str| move |view: &schema::EditorView| view.message == text;
    view_until(&mut client, knows("😀one\n"))?;

    // The server ends with this text and starts again until the text is gone.
    press(&mut client, schema::KeyCode::Text, "cccrash", false)?;
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    let again = |view: &schema::EditorView| view.message.contains("starts again");
    view_until(&mut client, again)?;
    press(&mut client, schema::KeyCode::Text, "u", false)?;
    view_until(&mut client, |view| view.message.contains("is ready"))?;
    press(&mut client, schema::KeyCode::Text, "h", false)?;
    view_until(&mut client, knows("😀one\n"))?;

    #[cfg(unix)]
    {
        use std::process::Command;
        let found = Command::new("pgrep")
            .args(["-P", &child.id().to_string(), "nvide-lang"])
            .output()?;
        let host = String::from_utf8(found.stdout)?;
        assert!(Command::new("kill")
            .args(["-9", host.trim()])
            .status()?
            .success());
        view_until(&mut client, |view| {
            view.message.contains("language servers start again")
        })?;
        press(&mut client, schema::KeyCode::Text, "x", false)?;
        view_until(&mut client, |view| view.message.contains("is ready"))?;
        press(&mut client, schema::KeyCode::Text, "h", false)?;
        view_until(&mut client, knows("one\n"))?;
    }

    press(&mut client, schema::KeyCode::Text, ":trust off", false)?;
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    assert_eq!(problem(&view), None);
    child.kill()?;
    child.wait()?;
    // Windows keeps a program until it ended, and the server ends after its host.
    for _ in 0..100 {
        if std::fs::remove_dir_all(&root).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the server did not end".into())
}
