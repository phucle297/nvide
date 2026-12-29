//! Runs the host against a fake server in a real process.

mod fake_server;

use nvide_ipc::schema::{
    Completion, Diagnostic, FileEdit, LanguageEvent, Place, Question, ServerState, Severity,
    TextEdit,
};
use nvide_lang::{Host, Program};
use serde_json::Value;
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
    questions_get_one_answer_or_a_reason()?;
    edits_fit_together_or_are_refused()?;
    suggestions_that_make_sense_are_kept()?;
    a_restarted_server_knows_the_current_text()?;
    a_server_that_ends_takes_back_only_its_own_problems()?;
    a_server_that_keeps_ending_stays_off()?;
    a_missing_server_is_named_once_and_a_hung_one_never_blocks()
}

fn fake(
    name: &'static str,
    languages: &'static [(&'static str, &'static str)],
    arguments: &[&str],
) -> io::Result<Program> {
    Ok(Program {
        name,
        languages,
        path: Ok(env::current_exe()?),
        arguments: ["--fake-server"]
            .iter()
            .chain(arguments)
            .map(Into::into)
            .collect(),
        options: Value::Null,
    })
}

fn host(arguments: &[&str]) -> io::Result<Host> {
    let program = fake("fake", &[("txt", "text")], arguments)?;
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

/// What the host says for a server that ended and had reported this file.
fn fine(name: &str) -> LanguageEvent {
    LanguageEvent::Diagnostics {
        path: file(name).display().to_string(),
        version: 0,
        list: Vec::new(),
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

fn questions_get_one_answer_or_a_reason() -> TestResult {
    let failed = |id, reason: &str| LanguageEvent::Failure {
        id,
        reason: reason.to_owned(),
    };
    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 1, "abc\n😀def\n");
    host.ask(1, 1, Question::Hover, 0, "");
    assert_eq!(events(&mut host, 1)?, [failed(1, "fake is not ready")]);
    events(&mut host, 2)?;

    host.ask(2, 7, Question::Hover, 0, "");
    host.ask(3, 1, Question::Hover, 99, "");
    let expected = [
        failed(2, "no language server takes this file"),
        failed(3, "the place is outside the text"),
    ];
    assert_eq!(events(&mut host, 2)?, expected);

    // The place is after an emoji, and the last one of the list is outside the file.
    let place = |line, column, text: &str| Place {
        path: file("a.txt").display().to_string(),
        line,
        column,
        text: text.to_owned(),
    };
    let places = |id, places| LanguageEvent::Places { id, places };
    host.ask(4, 1, Question::Definition, 2, "");
    let here = place(1, 1, "😀def");
    assert_eq!(events(&mut host, 1)?, [places(4, vec![here.clone()])]);
    host.ask(5, 1, Question::References, 2, "");
    let expected = places(5, vec![place(0, 0, "abc"), here]);
    assert_eq!(events(&mut host, 1)?, [expected]);
    host.ask(6, 1, Question::Definition, 0, "");
    assert_eq!(events(&mut host, 1)?, [places(6, Vec::new())]);
    host.ask(7, 1, Question::Hover, 0, "");
    assert_eq!(events(&mut host, 1)?, [failed(7, "no hover")]);

    // The server answers a canceled question with an error, which nobody sees.
    host.ask(8, 1, Question::Hover, 1, "");
    host.cancel(8);
    host.ask(9, 1, Question::Hover, 2, "");
    let text = "fn é\nsecond".to_owned();
    assert_eq!(events(&mut host, 1)?, [LanguageEvent::Text { id: 9, text }]);
    // Column 5 of a line tells how many questions the server knows to be canceled.
    host.ask(11, 1, Question::Hover, 8, "");
    let text = "1 canceled".to_owned();
    assert_eq!(
        events(&mut host, 1)?,
        [LanguageEvent::Text { id: 11, text }]
    );

    host.ask(10, 1, Question::Hover, 1, "");
    host.change(1, 2, &[insert(0, "crash")]);
    let events = events(&mut host, 3)?;
    assert_eq!(events[0], fine("a.txt"));
    assert!(is(&events[1], ServerState::Restarting), "{events:?}");
    assert_eq!(events[2], failed(10, "the language server ended"));
    Ok(())
}

fn edits_fit_together_or_are_refused() -> TestResult {
    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 5, "abc\n  def\n");
    events(&mut host, 2)?;
    let edit = |start, end, text: &str| TextEdit {
        start,
        end,
        text: text.to_owned(),
    };
    let edits = |id, edits| LanguageEvent::Edits {
        id,
        files: vec![FileEdit {
            path: file("a.txt").display().to_string(),
            version: 5,
            length: 10,
            edits,
        }],
    };
    // The last place first, and at one place the insertion after the replacement.
    host.ask(1, 1, Question::Rename, 0, "n");
    let expected = edits(1, vec![edit(4, 5, "n"), edit(0, 1, ""), edit(0, 0, "n")]);
    assert_eq!(events(&mut host, 1)?, [expected]);
    host.ask(2, 1, Question::Format, 0, "");
    assert_eq!(
        events(&mut host, 1)?,
        [edits(2, vec![edit(0, 0, "true2 ")])]
    );
    for (id, name) in (3..).zip(["overlap", "outside", "create"]) {
        host.ask(id, 1, Question::Rename, 0, name);
        let refused = events(&mut host, 1)?;
        assert!(
            matches!(refused[..], [LanguageEvent::Failure { .. }]),
            "{name}: {refused:?}"
        );
    }
    // The answer is for a text that is gone.
    host.ask(9, 1, Question::Rename, 0, "n");
    host.change(1, 6, &[insert(0, "x")]);
    let late = events(&mut host, 2)?;
    let refused = |e: &LanguageEvent| matches!(e, LanguageEvent::Failure { id: 9, .. });
    assert!(late.iter().any(refused), "{late:?}");
    Ok(())
}

fn suggestions_that_make_sense_are_kept() -> TestResult {
    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 1, "é\nxy");
    events(&mut host, 2)?;
    host.ask(1, 1, Question::Complete, 4, "");
    let edit = |start, end, text: &str| TextEdit {
        start,
        end,
        text: text.to_owned(),
    };
    let item = |label: &str, detail: &str, name: &str, others| Completion {
        label: label.to_owned(),
        detail: detail.to_owned(),
        filter: name.to_owned(),
        edit: edit(2, 4, name),
        others,
    };
    let expected = LanguageEvent::Completions {
        id: 1,
        incomplete: true,
        items: vec![
            item("xylophone()", "", "xylophone", vec![edit(0, 0, "use ")]),
            item("xy_plain", "fn", "xy_plain", Vec::new()),
        ],
    };
    assert_eq!(events(&mut host, 1)?, [expected]);
    Ok(())
}

fn a_restarted_server_knows_the_current_text() -> TestResult {
    let mut host = host(&[])?;
    host.open(1, &file("a.txt"), 1, "ab");
    host.open(2, &file("b.txt"), 1, "cd");
    assert_eq!(events(&mut host, 3)?.len(), 3);
    host.change(1, 2, &[insert(0, "crash")]);
    let ended = events(&mut host, 3)?;
    assert_eq!(ended[..2], [fine("a.txt"), fine("b.txt")]);
    assert!(is(&ended[2], ServerState::Restarting), "{ended:?}");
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

fn a_server_that_ends_takes_back_only_its_own_problems() -> TestResult {
    let programs = vec![
        fake("one", &[("one", "text")], &[])?,
        fake("two", &[("two", "text")], &[])?,
    ];
    let mut host = Host::new(env::temp_dir(), programs);
    host.open(1, &file("a.one"), 1, "ab");
    host.open(2, &file("b.two"), 1, "cd");
    assert_eq!(events(&mut host, 4)?.len(), 4);
    host.change(2, 2, &[insert(0, "crash")]);
    let ended = events(&mut host, 2)?;
    assert_eq!(ended[0], fine("b.two"));
    let restarting = matches!(&ended[1], LanguageEvent::Server { name, state, .. }
        if name == "two" && *state == ServerState::Restarting);
    assert!(restarting && ended.len() == 2, "{ended:?}");
    // The other one still answers.
    host.ask(1, 1, Question::Hover, 2, "");
    let answer = events(&mut host, 1)?;
    assert!(
        matches!(&answer[0], LanguageEvent::Text { id: 1, .. }),
        "{answer:?}"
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
        options: Value::Null,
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
