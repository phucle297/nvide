mod common;

use common::*;
use nvide_ipc::schema;
use std::{error::Error, io::Write, path::Path, time::Duration};

#[test]
fn core_failure_restarts_and_rebinds_over_local_transport() -> Result<(), Box<dyn Error>> {
    let endpoint = test_endpoint("restart")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;

    let (mut first, mut first_client) = spawn(&listener, &endpoint)?;
    first_client.heartbeat(1)?;
    first.kill()?;
    first.wait()?;
    assert!(first_client.heartbeat(2).is_err());
    drop(first_client);

    let (mut second, mut second_client) = spawn(&listener, &endpoint)?;
    second_client.heartbeat(3)?;
    let viewport = second_client.edit(&schema::EditRequest {
        trace_id: 7,
        expected_version: 0,
        char_offset: 0,
        text: "restart-ok".to_owned(),
        dispatch_ns: nvide_ipc::platform_monotonic_ns()?,
    })?;
    assert_eq!((viewport.trace_id, viewport.version), (7, 1));
    assert_eq!(viewport.text, "restart-ok");
    second.kill()?;
    second.wait()?;
    Ok(())
}

#[test]
fn a_file_is_opened_typed_into_and_saved_over_nrpc() -> Result<(), Box<dyn Error>> {
    let path = std::env::temp_dir().join(format!("nvide-lifecycle-{}.txt", std::process::id()));
    std::fs::write(&path, "world\n")?;
    let endpoint = test_endpoint("editor")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (mut child, mut client) = spawn(&listener, &endpoint)?;
    let size = schema::ViewSize {
        rows: 10,
        columns: 40,
    };
    let view = client.open(&schema::OpenRequest {
        trace_id: 1,
        size,
        path: path.display().to_string(),
    })?;
    assert_eq!(
        (view.trace_id, view.panes[0].lines[0].as_str()),
        (1, "world")
    );

    let mut press = |code, text: &str| {
        client.key(&schema::KeyRequest {
            trace_id: 2,
            size,
            code,
            text: text.to_owned(),
            ctrl: false,
        })
    };
    let view = press(schema::KeyCode::Text, "ihello ")?;
    assert_eq!((view.mode, view.dirty), (schema::Mode::Insert, true));
    assert_eq!(view.panes[0].lines[0], "hello world");
    press(schema::KeyCode::Escape, "")?;
    press(schema::KeyCode::Text, ":w")?;
    let view = press(schema::KeyCode::Enter, "")?;
    assert!(!view.dirty, "{}", view.message);
    assert_eq!(std::fs::read_to_string(&path)?, "hello world\n");

    child.kill()?;
    child.wait()?;
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn the_user_configuration_is_loaded_and_its_errors_are_shown() -> Result<(), Box<dyn Error>> {
    let home = std::env::temp_dir().join(format!("nvide-lifecycle-config-{}", std::process::id()));
    std::fs::create_dir_all(home.join("nvide/config"))?;
    std::fs::write(home.join("nvide/init.lua"), "nvide.opt.number = true\n")?;
    std::fs::write(
        home.join("nvide/config/options.lua"),
        "nvide.opt.nope = 1\n",
    )?;
    let endpoint = test_endpoint("config")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut child = core_command(&endpoint, &home).spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    let view = client.view(&schema::ViewRequest {
        trace_id: 1,
        size: schema::ViewSize {
            rows: 5,
            columns: 40,
        },
        close: false,
    })?;
    assert_eq!(view.panes[0].lines, ["1 "]);
    assert_eq!(view.message, "config/options.lua:1: unknown option nope");
    child.kill()?;
    child.wait()?;
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn losing_the_terminal_host_leaves_the_editor_usable() -> Result<(), Box<dyn Error>> {
    // `cargo test --workspace` builds the host. A single-package run does not.
    let host = Path::new(env!("CARGO_BIN_EXE_nvide-core"))
        .with_file_name(format!("nvide-term{}", std::env::consts::EXE_SUFFIX));
    assert!(host.is_file(), "run `cargo build -p nvide-term` first");
    let endpoint = test_endpoint("terminal")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut child = core_command(&endpoint, Path::new(env!("CARGO_TARGET_TMPDIR")))
        .env("SHELL", "/bin/sh")
        .spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;

    press(&mut client, schema::KeyCode::Text, "ikept", false)?;
    press(&mut client, schema::KeyCode::Escape, "", false)?;
    let view = press(&mut client, schema::KeyCode::Text, "t", true)?;
    assert_eq!((view.mode, view.panes.len()), (schema::Mode::Terminal, 2));
    // Typed before the shell is ready, so this also covers keys that wait.
    let sum = if cfg!(windows) {
        "set /a 40+2"
    } else {
        "echo $((40+2))"
    };
    press(&mut client, schema::KeyCode::Text, sum, false)?;
    press(&mut client, schema::KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| {
        // A prompt can share the line with the output, and the typed command is no output.
        let mut lines = view.panes.iter().skip(1).flat_map(|pane| &pane.lines);
        lines.any(|line| line.contains("42") && !line.contains("40+2"))
    })?;
    assert_eq!(view.panes[0].lines, ["kept"]);
    assert!(view.panes[0].cursors.is_empty() && view.panes[1].cursors.len() == 1);

    // Ctrl-T goes back to the text and leaves the terminal on the screen.
    let view = press(&mut client, schema::KeyCode::Text, "t", true)?;
    assert_eq!((view.mode, view.panes.len()), (schema::Mode::Normal, 2));
    press(&mut client, schema::KeyCode::Text, "t", true)?;
    let kill = if cfg!(windows) {
        "taskkill /F /IM nvide-term.exe"
    } else {
        "kill -9 $PPID"
    };
    press(&mut client, schema::KeyCode::Text, kill, false)?;
    press(&mut client, schema::KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| view.panes.len() == 1)?;
    assert!(
        view.message.starts_with("terminal lost"),
        "{}",
        view.message
    );

    assert_eq!(view.mode, schema::Mode::Normal);
    let view = press(&mut client, schema::KeyCode::Text, "x", false)?;
    assert_eq!(view.panes[0].lines, ["kep"]);
    client.heartbeat(1)?;

    // A new terminal starts, and leaving its shell closes it.
    press(&mut client, schema::KeyCode::Text, "t", true)?;
    press(&mut client, schema::KeyCode::Text, "exit", false)?;
    press(&mut client, schema::KeyCode::Enter, "", false)?;
    let view = view_until(&mut client, |view| view.panes.len() == 1)?;
    assert!(
        view.message.starts_with("terminal exited"),
        "{}",
        view.message
    );
    child.kill()?;
    child.wait()?;
    Ok(())
}

#[test]
fn a_killed_core_gives_unsaved_text_back() -> Result<(), Box<dyn Error>> {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let state = directory.join(format!("state-killed-{}", std::process::id()));
    let start = |label| -> Result<_, Box<dyn Error>> {
        let endpoint = test_endpoint(label)?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let child = core_command_with_state(&endpoint, directory, &state).spawn()?;
        let client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
        Ok((child, client))
    };
    let (mut child, mut client) = start("killed-1")?;
    press(&mut client, schema::KeyCode::Text, "iprecious", false)?;
    // The core asks for no more views once everything is stored.
    view_until(&mut client, |view| view.refresh_ms == 0)?;
    child.kill()?;
    child.wait()?;

    let (mut child, mut client) = start("killed-2")?;
    let view = view_until(&mut client, |_| true)?;
    assert_eq!(view.panes[0].lines, ["precious"]);
    assert_eq!((view.title.as_str(), view.dirty), ("Untitled", true));
    assert!(view.message.contains("restored"), "{}", view.message);

    // Losing the UI stores at once what came last.
    press(&mut client, schema::KeyCode::Text, "x", false)?;
    drop(client);
    child.wait()?;
    let (mut child, mut client) = start("killed-3")?;
    let view = view_until(&mut client, |_| true)?;
    assert_eq!(view.panes[0].lines, ["preciou"]);
    child.kill()?;
    child.wait()?;
    std::fs::remove_dir_all(state)?;
    Ok(())
}

#[test]
fn no_answered_key_is_lost_whenever_the_core_is_killed() -> Result<(), Box<dyn Error>> {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let state = directory.join(format!("state-any-time-{}", std::process::id()));
    let size = schema::ViewSize {
        rows: 5,
        columns: 1_000,
    };
    let mut allowed = vec![String::new()];
    for round in 0..12_u64 {
        let endpoint = test_endpoint(&format!("any-time-{round}"))?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let mut child = core_command_with_state(&endpoint, directory, &state).spawn()?;
        let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
        let view = client.view(&schema::ViewRequest {
            trace_id: 1,
            size,
            close: false,
        })?;
        let mut text = view.panes[0].lines[0].clone();
        assert!(allowed.contains(&text), "{text:?} is not in {allowed:?}");
        let killer = std::thread::spawn(move || {
            // From during the first key to after the last one.
            std::thread::sleep(Duration::from_millis(round * 4));
            child.kill().and_then(|()| child.wait())
        });
        for index in 0..40_u8 {
            // One key in five undoes, which is logged like any other edit.
            let undo = index % 5 == 4;
            let letter = char::from(b'a' + index % 26);
            let next = if undo {
                text[..text.len() - 1].to_owned()
            } else {
                format!("{text}{letter}")
            };
            allowed = vec![text.clone(), next.clone()];
            let mut key = |code, text: String| {
                client.key(&schema::KeyRequest {
                    trace_id: 1,
                    size,
                    code,
                    text,
                    ctrl: false,
                })
            };
            let typed = if undo {
                "u".to_owned()
            } else {
                format!("A{letter}")
            };
            if key(schema::KeyCode::Text, typed).is_err() {
                break;
            }
            // Answered, so from here on only this text may come back.
            text = next;
            allowed = vec![text.clone()];
            if key(schema::KeyCode::Escape, String::new()).is_err() {
                break;
            }
        }
        killer.join().map_err(|_| "the killer failed")??;
    }
    assert!(!allowed[0].is_empty(), "nothing was typed in time");
    std::fs::remove_dir_all(state)?;
    Ok(())
}

/// Much text makes the session file long, so that it is replaced again and again.
#[test]
fn no_answered_text_is_lost_while_the_session_file_is_replaced() -> Result<(), Box<dyn Error>> {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let state = directory.join(format!("state-replaced-{}", std::process::id()));
    let size = schema::ViewSize {
        rows: 5,
        columns: 9,
    };
    let mut allowed = vec![String::new()];
    let mut number = 100;
    let mut replaced = 0;
    for round in 0..12_u64 {
        let endpoint = test_endpoint(&format!("replaced-{round}"))?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let mut child = core_command_with_state(&endpoint, directory, &state).spawn()?;
        let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
        let mut key = |code, text: String| {
            client.key(&schema::KeyRequest {
                trace_id: 1,
                size,
                code,
                text,
                ctrl: false,
            })
        };
        let view = key(schema::KeyCode::Text, "0".to_owned())?;
        let shown = view.panes[0].lines[0].clone();
        assert!(allowed.contains(&shown), "{shown:?} is not in {allowed:?}");
        if !shown.is_empty() {
            key(schema::KeyCode::Text, "dd".to_owned())?;
        }
        // Cuts a letter, and takes that back.
        key(schema::KeyCode::Text, "ix".to_owned())?;
        key(schema::KeyCode::Escape, String::new())?;
        key(schema::KeyCode::Text, "xuu".to_owned())?;
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(round * 40));
            child.kill().and_then(|()| child.wait())
        });
        let mut last = String::new();
        'typing: loop {
            number += 1;
            // Much text goes into the file, and a snapshot without it follows.
            for (code, text, next) in [
                (
                    schema::KeyCode::Text,
                    format!("i{number}"),
                    format!("{number}"),
                ),
                (schema::KeyCode::Escape, String::new(), format!("{number}")),
                (
                    schema::KeyCode::Text,
                    "99999p".to_owned(),
                    format!("{number}xxxxxx"),
                ),
                (schema::KeyCode::Text, "u".to_owned(), format!("{number}")),
                (schema::KeyCode::Text, "u".to_owned(), String::new()),
            ] {
                allowed = vec![last.clone(), next.clone()];
                if key(code, text).is_err() {
                    break 'typing;
                }
                last = next;
            }
        }
        killer.join().map_err(|_| "the killer failed")??;
        for entry in std::fs::read_dir(state.join("nvide/sessions"))? {
            let path = entry?.path();
            let extension = path.extension().and_then(|extension| extension.to_str());
            let number = extension.and_then(|extension| extension.parse().ok());
            replaced = replaced.max(number.unwrap_or(0));
        }
    }
    assert!(replaced > 3, "the file was replaced only {replaced} times");
    std::fs::remove_dir_all(state)?;
    Ok(())
}

#[test]
fn a_ui_that_dies_during_a_key_loses_no_answered_text() -> Result<(), Box<dyn Error>> {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let state = directory.join(format!("state-lost-ui-{}", std::process::id()));
    let mut kept = String::new();
    // The core outlives the UI, or both end at about the same time.
    for core_dies in [false, true, false, true, false] {
        let endpoint = test_endpoint("lost-ui")?;
        let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
        let mut child = core_command_with_state(&endpoint, directory, &state).spawn()?;
        let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
        let view = view_until(&mut client, |_| true)?;
        let text = view.panes[0].lines[0].clone();
        // The key without an answer is there or not.
        assert!(
            [kept.clone(), format!("{kept}b")].contains(&text),
            "{text:?} after {kept:?}"
        );
        press(&mut client, schema::KeyCode::Text, "Aa", false)?;
        press(&mut client, schema::KeyCode::Escape, "", false)?;
        kept = format!("{text}a");
        // The deadline is over before the answer is read, and then the UI is gone.
        let key = schema::KeyRequest {
            trace_id: 1,
            size: SIZE,
            code: schema::KeyCode::Text,
            text: "Ab".to_owned(),
            ctrl: false,
        };
        let soon = std::time::Instant::now() + Duration::from_micros(200);
        // It can also be answered in time, which `kept` must know.
        if client.key_before(&key, soon).is_ok() {
            kept.push('b');
        }
        drop(client);
        if core_dies {
            child.kill()?;
        }
        child.wait()?;
    }
    std::fs::remove_dir_all(state)?;
    Ok(())
}

#[test]
fn a_terminal_that_cannot_start_is_reported() -> Result<(), Box<dyn Error>> {
    let endpoint = test_endpoint("no-terminal")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let mut child = core_command(&endpoint, Path::new(env!("CARGO_TARGET_TMPDIR")))
        .env("NVIDE_TERM_BIN", "no-such-program")
        .spawn()?;
    let mut client = nvide_ipc::Client::connect(listener.accept()?, schema::Role::Ui)?;
    press(&mut client, schema::KeyCode::Text, "t", true)?;
    let view = view_until(&mut client, |view| view.mode == schema::Mode::Normal)?;
    let expected = "terminal did not start";
    assert!(view.message.starts_with(expected), "{}", view.message);
    child.kill()?;
    child.wait()?;
    Ok(())
}

#[test]
fn core_process_enforces_version_handshake() -> Result<(), Box<dyn Error>> {
    let endpoint = test_endpoint("compatible-version")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (mut child, mut stream) = spawn_raw(&listener, &endpoint)?;
    let reply = send_hello(&mut stream, 1, 9)?;
    assert_eq!(reply.flags, nvide_ipc::RESP);
    let ack = schema::decode_hello_ack(nvide_ipc::application_body(
        &reply.payload,
        nvide_ipc::MESSAGE_HELLO_ACK,
    )?)?;
    assert_eq!(ack.selected_version, schema::Version { major: 1, minor: 3 });
    child.kill()?;
    child.wait()?;

    let endpoint = test_endpoint("incompatible-version")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (mut child, mut stream) = spawn_raw(&listener, &endpoint)?;
    let reply = send_hello(&mut stream, 2, 0)?;
    assert_eq!(reply.flags, nvide_ipc::RESP | nvide_ipc::ERR);
    let error = schema::decode_error(nvide_ipc::application_body(
        &reply.payload,
        nvide_ipc::MESSAGE_ERROR,
    )?)?;
    assert_eq!(error.code, schema::ErrorCode::IncompatibleMajor);
    assert!(!child.wait()?.success());
    Ok(())
}

#[test]
fn core_process_closes_on_malformed_oversized_and_truncated_frames() -> Result<(), Box<dyn Error>> {
    let endpoint = test_endpoint("malformed")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (child, mut stream) = spawn_raw(&listener, &endpoint)?;
    establish(&mut stream)?;
    nvide_ipc::Frame::new(
        1,
        nvide_ipc::REQ,
        nvide_ipc::application_message(nvide_ipc::MESSAGE_EDIT, vec![0xff]),
    )?
    .write_to(&mut stream)?;
    stream.flush()?;
    drop(stream);
    assert_failed(child)?;

    let endpoint = test_endpoint("oversized")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (child, mut stream) = spawn_raw(&listener, &endpoint)?;
    establish(&mut stream)?;
    let mut header = [0_u8; nvide_ipc::HEADER_LEN];
    header[..4].copy_from_slice(&((nvide_ipc::MAX_PAYLOAD as u32) + 1).to_le_bytes());
    header[4..8].copy_from_slice(&1_u32.to_le_bytes());
    header[8..].copy_from_slice(&nvide_ipc::REQ.to_le_bytes());
    stream.write_all(&header)?;
    stream.flush()?;
    drop(stream);
    assert_failed(child)?;

    let endpoint = test_endpoint("truncated")?;
    let listener = nvide_ipc::LocalListener::bind(&endpoint)?;
    let (child, mut stream) = spawn_raw(&listener, &endpoint)?;
    establish(&mut stream)?;
    stream.write_all(&[1, 0])?;
    stream.flush()?;
    drop(stream);
    assert_failed(child)?;
    Ok(())
}

fn spawn(
    listener: &nvide_ipc::LocalListener,
    endpoint: &str,
) -> Result<
    (
        std::process::Child,
        nvide_ipc::Client<nvide_ipc::LocalStream>,
    ),
    Box<dyn Error>,
> {
    let child = core_command(endpoint, Path::new(env!("CARGO_TARGET_TMPDIR"))).spawn()?;
    let stream = listener.accept()?;
    let client = nvide_ipc::Client::connect(stream, schema::Role::Ui)?;
    Ok((child, client))
}

fn spawn_raw(
    listener: &nvide_ipc::LocalListener,
    endpoint: &str,
) -> Result<(std::process::Child, nvide_ipc::LocalStream), Box<dyn Error>> {
    let child = core_command(endpoint, Path::new(env!("CARGO_TARGET_TMPDIR"))).spawn()?;
    Ok((child, listener.accept()?))
}

fn send_hello(
    stream: &mut nvide_ipc::LocalStream,
    major: u16,
    minor: u16,
) -> Result<nvide_ipc::Frame, Box<dyn Error>> {
    nvide_ipc::Frame::new(
        0,
        nvide_ipc::REQ,
        nvide_ipc::application_message(
            nvide_ipc::MESSAGE_HELLO,
            schema::encode_hello(&schema::Hello {
                supported_versions: vec![schema::Version { major, minor }],
                role: schema::Role::Ui,
                max_payload: nvide_ipc::MAX_PAYLOAD as u32,
            })?,
        ),
    )?
    .write_to(&mut *stream)?;
    stream.flush()?;
    nvide_ipc::read_frame(stream, nvide_ipc::MAX_PAYLOAD)?
        .ok_or_else(|| "core closed during handshake".into())
}

fn establish(stream: &mut nvide_ipc::LocalStream) -> Result<(), Box<dyn Error>> {
    let reply = send_hello(stream, 1, 0)?;
    assert_eq!(reply.flags, nvide_ipc::RESP);
    Ok(())
}

fn assert_failed(mut child: std::process::Child) -> Result<(), Box<dyn Error>> {
    if child.wait()?.success() {
        Err("core accepted a malformed NRPC connection".into())
    } else {
        Ok(())
    }
}
