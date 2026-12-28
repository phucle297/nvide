//! A language server for tests. The test program runs again as the server, because Cargo promises
//! no place for other helper programs. It reports the text it knows as a diagnostic, and a document
//! that contains `crash`, `garbage`, or `hang` makes it do that.

use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read, Write},
};

pub fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut texts: HashMap<String, Vec<u16>> = HashMap::new();
    if std::env::args().any(|argument| argument == "--never-start") {
        return Ok(());
    }
    loop {
        let mut length = 0;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().map_err(io::Error::other)?;
            } else if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        input.read_exact(&mut body)?;
        let message: Value = serde_json::from_slice(&body)?;
        let parameters = &message["params"];
        let document = &parameters["textDocument"];
        let uri = document["uri"].as_str().unwrap_or_default().to_owned();
        match message["method"].as_str() {
            Some("initialize") => {
                send(&json!({"id": 7, "method": "workspace/configuration",
                             "params": {"items": [{}, {}]}}))?;
                send(&json!({"id": message["id"], "result": {"capabilities": {}}}))?;
            }
            Some("textDocument/didOpen") => {
                let text = document["text"].as_str().unwrap_or_default();
                texts.insert(uri.clone(), text.encode_utf16().collect());
                report(&texts, &uri, &document["version"])?;
            }
            Some("textDocument/didChange") => {
                let text = texts.entry(uri.clone()).or_default();
                for change in parameters["contentChanges"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let start = offset(text, &change["range"]["start"]);
                    let end = offset(text, &change["range"]["end"]);
                    let new = change["text"].as_str().unwrap_or_default();
                    text.splice(start..end, new.encode_utf16());
                }
                report(&texts, &uri, &document["version"])?;
            }
            Some("exit") => return Ok(()),
            // The answer to the question above.
            None if message["result"] != json!([null, null]) => std::process::exit(3),
            _ => {}
        }
    }
}

fn offset(text: &[u16], position: &Value) -> usize {
    let line = position["line"].as_u64().unwrap_or(0) as usize;
    let mut start = 0;
    for _ in 0..line {
        start += text[start..]
            .iter()
            .position(|unit| *unit == 10)
            .unwrap_or(0)
            + 1;
    }
    start + position["character"].as_u64().unwrap_or(0) as usize
}

fn report(texts: &HashMap<String, Vec<u16>>, uri: &str, version: &Value) -> io::Result<()> {
    let text = String::from_utf16_lossy(&texts[uri]);
    if text.contains("crash") {
        std::process::exit(1);
    }
    if text.contains("garbage") {
        print!("Content-Length: 3\r\n\r\n{{,}}");
    }
    if text.contains("hang") {
        loop {
            std::thread::park();
        }
    }
    let range = json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}});
    let list = json!([{"range": range, "severity": 2, "message": text}]);
    // A list for an older version must be ignored.
    for (version, list) in [(json!(0), json!([])), (version.clone(), list)] {
        send(
            &json!({"method": "textDocument/publishDiagnostics", "params":
            {"uri": uri, "version": version, "diagnostics": list}}),
        )?;
    }
    Ok(())
}

fn send(message: &Value) -> io::Result<()> {
    let body = message.to_string();
    let mut output = io::stdout().lock();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}
