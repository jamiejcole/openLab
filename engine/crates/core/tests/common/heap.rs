// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

//! Counts what this thread allocates (other tests run on other threads), so a test can bound what
//! one call costs. Its allocator is the whole test binary's, so only a binary that counts has it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

/// This thread's heap.
#[derive(Clone, Copy)]
struct Heap {
    /// Bytes in use, and the most there were.
    now: usize,
    peak: usize,
    /// Blocks and bytes asked for so far.
    blocks: usize,
    asked: usize,
}

thread_local! {
    static HEAP: Cell<Heap> = const {
        Cell::new(Heap { now: 0, peak: 0, blocks: 0, asked: 0 })
    };
}

fn track(grow: usize, shrink: usize) {
    let _ = HEAP.try_with(|h| {
        let mut heap = h.get();
        heap.now = (heap.now + grow).saturating_sub(shrink);
        heap.peak = heap.peak.max(heap.now);
        heap.blocks += usize::from(grow > 0);
        heap.asked += grow;
        h.set(heap);
    });
}

// SAFETY: every call is passed straight to the system allocator with the caller's own layout
// and pointer; the counting touches only a thread-local record of numbers and never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track(layout.size(), 0);
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track(0, layout.size());
        // SAFETY: `ptr` came from `alloc` or `realloc` above with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        track(new, layout.size());
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static HEAP_COUNT: Counting = Counting;

/// What `f` allocates at most beyond what this thread held before, in MiB, with its result.
pub fn peak_mib<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let start = HEAP.with(|h| {
        let mut heap = h.get();
        heap.peak = heap.now;
        h.set(heap);
        heap.now
    });
    let out = f();
    let peak = HEAP.with(|h| h.get().peak);
    (out, (peak - start) >> 20)
}

/// How many blocks `f` asks for and how many bytes they are, with its result.
pub fn allocated<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    let before = HEAP.with(Cell::get);
    let out = f();
    let after = HEAP.with(Cell::get);
    (
        out,
        after.blocks - before.blocks,
        after.asked - before.asked,
    )
}
