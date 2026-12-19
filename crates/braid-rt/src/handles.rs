use futures_io::{AsyncRead, AsyncSeek, AsyncWrite};
use std::{io, net::SocketAddr};

/// Open file with streaming reads, writes and positioning. Operations outside
/// the handle's access mode return I/O errors.
pub trait File: AsyncRead + AsyncWrite + AsyncSeek + Unpin + Send + 'static {
    /// Flushes pending writes and syncs file data and metadata to durable
    /// storage. This does not sync the parent directory. Dropping a pending
    /// operation cannot be assumed to undo changes to the file.
    fn sync_all(&mut self) -> impl Future<Output = io::Result<()>> + Send;
}

/// A bound TCP listener.
pub trait TcpListener: Send + 'static {
    /// The connected stream returned by `accept`.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// Returns the bound address, including the allocated port.
    fn local_addr(&self) -> io::Result<SocketAddr>;

    /// Accepts a connection and returns its peer address. Dropping a pending
    /// accept must not consume a connection.
    fn accept(&mut self) -> impl Future<Output = io::Result<(Self::Stream, SocketAddr)>> + Send;
}
