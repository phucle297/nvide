use nvide_buffer::{Buffer, CursorSnapshot, RopeBuffer};
use nvide_core::{config::Config, workspace::Workspace};
use nvide_ipc::{schema, Request, Response};
use std::{env, error::Error, path::PathBuf};

/// Every Phase 0 viewport carries the whole buffer in one NRPC payload; 1 KiB covers the message envelope.
const MAX_BUFFER_BYTES: usize = nvide_ipc::MAX_PAYLOAD - 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("nvide-core: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let endpoint = endpoint_from_args().ok_or("missing --endpoint or NVIDE_NRPC_ENDPOINT")?;
    let stream = nvide_ipc::LocalStream::connect(&endpoint)?;
    let mut core = CoreState::default();
    let mut workspace =
        Workspace::new(Config::load(config_directory())).with_sessions(session_directory());
    let served = nvide_ipc::serve(stream, schema::Role::Core, |request| {
        Ok(match request {
            Request::Edit(request) => Response::Viewport(core.apply(request)?),
            Request::Key(request) => Response::View(workspace.key(&request)),
            Request::View(request) => Response::View(workspace.view(&request)),
            Request::Open(request) => Response::View(workspace.open(&request)),
            Request::Language(_) | Request::Git(_) => {
                return Err(schema::RpcError {
                    code: schema::ErrorCode::UnknownMethod,
                    message: "the core asks the language host, not the other way".to_owned(),
                });
            }
        })
    });
    // The UI may be gone without a word, so keep what it did not wait for.
    workspace.store_session();
    Ok(served?)
}

/// Only the user's own directory. A workspace cannot supply configuration (ADR-0024).
fn config_directory() -> Option<PathBuf> {
    user_directory("APPDATA", "XDG_CONFIG_HOME", ".config")
}

/// Sessions belong to this machine, not to the settings that roam (ADR-0028).
fn session_directory() -> Option<PathBuf> {
    let state = user_directory("LOCALAPPDATA", "XDG_STATE_HOME", ".local/state");
    Some(state?.join("sessions"))
}

fn user_directory(windows: &str, unix: &str, below_home: &str) -> Option<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        absolute(windows)
    } else {
        absolute(unix).or_else(|| Some(absolute("HOME")?.join(below_home)))
    };
    Some(base?.join("nvide"))
}

fn endpoint_from_args() -> Option<String> {
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--endpoint" {
            return args.next();
        }
    }
    env::var(nvide_platform_endpoint()).ok()
}

fn nvide_platform_endpoint() -> &'static str {
    "NVIDE_NRPC_ENDPOINT"
}

/// The Phase 0 whole-buffer path, kept for the P0.2 edit benchmark (ADR-0025).
#[derive(Default)]
struct CoreState {
    buffer: RopeBuffer,
}

impl CoreState {
    fn apply(
        &mut self,
        request: schema::EditRequest,
    ) -> Result<schema::ViewportSnapshot, schema::RpcError> {
        let core_received_ns = nvide_platform_clock()?;
        if request.expected_version != self.buffer.version() {
            return Err(invalid_argument(format!(
                "stale buffer version {}; expected {}",
                request.expected_version,
                self.buffer.version()
            )));
        }
        if self.buffer.len_bytes().saturating_add(request.text.len()) > MAX_BUFFER_BYTES {
            return Err(invalid_argument(format!(
                "buffer would exceed {MAX_BUFFER_BYTES} bytes"
            )));
        }
        let at = usize::try_from(request.char_offset)
            .map_err(|_| invalid_argument("character offset exceeds this platform".to_owned()))?;
        let after = at
            .checked_add(request.text.chars().count())
            .ok_or_else(|| invalid_argument("cursor offset overflow".to_owned()))?;
        let outcome = self
            .buffer
            .insert(
                at,
                request.text,
                CursorSnapshot {
                    anchor: at,
                    head: at,
                },
                CursorSnapshot {
                    anchor: after,
                    head: after,
                },
            )
            .map_err(|error| invalid_argument(error.to_string()))?;
        let version_increment_ns = nvide_platform_clock()?;
        Ok(schema::ViewportSnapshot {
            trace_id: request.trace_id,
            version: outcome.version,
            text: self.buffer.text(),
            core_received_ns,
            version_increment_ns,
            viewport_emit_ns: nvide_platform_clock()?,
        })
    }
}

fn nvide_platform_clock() -> Result<u64, schema::RpcError> {
    nvide_ipc::platform_monotonic_ns().map_err(|error| schema::RpcError {
        code: schema::ErrorCode::Internal,
        message: error.to_string(),
    })
}

fn invalid_argument(message: String) -> schema::RpcError {
    schema::RpcError {
        code: schema::ErrorCode::InvalidArgument,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_increment_once_and_reject_stale_versions() -> Result<(), schema::RpcError> {
        let mut core = CoreState::default();
        let first = core.apply(schema::EditRequest {
            trace_id: 1,
            expected_version: 0,
            char_offset: 0,
            text: "a".to_owned(),
            dispatch_ns: 1,
        })?;
        assert_eq!((first.version, first.text.as_str()), (1, "a"));
        assert!(core
            .apply(schema::EditRequest {
                trace_id: 2,
                expected_version: 0,
                char_offset: 1,
                text: "b".to_owned(),
                dispatch_ns: 2,
            })
            .is_err());
        Ok(())
    }

    #[test]
    fn the_largest_buffer_fits_one_payload_and_growth_is_rejected() -> Result<(), schema::RpcError>
    {
        let mut core = CoreState::default();
        let mut request = schema::EditRequest {
            trace_id: 1,
            expected_version: 0,
            char_offset: 0,
            text: "x".repeat(MAX_BUFFER_BYTES),
            dispatch_ns: 1,
        };
        let viewport = core.apply(request.clone())?;
        assert!(schema::encode_viewport(&viewport).len() < nvide_ipc::MAX_PAYLOAD);

        request.expected_version = 1;
        request.text = "y".to_owned();
        assert!(core.apply(request).is_err());
        assert_eq!(core.buffer.version(), 1);
        Ok(())
    }
}
