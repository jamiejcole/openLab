// SPDX-License-Identifier: GPL-3.0-or-later

//! The small picture a Geometry preview draws of a Video cue's file: a still, or a movie's first
//! frame. Neither the app nor the engine opens such a file itself: a throwaway stage host process
//! (`openlab-stage --frame still|movie <file> [<side>]`) decodes it, scales it down, writes it on its
//! output as [`FirstFrame::to_bytes`] and exits. Contract: docs/protocol.md, "Stage host link".
//!
//! What it writes is validated before it is believed ([`FirstFrame::from_bytes`]).

/// The longest side of the picture sent, in pixels: a preview draws it a few hundred points wide
/// at most.
pub const MAX_FRAME_SIDE: u32 = 640;

const MAGIC: &[u8; 4] = b"OLF1";
/// How many bytes come before the pixels: the magic, the width and the height.
pub const HEAD: usize = 12;

/// A small picture: rows from the top, four bytes a pixel (red, green, blue, alpha), its colours
/// multiplied by their alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl FirstFrame {
    /// `None` when a side is not 1 to [`MAX_FRAME_SIDE`] pixels or the pixels are not as many as
    /// its size says.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let side = |n: u32| (1..=MAX_FRAME_SIDE).contains(&n);
        let whole =
            side(width) && side(height) && rgba.len() == (width as usize) * (height as usize) * 4;
        whole.then_some(Self {
            width,
            height,
            rgba,
        })
    }

    /// `width` and `height`, in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// `OLF1`, the width and the height (32 bits each, little-endian), then the pixels.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEAD + self.rgba.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.rgba);
        out
    }

    /// The picture whose bytes start with `head` and go on with `rgba`, if they are one whole.
    pub fn from_bytes(head: &[u8; HEAD], rgba: Vec<u8>) -> Option<Self> {
        let (width, height) = size_said(head)?;
        Self::new(width, height, rgba)
    }
}

fn size_said(head: &[u8; HEAD]) -> Option<(u32, u32)> {
    let [m0, m1, m2, m3, w0, w1, w2, w3, h0, h1, h2, h3] = *head;
    let size = (
        u32::from_le_bytes([w0, w1, w2, w3]),
        u32::from_le_bytes([h0, h1, h2, h3]),
    );
    let side = |n: u32| (1..=MAX_FRAME_SIDE).contains(&n);
    (&[m0, m1, m2, m3] == MAGIC && side(size.0) && side(size.1)).then_some(size)
}

/// How many bytes of pixels follow `head`, so that a reader takes no more; `None` when it is not
/// the start of a picture.
pub fn pixel_bytes(head: &[u8; HEAD]) -> Option<usize> {
    let (width, height) = size_said(head)?;
    Some((width as usize) * (height as usize) * 4)
}

/// `size` made to fit in `most` pixels a side in its own shape, never larger than it is. `None`
/// for a picture of no size.
pub fn frame_size((width, height): (u32, u32), most: u32) -> Option<(u32, u32)> {
    let longest = width.max(height);
    if width == 0 || height == 0 || most == 0 {
        return None;
    }
    if longest <= most {
        return Some((width, height));
    }
    let scaled = |n: u32| {
        let n = (u64::from(n) * u64::from(most) + u64::from(longest) / 2) / u64::from(longest);
        u32::try_from(n).unwrap_or(most).max(1)
    };
    Some((scaled(width), scaled(height)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_frame_goes_across_whole_and_anything_else_is_refused() {
        let frame = FirstFrame::new(3, 2, (0..24).collect()).unwrap();
        let bytes = frame.to_bytes();
        let (head, pixels) = bytes.split_first_chunk::<HEAD>().unwrap();
        assert_eq!(pixel_bytes(head), Some(24));
        assert_eq!(FirstFrame::from_bytes(head, pixels.to_vec()), Some(frame));
        // Cut short, or more than its size says.
        for n in [0, 23, 25] {
            assert_eq!(FirstFrame::from_bytes(head, vec![0; n]), None, "{n}");
        }
        // Another magic, sides of nothing and past the most: nothing is read after them.
        for (at, bad) in [
            (0, [b'X'; 4]),
            (4, [0; 4]),
            (8, [255; 4]),
            (4, [0x81, 2, 0, 0]),
        ] {
            let mut head = *head;
            head[at..at + 4].copy_from_slice(&bad);
            assert_eq!(pixel_bytes(&head), None, "{at} {bad:?}");
        }
        assert_eq!(FirstFrame::new(0, 2, vec![]), None);
        let side = MAX_FRAME_SIDE;
        assert_eq!(FirstFrame::new(side + 1, 1, vec![0; 2564]), None);
        assert!(FirstFrame::new(side, side, vec![7; 640 * 640 * 4]).is_some());
    }

    #[test]
    fn a_picture_is_made_to_fit_and_never_larger() {
        let size = |of| frame_size(of, MAX_FRAME_SIDE);
        assert_eq!(size((288, 160)), Some((288, 160)));
        assert_eq!(size((1920, 1080)), Some((640, 360)));
        assert_eq!(size((1080, 1920)), Some((360, 640)));
        assert_eq!(size((16384, 1)), Some((640, 1)));
        assert_eq!(size((u32::MAX, u32::MAX)), Some((640, 640)));
        assert_eq!(size((0, 5)), None);
        assert_eq!(frame_size((1920, 1080), 320), Some((320, 180)));
    }
}
