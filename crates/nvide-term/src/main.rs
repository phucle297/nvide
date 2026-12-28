use nvide_ipc::{schema, Request, Response};
use nvide_term::Terminal;
use portable_pty::CommandBuilder;
use std::{env, error::Error};

fn main() {
    if let Err(error) = run() {
        eprintln!("nvide-term: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let endpoint = env::args()
        .skip_while(|argument| argument != "--endpoint")
        .nth(1)
        .ok_or("missing --endpoint")?;
    let stream = nvide_ipc::LocalStream::connect(&endpoint)?;
    let mut terminal: Option<Terminal> = None;
    nvide_ipc::serve(stream, schema::Role::Terminal, move |request| {
        let size = match &request {
            Request::Key(request) => request.size,
            Request::View(request) => request.size,
            Request::Edit(_) | Request::Open(_) | Request::Language(_) | Request::Git(_) => {
                return Err(schema::RpcError {
                    code: schema::ErrorCode::UnknownMethod,
                    message: "the terminal host only takes keys and view requests".to_owned(),
                });
            }
        };
        // The shell starts with the first request, because only then is its size known.
        let started = match terminal.take() {
            Some(terminal) => Ok(terminal),
            None => env::current_dir().and_then(|directory| {
                let mut shell = CommandBuilder::new_default_prog();
                shell.cwd(directory);
                Terminal::start(shell, size)
            }),
        };
        let terminal = terminal.insert(started.map_err(|error| schema::RpcError {
            code: schema::ErrorCode::Internal,
            message: error.to_string(),
        })?);
        Ok(Response::View(match request {
            Request::Key(request) => terminal.key(&request),
            _ => terminal.view(0, size),
        }))
    })?;
    Ok(())
}
