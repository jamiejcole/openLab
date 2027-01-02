// SPDX-License-Identifier: GPL-3.0-or-later

//! A GO on what its operator saw standing by (`go_seen`, NET-06). Other people may have moved the
//! playhead or pressed GO since, and what the operator pressed themselves a moment before may have
//! moved it too, before their screen could show it. That much is known here: what each person's
//! own requests did to each playhead, whatever cues they went through.

use std::collections::{BTreeMap, VecDeque};

use openlab_core::protocol::{ErrorBody, ErrorCode, Mover, TransportAction, TransportAction as T};
use openlab_core::{CueId, CueListId, Editor, HeadSeen, SampleTime};

use super::DocCx;

/// What the sender of a playlist's new cue is told when nothing comes of it.
const CHILD_LEFT: &str = "the playlist or the cue is in no state for it: nothing was started";

/// What somebody's last request that had to do with a playhead did to it.
#[derive(Clone, Copy, Debug)]
enum Own {
    /// It left this cue standing by, put there by this change.
    Left { cue: Option<CueId>, rev: u64 },
    /// It was refused, or went from wherever the playhead was: nobody there can know the cue.
    Unsure,
}

/// Whose the inputs are that the cue engine was given after the first number, up to the second.
pub(super) type Movers = VecDeque<(u64, u64, Option<Mover>)>;

/// The requests of each person at the show computer's app or another computer.
#[derive(Debug, Default)]
pub(super) struct OwnMoves {
    /// How many there were.
    count: BTreeMap<Editor, u64>,
    /// The last that had to do with each playhead, by its number.
    last: BTreeMap<(Editor, CueListId), (u64, Own)>,
    /// Requests the cue engine has not worked out yet, by their number there.
    waiting: VecDeque<(u64, Asked)>,
}

/// A request that was carried out: whose, and which of theirs; what it was; and the last playhead change
/// before it.
#[derive(Debug)]
struct Asked {
    by: (Editor, u64),
    action: Option<TransportAction>,
    mark: u64,
}

impl OwnMoves {
    /// Forgets `who`, who has left.
    pub(super) fn leave(&mut self, who: Editor) {
        self.count.remove(&who);
        self.last.retain(|(of, _), _| *of != who);
        self.waiting.retain(|(_, asked)| asked.by.0 != who);
    }

    /// Counts one more of `who`'s.
    fn next(&mut self, who: Editor) -> u64 {
        let count = self.count.entry(who).or_default();
        *count = count.saturating_add(1);
        *count
    }
}

impl DocCx<'_> {
    /// A transport action of `who`'s.
    pub(super) fn press(
        &mut self,
        who: Editor,
        action: TransportAction,
        now: SampleTime,
    ) -> Result<(), ErrorBody> {
        // What a console sends is nobody's who looks at a screen.
        let nr = (!self.eng.by_console).then(|| self.doc.own_moves.next(who));
        let mark = self.doc.model.engine().head_rev();
        let as_sent = action.clone();
        let action = match action {
            TransportAction::GoSeen {
                list,
                cue,
                rev,
                pending,
                audition,
            } => {
                let go = self.go_seen((who, list), (cue, rev), pending, audition);
                if go.is_err() {
                    self.keep_unsure(who, Some(&as_sent));
                }
                go?
            }
            // With work still to do first, the cue engine judges it in its turn, and warns.
            TransportAction::PlaylistGo { cue, child }
                if !self.doc.model.engine().is_due(now) && !self.takes_child(cue, child) =>
            {
                return Err(ErrorBody::new(ErrorCode::CommandRefused, CHILD_LEFT));
            }
            action => action,
        };
        self.transport(action, now);
        if let Some(nr) = nr {
            self.note_once_done(Asked {
                by: (who, nr),
                action: Some(as_sent),
                mark,
            });
        }
        Ok(())
    }

    fn takes_child(&self, group: CueId, child: CueId) -> bool {
        let model = &self.doc.model;
        model.engine().takes_child(model.ws(), group, child)
    }

    /// A cue hotkey pressed at the show computer was carried out since change `mark`.
    pub(super) fn hotkey_pressed(&mut self, mark: u64) {
        let nr = self.doc.own_moves.next(None);
        self.note_once_done(Asked {
            by: (None, nr),
            action: None,
            mark,
        });
    }

    /// Keeps what `asked` did once the cue engine has worked out all that was given to it so far.
    fn note_once_done(&mut self, asked: Asked) {
        let (given, left) = self.doc.model.engine().asks();
        if left.is_none() {
            return self.note_own(asked.by, asked.action.as_ref(), asked.mark);
        }
        self.doc.own_moves.waiting.push_back((given, asked));
    }

    /// Notes that what `transport` was given has been fed: whoever asked for it is still the one who moves the
    /// playheads when the cue engine comes to it.
    pub(super) fn mover_waits(&mut self, before: u64) {
        let mover = self.doc.mover.take();
        let (given, left) = self.doc.model.engine().asks();
        if left.is_some() && given > before {
            self.doc.movers.push_back((before, given, mover));
        }
    }

    /// `mover` acts now. Returns what [`Self::mover_waits`] is told once it is fed.
    pub(super) fn moves(&mut self, mover: Option<Mover>) -> u64 {
        self.doc.mover = mover;
        self.doc.model.engine().asks().0
    }

    /// Who moves the playheads by what the cue engine has just told.
    pub(super) fn mover(&self) -> Option<Mover> {
        let of = self.doc.model.engine().ask_of_last();
        let waited = of.and_then(|nr| {
            let mut movers = self.doc.movers.iter();
            movers.find(|(before, last, _)| (before + 1..=*last).contains(&nr))
        });
        waited.map_or(self.doc.mover, |(.., mover)| *mover)
    }

    /// Finishes what waited for the cue engine to work out what it was asked for.
    pub(super) fn asks_over(&mut self) {
        if self.doc.movers.is_empty() && self.doc.own_moves.waiting.is_empty() {
            return;
        }
        let (_, left) = self.doc.model.engine().asks();
        let over = |nr: u64| left.is_none_or(|left| nr < left);
        while self.doc.movers.front().is_some_and(|(_, nr, _)| over(*nr)) {
            self.doc.movers.pop_front();
        }
        while let Some((_, asked)) = (self.doc.own_moves.waiting).pop_front_if(|(nr, _)| over(*nr))
        {
            self.note_own(asked.by, asked.action.as_ref(), asked.mark);
            // What it did is not done by those behind it.
            let now = self.doc.model.engine().head_rev();
            for (_, next) in &mut self.doc.own_moves.waiting {
                next.mark = next.mark.max(now);
            }
        }
    }

    /// Keeps what request `by.1` of `by.0`'s, an action or a cue hotkey, did since change `mark`.
    fn note_own(&mut self, by: (Editor, u64), action: Option<&TransportAction>, mark: u64) {
        let (who, nr) = by;
        let went_as_seen = |list| matches!(action, Some(T::GoSeen { list: of, .. }) if *of == list);
        // A step from wherever it was. (A GO that names nothing seen is told by `went`.)
        let blind = matches!(
            action,
            Some(
                T::PlayheadNext { .. }
                    | T::PlayheadPrevious { .. }
                    | T::PlayheadNextSequence { .. }
                    | T::PlayheadPreviousSequence { .. }
            )
        );
        let mut put = match action {
            Some(T::SetPlayhead { list, .. } | T::SetPlayheadByNumber { list, .. }) => Some(*list),
            _ => None,
        };
        let engine = self.doc.model.engine();
        for head in engine.heads_put_since(mark) {
            put.take_if(|list| *list == head.list);
            let sure = if head.went {
                went_as_seen(head.list)
            } else {
                !blind
            };
            let own = if sure {
                Own::Left {
                    cue: head.cue,
                    rev: head.rev,
                }
            } else {
                Own::Unsure
            };
            (self.doc.own_moves.last).insert((who, head.list), (nr, own));
        }
        // The cue it was to go to is gone.
        if let Some(list) = put {
            (self.doc.own_moves.last).insert((who, list), (nr, Own::Unsure));
        }
    }

    /// `action` of `who`'s, or a cue hotkey (`None`), was refused before it came to be carried out.
    pub(super) fn press_lost(&mut self, who: Editor, action: Option<&TransportAction>) {
        self.doc.own_moves.next(who);
        self.keep_unsure(who, action);
    }

    /// `who`'s last request, `action`, was refused: what they press before they hear of it is for a
    /// cue nobody can name.
    fn keep_unsure(&mut self, who: Editor, action: Option<&TransportAction>) {
        let lists = match action {
            Some(T::GoSeen { list, .. } | T::SetPlayhead { list, .. }) => vec![*list],
            _ => self.doc.model.ws().cue_lists.iter().map(|l| l.id).collect(),
        };
        let own = &mut self.doc.own_moves;
        let nr = own.count.get(&who).copied().unwrap_or_default();
        (own.last).extend(
            lists
                .into_iter()
                .map(|list| ((who, list), (nr, Own::Unsure))),
        );
    }

    /// The GO on `of`'s list it comes to, by somebody who saw the cue `at.0` stand by since change
    /// `at.1` and has not seen what the `pending` requests before it did.
    fn go_seen(
        &self,
        of: (Editor, CueListId),
        at: (Option<CueId>, u64),
        pending: u32,
        audition: bool,
    ) -> Result<TransportAction, ErrorBody> {
        let (who, list) = of;
        let own = &self.doc.own_moves;
        // The last of theirs they know the outcome of; this GO is counted already.
        let known = (own.count.get(&who).copied().unwrap_or_default())
            .saturating_sub(1)
            .saturating_sub(pending.into());
        // `None`: nobody can say what was meant.
        let seen = match own.last.get(&of) {
            Some((nr, Own::Unsure)) if *nr > known => None,
            // What they did themselves they have to know of, or to expect.
            Some((nr, Own::Left { cue, rev })) if *rev > at.1 => {
                (*nr > known).then_some((*cue, *rev))
            }
            Some((_, Own::Left { .. } | Own::Unsure)) | None => Some(at),
        };
        let engine = self.doc.model.engine();
        let found = seen.map_or(HeadSeen::Outdated, |(cue, rev)| {
            engine.head_seen(self.doc.model.ws(), list, cue, rev, audition)
        });
        let (code, why) = match found {
            HeadSeen::StandsBy => return Ok(TransportAction::Go { list, audition }),
            HeadSeen::Elsewhere(cue) => {
                return Ok(TransportAction::GoFrom {
                    list,
                    cue,
                    audition,
                });
            }
            HeadSeen::Started => (
                ErrorCode::AlreadyStarted,
                "somebody had just pressed GO for that cue",
            ),
            HeadSeen::Outdated => (
                ErrorCode::GoOutdated,
                "the list was changed as GO was pressed",
            ),
        };
        Err(ErrorBody::new(code, why))
    }
}
