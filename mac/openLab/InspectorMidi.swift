// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The Triggers tab's MIDI trigger (TRG-02; QLab 5 manual p. 129, UI map `inspector.midi.triggers`): a box, the
/// message, the two bytes it matches (a number, `>n`, `<n` or any), a Capture button that takes them from the
/// next message a device sends, and the channel it listens on (the workspace's, any, or 1 to 16) on a second
/// line. While capturing, the byte fields show a waiting mark.
@MainActor
final class MidiTriggerRow: NSObject, NSTextFieldDelegate {
    let check = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let commandPopup = NSPopUpButton()
    let byte1Field = NSTextField()
    let byte2Field = NSTextField()
    let byte1Label = NSTextField(labelWithString: "")
    let byte2Label = NSTextField(labelWithString: "")
    let captureButton = NSButton(title: "", target: nil, action: nil)
    let channelPopup = NSPopUpButton()

    /// A change of the shown cues' triggers.
    var onChange: (((inout MidiTriggerSpec) -> Void) -> Void)?
    /// Capture clicked: start (true) or cancel (false) the wait.
    var onCapture: ((Bool) -> Void)?
    var onRefuse: ((String) -> Void)?
    /// Waiting for a captured message: the fields show the waiting mark.
    var waiting = false {
        didSet { if waiting != oldValue, let spec { render(spec, workspaceChannel: workspaceChannel) } }
    }
    var isLocked = false {
        didSet { applyLock() }
    }
    private(set) var spec: MidiTriggerSpec?
    private var workspaceChannel: Int?

    override init() {
        super.init()
        check.setAX("inspector-midi-trigger", label: loc("inspector.midiTrigger.enabled"))
        check.toolTip = loc("inspector.midiTrigger.enabled")
        check.target = self
        check.action = #selector(checkClicked)
        for c in MidiCommand.triggers { commandPopup.addItem(withTitle: loc(c.titleKey)) }
        commandPopup.target = self
        commandPopup.action = #selector(commandChosen)
        commandPopup.setAX("inspector-midi-trigger-command", label: loc("inspector.midiTrigger.command"))
        channelPopup.target = self
        channelPopup.action = #selector(channelChosen)
        channelPopup.setAX("inspector-midi-trigger-channel", label: loc("inspector.midiTrigger.channel"))
        for p in [commandPopup, channelPopup] { VideoIOControls.makeSmall(p) }
        for (n, field) in [byte1Field, byte2Field].enumerated() {
            field.delegate = self
            field.alignment = .center
            field.target = self
            field.action = #selector(fieldCommitted(_:))
            VideoIOControls.makeSmall(field)
            field.widthAnchor.constraint(equalToConstant: 44).isActive = true
            field.setAX("inspector-midi-trigger-byte\(n + 1)", label: loc("inspector.midiTrigger.byte\(n + 1)"))
        }
        for l in [byte1Label, byte2Label] {
            l.font = .systemFont(ofSize: 9)
            l.textColor = .secondaryLabelColor
            l.alignment = .center
        }
        captureButton.title = loc("settings.oscControls.capture")
        captureButton.bezelStyle = .roundRect
        captureButton.setButtonType(.pushOnPushOff)
        VideoIOControls.makeSmall(captureButton)
        captureButton.target = self
        captureButton.action = #selector(captureClicked)
        captureButton.setAX("inspector-midi-trigger-capture", label: loc("inspector.midiTrigger.capture"))
        captureButton.holdWidth(for: [loc("settings.oscControls.capture"), loc("settings.oscControls.waiting")])
    }

    /// The row: label, box, message, bytes (each over its name) and Capture; the channel on the line below
    /// where the tab is narrow, else after them.
    func makeRow(label: NSView, indent: CGFloat) -> WrappingRow {
        func stacked(_ field: NSTextField, _ name: NSTextField) -> NSStackView {
            let s = NSStackView(views: [field, name])
            s.orientation = .vertical
            s.distribution = .fill
            s.spacing = 1
            return s
        }
        return WrappingRow(
            head: [
                label, check, commandPopup, stacked(byte1Field, byte1Label), stacked(byte2Field, byte2Label),
            ],
            // In a narrow inspector Capture goes down with the channel, so the row is no wider than the others.
            tail: [captureButton, channelPopup], indent: indent)
    }

    func render(_ spec: MidiTriggerSpec, workspaceChannel: Int?, mixedEnabled: [Bool]? = nil) {
        self.spec = spec
        self.workspaceChannel = workspaceChannel
        if let mixedEnabled, Set(mixedEnabled).count > 1 {
            check.allowsMixedState = true
            check.state = .mixed
        } else {
            check.allowsMixedState = false
            check.state = spec.enabled ? .on : .off
        }
        commandPopup.selectItem(at: MidiCommand.triggers.firstIndex(of: spec.command) ?? 0)
        let titles =
            [
                String(
                    format: loc("inspector.midiTrigger.workspaceChannel"),
                    workspaceChannel.map(String.init) ?? loc("inspector.midiTrigger.anyShort")),
                loc("inspector.midiTrigger.anyChannel"),
            ] + (1...16).map { String(format: loc("settings.midiControls.channelN"), $0) }
        if channelPopup.itemTitles != titles {
            channelPopup.removeAllItems()
            channelPopup.addItems(withTitles: titles)
        }
        switch spec.channel {
        case .workspace: channelPopup.selectItem(at: 0)
        case .any: channelPopup.selectItem(at: 1)
        case .number(let n): channelPopup.selectItem(at: n + 1)
        }
        byte1Label.stringValue = spec.command.byte1Key.map(loc) ?? ""
        byte2Label.stringValue = spec.command.byte2Key.map(loc) ?? ""
        let mark = loc("midi.capture.waiting")
        set(byte1Field, waiting ? mark : spec.byte1.text)
        set(byte2Field, waiting ? mark : spec.usesByte2 ? spec.byte2.text : "")
        let faint = spec.enabled ? NSColor.controlTextColor : .disabledControlTextColor
        for f in [byte1Field, byte2Field] { f.textColor = faint }
        captureButton.state = waiting ? .on : .off
        captureButton.title = loc(waiting ? "settings.oscControls.waiting" : "settings.oscControls.capture")
        applyLock()
    }

    private func set(_ field: NSTextField, _ text: String) {
        if field.currentEditor() == nil || waiting, field.stringValue != text { field.stringValue = text }
    }

    private func applyLock() {
        for c in [check, commandPopup, channelPopup, captureButton] as [NSControl] { c.isEnabled = !isLocked }
        byte1Field.isEnabled = !isLocked && !waiting
        byte2Field.isEnabled = !isLocked && !waiting && spec?.usesByte2 != false
    }

    @objc private func checkClicked() {
        let on = check.state != .off
        check.allowsMixedState = false
        onChange? { $0.enabled = on }
    }

    @objc private func commandChosen() {
        let i = commandPopup.indexOfSelectedItem
        guard MidiCommand.triggers.indices.contains(i) else { return }
        let command = MidiCommand.triggers[i]
        onChange? { $0.command = command }
    }

    @objc private func channelChosen() {
        let i = channelPopup.indexOfSelectedItem
        let channel: MidiTriggerSpec.Channel = i <= 0 ? .workspace : i == 1 ? .any : .number(i - 1)
        onChange? { $0.channel = channel }
    }

    @objc private func captureClicked() {
        onCapture?(captureButton.state == .on)
    }

    @objc private func fieldCommitted(_ sender: NSTextField) { commit(sender) }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField,
            (notification.userInfo?["NSTextMovement"] as? Int) != NSReturnTextMovement
        else { return }
        commit(field)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)), let spec else {
            return control.endTyping(by: selector)
        }
        if let field = control as? NSTextField {
            field.stringValue = field === byte1Field ? spec.byte1.text : spec.byte2.text
        }
        control.window?.makeFirstResponder(nil)
        return true
    }

    private func commit(_ field: NSTextField) {
        guard !isLocked, !waiting, let spec else { return }
        let first = field === byte1Field
        guard let match = MidiByteMatch(typed: field.stringValue) else {
            field.stringValue = first ? spec.byte1.text : spec.byte2.text
            onRefuse?(loc("midi.byte.refused"))
            return
        }
        field.stringValue = match.text
        guard match != (first ? spec.byte1 : spec.byte2) else { return }
        onChange? { if first { $0.byte1 = match } else { $0.byte2 = match } }
    }
}

/// The Settings tab of a MIDI cue (CT-31; QLab 5 manual pp. 373-375, UI map `inspector.midi.settings`): the MIDI
/// patch (with items that open the MIDI settings and make a patch on an output), the message type and a
/// button that sends the message now; under them the type's own fields: a voice message's command, channel
/// and bytes (a pitch bend's value), with a fade over the cue's duration to a value for the commands that can
/// fade; an MSC message's command format, command, device ID and cue number, list and path; a SysEx message's
/// hex text. Why the cue cannot send (no patch, its device not connected, a SysEx text that does not read) is
/// said in red under the top line.
@MainActor
final class MidiCuePanel: NSObject, NSTextFieldDelegate {
    let view = NSView()
    let patchPopup = NSPopUpButton()
    let typePopup = NSPopUpButton()
    let sendButton = NSButton(title: "", target: nil, action: nil)
    let problemLabel = NSTextField(wrappingLabelWithString: "")

    let commandPopup = NSPopUpButton()
    let channelField = NSTextField()
    let byte1Field = NSTextField()
    let byte2Field = NSTextField()
    let bendField = NSTextField()
    let byte1Label = NSTextField(labelWithString: "")
    let byte2Label = NSTextField(labelWithString: "")
    let fadeCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let durationField = NSTextField()
    let fadeToField = NSTextField()

    let formatPopup = NSPopUpButton()
    let mscCommandPopup = NSPopUpButton()
    let mscDeviceField = NSTextField()
    let qNumberField = NSTextField()
    let qListField = NSTextField()
    let qPathField = NSTextField()

    let sysexField = LinesField()

    private let voiceView = NSStackView()
    private let mscView = NSGridView()
    private let sysexView = NSStackView()
    private var byte1Box: NSView?
    private var byte2Box: NSView?
    private var bendBox: NSView?
    private var fadeLine: NSView?

    /// The fields of the shown cue's kind to set.
    var onEdit: (([String: JSONValue]) -> Void)?
    var onRefuse: ((String) -> Void)?
    var onSend: (() -> Void)?
    var onOpenSettings: (() -> Void)?
    /// Make a patch on this output and choose it.
    var onNewPatch: ((String) -> Void)?
    private(set) var spec: MidiCueSpec?
    private var patchIDs: [ModelID] = []
    var isLocked = false {
        didSet { applyLock() }
    }

    static let openSettingsTag = 1
    static let newPatchTag = 2

    override init() {
        super.init()
        build()
    }

    private static func label(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        l.textColor = .secondaryLabelColor
        l.alignment = .right
        return l
    }

    /// A number field with its name under it, as QLab draws a voice message's fields.
    private func box(_ field: NSTextField, _ name: NSTextField) -> NSView {
        name.font = .systemFont(ofSize: 9)
        name.textColor = .secondaryLabelColor
        name.alignment = .center
        let s = NSStackView(views: [field, name])
        s.orientation = .vertical
        s.distribution = .fill
        s.spacing = 1
        return s
    }

    private func numberField(_ field: NSTextField, _ id: String, _ key: String, width: CGFloat = 56) {
        field.setAX("inspector-midi-\(id)", label: loc(key))
        field.alignment = .center
        field.delegate = self
        field.target = self
        field.action = #selector(fieldCommitted(_:))
        VideoIOControls.makeSmall(field)
        field.widthAnchor.constraint(equalToConstant: width).isActive = true
    }

    private func build() {
        patchPopup.setAX("inspector-midi-patch", label: loc("inspector.midi.patch"))
        patchPopup.target = self
        patchPopup.action = #selector(patchChosen)
        patchPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 180).isActive = true
        for t in MidiCueSpec.MessageType.allCases { typePopup.addItem(withTitle: loc(t.titleKey)) }
        typePopup.setAX("inspector-midi-type", label: loc("inspector.midi.type"))
        typePopup.target = self
        typePopup.action = #selector(typeChosen)
        sendButton.title = loc("inspector.midi.send")
        sendButton.bezelStyle = .rounded
        sendButton.target = self
        sendButton.action = #selector(sendClicked)
        sendButton.setAX("inspector-midi-send", label: loc("inspector.midi.send"))
        for c in [patchPopup, typePopup, sendButton] as [NSControl] { VideoIOControls.makeSmall(c) }
        problemLabel.textColor = .systemRed
        problemLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        problemLabel.setAX("inspector-midi-problem")
        problemLabel.preferredMaxLayoutWidth = 520
        let top = NSStackView(views: [
            Self.label("inspector.midi.patch"), patchPopup, Self.label("inspector.midi.type"), typePopup, sendButton,
        ])
        top.spacing = 8
        top.alignment = .firstBaseline

        // Voice.
        for c in MidiCommand.allCases { commandPopup.addItem(withTitle: loc(c.titleKey)) }
        commandPopup.setAX("inspector-midi-command", label: loc("inspector.midi.command"))
        commandPopup.target = self
        commandPopup.action = #selector(commandChosen)
        VideoIOControls.makeSmall(commandPopup)
        numberField(channelField, "channel", "inspector.midi.channel", width: 44)
        numberField(byte1Field, "byte1", "inspector.midi.byte1", width: 48)
        numberField(byte2Field, "byte2", "inspector.midi.byte2", width: 48)
        numberField(bendField, "bend", "midi.byte.bend", width: 64)
        let channelName = NSTextField(labelWithString: loc("inspector.midi.channel"))
        let bendName = NSTextField(labelWithString: loc("midi.byte.bend"))
        byte1Box = box(byte1Field, byte1Label)
        byte2Box = box(byte2Field, byte2Label)
        bendBox = box(bendField, bendName)
        let fields = NSStackView(views: [
            box(channelField, channelName), byte1Box ?? NSView(), byte2Box ?? NSView(), bendBox ?? NSView(),
        ])
        fields.spacing = 10
        fields.alignment = .top
        let commandLine = NSStackView(views: [Self.label("inspector.midi.command"), commandPopup, fields])
        commandLine.spacing = 8
        commandLine.alignment = .firstBaseline
        fadeCheck.title = loc("inspector.midi.fade")
        fadeCheck.setAX("inspector-midi-fade", label: loc("inspector.midi.fade"))
        fadeCheck.target = self
        fadeCheck.action = #selector(fadeClicked)
        VideoIOControls.makeSmall(fadeCheck)
        numberField(durationField, "duration", "inspector.midi.duration", width: 80)
        numberField(fadeToField, "fade-to", "inspector.midi.fadeTo", width: 64)
        let fade = NSStackView(views: [
            fadeCheck, durationField, Self.label("inspector.midi.fadeTo"), fadeToField,
        ])
        fade.spacing = 8
        fade.alignment = .firstBaseline
        fadeLine = fade
        voiceView.setViews([commandLine, fade], in: .leading)
        voiceView.orientation = .vertical
        voiceView.distribution = .fill
        voiceView.alignment = .leading
        voiceView.spacing = 12

        // MSC.
        for format in MscFormat.general { formatPopup.addItem(withTitle: loc("midi.msc.format.\(format.key)")) }
        formatPopup.setAX("inspector-midi-msc-format", label: loc("inspector.midi.mscFormat"))
        for c in MscCommand.allCases { mscCommandPopup.addItem(withTitle: loc(c.titleKey)) }
        mscCommandPopup.setAX("inspector-midi-msc-command", label: loc("inspector.midi.command"))
        for p in [formatPopup, mscCommandPopup] {
            p.target = self
            p.action = #selector(mscPopupChosen(_:))
            VideoIOControls.makeSmall(p)
        }
        numberField(mscDeviceField, "msc-device", "inspector.midi.mscDevice", width: 44)
        for (f, id, key) in [
            (qNumberField, "q-number", "inspector.midi.qNumber"), (qListField, "q-list", "inspector.midi.qList"),
            (qPathField, "q-path", "inspector.midi.qPath"),
        ] {
            numberField(f, id, key, width: 90)
            f.alignment = .left
            // One line: a long entry scrolls while it is typed and ends in an ellipsis after.
            f.cell?.wraps = false
            f.cell?.isScrollable = true
            f.lineBreakMode = .byTruncatingTail
            f.cell?.usesSingleLineMode = true
        }
        let q = NSStackView(views: [
            qNumberField, Self.label("inspector.midi.qList"), qListField, Self.label("inspector.midi.qPath"),
            qPathField,
        ])
        q.spacing = 8
        q.alignment = .firstBaseline
        for row in [
            [Self.label("inspector.midi.mscFormat"), formatPopup],
            [Self.label("inspector.midi.command"), mscCommandPopup],
            [Self.label("inspector.midi.mscDevice"), mscDeviceField],
            [Self.label("inspector.midi.qNumber"), q],
        ] {
            mscView.addRow(with: row)
        }
        mscView.rowSpacing = 8
        mscView.columnSpacing = 8
        mscView.column(at: 0).xPlacement = .trailing
        mscView.rowAlignment = .firstBaseline

        // SysEx.
        sysexField.setAX("inspector-midi-sysex", label: loc("inspector.midi.sysex"))
        sysexField.delegate = self
        sysexField.target = self
        sysexField.action = #selector(fieldCommitted(_:))
        sysexField.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        sysexField.placeholderString = loc("inspector.midi.sysexPlaceholder")
        sysexField.usesSingleLineMode = false
        sysexField.cell?.wraps = true
        sysexField.cell?.isScrollable = false
        sysexField.widthAnchor.constraint(greaterThanOrEqualToConstant: 360).isActive = true
        sysexField.heightAnchor.constraint(equalToConstant: 64).isActive = true
        let sysexNote = NSTextField(wrappingLabelWithString: loc("inspector.midi.sysexNote"))
        sysexNote.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        sysexNote.textColor = .secondaryLabelColor
        sysexView.setViews([sysexField, sysexNote], in: .leading)
        sysexView.orientation = .vertical
        sysexView.distribution = .fill
        sysexView.alignment = .leading
        sysexView.spacing = 6

        let column = NSStackView(views: [top, problemLabel, voiceView, mscView, sysexView])
        column.orientation = .vertical
        column.distribution = .fill
        column.alignment = .leading
        column.spacing = 10
        column.setCustomSpacing(4, after: top)
        column.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: view.topAnchor, constant: 12),
            column.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            column.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -12),
        ])
    }

    private var fields: [NSTextField] {
        [
            channelField, byte1Field, byte2Field, bendField, durationField, fadeToField, mscDeviceField, qNumberField,
            qListField, qPathField, sysexField,
        ]
    }

    private func applyLock() {
        for c in [patchPopup, typePopup, commandPopup, fadeCheck, formatPopup, mscCommandPopup] as [NSControl] {
            c.isEnabled = !isLocked
        }
        for f in fields { f.isEditable = !isLocked }
        // Sending now edits nothing; Show Mode leaves it, as a Network cue's Send.
        durationField.isEnabled = spec?.fades == true
        fadeToField.isEnabled = spec?.fades == true
    }

    /// Shows the cue's settings, the workspace's MIDI patches and outputs, and why the cue cannot send.
    func render(kind: JSONValue?, model: WorkspaceModel, outputs: [String]?, problem: String?) {
        guard let spec = MidiCueSpec(kind: kind) else { return }
        self.spec = spec
        renderPatches(spec: spec, model: model, outputs: outputs)
        typePopup.selectItem(at: MidiCueSpec.MessageType.allCases.firstIndex(of: spec.messageType) ?? 0)
        problemLabel.stringValue = problem ?? ""
        problemLabel.isHidden = problem == nil
        voiceView.isHidden = spec.messageType != .voice
        mscView.isHidden = spec.messageType != .msc
        sysexView.isHidden = spec.messageType != .sysex
        // Voice.
        commandPopup.selectItem(at: MidiCommand.allCases.firstIndex(of: spec.command) ?? 0)
        byte1Label.stringValue = spec.command.byte1Key.map(loc) ?? ""
        byte2Label.stringValue = spec.command.byte2Key.map(loc) ?? ""
        byte1Box?.isHidden = spec.command.byte1Key == nil
        byte2Box?.isHidden = spec.command.byte2Key == nil
        bendBox?.isHidden = spec.command != .pitchBend
        fadeLine?.isHidden = !spec.command.fades
        fadeCheck.state = spec.fade ? .on : .off
        set(channelField, String(spec.channel))
        set(byte1Field, String(spec.byte1))
        set(byte2Field, String(spec.byte2))
        set(bendField, String(spec.bend))
        set(durationField, CueTime.precise(spec.duration))
        set(fadeToField, String(spec.fadeTo))
        // MSC.
        formatPopup.selectItem(at: MscFormat.general.firstIndex { $0.value == spec.mscFormat } ?? -1)
        mscCommandPopup.selectItem(at: MscCommand.allCases.firstIndex(of: spec.mscCommand) ?? 0)
        set(mscDeviceField, String(spec.mscDeviceID))
        set(qNumberField, spec.qNumber)
        set(qListField, spec.qList)
        set(qPathField, spec.qPath)
        qNumberField.isEnabled = spec.mscCommand.sendsNumber
        qPathField.isEnabled = spec.mscCommand.sendsNumber
        qListField.isEnabled = spec.mscCommand.sendsList
        set(sysexField, spec.sysex)
        applyLock()
    }

    private func set(_ field: NSTextField, _ text: String) {
        if field.currentEditor() == nil, field.stringValue != text { field.stringValue = text }
    }

    private func renderPatches(spec: MidiCueSpec, model: WorkspaceModel, outputs: [String]?) {
        let menu = NSMenu()
        menu.addItem(NSMenuItem(title: loc("inspector.midi.noPatch"), action: nil, keyEquivalent: ""))
        patchIDs = model.midiPatches.map(\.id)
        for p in model.midiPatches {
            let name = p.raw["name"]?.stringValue ?? ""
            menu.addItem(
                NSMenuItem(
                    title: name.isEmpty ? loc("inspector.midi.untitledPatch") : name, action: nil, keyEquivalent: ""))
        }
        var selected = spec.patch.flatMap { id in patchIDs.firstIndex(of: id).map { $0 + 1 } } ?? 0
        if let id = spec.patch, !patchIDs.contains(id) {
            menu.addItem(NSMenuItem(title: loc("inspector.io.patchGone"), action: nil, keyEquivalent: ""))
            selected = menu.numberOfItems - 1
        }
        menu.addItem(.separator())
        let open = NSMenuItem(title: loc("inspector.midi.openSettings"), action: nil, keyEquivalent: "")
        open.tag = Self.openSettingsTag
        menu.addItem(open)
        let new = NSMenuItem(title: loc("inspector.midi.newPatch"), action: nil, keyEquivalent: "")
        let devices = NSMenu()
        for name in outputs ?? [] {
            let item = NSMenuItem(title: name, action: #selector(newPatchChosen(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = name
            devices.addItem(item)
        }
        if devices.items.isEmpty {
            let none = NSMenuItem(title: loc("inspector.midi.noOutputs"), action: nil, keyEquivalent: "")
            none.isEnabled = false
            devices.addItem(none)
        }
        new.submenu = devices
        new.tag = Self.newPatchTag
        menu.addItem(new)
        if patchPopup.itemTitles != menu.items.map(\.title)
            || patchPopup.lastItem?.submenu?.items.map(\.title)
                != devices.items.map(\.title)
        {
            patchPopup.menu = menu
        }
        patchPopup.selectItem(at: selected)
    }

    // MARK: Actions

    @objc private func patchChosen() {
        guard !isLocked, let spec else { return }
        let i = patchPopup.indexOfSelectedItem
        if patchPopup.selectedItem?.tag == Self.openSettingsTag {
            onOpenSettings?()
        } else if i == 0 {
            if spec.patch != nil { onEdit?(["patch": .null]) }
        } else if patchIDs.indices.contains(i - 1), patchIDs[i - 1] != spec.patch {
            onEdit?(["patch": .string(patchIDs[i - 1].raw)])
        }
        restoreSelection()
    }

    @objc private func newPatchChosen(_ sender: NSMenuItem) {
        guard !isLocked, let name = sender.representedObject as? String else { return }
        onNewPatch?(name)
    }

    /// A pop-up item that is an action (open the settings) leaves the cue's patch chosen.
    private func restoreSelection() {
        guard let spec else { return }
        let selected = spec.patch.flatMap { id in patchIDs.firstIndex(of: id).map { $0 + 1 } } ?? 0
        patchPopup.selectItem(at: selected)
    }

    @objc private func typeChosen() {
        let i = typePopup.indexOfSelectedItem
        guard !isLocked, MidiCueSpec.MessageType.allCases.indices.contains(i), let spec else { return }
        let type = MidiCueSpec.MessageType.allCases[i]
        if type != spec.messageType { onEdit?(["message_type": .string(type.rawValue)]) }
    }

    @objc private func commandChosen() {
        let i = commandPopup.indexOfSelectedItem
        guard !isLocked, MidiCommand.allCases.indices.contains(i), let spec else { return }
        let command = MidiCommand.allCases[i]
        if command != spec.command { onEdit?(["command": .string(command.rawValue)]) }
    }

    @objc private func fadeClicked() {
        guard !isLocked, let spec else { return }
        let on = fadeCheck.state == .on
        if on != spec.fade { onEdit?(["fade": .bool(on)]) }
    }

    @objc private func mscPopupChosen(_ sender: NSPopUpButton) {
        guard !isLocked, let spec else { return }
        let i = sender.indexOfSelectedItem
        if sender === formatPopup, MscFormat.general.indices.contains(i) {
            let value = MscFormat.general[i].value
            if value != spec.mscFormat { onEdit?(["msc_format": .int(Int64(value))]) }
        } else if sender === mscCommandPopup, MscCommand.allCases.indices.contains(i) {
            let c = MscCommand.allCases[i]
            if c != spec.mscCommand { onEdit?(["msc_command": .string(c.rawValue)]) }
        }
    }

    @objc private func sendClicked() { onSend?() }

    @objc private func fieldCommitted(_ sender: NSTextField) { commit(sender) }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField,
            (notification.userInfo?["NSTextMovement"] as? Int) != NSReturnTextMovement
        else { return }
        if cancelled {
            cancelled = false
            return
        }
        commit(field)
    }

    private var cancelled = false

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        // Return in the SysEx text ends it, as in the other fields; Option-Return is a new line there.
        if selector == #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)), control === sysexField {
            textView.insertNewlineIgnoringFieldEditor(nil)
            return true
        }
        guard selector == #selector(NSResponder.cancelOperation(_:)), let spec else {
            return control.endTyping(by: selector)
        }
        cancelled = true
        if let field = control as? NSTextField { render(spec: spec, field: field) }
        control.window?.makeFirstResponder(nil)
        return true
    }

    private func render(spec: MidiCueSpec, field: NSTextField) {
        let text: String
        switch field {
        case channelField: text = String(spec.channel)
        case byte1Field: text = String(spec.byte1)
        case byte2Field: text = String(spec.byte2)
        case bendField: text = String(spec.bend)
        case durationField: text = CueTime.precise(spec.duration)
        case fadeToField: text = String(spec.fadeTo)
        case mscDeviceField: text = String(spec.mscDeviceID)
        case qNumberField: text = spec.qNumber
        case qListField: text = spec.qList
        case qPathField: text = spec.qPath
        default: text = spec.sysex
        }
        field.stringValue = text
    }

    /// The typed text of `field`: a number in its range, a time, or text, set on the cue; anything else is
    /// refused with the range and the field shows the cue's value again.
    private func commit(_ field: NSTextField) {
        guard !isLocked, let spec else { return }
        let text = field.stringValue
        func number(_ key: String, _ range: ClosedRange<Int>, _ now: Int) {
            guard let n = MidiNumberField.value(text, in: range) else {
                render(spec: spec, field: field)
                onRefuse?(String(format: loc("inspector.midi.numberRefused"), range.lowerBound, range.upperBound))
                return
            }
            field.stringValue = String(n)
            if n != now { onEdit?([key: .int(Int64(n))]) }
        }
        switch field {
        case channelField: number("channel", 1...16, spec.channel)
        case byte1Field: number("byte1", 0...127, spec.byte1)
        case byte2Field: number("byte2", 0...127, spec.byte2)
        case bendField: number("bend", 0...16383, spec.bend)
        case fadeToField: number("fade_to", 0...spec.fadeMax, spec.fadeTo)
        case mscDeviceField: number("msc_device_id", 0...127, spec.mscDeviceID)
        case durationField:
            guard let seconds = CueTime.parse(text), seconds >= 0 else {
                render(spec: spec, field: field)
                onRefuse?(loc("inspector.invalid.time"))
                return
            }
            field.stringValue = CueTime.precise(seconds)
            if abs(seconds - spec.duration) > 0.0005 { onEdit?(["duration": .double(seconds)]) }
        case qNumberField, qListField, qPathField:
            let (key, now) =
                field === qNumberField
                ? ("q_number", spec.qNumber) : field === qListField ? ("q_list", spec.qList) : ("q_path", spec.qPath)
            if let problem = MscField.problem(text) {
                render(spec: spec, field: field)
                onRefuse?(problem)
                return
            }
            if text != now { onEdit?([key: .string(text)]) }
        case sysexField: if text != spec.sysex { onEdit?(["sysex": .string(text)]) }
        default: break
        }
    }
}

extension InspectorViewController {
    /// The Settings tab of a MIDI cue.
    func midiTab() -> NSTabViewItem {
        let p = midiPanel
        p.onEdit = { [weak self] fields in self?.sendMidi(fields) }
        p.onRefuse = { [weak self] message in self?.showRefusal(message) }
        p.onSend = { [weak self] in self?.midiSendClicked() }
        p.onOpenSettings = { [weak self] in self?.onOpenMidiSettings?() }
        p.onNewPatch = { [weak self] device in self?.newMidiPatch(on: device) }
        let item = NSTabViewItem(identifier: "midi")
        item.label = loc("inspector.tab.midi")
        item.view = p.view
        return item
    }

    func renderMidi(_ cue: Cue, model: WorkspaceModel) {
        guard cue.kindType == "midi" else { return }
        midiPanel.isLocked = isLocked
        let label = WarningRows.labeler(model)
        let problems = store.problems[cue.id] ?? []
        let text =
            problems.isEmpty
            ? nil : problems.map { ProblemText.problem($0, label: label, kind: "midi") }.joined(separator: "\n")
        midiPanel.render(kind: cue.raw["kind"], model: model, outputs: store.midiDevices?.outputs, problem: text)
    }

    /// Sets the MIDI cue's fields: one undo step each.
    func sendMidi(_ fields: [String: JSONValue]) {
        guard !isLocked, let cue = cueForEdit, cue.kindType == "midi" else { return }
        messageLabel.stringValue = ""
        send(
            .setProperty(cue.id, .kindFields(fields)), cue: cue.id,
            key: "midi.\(fields.keys.sorted().joined(separator: ","))", revert: [],
            refusedAs: loc("inspector.midi.refused"))
    }

    /// Sends the message now (`preview`): the playhead and the cue's state stay. Typing not yet taken goes
    /// first, so what is sent is what the fields show.
    func midiSendClicked() {
        guard let cue, cue.kindType == "midi" else { return }
        let id = cue.id
        view.window?.makeFirstResponder(nil)
        Task { @MainActor [weak self] in
            guard let self, await commitPendingEdits() else { return }
            onTransport?(.preview(cue: id, audition: store.alwaysAudition))
        }
    }

    /// Makes a patch on `device` (named after it) and chooses it for the shown cue, in one undo step.
    func newMidiPatch(on device: String) {
        guard !isLocked, let cue = cueForEdit, cue.kindType == "midi" else { return }
        let names = (store.model?.midiPatches ?? []).map { $0.raw["name"]?.stringValue ?? "" }
        let patch = MidiSettingsPane.patchJSON(name: MidiSettingsPane.distinct(device, among: names), device: device)
        guard let raw = patch["id"]?.stringValue,
            let command = Command.transaction([
                .addMidiPatch(patch, index: names.count),
                .setProperty(cue.id, .kindFields(["patch": .string(raw)])),
            ])
        else { return }
        send(command, cue: cue.id, key: "midiPatch", revert: [], refusedAs: loc("inspector.midi.refused"))
    }

    // MARK: MIDI trigger

    func renderMidiTrigger(_ cue: Cue) {
        midiTrigger.isLocked = isLocked
        midiTrigger.render(
            MidiTriggerSpec(json: cue.raw["triggers"]?["midi"]), workspaceChannel: workspaceMidiChannel)
    }

    func renderBatchMidiTrigger(_ cues: [Cue]) {
        let specs = cues.map { MidiTriggerSpec(json: $0.raw["triggers"]?["midi"]) }
        guard let first = specs.first else { return }
        midiTrigger.isLocked = isLocked
        midiTrigger.render(first, workspaceChannel: workspaceMidiChannel, mixedEnabled: specs.map(\.enabled))
    }

    private var workspaceMidiChannel: Int? {
        MidiControlsSpec(json: store.model?.settings["midi_controls"]).channel
    }

    func wireMidiTrigger() {
        let row = midiTrigger
        row.onChange = { [weak self] change in
            self?.sendEach(key: "midiTrigger") { cue in InspectorEdit.setMidiTrigger(cue, change) }
            self?.render()
        }
        row.onRefuse = { [weak self] message in self?.showRefusal(message) }
        row.onCapture = { [weak self] on in self?.midiCapture(on) }
        midiCaptureSub = store.midiCaptured.sink { [weak self] message in self?.midiCaptured(message) }
    }

    /// Capture: the next MIDI voice message a device sends becomes the trigger of the cues shown now.
    func midiCapture(_ on: Bool) {
        guard on, !isLocked, !editCues.isEmpty else {
            endMidiCapture()
            return
        }
        view.window?.makeFirstResponder(nil)
        midiCaptureCues = editCues.map(\.id)
        midiTrigger.waiting = true
        Task { @MainActor [weak self, store] in
            guard case .failure(let e) = await store.setMidiCapture(true) else { return }
            self?.midiCaptureCues = []
            self?.midiTrigger.waiting = false
            self?.showRefusal(e.detailText)
        }
    }

    /// Ends a wait, if this inspector started one: nothing changes.
    func endMidiCapture() {
        guard midiTrigger.waiting else { return }
        midiTrigger.waiting = false
        midiCaptureCues = []
        Task { [store] in await store.setMidiCapture(false) }
    }

    private func midiCaptured(_ message: MidiVoiceMessage) {
        guard midiTrigger.waiting else { return }
        let ids = midiCaptureCues
        midiTrigger.waiting = false
        midiCaptureCues = []
        guard let command = MidiCommand(rawValue: message.command), MidiCommand.triggers.contains(command) else {
            showRefusal(loc("settings.midiControls.captureUnusable"))
            return render()
        }
        let cues = ids.compactMap { store.model?.cue($0) }.map(withPendingEdits)
        let commands = cues.compactMap { cue in
            InspectorEdit.setMidiTrigger(cue) { t in
                t.command = command
                t.channel = .number(Int(message.channel))
                t.byte1 = .value(Int(message.data1))
                if command.byte2Key != nil { t.byte2 = .value(Int(message.data2)) }
            }
        }
        if let first = cues.first, let command = Command.transaction(commands) {
            send(command, cue: first.id, key: "midiTrigger", revert: [])
        }
        render()
    }
}

extension NSButton {
    /// Holds the button at the width of its widest title, so a Capture button that reads Waiting… while it
    /// waits does not move what follows it.
    func holdWidth(for titles: [String]) {
        let current = title
        var widest: CGFloat = 0
        for t in titles {
            title = t
            widest = max(widest, intrinsicContentSize.width)
        }
        title = current
        widthAnchor.constraint(equalToConstant: ceil(widest)).isActive = true
    }
}
