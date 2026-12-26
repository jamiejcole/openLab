// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether each recent workspace's file is there, looked at off the UI thread, as the macOS app's
//! launcher does. A file on a disk or share that has stopped answering can hold a look for as long
//! as the mount lasts: nothing waits for one. A look not answered within [`WAIT`] seconds marks
//! the file not reachable; a late answer still replaces that. One look per file is ever under
//! way, however often the launcher asks again, so a dead disk holds at most one thread per file.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::applog;
use crate::session::Waker;

/// How long a look may take before its row says the file is not reachable.
pub const WAIT: f64 = 4.0;

/// Whether a file is there. Runs off the UI thread and may never return.
pub type Exists = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// What is known of one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Not answered yet: treated as there.
    Checking,
    Found,
    Missing,
    /// Its look did not answer in time.
    Unreachable,
}

pub struct RecentCheck {
    exists: Exists,
    wake: Waker,
    states: HashMap<String, Reach>,
    /// The latest look asked for each file: its number and when (the app's clock).
    asked: HashMap<String, (u64, f64)>,
    /// Files whose look has not answered.
    in_flight: HashSet<String>,
    next: u64,
    answers: Receiver<(String, u64, bool)>,
    answer: Sender<(String, u64, bool)>,
}

impl RecentCheck {
    /// Looks with the file system; `wake` draws the app again when an answer comes.
    pub fn new(wake: Waker) -> Self {
        Self::with(Arc::new(|path: &Path| path.exists()), wake)
    }

    pub fn with(exists: Exists, wake: Waker) -> Self {
        let (answer, answers) = mpsc::channel();
        Self {
            exists,
            wake,
            states: HashMap::new(),
            asked: HashMap::new(),
            in_flight: HashSet::new(),
            next: 0,
            answers,
            answer,
        }
    }

    /// How a file is looked at, for a look of the caller's own.
    pub fn looks(&self) -> Exists {
        Arc::clone(&self.exists)
    }

    pub fn state(&self, path: &str) -> Reach {
        self.states.get(path).copied().unwrap_or(Reach::Checking)
    }

    /// Whether a look at the file is under way: its answer has not been taken in.
    pub fn looking(&self, path: &str) -> bool {
        self.in_flight.contains(path)
    }

    /// Looks at each file again; `now` is the app's clock in seconds. Nothing waits: a file
    /// keeps what it showed until its answer comes, except one last found, which is not known
    /// to be there now.
    pub fn refresh(&mut self, paths: &[String], now: f64) {
        for path in paths {
            if self.states.get(path) == Some(&Reach::Found) {
                self.states.remove(path);
            }
            if self.in_flight.contains(path) {
                continue;
            }
            self.next += 1;
            let token = self.next;
            let (exists, answer, wake) = (
                Arc::clone(&self.exists),
                self.answer.clone(),
                Arc::clone(&self.wake),
            );
            let owned = path.clone();
            let looked = std::thread::Builder::new()
                .name("recent-check".into())
                .spawn(move || {
                    let there = exists(Path::new(&owned));
                    // The app may have ended meanwhile: nobody to tell.
                    if answer.send((owned, token, there)).is_ok() {
                        wake();
                    }
                });
            match looked {
                Ok(_) => {
                    self.in_flight.insert(path.clone());
                    self.asked.insert(path.clone(), (token, now));
                }
                // Left as not answered, which is treated as there.
                Err(e) => applog::log(&format!("recent workspace not looked at: {path}: {e}")),
            }
        }
    }

    /// Takes in the answers that came, and marks a file whose look has run out of time.
    /// Returns how long until the next look runs out, so the app can draw again then.
    pub fn poll(&mut self, now: f64) -> Option<f64> {
        while let Ok((path, token, there)) = self.answers.try_recv() {
            self.in_flight.remove(&path);
            if self.asked.get(&path).is_some_and(|(t, _)| *t == token) {
                let reach = if there { Reach::Found } else { Reach::Missing };
                self.states.insert(path, reach);
            }
        }
        let mut soonest: Option<f64> = None;
        for path in &self.in_flight {
            let Some((_, at)) = self.asked.get(path) else {
                continue;
            };
            if self.states.contains_key(path) {
                continue;
            }
            let left = at + WAIT - now;
            if left <= 0.0 {
                self.states.insert(path.clone(), Reach::Unreachable);
            } else {
                soonest = Some(soonest.map_or(left, |s| s.min(left)));
            }
        }
        soonest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A look that holds until the test lets it go, counting the looks begun and saying when
    /// each begins (its thread may start late on a slow machine); and a way to wait for an
    /// answer to arrive (a message, not a clock).
    fn held() -> (Exists, Sender<bool>, Arc<AtomicUsize>, Receiver<()>) {
        let (release, released) = mpsc::channel::<bool>();
        let released = Arc::new(Mutex::new(released));
        let (started_tx, started) = mpsc::channel::<()>();
        let started_tx = Arc::new(Mutex::new(started_tx));
        let begun = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&begun);
        let exists: Exists = Arc::new(move |_: &Path| {
            count.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.lock().unwrap().send(());
            // Let go when the test sends, or ends and drops the sender.
            released.lock().unwrap().recv().unwrap_or(false)
        });
        (exists, release, begun, started)
    }

    fn woken() -> (Waker, Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let wake: Waker = Arc::new(move || {
            let _ = tx.send(());
        });
        (wake, rx)
    }

    #[test]
    fn a_look_that_does_not_answer_marks_the_file_not_reachable_and_a_late_answer_replaces_it() {
        let (exists, release, begun, started) = held();
        let (wake, answered) = woken();
        let mut check = RecentCheck::with(exists, wake);
        let path = "/Volumes/Backup/Old Season.openlab".to_owned();
        check.refresh(std::slice::from_ref(&path), 10.0);
        assert_eq!(check.poll(10.0), Some(WAIT));
        assert_eq!(check.state(&path), Reach::Checking);
        assert!(check.poll(13.9).is_some());
        assert_eq!(check.state(&path), Reach::Checking);
        assert_eq!(check.poll(14.0), None);
        assert_eq!(check.state(&path), Reach::Unreachable);
        // Asked again while the first look still hangs: no second look, still not reachable.
        started.recv_timeout(Duration::from_secs(30)).unwrap();
        check.refresh(std::slice::from_ref(&path), 20.0);
        check.poll(30.0);
        assert_eq!(check.state(&path), Reach::Unreachable);
        assert_eq!(begun.load(Ordering::SeqCst), 1);
        // The disk answers after all.
        release.send(true).unwrap();
        answered.recv_timeout(Duration::from_secs(30)).unwrap();
        check.poll(31.0);
        assert_eq!(check.state(&path), Reach::Found);
    }

    #[test]
    fn answers_say_found_and_missing_and_a_found_file_is_looked_at_again() {
        let (wake, answered) = woken();
        let exists: Exists = Arc::new(|path: &Path| path.ends_with("here.openlab"));
        let mut check = RecentCheck::with(exists, wake);
        let paths = vec![
            "/Shows/here.openlab".to_owned(),
            "/Shows/gone.openlab".to_owned(),
        ];
        check.refresh(&paths, 0.0);
        for _ in 0..2 {
            answered.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        // Answered, but not yet taken in.
        assert!(check.looking(&paths[0]));
        assert_eq!(check.poll(0.0), None);
        assert!(!check.looking(&paths[0]) && !check.looking(&paths[1]));
        assert_eq!(check.state(&paths[0]), Reach::Found);
        assert_eq!(check.state(&paths[1]), Reach::Missing);
        // Looked at again, a file last found is not known to be there until it answers.
        check.refresh(&paths[..1], 100.0);
        assert_eq!(check.state(&paths[0]), Reach::Checking);
        answered.recv_timeout(Duration::from_secs(30)).unwrap();
        check.poll(100.0);
        assert_eq!(check.state(&paths[0]), Reach::Found);
    }
}
