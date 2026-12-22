// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: how the pictures Video cues play are read (`platform::pictures` does the rest): a
//! still with the imaging component (`still`), a movie with Media Foundation's source reader,
//! on the graphics card's decoder where there is one. Windows has no HAP decoder and hands over
//! no samples of a codec it does not know: a HAP movie's frames are read from the file by its
//! own index (`mov`) and unwrapped here.
//!
//! Each frame is copied out to ordinary memory on its decode thread, whichever decoder made it,
//! so the drawing has nothing to wait for and a decoder that fails takes no texture with it.
//!
//! A movie cut short under its reader (damaged part-way while it plays) plays to the damage:
//! Media Foundation reads well ahead of the frame it hands out and would fail at once on the
//! missing data, so the stream reads it as zeros (`stream`) and the reader fails at the first
//! frame whose data, by the movie's own index, the file no longer holds or was read as zeros.

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, IMFAttributes, IMFByteStream, IMFDXGIDeviceManager, IMFMediaType, IMFSample,
    IMFSourceReader, IMFSourceReaderEx, MF_BYTESTREAM_CONTENT_TYPE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_D3D_MANAGER,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MF_XVP_DISABLE_FRC,
    MF2DBuffer_LockFlags_Read, MFMediaType_Video, MFSTARTUP_LITE, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, s, w};

use crate::hap::{self, Variant};
use crate::mov;
use crate::platform::pictures::{Frame, Source, hap_variant, picture_size};
use crate::platform::probing::fourcc_text;

use super::stream::{self, Zeroed};

type CreateByteStream =
    unsafe extern "system" fn(*mut std::ffi::c_void, *mut Option<IMFByteStream>) -> HRESULT;
type CreateReader = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
    *mut Option<IMFSourceReader>,
) -> HRESULT;
type CreateManager =
    unsafe extern "system" fn(*mut u32, *mut Option<IMFDXGIDeviceManager>) -> HRESULT;

/// Media Foundation's entry points. They are looked up at run time: some editions of Windows
/// come without it (an N edition before its feature pack, a bare server), and there the stage
/// host must still start and draw everything else.
pub struct Mf {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    attributes: unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT,
    media_type: unsafe extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT,
    byte_stream: CreateByteStream,
    manager: CreateManager,
    reader: CreateReader,
}

/// The function `name` of a system library, as the type asked for.
///
/// # Safety
/// `F` is the function pointer type the library documents for `name`.
pub unsafe fn system_function<F: Copy>(library: PCWSTR, name: PCSTR) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: a library of Windows' own folder, never unloaded; the function's type is the
    // caller's word, and a function pointer is as large as `F` (checked above).
    unsafe {
        let library = LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let found = GetProcAddress(library, name)?;
        Some(std::mem::transmute_copy::<_, F>(&found))
    }
}

/// Media Foundation, started, or why there is none.
pub fn mf() -> Result<&'static Mf, String> {
    static MF: OnceLock<Result<Mf, String>> = OnceLock::new();
    MF.get_or_init(|| {
        super::com()?;
        let (platform, reading) = (w!("mfplat.dll"), w!("mfreadwrite.dll"));
        // SAFETY: each type is the function's documented signature.
        let found = unsafe {
            (|| {
                Some(Mf {
                    startup: system_function(platform, s!("MFStartup"))?,
                    attributes: system_function(platform, s!("MFCreateAttributes"))?,
                    media_type: system_function(platform, s!("MFCreateMediaType"))?,
                    byte_stream: system_function(platform, s!("MFCreateMFByteStreamOnStream"))?,
                    manager: system_function(platform, s!("MFCreateDXGIDeviceManager"))?,
                    reader: system_function(reading, s!("MFCreateSourceReaderFromByteStream"))?,
                })
            })()
        };
        let mf = found.ok_or(
            "this Windows has no media playback (its Media Feature Pack is not installed)",
        )?;
        // SAFETY: the start call every user of it makes once, with its own version.
        unsafe { (mf.startup)(MF_VERSION, MFSTARTUP_LITE) }
            .ok()
            .map_err(|e| format!("Windows' media playback did not start ({e})"))?;
        Ok(mf)
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// What a call that fills an out parameter gave, or its error.
pub fn given<T>(call: impl FnOnce(*mut Option<T>) -> HRESULT) -> Result<T, windows::core::Error> {
    let mut out = None;
    call(&mut out).ok()?;
    out.ok_or_else(windows::core::Error::empty)
}

impl Mf {
    /// `file` as Media Foundation reads it, opened by openLab (`stream`), at least `keep` bytes
    /// long, where it reads zeros marked in `zeroed`.
    pub fn byte_stream(
        &self,
        file: Arc<File>,
        keep: u64,
        zeroed: &Zeroed,
    ) -> windows::core::Result<IMFByteStream> {
        let stream = stream::open(file, keep, zeroed.clone());
        // SAFETY: a live stream, and a local out parameter alive for the call.
        given(|out| unsafe { (self.byte_stream)(stream.as_raw(), out) })
    }

    pub fn attributes(&self) -> windows::core::Result<IMFAttributes> {
        // SAFETY: the out parameter is a local alive for the call.
        given(|out| unsafe { (self.attributes)(out, 4) })
    }

    pub fn media_type(&self) -> windows::core::Result<IMFMediaType> {
        // SAFETY: the out parameter is a local alive for the call.
        given(|out| unsafe { (self.media_type)(out) })
    }

    /// A reader of the movie `file` (read as `keep` bytes long at least, zeros marked in
    /// `zeroed`), its first video track alone selected, decoding to RGB; on the graphics card's
    /// decoder with `manager`.
    fn open(
        &self,
        file: Arc<File>,
        keep: u64,
        zeroed: &Zeroed,
        manager: Option<&IMFDXGIDeviceManager>,
    ) -> windows::core::Result<IMFSourceReader> {
        // SAFETY: plain calls on live COM objects with attributes of the types their keys hold;
        // every out parameter is alive for its call.
        unsafe {
            // What is in it is named, so no reader guesses.
            let stream = self.byte_stream(file, keep, zeroed)?;
            if let Ok(attributes) = stream.cast::<IMFAttributes>() {
                let _ = attributes.SetString(&MF_BYTESTREAM_CONTENT_TYPE, w!("video/mp4"));
            }
            let attributes = self.attributes()?;
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            if let Some(manager) = manager {
                attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
                attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            }
            let reader = given(|out| (self.reader)(stream.as_raw(), attributes.as_raw(), out))?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let wanted = self.media_type()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            // Drawn as the file holds it: the same turn on both sides is no turn.
            if let Ok(turn) = reader
                .GetNativeMediaType(VIDEO, 0)
                .and_then(|native| native.GetUINT32(&MF_MT_VIDEO_ROTATION))
            {
                wanted.SetUINT32(&MF_MT_VIDEO_ROTATION, turn)?;
            }
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
            keep_frame_times(&reader);
            Ok(reader)
        }
    }
}

/// Turns off the frame rate conversion of the reader's video processor, if it has one: it
/// gives each frame the time of an even rate (the movie's length over its frame count), so a
/// movie whose last frame is held for seconds would play its frames too slowly. Each frame is
/// to keep its own time; the stage paces them.
fn keep_frame_times(reader: &IMFSourceReader) {
    let Ok(reader) = reader.cast::<IMFSourceReaderEx>() else {
        return;
    };
    for n in 0..8 {
        let mut transform = None;
        // SAFETY: a query of a live reader with a local out parameter alive for the call; the
        // attribute set is the transform's own.
        unsafe {
            if reader
                .GetTransformForStream(VIDEO, n, None, &mut transform)
                .is_err()
            {
                return;
            }
            if let Some(attributes) = transform.and_then(|t| t.GetAttributes().ok()) {
                let _ = attributes.SetUINT32(&MF_XVP_DISABLE_FRC, 1);
            }
        }
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Media Foundation counts time in these a second.
const TICKS: f64 = 1e7;

/// The graphics card's decoder, shared by every movie.
struct Decoder {
    device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
}

// SAFETY: a Direct3D 11 device (its context set thread-safe below) and Media Foundation's device
// manager are made to be used from any thread, with no apartment of their own.
unsafe impl Send for Decoder {}

/// The manager movies decode with on the graphics card; `None` where there is no card, or it
/// cannot: they decode in software. A card that was lost (its driver restarted) gets a new one.
fn decoder(mf: &Mf) -> Option<IMFDXGIDeviceManager> {
    static SHARED: Mutex<Option<Decoder>> = Mutex::new(None);
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: a plain query of a live device.
    let there = |d: &Decoder| unsafe { d.device.GetDeviceRemovedReason() }.is_ok();
    if !shared.as_ref().is_some_and(there) {
        *shared = hardware(mf);
    }
    shared.as_ref().map(|d| d.manager.clone())
}

fn hardware(mf: &Mf) -> Option<Decoder> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device = None;
    // SAFETY: plain calls whose out parameters are locals alive for them; the device is made
    // thread-safe before it is shared, as the manager requires.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .ok()?;
        let device: ID3D11Device = device?;
        let card = device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?;
        // Microsoft's own software renderer stands in for a missing card: no decoder there.
        let about = card.GetDesc().ok()?;
        if about.VendorId == 0x1414 {
            return None;
        }
        let _ = (device.cast::<ID3D11Multithread>().ok()?).SetMultithreadProtected(true);
        let mut token = 0;
        let manager = given(|out| (mf.manager)(&mut token, out)).ok()?;
        manager.ResetDevice(&device, token).ok()?;
        Some(Decoder { device, manager })
    }
}

/// Whether movies are decoded by the graphics card here.
#[cfg(feature = "test-support")]
pub fn decodes_in_hardware() -> bool {
    mf().is_ok_and(|mf| decoder(mf).is_some())
}

/// How a reader's frames lie in memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The whole frame's pixels (a decoder's are whole blocks).
    frame: (u32, u32),
    /// The part of it that is picture: its left, top, width and height.
    picture: [u32; 4],
    /// Bytes from one row to the next in a plain buffer; negative: the bottom row comes first.
    stride: i32,
}

impl Layout {
    fn of(reader: &IMFSourceReader) -> windows::core::Result<Self> {
        // SAFETY: plain queries of a live reader's media type; the aperture is read into a local
        // of its size.
        unsafe {
            let now = reader.GetCurrentMediaType(VIDEO)?;
            let size = now.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as u32, size as u32);
            let mut area = [0u8; 16];
            let shown = now.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None);
            let picture = match (shown, area) {
                // Two offsets (a fraction and a whole number of 16 bits each) and a size.
                (Ok(()), [_, _, x0, x1, _, _, y0, y1, w0, w1, w2, w3, h0, h1, h2, h3]) => {
                    let side = |b: [u8; 4]| i32::from_le_bytes(b).max(0).cast_unsigned();
                    let offset = |b: [u8; 2]| i16::from_le_bytes(b).max(0).cast_unsigned();
                    [
                        u32::from(offset([x0, x1])),
                        u32::from(offset([y0, y1])),
                        side([w0, w1, w2, w3]),
                        side([h0, h1, h2, h3]),
                    ]
                }
                _ => [0, 0, w, h],
            };
            let [x, y, pw, ph] = picture;
            let inside = pw > 0
                && ph > 0
                && x.checked_add(pw).is_some_and(|r| r <= w)
                && y.checked_add(ph).is_some_and(|b| b <= h);
            Ok(Self {
                frame: (w, h),
                picture: if inside { picture } else { [0, 0, w, h] },
                stride: now
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map_or(w.saturating_mul(4).cast_signed(), u32::cast_signed),
            })
        }
    }

    /// The picture's pixels out of `bytes`, a buffer of rows `stride` bytes apart whose top row
    /// starts at `top`.
    fn picture_of(&self, bytes: &[u8], top: usize, stride: isize) -> Option<Vec<u8>> {
        let [x, y, w, h] = self.picture.map(|v| v as usize);
        let mut out = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
        for row in y..y + h {
            let start = top.checked_add_signed(stride.checked_mul(row.cast_signed())?)?;
            let start = start.checked_add(x * 4)?;
            out.extend_from_slice(bytes.get(start..start.checked_add(w * 4)?)?);
        }
        Some(out)
    }
}

/// Reads a movie in order.
pub enum Reader {
    Decoded {
        reader: IMFSourceReader,
        layout: Cell<Layout>,
    },
    /// The next of a HAP movie's frames.
    Stored(Cell<usize>),
}

/// A frame read, its pixels not yet copied out.
pub enum Sample {
    Decoded(IMFSample, Layout),
    Stored(mov::Sample),
}

/// A movie's index, and the file itself for a HAP movie's frames.
pub struct Movie {
    path: String,
    index: mov::Track,
    /// The file it was opened from, which every later reader reads too (`stream::again`).
    file: Arc<File>,
    /// A HAP movie's flavour: its frames are read as stored and unwrapped here.
    hap: Option<Variant>,
    size: (u32, u32),
    frame: f64,
    length: f64,
    /// What Media Foundation's times are short of the movie's by, in seconds (it may count from
    /// the first frame decoded, where the movie's own list says when that is shown).
    shift: f64,
    /// The reader the open read its first frame with, for the first place asked.
    first: RefCell<Option<(IMFSourceReader, Layout)>>,
    /// How long its streams read the file as at least (`kept`).
    keep: u64,
    /// Where any of its streams read zeros.
    zeroed: Zeroed,
    /// The file's length and the zeros' place last looked at, and the time of the first frame
    /// shown whose data was then not all in the file (`None`: every frame's was).
    cut: Cell<Option<(Looked, Option<f64>)>>,
}

/// A file's length, and where its streams first read zeros.
type Looked = (u64, Option<u64>);

/// The reader's next frame and its time in seconds as Media Foundation counts it.
fn read_next(
    reader: &IMFSourceReader,
    layout: &Cell<Layout>,
) -> Result<Option<(f64, IMFSample)>, String> {
    let failed = |e: windows::core::Error| format!("the movie cannot be read on ({e})");
    loop {
        let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
        // SAFETY: the out parameters are locals alive for the call.
        unsafe {
            reader.ReadSample(
                VIDEO,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )
        }
        .map_err(failed)?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err("the movie cannot be read on".into());
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            layout.set(Layout::of(reader).map_err(failed)?);
        }
        if let Some(sample) = sample {
            return Ok(Some((time as f64 / TICKS, sample)));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        // A read holding no frame (a gap the file marks) is passed over.
    }
}

impl Movie {
    /// The movie's length in seconds.
    pub fn length(&self) -> f64 {
        self.length
    }

    /// The time of the first frame shown whose data is not all in the file now, or reaches
    /// where a stream read zeros (it may have been decoded from them, even if the file is whole
    /// again), if there is one: the file was cut short since its index was read. Worked out
    /// again only when the length or the zeros' place changed; a length that cannot be read is
    /// taken as unchanged.
    fn cut_at(&self) -> Option<f64> {
        let seen = self.cut.get();
        let zeroed = self.zeroed.from();
        let len = (self.file.metadata().map(|m| m.len()))
            .unwrap_or_else(|_| seen.map_or(u64::MAX, |((len, _), _)| len));
        if let Some((was, at)) = seen
            && was == (len, zeroed)
        {
            return at;
        }
        let at = cut_time(&self.index, len, zeroed);
        self.cut.set(Some(((len, zeroed), at)));
        at
    }

    /// A movie Media Foundation decodes, by its index: its first frame is decoded here, on the
    /// graphics card's decoder if that can, else in software.
    fn decoded(path: &str, index: mov::Track, file: Arc<File>) -> Result<Self, String> {
        // Refused by its stated size before any frame is decoded and copied.
        picture_size(index.size.0 as usize, index.size.1 as usize)?;
        let mf = mf()?;
        let keep = kept(&index, file.metadata().map_or(0, |m| m.len()));
        let zeroed = Zeroed::default();
        let start = |manager: Option<&IMFDXGIDeviceManager>| {
            let file = stream::again(path, &file);
            let reader = (mf.open(file, keep, &zeroed, manager)).map_err(|e| {
                format!(
                    "Windows has no decoder for it ({}): {}",
                    fourcc_text(index.code),
                    e.message().trim()
                )
            })?;
            let layout = Cell::new(Layout::of(&reader).map_err(|e| e.to_string())?);
            let (time, sample) = read_next(&reader, &layout)?.ok_or("it holds no frames")?;
            // A decoder that only fails once its picture is wanted is found out here.
            pixels(&sample, &layout.get())?;
            Ok::<_, String>((reader, layout.get(), time))
        };
        let started = match decoder(mf) {
            Some(card) => start(Some(&card)).or_else(|_| start(None)),
            None => start(None),
        };
        // Nothing of its first frame is in the file (cut short since its index was read), or
        // it was read as zeros: whatever Media Foundation made of it, it is not the picture.
        let len = file.metadata().map_or(u64::MAX, |m| m.len());
        let first = (index.samples.iter()).map(|s| s.time).reduce(f64::min);
        if let (Some(first), Some(cut)) = (first, cut_time(&index, len, zeroed.from()))
            && cut <= first
        {
            return Err("the movie is cut short".into());
        }
        let (reader, layout, time) = started?;
        let [_, _, w, h] = layout.picture;
        // SAFETY: plain queries of a live reader.
        let (rate, length) = unsafe {
            (
                reader
                    .GetCurrentMediaType(VIDEO)
                    .and_then(|t| t.GetUINT64(&MF_MT_FRAME_RATE)),
                reader.GetPresentationAttribute(
                    MF_SOURCE_READER_MEDIASOURCE.0 as u32,
                    &MF_PD_DURATION,
                ),
            )
        };
        let fps = if index.fps > 0.0 {
            index.fps
        } else {
            rate.map_or(0.0, |r| (r >> 32) as f64 / (r as u32).max(1) as f64)
        };
        let length = if index.length > 0.0 {
            index.length
        } else {
            length
                .and_then(|v| u64::try_from(&v))
                .map_or(0.0, |n| n as f64 / TICKS)
        };
        Ok(Self {
            path: path.into(),
            shift: index.first.map_or(0.0, |first| first - time),
            index,
            file,
            hap: None,
            size: picture_size(w as usize, h as usize)?,
            frame: frame_time(fps)?,
            length,
            first: RefCell::new(Some((reader, layout))),
            keep,
            zeroed,
            cut: Cell::new(None),
        })
    }

    /// The HAP frame `sample` as the file holds it, unwrapped into its texture.
    fn hap_frame(&self, sample: mov::Sample, variant: Variant, time: f64) -> Result<Frame, String> {
        let (w, h) = self.size;
        let most = variant.max_frame_len(w, h);
        if most.is_none_or(|most| sample.len as usize > most) {
            return Err("a HAP frame is damaged (it is larger than its picture allows)".into());
        }
        let mut bytes = vec![0; sample.len as usize];
        let mut file = &*self.file;
        file.seek(SeekFrom::Start(sample.offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::UnexpectedEof => "the movie is cut short".to_owned(),
                _ => format!("the movie cannot be read ({e})"),
            })?;
        Ok(Frame {
            time,
            size: self.size,
            pixels: hap::unwrap(&bytes, variant, w, h)?,
            stride: variant.row_bytes(w),
            opaque: false,
            hap: Some(variant),
        })
    }
}

/// How long a movie's streams read its file as at least, the file `len` bytes long when its
/// index was read: as far as its frames' data reaches by the index (0 where it lists no frames:
/// a movie in fragments), and never past `len`. A movie whole when opened has every frame
/// within that, so one cut short later plays to the cut; and Media Foundation, told this as the
/// stream's size, is never told more than the file truly held, whatever a damaged index claims.
/// A movie already cut short when opened reads short at the file's end, as any file does: its
/// reader may fail before the cut, never shows a frame past it.
fn kept(index: &mov::Track, len: u64) -> u64 {
    (index.samples.iter())
        .map(|s| s.offset.saturating_add(u64::from(s.len)))
        .max()
        .unwrap_or(0)
        .min(len)
}

/// The time of the first frame shown whose data reaches past `len` or to `zeroed`.
fn cut_time(index: &mov::Track, len: u64, zeroed: Option<u64>) -> Option<f64> {
    let whole = zeroed.map_or(len, |at| at.min(len));
    (index.samples.iter())
        .filter(|s| s.offset.saturating_add(u64::from(s.len)) > whole)
        .map(|s| s.time)
        .reduce(f64::min)
}

/// One frame's time at `fps`.
fn frame_time(fps: f64) -> Result<f64, String> {
    if fps.is_finite() && fps > 0.0 {
        Ok(1.0 / fps)
    } else {
        Err("its frame rate cannot be read".into())
    }
}

/// `sample`'s picture as BGRA pixels, rows of its width's bytes (their fourth byte means
/// nothing).
fn pixels(sample: &IMFSample, layout: &Layout) -> Result<Vec<u8>, String> {
    let failed = |e: windows::core::Error| format!("a frame cannot be read ({e})");
    let short = || "a frame is smaller than its picture".to_owned();
    // SAFETY: plain calls on live COM objects. A locked buffer's memory is the length the lock
    // gives from the start it gives, and is read before its unlock; `picture_of` reads only
    // inside it.
    unsafe {
        let buffer = sample.GetBufferByIndex(0).map_err(failed)?;
        // A decoder's own frame (on the graphics card, copied back by this lock): it says itself
        // how its rows lie.
        if let Ok(flat) = buffer.cast::<IMF2DBuffer2>() {
            let (mut top, mut start) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut stride, mut len) = (0i32, 0u32);
            flat.Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &mut top,
                &mut stride,
                &mut start,
                &mut len,
            )
            .map_err(failed)?;
            let out = if start.is_null() || top < start {
                None
            } else {
                let bytes = std::slice::from_raw_parts(start, len as usize);
                layout.picture_of(bytes, top.offset_from_unsigned(start), stride as isize)
            };
            let _ = flat.Unlock2D();
            return out.ok_or_else(short);
        }
        let (mut start, mut len) = (std::ptr::null_mut(), 0u32);
        buffer
            .Lock(&mut start, None, Some(&mut len))
            .map_err(failed)?;
        let out = if start.is_null() {
            None
        } else {
            let bytes = std::slice::from_raw_parts(start, len as usize);
            let stride = layout.stride as isize;
            let top = if stride < 0 {
                stride.unsigned_abs() * (layout.frame.1 as usize).saturating_sub(1)
            } else {
                0
            };
            layout.picture_of(bytes, top, stride)
        };
        let _ = buffer.Unlock();
        out.ok_or_else(short)
    }
}

impl Source for Movie {
    type Reader = Reader;
    type Sample = Sample;

    fn still(file: &str) -> Result<Frame, String> {
        super::still::still(file)
    }

    fn open(path: &str) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("the file cannot be read ({e})"))?;
        // Where every frame is, so a file cut short under its reader is found at the frame the
        // cut reaches. A movie whose index lists no frames (one in fragments) is still played by
        // Media Foundation, without that check; a HAP movie needs them.
        let index = mov::read(&mut file, |_| true)
            .or_else(|_| mov::read(&mut file, |code| Variant::of_code(code).is_some()))?;
        let Some(variant) = hap_variant(index.code)? else {
            return Self::decoded(path, index, Arc::new(file));
        };
        Ok(Self {
            path: path.into(),
            hap: Some(variant),
            size: picture_size(index.size.0 as usize, index.size.1 as usize)?,
            frame: frame_time(index.fps)?,
            length: index.length,
            shift: 0.0,
            first: RefCell::new(None),
            keep: 0,
            zeroed: Zeroed::default(),
            cut: Cell::new(None),
            file: Arc::new(file),
            index,
        })
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn frame_time(&self) -> f64 {
        self.frame
    }

    fn reader(&self, start: f64) -> Result<Reader, String> {
        if self.hap.is_some() {
            let from = (self.index.samples).partition_point(|s| s.time < start);
            return Ok(Reader::Stored(Cell::new(from.saturating_sub(1))));
        }
        let (reader, layout) = match self.first.borrow_mut().take() {
            Some(first) => first,
            None => {
                let mf = mf()?;
                let card = decoder(mf);
                let open = |card: Option<&IMFDXGIDeviceManager>| {
                    let file = stream::again(&self.path, &self.file);
                    mf.open(file, self.keep, &self.zeroed, card)
                };
                let reader = card
                    .as_ref()
                    .and_then(|card| open(Some(card)).ok())
                    .map_or_else(|| open(None), Ok)
                    .map_err(|e| format!("the movie cannot be read ({e})"))?;
                let layout = Layout::of(&reader).map_err(|e| e.to_string())?;
                (reader, layout)
            }
        };
        // The source goes to the frame before it that stands alone, and gives every frame from
        // there.
        let place = ((start - self.shift).max(0.0) * TICKS) as i64;
        // SAFETY: a seek of a live reader, in its default time format (a null id).
        unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(place)) }
            .map_err(|e| format!("the movie cannot be read from there ({e})"))?;
        Ok(Reader::Decoded {
            reader,
            layout: Cell::new(layout),
        })
    }

    fn next(&self, reader: &Reader) -> Result<Option<(f64, Sample)>, String> {
        match reader {
            Reader::Decoded { reader, layout } => {
                let next = read_next(reader, layout)?;
                let next = next.map(|(time, sample)| {
                    (time + self.shift, Sample::Decoded(sample, layout.get()))
                });
                // A frame at or past the cut was, or may have been, decoded from zeros (or the
                // decoder gave up on them and ended): the movie's end is not reached, its file
                // was cut short.
                if let Some(cut) = self.cut_at()
                    && next
                        .as_ref()
                        .is_none_or(|(time, _)| time + self.frame / 2.0 >= cut)
                {
                    return Err("the movie is cut short".into());
                }
                Ok(next)
            }
            Reader::Stored(at) => {
                let next = self.index.samples.get(at.get()).copied();
                at.set(at.get().saturating_add(1));
                Ok(next.map(|s| (s.time, Sample::Stored(s))))
            }
        }
    }

    fn copy(&self, sample: Sample, time: f64) -> Result<Frame, String> {
        match (sample, self.hap) {
            (Sample::Stored(s), Some(variant)) => self.hap_frame(s, variant, time),
            (Sample::Decoded(sample, layout), _) => {
                let [_, _, w, h] = layout.picture;
                if (w, h) != self.size {
                    return Err("the picture changed size".into());
                }
                Ok(Frame {
                    time,
                    size: self.size,
                    pixels: pixels(&sample, &layout)?,
                    stride: w as usize * 4,
                    opaque: true,
                    hap: None,
                })
            }
            (Sample::Stored(_), None) => Err("a frame has no codec".into()),
        }
    }

    /// Nothing reads between the calls: dropping a reader stops it.
    fn cancel(_: Reader) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decoder's frame is whole blocks: only the part that is picture is copied, whichever
    /// way up its rows lie, and a buffer too short for it gives nothing.
    #[test]
    fn only_the_picture_is_copied_out_of_a_decoders_frame() {
        let layout = Layout {
            frame: (4, 3),
            picture: [1, 0, 2, 2],
            stride: 16,
        };
        let bytes: Vec<u8> = (0..48).collect();
        let down = layout.picture_of(&bytes, 0, 16).unwrap();
        assert_eq!(
            down,
            [4, 5, 6, 7, 8, 9, 10, 11, 20, 21, 22, 23, 24, 25, 26, 27]
        );
        let up = layout.picture_of(&bytes, 32, -16).unwrap();
        assert_eq!(up[..8], bytes[36..44]);
        assert_eq!(up[8..], bytes[20..28]);
        assert!(layout.picture_of(&bytes[..20], 0, 16).is_none());
    }

    fn track(samples: &[(u64, u32, f64)]) -> mov::Track {
        mov::Track {
            code: u32::from_be_bytes(*b"avc1"),
            size: (16, 16),
            fps: 25.0,
            length: 1.0,
            first: Some(0.0),
            samples: (samples.iter())
                .map(|&(offset, len, time)| mov::Sample { offset, len, time })
                .collect(),
            entry: Vec::new(),
            alone: Vec::new(),
        }
    }

    /// A stream is read as long as the index's frames need, never longer than the file was
    /// when the movie was opened: an index claiming frames far past it tells Media Foundation
    /// no size the file never had.
    #[test]
    fn a_movies_stream_is_kept_no_longer_than_its_frames_nor_its_file() {
        let sound = track(&[(100, 50, 0.0), (150, 50, 0.04)]);
        assert_eq!(kept(&sound, 1000), 200);
        let claims = track(&[(100, 50, 0.0), (1 << 60, u32::MAX, 0.04)]);
        assert_eq!(kept(&claims, 1000), 1000);
        assert_eq!(kept(&track(&[]), 1000), 0, "a movie in fragments");
    }

    /// The cut is at the first frame shown whose data reaches past the file's end or where
    /// zeros were read, whichever is lower; frames stored after it (a frame shown earlier that
    /// refers to it included) are past it too.
    #[test]
    fn the_cut_is_at_the_first_frame_shown_whose_data_was_missing_or_read_as_zeros() {
        // Stored in decoding order: the frame shown at 0.04 refers to the one at 0.08.
        let index = track(&[(0, 100, 0.0), (100, 100, 0.08), (200, 100, 0.04)]);
        assert_eq!(cut_time(&index, 300, None), None);
        assert_eq!(cut_time(&index, 250, None), Some(0.04));
        assert_eq!(
            cut_time(&index, 300, Some(150)),
            Some(0.04),
            "the file whole again"
        );
        assert_eq!(cut_time(&index, 50, Some(150)), Some(0.0));
        assert_eq!(
            cut_time(&index, 300, Some(300)),
            None,
            "zeros past every frame"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod movie_tests {
    use super::*;
    use crate::platform::native::testmedia;
    use windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING;

    #[test]
    fn a_movie_stated_too_large_is_refused_before_any_frame_is_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.mov");
        std::fs::write(&path, b"not a movie").unwrap();
        let index = mov::Track {
            code: u32::from_be_bytes(*b"avc1"),
            size: (16_384, 16_384),
            fps: 25.0,
            length: 1.0,
            first: Some(0.0),
            samples: Vec::new(),
            entry: Vec::new(),
            alone: Vec::new(),
        };
        let file = Arc::new(File::open(&path).unwrap());
        let path = path.to_string_lossy();
        // A file Media Foundation cannot read gives a decoder error: the size must come first.
        let Err(e) = Movie::decoded(&path, index, file) else {
            panic!("a 16384 x 16384 movie was opened")
        };
        assert!(e.contains("pixels"), "{e}");
    }

    fn made(dir: &std::path::Path, kind: &str) -> Result<String, String> {
        let path = dir.join(format!("{}.mov", kind.replace([':', '~'], "-")));
        let arg = path.to_string_lossy().into_owned();
        testmedia::make(&[kind.into(), arg.clone(), "50".into(), "25".into()])?;
        Ok(arg)
    }

    /// The times of a movie's first frames as Media Foundation reads them: as stored, or
    /// decoded with the plain video processing (no frame rate conversion).
    fn times_read(path: &str, decoded: bool) -> Result<Vec<f64>, String> {
        let mf = mf()?;
        let stream = mf
            .byte_stream(
                Arc::new(File::open(path).map_err(|e| e.to_string())?),
                0,
                &Zeroed::default(),
            )
            .map_err(|e| e.to_string())?;
        let attributes = mf.attributes().map_err(|e| e.to_string())?;
        // SAFETY: plain calls on live COM objects with local out parameters.
        unsafe {
            let read = || -> windows::core::Result<Vec<f64>> {
                if decoded {
                    attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
                }
                let reader = given(|out| (mf.reader)(stream.as_raw(), attributes.as_raw(), out))?;
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
                reader.SetStreamSelection(VIDEO, true)?;
                if decoded {
                    let wanted = mf.media_type()?;
                    wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                    reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
                }
                let layout = Cell::new(Layout::of(&reader)?);
                let mut times = Vec::new();
                while times.len() < 50 {
                    match read_next(&reader, &layout) {
                        Ok(Some((time, _))) => times.push((time * 1000.0).round() / 1000.0),
                        _ => break,
                    }
                }
                Ok(times)
            };
            read().map_err(|e| e.to_string())
        }
    }

    /// Every frame of a movie comes with the time its index gives it, a still tail or not.
    #[test]
    fn a_movies_frames_come_at_their_own_times_with_a_still_tail_or_not() {
        let dir = tempfile::tempdir().unwrap();
        for kind in ["h264", "h264~still:50"] {
            let path = made(dir.path(), kind).unwrap();
            let movie = Movie::open(&path).unwrap();
            let reader = movie.reader(0.0).unwrap();
            let mut times = Vec::new();
            while let Some((time, _)) = movie.next(&reader).unwrap() {
                times.push(time);
            }
            let wrong: Vec<_> = (times.iter().enumerate())
                .filter(|&(n, t)| (t - n as f64 / 25.0).abs() > 0.001)
                .collect();
            assert!(
                times.len() == 50 && wrong.is_empty(),
                "{kind}: {} frames, at the wrong times: {wrong:?}; the file's own times: {:?}; \
                 with the plain video processing: {:?}",
                times.len(),
                times_read(&path, false),
                times_read(&path, true),
            );
            assert!(
                (movie.length() - if kind == "h264" { 2.0 } else { 4.0 }).abs() < 0.001,
                "{kind}: {}",
                movie.length()
            );
        }
    }

    /// A movie being read leaves its file open to others: it may be written, as an editor
    /// saving over it does, and the reader then fails or reads on, never stops others.
    #[test]
    fn a_movie_being_read_leaves_its_file_open_to_others_writing_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = made(dir.path(), "h264").unwrap();
        let movie = Movie::open(&path).unwrap();
        let written = |step: &str| {
            let file = std::fs::OpenOptions::new().write(true).open(&path);
            assert!(file.is_ok(), "{step}: {file:?}");
        };
        written("opened");
        let reader = movie.reader(0.0).unwrap();
        written("reading");
        let _ = movie.next(&reader).unwrap();
        written("a frame read");
    }

    /// Halfway through the data of the frame stored in the middle of the movie: a cut there
    /// leaves half its frames whole. Half the file's bytes would not: an encoder spends most of
    /// a short movie's bytes on its first frames.
    fn middle_frame(index: &mov::Track) -> Option<u64> {
        let mut stored: Vec<_> = index.samples.iter().collect();
        stored.sort_by_key(|s| s.offset);
        let middle = stored.get(stored.len() / 2)?;
        Some(middle.offset + u64::from(middle.len / 2))
    }

    /// A movie cut short under its reader gives every frame whose data the file still holds,
    /// however far ahead Media Foundation reads, and then fails as cut short; a frame wholly
    /// past the cut is never handed out.
    #[test]
    fn a_movie_cut_short_while_read_gives_every_frame_before_the_cut_then_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = made(dir.path(), "h264").unwrap();
        let movie = Movie::open(&path).unwrap();
        let reader = movie.reader(0.0).unwrap();
        for _ in 0..3 {
            movie.next(&reader).unwrap().unwrap();
        }
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(middle_frame(&movie.index).unwrap()).unwrap();
        drop(file);
        let cut = movie.cut_at().expect("frames past the cut");
        let good = (movie.index.samples.iter())
            .filter(|s| s.time < cut)
            .count();
        assert!(good > 10, "{good} frames before the cut at {cut} s");
        let mut times = Vec::new();
        let why = loop {
            match movie.next(&reader) {
                Ok(Some((time, _))) => times.push(time),
                Ok(None) => panic!("ended cleanly after {times:?}"),
                Err(why) => break why,
            }
        };
        assert!(why.contains("cut short"), "{why}");
        assert_eq!(
            times.len() + 3,
            good,
            "every frame before the cut at {cut} s, and none past it: {times:?}"
        );
    }

    /// A movie cut short before its first frame's data after its index was read is refused as
    /// cut short when it is opened, whatever Media Foundation makes of the missing frame.
    #[test]
    fn a_movie_cut_short_before_its_first_frame_is_refused_when_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = made(dir.path(), "h264").unwrap();
        let mut file = File::open(&path).unwrap();
        let index = mov::read(&mut file, |_| true).unwrap();
        let first = (index.samples.iter())
            .min_by(|a, b| a.time.total_cmp(&b.time))
            .copied()
            .unwrap();
        let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.set_len(first.offset).unwrap();
        drop(writer);
        let Err(e) = Movie::decoded(&path, index, Arc::new(file)) else {
            panic!("a movie with none of its first frame was opened")
        };
        assert_eq!(e, "the movie is cut short");
    }

    /// A movie saved over itself in place while it plays: cut short, its stream reads zeros
    /// past the cut (as Media Foundation's reading ahead does), then the file is written back
    /// whole. Every frame before the cut is given; none from the first frame whose data was
    /// read as zeros, though the file holds it again.
    #[test]
    fn a_movie_written_back_after_zeros_were_read_still_fails_at_the_cut() {
        use std::io::Write;
        use windows::Win32::Foundation::S_OK;
        use windows::Win32::System::Com::STREAM_SEEK_SET;

        let dir = tempfile::tempdir().unwrap();
        let path = made(dir.path(), "h264").unwrap();
        let whole = std::fs::read(&path).unwrap();
        let length = whole.len() as u64;
        let movie = Movie::open(&path).unwrap();
        let reader = movie.reader(0.0).unwrap();
        for _ in 0..3 {
            movie.next(&reader).unwrap().unwrap();
        }
        let half = middle_frame(&movie.index).unwrap();
        assert!(
            movie.keep > half + 32,
            "{} of {length} bytes kept",
            movie.keep
        );
        let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.set_len(half).unwrap();
        let file = Arc::new(File::open(&path).unwrap());
        let stream = stream::open(file, movie.keep, movie.zeroed.clone());
        let (mut buffer, mut read) = ([1u8; 64], 0);
        // SAFETY: a live stream; the buffer, its length and the count are alive for each call.
        unsafe {
            stream
                .Seek(half as i64 - 32, STREAM_SEEK_SET, None)
                .unwrap();
            let across = stream.Read(buffer.as_mut_ptr().cast(), 64, Some(&mut read));
            assert_eq!((across, read), (S_OK, 64));
        }
        assert_eq!(movie.zeroed.from(), Some(half));
        writer.seek(SeekFrom::Start(half)).unwrap();
        writer.write_all(&whole[half as usize..]).unwrap();
        drop(writer);
        assert_eq!(std::fs::read(&path).unwrap(), whole, "written back whole");
        let cut = movie.cut_at().expect("frames read as zeros");
        let good = (movie.index.samples.iter())
            .filter(|s| s.time < cut)
            .count();
        assert!(good > 10, "{good} frames before the cut at {cut} s");
        let mut times = Vec::new();
        let why = loop {
            match movie.next(&reader) {
                Ok(Some((time, _))) => times.push(time),
                Ok(None) => panic!("ended cleanly after {times:?}"),
                Err(why) => break why,
            }
        };
        assert!(why.contains("cut short"), "{why}");
        assert_eq!(
            times.len() + 3,
            good,
            "every frame before the cut at {cut} s, and none from it: {times:?}"
        );
    }
}
