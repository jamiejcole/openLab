// SPDX-License-Identifier: GPL-3.0-or-later
//! What tells one movie file (MP4 or QuickTime) from another written over it in its place: the
//! tables that say where each track's samples are and how they play, and where the media lies.
//! Tags, comments and spare space written into a playing movie change neither, so everything
//! that reads it reads on as before; an export of anything else changes them. An export with
//! exactly the same tables (the same uncompressed layout and length) cannot be told.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::{Read, Seek, SeekFrom};

use crate::mp4_check::box_header;

/// Boxes that are descended into.
const CONTAINERS: [&[u8; 4]; 6] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts"];
/// The boxes of a track that say what its samples are, where they lie and when they play.
const TABLES: [&[u8; 4]; 10] = [
    b"stsd", b"stts", b"ctts", b"stsc", b"stsz", b"stz2", b"stco", b"co64", b"elst", b"hdlr",
];
/// Deepest nesting followed (moov > trak > mdia > minf > stbl is depth 4).
const MAX_DEPTH: usize = 5;
/// Boxes looked at in total; real files have a few dozen, long fragmented ones more.
const MAX_BOXES: usize = 4096;
/// Bytes of tables read: many hours of movie take a few megabytes.
const MAX_BYTES: u64 = 64 << 20;

/// A digest of `r`'s movie facts. A file without tables this reads, or with more than it reads,
/// is told by its length too. Read errors end the walk: what they leave out changes the digest.
pub(crate) fn movie_facts<R: Read + Seek + ?Sized>(r: &mut R) -> u64 {
    let len = r.seek(SeekFrom::End(0)).unwrap_or(0);
    let mut facts = Facts {
        hash: DefaultHasher::new(),
        boxes: 0,
        bytes: 0,
        tables: false,
        whole: true,
    };
    facts.level(r, 0, len, 0);
    if !facts.tables || !facts.whole {
        facts.hash.write_u64(len);
    }
    facts.hash.finish()
}

struct Facts {
    hash: DefaultHasher,
    boxes: usize,
    bytes: u64,
    /// A track's table was found.
    tables: bool,
    /// Nothing was left out for the limits.
    whole: bool,
}

impl Facts {
    fn level<R: Read + Seek + ?Sized>(&mut self, r: &mut R, start: u64, end: u64, depth: usize) {
        let mut pos = start;
        while pos.saturating_add(8) <= end {
            if self.boxes >= MAX_BOXES {
                self.whole = false;
                return;
            }
            self.boxes += 1;
            let Some((kind, header, box_end)) = box_header(r, pos, end) else {
                return;
            };
            let body = pos.saturating_add(header);
            if depth == 0 && matches!(&kind, b"mdat" | b"moof") {
                // Cut to the file, so media no longer whole is told.
                self.hash.write(&kind);
                self.hash.write_u64(pos);
                self.hash.write_u64(box_end);
            } else if depth < MAX_DEPTH && CONTAINERS.contains(&&kind) {
                self.hash.write(&kind);
                self.level(r, body, box_end, depth + 1);
            } else if depth > 0 && TABLES.contains(&&kind) {
                self.tables = true;
                self.hash.write(&kind);
                self.table(r, body, box_end);
            } else if depth > 0 && &kind == b"mdhd" {
                self.timescale(r, body, box_end);
            }
            pos = box_end;
        }
    }

    /// A table's bytes, as they are.
    fn table<R: Read + Seek + ?Sized>(&mut self, r: &mut R, body: u64, end: u64) {
        if r.seek(SeekFrom::Start(body)).is_err() {
            return;
        }
        let mut left = end.saturating_sub(body);
        let mut buf = [0u8; 8192];
        while left > 0 {
            if self.bytes >= MAX_BYTES {
                self.whole = false;
                return;
            }
            let want = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
            let Some(part) = buf.get_mut(..want) else {
                return;
            };
            match r.read(part) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    self.hash.write(part.get(..n).unwrap_or_default());
                    left = left.saturating_sub(n as u64);
                    self.bytes = self.bytes.saturating_add(n as u64);
                }
            }
        }
    }

    /// The units a track's times are in: the media header without its dates, which a tool that
    /// writes tags may set.
    fn timescale<R: Read + Seek + ?Sized>(&mut self, r: &mut R, body: u64, end: u64) {
        let mut b = [0u8; 24];
        if body.saturating_add(b.len() as u64) > end
            || r.seek(SeekFrom::Start(body)).is_err()
            || r.read_exact(&mut b).is_err()
        {
            return;
        }
        // Version 0 has two 32-bit dates after its version and flags, version 1 two of 64 bits.
        let at = if b.first() == Some(&1) { 20 } else { 12 };
        self.hash.write(b.get(at..at + 4).unwrap_or_default());
    }
}
