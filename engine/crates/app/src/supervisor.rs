// SPDX-License-Identifier: GPL-3.0-or-later

//! Decides when to start the engine, when to end one started here that never answered, and when to
//! say that it is gone. No UI, threads or clock: the session thread tells it what happened and the
//! time.
//!
//! Show safety: an engine this app did not start is never ended while its process lives, however
//! it fails to answer: it may be playing a show another app run started. A refused, reset or
//! closed connection says no more than a slow `welcome` does (the engine itself closes
//! connections over its handshake limit, which any local program can fill), so after
//! [`PROBE_ATTEMPTS`] of any of them the operator is told and the app goes on trying. A dropped
//! connection is retried for as long as the engine's process lives; only once that is gone is it
//! an alarm and a new engine. The one engine ended is one started here that no connection has
//! reached (nothing is bound to it, so nothing plays on it) and that missed its start deadline.

use crate::processes::{EngineInfo, Processes};

/// Failed connection attempts before something is done about a live engine.
pub const PROBE_ATTEMPTS: u32 = 3;
/// How long an ended engine gets to be gone.
const END_WAIT: f64 = 5.0;
/// How long an engine that says it is stopping gets before the operator is told (it forces its own
/// exit 24 s after its shutdown began).
const STOPPING_WAIT: f64 = 25.0;
/// At most this many engine starts in [`SPAWN_WINDOW`] seconds (a crash loop is an alarm).
const MAX_SPAWNS: usize = 3;
const SPAWN_WINDOW: f64 = 60.0;
/// How long a started engine gets to write `engine.json`, and then again to answer: a cold start
/// on an old computer with a hard disk takes tens of seconds. Doubled for each engine in a row
/// that missed it.
const START_DEADLINE: f64 = 90.0;

/// Why a connection attempt, or a connection, ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkFailure {
    /// No readable `engine.json`.
    NoEngineFile,
    /// The engine says it is shutting down.
    Stopping,
    /// Refused or reset before the engine said anything.
    Transport(String),
    /// The socket opened and no `welcome` came in time.
    NoWelcome,
    /// The engine answered the hello with an error.
    Refused(String),
    /// The workspace this connection is bound to is closed, or is of an engine run that is gone:
    /// retrying cannot help.
    NoWorkspace,
    /// Another protocol version (the engine's, when it said): retrying cannot help.
    Version(Option<u32>),
    /// An open connection ended.
    Lost,
}

/// The app connection's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected(EngineInfo),
    Failed(LinkFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CannotStart {
    Version,
    /// Several in a row died at once.
    CrashLoop,
    /// The engine program is not where it should be.
    Missing,
    Spawn(String),
    /// An engine started here that missed its deadline could not be ended.
    Unkillable,
}

/// What the operator is told. All but `EngineStopped` are over once an engine answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alarm {
    /// The engine this app was connected to is gone. `crashed`: it left `engine.json` behind
    /// without saying it was stopping.
    EngineStopped {
        crashed: bool,
    },
    CannotStart(CannotStart),
    /// A live engine not started here does not answer: no `welcome`, or its connections refused,
    /// reset or closed. It is left alone (it may be playing) and the app goes on trying.
    NotResponding,
    /// The engine started here does not answer yet.
    NewEngineNotAnswering,
    /// The engine started here missed its deadline and is being replaced.
    StartTimedOut,
    /// A stopping engine has not exited; a new one starts once it has.
    StillStopping,
}

/// What [`Supervisor::observe`] and [`Supervisor::poll`] report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Alarm(Alarm),
    /// The app connection reached an engine run: the first, or a new one. `offer_recovery`: the
    /// run before it ended uncleanly, so its autosaves are worth offering.
    Ready {
        offer_recovery: bool,
    },
    /// For the app's log.
    Log(String),
}

struct Ending {
    pid: u32,
    until: f64,
}

struct Awaiting {
    pid: u32,
    since: f64,
    told: bool,
}

pub struct Supervisor<P> {
    processes: P,
    notices: Vec<Notice>,
    /// The engine of the last connection that reached `welcome`.
    last_run: Option<EngineInfo>,
    /// The process whose end was last handled (alarmed, or ended here).
    handled: Vec<u32>,
    /// The engine started here, until a connection reaches it.
    spawned: Option<u32>,
    spawned_at: f64,
    /// When `spawned` was first found in `engine.json` and failed to answer.
    unanswered_since: Option<f64>,
    unanswered_attempts: u32,
    start_timeouts: i32,
    spawn_times: Vec<f64>,
    /// Failed attempts on a live engine not started here, before the first connection.
    busy_attempts: u32,
    spawn_limit_told: bool,
    ending: Option<Ending>,
    awaiting: Option<Awaiting>,
    recovery_pending: bool,
    quitting: bool,
}

impl<P: Processes> Supervisor<P> {
    pub fn new(processes: P) -> Self {
        Self {
            processes,
            notices: Vec::new(),
            last_run: None,
            handled: Vec::new(),
            spawned: None,
            spawned_at: 0.0,
            unanswered_since: None,
            unanswered_attempts: 0,
            start_timeouts: 0,
            spawn_times: Vec::new(),
            busy_attempts: 0,
            spawn_limit_told: false,
            ending: None,
            awaiting: None,
            recovery_pending: false,
            quitting: false,
        }
    }

    pub fn processes(&mut self) -> &mut P {
        &mut self.processes
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    fn log(&mut self, text: String) {
        self.notices.push(Notice::Log(text));
    }

    fn alarm(&mut self, alarm: Alarm) {
        self.notices.push(Notice::Alarm(alarm));
    }

    /// At launch: starts an engine if none runs.
    pub fn start(&mut self, now: f64) {
        match self.processes.read_info() {
            Ok(info) if self.processes.is_engine(info.pid) => {
                if info.stopping {
                    self.await_stop(info.pid, now);
                } else {
                    self.log(format!("attaching to the engine with pid {}", info.pid));
                }
            }
            Ok(info) => {
                self.log(format!("the engine with pid {} is gone", info.pid));
                // Its file is left: it did not exit cleanly.
                self.recovery_pending = true;
                self.spawn_if_allowed(now);
            }
            Err(e) => {
                self.log(format!("no engine to attach to ({e:?})"));
                self.spawn_if_allowed(now);
            }
        }
    }

    /// The app connection changed state.
    pub fn observe(&mut self, link: &Link, now: f64) {
        match link {
            Link::Connecting => {}
            Link::Connected(run) => {
                let new_run = self.last_run.as_ref().map(|r| &r.token) != Some(&run.token);
                self.last_run = Some(run.clone());
                if self.spawned == Some(run.pid) {
                    self.spawned = None;
                }
                self.busy_attempts = 0;
                self.start_timeouts = 0;
                self.spawn_limit_told = false;
                if new_run {
                    let offer_recovery = std::mem::take(&mut self.recovery_pending);
                    self.notices.push(Notice::Ready { offer_recovery });
                }
            }
            Link::Failed(LinkFailure::Version(v)) => {
                self.log(format!("the engine speaks protocol version {v:?}"));
                self.alarm(Alarm::CannotStart(CannotStart::Version));
            }
            Link::Failed(failure) => self.evaluate(failure, now),
        }
    }

    /// Called a few times a second: the waits that no connection attempt ends.
    pub fn poll(&mut self, now: f64) {
        if let Some(ending) = &self.ending {
            let (pid, until) = (ending.pid, ending.until);
            if !self.processes.is_engine(pid) {
                self.ending = None;
                if !self.quitting {
                    self.spawn_if_allowed(now);
                }
            } else if now >= until {
                self.ending = None;
                self.log(format!("the engine with pid {pid} could not be ended"));
                self.alarm(Alarm::CannotStart(CannotStart::Unkillable));
            }
        }
        if let Some(awaiting) = &mut self.awaiting {
            let pid = awaiting.pid;
            if !self.processes.is_engine(pid) {
                self.awaiting = None;
                // Its shutdown wrote autosaves of unsaved workspaces, or was forced out before it
                // could: offer what there is either way.
                self.recovery_pending = true;
                if let Ok(info) = self.processes.read_info()
                    && self.processes.is_engine(info.pid)
                {
                    if info.stopping {
                        self.await_stop(info.pid, now);
                    }
                    return;
                }
                if let Some(s) = self.spawned
                    && self.processes.is_engine(s)
                {
                    return;
                }
                self.spawn_if_allowed(now);
            } else if !awaiting.told && now - awaiting.since >= STOPPING_WAIT {
                awaiting.told = true;
                self.alarm(Alarm::StillStopping);
            }
        }
    }

    /// The app is quitting: no engine is started any more, and the one started here that no
    /// connection reached is ended (it would otherwise run on with the audio device open). Any
    /// other is told by `goodbye`.
    pub fn quit(&mut self) {
        self.quitting = true;
        if let Some(pid) = self.spawned
            && self.processes.is_engine(pid)
        {
            self.log(format!("quitting: ending the engine {pid}, never reached"));
            self.processes.end(pid);
        }
    }

    fn evaluate(&mut self, failure: &LinkFailure, now: f64) {
        if self.quitting || self.ending.is_some() {
            return;
        }
        let info = self.processes.read_info().ok();
        let filed = info
            .clone()
            .filter(|info| self.processes.is_engine(info.pid));

        let Some(run) = self.last_run.clone() else {
            // It was still there, or its end not yet seen, when the app started: its file is left.
            self.recovery_pending |= info.is_some() && filed.is_none();
            self.evaluate_launch(filed, failure, now);
            return;
        };
        // An engine that is alive is only being reconnected to.
        if self.processes.is_engine(run.pid) {
            return;
        }
        if !self.handled.contains(&run.pid) {
            self.handled.push(run.pid);
            let crashed = info
                .as_ref()
                .is_some_and(|i| i.pid == run.pid && !i.stopping);
            self.recovery_pending = true;
            self.log(format!(
                "the engine with pid {} is gone ({})",
                run.pid,
                if crashed { "crashed" } else { "exited" }
            ));
            self.alarm(Alarm::EngineStopped { crashed });
        }
        if let Some(live) = filed {
            if live.stopping {
                self.await_stop(live.pid, now);
            } else if self.spawned == Some(live.pid) {
                self.spawned_did_not_answer(live.pid, failure, now);
            }
            return;
        }
        if self.still_starting(now) {
            return;
        }
        self.spawn_if_allowed(now);
    }

    /// Before the first connection: nothing is bound yet.
    fn evaluate_launch(&mut self, filed: Option<EngineInfo>, failure: &LinkFailure, now: f64) {
        let Some(live) = filed else {
            if !self.still_starting(now) {
                self.spawn_if_allowed(now);
            }
            return;
        };
        if live.stopping {
            self.await_stop(live.pid, now);
            return;
        }
        if self.spawned == Some(live.pid) {
            self.spawned_did_not_answer(live.pid, failure, now);
            return;
        }
        // Its process lives: busy, perhaps playing, never ended for it.
        if matches!(
            failure,
            LinkFailure::Transport(_) | LinkFailure::Lost | LinkFailure::NoWelcome
        ) {
            self.busy_attempts += 1;
            if self.busy_attempts == PROBE_ATTEMPTS {
                self.log(format!(
                    "the engine with pid {} does not answer ({failure:?}): left running",
                    live.pid
                ));
                self.alarm(Alarm::NotResponding);
            }
        }
    }

    fn end(&mut self, pid: u32, now: f64) {
        self.handled.push(pid);
        self.log(format!("ending the engine with pid {pid}"));
        self.processes.end(pid);
        self.ending = Some(Ending {
            pid,
            until: now + END_WAIT,
        });
    }

    /// Whether the engine started here is alive and has not written `engine.json` yet. One past
    /// its deadline is ended, and this still answers true: its replacement follows its end.
    fn still_starting(&mut self, now: f64) -> bool {
        let Some(pid) = self.spawned else {
            return false;
        };
        if !self.processes.is_engine(pid) {
            return false;
        }
        self.end_if_start_missed(pid, self.spawned_at, now);
        true
    }

    fn spawned_did_not_answer(&mut self, pid: u32, failure: &LinkFailure, now: f64) {
        let since = *self.unanswered_since.get_or_insert(now);
        if self.end_if_start_missed(pid, since, now) {
            return;
        }
        if matches!(failure, LinkFailure::NoEngineFile | LinkFailure::Stopping) {
            return;
        }
        self.unanswered_attempts += 1;
        if self.unanswered_attempts == PROBE_ATTEMPTS {
            self.alarm(Alarm::NewEngineNotAnswering);
        }
    }

    fn end_if_start_missed(&mut self, pid: u32, since: f64, now: f64) -> bool {
        let deadline = START_DEADLINE * 2f64.powi(self.start_timeouts.min(10));
        if now - since < deadline || self.handled.contains(&pid) {
            return false;
        }
        self.start_timeouts += 1;
        self.log(format!("the engine with pid {pid} missed its deadline"));
        self.alarm(Alarm::StartTimedOut);
        self.end(pid, now);
        true
    }

    fn spawn_if_allowed(&mut self, now: f64) {
        if self.quitting {
            return;
        }
        self.spawn_times.retain(|t| now - t < SPAWN_WINDOW);
        if self.spawn_times.len() >= MAX_SPAWNS {
            if !self.spawn_limit_told {
                self.spawn_limit_told = true;
                self.alarm(Alarm::CannotStart(CannotStart::CrashLoop));
            }
            return;
        }
        self.spawn_times.push(now);
        match self.processes.spawn() {
            Ok(pid) => {
                // A process id can come round again: this one is new.
                self.handled.retain(|p| *p != pid);
                self.spawned = Some(pid);
                self.spawned_at = now;
                self.unanswered_since = None;
                self.unanswered_attempts = 0;
                self.log(format!("started the engine, pid {pid}"));
            }
            Err(e) => {
                self.log(format!("could not start the engine: {e}"));
                let why = if e.kind() == std::io::ErrorKind::NotFound {
                    CannotStart::Missing
                } else {
                    CannotStart::Spawn(e.to_string())
                };
                self.alarm(Alarm::CannotStart(why));
            }
        }
    }

    fn await_stop(&mut self, pid: u32, now: f64) {
        if self.awaiting.is_none() && !self.quitting {
            self.log(format!("waiting for the engine with pid {pid} to stop"));
            self.awaiting = Some(Awaiting {
                pid,
                since: now,
                told: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io;

    use super::*;
    use crate::processes::InfoError;

    #[derive(Default)]
    struct Fake {
        file: Option<EngineInfo>,
        alive: HashSet<u32>,
        ended: Vec<u32>,
        next_pid: u32,
        refuse: Option<io::ErrorKind>,
    }

    impl Processes for Fake {
        fn read_info(&mut self) -> Result<EngineInfo, InfoError> {
            self.file.clone().ok_or(InfoError::Missing)
        }
        fn is_engine(&mut self, pid: u32) -> bool {
            self.alive.contains(&pid)
        }
        fn spawn(&mut self) -> io::Result<u32> {
            if let Some(kind) = self.refuse {
                return Err(kind.into());
            }
            self.next_pid += 1;
            self.alive.insert(self.next_pid);
            Ok(self.next_pid)
        }
        fn end(&mut self, pid: u32) {
            self.ended.push(pid);
            self.alive.remove(&pid);
        }
    }

    fn info(pid: u32) -> EngineInfo {
        EngineInfo {
            port: 1,
            token: format!("run {pid}"),
            pid,
            stopping: false,
        }
    }

    fn alarms(s: &mut Supervisor<Fake>) -> Vec<Alarm> {
        s.take_notices()
            .into_iter()
            .filter_map(|n| match n {
                Notice::Alarm(a) => Some(a),
                _ => None,
            })
            .collect()
    }

    fn refused() -> Link {
        Link::Failed(LinkFailure::Transport("refused".to_owned()))
    }

    /// An engine started and reached.
    fn connected() -> Supervisor<Fake> {
        let mut s = Supervisor::new(Fake::default());
        s.start(0.0);
        s.processes().file = Some(info(1));
        s.observe(&Link::Connected(info(1)), 1.0);
        let notices = s.take_notices();
        assert!(notices.contains(&Notice::Ready {
            offer_recovery: false
        }));
        s
    }

    #[test]
    fn a_crashed_engine_is_an_alarm_once_and_a_new_engine() {
        let mut s = connected();
        // Alive: only reconnected to, however often.
        for _ in 0..10 {
            s.observe(&refused(), 2.0);
        }
        assert!(alarms(&mut s).is_empty());
        assert!(s.processes().ended.is_empty());

        s.processes().alive.clear();
        s.observe(&Link::Failed(LinkFailure::Lost), 3.0);
        s.observe(&refused(), 3.5);
        assert_eq!(alarms(&mut s), [Alarm::EngineStopped { crashed: true }]);
        assert!(s.processes().alive.contains(&2));
        s.processes().file = Some(info(2));
        s.observe(&Link::Connected(info(2)), 4.0);
        assert!(s.take_notices().contains(&Notice::Ready {
            offer_recovery: true
        }));
        assert!(s.processes().ended.is_empty());
    }

    #[test]
    fn an_engine_that_dies_as_the_app_starts_leaves_work_to_recover() {
        let mut fake = Fake {
            file: Some(info(9)),
            next_pid: 9,
            ..Fake::default()
        };
        fake.alive.insert(9);
        let mut s = Supervisor::new(fake);
        s.start(0.0);
        s.processes().alive.clear();
        s.observe(&refused(), 1.0);
        s.processes().file = Some(info(10));
        s.observe(&Link::Connected(info(10)), 2.0);
        assert!(s.take_notices().contains(&Notice::Ready {
            offer_recovery: true
        }));
    }

    #[test]
    fn a_crash_loop_stops_starting_engines_and_says_so_once() {
        let mut s = connected();
        for i in 0..10 {
            s.processes().alive.clear();
            s.observe(&refused(), 2.0 + f64::from(i));
        }
        let told = alarms(&mut s);
        assert_eq!(
            told,
            [
                Alarm::EngineStopped { crashed: true },
                Alarm::CannotStart(CannotStart::CrashLoop)
            ]
        );
        assert_eq!(s.processes().next_pid, 3);
        s.observe(&refused(), 80.0);
        assert_eq!(s.processes().next_pid, 4);
    }

    /// However a live engine found at launch fails to answer (the engine itself closes
    /// connections over its handshake limit), it is never ended: the operator is told once and
    /// the app goes on trying until it answers.
    #[test]
    fn a_live_engine_found_at_launch_that_does_not_answer_is_left_running() {
        for failure in [
            LinkFailure::Transport("connection reset".to_owned()),
            LinkFailure::Lost,
            LinkFailure::NoWelcome,
        ] {
            let mut fake = Fake {
                file: Some(info(9)),
                ..Fake::default()
            };
            fake.alive.insert(9);
            let mut s = Supervisor::new(fake);
            s.start(0.0);
            for i in 0..20 {
                s.observe(&Link::Failed(failure.clone()), 1.0 + f64::from(i));
                s.poll(1.5 + f64::from(i));
            }
            assert!(s.processes().ended.is_empty(), "{failure:?}");
            assert_eq!(s.processes().next_pid, 0, "{failure:?}");
            assert_eq!(alarms(&mut s), [Alarm::NotResponding], "{failure:?}");
            s.observe(&Link::Connected(info(9)), 30.0);
            assert!(s.take_notices().contains(&Notice::Ready {
                offer_recovery: false
            }));
        }
    }

    #[test]
    fn an_engine_that_never_comes_up_is_replaced_after_its_deadline() {
        let mut s = Supervisor::new(Fake::default());
        s.start(0.0);
        s.observe(&Link::Failed(LinkFailure::NoEngineFile), 60.0);
        assert!(alarms(&mut s).is_empty());
        s.observe(&Link::Failed(LinkFailure::NoEngineFile), 91.0);
        assert_eq!(alarms(&mut s), [Alarm::StartTimedOut]);
        s.poll(91.5);
        assert_eq!(s.processes().ended, [1]);
        assert!(s.processes().alive.contains(&2));
        // The next one gets twice as long.
        s.observe(&Link::Failed(LinkFailure::NoEngineFile), 250.0);
        assert!(alarms(&mut s).is_empty());
    }

    #[test]
    fn a_stopping_engine_is_waited_for_and_never_ended() {
        let mut stopping = info(9);
        stopping.stopping = true;
        let mut fake = Fake {
            file: Some(stopping),
            ..Fake::default()
        };
        fake.alive.insert(9);
        let mut s = Supervisor::new(fake);
        s.start(0.0);
        s.poll(10.0);
        assert!(alarms(&mut s).is_empty());
        s.poll(26.0);
        s.poll(27.0);
        assert_eq!(alarms(&mut s), [Alarm::StillStopping]);
        assert_eq!(s.processes().next_pid, 0);
        s.processes().alive.clear();
        s.processes().file = None;
        s.poll(28.0);
        assert_eq!(s.processes().next_pid, 1);
        assert!(s.processes().ended.is_empty());
    }

    #[test]
    fn an_engine_program_that_is_not_there_is_said() {
        let mut s = Supervisor::new(Fake {
            refuse: Some(io::ErrorKind::NotFound),
            ..Fake::default()
        });
        s.start(0.0);
        assert_eq!(alarms(&mut s), [Alarm::CannotStart(CannotStart::Missing)]);
    }

    #[test]
    fn quitting_ends_only_an_engine_never_reached() {
        let mut s = Supervisor::new(Fake::default());
        s.start(0.0);
        s.quit();
        assert_eq!(s.processes().ended, [1]);
        s.observe(&refused(), 1.0);
        assert_eq!(s.processes().next_pid, 1);

        let mut s = connected();
        s.quit();
        assert!(s.processes().ended.is_empty());
    }
}
