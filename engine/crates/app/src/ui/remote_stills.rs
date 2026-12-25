// SPDX-License-Identifier: GPL-3.0-or-later

//! The small pictures the Geometry previews draw of Video cues' files in another computer's show
//! (NET-06): the file is there, so its picture is asked for (`cue_still`), piece by piece, and
//! drawn once it is whole. Until then, and when there is none, the preview draws the outline and
//! the file's name.
//!
//! One picture is on its way at a time for each show, that of the cue shown last. One that came
//! is kept, and asked about again whenever its cue comes into view: the show computer then says
//! that it is still the same, or sends the new one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use openlab_core::first_frame::FirstFrame;
use openlab_core::protocol::{ErrorCode, ResultData};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{CueId, StillParts, StillTaken};

use super::window::Do;
use crate::client::{Answer, Doc, DocKey};

/// Pictures kept at once; past it the one drawn longest ago is let go.
const MOST_KEPT: usize = 32;
/// Requests of one show without an answer: the show computer calls the first off for the second
/// and refuses a third.
const MOST_UNANSWERED: usize = 2;
/// How often a piece refused for another request is asked for again.
const MOST_REFUSED: u32 = 8;

/// A cue and the file it had: with another file its picture is another.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    doc: DocKey,
    cue: CueId,
    media: String,
}

/// What a preview shows. When any of it changes the picture is asked for, or asked about, again.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    place: Place,
    probe: ProbeReport,
    /// The file, or what is known of it, changed since, though it may be as before
    /// (`Store::file_news`): what was answered meanwhile was of what it was then.
    news: u64,
    /// Nothing can come of asking: the file is missing, its disk does not answer, or the link is
    /// down.
    held: bool,
    /// The show is in Show Mode, in which no new picture is made.
    show_mode: bool,
}

struct Preview {
    shown: Shown,
    /// The frame it was last drawn in.
    pass: u64,
    /// Each asking has a number, so that a late answer is not taken for this one's.
    asking: u64,
    parts: StillParts,
    /// The next piece is to be asked for.
    due: bool,
    refused: u32,
}

struct Kept {
    place: Place,
    still: String,
    picture: Picture,
}

enum Picture {
    Came(FirstFrame),
    Loaded(TextureHandle),
}

#[derive(Default)]
struct Stills {
    /// The one drawn longest ago first.
    kept: Vec<Kept>,
    previews: HashMap<DocKey, Preview>,
    unanswered: HashMap<DocKey, usize>,
    askings: u64,
}

type Shared = Arc<Mutex<Stills>>;

fn shared(ctx: &egui::Context) -> Shared {
    let id = egui::Id::unique("remote-stills");
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(id).clone())
}

/// The picture of `cue`'s file `media`, which the show computer read to be `probe`, once it is
/// here; what is to be asked goes to `out`. `missing`: the show computer reports the file missing,
/// so nothing is drawn. `stalled`: it reports a disk not answering, so nothing is asked, and what
/// is here is drawn.
pub fn picture(
    ctx: &egui::Context,
    doc: &Doc,
    cue: CueId,
    (media, probe): (&str, &ProbeReport),
    (missing, stalled): (bool, bool),
    out: &mut Vec<Do>,
) -> Option<TextureHandle> {
    let stills = shared(ctx);
    let mut held = stills.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Shown {
        place: Place {
            doc: doc.key,
            cue,
            media: media.to_owned(),
        },
        probe: probe.clone(),
        news: doc.store.file_news(cue),
        held: missing || stalled || doc.link_down(),
        show_mode: doc.show_mode_there(),
    };
    let place = now.place.clone();
    if let Some(asking) = held.look(now, ctx.cumulative_pass_nr()) {
        let request = asking.1;
        let (stills, ctx, number) = (Arc::clone(&stills), ctx.clone(), asking.0);
        let then = move |_: &mut _, key, answer| {
            let mut stills = stills.lock().unwrap_or_else(PoisonError::into_inner);
            stills.answered(key, number, answer);
            // The next piece is asked for in the next frame.
            ctx.request_repaint();
        };
        out.push(Do::Ask(request, Box::new(then)));
    }
    if missing {
        return None;
    }
    held.kept(ctx, &place)
}

impl Stills {
    /// The preview shows `now` in frame `pass`: what to ask for, if anything is due.
    fn look(&mut self, now: Shown, pass: u64) -> Option<(u64, openlab_core::protocol::Request)> {
        let key = now.place.doc;
        // Out of sight for a while is shown again.
        let same = self
            .previews
            .get(&key)
            .is_some_and(|p| p.shown == now && pass <= p.pass + 1);
        if !same {
            self.askings += 1;
            let have = self.kept.iter().find(|k| k.place == now.place);
            let preview = Preview {
                pass,
                asking: self.askings,
                parts: StillParts::new(have.map(|k| k.still.clone())),
                due: !now.held,
                refused: 0,
                shown: now,
            };
            self.previews.insert(key, preview);
        }
        let preview = self.previews.get_mut(&key)?;
        preview.pass = pass;
        let unanswered = self.unanswered.entry(key).or_default();
        if !preview.due || *unanswered >= MOST_UNANSWERED {
            return None;
        }
        *unanswered += 1;
        preview.due = false;
        Some((
            preview.asking,
            preview.parts.request(preview.shown.place.cue),
        ))
    }

    /// The answer to the asking `number` of the show `key`.
    fn answered(&mut self, key: DocKey, number: u64, answer: Answer) {
        if let Some(unanswered) = self.unanswered.get_mut(&key) {
            *unanswered = unanswered.saturating_sub(1);
        }
        // Of a cue no longer shown: its answer means nothing any more.
        let current = self.previews.get_mut(&key).filter(|p| p.asking == number);
        let Some(preview) = current else {
            return;
        };
        let place = preview.shown.place.clone();
        let taken = match answer {
            Ok(body) => match body.data {
                Some(ResultData::CueStill(piece)) => preview.parts.take(&piece),
                _ => StillTaken::Nothing,
            },
            Err(why) => match why.code() {
                // For another request, or too many of them.
                Some(ErrorCode::Cancelled | ErrorCode::CommandRefused) => {
                    preview.refused += 1;
                    preview.due = preview.refused < MOST_REFUSED;
                    return;
                }
                // The file has none now, whatever it had before.
                Some(ErrorCode::Unsupported | ErrorCode::NotFound) => StillTaken::Nothing,
                // The link is down, the show in Show Mode, or a disk slow: what was here stays,
                // and it is asked for when that changes or the cue is shown again.
                _ => {
                    preview.parts = StillParts::default();
                    return;
                }
            },
        };
        match taken {
            StillTaken::More => preview.due = true,
            StillTaken::Same => {}
            StillTaken::Whole(still, frame) => {
                self.kept.retain(|k| k.place != place);
                self.kept.push(Kept {
                    place,
                    still,
                    picture: Picture::Came(frame),
                });
                let over = self.kept.len().saturating_sub(MOST_KEPT);
                self.kept.drain(..over);
            }
            StillTaken::Nothing => self.kept.retain(|k| k.place != place),
        }
    }

    fn kept(&mut self, ctx: &egui::Context, place: &Place) -> Option<TextureHandle> {
        let i = self.kept.iter().position(|k| k.place == *place)?;
        // Drawn now: the last to be let go.
        let mut kept = self.kept.remove(i);
        let texture = match &kept.picture {
            Picture::Loaded(texture) => texture.clone(),
            Picture::Came(frame) => {
                let (w, h) = frame.size();
                let size = [w as usize, h as usize];
                let image = ColorImage::from_rgba_premultiplied(size, frame.rgba());
                let name = format!("still {}", kept.still);
                ctx.load_texture(name, image, TextureOptions::LINEAR)
            }
        };
        kept.picture = Picture::Loaded(texture.clone());
        self.kept.push(kept);
        Some(texture)
    }
}

/// How many pictures are kept, how many requests are unanswered, and the bytes that have come of
/// pictures on their way (tests).
#[doc(hidden)]
pub fn counts(ctx: &egui::Context) -> (usize, usize, usize) {
    let stills = shared(ctx);
    let stills = stills.lock().unwrap_or_else(PoisonError::into_inner);
    let coming = stills.previews.values().map(|p| p.parts.arrived()).sum();
    (stills.kept.len(), stills.unanswered.values().sum(), coming)
}
