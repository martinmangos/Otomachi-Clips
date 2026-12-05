//! Windows Named Pipe transport for the OtomachiClips IPC protocol.
//!
//! The wire format is the same length-prefixed frame used by [`crate::Frame`]:
//! `[4-byte big-endian payload length][JSON payload]`.
//!
//! The desktop typically uses one request per connection. Clients can also
//! send successive requests on the same connection.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};

use crate::{IpcError, IpcMessage};

/// Default pipe name used by the engine and the desktop app.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\otomachi-engine";

/// Hard limit for a single IPC frame (16 MiB). Prevents a malicious or
/// corrupted length header from allocating unbounded memory.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Errors raised by the Named Pipe transport.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("named pipe I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("IPC protocol error: {0}")]
    Protocol(#[from] IpcError),
    #[error("frame too large: {0} bytes (max {MAX_FRAME_LEN})")]
    FrameTooLarge(usize),
}

/// Result alias for transport operations.
pub type Result<T> = std::result::Result<T, TransportError>;

impl TransportError {
    /// Whether the error means the peer closed the pipe.
    pub fn is_disconnect(&self) -> bool {
        matches!(
            self,
            TransportError::Io(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                )
        )
    }
}

/// A request/response connection over a Named Pipe.
pub struct Connection<S> {
    stream: S,
}

impl<S> Connection<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Wrap an already-connected pipe stream.
    pub fn new(stream: S) -> Self {
        Self { stream }
    }

    /// Write one length-prefixed message.
    pub async fn send(&mut self, message: &IpcMessage) -> Result<()> {
        let json = serde_json::to_vec(message).map_err(IpcError::Serialization)?;
        if json.len() > MAX_FRAME_LEN {
            return Err(TransportError::FrameTooLarge(json.len()));
        }
        self.stream
            .write_all(&(json.len() as u32).to_be_bytes())
            .await?;
        self.stream.write_all(&json).await?;
        self.stream.flush().await?;
        Ok(())
    }

    /// Read one length-prefixed message.
    pub async fn recv(&mut self) -> Result<IpcMessage> {
        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header).await?;
        let length = u32::from_be_bytes(header) as usize;
        if length > MAX_FRAME_LEN {
            return Err(TransportError::FrameTooLarge(length));
        }

        let mut payload = vec![0; length];
        self.stream.read_exact(&mut payload).await?;
        let message = IpcMessage::from_json(
            std::str::from_utf8(&payload).map_err(|_| IpcError::InvalidUtf8)?,
        )
        .map_err(IpcError::Serialization)?;
        Ok(message)
    }

    /// Send a request and wait for its response on the same connection.
    pub async fn request(&mut self, message: &IpcMessage) -> Result<IpcMessage> {
        self.send(message).await?;
        self.recv().await
    }
}

/// Client side of the Named Pipe transport.
pub struct PipeClient {
    connection: Connection<NamedPipeClient>,
}

impl PipeClient {
    /// Connect to an existing engine pipe.
    pub async fn connect(pipe_name: &str) -> Result<Self> {
        let stream = ClientOptions::new().open(pipe_name)?;
        Ok(Self {
            connection: Connection::new(stream),
        })
    }

    /// Send one message.
    pub async fn send(&mut self, message: &IpcMessage) -> Result<()> {
        self.connection.send(message).await
    }

    /// Receive one message.
    pub async fn recv(&mut self) -> Result<IpcMessage> {
        self.connection.recv().await
    }

    /// Send a request and wait for the response.
    pub async fn request(&mut self, message: &IpcMessage) -> Result<IpcMessage> {
        self.connection.request(message).await
    }
}

/// Convenience helper: connect, send one request, read one response, close.
pub async fn one_shot(pipe_name: &str, message: &IpcMessage) -> Result<IpcMessage> {
    let mut client = PipeClient::connect(pipe_name).await?;
    client.request(message).await
}

/// Server side of the Named Pipe transport.
pub struct PipeServer {
    pipe_name: String,
    first_instance: bool,
}

impl PipeServer {
    /// Create a server that will listen on `pipe_name`.
    ///
    /// The first created instance is marked as the "first pipe instance", which
    /// prevents two engine processes from listening on the same name.
    pub fn new(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            first_instance: true,
        }
    }

    /// Wait for the next client to connect.
    pub async fn accept(&mut self) -> Result<Connection<NamedPipeServer>> {
        let server = ServerOptions::new()
            .first_pipe_instance(self.first_instance)
            .create(&self.pipe_name)?;
        self.first_instance = false;

        server.connect().await?;
        Ok(Connection::new(server))
    }

    /// The pipe name this server listens on.
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }
}
