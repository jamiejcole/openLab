// SPDX-License-Identifier: GPL-3.0-or-later

//! Paste Properties: which properties of a copied cue can go onto the selected cues, by
//! category, and the edits that put them there. A property is offered when the copied cue has
//! it and every selected cue can take it.

use openlab_core::{BuiltInFadeShape, Command, Cue, CueKind, CueProperty, Medium, Workspace};
use serde_json::{Map, Value};

use crate::cues;
use crate::effects;
use crate::levels::Levels;
use crate::store::Store;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Basics,
    Triggers,
    Io,
    TimeLoops,
    Levels,
    Geometry,
    Text,
    Fade,
    Mode,
    LoadTime,
    Devamp,
    Network,
    AudioEffects,
    VideoEffects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    Name,
    Notes,
    PreWait,
    PostWait,
    Duration,
    ContinueMode,
    Colour,
    SecondColour,
    Flagged,
    AutoLoad,
    Armed,
    SkipIfDisarmed,
    FadeAndStopOthers,
    DuckOthers,
    SecondTrigger,
    SecondTriggerOnRelease,
    WallClock,
    OutputPatch,
    Stage,
    Rate,
    KeepPitch,
    Levels,
    VideoGeometry,
    FadeGeometry,
    TextStyle,
    FadeCurve,
    FadeMode,
    FadeStopTarget,
    BuiltInFades,
    GroupMode,
    LoadTime,
    DevampMode,
    DevampStartNext,
    DevampStopTarget,
    NetworkDestination,
    NetworkMessage,
    AudioEffects,
    BlendMode,
    VideoEffects,
}

impl Prop {
    pub const ALL: [Self; 39] = [
        Self::Name,
        Self::Notes,
        Self::PreWait,
        Self::PostWait,
        Self::Duration,
        Self::ContinueMode,
        Self::Colour,
        Self::SecondColour,
        Self::Flagged,
        Self::AutoLoad,
        Self::Armed,
        Self::SkipIfDisarmed,
        Self::FadeAndStopOthers,
        Self::DuckOthers,
        Self::SecondTrigger,
        Self::SecondTriggerOnRelease,
        Self::WallClock,
        Self::OutputPatch,
        Self::Stage,
        Self::Rate,
        Self::KeepPitch,
        Self::Levels,
        Self::VideoGeometry,
        Self::FadeGeometry,
        Self::TextStyle,
        Self::FadeCurve,
        Self::FadeMode,
        Self::FadeStopTarget,
        Self::BuiltInFades,
        Self::GroupMode,
        Self::LoadTime,
        Self::DevampMode,
        Self::DevampStartNext,
        Self::DevampStopTarget,
        Self::NetworkDestination,
        Self::NetworkMessage,
        Self::AudioEffects,
        Self::BlendMode,
        Self::VideoEffects,
    ];

    pub fn category(self) -> Category {
        use Prop::*;
        match self {
            Name | Notes | PreWait | PostWait | Duration | ContinueMode | Colour | SecondColour
            | Flagged | AutoLoad | Armed | SkipIfDisarmed => Category::Basics,
            FadeAndStopOthers | DuckOthers | SecondTrigger | SecondTriggerOnRelease | WallClock => {
                Category::Triggers
            }
            OutputPatch | Stage => Category::Io,
            Rate | KeepPitch => Category::TimeLoops,
            Levels => Category::Levels,
            VideoGeometry | FadeGeometry => Category::Geometry,
            TextStyle => Category::Text,
            FadeCurve | FadeMode | FadeStopTarget | BuiltInFades => Category::Fade,
            GroupMode => Category::Mode,
            LoadTime => Category::LoadTime,
            DevampMode | DevampStartNext | DevampStopTarget => Category::Devamp,
            NetworkDestination | NetworkMessage => Category::Network,
            AudioEffects => Category::AudioEffects,
            BlendMode | VideoEffects => Category::VideoEffects,
        }
    }

    /// Whether a cue of kind `to` can take this from a cue of kind `from`, by their kinds.
    fn kinds(self, from: &str, to: &str) -> bool {
        let sound = |k: &str| matches!(k, "audio" | "mic" | "video");
        // A Mic cue plays its input as it comes: no rate, no built-in fades.
        let file = |k: &str| matches!(k, "audio" | "video");
        let picture = |k: &str| matches!(k, "video" | "text");
        let same = |k: &str| from == k && to == k;
        match self.category() {
            Category::Basics | Category::Triggers => true,
            Category::Io if self == Self::Stage => picture(from) && picture(to),
            Category::Io => sound(from) && sound(to),
            Category::TimeLoops => file(from) && file(to),
            // A sound cue's levels go onto a Fade as the levels it fades to.
            Category::Levels => same("fade") || sound(from) && (sound(to) || to == "fade"),
            Category::Geometry if self == Self::FadeGeometry => same("fade"),
            Category::Geometry => picture(from) && picture(to),
            Category::Text => same("text"),
            // A sound cue's built-in shape and a Fade's go to each other; a Video cue's built-in
            // fades have no shape of their own, so a Fade's has nothing to go to there.
            Category::Fade if self == Self::BuiltInFades => {
                (file(from) || from == "fade")
                    && (file(to) || to == "fade")
                    && !(from == "fade" && to == "video")
            }
            Category::Fade => same("fade"),
            Category::Mode => same("group"),
            Category::LoadTime => same("load"),
            Category::Devamp => same("devamp"),
            Category::Network => same("network"),
            // A Fade's say where its target's effects end, so they go only to a Fade.
            Category::AudioEffects => same("fade") || sound(from) && sound(to),
            // A Fade has no blend mode of its own.
            Category::VideoEffects if self == Self::BlendMode => picture(from) && picture(to),
            Category::VideoEffects => same("fade") || picture(from) && picture(to),
        }
    }

    /// Whether `cue` can take this from `source`: by their kinds, and what each cue has.
    pub fn applies(self, store: &Store, source: &Cue, cue: &Cue) -> bool {
        if !self.kinds(source.kind.type_name(), cue.kind.type_name()) {
            return false;
        }
        let media = |c: &Cue| store.durations.get(&c.id);
        let workspace: &Workspace = store.workspace();
        match self {
            Self::Duration => {
                let typed = |c: &Cue| cues::duration_is_typed(workspace, c, media(c));
                typed(source)
                    && typed(cue)
                    && (source.kind.type_name() == "video") == (cue.kind.type_name() == "video")
            }
            // A stage or patch another workspace has is no stage here.
            Self::Stage => match &source.kind {
                CueKind::Video {
                    stage: Some(id), ..
                }
                | CueKind::Text {
                    stage: Some(id), ..
                } => workspace.stages.iter().any(|s| s.id == *id),
                _ => true,
            },
            Self::OutputPatch => {
                let patch = match &source.kind {
                    CueKind::Video { sound, .. } => sound.patch,
                    kind => kind.sound_patch(),
                };
                cues::sounds(store, source)
                    && cues::sounds(store, cue)
                    && match patch {
                        Some(id) => workspace.patches.iter().any(|p| p.id == id),
                        // A patch of none goes to Video and Mic cues only.
                        None => matches!(cue.kind, CueKind::Video { .. } | CueKind::Mic { .. }),
                    }
            }
            Self::AudioEffects => {
                matches!(source.kind, CueKind::Fade { .. })
                    || cues::sounds(store, source) && cues::sounds(store, cue)
            }
            Self::Levels => {
                let fade = |c: &Cue| matches!(c.kind, CueKind::Fade { .. });
                fade(source)
                    || cues::sounds(store, source) && (fade(cue) || cues::sounds(store, cue))
            }
            _ => true,
        }
    }
}

impl Prop {
    /// The name the app keeps a property by.
    pub fn name(self) -> String {
        format!("{self:?}")
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// A quick set of the paste sheet: a key that ticks a set of boxes, or clears them when all are
/// ticked already (PastePreset.swift). The sheet shows only the boxes its categories offer, so a
/// set touches only what is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    All,
    Clear,
    Previous,
    AudioLevelsAndPatch,
    VideoGeometry,
    FadeCurve,
    AudioLevels,
    AudioPatch,
}

impl Preset {
    pub const ALL: [Self; 8] = [
        Self::All,
        Self::Clear,
        Self::Previous,
        Self::AudioLevelsAndPatch,
        Self::VideoGeometry,
        Self::FadeCurve,
        Self::AudioLevels,
        Self::AudioPatch,
    ];

    /// The key that applies it.
    pub fn key(self) -> eframe::egui::Key {
        match self {
            Self::All => eframe::egui::Key::A,
            Self::Clear => eframe::egui::Key::C,
            Self::Previous => eframe::egui::Key::P,
            Self::AudioLevelsAndPatch => eframe::egui::Key::Num1,
            Self::VideoGeometry => eframe::egui::Key::Num2,
            Self::FadeCurve => eframe::egui::Key::Num3,
            Self::AudioLevels => eframe::egui::Key::Num4,
            Self::AudioPatch => eframe::egui::Key::Num5,
        }
    }

    /// The key as the list shows it.
    pub fn key_name(self) -> &'static str {
        match self {
            Self::All => "a",
            Self::Clear => "c",
            Self::Previous => "p",
            Self::AudioLevelsAndPatch => "1",
            Self::VideoGeometry => "2",
            Self::FadeCurve => "3",
            Self::AudioLevels => "4",
            Self::AudioPatch => "5",
        }
    }

    /// The properties a numbered set names, every one, shown or not.
    fn named(self) -> &'static [Prop] {
        match self {
            Self::AudioLevelsAndPatch => &[Prop::Levels, Prop::OutputPatch],
            Self::VideoGeometry => &[Prop::VideoGeometry],
            Self::FadeCurve => &[Prop::FadeCurve],
            Self::AudioLevels => &[Prop::Levels],
            Self::AudioPatch => &[Prop::OutputPatch],
            Self::All | Self::Clear | Self::Previous => &[],
        }
    }

    /// The boxes this set acts on: those it names that are shown; every shown box for All; the
    /// set last pasted, less what is not shown, for Previous.
    pub fn properties(self, visible: &[Prop], previous: &[Prop]) -> Vec<Prop> {
        let keep = |list: &[Prop]| {
            visible
                .iter()
                .copied()
                .filter(|p| list.contains(p))
                .collect::<Vec<_>>()
        };
        match self {
            Self::All => visible.to_vec(),
            Self::Clear => Vec::new(),
            Self::Previous => keep(previous),
            _ => keep(self.named()),
        }
    }

    /// The ticks after the key: its boxes cleared when all of them are ticked, else all ticked,
    /// the other boxes as they are. Clear clears every box.
    pub fn toggled(self, ticked: &[Prop], visible: &[Prop], previous: &[Prop]) -> Vec<Prop> {
        if self == Self::Clear {
            return Vec::new();
        }
        let mine = self.properties(visible, previous);
        if mine.is_empty() {
            return ticked.to_vec();
        }
        let mut out: Vec<Prop> = ticked.to_vec();
        if mine.iter().all(|p| ticked.contains(p)) {
            out.retain(|p| !mine.contains(p));
        } else {
            out.extend(mine.into_iter().filter(|p| !ticked.contains(p)));
        }
        out
    }

    pub fn name(self) -> String {
        format!("{self:?}")
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// The categories and properties offered for `source` onto `cues`, in the dialog's order.
pub fn offered(store: &Store, source: &Cue, cues: &[&Cue]) -> Vec<(Category, Vec<Prop>)> {
    let mut out: Vec<(Category, Vec<Prop>)> = Vec::new();
    for prop in Prop::ALL {
        if cues.is_empty() || !cues.iter().all(|c| prop.applies(store, source, c)) {
            continue;
        }
        match out.last_mut() {
            Some((category, props)) if *category == prop.category() => props.push(prop),
            _ => out.push((prop.category(), vec![prop])),
        }
    }
    out
}

/// The edits that put the `ticked` properties of `source` on `cues`, as one undo step.
pub fn command(store: &Store, ticked: &[Prop], source: &Cue, cues: &[&Cue]) -> Option<Command> {
    let commands = cues
        .iter()
        .flat_map(|cue| {
            Prop::ALL
                .into_iter()
                .filter(|p| ticked.contains(p) && p.applies(store, source, cue))
                .flat_map(|p| {
                    let with_mode = (p == Prop::GroupMode)
                        .then(|| crossfade(source, cue))
                        .flatten();
                    edit(store, p, source, cue).into_iter().chain(with_mode)
                })
        })
        .collect();
    cues::all(commands)
}

/// Kind fields of the source's, by name; those it lacks are left out.
fn fields(source: &Cue, names: &[&str]) -> Map<String, Value> {
    let Ok(Value::Object(kind)) = serde_json::to_value(&source.kind) else {
        return Map::new();
    };
    names
        .iter()
        .filter_map(|n| kind.get(*n).map(|v| ((*n).to_owned(), v.clone())))
        .collect()
}

/// A group's crossfade goes with its mode.
fn crossfade(source: &Cue, cue: &Cue) -> Option<Command> {
    match &source.kind {
        CueKind::Group { crossfade, .. } => Some(cues::set(
            cue.id,
            CueProperty::Crossfade {
                value: (**crossfade).clone(),
            },
        )),
        _ => None,
    }
}

fn edit(store: &Store, prop: Prop, source: &Cue, cue: &Cue) -> Option<Command> {
    let set = |property: CueProperty| Some(cues::set(cue.id, property));
    let kind_fields = |names: &[&str]| {
        let value = fields(source, names);
        (!value.is_empty()).then(|| cues::set(cue.id, CueProperty::KindFields { value }))
    };
    match prop {
        Prop::Name => set(CueProperty::Name {
            value: source.name.clone(),
        }),
        Prop::Notes => set(CueProperty::Notes {
            value: source.notes.clone(),
            runs: source.notes_runs.clone(),
        }),
        Prop::PreWait => set(CueProperty::PreWait {
            value: source.pre_wait,
        }),
        Prop::PostWait => set(CueProperty::PostWait {
            value: source.post_wait,
        }),
        // A still's "until stopped" goes over as itself.
        Prop::Duration if matches!(cue.kind, CueKind::Video { .. }) => kind_fields(&["duration"]),
        Prop::Duration => set(CueProperty::Duration {
            value: cues::duration(store.workspace(), source, None).unwrap_or(0.0),
        }),
        Prop::ContinueMode => set(CueProperty::ContinueMode {
            value: source.continue_mode,
        }),
        Prop::Colour => set(CueProperty::Color {
            value: source.color,
        }),
        Prop::SecondColour => set(CueProperty::SecondColor {
            value: source.second_color,
        }),
        Prop::Flagged => set(CueProperty::Flagged {
            value: source.flagged,
        }),
        Prop::AutoLoad => set(CueProperty::AutoLoad {
            value: source.auto_load,
        }),
        Prop::Armed => set(CueProperty::Armed {
            value: source.armed,
        }),
        Prop::SkipIfDisarmed => set(CueProperty::SkipIfDisarmed {
            value: source.skip_if_disarmed,
        }),
        Prop::FadeAndStopOthers => set(CueProperty::FadeAndStopOthers {
            value: source.fade_and_stop_others,
        }),
        Prop::DuckOthers => set(CueProperty::DuckOthers {
            value: source.duck_others,
        }),
        Prop::SecondTrigger => set(CueProperty::SecondTrigger {
            value: source.second_trigger,
        }),
        Prop::SecondTriggerOnRelease => set(CueProperty::SecondTriggerOnRelease {
            value: source.second_trigger_on_release,
        }),
        // The time of day alone: the cue keeps its own hotkey.
        Prop::WallClock => {
            let mut triggers = cue.triggers.clone();
            triggers.wall_clock = source.triggers.wall_clock.clone();
            set(CueProperty::Triggers { value: triggers })
        }
        Prop::OutputPatch => kind_fields(&["patch"]),
        // The whole list, ids kept, so a Fade aimed at the one cue finds them in the other; a
        // copied cue with none clears the cue's own.
        Prop::AudioEffects => set(CueProperty::Effects {
            list: Medium::Sound,
            value: effects::of(source, Medium::Sound).into(),
        }),
        Prop::VideoEffects => set(CueProperty::Effects {
            list: Medium::Picture,
            value: effects::of(source, Medium::Picture).into(),
        }),
        Prop::BlendMode => (source.kind.picture_look()).and_then(|look| {
            set(CueProperty::BlendMode {
                value: look.blend_mode,
            })
        }),
        Prop::Rate => kind_fields(&["rate"]),
        Prop::KeepPitch => kind_fields(&["preserve_pitch"]),
        Prop::Stage => match &source.kind {
            CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => {
                set(CueProperty::Stage { value: *stage })
            }
            _ => None,
        },
        Prop::Levels if matches!(source.kind, CueKind::Fade { .. }) => {
            kind_fields(&["levels", "patch_levels"])
        }
        Prop::Levels => {
            let mut to = cue.clone();
            Levels::of(&source.kind)?.paste_onto(&mut to.kind);
            let value = fields(&to, &["levels"]);
            (!value.is_empty()).then(|| cues::set(cue.id, CueProperty::KindFields { value }))
        }
        Prop::VideoGeometry => kind_fields(&[
            "fill_stage",
            "fill_style",
            "translation",
            "scale",
            "scale_locked",
            "orientation",
            "crop",
            "anchor",
            "opacity",
            "layer",
            "smooth",
        ]),
        Prop::TextStyle => kind_fields(&[
            "text",
            "runs",
            "font",
            "font_size",
            "text_colour",
            "background",
            "align",
            "width",
            "line_spacing",
        ]),
        Prop::FadeGeometry => kind_fields(&["geometry", "path"]),
        Prop::FadeCurve => kind_fields(&["curve"]),
        Prop::FadeMode => kind_fields(&["mode"]),
        Prop::FadeStopTarget => kind_fields(&["stop_target_when_done"]),
        Prop::BuiltInFades
            if matches!(source.kind, CueKind::Fade { .. })
                || matches!(cue.kind, CueKind::Fade { .. }) =>
        {
            fade_shape(source, cue)
        }
        // A Video cue's built-in fades have lengths and curves but no shape of their own.
        Prop::BuiltInFades if matches!(cue.kind, CueKind::Audio { .. }) => {
            kind_fields(&["fade_in", "fade_out", "fade_shape"])
        }
        Prop::BuiltInFades => kind_fields(&["fade_in", "fade_out"]),
        Prop::GroupMode => match &source.kind {
            CueKind::Group { mode, .. } => set(CueProperty::GroupMode { value: *mode }),
            _ => None,
        },
        Prop::LoadTime => match &source.kind {
            CueKind::Load { load_to_time, .. } => set(CueProperty::LoadToTime {
                value: *load_to_time,
            }),
            _ => None,
        },
        Prop::DevampMode => kind_fields(&["devamp_mode"]),
        Prop::DevampStartNext => kind_fields(&["start_next_cue"]),
        Prop::DevampStopTarget => kind_fields(&["stop_target_when_slice_ends"]),
        Prop::NetworkDestination => match &source.kind {
            CueKind::Network { destination, .. } => set(CueProperty::Destination {
                value: *destination,
            }),
            _ => None,
        },
        Prop::NetworkMessage => match &source.kind {
            // All of it: which part a cue sends is its patch's to say.
            CueKind::Network {
                address,
                args,
                send,
                ..
            } => cues::all(vec![
                cues::set(
                    cue.id,
                    CueProperty::Address {
                        value: address.clone(),
                    },
                ),
                cues::set(
                    cue.id,
                    CueProperty::Args {
                        value: args.clone(),
                    },
                ),
                cues::set(
                    cue.id,
                    CueProperty::KindFields {
                        value: serde_json::Map::from_iter([(
                            "text".to_owned(),
                            send.text.as_str().into(),
                        )]),
                    },
                ),
            ]),
            _ => None,
        },
    }
}

/// A Fade's rising and falling shapes as an Audio cue's built-in ones (not locked to its trims,
/// its fades' lengths kept) or another Fade's curve, or an Audio cue's built-in shapes as a
/// Fade's, which keeps its own level scale. None when the source has no shape of its own.
fn fade_shape(source: &Cue, cue: &Cue) -> Option<Command> {
    cues::change(cue, |to| match (&source.kind, to) {
        (CueKind::Fade { curve: from, .. }, CueKind::Fade { curve, .. }) => *curve = from.clone(),
        (CueKind::Fade { curve, .. }, CueKind::Audio { fade_shape, .. }) => {
            *fade_shape = Some(Box::new(BuiltInFadeShape {
                rising: curve.rising.clone(),
                falling: curve.falling.clone(),
                lock: false,
            }));
        }
        (
            CueKind::Audio {
                fade_shape: Some(shape),
                ..
            },
            CueKind::Fade { curve, .. },
        ) => {
            curve.rising = shape.rising.clone();
            curve.falling = shape.falling.clone();
        }
        _ => {}
    })
}

/// The first copied cue, if the text is cues.
pub fn source(text: &str) -> Option<Cue> {
    cues::clipboard_cues(text)?.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_sets_flip_only_the_boxes_shown() {
        let shown = [Prop::Name, Prop::Levels, Prop::OutputPatch];
        let none: [Prop; 0] = [];
        // A set ticks its boxes, then clears them when all are ticked; the others stay.
        let on = Preset::AudioLevels.toggled(&[Prop::Name], &shown, &none);
        assert_eq!(on, [Prop::Name, Prop::Levels]);
        assert_eq!(
            Preset::AudioLevels.toggled(&on, &shown, &none),
            [Prop::Name]
        );
        // A set naming a box that is not shown changes nothing.
        assert_eq!(Preset::VideoGeometry.toggled(&on, &shown, &none), on);
        // Every box, and untick all.
        assert_eq!(Preset::All.toggled(&[], &shown, &none), shown);
        assert!(Preset::Clear.toggled(&shown, &shown, &none).is_empty());
        // The last set, less what is not shown.
        let last = [Prop::Name, Prop::Rate];
        assert_eq!(Preset::Previous.properties(&shown, &last), [Prop::Name]);
        for p in Prop::ALL {
            assert_eq!(Prop::from_name(&p.name()), Some(p));
        }
    }
}
