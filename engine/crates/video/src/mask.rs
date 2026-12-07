// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage masks (QLab 5 manual pp. 227-228): a still image per stage whose grey level is how much
//! of the stage shows. The file is read and turned grey on a thread of its stage's own, never
//! the main thread, so a slow, hung or hostile file never holds a frame; the thread looks at each
//! file about once a second and reads it again when it changed (change log 5.0.9), so an edit
//! saved in another program shows without anything pressed. A file that cannot be used leaves
//! the stage unmasked, or with the mask last read while its file is gone, and is reported.
//! Each stage has a reader of its own, so a file on a stalled volume holds only its stage.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use openlab_core::StageId;

/// Largest side of a mask as drawn, in pixels: a mask is scaled to its stage's shape and at most
/// this a side (16 MiB of grey), sampled smoothly over the stage.
pub const MAX_MASK_SIDE: u32 = 4096;
/// Largest mask file read, in bytes.
pub const MAX_MASK_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// How often a mask file is looked at for a change.
pub const MASK_CHECK_EVERY: Duration = Duration::from_secs(1);
/// How long one look at a mask file (opening it, reading it) may take before the stage is
/// reported as waiting on it (a stalled network volume, a hung disk).
pub const MASK_READ_DEADLINE: Duration = Duration::from_secs(5);
/// Most mask reader threads alive at once, those still stuck in a read for a stage since
/// unmasked included: past it a stage's mask is not read, and says so.
pub const MAX_MASK_READERS: usize = 2 * openlab_core::MAX_STAGES;

/// A mask ready to draw: grey levels, one byte a pixel, rows of `width`.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    /// Changes whenever the pixels do, so the GPU knows to upload them again.
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

/// Why a stage's mask file is not in use: the reason, and whether it is because the file is
/// not there (Find Missing Files can point the stage at another).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskProblem {
    pub why: String,
    pub missing: bool,
}

impl MaskProblem {
    fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            missing: false,
        }
    }
}

/// Reads the image at a path into grey pixels of the size asked (the image scaled to it), or
/// says why it cannot. Runs on the stage's reader thread.
pub type Decoder = fn(&str, (u32, u32)) -> Result<Vec<u8>, String>;

/// The size a mask of a stage of `stage` pixels is drawn at: the stage's shape, at most
/// [`MAX_MASK_SIDE`] a side, at least 1.
pub fn mask_size((w, h): (u32, u32)) -> (u32, u32) {
    let (fw, fh) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let scale = (f64::from(MAX_MASK_SIDE) / fw.max(fh)).min(1.0);
    (
        ((fw * scale).round() as u32).max(1),
        ((fh * scale).round() as u32).max(1),
    )
}

/// What a reader thread reports.
#[derive(Debug)]
struct Read {
    path: String,
    size: (u32, u32),
    result: Result<Vec<u8>, MaskProblem>,
}

/// What a stage's reader thread and the host share.
#[derive(Default)]
struct Shared {
    /// The file and drawn size the host last set; `None`: the stage is unmasked (the thread
    /// ends once its read in hand, if any, returns).
    wanted: Option<(String, (u32, u32))>,
    /// Finished reads, oldest first.
    done: Vec<Read>,
    /// When the look going on began; `None`: none is.
    reading_since: Option<Instant>,
    /// The host has changed `wanted`: look now.
    poke: bool,
    /// The thread has seen `wanted` empty and returned (set under the lock as it does, so a
    /// host that finds it unset can still hand it a file).
    ended: bool,
}

type Link = Arc<(Mutex<Shared>, Condvar)>;

fn lock(link: &Link) -> std::sync::MutexGuard<'_, Shared> {
    link.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every stage's mask: each stage with one has a reader thread of its own, so a file that never
/// answers holds only its own stage's mask, and is reported (`MASK_READ_DEADLINE`).
pub struct Masks {
    decode: Option<Decoder>,
    slots: HashMap<StageId, Slot>,
    /// Reader threads of stages no longer masked, still in a read: kept to be used again if the
    /// stage is masked again, and counted against [`MAX_MASK_READERS`].
    idle: HashMap<StageId, Link>,
    generations: u64,
    deadline: Duration,
}

struct Slot {
    path: String,
    size: (u32, u32),
    image: Option<Mask>,
    /// Why the file is not in use now; `None`: it is, or no word yet.
    problem: Option<MaskProblem>,
    /// What the engine was last told.
    told: Option<Option<MaskProblem>>,
    /// A look at its file has gone on past the deadline (told instead of `problem`).
    stalled: bool,
    /// Its reader thread; `None`: none could be started (`problem` says so).
    link: Option<Link>,
}

impl Masks {
    /// Masks read with `decode`; `None` (no platform decoder) reports every mask as not drawn.
    pub fn new(decode: Option<Decoder>) -> Self {
        Self {
            decode,
            slots: HashMap::new(),
            idle: HashMap::new(),
            generations: 0,
            deadline: MASK_READ_DEADLINE,
        }
    }

    /// Test support: how long a look may take before it is reported.
    #[cfg(test)]
    fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// The masks the stages now name (`stage`, absolute path, stage size); a stage left out has
    /// none. A changed path or size is read afresh; the last image is kept meanwhile only for
    /// the same path.
    pub fn set(&mut self, wanted: impl IntoIterator<Item = (StageId, String, (u32, u32))>) {
        let mut want = HashMap::new();
        for (stage, path, size) in wanted {
            want.insert(stage, (path, mask_size(size)));
        }
        let gone: Vec<StageId> = (self.slots.keys())
            .filter(|id| !want.contains_key(id))
            .copied()
            .collect();
        for stage in gone {
            if let Some(link) = self.slots.remove(&stage).and_then(|s| s.link) {
                lock(&link).wanted = None;
                link.1.notify_one();
                self.idle.insert(stage, link);
            }
        }
        // Readers that finished their last read have ended.
        self.idle.retain(|_, link| !lock(link).ended);
        for (stage, (path, size)) in want {
            let slot = match self.slots.get_mut(&stage) {
                Some(slot) => slot,
                None => {
                    let link = self.reader(stage, (path.clone(), size));
                    let problem = link.is_none().then(|| {
                        MaskProblem::new(if self.decode.is_none() {
                            "masks are not drawn by this build"
                        } else {
                            "too many mask files are being read at once"
                        })
                    });
                    self.slots.entry(stage).or_insert(Slot {
                        path: path.clone(),
                        size,
                        image: None,
                        problem,
                        told: None,
                        stalled: false,
                        link,
                    })
                }
            };
            if slot.path != path {
                slot.image = None;
            }
            slot.path.clone_from(&path);
            slot.size = size;
            if let Some(link) = &slot.link {
                let mut shared = lock(link);
                if shared.wanted.as_ref() != Some(&(path.clone(), size)) {
                    shared.wanted = Some((path, size));
                    shared.poke = true;
                    link.1.notify_one();
                }
            }
        }
    }

    /// The reader thread for `stage`: its old one if it is still alive, else a new one; `None`
    /// when there is no decoder, too many readers are alive or the thread cannot start.
    fn reader(&mut self, stage: StageId, wanted: (String, (u32, u32))) -> Option<Link> {
        let decode = self.decode?;
        if let Some(link) = self.idle.remove(&stage) {
            // Handed the file under the lock it checks `wanted` under, so it either takes it or
            // has already ended (then a new reader starts).
            let mut shared = lock(&link);
            if !shared.ended {
                shared.wanted = Some(wanted);
                shared.poke = true;
                link.1.notify_one();
                drop(shared);
                return Some(link);
            }
        }
        if self.slots.len() + self.idle.len() >= MAX_MASK_READERS {
            return None;
        }
        let shared = Shared {
            wanted: Some(wanted),
            poke: true,
            ..Shared::default()
        };
        let link: Link = Arc::new((Mutex::new(shared), Condvar::new()));
        let theirs = Arc::clone(&link);
        std::thread::Builder::new()
            .name("openlab-stage-mask".into())
            .spawn(move || run(&theirs, decode))
            .ok()?;
        Some(link)
    }

    /// Takes the readers' finished reads: `true` when a mask drawn changed. Each stage whose
    /// mask's state changed since the engine was last told is added to `told` with its problem.
    pub fn take(&mut self, told: &mut Vec<(StageId, Option<MaskProblem>)>) -> bool {
        let mut changed = false;
        let now = Instant::now();
        for (stage, slot) in &mut self.slots {
            if let Some(link) = &slot.link {
                let (done, since) = {
                    let mut shared = lock(link);
                    (std::mem::take(&mut shared.done), shared.reading_since)
                };
                for read in done {
                    if slot.path != read.path || slot.size != read.size {
                        continue;
                    }
                    match read.result {
                        Ok(pixels) => {
                            self.generations += 1;
                            slot.image = Some(Mask {
                                generation: self.generations,
                                width: read.size.0,
                                height: read.size.1,
                                pixels: Arc::new(pixels),
                            });
                            slot.problem = None;
                            changed = true;
                        }
                        Err(why) => slot.problem = Some(why),
                    }
                }
                slot.stalled =
                    since.is_some_and(|t| now.saturating_duration_since(t) >= self.deadline);
            }
            let now = if slot.stalled {
                Some(MaskProblem::new(format!(
                    "the file has not answered for {} s",
                    self.deadline.as_secs()
                )))
            } else {
                slot.problem.clone()
            };
            // A stage just set has no word until its first read.
            if (slot.image.is_some() || now.is_some()) && slot.told.as_ref() != Some(&now) {
                slot.told = Some(now.clone());
                told.push((*stage, now));
            }
        }
        changed
    }

    /// Looks at every file now rather than at the next second (tests; a display change).
    pub fn look_now(&self) {
        for link in self.slots.values().filter_map(|s| s.link.as_ref()) {
            lock(link).poke = true;
            link.1.notify_one();
        }
    }

    /// The mask `stage` draws with now, if any.
    pub fn get(&self, stage: StageId) -> Option<&Mask> {
        self.slots.get(&stage)?.image.as_ref()
    }
}

impl Drop for Masks {
    fn drop(&mut self) {
        for link in (self.slots.values().filter_map(|s| s.link.as_ref())).chain(self.idle.values())
        {
            lock(link).wanted = None;
            link.1.notify_one();
        }
    }
}

/// A file as last seen: its length and modification time.
type Seen = (u64, Option<SystemTime>);

/// One stage's reader: looks at its file about once a second (and when poked), reading it again
/// when it changed, until the stage is unmasked.
fn run(link: &Link, decode: Decoder) {
    let (_, wake) = &**link;
    let mut seen: Option<(String, (u32, u32), Option<Seen>)> = None;
    loop {
        let (path, size) = {
            let mut s = lock(link);
            if !s.poke && s.wanted.is_some() {
                s = wake
                    .wait_timeout(s, MASK_CHECK_EVERY)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            s.poke = false;
            let Some(wanted) = s.wanted.clone() else {
                s.ended = true;
                return;
            };
            s.reading_since = Some(Instant::now());
            wanted
        };
        let result = look(&path, size, &mut seen, decode);
        let mut s = lock(link);
        s.reading_since = None;
        if let Some(result) = result {
            s.done.push(Read { path, size, result });
        }
    }
}

/// Opens `path` for reading without waiting on what is there: a FIFO opens at once (and is then
/// refused as not a file) rather than waiting for a writer for ever.
fn open_nonblocking(path: &str) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(O_NONBLOCK);
    }
    options.open(path)
}

/// `O_NONBLOCK` from the C headers (std has no constant for it, and it differs by platform).
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(unix, not(target_os = "macos")))]
const O_NONBLOCK: i32 = 0o4000;

/// Looks at `path` once: `None` when it is as `seen` last time, else what reading it gave. The
/// file is opened without waiting on what is there (a FIFO or device is refused, not waited
/// on) and its length checked before it is decoded.
fn look(
    path: &str,
    size: (u32, u32),
    seen: &mut Option<(String, (u32, u32), Option<Seen>)>,
    decode: Decoder,
) -> Option<Result<Vec<u8>, MaskProblem>> {
    let now: Result<Seen, MaskProblem> = match open_nonblocking(path) {
        Ok(file) => match file.metadata() {
            Ok(m) if m.is_file() => Ok((m.len(), m.modified().ok())),
            Ok(_) => Err(MaskProblem::new("it is not a file")),
            Err(e) => Err(MaskProblem::new(format!("the file cannot be read: {e}"))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(MaskProblem {
            why: "the file is missing".to_owned(),
            missing: true,
        }),
        Err(e) => Err(MaskProblem::new(format!("the file cannot be opened: {e}"))),
    };
    let key = now.as_ref().ok().copied();
    if seen
        .as_ref()
        .is_some_and(|(p, s, before)| p == path && *s == size && *before == key && key.is_some())
    {
        return None;
    }
    *seen = Some((path.to_owned(), size, key));
    Some(match now {
        Err(why) => Err(why),
        Ok((0, _)) => Err(MaskProblem::new("the file is empty")),
        Ok((len, _)) if len > MAX_MASK_FILE_BYTES => Err(MaskProblem::new(format!(
            "the file is {len} bytes; a mask is at most {MAX_MASK_FILE_BYTES}"
        ))),
        Ok(_) => decode(path, size).map_err(MaskProblem::new),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    type Told = Vec<(StageId, Option<MaskProblem>)>;

    fn grey(path: &str, (w, h): (u32, u32)) -> Result<Vec<u8>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let level: u8 = text.trim().parse().map_err(|_| "not an image".to_owned())?;
        Ok(vec![level; (w * h) as usize])
    }

    /// Held shut while a test wants a read stuck, as on a stalled volume.
    static STUCK: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

    /// `grey`, but a file named `hang.txt` waits until [`STUCK`] opens.
    fn stalls(path: &str, size: (u32, u32)) -> Result<Vec<u8>, String> {
        // By file name, not a "/" suffix: a Windows path ends `\hang.txt`.
        if std::path::Path::new(path).file_name() == Some("hang.txt".as_ref()) {
            let (lock, wake) = &STUCK;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = wake.wait(open).unwrap();
            }
        }
        grey(path, size)
    }

    fn wait(masks: &mut Masks, told: &mut Told, until: impl Fn(&Masks, &Told) -> bool) {
        // A bounded wait for the reader threads' work, never a timing: each look is asked for.
        let end = Instant::now() + Duration::from_secs(20);
        masks.look_now();
        loop {
            masks.take(told);
            if until(masks, told) {
                return;
            }
            assert!(Instant::now() < end, "no read: {told:?}");
            std::thread::yield_now();
        }
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("openlab-mask-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn problem(why: &str) -> Option<MaskProblem> {
        Some(MaskProblem::new(why))
    }

    /// "Mask files that change or fail": read, re-read on change, missing (the last mask kept,
    /// reported as missing), a bad file reported, and back.
    #[test]
    fn a_mask_is_read_reread_when_its_file_changes_and_kept_while_its_file_is_gone() {
        let dir = dir("change");
        let file = dir.join("mask.txt");
        std::fs::write(&file, "200").unwrap();
        let path = file.to_str().unwrap().to_owned();
        let stage = StageId(Uuid::from_u128(1));
        let mut masks = Masks::new(Some(grey));
        masks.set([(stage, path.clone(), (8, 4))]);
        let mut told = Vec::new();
        wait(&mut masks, &mut told, |m, _| m.get(stage).is_some());
        let first = masks.get(stage).unwrap().clone();
        assert_eq!((first.width, first.height), (8, 4));
        assert_eq!(first.pixels[0], 200);
        assert_eq!(told, [(stage, None)]);
        // Changed: a new length is seen at the next look.
        std::fs::write(&file, "10").unwrap();
        wait(&mut masks, &mut told, |m, _| {
            m.get(stage).is_some_and(|x| x.pixels[0] == 10)
        });
        assert!(masks.get(stage).unwrap().generation > first.generation);
        // Gone: reported as missing, the last mask kept.
        std::fs::remove_file(&file).unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        let missing = MaskProblem {
            why: "the file is missing".into(),
            missing: true,
        };
        assert_eq!(told, [(stage, Some(missing))]);
        assert_eq!(masks.get(stage).unwrap().pixels[0], 10);
        // Back but not an image: reported again with its reason, not as missing.
        std::fs::write(&file, "nope").unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, problem("not an image"))]);
        // Empty: refused before it is read.
        std::fs::write(&file, "").unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, problem("the file is empty"))]);
        // Cleared: nothing kept.
        masks.set(std::iter::empty());
        assert!(masks.get(stage).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file past the size limit is refused by its length, before a byte of it is read (a
    /// sparse file: nothing of its size is written).
    #[test]
    fn a_file_over_the_limit_is_refused_by_its_length() {
        let dir = dir("huge");
        let file = dir.join("huge.png");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(MAX_MASK_FILE_BYTES + 1)
            .unwrap();
        let stage = StageId(Uuid::from_u128(2));
        let mut masks = Masks::new(Some(|_, _| panic!("decoded a file over the limit")));
        masks.set([(stage, file.to_str().unwrap().to_owned(), (8, 4))]);
        let mut told = Vec::new();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        let why = format!(
            "the file is {} bytes; a mask is at most {MAX_MASK_FILE_BYTES}",
            MAX_MASK_FILE_BYTES + 1
        );
        assert_eq!(told, [(stage, problem(&why))]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A FIFO named as a mask is refused at once as not a file; opening it never waits for a
    /// writer, so the stage's reader goes on looking.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_waiting_for_a_writer() {
        let dir = dir("fifo");
        let fifo = dir.join("mask.png");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo");
        let stage = StageId(Uuid::from_u128(3));
        let mut masks = Masks::new(Some(grey));
        masks.set([(stage, fifo.to_str().unwrap().to_owned(), (8, 4))]);
        let mut told = Vec::new();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, problem("it is not a file"))]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read that never answers holds only its own stage: another stage's mask is read and
    /// drawn meanwhile, the stuck stage is reported once the deadline passes, and it recovers
    /// when the read returns.
    #[test]
    fn a_stuck_read_holds_only_its_stage_and_is_reported() {
        let dir = dir("stuck");
        let stuck = dir.join("hang.txt");
        let fine = dir.join("fine.txt");
        std::fs::write(&stuck, "50").unwrap();
        std::fs::write(&fine, "90").unwrap();
        let (a, b) = (StageId(Uuid::from_u128(4)), StageId(Uuid::from_u128(5)));
        let mut masks = Masks::new(Some(stalls)).with_deadline(Duration::ZERO);
        masks.set([
            (a, stuck.to_str().unwrap().to_owned(), (8, 4)),
            (b, fine.to_str().unwrap().to_owned(), (8, 4)),
        ]);
        let mut told = Vec::new();
        wait(&mut masks, &mut told, |m, t| {
            m.get(b).is_some() && t.iter().any(|(s, p)| *s == a && p.is_some())
        });
        assert_eq!(masks.get(b).unwrap().pixels[0], 90);
        let stall = told
            .iter()
            .find(|(s, _)| *s == a)
            .unwrap()
            .1
            .clone()
            .unwrap();
        assert!(
            stall.why.starts_with("the file has not answered"),
            "{stall:?}"
        );
        assert!(!stall.missing);
        assert!(masks.get(a).is_none());
        // The volume answers: the stuck stage is drawn and its problem clears.
        {
            let (lock, wake) = &STUCK;
            *lock.lock().unwrap() = true;
            wake.notify_all();
        }
        let mut masks = masks;
        masks.deadline = MASK_READ_DEADLINE;
        told.clear();
        wait(&mut masks, &mut told, |m, t| {
            m.get(a).is_some() && t.contains(&(a, None))
        });
        assert_eq!(masks.get(a).unwrap().pixels[0], 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stage masked again whose old reader ended after the idle readers were last pruned
    /// gets a new reader, not the ended one (which would leave it unmasked with no word), and
    /// the new one reads its file.
    #[test]
    fn a_stage_masked_again_gets_a_live_reader() {
        let dir = dir("again");
        let file = dir.join("mask.txt");
        std::fs::write(&file, "70").unwrap();
        let path = file.to_str().unwrap().to_owned();
        let stage = StageId(Uuid::from_u128(6));
        let mut masks = Masks::new(Some(grey));
        // An idle reader that has ended, as one whose stuck read returned just now.
        let ended: Link = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        lock(&ended).ended = true;
        masks.idle.insert(stage, Arc::clone(&ended));
        let link = masks.reader(stage, (path.clone(), (8, 4))).unwrap();
        assert!(!Arc::ptr_eq(&link, &ended), "a new reader");
        let end = Instant::now() + Duration::from_secs(20);
        while lock(&link).done.is_empty() {
            assert!(Instant::now() < end, "the new reader read nothing");
            std::thread::yield_now();
        }
        assert_eq!(lock(&link).done[0].result.as_ref().unwrap()[0], 70);
        lock(&link).wanted = None;
        link.1.notify_one();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mask_is_drawn_at_most_its_side_in_its_stages_shape() {
        assert_eq!(mask_size((1920, 1080)), (1920, 1080));
        assert_eq!(mask_size((16384, 4096)), (4096, 1024));
        assert_eq!(mask_size((0, 0)), (1, 1));
        let mut masks = Masks::new(None);
        masks.set([(StageId(Uuid::nil()), "/x.png".into(), (10, 10))]);
        let mut told = Vec::new();
        masks.take(&mut told);
        assert_eq!(told.len(), 1, "a build without a decoder says so");
    }
}
