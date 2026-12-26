// SPDX-License-Identifier: GPL-3.0-or-later

//! The faces this computer's font files hold: their PostScript names (what a show stores), their
//! families, and which are bold or italic, read from the headers alone. A font file is outside
//! input: a damaged one names no face.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use openlab_core::font_name_problem;

/// Font files read through.
const MOST_FILES: usize = 5000;
/// Faces of one collection file looked at.
const MOST_IN_COLLECTION: u32 = 64;
/// The largest name table read, in bytes.
const MOST_NAME_TABLE: u32 = 1 << 20;
/// Weights from here on are bold, as font panels sort them.
const BOLD_FROM: u16 = 600;

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    /// The PostScript name.
    pub name: String,
    pub family: String,
    /// The face's name in its family.
    pub style: String,
    pub bold: bool,
    pub italic: bool,
    weight: u16,
    width: u16,
    pub path: PathBuf,
    pub index: u32,
}

#[derive(Debug, Default)]
pub struct Book {
    faces: Vec<Face>,
}

/// The family every new Text cue is in, which Windows has only as its stand-in: its faces are
/// known on every computer. Regular, bold, italic, both.
const KNOWN: [[&str; 4]; 2] = [
    [
        "Helvetica",
        "Helvetica-Bold",
        "Helvetica-Oblique",
        "Helvetica-BoldOblique",
    ],
    [
        "ArialMT",
        "Arial-BoldMT",
        "Arial-ItalicMT",
        "Arial-BoldItalicMT",
    ],
];

fn known(name: &str) -> Option<([&'static str; 4], usize)> {
    KNOWN
        .iter()
        .find_map(|family| Some((*family, family.iter().position(|n| *n == name)?)))
}

/// Whether the family of `name` is known on every computer.
pub fn is_known(name: &str) -> bool {
    known(name).is_some()
}

impl Book {
    /// Every face in the font files of `dirs` and the folders directly inside them.
    pub fn read(dirs: &[PathBuf]) -> Self {
        let mut faces = Vec::new();
        for path in font_files(dirs) {
            if let Ok(mut file) = File::open(&path) {
                faces.extend(faces_in(&mut file, &path));
            }
        }
        Self { faces }
    }

    pub fn find(&self, name: &str) -> Option<&Face> {
        self.faces.iter().find(|f| f.name == name)
    }

    /// Whether the face `name` is bold and italic; none where it is not known.
    pub fn traits(&self, name: &str) -> Option<(bool, bool)> {
        known(name)
            .map(|(_, at)| (at & 1 != 0, at & 2 != 0))
            .or_else(|| self.find(name).map(|f| (f.bold, f.italic)))
    }

    /// The face of `name`'s family that is bold and italic as asked, nearest it in weight and
    /// width; none where the family has no such face.
    pub fn sibling(&self, name: &str, bold: bool, italic: bool) -> Option<String> {
        if let Some((family, _)) = known(name) {
            let at = usize::from(bold) + 2 * usize::from(italic);
            return family.get(at).map(|n| (*n).to_owned());
        }
        let own = self.find(name)?;
        if (own.bold, own.italic) == (bold, italic) {
            return Some(own.name.clone());
        }
        let weight = match (own.bold, bold) {
            (a, b) if a == b => own.weight,
            (_, true) => 700,
            _ => 400,
        };
        self.faces
            .iter()
            .filter(|f| f.family == own.family && (f.bold, f.italic) == (bold, italic))
            .min_by_key(|f| (f.width.abs_diff(own.width), f.weight.abs_diff(weight)))
            .map(|f| f.name.clone())
    }

    /// The families to choose from, in the alphabet's order; those the system keeps to itself
    /// are left out.
    pub fn families(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .faces
            .iter()
            .filter(|f| !f.family.starts_with(['.', '@']) && !f.name.starts_with('.'))
            .map(|f| f.family.clone())
            .collect();
        names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
        names.dedup();
        names
    }

    /// A family's faces, the lightest upright first.
    pub fn in_family(&self, family: &str) -> Vec<&Face> {
        let mut faces: Vec<&Face> = self.faces.iter().filter(|f| f.family == family).collect();
        faces.sort_by_key(|f| (f.width, f.weight, f.italic, f.name.as_str()));
        faces.dedup_by_key(|f| f.name.as_str());
        faces
    }

    /// The face to take first of a family: the one nearest regular.
    pub fn first_of(&self, family: &str) -> Option<&Face> {
        self.in_family(family)
            .into_iter()
            .min_by_key(|f| (f.italic, f.width.abs_diff(5), f.weight.abs_diff(400)))
    }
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

/// The faces of a font file, one or a collection's.
fn faces_in<R: Read + Seek>(r: &mut R, path: &Path) -> Vec<Face> {
    let Some(starts) = face_starts(r) else {
        return Vec::new();
    };
    starts
        .into_iter()
        .zip(0_u32..)
        .filter_map(|(at, index)| face_at(r, at, index, path))
        .collect()
}

fn face_starts<R: Read + Seek>(r: &mut R) -> Option<Vec<u64>> {
    let head = read_at(r, 0, 12)?;
    if head.get(..4)? != b"ttcf" {
        return Some(vec![0]);
    }
    let count = u32_at(&head, 8)?.min(MOST_IN_COLLECTION);
    let table = read_at(r, 12, usize::try_from(count).ok()?.checked_mul(4)?)?;
    let (starts, _) = table.as_chunks::<4>();
    Some(
        starts
            .iter()
            .map(|b| u64::from(u32::from_be_bytes(*b)))
            .collect(),
    )
}

/// The face whose table directory starts at `at`.
fn face_at<R: Read + Seek>(r: &mut R, at: u64, index: u32, path: &Path) -> Option<Face> {
    let head = read_at(r, at, 12)?;
    if !matches!(head.get(..4)?, [0, 1, 0, 0] | b"true" | b"OTTO") {
        return None;
    }
    let tables = usize::from(u16_at(&head, 4)?);
    let dir = read_at(r, at.checked_add(12)?, tables.checked_mul(16)?)?;
    let mut table = |tag: &[u8; 4], most: u32| {
        let (records, _) = dir.as_chunks::<16>();
        let rec = records.iter().find(|rec| rec.starts_with(tag))?;
        let (offset, length) = (u32_at(rec, 8)?, u32_at(rec, 12)?);
        read_at(
            r,
            u64::from(offset),
            usize::try_from(length.min(most)).ok()?,
        )
    };
    let names = table(b"name", MOST_NAME_TABLE)?;
    // Only a name a show can store.
    let name = name_of(&names, 6).filter(|n| font_name_problem(n).is_none())?;
    let os2 = table(b"OS/2", 64);
    let os2 = |at| os2.as_deref().and_then(|t| u16_at(t, at));
    let style = table(b"head", 54).and_then(|t| u16_at(&t, 44)).unwrap_or(0);
    let selection = os2(62).unwrap_or(0);
    let bold_bit = style & 1 != 0 || selection & (1 << 5) != 0;
    let weight = os2(4)
        .filter(|w| (1..=1000).contains(w))
        .unwrap_or(if bold_bit { 700 } else { 400 });
    let family = name_of(&names, 16)
        .or_else(|| name_of(&names, 1))
        .unwrap_or_else(|| name.clone());
    Some(Face {
        style: name_of(&names, 17)
            .or_else(|| name_of(&names, 2))
            .unwrap_or_else(|| name.clone()),
        bold: bold_bit || weight >= BOLD_FROM,
        // Italic, or slanted.
        italic: style & 2 != 0 || selection & 1 != 0 || selection & (1 << 9) != 0,
        weight,
        width: os2(6).unwrap_or(5),
        path: path.to_owned(),
        index,
        name,
        family,
    })
}

/// A name in a name table: UTF-16 on the Unicode and Windows platforms, one byte a character on
/// the Mac's. The English one where there are several.
fn name_of(table: &[u8], wanted: u16) -> Option<String> {
    let count = usize::from(u16_at(table, 2)?);
    let strings = usize::from(u16_at(table, 4)?);
    let mut found = None;
    for i in 0..count {
        let at = i.checked_mul(12)?.checked_add(6)?;
        let (Some(platform), Some(language), Some(id), Some(len), Some(offset)) = (
            u16_at(table, at),
            u16_at(table, at + 4),
            u16_at(table, at + 6),
            u16_at(table, at + 8),
            u16_at(table, at + 10),
        ) else {
            break;
        };
        if id != wanted {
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
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        if matches!((platform, language), (3, 0x409) | (1, 0)) {
            return Some(text);
        }
        found.get_or_insert(text);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn face_index(file: &[u8], wanted: &str) -> Option<u32> {
        faces_in(&mut Cursor::new(file), Path::new("a.ttf"))
            .iter()
            .find(|f| f.name == wanted)
            .map(|f| f.index)
    }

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
        assert_eq!(face_index(&file, "Arial-BoldMT"), Some(0));
        assert_eq!(face_index(&file, "ArialMT"), None);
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
        assert_eq!(face_index(&file, "Second"), Some(1));
    }

    /// Cut or damaged files are passed over, never a panic.
    #[test]
    fn a_damaged_file_names_no_face() {
        let file = named("Arial-BoldMT");
        for end in 0..file.len() {
            assert_eq!(face_index(&file[..end], "Arial-BoldMT"), None);
        }
        let mut huge = file.clone();
        huge.splice(4..6, u16::MAX.to_be_bytes());
        assert_eq!(face_index(&huge, "Arial-BoldMT"), None);
        let mut far = file.clone();
        far.splice(20..24, u32::MAX.to_be_bytes());
        assert_eq!(face_index(&far, "Arial-BoldMT"), None);
        assert_eq!(face_index(b"ttcf\0\0\0\0\xff\xff\xff\xff", "x"), None);
    }

    fn face(family: &str, name: &str, weight: u16, italic: bool) -> Face {
        Face {
            name: name.into(),
            family: family.into(),
            style: name.into(),
            bold: weight >= BOLD_FROM,
            italic,
            weight,
            width: 5,
            path: PathBuf::new(),
            index: 0,
        }
    }

    #[test]
    fn bold_and_italic_are_the_familys_nearest_faces_or_none() {
        let book = Book {
            faces: vec![
                face("A", "A-Light", 300, false),
                face("A", "A-Regular", 400, false),
                face("A", "A-Black", 900, false),
                face("A", "A-Bold", 700, false),
                face("A", "A-BoldItalic", 700, true),
                face("B", "B-Regular", 400, false),
            ],
        };
        let bold = |n| book.sibling(n, true, false);
        assert_eq!(bold("A-Light").as_deref(), Some("A-Bold"));
        assert_eq!(bold("A-Black").as_deref(), Some("A-Black"));
        assert_eq!(
            book.sibling("A-Bold", false, false).as_deref(),
            Some("A-Regular")
        );
        assert_eq!(book.sibling("A-Regular", false, true), None);
        assert_eq!(bold("B-Regular"), None);
        assert_eq!(bold("Gone"), None);
        // A new Text cue's own font, on a computer without it too.
        assert_eq!(
            Book::default()
                .sibling("Helvetica-Bold", false, true)
                .as_deref(),
            Some("Helvetica-Oblique")
        );
        assert_eq!(book.families(), ["A", "B"]);
        assert_eq!(
            book.first_of("A").map(|f| f.name.as_str()),
            Some("A-Regular")
        );
    }
}
