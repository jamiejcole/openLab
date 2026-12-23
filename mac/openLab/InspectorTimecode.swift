// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Settings tab of a Timecode cue (CT-33; QLab 5 manual pp. 378-379, UI map `inspector.timecode.settings`):
/// the type (linear timecode, the only one openLab has: MIDI timecode is shown and cannot be chosen), the audio
/// patch and output channel the signal goes out on, the frame rate and the start and end times as labels.
@MainActor
final class TimecodePanel: NSObject, NSTextFieldDelegate {
    let view = NSView()
    let ltcRadio = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    let mtcRadio = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    let patchPopup = NSPopUpButton()
    let channelField = NSTextField()
    let ratePopup = NSPopUpButton()
    let startField = NSTextField()
    let endField = NSTextField()

    /// The fields of the shown cue's kind to set.
    var onEdit: (([String: JSONValue]) -> Void)?
    /// Says why an edit was not made.
    var onRefuse: ((String) -> Void)?
    private(set) var shownCue: ModelID?
    private(set) var spec: TimecodeSpec?
    private var patchIDs: [ModelID] = []
    private var patchNames: [String] = []
    private var patchGone = false
    var isLocked = false {
        didSet { applyLock() }
    }

    override init() {
        super.init()
        build()
    }

    private func label(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        l.textColor = .secondaryLabelColor
        l.alignment = .right
        return l
    }

    private func build() {
        ltcRadio.title = loc("inspector.timecode.type.ltc")
        mtcRadio.title = loc("inspector.timecode.type.mtc")
        ltcRadio.state = .on
        // openLab has no MIDI: the choice is drawn as QLab's and the MIDI one cannot be taken.
        mtcRadio.isEnabled = false
        mtcRadio.toolTip = loc("inspector.timecode.type.mtcUnavailable")
        for radio in [ltcRadio, mtcRadio] {
            radio.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            radio.target = self
            radio.action = #selector(typeClicked)
        }
        ltcRadio.setAX("inspector-timecode-type-ltc", label: loc("inspector.timecode.type.ltc"))
        mtcRadio.setAX("inspector-timecode-type-mtc", label: loc("inspector.timecode.type.mtc"))

        patchPopup.setAX("inspector-timecode-patch", label: loc("inspector.timecode.patch"))
        patchPopup.target = self
        patchPopup.action = #selector(patchChosen)
        patchPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 240).isActive = true
        VideoIOControls.makeSmall(patchPopup)

        ratePopup.setAX("inspector-timecode-rate", label: loc("inspector.timecode.rate"))
        for rate in TimecodeRate.allCases { ratePopup.addItem(withTitle: loc(rate.titleKey)) }
        ratePopup.target = self
        ratePopup.action = #selector(rateChosen)
        VideoIOControls.makeSmall(ratePopup)

        for (field, id, key) in [
            (channelField, "inspector-timecode-channel", "inspector.timecode.channel"),
            (startField, "inspector-timecode-start", "inspector.timecode.start"),
            (endField, "inspector-timecode-end", "inspector.timecode.end"),
        ] {
            field.setAX(id, label: loc(key))
            field.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize + 1, weight: .regular)
            field.alignment = .center
            field.target = self
            field.delegate = self
        }
        channelField.action = #selector(channelCommitted)
        startField.action = #selector(startCommitted)
        endField.action = #selector(endCommitted)
        channelField.placeholderString = "0"
        for f in [channelField, startField, endField] {
            f.widthAnchor.constraint(equalToConstant: f === channelField ? 56 : 110).isActive = true
        }

        let typeLine = NSStackView(views: [mtcRadio, ltcRadio])
        typeLine.spacing = 14
        let grid = NSGridView(views: [
            [label("inspector.timecode.type"), typeLine],
            [label("inspector.timecode.patch"), patchPopup],
            [label("inspector.timecode.channel"), channelField],
            [label("inspector.timecode.rate"), ratePopup],
            [label("inspector.timecode.start"), startField],
            [label("inspector.timecode.end"), endField],
        ])
        grid.rowSpacing = 10
        grid.columnSpacing = 8
        grid.column(at: 0).xPlacement = .trailing
        grid.column(at: 1).xPlacement = .leading
        for r in 0..<grid.numberOfRows { grid.row(at: r).yPlacement = .center }
        grid.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(grid)
        NSLayoutConstraint.activate([
            grid.topAnchor.constraint(equalTo: view.topAnchor, constant: 14),
            grid.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            grid.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -12),
        ])
    }

    private func applyLock() {
        for c in [patchPopup, ratePopup, channelField, startField, endField] as [NSControl] { c.isEnabled = !isLocked }
        ltcRadio.isEnabled = !isLocked
    }

    /// Shows `cue`'s settings and the workspace's audio patches. A field being typed in keeps what is typed.
    func render(cue: ModelID, kind: JSONValue?, model: WorkspaceModel) {
        guard let spec = TimecodeSpec(kind: kind) else { return }
        self.spec = spec
        shownCue = cue
        let patches = model.patches
        let names = patches.map { p -> String in
            let name = p.raw["name"]?.stringValue ?? ""
            return name.isEmpty ? loc("settings.audio.untitledPatch") : name
        }
        let ids = patches.map(\.id)
        let current = kind?["patch"]?.stringValue ?? ""
        shownPatch = current
        let gone = !current.isEmpty && !ids.contains { $0.raw == current }
        if ids != patchIDs || names != patchNames || gone != patchGone {
            patchIDs = ids
            patchNames = names
            patchGone = gone
            patchPopup.menu?.removeAllItems()
            for name in names { patchPopup.menu?.addItem(NSMenuItem(title: name, action: nil, keyEquivalent: "")) }
            if gone {
                patchPopup.menu?.addItem(.separator())
                patchPopup.menu?.addItem(
                    NSMenuItem(title: loc("inspector.io.patchGone"), action: nil, keyEquivalent: ""))
            }
        }
        let chosen = ids.firstIndex { $0.raw == current } ?? (gone ? ids.count + 1 : -1)
        if patchPopup.indexOfSelectedItem != chosen { patchPopup.selectItem(at: chosen) }
        if let i = TimecodeRate.allCases.firstIndex(of: spec.rate), ratePopup.indexOfSelectedItem != i {
            ratePopup.selectItem(at: i)
        }
        func set(_ field: NSTextField, _ text: String) {
            // A field holding text typed and not yet taken is left as it is.
            if field !== typing, field.stringValue != text { field.stringValue = text }
        }
        set(channelField, String(spec.channel))
        set(startField, spec.startLabel)
        set(endField, spec.endLabel)
        applyLock()
    }

    /// Return, Tab and a click elsewhere end the typing, and what was typed is taken here. A Return that AppKit
    /// reports as one has been sent by the field's action already.
    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField,
            (notification.userInfo?["NSTextMovement"] as? Int) != NSReturnTextMovement
        else { return }
        if cancelled {
            cancelled = false
            return
        }
        if field === channelField {
            channelCommitted()
        } else if field === startField {
            startCommitted()
        } else if field === endField {
            endCommitted()
        }
    }

    /// The field with text typed in it that has not been taken yet.
    private var typing: NSTextField?

    func controlTextDidChange(_ notification: Notification) {
        typing = notification.object as? NSTextField
    }

    /// Escape gives the field back what the cue holds.
    private var cancelled = false

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)), let spec else {
            return control.endTyping(by: selector)
        }
        cancelled = true
        typing = nil
        if control === channelField {
            channelField.stringValue = String(spec.channel)
        } else if control === startField {
            startField.stringValue = spec.startLabel
        } else if control === endField {
            endField.stringValue = spec.endLabel
        }
        control.window?.makeFirstResponder(nil)
        return true
    }

    @objc private func typeClicked() {
        // Only linear timecode is there to be chosen.
        ltcRadio.state = .on
        mtcRadio.state = .off
    }

    @objc private func patchChosen() {
        let i = patchPopup.indexOfSelectedItem
        guard !isLocked, patchIDs.indices.contains(i), patchIDs[i].raw != shownPatch else { return }
        onEdit?(["patch": .string(patchIDs[i].raw)])
    }

    /// The patch id the cue names now.
    private var shownPatch = ""

    @objc private func rateChosen() {
        let i = ratePopup.indexOfSelectedItem
        guard !isLocked, TimecodeRate.allCases.indices.contains(i), let spec else { return }
        let rate = TimecodeRate.allCases[i]
        if rate != spec.rate { onEdit?(["rate": .string(rate.rawValue)]) }
    }

    @objc private func channelCommitted() {
        typing = nil
        guard !isLocked, let spec else { return }
        let text = channelField.stringValue.trimmingCharacters(in: .whitespaces)
        guard let value = Int(text), (0...Int(UInt16.max)).contains(value) else {
            channelField.stringValue = String(spec.channel)
            onRefuse?(loc("inspector.timecode.channelRefused"))
            return
        }
        if value != spec.channel { onEdit?(["channel": .int(Int64(value))]) }
    }

    @objc private func startCommitted() {
        typing = nil
        guard !isLocked, let spec else { return }
        guard let frame = spec.rate.index(of: startField.stringValue) else {
            startField.stringValue = spec.startLabel
            onRefuse?(loc("inspector.timecode.timeRefused"))
            return
        }
        if let end = spec.end, end < frame {
            startField.stringValue = spec.startLabel
            onRefuse?(loc("inspector.timecode.endBeforeStart"))
            return
        }
        startField.stringValue = spec.rate.label(of: frame)
        if frame != spec.start { onEdit?(["start_frame": .int(Int64(frame))]) }
    }

    @objc private func endCommitted() {
        typing = nil
        guard !isLocked, let spec else { return }
        let text = endField.stringValue.trimmingCharacters(in: .whitespaces)
        if text.isEmpty {
            if spec.end != nil { onEdit?(["end_frame": .null]) } else { endField.stringValue = spec.endLabel }
            return
        }
        guard let frame = spec.rate.index(of: text) else {
            endField.stringValue = spec.endLabel
            onRefuse?(loc("inspector.timecode.timeRefused"))
            return
        }
        if frame < spec.start {
            endField.stringValue = spec.endLabel
            onRefuse?(loc("inspector.timecode.endBeforeStart"))
            return
        }
        endField.stringValue = spec.rate.label(of: frame)
        if frame != (spec.end ?? spec.start) { onEdit?(["end_frame": .int(Int64(frame))]) }
    }
}

extension InspectorViewController {
    /// The Settings tab of a Timecode cue.
    func timecodeTab() -> NSTabViewItem {
        let p = timecodePanel
        p.onEdit = { [weak self] fields in self?.sendTimecode(fields) }
        p.onRefuse = { [weak self] message in self?.showRefusal(message) }
        let item = NSTabViewItem(identifier: "timecode")
        item.label = loc("inspector.tab.timecode")
        item.view = p.view
        return item
    }

    func renderTimecode(_ cue: Cue, model: WorkspaceModel) {
        guard cue.kindType == "timecode" else { return }
        timecodePanel.isLocked = isLocked
        timecodePanel.render(cue: cue.id, kind: cue.raw["kind"], model: model)
    }

    /// Sets the Timecode cue's fields: one undo step each.
    func sendTimecode(_ fields: [String: JSONValue]) {
        guard !isLocked, let cue = cueForEdit, cue.kindType == "timecode" else { return }
        messageLabel.stringValue = ""
        send(
            .setProperty(cue.id, .kindFields(fields)), cue: cue.id,
            key: "timecode.\(fields.keys.sorted().joined(separator: ","))", revert: [],
            refusedAs: loc("inspector.timecode.refused"))
    }
}
