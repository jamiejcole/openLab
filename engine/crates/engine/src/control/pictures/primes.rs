// SPDX-License-Identifier: GPL-3.0-or-later

//! Video and Text cues standing by (VID-03): the Video and Text cues near each playhead (the
//! cues whose sound is primed, their targets and armed hotkeys, in that order) have their
//! pictures loaded on the stage host ahead, so the file is open (or the text drawn) and its
//! first frame ready before their GO. A prime
//! is never drawn: a run's load from the same point (file, stage and start) takes it over
//! instead of opening the file again; one that differs, or whose file was replaced under the same
//! name since, lets it go.
//!
//! One prime open is asked of the stage host at a time, every doc's together, the most urgent
//! first: a slow disk serves the cue standing by first, a stuck volume holds at most one decode
//! thread for priming, and a stage host that crashes while a prime opens names that file. A
//! prime let go before its open answered still counts until it answers (the stage host's own
//! open limit answers for a stuck one), and only then is it unloaded. A file whose open ahead
//! failed or crashed the stage host, or one on a stalled volume, is not opened ahead: its cue
//! opens it at its GO, under the checks any running picture gets.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use super::suspects::Opens;
use super::{
    DocCx, DocId, Engine, PictureReady, Pictures, Plays, ToStage, picture_bytes, same_file,
};
use openlab_core::CueId;
use openlab_core::protocol::LogLevel;
use openlab_core::stage_link::FileId;

/// The most pictures one doc keeps open ahead: each holds a decoder and a few frames on the
/// stage host.
const MAX_PICTURE_PRIMES: usize = 4;
/// The most files kept from priming after failures; past it they are all forgotten.
const MAX_UNPRIMED: usize = 256;

/// A picture opened ahead for a cue, not yet any run's.
pub(super) struct Primed {
    doc: DocId,
    cue: CueId,
    pub(super) load: ToStage,
    /// The probe of the file it opens (a Text cue has none).
    file: Option<Arc<PictureReady>>,
    /// The stage host was sent its load (a new stage host is sent them again one at a time).
    sent: bool,
    pub(super) opened: bool,
    /// Which file the stage host opened, for a movie.
    pub(super) shows: Option<FileId>,
    /// Not wanted any more, but its open has not answered: unloaded once it does.
    dropped: bool,
}

impl Primed {
    /// Its open was asked and has not answered.
    fn opening(&self) -> bool {
        self.sent && !self.opened
    }
}

#[derive(Default)]
pub(in crate::control) struct Primes {
    by_id: BTreeMap<u64, Primed>,
    /// Files that crashed the stage host or failed while they were opening ahead.
    unprimed: BTreeSet<String>,
    /// Opens asked ahead so far (tests).
    asked: u64,
}

impl Primes {
    /// Keeps `load`'s file from being opened ahead again.
    fn bar(&mut self, load: &ToStage) {
        if let Some(key) = prime_key(load) {
            self.keep_from(key);
        }
    }

    /// Keeps what `key` names from being opened ahead; a prime of it goes at the next pass.
    pub(super) fn keep_from(&mut self, key: String) {
        if self.unprimed.len() >= MAX_UNPRIMED {
            self.unprimed.clear();
        }
        self.unprimed.insert(key);
    }

    /// The stage host has none of them: those let go go, the others are to be sent again.
    fn forget_sent(&mut self) {
        self.by_id.retain(|_, p| !p.dropped);
        for p in self.by_id.values_mut() {
            p.sent = false;
            p.opened = false;
            p.shows = None;
        }
    }

    /// About how many bytes they take.
    pub(super) fn bytes(&self) -> impl Iterator<Item = u64> + '_ {
        (self.by_id.values()).map(|p| super::picture_bytes(p.file.as_ref()))
    }

    /// Whether any is kept.
    fn any(&self) -> bool {
        self.by_id.values().any(|p| !p.dropped)
    }

    /// Whether a prime's open is under way (the next waits for it).
    pub(super) fn opening(&self) -> bool {
        self.by_id.values().any(Primed::opening)
    }
}

/// Whether two loads open the same path (or a Text cue's same text) on the same stage at the
/// same point (geometry, which follows edits, apart). Whether the file there is still the same
/// is `same_file`'s to say.
fn same_point(a: &ToStage, b: &ToStage) -> bool {
    match (a, b) {
        (
            ToStage::Load {
                stage,
                file,
                still,
                offset,
                text,
                ..
            },
            ToStage::Load {
                stage: s,
                file: f,
                still: st,
                offset: o,
                text: t,
                ..
            },
        ) => stage == s && file == f && still == st && offset.to_bits() == o.to_bits() && text == t,
        _ => false,
    }
}

/// What a prime opens, as failures and crashes are counted against it: a Video cue's file, or
/// a Text cue's drawn text (all its style; a NUL first, so never a path), which the next edit
/// of that text frees.
pub(super) fn prime_key(load: &ToStage) -> Option<String> {
    match load {
        ToStage::Load {
            text: Some(text), ..
        } => Some(format!(
            "\0text:{}",
            serde_json::to_string(text).unwrap_or_default()
        )),
        ToStage::Load { file, .. } => Some(file.clone()),
        _ => None,
    }
}

fn with_id(load: &mut ToStage, id: u64) {
    if let ToStage::Load { picture, .. } = load {
        *picture = id;
    }
}

impl Pictures {
    /// Whether a picture is kept open ahead here.
    pub(in crate::control) fn has_primes(&self) -> bool {
        self.primes.any()
    }

    /// About how many bytes `doc`'s take.
    pub(in crate::control) fn primed_bytes(&self, doc: DocId) -> u64 {
        (self.primes.by_id.values().filter(|p| p.doc == doc))
            .map(|p| picture_bytes(p.file.as_ref()))
            .sum()
    }

    /// Primes on the stage host's side, let-go ones still opening included, and of those open
    /// (tests).
    pub(in crate::control) fn primes_up(&self) -> (usize, usize) {
        let up = || self.primes.by_id.values().filter(|p| p.sent);
        (up().count(), up().filter(|p| p.opened).count())
    }

    /// Their stage host was ended, with what was opened ahead there.
    pub(in crate::control) fn forget_primes(&mut self) {
        self.primes.by_id.clear();
    }

    /// Their stage host is gone, and with it what was opened ahead there. What was opening may be
    /// why (named for the count of crashes) and is not opened ahead again.
    pub(in crate::control) fn lose_primes(&mut self) -> Option<Opens> {
        let gone = std::mem::take(&mut self.primes.by_id);
        let opening = gone.into_values().find(Primed::opening)?;
        self.primes.bar(&opening.load);
        Some((prime_key(&opening.load)?, opening.file))
    }
}

impl Engine {
    /// Whether the show has every picture it wants open, on a stage host that is up: until then
    /// nothing is opened ahead for auditions. Asked while turned to the show.
    pub(in crate::control) fn show_at_rest(&self) -> bool {
        self.pictures.settled() && !self.pictures.primes.opening() && self.opens_pictures()
    }

    /// The stage host has prime `picture`'s file open (one let go meanwhile is unloaded now).
    /// `false` if it is no prime.
    pub(in crate::control) fn prime_opened(&mut self, picture: u64, file: Option<FileId>) -> bool {
        let Some(p) = self.pictures.primes.by_id.get_mut(&picture) else {
            return false;
        };
        p.opened = true;
        p.shows = file;
        // Opened without a crash: not suspected any more.
        if let Some(key) = prime_key(&p.load) {
            self.stages.suspects.opened_ahead(&(key, p.file.clone()));
        }
        if p.dropped {
            self.pictures.primes.by_id.remove(&picture);
            self.picture(ToStage::Unload { picture });
        }
        true
    }

    /// Prime `picture` failed on the stage host: it goes, and its file is not opened ahead again
    /// (the cue's GO opens it and reports what fails then). `reason` is logged: from now on that
    /// file's cues open it at their GO, which nothing else tells. `false` if it is no prime.
    pub(in crate::control) fn prime_failed(&mut self, picture: u64, reason: &str) -> bool {
        let Some(p) = self.pictures.primes.by_id.remove(&picture) else {
            return false;
        };
        self.pictures.primes.bar(&p.load);
        let what = match &p.load {
            ToStage::Load {
                file, text: None, ..
            } => file.as_str(),
            _ => "a Text cue's text",
        };
        self.log(
            LogLevel::Info,
            format!("{what} could not be opened ahead, so it is opened at its GO: {reason}"),
        );
        true
    }

    /// The stage host stopped: after a crash, the file of the prime that was opening (one at
    /// most), a suspect. Primes let go go now (the next stage host never had them); the others
    /// are sent again one at a time.
    pub(in crate::control) fn primes_host_stopped(&mut self, crashed: bool) -> Option<Opens> {
        let primes = &mut self.pictures.primes;
        let opening = (primes.by_id.values())
            .find(|p| p.opening())
            .and_then(|p| Some((prime_key(&p.load)?, p.file.clone())))
            .filter(|_| crashed);
        primes.forget_sent();
        opening
    }

    /// `file` crashed the stage host twice while opened ahead, alone the second time: it is
    /// not opened ahead again. Its crash count stays and its cue's next run goes on from it, so a
    /// GO that crashes the stage host once more within the window breaks the cue: a bad file
    /// costs three crashes in all, or four if that stage host had a picture fail first, not
    /// more (which with the relaunches would near the stage host's restart limit, blacking out
    /// every stage each time).
    pub(super) fn bar_prime_file(&mut self, file: &str) {
        let primes = &mut self.pictures.primes;
        primes
            .by_id
            .retain(|_, p| prime_key(&p.load).as_deref() != Some(file));
        primes.keep_from(file.to_owned());
    }

    /// A stage host started: it has no picture opened ahead (one sent before it was ready was
    /// never written to it), so they are sent again one at a time.
    pub(in crate::control) fn primes_host_started(&mut self) {
        self.pictures.primes.forget_sent();
    }

    /// A doc closed: its primes go, one still opening once its open answers.
    pub(super) fn drop_doc_primes(&mut self, doc: DocId) {
        let gone: Vec<u64> = (self.pictures.primes.by_id.iter())
            .filter(|(_, p)| p.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        for picture in gone {
            self.let_go_prime(picture);
        }
    }

    /// Lets prime `picture` go: unloaded now if the stage host has answered its open (or never
    /// had it), else kept, counted as opening, until it answers.
    fn let_go_prime(&mut self, picture: u64) {
        let Some(p) = self.pictures.primes.by_id.get_mut(&picture) else {
            return;
        };
        if p.opening() {
            p.dropped = true;
            return;
        }
        let sent = p.sent;
        self.pictures.primes.by_id.remove(&picture);
        if sent {
            self.picture(ToStage::Unload { picture });
        }
    }

    /// Lets go of what is opened ahead for `cue`.
    pub(super) fn let_go_primes_of(&mut self, doc: DocId, cue: CueId) {
        let gone: Vec<u64> = (self.pictures.primes.by_id.iter())
            .filter(|(_, p)| p.doc == doc && p.cue == cue)
            .map(|(id, _)| *id)
            .collect();
        for picture in gone {
            self.let_go_prime(picture);
        }
    }

    /// Whether `cue`'s prime is open and is what `load` of `file` asks
    /// ([`DocCx::take_picture_prime`] would take it).
    pub(super) fn picture_prime_open(
        &self,
        doc: DocId,
        cue: CueId,
        load: &ToStage,
        file: Option<&Arc<PictureReady>>,
    ) -> bool {
        (self.pictures.primes.by_id.values())
            .find(|p| p.doc == doc && p.cue == cue && !p.dropped)
            .is_some_and(|p| {
                p.opened && same_point(load, &p.load) && same_file(p.file.as_ref(), file)
            })
    }

    /// The movies open ahead for `doc`'s cues, and which file each is.
    pub(super) fn primed_files(&self, doc: DocId) -> Vec<(CueId, FileId)> {
        (self.pictures.primes.by_id.values())
            .filter(|p| p.doc == doc && p.opened && !p.dropped)
            .filter_map(|p| Some((p.cue, p.shows?)))
            .collect()
    }

    /// See [`Pictures::primes_up`].
    pub(in crate::control) fn primes_up(&self) -> (usize, usize) {
        self.pictures.primes_up()
    }

    /// Opens asked ahead so far (tests).
    pub(in crate::control) fn primes_asked(&self) -> u64 {
        self.pictures.primes.asked
    }
}

impl DocCx<'_> {
    /// Of `near`, the next cue whose picture an audition would open, if one opened ahead takes no
    /// more than `room` bytes: one already auditioning is passed over, as is one that cannot be
    /// opened. Asked while turned to the auditions in windows.
    pub(in crate::control) fn next_audition_picture(
        &self,
        near: &[CueId],
        room: u64,
    ) -> Option<CueId> {
        let doc = self.doc.id;
        let held = |cue| (self.eng.pictures.held.iter()).any(|h| h.doc == doc && h.cue == cue);
        (near.iter().copied())
            .filter(|cue| !self.has_picture(*cue) && !held(*cue))
            .find_map(|cue| {
                let (load, Plays { file, .. }) = self.picture_load(cue, None, 0).ok()?;
                let barred = prime_key(&load)
                    .is_some_and(|key| self.eng.pictures.primes.unprimed.contains(&key));
                let opens = !barred && self.may_open(&load, file.as_ref()).is_ok();
                opens.then(|| (cue, picture_bytes(file.as_ref())))
            })
            .filter(|(_, bytes)| *bytes <= room)
            .map(|(cue, _)| cue)
    }

    /// Keeps the pictures of the first `MAX_PICTURE_PRIMES` of `wanted` (the Video cues near the
    /// playheads, most urgent first) open on the stage host from their start, and lets go of
    /// this doc's other primes. One open is asked at a time across every doc (`Control` primes
    /// every doc again when it answers). A cue whose picture is up or waits for its probe,
    /// whose file is not known to play, is on a stalled volume, or crashed the stage host or
    /// failed while opening ahead, is not primed. While a cue's file is probed again after a
    /// change its prime is kept if it is open (it shows the file before, as its sound's prime
    /// plays it) and nothing of that file is opened. Nothing while no stage host is up.
    pub(in crate::control) fn prime_pictures(&mut self, wanted: &[CueId]) {
        // Only a stage host that is up is written to: the next one is sent them when it is.
        if !self.eng.opens_pictures() {
            return;
        }
        let doc = self.doc.id;
        let mut want: Vec<(CueId, ToStage, Option<Arc<PictureReady>>, bool)> = Vec::new();
        for &cue in wanted {
            if want.len() >= MAX_PICTURE_PRIMES {
                break;
            }
            let busy = self.has_picture(cue)
                || (self.eng.pictures.held.iter()).any(|h| h.doc == doc && h.cue == cue);
            if busy {
                continue;
            }
            let Ok((load, Plays { file, .. })) = self.picture_load(cue, None, 0) else {
                continue;
            };
            let refused = prime_key(&load).is_some_and(|key| {
                self.eng.pictures.primes.unprimed.contains(&key)
                    || self.doc.media.volume_stalled(Path::new(&key))
            });
            if !refused {
                want.push((cue, load, file, self.file_changing(cue)));
            }
        }
        // This doc's primes: one wanted is kept (taken back if it was let go), the others go.
        let mine: Vec<u64> = (self.eng.pictures.primes.by_id.iter())
            .filter(|(_, p)| p.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        let mut kept: Vec<Option<u64>> = vec![None; want.len()];
        for id in mine {
            let matched = self.eng.pictures.primes.by_id.get(&id).and_then(|p| {
                (want.iter().zip(&kept)).position(|((cue, load, file, changing), k)| {
                    k.is_none()
                        && (p.opened || !changing)
                        && *cue == p.cue
                        && same_point(load, &p.load)
                        && same_file(p.file.as_ref(), file.as_ref())
                })
            });
            match matched.and_then(|i| kept.get_mut(i)) {
                Some(slot) => {
                    *slot = Some(id);
                    if let Some(p) = self.eng.pictures.primes.by_id.get_mut(&id) {
                        p.dropped = false;
                    }
                }
                None => self.eng.let_go_prime(id),
            }
        }
        if self.eng.pictures.primes.opening() || self.eng.pictures_on_trial() {
            return;
        }
        // The most urgent prime the stage host does not have yet is sent.
        for ((cue, load, file, changing), k) in want.into_iter().zip(kept) {
            if changing {
                continue;
            }
            match k {
                Some(id) => {
                    let Some(p) = self.eng.pictures.primes.by_id.get_mut(&id) else {
                        continue;
                    };
                    if p.sent {
                        continue;
                    }
                    p.sent = true;
                    let load = p.load.clone();
                    self.eng.pictures.primes.asked += 1;
                    self.eng.picture(load);
                }
                None => {
                    let mut load = load;
                    self.eng.pictures.next += 1;
                    let id = self.eng.pictures.next;
                    with_id(&mut load, id);
                    self.eng.pictures.primes.by_id.insert(
                        id,
                        Primed {
                            doc,
                            cue,
                            load: load.clone(),
                            file,
                            sent: true,
                            opened: false,
                            shows: None,
                            dropped: false,
                        },
                    );
                    self.eng.pictures.primes.asked += 1;
                    self.eng.picture(load);
                }
            }
            return;
        }
    }

    /// The prime of `cue` if the stage host has it and it opens what `load` asks, of `file` as it
    /// is now (it is taken, with its id). A prime of `cue` from elsewhere, or of
    /// a file replaced since, is let go.
    pub(super) fn take_picture_prime(
        &mut self,
        cue: CueId,
        load: &ToStage,
        file: Option<&Arc<PictureReady>>,
    ) -> Option<(u64, Primed)> {
        let doc = self.doc.id;
        let id = (self.eng.pictures.primes.by_id.iter())
            .find(|(_, p)| p.doc == doc && p.cue == cue && !p.dropped)
            .map(|(id, _)| *id)?;
        let usable = (self.eng.pictures.primes.by_id.get(&id)).is_some_and(|p| {
            p.sent && same_point(load, &p.load) && same_file(p.file.as_ref(), file)
        });
        if !usable {
            self.eng.let_go_prime(id);
            return None;
        }
        Some((id, self.eng.pictures.primes.by_id.remove(&id)?))
    }
}
