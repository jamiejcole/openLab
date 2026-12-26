// SPDX-License-Identifier: GPL-3.0-or-later

//! What this app remembers on this computer: recent files and how each workspace's window was laid
//! out. Never in the show file, and never worth failing for: an unreadable file is a fresh start.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::applog;

pub const MAX_RECENT: usize = 10;
/// Layouts kept, the oldest given up first.
const MAX_LAYOUTS: usize = 200;
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// How a workspace's window is laid out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub inspector: bool,
    pub toolbar: bool,
    /// The GO area: the GO button, the cue standing by and its notes.
    pub masthead: bool,
    pub sidebar: bool,
    /// The Toolbox: every cue type in a column beside the list.
    pub toolbox: bool,
    /// The window's inner size in points.
    pub size: Option<[f32; 2]>,
    /// When it was last used, in the order of use.
    used: u64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            inspector: true,
            toolbar: true,
            masthead: true,
            // Hidden until asked for, as on the Mac.
            sidebar: false,
            toolbox: false,
            size: None,
            used: 0,
        }
    }
}

/// What the app does each time it starts, once its engine is up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    /// The launcher.
    #[default]
    Launcher,
    /// The workspaces open at the last quit.
    Restore,
    /// A new workspace.
    NewBlank,
    /// Nothing: Windows has no app without a window, so the launcher shows.
    Nothing,
}

impl Launch {
    pub const ALL: [Self; 4] = [Self::Launcher, Self::Restore, Self::NewBlank, Self::Nothing];
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    recent: Vec<String>,
    launch: Launch,
    /// Ask before a workspace's open cue runs.
    ask_open_cue: bool,
    /// Look for a newer version after a start, the day that was last done, and the version left out.
    tell_updates: bool,
    update_day: Option<u64>,
    update_left_out: Option<String>,
    /// Leave the keys that switch to another program to the system in Show Mode: the tick is on at first.
    leave_keys: bool,
    /// The saved workspaces open, in open order, for the next launch.
    open_files: Vec<String>,
    layouts: BTreeMap<String, Layout>,
    /// The paste sheet's quick set it opens with, and the properties last pasted.
    paste_default: Option<String>,
    paste_previous: Vec<String>,
    /// The shows Highlight Related Cues is on in, by id, the last one switched on at the end.
    highlights: Vec<openlab_core::WorkspaceId>,
}

#[derive(Debug)]
pub struct Prefs {
    file: PathBuf,
    stored: Stored,
}

impl Prefs {
    pub fn load(app_support: &Path) -> Self {
        let file = app_support.join("openLab").join("windows-app.json");
        let stored = std::fs::metadata(&file)
            .ok()
            .filter(|m| m.len() <= MAX_FILE)
            .and_then(|_| std::fs::read(&file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { file, stored }
    }

    /// Recent show files, newest first.
    pub fn recent(&self) -> &[String] {
        &self.stored.recent
    }

    pub fn opened(&mut self, path: &str) {
        self.stored.recent.retain(|p| p != path);
        self.stored.recent.insert(0, path.to_owned());
        self.stored.recent.truncate(MAX_RECENT);
        self.save();
    }

    /// Forgets one recent file, the rest stay.
    pub fn forget(&mut self, at: usize) {
        if at < self.stored.recent.len() {
            self.stored.recent.remove(at);
            self.save();
        }
    }

    pub fn clear_recent(&mut self) {
        self.stored.recent.clear();
        self.save();
    }

    pub fn launch(&self) -> Launch {
        self.stored.launch
    }

    pub fn set_launch(&mut self, launch: Launch) {
        if self.stored.launch != launch {
            self.stored.launch = launch;
            self.save();
        }
    }

    pub fn ask_open_cue(&self) -> bool {
        self.stored.ask_open_cue
    }

    pub fn set_ask_open_cue(&mut self, ask: bool) {
        if self.stored.ask_open_cue != ask {
            self.stored.ask_open_cue = ask;
            self.save();
        }
    }

    /// Look for a newer version after each start: nothing is asked of anyone until it is ticked.
    pub fn tell_updates(&self) -> bool {
        self.stored.tell_updates
    }

    pub fn set_tell_updates(&mut self, tell: bool) {
        if self.stored.tell_updates != tell {
            self.stored.tell_updates = tell;
            self.save();
        }
    }

    /// The day the app last looked by itself.
    pub fn update_day(&self) -> Option<u64> {
        self.stored.update_day
    }

    pub fn set_update_day(&mut self, day: u64) {
        self.stored.update_day = Some(day);
        self.save();
    }

    /// The newer version not to be told of again.
    pub fn update_left_out(&self) -> Option<&str> {
        self.stored.update_left_out.as_deref()
    }

    pub fn set_update_left_out(&mut self, version: &str) {
        self.stored.update_left_out = Some(version.to_owned());
        self.save();
    }

    /// Keep the keys that switch to another program from doing so in Show Mode.
    pub fn hold_keys(&self) -> bool {
        !self.stored.leave_keys
    }

    pub fn set_hold_keys(&mut self, hold: bool) {
        if self.hold_keys() != hold {
            self.stored.leave_keys = !hold;
            self.save();
        }
    }

    /// The saved workspaces that were open when the app last knew, in open order.
    pub fn open_files(&self) -> &[String] {
        &self.stored.open_files
    }

    pub fn set_open_files(&mut self, files: Vec<String>) {
        if self.stored.open_files != files {
            self.stored.open_files = files;
            self.save();
        }
    }

    /// The quick set the paste sheet opens with: untick all until another is chosen.
    pub fn paste_default(&self) -> crate::paste::Preset {
        self.stored
            .paste_default
            .as_deref()
            .and_then(crate::paste::Preset::from_name)
            .unwrap_or(crate::paste::Preset::Clear)
    }

    pub fn set_paste_default(&mut self, preset: crate::paste::Preset) {
        if self.paste_default() != preset {
            self.stored.paste_default = Some(preset.name());
            self.save();
        }
    }

    /// The properties the paste sheet last pasted.
    pub fn paste_previous(&self) -> Vec<crate::paste::Prop> {
        self.stored
            .paste_previous
            .iter()
            .filter_map(|n| crate::paste::Prop::from_name(n))
            .collect()
    }

    pub fn set_paste_previous(&mut self, ticked: &[crate::paste::Prop]) {
        let names: Vec<String> = ticked.iter().map(|p| p.name()).collect();
        if self.stored.paste_previous != names {
            self.stored.paste_previous = names;
            self.save();
        }
    }

    pub fn highlights(&self, show: openlab_core::WorkspaceId) -> bool {
        self.stored.highlights.contains(&show)
    }

    pub fn set_highlights(&mut self, show: openlab_core::WorkspaceId, on: bool) {
        let all = &mut self.stored.highlights;
        all.retain(|s| *s != show);
        if on {
            all.push(show);
            let over = all.len().saturating_sub(MAX_LAYOUTS);
            all.drain(..over);
        }
        self.save();
    }

    pub fn layout(&self, path: Option<&str>) -> Layout {
        path.and_then(|p| self.stored.layouts.get(p).cloned())
            .unwrap_or_default()
    }

    pub fn set_layout(&mut self, path: &str, mut layout: Layout) {
        let newest = self.stored.layouts.values().map(|l| l.used).max();
        layout.used = newest.unwrap_or(0).saturating_add(1);
        self.stored.layouts.insert(path.to_owned(), layout);
        while self.stored.layouts.len() > MAX_LAYOUTS {
            let oldest = self.stored.layouts.iter().min_by_key(|(_, l)| l.used);
            let Some(oldest) = oldest.map(|(path, _)| path.clone()) else {
                break;
            };
            self.stored.layouts.remove(&oldest);
        }
        self.save();
    }

    fn save(&self) {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let temp = self.file.with_extension("tmp");
            std::fs::write(&temp, serde_json::to_vec_pretty(&self.stored)?)?;
            std::fs::rename(&temp, &self.file)
        };
        if let Err(e) = write() {
            applog::log(&format!("the app's own settings were not saved: {e}"));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn recents_and_layouts_are_kept_and_a_damaged_file_is_a_fresh_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = Prefs::load(dir.path());
        for i in 0..12 {
            prefs.opened(&format!("C:\\Shows\\{i}.openlab"));
        }
        prefs.opened("C:\\Shows\\5.openlab");
        let layout = Layout {
            sidebar: true,
            ..Layout::default()
        };
        prefs.set_layout("C:\\Shows\\5.openlab", layout);
        let again = Prefs::load(dir.path());
        assert_eq!(again.recent().len(), MAX_RECENT);
        assert_eq!(again.recent().first().unwrap(), "C:\\Shows\\5.openlab");
        assert!(again.layout(Some("C:\\Shows\\5.openlab")).sidebar);
        // A workspace with no layout of its own has the sidebar hidden, as on the Mac.
        assert!(!again.layout(None).sidebar);

        prefs.set_launch(Launch::Restore);
        prefs.set_ask_open_cue(true);
        assert!(again.hold_keys(), "on until unticked");
        assert!(!again.tell_updates(), "off until ticked");
        assert_eq!((again.update_day(), again.update_left_out()), (None, None));
        prefs.set_tell_updates(true);
        prefs.set_update_day(20_000);
        prefs.set_update_left_out("0.2.0");
        prefs.set_hold_keys(false);
        prefs.set_open_files(vec!["C:\\Shows\\5.openlab".to_owned()]);
        let again = Prefs::load(dir.path());
        assert_eq!(again.launch(), Launch::Restore);
        assert!(again.ask_open_cue());
        assert!(!again.hold_keys());
        assert!(again.tell_updates());
        assert_eq!(again.update_day(), Some(20_000));
        assert_eq!(again.update_left_out(), Some("0.2.0"));
        assert_eq!(again.open_files(), ["C:\\Shows\\5.openlab"]);

        std::fs::write(dir.path().join("openLab/windows-app.json"), b"{\"rec").unwrap();
        assert!(Prefs::load(dir.path()).recent().is_empty());
    }
}
