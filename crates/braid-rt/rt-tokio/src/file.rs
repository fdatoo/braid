use braid_rt::{AsyncRead, AsyncSeek, AsyncWrite, File};
use std::{
    io::{self, SeekFrom},
    path::Path,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{fs, io::AsyncWriteExt};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};

#[derive(Clone, Copy)]
enum Access {
    Read,
    Write,
}

/// Open file in the production runtime.
pub struct TokioFile {
    inner: Compat<fs::File>,
    access: Access,
}

impl TokioFile {
    pub(crate) async fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            inner: fs::File::open(path).await?.compat(),
            access: Access::Read,
        })
    }

    pub(crate) async fn create_new(path: &Path) -> io::Result<Self> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .await?;
        Ok(Self {
            inner: file.compat(),
            access: Access::Write,
        })
    }
}

impl AsyncRead for TokioFile {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if matches!(self.access, Access::Write) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file is write-only",
            )));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TokioFile {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // Tokio can accept a buffered write before the OS rejects it.
        if matches!(self.access, Access::Read) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file is read-only",
            )));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

impl AsyncSeek for TokioFile {
    fn poll_seek(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        position: SeekFrom,
    ) -> Poll<io::Result<u64>> {
        Pin::new(&mut self.inner).poll_seek(cx, position)
    }
}

impl File for TokioFile {
    async fn sync_all(&mut self) -> io::Result<()> {
        let file = self.inner.get_mut();
        // Tokio's sync waits for in-flight writes but does not report their
        // errors. Flush first so a failed write cannot look durable.
        file.flush().await?;
        file.sync_all().await
    }
}
