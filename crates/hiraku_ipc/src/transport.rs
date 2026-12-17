//! Cross-platform framed local IPC transport.
//!
//! - Unix (`unix`): domain sockets (`UnixListener` / `UnixStream`) with length-prefixed
//!   JSON framing (`u32 LE` + UTF-8 JSON bytes) plus `SCM_RIGHTS` file descriptor passing.
//! - Windows (`windows`): loopback TCP (`127.0.0.1:0`) with length-prefixed JSON framing
//!   and token verification during [`crate::protocol::HostToRunner::Hello`].

use std::fmt;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

cfg_select! {
    unix => {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::{UnixListener, UnixStream};
    },
    windows => {
        use std::io::Read;
        use std::net::{TcpListener, TcpStream};
    },
    _ => {}
}

use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::IpcError;

/// Hard upper bound for a single IPC message payload (64 MiB — accommodates large VFS overlays).
pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of Unix file descriptors attached to a single `SCM_RIGHTS` message.
#[cfg(unix)]
const MAX_SCM_RIGHTS_FDS: usize = 16;

/// Generates a cryptographically random authentication token for [`crate::protocol::HostToRunner::Hello`].
pub fn generate_auth_token() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Address of a local IPC server endpoint, serializable as a single CLI argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcEndpoint {
    /// Local Unix domain socket path (`unix:<path>`).
    UnixSocket(PathBuf),
    /// Loopback TCP socket address (`tcp:<addr>`).
    TcpLoopback(SocketAddr),
}

impl IpcEndpoint {
    /// Formats this endpoint for passing via `--engine-ipc <arg>`.
    pub fn to_cli_arg(&self) -> String {
        match self {
            Self::UnixSocket(path) => format!("unix:{}", path.display()),
            Self::TcpLoopback(addr) => format!("tcp:{addr}"),
        }
    }

    /// Parses an endpoint produced by [`Self::to_cli_arg`].
    pub fn from_cli_arg(raw: &str) -> Result<Self, IpcError> {
        if let Some(path) = raw.strip_prefix("unix:") {
            if path.is_empty() {
                return Err(IpcError::InvalidEndpoint(raw.to_string()));
            }
            Ok(Self::UnixSocket(PathBuf::from(path)))
        } else if let Some(addr_str) = raw.strip_prefix("tcp:") {
            let addr: SocketAddr = addr_str
                .parse()
                .map_err(|_| IpcError::InvalidEndpoint(raw.to_string()))?;
            if !addr.ip().is_loopback() {
                return Err(IpcError::InvalidEndpoint(format!(
                    "TCP IPC endpoint must be loopback, got '{addr}'"
                )));
            }
            Ok(Self::TcpLoopback(addr))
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

/// Local IPC server bound on a unique Unix socket (Unix) or loopback TCP port (Windows).
///
/// Automatically removes the Unix socket file on drop.
pub struct IpcServer {
    endpoint: IpcEndpoint,
    #[cfg(unix)]
    listener: UnixListener,
    #[cfg(unix)]
    socket_path: Option<PathBuf>,
    #[cfg(windows)]
    listener: TcpListener,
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
                let listener = TcpListener::bind("127.0.0.1:0")?;
                let addr = listener.local_addr()?;
                Ok(Self {
                    endpoint: IpcEndpoint::TcpLoopback(addr),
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
        self.listener.set_nonblocking(nonblocking)?;
        Ok(())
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
                let (stream, _addr) = self.listener.accept()?;
                let _ = stream.set_nodelay(true);
                Ok(IpcConnection::from_tcp(stream))
            },
            _ => {
                Err(IpcError::UnsupportedEndpoint("local IPC accept".into()))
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
    stream: TcpStream,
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
    fn from_tcp(stream: TcpStream) -> Self {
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
            IpcEndpoint::TcpLoopback(addr) => {
                cfg_select! {
                    windows => {
                        if !addr.ip().is_loopback() {
                            return Err(IpcError::InvalidEndpoint(format!(
                                "non-loopback TCP endpoint '{addr}'"
                            )));
                        }
                        let stream = TcpStream::connect(addr)?;
                        let _ = stream.set_nodelay(true);
                        Ok(Self::from_tcp(stream))
                    },
                    _ => {
                        Err(IpcError::UnsupportedEndpoint(format!("tcp:{addr}")))
                    }
                }
            }
        }
    }

    /// Configures read timeout on the underlying socket.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
        self.stream.set_read_timeout(timeout)?;
        Ok(())
    }

    /// Configures write timeout on the underlying socket.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), IpcError> {
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    /// Switches the underlying socket between blocking and non-blocking modes.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        self.stream.set_nonblocking(nonblocking)?;
        Ok(())
    }

    /// Creates an independent handle to the same underlying OS socket (e.g. for split
    /// reader/writer threads).
    pub fn try_clone(&self) -> Result<Self, IpcError> {
        let cloned = self.stream.try_clone()?;
        cfg_select! {
            unix => { Ok(Self::from_unix(cloned)) },
            windows => { Ok(Self::from_tcp(cloned)) },
            _ => { Err(IpcError::UnsupportedEndpoint("clone IPC socket".into())) }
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
            match self.stream.write(buf) {
                Ok(0) => return Err(IpcError::Disconnected),
                Ok(n) => buf = &buf[n..],
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(IpcError::Io(err)),
            }
        }
        Ok(())
    }

    fn read_frame(&mut self, allow_would_block: bool) -> Result<Option<(Vec<u8>, ImportedFds)>, IpcError> {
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
                    read_chunk_windows(&mut self.stream, remaining, allow_would_block)?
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
                    read_chunk_windows(&mut self.stream, remaining, allow_would_block)?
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

#[cfg(windows)]
fn read_chunk_windows(
    stream: &mut TcpStream,
    buf: &mut [u8],
    allow_would_block: bool,
) -> Result<Option<usize>, IpcError> {
    loop {
        match stream.read(buf) {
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
