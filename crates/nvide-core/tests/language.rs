//! Runs a core, its language host, and a fake server as real processes.

mod common;
#[path = "../../nvide-lang/tests/fake_server/mod.rs"]
mod fake_server;

use common::*;
use nvide_ipc::schema;
use std::{error::Error, io::Write, path::Path, time::Duration};

const ASKING: &str = "asking the language server";

fn main() -> Result<(), Box<dyn Error>> {
    // The host finds a copy of this program under the name of a server.
    let name = std::env::current_exe()?;
    if name.file_stem().is_some_and(|name| name == "rust-analyzer") {
        return Ok(fake_server::run()?);
    }
    if let Some(starts) = std::env::var_os(ENDING_HOST) {
        return end_at_once(Path::new(&starts));
    }
    a_language_host_that_keeps_ending_stays_off()?;
    a_trusted_project_shows_problems_and_survives_losing_the_language_host()
}

/// Makes this program a language host that ends at its first request. Names the file that counts
/// the starts.
const ENDING_HOST: &str = "NVIDE_TEST_ENDING_HOST";

fn end_at_once(starts: &Path) -> Result<(), Box<dyn Error>> {
    let mut starts = std::fs::File::options()
        .create(true)
        .append(true)
        .open(starts)?;
    starts.write_all(b".")?;
    let mut arguments = std::env::args().skip_while(|name| name != "--endpoint");
    let endpoint = arguments.nth(1).ok_or("no endpoint")?;
    let stream = nvide_ipc::LocalStream::connect(&endpoint)?;
    nvide_ipc::serve(stream, schema::Role::Language, |_| std::process::exit(1))?;
    Ok(())
}

fn a_language_host_that_keeps_ending_stays_off() -> Result<(), Box<dyn Error>> {
    let root = std::env::temp_dir().join(format!("nvide-ending-host-{}", std::process::id()));
    let project = root.join("project");
    std::fs::create_dir_all(&project)?;
    std::fs::write(project.join("a.rs"), "one\n")?;
    let endpoint = test_endpoint("ending-host")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut child = core_command(&endpoint, &root.join("state"))
        .env("NVIDE_LANG_BIN", std::env::current_exe()?)
        .env(ENDING_HOST, root.join("starts"))
        .spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    client.open(&schema::OpenRequest {
        trace_id: 1,
        size: SIZE,
        path: project.display().to_string(),
    })?;
    press(&mut client, schema::KeyCode::Enter, "", false)?;
    press(&mut client, schema::KeyCode::Text, ":trust", false)?;
    press(&mut client, schema::KeyCode::Enter, "", false)?;
    press(&mut client, schema::KeyCode::Text, "ix", false)?;
    let off = "language servers are off";
    let view = view_until(&mut client, |view| view.message.contains(off))?;
    assert_eq!(view.panes[1].lines[0], "xone");
    assert_eq!(std::fs::read_to_string(root.join("starts"))?, ".....");
    // Nobody would answer a question now.
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    let view = press(&mut client, schema::KeyCode::Text, "gd", false)?;
    assert_eq!(view.message, "this file has no language server");
    child.kill()?;
    child.wait()?;
    std::fs::remove_dir_all(&root)?;
    Ok(())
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

    // Definition, references, and hover, which the fake server answers for columns from 2 on.
    let ask = |client: &mut UiClient, keys: &str| {
        press(client, schema::KeyCode::Text, &format!("gg0{keys}"), false)
    };
    let view = ask(&mut client, "gd")?;
    assert_eq!(view.message, ASKING);
    let none = "no definitions found";
    view_until(&mut client, |view| view.message == none)?;
    // The answer to column 1 never comes, and the next question does not wait for it.
    ask(&mut client, "lgd")?;
    ask(&mut client, "llK")?;
    let view = view_until(&mut client, |view| view.panes.len() == 3)?;
    assert_eq!(view.panes[2].lines, ["fn é", "second"]);
    assert_eq!(view.panes[1].cursors.len(), 1, "the text keeps the keys");
    // The next key hides it and does its own work.
    let view = ask(&mut client, "oxyz")?;
    assert_eq!(view.panes.len(), 2);
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    ask(&mut client, "llgd")?;
    let view = view_until(&mut client, |view| {
        view.line == 2 && view.message.is_empty()
    })?;
    assert_eq!(view.column, 3);
    ask(&mut client, "llgr")?;
    let view = view_until(&mut client, |view| view.panes.len() == 3)?;
    assert_eq!(view.panes[2].header, " references (2) ");
    assert_eq!(view.panes[2].lines, ["a.rs:1: 😀one", "a.rs:2: xyz"]);
    press(&mut client, schema::KeyCode::Text, "j", false)?;
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    assert_eq!((view.line, view.column), (2, 3));
    // A rename changes every file or none, saves nothing, and is one undo step.
    std::fs::write(project.join("b.rs"), "two\n")?;
    let command = |client: &mut UiClient, text: &str| {
        press(client, schema::KeyCode::Text, text, false)?;
        press(client, schema::KeyCode::Enter, "", false)
    };
    command(&mut client, ":rename missing")?;
    let view = view_until(&mut client, |view| view.message != ASKING)?;
    assert!(view.message.contains("c.rs"), "{}", view.message);
    assert_eq!(view.panes[1].lines, ["😀one", "xyz", ""]);
    command(&mut client, ":rename both")?;
    let view = view_until(&mut client, |view| view.message != ASKING)?;
    assert_eq!(view.message, "4 changes in 2 files; :wa saves them");
    assert_eq!(view.panes[1].lines, ["both😀one", "bothyz", ""]);
    assert_eq!(view.panes[1].header, " a.rs +  b.rs + ");
    assert_eq!(std::fs::read_to_string(project.join("b.rs"))?, "two\n");
    let view = press(&mut client, schema::KeyCode::Text, "u", false)?;
    assert_eq!(view.panes[1].lines, ["😀one", "xyz", ""]);
    let view = press(&mut client, schema::KeyCode::Text, "gt", false)?;
    assert_eq!(view.panes[1].lines, ["bothwo", ""]);
    let view = command(&mut client, ":q!")?;
    assert_eq!(view.panes[1].header, " a.rs + ");
    command(&mut client, ":format")?;
    let view = view_until(&mut client, |view| view.message == "formatted")?;
    assert_eq!(view.panes[1].lines[0], "true4 😀one");
    press(&mut client, schema::KeyCode::Text, "ugg0", false)?;
    press(&mut client, schema::KeyCode::Text, "j", false)?;
    // Suggestions follow the typing, and the whole insert session is one undo step.
    press(&mut client, schema::KeyCode::Text, "ox", false)?;
    press(&mut client, schema::KeyCode::Text, " ", true)?;
    let view = view_until(&mut client, |view| view.message != ASKING)?;
    let list = view.panes.last().ok_or("no list")?;
    assert_eq!(list.header, " suggestions (2) ");
    assert_eq!(list.lines, ["xylophone()", "xy_plain  fn"]);
    let view = press(&mut client, schema::KeyCode::Text, "y_", false)?;
    let list = view.panes.last().ok_or("no list")?;
    assert_eq!(list.lines, ["xy_plain  fn"]);
    press(&mut client, schema::KeyCode::Backspace, "", false)?;
    let view = view_until(&mut client, |view| {
        view.panes.last().is_some_and(|list| list.lines.len() == 2)
    })?;
    assert_eq!(view.panes[1].lines, ["😀one", "xyz", "xy", ""]);
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    let list = view.panes.last().ok_or("no panes")?;
    assert!(!list.header.contains("suggestions"), "{}", list.header);
    assert_eq!(view.panes[1].lines, ["use 😀one", "xyz", "xylophone", ""]);
    assert_eq!((view.line, view.column), (3, 10));
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    let view = press(&mut client, schema::KeyCode::Text, "u", false)?;
    assert_eq!(view.panes[1].lines, ["😀one", "xyz", ""]);

    // The list of problems follows the server while it is shown.
    let view = command(&mut client, ":problems")?;
    let view = if view.panes.len() == 3 {
        view
    } else {
        return Err(view.message.into());
    };
    assert!(
        view.panes[2].header.starts_with(" problems ("),
        "{:?}",
        view.panes[2]
    );
    assert!(view.panes[2].lines[0].starts_with("a.rs:1: warning: "));
    let view = press(&mut client, schema::KeyCode::Enter, "", false)?;
    assert_eq!((view.line, view.column), (1, 1));
    press(&mut client, schema::KeyCode::Text, "ix", false)?;
    view_until(&mut client, |view| {
        view.panes[2].lines[0].contains("warning: x😀one xyz")
    })?;
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    press(&mut client, schema::KeyCode::Text, "u", false)?;
    let view = command(&mut client, ":problems")?;
    assert_eq!(view.panes.len(), 2);
    press(&mut client, schema::KeyCode::Text, "gg0", false)?;
    press(&mut client, schema::KeyCode::Text, "j", false)?;
    press(&mut client, schema::KeyCode::Text, "ddgg0", false)?;
    let view = press(&mut client, schema::KeyCode::Text, ":grep", false)?;
    assert_eq!(view.mode, schema::Mode::Command);
    press(&mut client, schema::KeyCode::Escape, "", false)?;

    #[cfg(unix)]
    {
        use std::process::Command;
        let kill = || -> Result<(), Box<dyn Error>> {
            let found = Command::new("pgrep")
                .args(["-P", &child.id().to_string(), "nvide-lang"])
                .output()?;
            let host = String::from_utf8(found.stdout)?;
            assert!(Command::new("kill")
                .args(["-9", host.trim()])
                .status()?
                .success());
            Ok(())
        };
        kill()?;
        view_until(&mut client, |view| {
            view.message.contains("language servers start again")
        })?;
        press(&mut client, schema::KeyCode::Text, "x", false)?;
        view_until(&mut client, |view| view.message.contains("is ready"))?;
        press(&mut client, schema::KeyCode::Text, "h", false)?;
        view_until(&mut client, knows("one\n"))?;

        // The same while a question waits for its answer. The text of the last key stays.
        press(&mut client, schema::KeyCode::Text, "x", false)?;
        let view = ask(&mut client, "lgd")?;
        assert_eq!(view.message, ASKING);
        kill()?;
        let view = view_until(&mut client, |view| view.message != ASKING)?;
        let again = "language servers start again";
        assert!(view.message.contains(again), "{}", view.message);
        assert_eq!(view.panes[1].lines[0], "ne");
        press(&mut client, schema::KeyCode::Text, "u", false)?;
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
