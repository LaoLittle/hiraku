//! Cross-platform framed local IPC transport.
//!
//! - Unix (`unix`): domain sockets (`UnixListener` / `UnixStream`) with length-prefixed
//!   JSON framing (`u32 LE` + UTF-8 JSON bytes) plus `SCM_RIGHTS` file descriptor passing.
//! - Windows (`windows`): native local Named Pipes (`\\.\pipe\hiraku-ipc-<pid>-<uuid>`)
//!   with overlapped full-duplex I/O, `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE`,
//!   length-prefixed JSON framing, and token verification during
//!   [`crate::protocol::HostToRunner::Hello`].

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

cfg_select! {
    unix => {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::time::Instant;
    },
    windows => {
        use windows_pipe::{WindowsPipeServer, WindowsPipeStream};
    },
    _ => {}
}

use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::IpcError;

/// Hard upper bound for a single IPC message payload (64 MiB — accommodates large VFS overlays).
pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Required prefix for local Windows named pipes (rejects remote UNC paths like `\\host\pipe\...`).
const WINDOWS_NAMED_PIPE_PREFIX: &str = r"\\.\pipe\";

/// Maximum number of Unix file descriptors attached to a single `SCM_RIGHTS` message.
#[cfg(unix)]
const MAX_SCM_RIGHTS_FDS: usize = 16;

/// Generates a cryptographically random authentication token for [`crate::protocol::HostToRunner::Hello`].
pub fn generate_auth_token() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Validates that `pipe_path` is a well-formed local Windows named pipe path (`\\.\pipe\<name>`).
fn validate_windows_named_pipe(pipe_path: &str) -> Result<(), IpcError> {
    let Some(name) = pipe_path.strip_prefix(WINDOWS_NAMED_PIPE_PREFIX) else {
        return Err(IpcError::InvalidEndpoint(format!(
            "Windows named pipe endpoint must start with '{WINDOWS_NAMED_PIPE_PREFIX}', got '{pipe_path}'"
        )));
    };
    if name.is_empty() || name.contains('\0') || name.contains('\\') || name.contains('/') {
        return Err(IpcError::InvalidEndpoint(format!(
            "invalid Windows named pipe name in '{pipe_path}'"
        )));
    }
    Ok(())
}

/// Address of a local IPC server endpoint, serializable as a single CLI argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcEndpoint {
    /// Local Unix domain socket path (`unix:<path>`).
    UnixSocket(PathBuf),
    /// Local Windows named pipe path (`pipe:\\.\pipe\<name>`).
    WindowsNamedPipe(String),
}

impl IpcEndpoint {
    /// Formats this endpoint for passing via `--engine-ipc <arg>`.
    pub fn to_cli_arg(&self) -> String {
        match self {
            Self::UnixSocket(path) => format!("unix:{}", path.display()),
            Self::WindowsNamedPipe(pipe_path) => format!("pipe:{pipe_path}"),
        }
    }

    /// Parses an endpoint produced by [`Self::to_cli_arg`].
    pub fn from_cli_arg(raw: &str) -> Result<Self, IpcError> {
        if let Some(path) = raw.strip_prefix("unix:") {
            if path.is_empty() {
                return Err(IpcError::InvalidEndpoint(raw.to_string()));
            }
            Ok(Self::UnixSocket(PathBuf::from(path)))
        } else if let Some(pipe_path) = raw.strip_prefix("pipe:") {
            validate_windows_named_pipe(pipe_path)?;
            Ok(Self::WindowsNamedPipe(pipe_path.to_string()))
        } else {
            Err(IpcError::InvalidEndpoint(raw.to_string()))
        }
    }
}

impl fmt::Display for IpcEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_cli_arg())
    }
}

/// Cross-platform container for ancillary file descriptors received alongside an IPC message.
///
/// On Unix, wraps `Vec<OwnedFd>` transferred via `SCM_RIGHTS`. On non-Unix platforms it is
/// always empty, allowing callers to share identical signatures across operating systems.
#[derive(Debug, Default)]
pub struct ImportedFds {
    #[cfg(unix)]
    fds: Vec<OwnedFd>,
}

impl ImportedFds {
    /// Creates an empty descriptor set.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Returns the number of received file descriptors.
    pub fn len(&self) -> usize {
        cfg_select! {
            unix => { self.fds.len() },
            _ => { 0 }
        }
    }

    /// Returns `true` if no file descriptors were attached.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Borrows the received Unix file descriptors.
    #[cfg(unix)]
    pub fn as_slice(&self) -> &[OwnedFd] {
        &self.fds
    }

    /// Returns the descriptor at `index`, if present.
    #[cfg(unix)]
    pub fn get(&self, index: usize) -> Option<&OwnedFd> {
        self.fds.get(index)
    }

    /// Consumes the container and returns the owned Unix file descriptors.
    #[cfg(unix)]
    pub fn into_vec(self) -> Vec<OwnedFd> {
        self.fds
    }
}

#[cfg(unix)]
impl From<Vec<OwnedFd>> for ImportedFds {
    fn from(fds: Vec<OwnedFd>) -> Self {
        Self { fds }
    }
}

/// Local IPC server bound on a unique Unix socket (Unix) or local Named Pipe (Windows).
///
/// Automatically cleans up the Unix socket file or unaccepted Windows named pipe on drop.
pub struct IpcServer {
    endpoint: IpcEndpoint,
    #[cfg(unix)]
    listener: UnixListener,
    #[cfg(unix)]
    socket_path: Option<PathBuf>,
    #[cfg(windows)]
    listener: WindowsPipeServer,
}

impl IpcServer {
    /// Binds a new local IPC server on a unique, user-local endpoint.
    pub fn bind_local() -> Result<Self, IpcError> {
        cfg_select! {
            unix => {
                let filename = format!(
                    "hiraku-ipc-{}-{}.sock",
                    std::process::id(),
                    Uuid::new_v4().simple()
                );
                let path = std::env::temp_dir().join(filename);
                if path.exists() {
                    let _ = std::fs::remove_file(&path);
                }
                let listener = UnixListener::bind(&path)?;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                Ok(Self {
                    endpoint: IpcEndpoint::UnixSocket(path.clone()),
                    listener,
                    socket_path: Some(path),
                })
            },
            windows => {
                let pipe_name = format!(
                    "{WINDOWS_NAMED_PIPE_PREFIX}hiraku-ipc-{}-{}",
                    std::process::id(),
                    Uuid::new_v4().simple()
                );
                let listener = WindowsPipeServer::bind(&pipe_name)?;
                Ok(Self {
                    endpoint: IpcEndpoint::WindowsNamedPipe(pipe_name),
                    listener,
                })
            },
            _ => {
                Err(IpcError::UnsupportedEndpoint("local IPC server".into()))
            }
        }
    }

    /// Returns the endpoint address that clients should connect to.
    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Configures whether [`Self::accept`] blocks waiting for an incoming connection.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        cfg_select! {
            unix => {
                self.listener.set_nonblocking(nonblocking)?;
                Ok(())
            },
            windows => {
                self.listener.set_nonblocking(nonblocking);
                Ok(())
            },
            _ => {
                let _ = nonblocking;
                Err(IpcError::UnsupportedEndpoint("local IPC set_nonblocking".into()))
            }
        }
    }

    /// Accepts the next incoming client connection.
    ///
    /// When the server is non-blocking and no client is ready yet, returns an [`IpcError::Io`]
    /// with [`io::ErrorKind::WouldBlock`].
    pub fn accept(&self) -> Result<IpcConnection, IpcError> {
        cfg_select! {
            unix => {
                let (stream, _addr) = self.listener.accept()?;
                configure_unix_stream(&stream);
                Ok(IpcConnection::from_unix(stream))
            },
            windows => {
                let timeout = if self.listener.is_nonblocking() {
                    Some(Duration::ZERO)
                } else {
                    None
                };
                let stream = self.listener.accept_timeout(timeout)?;
                Ok(IpcConnection::from_windows(stream))
            },
            _ => {
                Err(IpcError::UnsupportedEndpoint("local IPC accept".into()))
            }
        }
    }

    /// Accepts the next incoming client connection, waiting up to `timeout`.
    ///
    /// - `None` waits indefinitely for a client to connect.
    /// - `Some(Duration::ZERO)` polls immediately and returns `WouldBlock` if no client is ready.
    /// - `Some(dur)` waits up to `dur` and returns `TimedOut` if no client connects in time.
    pub fn accept_timeout(&self, timeout: Option<Duration>) -> Result<IpcConnection, IpcError> {
        cfg_select! {
            unix => {
                let deadline = timeout.map(|dur| Instant::now() + dur);
                let is_zero = timeout == Some(Duration::ZERO);
                loop {
                    let poll_ms = match deadline {
                        None => -1,
                        Some(_) if is_zero => 0,
                        Some(dl) => {
                            let now = Instant::now();
                            if now >= dl {
                                return Err(IpcError::Io(io::Error::from(io::ErrorKind::TimedOut)));
                            }
                            let remaining_ms = dl.saturating_duration_since(now).as_millis().max(1);
                            remaining_ms.min(i32::MAX as u128) as libc::c_int
                        }
                    };

                    let mut pfd = libc::pollfd {
                        fd: self.listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let ret = unsafe { libc::poll(&raw mut pfd, 1, poll_ms) };
                    if ret < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(IpcError::Io(err));
                    }
                    if ret == 0 {
                        let kind = if is_zero {
                            io::ErrorKind::WouldBlock
                        } else {
                            io::ErrorKind::TimedOut
                        };
                        return Err(IpcError::Io(io::Error::from(kind)));
                    }

                    match self.listener.accept() {
                        Ok((stream, _addr)) => {
                            configure_unix_stream(&stream);
                            return Ok(IpcConnection::from_unix(stream));
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err)
                            if err.kind() == io::ErrorKind::WouldBlock && !is_zero =>
                        {
                            continue;
                        }
                        Err(err) => return Err(IpcError::Io(err)),
                    }
                }
            },
            windows => {
                let stream = self.listener.accept_timeout(timeout)?;
                Ok(IpcConnection::from_windows(stream))
            },
            _ => {
                let _ = timeout;
                Err(IpcError::UnsupportedEndpoint("local IPC accept_timeout".into()))
            }
        }
    }

    /// Non-blocking accept helper that returns `Ok(None)` on `WouldBlock`.
    pub fn try_accept(&self) -> Result<Option<IpcConnection>, IpcError> {
        match self.accept() {
            Ok(conn) => Ok(Some(conn)),
            Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err),
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(path) = self.socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Partial-read-safe state for incremental frame decoding (works identically in blocking and
/// non-blocking modes).
#[derive(Default)]
struct FrameDecoder {
    header: [u8; 4],
    header_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
    expected_len: Option<usize>,
    #[cfg(unix)]
    pending_fds: Vec<OwnedFd>,
}

impl FrameDecoder {
    fn reset(&mut self) -> (Vec<u8>, ImportedFds) {
        self.header_read = 0;
        self.payload_read = 0;
        self.expected_len = None;
        let payload = std::mem::take(&mut self.payload);
        let fds = cfg_select! {
            unix => { ImportedFds::from(std::mem::take(&mut self.pending_fds)) },
            _ => { ImportedFds::empty() }
        };
        (payload, fds)
    }
}

/// Bidirectional framed local IPC connection.
pub struct IpcConnection {
    #[cfg(unix)]
    stream: UnixStream,
    #[cfg(windows)]
    stream: WindowsPipeStream,
    decoder: FrameDecoder,
}

impl IpcConnection {
    #[cfg(unix)]
    fn from_unix(stream: UnixStream) -> Self {
        Self {
            stream,
            decoder: FrameDecoder::default(),
        }
    }

    #[cfg(windows)]
    fn from_windows(stream: WindowsPipeStream) -> Self {
        Self {
            stream,
            decoder: FrameDecoder::default(),
        }
    }

    /// Connects to a local [`IpcServer`] at `endpoint`.
    pub fn connect(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
        match endpoint {
            IpcEndpoint::UnixSocket(path) => {
                cfg_select! {
                    unix => {
                        let stream = UnixStream::connect(path)?;
                        configure_unix_stream(&stream);
                        Ok(Self::from_unix(stream))
                    },
                    _ => {
                        Err(IpcError::UnsupportedEndpoint(format!("unix:{}", path.display())))
                    }
                }
            }
            IpcEndpoint::WindowsNamedPipe(pipe_path) => {
                validate_windows_named_pipe(pipe_path)?;
                cfg_select! {
                    windows => {
                        let stream = WindowsPipeStream::connect(pipe_path)?;
                        Ok(Self::from_windows(stream))
                    },
                    _ => {
                        Err(IpcError::UnsupportedEndpoint(format!("pipe:{pipe_path}")))
                    }
                }
            }
        }
    }

    /// Configures read timeout on the underlying transport.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
        cfg_select! {
            unix => {
                self.stream.set_read_timeout(timeout)?;
                Ok(())
            },
            windows => {
                self.stream.set_read_timeout(timeout)
            },
            _ => {
                let _ = timeout;
                Err(IpcError::UnsupportedEndpoint("set_read_timeout".into()))
            }
        }
    }

    /// Configures write timeout on the underlying transport.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
        cfg_select! {
            unix => {
                self.stream.set_write_timeout(timeout)?;
                Ok(())
            },
            windows => {
                self.stream.set_write_timeout(timeout)
            },
            _ => {
                let _ = timeout;
                Err(IpcError::UnsupportedEndpoint("set_write_timeout".into()))
            }
        }
    }

    /// Switches the underlying transport between blocking and non-blocking modes.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        cfg_select! {
            unix => {
                self.stream.set_nonblocking(nonblocking)?;
                Ok(())
            },
            windows => {
                self.stream.set_nonblocking(nonblocking);
                Ok(())
            },
            _ => {
                let _ = nonblocking;
                Err(IpcError::UnsupportedEndpoint("set_nonblocking".into()))
            }
        }
    }

    /// Creates an independent handle to the same underlying OS transport (e.g. for split
    /// reader/writer threads).
    pub fn try_clone(&self) -> Result<Self, IpcError> {
        cfg_select! {
            unix => {
                let cloned = self.stream.try_clone()?;
                Ok(Self::from_unix(cloned))
            },
            windows => {
                let cloned = self.stream.try_clone()?;
                Ok(Self::from_windows(cloned))
            },
            _ => {
                Err(IpcError::UnsupportedEndpoint("clone IPC transport".into()))
            }
        }
    }

    /// Sends a length-prefixed JSON message.
    pub fn send_message<T: Serialize>(&mut self, msg: &T) -> Result<(), IpcError> {
        let payload = serde_json::to_vec(msg)?;
        if payload.len() > MAX_IPC_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                size: payload.len(),
                max: MAX_IPC_FRAME_BYTES,
            });
        }
        let header = (payload.len() as u32).to_le_bytes();
        self.write_all_retry(&header)?;
        self.write_all_retry(&payload)?;
        Ok(())
    }

    /// Sends a length-prefixed JSON message along with Unix `SCM_RIGHTS` file descriptors.
    #[cfg(unix)]
    pub fn send_message_with_fds<T: Serialize>(
        &mut self,
        msg: &T,
        fds: &[RawFd],
    ) -> Result<(), IpcError> {
        if fds.is_empty() {
            return self.send_message(msg);
        }
        if fds.len() > MAX_SCM_RIGHTS_FDS {
            return Err(IpcError::Protocol(format!(
                "cannot attach {} FDs (max {MAX_SCM_RIGHTS_FDS})",
                fds.len()
            )));
        }
        let payload = serde_json::to_vec(msg)?;
        if payload.len() > MAX_IPC_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                size: payload.len(),
                max: MAX_IPC_FRAME_BYTES,
            });
        }
        let header = (payload.len() as u32).to_le_bytes();
        let sent = send_bytes_with_fds(self.stream.as_raw_fd(), &header, fds)?;
        if sent < header.len() {
            self.write_all_retry(&header[sent..])?;
        }
        self.write_all_retry(&payload)?;
        Ok(())
    }

    /// Blocks until the next framed JSON message arrives (discarding any attached FDs).
    pub fn recv_message<T: DeserializeOwned>(&mut self) -> Result<T, IpcError> {
        let (msg, _fds) = self.recv_message_and_fds()?;
        Ok(msg)
    }

    /// Blocks until the next framed JSON message arrives, returning any Unix `SCM_RIGHTS` FDs.
    #[cfg(unix)]
    pub fn recv_message_with_fds<T: DeserializeOwned>(
        &mut self,
    ) -> Result<(T, Vec<OwnedFd>), IpcError> {
        let (msg, fds) = self.recv_message_and_fds()?;
        Ok((msg, fds.into_vec()))
    }

    /// Cross-platform blocking receive returning the decoded message and any ancillary FDs.
    pub fn recv_message_and_fds<T: DeserializeOwned>(
        &mut self,
    ) -> Result<(T, ImportedFds), IpcError> {
        let (payload, fds) = self.read_frame(false)?.ok_or(IpcError::Disconnected)?;
        let msg = serde_json::from_slice(&payload)?;
        Ok((msg, fds))
    }

    /// Non-blocking receive returning `Ok(None)` when no complete frame is available yet.
    ///
    /// Partial reads are buffered internally, so subsequent calls resume cleanly without
    /// corrupting frame boundaries.
    pub fn try_recv_message<T: DeserializeOwned>(&mut self) -> Result<Option<T>, IpcError> {
        Ok(self.try_recv_message_and_fds()?.map(|(msg, _fds)| msg))
    }

    /// Non-blocking receive returning `Ok(None)` when no complete frame is available yet,
    /// along with any Unix `SCM_RIGHTS` FDs attached to the frame.
    #[cfg(unix)]
    pub fn try_recv_message_with_fds<T: DeserializeOwned>(
        &mut self,
    ) -> Result<Option<(T, Vec<OwnedFd>)>, IpcError> {
        Ok(self
            .try_recv_message_and_fds()?
            .map(|(msg, fds)| (msg, fds.into_vec())))
    }

    /// Cross-platform non-blocking receive returning the decoded message and any ancillary FDs.
    pub fn try_recv_message_and_fds<T: DeserializeOwned>(
        &mut self,
    ) -> Result<Option<(T, ImportedFds)>, IpcError> {
        let Some((payload, fds)) = self.read_frame(true)? else {
            return Ok(None);
        };
        let msg = serde_json::from_slice(&payload)?;
        Ok(Some((msg, fds)))
    }

    fn write_all_retry(&mut self, mut buf: &[u8]) -> Result<(), IpcError> {
        while !buf.is_empty() {
            cfg_select! {
                unix => {
                    match self.stream.write(buf) {
                        Ok(0) => return Err(IpcError::Disconnected),
                        Ok(n) => buf = &buf[n..],
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => return Err(IpcError::Io(err)),
                    }
                },
                windows => {
                    match self.stream.write_chunk(buf)? {
                        0 => return Err(IpcError::Disconnected),
                        n => buf = &buf[n..],
                    }
                },
                _ => {
                    return Err(IpcError::UnsupportedEndpoint("write IPC frame".into()));
                }
            }
        }
        Ok(())
    }

    fn read_frame(
        &mut self,
        allow_would_block: bool,
    ) -> Result<Option<(Vec<u8>, ImportedFds)>, IpcError> {
        // 1. Finish reading the 4-byte LE payload length header.
        while self.decoder.expected_len.is_none() {
            let remaining = &mut self.decoder.header[self.decoder.header_read..];
            let chunk = cfg_select! {
                unix => {
                    read_chunk_unix(
                        &self.stream,
                        remaining,
                        &mut self.decoder.pending_fds,
                        allow_would_block,
                    )?
                },
                windows => {
                    self.stream.read_chunk(remaining, allow_would_block)?
                },
                _ => {
                    return Err(IpcError::UnsupportedEndpoint("read IPC frame".into()))
                }
            };
            match chunk {
                None => return Ok(None),
                Some(0) => return Err(IpcError::Disconnected),
                Some(n) => {
                    self.decoder.header_read += n;
                    if self.decoder.header_read == 4 {
                        let len = u32::from_le_bytes(self.decoder.header) as usize;
                        if len > MAX_IPC_FRAME_BYTES {
                            self.decoder.reset();
                            return Err(IpcError::FrameTooLarge {
                                size: len,
                                max: MAX_IPC_FRAME_BYTES,
                            });
                        }
                        self.decoder.payload = vec![0u8; len];
                        self.decoder.payload_read = 0;
                        self.decoder.expected_len = Some(len);
                    }
                }
            }
        }

        // 2. Finish reading the payload bytes.
        let expected_len = self.decoder.expected_len.unwrap_or(0);
        while self.decoder.payload_read < expected_len {
            let remaining = &mut self.decoder.payload[self.decoder.payload_read..expected_len];
            let chunk = cfg_select! {
                unix => {
                    read_chunk_unix(
                        &self.stream,
                        remaining,
                        &mut self.decoder.pending_fds,
                        allow_would_block,
                    )?
                },
                windows => {
                    self.stream.read_chunk(remaining, allow_would_block)?
                },
                _ => {
                    return Err(IpcError::UnsupportedEndpoint("read IPC frame".into()))
                }
            };
            match chunk {
                None => return Ok(None),
                Some(0) => return Err(IpcError::Disconnected),
                Some(n) => {
                    self.decoder.payload_read += n;
                }
            }
        }

        Ok(Some(self.decoder.reset()))
    }
}

// Compile-time guarantee that `IpcServer` and `IpcConnection` can move across threads on all targets.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<IpcServer>();
    assert_send::<IpcConnection>();
};

#[cfg(unix)]
fn read_chunk_unix(
    stream: &UnixStream,
    buf: &mut [u8],
    pending_fds: &mut Vec<OwnedFd>,
    allow_would_block: bool,
) -> Result<Option<usize>, IpcError> {
    let fd = stream.as_raw_fd();
    loop {
        match recv_bytes_with_fds(fd, buf, pending_fds) {
            Ok(n) => return Ok(Some(n)),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if allow_would_block && err.kind() == io::ErrorKind::WouldBlock => {
                return Ok(None);
            }
            Err(err) => return Err(IpcError::Io(err)),
        }
    }
}

#[cfg(unix)]
fn configure_unix_stream(stream: &UnixStream) {
    // Prevent SIGPIPE from killing the host or runner if the peer crashes mid-write.
    cfg_select! {
        target_os = "macos" => {
            unsafe {
                let on: libc::c_int = 1;
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_NOSIGPIPE,
                    (&raw const on).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        },
        _ => {
            let _ = stream;
        }
    }
}

#[cfg(unix)]
fn send_bytes_with_fds(sock_fd: RawFd, data: &[u8], fds: &[RawFd]) -> Result<usize, IpcError> {
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };

    let fds_bytes = std::mem::size_of_val(fds);
    let cmsg_space = unsafe { libc::CMSG_SPACE(fds_bytes as libc::c_uint) } as usize;
    let mut cmsg_buf = vec![0u64; cmsg_space.div_ceil(std::mem::size_of::<u64>())];

    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &raw mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_space as _;

    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
        if cmsg.is_null() {
            return Err(IpcError::Protocol(
                "CMSG_FIRSTHDR returned null while building SCM_RIGHTS".to_string(),
            ));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(fds_bytes as libc::c_uint) as _;
        std::ptr::copy_nonoverlapping(
            fds.as_ptr().cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            fds_bytes,
        );
    }

    let flags = cfg_select! {
        target_os = "linux" => { libc::MSG_NOSIGNAL },
        _ => { 0 }
    };

    loop {
        let ret = unsafe { libc::sendmsg(sock_fd, &raw const msg, flags) };
        if ret < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(IpcError::Io(err));
        }
        if ret == 0 {
            return Err(IpcError::Disconnected);
        }
        return Ok(ret as usize);
    }
}

#[cfg(unix)]
fn recv_bytes_with_fds(
    sock_fd: RawFd,
    buf: &mut [u8],
    out_fds: &mut Vec<OwnedFd>,
) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };

    let fds_max_bytes = MAX_SCM_RIGHTS_FDS * std::mem::size_of::<RawFd>();
    let cmsg_space = unsafe { libc::CMSG_SPACE(fds_max_bytes as libc::c_uint) } as usize;
    let mut cmsg_buf = vec![0u64; cmsg_space.div_ceil(std::mem::size_of::<u64>())];

    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &raw mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_space as _;

    let flags = cfg_select! {
        target_os = "linux" => { libc::MSG_CMSG_CLOEXEC },
        _ => { 0 }
    };

    let ret = unsafe { libc::recvmsg(sock_fd, &raw mut msg, flags) };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }

    if ret > 0 && msg.msg_controllen > 0 {
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let header_len = libc::CMSG_LEN(0) as usize;
                    let total_len = (*cmsg).cmsg_len as usize;
                    if total_len > header_len {
                        let data_len = total_len - header_len;
                        let count = data_len / std::mem::size_of::<RawFd>();
                        let data_ptr = libc::CMSG_DATA(cmsg);
                        for i in 0..count {
                            let mut raw_fd: RawFd = 0;
                            std::ptr::copy_nonoverlapping(
                                data_ptr.add(i * std::mem::size_of::<RawFd>()),
                                (&raw mut raw_fd).cast::<u8>(),
                                std::mem::size_of::<RawFd>(),
                            );
                            if raw_fd >= 0 {
                                cfg_select! {
                                    target_os = "linux" => {},
                                    _ => {
                                        let _ = libc::fcntl(raw_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                                    }
                                }
                                out_fds.push(OwnedFd::from_raw_fd(raw_fd));
                            }
                        }
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&raw const msg, cmsg);
            }
        }
    }

    Ok(ret as usize)
}

#[cfg(any(windows, test))]
fn encode_timeout_nanos(timeout: Option<Duration>, kind: &'static str) -> Result<u64, IpcError> {
    match timeout {
        None => Ok(0),
        Some(dur) if dur.is_zero() => Err(IpcError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("cannot set a 0 duration {kind} timeout"),
        ))),
        Some(dur) => Ok(dur.as_nanos().min(u128::from(u64::MAX)) as u64),
    }
}

#[cfg(any(windows, test))]
fn decode_timeout_nanos(nanos: u64) -> Option<Duration> {
    if nanos == 0 {
        None
    } else {
        Some(Duration::from_nanos(nanos))
    }
}

#[cfg(windows)]
mod windows_pipe {
    use std::io;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING,
        ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, ERROR_SEM_TIMEOUT, GENERIC_READ,
        GENERIC_WRITE, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe, WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, INFINITE, WaitForSingleObject,
    };
    use windows_core::PCWSTR;

    use crate::error::IpcError;

    /// Kernel inbound/outbound pipe buffer size (64 KiB).
    const WINDOWS_PIPE_BUFFER_BYTES: u32 = 64 * 1024;

    /// Maximum time `IpcConnection::connect` retries `WaitNamedPipeW` on `ERROR_PIPE_BUSY`.
    const WINDOWS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

    /// Upper bound per Win32 `ReadFile`/`WriteFile` call (well below `u32::MAX`).
    const WINDOWS_MAX_IO_CHUNK: usize = 16 * 1024 * 1024;

    /// RAII wrapper around a Win32 kernel `HANDLE` that closes it on drop.
    struct OwnedHandle(HANDLE);

    // SAFETY: Win32 kernel handles (`HANDLE`) are process-global opaque identifiers that can
    // safely be transferred between threads and referenced across threads when operations use
    // independent `OVERLAPPED` structures.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl OwnedHandle {
        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Extracts the underlying `WIN32_ERROR` from a `windows_core::Error` created via
    /// `HRESULT_FROM_WIN32` (`0x8007_xxxx`).
    fn win32_code_from_error(err: &windows_core::Error) -> Option<WIN32_ERROR> {
        let hr = err.code().0 as u32;
        if (hr & 0xFFFF_0000) == 0x8007_0000 {
            Some(WIN32_ERROR(hr & 0xFFFF))
        } else {
            None
        }
    }

    /// Converts a `windows_core::Error` into `std::io::Error` preserving the native Win32 error
    /// code so `io::Error::kind()` reflects standard OS error kinds.
    fn io_error_from_win(err: windows_core::Error) -> io::Error {
        if let Some(code) = win32_code_from_error(&err) {
            io::Error::from_raw_os_error(code.0 as i32)
        } else {
            io::Error::from(err)
        }
    }

    fn is_pipe_closed_code(code: WIN32_ERROR) -> bool {
        matches!(
            code,
            ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA
        )
    }

    fn is_pipe_closed_io(err: &io::Error) -> bool {
        err.raw_os_error()
            .is_some_and(|raw| is_pipe_closed_code(WIN32_ERROR(raw as u32)))
    }

    fn duration_to_wait_ms(timeout: Option<Duration>) -> u32 {
        match timeout {
            None => INFINITE,
            Some(dur) if dur.is_zero() => 0,
            Some(dur) => {
                let ms = dur.as_millis().max(1);
                if ms >= u128::from(INFINITE) {
                    INFINITE - 1
                } else {
                    ms as u32
                }
            }
        }
    }

    fn create_manual_reset_event() -> Result<OwnedHandle, IpcError> {
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|err| IpcError::Io(io_error_from_win(err)))?;
        Ok(OwnedHandle(handle))
    }

    /// Waits for an in-flight overlapped Win32 I/O operation up to `wait_ms` milliseconds.
    ///
    /// On timeout or wait failure, cancels this exact `OVERLAPPED` request via `CancelIoEx`
    /// and synchronously drains completion with `GetOverlappedResult(..., true)` before
    /// returning so the kernel never writes to freed stack/buffer memory.
    ///
    /// Returns:
    /// - `Ok(Some(bytes))` if the operation completed (including when it won the race against
    ///   cancellation).
    /// - `Ok(None)` if the wait timed out and the request was cancelled (`ERROR_OPERATION_ABORTED`).
    /// - `Err(io::Error)` on any other Win32 error.
    fn wait_overlapped(
        handle: HANDLE,
        overlapped: &OVERLAPPED,
        event: HANDLE,
        wait_ms: u32,
    ) -> io::Result<Option<u32>> {
        let wait_result = unsafe { WaitForSingleObject(event, wait_ms) };
        if wait_result == WAIT_OBJECT_0 {
            let mut transferred = 0u32;
            unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, true) }
                .map_err(io_error_from_win)?;
            return Ok(Some(transferred));
        }

        if wait_result == WAIT_TIMEOUT {
            // Cancel only this specific overlapped I/O request and wait until the kernel
            // finishes unwinding the IRP before returning and dropping `overlapped` / buffer.
            let _ = unsafe { CancelIoEx(handle, Some(overlapped)) };
            let mut transferred = 0u32;
            match unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, true) } {
                Ok(()) => return Ok(Some(transferred)),
                Err(err) if win32_code_from_error(&err) == Some(ERROR_OPERATION_ABORTED) => {
                    return Ok(None);
                }
                Err(err) => return Err(io_error_from_win(err)),
            }
        }

        let wait_err = io::Error::last_os_error();
        let _ = unsafe { CancelIoEx(handle, Some(overlapped)) };
        let mut ignored = 0u32;
        let _ = unsafe { GetOverlappedResult(handle, overlapped, &mut ignored, true) };
        Err(wait_err)
    }

    fn create_named_pipe(wide_name: &[u16]) -> Result<OwnedHandle, IpcError> {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                WINDOWS_PIPE_BUFFER_BYTES,
                WINDOWS_PIPE_BUFFER_BYTES,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }
        Ok(OwnedHandle(handle))
    }

    pub(super) struct WindowsPipeServer {
        wide_name: Vec<u16>,
        pending_pipe: Mutex<Option<OwnedHandle>>,
        nonblocking: AtomicBool,
    }

    impl WindowsPipeServer {
        pub(super) fn bind(pipe_name: &str) -> Result<Self, IpcError> {
            let wide_name = encode_wide_null(pipe_name);
            let pipe = create_named_pipe(&wide_name)?;
            Ok(Self {
                wide_name,
                pending_pipe: Mutex::new(Some(pipe)),
                nonblocking: AtomicBool::new(false),
            })
        }

        pub(super) fn set_nonblocking(&self, nonblocking: bool) {
            self.nonblocking.store(nonblocking, Ordering::Release);
        }

        pub(super) fn is_nonblocking(&self) -> bool {
            self.nonblocking.load(Ordering::Acquire)
        }

        pub(super) fn accept_timeout(
            &self,
            timeout: Option<Duration>,
        ) -> Result<WindowsPipeStream, IpcError> {
            let mut guard = self
                .pending_pipe
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            // Lazily recreate a single-instance pipe only if a previous connection has already
            // been accepted and closed; if a live connection still holds the sole instance,
            // `CreateNamedPipeW` with `FILE_FLAG_FIRST_PIPE_INSTANCE` and `nMaxInstances = 1`
            // rejects it cleanly.
            if guard.is_none() {
                *guard = Some(create_named_pipe(&self.wide_name)?);
            }

            let pipe_handle = guard.as_ref().expect("pending pipe handle initialized").raw();
            let event = create_manual_reset_event()?;
            let mut overlapped = OVERLAPPED {
                hEvent: event.raw(),
                ..Default::default()
            };

            let connect_res = unsafe { ConnectNamedPipe(pipe_handle, Some(&mut overlapped)) };
            match connect_res {
                Ok(()) => {}
                Err(err) => match win32_code_from_error(&err) {
                    Some(ERROR_PIPE_CONNECTED) => {
                        // Client connected between `CreateNamedPipeW` and `ConnectNamedPipe`.
                    }
                    Some(ERROR_IO_PENDING) => {
                        let wait_ms = duration_to_wait_ms(timeout);
                        match wait_overlapped(pipe_handle, &overlapped, event.raw(), wait_ms) {
                            Ok(Some(_)) => {}
                            Ok(None) => {
                                let kind = if timeout == Some(Duration::ZERO) {
                                    io::ErrorKind::WouldBlock
                                } else {
                                    io::ErrorKind::TimedOut
                                };
                                return Err(IpcError::Io(io::Error::from(kind)));
                            }
                            Err(io_err) => return Err(IpcError::Io(io_err)),
                        }
                    }
                    _ => return Err(IpcError::Io(io_error_from_win(err))),
                },
            }

            let connected = guard.take().expect("pending pipe handle present");
            Ok(WindowsPipeStream::new(connected))
        }
    }

    impl Drop for WindowsPipeServer {
        fn drop(&mut self) {
            let mut guard = self
                .pending_pipe
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pipe) = guard.take() {
                // Best-effort disconnect in case a client connected right before drop;
                // `OwnedHandle::drop` then closes the handle via `CloseHandle`.
                unsafe {
                    let _ = DisconnectNamedPipe(pipe.raw());
                }
            }
        }
    }

    pub(super) struct WindowsPipeStream {
        handle: OwnedHandle,
        read_timeout_ns: AtomicU64,
        write_timeout_ns: AtomicU64,
        nonblocking: AtomicBool,
    }

    impl WindowsPipeStream {
        fn new(handle: OwnedHandle) -> Self {
            Self {
                handle,
                read_timeout_ns: AtomicU64::new(0),
                write_timeout_ns: AtomicU64::new(0),
                nonblocking: AtomicBool::new(false),
            }
        }

        pub(super) fn connect(pipe_name: &str) -> Result<Self, IpcError> {
            let wide_name = encode_wide_null(pipe_name);
            let deadline = Instant::now() + WINDOWS_CONNECT_TIMEOUT;

            loop {
                let open_res = unsafe {
                    CreateFileW(
                        PCWSTR(wide_name.as_ptr()),
                        GENERIC_READ.0 | GENERIC_WRITE.0,
                        FILE_SHARE_NONE,
                        None,
                        OPEN_EXISTING,
                        FILE_FLAG_OVERLAPPED,
                        None,
                    )
                };

                match open_res {
                    Ok(handle) => return Ok(Self::new(OwnedHandle(handle))),
                    Err(err) if win32_code_from_error(&err) == Some(ERROR_PIPE_BUSY) => {
                        let now = Instant::now();
                        if now >= deadline {
                            return Err(IpcError::Io(io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!("timed out waiting for busy named pipe '{pipe_name}'"),
                            )));
                        }
                        let remaining_ms =
                            duration_to_wait_ms(Some(deadline.saturating_duration_since(now)));
                        let waited =
                            unsafe { WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), remaining_ms) };
                        if !waited.as_bool() {
                            let wait_err = io::Error::last_os_error();
                            let raw = wait_err.raw_os_error().map(|c| WIN32_ERROR(c as u32));
                            if raw == Some(ERROR_SEM_TIMEOUT) {
                                return Err(IpcError::Io(io::Error::new(
                                    io::ErrorKind::TimedOut,
                                    format!("timed out waiting for named pipe '{pipe_name}'"),
                                )));
                            }
                            if raw != Some(ERROR_PIPE_BUSY) {
                                return Err(IpcError::Io(wait_err));
                            }
                        }
                    }
                    Err(err) => return Err(IpcError::Io(io_error_from_win(err))),
                }
            }
        }

        pub(super) fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
            let nanos = super::encode_timeout_nanos(timeout, "read")?;
            self.read_timeout_ns.store(nanos, Ordering::Release);
            Ok(())
        }

        pub(super) fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
            let nanos = super::encode_timeout_nanos(timeout, "write")?;
            self.write_timeout_ns.store(nanos, Ordering::Release);
            Ok(())
        }

        pub(super) fn set_nonblocking(&self, nonblocking: bool) {
            self.nonblocking.store(nonblocking, Ordering::Release);
        }

        pub(super) fn try_clone(&self) -> Result<Self, IpcError> {
            let process = unsafe { GetCurrentProcess() };
            let mut dup_handle = HANDLE::default();
            unsafe {
                DuplicateHandle(
                    process,
                    self.handle.raw(),
                    process,
                    &mut dup_handle,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
            }
            .map_err(|err| IpcError::Io(io_error_from_win(err)))?;

            let read_timeout_ns = self.read_timeout_ns.load(Ordering::Acquire);
            let write_timeout_ns = self.write_timeout_ns.load(Ordering::Acquire);
            let nonblocking = self.nonblocking.load(Ordering::Acquire);

            Ok(Self {
                handle: OwnedHandle(dup_handle),
                read_timeout_ns: AtomicU64::new(read_timeout_ns),
                write_timeout_ns: AtomicU64::new(write_timeout_ns),
                nonblocking: AtomicBool::new(nonblocking),
            })
        }

        pub(super) fn read_chunk(
            &self,
            buf: &mut [u8],
            allow_would_block: bool,
        ) -> Result<Option<usize>, IpcError> {
            if buf.is_empty() {
                return Ok(Some(0));
            }

            let read_timeout =
                super::decode_timeout_nanos(self.read_timeout_ns.load(Ordering::Acquire));
            let is_nonblocking = self.nonblocking.load(Ordering::Acquire);

            if is_nonblocking || allow_would_block {
                let mut total_avail = 0u32;
                let peek_res = unsafe {
                    PeekNamedPipe(
                        self.handle.raw(),
                        None,
                        0,
                        None,
                        Some(&mut total_avail),
                        None,
                    )
                };
                if let Err(err) = peek_res {
                    if win32_code_from_error(&err).is_some_and(is_pipe_closed_code) {
                        return Ok(Some(0));
                    }
                    return Err(IpcError::Io(io_error_from_win(err)));
                }
                if total_avail == 0 {
                    if allow_would_block {
                        return Ok(None);
                    }
                    return Err(IpcError::Io(io::Error::from(io::ErrorKind::WouldBlock)));
                }
                let to_read = buf.len().min(total_avail as usize);
                let n = self.read_overlapped(&mut buf[..to_read], read_timeout)?;
                return Ok(Some(n));
            }

            let n = self.read_overlapped(buf, read_timeout)?;
            Ok(Some(n))
        }

        fn read_overlapped(
            &self,
            buf: &mut [u8],
            timeout: Option<Duration>,
        ) -> Result<usize, IpcError> {
            let max_chunk = buf.len().min(WINDOWS_MAX_IO_CHUNK);
            let chunk = &mut buf[..max_chunk];

            let event = create_manual_reset_event()?;
            let mut overlapped = OVERLAPPED {
                hEvent: event.raw(),
                ..Default::default()
            };

            let read_res = unsafe {
                ReadFile(self.handle.raw(), Some(chunk), None, Some(&mut overlapped))
            };
            match read_res {
                Ok(()) => {
                    let mut transferred = 0u32;
                    match unsafe {
                        GetOverlappedResult(self.handle.raw(), &overlapped, &mut transferred, false)
                    } {
                        Ok(()) => Ok(transferred as usize),
                        Err(err)
                            if win32_code_from_error(&err).is_some_and(is_pipe_closed_code) =>
                        {
                            Ok(0)
                        }
                        Err(err) => Err(IpcError::Io(io_error_from_win(err))),
                    }
                }
                Err(err) => match win32_code_from_error(&err) {
                    Some(ERROR_IO_PENDING) => {
                        let wait_ms = duration_to_wait_ms(timeout);
                        match wait_overlapped(self.handle.raw(), &overlapped, event.raw(), wait_ms)
                        {
                            Ok(Some(n)) => Ok(n as usize),
                            Ok(None) => Err(IpcError::Io(io::Error::from(io::ErrorKind::TimedOut))),
                            Err(io_err) if is_pipe_closed_io(&io_err) => Ok(0),
                            Err(io_err) => Err(IpcError::Io(io_err)),
                        }
                    }
                    Some(code) if is_pipe_closed_code(code) => Ok(0),
                    Some(ERROR_MORE_DATA) => {
                        let mut transferred = 0u32;
                        let _ = unsafe {
                            GetOverlappedResult(
                                self.handle.raw(),
                                &overlapped,
                                &mut transferred,
                                false,
                            )
                        };
                        Ok(transferred as usize)
                    }
                    _ => Err(IpcError::Io(io_error_from_win(err))),
                },
            }
        }

        pub(super) fn write_chunk(&self, buf: &[u8]) -> Result<usize, IpcError> {
            if buf.is_empty() {
                return Ok(0);
            }

            let max_chunk = buf.len().min(WINDOWS_MAX_IO_CHUNK);
            let chunk = &buf[..max_chunk];

            let is_nonblocking = self.nonblocking.load(Ordering::Acquire);
            let timeout = if is_nonblocking {
                Some(Duration::ZERO)
            } else {
                super::decode_timeout_nanos(self.write_timeout_ns.load(Ordering::Acquire))
            };

            let event = create_manual_reset_event()?;
            let mut overlapped = OVERLAPPED {
                hEvent: event.raw(),
                ..Default::default()
            };

            let write_res = unsafe {
                WriteFile(self.handle.raw(), Some(chunk), None, Some(&mut overlapped))
            };
            match write_res {
                Ok(()) => {
                    let mut transferred = 0u32;
                    match unsafe {
                        GetOverlappedResult(self.handle.raw(), &overlapped, &mut transferred, false)
                    } {
                        Ok(()) => Ok(transferred as usize),
                        Err(err)
                            if win32_code_from_error(&err).is_some_and(is_pipe_closed_code) =>
                        {
                            Err(IpcError::Disconnected)
                        }
                        Err(err) => Err(IpcError::Io(io_error_from_win(err))),
                    }
                }
                Err(err) => match win32_code_from_error(&err) {
                    Some(ERROR_IO_PENDING) => {
                        let wait_ms = duration_to_wait_ms(timeout);
                        match wait_overlapped(self.handle.raw(), &overlapped, event.raw(), wait_ms)
                        {
                            Ok(Some(n)) => Ok(n as usize),
                            Ok(None) => {
                                let kind = if is_nonblocking {
                                    io::ErrorKind::WouldBlock
                                } else {
                                    io::ErrorKind::TimedOut
                                };
                                Err(IpcError::Io(io::Error::from(kind)))
                            }
                            Err(io_err) if is_pipe_closed_io(&io_err) => {
                                Err(IpcError::Disconnected)
                            }
                            Err(io_err) => Err(IpcError::Io(io_err)),
                        }
                    }
                    Some(code) if is_pipe_closed_code(code) => Err(IpcError::Disconnected),
                    _ => Err(IpcError::Io(io_error_from_win(err))),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_timeout_nanos_preserves_none_rejects_zero_and_saturates_overflow() {
        assert_eq!(encode_timeout_nanos(None, "read").unwrap(), 0);
        assert_eq!(decode_timeout_nanos(0), None);

        for kind in ["read", "write"] {
            let err = encode_timeout_nanos(Some(Duration::ZERO), kind)
                .expect_err("zero timeout must return InvalidInput");
            match err {
                IpcError::Io(io_err) => {
                    assert_eq!(io_err.kind(), io::ErrorKind::InvalidInput);
                }
                other => panic!("expected InvalidInput Io error, got {other:?}"),
            }
        }

        for dur in [
            Duration::from_nanos(1),
            Duration::from_millis(250),
            Duration::from_secs(30),
        ] {
            let encoded = encode_timeout_nanos(Some(dur), "read").unwrap();
            assert_ne!(encoded, 0);
            assert_eq!(decode_timeout_nanos(encoded), Some(dur));
        }

        let saturated = encode_timeout_nanos(Some(Duration::MAX), "write").unwrap();
        assert_eq!(saturated, u64::MAX);
        assert_eq!(
            decode_timeout_nanos(saturated),
            Some(Duration::from_nanos(u64::MAX))
        );
    }
}
