use nvide_ipc::{
    schema::{self, GitAction, GitReply},
    Request, Response,
};
use std::{env, error::Error};

fn main() {
    if let Err(error) = run() {
        eprintln!("nvide-git: {error}");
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
    let directory = env::current_dir()?;
    nvide_ipc::serve(stream, schema::Role::Git, move |request| {
        let Request::Git(request) = request else {
            return Err(schema::RpcError {
                code: schema::ErrorCode::UnknownMethod,
                message: "the Git host only takes Git requests".to_owned(),
            });
        };
        let trusted = request.trusted;
        let reply = match request.action {
            GitAction::Status => nvide_git::status(&directory, trusted),
            GitAction::Diff { path, staged } => nvide_git::diff(&directory, trusted, &path, staged),
            _ if !trusted => Err("git only changes trusted projects; :trust allows it".into()),
            GitAction::Stage {
                path,
                unstage,
                hunk,
            } => nvide_git::stage(&directory, &path, unstage, hunk.as_ref()),
            GitAction::Commit(message) => nvide_git::commit(&directory, &message),
            GitAction::Push => nvide_git::push(&directory),
            GitAction::Pull => nvide_git::pull(&directory),
        };
        Ok(Response::Git(reply.unwrap_or_else(|error| {
            GitReply::Failure(error.to_string())
        })))
    })?;
    Ok(())
}
