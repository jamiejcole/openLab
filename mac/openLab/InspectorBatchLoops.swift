// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Time & Loops tab while several Audio or Video cues are selected (ED-04, AUD-12, VID-07): only the
/// play count they share, the two choices and the count field as on one cue's tab. A count that
/// differs shows as mixed (neither choice chosen, an empty field); a choice or a typed count is set on
/// every cue with no slices as one undo step. A cue with slices keeps its own slice counts.
@MainActor
final class BatchPlayControls: NSObject, NSTextFieldDelegate {
    let view = NSStackView()
    let countField = NSTextField()
    let playRadio = NSButton(radioButtonWithTitle: loc("timeLoops.play"), target: nil, action: nil)
    let loopRadio = NSButton(radioButtonWithTitle: loc("timeLoops.loop"), target: nil, action: nil)
    let loopMark = NSTextField(labelWithString: SlicePlay.endlessMark)
    private let slicedNote = NSTextField(wrappingLabelWithString: loc("timeLoops.batchSliced"))
    private let rows = NSStackView()
    var onSet: ((SlicePlay) -> Void)?
    var onInvalid: ((String) -> Void)?
    /// What the cues show now: the count they share (nil: they differ or none can take one).
    private(set) var shared: SlicePlay?
    private var kept = 1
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

    /// Shows the counts of the selected cues: `counts` has one entry per cue, nil for a cue with slices.
    func show(counts: [SlicePlay?]) {
        lastCounts = counts
        let settable = counts.compactMap { $0 }
        anySettable = !settable.isEmpty
        shared = settable.first.flatMap { f in settable.allSatisfy { $0 == f } ? f : nil }
        slicedNote.isHidden = counts.allSatisfy { $0 != nil } || counts.isEmpty
        if case .times(let n)? = shared { kept = n }
        playRadio.state = { if case .times? = shared { return .on } else { return .off } }()
        loopRadio.state = shared == .endless ? .on : .off
        if countField.currentEditor() == nil {
            switch shared {
            case .times(let n)?: countField.stringValue = String(n)
            case .endless?: countField.stringValue = String(kept)
            default: countField.stringValue = ""
            }
        }
        countField.placeholderString = settable.isEmpty || shared != nil ? nil : loc("inspector.mixed")
        applyEnabled()
    }

    private func applyEnabled() {
        for c in [playRadio, loopRadio] as [NSControl] { c.isEnabled = anySettable && !isLocked }
        countField.isEnabled = anySettable && !isLocked && shared != .endless
    }

    @objc private func radioChanged(_ sender: NSButton) {
        guard !isLocked, anySettable else { return }
        if sender === loopRadio {
            if shared != .endless { onSet?(.endless) }
        } else if shared == nil || shared == .endless {
            onSet?(.times(kept))
        }
        // The choice made is drawn once the cues answer; a radio the click turned off stays as shown.
        playRadio.state = { if case .times? = shared { return .on } else { return .off } }()
        loopRadio.state = shared == .endless ? .on : .off
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let field = obj.object as? NSTextField, field === countField, !isLocked else { return }
        guard let n = Int(field.stringValue), (1...SlicePlay.most).contains(n) else {
            onInvalid?("timeLoops.invalid.count")
            show(counts: lastCounts)
            return
        }
        onSet?(.times(n))
    }

    private var lastCounts: [SlicePlay?] = []
}
