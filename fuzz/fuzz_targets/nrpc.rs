#![no_main]

use libfuzzer_sys::fuzz_target;
use nvide_ipc::{schema::Role, Session, Side, MAX_PAYLOAD};

fuzz_target!(|data: &[u8]| {
    // Raw bytes against the unestablished handshake states.
    if let Ok(Some(frame)) = nvide_ipc::read_frame(data, MAX_PAYLOAD) {
        let _ = Session::new(Side::Listener, Role::Core, MAX_PAYLOAD).accept_hello(frame.clone());
        let _ = Session::new(Side::Connector, Role::Ui, MAX_PAYLOAD).accept_hello_ack(frame);
    }

    // The same bytes as a frame sequence against an established session.
    let mut connector = Session::new(Side::Connector, Role::Ui, MAX_PAYLOAD);
    let mut listener = Session::new(Side::Listener, Role::Core, MAX_PAYLOAD);
    let established = connector
        .start_handshake()
        .and_then(|hello| listener.accept_hello(hello))
        .and_then(|ack| connector.accept_hello_ack(ack));
    assert!(established.is_ok());
    let _ = connector.open_request(Vec::new());
    let cancelled = connector.open_request(Vec::new());
    let _ = cancelled.and_then(|frame| connector.cancel(frame.stream_id));
    let mut remaining = data;
    while let Ok(Some(frame)) = nvide_ipc::read_frame(&mut remaining, MAX_PAYLOAD) {
        let _ = connector.accept_frame(frame.clone());
        let _ = listener.accept_frame(frame);
    }
});
