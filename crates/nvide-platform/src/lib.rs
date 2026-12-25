//! Local process and IPC platform primitives.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const NRPC_ENDPOINT_ENV: &str = "NVIDE_NRPC_ENDPOINT";

/// A new endpoint name for one listener of this process.
pub fn local_endpoint() -> io::Result<String> {
    static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(1);
    let name = format!(
        "nvide-{}-{}",
        std::process::id(),
        NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed)
    );
    if cfg!(windows) {
        return Ok(name);
    }
    let path = env::temp_dir().join(format!("{name}.sock"));
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("temporary IPC path is not UTF-8"))
}

/// Finds another NVide program installed beside the running one.
pub fn sibling_executable(name: &str) -> io::Result<PathBuf> {
    let current = env::current_exe()?;
    let path = current.with_file_name(format!("{name}{}", env::consts::EXE_SUFFIX));
    if path.is_file() {
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("{name} was not found beside {}", current.display()),
    ))
}

/// Holds a file for this process. The system lets go of it even when the process is killed.
pub struct FileLock(#[allow(dead_code)] fs::File);

impl FileLock {
    /// Returns `None` when someone else holds `path`. The file itself stays.
    pub fn try_lock(path: &Path) -> io::Result<Option<Self>> {
        local::try_lock(path).map(|file| file.map(Self))
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod local {
    use std::{
        fs,
        io::{self, Read, Write},
        os::unix::{
            fs::FileTypeExt,
            io::AsRawFd,
            net::{UnixListener, UnixStream},
        },
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    pub fn try_lock(path: &Path) -> io::Result<Option<fs::File>> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // SAFETY: the descriptor belongs to `file`, which is open for the whole call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(file));
        }
        match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            error => Err(error),
        }
    }

    pub struct LocalListener {
        inner: UnixListener,
        path: PathBuf,
    }

    impl LocalListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            let path = Path::new(endpoint);
            let inner = match UnixListener::bind(path) {
                Err(error) if error.kind() == io::ErrorKind::AddrInUse && is_stale(path) => {
                    fs::remove_file(path)?;
                    UnixListener::bind(path)
                }
                result => result,
            }?;
            inner.set_nonblocking(true)?;
            Ok(Self {
                inner,
                path: path.to_owned(),
            })
        }

        pub fn accept(&self) -> io::Result<LocalStream> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match self.inner.accept() {
                    Ok((stream, _)) => return LocalStream::new(stream),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "timed out accepting local socket",
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    /// A killed process leaves its socket file behind; a refused connection proves no listener owns it.
    fn is_stale(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
            && UnixStream::connect(path)
                .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
    }

    impl Drop for LocalListener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub struct LocalStream(UnixStream);

    impl LocalStream {
        pub fn connect(endpoint: &str) -> io::Result<Self> {
            Self::new(UnixStream::connect(endpoint)?)
        }

        pub fn pair() -> io::Result<(Self, Self)> {
            let (left, right) = UnixStream::pair()?;
            Ok((Self::new(left)?, Self::new(right)?))
        }

        fn new(stream: UnixStream) -> io::Result<Self> {
            stream.set_nonblocking(true)?;
            Ok(Self(stream))
        }
    }

    impl Read for LocalStream {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }

    impl Write for LocalStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    pub fn monotonic_ns() -> io::Result<u64> {
        let mut value = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: value points to writable timespec storage for the duration of the call.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut value) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let seconds = u64::try_from(value.tv_sec)
            .map_err(|_| io::Error::other("negative monotonic clock value"))?;
        let nanoseconds = u64::try_from(value.tv_nsec)
            .map_err(|_| io::Error::other("negative monotonic clock value"))?;
        seconds
            .checked_mul(1_000_000_000)
            .and_then(|total| total.checked_add(nanoseconds))
            .ok_or_else(|| io::Error::other("monotonic clock overflow"))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod local {
    use std::{
        fs::File,
        io::{self, Read, Write},
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, RawHandle},
        },
        path::Path,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA,
            ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, ERROR_SHARING_VIOLATION,
            HANDLE, INVALID_HANDLE_VALUE,
        },
        Storage::FileSystem::{
            CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        },
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_NOWAIT,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES,
        },
    };

    pub fn try_lock(path: &Path) -> io::Result<Option<File>> {
        // Sharing nothing makes every other open fail.
        let opened = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path);
        match opened {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub struct LocalListener {
        name: Vec<u16>,
    }

    impl LocalListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            Ok(Self {
                name: pipe_name(endpoint)?,
            })
        }

        pub fn accept(&self) -> io::Result<LocalStream> {
            // SAFETY: the UTF-16 name is NUL-terminated; returned ownership is transferred to File.
            let handle = unsafe {
                CreateNamedPipeW(
                    self.name.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    64 * 1024,
                    5_000,
                    std::ptr::null(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                // SAFETY: handle is a live server pipe and the overlapped pointer is null.
                if unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) } != 0 {
                    break;
                }
                // SAFETY: GetLastError reads thread-local state immediately after ConnectNamedPipe.
                let code = unsafe { GetLastError() };
                if code == ERROR_PIPE_CONNECTED {
                    break;
                }
                if code != ERROR_PIPE_LISTENING && code != ERROR_NO_DATA {
                    // SAFETY: handle is live and has not been transferred.
                    unsafe { CloseHandle(handle) };
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
                if Instant::now() >= deadline {
                    // SAFETY: handle is live and has not been transferred.
                    unsafe { CloseHandle(handle) };
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out accepting local named pipe",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(LocalStream(file_from_handle(handle)))
        }
    }

    pub struct LocalStream(File);

    impl LocalStream {
        pub fn connect(endpoint: &str) -> io::Result<Self> {
            let name = pipe_name(endpoint)?;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                // SAFETY: name is NUL-terminated and all optional pointers are null.
                let handle = unsafe {
                    CreateFileW(
                        name.as_ptr(),
                        FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                        0,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        0,
                    )
                };
                if handle != INVALID_HANDLE_VALUE {
                    if let Err(error) = set_nonblocking(handle) {
                        // SAFETY: handle is live and has not been transferred.
                        unsafe { CloseHandle(handle) };
                        return Err(error);
                    }
                    return Ok(Self(file_from_handle(handle)));
                }
                // SAFETY: GetLastError reads thread-local OS state immediately after CreateFileW.
                let code = unsafe { GetLastError() };
                if code != ERROR_FILE_NOT_FOUND && code != ERROR_PIPE_BUSY {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out connecting to local named pipe",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn pipe_name(endpoint: &str) -> io::Result<Vec<u16>> {
        if endpoint.is_empty() || endpoint.encode_utf16().any(|unit| unit == 0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pipe name",
            ));
        }
        Ok(format!(r"\\.\pipe\{endpoint}")
            .encode_utf16()
            .chain([0])
            .collect())
    }

    fn file_from_handle(handle: HANDLE) -> File {
        // SAFETY: the handle is uniquely owned here and File closes it exactly once.
        unsafe { File::from_raw_handle(handle as RawHandle) }
    }

    fn set_nonblocking(handle: HANDLE) -> io::Result<()> {
        let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
        // SAFETY: handle is a connected named pipe; mode points to a live value.
        if unsafe { SetNamedPipeHandleState(handle, &mode, std::ptr::null(), std::ptr::null()) }
            == 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    impl Read for LocalStream {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if bytes.is_empty() {
                return Ok(0);
            }
            let mut read = 0_u32;
            // SAFETY: the handle and output buffer are valid for this synchronous call.
            if unsafe {
                ReadFile(
                    self.0.as_raw_handle() as HANDLE,
                    bytes.as_mut_ptr(),
                    u32::try_from(bytes.len()).unwrap_or(u32::MAX),
                    &mut read,
                    std::ptr::null_mut(),
                )
            } != 0
            {
                return Ok(read as usize);
            }
            // SAFETY: GetLastError reads thread-local state immediately after ReadFile.
            match unsafe { GetLastError() } {
                ERROR_NO_DATA => Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "local named-pipe read would block",
                )),
                ERROR_BROKEN_PIPE => Ok(0),
                code => Err(io::Error::from_raw_os_error(code as i32)),
            }
        }
    }

    impl Write for LocalStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.is_empty() {
                return Ok(0);
            }
            match self.0.write(bytes) {
                Ok(0) => Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "local named-pipe write would block",
                )),
                Ok(written) => Ok(written),
                // Unlike ReadFile, WriteFile reports ERROR_NO_DATA when the peer closed the pipe.
                Err(error) => Err(error),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub fn monotonic_ns() -> io::Result<u64> {
        let mut counter = 0_i64;
        let mut frequency = 0_i64;
        // SAFETY: both pointers reference writable i64 storage for these calls.
        if unsafe { QueryPerformanceCounter(&mut counter) } == 0
            || unsafe { QueryPerformanceFrequency(&mut frequency) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if counter < 0 || frequency <= 0 {
            return Err(io::Error::other("invalid performance counter"));
        }
        let nanoseconds = (counter as u128)
            .checked_mul(1_000_000_000)
            .ok_or_else(|| io::Error::other("monotonic clock overflow"))?
            / frequency as u128;
        u64::try_from(nanoseconds).map_err(|_| io::Error::other("monotonic clock overflow"))
    }
}

pub use local::{monotonic_ns, LocalListener, LocalStream};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    #[cfg(windows)]
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    #[test]
    fn local_stream_pair_roundtrips() -> std::io::Result<()> {
        let (mut left, mut right) = LocalStream::pair()?;
        left.write_all(b"nrpc")?;
        let mut bytes = [0; 4];
        right.read_exact(&mut bytes)?;
        assert_eq!(&bytes, b"nrpc");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn bind_replaces_only_a_stale_socket() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("nvp-{}.sock", std::process::id()));
        let endpoint = path
            .to_str()
            .ok_or_else(|| std::io::Error::other("test IPC path is not UTF-8"))?;
        // Dropping a std listener keeps its file, as a killed process does.
        drop(std::os::unix::net::UnixListener::bind(&path)?);
        let live = LocalListener::bind(endpoint)?;
        assert!(LocalListener::bind(endpoint).is_err());
        assert!(path.exists());
        drop(live);

        std::fs::write(&path, b"not a socket")?;
        assert!(LocalListener::bind(endpoint).is_err());
        assert_eq!(std::fs::read(&path)?, b"not a socket");
        std::fs::remove_file(&path)
    }

    #[cfg(windows)]
    #[test]
    fn named_pipe_write_reports_a_closed_peer() -> std::io::Result<()> {
        let endpoint = format!("nvide-platform-closed-{}", std::process::id());
        let listener = LocalListener::bind(&endpoint)?;
        let server = std::thread::spawn(move || listener.accept());
        let client = LocalStream::connect(&endpoint)?;
        let mut server = server
            .join()
            .map_err(|_| std::io::Error::other("server thread panicked"))??;
        drop(client);
        let Err(error) = server.write_all(b"nrpc") else {
            return Err(std::io::Error::other("write to a closed pipe succeeded"));
        };
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn named_pipe_full_buffer_would_block() -> std::io::Result<()> {
        let endpoint = format!("nvide-platform-full-{}", std::process::id());
        let listener = LocalListener::bind(&endpoint)?;
        let server = std::thread::spawn(move || listener.accept());
        let _client = LocalStream::connect(&endpoint)?;
        let mut server = server
            .join()
            .map_err(|_| std::io::Error::other("server thread panicked"))??;
        let mut written = 0;
        while written < 16 * 1024 * 1024 {
            match server.write(&[0; 4096]) {
                Ok(count) => written += count,
                Err(error) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
                    return Ok(());
                }
            }
        }
        Err(std::io::Error::other("an unread pipe never filled"))
    }

    #[cfg(windows)]
    #[test]
    fn named_pipe_read_is_nonblocking() -> std::io::Result<()> {
        let endpoint = format!("nvide-platform-nonblocking-{}", std::process::id());
        let listener = LocalListener::bind(&endpoint)?;
        let reader = std::thread::spawn(move || -> std::io::Result<()> {
            let mut stream = listener.accept()?;
            let mut byte = [0];
            let error = match stream.read(&mut byte) {
                Err(error) => error,
                Ok(_) => return Err(std::io::Error::other("idle read blocked or returned data")),
            };
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            Ok(())
        });
        let _client = LocalStream::connect(&endpoint)?;
        reader
            .join()
            .map_err(|_| std::io::Error::other("reader thread panicked"))??;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn named_pipe_flush_does_not_wait_for_peer_read() -> std::io::Result<()> {
        let endpoint = format!("nvide-platform-flush-{}", std::process::id());
        let listener = LocalListener::bind(&endpoint)?;
        let writer = std::thread::spawn(move || -> std::io::Result<Duration> {
            let mut stream = listener.accept()?;
            stream.write_all(b"nrpc")?;
            let started = Instant::now();
            stream.flush()?;
            Ok(started.elapsed())
        });
        let client = LocalStream::connect(&endpoint)?;
        std::thread::sleep(Duration::from_millis(100));
        drop(client);
        let elapsed = writer
            .join()
            .map_err(|_| std::io::Error::other("writer thread panicked"))??;
        assert!(elapsed < Duration::from_millis(50));
        Ok(())
    }
}
