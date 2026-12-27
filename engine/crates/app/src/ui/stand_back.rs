// SPDX-License-Identifier: GPL-3.0-or-later

//! The stages stand back while the app asks the operator something, as the macOS app's do: a stage
//! covers its whole display over every window, the main one (a laptop's only one) included. While a
//! question, sheet, dialog or system file dialog of any window is up, the stage window there goes
//! under the app's windows; nothing it draws changes, no cue stops or fades.
//!
//! What is up is read from the app's state each frame and never counted, so that a question that
//! goes in whatever way (answered, its window or workspace closed) is not left standing.

use super::App;
use crate::client::Call;

macro_rules! asks {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        /// What the app asks the operator with. Whatever is drawn over a window names its own
        /// ([`super::spoken::blocker`], [`super::questions::sheet`]), so a new one is told of here
        /// first, and does not compile until [`App::is_up`] says when it is up.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Asks { $($(#[$doc])* $name,)* }

        impl Asks {
            const ALL: &[Self] = &[$(Self::$name,)*];
        }
    };
}

asks! {
    /// Those of `questions.rs`, and what one of them asks over itself.
    Question,
    /// The system's file dialog.
    File,
    /// The settings window's Import sheet.
    Import,
    /// The output route's dialog.
    Route,
    /// Whether to delete a stage cues are on.
    DeleteStage,
    /// A stage editor's size dialog.
    ResizeStage,
    /// Whether to delete a template.
    DeleteTemplate,
    /// Whether to forget a computer whose show is open.
    ForgetHost,
}

/// What the engine was told, over the app's connection that is up.
#[derive(Default)]
pub(super) struct Told {
    /// The connection it was told over, and what.
    last: Option<(u64, bool)>,
    answer: Option<(Call, u64, bool)>,
    /// The last the engine said it did, and over which connection.
    done: Option<(u64, bool)>,
}

impl App {
    fn is_up(&self, asks: Asks) -> bool {
        let settings = |up: fn(&super::settings::State) -> bool| {
            (self.windows.iter()).any(|w| w.settings_open && up(&w.settings))
        };
        match asks {
            Asks::Question => !self.questions.is_empty(),
            Asks::File => self.dialog.is_some(),
            Asks::Import => settings(|s| s.import.is_some()),
            Asks::Route => settings(|s| s.route_dialog.is_some()),
            Asks::DeleteStage => settings(|s| s.deleting.is_some()),
            // The editors stand without the settings window.
            Asks::ResizeStage => self.windows.iter().any(|w| w.settings.resizes_stage()),
            Asks::DeleteTemplate => self.templates.asks_to_delete(),
            Asks::ForgetHost => self.connect.open && self.connect.forgetting.is_some(),
        }
    }

    /// Tells the engine when the first question goes up and when the last has gone, and each time
    /// the app's connection comes up how it is then: a new engine knows of none. The engine lets
    /// the stages cover again by itself once no app is connected.
    pub(super) fn tell_stages(&mut self) {
        let on = Asks::ALL.iter().any(|asks| self.is_up(*asks));
        let Some(link) = self.client.app_link() else {
            self.told = Told::default();
            return;
        };
        if self.told.last != Some((link, on)) {
            self.told.last = Some((link, on));
            self.told.answer = Some((self.client.set_stand_back(on), link, on));
        }
        if let Some((call, link, on)) = &self.told.answer
            && let Some(answer) = call.take()
        {
            if answer.is_ok() {
                self.told.done = Some((*link, *on));
            }
            self.told.answer = None;
        }
    }

    /// Whether the stages stand back for a question, as the engine answered over the connection
    /// that is up; none before it has.
    pub fn stages_stand_back(&self) -> Option<bool> {
        let link = self.client.app_link()?;
        self.told
            .done
            .filter(|(of, _)| *of == link)
            .map(|(_, on)| on)
    }
}
