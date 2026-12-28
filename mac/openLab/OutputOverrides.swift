// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Override Controls panel (PB-10; QLab 5 manual p. 162, UI map `window.override-controls`): one small
/// floating panel for every workspace, with MIDI's six switches (voice messages, MSC and SysEx, each in and
/// out: an input switch off ignores that kind from every device, an output switch off has MIDI cues of that
/// kind run and send nothing), the network's (OSC from other devices and from this computer is heard; what
/// goes to each is sent) and timecode's (incoming timecode starts cues; Timecode cues send their LTC), inputs at the left
/// and outputs at the right. Each switch shows the engine's own state, never a state the app holds: a click
/// sends the request and the next `status` redraws the box. The panel never becomes key
/// on its own, so GO and Esc keep working in the workspace window behind it, and it is never modal.
@MainActor
final class OutputOverridesPanel: NSObject {
    private(set) var panel: NSPanel?
    /// Checked means what goes to other devices over the network is sent, and to this computer.
    let externalOutputSwitch = NSButton(
        checkboxWithTitle: loc("overrides.externalOutput"), target: nil, action: nil)
    let localOutputSwitch = NSButton(checkboxWithTitle: loc("overrides.localOutput"), target: nil, action: nil)
    /// Checked means OSC (plain text too) from other devices is heard, and from this computer.
    let externalInputSwitch = NSButton(
        checkboxWithTitle: loc("overrides.externalInput"), target: nil, action: nil)
    let localInputSwitch = NSButton(checkboxWithTitle: loc("overrides.localInput"), target: nil, action: nil)
    /// Checked means incoming LTC and MTC act on the lists that follow them.
    let timecodeInputSwitch = NSButton(
        checkboxWithTitle: loc("overrides.timecodeInput"), target: nil, action: nil)
    /// Checked means Timecode cues send their LTC.
    let timecodeSwitch = NSButton(checkboxWithTitle: loc("overrides.timecode"), target: nil, action: nil)
    /// MIDI's switches, checked meaning that kind goes in or out.
    let midiSwitches: [MidiOverrideSwitch: NSButton] = Dictionary(
        uniqueKeysWithValues: MidiOverrideSwitch.allCases.map {
            ($0, NSButton(checkboxWithTitle: loc($0.titleKey), target: nil, action: nil))
        })
    let note = NSTextField(wrappingLabelWithString: loc("overrides.note"))
    /// The user flipped a switch: the new network output, `timecode_disabled` and MIDI overrides.
    var onChange: ((NetworkOutputOverrides, Bool, MidiOverrides) -> Void)?

    /// The user flipped the timecode input switch: the new `disabled`. A request of its own.
    var onTimecodeInputChange: ((Bool) -> Void)?

    /// The user flipped a network input switch: both kinds as they are to be, a request of their own.
    var onNetworkInputChange: ((NetworkInputOverrides) -> Void)?

    var isVisible: Bool { panel?.isVisible == true }

    override init() {
        super.init()
        for (button, id, key) in [
            (externalOutputSwitch, AX.overrideNetwork, "overrides.externalOutput"),
            (localOutputSwitch, AX.overrideLocalOutput, "overrides.localOutput"),
        ] {
            button.target = self
            button.action = #selector(switched)
            button.setAX(id, label: loc(key))
            button.state = .on
        }
        timecodeSwitch.target = self
        timecodeSwitch.action = #selector(switched)
        timecodeSwitch.setAX(AX.overrideTimecode, label: loc("overrides.timecode"))
        timecodeSwitch.state = .on
        timecodeInputSwitch.target = self
        timecodeInputSwitch.action = #selector(timecodeInputSwitched)
        timecodeInputSwitch.setAX(AX.overrideTimecodeInput, label: loc("overrides.timecodeInput"))
        timecodeInputSwitch.state = .on
        for (button, id, key) in [
            (externalInputSwitch, AX.overrideExternalInput, "overrides.externalInput"),
            (localInputSwitch, AX.overrideLocalInput, "overrides.localInput"),
        ] {
            button.target = self
            button.action = #selector(networkInputSwitched)
            button.setAX(id, label: loc(key))
            button.state = .on
        }
        for (key, button) in midiSwitches {
            button.target = self
            button.action = #selector(switched)
            button.setAX("override-midi-\(key.rawValue)", label: loc(key.titleKey))
            button.state = .on
        }
        note.isSelectable = false  // a click on selectable text would make the panel key and GO would go dead
        note.font = .systemFont(ofSize: 11)
        note.textColor = .secondaryLabelColor
        note.setAX(AX.overrideNote)
    }

    func show() {
        let panel = self.panel ?? makePanel()
        panel.orderFrontRegardless()
    }

    /// The panel, made but never ordered on screen.
    func drawOffscreen() -> NSPanel { panel ?? makePanel() }

    /// Draws the engine's state. nil: no workspace is open, so the engine's state cannot be seen
    /// and the switch is not offered.
    func sync(
        networkOutput: NetworkOutputOverrides?, timecodeDisabled: Bool?, midi: MidiOverrides? = nil,
        timecodeInputDisabled: Bool? = nil, networkInput: NetworkInputOverrides? = nil
    ) {
        externalInputSwitch.isEnabled = networkInput != nil
        externalInputSwitch.state = networkInput?.externalDisabled == true ? .off : .on
        localInputSwitch.isEnabled = networkInput != nil
        localInputSwitch.state = networkInput?.localDisabled == true ? .off : .on
        timecodeInputSwitch.isEnabled = timecodeInputDisabled != nil
        timecodeInputSwitch.state = timecodeInputDisabled == true ? .off : .on
        for (key, button) in midiSwitches {
            button.isEnabled = midi != nil
            button.state = midi.map { key.isDisabled(in: $0) } == true ? .off : .on
        }
        externalOutputSwitch.isEnabled = networkOutput != nil
        externalOutputSwitch.state = networkOutput?.externalDisabled == true ? .off : .on
        localOutputSwitch.isEnabled = networkOutput != nil
        localOutputSwitch.state = networkOutput?.localDisabled == true ? .off : .on
        timecodeSwitch.isEnabled = timecodeDisabled != nil
        timecodeSwitch.state = timecodeDisabled == true ? .off : .on
        note.stringValue = loc(networkOutput == nil ? "overrides.noWorkspace" : "overrides.note")
    }

    /// The MIDI overrides the switches show.
    var midiShown: MidiOverrides {
        var midi = MidiOverrides()
        for (key, button) in midiSwitches { key.set(&midi, disabled: button.state == .off) }
        return midi
    }

    @objc private func switched() {
        let network = NetworkOutputOverrides(
            externalDisabled: externalOutputSwitch.state == .off, localDisabled: localOutputSwitch.state == .off)
        onChange?(network, timecodeSwitch.state == .off, midiShown)
    }

    @objc private func timecodeInputSwitched() {
        onTimecodeInputChange?(timecodeInputSwitch.state == .off)
    }

    @objc private func networkInputSwitched() {
        onNetworkInputChange?(
            NetworkInputOverrides(
                externalDisabled: externalInputSwitch.state == .off, localDisabled: localInputSwitch.state == .off))
    }

    private func makePanel() -> NSPanel {
        let panel = NonKeyPanel(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 220),
            styleMask: [.titled, .closable, .utilityWindow, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.title = loc("overrides.window")
        panel.identifier = NSUserInterfaceItemIdentifier(AX.overridePanel)
        panel.level = .floating
        panel.isFloatingPanel = true
        panel.becomesKeyOnlyIfNeeded = true
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        func header(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: 11, weight: .semibold)
            l.textColor = .secondaryLabelColor
            return l
        }
        // One grid, so that inputs and outputs line up through every section.
        let grid = NSGridView(views: [
            [header("overrides.midi")],
            [header("overrides.midi.in"), header("overrides.midi.out")],
            [midiSwitches[.voiceIn], midiSwitches[.voiceOut]].compactMap { $0 },
            [midiSwitches[.mscIn], midiSwitches[.mscOut]].compactMap { $0 },
            [midiSwitches[.sysexIn], midiSwitches[.sysexOut]].compactMap { $0 },
        ])
        grid.rowSpacing = 6
        grid.columnSpacing = 18
        for section in [
            [
                [header("overrides.section.network")], [externalInputSwitch, externalOutputSwitch],
                [localInputSwitch, localOutputSwitch],
            ],
            [[header("overrides.section.timecode")], [timecodeInputSwitch, timecodeSwitch]],
        ] {
            let line = NSBox()
            line.boxType = .separator
            let row = grid.addRow(with: [line])
            row.mergeCells(in: NSRange(location: 0, length: 2))
            row.cell(at: 0).xPlacement = .fill
            row.topPadding = 4
            row.bottomPadding = 2
            for views in section { grid.addRow(with: views) }
        }
        let column = NSStackView(views: [grid, note])
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 8
        column.edgeInsets = NSEdgeInsets(top: 14, left: 16, bottom: 14, right: 16)
        // The note wraps under the switches and never widens the panel.
        note.widthAnchor.constraint(equalTo: grid.widthAnchor).isActive = true
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        note.preferredMaxLayoutWidth = grid.fittingSize.width
        panel.contentView = column
        panel.setContentSize(column.fittingSize)
        panel.center()
        self.panel = panel
        return panel
    }
}

/// Which OSC the engine holds back, by where it comes from; shared by every open workspace.
struct NetworkInputOverrides: Equatable {
    var externalDisabled = false
    var localDisabled = false

    init(externalDisabled: Bool = false, localDisabled: Bool = false) {
        self.externalDisabled = externalDisabled
        self.localDisabled = localDisabled
    }

    init(_ status: SystemStatus) {
        self.init(
            externalDisabled: status.networkExternalInputDisabled, localDisabled: status.networkLocalInputDisabled)
    }

    /// Nothing is heard, whoever sends it.
    var hearsNothing: Bool { externalDisabled && localDisabled }

    /// The strings that end so say it, one for each kind that is off.
    private var kinds: [String] {
        [externalDisabled ? "external" : nil, localDisabled ? "local" : nil].compactMap { $0 }
    }

    /// A few words for each kind that is off.
    var phrases: [String] { kinds.map { loc("inputOff.short.\($0)") } }

    /// A sentence on what is held back; nil: nothing.
    var sentence: String? {
        guard let kind = kinds.first else { return nil }
        return loc("inputOff.long.\(hearsNothing ? "both" : kind)")
    }
}

/// Which network output the engine holds back, by where it goes; shared by every open workspace.
struct NetworkOutputOverrides: Hashable, Sendable, Codable {
    var externalDisabled = false
    var localDisabled = false
    enum CodingKeys: String, CodingKey {
        case externalDisabled = "external_disabled"
        case localDisabled = "local_disabled"
    }

    init(externalDisabled: Bool = false, localDisabled: Bool = false) {
        self.externalDisabled = externalDisabled
        self.localDisabled = localDisabled
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        externalDisabled = try c.decodeIfPresent(Bool.self, forKey: .externalDisabled) ?? false
        localDisabled = try c.decodeIfPresent(Bool.self, forKey: .localDisabled) ?? false
    }

    /// Nothing is sent, wherever it goes.
    var sendsNothing: Bool { externalDisabled && localDisabled }

    /// A few words when one kind is off; nil: none is, or both are (the footer's general words).
    var phrase: String? {
        guard externalDisabled != localDisabled else { return nil }
        return loc("outputOff.short.\(externalDisabled ? "external" : "local")")
    }
}

/// One of the MIDI override switches: a kind of MIDI message, in or out.
enum MidiOverrideSwitch: String, CaseIterable {
    case voiceIn = "voice-in"
    case voiceOut = "voice-out"
    case mscIn = "msc-in"
    case mscOut = "msc-out"
    case sysexIn = "sysex-in"
    case sysexOut = "sysex-out"

    var titleKey: String { "overrides.midi.\(rawValue)" }

    private var path: WritableKeyPath<MidiOverrides, Bool> {
        switch self {
        case .voiceIn: return \.voiceInputDisabled
        case .voiceOut: return \.voiceOutputDisabled
        case .mscIn: return \.mscInputDisabled
        case .mscOut: return \.mscOutputDisabled
        case .sysexIn: return \.sysexInputDisabled
        case .sysexOut: return \.sysexOutputDisabled
        }
    }

    func isDisabled(in overrides: MidiOverrides) -> Bool { overrides[keyPath: path] }
    func set(_ overrides: inout MidiOverrides, disabled: Bool) { overrides[keyPath: path] = disabled }
}

extension MidiOverrides {
    /// A MIDI cue sending `messageType` (`voice`, `msc`, `sysex`) sends nothing.
    func holdsBack(messageType: String) -> Bool {
        switch messageType {
        case "msc": return mscOutputDisabled
        case "sysex": return sysexOutputDisabled
        default: return voiceOutputDisabled
        }
    }

    var anyInputDisabled: Bool { voiceInputDisabled || mscInputDisabled || sysexInputDisabled }
    var anyOutputDisabled: Bool { voiceOutputDisabled || mscOutputDisabled || sysexOutputDisabled }
}
