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
    let mut canceled = 0;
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
            // Column 0 has no symbol, and column 1 one whose answer never comes.
            Some("textDocument/definition" | "textDocument/references")
                if parameters["position"]["character"] == 0 =>
            {
                send(&json!({"id": message["id"], "result": null}))?;
            }
            Some("textDocument/hover") if parameters["position"]["character"] == 0 => {
                let error = json!({"code": 1, "message": "no hover"});
                send(&json!({"id": message["id"], "error": error}))?;
            }
            Some(method @ ("textDocument/definition" | "textDocument/references"))
                if parameters["position"]["character"] != 1 =>
            {
                let place = |line, start| {
                    let start = json!({"line": line, "character": start});
                    json!({"uri": uri, "range": {"start": start, "end": start}})
                };
                let result = match method {
                    "textDocument/definition" => place(1, 2),
                    _ => json!([place(1, 2), place(0, 0), place(99, 0)]),
                };
                send(&json!({"id": message["id"], "result": result}))?;
            }
            Some("textDocument/hover") if parameters["position"]["character"] == 5 => {
                let contents = format!("{canceled} canceled");
                send(&json!({"id": message["id"], "result": {"contents": contents}}))?;
            }
            Some("textDocument/hover") if parameters["position"]["character"] != 1 => {
                let contents = json!(["```x\nfn é\n```", {"language": "x", "value": "second"}]);
                send(&json!({"id": message["id"], "result": {"contents": contents}}))?;
            }
            // A name chooses the answer. `both` also changes `b.rs` beside the file.
            Some("textDocument/rename") => {
                let name = parameters["newName"].as_str().unwrap_or_default();
                let edit = |line, start, end, text: &str| {
                    let start = json!({"line": line, "character": start});
                    let end = json!({"line": line, "character": end});
                    json!({"range": {"start": start, "end": end}, "newText": text})
                };
                let own = match name {
                    "overlap" => json!([edit(0, 0, 2, name), edit(0, 1, 2, name)]),
                    "outside" => json!([edit(99, 0, 0, name)]),
                    _ => json!([edit(0, 0, 1, ""), edit(1, 0, 1, name), edit(0, 0, 0, name)]),
                };
                let mut result = json!({"changes": {uri.clone(): own}});
                if name == "both" || name == "missing" {
                    let other = uri.replace("a.rs", if name == "both" { "b.rs" } else { "c.rs" });
                    result["changes"][other] = json!([edit(0, 0, 1, name)]);
                }
                if name == "create" {
                    result = json!({"documentChanges": [{"kind": "create", "uri": uri}]});
                }
                send(&json!({"id": message["id"], "result": result}))?;
            }
            // The items around the place of the question; most of them make no sense.
            Some("textDocument/completion") => {
                let (line, at) = (&parameters["position"]["line"], &parameters["position"]);
                let start = json!({"line": line, "character": 0});
                let zero = json!({"line": 0, "character": 0});
                let first = json!({"range": {"start": zero, "end": zero}, "newText": "use "});
                let whole = json!({"range": {"start": start, "end": at}, "newText": "xylophone"});
                let items = json!([
                    {"label": "xy_plain", "detail": "fn", "sortText": "b"},
                    {"label": "x snippet", "insertTextFormat": 2},
                    {"label": "other"},
                    {"label": "xylophone()", "filterText": "xylophone", "sortText": "a",
                     "textEdit": whole, "additionalTextEdits": if *line == 0 { json!([]) } else { json!([first]) }},
                    {"label": "xy_twice", "textEdit": whole, "additionalTextEdits": [whole]},
                    {"label": "xy_far", "textEdit": first},
                ]);
                let result = json!({"isIncomplete": true, "items": items});
                send(&json!({"id": message["id"], "result": result}))?;
            }
            Some("textDocument/formatting") => {
                let spaces = parameters["options"]["insertSpaces"] == true;
                let size = parameters["options"]["tabSize"].as_u64().unwrap_or(0);
                let at = json!({"line": 0, "character": 0});
                let range = json!({"start": at, "end": at});
                let edit = json!({"range": range, "newText": format!("{spaces}{size} ")});
                send(&json!({"id": message["id"], "result": [edit]}))?;
            }
            Some("$/cancelRequest") => {
                canceled += 1;
                let error = json!({"code": -32800, "message": "canceled"});
                send(&json!({"id": parameters["id"], "error": error}))?;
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
