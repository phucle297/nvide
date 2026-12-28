//! Starts the processes that the core talks to (ADR-0011).

use nvide_ipc::{schema::Role, Client, LocalListener, LocalStream, ProtocolError};
use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

/// A running host. Dropping it ends the process.
pub struct Host {
    child: Child,
    pub client: Client<LocalStream>,
}

impl Host {
    /// Starts the program that is installed beside the core, or the one that `variable` names.
    pub fn start(
        name: &str,
        variable: &str,
        directory: Option<&Path>,
    ) -> Result<Self, Box<dyn Error>> {
        let program = match env::var_os(variable) {
            Some(path) => PathBuf::from(path),
            None => nvide_ipc::sibling_executable(name)?,
        };
        let endpoint = nvide_ipc::local_endpoint()?;
        let listener = LocalListener::bind(&endpoint)?;
        let mut command = Command::new(program);
        if let Some(directory) = directory {
            command.current_dir(directory);
        }
        let mut child = command
            .arg("--endpoint")
            .arg(&endpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let client = listener
            .accept()
            .map_err(ProtocolError::from)
            .and_then(|stream| Client::connect(stream, Role::Core));
        match client {
            Ok(client) => Ok(Self { child, client }),
            Err(error) => {
                stop(&mut child);
                Err(error.into())
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
