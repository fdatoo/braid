use braid_rt::{AsyncRead, AsyncWrite};
use hyper::rt::{Read, ReadBufCursor, Write};
use std::{
    io,
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
    task::{Context, Poll, ready},
};

/// Adapts a runtime byte stream to Hyper without choosing an executor.
pub struct HyperIo<'a, T> {
    stream: T,
    written: Option<&'a AtomicU64>,
}

impl<T> HyperIo<'_, T> {
    /// Adapts a stream without tracking write progress.
    pub fn new(stream: T) -> Self {
        Self {
            stream,
            written: None,
        }
    }
}

impl<'a, T> HyperIo<'a, T> {
    /// Counts bytes actually accepted by the stream, not HTTP body bytes produced.
    pub fn counting(stream: T, written: &'a AtomicU64) -> Self {
        Self {
            stream,
            written: Some(written),
        }
    }
}

impl<T: AsyncRead + Unpin> Read for HyperIo<'_, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut target: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // futures-io requires initialized memory. Copy from a fixed scratch
        // buffer rather than exposing Hyper's potentially uninitialized tail.
        let mut scratch = [0; 8192];
        let len = scratch.len().min(target.remaining());
        let read = ready!(Pin::new(&mut self.stream).poll_read(cx, &mut scratch[..len]))?;
        target.put_slice(&scratch[..read]);
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> Write for HyperIo<'_, T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let len = ready!(Pin::new(&mut self.stream).poll_write(cx, bytes))?;
        if let Some(written) = self.written {
            written.fetch_add(len as u64, Ordering::Relaxed);
        }
        Poll::Ready(Ok(len))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_close(cx)
    }
}
