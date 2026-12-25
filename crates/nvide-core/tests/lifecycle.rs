use nvide_ipc::schema;
use std::{
    error::Error,
    io::Write,
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(1);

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
    assert_eq!(ack.selected_version, schema::Version { major: 1, minor: 1 });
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

/// Uses `config` as the user's configuration home, so tests never read the real one.
fn core_command(endpoint: &str, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nvide-core"));
    command
        .arg("--endpoint")
        .arg(endpoint)
        .env("APPDATA", config)
        .env("XDG_CONFIG_HOME", config);
    command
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

fn test_endpoint(label: &str) -> Result<String, Box<dyn Error>> {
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
