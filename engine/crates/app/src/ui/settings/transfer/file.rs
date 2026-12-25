// SPDX-License-Identifier: GPL-3.0-or-later

//! The settings file (docs/file-format.md, section 4.9): made from a workspace or from the app's
//! defaults, and read with each value checked, what is unusable left out and named.

use std::collections::{BTreeMap, HashSet};

use openlab_core::protocol::PatchMappingEntry;
use openlab_core::{
    AuditionRow, BlendGamma, Cue, CueKind, CueListId, DisplayChoice, Hotkey, MAX_REGIONS,
    MAX_STAGE_LAYER, NetworkPatch, NetworkPatchId, OUTPUT_MAX_DB_RANGE, OUTPUT_MIN_DB_RANGE,
    OscAccess, OscAddressProblem, OscControlAction, OscPasscode, OscRights, OutputPatch,
    OutputRoute, PatchId, PatchMapping, Region, RowSize, Stage, TransportHotkeys, Workspace,
    WorkspaceId, WorkspaceSettings, is_absolute, is_valid_new_passcode, osc_address_problem,
    rotation_ok, route_side_ok, side_ok,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::strings::settings as words;

pub const VERSION: u64 = 1;
pub const TAG: &str = "openlab_settings";
pub const EXTENSION: &str = "openlabsettings";
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PATCHES: usize = 256;
const MAX_ROWS: usize = 64;
const MAX_OUTPUTS: usize = openlab_core::MAX_CUE_OUTPUTS as usize;
const MAX_PASSCODES: usize = 16;
/// The longest name or host taken, in characters.
const MAX_NAME: usize = 1024;

/// A group of settings, one box of the Import sheet, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    General,
    Keys,
    OscControls,
    Templates,
    Audio,
    Network,
    Video,
    Osc,
    Audition,
}

impl Group {
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::Keys,
        Self::OscControls,
        Self::Templates,
        Self::Audio,
        Self::Network,
        Self::Video,
        Self::Osc,
        Self::Audition,
    ];

    /// The `settings` entries of the group: the one list to extend.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::General => &[
                "panic_duration",
                "min_go_interval",
                "auto_number_increment",
                "new_cues_auto_load",
                "auto_number_new_cues",
                "lock_playhead",
                "go_needs_key_up",
                "copy_media_on_add",
                "cue_list_row_size",
                "cart_tile_size",
                "autosave",
                "backup_automatically",
                "backup_before_saving",
                "rotate_backups",
                "active_cues_newest_top",
            ],
            Self::Keys => &["hotkeys"],
            Self::OscControls => &["osc_controls"],
            Self::Templates => &["cue_templates"],
            Self::Audio => &["output_max_db", "output_min_db"],
            Self::Network | Self::Video => &[],
            Self::Osc => &["osc_enabled", "osc_port", "osc_text_port", "osc_access"],
            Self::Audition => &["audition"],
        }
    }
}

/// A settings file as read: what each group holds, and what was left out. What it does not hold
/// an import leaves as it is.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub settings: Map<String, Value>,
    pub patches: Option<Vec<OutputPatch>>,
    pub network_patches: Option<Vec<NetworkPatch>>,
    pub routes: Option<Vec<OutputRoute>>,
    pub stages: Option<Vec<Stage>>,
    /// Where each patch plays, and where each route is shown, on the computer it is from.
    pub patch_mappings: BTreeMap<String, PatchMapping>,
    pub route_displays: BTreeMap<String, DisplayChoice>,
    pub warnings: Vec<String>,
}

impl File {
    pub fn has(&self, group: Group) -> bool {
        let table = match group {
            Group::Audio => self.patches.is_some(),
            Group::Network => self.network_patches.is_some(),
            Group::Video => self.routes.is_some() || self.stages.is_some(),
            _ => false,
        };
        table || group.keys().iter().any(|k| self.settings.contains_key(*k))
    }

    /// The app's built-in values, what a new workspace starts with. Patches and the video tables
    /// are the workspace's data, so there are none.
    pub fn defaults() -> Self {
        let id = Uuid::nil();
        let new = Workspace::new_empty(
            WorkspaceId(id),
            CueListId(id),
            PatchId(id),
            NetworkPatchId(id),
        );
        Self {
            settings: entries(&new.settings),
            ..Self::default()
        }
    }

    fn drop(&mut self, what: &str) {
        self.warnings.push(words::left_out(what));
    }

    fn keep(&mut self, key: &str, value: Value) {
        self.settings.insert(key.to_owned(), value);
    }

    /// One entry of `settings`, kept when it is in range and of the right kind.
    fn check(&mut self, key: &str, value: &Value) {
        let within = |low: f64, high: f64| {
            (value.as_f64()).is_some_and(|v| v.is_finite() && (low..=high).contains(&v))
        };
        let fits = match key {
            "panic_duration" => within(0.0, 60.0),
            "min_go_interval" => within(0.0, 10.0),
            "auto_number_increment" => {
                within(0.0, 1_000_000.0) && value.as_f64().is_some_and(|v| v > 0.0)
            }
            "output_max_db" => within(OUTPUT_MAX_DB_RANGE.0, OUTPUT_MAX_DB_RANGE.1),
            "output_min_db" => within(OUTPUT_MIN_DB_RANGE.0, OUTPUT_MIN_DB_RANGE.1),
            "cue_list_row_size" | "cart_tile_size" => parsed::<RowSize>(value).is_some(),
            "osc_port" | "osc_text_port" => port(value).is_some(),
            "hotkeys" => return self.check_keys(value),
            "osc_controls" => return self.check_addresses(value),
            "cue_templates" => return self.check_templates(value),
            "osc_access" => return self.check_access(value),
            "audition" => return self.check_audition(value),
            key => Group::ALL.iter().any(|g| g.keys().contains(&key)) && value.is_boolean(),
        };
        if fits {
            self.keep(key, value.clone());
        } else {
            self.drop(key);
        }
    }

    /// The key map with every key present: one the file does not have gets its default, or none
    /// where the file gives that key to another action.
    fn check_keys(&mut self, value: &Value) {
        let Some(given) = value.as_object() else {
            return self.drop("hotkeys");
        };
        let defaults = value_of(&TransportHotkeys::default());
        let defaults = defaults.as_object().cloned().unwrap_or_default();
        let mut map = Map::new();
        for (name, key) in given {
            let fits = key.is_null() || parsed::<Hotkey>(key).is_some_and(|k| key_name_ok(&k));
            if defaults.contains_key(name) && fits {
                map.insert(name.clone(), key.clone());
            } else {
                self.drop(&format!("hotkeys.{name}"));
            }
        }
        for (name, default) in defaults {
            if !map.contains_key(&name) {
                let taken = map.values().any(|v| *v == default);
                map.insert(name, if taken { Value::Null } else { default });
            }
        }
        self.keep("hotkeys", Value::Object(map));
    }

    /// The custom OSC addresses: each an action's, of the right form, and no other's. Whether one
    /// is the OSC dictionary's is the engine's to judge, which then refuses the whole import.
    fn check_addresses(&mut self, value: &Value) {
        let Some(given) = value.as_object() else {
            return self.drop("osc_controls");
        };
        let mut kept = Map::new();
        for (name, address) in given {
            if address.is_null() {
                continue;
            }
            let form = address.as_str().is_some_and(|a| {
                matches!(
                    osc_address_problem(a),
                    None | Some(OscAddressProblem::Dictionary)
                )
            });
            let known = parsed::<OscControlAction>(&Value::from(name.as_str())).is_some();
            if known && form && !kept.values().any(|v| v == address) {
                kept.insert(name.clone(), address.clone());
            } else {
                self.drop(&format!("osc_controls.{name}"));
            }
        }
        self.keep("osc_controls", Value::Object(kept));
    }

    /// The cue templates: each a cue of a listed type with no number, hotkey or child cues, and a
    /// file named by its whole path or none. The rest the engine judges, as a cue's.
    fn check_templates(&mut self, value: &Value) {
        let Some(given) = value.as_object() else {
            return self.drop("cue_templates");
        };
        let kinds = crate::ui::actions::toolbox(&[]);
        let mut kept = Map::new();
        for (kind, template) in given {
            let fits = parsed::<Cue>(template).is_some_and(|cue| {
                let empty =
                    !matches!(&cue.kind, CueKind::Group { children, .. } if !children.is_empty());
                let file = (cue.kind.media()).map_or("", |m| m.as_str());
                kinds.contains(&kind.as_str())
                    && cue.kind.type_name() == kind
                    && cue.number.is_none()
                    && cue.triggers.hotkey.is_none()
                    && !cue.triggers.hotkey_enabled
                    && empty
                    && (file.is_empty() || is_absolute(file))
            });
            if fits {
                kept.insert(kind.clone(), template.clone());
            } else {
                self.drop(&format!("cue_templates.{kind}"));
            }
        }
        self.keep("cue_templates", Value::Object(kept));
    }

    fn check_access(&mut self, value: &Value) {
        let rights = |value: Option<&Value>| {
            value
                .and_then(parsed::<OscRights>)
                .filter(|r| r.consistent() == *r)
        };
        let Some(no_passcode) = rights(value.get("no_passcode")) else {
            return self.drop("osc_access.no_passcode");
        };
        let mut access = OscAccess {
            no_passcode,
            passcodes: Vec::new(),
        };
        let rows = value.get("passcodes").and_then(Value::as_array);
        for (at, row) in rows.into_iter().flatten().enumerate() {
            let code = row.get("passcode").and_then(Value::as_str);
            match (code, rights(row.get("rights"))) {
                (Some(code), Some(rights))
                    if access.passcodes.len() < MAX_PASSCODES
                        && is_valid_new_passcode(code)
                        && access.entry(code).is_none() =>
                {
                    access.passcodes.push(OscPasscode {
                        passcode: code.to_owned(),
                        rights,
                    });
                }
                _ => self.drop(&format!("osc_access.passcodes[{at}]")),
            }
        }
        self.keep("osc_access", value_of(&access));
    }

    /// The audition rows openLab has, each with a value it can take.
    fn check_audition(&mut self, value: &Value) {
        let Some(given) = value.as_object() else {
            return self.drop("audition");
        };
        let mut kept = Map::new();
        for (name, value) in given {
            if audition_row(name, value).is_some() {
                kept.insert(name.clone(), value.clone());
            } else {
                self.drop(&format!("audition.{name}"));
            }
        }
        if !kept.is_empty() {
            self.keep("audition", Value::Object(kept));
        }
    }

    /// The rows of the table `key` that `take` accepts, each id once. A table that is no list is
    /// left out whole: read as an empty one it would take every row away.
    fn rows<T>(
        &mut self,
        object: &Map<String, Value>,
        key: &str,
        most: usize,
        id: impl Fn(&T) -> Uuid,
        mut take: impl FnMut(&mut Self, &str, &Value) -> Option<T>,
    ) -> Option<Vec<T>> {
        let given = object.get(key)?;
        let Some(given) = given.as_array() else {
            self.drop(key);
            return None;
        };
        let mut out: Vec<T> = Vec::new();
        for (at, row) in given.iter().enumerate() {
            let name = format!("{key}[{at}]");
            let one = (out.len() < most)
                .then(|| take(self, &name, row))
                .flatten()
                .filter(|one| !out.iter().any(|o| id(o) == id(one)));
            match one {
                Some(one) => out.push(one),
                None => self.drop(&name),
            }
        }
        Some(out)
    }

    /// A stage: a region outside it is left out, and a route the file lacks is cleared.
    fn stage(
        &mut self,
        name: &str,
        row: &Value,
        routes: &HashSet<Uuid>,
        taken: &mut HashSet<Uuid>,
    ) -> Option<Stage> {
        let mut bare = row.as_object()?.clone();
        // A mask is a media file, which a settings file never carries.
        bare.remove("mask");
        let regions = match bare.remove("regions") {
            None => Vec::new(),
            Some(Value::Array(regions)) => regions,
            Some(_) => return None,
        };
        let mut stage: Stage = serde_json::from_value(Value::Object(bare)).ok()?;
        let fits = name_ok(&stage.name)
            && side_ok(stage.width)
            && side_ok(stage.height)
            && stage.layer <= MAX_STAGE_LAYER
            && BlendGamma::ok(&stage.blend_gamma);
        if !fits {
            return None;
        }
        let size = (stage.width, stage.height);
        for (at, region) in regions.iter().enumerate() {
            let name = format!("{name}.regions[{at}]");
            let region = parsed::<Region>(region).filter(|r| {
                stage.regions.len() < MAX_REGIONS && r.inside(size) && taken.insert(r.id.0)
            });
            let Some(mut region) = region else {
                self.drop(&name);
                continue;
            };
            if region.route.is_some_and(|r| !routes.contains(&r.0)) {
                self.drop(&format!("{name}.route"));
                region.route = None;
            }
            stage.regions.push(region);
        }
        Some(stage)
    }
}

/// The settings file of a workspace: every group, with where its patches play and its routes are
/// shown on this computer.
pub fn of(
    workspace: &Workspace,
    mappings: &[PatchMappingEntry],
    displays: &BTreeMap<String, DisplayChoice>,
) -> Value {
    let mut stages = workspace.stages.clone();
    for stage in &mut stages {
        stage.mask = None;
    }
    let mappings: Map<String, Value> = mappings
        .iter()
        .filter_map(|e| Some((e.patch.0.to_string(), value_of(e.mapping.as_ref()?))))
        .collect();
    serde_json::json!({
        TAG: VERSION,
        "settings": entries(&workspace.settings),
        "patches": value_of(&workspace.patches),
        "network_patches": value_of(&workspace.network_patches),
        "routes": value_of(&workspace.routes),
        "stages": value_of(&stages),
        "patch_mappings": mappings,
        "route_displays": value_of(displays),
    })
}

/// The entries of `settings` the file holds. The addresses and the templates are written also when
/// there are none, and every audition row, the defaults too, so that an import replaces them.
fn entries(settings: &WorkspaceSettings) -> Map<String, Value> {
    let all = value_of(settings);
    let mut out = Map::new();
    for key in Group::ALL.iter().flat_map(|g| g.keys()) {
        let empty = matches!(*key, "osc_controls" | "cue_templates");
        let value = (all.get(*key).cloned()).or_else(|| empty.then(|| Value::Object(Map::new())));
        if let Some(value) = value {
            out.insert((*key).to_owned(), value);
        }
    }
    out.insert("audition".to_owned(), value_of(&settings.audition));
    out
}

pub fn read(bytes: &[u8]) -> Result<File, &'static str> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(words::FILE_TOO_LARGE);
    }
    take(&serde_json::from_slice(bytes).map_err(|_| words::FILE_DAMAGED)?)
}

/// [`read`] of what is JSON already: another open workspace's settings.
pub fn take(value: &Value) -> Result<File, &'static str> {
    let object = value.as_object().ok_or(words::FILE_DAMAGED)?;
    match object.get(TAG).and_then(Value::as_f64) {
        Some(v) if v.fract() != 0.0 || v < 1.0 => return Err(words::FILE_DAMAGED),
        Some(v) if v > VERSION as f64 => return Err(words::FILE_NEWER),
        Some(_) => {}
        None => return Err(words::FILE_DAMAGED),
    }
    let mut file = File::default();
    match object.get("settings") {
        Some(Value::Object(settings)) => {
            for (key, value) in settings {
                file.check(key, value);
            }
        }
        Some(_) => file.drop("settings"),
        None => {}
    }
    // One port cannot take both OSC and plain text.
    let text = file.settings.get("osc_text_port").and_then(port);
    if text.is_some() && text == file.settings.get("osc_port").and_then(port) {
        file.settings.remove("osc_text_port");
        file.drop("osc_text_port");
    }
    file.patches = file.rows(
        object,
        "patches",
        MAX_PATCHES,
        |p: &OutputPatch| p.id.0,
        |_, _, row| parsed(row).filter(patch_ok),
    );
    file.network_patches = file.rows(
        object,
        "network_patches",
        MAX_PATCHES,
        |p: &NetworkPatch| p.id.0,
        |_, _, row| {
            parsed(row)
                .filter(|p: &NetworkPatch| name_ok(&p.name) && name_ok(&p.host) && p.port > 0)
        },
    );
    file.routes = file.rows(
        object,
        "routes",
        MAX_ROWS,
        |r: &OutputRoute| r.id.0,
        |_, _, row| {
            parsed(row).filter(|r: &OutputRoute| {
                name_ok(&r.name)
                    && route_side_ok(r.width)
                    && route_side_ok(r.height)
                    && rotation_ok(r.rotation)
            })
        },
    );
    let routes: HashSet<Uuid> = file.routes.iter().flatten().map(|r| r.id.0).collect();
    let mut regions = HashSet::new();
    file.stages = file.rows(
        object,
        "stages",
        MAX_ROWS,
        |s: &Stage| s.id.0,
        |file, name, row| file.stage(name, row, &routes, &mut regions),
    );
    let patches: HashSet<Uuid> = file.patches.iter().flatten().map(|p| p.id.0).collect();
    for (id, value) in of_rows(object, "patch_mappings", &patches) {
        match parsed(value).filter(mapping_ok) {
            Some(mapping) => {
                file.patch_mappings.insert(id.clone(), mapping);
            }
            None => file.warnings.push(words::mapping_left_out(id)),
        }
    }
    for (id, value) in of_rows(object, "route_displays", &routes) {
        match parsed(value).filter(display_ok) {
            Some(choice) => {
                file.route_displays.insert(id.clone(), choice);
            }
            None => file.warnings.push(words::display_left_out(id)),
        }
    }
    if !Group::ALL.iter().any(|g| file.has(*g)) {
        return Err(words::FILE_EMPTY);
    }
    Ok(file)
}

/// The entries of the table `key` whose id is one of `ids`.
fn of_rows<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    ids: &HashSet<Uuid>,
) -> Vec<(&'a String, &'a Value)> {
    let table = object.get(key).and_then(Value::as_object);
    (table.into_iter().flatten())
        .filter(|(id, _)| Uuid::parse_str(id).is_ok_and(|id| ids.contains(&id)))
        .collect()
}

fn name_ok(name: &str) -> bool {
    name.chars().take(MAX_NAME + 1).count() <= MAX_NAME
}

/// A key's name as show files write it.
fn key_name_ok(key: &Hotkey) -> bool {
    let bad = |c: char| c.is_uppercase() || c.is_whitespace() || c.is_control();
    !key.key.is_empty() && !key.key.chars().any(bad)
}

fn patch_ok(patch: &OutputPatch) -> bool {
    let level = |db: f64| (-1000.0..=1000.0).contains(&db);
    name_ok(&patch.name)
        && level(patch.master_db)
        && (1..=MAX_OUTPUTS).contains(&patch.outputs.len())
        && patch.outputs.iter().all(|o| level(o.level_db))
}

fn mapping_ok(mapping: &PatchMapping) -> bool {
    name_ok(&mapping.device)
        && mapping.channels.len() <= MAX_OUTPUTS
        && mapping.channels.iter().all(|c| *c < 4096)
}

fn display_ok(choice: &DisplayChoice) -> bool {
    let text = |t: &str| (1..=512).contains(&t.len()) && !t.chars().any(char::is_control);
    text(&choice.display)
        && text(&choice.name)
        && side_ok(choice.width)
        && side_ok(choice.height)
        && choice.partial.is_none_or(|p| p.problem().is_none())
}

/// The audition row `name` with `value`, or `None` when it is of the wrong form.
pub fn audition_row(name: &str, value: &Value) -> Option<AuditionRow> {
    parsed(&serde_json::json!({ "type": name, "value": value }))
}

pub fn port(value: &Value) -> Option<u16> {
    let port = value.as_f64().filter(|p| p.fract() == 0.0)?;
    ((1.0..=65535.0).contains(&port)).then_some(port as u16)
}

pub fn parsed<T: serde::de::DeserializeOwned>(value: &Value) -> Option<T> {
    serde_json::from_value(value.clone()).ok()
}

fn value_of<T: serde::Serialize + ?Sized>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_that_is_not_settings_is_refused_with_its_reason() {
        let too_large = vec![b' '; MAX_BYTES as usize + 1];
        assert_eq!(read(&too_large).err(), Some(words::FILE_TOO_LARGE));
        assert_eq!(read(b"[1, 2]").err(), Some(words::FILE_DAMAGED));
        assert_eq!(read(b"{\"settings\": {}}").err(), Some(words::FILE_DAMAGED));
        let newer = json!({ TAG: VERSION + 1 });
        assert_eq!(take(&newer).err(), Some(words::FILE_NEWER));
        let empty = json!({ TAG: VERSION, "settings": { "nonsense": 1 } });
        assert_eq!(take(&empty).err(), Some(words::FILE_EMPTY));
    }

    #[test]
    fn what_is_unusable_is_left_out_by_name_and_the_rest_is_kept() {
        let stage = Uuid::from_u128(1);
        let region = |id: u128, x: u32| {
            json!({ "id": Uuid::from_u128(id), "x": x, "y": 0, "width": 50, "height": 50,
                "route": Uuid::from_u128(99) })
        };
        let rights = json!({ "view": true, "edit": false, "control": false });
        let file = take(&json!({
            TAG: VERSION,
            "settings": {
                "min_go_interval": "soon", "panic_duration": 61, "cart_tile_size": "large",
                "osc_port": 53100, "osc_text_port": 53100,
                "hotkeys": { "go": { "key": "NOT ONE" }, "no_action": null },
                "osc_controls": { "go": "/a", "panic_all": "/a", "reset_all": "no slash" },
                "osc_access": { "no_passcode": rights, "passcodes": [
                    { "passcode": "12", "rights": rights }, { "passcode": "x", "rights": rights },
                ] },
                "cue_templates": { "memo": 3 },
                "audition": { "midi": "loud", "smell": "none", "video": "window" },
            },
            "network_patches": [{ "bad": true }],
            "stages": [{ "id": stage, "name": "S", "width": 100, "height": 100,
                "regions": [region(2, 0), region(3, 60)] }],
        }))
        .unwrap();
        let mut left = file.warnings.clone();
        left.sort();
        let mut wanted: Vec<_> = [
            "min_go_interval",
            "panic_duration",
            "osc_text_port",
            "hotkeys.go",
            "hotkeys.no_action",
            "osc_controls.panic_all",
            "osc_controls.reset_all",
            "osc_access.passcodes[1]",
            "cue_templates.memo",
            "audition.midi",
            "audition.smell",
            "network_patches[0]",
            "stages[0].regions[1]",
            "stages[0].regions[0].route",
        ]
        .map(words::left_out)
        .into();
        wanted.sort();
        assert_eq!(left, wanted);
        assert_eq!(file.settings["cart_tile_size"], "large");
        assert_eq!(file.settings["osc_controls"], json!({ "go": "/a" }));
        assert_eq!(file.settings["audition"], json!({ "video": "window" }));
        assert_eq!(file.network_patches.as_ref().map(Vec::len), Some(0));
        assert_eq!(file.stages.unwrap()[0].regions.len(), 1);
    }

    /// The defaults offer every group but those that hold only the workspace's own data.
    #[test]
    fn the_defaults_hold_every_setting_and_no_table() {
        let file = File::defaults();
        for group in Group::ALL {
            let data = matches!(group, Group::Network | Group::Video);
            assert_eq!(file.has(group), !data, "{group:?}");
            for key in group.keys() {
                assert!(file.settings.contains_key(*key), "{key}");
            }
        }
        assert!(file.patches.is_none());
    }
}
