// SPDX-License-Identifier: GPL-3.0-or-later

//! What draws effects and blend modes is built on a thread of its own: the shader compiler of a
//! graphics driver may take seconds, or not come back, and no start waits for it.

use std::sync::{Arc, OnceLock};

/// Something being built on a thread of its own.
pub struct Building<T> {
    slot: Arc<OnceLock<Result<T, String>>>,
    told: bool,
}

impl<T: Send + Sync + 'static> Building<T> {
    /// Starts `build` and comes back at once.
    pub fn start(build: impl FnOnce() -> Result<T, String> + Send + 'static) -> Self {
        let slot = Arc::new(OnceLock::new());
        let filled = slot.clone();
        let started = std::thread::Builder::new()
            .name("openlab-stage-effects".into())
            .spawn(move || {
                #[cfg(feature = "test-support")]
                let built = fault::gate().and_then(|()| build());
                #[cfg(not(feature = "test-support"))]
                let built = build();
                let _ = filled.set(built);
            });
        if let Err(e) = started {
            let _ = slot.set(Err(format!("no thread to build them on: {e}")));
        }
        Self { slot, told: false }
    }

    /// What was built; `None` while it is not, or when it could not be.
    pub fn built(&self) -> Option<&T> {
        self.slot.get()?.as_ref().ok()
    }

    /// Once, when the building has ended: whether it was built, or why not.
    pub fn ended(&mut self) -> Option<Result<(), String>> {
        if self.told {
            return None;
        }
        let ended = self.slot.get()?.as_ref().map(|_| ()).map_err(Clone::clone);
        self.told = true;
        Some(ended)
    }

    /// Waits for the building to end.
    #[cfg(test)]
    pub fn wait(&self) -> Result<&T, String> {
        self.slot.wait().as_ref().map_err(Clone::clone)
    }
}

/// Test support: how the building goes (`--effects`).
#[cfg(feature = "test-support")]
pub mod fault {
    use std::sync::OnceLock;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Build {
        /// As shipped.
        Built,
        /// It never ends.
        Held,
        /// It fails.
        Broken,
    }

    static BUILD: OnceLock<Build> = OnceLock::new();

    /// Every building from now on goes like `build`.
    pub fn set(build: Build) {
        let _ = BUILD.set(build);
    }

    pub(super) fn gate() -> Result<(), String> {
        match BUILD.get() {
            None | Some(Build::Built) => Ok(()),
            Some(Build::Held) => loop {
                std::thread::park();
            },
            Some(Build::Broken) => Err("the test asked for a failed build".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_being_built_is_there_only_once_it_is_and_its_end_is_told_once() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut b = Building::start(move || {
            let _ = wait.recv();
            Ok(7)
        });
        assert_eq!(b.built(), None);
        assert_eq!(b.ended(), None);
        go.send(()).unwrap();
        assert_eq!(b.wait(), Ok(&7));
        assert_eq!(b.built(), Some(&7));
        assert_eq!(b.ended(), Some(Ok(())));
        assert_eq!(b.ended(), None);

        let mut failed = Building::<u8>::start(|| Err("no".into()));
        assert!(failed.wait().is_err());
        assert_eq!(failed.built(), None);
        assert_eq!(failed.ended(), Some(Err("no".into())));
        assert_eq!(failed.ended(), None);
    }
}
