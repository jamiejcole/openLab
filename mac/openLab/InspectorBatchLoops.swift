// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Time & Loops tab while several Audio or Video cues are selected (ED-04, AUD-12, VID-07): only the
/// play count they share, the two choices and the count field as on one cue's tab. Cues that all play a
/// fixed number of times have Play chosen, with the count or mixed when it differs; neither choice shows
/// only when some play and some loop forever. A typed count is set on every cue with no slices, and the
/// infinite choice too; Play gives back to each infinite cue its own last count and leaves the others
/// alone, all as one undo step. A cue with slices keeps its own slice counts.
@MainActor
final class BatchPlayControls: NSObject, NSTextFieldDelegate {
    let view = NSStackView()
    let countField = NSTextField()
    let playRadio = NSButton(radioButtonWithTitle: loc("timeLoops.play"), target: nil, action: nil)
    let loopRadio = NSButton(radioButtonWithTitle: loc("timeLoops.loop"), target: nil, action: nil)
    let loopMark = NSTextField(labelWithString: SlicePlay.endlessMark)
    private let slicedNote = NSTextField(wrappingLabelWithString: loc("timeLoops.batchSliced"))
    private let rows = NSStackView()
    /// What the operator asked for on every cue.
    enum Change {
        case count(Int)
        case endless
        case play
    }
    var onSet: ((Change) -> Void)?
    var onInvalid: ((String) -> Void)?
    /// What the cues show now: the count they share (nil: they differ or none can take one).
    private(set) var shared: SlicePlay?
    private var allPlay = false
    private var allEndless = false
    var isLocked = false { didSet { applyEnabled() } }
    private var anySettable = true

    override init() {
        super.init()
        countField.setAX(AX.timeLoopsCount)
        playRadio.setAX(AX.timeLoopsPlay)
        loopRadio.setAX(AX.timeLoopsLoop)
        countField.delegate = self
        countField.alignment = .right
        countField.usesSingleLineMode = true
        countField.widthAnchor.constraint(equalToConstant: 50).isActive = true
        for r in [playRadio, loopRadio] {
            r.target = self
            r.action = #selector(radioChanged(_:))
            r.widthAnchor.constraint(equalToConstant: 105).isActive = true
        }
        loopMark.alignment = .center
        loopMark.textColor = .secondaryLabelColor
        loopMark.widthAnchor.constraint(equalToConstant: 50).isActive = true
        let play = NSStackView(views: [playRadio, countField])
        let loop = NSStackView(views: [loopRadio, loopMark])
        for s in [play, loop] { s.spacing = 6 }
        rows.orientation = .vertical
        rows.alignment = .leading
        rows.spacing = 8
        rows.setViews([play, loop], in: .leading)
        slicedNote.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        slicedNote.textColor = .secondaryLabelColor
        slicedNote.preferredMaxLayoutWidth = 360
        view.orientation = .vertical
        view.alignment = .leading
        view.spacing = 8
        view.setViews([rows, slicedNote], in: .leading)
        slicedNote.isHidden = true
    }

    /// Shows the counts of the selected cues: `counts` has one entry per cue, nil for a cue with slices;
    /// `kept` is each cue's own last fixed count, which the greyed field shows while all loop forever.
    func show(counts: [SlicePlay?], kept: [Int] = []) {
        lastCounts = counts
        lastKept = kept
        let settable = counts.compactMap { $0 }
        anySettable = !settable.isEmpty
        shared = settable.first.flatMap { f in settable.allSatisfy { $0 == f } ? f : nil }
        allPlay = anySettable && settable.allSatisfy { if case .times = $0 { return true } else { return false } }
        allEndless = anySettable && settable.allSatisfy { $0 == .endless }
        slicedNote.isHidden = counts.allSatisfy { $0 != nil } || counts.isEmpty
        playRadio.state = allPlay ? .on : .off
        loopRadio.state = allEndless ? .on : .off
        var text = ""
        if case .times(let n)? = shared {
            text = String(n)
        } else if allEndless {
            let own = Set(zip(counts, kept).compactMap { $0.0 == nil ? nil : $0.1 })
            text = own.count == 1 ? String(own.first ?? 1) : (kept.isEmpty ? "1" : "")
        }
        if countField.currentEditor() == nil { countField.stringValue = text }
        countField.placeholderString = text.isEmpty && anySettable ? loc("inspector.mixed") : nil
        applyEnabled()
    }

    private func applyEnabled() {
        for c in [playRadio, loopRadio] as [NSControl] { c.isEnabled = anySettable && !isLocked }
        countField.isEnabled = anySettable && !isLocked && !allEndless
    }

    @objc private func radioChanged(_ sender: NSButton) {
        guard !isLocked, anySettable else { return }
        if sender === loopRadio {
            if !allEndless { onSet?(.endless) }
        } else if !allPlay {
            onSet?(.play)
        }
        // The choice made is drawn once the cues answer; a radio the click turned off stays as shown.
        playRadio.state = allPlay ? .on : .off
        loopRadio.state = allEndless ? .on : .off
    }

    /// Return gives the field up (as on one cue), so the next Undo goes to the cues, not to the text.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        control.endTyping(by: selector)
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let field = obj.object as? NSTextField, field === countField, !isLocked else { return }
        let text = field.stringValue.trimmingCharacters(in: .whitespaces)
        // Clicking into a mixed, empty field and away types nothing.
        if text.isEmpty, shared == nil { return }
        guard let n = Int(text), (1...SlicePlay.most).contains(n) else {
            onInvalid?("timeLoops.invalid.count")
            show(counts: lastCounts, kept: lastKept)
            return
        }
        onSet?(.count(n))
    }

    private var lastCounts: [SlicePlay?] = []
    private var lastKept: [Int] = []
}
