// SPDX-License-Identifier: GPL-3.0-or-later

//! Media probing and decoding with symphonia (AUD-04). Runs on disk or I/O threads only, never on
//! the audio thread. Every failure is a typed [`MediaError`]; nothing here panics on bad input.
//!
//! Frame positions are exact: a [`FrameSource`] seeks to any frame and then yields exactly the
//! frames a decode from the start would have yielded at that position. Lossy formats (MP3, AAC,
//! Vorbis) are counted by decoding during [`probe`], because their container lengths can be wrong.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3,
    CODEC_ID_OPUS, CODEC_ID_PCM_F32BE, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_F64BE, CODEC_ID_PCM_F64LE,
    CODEC_ID_PCM_MULAW, CODEC_ID_PCM_S32LE, CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioCodecParameters, AudioDecoder, AudioDecoderOptions,
};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{TimeBase, Timestamp};

use crate::kept_file::{KeptFile, KeptReader};
use crate::mixer::{MAX_SAMPLE_RATE, MAX_VOICE_CHANNELS};
use crate::mp4_priming::Priming;
use crate::pcm::PcmSource;
use crate::riff_check::check_container;

/// Frames decoded and thrown away before a seek target, so decoders with inter-frame state (MP3
/// bit reservoir, MDCT overlap) are warm when the wanted frame comes out. Covers the packet a
/// lossy seek drops whole (a Vorbis packet is at most 4096 frames) plus warm-up.
const SEEK_PREROLL: u64 = 8192;
/// Seek attempts for one target: a seek that lands after its target is retried with twice the
/// pre-roll, and the last attempt decodes forward from the start.
const SEEK_TRIES: u32 = 4;

/// Largest sample magnitude passed on (+24 dBFS, the mixer's gain ceiling). Float files can hold
/// NaN, infinities or absurd values; any of them would poison a mix bus (NaN + x = NaN) or break
/// the resampler's FFT. Non-finite samples become silence, the rest are clamped.
pub(crate) const SAMPLE_LIMIT: f32 = 16.0;

pub(crate) fn sanitize_sample(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-SAMPLE_LIMIT, SAMPLE_LIMIT)
    } else {
        0.0
    }
}

/// What [`probe`] learns about a file. `frames` is exact (counted by decoding where the container
/// cannot be trusted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaInfo {
    pub channels: u16,
    pub sample_rate: u32,
    /// Exact number of frames at `sample_rate`.
    pub frames: u64,
    pub duration: Duration,
}

impl MediaInfo {
    pub(crate) fn new(channels: u16, sample_rate: u32, frames: u64) -> Self {
        let duration = Duration::from_secs_f64(frames as f64 / f64::from(sample_rate));
        MediaInfo {
            channels,
            sample_rate,
            frames,
            duration,
        }
    }

    /// Exact length in frames once resampled to `rate`: `round(frames · rate / sample_rate)`.
    /// Disk streams produce exactly this many frames, so trims and slices can rely on it.
    pub fn frames_at(&self, rate: u32) -> u64 {
        scale_round(self.frames, rate, self.sample_rate)
    }
}

/// `round(x · num / den)`, saturating; `den == 0` gives 0.
pub(crate) fn scale_round(x: u64, num: u32, den: u32) -> u64 {
    if den == 0 {
        return 0;
    }
    let (num, den) = (u128::from(num), u128::from(den));
    let v = (u128::from(x) * num + den / 2) / den;
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// Lowest sample rate a file may have. The resampler's chunk grows with the rate ratio (a 1 Hz
/// file at 48 kHz needs a 49-million-frame chunk: an out-of-memory found by the decode fuzzer), so
/// a header rate below telephony's 8 kHz is unplayable rather than resampled. The upper bound is
/// the mixer's [`MAX_SAMPLE_RATE`].
pub(crate) const MIN_MEDIA_RATE: u32 = 8_000;

/// Frames a file may fall short of its header without being reported: one MP3 packet (an Info
/// header that counts its own frame) or one AAC packet, about 46 ms at 44.1 kHz.
const HEADER_SLACK: u64 = 2048;
/// Most warnings kept per file; damage beyond that still plays as silence.
const MAX_WARNINGS: usize = 256;
/// Longest AAC encoder delay believed, in frames (0.74 s at 44.1 kHz; real encoders use 1024-2624).
const MAX_PRIMING: u64 = 1 << 15;
/// Consecutive container errors after which the rest of a file counts as unreadable.
const MAX_READER_ERRORS: u32 = 16;

/// What is wrong with a playable file. Positions are frames on the playback timeline (the file's
/// own rate), the same timeline seeks, loops and slices use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningKind {
    /// `frames` frames from `at` are missing or undecodable (damage the container skipped, or a
    /// packet that failed to decode): they play as silence, so later positions do not move.
    Missing,
    /// `frames` frames at `at` repeat positions already played: they are dropped.
    Repeated,
    /// The file ends at `at`, `frames` frames before its header says: it plays to its real end.
    Truncated,
    /// Nothing can be read past `at` (the container keeps failing, or its timestamps jump by
    /// more than a minute): the file plays to there.
    Unreadable,
    /// Seeks in this damaged file decode forward from the start (see [`Seeking::FromStart`]):
    /// preload it if it fits, or expect slow loops and start offsets deep in the file.
    SlowSeeks,
    /// The MP4 file carries gapless information (an edit list or an `iTunSMPB` tag) for its AAC
    /// encoder delay that cannot be used (damaged, absurd, or not understood): the file plays
    /// as decoded, starting with the encoder's priming frames.
    PrimingIgnored,
}

/// How a seek reaches a frame of a file on its probe's timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seeking {
    /// The container's own seek lands on the probe's timeline (no damage).
    Direct,
    /// Damaged: a seek goes to the nearest checkpoint before its target that still decodes as
    /// the probe decoded it, then decodes forward (at most `INDEX_SPACING` frames).
    Indexed(Arc<SeekIndex>),
    /// Damaged, and seeks do not reproduce the probe's timeline (symphonia's MP3 reader counts
    /// damaged frames differently after a seek; AAC noise substitution is never bit-identical
    /// after one): seeks decode forward from the start, in bounded steps on a disk worker.
    FromStart,
}

/// Checkpoints recorded during a probe's full decode: a hash of the `CHECK_LEN` timeline
/// frames from every `INDEX_SPACING`-th frame.
#[derive(Debug, PartialEq, Eq)]
pub struct SeekIndex {
    /// Checkpoint `j` (from 1) is at frame `j * INDEX_SPACING`.
    hashes: Vec<u64>,
    /// Per checkpoint: its window is (near) constant, e.g. digital silence, so it verifies at
    /// any alignment and says nothing about where a seek landed.
    flat: Vec<bool>,
}

impl SeekIndex {
    /// Checkpoint 0 does not exist (a file shorter than one spacing has none) and is not flat.
    fn is_flat(&self, j: u64) -> bool {
        j.checked_sub(1)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| self.flat.get(i))
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaWarning {
    pub kind: WarningKind,
    pub at: u64,
    pub frames: u64,
}

impl MediaWarning {
    /// Whether the operator hears it: audio that plays as silence, a file that stops before its
    /// readable end, or one more than a packet shorter than its header says (a lossy file can lose
    /// a block mid-file that way, an audible splice). Everything else (a header that miscounts by
    /// a packet, frames dropped at a repeat, slow seeks, priming kept) plays as the file is and is
    /// not reported (owner decision 2026-11-22: only files that are really damaged are reported).
    pub fn is_audible(&self) -> bool {
        match self.kind {
            WarningKind::Missing | WarningKind::Unreadable => true,
            WarningKind::Truncated => self.frames > HEADER_SLACK,
            WarningKind::Repeated | WarningKind::SlowSeeks | WarningKind::PrimingIgnored => false,
        }
    }
}

/// A playable file's probe: its format and exact length, any damage found on the way, and how
/// seeks reach its frames (pass it on in [`StreamRequest`](crate::StreamRequest)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probed {
    pub info: MediaInfo,
    /// The codec the file is coded in, as a short stable name (`pcm`, `pcm_float`, `flac`, `alac`,
    /// `aac`, `mp1`, `mp2`, `mp3`, `vorbis`, `opus`, `other`); `None` when the probe did not read
    /// it (a file already preloaded).
    pub codec: Option<&'static str>,
    pub warnings: Vec<MediaWarning>,
    pub seeking: Seeking,
}

impl Probed {
    /// Seeks in this file are slow ([`Seeking::FromStart`]): preload it if it fits the budget.
    pub fn preload_advised(&self) -> bool {
        self.seeking == Seeking::FromStart
    }
}

/// Frames between seek-index checkpoints.
pub const INDEX_SPACING: u64 = 8192;
/// Frames hashed at each checkpoint.
const CHECK_LEN: u64 = 256;
/// A checkpoint window whose samples differ by less than this (about -80 dBFS peak to peak)
/// cannot tell one alignment from another.
const FLAT_RANGE: f32 = 1e-4;
/// Decoding a seek to a checkpoint may take before the checkpoint counts as unusable.
const VERIFY_BUDGET: u64 = 8 * INDEX_SPACING;
/// Checkpoints tried before a seek falls back to decoding from the start.
const CHECKPOINT_TRIES: usize = 3;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv(mut h: u64, samples: &[f32]) -> u64 {
    for x in samples {
        for b in x.to_bits().to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
        }
    }
    h
}

/// Why a file cannot be played. Shown to the operator as a broken cue; never a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaError {
    NotFound(PathBuf),
    /// The path names a FIFO, socket, device or folder, not a file (#323). Refused without
    /// waiting on it.
    NotAFile(PathBuf),
    Io(String),
    /// Unknown container or codec, or a parameter outside what openLab plays (channels 1–64,
    /// sample rate 1–384000).
    Unsupported(String),
    /// Malformed data.
    Corrupt(String),
    /// The file ends before the length its header declares.
    Truncated {
        expected: u64,
        actual: u64,
    },
    /// The file no longer matches what was probed (channels, rate or length).
    Changed,
    /// A stream's slice table is empty, malformed, or reaches past the end of the file.
    BadSlices,
    /// The disk streamer's limit on open streams is reached.
    TooManyStreams,
    /// A worker thread could not be started or has stopped.
    Worker,
    /// Preloading needs more memory than its budget (`bytes` is at least what it would take),
    /// or the memory could not be had. Stream the file instead, or report the cue.
    TooLarge {
        bytes: u64,
        limit: u64,
    },
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediaError::NotFound(p) => write!(f, "file not found: {}", p.display()),
            MediaError::NotAFile(p) => write!(f, "not a regular file: {}", p.display()),
            MediaError::Io(e) => write!(f, "read error: {e}"),
            MediaError::Unsupported(e) => write!(f, "unsupported media: {e}"),
            MediaError::Corrupt(e) => write!(f, "corrupt media: {e}"),
            MediaError::Truncated { expected, actual } => {
                write!(f, "file truncated: {actual} of {expected} frames present")
            }
            MediaError::Changed => f.write_str("file changed since it was probed"),
            MediaError::BadSlices => f.write_str("slice table does not fit the file"),
            MediaError::TooManyStreams => f.write_str("too many open streams"),
            MediaError::Worker => f.write_str("disk worker unavailable"),
            MediaError::TooLarge { bytes, limit } => {
                write!(
                    f,
                    "preload needs {bytes} bytes, over its {limit}-byte budget"
                )
            }
        }
    }
}

impl std::error::Error for MediaError {}

impl From<SymError> for MediaError {
    fn from(e: SymError) -> Self {
        match e {
            SymError::IoError(e) => MediaError::Io(e.to_string()),
            SymError::DecodeError(m) => MediaError::Corrupt(m.to_string()),
            SymError::SeekError(_) => MediaError::Corrupt(e.to_string()),
            SymError::Unsupported(m) => MediaError::Unsupported(m.to_string()),
            SymError::LimitError(m) => MediaError::Corrupt(m.to_string()),
            SymError::ResetRequired => {
                MediaError::Unsupported("stream parameters change mid-file".into())
            }
            _ => MediaError::Corrupt(e.to_string()),
        }
    }
}

/// Any seekable byte source (an in-memory buffer, a test reader that throttles reads, …).
pub trait MediaRead: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> MediaRead for T {}

/// Where audio comes from.
pub enum Media {
    Path(PathBuf),
    /// A one-shot reader, with an optional file-extension hint ("wav", "mp3", …).
    Reader(Box<dyn MediaRead>, Option<String>),
    /// Already decoded into memory with [`preload`] (AUD-05).
    Preloaded(Arc<Preloaded>),
    /// One sound track of a movie file (MP4 or QuickTime).
    Track(MovieTrack),
    /// A Timecode cue's LTC, made as it is read (no file).
    Timecode(crate::ltc::LtcSpec),
    /// A Mic cue's live input: a tap of an input stream's channels, fed by its callback (no
    /// file, no worker).
    Live(LiveSpec),
}

/// What a live voice reads (AUD-20): `channels` device channels of `taps`'s stream from `first`
/// (0-based), resampled to `ratio` times the input's rate (its output device's rate over the
/// input's).
#[derive(Clone)]
pub struct LiveSpec {
    pub taps: crate::input::InputTaps,
    pub first: u16,
    pub channels: u16,
    pub ratio: f64,
}

impl fmt::Debug for LiveSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveSpec")
            .field("first", &self.first)
            .field("channels", &self.channels)
            .field("ratio", &self.ratio)
            .finish_non_exhaustive()
    }
}

/// One sound track of a movie file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovieTrack {
    pub path: PathBuf,
    /// Which of the file's sound tracks, counted from 0 in file order.
    pub track: u32,
    /// Its timeline fitted to the movie's length; `None`: the track as it is.
    pub fit: Option<Fit>,
    /// The file, once a stream of it is open: a clone's stream reads the same one, whatever is
    /// at `path` by then.
    pub kept: KeptFile,
}

/// A sound track fitted to its movie's length, in frames at the track's rate: a track of `real`
/// frames reads as exactly `frames`, silence after its own end or cut short, so its sound keeps
/// the picture's time through every loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    pub real: u64,
    pub frames: u64,
}

/// A movie file's sound track as its probe found it.
#[derive(Debug)]
pub struct MovieSound {
    /// The four-character code of its sample format (`mp4a`, `lpcm`, `sowt`, ...), with
    /// anything but printable ASCII as `?`.
    pub codec: String,
    /// Its probe, or why it cannot be played.
    pub probed: Result<Probed, MediaError>,
}

/// Most sound tracks of one movie that are probed; a real file has one or a few.
pub const MAX_MOVIE_SOUND_TRACKS: usize = openlab_core::protocol::MAX_AUDIO_TRACKS;

/// Probes every sound track of the movie at `path` (at most [`MAX_MOVIE_SOUND_TRACKS`]), in
/// file order; empty for a movie without sound. Blocking: call from an I/O thread. Fails only
/// when the file cannot be read at all; a track that cannot be decoded has its own error.
pub fn probe_movie(path: &Path) -> Result<Vec<MovieSound>, MediaError> {
    let tracks = contain(|| {
        let mut f = open_file(path)?;
        Ok(crate::mp4_priming::scan_movie(&mut f).sound_tracks())
    })?;
    Ok(tracks
        .iter()
        .take(MAX_MOVIE_SOUND_TRACKS)
        .zip(0u32..)
        .map(|(t, n)| MovieSound {
            codec: t
                .codec
                .iter()
                .map(|b| {
                    if b.is_ascii_graphic() {
                        char::from(*b)
                    } else {
                        '?'
                    }
                })
                .collect(),
            probed: probe_media(Media::Track(MovieTrack {
                path: path.to_path_buf(),
                track: n,
                fit: None,
                kept: KeptFile::default(),
            })),
        })
        .collect())
}

/// A source read as exactly `fit.frames` frames (see [`Fit`]).
struct Fitted {
    inner: Box<dyn FrameSource>,
    fit: Fit,
    pos: u64,
    /// `inner` stands at `pos` (it is not moved for a seek past its end).
    placed: bool,
}

impl FrameSource for Fitted {
    fn channels(&self) -> usize {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        self.pos = frame.min(self.fit.frames);
        self.placed = false;
        if self.pos < self.fit.real {
            self.inner.seek(self.pos)?;
            self.placed = true;
        }
        Ok(())
    }

    fn read(&mut self, out: &mut [f32]) -> Result<usize, MediaError> {
        let ch = self.channels().max(1);
        let left = self.fit.frames.saturating_sub(self.pos);
        let want = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min(out.len() / ch);
        if want == 0 {
            return Ok(0);
        }
        let own = self.fit.real.saturating_sub(self.pos);
        let got = if own > 0 {
            if !self.placed {
                self.inner.seek(self.pos)?;
                self.placed = true;
            }
            // A track that ends before its probed length ends the read here: the file has
            // changed, which is its reader's to report, never padded over.
            let n = usize::try_from(own).unwrap_or(usize::MAX).min(want);
            self.inner.read(out.get_mut(..n * ch).unwrap_or_default())?
        } else {
            // Past the track's own end: silence up to the movie's.
            self.placed = false;
            out.get_mut(..want * ch).unwrap_or_default().fill(0.0);
            want
        };
        self.pos = self.pos.saturating_add(got as u64);
        Ok(got)
    }

    fn take_warnings(&mut self) -> Vec<MediaWarning> {
        self.inner.take_warnings()
    }

    fn prepare(&mut self, budget: u64) -> Result<bool, MediaError> {
        if self.placed {
            self.inner.prepare(budget)
        } else {
            Ok(true)
        }
    }
}

impl fmt::Debug for Media {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Media::Path(p) => f.debug_tuple("Path").field(p).finish(),
            Media::Reader(_, hint) => f.debug_tuple("Reader").field(hint).finish(),
            Media::Preloaded(p) => f.debug_tuple("Preloaded").field(&p.info).finish(),
            Media::Track(t) => f.debug_tuple("Track").field(t).finish(),
            Media::Timecode(s) => f.debug_tuple("Timecode").field(s).finish(),
            Media::Live(s) => f.debug_tuple("Live").field(s).finish(),
        }
    }
}

/// A whole file decoded once at its own rate (AUD-05). Shared by every stream that plays it.
#[derive(Debug)]
pub struct Preloaded {
    info: MediaInfo,
    /// Interleaved, `info.frames × info.channels`. Kept as the decode buffer (no final copy).
    samples: Vec<f32>,
    warnings: Vec<MediaWarning>,
}

impl Preloaded {
    #[cfg(test)]
    pub(crate) fn from_samples(channels: u16, rate: u32, samples: Vec<f32>) -> Arc<Self> {
        let frames = (samples.len() / usize::from(channels)) as u64;
        Arc::new(Preloaded {
            info: MediaInfo::new(channels, rate, frames),
            samples,
            warnings: Vec::new(),
        })
    }

    pub fn info(&self) -> MediaInfo {
        self.info
    }

    /// Damage found while decoding (the same as [`probe`] reports).
    pub fn warnings(&self) -> &[MediaWarning] {
        &self.warnings
    }

    /// Interleaved samples at the file's own rate.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Memory held by the decoded samples.
    pub fn bytes(&self) -> usize {
        self.samples.capacity() * std::mem::size_of::<f32>()
    }
}

/// Moves `w` back by `shift` frames (the origin moved forward). The part before the new
/// position 0 is gone, so it no longer counts towards `frames`; false if nothing of a warning
/// that had frames is left.
fn shift_warning(w: &mut MediaWarning, shift: u64) -> bool {
    let cut = shift.saturating_sub(w.at).min(w.frames);
    w.at = w.at.saturating_sub(shift);
    w.frames -= cut;
    cut == 0 || w.frames > 0
}

/// The [`MediaError::Corrupt`] text of a decoder panic that [`contain`] caught.
pub(crate) const DECODER_FAILED: &str = "decoder failed";

/// Runs third-party decoding code so that a panic in it (a decoder bug hit by malformed input)
/// is a [`MediaError::Corrupt`] for this file instead of taking the calling thread down.
pub(crate) fn contain<T>(f: impl FnOnce() -> Result<T, MediaError>) -> Result<T, MediaError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(MediaError::Corrupt(DECODER_FAILED.into())))
}

/// Probes `path` and returns its exact format and length. Blocking: call from an I/O thread.
/// Damage does not fail the probe: it is listed in [`Probed::warnings`] and plays as described
/// there. Only a file with nothing playable is an error.
pub fn probe(path: &Path) -> Result<Probed, MediaError> {
    probe_media(Media::Path(path.to_path_buf()))
}

/// As [`probe`], for any [`Media`].
pub fn probe_media(media: Media) -> Result<Probed, MediaError> {
    match media {
        Media::Preloaded(p) => Ok(Probed {
            info: p.info,
            codec: None,
            warnings: p.warnings.clone(),
            seeking: Seeking::Direct,
        }),
        Media::Timecode(spec) => Ok(Probed {
            info: spec.info(),
            codec: None,
            warnings: Vec::new(),
            seeking: Seeking::Direct,
        }),
        other => contain(|| {
            let mut d = match open_media(other)? {
                Opened::Sym(d) => *d,
                Opened::Pcm(p) => {
                    return Ok(Probed {
                        info: p.info(),
                        codec: Some(p.codec_name()),
                        warnings: p.warnings().to_vec(),
                        seeking: Seeking::Direct,
                    });
                }
            };
            let info = d.exact_info()?;
            let codec = Some(codec_name(d.params.codec));
            let seeking = d.choose_seeking(info.frames)?;
            if seeking == Seeking::FromStart {
                d.warn(MediaWarning {
                    kind: WarningKind::SlowSeeks,
                    at: 0,
                    frames: 0,
                });
            }
            Ok(Probed {
                info,
                codec,
                warnings: std::mem::take(&mut d.warnings),
                seeking,
            })
        }),
    }
}

/// The short name a decoded codec goes by in a probe (see [`Probed::codec`]).
fn codec_name(id: AudioCodecId) -> &'static str {
    match id {
        CODEC_ID_AAC => "aac",
        CODEC_ID_ALAC => "alac",
        CODEC_ID_FLAC => "flac",
        CODEC_ID_MP1 => "mp1",
        CODEC_ID_MP2 => "mp2",
        CODEC_ID_MP3 => "mp3",
        CODEC_ID_OPUS => "opus",
        CODEC_ID_VORBIS => "vorbis",
        CODEC_ID_PCM_F32BE | CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F64BE | CODEC_ID_PCM_F64LE => {
            "pcm_float"
        }
        id if (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_MULAW).contains(&id) => "pcm",
        _ => "other",
    }
}

/// Memory one preload may use by default (512 MiB: about 46 minutes of 48 kHz stereo).
pub const DEFAULT_PRELOAD_BUDGET: u64 = 512 << 20;

/// Decodes the whole of `media` into memory, within [`DEFAULT_PRELOAD_BUDGET`]. Blocking: call
/// from an I/O thread.
pub fn preload(media: Media) -> Result<Arc<Preloaded>, MediaError> {
    preload_within(media, DEFAULT_PRELOAD_BUDGET)
}

/// As [`preload`], using at most `max_bytes` for the samples. The container's declared length is
/// checked before decoding, and the decoded length while decoding (a small compressed file can
/// expand to far more than it declares), so going over is a [`MediaError::TooLarge`], never an
/// allocation failure that aborts the process.
pub fn preload_within(media: Media, max_bytes: u64) -> Result<Arc<Preloaded>, MediaError> {
    if let Media::Preloaded(p) = media {
        return Ok(p);
    }
    contain(|| decode_all(media, max_bytes))
}

const SAMPLE_BYTES: u64 = std::mem::size_of::<f32>() as u64;

fn decode_all(media: Media, max_bytes: u64) -> Result<Arc<Preloaded>, MediaError> {
    // A track fitted to its movie's length is read as its stream reads it.
    if let Media::Track(MovieTrack { fit: Some(fit), .. }) = &media {
        let frames = fit.frames;
        let mut src = open_source(media, Seeking::Direct)?;
        let (ch, rate) = (src.channels().max(1), src.sample_rate());
        let samples = read_all(src.as_mut(), Some(frames), max_bytes)?;
        return Ok(Arc::new(Preloaded {
            info: MediaInfo::new(
                u16::try_from(ch).unwrap_or(0),
                rate,
                (samples.len() / ch) as u64,
            ),
            samples,
            warnings: src.take_warnings(),
        }));
    }
    let mut d = match open_media(media)? {
        Opened::Sym(d) => *d,
        Opened::Pcm(mut p) => {
            // Its length is known: the budget is checked up front, and reads stop there.
            let info = p.info();
            let samples = read_all(&mut p, Some(info.frames), max_bytes)?;
            if samples.len() as u64 != info.frames.saturating_mul(u64::from(info.channels)) {
                return Err(MediaError::Changed);
            }
            return Ok(Arc::new(Preloaded {
                info,
                samples,
                warnings: p.warnings().to_vec(),
            }));
        }
    };
    let (ch, declared) = (d.channels, d.declared);
    let samples = read_all(&mut d, declared, max_bytes)?;
    let frames = (samples.len() / ch) as u64;
    if let Some(expected) = declared.filter(|&e| e > frames) {
        d.warn(MediaWarning {
            kind: WarningKind::Truncated,
            at: frames,
            frames: expected - frames,
        });
    }
    if frames == 0 {
        return Err(MediaError::Corrupt("no audio frames".into()));
    }
    let channels = u16::try_from(ch).unwrap_or(0);
    Ok(Arc::new(Preloaded {
        info: MediaInfo::new(channels, d.rate, frames),
        samples,
        warnings: std::mem::take(&mut d.warnings),
    }))
}

/// Every interleaved sample of `src`, within `max_bytes`: a `declared` length over the budget
/// is refused up front, and going over it while reading is a [`MediaError::TooLarge`].
fn read_all(
    src: &mut dyn FrameSource,
    declared: Option<u64>,
    max_bytes: u64,
) -> Result<Vec<f32>, MediaError> {
    let ch = src.channels();
    let limit = max_bytes;
    let too_large = |samples: u64| MediaError::TooLarge {
        bytes: samples.saturating_mul(SAMPLE_BYTES),
        limit,
    };
    let max_samples = usize::try_from(max_bytes / SAMPLE_BYTES).unwrap_or(usize::MAX);
    let mut samples: Vec<f32> = Vec::new();
    if let Some(declared) = declared {
        let want = declared.saturating_mul(ch as u64);
        if want > max_samples as u64 {
            return Err(too_large(want));
        }
        let want = usize::try_from(want).unwrap_or(usize::MAX);
        samples
            .try_reserve_exact(want)
            .map_err(|_| too_large(want as u64))?;
    }
    let mut chunk = vec![0.0; 4096 * ch];
    loop {
        let n = src.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        let need = samples.len().saturating_add(n * ch);
        if need > max_samples {
            return Err(too_large(need as u64));
        }
        if need > samples.capacity() {
            // Grow geometrically, but never past the budget.
            let cap = samples
                .capacity()
                .saturating_mul(2)
                .max(need)
                .min(max_samples);
            samples
                .try_reserve_exact(cap - samples.len())
                .map_err(|_| too_large(cap as u64))?;
        }
        samples.extend_from_slice(chunk.get(..n * ch).unwrap_or_default());
    }
    samples.shrink_to_fit();
    Ok(samples)
}

/// File-rate interleaved frames with exact seeking. Implemented by the symphonia decoder and by
/// preloaded memory, so streaming and preload run the same pipeline.
pub(crate) trait FrameSource: Send {
    fn channels(&self) -> usize;
    fn sample_rate(&self) -> u32;
    /// Positions the source so the next frame read is `frame`.
    fn seek(&mut self, frame: u64) -> Result<(), MediaError>;
    /// Reads up to `out.len() / channels` frames; `Ok(0)` is end of file.
    fn read(&mut self, out: &mut [f32]) -> Result<usize, MediaError>;
    /// Damage met since the last call (played as silence or skipped, see [`MediaWarning`]).
    fn take_warnings(&mut self) -> Vec<MediaWarning> {
        Vec::new()
    }
    /// Does at most about `budget` frames of the decoding a seek still needs; true once the
    /// next `read` is cheap. Lets a disk worker split a long seek across steps.
    fn prepare(&mut self, _budget: u64) -> Result<bool, MediaError> {
        Ok(true)
    }
}

/// Opens `media` as a frame source, seeking as its probe found (`Probed::seeking`). Blocking.
pub(crate) fn open_source(
    media: Media,
    seeking: Seeking,
) -> Result<Box<dyn FrameSource>, MediaError> {
    match media {
        Media::Preloaded(p) => Ok(Box::new(MemorySource { data: p, pos: 0 })),
        Media::Timecode(spec) => Ok(Box::new(crate::ltc::LtcSource::new(spec))),
        Media::Live(_) => Err(MediaError::Unsupported(
            "live input is read from its device, not opened".into(),
        )),
        Media::Track(MovieTrack {
            path,
            track,
            fit: Some(fit),
            kept,
        }) => {
            let inner = open_source(
                Media::Track(MovieTrack {
                    path,
                    track,
                    fit: None,
                    kept,
                }),
                seeking,
            )?;
            Ok(Box::new(Fitted {
                inner,
                fit,
                pos: 0,
                placed: true,
            }))
        }
        other => match open_media(other)? {
            Opened::Pcm(p) => Ok(Box::new(p)),
            Opened::Sym(mut d) => {
                d.seeking = seeking;
                Ok(d)
            }
        },
    }
}

/// Most channels symphonia is trusted with. Uncompressed WAV and AIFF with more are read by
/// [`PcmSource`]: symphonia's WAV reader refuses channel counts without a layout it knows (about
/// 18 to 26 channels, 16 for ambisonic layouts), and the layouts it does know are named
/// speaker positions, not the plain indexed channels of a 64-output show.
pub(crate) const NATIVE_MAX_CHANNELS: usize = 8;

/// Opens a media file for reading. A FIFO, device or folder at the path is refused at once
/// ([`MediaError::NotAFile`]) instead of being waited on, so a probe or disk-stream worker can
/// never hang on one (#323).
fn open_file(path: &Path) -> Result<File, MediaError> {
    crate::regular_file::open_regular(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            MediaError::NotFound(path.to_path_buf())
        } else if crate::regular_file::is_not_regular(&e) {
            MediaError::NotAFile(path.to_path_buf())
        } else {
            MediaError::Io(e.to_string())
        }
    })
}

enum Opened {
    Sym(Box<Decoder>),
    Pcm(PcmSource),
}

/// Opens `media` with the reader that handles it: [`PcmSource`] for WAV and AIFF with more than
/// [`NATIVE_MAX_CHANNELS`] channels (up to the voice limit), symphonia for everything else.
fn open_media(media: Media) -> Result<Opened, MediaError> {
    match media {
        Media::Path(path) => {
            let mut f = open_file(&path)?;
            if is_wide_pcm(&mut f)? {
                PcmSource::open(Box::new(f)).map(Opened::Pcm)
            } else {
                drop(f);
                Decoder::open(Media::Path(path)).map(|d| Opened::Sym(Box::new(d)))
            }
        }
        Media::Reader(mut inner, ext) => {
            if is_wide_pcm(&mut inner)? {
                PcmSource::open(inner).map(Opened::Pcm)
            } else {
                Decoder::open(Media::Reader(inner, ext)).map(|d| Opened::Sym(Box::new(d)))
            }
        }
        Media::Preloaded(_) | Media::Track(_) | Media::Timecode(_) | Media::Live(_) => {
            Decoder::open(media).map(|d| Opened::Sym(Box::new(d)))
        }
    }
}

/// Is this a WAV or AIFF header with more channels than [`NATIVE_MAX_CHANNELS`] and at most the
/// voice limit (and a sample size `check_pcm_header` accepts)? Leaves `r` at the start.
fn is_wide_pcm<R: Read + Seek + ?Sized>(r: &mut R) -> Result<bool, MediaError> {
    let found = find_pcm_format(r);
    r.seek(SeekFrom::Start(0))
        .map_err(|e| MediaError::Io(e.to_string()))?;
    // Sample sizes above 64 bits are `check_pcm_header`'s to reject, on symphonia's path.
    Ok(matches!(found, Some((ch, bits, tag))
        if (NATIVE_MAX_CHANNELS + 1..=MAX_VOICE_CHANNELS).contains(&usize::from(ch))
            && bits <= 64
            // A-law, mu-law, ADPCM and the like stay symphonia's to read or refuse.
            && matches!(tag, 0 | 1 | 3 | 0xFFFE)))
}

struct MemorySource {
    data: Arc<Preloaded>,
    pos: u64,
}

impl FrameSource for MemorySource {
    fn channels(&self) -> usize {
        usize::from(self.data.info.channels)
    }

    fn sample_rate(&self) -> u32 {
        self.data.info.sample_rate
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        self.pos = frame.min(self.data.info.frames);
        Ok(())
    }

    fn read(&mut self, out: &mut [f32]) -> Result<usize, MediaError> {
        let ch = self.channels();
        let left = self.data.info.frames - self.pos;
        let n = (out.len() / ch).min(usize::try_from(left).unwrap_or(usize::MAX));
        let start = usize::try_from(self.pos)
            .unwrap_or(usize::MAX)
            .saturating_mul(ch);
        let src = self
            .data
            .samples
            .get(start..start + n * ch)
            .ok_or(MediaError::Changed)?;
        if let Some(dst) = out.get_mut(..n * ch) {
            dst.copy_from_slice(src);
        }
        self.pos += n as u64;
        Ok(n)
    }
}

/// Chunks looked at before giving up on finding a WAV `fmt ` / AIFF `COMM` chunk (symphonia then
/// decides what the file is).
pub(crate) const HEADER_CHUNKS: usize = 64;

/// Bytes symphonia's probe scans for a container marker before giving up
/// (`ProbeOptions::max_probe_depth`, 1 MiB by default).
const PROBE_SCAN: u64 = 1 << 20;

/// Most `RIFF....WAVE` / `FORM....AIFF` markers [`check_pcm_header`] examines in the scanned
/// bytes; more is junk.
const MAX_CONTAINER_MARKERS: usize = 64;

/// Does this 12-byte window start a container symphonia's WAV or AIFF reader takes? The probe
/// scores a `RIFF`/`FORM` marker on its form type alone.
fn is_container_marker(w: &[u8]) -> bool {
    matches!(
        (w.get(..4), w.get(8..12)),
        (Some(b"RIFF"), Some(b"WAVE")) | (Some(b"FORM"), Some(b"AIFF" | b"AIFC"))
    )
}

/// Rejects WAV and AIFF headers symphonia 0.6.1 would overflow on, before it sees them (a panic
/// with overflow checks on, as in cargo-fuzz): a channel count outside what openLab plays or a
/// sample size above 64 bits (`(bits / 8) * channels` is computed in `u16`), and a
/// WAVE_FORMAT_EXTENSIBLE channel mask that `fix_wave_channel_mask` shifts out of range. The
/// probe skips leading junk such as an ID3 tag by scanning for a marker, so a RIFF/WAVE or
/// FORM/AIFF/AIFC header anywhere in the scanned bytes is checked. Other data is left to symphonia. Leaves `r` at the
/// start.
fn check_pcm_header<R: Read + Seek + ?Sized>(r: &mut R) -> Result<(), MediaError> {
    let result = check_pcm_header_at(r);
    r.seek(SeekFrom::Start(0))
        .map_err(|e| MediaError::Io(e.to_string()))?;
    result
}

fn check_pcm_header_at<R: Read + Seek + ?Sized>(r: &mut R) -> Result<(), MediaError> {
    let io = |e: io::Error| MediaError::Io(e.to_string());
    // A container that starts at byte 0 is what symphonia's probe finds first: check it as-is.
    let found_first = find_chunk_body(r, 0).is_some();
    check_container(r, 0)?;
    r.seek(SeekFrom::Start(0)).map_err(io)?;
    let mut start = [0u8; 12];
    if r.read_exact(&mut start).is_err() {
        return Ok(());
    }
    // The probe stops at a start it scores as valid. A RIFF/FORM start only counts when it is a
    // WAVE/AIFF/AIFC with its `fmt `/`COMM` chunk (just checked): any other start fails scoring
    // and the probe scans on, as it does past an ID3 tag or junk, so scan too. The usual files
    // read nothing more.
    let taken = match &start[..4] {
        b"RIFF" | b"FORM" => found_first,
        b"fLaC" | b"OggS" => true,
        _ => &start[4..8] == b"ftyp",
    };
    if taken {
        return Ok(());
    }
    let mut head = Vec::new();
    r.seek(SeekFrom::Start(0)).map_err(io)?;
    (&mut *r)
        .take(PROBE_SCAN + 12)
        .read_to_end(&mut head)
        .map_err(io)?;
    let markers: Vec<usize> = head
        .windows(12)
        .enumerate()
        .filter(|(_, w)| is_container_marker(w))
        .map(|(i, _)| i)
        .take(MAX_CONTAINER_MARKERS + 1)
        .collect();
    if markers.len() > MAX_CONTAINER_MARKERS {
        return Err(MediaError::Corrupt(
            "header: too many RIFF/FORM markers".into(),
        ));
    }
    for at in markers {
        check_container(r, at as u64)?;
    }
    Ok(())
}

/// Rejects one `fmt ` / `COMM` chunk symphonia would overflow on (see [`check_pcm_header`]).
pub(crate) fn reject_bad_header(c: &ChunkBody) -> Result<(), MediaError> {
    let (channels, bits, _) = c.format();
    if !(1..=MAX_VOICE_CHANNELS).contains(&usize::from(channels)) || bits > 64 {
        return Err(MediaError::Corrupt(format!(
            "header: {channels} channels of {bits} bits"
        )));
    }
    if c.extensible_mask_overflows() {
        return Err(MediaError::Corrupt(format!(
            "header: channel mask 0x{:08x} for {channels} channels",
            c.u32_at(20)
        )));
    }
    Ok(())
}

/// The start of a WAV `fmt ` or AIFF `COMM` chunk (zero-padded where the chunk is shorter).
pub(crate) struct ChunkBody {
    big_endian: bool,
    body: [u8; 40],
    len: usize,
}

impl ChunkBody {
    /// `len` is how many bytes of `body` the chunk filled.
    pub(crate) fn new(big_endian: bool, body: [u8; 40], len: usize) -> Self {
        ChunkBody {
            big_endian,
            body,
            len,
        }
    }

    pub(crate) fn u16_at(&self, i: usize) -> u16 {
        let b = [
            self.body.get(i).copied().unwrap_or(0),
            self.body.get(i + 1).copied().unwrap_or(0),
        ];
        if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    }

    /// Little-endian: only WAV fields are read this way.
    fn u32_at(&self, i: usize) -> u32 {
        let b = |k| self.body.get(i + k).copied().unwrap_or(0);
        u32::from_le_bytes([b(0), b(1), b(2), b(3)])
    }

    /// Channels, bits per sample and the WAV format tag (0 for AIFF).
    fn format(&self) -> (u16, u16, u16) {
        // WAV fmt: tag, channels, rate(4), byte rate(4), block align, bits.
        // AIFF COMM: channels, frames(4), bits.
        if self.big_endian {
            (self.u16_at(0), self.u16_at(6), 0)
        } else {
            (self.u16_at(2), self.u16_at(14), self.u16_at(0))
        }
    }

    /// Would symphonia's `fix_wave_channel_mask` shift out of range? It adds `channels - ones`
    /// ones above the mask's highest one, as `((1 << diff) - 1) << bit_length`: the shift amounts
    /// `diff` (32 or more) and `bit_length` (32, when bit 31 is set) overflow. Ambisonic
    /// sub-formats (second GUID field 0x0721) take another path and ignore the mask.
    fn extensible_mask_overflows(&self) -> bool {
        let (channels, _, tag) = self.format();
        if self.big_endian || tag != 0xFFFE || self.len < 40 || self.u16_at(16) != 22 {
            return false;
        }
        if self.u16_at(28) == 0x0721 {
            return false;
        }
        let mask = self.u32_at(20);
        let diff = i64::from(channels) - i64::from(mask.count_ones());
        diff > 0 && (diff >= 32 || mask >> 31 == 1)
    }
}

/// Channel count and bits per sample, and the WAV format tag (0 for AIFF), from the RIFF/WAVE
/// `fmt ` or AIFF/AIFC `COMM` chunk of a stream that starts with one of those containers. Read
/// errors count as "not found".
fn find_pcm_format<R: Read + Seek + ?Sized>(r: &mut R) -> Option<(u16, u16, u16)> {
    find_chunk_body(r, 0).map(|c| c.format())
}

/// Finds the `fmt ` / `COMM` chunk of the RIFF/WAVE or AIFF container starting at byte `start`,
/// with the PCM reader's chunk walk. A chunk cut short by the end of the file is not found.
fn find_chunk_body<R: Read + Seek + ?Sized>(r: &mut R, start: u64) -> Option<ChunkBody> {
    let file_len = r.seek(SeekFrom::End(0)).ok()?;
    r.seek(SeekFrom::Start(start)).ok()?;
    let mut head = [0u8; 12];
    r.read_exact(&mut head).ok()?;
    let (big_endian, want): (bool, &[u8; 4]) = match (head.get(0..4)?, head.get(8..12)?) {
        (b"RIFF", b"WAVE") => (false, b"fmt "),
        (b"FORM", b"AIFF" | b"AIFC") => (true, b"COMM"),
        _ => return None,
    };
    crate::pcm::walk(r, start, file_len, big_endian, |id, _, size, got| {
        if id != want {
            return Ok(None);
        }
        let len = usize::try_from(size)
            .unwrap_or(usize::MAX)
            .min(crate::pcm::FORMAT_BYTES);
        let mut body = [0u8; crate::pcm::FORMAT_BYTES];
        let found = match body.get_mut(..len) {
            Some(dst) if got.len() == len => {
                dst.copy_from_slice(got);
                Some(ChunkBody::new(big_endian, body, len))
            }
            _ => None,
        };
        Ok(Some(found))
    })
    .ok()
    .flatten()
}

/// Adapts a [`MediaRead`] to symphonia's source trait.
struct ReaderSource {
    inner: Box<dyn MediaRead>,
    len: Option<u64>,
}

impl Read for ReaderSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for ReaderSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for ReaderSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

/// The `ftyp` box an old QuickTime movie is read with: its size, its type, the QuickTime brand
/// and a version, no compatible brands.
const FTYP_TAIL: [u8; 16] = *b"\0\0\0\x10ftypqt  \0\0\0\0";

/// A QuickTime movie that has no `ftyp` box (old files start with `moov`, `mdat` or `wide`),
/// read as one that has: symphonia's MP4 reader refuses a file without it. The box follows the
/// file's last byte, where nothing stored in the file points, so every chunk offset in it stays
/// right. The file is read as long as it was when opened.
struct OldMovie {
    file: KeptReader,
    len: u64,
    pos: u64,
}

impl OldMovie {
    /// Whether `file` (left at its start) is a movie to read this way: one whose first box is
    /// not `ftyp`.
    fn needed(file: &mut KeptReader) -> io::Result<bool> {
        let mut head = [0u8; 8];
        let whole = file.read_exact(&mut head).is_ok();
        file.seek(SeekFrom::Start(0))?;
        Ok(whole && head.get(4..8) != Some(b"ftyp".as_slice()))
    }

    fn new(file: KeptReader) -> Self {
        let len = file.len();
        Self { file, len, pos: 0 }
    }

    fn total(&self) -> u64 {
        self.len.saturating_add(FTYP_TAIL.len() as u64)
    }
}

impl Read for OldMovie {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.len {
            let left = usize::try_from(self.len - self.pos).unwrap_or(usize::MAX);
            let want = buf.len().min(left);
            let n = match buf.get_mut(..want) {
                Some(part) => self.file.read(part)?,
                None => 0,
            };
            self.pos = self.pos.saturating_add(n as u64);
            return Ok(n);
        }
        let at = usize::try_from(self.pos - self.len).unwrap_or(usize::MAX);
        let tail = FTYP_TAIL.get(at..).unwrap_or(&[]);
        let n = tail.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), tail.get(..n)) {
            to.copy_from_slice(from);
        }
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl Seek for OldMovie {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.total().checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        let Some(target) = target else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            ));
        };
        if target < self.len {
            self.file.seek(SeekFrom::Start(target))?;
        }
        self.pos = target;
        Ok(target)
    }
}

impl MediaSource for OldMovie {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.total())
    }
}

struct Decoder {
    /// `None` only if reopening for a seek failed (the error was returned then).
    format: Option<Box<dyn FormatReader>>,
    /// The source is an [`OldMovie`]: its reader is made without the format probe, which
    /// looks for the `ftyp` box at the file's start.
    old_movie: bool,
    hint: Hint,
    decoder: Box<dyn AudioDecoder>,
    /// To make a fresh decoder on every seek: symphonia's AAC `reset` leaves state behind.
    params: AudioCodecParameters,
    track: u32,
    /// The track was chosen by its id (a movie's sound track), not as the file's default.
    chosen: bool,
    time_base: Option<TimeBase>,
    rate: u32,
    channels: usize,
    /// Timestamp units per frame, when every frame starts on a whole timestamp. Positions then
    /// come from packet timestamps, so a seek lands exactly. `None`: positions are counted from
    /// the start, and a seek decodes forward from the start.
    ts_per_frame: Option<i64>,
    /// The track's first timestamp, where a seek to the start goes.
    start_ts: i64,
    /// Timestamp position, in frames, of the first playable frame (position 0).
    origin: i64,
    /// AAC encoder delay from the MP4 edit list or `iTunSMPB`, in frames: already part of
    /// `origin`, so the frames before it have negative positions and are dropped.
    priming: u64,
    /// Set once `origin` includes `priming`: packets drop their frames at negative positions.
    clamp_neg: bool,
    /// Length from the container; trusted only for PCM (see `exact_info`).
    declared: Option<u64>,
    pcm: bool,
    lossy: bool,
    /// The current run: `silence` frames of silence (damaged or missing audio), then the
    /// current packet's playable frames `buf[buf_pos..]`, interleaved. The run starts at `next`.
    silence: u64,
    buf: Vec<f32>,
    buf_pos: usize,
    /// Position of the next frame `read` returns.
    next: u64,
    /// Position just after the last packet decoded: where the next packet must start.
    cursor: u64,
    /// Set by a seek until the packet holding the target frame is decoded.
    resync: Option<Resync>,
    eof: bool,
    /// Damage found so far, in position order of discovery; `reported` of them were handed out
    /// by `take_warnings`.
    warnings: Vec<MediaWarning>,
    reported: usize,
    /// How seeks reach the probe's timeline (see [`Seeking`]).
    seeking: Seeking,
    /// Set while the probe's full decode records the seek index.
    index: Option<IndexBuilder>,
    /// Frames decoded since opening (what a seek costs).
    decoded: u64,
}

/// The seek index being recorded: checkpoint hashes so far, and the hash of a window in progress.
#[derive(Debug, Default)]
struct IndexBuilder {
    hashes: Vec<u64>,
    /// Parallel to `hashes`: see [`SeekIndex::is_flat`].
    flat: Vec<bool>,
    open: Option<u64>,
    /// Lowest and highest sample of the window in progress.
    range: Option<(f32, f32)>,
}

impl IndexBuilder {
    fn note(&mut self, xs: &[f32]) {
        for &x in xs {
            // NaN never widens the range (and a non-finite sample makes the window not flat).
            self.range = Some(self.range.map_or((x, x), |(lo, hi)| (lo.min(x), hi.max(x))));
        }
    }
}

/// What a bounded refill achieved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fill {
    Ready,
    End,
    /// The budget ran out while a seek was still decoding towards its target.
    Pending,
}

#[derive(Clone, Copy, Debug)]
struct Resync {
    /// End position of the last packet decoded since the seek: a later packet starting after
    /// the target with this before it means the target lies in a gap.
    prev_end: Option<i64>,
    /// A lossy decoder's first packet after a mid-file seek lacks its predecessor's state (MDCT
    /// overlap, MP3 bit reservoir): it is dropped whole.
    discard_first: bool,
    /// Seeks so far for this target; each retry doubles the pre-roll, the last starts at 0.
    tries: u32,
}

impl Decoder {
    fn open(media: Media) -> Result<Self, MediaError> {
        let mut hint = Hint::new();
        let gapless;
        // A movie's sound track: which of its sound tracks is read.
        let mut movie = None;
        let mut old_movie = false;
        let source: Box<dyn MediaSource> = match media {
            Media::Track(t) => {
                if let Some(ext) = t.path.extension().and_then(|e| e.to_str()) {
                    hint.with_extension(ext);
                }
                let mut f = t.kept.reader(|| open_file(&t.path))?;
                crate::mp4_check::check_mp4_stts(&mut f)?;
                gapless = crate::mp4_priming::scan_movie(&mut f);
                let wanted = usize::try_from(t.track).ok();
                let found = wanted.and_then(|n| gapless.sound_tracks().get(n).copied());
                movie = Some(found.ok_or_else(|| {
                    MediaError::Unsupported(format!("no sound track {}", t.track.saturating_add(1)))
                })?);
                let io = |e: io::Error| MediaError::Io(e.to_string());
                if OldMovie::needed(&mut f).map_err(io)? {
                    old_movie = true;
                    Box::new(OldMovie::new(f))
                } else {
                    Box::new(f)
                }
            }
            Media::Path(path) => {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    hint.with_extension(ext);
                }
                let mut f = open_file(&path)?;
                check_pcm_header(&mut f)?;
                crate::mp4_check::check_mp4_stts(&mut f)?;
                gapless = crate::mp4_priming::scan_mp4_gapless(&mut f);
                Box::new(f)
            }
            Media::Reader(mut inner, ext) => {
                if let Some(ext) = &ext {
                    hint.with_extension(ext);
                }
                let len = inner.seek(SeekFrom::End(0)).ok();
                inner
                    .seek(SeekFrom::Start(0))
                    .map_err(|e| MediaError::Io(e.to_string()))?;
                check_pcm_header(&mut inner)?;
                crate::mp4_check::check_mp4_stts(&mut inner)?;
                gapless = crate::mp4_priming::scan_mp4_gapless(&mut inner);
                Box::new(ReaderSource { inner, len })
            }
            Media::Preloaded(_) | Media::Timecode(_) | Media::Live(_) => {
                return Err(MediaError::Unsupported(
                    "preloaded or made media has no decoder".into(),
                ));
            }
        };
        let mss = MediaSourceStream::new(source, Default::default());
        let format = open_format(&hint, mss, old_movie)?;
        let track = match movie {
            None => format.default_track(TrackType::Audio),
            Some(wanted) => format.tracks().iter().find(|t| t.id == wanted.id),
        }
        .ok_or_else(|| MediaError::Unsupported("no audio track".into()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| MediaError::Unsupported("unknown codec".into()))?;
        let rate = params
            .sample_rate
            .ok_or_else(|| MediaError::Unsupported("sample rate".into()))?;
        if !(MIN_MEDIA_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
            return Err(MediaError::Unsupported(format!(
                "sample rate {rate} Hz outside {MIN_MEDIA_RATE}..={MAX_SAMPLE_RATE} Hz"
            )));
        }
        let channels = params
            .channels
            .as_ref()
            .map(|c| c.count())
            .filter(|c| (1..=MAX_VOICE_CHANNELS).contains(c))
            .ok_or_else(|| MediaError::Unsupported("channel count".into()))?;
        let lossy = [
            CODEC_ID_MP1,
            CODEC_ID_MP2,
            CODEC_ID_MP3,
            CODEC_ID_AAC,
            CODEC_ID_VORBIS,
            CODEC_ID_OPUS,
        ]
        .contains(&params.codec);
        let pcm = (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_MULAW).contains(&params.codec);
        let params = params.clone();
        let decoder = make_decoder(&params)?;
        let time_base = track.time_base;
        let ts_per_frame = match time_base {
            None => Some(1),
            Some(tb) => {
                let unit = u64::from(tb.numer.get()) * u64::from(rate);
                let denom = u64::from(tb.denom.get());
                (denom % unit == 0)
                    .then(|| i64::try_from(denom / unit).ok())
                    .flatten()
            }
        };
        let (track_id, start_ts, declared) = (track.id, track.start_ts.get(), track.num_frames);
        // Only AAC has encoder delay that the container (rather than the codec) describes.
        let mut priming_ignored = false;
        let priming = match (params.codec == CODEC_ID_AAC && ts_per_frame.is_some())
            .then(|| gapless.priming(track_id, rate))
        {
            Some(Priming::Frames(f)) if f < MAX_PRIMING && declared.is_none_or(|d| f < d) => f,
            Some(Priming::Frames(_) | Priming::Ignored) => {
                priming_ignored = true;
                0
            }
            Some(Priming::None) | None => 0,
        };
        let mut d = Decoder {
            format: Some(format),
            hint,
            decoder,
            params,
            track: track_id,
            chosen: movie.is_some(),
            old_movie,
            time_base,
            rate,
            channels,
            ts_per_frame,
            start_ts,
            origin: 0,
            priming,
            clamp_neg: false,
            // The container's length counts the priming that the timeline drops.
            declared: declared.map(|d| d.saturating_sub(priming)),
            pcm,
            lossy,
            buf: Vec::new(),
            buf_pos: 0,
            next: 0,
            cursor: 0,
            resync: None,
            eof: false,
            silence: 0,
            warnings: Vec::new(),
            reported: 0,
            seeking: Seeking::Direct,
            index: None,
            decoded: 0,
        };
        if priming_ignored {
            d.warn(MediaWarning {
                kind: WarningKind::PrimingIgnored,
                at: 0,
                frames: 0,
            });
        }
        d.find_origin()?;
        Ok(d)
    }

    /// Finds position 0 and decodes up to the first playable frame, keeping its packet
    /// buffered. Position 0 is the container's start (encoder delay excluded: playable frames
    /// start at timestamp 0 or later), or the first decodable frame if that comes before it. If
    /// the first packets are damaged, the frames before the first decodable one are silence.
    fn find_origin(&mut self) -> Result<(), MediaError> {
        let mut found = false;
        while let Some(abs) = self.decode_packet()? {
            let mut start = 0;
            if found {
                // A packet after one that lay wholly in the priming: already on the timeline.
                start = abs.max(0);
            } else {
                if self.run_len() == 0 {
                    continue;
                }
                found = true;
                if self.ts_per_frame.is_some() {
                    self.set_origin(abs);
                }
            }
            if self.run_len() == 0 {
                continue;
            }
            self.cursor = u64::try_from(start)
                .unwrap_or(0)
                .saturating_add(self.run_len());
            return Ok(());
        }
        Ok(())
    }

    /// Sets position 0 from the first playable frame `abs` (timestamp frames), makes the lead
    /// before it silence, and drops the priming from the front of the run.
    fn set_origin(&mut self, abs: i64) {
        let start = self.ts_to_frames(self.start_ts).max(0);
        let origin = if abs > 0 { start.min(abs) } else { abs };
        let lead = u64::try_from(abs - origin).unwrap_or(0);
        // A start far after the container's: take the stream as it is.
        let origin = if lead > self.max_gap() { abs } else { origin };
        self.origin = origin;
        let lead = u64::try_from(abs - origin).unwrap_or(0);
        // The priming is part of the stream's first frames; position 0 is just after it.
        let priming = self.priming;
        self.origin = origin.saturating_add(i64::try_from(priming).unwrap_or(0));
        self.clamp_neg = priming > 0;
        // Anything noted before the origin was known is relative to 0.
        let shift = u64::try_from(self.origin).unwrap_or(0);
        self.warnings.retain_mut(|w| shift_warning(w, shift));
        if lead > 0 {
            let frames = lead.saturating_sub(priming);
            if frames > 0 {
                self.warn(MediaWarning {
                    kind: WarningKind::Missing,
                    at: 0,
                    frames,
                });
            }
            self.silence = self.silence.saturating_add(lead);
        }
        self.drop_front(priming);
    }

    /// Exact length on the playback timeline: a PCM header's length is checked by decoding the
    /// tail; anything else (compressed formats, where frames can be missing without the
    /// container noticing) is counted by decoding the whole file, which also finds any damage.
    /// Damage is a warning, not an error: the file is playable as long as any audio decodes.
    fn exact_info(&mut self) -> Result<MediaInfo, MediaError> {
        let channels = u16::try_from(self.channels).unwrap_or(0);
        let frames = match self.declared.filter(|_| self.pcm) {
            Some(declared) => {
                let tail = self
                    .seek(declared.saturating_sub(1))
                    .and_then(|()| self.count_to_end());
                match tail {
                    Ok(end) if end >= declared => declared,
                    // The tail is missing or unreadable: count what is really there.
                    _ => {
                        self.seek(0)?;
                        self.count_to_end()?.min(declared)
                    }
                }
            }
            None => {
                self.index = Some(IndexBuilder::default());
                self.count_to_end()?
            }
        };
        // Fewer frames than the container declares: the file was cut short (or, for lossy
        // formats, frames were lost where the container could not tell).
        if let Some(d) = self.declared.filter(|&d| frames < d) {
            self.warn(MediaWarning {
                kind: WarningKind::Truncated,
                at: frames,
                frames: d - frames,
            });
        }
        if frames == 0 {
            return Err(MediaError::Corrupt("no audio frames".into()));
        }
        Ok(MediaInfo::new(channels, self.rate, frames))
    }

    /// Decodes to the end and returns the frame position reached.
    fn count_to_end(&mut self) -> Result<u64, MediaError> {
        loop {
            self.index_feed();
            self.next += self.run_len();
            self.silence = 0;
            self.buf_pos = self.buf.len();
            if !self.refill()? {
                return Ok(self.next);
            }
        }
    }

    /// Records damage once (the same damage is met again on every pass and every seek).
    fn warn(&mut self, w: MediaWarning) {
        if self.warnings.len() < MAX_WARNINGS && !self.warnings.contains(&w) {
            self.warnings.push(w);
        }
    }

    /// Frames in the current run: silence, then buffered frames.
    fn run_len(&self) -> u64 {
        self.silence.saturating_add(self.kept() as u64)
    }

    /// Drops `n` frames from the front of the current run.
    fn drop_front(&mut self, n: u64) {
        let s = n.min(self.silence);
        self.silence -= s;
        let rest = usize::try_from(n - s)
            .unwrap_or(usize::MAX)
            .min(self.kept());
        self.buf_pos += rest * self.channels;
    }

    /// Frames in `buf` not yet returned.
    fn kept(&self) -> usize {
        self.buf.len().saturating_sub(self.buf_pos) / self.channels
    }

    /// Timestamp (or duration) `ts` in frames, rounded to the nearest frame.
    fn ts_to_frames(&self, ts: i64) -> i64 {
        let v = match self.time_base {
            Some(tb) => {
                let num = i128::from(ts) * i128::from(tb.numer.get()) * i128::from(self.rate);
                let den = i128::from(tb.denom.get());
                (2 * num + den).div_euclid(2 * den)
            }
            None => i128::from(ts),
        };
        i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
    }

    /// Timestamp of position `frames`; only used when `ts_per_frame` is known.
    fn frames_to_ts(&self, frames: u64, unit: i64) -> i64 {
        let v = (i128::from(frames) + i128::from(self.origin)) * i128::from(unit);
        i64::try_from(v).unwrap_or(i64::MAX)
    }

    /// Decodes the next packet of our track into the current run, with the packet's encoder
    /// delay and padding trimmed; a packet that fails to decode becomes silence of its length
    /// (and a warning). Returns the run's position, or `None` at the end of the stream.
    fn decode_packet(&mut self) -> Result<Option<i64>, MediaError> {
        self.buf.clear();
        self.buf_pos = 0;
        self.silence = 0;
        let mut reader_errors = 0;
        while !self.eof {
            let format = self.format.as_mut().ok_or(MediaError::Changed)?;
            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.eof = true;
                    break;
                }
                // A container cut short ends the stream; the caller compares the length.
                Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.eof = true;
                    break;
                }
                // A real read error is not damage in the file: the caller fails.
                Err(SymError::IoError(e)) => return Err(MediaError::Io(e.to_string())),
                // Damaged container data: the reader resynchronises on the next call. One that
                // keeps failing ends the playable audio here.
                Err(_) => {
                    reader_errors += 1;
                    if reader_errors >= MAX_READER_ERRORS {
                        self.unreadable();
                        break;
                    }
                    continue;
                }
            };
            reader_errors = 0;
            if packet.track_id != self.track {
                continue;
            }
            let trim = |d: u64| -> usize {
                let f = self.ts_to_frames(i64::try_from(d).unwrap_or(i64::MAX));
                usize::try_from(f).unwrap_or(0)
            };
            let (trim_start, trim_end, dur) = (
                trim(packet.trim_start.get()),
                trim(packet.trim_end.get()),
                trim(packet.dur.get()),
            );
            // Position of the packet's frame `front`.
            let base = match self.ts_per_frame {
                Some(_) => self
                    .ts_to_frames(packet.pts.get())
                    .saturating_sub(self.origin),
                None => i64::try_from(self.cursor).unwrap_or(i64::MAX),
            };
            let pos_of = |front: usize| match self.ts_per_frame {
                Some(_) => base.saturating_add(front as i64),
                None => base,
            };
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymError::ResetRequired) => {
                    return Err(MediaError::Unsupported(
                        "stream parameters change mid-file".into(),
                    ));
                }
                // The decoder does no I/O: any other failure (including its bit reader running
                // off the end of a damaged packet) is damage in this packet.
                Err(_) => {
                    // The packet a lossy seek drops anyway may not decode without its predecessor.
                    if let Some(r) = self.resync.as_mut().filter(|r| r.discard_first) {
                        r.discard_first = false;
                        continue;
                    }
                    // Damaged audio data: silence of the packet's length keeps the timeline.
                    let mut pos = pos_of(trim_start);
                    let mut frames = dur as u64;
                    if frames > self.max_gap() {
                        self.unreadable();
                        break;
                    }
                    // Priming is not part of the timeline, damaged or not.
                    if self.clamp_neg && pos < 0 {
                        let cut = pos.unsigned_abs().min(frames);
                        frames -= cut;
                        pos = pos.saturating_add(i64::try_from(cut).unwrap_or(0));
                    }
                    if frames > 0 {
                        self.warn(MediaWarning {
                            kind: WarningKind::Missing,
                            at: u64::try_from(pos).unwrap_or(0),
                            frames,
                        });
                    }
                    self.silence = frames;
                    return Ok(Some(pos));
                }
            };
            if decoded.spec().channels().count() != self.channels {
                return Err(MediaError::Unsupported(
                    "channel count changes mid-file".into(),
                ));
            }
            let n = decoded.frames();
            self.decoded = self.decoded.saturating_add(n as u64);
            decoded.copy_to_vec_interleaved(&mut self.buf);
            for x in &mut self.buf {
                *x = sanitize_sample(*x);
            }
            let mut front = trim_start.min(n);
            let mut back = trim_end.min(n - front);
            // A packet is at most its container duration, whether or not it decodes (a failed
            // one is silence of `dur`), so the timeline never depends on decoder state. This
            // also drops an AAC stream's padding past its container length.
            if dur > 0 && n - front - back > dur {
                back = n - front - dur;
            }
            // Frames before position 0 are the encoder's priming.
            let mut front_pos = pos_of(front);
            if self.clamp_neg && front_pos < 0 {
                let extra = usize::try_from(front_pos.unsigned_abs())
                    .unwrap_or(usize::MAX)
                    .min(n - front - back);
                front += extra;
                front_pos = pos_of(front);
            }
            self.buf.truncate((n - back) * self.channels);
            self.buf_pos = front * self.channels;
            // The container trims encoder padding only off the stream's last packet: whatever
            // follows (data left after damage) is not part of the audio.
            if trim_end > 0 {
                self.eof = true;
            }
            return Ok(Some(front_pos));
        }
        Ok(None)
    }

    /// Longest gap filled with silence (60 s at the file's rate); a longer jump in the
    /// timestamps is not missing audio but a broken container.
    fn max_gap(&self) -> u64 {
        u64::from(self.rate) * 60
    }

    /// The rest of the file cannot be read: the playable audio ends at the cursor.
    fn unreadable(&mut self) {
        self.eof = true;
        self.warn(MediaWarning {
            kind: WarningKind::Unreadable,
            at: self.cursor,
            frames: 0,
        });
    }

    /// Decodes the next run that holds frame `next`, aligned so the run starts at that frame.
    /// Missing frames (a gap in the positions) become silence and a warning; repeated ones are
    /// dropped. Returns false at the end of the stream.
    fn refill(&mut self) -> Result<bool, MediaError> {
        Ok(self.fill(None)? == Fill::Ready)
    }

    /// As `refill`; with a `budget`, a seek still decoding towards its target stops after about
    /// that many frames (`Fill::Pending`) and continues on the next call.
    fn fill(&mut self, budget: Option<u64>) -> Result<Fill, MediaError> {
        let mut spent = 0u64;
        loop {
            if self.resync.is_some() && budget.is_some_and(|b| spent >= b) {
                return Ok(Fill::Pending);
            }
            let Some(mut pos) = self.decode_packet()? else {
                // A seek that runs into the end before its target may have met a container that
                // reads differently after a seek (symphonia's FLAC reader can stop short of
                // damage it reads past from the start): decode forward from the start once.
                if let Some(r) = self.resync
                    && r.tries + 1 < SEEK_TRIES
                {
                    self.seek_with(self.next, SEEK_TRIES - 1)?;
                    continue;
                }
                return Ok(Fill::End);
            };
            let len = i64::try_from(self.run_len()).unwrap_or(i64::MAX);
            let end = pos.saturating_add(len);
            // Every packet costs a decode, even one that yields nothing.
            spent = spent.saturating_add(self.run_len().max(64));
            if let Some(r) = self.resync {
                // Counted positions need every packet, even the ones dropped here.
                self.cursor = u64::try_from(end).unwrap_or(0);
                if r.discard_first {
                    self.resync = Some(Resync {
                        discard_first: false,
                        prev_end: if len > 0 { Some(end) } else { r.prev_end },
                        ..r
                    });
                    continue;
                }
                let want = i64::try_from(self.next).unwrap_or(i64::MAX);
                // An empty run (a packet that decoded to nothing) covers no position.
                if len == 0 {
                    continue;
                }
                if end <= want {
                    self.resync = Some(Resync {
                        prev_end: Some(end),
                        ..r
                    });
                    continue;
                }
                if pos > want {
                    match r.prev_end {
                        // The target lies in a gap the decode just stepped over.
                        Some(prev) if prev <= want => {
                            let gap = u64::try_from(pos - want).unwrap_or(0);
                            self.warn(MediaWarning {
                                kind: WarningKind::Missing,
                                at: u64::try_from(prev).unwrap_or(0),
                                frames: u64::try_from(pos - prev).unwrap_or(0),
                            });
                            self.silence = self.silence.saturating_add(gap);
                            pos = want;
                        }
                        // The container landed after the target: retry from further back.
                        _ => {
                            if r.tries + 1 >= SEEK_TRIES {
                                return Err(MediaError::Corrupt("cannot seek to frame".into()));
                            }
                            self.seek_with(self.next, r.tries + 1)?;
                            continue;
                        }
                    }
                }
                self.drop_front(u64::try_from(want - pos).unwrap_or(0));
                self.resync = None;
                return Ok(Fill::Ready);
            }
            if len == 0 {
                continue;
            }
            let cursor = i64::try_from(self.cursor).unwrap_or(i64::MAX);
            if pos > cursor {
                // Frames are missing (damage the container skipped): play silence for them.
                let gap = u64::try_from(pos - cursor).unwrap_or(0);
                if gap > self.max_gap() {
                    self.unreadable();
                    return Ok(Fill::End);
                }
                self.warn(MediaWarning {
                    kind: WarningKind::Missing,
                    at: self.cursor,
                    frames: gap,
                });
                self.silence = self.silence.saturating_add(gap);
            } else if pos < cursor {
                // Frames repeat positions already played: drop them.
                let dup = u64::try_from(cursor - pos).unwrap_or(0);
                self.warn(MediaWarning {
                    kind: WarningKind::Repeated,
                    at: u64::try_from(pos).unwrap_or(0),
                    frames: dup.min(u64::try_from(len).unwrap_or(0)),
                });
                if end <= cursor {
                    continue;
                }
                self.drop_front(dup);
            }
            self.cursor = u64::try_from(end).unwrap_or(0);
            return Ok(Fill::Ready);
        }
    }

    /// Seeks the container so that decoding reaches `frame` after a pre-roll.
    fn seek_with(&mut self, frame: u64, tries: u32) -> Result<(), MediaError> {
        self.buf.clear();
        self.buf_pos = 0;
        self.eof = false;
        self.silence = 0;
        self.next = frame;
        self.cursor = 0;
        // Lossless decoders need no warm-up; any decoder gets more pre-roll on a retry.
        let preroll = if self.lossy || tries > 0 {
            SEEK_PREROLL << tries
        } else {
            0
        };
        let from = match self.ts_per_frame {
            Some(_) if tries + 1 < SEEK_TRIES => frame.saturating_sub(preroll),
            _ => 0,
        };
        self.reopen()?;
        let at_start = if from == 0 {
            true
        } else {
            let unit = self.ts_per_frame.unwrap_or(1);
            let to = SeekTo::Timestamp {
                ts: Timestamp::new(self.frames_to_ts(from, unit)),
                track_id: self.track,
            };
            let format = self.format.as_mut().ok_or(MediaError::Changed)?;
            match format.seek(SeekMode::Accurate, to) {
                Ok(s) => s.actual_ts.get() <= self.start_ts,
                // The container cannot seek there (its own length index can be shorter than
                // what decodes): decode forward from the start instead.
                Err(_) => {
                    self.reopen()?;
                    true
                }
            }
        };
        self.decoder = make_decoder(&self.params)?;
        self.resync = Some(Resync {
            // Decoding from the start: anything before the first packet is a leading gap.
            prev_end: at_start.then_some(0),
            discard_first: self.lossy && !at_start,
            tries,
        });
        Ok(())
    }

    /// Feeds the current run (frames `next..next + run_len()`) to the seek index being recorded.
    fn index_feed(&mut self) {
        let (start, len, silence, ch) = (self.next, self.run_len(), self.silence, self.channels);
        let Some(ib) = self.index.as_mut() else {
            return;
        };
        loop {
            let c = (ib.hashes.len() as u64 + 1) * INDEX_SPACING;
            let w_end = c + CHECK_LEN;
            if c >= start + len {
                return;
            }
            let from = c.max(start);
            let to = w_end.min(start + len);
            let mut h = ib.open.unwrap_or(FNV_OFFSET);
            if from < to {
                // Silence first, then the buffered frames.
                let zeros = (start + silence).saturating_sub(from).min(to - from);
                for _ in 0..zeros * ch as u64 {
                    h = fnv(h, &[0.0]);
                }
                if zeros > 0 {
                    ib.note(&[0.0]);
                }
                let b0 = (from + zeros).saturating_sub(start + silence);
                let b1 = to.saturating_sub(start + silence);
                let at = |f: u64| self.buf_pos + usize::try_from(f).unwrap_or(0) * ch;
                if b1 > b0
                    && let Some(x) = self.buf.get(at(b0)..at(b1))
                {
                    h = fnv(h, x);
                    ib.note(x);
                }
            }
            if w_end <= start + len {
                ib.hashes.push(h);
                ib.flat
                    .push(ib.range.is_some_and(|(lo, hi)| hi - lo < FLAT_RANGE));
                ib.range = None;
                ib.open = None;
            } else {
                ib.open = Some(h);
                return;
            }
        }
    }

    /// After the probe's full decode: how seeks in this file can reach its timeline. A damaged
    /// file's checkpoints after each piece of damage, and its last, must decode after a seek as
    /// the probe decoded them; otherwise seeks decode from the start.
    fn choose_seeking(&mut self, frames: u64) -> Result<Seeking, MediaError> {
        let (hashes, flat) = self
            .index
            .take()
            .map(|b| (b.hashes, b.flat))
            .unwrap_or_default();
        if self.warnings.is_empty() || self.pcm {
            return Ok(Seeking::Direct);
        }
        let index = Arc::new(SeekIndex { hashes, flat });
        let n = index.hashes.len() as u64;
        let mut picks: Vec<u64> = self
            .warnings
            .iter()
            .map(|w| (w.at + w.frames).div_ceil(INDEX_SPACING).max(1))
            .chain(std::iter::once(n))
            // A flat window proves nothing: verify the next one that does (none: the damage
            // is followed by nothing but silence, where a misplaced seek cannot be heard).
            .filter_map(|j| (j..=n).find(|&j| !index.is_flat(j)))
            .filter(|&j| j >= 1 && j <= n && j * INDEX_SPACING + CHECK_LEN <= frames)
            .collect();
        picks.sort_unstable();
        picks.dedup();
        // Only the straight read's damage counts: a seek that misplaces it (the reason it
        // fails verification) would record it at the wrong positions.
        let warnings = self.warnings.clone();
        let mut ok = true;
        for j in picks {
            if !self.verify_checkpoint(&index, j)? {
                ok = false;
                break;
            }
        }
        self.warnings = warnings;
        Ok(if ok {
            Seeking::Indexed(index)
        } else {
            Seeking::FromStart
        })
    }

    /// Seeks (the container's way) to checkpoint `j` and checks the frames there decode exactly
    /// as the probe decoded them. On true the decoder is positioned just after the window.
    fn verify_checkpoint(&mut self, index: &SeekIndex, j: u64) -> Result<bool, MediaError> {
        let Some(&want) = usize::try_from(j - 1)
            .ok()
            .and_then(|i| index.hashes.get(i))
        else {
            return Ok(false);
        };
        self.seek_with(j * INDEX_SPACING, 0)?;
        if self.fill_prepared(VERIFY_BUDGET)? != Fill::Ready {
            return Ok(false);
        }
        let mut buf = vec![0.0; usize::try_from(CHECK_LEN).unwrap_or(0) * self.channels];
        let mut got = 0;
        while got < buf.len() / self.channels {
            let n = self.read(buf.get_mut(got * self.channels..).unwrap_or_default())?;
            if n == 0 {
                return Ok(false);
            }
            got += n;
        }
        Ok(fnv(FNV_OFFSET, &buf) == want)
    }

    /// Runs a pending seek's decoding within `budget`; `Ready` also when nothing is pending.
    fn fill_prepared(&mut self, budget: u64) -> Result<Fill, MediaError> {
        if self.resync.is_none() {
            return Ok(Fill::Ready);
        }
        self.fill(Some(budget))
    }

    /// A seek in an indexed file: from the nearest checkpoint before `frame` that still
    /// decodes as probed, decode forward; if none of the nearest few does, from the start.
    fn seek_indexed(&mut self, index: &SeekIndex, frame: u64) -> Result<(), MediaError> {
        let top = (frame.saturating_sub(CHECK_LEN) / INDEX_SPACING).min(index.hashes.len() as u64);
        for j in (1..=top)
            .rev()
            .filter(|&j| !index.is_flat(j))
            .take(CHECKPOINT_TRIES)
        {
            let seen = self.warnings.len();
            if self.verify_checkpoint(index, j)? {
                return self.forward_to(frame);
            }
            // What a misplacing seek met is not on the probe's timeline.
            self.warnings.truncate(seen.max(self.reported));
        }
        self.seek_with(frame, SEEK_TRIES - 1)
    }

    /// From a position reached by reading through (just after a verified checkpoint), moves on
    /// to `frame` by decoding forward, as part of the next reads or `prepare` calls.
    fn forward_to(&mut self, frame: u64) -> Result<(), MediaError> {
        let ahead = frame.saturating_sub(self.next);
        if ahead < self.run_len() {
            self.drop_front(ahead);
            self.next = frame;
            return Ok(());
        }
        let cursor = i64::try_from(self.cursor).unwrap_or(i64::MAX);
        self.buf.clear();
        self.buf_pos = 0;
        self.silence = 0;
        self.next = frame;
        self.resync = Some(Resync {
            prev_end: Some(cursor),
            discard_first: false,
            tries: SEEK_TRIES - 1,
        });
        Ok(())
    }

    /// Replaces the container reader with a fresh one at the start of the same byte stream.
    /// Every seek starts from a fresh reader: symphonia 0.6.1's FLAC reader keeps stale frame
    /// fragments when a seek lands exactly on a frame start (the first frame, or any SEEKTABLE
    /// point), and then returns frames from before the seek.
    fn reopen(&mut self) -> Result<(), MediaError> {
        let old = self.format.take().ok_or(MediaError::Changed)?;
        let mut mss = old.into_inner();
        mss.seek(SeekFrom::Start(0))
            .map_err(|e| MediaError::Io(e.to_string()))?;
        let format = open_format(&self.hint, mss, self.old_movie)?;
        let same = if self.chosen {
            format.tracks().iter().any(|t| t.id == self.track)
        } else {
            format
                .default_track(TrackType::Audio)
                .is_some_and(|t| t.id == self.track)
        };
        if !same {
            return Err(MediaError::Changed);
        }
        self.format = Some(format);
        Ok(())
    }
}

fn make_decoder(params: &AudioCodecParameters) -> Result<Box<dyn AudioDecoder>, MediaError> {
    // Gapless trimming is applied in `decode_packet`, the same way for every codec: symphonia's
    // decoders differ in whether they apply it.
    let opts = AudioDecoderOptions::default().gapless(false);
    Ok(symphonia::default::get_codecs().make_audio_decoder(params, &opts)?)
}

/// The container reader of `mss` (at its start): found by symphonia's probe, or, for an
/// [`OldMovie`], the MP4 reader itself, which reads QuickTime's boxes too.
fn open_format(
    hint: &Hint,
    mut mss: MediaSourceStream<'static>,
    old_movie: bool,
) -> Result<Box<dyn FormatReader>, MediaError> {
    if !old_movie {
        return probe_format(hint, mss);
    }
    // The reader is handed the stream as the probe leaves it: on the first box's type.
    mss.read_quad_bytes()
        .map_err(|e| MediaError::Io(e.to_string()))?;
    let reader = symphonia::default::formats::IsoMp4Reader::try_new(mss, FormatOptions::default())?;
    Ok(Box::new(reader))
}

fn probe_format(
    hint: &Hint,
    mss: MediaSourceStream<'static>,
) -> Result<Box<dyn FormatReader>, MediaError> {
    Ok(symphonia::default::get_probe().probe(
        hint,
        mss,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?)
}

impl FrameSource for Decoder {
    fn channels(&self) -> usize {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        match self.seeking.clone() {
            Seeking::Direct => self.seek_with(frame, 0),
            Seeking::Indexed(index) => self.seek_indexed(&index, frame),
            Seeking::FromStart => self.seek_with(frame, SEEK_TRIES - 1),
        }
    }

    fn prepare(&mut self, budget: u64) -> Result<bool, MediaError> {
        Ok(self.fill_prepared(budget)? != Fill::Pending)
    }

    fn read(&mut self, out: &mut [f32]) -> Result<usize, MediaError> {
        let ch = self.channels;
        let want = out.len() / ch;
        let mut got = 0;
        while got < want {
            if self.run_len() == 0 && !self.refill()? {
                break;
            }
            if self.silence > 0 {
                let n = usize::try_from(self.silence)
                    .unwrap_or(usize::MAX)
                    .min(want - got);
                if let Some(dst) = out.get_mut(got * ch..(got + n) * ch) {
                    dst.fill(0.0);
                }
                self.silence -= n as u64;
                self.next += n as u64;
                got += n;
                continue;
            }
            let n = self.kept().min(want - got);
            let src = self.buf.get(self.buf_pos..self.buf_pos + n * ch);
            let dst = out.get_mut(got * ch..(got + n) * ch);
            if let (Some(src), Some(dst)) = (src, dst) {
                dst.copy_from_slice(src);
            }
            self.buf_pos += n * ch;
            self.next += n as u64;
            got += n;
        }
        Ok(got)
    }

    fn take_warnings(&mut self) -> Vec<MediaWarning> {
        let new = self
            .warnings
            .get(self.reported..)
            .unwrap_or_default()
            .to_vec();
        self.reported = self.warnings.len();
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decoder bug that panics (a symphonia arithmetic overflow on a malformed FLAC) is a
    /// refused file for that call, never a panic out of it; every decoder entry (probe, preload,
    /// stream open and fill, waveform) runs its decoding inside `contain`.
    #[test]
    fn a_decoder_panic_is_a_corrupt_file_not_a_panic_out_of_the_call() {
        let overflow = || -> Result<(), MediaError> {
            let n = std::hint::black_box(u32::MAX);
            let _ = n.checked_add(std::hint::black_box(1)).expect("overflow");
            Ok(())
        };
        let got = contain(overflow);
        assert!(matches!(got, Err(MediaError::Corrupt(m)) if m == DECODER_FAILED));
        assert_eq!(contain(|| Ok(7)).ok(), Some(7));
    }

    /// The routing's format-chunk lookup walks as the PCM reader does (cull M25): past an
    /// odd-sized chunk and its pad byte, in a container that starts later in the stream, and a
    /// format chunk cut short by the end of the file is not found.
    #[test]
    fn the_format_chunk_is_found_with_the_pcm_readers_walk() {
        let fmt = |len: usize| {
            let mut c = b"fmt ".to_vec();
            c.extend_from_slice(&16u32.to_le_bytes());
            let mut body = [0u8; 16];
            body[0] = 1; // PCM
            body[2] = 2; // channels
            body[14] = 24; // bits
            c.extend_from_slice(&body[..len]);
            c
        };
        let wav = |junk: &[u8], fmt: Vec<u8>| {
            let mut v = junk.to_vec();
            v.extend_from_slice(b"RIFF\0\0\0\0WAVE");
            v.extend_from_slice(b"junk");
            v.extend_from_slice(&3u32.to_le_bytes());
            v.extend_from_slice(&[9, 9, 9, 0]); // three bytes and the pad
            v.extend_from_slice(&fmt);
            v
        };
        let found = |bytes: Vec<u8>, at: u64| {
            find_chunk_body(&mut io::Cursor::new(bytes), at).map(|c| c.format())
        };
        assert_eq!(found(wav(&[], fmt(16)), 0), Some((2, 24, 1)));
        assert_eq!(found(wav(&[7; 5], fmt(16)), 5), Some((2, 24, 1)));
        assert_eq!(found(wav(&[], fmt(10)), 0), None);
        let mut header = io::Cursor::new(wav(&[], fmt(16)));
        assert_eq!(find_pcm_format(&mut header), Some((2, 24, 1)));
    }

    /// A valid WAV/AIFF/FLAC start is taken by the probe: the pre-check walks only its chunks
    /// (here 4 KiB of them, plus one buffer), not the scan window.
    #[test]
    fn valid_container_starts_are_checked_without_the_embedded_header_scan() {
        struct Counting(io::Cursor<Vec<u8>>, u64);
        impl Read for Counting {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                let n = self.0.read(b)?;
                self.1 = self.1.max(self.0.position());
                Ok(n)
            }
        }
        impl Seek for Counting {
            fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
                self.0.seek(p)
            }
        }
        let mut wav = b"RIFF\x00\x10\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x02\x00".to_vec();
        wav.extend_from_slice(&[0x44, 0xAC, 0, 0, 0x10, 0xB1, 2, 0, 4, 0, 16, 0]);
        let mut aiff = b"FORM\x00\x00\x10\x00AIFFCOMM\x00\x00\x00\x12".to_vec();
        aiff.extend_from_slice(&[
            0, 2, 0, 0, 0, 10, 0, 16, 0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0,
        ]);
        for mut bytes in [wav, aiff, b"fLaC\0\0\0\0\0\0\0\0".to_vec()] {
            // Far longer than the scan window would stop at.
            bytes.resize(PROBE_SCAN as usize * 2, 0);
            let mut c = Counting(io::Cursor::new(bytes), 0);
            check_pcm_header(&mut c).unwrap();
            assert!(c.1 < 16 << 10, "read up to byte {}", c.1);
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    /// The part of a damaged stretch inside the priming is not reported.
    #[test]
    fn origin_shift_trims_warnings_to_what_is_left() {
        let w = |at, frames| MediaWarning {
            kind: WarningKind::Missing,
            at,
            frames,
        };
        // Wholly inside the priming: dropped.
        let mut a = w(0, 1000);
        assert!(!shift_warning(&mut a, 1105));
        // Straddling the new position 0: only the part after it remains, from 0.
        let mut b = w(1000, 500);
        assert!(shift_warning(&mut b, 1105));
        assert_eq!(b, w(0, 395));
        // After it: moved, same length. A warning without frames is never dropped.
        let mut c = w(2000, 300);
        assert!(shift_warning(&mut c, 1105));
        assert_eq!(c, w(895, 300));
        let mut d = w(0, 0);
        assert!(shift_warning(&mut d, 1105));
        assert_eq!(d, w(0, 0));
        // Ending exactly at the new position 0.
        let mut e = w(1000, 105);
        assert!(!shift_warning(&mut e, 1105));
    }

    /// After any seek, every format yields exactly the frames a decode from the start has there.
    #[test]
    fn seeking_is_sample_accurate_for_every_format() {
        for name in [
            "tone.flac",
            "tone-alac.m4a",
            "tone.mp3",
            "tone.m4a",
            "tone-onset.m4a",
            "tone.ogg",
        ] {
            let full = preload(Media::Path(fixture(name))).unwrap();
            let frames = full.info().frames;
            let all = full.samples();
            let mut src = open_source(Media::Path(fixture(name)), Seeking::Direct).unwrap();
            let aac = name.ends_with(".m4a") && name != "tone-alac.m4a";
            let mut worst = 0.0f32;
            // Start, inside the pre-roll, packet edges (1024 AAC/Vorbis, 1152 MP3, 4096 FLAC),
            // backwards, near and at the end.
            for at in [
                1,
                0,
                47,
                500,
                1023,
                1024,
                1152,
                4095,
                4096,
                8191,
                8192,
                8193,
                12_000,
                7_000,
                3,
                20_000,
                frames - 300,
                frames - 1,
                frames,
            ] {
                src.seek(at).unwrap();
                let mut buf = vec![0.0; 600];
                let mut got = 0;
                while got < 300 {
                    let n = src.read(&mut buf[got * 2..]).unwrap();
                    if n == 0 {
                        break;
                    }
                    got += n;
                }
                let want = (frames - at).min(300) as usize;
                assert_eq!(got, want, "{name} at {at}: frames");
                let start = at as usize * 2;
                let err = buf[..got * 2]
                    .iter()
                    .zip(&all[start..start + got * 2])
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                // Bit-exact, except AAC after a mid-file seek: ffmpeg's AAC encoder uses noise
                // substitution, which the decoder fills from a pseudo-random sequence that depends
                // on everything decoded before.
                if !aac || at < SEEK_PREROLL {
                    assert_eq!(err, 0.0, "{name} at {at}");
                }
                worst = worst.max(err);
            }
            // Substituted noise is tiny; a one-frame shift of this tone would be over 0.03.
            assert!(worst < 2.5e-3, "{name}: max error {worst}");
        }
    }

    /// With the encoder's priming trimmed, a seek to frame F lands on real frame F (the
    /// signal's frame F), not F plus the priming, and a straight read yields the same frames.
    #[test]
    fn aac_seeks_and_streams_land_on_real_frames() {
        // tone-onset.m4a: silence for 1000 frames, then 440 Hz at 0.5 (left), phase 0 at 1000.
        let left = |f: u64| {
            let t = f.saturating_sub(1000) as f32;
            if f < 1000 {
                0.0
            } else {
                0.5 * (std::f32::consts::TAU * 440.0 * t / 44_100.0).sin()
            }
        };
        let name = "tone-onset.m4a";
        let full = preload(Media::Path(fixture(name))).unwrap();
        assert_eq!(full.info().frames, 22_050);
        let mut src = open_source(Media::Path(fixture(name)), Seeking::Direct).unwrap();
        // Streamed from the start in odd-sized reads: the very frames the preload holds.
        let mut got = Vec::new();
        let mut buf = vec![0.0; 2 * 777];
        loop {
            let n = src.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n * 2]);
        }
        assert_eq!(got, full.samples());
        // At 0, at the onset, inside the pre-roll and past it (a mid-file seek).
        for at in [0u64, 999, 1_000, 1_024, 2_000, 5_000, 9_000, 15_000, 21_000] {
            src.seek(at).unwrap();
            let mut buf = vec![0.0; 2 * 200];
            assert_eq!(src.read(&mut buf).unwrap(), 200, "at {at}");
            let err = (0..200)
                .map(|i| (buf[i * 2] - left(at + i as u64)).abs())
                .fold(0.0, f32::max);
            assert!(err < 0.06, "at {at}: max error {err}");
        }
    }

    /// A damaged file seeks onto the same timeline its probe, preload and a straight read give,
    /// bit for bit, from offsets all over the file and around and inside the damage, whichever
    /// way the probe chose to seek it. Also pins which formats get which way.
    #[test]
    fn damaged_files_seek_onto_the_probe_timeline() {
        let damage = |name: &str, at: usize, len: usize| {
            let mut b = std::fs::read(fixture(name)).unwrap();
            for x in b.get_mut(at..at + len).unwrap() {
                *x ^= 0x5a;
            }
            b
        };
        let cut = |name: &str, keep: usize| {
            let b = std::fs::read(fixture(name)).unwrap();
            b.get(..b.len() * keep / 4).unwrap().to_vec()
        };
        let finding = |name: &str| {
            std::fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fuzz-findings")
                    .join(name),
            )
            .unwrap()
        };
        let cases = [
            ("flac", damage("tone.flac", 13_832, 16), "indexed"),
            ("flac", damage("tone.flac", 10_374, 16), "indexed"),
            ("flac", cut("tone.flac", 3), "indexed"),
            ("ogg", damage("tone-4s.ogg", 10_888, 16), "indexed"),
            // AAC noise substitution never decodes identically after a seek.
            ("m4a", damage("tone.m4a", 4_600, 16), "from start"),
            ("mp3", damage("tone.mp3", 4_619, 300), "indexed"),
            ("mp3", damage("tone.mp3", 6_158, 300), "indexed"),
            // symphonia's MP3 reader places frames after this damage differently after a seek.
            (
                "mp3",
                finding("mp3-damage-reads-differently-after-seek.mp3"),
                "from start",
            ),
        ];
        for (ext, bytes, want) in cases {
            let media =
                || Media::Reader(Box::new(io::Cursor::new(bytes.clone())), Some(ext.into()));
            let probed = probe_media(media()).unwrap();
            assert!(!probed.warnings.is_empty(), "{ext}: damage found");
            let got = match probed.seeking {
                Seeking::Indexed(_) => "indexed",
                Seeking::FromStart => "from start",
                Seeking::Direct => "direct",
            };
            assert_eq!(got, want, "{ext}: seeking");
            let full = preload(media()).unwrap();
            let all = full.samples();
            let frames = full.info().frames;
            let mut src = open_source(media(), probed.seeking.clone()).unwrap();
            let mut targets: Vec<u64> = (0..frames).step_by(997).collect();
            targets.push(frames - 1);
            for w in &probed.warnings {
                for t in [
                    w.at.saturating_sub(700),
                    w.at.saturating_sub(1),
                    w.at,
                    w.at + 1,
                ] {
                    targets.push(t);
                }
                let end = w.at + w.frames;
                targets.extend([w.at + w.frames / 2, end.saturating_sub(1), end, end + 300]);
            }
            for at in targets.into_iter().filter(|&t| t < frames) {
                src.seek(at).unwrap();
                let mut buf = vec![0.0; 2 * 500];
                let mut got = 0;
                while got < 500 {
                    let n = src.read(&mut buf[got * 2..]).unwrap();
                    if n == 0 {
                        break;
                    }
                    got += n;
                }
                let n = (frames - at).min(500) as usize;
                assert_eq!(got, n, "{ext} at {at}: frames");
                let start = at as usize * 2;
                let want = &all[start..start + n * 2];
                if let Some(i) = buf[..n * 2].iter().zip(want).position(|(a, b)| a != b) {
                    panic!("{ext} at {at}: sample {i} is {} not {}", buf[i], want[i]);
                }
            }
        }
    }

    /// L-R7: checkpoints whose window is digital silence verify at any alignment, so they are
    /// marked flat and neither the probe nor a seek relies on them.
    /// Fuzz finding (tests/fuzz-findings/flac-damaged-no-checkpoints.flac): a damaged file with
    /// no checkpoints asked for checkpoint 0 and underflowed.
    #[test]
    fn checkpoint_zero_is_not_flat() {
        let empty = SeekIndex {
            hashes: Vec::new(),
            flat: Vec::new(),
        };
        assert!(!empty.is_flat(0));
    }

    #[test]
    fn silent_checkpoints_are_flat_and_seeks_in_such_a_file_stay_exact() {
        let mut b = std::fs::read(fixture("silence-lead.flac")).unwrap();
        // A frame inside the silence (frames are 16 bytes there, from byte 8288).
        for x in b.get_mut(8_452..8_460).unwrap() {
            *x ^= 0x5a;
        }
        let media = || Media::Reader(Box::new(io::Cursor::new(b.clone())), Some("flac".into()));
        let probed = probe_media(media()).unwrap();
        assert!(!probed.warnings.is_empty(), "damage was met");
        let Seeking::Indexed(index) = &probed.seeking else {
            panic!("{:?}", probed.seeking);
        };
        // 3 s of silence: checkpoints at 8192 · 1..=16 lie inside it, the rest hold the tone.
        for j in 1..=16 {
            assert!(index.is_flat(j), "checkpoint {j}");
        }
        for j in 17..=index.hashes.len() as u64 {
            assert!(!index.is_flat(j), "checkpoint {j}");
        }
        let full = preload(media()).unwrap();
        let all = full.samples();
        let mut d = Decoder::open(media()).unwrap();
        d.seeking = probed.seeking.clone();
        for at in [150_000u64, 100_000, 135_000, 20_000, 170_000] {
            d.seek(at).unwrap();
            let mut buf = vec![0.0; 2 * 300];
            assert_eq!(d.read(&mut buf).unwrap(), 300, "at {at}");
            let start = at as usize * 2;
            assert_eq!(&buf[..], &all[start..start + 600], "at {at}");
        }
    }

    /// Review H-R1: a seek deep into an indexed damaged file decodes from a checkpoint near the
    /// target, not from the start.
    #[test]
    fn indexed_seeks_decode_a_bounded_amount() {
        let mut b = std::fs::read(fixture("tone-4s.ogg")).unwrap();
        for x in b.get_mut(10_888..10_904).unwrap() {
            *x ^= 0x5a;
        }
        let media = || Media::Reader(Box::new(io::Cursor::new(b.clone())), Some("ogg".into()));
        let probed = probe_media(media()).unwrap();
        assert!(matches!(probed.seeking, Seeking::Indexed(_)));
        let mut d = Decoder::open(media()).unwrap();
        d.seeking = probed.seeking.clone();
        for at in [170_000u64, 140_000, 100_000] {
            let before = d.decoded;
            d.seek(at).unwrap();
            let mut buf = vec![0.0; 2 * 256];
            assert_eq!(d.read(&mut buf).unwrap(), 256);
            let cost = d.decoded - before;
            // Pre-roll and the checkpoint window, then at most one spacing forward (plus packet
            // rounding): far less than the `at` frames a decode from the start takes.
            assert!(
                cost < 2 * SEEK_PREROLL + 2 * INDEX_SPACING,
                "seek to {at} decoded {cost}"
            );
        }
    }

    /// Review L-R1: damage met inside a seek (here a file that probed clean but is now damaged:
    /// the packet holding the target no longer decodes) is reported, not just silenced.
    #[test]
    fn damage_met_during_a_seek_is_reported() {
        let mut b = std::fs::read(fixture("tone.m4a")).unwrap();
        for x in b.get_mut(5_964..5_980).unwrap() {
            *x ^= 0x5a;
        }
        let mut src = open_source(
            Media::Reader(Box::new(io::Cursor::new(b)), None),
            Seeking::Direct,
        )
        .unwrap();
        src.seek(16_500).unwrap();
        let mut buf = vec![0.0; 2 * 100];
        assert_eq!(src.read(&mut buf).unwrap(), 100);
        assert!(
            buf.iter().all(|&x| x == 0.0),
            "the damaged packet plays as silence"
        );
        let w = src.take_warnings();
        assert!(
            w.contains(&MediaWarning {
                kind: WarningKind::Missing,
                at: 16_384,
                frames: 1_024
            }),
            "{w:?}"
        );
    }

    /// Without frame-exact timestamps, positions are counted and a seek decodes forward from the
    /// start: slower, equally exact.
    #[test]
    fn counted_positions_seek_exactly() {
        for name in ["tone.flac", "tone.mp3", "tone.ogg"] {
            let full = preload(Media::Path(fixture(name))).unwrap();
            let all = full.samples();
            let mut d = Decoder::open(Media::Path(fixture(name))).unwrap();
            d.ts_per_frame = None;
            for at in [9_000u64, 0, 4_097, 21_000] {
                d.seek(at).unwrap();
                let mut buf = vec![0.0; 2 * 500];
                assert_eq!(d.read(&mut buf).unwrap(), 500, "{name} at {at}");
                let start = at as usize * 2;
                assert_eq!(&buf[..], &all[start..start + 1000], "{name} at {at}");
            }
        }
    }

    #[test]
    fn scale_round_is_exact_and_saturates() {
        assert_eq!(scale_round(44_100, 48_000, 44_100), 48_000);
        assert_eq!(scale_round(1, 48_000, 44_100), 1);
        assert_eq!(scale_round(u64::MAX, 384_000, 1), u64::MAX);
        assert_eq!(scale_round(10, 1, 0), 0);
    }
}
