// SPDX-License-Identifier: GPL-3.0-or-later

//! The addresses that edit a workspace, save it and switch Show Mode: what each is asked for, read from the
//! message alone. The control loop does it, in the message's turn.

use openlab_core::{CartPosition, CueId};
use rosc::OscType;

use super::dispatch::{cue_number_arg, cue_uuid, flag_arg, number_arg, string_arg, upper};

/// One of these addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShowWord {
    New,
    Move(CueId),
    Delete(Doomed),
    Renumber,
    Undo,
    Redo,
    Save,
    /// Without an argument it reads the mode.
    ShowMode,
    ToggleShowMode,
}

/// What `/delete/...` and `/delete_id/...` name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Doomed {
    Number(String),
    Id(CueId),
    /// The cue at the active list's playhead.
    Selected,
    /// Every cue that runs or is paused.
    Active,
}

/// What a new cue, list or cart is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewItem {
    /// One of [`openlab_core::CUE_TYPES`].
    Cue(&'static str),
    List,
    Cart,
}

/// Where a new cue goes: after the cue `id`, or into the list or cart, on `tile` of a cart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beside {
    pub id: CueId,
    pub tile: Option<CartPosition>,
}

/// What a message asks for, its arguments read.
#[derive(Clone, Debug, PartialEq)]
pub enum Wanted {
    New {
        item: NewItem,
        beside: Option<Beside>,
    },
    Move {
        cue: CueId,
        index: usize,
        /// A group, list or cart; `None`: where the cue is.
        parent: Option<CueId>,
    },
    Delete(Doomed),
    Renumber {
        start: f64,
        increment: f64,
        prefix: String,
        suffix: String,
    },
    Undo,
    Redo,
    Save,
    /// `None`: the other mode than the one in force.
    ShowMode(Option<bool>),
}

const NO_TYPE: &str = "openLab makes no cue of this type";
const BAD_ARGUMENTS: &str = "the arguments are not the ones this address takes";

impl ShowWord {
    /// Whether the message only asks for the mode.
    pub fn is_read(&self, args: &[OscType]) -> bool {
        *self == Self::ShowMode && args.is_empty()
    }

    pub fn switches_mode(&self) -> bool {
        matches!(self, Self::ShowMode | Self::ToggleShowMode)
    }

    /// Whether it adds, removes, moves or numbers cues, or may.
    pub fn restructures(&self) -> bool {
        !self.switches_mode() && *self != Self::Save
    }

    /// Its address, for the show log.
    pub fn path(&self) -> String {
        match self {
            Self::New => "/new".into(),
            Self::Move(id) => format!("/move/{}", upper(id)),
            Self::Delete(Doomed::Number(number)) => format!("/delete/{number}"),
            Self::Delete(Doomed::Id(id)) => format!("/delete_id/{}", upper(id)),
            Self::Delete(Doomed::Selected) => "/delete/selected".into(),
            Self::Delete(Doomed::Active) => "/delete/active".into(),
            Self::Renumber => "/renumber".into(),
            Self::Undo => "/undo".into(),
            Self::Redo => "/redo".into(),
            Self::Save => "/save".into(),
            Self::ShowMode => "/showMode".into(),
            Self::ToggleShowMode => "/toggleEditShowMode".into(),
        }
    }

    /// What it asks for with `args`; else why it is refused.
    pub fn wanted(&self, args: &[OscType]) -> Result<Wanted, &'static str> {
        let bad = || BAD_ARGUMENTS;
        Ok(match (self, args) {
            (Self::New, [kind, rest @ ..]) => {
                let kind = string_arg(kind).ok_or_else(bad)?;
                Wanted::New {
                    item: item_named(&kind).ok_or(NO_TYPE)?,
                    beside: beside(rest).ok_or_else(bad)?,
                }
            }
            (Self::Move(cue), [index, rest @ ..]) => Wanted::Move {
                cue: *cue,
                index: whole(index).ok_or_else(bad)?,
                parent: match rest {
                    [] => None,
                    [parent] => Some(id_arg(parent).ok_or_else(bad)?),
                    _ => return Err(BAD_ARGUMENTS),
                },
            },
            (Self::Delete(what), []) => Wanted::Delete(what.clone()),
            (Self::Renumber, [start, increment, affixes @ ..]) if affixes.len() <= 2 => {
                let text = |at: usize| match affixes.get(at) {
                    Some(arg) => cue_number_arg(arg).ok_or_else(bad),
                    None => Ok(String::new()),
                };
                Wanted::Renumber {
                    start: number_arg(start).ok_or_else(bad)?,
                    increment: number_arg(increment).ok_or_else(bad)?,
                    prefix: text(0)?,
                    suffix: text(1)?,
                }
            }
            (Self::Undo, []) => Wanted::Undo,
            (Self::Redo, []) => Wanted::Redo,
            (Self::Save, []) => Wanted::Save,
            (Self::ShowMode, [on]) => Wanted::ShowMode(Some(flag_arg(on).ok_or_else(bad)?)),
            (Self::ToggleShowMode, []) => Wanted::ShowMode(None),
            _ => return Err(BAD_ARGUMENTS),
        })
    }
}

/// What QLab 5's name for a type makes here (QLab 5 manual p. 408). `None`: nothing.
fn item_named(name: &str) -> Option<NewItem> {
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        "list" | "cuelist" | "cue list" => NewItem::List,
        "cart" | "cuecart" | "cue cart" => NewItem::Cart,
        "goto" => NewItem::Cue("go_to"),
        name => NewItem::Cue((openlab_core::CUE_TYPES.into_iter()).find(|kind| *kind == name)?),
    })
}

/// The arguments of `/new` after the type. `None`: not what it takes.
fn beside(args: &[OscType]) -> Option<Option<Beside>> {
    let place = |arg| u16::try_from(whole(arg)?).ok();
    Some(match args {
        [] => None,
        [id] => Some(Beside {
            id: id_arg(id)?,
            tile: None,
        }),
        [id, row, column] => Some(Beside {
            id: id_arg(id)?,
            tile: Some(CartPosition {
                row: place(row)?,
                column: place(column)?,
            }),
        }),
        _ => return None,
    })
}

fn id_arg(arg: &OscType) -> Option<CueId> {
    cue_uuid(&string_arg(arg)?).map(CueId)
}

/// A place in a list, or a row or column.
fn whole(arg: &OscType) -> Option<usize> {
    let whole = |v: &f64| v.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(v);
    number_arg(arg).filter(whole).map(|v| v as usize)
}
