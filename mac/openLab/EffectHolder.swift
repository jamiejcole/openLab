// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// An output of a patch that effects can be on (core's `PatchPlace`), from 0.
enum PatchPlace: Hashable, Sendable {
    case cue(Int)
    case device(Int)

    /// Its number among the outputs of its side.
    var number: Int {
        switch self {
        case .cue(let n), .device(let n): return n
        }
    }

    /// The output `number` of the same side.
    func beside(_ number: Int) -> PatchPlace {
        switch self {
        case .cue: return .cue(number)
        case .device: return .device(number)
        }
    }

    /// The `at` of an effects edit of a patch.
    var json: JSONValue {
        switch self {
        case .cue(let n): return .object(["type": .string("output"), "output": .int(Int64(n))])
        case .device(let n): return .object(["type": .string("device_output"), "device_output": .int(Int64(n))])
        }
    }

    /// What its controls' identifiers start with.
    var identifier: String {
        switch self {
        case .cue: return "patch-editor-output"
        case .device: return "patch-editor-device"
        }
    }

    /// "Cue output 1".
    var title: String {
        switch self {
        case .cue(let n): return String(format: loc("effect.place.output"), n + 1)
        case .device(let n): return String(format: loc("effect.place.device"), n + 1)
        }
    }

    /// The output and the next, which go through its effects together.
    var pairTitle: String {
        switch self {
        case .cue(let n): return String(format: loc("effect.place.outputs"), n + 1, n + 2)
        case .device(let n): return String(format: loc("effect.place.devices"), n + 1, n + 2)
        }
    }

    /// Its title within a sentence.
    var spoken: String { title.prefix(1).lowercased() + title.dropFirst() }
}

/// What a list of effects belongs to: a cue, whose sound or whose picture goes through it, or an output of a
/// patch, whose effects every cue that plays through it shares.
enum EffectHolder: Hashable, Sendable {
    case cue(ModelID, EffectMedium = .sound)
    case output(ModelID, PatchPlace)
}

/// The effects of one output of a patch and how many channels go through them (core's `OutputChain`).
struct OutputChain: Hashable {
    /// 1, or 2: this output and the next go through the effects together.
    var channels = 1
    var effects: [CueEffect] = []

    init() {}

    /// Of an entry of a patch's `outputs` or `device_outputs`.
    init(entry: JSONValue) {
        channels = entry["channels"]?.doubleValue == 2 ? 2 : 1
        effects = (entry["effects"]?.arrayValue ?? []).map { CueEffect(raw: $0) }
    }

    /// The chain of the output `at` of `patch`; nil for a cue output the patch lacks.
    static func of(_ patch: JSONValue, at place: PatchPlace) -> OutputChain? {
        switch place {
        case .cue(let n):
            guard let outputs = patch["outputs"]?.arrayValue, outputs.indices.contains(n) else { return nil }
            return OutputChain(entry: outputs[n])
        case .device(let n):
            let entry = patch["device_outputs"]?.arrayValue?.first { $0["device_output"]?.doubleValue == Double(n) }
            return entry.map { OutputChain(entry: $0) } ?? OutputChain()
        }
    }

    private func written(to entry: JSONValue) -> JSONValue {
        var out = entry
        out["channels"] = channels == 2 ? .int(2) : nil
        out["effects"] = effects.isEmpty ? nil : .array(effects.map(\.raw))
        return out
    }

    /// `patch` with this chain on the output `at`. A device output with nothing set leaves the list, as the
    /// engine keeps it.
    func placed(in patch: JSONValue, at place: PatchPlace) -> JSONValue {
        var out = patch
        switch place {
        case .cue(let n):
            var outputs = patch["outputs"]?.arrayValue ?? []
            guard outputs.indices.contains(n) else { return patch }
            outputs[n] = written(to: outputs[n])
            out["outputs"] = .array(outputs)
        case .device(let n):
            var list = patch["device_outputs"]?.arrayValue ?? []
            let number = Double(n)
            let at = list.firstIndex { ($0["device_output"]?.doubleValue ?? 0) >= number } ?? list.count
            let isListed = list.indices.contains(at) && list[at]["device_output"]?.doubleValue == number
            let bare: JSONValue = .object([
                "device_output": .int(Int64(n)), "level_db": .double(0), "mute": .bool(false),
            ])
            let entry = written(to: isListed ? list[at] : bare)
            if isListed { list.remove(at: at) }
            let isBare =
                entry["level_db"]?.doubleValue == 0 && entry["mute"] == .bool(false)
                && Set((entry.objectValue ?? [:]).keys) == ["device_output", "level_db", "mute"]
            if !isBare { list.insert(entry, at: at) }
            out["device_outputs"] = .array(list)
        }
        return out
    }
}

/// How an output goes with its neighbours.
enum OutputPairing: Hashable {
    /// By itself; it can be paired with the next.
    case alone
    /// By itself, with no next output to pair it with.
    case last
    /// By itself; the next output is already the first of another pair.
    case nextTaken
    /// The first of a pair: the next goes through its effects with it.
    case first
    /// The second of a pair: it goes through the effects of the one before, its own unused.
    case second

    /// How the output `at` of `patch` is grouped, of `count` outputs shown on its side.
    static func of(_ patch: JSONValue, at place: PatchPlace, count: Int) -> OutputPairing {
        func isPaired(_ n: Int) -> Bool { OutputChain.of(patch, at: place.beside(n))?.channels == 2 }
        let n = place.number
        if n > 0, isPaired(n - 1) { return .second }
        if isPaired(n) { return .first }
        if n + 1 >= count { return .last }
        return isPaired(n + 1) ? .nextTaken : .alone
    }
}
