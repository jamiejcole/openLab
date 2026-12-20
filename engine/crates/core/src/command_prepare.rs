// SPDX-License-Identifier: GPL-3.0-or-later

//! What the engine does to a client's command before applying it (WS-03, ED-05): media paths
//! are stored the way show files keep them (relative to the show folder when inside it, forward
//! slashes, NFC; `docs/file-format.md` section 4.3), and a raw clipboard becomes a [`Paste`] of
//! cues with fresh ids. Core cannot make ids or know the folder, so the caller passes both in.
//!
//! [`Paste`]: Command::Paste

use crate::command::{Command, CommandError, CueProperty, prepare_paste_with};
use crate::command_model::WorkspaceSetting;
use crate::cue::{Cue, CueKind, MediaRef, OUTPUT_MAX_DB_RANGE, OUTPUT_MIN_DB_RANGE};
use crate::media_path::{
    PathStyle, is_absolute, lexical_normalize, normalize_nfc, portable_ref, resolve, to_portable,
};
use crate::model::{CueId, Workspace};
use crate::tree::walk_mut;
use crate::video::StageProperty;

/// How media paths are stored in this workspace.
#[derive(Clone, Copy, Debug)]
pub struct MediaPaths<'a> {
    /// The show file's folder; `None` for a show never saved, whose paths stay as given (made
    /// portable only).
    pub show_dir: Option<&'a str>,
    /// How the host spells paths.
    pub style: PathStyle,
}

impl MediaPaths<'_> {
    fn store(&self, media: &MediaRef) -> MediaRef {
        // An empty path is "no file yet" to the cue engine; `portable_ref` would turn it into the
        // show folder.
        if media.as_str().is_empty() {
            return media.clone();
        }
        portable_ref(media.as_str(), self.show_dir, self.style)
    }

    /// Relative media paths of cues copied from the show in `source_dir` made absolute, so
    /// [`Self::store`] then keeps them relative only if they lie inside this show's folder. Skipped
    /// when the source folder is this one (the path already means what it should, `..` and all),
    /// when it is missing or not absolute (nothing to resolve against), and for absolute paths.
    fn resolve_from_source(&self, source_dir: Option<&str>, cues: &mut [Cue]) {
        let Some(source) = source_dir
            .map(|d| normalize_nfc(&to_portable(d, self.style)))
            .filter(|d| is_absolute(d))
        else {
            return;
        };
        let same_folder = self.show_dir.is_some_and(|d| {
            lexical_normalize(&normalize_nfc(&to_portable(d, self.style)))
                == lexical_normalize(&source)
        });
        if same_folder {
            return;
        }
        walk_mut(cues, &mut |cue| {
            if let CueKind::Audio {
                media: Some(media), ..
            }
            | CueKind::Video {
                media: Some(media), ..
            } = &mut cue.kind
            {
                let text = normalize_nfc(&to_portable(media.as_str(), self.style));
                if !text.is_empty() && !is_absolute(&text) {
                    *media = MediaRef::new(resolve(&text, &source));
                }
            }
        });
    }

    fn store_cues(&self, cues: &mut [Cue]) {
        walk_mut(cues, &mut |cue| self.store_kind(&mut cue.kind));
    }

    fn store_kind(&self, kind: &mut CueKind) {
        if let CueKind::Audio {
            media: Some(media), ..
        }
        | CueKind::Video {
            media: Some(media), ..
        } = kind
        {
            *media = self.store(media);
        }
    }

    fn store_property(&self, property: &mut CueProperty) {
        match property {
            CueProperty::Kind { value } => self.store_kind(value),
            CueProperty::Media { value: Some(media) } => *media = self.store(media),
            _ => {}
        }
    }
}

impl Command {
    /// The command to apply for what a client sent: media paths in `AddCue`, `Paste`,
    /// `SetCueProperty` and `BatchSet` stored per `paths`, and a `PasteClipboard` turned into a
    /// `Paste` by [`prepare_paste`] with ids from `new_id`. Inside a `Transaction` every command
    /// is prepared against the workspace as it is now, not as the commands before it leave it.
    ///
    /// Fails only when a clipboard is nested deeper than the limit; every other command passes
    /// through for `apply` to judge.
    pub fn prepare(
        self,
        workspace: &Workspace,
        paths: &MediaPaths<'_>,
        new_id: &mut impl FnMut() -> CueId,
    ) -> Result<Self, CommandError> {
        Ok(match self {
            Self::AddCue {
                at,
                mut cue,
                auto_number,
            } => {
                paths.store_cues(std::slice::from_mut(&mut cue));
                Self::AddCue {
                    at,
                    cue,
                    auto_number,
                }
            }
            Self::Paste { at, mut cues } => {
                paths.store_cues(&mut cues);
                Self::Paste { at, cues }
            }
            Self::PasteClipboard {
                at,
                cues,
                source_dir,
                keep_timecode,
            } => {
                let mut cues = prepare_paste_with(workspace, &cues, keep_timecode, &mut *new_id)?;
                paths.resolve_from_source(source_dir.as_deref(), &mut cues);
                paths.store_cues(&mut cues);
                Self::Paste { at, cues }
            }
            Self::SetCueProperty { id, mut property } => {
                paths.store_property(&mut property);
                Self::SetCueProperty { id, property }
            }
            Self::BatchSet { ids, mut property } => {
                paths.store_property(&mut property);
                Self::BatchSet { ids, property }
            }
            // A stage's mask is a media path too: stored as a cue's file is.
            Self::SetStageProperty {
                id,
                property: StageProperty::Mask { value: Some(mask) },
            } if !mask.as_str().is_empty() => Self::SetStageProperty {
                id,
                property: StageProperty::Mask {
                    value: Some(paths.store(&mask)),
                },
            },
            Self::SetWorkspaceSetting { setting } => limit_change(workspace, setting),
            Self::Transaction { commands } => {
                let mut prepared = Vec::with_capacity(commands.len());
                for command in commands {
                    // A transaction inside one is left for `apply` to refuse.
                    if matches!(command, Self::Transaction { .. }) {
                        prepared.push(command);
                        continue;
                    }
                    match command.prepare(workspace, paths, new_id)? {
                        // A limit change that brings levels down: its steps join this one.
                        Self::Transaction { commands } => prepared.extend(commands),
                        other => prepared.push(other),
                    }
                }
                Self::Transaction { commands: prepared }
            }
            other => other,
        })
    }
}

/// A change of the maximum or minimum volume limit, with the steps that put the levels already
/// in the workspace within the new limit in front of it, so one undo gives them all back. Any
/// other setting passes through.
fn limit_change(workspace: &Workspace, setting: WorkspaceSetting) -> Command {
    let mut limits = workspace.settings.limits();
    match setting {
        WorkspaceSetting::OutputMaxDb { value } => limits.max_db = value,
        WorkspaceSetting::OutputMinDb { value } => limits.min_db = value,
        other => return Command::SetWorkspaceSetting { setting: other },
    }
    // A value out of range is refused by `apply`; do not work out its clamps.
    let in_range = |(lo, hi): (f64, f64), v: f64| (lo..=hi).contains(&v);
    if !in_range(OUTPUT_MAX_DB_RANGE, limits.max_db)
        || !in_range(OUTPUT_MIN_DB_RANGE, limits.min_db)
    {
        return Command::SetWorkspaceSetting { setting };
    }
    let mut commands = workspace.limit_clamps(limits);
    if commands.is_empty() {
        return Command::SetWorkspaceSetting { setting };
    }
    commands.push(Command::SetWorkspaceSetting { setting });
    Command::Transaction { commands }
}
