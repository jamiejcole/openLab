// SPDX-License-Identifier: GPL-3.0-or-later

use crate::lock;
use std::collections::hash_map::RandomState;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque, hash_map};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use openlab_audio::{Fit, KeptFile, Media, MediaError, MovieSound, MovieTrack, Preloaded, Probed};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{
    Cue, CueId, CueIndex, CueKind, Footprint, IndexChange, MediaRef, MediaStatus, Workspace,
};

use crate::persist::media_path;

use super::super::inbox::ProbeAnswer;
use super::super::watch::Fingerprint;
use super::pool::*;
use super::{Job, JobKind, MAX_STUCK_JOBS_PER_FILE};

#[cfg(test)]
use super::super::DocId;
#[cfg(test)]
use super::super::inbox::Inbox;
#[cfg(test)]
use super::{ProbeClock, ProbeFn};
#[cfg(test)]
use crossbeam_channel::Sender;
#[cfg(test)]
use std::time::Duration;

/// One media file's state on the control thread.
#[derive(Debug)]
pub enum Probe {
    /// Asked; no answer yet.
    Pending,
    /// Playable (possibly damaged: see `probed.warnings`).
    Ready(Arc<Ready>),
    /// Missing or unplayable.
    Failed,
    /// A Video cue's file, which the stage host plays: a video or a still image.
    Picture(Arc<PictureReady>),
}

/// A probed video file or still image.
#[derive(Debug)]
pub struct PictureReady {
    pub path: PathBuf,
    /// Always a video or a still.
    pub report: ProbeReport,
    /// A video's sound tracks, in file order (none: no sound). Every one plays: a movie with a
    /// track that cannot be decoded fails its probe as a whole.
    pub sound: Vec<SoundTrack>,
    /// The file the probe read, if it could be told.
    file: Option<Fingerprint>,
}

impl PictureReady {
    /// Whether a picture opened from `self` shows what one opened from `now` would: both are of
    /// one probe, or of two that read the same unchanged file (one probed again after a failed
    /// stream, a Save As or a media edit undone).
    pub fn same_file(self: &Arc<Self>, now: &Arc<Self>) -> bool {
        Arc::ptr_eq(self, now)
            || (self.path == now.path && self.file.is_some() && self.file == now.file)
    }

    /// Whether a new probe that found `now` found this again: the same file with the same
    /// media. A movie whose modified time alone moved is; a still is not, as one drawn over in
    /// its place can keep its size and shape.
    fn found_again(&self, now: &Self) -> bool {
        let file =
            (self.file.is_some() && self.file == now.file) || self.only_touched(now.file.as_ref());
        file && self.path == now.path && self.report == now.report && self.sound == now.sound
    }

    /// Whether this is a movie whose file, now `now`, only had its modified time moved: it is
    /// taken for the movie it was, though it is read again.
    fn only_touched(&self, now: Option<&Fingerprint>) -> bool {
        matches!(self.report, ProbeReport::Video { .. })
            && matches!((&self.file, now), (Some(was), Some(is)) if was.only_touched(is))
    }

    /// The same answer as another record: what was opened from this one is opened again.
    fn afresh(&self) -> Self {
        Self {
            path: self.path.clone(),
            report: self.report.clone(),
            sound: (self.sound.iter())
                .map(|t| SoundTrack {
                    codec: t.codec.clone(),
                    ready: Arc::new(Ready {
                        path: t.ready.path.clone(),
                        probed: t.ready.probed.clone(),
                    }),
                    fit: t.fit,
                })
                .collect(),
            file: None,
        }
    }

    /// Sound track `track` (from 0; a number the file does not have is its first track): its
    /// number and what it is. `None` for a file without sound.
    pub fn sound_track(&self, track: u32) -> Option<(u32, &SoundTrack)> {
        match usize::try_from(track).ok().and_then(|n| self.sound.get(n)) {
            Some(found) => Some((track, found)),
            None => Some((0, self.sound.first()?)),
        }
    }

    /// What a voice reads of sound track `track` ([`Self::sound_track`]), fitted to the movie's
    /// length, from the file `kept` holds once it is open.
    pub fn sound_media(&self, track: u32, kept: KeptFile) -> Option<(Arc<Ready>, Media)> {
        let (number, found) = self.sound_track(track)?;
        let media = Media::Track(MovieTrack {
            path: found.ready.path.clone(),
            track: number,
            fit: Some(found.fit),
            kept,
        });
        Some((Arc::clone(&found.ready), media))
    }
}

/// One sound track of a movie, fitted to the movie's length: what a Video cue's voice plays.
#[derive(Debug, PartialEq)]
pub struct SoundTrack {
    /// The four-character code of its sample format, for the inspector.
    pub codec: String,
    /// Its probe, its length the movie's.
    pub ready: Arc<Ready>,
    fit: Fit,
}

/// A movie's sound tracks as its voice plays them: each fitted to the movie's `seconds`. The
/// first track that cannot be played is the error, as text for the operator.
fn sound_tracks(
    path: &Path,
    seconds: f64,
    sound: Vec<MovieSound>,
) -> Result<Vec<SoundTrack>, String> {
    sound
        .into_iter()
        .zip(1u32..)
        .map(|(track, number)| {
            let mut probed = track
                .probed
                .map_err(|e| format!("its audio track {number} cannot be played: {e}"))?;
            let real = probed.info.frames;
            let frames = (seconds.max(0.0) * f64::from(probed.info.sample_rate)).round() as u64;
            probed.info.frames = frames;
            probed.info.duration =
                std::time::Duration::try_from_secs_f64(seconds).unwrap_or_default();
            Ok(SoundTrack {
                codec: track.codec,
                ready: Arc::new(Ready {
                    path: path.to_path_buf(),
                    probed,
                }),
                fit: Fit { real, frames },
            })
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct Ready {
    pub path: PathBuf,
    pub probed: Probed,
}

#[derive(Debug)]
pub(super) struct Entry {
    /// The last answer (a re-probe keeps it until the new one comes).
    probe: Probe,
    /// The job whose answer counts: earlier jobs for this key are stale.
    ticket: u64,
    /// That job has not answered yet.
    asking: bool,
    /// Its job went to the high-priority queue too.
    urgent: bool,
    /// The watchdog gave up on its job (a late answer still counts).
    timed_out: bool,
    /// The watch found the file changed, back or unreadable since the last answer: that answer
    /// is about a file that is not there any more. Not a movie only touched.
    changed: bool,
    /// Its probes the watchdog gave up on with no answer since.
    stuck_jobs: usize,
    /// How many cues use the file, and how many of them ask for it to be preloaded.
    users: usize,
    preloaders: usize,
    /// What the cue engine was last told the file is to this kind of cue.
    status: MediaStatus,
    /// The file is to be preloaded (a cue asks, or its probe advises it): as of the last answer
    /// or change, so a change of mind is told from a steady state.
    wants_preload: bool,
    /// The preload job whose answer counts (0: none); a released preload's late answer is stale.
    preload_ticket: u64,
    /// Decoded into memory (AUD-05), once the preload job has answered.
    preloaded: Option<Arc<Preloaded>>,
    /// Bytes taken from the workspace preload budget for this file.
    reserved: u64,
    /// The file is too big for what is left of the budget: it streams.
    over_budget: bool,
    /// The preload failed (decode error, memory): it streams.
    preload_failed: bool,
    /// The id of the file's watch (the first ticket of the kind that used it first; both kinds'
    /// entries have the same): an event of an earlier watch of the same
    /// key does not count.
    watch: u64,
}

/// The files, each by what cues use it as: a file Audio and Video cues both name has an entry of
/// each kind, probed as such, because what one kind can play the other may not. It is watched
/// once.
#[derive(Debug, Default)]
pub(super) struct Entries {
    /// Audio cues' files.
    audio: HashMap<String, Entry>,
    /// Video cues' files, probed as pictures.
    pictures: HashMap<String, Entry>,
}

impl Entries {
    fn of(&self, picture: bool) -> &HashMap<String, Entry> {
        if picture { &self.pictures } else { &self.audio }
    }

    fn of_mut(&mut self, picture: bool) -> &mut HashMap<String, Entry> {
        if picture {
            &mut self.pictures
        } else {
            &mut self.audio
        }
    }

    fn is_empty(&self) -> bool {
        self.audio.is_empty() && self.pictures.is_empty()
    }

    fn all(&self) -> impl Iterator<Item = &Entry> {
        self.audio.values().chain(self.pictures.values())
    }

    /// The watch id of `key`'s file, if any cue uses it.
    fn watch(&self, key: &str) -> Option<u64> {
        let entry = self.audio.get(key).or_else(|| self.pictures.get(key));
        entry.map(|e| e.watch)
    }

    /// The kinds of cue (Video cues: `true`) that use `key`.
    fn kinds(&self, key: &str) -> impl Iterator<Item = bool> + use<> {
        let used = [false, true].map(|p| self.of(p).contains_key(key).then_some(p));
        used.into_iter().flatten()
    }
}

/// What [`index_workspace`] reads from a workspace for a catalog: built off the control thread
/// for a doc being opened (`DocParts`), so installing it there costs only
/// the probe jobs.
pub struct Indexed {
    index: CueIndex,
    uses: HashMap<CueId, Use>,
    /// Files in workspace order (the order their probes go out).
    order: Vec<IndexedFile>,
    show_dir: Option<PathBuf>,
    visited: u64,
    prepared: Option<Prepared>,
}

/// A fresh catalog's entries, built off the control thread by [`Indexed::prepare`] as
/// [`MediaCatalog::request_at`] would build them on it (tickets 1, 2, ... in workspace order):
/// installing a 2,000-file doc then costs the control thread only the probe jobs' sends, not
/// hashing and copying every key.
struct Prepared {
    entries: Entries,
    /// Each file's probe job, in workspace order.
    probes: Vec<PreparedProbe>,
    key_changes: VecDeque<KeyChange>,
    unresolved: Vec<(MediaRef, MediaStatus)>,
    next_ticket: u64,
}

/// A probe job but its doc: key, path, ticket, picture.
type PreparedProbe = (String, PathBuf, u64, bool);

/// Probe jobs of a prepared index sent in one control wake: a show of 2,000 files has them sent
/// over eight, in order. A file near a playhead is not kept waiting ([`MediaCatalog::prioritize`]
/// sends a job of its own).
pub const PROBES_PER_WAKE: usize = 256;

impl Indexed {
    /// Builds the entries a fresh catalog in the folder this was read against takes
    /// ([`MediaCatalog::sync_indexed`]); for a doc being opened, on the document worker.
    pub fn prepare(&mut self) {
        let order = &self.order;
        let mut prepared = Prepared {
            entries: Entries::default(),
            probes: Vec::with_capacity(order.len()),
            // Room for the reset in front of them too.
            key_changes: VecDeque::with_capacity(order.len() + 1),
            unresolved: Vec::new(),
            next_ticket: 0,
        };
        let pictures = order.iter().filter(|f| f.picture).count();
        prepared.entries.pictures.reserve(pictures);
        prepared.entries.audio.reserve(order.len() - pictures);
        for file in order {
            prepared.next_ticket += 1;
            let ticket = prepared.next_ticket;
            let asked = file.path.is_some();
            // The other kind of cue names it too: watched already.
            let watched = prepared.entries.watch(&file.key);
            match file.path.clone() {
                Some(path) => {
                    if watched.is_none() {
                        prepared.key_changes.push_back(KeyChange::Watch {
                            key: file.key.clone(),
                            hashes: KeyHashes::of(&file.key, &path),
                            path: path.clone(),
                            id: ticket,
                        });
                    }
                    prepared
                        .probes
                        .push((file.key.clone(), path, ticket, file.picture));
                }
                None => prepared
                    .unresolved
                    .push((MediaRef::new(file.key.clone()), MediaStatus::Missing)),
            }
            let mut entry = Entry::new(asked, ticket, watched.unwrap_or(ticket));
            entry.users = file.users;
            entry.preloaders = file.preloaders;
            // Not probed yet: `settle_preload` would only note whether a cue wants it.
            entry.wants_preload = file.preloaders > 0;
            let entries = prepared.entries.of_mut(file.picture);
            entries.insert(file.key.clone(), entry);
        }
        self.prepared = Some(prepared);
    }
}

/// One file of [`Indexed`] as one kind of cue uses it, with what the control thread would otherwise work out for each file
/// while a doc opens: resolving 2,000 references took about 40% of a doc's install there, and
/// hashing their long paths most of the rest.
struct IndexedFile {
    key: String,
    /// Resolved against `show_dir` ([`media_path`]).
    path: Option<PathBuf>,
    /// How many cues of its kind use the file, and how many of them ask for it to be preloaded.
    users: usize,
    preloaders: usize,
    /// Video cues' file, not Audio cues'.
    picture: bool,
}

/// Reads every cue of `ws` once: the cue index and each audio cue's file, resolved against
/// `show_dir`.
pub fn index_workspace(ws: &Workspace, show_dir: Option<&Path>) -> Indexed {
    let mut uses: HashMap<CueId, Use> = HashMap::new();
    let mut order: Vec<IndexedFile> = Vec::new();
    let (mut heard, mut seen) = (HashSet::<String>::new(), HashSet::<String>::new());
    let mut visited = 0;
    let index = CueIndex::build_visiting(ws, |cue| {
        visited += 1;
        if let Some((key, preload, picture)) = media_use(cue) {
            let met = if picture { &mut seen } else { &mut heard };
            if met.insert(key.to_owned()) {
                order.push(IndexedFile {
                    key: key.to_owned(),
                    path: media_path(&MediaRef::new(key.to_owned()), show_dir),
                    users: 0,
                    preloaders: 0,
                    picture,
                });
            }
            uses.insert(
                cue.id,
                Use {
                    key: key.to_owned(),
                    preload,
                    picture,
                },
            );
        }
    });
    let mut counts: HashMap<(&str, bool), (usize, usize)> = HashMap::with_capacity(order.len());
    for u in uses.values() {
        let n = counts.entry((u.key.as_str(), u.picture)).or_default();
        n.0 += 1;
        n.1 += usize::from(u.preload);
    }
    for file in &mut order {
        let count = counts.get(&(file.key.as_str(), file.picture));
        (file.users, file.preloaders) = count.copied().unwrap_or_default();
    }
    Indexed {
        index,
        uses,
        order,
        show_dir: show_dir.map(Path::to_path_buf),
        visited,
        prepared: None,
    }
}

/// The catalog of media one doc's workspace uses; its probes run on the engine's
/// [`ProbePool`].
pub struct MediaCatalog {
    pool: PoolHandle,
    /// Unit tests of one catalog run it on a pool of its own.
    #[cfg(test)]
    own_pool: Option<ProbePool>,
    entries: Entries,
    next_ticket: u64,
    show_dir: Option<PathBuf>,
    budget: u64,
    reserved: u64,
    /// Where the cues are, to follow an edit from its footprint.
    index: CueIndex,
    /// What each audio cue with a file contributes to `entries`' counts.
    uses: HashMap<CueId, Use>,
    /// Cues the catalog has read from the workspace (a full pass reads all, an edit its own).
    cues_read: u64,
    /// What changed for the slice-plan checks since they last looked.
    plan_changes: PlanChanges,
    /// Files to start or stop watching (drained by the control loop into watch jobs).
    key_changes: VecDeque<KeyChange>,
    /// What the cue engine is still to be told of files with no probe answer: references with no
    /// place on disk (relative, and no show folder; no probe will ever answer for them), and
    /// files a second kind of cue now uses.
    unresolved: Vec<(MediaRef, MediaStatus)>,
    /// Probes asked for with a prepared index and not sent yet ([`PROBES_PER_WAKE`]).
    unsent: std::vec::IntoIter<PreparedProbe>,
}

/// What may have changed a cue's slice-plan check (`checks.rs`) since the checks last looked:
/// kept here because the catalog sees every edit's cues and every probe change, so
/// the checks look only at those.
#[derive(Debug, Default)]
pub struct PlanChanges {
    /// The whole workspace was followed again (opened, reset, an edit that could not be
    /// followed from its footprint): every cue may have changed.
    pub all: bool,
    /// Cues an edit added, removed, edited or moved (a group's descendants included when it
    /// was added or removed).
    pub cues: BTreeSet<CueId>,
    /// Files whose probe changed (answered, failed, forgotten, asked afresh).
    pub keys: BTreeSet<String>,
}

impl PlanChanges {
    pub fn is_empty(&self) -> bool {
        !self.all && self.cues.is_empty() && self.keys.is_empty()
    }
}

/// A keyed hash of `text`, the same on every thread of this process (its key is drawn once): the
/// watch share's maps are keyed by it, so text hashed where a change is made is not hashed again
/// on the control thread.
pub fn text_hash(text: &str) -> u64 {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    STATE.get_or_init(RandomState::new).hash_one(text)
}

/// The hashes ([`text_hash`]) of a watched key and of its file's path as text, worked out where
/// the key's change is made (for a doc being opened, on the document worker). The media watch
/// ignores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyHashes {
    pub key: u64,
    pub path: u64,
}

impl KeyHashes {
    pub fn of(key: &str, path: &Path) -> Self {
        let text = path.to_string_lossy();
        let path = text_hash(&text);
        let key = if *key == *text { path } else { text_hash(key) };
        Self { key, path }
    }
}

/// A file the media watch is to start or stop watching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyChange {
    /// Everything was forgotten (the catalog was reset).
    Reset,
    Watch {
        key: String,
        path: PathBuf,
        id: u64,
        hashes: KeyHashes,
    },
    Unwatch {
        key: String,
    },
    /// The file's probe failed (`missing`: no file), so the watch reports it back once it is
    /// there, even if it appeared before the watch first looked.
    ProbeFailed {
        key: String,
        id: u64,
        missing: bool,
    },
    /// The file's probe read `fp`, whether it plays or not: a file replaced, or finished, since
    /// is told apart from it, even before the watch first looked. `None`: which file it read
    /// could not be told.
    Probed {
        key: String,
        id: u64,
        fp: Option<Fingerprint>,
    },
}

/// One cue's use of a media file.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Use {
    key: String,
    preload: bool,
    /// A Video cue's file.
    picture: bool,
}

/// What a probe that read `file` came to, for the watch: `failed` is its error. A file that was
/// not there has nothing to compare with.
fn tell_watch(
    changes: &mut VecDeque<KeyChange>,
    key: &str,
    id: u64,
    failed: Option<&MediaError>,
    fp: Option<Fingerprint>,
) {
    let missing = matches!(failed, Some(MediaError::NotFound(_)));
    if failed.is_some() {
        let key = key.to_owned();
        changes.push_back(KeyChange::ProbeFailed { key, id, missing });
    }
    if !missing {
        let key = key.to_owned();
        changes.push_back(KeyChange::Probed { key, id, fp });
    }
}

impl Entry {
    /// A file first used now, its probe job `ticket` sent (`asked`) or not possible.
    /// `watch`: its file's watch id.
    fn new(asked: bool, ticket: u64, watch: u64) -> Self {
        Self {
            probe: if asked { Probe::Pending } else { Probe::Failed },
            ticket,
            asking: asked,
            urgent: false,
            timed_out: false,
            changed: false,
            stuck_jobs: 0,
            users: 0,
            preloaders: 0,
            status: if asked {
                MediaStatus::Unknown
            } else {
                MediaStatus::Missing
            },
            wants_preload: false,
            preload_ticket: 0,
            preloaded: None,
            reserved: 0,
            over_budget: false,
            preload_failed: false,
            watch,
        }
    }
}

impl MediaCatalog {
    /// A catalog for doc `pool.doc`, its media resolved against `show_dir`.
    pub fn new(pool: PoolHandle, show_dir: Option<PathBuf>, preload_budget: u64) -> Self {
        {
            let mut gate = lock(&pool.gate);
            gate.members.insert(pool.doc);
            if let Some(dir) = &show_dir {
                gate.show_dirs.insert(pool.doc, dir.clone());
            }
        }
        Self {
            pool,
            #[cfg(test)]
            own_pool: None,
            entries: Entries::default(),
            next_ticket: 0,
            show_dir,
            budget: preload_budget,
            reserved: 0,
            index: CueIndex::default(),
            uses: HashMap::new(),
            cues_read: 0,
            plan_changes: PlanChanges::default(),
            key_changes: VecDeque::new(),
            unresolved: Vec::new(),
            unsent: Vec::new().into_iter(),
        }
    }

    /// A catalog with a pool of its own (unit tests of one catalog).
    #[cfg(test)]
    fn with_own_pool(
        inbox: Sender<Inbox>,
        show_dir: Option<PathBuf>,
        preload_budget: u64,
        probe: ProbeFn,
        timeout: Duration,
        clock: ProbeClock,
    ) -> std::io::Result<Self> {
        let picture = crate::stage_probe::picture_probe(None, Duration::from_secs(1));
        let fs = std::sync::Arc::new(super::super::watch::RealFs);
        let pool = ProbePool::new(inbox, probe, picture, fs, timeout, clock)?;
        let mut catalog = Self::new(pool.handle(DocId(0)), show_dir, preload_budget);
        catalog.own_pool = Some(pool);
        Ok(catalog)
    }

    /// The own pool's watchdog, its give-ups applied here (as the control loop does).
    #[cfg(all(test, unix))]
    fn watchdog(&mut self) -> Vec<(MediaRef, MediaStatus)> {
        let stuck = self
            .own_pool
            .as_mut()
            .map(ProbePool::watchdog)
            .unwrap_or_default();
        let mut out = Vec::new();
        for s in stuck {
            self.give_up(&s.key, s.ticket, &mut out);
        }
        out
    }

    #[cfg(all(test, unix))]
    fn take_volume_events(&mut self) -> Vec<(String, bool)> {
        self.own_pool
            .as_mut()
            .map(ProbePool::take_volume_events)
            .unwrap_or_default()
    }

    #[cfg(all(test, unix))]
    fn abandoned_workers(&self) -> usize {
        self.own_pool
            .as_ref()
            .map_or(0, ProbePool::abandoned_workers)
    }

    /// Another workspace replaces the old one (opened, created, reverted), or the show was saved
    /// in another folder: forgets everything known about the files, resolves relative references
    /// against `show_dir` from now on, and follows `ws` from scratch ([`Self::sync`]: the cue
    /// index is rebuilt and every file is probed again). It takes the workspace so the catalog
    /// can never be left empty. Tickets keep rising, so answers to probes asked before the reset
    /// find no entry (or a newer ticket) and are ignored. What the catalog let go of is returned
    /// as by [`Self::reset_indexed`].
    pub fn reset(&mut self, show_dir: Option<PathBuf>, ws: &Workspace) -> Box<dyn Send> {
        let indexed = index_workspace(ws, show_dir.as_deref());
        self.reset_indexed(show_dir, indexed)
    }

    /// [`Self::reset`] from a workspace already read against `show_dir` ([`index_workspace`]):
    /// when it was [`Indexed::prepare`]d (off the control thread, for a show saved into another
    /// folder), the fresh entries are taken as built there. What the catalog let go of is
    /// returned for the caller to drop (off the control thread: thousands of entries, and the
    /// preloads no cue plays from any more).
    pub fn reset_indexed(&mut self, show_dir: Option<PathBuf>, indexed: Indexed) -> Box<dyn Send> {
        let forgotten = (
            std::mem::take(&mut self.entries),
            std::mem::take(&mut self.unresolved),
            std::mem::take(&mut self.uses),
            std::mem::take(&mut self.index),
            std::mem::replace(&mut self.key_changes, [KeyChange::Reset].into()),
            std::mem::take(&mut self.unsent),
        );
        let claims = lock(&self.pool.gate).reset_doc(self.pool.doc, show_dir.clone());
        self.leave_budget();
        self.show_dir = show_dir;
        let rest = self.sync_indexed(indexed);
        Box::new((forgotten, claims, rest))
    }

    /// Follows the whole workspace (a newly opened one; and the reference [`Self::sync_cues`]
    /// must equal): probes media references it has not seen, forgets the ones no cue uses any
    /// more (releasing their preload), and starts or releases the preload of files whose cues
    /// changed their mind. Probes go out in workspace order; files near a playhead are moved
    /// ahead with [`Self::prioritize`].
    pub fn sync(&mut self, ws: &Workspace) {
        let indexed = index_workspace(ws, self.show_dir.as_deref());
        drop(self.sync_indexed(indexed));
    }

    /// [`Self::sync`] from a workspace already read ([`index_workspace`], off the control
    /// thread for a doc being opened, and [`Indexed::prepare`]d there). What is left of it is
    /// returned for the caller to drop (off the control thread for a doc being opened).
    pub fn sync_indexed(&mut self, indexed: Indexed) -> Box<dyn Send> {
        self.plan_changes = PlanChanges {
            all: true,
            ..PlanChanges::default()
        };
        let Indexed {
            index,
            uses,
            order,
            show_dir,
            visited,
            prepared,
        } = indexed;
        // Paths resolved against another folder than this catalog's are resolved again.
        let resolved = show_dir == self.show_dir;
        self.index = index;
        self.cues_read += visited;
        // A fresh catalog (a doc opening, or reset, with thousands of files) has nothing to
        // compare: each file goes straight in below, or as prepared.
        let fresh = self.entries.is_empty();
        if let Some(prepared) = prepared
            && fresh
            && resolved
        {
            self.uses = uses;
            self.adopt(prepared);
            return Box::new(order);
        }
        if !fresh {
            let counts: HashMap<(&str, bool), (usize, usize)> = order
                .iter()
                .map(|f| ((f.key.as_str(), f.picture), (f.users, f.preloaders)))
                .collect();
            let mut freed = 0;
            let mut let_go = BTreeSet::new();
            for picture in [false, true] {
                self.entries.of_mut(picture).retain(|k, e| {
                    let Some(&(users, preloaders)) = counts.get(&(k.as_str(), picture)) else {
                        freed += e.reserved;
                        let_go.insert(k.clone());
                        return false;
                    };
                    e.users = users;
                    e.preloaders = preloaders;
                    true
                });
            }
            for key in let_go {
                self.unwatch(key);
            }
            give_back(&mut self.reserved, &self.pool.preloads, freed);
        }
        for picture in [false, true] {
            let files = order.iter().filter(|f| f.picture == picture).count();
            let entries = self.entries.of_mut(picture);
            entries.reserve(files.saturating_sub(entries.len()));
        }
        for file in order {
            if !fresh && self.entries.of(file.picture).contains_key(&file.key) {
                continue;
            }
            let path = if resolved {
                file.path
            } else {
                media_path(&MediaRef::new(file.key.clone()), self.show_dir.as_deref())
            };
            let entry = self.request_at(file.key, path, file.picture);
            entry.users = file.users;
            entry.preloaders = file.preloaders;
        }
        // `settle_preload` of a file not probed yet only notes whether a cue wants it
        // preloaded: done in place, so a fresh catalog's thousands of keys are not copied.
        let mut keys: Vec<String> = Vec::new();
        for (key, e) in &mut self.entries.audio {
            if matches!(e.probe, Probe::Ready(_)) {
                keys.push(key.clone());
            } else {
                e.wants_preload = e.preloaders > 0;
            }
        }
        keys.sort_unstable();
        for key in keys {
            self.settle_preload(&key);
        }
        self.uses = uses;
        Box::new(())
    }

    /// A fresh catalog takes the entries [`Indexed::prepare`] built and sends the first of their
    /// probes, in workspace order ([`Self::send_probes`] the rest). Their tickets (numbered from 1 there) follow the catalog's last one, as
    /// [`Self::request_at`] would have numbered them, so an answer or watch event of a reset
    /// catalog's earlier job is never taken for a new one's.
    fn adopt(&mut self, prepared: Prepared) {
        let Prepared {
            mut entries,
            mut probes,
            mut key_changes,
            unresolved,
            next_ticket,
        } = prepared;
        let base = self.next_ticket;
        if base > 0 {
            for e in (entries.audio.values_mut()).chain(entries.pictures.values_mut()) {
                e.ticket = e.ticket.saturating_add(base);
                e.watch = e.watch.saturating_add(base);
            }
            for (_, _, ticket, _) in &mut probes {
                *ticket = ticket.saturating_add(base);
            }
            for change in &mut key_changes {
                if let KeyChange::Watch { id, .. } = change {
                    *id = id.saturating_add(base);
                }
            }
        }
        self.entries = entries;
        self.next_ticket = base.saturating_add(next_ticket);
        // Taken as they were built, with what waits here (a reset at most) in front: thousands of
        // them copied into a list of the control thread's own cost it most of what else it does here.
        for change in std::mem::take(&mut self.key_changes).into_iter().rev() {
            key_changes.push_front(change);
        }
        self.key_changes = key_changes;
        self.unresolved.extend(unresolved);
        self.unsent = probes.into_iter();
        self.send_probes();
    }

    /// Sends the next [`PROBES_PER_WAKE`] of a prepared index's probes, once a wake.
    pub fn send_probes(&mut self) {
        for (key, path, ticket, picture) in self.unsent.by_ref().take(PROBES_PER_WAKE) {
            let job = Job::Probe {
                doc: self.pool.doc,
                key,
                ticket,
                path,
                picture,
            };
            // Only a pool that is gone refuses a job.
            if let Err(crossbeam_channel::SendError(Job::Probe { key, .. })) =
                self.pool.low.send(job)
                && let Some(e) = self.entries.of_mut(picture).get_mut(&key)
            {
                e.asking = false;
                e.probe = Probe::Failed;
            }
        }
    }

    /// Follows an edit from its footprint: the same result as [`Self::sync`], at the cost of the
    /// cues the edit touched. Cues added, removed, edited or moved are re-read; a file whose
    /// last cue went is forgotten, one first used now is probed (in workspace order), and a file
    /// whose cues now ask (or no longer ask) for a preload gets one (or loses it).
    pub fn sync_cues(&mut self, ws: &Workspace, footprint: &Footprint) {
        let structural: BTreeSet<CueId> = footprint
            .added
            .iter()
            .chain(&footprint.removed)
            .chain(&footprint.moved)
            .copied()
            .collect();
        let touched: BTreeSet<CueId> = structural
            .iter()
            .chain(&footprint.edited)
            .copied()
            .collect();
        let delta = match self
            .index
            .reconcile(ws, &touched, &structural, &footprint.added)
        {
            IndexChange::Delta(delta) => delta,
            IndexChange::Rebuilt => return self.sync(ws),
        };
        // Files whose counts changed, and uses of files not probed yet.
        let mut changed: BTreeSet<(String, bool)> = BTreeSet::new();
        let mut first_uses: Vec<(CueId, Use)> = Vec::new();
        for id in &delta.gone {
            if let Some(old) = self.uses.remove(id) {
                self.drop_use(old, &mut changed);
            }
        }
        // Each cue once: a cue can be both touched and new.
        let seen: BTreeSet<CueId> = touched.iter().chain(&delta.fresh).copied().collect();
        // Trims and markers change without the file: the plan checks look at every cue read.
        self.plan_changes.cues.extend(seen.iter().copied());
        self.plan_changes.cues.extend(delta.gone.iter().copied());
        for id in &seen {
            if !self.index.contains(*id) {
                continue;
            }
            self.cues_read += 1;
            let Some(cue) = self.index.locate(ws, *id) else {
                // The footprint and the index disagree with the workspace: start over.
                return self.sync(ws);
            };
            let new = media_use(cue);
            if new
                == self
                    .uses
                    .get(id)
                    .map(|u| (u.key.as_str(), u.preload, u.picture))
            {
                continue;
            }
            if let Some(old) = self.uses.remove(id) {
                self.drop_use(old, &mut changed);
            }
            if let Some((key, preload, picture)) = new {
                let new = Use {
                    key: key.to_owned(),
                    preload,
                    picture,
                };
                match self.entries.of_mut(picture).get_mut(key) {
                    Some(e) => {
                        e.users += 1;
                        e.preloaders += usize::from(preload);
                        changed.insert((key.to_owned(), picture));
                        self.uses.insert(*id, new);
                    }
                    None => first_uses.push((*id, new)),
                }
            }
        }
        // Files nobody uses now are forgotten; the preload they held goes back.
        for (key, picture) in &changed {
            let entries = self.entries.of_mut(*picture);
            if entries.get(key.as_str()).is_some_and(|e| e.users == 0)
                && let Some(e) = entries.remove(key.as_str())
            {
                give_back(&mut self.reserved, &self.pool.preloads, e.reserved);
                self.unwatch(key.clone());
                self.plan_changes.keys.insert(key.clone());
            }
        }
        // New files in workspace order (the order a full sync asks in).
        first_uses.sort_by_cached_key(|(id, _)| self.index.path(*id));
        for (id, new) in first_uses {
            let picture = new.picture;
            if !self.entries.of(picture).contains_key(new.key.as_str()) {
                self.request_as(new.key.clone(), picture);
            }
            if let Some(e) = self.entries.of_mut(picture).get_mut(new.key.as_str()) {
                e.users += 1;
                e.preloaders += usize::from(new.preload);
            }
            changed.insert((new.key.clone(), picture));
            self.uses.insert(id, new);
        }
        // Preloads follow the counts, in the order a full sync settles them.
        for (key, picture) in changed {
            if !picture {
                self.settle_preload(&key);
            }
        }
    }

    /// One cue stopped using its file.
    fn drop_use(&mut self, old: Use, changed: &mut BTreeSet<(String, bool)>) {
        let entries = self.entries.of_mut(old.picture);
        if let Some(e) = entries.get_mut(old.key.as_str()) {
            e.users = e.users.saturating_sub(1);
            e.preloaders = e.preloaders.saturating_sub(usize::from(old.preload));
        }
        changed.insert((old.key, old.picture));
    }

    /// One kind of cue has let go of `key`: its file is watched no more, unless the other kind
    /// uses it.
    fn unwatch(&mut self, key: String) {
        if self.entries.watch(&key).is_none() {
            self.key_changes.push_back(KeyChange::Unwatch { key });
        }
    }

    /// Starts the preload of a probed file some cue now asks for, or releases the one of a file
    /// no cue (and not its probe) wants any more, so it does not hold budget or memory for
    /// nothing. Acts on a change of mind only: a file that stays wanted (or unwanted) keeps
    /// whatever its last attempt came to (preloaded, over budget, failed).
    fn settle_preload(&mut self, key: &str) {
        let Some(e) = self.entries.audio.get_mut(key) else {
            return;
        };
        let advised = matches!(&e.probe, Probe::Ready(r) if r.probed.preload_advised());
        let want = e.preloaders > 0 || advised;
        if want == e.wants_preload {
            return;
        }
        e.wants_preload = want;
        // Until it is probed there is nothing to preload: the answer decides.
        if !matches!(e.probe, Probe::Ready(_)) {
            return;
        }
        if want {
            self.start_preload(key);
        } else {
            self.release_preload(key);
        }
    }

    /// Reserves the preload memory for a probed file and sends the job; a file that does not fit
    /// what is left of the budget streams instead.
    fn start_preload(&mut self, key: &str) {
        let Some(e) = self.entries.audio.get_mut(key) else {
            return;
        };
        let Probe::Ready(ready) = &e.probe else {
            return;
        };
        let (path, bytes) = (ready.path.clone(), preload_bytes(&ready.probed));
        give_back(&mut self.reserved, &self.pool.preloads, e.reserved);
        e.reserved = 0;
        e.preloaded = None;
        e.preload_failed = false;
        e.over_budget = false;
        // The budget is the engine's: every doc's preloads together (AUD-05, M4.15e1).
        if self
            .pool
            .preloads
            .load(Ordering::SeqCst)
            .saturating_add(bytes)
            > self.budget
        {
            e.over_budget = true;
            e.preload_ticket = 0;
            return;
        }
        self.next_ticket += 1;
        e.preload_ticket = self.next_ticket;
        take_budget(&mut self.reserved, &self.pool.preloads, bytes);
        e.reserved = bytes;
        let job = Job::Preload {
            doc: self.pool.doc,
            key: key.to_owned(),
            ticket: e.preload_ticket,
            path,
            max_bytes: bytes,
        };
        if self.pool.low.send(job).is_err() {
            give_back(&mut self.reserved, &self.pool.preloads, bytes);
            e.reserved = 0;
            e.preload_ticket = 0;
        }
    }

    /// Gives back what a preload holds: the budget, the decoded samples (voices playing from
    /// them keep their own reference) and any answer still to come.
    fn release_preload(&mut self, key: &str) {
        let Some(e) = self.entries.audio.get_mut(key) else {
            return;
        };
        give_back(&mut self.reserved, &self.pool.preloads, e.reserved);
        e.reserved = 0;
        e.preloaded = None;
        e.over_budget = false;
        e.preload_failed = false;
        e.preload_ticket = 0;
    }

    /// Puts the probes of `keys` (files cues near a playhead play) ahead of the others.
    pub fn prioritize<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        for key in keys {
            for picture in self.entries.kinds(key) {
                self.prioritize_as(key, picture);
            }
        }
    }

    fn prioritize_as(&mut self, key: &str, picture: bool) {
        let Some(e) = self.entries.of_mut(picture).get_mut(key) else {
            return;
        };
        if !e.asking || e.urgent {
            return;
        }
        e.urgent = true;
        // A worker has this job already (or answered it): a second copy would only be
        // dropped, or probe the file twice.
        if lock(&self.pool.gate)
            .claim(self.pool.doc, JobKind::probe(picture), key)
            .is_some_and(|t| t >= e.ticket)
        {
            return;
        }
        if let Some(path) = media_path(&MediaRef::new(key), self.show_dir.as_deref()) {
            // The same ticket: whichever copy answers first counts, the other is ignored.
            let _ = self.pool.high.send(Job::Probe {
                doc: self.pool.doc,
                key: key.to_owned(),
                ticket: e.ticket,
                path,
                picture,
            });
        }
    }

    /// Where `key`'s file is, whether it is there or not.
    pub fn path(&self, key: &str) -> Option<PathBuf> {
        media_path(&MediaRef::new(key), self.show_dir.as_deref())
    }

    /// Whether the volume `path` is on is held back as stalled (the stalled-volume gate): work
    /// that can wait, such as opening a picture ahead, leaves it alone.
    pub fn volume_stalled(&self, path: &Path) -> bool {
        lock(&self.pool.gate).path_stalled(path)
    }

    /// Probes `key` again (a stream of it failed: the file may have gone or changed). The last
    /// answer stands until the new one comes, so cues on it keep their primes meanwhile. Sends
    /// nothing while a probe of it runs, or once too many of them got stuck
    /// ([`MAX_STUCK_JOBS_PER_FILE`]).
    pub fn reprobe(&mut self, key: &str) {
        // A file no cue uses any more (a relink took its last user) has no entry: asking would
        // make a user-less one that lives until the next full sync.
        for picture in self.entries.kinds(key) {
            let entry = self.entries.of(picture).get(key);
            if entry.is_some_and(|e| {
                !(e.asking && !e.timed_out) && e.stuck_jobs < MAX_STUCK_JOBS_PER_FILE
            }) {
                self.request_as(key.to_owned(), picture);
            }
        }
    }

    #[cfg(test)]
    fn request(&mut self, key: String) {
        self.request_as(key, false);
    }

    /// [`Self::request`] of a file probed as a picture (`picture`) or as audio.
    fn request_as(&mut self, key: String, picture: bool) {
        let path = self.path(&key);
        self.request_at(key, path, picture);
    }

    /// [`Self::request`] of `key`, already resolved to `path`; its entry. `picture`: as a Video
    /// cue's file.
    fn request_at(&mut self, key: String, path: Option<PathBuf>, picture: bool) -> &mut Entry {
        self.next_ticket += 1;
        let ticket = self.next_ticket;
        let asked = match &path {
            Some(path) => self
                .pool
                .low
                .send(Job::Probe {
                    doc: self.pool.doc,
                    key: key.clone(),
                    ticket,
                    path: path.clone(),
                    picture,
                })
                .is_ok(),
            // A relative reference in a workspace with no show folder has no file to be: its
            // cue is broken now, not when a GO finds the stream cannot start.
            None => {
                self.unresolved
                    .push((MediaRef::new(key.clone()), MediaStatus::Missing));
                false
            }
        };
        // A new entry, or one that fails at once: what `media` gives may change (when every
        // cue is to be checked again anyway, the checks do not read the keys).
        if !self.plan_changes.all && (!asked || !self.entries.of(picture).contains_key(&key)) {
            self.plan_changes.keys.insert(key.clone());
        }
        let watched = self.entries.watch(&key);
        // The other kind's answer is not this one's: the cue engine is told so now, before its
        // cues are judged by it.
        if let Some(other) = self.entries.of(!picture).get(&key)
            && asked
            && !self.entries.of(picture).contains_key(&key)
        {
            let both = by_kind(picture, MediaStatus::Unknown, other.status.clone());
            self.unresolved.push((MediaRef::new(key.clone()), both));
        }
        match self.entries.of_mut(picture).entry(key) {
            hash_map::Entry::Occupied(e) => {
                let e = e.into_mut();
                e.ticket = ticket;
                e.asking = asked;
                e.urgent = false;
                e.timed_out = false;
                if !asked {
                    e.probe = Probe::Failed;
                    e.status = MediaStatus::Missing;
                }
                e
            }
            hash_map::Entry::Vacant(e) => {
                // Watched from its first use; a reference with no place on disk cannot be.
                if let Some(path) = path.filter(|_| watched.is_none()) {
                    self.key_changes.push_back(KeyChange::Watch {
                        key: e.key().clone(),
                        hashes: KeyHashes::of(e.key(), &path),
                        path,
                        id: ticket,
                    });
                }
                e.insert(Entry::new(asked, ticket, watched.unwrap_or(ticket)))
            }
        }
    }

    /// The pool's watchdog gave up on `key`'s probe `ticket`, if it is still the one asked and
    /// not answered: a later [`Self::reprobe`] may ask afresh. A file never answered is reported
    /// unplayable. One with a last answer keeps it: a probe past the timeout says nothing about
    /// the file (a long MP3 on a slow disk gets there too), its preload may be in memory, and a
    /// start on a volume that really hangs fails by itself (`STREAM_START_LIMIT`).
    pub fn give_up(&mut self, key: &str, ticket: u64, out: &mut Vec<(MediaRef, MediaStatus)>) {
        let asked = |e: &&mut Entry| e.ticket == ticket && e.asking && !e.timed_out;
        let audio = self.entries.audio.get_mut(key).filter(asked);
        let picture = audio.is_none();
        let Some(e) = audio.or_else(|| self.entries.pictures.get_mut(key).filter(asked)) else {
            return;
        };
        e.timed_out = true;
        e.stuck_jobs += 1;
        // Changed, and never read since: what is open is of the old file and what opens now is
        // of the new one, so both are opened again together.
        if e.changed
            && let Probe::Picture(was) = &e.probe
        {
            e.probe = Probe::Picture(Arc::new(was.afresh()));
        }
        if matches!(e.probe, Probe::Pending) {
            e.probe = Probe::Failed;
            self.plan_changes.keys.insert(key.to_owned());
            let status = MediaStatus::Unsupported {
                reason: "the file could not be read in time (the disk does not answer)".to_owned(),
            };
            out.push(self.told(key, picture, status));
        }
    }

    /// What the cue engine is told now that `key` is `status` to one kind of cue (`picture`:
    /// Video cues): with what it is to the other kind, if cues of both use it.
    fn told(&mut self, key: &str, picture: bool, status: MediaStatus) -> (MediaRef, MediaStatus) {
        if let Some(e) = self.entries.of_mut(picture).get_mut(key) {
            e.status = status.clone();
        }
        // Said before this and not told yet: out of date.
        self.unresolved.retain(|(m, _)| m.as_str() != key);
        let status = match self.entries.of(!picture).get(key) {
            Some(other) => by_kind(picture, status, other.status.clone()),
            None => status,
        };
        (MediaRef::new(key), status)
    }

    /// Takes a worker's answer. Returns the status to report to the cue engine, or `None` for a
    /// stale answer or a preload. A probed file is preloaded if a cue asks (the catalog counts
    /// them, see [`Self::sync_cues`]) or its probe advises it.
    pub fn answer(&mut self, answer: ProbeAnswer) -> Option<(MediaRef, MediaStatus)> {
        match answer {
            ProbeAnswer::Probed {
                key,
                ticket,
                result,
                file,
            } => {
                let entry = self
                    .entries
                    .audio
                    .get_mut(&key)
                    .filter(|e| e.ticket == ticket && e.asking)?;
                let failed = result.as_ref().err();
                tell_watch(&mut self.key_changes, &key, entry.watch, failed, file);
                entry.asking = false;
                entry.changed = false;
                entry.stuck_jobs = 0;
                let (probe, status) = match result {
                    Ok((path, probed)) => (
                        Probe::Ready(Arc::new(Ready { path, probed })),
                        MediaStatus::Available,
                    ),
                    Err(e) => (Probe::Failed, status_of(&e)),
                };
                let ready = matches!(probe, Probe::Ready(_));
                entry.probe = probe;
                self.plan_changes.keys.insert(key.clone());
                entry.preloaded = None;
                give_back(&mut self.reserved, &self.pool.preloads, entry.reserved);
                entry.reserved = 0;
                entry.over_budget = false;
                entry.preload_failed = false;
                entry.preload_ticket = 0;
                entry.wants_preload = false;
                if ready {
                    // The cues' wishes (and the probe's advice) are known: preload if wanted.
                    self.settle_preload(&key);
                }
                Some(self.told(&key, false, status))
            }
            ProbeAnswer::Pictured {
                key,
                ticket,
                result,
                file,
                sound,
            } => {
                let entry = self
                    .entries
                    .pictures
                    .get_mut(&key)
                    .filter(|e| e.ticket == ticket && e.asking)?;
                entry.asking = false;
                entry.changed = false;
                entry.stuck_jobs = 0;
                // A movie whose sound cannot be played does not play its picture silently: it
                // is unsupported as a whole, with the track's reason.
                let result = result.and_then(|(path, report)| {
                    let seconds = match &report {
                        ProbeReport::Video { duration, .. } => *duration,
                        _ => 0.0,
                    };
                    let sound =
                        sound_tracks(&path, seconds, sound).map_err(MediaError::Unsupported)?;
                    Ok(PictureReady {
                        path,
                        report,
                        sound,
                        file,
                    })
                });
                let failed = result.as_ref().err();
                tell_watch(&mut self.key_changes, &key, entry.watch, failed, file);
                let (probe, status) = match result {
                    Ok(ready) => {
                        // The same file found again keeps its record, so everything open from
                        // it, picture and sound, stays good.
                        let ready = match &entry.probe {
                            Probe::Picture(was) if was.found_again(&ready) => Arc::clone(was),
                            _ => Arc::new(ready),
                        };
                        (Probe::Picture(ready), MediaStatus::Available)
                    }
                    Err(e) => (Probe::Failed, status_of(&e)),
                };
                entry.probe = probe;
                self.plan_changes.keys.insert(key.clone());
                Some(self.told(&key, true, status))
            }
            ProbeAnswer::Preloaded {
                key,
                ticket,
                result,
            } => {
                // Only the job in flight counts: a released preload's answer is stale.
                let entry = self
                    .entries
                    .audio
                    .get_mut(&key)
                    .filter(|e| e.preload_ticket == ticket && ticket != 0)?;
                match result {
                    Ok(p) => entry.preloaded = Some(p),
                    Err(_) => {
                        // It streams instead; the budget it held goes back.
                        give_back(&mut self.reserved, &self.pool.preloads, entry.reserved);
                        entry.reserved = 0;
                        entry.preload_failed = true;
                    }
                }
                None
            }
        }
    }

    /// The watch found `key`'s file gone (its watch `id`): as a probe that found no file, at
    /// once. The probe fails, the preload goes (its budget back), and an answer still to come
    /// is ignored (the ticket moves on). Returns the status for the cue engine, or `None` for
    /// an event of an earlier watch of the key or a file no cue uses any more.
    pub fn mark_missing(&mut self, key: &str, id: u64) -> Option<(MediaRef, MediaStatus)> {
        if self.entries.watch(key) != Some(id) {
            return None;
        }
        for picture in [false, true] {
            let Some(entry) = self.entries.of_mut(picture).get_mut(key) else {
                continue;
            };
            self.next_ticket += 1;
            entry.ticket = self.next_ticket;
            entry.asking = false;
            entry.changed = false;
            entry.urgent = false;
            entry.timed_out = false;
            entry.stuck_jobs = 0;
            entry.probe = Probe::Failed;
            entry.status = MediaStatus::Missing;
            give_back(&mut self.reserved, &self.pool.preloads, entry.reserved);
            entry.reserved = 0;
            entry.preloaded = None;
            entry.over_budget = false;
            entry.preload_failed = false;
            entry.preload_ticket = 0;
            entry.wants_preload = false;
        }
        self.unresolved.retain(|(m, _)| m.as_str() != key);
        self.plan_changes.keys.insert(key.to_owned());
        Some((MediaRef::new(key), MediaStatus::Missing))
    }

    /// The watch found `key`'s file back, changed or unreadable (its watch `id`): probes it
    /// afresh, even if a probe is under way (it may have read what was there before). The last
    /// answer stands until then, for a movie only touched (`now`: what is there) as if nothing
    /// had changed ([`Self::picture_changing`]). `false` for an event of an earlier watch.
    pub fn recheck(&mut self, key: &str, id: u64, now: Option<&Fingerprint>) -> bool {
        if self.entries.watch(key) != Some(id) {
            return false;
        }
        let touched = (self.picture(key)).is_some_and(|was| was.only_touched(now));
        for picture in self.entries.kinds(key) {
            self.request_as(key.to_owned(), picture);
            if let Some(e) = self.entries.of_mut(picture).get_mut(key) {
                e.changed = !(picture && touched);
            }
        }
        true
    }

    /// Video file `key` was found replaced before the watch said so: as [`Self::recheck`].
    pub fn replaced(&mut self, key: &str) {
        if let Some(id) = self.entries.watch(key) {
            self.recheck(key, id, None);
        }
    }

    /// What the cue engine is to be told of files with no probe answer since this was last
    /// called: references found to have no place on disk, files another kind of cue now uses.
    pub fn take_unresolved(&mut self) -> Vec<(MediaRef, MediaStatus)> {
        std::mem::take(&mut self.unresolved)
    }

    /// Watch changes not handed to the media watch yet (a cost measure).
    pub fn key_changes_pending(&self) -> usize {
        self.key_changes.len()
    }

    /// Files to start or stop watching since this was last called, in order.
    pub fn take_key_changes(&mut self) -> VecDeque<KeyChange> {
        std::mem::take(&mut self.key_changes)
    }

    /// The probe of `key` as an Audio cue's file.
    pub fn get(&self, key: &str) -> Option<&Probe> {
        self.entries.audio.get(key).map(|e| &e.probe)
    }

    /// The probe of `key` as a Video cue's file.
    pub fn picture_state(&self, key: &str) -> Option<&Probe> {
        self.entries.pictures.get(key).map(|e| &e.probe)
    }

    /// Whether a probe of Video file `key` has been asked for and not answered yet (a re-probe
    /// keeps the last answer meanwhile).
    pub fn probing(&self, key: &str) -> bool {
        self.entries.pictures.get(key).is_some_and(|e| e.asking)
    }

    /// Whether the watch found another file at Video file `key` than the one its last answer is
    /// about, and the probe of it is still to answer. A probe given up on leaves the last answer
    /// standing ([`Self::give_up`]).
    pub fn picture_changing(&self, key: &str) -> bool {
        self.entries
            .pictures
            .get(key)
            .is_some_and(|e| e.changed && e.asking && !e.timed_out)
    }

    /// Whether what Video file `key` is will be known soon: it was not read yet, as when a cue was
    /// given it just now, or [`Self::picture_changing`]. A probe given up on is an answer.
    pub fn picture_awaited(&self, key: &str) -> bool {
        matches!(self.picture_state(key), Some(Probe::Pending)) || self.picture_changing(key)
    }

    /// The probe of a Video cue's file `key`, if it plays.
    pub fn picture(&self, key: &str) -> Option<&Arc<PictureReady>> {
        match self.picture_state(key)? {
            Probe::Picture(p) => Some(p),
            Probe::Pending | Probe::Failed | Probe::Ready(_) => None,
        }
    }

    /// What a Video cue's voice reads of the movie `key`: its sound track `track` (from 0; a
    /// number the file does not have is its first track), fitted to the movie's length. `None`
    /// for a file that is not a probed movie or has no sound.
    pub fn sound(&self, key: &str, track: u32) -> Option<(Arc<Ready>, Media)> {
        self.picture(key)?.sound_media(track, KeptFile::default())
    }

    /// Whether the movie `key` is probed and has sound.
    pub fn has_sound(&self, key: &str) -> bool {
        self.picture(key).is_some_and(|p| !p.sound.is_empty())
    }

    /// The probe of `key`, if it is playable (what a plan is built from; no path is cloned).
    pub fn ready(&self, key: &str) -> Option<&Arc<Ready>> {
        match self.get(key)? {
            Probe::Ready(ready) => Some(ready),
            Probe::Pending | Probe::Failed | Probe::Picture(_) => None,
        }
    }

    /// Where every cue is, in step with the workspace after `sync` or `sync_cues`.
    pub fn index(&self) -> &CueIndex {
        &self.index
    }

    /// What may have changed the slice-plan checks since this was last called.
    pub fn take_plan_changes(&mut self) -> PlanChanges {
        std::mem::take(&mut self.plan_changes)
    }

    /// What a stream of `key` reads: its preloaded samples if it has them, else the file.
    pub fn media(&self, key: &str) -> Option<(Arc<Ready>, Media)> {
        let entry = self.entries.audio.get(key)?;
        let Probe::Ready(ready) = &entry.probe else {
            return None;
        };
        let media = match &entry.preloaded {
            Some(p) => Media::Preloaded(Arc::clone(p)),
            None => Media::Path(ready.path.clone()),
        };
        Some((Arc::clone(ready), media))
    }

    /// Whether `key` is held in memory (a preload finished and not released).
    pub fn is_preloaded(&self, key: &str) -> bool {
        self.entries
            .audio
            .get(key)
            .is_some_and(|e| e.preloaded.is_some())
    }

    /// Preload jobs started and not answered yet.
    pub fn preloads_pending(&self) -> usize {
        self.entries
            .audio
            .values()
            .filter(|e| e.preload_ticket != 0 && e.preloaded.is_none() && !e.preload_failed)
            .count()
    }

    /// Jobs asked of the pool so far (probes and preloads): tests count the probes a failure
    /// asked for by the difference.
    #[cfg(any(test, feature = "test-support"))]
    pub fn tickets_issued(&self) -> u64 {
        self.next_ticket
    }

    /// Probes still running (re-probes included).
    pub fn pending(&self) -> usize {
        self.entries
            .all()
            .filter(|e| e.asking && !e.timed_out)
            .count()
    }

    /// How many cues the catalog has read from the workspace so far: a pin on the cost of
    /// answers and edits (an open reads every cue once; nothing else may read them all).
    pub fn cues_read(&self) -> u64 {
        self.cues_read
    }

    /// The doc is closed (or starts again): its preloads' part of the engine's budget is free
    /// from now on. Not left to the drop, which another thread does when it gets to it: a show
    /// opened meanwhile would find the budget taken and stream for good. Whatever comes after
    /// finds nothing left to give back.
    ///
    /// Until that drop the samples are still in memory beside those another show may load by now: up
    /// to twice the budget, for as long as the document worker takes to come to it. Shows opened and
    /// closed one after the other do not pile up, as the same worker reads the one and drops the
    /// other; only while that worker waits for a dead volume can a second closed show's samples be
    /// there too. That is the lesser harm: a show refused the budget here would stream for good. A preload
    /// still under way stays within what was set aside for it, and its answer finds no show.
    pub fn leave_budget(&mut self) {
        let all = self.reserved;
        give_back(&mut self.reserved, &self.pool.preloads, all);
    }

    /// Bytes of the workspace preload budget in use.
    pub fn preload_reserved(&self) -> u64 {
        self.reserved
    }

    /// Files that asked for a preload and did not fit the budget: they stream.
    pub fn over_budget(&self) -> impl Iterator<Item = &str> {
        self.entries
            .audio
            .iter()
            .filter(|(_, e)| e.over_budget)
            .map(|(k, _)| k.as_str())
    }

    /// Files whose preload failed: they stream.
    pub fn preload_failed(&self) -> impl Iterator<Item = &str> {
        self.entries
            .audio
            .iter()
            .filter(|(_, e)| e.preload_failed)
            .map(|(k, _)| k.as_str())
    }

    /// Damaged-but-playable files, with how many audible problems the probe found (see
    /// `MediaWarning::is_audible`; a file that plays as it is is not listed).
    pub fn damaged(&self) -> impl Iterator<Item = (&str, usize)> {
        self.entries
            .audio
            .iter()
            .filter_map(|(k, e)| match &e.probe {
                Probe::Ready(r) => {
                    let n = r.probed.warnings.iter().filter(|w| w.is_audible()).count();
                    (n > 0).then_some((k.as_str(), n))
                }
                _ => None,
            })
    }
}

impl Drop for MediaCatalog {
    /// For a catalog that goes without [`MediaCatalog::leave_budget`].
    fn drop(&mut self) {
        self.leave_budget();
    }
}

/// Takes `bytes` of the engine's preload budget for one doc.
pub(super) fn take_budget(reserved: &mut u64, used: &AtomicU64, bytes: u64) {
    *reserved = reserved.saturating_add(bytes);
    used.fetch_add(bytes, Ordering::SeqCst);
}

/// Gives back up to `bytes` of what one doc took.
pub(super) fn give_back(reserved: &mut u64, used: &AtomicU64, bytes: u64) {
    let bytes = bytes.min(*reserved);
    *reserved -= bytes;
    // `used` is the sum of every doc's `reserved`, so it holds at least `bytes`.
    used.fetch_sub(bytes, Ordering::SeqCst);
}

/// The file a cue plays, whether it asks for it to be preloaded, and whether it is a picture
/// (a Video cue's file, which the stage host plays and is never preloaded here).
pub(super) fn media_use(cue: &Cue) -> Option<(&str, bool, bool)> {
    match &cue.kind {
        CueKind::Audio {
            media: Some(m),
            preload,
            ..
        } => Some((m.as_str(), *preload, false)),
        CueKind::Video { media: Some(m), .. } => Some((m.as_str(), false, true)),
        _ => None,
    }
}

/// Memory a preload of the file takes: every frame at its own rate, f32.
pub(super) fn preload_bytes(p: &Probed) -> u64 {
    p.info
        .frames
        .saturating_mul(u64::from(p.info.channels))
        .saturating_mul(4)
}

/// What a file both kinds of cue use is: `status` to one (`picture`: Video cues), `other` to the
/// other kind.
fn by_kind(picture: bool, status: MediaStatus, other: MediaStatus) -> MediaStatus {
    if status == other {
        return status;
    }
    let (audio, video) = if picture {
        (other, status)
    } else {
        (status, other)
    };
    MediaStatus::ByKind {
        audio: Box::new(audio),
        video: Box::new(video),
    }
}

/// How the cue engine sees a failed probe.
pub fn status_of(e: &MediaError) -> MediaStatus {
    match e {
        MediaError::NotFound(_) => MediaStatus::Missing,
        other => MediaStatus::Unsupported {
            reason: other.to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
