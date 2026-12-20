// SPDX-License-Identifier: GPL-3.0-or-later

//! Live audio input (AUD-20): the callback side of an input stream and the taps that carry its
//! channels to the voices of Mic cues.
//!
//! An input stream's callback owns an [`InputHost`]. Each Mic cue voice reads its own ring, like
//! a disk-streamed voice; the ring's producer is a [`Tap`] the control thread hands to the host
//! through a preallocated queue ([`InputTaps::tap`]). On every callback the host copies the
//! tap's channels into its ring. Nothing on this path allocates, locks or logs: taps arrive and
//! leave as boxes moved through `rtrb` queues, and one whose voice is gone (its consumer
//! dropped) goes back to the control thread to be freed ([`InputTaps::collect`]).
//!
//! **Latency and drift.** The input and output callbacks run on their own clocks (two devices,
//! or one device's separate input and output streams). A tap never lets its ring hold more than
//! its `max_fill` (the output's buffer): a callback that finds more waiting drops its block
//! (counted in [`InputMonitor::dropped_frames`]), so the delay between what is heard and what
//! the voice plays stays under one input buffer plus one output buffer, whatever the drift. An
//! input running slow lets the ring run dry: the voice then underruns (silence, counted by the
//! mixer) and plays on from the next block. Neither is ever waited for.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::output::{DeviceMonitor, DeviceShared, HostError, no_alloc_in_debug};

/// Live taps one input stream feeds at once (Mic cue voices, primed or playing).
pub const MAX_TAPS: usize = 32;
/// Input channels openLab reads from one device; a device with more opens at its own count
/// and the channels above this are not read.
pub const MAX_INPUT_CHANNELS: usize = 64;
/// Frames the host converts at a time (larger callbacks are taken in pieces).
pub const INPUT_SCRATCH_FRAMES: usize = 1024;

/// A sample type an input stream delivers. Integers map full scale to +-1.
pub trait InputSample: Copy {
    fn to_f32(self) -> f32;
}

impl InputSample for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}

impl InputSample for f64 {
    fn to_f32(self) -> f32 {
        self as f32
    }
}

impl InputSample for i16 {
    fn to_f32(self) -> f32 {
        f32::from(self) / 32_768.0
    }
}

impl InputSample for u16 {
    fn to_f32(self) -> f32 {
        (f32::from(self) - 32_768.0) / 32_768.0
    }
}

impl InputSample for i32 {
    fn to_f32(self) -> f32 {
        (f64::from(self) / 2_147_483_648.0) as f32
    }
}

/// One voice's share of the input: device channels `first..first + channels` (0-based),
/// interleaved into `producer`.
pub struct Tap {
    producer: Producer<f32>,
    first: usize,
    channels: usize,
    /// Samples the ring may hold before a callback adds to it; more waiting drops the block.
    max_fill: usize,
}

/// Counts the host keeps beside the device counters ([`DeviceMonitor`]).
#[derive(Debug, Default)]
struct InputCounts {
    /// Frames of input blocks dropped because a tap's ring held its most (a fast input clock,
    /// or a voice paused).
    dropped_frames: AtomicU64,
    /// Frames a tap's ring had no room for after the fill check (expected 0).
    overflow_frames: AtomicU64,
    /// Taps refused because every slot was taken (sent back at once).
    refused_taps: AtomicU64,
    /// Taps that could not be sent back and were leaked rather than freed here (expected 0).
    leaked_taps: AtomicU64,
    /// The block the voices' output devices read in, in frames (the control thread sets it as
    /// it changes): a ring holds at least this before a callback adds to it.
    block: AtomicUsize,
}

/// The audio-thread side of one input stream: the device callback calls [`InputHost::write`].
pub struct InputHost {
    channels: usize,
    adds: Consumer<Box<Tap>>,
    back: Producer<Box<Tap>>,
    taps: Vec<Option<Box<Tap>>>,
    scratch: Vec<f32>,
    device: Arc<DeviceShared>,
    counts: Arc<InputCounts>,
    #[cfg(test)]
    panic_next: bool,
}

/// The control-thread end of an [`InputHost`]: new taps, freed taps and the stream's health.
/// Cheap to clone; every clone talks to the same host.
#[derive(Clone)]
pub struct InputTaps {
    inner: Arc<Mutex<TapQueues>>,
    channels: u16,
    device: Arc<DeviceShared>,
    counts: Arc<InputCounts>,
}

struct TapQueues {
    adds: Producer<Box<Tap>>,
    back: Consumer<Box<Tap>>,
}

/// Why a tap could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapError {
    /// No channel, or a first channel past the device's.
    Channels,
    /// The host's queue of new taps is full (the stream has stopped calling back).
    Full,
}

impl InputHost {
    /// A host for a stream of `channels` interleaved channels (1 to [`MAX_INPUT_CHANNELS`] are
    /// read). Allocates everything; call on the control thread.
    pub fn new(channels: u16) -> (InputHost, InputTaps) {
        let channels = channels.clamp(1, MAX_INPUT_CHANNELS as u16);
        let (adds_tx, adds_rx) = RingBuffer::new(MAX_TAPS);
        // Every tap the host can hold, plus every one waiting to be taken in.
        let (back_tx, back_rx) = RingBuffer::new(2 * MAX_TAPS);
        let device = Arc::new(DeviceShared::new());
        let counts = Arc::new(InputCounts::default());
        let host = InputHost {
            channels: usize::from(channels),
            adds: adds_rx,
            back: back_tx,
            taps: (0..MAX_TAPS).map(|_| None).collect(),
            scratch: vec![0.0; INPUT_SCRATCH_FRAMES * usize::from(channels)],
            device: Arc::clone(&device),
            counts: Arc::clone(&counts),
            #[cfg(test)]
            panic_next: false,
        };
        let taps = InputTaps {
            inner: Arc::new(Mutex::new(TapQueues {
                adds: adds_tx,
                back: back_rx,
            })),
            channels,
            device,
            counts,
        };
        (host, taps)
    }

    /// Channels per frame of the buffers [`Self::write`] takes.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Takes one host buffer of interleaved frames, `channels` per frame (a ragged tail is
    /// ignored and counted as a bad buffer). Real-time safe; debug builds run it under
    /// `assert_no_alloc`. Never panics: a panic is caught and counted as a callback fault.
    pub fn write<S: InputSample>(&mut self, data: &[S]) {
        #[cfg(debug_assertions)]
        let before = assert_no_alloc::violation_count();
        let ok = no_alloc_in_debug(|| catch_unwind(AssertUnwindSafe(|| self.write_inner(data))));
        if ok.is_err() {
            self.device.callback_faults.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(debug_assertions)]
        {
            let caught = assert_no_alloc::violation_count().wrapping_sub(before);
            if caught > 0 {
                self.device
                    .alloc_violations
                    .fetch_add(u64::from(caught), Ordering::Relaxed);
            }
        }
    }

    /// Reports a buffer delivered in a format the stream was not opened with.
    pub fn reject_buffer(&self) {
        self.device.count(HostError::BadBuffer);
    }

    fn write_inner<S: InputSample>(&mut self, data: &[S]) {
        self.device.callbacks.fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        if std::mem::take(&mut self.panic_next) {
            panic!("injected input fault");
        }
        self.take_taps();
        let ch = self.channels;
        let frames = data.len() / ch;
        if !data.len().is_multiple_of(ch) {
            self.reject_buffer();
        }
        self.device
            .frames_delivered
            .fetch_add(frames as u64, Ordering::Relaxed);
        self.device
            .last_frames
            .store(u32::try_from(frames).unwrap_or(u32::MAX), Ordering::Relaxed);
        // The fill check is made once per callback, before any of it is written, so a block is
        // kept or dropped whole.
        let keep: u64 = self.check_fill(frames);
        for piece in data.chunks(INPUT_SCRATCH_FRAMES * ch) {
            let n = piece.len() / ch;
            let Some(scratch) = self.scratch.get_mut(..n * ch) else {
                break;
            };
            for (d, s) in scratch.iter_mut().zip(piece) {
                let v = s.to_f32();
                *d = if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
            for (k, slot) in self.taps.iter_mut().enumerate() {
                if keep & (1 << k) == 0 {
                    continue;
                }
                if let Some(tap) = slot.as_deref_mut() {
                    let short = push_frames(tap, scratch, ch, n);
                    if short > 0 {
                        self.counts
                            .overflow_frames
                            .fetch_add(short as u64, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// The taps that take this callback's block: a bit per slot. One whose ring already holds
    /// its most drops the block (counted).
    fn check_fill(&mut self, frames: usize) -> u64 {
        let mut keep = 0u64;
        for (k, slot) in self.taps.iter().enumerate() {
            let Some(tap) = slot.as_deref() else { continue };
            let held = tap.producer.buffer().capacity() - tap.producer.slots();
            let block = self.counts.block.load(Ordering::Relaxed);
            if held > tap.max_fill.max(block.saturating_mul(tap.channels)) {
                self.counts
                    .dropped_frames
                    .fetch_add(frames as u64, Ordering::Relaxed);
            } else {
                keep |= 1 << k;
            }
        }
        keep
    }

    /// Takes in new taps and sends back those whose voice has gone.
    fn take_taps(&mut self) {
        for slot in &mut self.taps {
            if slot.as_ref().is_some_and(|t| t.producer.is_abandoned())
                && let Some(tap) = slot.take()
            {
                give_back(&mut self.back, tap, &self.counts);
            }
        }
        while let Ok(tap) = self.adds.pop() {
            match self.taps.iter_mut().find(|s| s.is_none()) {
                Some(free) => *free = Some(tap),
                None => {
                    self.counts.refused_taps.fetch_add(1, Ordering::Relaxed);
                    give_back(&mut self.back, tap, &self.counts);
                }
            }
        }
    }
}

/// Sends a tap back to the control thread to be freed; never frees it here.
fn give_back(back: &mut Producer<Box<Tap>>, tap: Box<Tap>, counts: &InputCounts) {
    if let Err(rtrb::PushError::Full(tap)) = back.push(tap) {
        // Cannot happen: the queue holds every tap there can be. Never free here.
        std::mem::forget(tap);
        counts.leaked_taps.fetch_add(1, Ordering::Relaxed);
    }
}

/// Copies `n` frames of the tap's channels from `block` (`ch` per frame) into its ring; a
/// channel past the device's is silent. Returns the frames there was no room for.
fn push_frames(tap: &mut Tap, block: &[f32], ch: usize, n: usize) -> usize {
    let room = tap.producer.slots() / tap.channels.max(1);
    let fit = n.min(room);
    if let Ok(chunk) = tap.producer.write_chunk_uninit(fit * tap.channels) {
        let (first, width) = (tap.first, tap.channels);
        let samples = (0..fit).flat_map(|f| {
            (0..width).map(move |c| match first + c {
                d if d < ch => block.get(f * ch + d).copied().unwrap_or(0.0),
                _ => 0.0,
            })
        });
        chunk.fill_from_iter(samples);
    }
    n - fit
}

impl Drop for InputHost {
    fn drop(&mut self) {
        // Wherever the host library drops the callback: the taps go back to be freed by the
        // control thread (their producers dropped there end their voices' streams).
        for slot in &mut self.taps {
            if let Some(tap) = slot.take() {
                give_back(&mut self.back, tap, &self.counts);
            }
        }
        while let Ok(tap) = self.adds.pop() {
            give_back(&mut self.back, tap, &self.counts);
        }
    }
}

impl InputTaps {
    /// Device channels the stream delivers (at most [`MAX_INPUT_CHANNELS`]).
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// A new tap of device channels `first..first + channels` (0-based; channels past the
    /// device's are silent), whose ring holds at most `max_fill` frames before a callback adds
    /// to it, and `capacity` frames in all. Returns the ring the voice reads. Frees the taps
    /// that came back first.
    pub fn tap(
        &self,
        first: u16,
        channels: u16,
        max_fill: usize,
        capacity: usize,
    ) -> Result<Consumer<f32>, TapError> {
        if channels == 0 || first >= self.channels {
            return Err(TapError::Channels);
        }
        let width = usize::from(channels);
        let (producer, consumer) = RingBuffer::new(capacity.max(1) * width);
        let tap = Box::new(Tap {
            producer,
            first: usize::from(first),
            channels: width,
            max_fill: max_fill * width,
        });
        let mut q = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        while q.back.pop().is_ok() {}
        q.adds.push(tap).map_err(|_| TapError::Full)?;
        Ok(consumer)
    }

    /// The block, in frames, the output devices of the voices it feeds read in now.
    pub fn set_block(&self, frames: usize) {
        self.counts.block.store(frames, Ordering::Relaxed);
    }

    /// Whether `other` is a handle on the same stream.
    pub fn same_stream(&self, other: &InputTaps) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Frees the taps the host has sent back (their voices ended, or the stream closed).
    pub fn collect(&self) {
        let mut q = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        while q.back.pop().is_ok() {}
    }

    /// The stream's health: callbacks, frames, errors, faults, allocation violations.
    pub fn monitor(&self) -> DeviceMonitor {
        DeviceMonitor::of(Arc::clone(&self.device))
    }

    /// What the host's counters say about the taps.
    pub fn input_monitor(&self) -> InputMonitor {
        InputMonitor {
            counts: Arc::clone(&self.counts),
        }
    }

    /// For the stream's error callback.
    pub fn reporter(&self) -> InputReporter {
        InputReporter {
            device: Arc::clone(&self.device),
        }
    }
}

/// Records an input stream's host errors from any thread: one or two atomic writes.
#[derive(Clone)]
pub struct InputReporter {
    device: Arc<DeviceShared>,
}

impl InputReporter {
    pub fn report(&self, error: HostError) {
        self.device.count(error);
    }
}

/// Control-thread view of the taps' counters.
#[derive(Clone)]
pub struct InputMonitor {
    counts: Arc<InputCounts>,
}

impl InputMonitor {
    /// Frames of input dropped to keep the delay bounded (a fast input clock, a paused voice).
    pub fn dropped_frames(&self) -> u64 {
        self.counts.dropped_frames.load(Ordering::Relaxed)
    }

    /// Frames a ring had no room for (expected 0).
    pub fn overflow_frames(&self) -> u64 {
        self.counts.overflow_frames.load(Ordering::Relaxed)
    }

    /// Taps refused because every slot was taken.
    pub fn refused_taps(&self) -> u64 {
        self.counts.refused_taps.load(Ordering::Relaxed)
    }

    /// Taps leaked rather than freed on the audio thread (expected 0).
    pub fn leaked_taps(&self) -> u64 {
        self.counts.leaked_taps.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter(frames: usize, channels: usize, from: usize) -> Vec<f32> {
        (0..frames * channels)
            .map(|k| ((from * channels + k) as f32) / 100_000.0)
            .collect()
    }

    fn drain(c: &mut Consumer<f32>) -> Vec<f32> {
        let mut out = Vec::new();
        while let Ok(v) = c.pop() {
            out.push(v);
        }
        out
    }

    #[test]
    fn a_tap_takes_its_channels_from_each_block() {
        let (mut host, taps) = InputHost::new(4);
        let mut ring = taps.tap(1, 2, 256, 1024).unwrap();
        let block = counter(64, 4, 0);
        crate::no_alloc_for_tests(|| host.write(&block));
        let got = drain(&mut ring);
        assert_eq!(got.len(), 128);
        for f in 0..64 {
            assert_eq!(got[f * 2], block[f * 4 + 1]);
            assert_eq!(got[f * 2 + 1], block[f * 4 + 2]);
        }
    }

    #[test]
    fn channels_past_the_device_are_silent_and_a_tap_past_it_is_refused() {
        let (mut host, taps) = InputHost::new(2);
        assert_eq!(taps.tap(2, 1, 64, 64).err(), Some(TapError::Channels));
        assert_eq!(taps.tap(0, 0, 64, 64).err(), Some(TapError::Channels));
        let mut ring = taps.tap(1, 2, 64, 256).unwrap();
        host.write(&[0.1f32, 0.2, 0.3, 0.4]);
        assert_eq!(drain(&mut ring), vec![0.2, 0.0, 0.4, 0.0]);
    }

    #[test]
    fn a_full_ring_drops_whole_blocks_and_counts_them() {
        let (mut host, taps) = InputHost::new(1);
        let mut ring = taps.tap(0, 1, 100, 1000).unwrap();
        let block = vec![0.5f32; 64];
        // 0, 64 then 128 held: the third block finds more than 100 waiting and is dropped.
        for _ in 0..3 {
            host.write(&block);
        }
        assert_eq!(drain(&mut ring).len(), 128);
        assert_eq!(taps.input_monitor().dropped_frames(), 64);
        assert_eq!(taps.input_monitor().overflow_frames(), 0);
    }

    #[test]
    fn integers_are_scaled_and_bad_values_silenced() {
        let (mut host, taps) = InputHost::new(1);
        let mut ring = taps.tap(0, 1, 64, 64).unwrap();
        host.write(&[i16::MIN, 0, 16_384]);
        assert_eq!(drain(&mut ring), vec![-1.0, 0.0, 0.5]);
        host.write(&[f32::NAN, 2.0, -3.0]);
        assert_eq!(drain(&mut ring), vec![0.0, 1.0, -1.0]);
        host.write(&[0u16, 32_768]);
        assert_eq!(drain(&mut ring), vec![-1.0, 0.0]);
    }

    #[test]
    fn a_ragged_buffer_is_counted_and_a_panic_is_caught() {
        let (mut host, taps) = InputHost::new(2);
        host.write(&[0.0f32; 5]);
        assert_eq!(taps.monitor().take_errors().bad_buffer, 1);
        host.panic_next = true;
        host.write(&[0.0f32; 4]);
        assert_eq!(taps.monitor().callback_faults(), 1);
        assert_eq!(taps.monitor().callbacks(), 2);
    }

    #[test]
    fn taps_of_gone_voices_and_of_a_dropped_host_come_back_without_freeing_on_the_audio_thread() {
        let (mut host, taps) = InputHost::new(1);
        let a = taps.tap(0, 1, 64, 64).unwrap();
        let b = taps.tap(0, 1, 64, 64).unwrap();
        host.write(&[0.0f32; 8]);
        drop(a);
        // The gone voice's tap is sent back on the next callback, not freed there.
        crate::no_alloc_for_tests(|| host.write(&[0.0f32; 8]));
        taps.collect();
        // The host's own buffers are freed where the stream is dropped (the input thread); the
        // taps it holds go back, so a voice reading one sees its stream end once collected.
        drop(host);
        assert!(!b.is_abandoned());
        taps.collect();
        assert!(b.is_abandoned());
        assert_eq!(taps.input_monitor().leaked_taps(), 0);
    }

    #[test]
    fn more_taps_than_slots_are_refused_and_counted() {
        let (mut host, taps) = InputHost::new(1);
        let mut rings = Vec::new();
        for _ in 0..MAX_TAPS {
            rings.push(taps.tap(0, 1, 64, 64).unwrap());
        }
        host.write(&[0.0f32; 4]);
        let extra = taps.tap(0, 1, 64, 64).unwrap();
        crate::no_alloc_for_tests(|| host.write(&[0.0f32; 4]));
        assert_eq!(taps.input_monitor().refused_taps(), 1);
        // The refused tap's producer went back: its ring reads as ended once collected.
        taps.collect();
        assert!(extra.is_abandoned());
    }
}
