// SPDX-License-Identifier: GPL-3.0-or-later

//! Where auditioned cues go (PB-09; QLab 5, Workspace Settings, Audition): an audition tries a
//! cue on outputs of its own beside a running show. Pure data and its rules; the choices travel
//! with the show, while the device a chosen patch plays on is this machine's, as for any patch.

use serde::{Deserialize, Serialize};

use crate::command::CommandError;
use crate::model::{MidiPatchId, NetworkPatchId, PatchId, StageId, Workspace};

/// Where the auditioned cues that play or send through a patch go. In JSON `"unchanged"`,
/// `"none"` or `{"patch": id}`. A row's first value is [`AuditionOutputs::default`]'s, not this
/// type's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditionOutput<Id> {
    /// The cue's own patch: the show's output.
    #[default]
    Unchanged,
    /// Nowhere: the cue runs and is not heard, or sends nothing.
    None,
    /// This patch, whichever the cue has.
    Patch(Id),
}

impl<Id: Copy + PartialEq> AuditionOutput<Id> {
    /// The patch it names, if any.
    pub fn patch(self) -> Option<Id> {
        match self {
            Self::Patch(id) => Some(id),
            Self::Unchanged | Self::None => None,
        }
    }
}

/// Where the pictures of auditioned cues go. In JSON `"unchanged"`, `"none"`, `"window"` or
/// `{"stage": id}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditionVideo {
    /// The cue's own stage: the show's output.
    Unchanged,
    /// Nowhere.
    None,
    /// A window for the cue's stage, on no output of the show.
    Window,
    /// This stage, whichever the cue has.
    Stage(StageId),
}

impl AuditionVideo {
    /// The stage it names, if any.
    pub fn stage(self) -> Option<StageId> {
        match self {
            Self::Stage(id) => Some(id),
            Self::Unchanged | Self::None | Self::Window => None,
        }
    }
}

/// What an auditioned cue aimed at a patch (a Fade or Reset cue whose target is a patch) does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditionPatchCues {
    /// It acts on its patch, which the cues of the show may be playing through.
    Unchanged,
    /// It runs and changes nothing: an audition does not reach the show unless it is told to.
    #[default]
    None,
}

/// `settings.audition`: where auditioned cues go, by kind of output. A row absent from a file has
/// its default (QLab 5's): sound on the cue's own patch, pictures in a window, and nothing sent or
/// changed by the rest, so a cue tried beside a running show reaches no desk and no stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditionOutputs {
    /// The sound of Audio, Mic and Video cues.
    pub audio: AuditionOutput<PatchId>,
    /// The pictures of Video and Text cues.
    pub video: AuditionVideo,
    pub midi: AuditionOutput<MidiPatchId>,
    /// The LTC of Timecode cues, which is sound on an audio patch.
    pub timecode: AuditionOutput<PatchId>,
    pub network: AuditionOutput<NetworkPatchId>,
    pub patch_cues: AuditionPatchCues,
}

impl Default for AuditionOutputs {
    fn default() -> Self {
        Self {
            audio: AuditionOutput::Unchanged,
            video: AuditionVideo::Window,
            midi: AuditionOutput::None,
            timecode: AuditionOutput::None,
            network: AuditionOutput::None,
            patch_cues: AuditionPatchCues::None,
        }
    }
}

impl AuditionOutputs {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Every row, in the settings page's order.
    pub fn rows(&self) -> [AuditionRow; 6] {
        [
            AuditionRow::Audio { value: self.audio },
            AuditionRow::Video { value: self.video },
            AuditionRow::Midi { value: self.midi },
            AuditionRow::Timecode {
                value: self.timecode,
            },
            AuditionRow::Network {
                value: self.network,
            },
            AuditionRow::PatchCues {
                value: self.patch_cues,
            },
        ]
    }
}

/// One row of [`AuditionOutputs`] with its value, as an edit sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuditionRow {
    Audio {
        value: AuditionOutput<PatchId>,
    },
    Video {
        value: AuditionVideo,
    },
    Midi {
        value: AuditionOutput<MidiPatchId>,
    },
    Timecode {
        value: AuditionOutput<PatchId>,
    },
    Network {
        value: AuditionOutput<NetworkPatchId>,
    },
    PatchCues {
        value: AuditionPatchCues,
    },
}

impl AuditionRow {
    /// The same row with the value `outputs` has.
    pub(crate) fn current(self, outputs: &AuditionOutputs) -> Self {
        match self {
            Self::Audio { .. } => Self::Audio {
                value: outputs.audio,
            },
            Self::Video { .. } => Self::Video {
                value: outputs.video,
            },
            Self::Midi { .. } => Self::Midi {
                value: outputs.midi,
            },
            Self::Timecode { .. } => Self::Timecode {
                value: outputs.timecode,
            },
            Self::Network { .. } => Self::Network {
                value: outputs.network,
            },
            Self::PatchCues { .. } => Self::PatchCues {
                value: outputs.patch_cues,
            },
        }
    }

    pub(crate) fn write(self, outputs: &mut AuditionOutputs) {
        match self {
            Self::Audio { value } => outputs.audio = value,
            Self::Video { value } => outputs.video = value,
            Self::Midi { value } => outputs.midi = value,
            Self::Timecode { value } => outputs.timecode = value,
            Self::Network { value } => outputs.network = value,
            Self::PatchCues { value } => outputs.patch_cues = value,
        }
    }

    /// What is auditioned of the row's cues goes out in the show: they keep their own output, or
    /// their pictures come on a stage of the show.
    pub fn in_show(self) -> bool {
        match self {
            Self::Audio { value } | Self::Timecode { value } => value == AuditionOutput::Unchanged,
            Self::Video { value } => {
                matches!(value, AuditionVideo::Unchanged | AuditionVideo::Stage(_))
            }
            Self::Midi { value } => value == AuditionOutput::Unchanged,
            Self::Network { value } => value == AuditionOutput::Unchanged,
            Self::PatchCues { value } => value == AuditionPatchCues::Unchanged,
        }
    }

    /// What the row is about, in the words of a sentence.
    pub fn words(self) -> &'static str {
        match self {
            Self::Midi { .. } => "MIDI",
            Self::PatchCues { .. } => "patch changes",
            _ => self.name(),
        }
    }

    /// The row's name in the show file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Audio { .. } => "audio",
            Self::Video { .. } => "video",
            Self::Midi { .. } => "midi",
            Self::Timecode { .. } => "timecode",
            Self::Network { .. } => "network",
            Self::PatchCues { .. } => "patch_cues",
        }
    }

    /// The row sent nowhere.
    fn silenced(self) -> Self {
        match self {
            Self::Audio { .. } => Self::Audio {
                value: AuditionOutput::None,
            },
            Self::Video { .. } => Self::Video {
                value: AuditionVideo::None,
            },
            Self::Midi { .. } => Self::Midi {
                value: AuditionOutput::None,
            },
            Self::Timecode { .. } => Self::Timecode {
                value: AuditionOutput::None,
            },
            Self::Network { .. } => Self::Network {
                value: AuditionOutput::None,
            },
            Self::PatchCues { .. } => Self::PatchCues {
                value: AuditionPatchCues::None,
            },
        }
    }

    /// The refusal of a row naming a patch or stage `ws` does not have.
    pub(crate) fn check(self, ws: &Workspace) -> Result<(), CommandError> {
        match self {
            Self::Audio { value } | Self::Timecode { value } => match value.patch() {
                Some(id) if !ws.patches.iter().any(|p| p.id == id) => {
                    Err(CommandError::PatchNotFound(id))
                }
                _ => Ok(()),
            },
            Self::Video { value } => match value.stage() {
                Some(id) if !ws.stages.iter().any(|s| s.id == id) => {
                    Err(CommandError::StageNotFound(id))
                }
                _ => Ok(()),
            },
            Self::Midi { value } => match value.patch() {
                Some(id) if !ws.midi_patches.iter().any(|p| p.id == id) => {
                    Err(CommandError::MidiPatchNotFound(id))
                }
                _ => Ok(()),
            },
            Self::Network { value } => match value.patch() {
                Some(id) if !ws.network_patches.iter().any(|p| p.id == id) => {
                    Err(CommandError::NetworkPatchNotFound(id))
                }
                _ => Ok(()),
            },
            Self::PatchCues { .. } => Ok(()),
        }
    }
}

/// Sends nowhere each row that names a patch or stage `ws` does not have, and returns those rows
/// as they were. Never the show's output instead: a cue being tried must not be heard in the house
/// because a patch went away.
pub(crate) fn silence_missing(ws: &mut Workspace) -> Vec<AuditionRow> {
    let missing: Vec<AuditionRow> = (ws.settings.audition.rows().into_iter())
        .filter(|row| row.check(ws).is_err())
        .collect();
    for row in &missing {
        row.silenced().write(&mut ws.settings.audition);
    }
    missing
}
