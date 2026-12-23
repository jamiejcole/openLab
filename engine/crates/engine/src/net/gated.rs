// SPDX-License-Identifier: GPL-3.0-or-later

//! A socket that delivers only so much until its peer has said who it is, shared by the UI
//! server and the collaboration link.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// The socket, with a cap on what an unauthenticated peer may send.
pub(super) struct Gated {
    inner: TcpStream,
    read: usize,
    limit: usize,
    authed: Arc<AtomicBool>,
}

impl Gated {
    /// Reading fails past `limit` bytes for as long as the returned flag is false.
    pub(super) fn new(inner: TcpStream, limit: usize) -> (Self, Arc<AtomicBool>) {
        let authed = Arc::new(AtomicBool::new(false));
        let gated = Self {
            inner,
            read: 0,
            limit,
            authed: authed.clone(),
        };
        (gated, authed)
    }
}

impl AsyncRead for Gated {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &polled
            && !self.authed.load(Ordering::Acquire)
        {
            self.read += buf.filled().len().saturating_sub(before);
            if self.read > self.limit {
                return Poll::Ready(Err(io::Error::other("too much data before hello")));
            }
        }
        polled
    }
}

impl AsyncWrite for Gated {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
