use nvide_ipc::{
    schema::{self, LanguageAction, LanguageEvent},
    Request, Response,
};
use nvide_lang::{completion_size, Host, Program};
use std::{collections::VecDeque, env, error::Error, path::Path};

/// About how much one reply carries. The rest waits for the next one.
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("nvide-lang: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let endpoint = env::args()
        .skip_while(|argument| argument != "--endpoint")
        .nth(1)
        .ok_or("missing --endpoint")?;
    let stream = nvide_ipc::LocalStream::connect(&endpoint)?;
    // The core starts the host in the project.
    let mut host = Host::new(env::current_dir()?, Program::known());
    let mut waiting = VecDeque::new();
    nvide_ipc::serve(stream, schema::Role::Language, move |request| {
        let Request::Language(commands) = request else {
            return Err(schema::RpcError {
                code: schema::ErrorCode::UnknownMethod,
                message: "the language host only takes language requests".to_owned(),
            });
        };
        for command in commands {
            let (id, version) = (command.document, command.version);
            match command.action {
                LanguageAction::Open { path, text } => {
                    host.open(id, Path::new(&path), version, &text);
                }
                LanguageAction::Change(edits) => {
                    if !host.change(id, version, &edits) {
                        // Without the right text every answer would be wrong.
                        host.close(id);
                    }
                }
                LanguageAction::Save => host.save(id),
                LanguageAction::Close => host.close(id),
                LanguageAction::Ask {
                    id: ask,
                    question,
                    offset,
                    text,
                } => host.ask(ask, id, question, offset, &text),
                LanguageAction::Cancel(ask) => host.cancel(ask),
            }
        }
        waiting.extend(host.poll());
        let (mut reply, mut bytes) = (Vec::new(), 0);
        while bytes < MAX_REPLY_BYTES {
            let Some(event) = waiting.pop_front() else {
                break;
            };
            bytes += size(&event);
            reply.push(event);
        }
        Ok(Response::Language(reply))
    })?;
    Ok(())
}

fn size(event: &LanguageEvent) -> usize {
    match event {
        LanguageEvent::Diagnostics { list, .. } => {
            list.iter().map(|item| item.message.len() + 64).sum()
        }
        LanguageEvent::Places { places, .. } => places
            .iter()
            .map(|place| place.path.len() + place.text.len() + 64)
            .sum(),
        LanguageEvent::Text { text, .. } => text.len(),
        LanguageEvent::Edits { files, .. } => files
            .iter()
            .flat_map(|file| &file.edits)
            .map(|edit| edit.text.len() + 64)
            .sum(),
        LanguageEvent::Completions { items, .. } => items.iter().map(completion_size).sum(),
        LanguageEvent::Server { .. } | LanguageEvent::Failure { .. } => 0,
    }
}
