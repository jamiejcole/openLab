// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// One audio effect of a cue as the show stores it (docs/file-format.md §5.2 "Effects"). `raw` is the whole
/// entry, so what this app does not know of it is kept when the entry is copied.
struct CueEffect: Hashable, Sendable {
    var raw: JSONValue

    var id: String { raw["id"]?.stringValue ?? "" }
    var kind: String { raw["kind"]?.stringValue ?? "" }
    var isOn: Bool { raw["on"] != .bool(false) }

    /// The effects of `cue`, in the order its sound goes through them.
    static func list(of cue: Cue?) -> [CueEffect] {
        (cue?.raw["kind"]?["effects"]?.arrayValue ?? []).map { CueEffect(raw: $0) }
    }

    /// A new effect of `spec` with every parameter at its default.
    init(new spec: EffectSpec, id: String = UUID().uuidString.lowercased(), on: Bool = true) {
        raw = .object(["id": .string(id), "on": .bool(on), "kind": .string(spec.kind), "params": .object([:])])
        for param in spec.params { if let value = param.initial { set(param.key, value) } }
    }

    init(raw: JSONValue) { self.raw = raw }

    /// The stored value of the parameter `key` (a dot is a nested object); nil: absent, so its default.
    func value(_ key: String) -> JSONValue? {
        key.split(separator: ".").reduce(raw["params"]) { $0?[String($1)] }
    }

    mutating func set(_ key: String, _ value: JSONValue) {
        var params = raw["params"] ?? .object([:])
        let parts = key.split(separator: ".").map(String.init)
        if parts.count == 2 {
            var group = params[parts[0]] ?? .object([:])
            group.set(parts[1], value)
            params.set(parts[0], group)
        } else {
            params.set(key, value)
        }
        raw.set("params", params)
    }

    func number(_ param: EffectParam) -> Double {
        if let v = value(param.key)?.doubleValue { return v }
        switch param.range {
        case .number(_, _, let initial, _), .choice(_, let initial, _): return initial
        case .toggle, .unknown: return 0
        }
    }

    func isTicked(_ param: EffectParam) -> Bool {
        if case .bool(let v)? = value(param.key) { return v }
        if case .toggle(let initial) = param.range { return initial }
        return false
    }

    /// The name shown for the effect: its kind's, or for one this openLab lacks the name it carries.
    var title: String {
        if Self.isNamed(kind) { return loc("effect.kind.\(kind)") }
        if let name = raw["params"]?["name"]?.stringValue, !name.isEmpty { return name }
        return loc("effect.kind.unknown")
    }

    /// The kinds this app has words for.
    static func isNamed(_ kind: String) -> Bool { ["eq", "compressor", "delay", "reverb"].contains(kind) }
}

extension EffectCatalogue {
    func spec(_ kind: String) -> EffectSpec? { kinds.first { $0.kind == kind && CueEffect.isNamed(kind) } }
    /// The kinds the add menu offers.
    var offered: [EffectSpec] { kinds.filter { CueEffect.isNamed($0.kind) } }
}

extension EffectSpec {
    func param(_ key: String) -> EffectParam? { params.first { $0.key == key } }
}

extension EffectParam {
    var initial: JSONValue? {
        switch range {
        case .toggle(let v): return .bool(v)
        case .number(_, _, let v, _), .choice(_, let v, _): return .double(v)
        case .unknown: return nil
        }
    }

    var unit: String {
        switch range {
        case .number(_, _, _, let unit), .choice(_, _, let unit): return unit
        case .toggle, .unknown: return "none"
        }
    }

    /// The least and most a number may be.
    var limits: ClosedRange<Double>? {
        guard case .number(let least, let most, _, _) = range, least <= most else { return nil }
        return least...most
    }

    /// Whether equal steps of a drag multiply the value (a frequency, a ratio, a time heard as one) and do
    /// not add to it: a range that starts above 0 and spans more than 20 times its least.
    var isLogarithmic: Bool {
        guard let limits else { return false }
        return limits.lowerBound > 0 && limits.upperBound / limits.lowerBound >= 20
    }

    /// How far along its range (0 to 1) `value` lies on a slider.
    func position(of value: Double) -> Double {
        guard let limits, limits.upperBound > limits.lowerBound else { return 0 }
        let v = value.clamped(to: limits)
        if isLogarithmic { return log(v / limits.lowerBound) / log(limits.upperBound / limits.lowerBound) }
        return (v - limits.lowerBound) / (limits.upperBound - limits.lowerBound)
    }

    /// The value at `position` along the range, rounded as it is shown.
    func value(at position: Double) -> Double {
        guard let limits else { return 0 }
        let p = position.clamped(to: 0...1)
        let v =
            isLogarithmic
            ? limits.lowerBound * pow(limits.upperBound / limits.lowerBound, p)
            : limits.lowerBound + p * (limits.upperBound - limits.lowerBound)
        return EffectText.rounded(v, unit: unit).clamped(to: limits)
    }
}

/// How an effect's numbers read and are typed.
enum EffectText {
    /// The decimals a value of `unit` is shown and dragged with: finer where it is small.
    static func decimals(_ value: Double, unit: String) -> Int {
        let size = abs(value)
        switch unit {
        case "hz": return size < 100 ? 1 : 0
        case "db": return 1
        case "db_per_octave": return 0
        case "ms": return size < 10 ? 1 : 0
        case "s", "ratio", "none": return size < 10 ? 2 : 1
        default: return size < 100 ? 1 : 0
        }
    }

    static func rounded(_ value: Double, unit: String) -> Double {
        let scale = pow(10, Double(decimals(value, unit: unit)))
        return (value * scale).rounded() / scale
    }

    /// `value` as a box shows it. One stored finer than a drag sets it (typed, or from another client) keeps
    /// its own decimals, so what is shown is what is stored.
    static func number(_ value: Double, unit: String) -> String {
        var places = decimals(value, unit: unit)
        while places < 4, abs(value * pow(10, Double(places)) - (value * pow(10, Double(places))).rounded()) > 1e-6 {
            places += 1
        }
        let text = String(format: "%.\(places)f", value)
        return text.hasPrefix("-") && Double(text) == 0 ? String(text.dropFirst()) : text
    }

    /// The unit's words after a value; empty for a plain number.
    static func unit(_ unit: String) -> String {
        ["hz", "db", "db_per_octave", "ms", "s", "percent", "ratio"].contains(unit) ? loc("effect.unit.\(unit)") : ""
    }

    /// A typed number: a comma for the point, the unit after it and `k` for thousands are taken. `1,500` is
    /// fifteen hundred where `locale` separates thousands with a comma, and is refused elsewhere, where it
    /// could be that or one and a half. Nil when it is no number.
    static func typed(_ text: String, locale: Locale = .current) -> Double? {
        var t = text.trimmingCharacters(in: .whitespaces).lowercased()
        t = t.replacingOccurrences(of: "\u{2212}", with: "-")
        for suffix in ["db/oct", "khz", "hz", "db", "ms", "%", ":1", "s"] where t.hasSuffix(suffix) {
            t = String(t.dropLast(suffix.count)) + (suffix == "khz" ? "k" : "")
            break
        }
        t = t.trimmingCharacters(in: .whitespaces)
        let thousands = t.hasSuffix("k")
        if thousands { t = String(t.dropLast()).trimmingCharacters(in: .whitespaces) }
        let grouped = t.range(of: #"^[+-]?[1-9][0-9]{0,2}(,[0-9]{3})+(\.[0-9]*)?$"#, options: .regularExpression) != nil
        if grouped {
            guard locale.groupingSeparator == "," else { return nil }
            t = t.replacingOccurrences(of: ",", with: "")
        }
        t = t.replacingOccurrences(of: ",", with: ".")
        guard !t.isEmpty, t.allSatisfy({ $0.isASCII && ($0.isNumber || "+-.".contains($0)) }), let v = Double(t),
            v.isFinite
        else { return nil }
        return thousands ? v * 1000 : v
    }
}

/// An edit of the effects of a cue or an output (core's `EffectEdit`), made by the engine to the list as it is when the edit
/// arrives.
enum EffectEdit: Hashable, Sendable {
    case add(CueEffect, at: Int)
    case remove(String)
    /// `to` counts the places with the effect taken out.
    case move(String, to: Int)
    case setOn(String, Bool)
    case setParam(String, key: String, JSONValue)
    /// The whole list.
    case replace([CueEffect])

    /// The `property` of a `set_cue_property` command.
    var property: JSONValue {
        func edit(_ type: String, _ fields: [String: JSONValue]) -> JSONValue {
            var edit = fields
            edit["type"] = .string(type)
            return .object(["type": .string("edit_effects"), "edit": .object(edit)])
        }
        switch self {
        case .add(let effect, let index):
            return edit("add", ["index": .int(Int64(index)), "effect": effect.raw])
        case .remove(let id): return edit("remove", ["id": .string(id)])
        case .move(let id, let index): return edit("move", ["id": .string(id), "index": .int(Int64(index))])
        case .setOn(let id, let on): return edit("set_on", ["id": .string(id), "value": .bool(on)])
        case .setParam(let id, let key, let value):
            return edit("set_param", ["id": .string(id), "param": .string(key), "value": value])
        case .replace(let list):
            return .object(["type": .string("effects"), "value": .array(list.map(\.raw))])
        }
    }

    /// `list` once the engine has made this edit; an edit it would refuse changes nothing.
    func applied(to list: [CueEffect]) -> [CueEffect] {
        var out = list
        func place(_ id: String) -> Int? { out.firstIndex { $0.id == id } }
        switch self {
        case .add(let effect, let index):
            if place(effect.id) == nil { out.insert(effect, at: index.clamped(to: 0...out.count)) }
        case .remove(let id): out.removeAll { $0.id == id }
        case .move(let id, let index):
            guard let from = place(id) else { break }
            let effect = out.remove(at: from)
            out.insert(effect, at: index.clamped(to: 0...out.count))
        case .setOn(let id, let on): if let i = place(id) { out[i].raw.set("on", .bool(on)) }
        case .setParam(let id, let key, let value): if let i = place(id) { out[i].set(key, value) }
        case .replace(let list): out = list
        }
        return out
    }
}

/// What a Fade cue's effects tab lists (AUD-16): the effects of its target, in the target's order, each with
/// the Fade's own entry for it, and after them the entries the target no longer has that the Fade still counts.
struct FadeEffect: Hashable, Sendable {
    /// The Fade's entry, or for one it has none for yet the entry it would start with: not moved, at defaults.
    var entry: CueEffect
    /// The Fade holds the entry (its values were set, or its box ticked once).
    var isStored: Bool
    /// The target has the effect; false: the Fade is broken by it until the box is unticked.
    var isOnTarget: Bool

    static func list(fade: [CueEffect], target: [CueEffect], catalogue: EffectCatalogue?) -> [FadeEffect] {
        var out = target.map { effect -> FadeEffect in
            if let own = fade.first(where: { $0.id == effect.id && $0.kind == effect.kind }) {
                return FadeEffect(entry: own, isStored: true, isOnTarget: true)
            }
            var start = catalogue?.spec(effect.kind).map { CueEffect(new: $0, id: effect.id, on: false) } ?? effect
            start.raw.set("on", .bool(false))
            return FadeEffect(entry: start, isStored: false, isOnTarget: true)
        }
        let listed = Set(out.filter(\.isStored).map(\.entry.id))
        out += fade.filter { $0.isOn && !listed.contains($0.id) }.map {
            FadeEffect(entry: $0, isStored: true, isOnTarget: false)
        }
        return out
    }

    /// The Fade's entries with the values its target's effects have now, each keeping its box: what the
    /// take-from-target button sends. An effect this openLab lacks has no values a Fade can move.
    static func fromTarget(fade: [CueEffect], target: [CueEffect], catalogue: EffectCatalogue?) -> [CueEffect] {
        target.compactMap { effect in
            guard catalogue?.spec(effect.kind) != nil else { return nil }
            var copy = effect
            copy.raw.set("on", .bool(fade.first { $0.id == effect.id }?.isOn ?? false))
            return copy
        }
    }
}
