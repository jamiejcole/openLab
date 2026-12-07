// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage masks (QLab 5 manual pp. 227-228): a still image per stage whose grey level is how much
//! of the stage shows. The file is read and turned grey on a thread of its own, never the
//! main thread, so a slow, hung or hostile file never holds a frame; the thread looks at each
//! file about once a second and reads it again when it changed (change log 5.0.9), so an edit
//! saved in another program shows without anything pressed. A file that cannot be used leaves
//! the stage unmasked, or with the mask last read while its file is gone, and is reported.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use openlab_core::StageId;

/// Largest side of a mask as drawn, in pixels: a mask is scaled to its stage's shape and at most
/// this a side (16 MiB of grey), sampled smoothly over the stage.
pub const MAX_MASK_SIDE: u32 = 4096;
/// Largest mask file read, in bytes.
pub const MAX_MASK_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// How often a mask file is looked at for a change.
pub const MASK_CHECK_EVERY: Duration = Duration::from_secs(1);

/// A mask ready to draw: grey levels, one byte a pixel, rows of `width`.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    /// Changes whenever the pixels do, so the GPU knows to upload them again.
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

/// Reads the image at a path into grey pixels of the size asked (the image scaled to it), or
/// says why it cannot. Runs on the loader's thread.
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

/// What the thread reports for one stage.
#[derive(Debug)]
struct Read {
    stage: StageId,
    path: String,
    size: (u32, u32),
    result: Result<Vec<u8>, String>,
}

#[derive(Default)]
struct Shared {
    /// Each stage's file and drawn size, as the host last set them.
    wanted: HashMap<StageId, (String, (u32, u32))>,
    /// Finished reads, oldest first.
    done: Vec<Read>,
    /// The host has changed `wanted`: look now.
    poke: bool,
    quit: bool,
}

/// The loader thread and what the host keeps of each stage's mask.
pub struct Masks {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    slots: HashMap<StageId, Slot>,
    generations: u64,
    /// The thread could not be started: every mask is reported as not drawn.
    no_thread: bool,
}

struct Slot {
    path: String,
    size: (u32, u32),
    image: Option<Mask>,
    /// Why the file is not in use now; `None`: it is, or no word yet.
    problem: Option<String>,
    /// What the engine was last told.
    told: Option<Option<String>>,
}

impl Masks {
    /// A loader reading files with `decode`; `None` (no platform decoder) reports every mask as
    /// not drawn.
    pub fn new(decode: Option<Decoder>) -> Self {
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let no_thread = match decode {
            Some(decode) => {
                let theirs = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name("openlab-stage-masks".into())
                    .spawn(move || run(&theirs, decode))
                    .is_err()
            }
            None => true,
        };
        Self {
            shared,
            slots: HashMap::new(),
            generations: 0,
            no_thread,
        }
    }

    /// The masks the stages now name (`stage`, absolute path, stage size); a stage left out has
    /// none. A changed path or size is read afresh; the last image is kept meanwhile only for
    /// the same path.
    pub fn set(&mut self, wanted: impl IntoIterator<Item = (StageId, String, (u32, u32))>) {
        let mut want = HashMap::new();
        for (stage, path, size) in wanted {
            let size = mask_size(size);
            match self.slots.get_mut(&stage) {
                Some(slot) if slot.path == path && slot.size == size => {}
                Some(slot) => {
                    if slot.path != path {
                        slot.image = None;
                    }
                    slot.path.clone_from(&path);
                    slot.size = size;
                }
                None => {
                    self.slots.insert(
                        stage,
                        Slot {
                            path: path.clone(),
                            size,
                            image: None,
                            problem: None,
                            told: None,
                        },
                    );
                }
            }
            want.insert(stage, (path, size));
        }
        self.slots.retain(|id, _| want.contains_key(id));
        let (lock, wake) = &*self.shared;
        let mut shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.wanted != want {
            shared.wanted = want;
            shared.poke = true;
            wake.notify_one();
        }
    }

    /// Takes the thread's finished reads: `true` when a mask drawn changed. Each stage whose
    /// mask's state changed since the engine was last told is added to `told` with its problem.
    pub fn take(&mut self, told: &mut Vec<(StageId, Option<String>)>) -> bool {
        let done = {
            let (lock, _) = &*self.shared;
            std::mem::take(&mut lock.lock().unwrap_or_else(PoisonError::into_inner).done)
        };
        let mut changed = false;
        for read in done {
            let Some(slot) = self.slots.get_mut(&read.stage) else {
                continue;
            };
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
        for (stage, slot) in &mut self.slots {
            if self.no_thread && slot.problem.is_none() {
                slot.problem = Some("masks are not drawn by this build".into());
            }
            let now = slot.problem.clone();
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
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap_or_else(PoisonError::into_inner).poke = true;
        wake.notify_one();
    }

    /// The mask `stage` draws with now, if any.
    pub fn get(&self, stage: StageId) -> Option<&Mask> {
        self.slots.get(&stage)?.image.as_ref()
    }
}

impl Drop for Masks {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap_or_else(PoisonError::into_inner).quit = true;
        wake.notify_one();
    }
}

/// A file as last seen: its length and modification time, `None` when it could not be looked at.
type Seen = Option<(u64, Option<SystemTime>)>;

fn run(shared: &(Mutex<Shared>, Condvar), decode: Decoder) {
    let (lock, wake) = shared;
    let mut seen: HashMap<StageId, (String, (u32, u32), Seen)> = HashMap::new();
    loop {
        let wanted = {
            let mut s = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if !s.poke && !s.quit {
                s = wake
                    .wait_timeout(s, MASK_CHECK_EVERY)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if s.quit {
                return;
            }
            s.poke = false;
            s.wanted.clone()
        };
        seen.retain(|id, _| wanted.contains_key(id));
        for (stage, (path, size)) in wanted {
            let now: Seen = std::fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (m.len(), m.modified().ok()));
            let same = seen
                .get(&stage)
                .is_some_and(|(p, s, before)| *p == path && *s == size && *before == now);
            if same {
                continue;
            }
            seen.insert(stage, (path.clone(), size, now));
            let result = match now {
                None => Err("the file is missing".to_owned()),
                Some((0, _)) => Err("the file is empty".to_owned()),
                Some((len, _)) if len > MAX_MASK_FILE_BYTES => Err(format!(
                    "the file is {len} bytes; a mask is at most {MAX_MASK_FILE_BYTES}"
                )),
                Some(_) => decode(&path, size),
            };
            let mut s = lock.lock().unwrap_or_else(PoisonError::into_inner);
            s.done.push(Read {
                stage,
                path,
                size,
                result,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use uuid::Uuid;

    fn grey(path: &str, (w, h): (u32, u32)) -> Result<Vec<u8>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let level: u8 = text.trim().parse().map_err(|_| "not an image".to_owned())?;
        Ok(vec![level; (w * h) as usize])
    }

    fn wait(
        masks: &mut Masks,
        told: &mut Vec<(StageId, Option<String>)>,
        until: impl Fn(&Masks, &[(StageId, Option<String>)]) -> bool,
    ) {
        // A bounded wait for the loader thread's work, never a timing: each look is asked for.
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

    /// "Mask files that change or fail": read, re-read on change, missing (the last mask kept,
    /// reported), a bad file reported, and back.
    #[test]
    fn a_mask_is_read_reread_when_its_file_changes_and_kept_while_its_file_is_gone() {
        let dir = std::env::temp_dir().join(format!("openlab-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
        // Gone: reported, the last mask kept.
        std::fs::remove_file(&file).unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, Some("the file is missing".into()))]);
        assert_eq!(masks.get(stage).unwrap().pixels[0], 10);
        // Back but not an image: reported again with its reason.
        std::fs::write(&file, "nope").unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, Some("not an image".into()))]);
        // Empty: refused before it is read.
        std::fs::write(&file, "").unwrap();
        told.clear();
        wait(&mut masks, &mut told, |_, t| !t.is_empty());
        assert_eq!(told, [(stage, Some("the file is empty".into()))]);
        // Cleared: nothing kept.
        masks.set(std::iter::empty());
        assert!(masks.get(stage).is_none());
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
