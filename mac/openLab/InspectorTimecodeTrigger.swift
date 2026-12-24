// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Triggers tab's timecode trigger (CUE-09, TRG-04; QLab 5 manual p. 129, UI map `inspector.audio.triggers`):
/// a box, the time (frames at the cue list's format, or real time in hundredths), the pop-up that chooses
/// between the two, and a Capture button that takes the code the cue's list is reading now.
@MainActor
final class TimecodeTriggerRow: NSObject, NSTextFieldDelegate {
    let check = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let field = NSTextField()
    let formatPopup = NSPopUpButton()
    let captureButton = NSButton(title: loc("timecodeTrigger.capture"), target: nil, action: nil)

    /// A change of the shown cues' triggers.
    var onChange: (((inout TimecodeTriggerSpec) -> Void) -> Void)?
    /// Capture clicked.
    var onCapture: (() -> Void)?
    var onRefuse: ((String) -> Void)?
    var isLocked = false {
        didSet { applyLock() }
    }
    private(set) var spec: TimecodeTriggerSpec?
    /// The format of the list the shown cue is in: the field shows and reads frames at its labels.
    private(set) var format = TimecodeSyncSettings.Format.fps30nd
    /// What `render` last put in the field, and in which form.
    private var shownText = ""
    private var shownRealTime: Bool?

    override init() {
        super.init()
        check.setAX("inspector-timecode-trigger", label: loc("timecodeTrigger.enabled"))
        check.toolTip = loc("timecodeTrigger.enabled")
        check.target = self
        check.action = #selector(checkClicked)
        field.setAX("inspector-timecode-trigger-time", label: loc("timecodeTrigger.time"))
        field.delegate = self
        field.target = self
        field.action = #selector(fieldCommitted)
        field.usesSingleLineMode = true
        VideoIOControls.makeSmall(field)
        field.widthAnchor.constraint(equalToConstant: 96).isActive = true
        formatPopup.setAX("inspector-timecode-trigger-format", label: loc("timecodeTrigger.format"))
        for key in ["timecode", "realTime"] { formatPopup.addItem(withTitle: loc("timecodeTrigger.format.\(key)")) }
        formatPopup.target = self
        formatPopup.action = #selector(formatChosen)
        VideoIOControls.makeSmall(formatPopup)
        captureButton.bezelStyle = .roundRect
        VideoIOControls.makeSmall(captureButton)
        captureButton.target = self
        captureButton.action = #selector(captureClicked)
        captureButton.setAX("inspector-timecode-trigger-capture", label: loc("timecodeTrigger.capture"))
    }

    /// The row: label, box, time; the pop-up and Capture follow on that line where the tab is wide, else
    /// sit under the time.
    func makeRow(label: NSView, indent: CGFloat) -> WrappingRow {
        WrappingRow(head: [label, check, field], tail: [formatPopup, captureButton], indent: indent)
    }

    /// `mixedEnabled`: several cues' boxes; `mixedTime`: their times differ, so the field is empty and says so.
    func render(
        _ spec: TimecodeTriggerSpec, format: TimecodeSyncSettings.Format, mixedEnabled: [Bool]? = nil,
        mixedTime: Bool = false
    ) {
        self.spec = spec
        self.format = format
        if let mixedEnabled, Set(mixedEnabled).count > 1 {
            check.allowsMixedState = true
            check.state = .mixed
        } else {
            check.allowsMixedState = false
            check.state = spec.enabled ? .on : .off
        }
        formatPopup.selectItem(at: spec.realTime ? 1 : 0)
        let text = mixedTime ? "" : spec.display(format)
        field.placeholderString = mixedTime ? loc("inspector.mixed") : nil
        // A field being typed in keeps what was typed, unless nothing was or the trigger changed form
        // (Frames, Real time): then the time shows in its new form at once.
        let untouched = field.stringValue == shownText || shownRealTime != spec.realTime
        if field.currentEditor() == nil || untouched, field.stringValue != text { field.stringValue = text }
        shownText = text
        shownRealTime = spec.realTime
        field.textColor = spec.enabled ? .controlTextColor : .disabledControlTextColor
        applyLock()
    }

    private func applyLock() {
        for c in [check, field, formatPopup, captureButton] as [NSControl] { c.isEnabled = !isLocked }
    }

    @objc private func checkClicked() {
        let on = check.state != .off
        check.allowsMixedState = false
        onChange? { $0.enabled = on }
    }

    /// Timecode or real time: the trigger keeps the moment it names, written the other way.
    @objc private func formatChosen() {
        let realTime = formatPopup.indexOfSelectedItem == 1
        let format = self.format
        onChange? { t in
            guard t.realTime != realTime else { return }
            let frame = t.frame(format)
            t.realTime = realTime
            t.take(frame: frame, format: format)
        }
    }

    @objc private func captureClicked() { onCapture?() }

    @objc private func fieldCommitted() { commit() }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard (notification.userInfo?["NSTextMovement"] as? Int) != NSReturnTextMovement else { return }
        commit()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)), let spec else {
            return control.endTyping(by: selector)
        }
        field.stringValue = spec.display(format)
        control.window?.makeFirstResponder(nil)
        return true
    }

    private func commit() {
        guard !isLocked, let spec else { return }
        guard let t = TimecodeTriggerSpec.parse(field.stringValue, realTime: spec.realTime, format: format) else {
            field.stringValue = spec.display(format)
            onRefuse?(loc(spec.realTime ? "timecodeTrigger.refused.realTime" : "timecodeTrigger.refused"))
            return
        }
        var typed = spec
        (typed.hours, typed.minutes, typed.seconds, typed.fraction) = t
        field.stringValue = typed.display(format)
        guard typed != spec else { return }
        onChange? { c in (c.hours, c.minutes, c.seconds, c.fraction) = t }
    }
}

extension TimecodeTriggerSpec {
    /// The frame (an index at `format`'s labels) the trigger fires on, counted as the engine counts it: a
    /// label's own frame (frames past the format's last of a second read as that last, a label drop frame
    /// skips as the next one there is), or for real time the first frame at or after the time.
    func frame(_ format: TimecodeSyncSettings.Format) -> Int {
        let rate = format.rate
        if realTime {
            let secs = Double((hours * 60 + minutes) * 60 + seconds) + Double(fraction) / 100
            return min(max(Int((secs * format.realTimeFPS - 1e-6).rounded(.up)), 0), rate.maxFrame)
        }
        let f = min(fraction, rate.nominal - 1)
        let mark = rate.isDropFrame ? ";" : ":"
        func label(_ frames: Int) -> String {
            String(format: "%d:%02d:%02d%@%02d", hours, minutes, seconds, mark, frames)
        }
        return rate.index(of: label(f)) ?? rate.index(of: label(2)) ?? rate.maxFrame
    }
}

extension InspectorViewController {
    /// The list whose code triggers `cue`: the one it is in, or itself for a list's own trigger.
    private func timecodeList(of cue: Cue) -> CueList? {
        store.model.flatMap { m in m.cueLists.first { $0.id == cue.id } ?? m.list(holding: cue.id) }
    }

    /// The format of the list `cue` is in (a new list's when it is not found).
    func timecodeFormat(of cue: Cue) -> TimecodeSyncSettings.Format {
        timecodeList(of: cue)?.timecodeSettings.format ?? .fps30nd
    }

    func renderTimecodeTrigger(_ cue: Cue) {
        timecodeTrigger.isLocked = isLocked
        timecodeTrigger.render(
            TimecodeTriggerSpec(json: cue.raw["triggers"]?["timecode"]), format: timecodeFormat(of: cue))
    }

    func renderBatchTimecodeTrigger(_ cues: [Cue]) {
        let specs = cues.map { TimecodeTriggerSpec(json: $0.raw["triggers"]?["timecode"]) }
        guard let first = specs.first, let cue = cues.first else { return }
        timecodeTrigger.isLocked = isLocked
        let format = timecodeFormat(of: cue)
        timecodeTrigger.render(
            first, format: format, mixedEnabled: specs.map(\.enabled),
            mixedTime: Set(specs.map { $0.display(format) }).count > 1)
    }

    func wireTimecodeTrigger() {
        let row = timecodeTrigger
        row.onChange = { [weak self] change in
            self?.sendEach(key: "timecodeTrigger") { cue in InspectorEdit.setTimecodeTrigger(cue, change) }
            self?.render()
        }
        row.onRefuse = { [weak self] message in self?.showRefusal(message) }
        row.onCapture = { [weak self] in self?.captureTimecode() }
    }

    /// Capture: each cue shown takes the code its list reads now, rounded to a frame; the box is ticked.
    /// With no code arriving for a cue's list nothing changes and the message line says why.
    func captureTimecode() {
        guard !isLocked, store.model != nil, !editCues.isEmpty else { return }
        view.window?.makeFirstResponder(nil)
        var commands: [Command] = []
        for cue in editCues {
            guard let list = timecodeList(of: cue) else { continue }
            let settings = list.timecodeSettings
            let status = store.timecodeInputs[list.id]
            guard settings.follows, status?.state == .running || status?.state == .freewheel,
                let frame = status?.frame
            else {
                showRefusal(
                    String(
                        format: loc(settings.follows ? "timecodeTrigger.noCode" : "timecodeTrigger.notSynced"),
                        list.name))
                return render()
            }
            if let c = InspectorEdit.setTimecodeTrigger(
                cue,
                { t in
                    t.enabled = true
                    t.take(frame: Int(frame), format: settings.format)
                })
            {
                commands.append(c)
            }
        }
        if let first = editCues.first, let command = Command.transaction(commands) {
            messageLabel.stringValue = ""
            send(command, cue: first.id, key: "timecodeTrigger", revert: [])
        }
        render()
    }
}
