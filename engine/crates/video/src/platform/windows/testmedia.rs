// SPDX-License-Identifier: GPL-3.0-or-later

//! Test support: media files made at test time (`openlab-stage --make-test-media ...`), so no
//! test needs a checked-in movie. Every frame is the test card ([`crate::card`]) for its own
//! frame number: a test that reads a stage back knows which frame of the file is shown.
//!
//! H.264 and HEVC frames come from Media Foundation's encoders where this Windows has them and
//! are put in a file of openLab's own (`mov::write`), so their times, tails and sound tracks
//! are exactly what was asked; stills are written by the imaging component. Windows encodes no
//! ProRes, and AAC tracks are not made here: both fail the command, and the test that wanted
//! the file is skipped or fails. It never passes without it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
    GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormatBlackWhite, WICBitmapEncoderNoCache,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFSample, IMFSinkWriter, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MFMediaType_Video, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_RGB32,
    MFVideoInterlace_Progressive, eAVEncH264VProfile_Base,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HRESULT, HSTRING, PCWSTR, s, w};

use super::media::{Mf, decodes_in_hardware, given, mf, system_function};
use super::still::factory;
use crate::card;
use crate::mov;
use crate::platform::testspec::{
    self, card_rgba, hap_kind, sound_tracks, sounds, still_pixels, tail_of, write_hap_movie,
};

/// Makes the file `args` ask for (`testspec::parse`).
pub fn make(args: &[String]) -> Result<(), String> {
    testspec::parse(args, movie, still)
}

fn failed(e: windows::core::Error) -> String {
    format!("the test file cannot be made: {e}")
}

/// RGBA to BGRA and back.
fn swapped(mut px: Vec<u8>) -> Vec<u8> {
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    px
}

/// Writes the still `kind` (`testspec::parse`) to `path`.
pub fn still(kind: &str, path: &Path) -> Result<(), String> {
    let (w, h, px) = match kind {
        "huge-png" => {
            // One bit a pixel, all black.
            let (w, h) = (16384u32, 8192u32);
            let px = vec![0; (w / 8 * h) as usize];
            let format = GUID_WICPixelFormatBlackWhite;
            return image(
                path,
                &GUID_ContainerFormatPng,
                format,
                (w, h),
                w / 8,
                &px,
                None,
            );
        }
        _ => still_pixels(kind),
    };
    let container = match kind {
        "jpeg" => GUID_ContainerFormatJpeg,
        "tiff" => GUID_ContainerFormatTiff,
        _ if kind == "png" || kind.ends_with("-png") => GUID_ContainerFormatPng,
        _ => return Err(format!("unknown still {kind}")),
    };
    let (w, h) = (w as u32, h as u32);
    let format = GUID_WICPixelFormat32bppBGRA;
    image(path, &container, format, (w, h), w * 4, &swapped(px), None)
}

/// A JPEG of four bands left to right (400 x 100 as stored) with an orientation tag.
#[cfg(test)]
pub fn oriented_jpeg(path: &Path, orientation: u16) -> Result<(), String> {
    let (w, h, px) = testspec::bands(400, 100, false);
    let (w, h) = (w as u32, h as u32);
    let jpeg = GUID_ContainerFormatJpeg;
    let format = GUID_WICPixelFormat32bppBGRA;
    image(
        path,
        &jpeg,
        format,
        (w, h),
        w * 4,
        &swapped(px),
        Some(orientation),
    )
}

/// Writes one picture of `px` in `format` to a new file at `path`.
fn image(
    path: &Path,
    container: &GUID,
    format: GUID,
    (w, h): (u32, u32),
    stride: u32,
    px: &[u8],
    orientation: Option<u16>,
) -> Result<(), String> {
    let factory = factory()?;
    // SAFETY: plain calls on live COM objects; the path, the pixels (`h` rows of `stride`
    // bytes, whose length is passed) and every out parameter are alive for their calls.
    unsafe {
        let stream = factory.CreateStream().map_err(failed)?;
        stream
            .InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)
            .map_err(failed)?;
        let encoder = factory
            .CreateEncoder(container, std::ptr::null())
            .map_err(failed)?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(failed)?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, std::ptr::null_mut())
            .map_err(failed)?;
        let frame = frame.ok_or("no picture in the new file")?;
        frame.Initialize(None).map_err(failed)?;
        frame.SetSize(w, h).map_err(failed)?;
        if let Some(orientation) = orientation {
            let tag = PROPVARIANT::from(orientation);
            frame
                .GetMetadataQueryWriter()
                .and_then(|m| m.SetMetadataByName(w!("/app1/ifd/{ushort=274}"), &tag))
                .map_err(failed)?;
        }
        // The encoder says the nearest format it has; the pixels are converted to that.
        let mut taken = format;
        frame.SetPixelFormat(&mut taken).map_err(failed)?;
        if taken == format {
            frame.WritePixels(h, stride, px).map_err(failed)?;
        } else {
            let bitmap = factory
                .CreateBitmapFromMemory(w, h, &format, stride, px)
                .map_err(failed)?;
            frame
                .WriteSource(&bitmap, std::ptr::null())
                .map_err(failed)?;
        }
        frame.Commit().map_err(failed)?;
        encoder.Commit().map_err(failed)
    }
}

fn movie(kind: &str, path: &Path, frames: u16, fps: i32) -> Result<(), String> {
    let mut parts = kind.split('+');
    let (kind, tail) = tail_of(parts.next().unwrap_or_default())?;
    let sounds = sounds(&parts.collect::<Vec<_>>())?;
    if let Some(hap) = hap_kind(kind)? {
        return write_hap_movie(path, &hap, frames, fps, tail, &sounds);
    }
    let codec = match kind {
        "h264" => MFVideoFormat_H264,
        "hevc" => MFVideoFormat_HEVC,
        _ => return Err(format!("no encoder for {kind} here")),
    };
    if sounds.iter().any(|s| s.aac) {
        return Err("no AAC test tracks here".into());
    }
    // Encoded into a file of Windows' own first, whose frames are then put in ours.
    let encoded = path.with_extension("encoded.mp4");
    let read = encode(mf()?, codec, &encoded, frames, fps).and_then(|()| frames_of(&encoded));
    let _ = std::fs::remove_file(&encoded);
    let (track, data) = read?;
    if data.len() != usize::from(frames) {
        return Err(format!("{} frames came out for {frames}", data.len()));
    }
    let mut tracks = vec![mov::write::Track {
        entry: track.entry,
        size: Some((card::WIDTH as u16, card::HEIGHT as u16)),
        ticks: fps as u32 * 100,
        samples: mov::write::Samples::Frames { each: 100, data },
        hold: tail.still * 100,
        alone: track.alone,
    }];
    tracks.extend(sound_tracks(&sounds, frames, fps, tail));
    std::fs::write(path, mov::write::movie(&tracks)).map_err(|e| e.to_string())
}

/// The frames of the movie at `path` in the order stored, which is the order shown.
fn frames_of(path: &Path) -> Result<(mov::Track, Vec<Vec<u8>>), String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let track = mov::read(&mut file, |_| true)?;
    if !track.samples.is_sorted_by_key(|s| s.offset) {
        return Err("the encoder does not store frames in the order shown".into());
    }
    let data = (track.samples.iter())
        .map(|s| {
            let mut data = vec![0; s.len as usize];
            file.seek(SeekFrom::Start(s.offset))?;
            file.read_exact(&mut data)?;
            Ok(data)
        })
        .collect::<std::io::Result<_>>()
        .map_err(|e| e.to_string())?;
    Ok((track, data))
}

type CreateWriter = unsafe extern "system" fn(
    PCWSTR,
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
    *mut Option<IMFSinkWriter>,
) -> HRESULT;
type CreateBuffer = unsafe extern "system" fn(u32, *mut Option<IMFMediaBuffer>) -> HRESULT;
type CreateSample = unsafe extern "system" fn(*mut Option<IMFSample>) -> HRESULT;

/// Two numbers as Media Foundation packs a size or a rate.
fn pair(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}

/// Encodes the cards of `frames` frames at `fps` with this Windows' software encoder.
fn encode(mf: &Mf, codec: GUID, path: &Path, frames: u16, fps: i32) -> Result<(), String> {
    let missing = "this Windows writes no movies";
    let (platform, writing) = (w!("mfplat.dll"), w!("mfreadwrite.dll"));
    let (width, height) = (card::WIDTH as u32, card::HEIGHT as u32);
    let path = HSTRING::from(path);
    // SAFETY: each function has its documented signature; plain calls on live COM objects with
    // attributes of the types their keys hold; a buffer is written only while locked, and only
    // as many bytes as it was made with; every out parameter is a local.
    unsafe {
        let writer: CreateWriter =
            system_function(writing, s!("MFCreateSinkWriterFromURL")).ok_or(missing)?;
        let new_buffer: CreateBuffer =
            system_function(platform, s!("MFCreateMemoryBuffer")).ok_or(missing)?;
        let new_sample: CreateSample =
            system_function(platform, s!("MFCreateSample")).ok_or(missing)?;
        let none = std::ptr::null_mut();
        let writer = given(|out| writer(PCWSTR(path.as_ptr()), none, none, out)).map_err(failed)?;
        let picture = |format: &GUID| {
            let t = mf.media_type()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, format)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps as u32, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            windows::core::Result::Ok(t)
        };
        let to = picture(&codec).map_err(failed)?;
        to.SetUINT32(&MF_MT_AVG_BITRATE, 8_000_000)
            .map_err(failed)?;
        if codec == MFVideoFormat_H264 {
            // Baseline: every frame is stored in the order it is shown.
            to.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)
                .map_err(failed)?;
        }
        let stream = writer
            .AddStream(&to)
            .map_err(|e| format!("this Windows has no encoder for it ({e})"))?;
        let from = picture(&MFVideoFormat_RGB32).map_err(failed)?;
        // The top row first.
        from.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)
            .map_err(failed)?;
        writer
            .SetInputMediaType(stream, &from, None::<&IMFAttributes>)
            .map_err(|e| format!("this Windows has no encoder for it ({e})"))?;
        writer.BeginWriting().map_err(failed)?;
        let ticks = |frame: u16| i64::from(frame) * 10_000_000 / i64::from(fps);
        for frame in 0..frames {
            let px = swapped(card_rgba(frame, false));
            let len = px.len() as u32;
            let buffer = given(|out| new_buffer(len, out)).map_err(failed)?;
            let mut at = std::ptr::null_mut();
            buffer.Lock(&mut at, None, None).map_err(failed)?;
            std::ptr::copy_nonoverlapping(px.as_ptr(), at, px.len());
            buffer.Unlock().map_err(failed)?;
            buffer.SetCurrentLength(len).map_err(failed)?;
            let sample = given(|out| new_sample(out)).map_err(failed)?;
            sample.AddBuffer(&buffer).map_err(failed)?;
            sample.SetSampleTime(ticks(frame)).map_err(failed)?;
            sample
                .SetSampleDuration(ticks(frame + 1) - ticks(frame))
                .map_err(failed)?;
            writer.WriteSample(stream, &sample).map_err(failed)?;
        }
        writer.Finalize().map_err(failed)
    }
}

/// Whether the movie at `path` is decoded by this machine's graphics card: `Ok(true)`
/// hardware, `Ok(false)` software. Tests use it to tell whether a movie's frames depend on a
/// machine's video hardware.
pub fn uses_hardware_decoder(path: &str) -> Result<bool, String> {
    use crate::platform::pictures::Source;
    super::media::Movie::open(path)?;
    Ok(decodes_in_hardware())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decoder query answers for a movie this Windows plays and refuses a file with no
    /// video track.
    #[test]
    fn the_decoder_query_answers_for_a_movie_and_refuses_a_still() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let arg = |name: &str| path(name).to_str().unwrap().to_owned();
        make(&["hap".into(), arg("clip.mov"), "5".into(), "25".into()]).unwrap();
        make(&["png".into(), arg("card.png")]).unwrap();
        assert!(uses_hardware_decoder(&arg("clip.mov")).is_ok());
        assert!(uses_hardware_decoder(&arg("card.png")).is_err());
        assert!(uses_hardware_decoder(&arg("gone.mov")).is_err());
    }
}
