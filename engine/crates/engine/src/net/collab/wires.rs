// SPDX-License-Identifier: GPL-3.0-or-later

//! An accepted link used in both directions at once: a side that cannot write, as the other does
//! not read, still hears it, and the other way round.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::time::{Instant, sleep_until};
use tokio_rustls::TlsStream;

use super::link::LinkError;
use super::wire::Frames;
use crate::net::gated::Gated;

/// Read from the socket at once.
const READ_BYTES: usize = 16 * 1024;

type Stream = TlsStream<Gated>;

pub(super) struct Wires {
    read: ReadHalf<Stream>,
    write: WriteHalf<Stream>,
    frames: Frames,
    chunk: Box<[u8]>,
    /// The frame being written, and how much of it is.
    out: Option<(Vec<u8>, usize)>,
    /// What was written is on its way, and not in a buffer here.
    flushed: bool,
    /// Writing that makes no progress for this long ends the link.
    stall: Duration,
    moved: Instant,
    /// Nothing is read before this.
    read_from: Option<Instant>,
}

enum Step {
    Read(usize),
    Wrote,
    Rested,
}

/// What came of [`Wires::next`].
#[derive(Debug)]
pub(super) enum Moved {
    /// A frame's body arrived.
    Heard(Vec<u8>),
    /// There is room for the next frame out.
    Room,
}

impl Wires {
    /// `frames`: with what was read beyond the hello.
    pub(super) fn new(stream: Stream, mut frames: Frames, stall: Duration) -> Self {
        let (read, write) = tokio::io::split(stream);
        frames.accept_parts();
        Self {
            read,
            write,
            frames,
            chunk: vec![0; READ_BYTES].into(),
            out: None,
            flushed: true,
            stall,
            moved: Instant::now(),
            read_from: None,
        }
    }

    /// Whether a frame put now goes out next.
    pub(super) fn room(&self) -> bool {
        self.out.is_none()
    }

    /// Whether nothing is still being sent.
    pub(super) fn idle(&self) -> bool {
        self.out.is_none() && self.flushed
    }

    /// Sends an encoded frame, while [`Self::next`] is awaited, after any still under way.
    pub(super) fn put(&mut self, mut frame: Vec<u8>) {
        if self.idle() {
            self.moved = Instant::now();
        }
        match &mut self.out {
            Some((under_way, _)) => under_way.append(&mut frame),
            None => self.out = Some((frame, 0)),
        }
        self.flushed = false;
    }

    /// Reads nothing until then: the other side sends too much.
    pub(super) fn rest_until(&mut self, at: Instant) {
        self.read_from = Some(at);
    }

    /// Sends what was put and reads, until either is done. Dropped, it loses nothing.
    pub(super) async fn next(&mut self) -> Result<Moved, LinkError> {
        loop {
            let resting = self.read_from.filter(|at| *at > Instant::now());
            if resting.is_none()
                && let Some(body) = self.frames.next_body()?
            {
                return Ok(Moved::Heard(body));
            }
            let busy = !self.idle();
            let deadline = self.moved + self.stall;
            let (read, chunk) = (&mut self.read, &mut self.chunk);
            let (write, out, flushed) = (&mut self.write, &mut self.out, &mut self.flushed);
            let both = async {
                tokio::select! {
                    n = read.read(chunk), if resting.is_none() => n.map(Step::Read),
                    wrote = push(write, out, flushed), if busy => wrote.map(|()| Step::Wrote),
                    () = sleep_until(resting.unwrap_or(deadline)), if resting.is_some() => {
                        Ok(Step::Rested)
                    }
                }
            };
            let done = tokio::select! {
                // First, so that a late look at the clock ends no link that moves.
                biased;
                done = both => done?,
                () = sleep_until(deadline), if busy => return Err(LinkError::Stalled),
            };
            match done {
                Step::Read(0) => return Err(LinkError::Closed),
                Step::Read(n) => self.frames.push(self.chunk.get(..n).unwrap_or_default()),
                Step::Wrote => {
                    self.moved = Instant::now();
                    if self.out.is_none() {
                        return Ok(Moved::Room);
                    }
                }
                Step::Rested => {}
            }
        }
    }

    /// Sends `last` after what is under way and closes, so that it still arrives.
    pub(super) async fn end(&mut self, last: Option<Vec<u8>>) -> Result<(), LinkError> {
        for frame in [None, last] {
            if let Some(frame) = frame {
                self.put(frame);
            }
            while !self.idle() {
                push(&mut self.write, &mut self.out, &mut self.flushed).await?;
            }
        }
        Ok(self.write.shutdown().await?)
    }
}

/// Moves what is to be written along. Dropped, it loses nothing.
async fn push(
    write: &mut WriteHalf<Stream>,
    out: &mut Option<(Vec<u8>, usize)>,
    flushed: &mut bool,
) -> std::io::Result<()> {
    let Some((frame, at)) = out else {
        write.flush().await?;
        *flushed = true;
        return Ok(());
    };
    let n = write.write(frame.get(*at..).unwrap_or_default()).await?;
    if n == 0 {
        return Err(std::io::ErrorKind::WriteZero.into());
    }
    *at += n;
    if *at >= frame.len() {
        *out = None;
    }
    Ok(())
}
