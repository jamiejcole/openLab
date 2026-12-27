// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether a newer openLab has been released: when that may be asked, how the answer is read, and
//! what there is to say. Asked only by somebody who ticked it in Preferences or chose the menu
//! item, never while a show is on, and nothing is ever downloaded or installed. The request itself
//! is behind [`Releases`]; [`Online`] is the one that goes out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::applog;
use crate::client::DocKey;
use crate::prefs::Prefs;
use crate::session::Waker;

/// How long after the start the app looks by itself, and how long an answer is waited for, seconds.
pub const AFTER_START: f64 = 10.0;
pub const GIVE_UP: f64 = 10.0;
/// The longest answer read.
pub const MOST_BYTES: usize = 1024 * 1024;
/// The longest tag taken for a version, and the most digits in one of its numbers.
const LONGEST_TAG: usize = 64;
const MOST_DIGITS: usize = 9;

const HOST: &str = "api.github.com";
const LIST: &str = "/repos/jamiejcole/openLab/releases";
const PAGE: &str = "https://github.com/jamiejcole/openLab/releases/tag/";
/// Fixed, so that nothing of this computer is in them.
const HEADERS: &str = "Accept: application/vnd.github+json\r\nAccept-Language: en\r\n";

/// A part after the hyphen. A number comes before a word, as versions are compared.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

/// A release's version, MAJOR.MINOR.PATCH with an optional pre-release after a hyphen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    pre: Vec<Part>,
}

impl Version {
    /// `None` for anything but a version, a `v` before it allowed: a tag is a stranger's text, and
    /// an address is made of it.
    pub fn of(tag: &str) -> Option<Self> {
        if tag.len() > LONGEST_TAG {
            return None;
        }
        let text = tag.strip_prefix('v').unwrap_or(tag);
        let (numbers, pre) = match text.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (text, None),
        };
        let mut parts = numbers.split('.').map(number);
        let numbers = [parts.next()??, parts.next()??, parts.next()??];
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            Some(pre) => pre.split('.').map(part).collect::<Option<Vec<_>>>()?,
            None => Vec::new(),
        };
        Some(Self { numbers, pre })
    }

    fn is_pre_release(&self) -> bool {
        !self.pre.is_empty()
    }
}

fn number(text: &str) -> Option<u64> {
    let plain = !text.is_empty()
        && text.len() <= MOST_DIGITS
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    plain.then(|| text.parse().ok()).flatten()
}

fn part(text: &str) -> Option<Part> {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return number(text).map(Part::Number);
    }
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    plain.then(|| Part::Word(text.to_owned()))
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // A release comes after its own pre-releases.
        (self.numbers, !self.is_pre_release(), &self.pre).cmp(&(
            other.numbers,
            !other.is_pre_release(),
            &other.pre,
        ))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(f, "{major}.{minor}.{patch}")?;
        for (at, part) in self.pre.iter().enumerate() {
            f.write_str(if at == 0 { "-" } else { "." })?;
            match part {
                Part::Number(n) => write!(f, "{n}")?,
                Part::Word(w) => f.write_str(w)?,
            }
        }
        Ok(())
    }
}

/// A release out there: its version, and its tag as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    tag: String,
}

impl Release {
    /// Its page, made from the checked tag: an address in the answer is never opened.
    pub fn page(&self) -> String {
        format!("{PAGE}{}", self.tag)
    }
}

/// What an answer says to someone who runs a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Newer(Release),
    Newest,
}

#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

/// Reads the list of releases for someone who runs `own`. An error says for the log why it tells nothing.
pub fn read(answer: &[u8], own: Option<&Version>) -> Result<Found, String> {
    let own = own.ok_or("this program has no version to compare")?;
    if answer.len() > MOST_BYTES {
        return Err("the answer is too long".into());
    }
    let listed: Vec<Listed> =
        serde_json::from_slice(answer).map_err(|_| "the answer is no list of releases")?;
    let mut releases = Vec::new();
    for one in listed.into_iter().filter(|l| !l.draft) {
        if let Some(version) = Version::of(&one.tag_name) {
            let early = one.prerelease || version.is_pre_release();
            let tag = one.tag_name;
            releases.push((early, Release { version, tag }));
        }
    }
    if releases.is_empty() {
        return Err("the answer names no release".into());
    }
    let newest = releases
        .into_iter()
        .filter(|(early, _)| !early || own.is_pre_release())
        .map(|(_, release)| release)
        .max_by(|a, b| a.version.cmp(&b.version));
    Ok(match newest {
        Some(release) if release.version > *own => Found::Newer(release),
        _ => Found::Newest,
    })
}

/// A request on its way. Let go of, it is given up.
pub struct Asked {
    pub answer: mpsc::Receiver<Result<Vec<u8>, String>>,
    pub stop: Arc<AtomicBool>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Asks for the public list of releases. It returns at once and wakes the app when there is an answer.
pub trait Releases {
    fn ask(&mut self, wake: Waker) -> Asked;
}

/// The one that goes out, on a thread nobody waits for: the app quits without its answer.
pub struct Online;

impl Releases for Online {
    fn ask(&mut self, wake: Waker) -> Asked {
        let (tell, answer) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, failed) = (Arc::clone(&stop), tell.clone());
        let thread = std::thread::Builder::new().name("releases".into());
        let started = thread.spawn(move || {
            let get = openlab_adapters::fetch::Get {
                agent: "openLab",
                host: HOST,
                path: LIST,
                headers: HEADERS,
                most: MOST_BYTES,
                within: Duration::from_secs_f64(GIVE_UP),
            };
            let _ = tell.send(openlab_adapters::fetch::get(&get, &stopped));
            wake();
        });
        if let Err(e) = started {
            let _ = failed.send(Err(e.to_string()));
        }
        Asked { answer, stop }
    }
}

/// Opens a page in the browser.
type OpenPage = Box<dyn FnMut(&str) -> std::io::Result<()>>;

/// What the check needs of the world: tests give others.
pub struct World {
    pub releases: Box<dyn Releases>,
    /// The day it is, as a count of days.
    pub day: Box<dyn Fn() -> u64>,
    pub open: OpenPage,
    /// The version that runs.
    pub own: String,
}

impl World {
    pub fn real() -> Self {
        Self {
            releases: Box::new(Online),
            day: Box::new(|| {
                let since = SystemTime::now().duration_since(UNIX_EPOCH);
                since.map_or(0, |t| t.as_secs() / 86_400)
            }),
            open: Box::new(|page| {
                let program = if cfg!(windows) { "explorer" } else { "open" };
                let mut command = std::process::Command::new(program);
                command.arg(page).spawn().map(drop)
            }),
            own: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}

/// What the window that was asked for says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Says {
    Looking,
    Newer(Release),
    Newest,
    Unknown,
}

struct Under {
    asked: Asked,
    /// Given up then.
    until: f64,
    by_hand: bool,
}

pub struct Updates {
    world: World,
    /// When the app looks by itself, once; `None`: not again before the next start.
    due: Option<f64>,
    under: Option<Under>,
    /// The release the notice names.
    pub notice: Option<Release>,
    /// The window that was asked for, and the workspace it was asked for in.
    pub window: Option<(Option<DocKey>, Says)>,
}

impl Updates {
    pub fn new(world: World) -> Self {
        Self {
            world,
            due: None,
            under: None,
            notice: None,
            window: None,
        }
    }

    pub fn own(&self) -> &str {
        &self.world.own
    }

    /// Another version to be (a test).
    pub fn run_as(&mut self, version: &str) {
        self.world.own = version.to_owned();
    }

    /// The app is up and its launch choice carried out.
    pub fn started(&mut self, now: f64) {
        self.due = Some(now + AFTER_START);
    }

    /// A show is on: nothing is asked, nothing shown, and what the app would have looked for by itself
    /// waits for its next start.
    pub fn show_on(&mut self) {
        self.due = None;
        self.under = None;
        self.notice = None;
        self.window = None;
    }

    /// The menu item. While an answer is awaited it asks nothing more.
    pub fn ask(&mut self, key: Option<DocKey>, now: f64, wake: &Waker) {
        match &mut self.under {
            Some(under) => under.by_hand = true,
            None => self.send(true, now, wake),
        }
        self.window = Some((key, Says::Looking));
    }

    fn send(&mut self, by_hand: bool, now: f64, wake: &Waker) {
        self.under = Some(Under {
            asked: self.world.releases.ask(Arc::clone(wake)),
            until: now + GIVE_UP,
            by_hand,
        });
    }

    /// Looks if it is time to, and takes in an answer. `settled`: no workspace is on its way in, whose show
    /// might be on. Gives the seconds until there is something to do again.
    pub fn step(
        &mut self,
        now: f64,
        settled: bool,
        prefs: &mut Prefs,
        wake: &Waker,
    ) -> Option<f64> {
        if self.due.is_some_and(|due| now >= due) {
            self.due = None;
            let day = (self.world.day)();
            let wanted = prefs.tell_updates() && prefs.update_day() != Some(day);
            if wanted && settled && self.under.is_none() {
                prefs.set_update_day(day);
                self.send(false, now, wake);
            }
        }
        if let Some(under) = &self.under {
            let answer = match under.asked.answer.try_recv() {
                Ok(answer) => Some(answer),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("no answer came".into())),
                Err(mpsc::TryRecvError::Empty) => {
                    (now >= under.until).then(|| Err("it took too long".into()))
                }
            };
            if let Some(answer) = answer {
                let by_hand = under.by_hand;
                self.under = None;
                self.answered(answer, by_hand, prefs);
            }
        }
        let next = [self.due, self.under.as_ref().map(|u| u.until)];
        let next = next.into_iter().flatten().reduce(f64::min);
        next.map(|at| (at - now).max(0.0))
    }

    fn answered(&mut self, answer: Result<Vec<u8>, String>, by_hand: bool, prefs: &Prefs) {
        let own = Version::of(&self.world.own);
        let found = answer.and_then(|bytes| read(&bytes, own.as_ref()));
        if let Err(why) = &found {
            applog::log(&format!("could not look for a newer openLab: {why}"));
        }
        if by_hand {
            // Closed meanwhile, it stays closed.
            if let Some((_, says)) = &mut self.window {
                *says = match found {
                    Ok(Found::Newer(release)) => Says::Newer(release),
                    Ok(Found::Newest) => Says::Newest,
                    Err(_) => Says::Unknown,
                };
            }
        } else if let Ok(Found::Newer(release)) = found {
            let left_out = prefs.update_left_out().and_then(Version::of);
            if left_out.is_none_or(|v| release.version > v) {
                self.notice = Some(release);
            }
        }
    }

    /// The window is closed; an answer still awaited for it alone is given up.
    pub fn close_window(&mut self) {
        self.window = None;
        if self.under.as_ref().is_some_and(|u| u.by_hand) {
            self.under = None;
        }
    }

    /// Opens a release's page in the browser.
    pub fn open_page(&mut self, release: &Release) -> std::io::Result<()> {
        (self.world.open)(&release.page())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The same cases as the macOS app's `LauncherPreferencesTests`.
    fn cases() -> Value {
        serde_json::from_str(include_str!("../../../fixtures/updates/cases.json")).unwrap()
    }

    #[test]
    fn versions_are_compared_as_versions() {
        let cases = cases();
        let rising: Vec<Version> = (cases["rising"].as_array().unwrap().iter())
            .map(|v| Version::of(v.as_str().unwrap()).unwrap())
            .collect();
        for (at, one) in rising.iter().enumerate() {
            for (other_at, other) in rising.iter().enumerate() {
                assert_eq!(one.cmp(other), at.cmp(&other_at), "{one} and {other}");
            }
            assert_eq!(Version::of(&format!("v{one}")).as_ref(), Some(one));
        }
        for text in cases["not_versions"].as_array().unwrap() {
            assert_eq!(Version::of(text.as_str().unwrap()), None, "{text}");
        }
    }

    #[test]
    fn answers_are_read_as_the_macos_app_reads_them() {
        for case in cases()["answers"].as_array().unwrap() {
            let name = &case["name"];
            let own = Version::of(case["own"].as_str().unwrap());
            let answer = match case.get("text") {
                Some(text) => text.as_str().unwrap().to_owned(),
                None => case["list"].to_string(),
            };
            let page = match read(answer.as_bytes(), own.as_ref()) {
                Ok(Found::Newer(release)) => {
                    assert_eq!(case["says"], "newer", "{name}");
                    Some(release.page())
                }
                Ok(Found::Newest) => {
                    assert_eq!(case["says"], "newest", "{name}");
                    None
                }
                Err(_) => {
                    assert_eq!(case["says"], "unknown", "{name}");
                    None
                }
            };
            let tag = case.get("tag").and_then(Value::as_str);
            assert_eq!(page, tag.map(|t| format!("{PAGE}{t}")), "{name}");
        }
        let long = format!("[{}]", " ".repeat(MOST_BYTES));
        assert!(read(long.as_bytes(), Version::of("0.1.0").as_ref()).is_err());
    }
}
