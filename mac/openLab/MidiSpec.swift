// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A MIDI voice command by its wire name (docs/file-format.md, the `midi` cue kind, `triggers.midi`,
/// `settings.midi_controls`), in the order the pop-ups list them.
enum MidiCommand: String, CaseIterable, Sendable {
    case noteOn = "note_on"
    case noteOff = "note_off"
    case programChange = "program_change"
    case controlChange = "control_change"
    case keyPressure = "key_pressure"
    case channelPressure = "channel_pressure"
    case pitchBend = "pitch_bend"

    var titleKey: String { "midi.command.\(rawValue)" }

    /// The commands a cue's MIDI trigger answers (every one but pitch bend).
    static let triggers: [MidiCommand] = [
        .noteOn, .noteOff, .programChange, .controlChange, .keyPressure, .channelPressure,
    ]
    /// The commands a workspace control answers.
    static let controls: [MidiCommand] = [.noteOn, .noteOff, .programChange, .controlChange]

    /// The names under the two data bytes; nil where the command has no such byte.
    var byte1Key: String? {
        switch self {
        case .noteOn, .noteOff, .keyPressure: return "midi.byte.note"
        case .controlChange: return "midi.byte.controller"
        case .programChange: return "midi.byte.program"
        case .channelPressure: return "midi.byte.pressure"
        case .pitchBend: return nil
        }
    }

    var byte2Key: String? {
        switch self {
        case .noteOn, .noteOff: return "midi.byte.velocity"
        case .keyPressure: return "midi.byte.pressure"
        case .controlChange: return "midi.byte.value"
        case .programChange, .channelPressure, .pitchBend: return nil
        }
    }

    /// A control change, pressure or pitch bend: the cue's value can fade over its duration.
    var fades: Bool { [.controlChange, .keyPressure, .channelPressure, .pitchBend].contains(self) }
}

/// What a trigger's or control's data byte matches (core's `ByteMatch`): any value, one value, or
/// any value above or below a bound. On the wire `any`, `n`, `>n`, `<n`, n from 0 to 127.
enum MidiByteMatch: Hashable, Sendable {
    case any
    case value(Int)
    case above(Int)
    case below(Int)

    /// The wire form; nil for anything else (the engine's own text never is).
    init?(wire: String) {
        self.init(text: wire, emptyIsAny: false)
    }

    /// What the operator typed: blank or `any` (any case) is any; a number 0 to 127, alone or after
    /// `>` or `<`, spaces allowed around it. nil: refused.
    init?(typed: String) {
        self.init(text: typed, emptyIsAny: true)
    }

    private init?(text: String, emptyIsAny: Bool) {
        let t = text.trimmingCharacters(in: .whitespaces)
        if t.lowercased() == "any" || (emptyIsAny && t.isEmpty) {
            self = .any
            return
        }
        var digits = Substring(t)
        var make: (Int) -> MidiByteMatch = { .value($0) }
        if let first = digits.first, first == ">" || first == "<" {
            make = first == ">" ? { .above($0) } : { .below($0) }
            digits = digits.dropFirst().drop { $0 == " " }
        }
        guard !digits.isEmpty, digits.allSatisfy(\.isASCII), digits.allSatisfy(\.isNumber),
            digits.count <= 3, let n = Int(digits), (0...127).contains(n)
        else { return nil }
        self = make(n)
    }

    var wire: String {
        switch self {
        case .any: return "any"
        case .value(let n): return String(n)
        case .above(let n): return ">\(n)"
        case .below(let n): return "<\(n)"
        }
    }

    /// As a field shows it.
    var text: String { self == .any ? loc("midi.byte.any") : wire }

    /// Whether `byte` matches, as the engine judges it (tests compare the two).
    func matches(_ byte: Int) -> Bool {
        switch self {
        case .any: return true
        case .value(let n): return byte == n
        case .above(let n): return byte > n
        case .below(let n): return byte < n
        }
    }
}

/// A cue's MIDI trigger (`triggers.midi`): off, note on 60 at any velocity above 0 on the
/// workspace's channel when the file says nothing (core's `MidiTrigger::default`).
struct MidiTriggerSpec: Hashable, Sendable {
    /// The channel it listens on: the workspace's (`nil` here, `"workspace"` on the wire), any (0), or 1 to 16.
    enum Channel: Hashable, Sendable {
        case workspace
        case any
        case number(Int)
    }

    var enabled = false
    var command = MidiCommand.noteOn
    var channel = Channel.workspace
    var byte1 = MidiByteMatch.value(60)
    var byte2 = MidiByteMatch.above(0)

    init() {}

    init(json: JSONValue?) {
        guard let json, case .object = json else { return }
        if case .bool(let on)? = json["enabled"] { enabled = on }
        if let c = json["command"]?.stringValue.flatMap(MidiCommand.init(rawValue:)), c != .pitchBend { command = c }
        switch json["channel"] {
        case .string("any")?: channel = .any
        case .string("workspace")?: channel = .workspace
        case let v?:
            if let n = v.doubleValue, (1...16).contains(Int(n)) { channel = .number(Int(n)) }
        case nil: break
        }
        if let b = json["byte1"]?.stringValue.flatMap(MidiByteMatch.init(wire:)) { byte1 = b }
        if let b = json["byte2"]?.stringValue.flatMap(MidiByteMatch.init(wire:)) { byte2 = b }
    }

    var json: JSONValue {
        let ch: JSONValue
        switch channel {
        case .workspace: ch = .string("workspace")
        case .any: ch = .string("any")
        case .number(let n): ch = .int(Int64(n))
        }
        return .object([
            "enabled": .bool(enabled), "command": .string(command.rawValue), "channel": ch,
            "byte1": .string(byte1.wire), "byte2": .string(byte2.wire),
        ])
    }

    /// Whether a trigger of this command looks at its second byte.
    var usesByte2: Bool { command.byte2Key != nil }
}

/// One row of the workspace's MIDI controls: the message that runs `action`.
struct MidiControlSpec: Hashable, Sendable {
    var command: MidiCommand
    var byte1: MidiByteMatch
    var byte2: MidiByteMatch
}

/// The workspace's MIDI controls (`settings.midi_controls`; QLab 5 Workspace Settings, Controls, MIDI):
/// the channel (nil: any), the voice-message rows and their switch, and MIDI Show Control.
struct MidiControlsSpec: Hashable, Sendable {
    var channel: Int?
    var musical = false
    var controls: [OscControlAction: MidiControlSpec] = [:]
    var msc = false
    var mscDeviceID = 0

    init() {}

    init(json: JSONValue?) {
        guard let json, case .object = json else { return }
        if let n = json["channel"]?.doubleValue, (1...16).contains(Int(n)) { channel = Int(n) }
        if case .bool(let on)? = json["musical"] { musical = on }
        if case .bool(let on)? = json["msc"] { msc = on }
        if let n = json["msc_device_id"]?.doubleValue, (0...126).contains(Int(n)) { mscDeviceID = Int(n) }
        for row in json["controls"]?.arrayValue ?? [] {
            guard let action = row["action"]?.stringValue.flatMap(OscControlAction.init(rawValue:)),
                let command = row["command"]?.stringValue.flatMap(MidiCommand.init(rawValue:)),
                let b1 = row["byte1"]?.stringValue.flatMap(MidiByteMatch.init(wire:)),
                let b2 = row["byte2"]?.stringValue.flatMap(MidiByteMatch.init(wire:))
            else { continue }
            controls[action] = MidiControlSpec(command: command, byte1: b1, byte2: b2)
        }
    }

    var json: JSONValue {
        let rows = OscControlAction.allCases.compactMap { action -> JSONValue? in
            guard let c = controls[action] else { return nil }
            return .object([
                "action": .string(action.rawValue), "command": .string(c.command.rawValue),
                "byte1": .string(c.byte1.wire), "byte2": .string(c.byte2.wire),
            ])
        }
        return .object([
            "channel": channel.map { .int(Int64($0)) } ?? .null, "musical": .bool(musical),
            "controls": .array(rows), "msc": .bool(msc), "msc_device_id": .int(Int64(mscDeviceID)),
        ])
    }
}

/// A MIDI cue's settings (the `midi` kind), each field at core's default when the file leaves it out.
struct MidiCueSpec: Hashable, Sendable {
    enum MessageType: String, CaseIterable, Sendable {
        case voice, msc, sysex
        var titleKey: String { "inspector.midi.type.\(rawValue)" }
    }

    var patch: ModelID?
    var messageType = MessageType.voice
    var command = MidiCommand.noteOn
    var channel = 1
    var byte1 = 60
    var byte2 = 64
    var bend = 8192
    var fade = false
    var duration = 0.0
    var fadeTo = 0
    var mscFormat = 1
    var mscCommand = MscCommand.go
    var mscDeviceID = 0
    var qNumber = ""
    var qList = ""
    var qPath = ""
    var sysex = ""

    init() {}

    init?(kind: JSONValue?) {
        guard let kind, kind["type"]?.stringValue == "midi" else { return nil }
        patch = kind["patch"]?.stringValue.map { ModelID($0) }
        if let t = kind["message_type"]?.stringValue.flatMap(MessageType.init(rawValue:)) { messageType = t }
        if let c = kind["command"]?.stringValue.flatMap(MidiCommand.init(rawValue:)) { command = c }
        func int(_ key: String, _ into: inout Int) { if let v = kind[key]?.doubleValue { into = Int(v) } }
        int("channel", &channel)
        int("byte1", &byte1)
        int("byte2", &byte2)
        int("bend", &bend)
        int("fade_to", &fadeTo)
        int("msc_format", &mscFormat)
        int("msc_device_id", &mscDeviceID)
        if case .bool(let on)? = kind["fade"] { fade = on }
        if let d = kind["duration"]?.doubleValue { duration = d }
        if let c = kind["msc_command"]?.stringValue.flatMap(MscCommand.init(rawValue:)) { mscCommand = c }
        qNumber = kind["q_number"]?.stringValue ?? ""
        qList = kind["q_list"]?.stringValue ?? ""
        qPath = kind["q_path"]?.stringValue ?? ""
        sysex = kind["sysex"]?.stringValue ?? ""
    }

    /// The fade is on and the command can fade: the cue has a duration.
    var fades: Bool { messageType == .voice && command.fades && fade }

    /// The highest value of the faded value (a pitch bend's is 14 bits).
    var fadeMax: Int { command == .pitchBend ? 16383 : 127 }

    /// The field that holds the value a fade starts from: a channel pressure's is its first byte.
    var fadeFromKey: String {
        switch command {
        case .pitchBend: return "bend"
        case .channelPressure: return "byte1"
        default: return "byte2"
        }
    }

    /// The name a new or unnamed MIDI cue shows: what it sends, in a few words.
    var summary: String {
        switch messageType {
        case .voice: return String(format: loc("midi.summary.voice"), loc(command.titleKey))
        case .msc: return String(format: loc("midi.summary.msc"), loc(mscCommand.titleKey))
        case .sysex: return loc("midi.summary.sysex")
        }
    }
}

/// The MSC commands openLab answers and sends (docs/file-format.md `msc_command`).
enum MscCommand: String, CaseIterable, Sendable {
    case go, stop, resume, load
    case allOff = "all_off"
    case reset
    case standbyPlus = "standby_plus"
    case standbyMinus = "standby_minus"
    case sequencePlus = "sequence_plus"
    case sequenceMinus = "sequence_minus"

    var titleKey: String { "midi.msc.command.\(rawValue)" }

    /// The cue number, list and path fields it sends: the standby and sequence commands send the
    /// list alone, ALL_OFF none.
    var sendsNumber: Bool { [.go, .stop, .resume, .load, .reset].contains(self) }
    var sendsList: Bool { self != .allOff }
}

/// The MSC command formats a cue chooses from: the general category of each kind of equipment the
/// MSC standard names, and all types. The value is the format byte sent.
enum MscFormat {
    static let general: [(value: Int, key: String)] = [
        (0x01, "lighting"), (0x10, "sound"), (0x20, "machinery"), (0x30, "video"), (0x40, "projection"),
        (0x50, "process"), (0x60, "pyro"), (0x7F, "all"),
    ]
}

/// What the operator types in a MIDI cue's number fields: a whole number in `range`, else nil.
enum MidiNumberField {
    static func value(_ text: String, in range: ClosedRange<Int>) -> Int? {
        let t = text.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, t.count <= 6, t.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(t),
            range.contains(n)
        else { return nil }
        return n
    }
}

/// An MSC cue's number, list and path, as core checks them on every path: at most `maxLength`
/// characters, each printable ASCII.
enum MscField {
    static let maxLength = 32

    /// The localized reason `text` cannot be sent, or nil.
    static func problem(_ text: String) -> String? {
        if text.count > maxLength { return String(format: loc("inspector.midi.mscFieldLong"), maxLength) }
        if !text.unicodeScalars.allSatisfy({ (0x20..<0x7F).contains($0.value) }) {
            return loc("inspector.midi.mscFieldCharacters")
        }
        return nil
    }
}
