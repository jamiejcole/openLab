// SPDX-License-Identifier: GPL-3.0-or-later

//! Live audio inputs behind the control loop (AUD-20, CT-02): which input devices the open
//! workspaces' Mic cues need, opening and closing them, what each audio input patch can read
//! (told to each workspace's cue engine as `Input::InputStatus`), and an input lost while its
//! cues play.
//!
//! Listing and opening an input device can block in the host's audio system, and a cpal stream
//! may not leave the thread that opened it, so the device calls run on one input thread
//! (`openlab-input`), which owns the streams and answers through the control inbox
//! ([`Inbox::Input`]); the control thread never calls the device layer. A device is opened at
//! the rate of the master clock with every input channel it has there (up to 64 read); each
//! Mic cue's voice takes a tap of the channels it plays, resampled to its output device's rate
//! and clock. A device that reports an error, stops calling back, leaves the list or is refused
//! microphone access is closed and reopened with the output devices' backoff.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Instant;

use crossbeam_channel::Sender;
use openlab_audio::{DeviceError, DeviceInfo, InputTaps, MicAccess, OpenErrorKind};
use openlab_core::protocol::{LogLevel, RuntimeChange, ServerMessage, WireWarning};
use openlab_core::{
    CueId, CueKind, Input, InputDevice, InputDeviceEntry, InputPatchId, InputResolution,
    MAX_INPUT_CHANNEL, MAX_INPUT_DEVICE_NAME, MAX_INPUT_DEVICES, MicrophoneAccess, RunId,
    SampleTime,
};

use super::devices::{
    DEVICE_JOB_TIMEOUT, DEVICE_POLL, STALL_LOSS_MIN, STALL_MAX_GAP, STALL_MIN_SAMPLES,
    STALL_WARN_MIN, WallClock, backoff, system_clock,
};
use super::{Control, DocCx, DocId, Inbox, device_notice};

/// Device lists in a row an open input may be missing from before it is lost (one alone, when
/// it has not called back since the list before).
const MISSED_LISTS: u32 = 2;

/// The engine's block as a tap's cushion is sized: at least a frame, at most what its ring is
/// sized for.
fn block_frames(block: u64) -> usize {
    usize::try_from(block)
        .unwrap_or(usize::MAX)
        .clamp(1, openlab_audio::MAX_CALLBACK_FRAMES)
}

/// Which audio inputs the control loop uses.
#[derive(Clone, Debug, Default)]
pub enum InputConfig {
    /// None (the offline renderer, tests that do not use inputs): every Mic cue's input reads
    /// as not connected.
    #[default]
    Off,
    /// The machine's.
    System,
    /// Test support: virtual input devices the test plugs, feeds and pulls.
    #[cfg(feature = "test-support")]
    Virtual(virtual_input::VirtualInputs),
}

/// What the input thread uses to reach the host's audio system: cpal, or a stand-in in tests.
/// Every call may block.
pub trait InputLayer: Send {
    /// The input devices, the system's default input's name and this process's microphone
    /// access.
    fn survey(&mut self) -> Survey;
    /// Opens `device` at `rate` with all its input channels there, and starts it. The layer
    /// keeps the stream until [`Self::close`].
    fn open(&mut self, device: &DeviceInfo, rate: u32) -> Result<Opened, DeviceError>;
    /// Stops and drops the stream of the device named `name`, if open.
    fn close(&mut self, name: &str);
}

/// What one survey of the inputs found.
#[derive(Clone, Debug)]
pub struct Survey {
    pub devices: Result<Vec<DeviceInfo>, DeviceError>,
    pub default: Option<String>,
    pub access: MicAccess,
}

/// An input stream the layer opened.
#[derive(Clone)]
pub struct Opened {
    pub taps: InputTaps,
    pub channels: u16,
}

enum Job {
    Survey,
    Open { device: DeviceInfo, rate: u32 },
    Close { name: String },
}

/// The input thread's answer through the control inbox.
pub enum InputAnswer {
    Surveyed(Survey),
    Opened {
        name: String,
        result: Result<Opened, DeviceError>,
    },
    Closed,
}

impl std::fmt::Debug for InputAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surveyed(s) => f.debug_tuple("Surveyed").field(s).finish(),
            Self::Opened { name, result } => f
                .debug_struct("Opened")
                .field("name", name)
                .field("ok", &result.is_ok())
                .finish(),
            Self::Closed => f.write_str("Closed"),
        }
    }
}

/// The cpal input layer.
#[derive(Default)]
struct CpalInputs {
    streams: BTreeMap<String, openlab_audio::InputStream>,
}

impl InputLayer for CpalInputs {
    fn survey(&mut self) -> Survey {
        let devices = openlab_audio::input_devices();
        let default = devices
            .as_ref()
            .ok()
            .and_then(|d| d.iter().find(|d| d.is_default))
            .map(|d| d.name.clone());
        Survey {
            devices,
            default,
            access: openlab_audio::mic_access(),
        }
    }

    fn open(&mut self, device: &DeviceInfo, rate: u32) -> Result<Opened, DeviceError> {
        self.streams.remove(&device.name);
        let stream = openlab_audio::open_input(&openlab_audio::InputRequest {
            device_id: device.id.clone(),
            sample_rate: rate,
            buffer_frames: None,
        })?;
        // The channels a Mic cue can read: a wider device's first ones.
        let taps = stream.taps();
        let opened = Opened {
            channels: taps.channels(),
            taps,
        };
        self.streams.insert(device.name.clone(), stream);
        Ok(opened)
    }

    fn close(&mut self, name: &str) {
        self.streams.remove(name);
    }
}

/// A layer with no input devices ([`InputConfig::Off`]).
struct NoInputs;

impl InputLayer for NoInputs {
    fn survey(&mut self) -> Survey {
        Survey {
            devices: Ok(Vec::new()),
            default: None,
            access: MicAccess::Granted,
        }
    }

    fn open(&mut self, _: &DeviceInfo, _: u32) -> Result<Opened, DeviceError> {
        Err(DeviceError {
            kind: OpenErrorKind::NotFound,
            message: "this engine reads no audio inputs".into(),
        })
    }

    fn close(&mut self, _: &str) {}
}

fn panicked(what: &str) -> DeviceError {
    DeviceError {
        kind: OpenErrorKind::Backend,
        message: format!("the input layer panicked during {what}"),
    }
}

fn worker(
    mut layer: Box<dyn InputLayer>,
    jobs: &crossbeam_channel::Receiver<Job>,
    inbox: &Sender<Inbox>,
) {
    while let Ok(job) = jobs.recv() {
        let answer = match job {
            Job::Survey => catch_unwind(AssertUnwindSafe(|| layer.survey()))
                .map(InputAnswer::Surveyed)
                .unwrap_or_else(|_| {
                    InputAnswer::Surveyed(Survey {
                        devices: Err(panicked("a survey")),
                        default: None,
                        access: MicAccess::Granted,
                    })
                }),
            Job::Open { device, rate } => {
                let result = catch_unwind(AssertUnwindSafe(|| layer.open(&device, rate)))
                    .unwrap_or_else(|_| Err(panicked("an open")));
                InputAnswer::Opened {
                    name: device.name,
                    result,
                }
            }
            Job::Close { name } => {
                let _ = catch_unwind(AssertUnwindSafe(|| layer.close(&name)));
                InputAnswer::Closed
            }
        };
        if inbox.send(Inbox::Input(answer)).is_err() {
            return;
        }
    }
}

/// An open input device, as voices read it.
#[derive(Clone)]
pub struct OpenInput {
    pub taps: InputTaps,
    pub channels: u16,
    /// The rate it runs at: the master clock's when it was opened.
    pub rate: u32,
}

/// The open input devices by name, and the system's default input: what a Mic cue's voice
/// takes its tap from.
#[derive(Clone, Default)]
pub struct InputTable {
    default: Option<String>,
    open: BTreeMap<String, OpenInput>,
    /// The engine's block, in frames: what a live voice's ring holds a cushion for, beside
    /// the input's callback (see [`openlab_audio::InputTaps::set_block`]).
    block: usize,
}

impl InputTable {
    /// The engine's block is now `block` frames: every open input's taps hold a cushion for it.
    pub(super) fn set_block(&mut self, block: u64) {
        self.block = block_frames(block);
        for open in self.open.values() {
            open.taps.set_block(self.block);
        }
    }

    /// The device `device` reads now and its open stream, if open.
    pub fn get(&self, device: &InputDevice) -> Option<(&str, &OpenInput)> {
        let name = device.resolve(self.default.as_deref())?;
        self.open.get_key_value(name).map(|(n, o)| (n.as_str(), o))
    }
}

/// Where one wanted device is.
#[derive(Clone, Debug)]
enum DevState {
    /// An open job is on its way: the opens before it since the device last stayed up, the list
    /// read it went by, and whether the one try at once of this outage was used.
    Opening {
        attempt: u32,
        survey: u64,
        at_once_used: bool,
    },
    /// Open; `callbacks` as of `seen` (the stall check: `samples` ticks have watched it since
    /// at their usual pace, the last at `sampled`); `listed_callbacks` as of the last device
    /// list, which `missing` lists in a row have left it out of.
    Open {
        callbacks: u64,
        seen: Instant,
        sampled: Instant,
        samples: u32,
        opened: Instant,
        listed_callbacks: u64,
        missing: u32,
        /// Opens up to this one since it last stayed up.
        attempt: u32,
    },
    /// Cannot be read now: why, and when it may be tried again (`attempt` sizes the backoff).
    Down {
        why: Down,
        retry_at: Instant,
        attempt: u32,
        /// It was not there: it is tried as soon as a list read later than this one names it.
        back_after: Option<u64>,
        /// The last list read lacked it.
        was_away: bool,
        at_once_used: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Down {
    Missing,
    Denied,
    Unusable(String),
}

/// The engine's inputs: the input thread, what it last surveyed, each wanted device's state.
pub(super) struct Inputs {
    jobs: Sender<Job>,
    /// Jobs sent and not answered yet, and since when the oldest has waited.
    busy: usize,
    busy_since: Option<Instant>,
    stuck_logged: bool,
    surveying: bool,
    next_survey: Instant,
    survey: Option<Survey>,
    /// List reads taken in.
    surveys: u64,
    states: BTreeMap<String, DevState>,
    pub(super) table: InputTable,
    /// What each doc's cue engine was last told of each input patch.
    told: BTreeMap<(DocId, InputPatchId), InputResolution>,
    wall: WallClock,
    /// Bumped by a test's virtual devices when they change, for a survey without waiting.
    rescan: Arc<AtomicU64>,
    rescanned: u64,
    /// Each open device's input counts as last logged: dropped, overflowed, refused, leaked.
    counted: BTreeMap<String, [u64; 5]>,
}

impl Inputs {
    pub(super) fn start(config: &InputConfig, inbox: Sender<Inbox>, block: u64) -> Self {
        let (wall, rescan, layer): (WallClock, Arc<AtomicU64>, Box<dyn InputLayer>) = match config {
            InputConfig::Off => (system_clock(), Arc::default(), Box::new(NoInputs)),
            InputConfig::System => (
                system_clock(),
                Arc::default(),
                Box::new(CpalInputs::default()),
            ),
            #[cfg(feature = "test-support")]
            InputConfig::Virtual(v) => (v.clock(), v.rescan(), Box::new(v.clone())),
        };
        let (jobs, rx) = crossbeam_channel::unbounded();
        // No thread: every job stays unanswered, and the watchdog reports inputs as unusable.
        let _ = thread::Builder::new()
            .name("openlab-input".into())
            .spawn(move || worker(layer, &rx, &inbox));
        let now = wall();
        Self {
            jobs,
            busy: 0,
            busy_since: None,
            stuck_logged: false,
            surveying: false,
            next_survey: now,
            survey: None,
            surveys: 0,
            states: BTreeMap::new(),
            table: InputTable {
                block: block_frames(block),
                ..InputTable::default()
            },
            told: BTreeMap::new(),
            wall,
            rescan,
            rescanned: 0,
            counted: BTreeMap::new(),
        }
    }

    fn send(&mut self, job: Job) {
        if self.jobs.send(job).is_ok() {
            self.busy += 1;
            self.busy_since.get_or_insert_with(|| (self.wall)());
        }
    }

    /// Jobs handed to the input thread and not answered yet (the offline driver waits for none).
    pub(super) fn busy(&self) -> usize {
        self.busy
    }

    fn answered(&mut self) {
        self.busy = self.busy.saturating_sub(1);
        self.busy_since = (self.busy > 0).then(|| (self.wall)());
        self.stuck_logged = false;
    }

    /// The devices the last survey listed and the microphone access, as the protocol carries
    /// them (empty until the first survey).
    pub(super) fn listed_entries(&self) -> (Vec<InputDeviceEntry>, MicrophoneAccess) {
        let Some(survey) = &self.survey else {
            return (Vec::new(), MicrophoneAccess::Granted);
        };
        let devices = survey.devices.as_ref().map_or(Vec::new(), |d| {
            d.iter()
                .take(MAX_INPUT_DEVICES)
                .map(|d| InputDeviceEntry {
                    name: cut_name(&d.name),
                    channels: d
                        .configs
                        .iter()
                        .map(|c| c.channels)
                        .max()
                        .unwrap_or(0)
                        .min(MAX_INPUT_CHANNEL),
                    is_default: d.is_default,
                })
                .collect()
        });
        let access = match survey.access {
            MicAccess::Granted => MicrophoneAccess::Granted,
            MicAccess::Undetermined => MicrophoneAccess::Undetermined,
            MicAccess::Denied => MicrophoneAccess::Denied,
        };
        (devices, access)
    }

    /// A new workspace's input patches: one per input device listed, named after it and reading
    /// it (QLab 5 manual p. 107); none before the first survey.
    pub(super) fn default_patches(&self) -> Vec<openlab_core::InputPatch> {
        let (devices, _) = self.listed_entries();
        devices
            .into_iter()
            .filter(|d| d.channels > 0 && !d.name.is_empty())
            .take(openlab_core::MAX_INPUT_PATCHES)
            .map(|d| openlab_core::InputPatch {
                id: InputPatchId(super::docs::random_id()),
                name: d.name.clone(),
                device: InputDevice::Named { name: d.name },
            })
            .filter(|p| openlab_core::input_device_problem(&p.device).is_none())
            .collect()
    }

    /// Allocations the open inputs' callbacks made (debug builds count them).
    pub(super) fn alloc_violations(&self) -> u64 {
        self.table
            .open
            .values()
            .map(|o| o.taps.monitor().alloc_violations())
            .fold(0, u64::saturating_add)
    }

    /// Whether `name` is in the last survey's list.
    fn listed(&self, name: &str) -> Option<&DeviceInfo> {
        let devices = self.survey.as_ref()?.devices.as_ref().ok()?;
        devices.iter().find(|d| d.name == name)
    }

    /// Counts, for each open device, the lists in a row that left it out: a device the new
    /// list `survey` misses counts as gone at once if it has not called back since the last
    /// list, else only when the next list misses it too (one read can miss a device the host
    /// is reconfiguring), as for the output devices.
    fn count_missing(&mut self, survey: &Survey) {
        let Ok(devices) = &survey.devices else { return };
        self.surveys += 1;
        for (name, state) in &mut self.states {
            // Away: once it is back it is a new start, and its first tries come quickly.
            if let DevState::Down {
                attempt,
                back_after,
                was_away,
                at_once_used,
                ..
            } = state
                && !devices.iter().any(|d| &d.name == name)
            {
                (*attempt, *back_after) = (0, Some(self.surveys));
                (*was_away, *at_once_used) = (true, false);
            }
            let DevState::Open {
                listed_callbacks,
                missing,
                ..
            } = state
            else {
                continue;
            };
            let callbacks = self
                .table
                .open
                .get(name)
                .map_or(*listed_callbacks, |o| o.taps.monitor().callbacks());
            let stalled = callbacks == *listed_callbacks;
            *listed_callbacks = callbacks;
            if devices.iter().any(|d| &d.name == name) {
                *missing = 0;
            } else {
                *missing = if stalled {
                    MISSED_LISTS
                } else {
                    missing.saturating_add(1)
                };
            }
        }
    }

    fn denied(&self) -> bool {
        self.survey
            .as_ref()
            .is_some_and(|s| s.access == MicAccess::Denied)
    }

    /// What a patch reading `device` can read now, or `None` while that is not known yet (no
    /// survey, or its open is on its way): nothing is told then.
    fn resolution(&self, device: &InputDevice) -> Option<InputResolution> {
        let survey = self.survey.as_ref()?;
        let Some(name) = device.resolve(survey.default.as_deref()) else {
            return Some(InputResolution::NoDevice);
        };
        let device = name.to_owned();
        match self.states.get(name)? {
            DevState::Opening { .. } => None,
            DevState::Open { .. } => {
                let channels = self.table.open.get(name).map_or(0, |o| o.channels);
                Some(InputResolution::Available { device, channels })
            }
            // Gone from the list, whatever made it fail first.
            DevState::Down { why, .. } if *why != Down::Denied && self.listed(name).is_none() => {
                Some(InputResolution::DeviceMissing { device })
            }
            DevState::Down { why, .. } => Some(match why {
                Down::Missing => InputResolution::DeviceMissing { device },
                Down::Denied => InputResolution::PermissionDenied { device },
                Down::Unusable(reason) => InputResolution::Unusable {
                    device,
                    reason: reason.clone(),
                },
            }),
        }
    }
}

/// The input patches a doc's Mic cues name, read from its cues once an edit: every wake asks, and
/// a look at each cue of a large show would be most of what an idle one costs.
#[derive(Default)]
pub(super) struct MicPatches {
    /// The model's edit count they were read at.
    at: Option<u64>,
    patches: BTreeSet<InputPatchId>,
    /// Reads so far (a cost measure for tests).
    pub(super) reads: u64,
}

impl MicPatches {
    /// Those of `model` as it is now.
    fn of(&mut self, model: &super::model::DocModel) -> &BTreeSet<InputPatchId> {
        if self.at != Some(model.edits()) {
            self.at = Some(model.edits());
            self.reads = self.reads.saturating_add(1);
            let named = model.ws().cues().filter_map(|cue| match &cue.kind {
                CueKind::Mic { input_patch, .. } => *input_patch,
                _ => None,
            });
            self.patches = named.collect();
        }
        &self.patches
    }
}

/// The input devices a doc needs: of the patches its Mic cues read (`patches`, resolved against
/// `default`), and of the patches its cue lists read LTC from.
fn wanted_by(
    ws: &openlab_core::Workspace,
    default: Option<&str>,
    patches: &BTreeSet<InputPatchId>,
    names: &mut BTreeSet<String>,
) {
    for p in ws.input_patches.iter().filter(|p| patches.contains(&p.id)) {
        if let Some(name) = p.device.resolve(default) {
            names.insert(name.to_owned());
        }
    }
    for list in &ws.cue_lists {
        let sync = &list.timecode;
        if sync.follows()
            && sync.kind == openlab_core::TimecodeKind::Ltc
            && let Some(p) = (ws.input_patches.iter()).find(|p| Some(p.id) == sync.input_patch)
            && let Some(name) = p.device.resolve(default)
        {
            names.insert(name.to_owned());
        }
    }
}

impl Control {
    /// Once a tick: surveys the inputs every device poll, opens the devices the docs' Mic cues
    /// need, closes the ones none needs, notices a device lost or stalled, and tells each doc
    /// what its input patches can read.
    pub(super) fn inputs_tick(&mut self) {
        let now = (self.eng.inputs.wall)();
        let inputs = &mut self.eng.inputs;
        let rescan = inputs.rescan.load(Ordering::Relaxed);
        if !inputs.surveying && (now >= inputs.next_survey || rescan != inputs.rescanned) {
            inputs.rescanned = rescan;
            inputs.surveying = true;
            inputs.next_survey = now + DEVICE_POLL;
            inputs.send(Job::Survey);
        }
        if let Some(since) = inputs.busy_since
            && now.saturating_duration_since(since) >= DEVICE_JOB_TIMEOUT
            && !inputs.stuck_logged
        {
            inputs.stuck_logged = true;
            let text = format!(
                "the audio input thread has not answered for {} s: Mic cues may not play \
                 until it does",
                DEVICE_JOB_TIMEOUT.as_secs()
            );
            self.eng.log_device(LogLevel::Error, text);
        }
        if self.eng.inputs.survey.is_none() {
            return;
        }
        let default = self
            .eng
            .inputs
            .survey
            .as_ref()
            .and_then(|s| s.default.clone());
        self.eng.inputs.table.default.clone_from(&default);
        let mut wanted = BTreeSet::new();
        let mut patches: BTreeSet<InputPatchId> = BTreeSet::new();
        for doc in &mut self.docs {
            let named = doc.mic_patches.of(&doc.model);
            wanted_by(doc.model.ws(), default.as_deref(), named, &mut wanted);
            patches.extend(named);
        }
        // Lost, stalled or refused devices first: they close, and are reopened below when due.
        let denied = self.eng.inputs.denied();
        let mut lost: Vec<(String, String, Option<Down>)> = Vec::new();
        for (name, state) in &mut self.eng.inputs.states {
            let DevState::Open {
                callbacks,
                seen,
                sampled,
                samples,
                opened,
                missing,
                ..
            } = state
            else {
                continue;
            };
            let Some(open) = self.eng.inputs.table.open.get(name) else {
                continue;
            };
            let monitor = open.taps.monitor();
            let now_callbacks = monitor.callbacks();
            let gap = now.saturating_duration_since(*sampled);
            *sampled = now;
            if now_callbacks != *callbacks {
                (*callbacks, *seen, *samples) = (now_callbacks, now, 0);
            } else if gap > STALL_MAX_GAP.max(STALL_WARN_MIN / 8) {
                // The control thread was not watching (the process frozen, a thread starved):
                // no evidence of silence, as the outputs' watchdog has it.
                (*seen, *samples) = (now, 0);
            } else {
                *samples = samples.saturating_add(1);
            }
            let why = if denied {
                // Access refused after it opened (the system's prompt answered no, or the
                // setting changed): what it delivers now is silence.
                Some((
                    "microphone access was refused".to_owned(),
                    Some(Down::Denied),
                ))
            } else if monitor.needs_reopen() {
                Some(("it reported an error".to_owned(), None))
            } else if *missing >= MISSED_LISTS {
                Some(("it is no longer connected".to_owned(), None))
            } else if now.saturating_duration_since(*seen) >= STALL_LOSS_MIN
                && *samples >= STALL_MIN_SAMPLES
                && now.saturating_duration_since(*opened) >= STALL_LOSS_MIN
            {
                Some(("it stopped delivering audio".to_owned(), None))
            } else {
                None
            };
            if let Some((why, down)) = why {
                lost.push((name.clone(), why, down));
            }
        }
        for (name, why, down) in lost {
            let down = down.unwrap_or_else(|| {
                if self.eng.inputs.listed(&name).is_none() {
                    Down::Missing
                } else {
                    Down::Unusable(why.clone())
                }
            });
            self.input_lost(&name, &why, down, now);
        }
        // Wanted devices not open: opened when listed and due.
        let names: Vec<String> = wanted.iter().cloned().collect();
        for name in names {
            let inputs = &mut self.eng.inputs;
            let (due, attempt, at_once_used) = match inputs.states.get(&name) {
                None => (true, 0, false),
                Some(DevState::Down {
                    retry_at,
                    attempt,
                    back_after,
                    was_away,
                    at_once_used,
                    ..
                }) => {
                    let back = back_after.is_some_and(|n| inputs.surveys > n)
                        && inputs.listed(&name).is_some();
                    // One a list lacked is tried because it is back, which uses nothing up.
                    let used = *at_once_used || (back && !*was_away);
                    (now >= *retry_at || back, *attempt, used)
                }
                Some(_) => (false, 0, false),
            };
            if !due {
                continue;
            }
            let survey = inputs.surveys;
            // Looked at again, not opened: that counts as no try.
            let down = |why, back_after: Option<u64>| DevState::Down {
                why,
                retry_at: now + backoff(0),
                attempt: 0,
                was_away: back_after.is_some(),
                back_after,
                at_once_used: false,
            };
            if inputs.denied() {
                inputs.states.insert(name, down(Down::Denied, None));
                continue;
            }
            let Some(device) = inputs.listed(&name).cloned() else {
                inputs
                    .states
                    .insert(name, down(Down::Missing, Some(survey)));
                continue;
            };
            let opening = DevState::Opening {
                attempt,
                survey,
                at_once_used,
            };
            inputs.states.insert(name, opening);
            let rate = self.eng.rate.get();
            inputs.send(Job::Open { device, rate });
        }
        // Devices no workspace needs any more.
        let unwanted: Vec<String> = self
            .eng
            .inputs
            .states
            .keys()
            .filter(|n| !wanted.contains(*n))
            .cloned()
            .collect();
        for name in unwanted {
            let inputs = &mut self.eng.inputs;
            if matches!(inputs.states.remove(&name), Some(DevState::Open { .. }))
                && let Some(open) = inputs.table.open.remove(&name)
            {
                open.taps.collect();
                inputs.send(Job::Close { name });
            }
        }
        self.tell_inputs();
    }

    /// Tells each doc's cue engine what each of its input patches can read, where it changed.
    fn tell_inputs(&mut self) {
        let mut told = std::mem::take(&mut self.eng.inputs.told);
        let inputs = &self.eng.inputs;
        let mut changes: Vec<(usize, InputPatchId, InputResolution)> = Vec::new();
        for (i, doc) in self.docs.iter().enumerate() {
            for patch in &doc.model.ws().input_patches {
                let Some(resolution) = inputs.resolution(&patch.device) else {
                    continue;
                };
                if told.get(&(doc.id, patch.id)) != Some(&resolution) {
                    told.insert((doc.id, patch.id), resolution.clone());
                    changes.push((i, patch.id, resolution));
                }
            }
        }
        let open: BTreeSet<DocId> = self.docs.iter().map(|d| d.id).collect();
        told.retain(|(doc, _), _| open.contains(doc));
        self.eng.inputs.told = told;
        for (i, patch, resolution) in changes {
            let Some(doc) = self.docs.get_mut(i) else {
                continue;
            };
            doc.warnings_dirty = true;
            let mut cx = DocCx {
                eng: &mut self.eng,
                doc,
            };
            let now = cx.now();
            cx.feed(Input::InputStatus { patch, resolution }, now);
        }
    }

    /// `name` was lost (`why`): its stream closes, its Mic cues that play stop as on a lost
    /// output device, and it is tried again after the backoff.
    fn input_lost(&mut self, name: &str, why: &str, down: Down, now: Instant) {
        let inputs = &mut self.eng.inputs;
        let attempt = match inputs.states.get(name) {
            Some(DevState::Open {
                opened, attempt, ..
            }) if now.saturating_duration_since(*opened) < super::devices::STABLE_UP => *attempt,
            _ => 0,
        };
        let back_after = inputs.listed(name).is_none().then_some(inputs.surveys);
        inputs.states.insert(
            name.to_owned(),
            DevState::Down {
                why: down,
                retry_at: now + backoff(attempt),
                attempt: attempt.saturating_add(1),
                was_away: back_after.is_some(),
                back_after,
                at_once_used: false,
            },
        );
        if let Some(open) = inputs.table.open.remove(name) {
            open.taps.collect();
        }
        inputs.send(Job::Close {
            name: name.to_owned(),
        });
        self.eng.log_device(
            LogLevel::Error,
            format!("audio input \"{name}\" was lost ({why}); reopening it"),
        );
        let name = name.to_owned();
        self.each_doc(|cx| cx.fail_live(&name));
    }

    /// The input thread answered.
    pub(super) fn input_answer(&mut self, answer: InputAnswer) {
        let now = (self.eng.inputs.wall)();
        let inputs = &mut self.eng.inputs;
        inputs.answered();
        match answer {
            InputAnswer::Surveyed(survey) => {
                inputs.surveying = false;
                if let Err(e) = &survey.devices {
                    let text = format!("the audio inputs could not be listed: {e}");
                    self.eng.log_device(LogLevel::Warn, text);
                }
                self.log_input_counts();
                // A list that could not be read is no news: the devices, default and access
                // stay as last read.
                if survey.devices.is_err() && self.eng.inputs.survey.is_some() {
                    self.after_input_answer();
                    return;
                }
                self.eng.inputs.count_missing(&survey);
                // Access given since it was refused: every device is tried again now.
                let was_denied = self.eng.inputs.denied();
                let before = self.eng.inputs.listed_entries();
                let first = self.eng.inputs.survey.is_none();
                self.eng.inputs.survey = Some(survey);
                let now_listed = self.eng.inputs.listed_entries();
                if first || now_listed != before {
                    let (devices, access) = now_listed;
                    self.eng
                        .out
                        .send(None, ServerMessage::InputDevices { devices, access });
                }
                if was_denied && !self.eng.inputs.denied() {
                    self.eng.inputs.states.retain(|_, s| {
                        !matches!(
                            s,
                            DevState::Down {
                                why: Down::Denied,
                                ..
                            }
                        )
                    });
                }
            }
            InputAnswer::Opened { name, result } => {
                let Some(&DevState::Opening {
                    attempt,
                    survey,
                    at_once_used,
                }) = inputs.states.get(&name)
                else {
                    // No longer wanted, or lost meanwhile: let it go.
                    if result.is_ok() {
                        inputs.send(Job::Close { name });
                    }
                    return;
                };
                match result {
                    Ok(opened) => {
                        // A Mic cue's effects are built for the channels and rate it gives.
                        for doc in &mut self.docs {
                            doc.primes_dirty = true;
                        }
                        let callbacks = opened.taps.monitor().callbacks();
                        opened.taps.set_block(inputs.table.block);
                        inputs.table.open.insert(
                            name.clone(),
                            OpenInput {
                                taps: opened.taps,
                                channels: opened.channels,
                                rate: self.eng.rate.get(),
                            },
                        );
                        inputs.states.insert(
                            name,
                            DevState::Open {
                                callbacks,
                                seen: now,
                                sampled: now,
                                samples: 0,
                                opened: now,
                                listed_callbacks: callbacks,
                                missing: 0,
                                attempt: attempt.saturating_add(1),
                            },
                        );
                    }
                    Err(e) => {
                        let why = match e.kind {
                            OpenErrorKind::PermissionDenied => Down::Denied,
                            OpenErrorKind::NotFound => Down::Missing,
                            _ => Down::Unusable(e.message.clone()),
                        };
                        // Listed, but the open did not find it: it may have been out when that
                        // looked, so the next list that names it has it tried at once. Once in an
                        // outage: a device listed that never opens waits as any other does.
                        let look_again = why == Down::Missing && !at_once_used;
                        inputs.states.insert(
                            name.clone(),
                            DevState::Down {
                                why,
                                retry_at: now + backoff(attempt),
                                attempt: attempt.saturating_add(1),
                                back_after: look_again.then_some(survey),
                                was_away: false,
                                at_once_used,
                            },
                        );
                        self.eng.log_device(
                            LogLevel::Warn,
                            format!("audio input \"{name}\" could not be opened: {e}"),
                        );
                    }
                }
            }
            InputAnswer::Closed => {}
        }
        self.after_input_answer();
    }

    fn after_input_answer(&mut self) {
        self.inputs_tick();
        // A Mic cue whose input was edited to this one while it played moves to it now.
        self.each_doc(|cx| {
            let now = cx.now();
            for input in cx.follow_inputs(now) {
                cx.feed(input, now);
            }
        });
    }

    /// Logs what each open input lost since the last survey: frames dropped to keep the delay
    /// bounded (its clock runs faster than the output's), and what should never happen (a ring
    /// with no room, a tap refused or leaked).
    fn log_input_counts(&mut self) {
        let inputs = &mut self.eng.inputs;
        let mut lines = Vec::new();
        inputs
            .counted
            .retain(|name, _| inputs.table.open.contains_key(name));
        for (name, open) in &inputs.table.open {
            let m = open.taps.input_monitor();
            let now = [
                m.dropped_frames(),
                m.repeated_frames(),
                m.overflow_frames(),
                m.refused_taps(),
                m.leaked_taps(),
            ];
            let was = inputs.counted.insert(name.clone(), now).unwrap_or([0; 5]);
            let mut d = [0u64; 5];
            for (d, (now, was)) in d.iter_mut().zip(now.iter().zip(was)) {
                *d = now.saturating_sub(was);
            }
            let [dropped, repeated, overflowed, refused, leaked] = d;
            // Drift the resampling follows is not told: only a clock further off than it can
            // follow, which Mic cues hear as a skip or a stutter.
            if dropped + repeated > 0 {
                lines.push((
                    LogLevel::Warn,
                    format!(
                        "audio input \"{name}\": its clock is further from the output's than \
                         Mic cues can follow ({} ppm at most): {dropped} frames dropped, \
                         {repeated} played twice",
                        (openlab_audio::MAX_CORRECTION * 1e6).round()
                    ),
                ));
            }
            if overflowed + refused + leaked > 0 {
                lines.push((
                    LogLevel::Warn,
                    format!(
                        "audio input \"{name}\": {} frames found no room, {} Mic voices found \
                         no tap, {} taps were not freed",
                        overflowed, refused, leaked
                    ),
                ));
            }
        }
        for (level, line) in lines {
            self.eng.log_device(level, line);
        }
    }

    /// Test support: whether the input thread has answered everything asked of it.
    pub fn inputs_settled(&self) -> bool {
        self.eng.inputs.busy() == 0 && self.eng.inputs.survey.is_some()
    }
}

impl DocCx<'_> {
    /// Workspace warnings for the inputs this doc's Mic cues read that cannot be read now: not
    /// connected, refused by the system's privacy settings, or failing (each once).
    pub(super) fn input_warnings(&mut self, list: &mut Vec<WireWarning>) {
        let patches = self.doc.mic_patches.of(&self.doc.model);
        let ws = self.doc.model.ws();
        let inputs = &self.eng.inputs;
        let mut told = BTreeSet::new();
        for patch in ws.input_patches.iter().filter(|p| patches.contains(&p.id)) {
            let Some(resolution) = inputs.resolution(&patch.device) else {
                continue;
            };
            let (code, text, device) = match resolution {
                InputResolution::DeviceMissing { device } => (
                    "input_missing",
                    format!(
                        "audio input \"{device}\" is not connected: Mic cues reading it cannot \
                         play"
                    ),
                    device,
                ),
                InputResolution::PermissionDenied { device } => (
                    "microphone_denied",
                    "openLab may not use audio inputs: allow it in the system's privacy \
                     settings for the microphone, then GO plays Mic cues with no restart"
                        .to_owned(),
                    device,
                ),
                InputResolution::Unusable { device, reason } => (
                    "input_unusable",
                    format!("audio input \"{device}\" cannot be used ({reason})"),
                    device,
                ),
                InputResolution::Available { .. } | InputResolution::NoDevice => continue,
            };
            if told.insert((code, device.clone())) {
                list.push(device_notice(code, text, &device));
            }
        }
    }

    /// A Mic cue's voice whose cue now reads another input, or other channels of it (its input
    /// patch or channels edited, its patch's device changed), moves to them at once: returns
    /// `Input::DeviceMoved` for each, to feed. One whose input is opening plays on until it is
    /// open (the open follows again); one whose input cannot be read stops as on a lost input.
    pub(super) fn follow_inputs(&mut self, now: SampleTime) -> Vec<Input> {
        let mut moved = Vec::new();
        let mut lost: Vec<(CueId, RunId, String)> = Vec::new();
        let ws = self.doc.model.ws();
        let inputs = &self.eng.inputs;
        let shows = self.doc.voices.sounding();
        for (voice, cue, run) in shows.into_iter().chain(self.doc.auditions.sounding()) {
            let tap =
                (self.doc.voices.live_tap(voice)).or_else(|| self.doc.auditions.live_tap(voice));
            let Some((taps, first, channels)) = tap else {
                continue;
            };
            if !self.doc.model.holds_run(cue, run) {
                continue;
            }
            let Some(CueKind::Mic {
                input_patch,
                channels: want,
                first_channel,
                ..
            }) = ws.find_cue(cue).map(|c| &c.kind)
            else {
                continue;
            };
            let device = input_patch
                .and_then(|id| ws.input_patches.iter().find(|p| p.id == id))
                .map(|p| &p.device);
            let Some(device) = device else {
                lost.push((cue, run, "the cue has no input patch".to_owned()));
                continue;
            };
            let first_want = first_channel.saturating_sub(1);
            match inputs.table.get(device) {
                Some((name, open)) => {
                    let highest = u32::from(first_want) + u32::from(*want);
                    if highest > u32::from(open.channels) {
                        lost.push((
                            cue,
                            run,
                            format!(
                                "audio input \"{name}\" has {} channels, the cue reads up to \
                                 channel {highest}",
                                open.channels
                            ),
                        ));
                    } else if !open.taps.same_stream(taps)
                        || first != first_want
                        || channels != *want
                    {
                        moved.push(Input::DeviceMoved { cue, run });
                    }
                }
                None => match inputs.resolution(device) {
                    // Opening, or not surveyed yet: it plays on where it is meanwhile.
                    None => {}
                    Some(r) => lost.push((cue, run, unreadable(&r))),
                },
            }
        }
        if !lost.is_empty() {
            let runs: Vec<(CueId, RunId)> = lost.iter().map(|(c, r, _)| (*c, *r)).collect();
            self.fail_as_lost(&runs, now);
            for (cue, _, why) in lost {
                let text = format!("a Mic cue stopped: {why}");
                self.eng.log_device(LogLevel::Error, text.clone());
                self.runtime(vec![RuntimeChange::Warning {
                    warning: openlab_core::protocol::WireWarning::notice(
                        "input_lost",
                        text,
                        Some(cue),
                    ),
                }]);
            }
            self.doc.warnings_dirty = true;
        }
        moved
    }

    /// The runs of this doc's Mic cues reading input `name`, which was lost, fail as on a lost
    /// output device (the cue shows paused with its time frozen), with an `input_lost` notice.
    fn fail_live(&mut self, name: &str) {
        let ws = self.doc.model.ws();
        let default = self.eng.inputs.table.default.as_deref();
        let reads = |cue: CueId| {
            let Some(CueKind::Mic {
                input_patch: Some(id),
                ..
            }) = ws.find_cue(cue).map(|c| &c.kind)
            else {
                return false;
            };
            ws.input_patches
                .iter()
                .find(|p| p.id == *id)
                .and_then(|p| p.device.resolve(default))
                == Some(name)
        };
        let mut runs: Vec<(CueId, RunId)> = Vec::new();
        let shows = self.doc.voices.sounding();
        for (_, cue, run) in shows.into_iter().chain(self.doc.auditions.sounding()) {
            if self.doc.model.holds_run(cue, run) && reads(cue) && !runs.contains(&(cue, run)) {
                runs.push((cue, run));
            }
        }
        if runs.is_empty() {
            return;
        }
        let now: SampleTime = self.now();
        self.fail_as_lost(&runs, now);
        let text = format!(
            "{} Mic cue(s) reading audio input \"{name}\" stopped: the input was lost; they \
             start again with GO once it is back",
            runs.len()
        );
        self.runtime(vec![RuntimeChange::Warning {
            warning: device_notice("input_lost", text, name),
        }]);
        self.doc.warnings_dirty = true;
    }
}

/// `name` cut to what a show file stores, on a character boundary.
fn cut_name(name: &str) -> String {
    let mut end = name.len().min(MAX_INPUT_DEVICE_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default().to_owned()
}

/// Why an input cannot be read, for a notice.
fn unreadable(r: &InputResolution) -> String {
    match r {
        InputResolution::Available { device, .. } => {
            format!("audio input \"{device}\" is not open")
        }
        InputResolution::NoDevice => "its input patch has no device".to_owned(),
        InputResolution::DeviceMissing { device } => {
            format!("audio input \"{device}\" is not connected")
        }
        InputResolution::PermissionDenied { device } => {
            format!("openLab may not use the microphone (audio input \"{device}\")")
        }
        InputResolution::Unusable { device, reason } => {
            format!("audio input \"{device}\" cannot be used ({reason})")
        }
    }
}

#[cfg(feature = "test-support")]
pub mod virtual_input;
