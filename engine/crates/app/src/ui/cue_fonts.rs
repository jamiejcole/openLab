// SPDX-License-Identifier: GPL-3.0-or-later

//! The fonts Text cues name, drawn in the inspector as the stage draws them: found among the
//! system's fonts by PostScript name (on Windows with the stage host's stand-ins for names
//! Windows lacks), looked up and read on a thread of their own the first time a cue asks, and
//! kept a few at a time. Until a face is ready, and where this machine has none, the stage's
//! own fallback is drawn.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};

/// Faces kept at once; past it the one drawn longest ago is let go.
pub const MOST_FACES: usize = 8;
/// Names remembered as missing; past it the list starts again.
const MOST_MISSING: usize = 256;
/// Lookups running at once; another waits for a later frame.
const MOST_LOOKUPS: usize = 2;
/// Font files read through for one name.
const MOST_FILES: usize = 5000;
/// Faces of one collection file looked at.
const MOST_IN_COLLECTION: u32 = 64;
/// The largest name table read, in bytes.
const MOST_NAME_TABLE: u32 = 1 << 20;
/// The largest font file loaded, in bytes.
const MOST_FILE: u64 = 64 << 20;

/// The faces found so far, shared by every window.
#[derive(Default)]
struct Faces {
    /// The definitions the app's own fonts were installed with, which every rebuild starts from.
    base: Option<Arc<FontDefinitions>>,
    /// Loaded faces, the one drawn longest ago first: (font name, family name, face).
    kept: Vec<(String, String, Loaded)>,
    /// Names this machine has no usable face for; each was logged once.
    missing: HashSet<String>,
    /// Lookups under way, by font name.
    asked: HashMap<String, mpsc::Receiver<Option<Loaded>>>,
}

/// A face read from its file.
#[derive(Clone)]
struct Loaded {
    data: FontData,
    /// Where its lines fall on the stage; none: as egui lays them out.
    lines: Option<Lines>,
}

type Shared = Arc<Mutex<Faces>>;

fn shared(ctx: &egui::Context) -> Shared {
    let id = egui::Id::unique("cue-fonts");
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(id).clone())
}

/// Remembers the app's own font definitions, which the cue faces are added to.
pub fn set_base(ctx: &egui::Context, base: &FontDefinitions) {
    let faces = shared(ctx);
    let mut faces = faces.lock().unwrap_or_else(PoisonError::into_inner);
    faces.base = Some(Arc::new(base.clone()));
}

/// The face the stage draws a Text cue's `font` in when it lacks it: Windows' own Segoe UI on
/// Windows (the stage host's fallback), the bold system font on macOS (as the macOS app's).
pub fn fallback(size: f32) -> FontId {
    if cfg!(windows) {
        FontId::proportional(size)
    } else {
        super::theme::bold(size)
    }
}

/// The name the stage finds a font by on this system.
fn stage_name(font: &str) -> &str {
    if cfg!(windows) {
        openlab_core::windows_font_stand_in(font)
    } else {
        font
    }
}

/// The family a loaded face is drawn as.
fn family_of(font: &str) -> String {
    format!("cue font {font}")
}

/// A Text cue's `font` at `size`: the font itself once it is loaded; until then, and where this
/// machine has none, the stage's fallback. Never reads a file on the calling thread.
pub fn face(ctx: &egui::Context, font: &str, size: f32) -> FontId {
    face_and_lines(ctx, font, size).0
}

/// [`face`], and where its lines fall on the stage (none: as egui lays them out, as for the
/// fallback).
pub fn face_and_lines(ctx: &egui::Context, font: &str, size: f32) -> (FontId, Option<Lines>) {
    let name = stage_name(font).to_owned();
    let family = family_of(&name);
    let installed = ctx.fonts(|f| {
        f.definitions()
            .families
            .contains_key(&FontFamily::Name(family.as_str().into()))
    });
    let faces = shared(ctx);
    let mut faces = faces.lock().unwrap_or_else(PoisonError::into_inner);
    // Every finished lookup is taken in, not only this font's: one whose cue is no longer
    // drawn would otherwise hold a lookup place for good.
    faces.collect(ctx);
    if let Some(at) = faces.kept.iter().position(|(n, ..)| *n == name) {
        // Drawn now: the last to be let go.
        let entry = faces.kept.remove(at);
        faces.kept.push(entry);
        if installed {
            let lines = faces.kept.last().and_then(|k| k.2.lines);
            return (FontId::new(size, FontFamily::Name(family.into())), lines);
        }
        return (fallback(size), None);
    }
    if faces.missing.contains(&name) {
        return (fallback(size), None);
    }
    if !faces.asked.contains_key(&name) && faces.asked.len() < MOST_LOOKUPS {
        faces.ask(ctx, name);
    }
    (fallback(size), None)
}

impl Faces {
    /// Takes in the answer of every lookup that has finished.
    fn collect(&mut self, ctx: &egui::Context) {
        let mut done = Vec::new();
        for (name, rx) in &self.asked {
            match rx.try_recv() {
                Ok(found) => done.push((name.clone(), found)),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => done.push((name.clone(), None)),
            }
        }
        let mut arrived = false;
        for (name, found) in done {
            self.asked.remove(&name);
            match found {
                Some(data) => {
                    let family = family_of(&name);
                    self.keep(name, family, data);
                    arrived = true;
                }
                None => self.miss(name),
            }
        }
        if arrived {
            self.install(ctx);
        }
    }

    fn keep(&mut self, name: String, family: String, data: Loaded) {
        self.kept.push((name, family, data));
        while self.kept.len() > MOST_FACES {
            self.kept.remove(0);
        }
    }

    fn miss(&mut self, name: String) {
        crate::applog::log(&format!(
            "font: no usable face named {name:?} on this machine; Text cues in it are previewed \
             in the fallback face"
        ));
        if self.missing.len() >= MOST_MISSING {
            self.missing.clear();
        }
        self.missing.insert(name);
    }

    /// Looks for `name` on a thread of its own, which asks for a frame when it is done.
    fn ask(&mut self, ctx: &egui::Context, name: String) {
        let (tx, rx) = mpsc::channel();
        let wanted = name.clone();
        let waker = ctx.clone();
        let started = std::thread::Builder::new()
            .name("font lookup".into())
            .spawn(move || {
                let found = look_up(&font_dirs(), &wanted);
                // The receiver may be gone with its window; nothing waits then.
                let _ = tx.send(found);
                waker.request_repaint();
            });
        match started {
            Ok(_) => {
                self.asked.insert(name, rx);
            }
            Err(e) => {
                crate::applog::log(&format!("font: no thread to look for {name:?}: {e}"));
                self.miss(name);
            }
        }
    }

    /// The app's fonts and the faces kept, from the next frame on.
    fn install(&self, ctx: &egui::Context) {
        let Some(base) = &self.base else {
            return;
        };
        ctx.set_fonts(with_faces(base, &self.kept));
    }
}

/// `base` with each kept face as a family of its own, the app's text faces behind it for the
/// characters it lacks.
fn with_faces(base: &FontDefinitions, kept: &[(String, String, Loaded)]) -> FontDefinitions {
    let mut fonts = base.clone();
    let behind = base
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (_, family, data) in kept {
        fonts
            .font_data
            .insert(family.clone(), Arc::new(data.data.clone()));
        let mut list = vec![family.clone()];
        list.extend(behind.iter().cloned());
        fonts
            .families
            .insert(FontFamily::Name(family.as_str().into()), list);
    }
    fonts
}

/// The folders the system keeps fonts in, as the stage finds them.
fn font_dirs() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let windows =
            std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
        found.push(windows.join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            found.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
        }
    } else {
        found.push(PathBuf::from("/System/Library/Fonts"));
        found.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = dirs::home_dir() {
            found.push(home.join("Library/Fonts"));
        }
    }
    found
}

/// The font files in `dirs` and the folders directly inside them, at most [`MOST_FILES`].
fn font_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let is_font_file = |p: &Path| {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
    };
    let mut files = Vec::new();
    let mut inner = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                inner.push(path);
            } else if is_font_file(&path) {
                files.push(path);
            }
        }
    }
    for dir in inner {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        files.extend(
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_font_file(p)),
        );
    }
    files.truncate(MOST_FILES);
    files
}

/// The face named `wanted` among the font files in `dirs`, read and checked as egui parses it.
fn look_up(dirs: &[PathBuf], wanted: &str) -> Option<Loaded> {
    for path in font_files(dirs) {
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if let Some(index) = face_index(&mut file, wanted) {
            return load(&path, index);
        }
    }
    None
}

/// The face at `index` of the file at `path`, if it is a font egui can draw: egui stops the
/// program on one it cannot parse.
fn load(path: &Path, index: u32) -> Option<Loaded> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MOST_FILE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if !super::theme::is_font(&bytes) {
        return None;
    }
    let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes);
    if !parses(&blob, index) {
        return None;
    }
    let lines = lines(&blob, index);
    Some(Loaded {
        data: FontData::from_blob(blob, index),
        lines,
    })
}

/// Where a face's lines fall as the stage lays them out, in parts of its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lines {
    /// A line's height at a spacing of 1.
    pub height: f32,
    /// How far below egui's baseline the stage's is: the stage measures a line from the face's
    /// Windows ascent (as Core Text and DirectWrite do), egui from its horizontal header's.
    pub drop: f32,
}

/// The face's [`Lines`]: the stage's line is its Windows ascent and descent (DirectWrite adds
/// the header's line gap below them); egui's ascent is chosen as egui's font reader chooses it.
fn lines(blob: &Arc<dyn AsRef<[u8]> + Send + Sync>, index: u32) -> Option<Lines> {
    use read_fonts::TableProvider as _;
    use read_fonts::tables::os2::SelectionFlags;
    let bytes: &[u8] = (**blob).as_ref();
    let font = read_fonts::FontRef::from_index(bytes, index).ok()?;
    let em = f32::from(font.head().ok()?.units_per_em());
    if em < 16.0 {
        return None;
    }
    let os2 = font.os2().ok();
    let hhea = font.hhea().ok();
    let header = hhea.as_ref().map(|h| {
        (
            h.ascender().to_i16(),
            h.descender().to_i16(),
            h.line_gap().to_i16(),
        )
    });
    let typo = os2
        .as_ref()
        .map(|o| (o.s_typo_ascender(), o.s_typo_descender()));
    let use_typo = os2
        .as_ref()
        .is_some_and(|o| o.fs_selection().contains(SelectionFlags::USE_TYPO_METRICS));
    let egui_ascent = match (use_typo, typo, header) {
        (true, Some((a, _)), _) => a,
        (_, _, Some((a, d, _))) if a != 0 || d != 0 => a,
        (_, Some((a, _)), _) => a,
        _ => return None,
    };
    let gap = if cfg!(windows) {
        header.map_or(0, |h| h.2.max(0))
    } else {
        0
    };
    let (ascent, descent) = match &os2 {
        Some(o) if o.us_win_ascent() > 0 => {
            (f32::from(o.us_win_ascent()), f32::from(o.us_win_descent()))
        }
        _ => {
            let (a, d, _) = header?;
            (f32::from(a), -f32::from(d))
        }
    };
    let height = (ascent + descent + f32::from(gap)) / em;
    let drop = (ascent - f32::from(egui_ascent)) / em;
    (height > 0.0 && height < 4.0 && drop.abs() < 2.0).then_some(Lines { height, drop })
}

/// Whether both of egui's parsers read the face: its shaper's and its outlines'.
fn parses(blob: &Arc<dyn AsRef<[u8]> + Send + Sync>, index: u32) -> bool {
    let bytes: &[u8] = (**blob).as_ref();
    read_fonts::FontRef::from_index(bytes, index).is_ok()
        && read_fonts::model::Font::new(Arc::clone(blob), index).is_some()
}

fn read_at<R: Read + Seek>(r: &mut R, at: u64, len: usize) -> Option<Vec<u8>> {
    r.seek(SeekFrom::Start(at)).ok()?;
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Which face of a font file (0 for a single font) has `wanted` as its PostScript name. Reads
/// only the headers and name tables.
fn face_index<R: Read + Seek>(r: &mut R, wanted: &str) -> Option<u32> {
    let head = read_at(r, 0, 12)?;
    let starts: Vec<u64> = if head.get(..4)? == b"ttcf" {
        let count = u32_at(&head, 8)?.min(MOST_IN_COLLECTION);
        let table = read_at(r, 12, usize::try_from(count).ok()?.checked_mul(4)?)?;
        (0..count)
            .filter_map(|i| u32_at(&table, usize::try_from(i).ok()?.checked_mul(4)?))
            .map(u64::from)
            .collect()
    } else {
        vec![0]
    };
    starts
        .into_iter()
        .zip(0_u32..)
        .find_map(|(at, index)| (postscript_name(r, at)? == wanted).then_some(index))
}

/// The PostScript name (name 6) of the face whose table directory starts at `at`.
fn postscript_name<R: Read + Seek>(r: &mut R, at: u64) -> Option<String> {
    let head = read_at(r, at, 12)?;
    if !matches!(head.get(..4)?, [0, 1, 0, 0] | b"true" | b"OTTO") {
        return None;
    }
    let tables = usize::from(u16_at(&head, 4)?);
    let dir = read_at(r, at.checked_add(12)?, tables.checked_mul(16)?)?;
    let (records, _) = dir.as_chunks::<16>();
    let (offset, length) = records
        .iter()
        .find(|rec| rec.starts_with(b"name"))
        .and_then(|rec| Some((u32_at(rec, 8)?, u32_at(rec, 12)?)))?;
    let table = read_at(
        r,
        u64::from(offset),
        usize::try_from(length.min(MOST_NAME_TABLE)).ok()?,
    )?;
    name_six(&table)
}

/// Name 6 in a name table: UTF-16 on the Unicode and Windows platforms, one byte a character on
/// the Mac's.
fn name_six(table: &[u8]) -> Option<String> {
    let count = usize::from(u16_at(table, 2)?);
    let strings = usize::from(u16_at(table, 4)?);
    for i in 0..count {
        let Some(at) = i.checked_mul(12).and_then(|o| o.checked_add(6)) else {
            break;
        };
        let (Some(platform), Some(id), Some(len), Some(offset)) = (
            u16_at(table, at),
            u16_at(table, at + 6),
            u16_at(table, at + 8),
            u16_at(table, at + 10),
        ) else {
            break;
        };
        if id != 6 {
            continue;
        }
        let start = strings.checked_add(usize::from(offset))?;
        let Some(bytes) = table.get(start..start.checked_add(usize::from(len))?) else {
            continue;
        };
        let text = match platform {
            0 | 3 => {
                let units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_be_bytes(*p))
                    .collect();
                String::from_utf16(&units).ok()
            }
            1 => bytes
                .is_ascii()
                .then(|| bytes.iter().map(|&b| char::from(b)).collect()),
            _ => None,
        };
        if let Some(text) = text {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A font file's bytes with one face whose name table holds `name` as name 6 on the Windows
    /// platform; no other table.
    fn named(name: &str) -> Vec<u8> {
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut table = Vec::new();
        table.extend(0_u16.to_be_bytes()); // format
        table.extend(1_u16.to_be_bytes()); // count
        table.extend(18_u16.to_be_bytes()); // strings start
        for v in [3_u16, 1, 0x409, 6, u16::try_from(units.len()).unwrap(), 0] {
            table.extend(v.to_be_bytes());
        }
        table.extend(&units);
        let mut file = Vec::new();
        file.extend([0, 1, 0, 0]);
        file.extend(1_u16.to_be_bytes());
        file.extend([0; 6]);
        file.extend(b"name");
        file.extend(0_u32.to_be_bytes());
        file.extend(28_u32.to_be_bytes());
        file.extend(u32::try_from(table.len()).unwrap().to_be_bytes());
        file.extend(table);
        file
    }

    #[test]
    fn a_face_is_found_by_its_postscript_name() {
        let file = named("Arial-BoldMT");
        assert_eq!(face_index(&mut Cursor::new(&file), "Arial-BoldMT"), Some(0));
        assert_eq!(face_index(&mut Cursor::new(&file), "ArialMT"), None);
    }

    #[test]
    fn a_collection_names_the_face_that_matches() {
        let one = named("First");
        let two = named("Second");
        // A collection header, then the two faces with their table offsets moved past it.
        let header = 12 + 8;
        let mut file = Vec::new();
        file.extend(b"ttcf");
        file.extend([0, 1, 0, 0]);
        file.extend(2_u32.to_be_bytes());
        file.extend(u32::try_from(header).unwrap().to_be_bytes());
        file.extend(u32::try_from(header + one.len()).unwrap().to_be_bytes());
        for (face, at) in [(&one, header), (&two, header + one.len())] {
            let mut face = face.clone();
            let moved = 28 + at;
            face.splice(20..24, u32::try_from(moved).unwrap().to_be_bytes());
            file.extend(face);
        }
        assert_eq!(face_index(&mut Cursor::new(&file), "Second"), Some(1));
    }

    /// Cut or damaged files are passed over, never a panic.
    #[test]
    fn a_damaged_file_names_no_face() {
        let file = named("Arial-BoldMT");
        for end in 0..file.len() {
            assert_eq!(
                face_index(&mut Cursor::new(&file[..end]), "Arial-BoldMT"),
                None
            );
        }
        let mut huge = file.clone();
        huge.splice(4..6, u16::MAX.to_be_bytes());
        assert_eq!(face_index(&mut Cursor::new(&huge), "Arial-BoldMT"), None);
        let mut far = file.clone();
        far.splice(20..24, u32::MAX.to_be_bytes());
        assert_eq!(face_index(&mut Cursor::new(&far), "Arial-BoldMT"), None);
        assert_eq!(
            face_index(&mut Cursor::new(b"ttcf\0\0\0\0\xff\xff\xff\xff"), "x"),
            None
        );
    }

    /// Runs one frame and returns the face `font` is drawn in.
    fn frame(ctx: &egui::Context, font: &str) -> FontId {
        let mut got = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            got = Some(face(ui.ctx(), font, 30.0));
        });
        out.textures_delta.clear();
        got.unwrap()
    }

    /// Waits for the lookup of `font` started by a frame and hands its answer back to the
    /// next frame, which then finds it at once.
    fn answer(ctx: &egui::Context, font: &str) -> Option<Loaded> {
        let faces = shared(ctx);
        let rx = faces
            .lock()
            .unwrap()
            .asked
            .remove(font)
            .expect("a lookup was started");
        let found = rx.recv().expect("the lookup answers");
        let (tx, rx) = mpsc::channel();
        tx.send(found.clone()).unwrap();
        faces.lock().unwrap().asked.insert(font.to_owned(), rx);
        found
    }

    fn app(ctx: &egui::Context) {
        assert!(
            super::super::theme::install(ctx),
            "no system font could be read"
        );
    }

    /// A name with no face anywhere is drawn in the fallback, before and after the lookup has
    /// answered, and is looked for once.
    #[test]
    fn a_missing_font_is_drawn_in_the_fallback() {
        let ctx = egui::Context::default();
        app(&ctx);
        let name = "openLab-No-Such-Font";
        assert_eq!(frame(&ctx, name), fallback(30.0));
        assert!(answer(&ctx, name).is_none());
        assert_eq!(frame(&ctx, name), fallback(30.0));
        assert_eq!(frame(&ctx, name), fallback(30.0));
        let faces = shared(&ctx);
        let faces = faces.lock().unwrap();
        assert!(faces.missing.contains(name));
        assert!(faces.asked.is_empty() && faces.kept.is_empty());
    }

    /// Two lookups whose cues are no longer drawn do not keep a third font from being looked
    /// for: every finished lookup is taken in, whichever font is drawn.
    #[test]
    fn finished_lookups_of_fonts_no_longer_drawn_free_their_places() {
        let ctx = egui::Context::default();
        app(&ctx);
        let (x, y, z) = (
            "openLab-No-Such-X",
            "openLab-No-Such-Y",
            "openLab-No-Such-Z",
        );
        // Both finish between two frames, whatever a lookup takes on this machine.
        for name in [x, y] {
            let (tx, rx) = mpsc::channel();
            tx.send(None).unwrap();
            let faces = shared(&ctx);
            faces.lock().unwrap().asked.insert(name.to_owned(), rx);
        }
        assert_eq!(shared(&ctx).lock().unwrap().asked.len(), MOST_LOOKUPS);
        frame(&ctx, z);
        let faces = shared(&ctx);
        let faces = faces.lock().unwrap();
        assert!(faces.missing.contains(x) && faces.missing.contains(y));
        assert!(
            faces.asked.contains_key(z),
            "the third font was never looked for"
        );
    }

    /// A new Text cue's font is found on this system as the stage finds it, and once loaded is
    /// drawn in itself, not in the fallback's bold.
    #[test]
    fn a_text_cues_font_is_drawn_in_itself_once_loaded() {
        let ctx = egui::Context::default();
        app(&ctx);
        let font = "Helvetica-Bold";
        let name = stage_name(font);
        assert_eq!(frame(&ctx, font), fallback(30.0));
        assert!(answer(&ctx, name).is_some(), "no {name} on this machine");
        let mut drawn = frame(&ctx, font);
        for _ in 0..3 {
            if drawn != fallback(30.0) {
                break;
            }
            drawn = frame(&ctx, font);
        }
        assert_eq!(
            drawn,
            FontId::new(30.0, FontFamily::Name(family_of(name).into()))
        );
        let mut widths = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for f in [drawn.clone(), fallback(30.0)] {
                widths.push(
                    ui.painter()
                        .layout_no_wrap("Text".into(), f, egui::Color32::WHITE)
                        .size()
                        .x,
                );
            }
        });
        out.textures_delta.clear();
        // Laid out in a face of its own: on the Mac Helvetica Bold is narrower than the
        // system's bold, on Windows Arial Bold wider than Segoe UI's.
        assert_ne!(widths[0], widths[1], "{widths:?}");
        // Its lines fall as the stage's: on the Mac, Helvetica Bold at 72 points is a picture 86
        // tall with its baseline 69 down; on Windows Arial Bold is laid out by its own metrics.
        let (_, lines) = face_and_lines(&ctx, font, 72.0);
        let lines = lines.expect("the face's line metrics are read");
        if !cfg!(windows) {
            assert_eq!((lines.height * 72.0).ceil(), 86.0, "{lines:?}");
            assert!(((0.77 + lines.drop) * 72.0 - 69.0).abs() < 1.0, "{lines:?}");
        }
    }

    /// The faces kept stop at the cap, the one drawn longest ago let go first, and each kept
    /// face is a family of its own with the app's faces behind it.
    #[test]
    fn faces_kept_stop_at_the_cap() {
        let mut faces = Faces::default();
        let data = Loaded {
            data: FontData::from_owned(vec![0, 1, 0, 0]),
            lines: None,
        };
        for i in 0..MOST_FACES + 3 {
            faces.keep(format!("F{i}"), family_of(&format!("F{i}")), data.clone());
        }
        assert_eq!(faces.kept.len(), MOST_FACES);
        assert_eq!(faces.kept.first().map(|k| k.0.as_str()), Some("F3"));
        let mut base = FontDefinitions::empty();
        base.families
            .insert(FontFamily::Proportional, vec!["app".to_owned()]);
        let fonts = with_faces(&base, &faces.kept);
        let family = FontFamily::Name(family_of("F5").into());
        assert_eq!(
            fonts.families.get(&family),
            Some(&vec![family_of("F5"), "app".to_owned()])
        );
        assert!(
            !fonts
                .families
                .contains_key(&FontFamily::Name(family_of("F0").into()))
        );
    }

    #[test]
    fn windows_draws_helvetica_in_arial_as_its_stage_does() {
        if cfg!(windows) {
            assert_eq!(stage_name("Helvetica-Bold"), "Arial-BoldMT");
        } else {
            assert_eq!(stage_name("Helvetica-Bold"), "Helvetica-Bold");
        }
    }
}
