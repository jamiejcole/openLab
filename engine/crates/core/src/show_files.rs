// SPDX-License-Identifier: GPL-3.0-or-later

//! The media files in a show's folder, as another computer working on the show is told them
//! (NET-06): it cannot open a file dialog on the show computer, so it chooses from this list.
//! What the list may name and how long it may be is decided here; the engine reads the folder.

use serde::{Deserialize, Serialize};

use crate::collab::is_in_show_folder;

/// The file types an Audio cue is offered: what openLab's decoders read.
pub const AUDIO_EXTENSIONS: [&str; 8] = ["wav", "aif", "aiff", "flac", "mp3", "aac", "m4a", "ogg"];
/// And a Video cue: movies and stills.
pub const VIDEO_EXTENSIONS: [&str; 8] = ["mov", "mp4", "m4v", "png", "jpg", "jpeg", "tif", "tiff"];

/// The files one list names at most, and the length of all their paths together.
pub const MAX_SHOW_FILES: usize = 10_000;
pub const MAX_SHOW_FILES_BYTES: usize = 1024 * 1024;

/// The kind of cue a file is wanted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShowFileKind {
    Audio,
    Video,
}

impl ShowFileKind {
    /// Whether a cue of this kind is offered the file `name`, by its extension alone.
    pub fn takes(self, name: &str) -> bool {
        let extensions = match self {
            Self::Audio => &AUDIO_EXTENSIONS,
            Self::Video => &VIDEO_EXTENSIONS,
        };
        // A name that is all extension (`.wav`) is a hidden file, not a sound.
        name.rsplit_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && extensions.iter().any(|e| extension.eq_ignore_ascii_case(e))
        })
    }
}

/// Answer to `list_show_files`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowFiles {
    /// Each as the show file spells it: relative to the show folder, with `/`.
    pub files: Vec<String>,
    /// There are more: a limit ended the search. Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

impl ShowFiles {
    /// What may be told of it: names inside the show folder only, and no more of them than
    /// [`MAX_SHOW_FILES`] and [`MAX_SHOW_FILES_BYTES`]. Both computers ask: neither trusts the
    /// other's list.
    pub fn within_limits(mut self) -> Self {
        self.files.retain(|file| is_in_show_folder(file));
        let mut bytes = 0usize;
        let fits = (self.files.iter())
            .take(MAX_SHOW_FILES)
            .take_while(|file| {
                bytes = bytes.saturating_add(file.len());
                bytes <= MAX_SHOW_FILES_BYTES
            })
            .count();
        self.cut |= fits < self.files.len();
        self.files.truncate(fits);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cue_is_offered_the_files_its_kind_plays_by_their_names() {
        use ShowFileKind::*;
        for (name, audio, video) in [
            ("rain.wav", true, false),
            ("Rain.Final.AIFF", true, false),
            ("clip.MOV", false, true),
            ("poster.jpeg", false, true),
            ("show.openlab", false, false),
            ("wav", false, false),
            (".wav", false, false),
            ("rain.wav.exe", false, false),
        ] {
            assert_eq!(Audio.takes(name), audio, "{name}");
            assert_eq!(Video.takes(name), video, "{name}");
        }
    }

    fn list(files: Vec<String>) -> ShowFiles {
        ShowFiles { files, cut: false }.within_limits()
    }

    /// Whatever a list says, no name that leads out of the show folder is passed on.
    #[test]
    fn a_list_names_only_what_is_in_the_show_folder() {
        let named = list(
            [
                "a.wav", "../b.wav", "/c.wav", "C:/d.wav", "x\\e.wav", "in/f.wav", ":/g.wav", "",
            ]
            .map(str::to_owned)
            .into(),
        );
        assert_eq!(named.files, ["a.wav", "in/f.wav"]);
        assert!(!named.cut);
    }

    /// No more than fit, and it says when it was cut.
    #[test]
    fn a_list_is_cut_at_the_most_names_and_bytes() {
        let many = list((0..=MAX_SHOW_FILES).map(|n| format!("{n}.wav")).collect());
        assert_eq!((many.files.len(), many.cut), (MAX_SHOW_FILES, true));
        let long = list(vec!["x".repeat(4000) + ".wav"; 300]);
        assert!(long.cut && long.files.len() * 4004 <= MAX_SHOW_FILES_BYTES);
    }
}
