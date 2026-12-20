// SPDX-License-Identifier: GPL-3.0-or-later

//! Carts (CL-04; QLab 5 manual pp. 136-137): a cue list shown as a grid of tiles, each holding
//! at most one cue, fired directly with no playhead. A cart holds no Group cue and its cues do
//! not continue. Positions count from 1, as QLab's `cartPosition` does (0 meaning "not in a
//! cart" there).

use serde::{Deserialize, Serialize};

use crate::cue::{ContinueMode, Cue, CueKind};

/// Fewest rows and columns a cart has.
pub const MIN_CART_SIZE: u16 = 1;
/// Most rows and columns a cart has (QLab 5 manual p. 137: 1 x 1 to 15 x 15).
pub const MAX_CART_SIZE: u16 = 15;
/// Rows and columns of a new cart.
pub const DEFAULT_CART_SIZE: u16 = 4;
/// Most cues a cart holds: one per tile of the largest grid.
pub const MAX_CART_CUES: usize = (MAX_CART_SIZE as usize) * (MAX_CART_SIZE as usize);

/// A cart's grid. Each is [`MIN_CART_SIZE`] to [`MAX_CART_SIZE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CartGrid {
    pub rows: u16,
    pub columns: u16,
}

impl Default for CartGrid {
    fn default() -> Self {
        Self {
            rows: DEFAULT_CART_SIZE,
            columns: DEFAULT_CART_SIZE,
        }
    }
}

impl CartGrid {
    /// Both sizes in range.
    pub fn in_range(self) -> bool {
        let ok = |n: u16| (MIN_CART_SIZE..=MAX_CART_SIZE).contains(&n);
        ok(self.rows) && ok(self.columns)
    }

    /// Whether `tile` is on the grid.
    pub fn holds(self, tile: CartPosition) -> bool {
        (1..=self.rows).contains(&tile.row) && (1..=self.columns).contains(&tile.column)
    }

    /// Every tile, row by row from the top left.
    pub fn tiles(self) -> impl Iterator<Item = CartPosition> {
        (1..=self.rows)
            .flat_map(move |row| (1..=self.columns).map(move |column| CartPosition { row, column }))
    }

    /// How many tiles it has.
    pub fn tile_count(self) -> usize {
        usize::from(self.rows).saturating_mul(usize::from(self.columns))
    }

    /// The first tile, row by row, that `taken` does not hold.
    pub fn first_free(self, taken: &[CartPosition]) -> Option<CartPosition> {
        self.tiles().find(|t| !taken.contains(t))
    }
}

/// A cue's tile in its cart: row and column, each from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CartPosition {
    pub row: u16,
    pub column: u16,
}

/// The tiles the cues of a cart hold.
pub fn taken_tiles(cues: &[Cue]) -> Vec<CartPosition> {
    cues.iter().filter_map(|c| c.cart_position).collect()
}

/// Puts cues entering a cart (`grid`, whose cues already hold `taken`) on tiles: each keeps its
/// own tile when it is on the grid and free, the others take the first free tiles in turn, row
/// by row. Their continue mode is cleared, as a cart's cues do not continue. `Err(())` when the
/// cart has not enough free tiles; then nothing is changed.
pub(crate) fn place(grid: CartGrid, taken: &[CartPosition], cues: &mut [Cue]) -> Result<(), ()> {
    let mut held: Vec<CartPosition> = taken.to_vec();
    let mut tiles: Vec<Option<CartPosition>> = Vec::with_capacity(cues.len());
    for cue in cues.iter() {
        let own = cue
            .cart_position
            .filter(|t| grid.holds(*t) && !held.contains(t));
        if let Some(t) = own {
            held.push(t);
        }
        tiles.push(own);
    }
    for tile in &mut tiles {
        if tile.is_none() {
            let free = grid.first_free(&held).ok_or(())?;
            held.push(free);
            *tile = Some(free);
        }
    }
    for (cue, tile) in cues.iter_mut().zip(tiles) {
        cue.cart_position = tile;
        cue.continue_mode = ContinueMode::DoNotContinue;
    }
    Ok(())
}

/// Whether `cue` may be in a cart: anything but a Group cue (QLab 5 manual p. 136).
pub fn allowed_in_cart(cue: &Cue) -> bool {
    !matches!(cue.kind, CueKind::Group { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_run_row_by_row_and_the_first_free_one_skips_taken_tiles() {
        let grid = CartGrid {
            rows: 2,
            columns: 2,
        };
        let order: Vec<_> = grid.tiles().map(|t| (t.row, t.column)).collect();
        assert_eq!(order, [(1, 1), (1, 2), (2, 1), (2, 2)]);
        let taken = [
            CartPosition { row: 1, column: 1 },
            CartPosition { row: 1, column: 2 },
        ];
        assert_eq!(
            grid.first_free(&taken),
            Some(CartPosition { row: 2, column: 1 })
        );
        assert!(!grid.holds(CartPosition { row: 3, column: 1 }));
        assert!(!grid.holds(CartPosition { row: 0, column: 1 }));
        assert!(
            !CartGrid {
                rows: 0,
                columns: 4
            }
            .in_range()
        );
        assert!(
            !CartGrid {
                rows: 4,
                columns: 16
            }
            .in_range()
        );
        assert!(
            CartGrid {
                rows: 15,
                columns: 1
            }
            .in_range()
        );
    }
}
