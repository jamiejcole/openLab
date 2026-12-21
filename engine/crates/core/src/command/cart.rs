// SPDX-License-Identifier: GPL-3.0-or-later

//! Cart commands on cues (CL-04): a cue's tile, and the rules a cue entering a cart follows
//! whichever command brings it (add, paste, move into the cart): no Group cue, a tile of its
//! own, no continue. Same rules as every command (see `command.rs`).

use crate::cart::{CartGrid, CartPosition, allowed_in_cart, place, taken_tiles};
use crate::cue::Cue;
use crate::model::{CueId, CueListId, Workspace};
use crate::tree::{CuePath, find_path, walk_mut};

use super::{Command, CommandError, Inverse, no_change};

/// The cart (its index among the lists) and the index of a cue on one of its tiles; `NotInCart`
/// for any other cue.
fn tile_of(ws: &Workspace, id: CueId) -> Result<(usize, usize), CommandError> {
    let path = find_path(ws, id).ok_or(CommandError::CueNotFound(id))?;
    match path.indices.as_slice() {
        [index] if ws.cue_lists.get(path.list).is_some_and(|l| l.is_cart()) => {
            Ok((path.list, *index))
        }
        _ => Err(CommandError::NotInCart(id)),
    }
}

/// Whether the cue at `path` is on a cart's tile.
pub(super) fn on_cart(ws: &Workspace, path: &CuePath) -> bool {
    path.indices.len() == 1 && ws.cue_lists.get(path.list).is_some_and(|l| l.is_cart())
}

pub(super) fn move_cart_cue(
    ws: &mut Workspace,
    id: CueId,
    to: CartPosition,
) -> Result<Inverse, CommandError> {
    let (list, index) = tile_of(ws, id)?;
    let cart = ws.cue_lists.get_mut(list).ok_or(CommandError::Internal)?;
    let grid = cart.cart.ok_or(CommandError::Internal)?;
    if !grid.holds(to) {
        return Err(CommandError::InvalidValue(
            "a tile is a row and a column of the cart's grid, each from 1",
        ));
    }
    if let Some(other) = cart.cues.iter().find(|c| c.cart_position == Some(to)) {
        return if other.id == id {
            Ok(no_change())
        } else {
            Err(CommandError::CartTileTaken(other.id))
        };
    }
    let cue = cart.cues.get_mut(index).ok_or(CommandError::Internal)?;
    let old = cue.cart_position.ok_or(CommandError::Internal)?;
    cue.cart_position = Some(to);
    Ok(Command::MoveCartCue { id, to: old })
}

pub(super) fn swap_cart_cues(
    ws: &mut Workspace,
    a: CueId,
    b: CueId,
) -> Result<Inverse, CommandError> {
    let (list_a, index_a) = tile_of(ws, a)?;
    let (list_b, index_b) = tile_of(ws, b)?;
    if list_a != list_b {
        return Err(CommandError::InvalidValue(
            "only two cues of one cart swap tiles",
        ));
    }
    if a == b {
        return Ok(no_change());
    }
    let cues = &mut ws
        .cue_lists
        .get_mut(list_a)
        .ok_or(CommandError::Internal)?
        .cues;
    let tile_a = cues.get(index_a).and_then(|c| c.cart_position);
    let tile_b = cues.get(index_b).and_then(|c| c.cart_position);
    let (Some(tile_a), Some(tile_b)) = (tile_a, tile_b) else {
        return Err(CommandError::Internal);
    };
    if let Some(cue) = cues.get_mut(index_a) {
        cue.cart_position = Some(tile_b);
    }
    if let Some(cue) = cues.get_mut(index_b) {
        cue.cart_position = Some(tile_a);
    }
    Ok(Command::SwapCartCues { a, b })
}

/// Makes `cues` fit the list at index `list` they are entering: on a cart, each takes a tile
/// (its own when free, else the first free one; `held` are cues already on their way in, whose
/// tiles count as taken) and stops continuing, and a Group cue is refused; anywhere else they
/// keep no tile. Changes nothing when refused.
pub(super) fn enter(
    ws: &Workspace,
    list: usize,
    nested: bool,
    held: &[Cue],
    cues: &mut [Cue],
) -> Result<(), CommandError> {
    let Some(dest) = ws.cue_lists.get(list) else {
        return Err(CommandError::Internal);
    };
    let Some(grid) = dest.cart.filter(|_| !nested) else {
        walk_mut(cues, &mut |c| c.cart_position = None);
        return Ok(());
    };
    enter_cart(dest.id, grid, &dest.cues, held, cues)
}

fn enter_cart(
    id: CueListId,
    grid: CartGrid,
    there: &[Cue],
    held: &[Cue],
    cues: &mut [Cue],
) -> Result<(), CommandError> {
    if let Some(group) = cues.iter().find(|c| !allowed_in_cart(c)) {
        return Err(CommandError::GroupInCart(group.id));
    }
    let mut taken = taken_tiles(there);
    taken.extend(taken_tiles(held));
    place(grid, &taken, cues).map_err(|()| CommandError::CartFull(id))
}
