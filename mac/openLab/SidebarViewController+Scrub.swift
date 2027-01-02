// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The line an Active Cues row shows while its cue can be moved: at how far the cue is, or where the
/// pointer has taken hold.
final class ActiveCueScrubLine: NSView {
    static let width: CGFloat = 3

    override func draw(_ dirtyRect: NSRect) {
        MarkColour.caution.setFill()
        bounds.fill()
    }
}

/// The Active Cues tab's scroll view, which takes every press on a row off its buttons. A press's drag
/// and release go to the view that had the press only while it stays in its window, and a table that
/// reloads takes its rows out; this view stays.
final class ActiveCueScrollView: NSScrollView {
    weak var scrubber: SidebarViewController?

    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit is ActiveCueCell ? self : hit
    }

    /// VoiceOver and UI automation still find the row under a point, not this view.
    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        if let window, let superview {
            let at = superview.convert(window.convertPoint(fromScreen: point), from: nil)
            if let cell = super.hitTest(at) as? ActiveCueCell { return cell.accessibilityHitTest(point) ?? cell }
        }
        return super.accessibilityHitTest(point)
    }

    override func mouseDown(with event: NSEvent) {
        let at = superview?.convert(event.locationInWindow, from: nil) ?? event.locationInWindow
        (super.hitTest(at) as? ActiveCueCell)?.mouseDown(with: event)
    }

    override func mouseDragged(with event: NSEvent) { scrubber?.scrubDrag(with: event) }
    override func mouseUp(with event: NSEvent) { scrubber?.scrubRelease(with: event) }
}

/// What an Active Cues row counts and can be moved in: which time (`scrub`'s `of`), how long it is
/// and how far the cue is into it, in seconds.
struct ScrubSpan: Equatable {
    let of: ScrubOf
    let length: Double
    let at: Double
}

/// A row's line held by the pointer. Kept by cue, never by row: rows move and are reused while it is held.
struct ScrubHold {
    let cue: ModelID
    let of: ScrubOf
    /// The row as it was pressed, in the table: where its time starts and how wide the whole of it is.
    let start: CGFloat
    let width: CGFloat
    /// Where the pointer is along the row, 0 to 1.
    var fraction: Double
}

/// Scrubbing a running cue by its Active Cues row. The row's width is the whole of what the row counts:
/// a press takes hold at that place, the line follows the pointer, and the cue is told once, on release.
extension SidebarViewController {
    /// What `cue`'s row can be moved in now; nil for a row with no line: nothing of known length counts, or
    /// the show takes no transport from here.
    func scrubSpan(_ cue: ModelID) -> ScrubSpan? {
        guard !transportLocked, !store.isLinkDown, activeCues.contains(cue), let model = store.cueByID(cue),
            !store.previewsFading.contains(cue), store.waits[cue]?[.preWait] == nil
        else { return nil }
        switch model.kindType {
        // A live input and a timecode output play no file.
        case "mic", "timecode": return nil
        case "group":
            // A group of another mode has no time that says what plays.
            let mode = model.raw["kind"]?["mode"]?["type"]?.stringValue
            if mode != "timeline", mode != "playlist" { return nil }
        default: break
        }
        let run = store.cueStates[cue]
        switch run?.state {
        case .preWaiting, .stopping: return nil
        // One its lost device left paused is not moved.
        case .paused where run?.reason != nil: return nil
        default: break
        }
        func span(_ of: ScrubOf, _ at: Double, _ length: Double) -> ScrubSpan? {
            guard length.isFinite, length > 0, at.isFinite else { return nil }
            return ScrubSpan(of: of, length: length, at: min(max(0, at), length))
        }
        if let p = store.shownProgress(cue) {
            if let left = p.remaining { return span(.action, p.elapsed, p.elapsed + left) }
            return LoopPass.of(model, p, fileDuration: store.mediaDurations[cue]?.file, rate: store.playRate(cue))
                .flatMap { span(.pass, $0.gone, $0.length) }
        }
        guard run?.state == .postWaiting || run?.state == .paused, let wait = store.waits[cue]?[.postWait]
        else { return nil }
        return span(.postWait, wait.elapsed, wait.elapsed + wait.remaining)
    }

    // MARK: Pointer

    /// The pointer moved over `cell`'s row, or left it (`inside` false). While a row is held this changes
    /// nothing: AppKit may say a row was entered or left as rows are rebuilt under the held button.
    func scrubHover(_ cell: ActiveCueCell, inside: Bool) {
        // The row left may be told of after the row entered: only the row that has the line loses it.
        guard scrubHold == nil, inside || cell.cue == hoveredCue else { return }
        setHover(inside ? cell.cue : nil)
    }

    /// A move with no button down: a hold whose release never came ends here, telling nothing.
    func scrubMoved(_ cell: ActiveCueCell) {
        endScrub()
        scrubHover(cell, inside: true)
    }

    private func setHover(_ cue: ModelID?) {
        guard cue != hoveredCue else { return }
        let old = hoveredCue
        hoveredCue = cue
        redraw(Set([old, cue].compactMap { $0 }))
    }

    /// The cue whose row the pointer of `event` is on, in what shows of the list.
    private func cueUnder(_ event: NSEvent) -> ModelID? {
        let point = activeTable.convert(event.locationInWindow, from: nil)
        let row = activeTable.row(at: point)
        guard activeTable.visibleRect.contains(point), activeCues.indices.contains(row),
            activeTable.frameOfCell(atColumn: 0, row: row).contains(point)
        else { return nil }
        return activeCues[row]
    }

    /// The rows moved under a still pointer: no line until it moves again.
    func forgetHover() {
        guard let old = hoveredCue else { return }
        hoveredCue = nil
        redraw([old])
    }

    /// A press on `cell`'s row off its buttons takes hold at that place, if the row can be moved.
    func scrubPress(_ cell: ActiveCueCell, with event: NSEvent) {
        endScrub()
        guard !view.isUnderQuestion, let cue = cell.cue, let span = scrubSpan(cue), cell.bounds.width > 0 else {
            return
        }
        let start = cell.convert(NSPoint.zero, to: activeTable).x
        scrubHold = ScrubHold(cue: cue, of: span.of, start: start, width: cell.bounds.width, fraction: 0)
        setHover(nil)
        scrubDrag(with: event)
    }

    func scrubDrag(with event: NSEvent) {
        guard var hold = scrubHold else { return }
        let x = activeTable.convert(event.locationInWindow, from: nil).x - hold.start
        hold.fraction = Double(min(max(0, x / hold.width), 1))
        scrubHold = hold
        redraw([hold.cue])
    }

    /// Letting go tells the cue that was pressed, once. Nothing is told if its hold ended meanwhile, or
    /// the list is not on screen any more.
    func scrubRelease(with event: NSEvent) {
        scrubDrag(with: event)
        guard let hold = scrubHold else { return }
        let span = scrubSpan(hold.cue)
        scrubHold = nil
        if let span, span.of == hold.of, !activeTable.isHiddenOrHasHiddenAncestor {
            onCueAction?(.scrub(cue: hold.cue, to: hold.fraction * span.length, of: span.of))
        }
        // The line stays only where the pointer was let go over a row.
        hoveredCue = cueUnder(event)
        redraw(Set([hold.cue, hoveredCue].compactMap { $0 }))
    }

    /// Ends a hold and tells nothing: Esc, the window closing, or the row no longer counting what was held.
    func endScrub() {
        guard let hold = scrubHold else { return }
        scrubHold = nil
        redraw([hold.cue])
    }

    /// A held row whose cue ended, stops, or counts something else now is held no longer.
    func checkScrub() {
        if let hold = scrubHold, scrubSpan(hold.cue)?.of != hold.of { endScrub() }
    }
}
