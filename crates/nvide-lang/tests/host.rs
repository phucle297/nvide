//! Runs the host against a fake server in a real process.

mod fake_server;

use nvide_ipc::schema::{Diagnostic, LanguageEvent, ServerState, Severity, TextEdit};
use nvide_lang::{Host, Program};
use std::{
    env, io,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn main() -> TestResult {
    if env::args().any(|argument| argument == "--fake-server") {
        return Ok(fake_server::run()?);
    }
    a_server_follows_every_edit()?;
    a_restarted_server_knows_the_current_text()?;
    a_server_that_keeps_ending_stays_off()?;
    a_missing_server_is_named_once_and_a_hung_one_never_blocks()
}

fn host(arguments: &[&str]) -> io::Result<Host> {
    let program = Program {
        name: "fake",
        languages: &[("txt", "text")],
        path: Ok(env::current_exe()?),
        arguments: ["--fake-server"]
            .iter()
            .chain(arguments)
            .map(Into::into)
            .collect(),
    };
    Ok(Host::new(env::temp_dir(), vec![program]))
}

fn file(name: &str) -> PathBuf {
    env::temp_dir().join(name)
}

/// Polls until `count` events came.
fn events(host: &mut Host, count: usize) -> Result<Vec<LanguageEvent>, String> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while events.len() < count {
        if Instant::now() > deadline {
            return Err(format!("only {events:?}"));
        }
        events.extend(host.poll());
        thread::sleep(Duration::from_millis(2));
    }
    Ok(events)
}

/// The fake server answers every version with the text that it knows.
fn knows(name: &str, version: u64, text: &str, end: u64) -> LanguageEvent {
    LanguageEvent::Diagnostics {
        path: file(name).display().to_string(),
        version,
        list: vec![Diagnostic {
            start: 0,
            end,
            line: 0,
            column: 0,
            severity: Severity::Warning,
            message: text.to_owned(),
        }],
    }
}

fn server(state: ServerState) -> LanguageEvent {
    LanguageEvent::Server {
        name: "fake".to_owned(),
        state,
        reason: String::new(),
    }
}

fn is(event: &LanguageEvent, expected: ServerState) -> bool {
    matches!(event, LanguageEvent::Server { state, .. } if *state == expected)
}

fn insert(at: u64, text: &str) -> TextEdit {
    TextEdit {
        start: at,
        end: at,
        text: text.to_owned(),
    }
}

fn a_server_follows_every_edit() -> TestResult {
    let mut host = host(&[])?;
    assert!(!host.open(9, &file("a.unknown"), 1, ""));
    assert!(!host.open(9, &file("a.txt"), 1, "lone\rreturn"));
    assert!(
        host.poll().is_empty(),
        "no server starts without a document"
    );

    assert!(host.open(1, &file("é a.txt"), 1, "😀b\nc"));
    // The edit comes before the server is ready, so the server only sees its result.
    assert!(host.change(1, 2, &[insert(1, "x")]));
    let ready = events(&mut host, 2)?;
    assert_eq!(
        ready,
        [
            server(ServerState::Ready),
            knows("é a.txt", 2, "😀xb\nc", 1)
        ]
    );

    assert!(host.change(1, 3, &[insert(1, "é\n"), insert(5, "😀")]));
    let now = knows("é a.txt", 3, "😀é\nxb😀\nc", 1);
    assert_eq!(events(&mut host, 1)?, [now]);
    assert!(!host.change(1, 4, &[insert(99, "x")]));
    assert!(!host.change(2, 1, &[]));

    // A body that is not JSON is skipped.
    assert!(host.open(2, &file("b.txt"), 1, "garbage"));
    assert_eq!(events(&mut host, 1)?, [knows("b.txt", 1, "garbage", 2)]);
    host.close(2);
    assert!(!host.change(2, 2, &[]));
    Ok(())
}

fn a_restarted_server_knows_the_current_text() -> TestResult {
    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 1, "ab");
    host.open(2, &file("b.txt"), 1, "cd");
    assert_eq!(events(&mut host, 3)?.len(), 3);
    host.change(1, 2, &[insert(0, "crash")]);
    let ended = events(&mut host, 1)?;
    assert!(is(&ended[0], ServerState::Restarting), "{ended:?}");
    // The user goes on while the server is away.
    host.change(
        1,
        3,
        &[TextEdit {
            start: 0,
            end: 5,
            text: "x".to_owned(),
        }],
    );
    assert_eq!(
        events(&mut host, 3)?,
        [
            server(ServerState::Ready),
            knows("a.txt", 3, "xab", 2),
            knows("b.txt", 1, "cd", 2)
        ]
    );
    Ok(())
}

fn a_server_that_keeps_ending_stays_off() -> TestResult {
    let mut host = host(&["--never-start"])?;
    host.open(1, &file("a.txt"), 1, "ab");
    let events = events(&mut host, 5)?;
    let (last, restarts) = events.split_last().ok_or("no events")?;
    assert!(restarts
        .iter()
        .all(|event| is(event, ServerState::Restarting)));
    assert!(is(last, ServerState::Off), "{last:?}");
    host.open(2, &file("b.txt"), 1, "ab");
    thread::sleep(Duration::from_millis(50));
    assert!(host.poll().is_empty());
    Ok(())
}

fn a_missing_server_is_named_once_and_a_hung_one_never_blocks() -> TestResult {
    let program = Program {
        name: "missing",
        languages: &[("txt", "text")],
        path: Err("missing is not installed".to_owned()),
        arguments: Vec::new(),
    };
    let mut missing = Host::new(env::temp_dir(), vec![program]);
    missing.open(1, &file("a.txt"), 1, "");
    let off = LanguageEvent::Server {
        name: "missing".to_owned(),
        state: ServerState::Off,
        reason: "missing is not installed".to_owned(),
    };
    assert_eq!(missing.poll(), [off]);
    assert!(missing.poll().is_empty());

    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 1, "hang");
    assert_eq!(events(&mut host, 1)?, [server(ServerState::Ready)]);
    // The server reads nothing any more, until too much waits for it.
    let started = Instant::now();
    let large = "x".repeat(100);
    for version in 2..8_000 {
        host.change(1, version, &[insert(0, &large)]);
    }
    let ended = events(&mut host, 1)?;
    assert!(is(&ended[0], ServerState::Restarting), "{ended:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    Ok(())
}
