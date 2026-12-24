// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What an effect works on, and so which of a cue's two lists holds it (core's `Medium`).
enum EffectMedium: String, CaseIterable, Sendable {
    case sound, picture

    /// The field of a cue's kind that holds the list.
    var field: String { self == .sound ? "effects" : "picture_effects" }
    /// The kinds this app has words for.
    var named: [String] {
        switch self {
        case .sound: return ["eq", "compressor", "delay", "reverb"]
        case .picture:
            return [
                "colour", "exposure", "gamma", "tint", "invert", "temperature", "key", "shutter", "blur", "sharpen",
                "bloom", "shadow",
            ]
        }
    }
}

/// One effect of a cue as the show stores it (docs/file-format.md §5.2 "Effects"). `raw` is the whole
/// entry, so what this app does not know of it is kept when the entry is copied.
struct CueEffect: Hashable, Sendable {
    var raw: JSONValue

    var id: String { raw["id"]?.stringValue ?? "" }
    var kind: String { raw["kind"]?.stringValue ?? "" }
    var isOn: Bool { raw["on"] != .bool(false) }

    /// The effects of `cue`, in the order its sound or its picture goes through them.
    static func list(of cue: Cue?, _ medium: EffectMedium = .sound) -> [CueEffect] {
        (cue?.raw["kind"]?[medium.field]?.arrayValue ?? []).map { CueEffect(raw: $0) }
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

    /// The numbers of a picture's effect that a Fade's entry for it is ticked to move, by key.
    var ticks: [String] { raw["fade"]?.arrayValue?.compactMap(\.stringValue) ?? [] }

    mutating func setTick(_ key: String, _ on: Bool) {
        let kept = ticks.filter { $0 != key }
        raw.set("fade", .array((on ? kept + [key] : kept).map { .string($0) }))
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
    static func isNamed(_ kind: String) -> Bool { EffectMedium.allCases.contains { $0.named.contains(kind) } }
}

extension EffectCatalogue {
    func spec(_ kind: String) -> EffectSpec? { kinds.first { $0.kind == kind && CueEffect.isNamed(kind) } }
    /// The kinds the add menu of a cue's list of `medium` offers.
    func offered(_ medium: EffectMedium) -> [EffectSpec] {
        kinds.filter { $0.medium == medium.rawValue && medium.named.contains($0.kind) }
    }
}

extension EffectSpec {
    func param(_ key: String) -> EffectParam? { params.first { $0.key == key } }

    /// The effect as a relative Fade holds it: each number is an amount added to the target's.
    var asAmounts: EffectSpec { EffectSpec(kind: kind, medium: medium, params: params.map(\.asAmount)) }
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

    var isNumber: Bool { if case .number = range { return true } else { return false } }
    var isChoice: Bool { if case .choice = range { return true } else { return false } }

    /// The number as an amount added to one: none to start with, at most the width of its range either way.
    var asAmount: EffectParam {
        guard case .number(let least, let most, _, let unit) = range else { return self }
        var amount = self
        amount.range = .number(min: least - most, max: most - least, initial: 0, unit: unit)
        return amount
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
        case "s", "ratio", "none", "stops": return size < 10 ? 2 : 1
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
        ["hz", "db", "db_per_octave", "ms", "s", "percent", "ratio", "degrees", "stops", "kelvin"].contains(unit)
            ? loc("effect.unit.\(unit)") : ""
    }

    /// What the menu of the choice `param` of an effect of `kind` calls its `value`: a word for one that has no
    /// unit to be counted in, else the number and its unit.
    static func choice(_ value: Double, of param: EffectParam, kind: String) -> String {
        guard param.unit == "none", let n = Int(exactly: value) else {
            return number(value, unit: param.unit) + " " + EffectText.unit(param.unit)
        }
        return loc("effect.choice.\(kind).\(param.key).\(n)")
    }

    /// A typed number: a comma for the point, the unit after it and `k` for thousands are taken. `1,500` is
    /// fifteen hundred where `locale` separates thousands with a comma, and is refused elsewhere, where it
    /// could be that or one and a half. In `kelvin` a K after thousands is the unit. Nil when it is no number.
    static func typed(_ text: String, unit: String = "none", locale: Locale = .current) -> Double? {
        var t = text.trimmingCharacters(in: .whitespaces).lowercased()
        t = t.replacingOccurrences(of: "\u{2212}", with: "-")
        let units = ["db/oct", "khz", "hz", "db", "ms", "%", ":1", "\u{B0}", "stops", "stop", "ev", "s"]
        for suffix in units where t.hasSuffix(suffix) {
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
        return thousands && !(unit == "kelvin" && abs(v) >= 1000) ? v * 1000 : v
    }
}

/// An edit of the effects of a cue or an output (core's `EffectEdit`), made by the engine to the list as it is
/// when the edit arrives.
enum EffectEdit: Hashable, Sendable {
    case add(CueEffect, at: Int)
    case remove(String)
    /// `to` counts the places with the effect taken out.
    case move(String, to: Int)
    case setOn(String, Bool)
    case setParam(String, key: String, JSONValue)
    /// Whether a Fade moves one number of its target's picture effect.
    case setFade(String, key: String, Bool)
    /// The whole list.
    case replace([CueEffect])

    /// The `property` of a `set_cue_property` command that edits a cue's list of `medium`; an output's list is of
    /// sound.
    func property(in medium: EffectMedium) -> JSONValue {
        var property = own
        if medium != .sound { property.set("list", .string(medium.rawValue)) }
        return property
    }

    private var own: JSONValue {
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
        case .setFade(let id, let key, let on):
            return edit("set_fade", ["id": .string(id), "param": .string(key), "value": .bool(on)])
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
        case .setFade(let id, let key, let on): if let i = place(id) { out[i].setTick(key, on) }
        case .replace(let list): out = list
        }
        return out
    }
}

/// What a Fade cue's effects tabs list (AUD-16, VID-10): the effects of its target, in the target's order, each
/// with the Fade's own entry for it, and after them the entries the target no longer has that the Fade still
/// counts.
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

    /// The same for the picture of the target: each number has a tick of its own, so an entry is listed while
    /// the Fade holds it, whatever it moves. One the Fade has none for yet starts with nothing ticked, its
    /// numbers at their defaults (`relative`: at no change) and its choices the target's.
    static func pictures(
        fade: [CueEffect], target: [CueEffect], catalogue: EffectCatalogue?, relative: Bool
    ) -> [FadeEffect] {
        var out = target.map { effect -> FadeEffect in
            if let own = fade.first(where: { $0.id == effect.id && $0.kind == effect.kind }) {
                return FadeEffect(entry: own, isStored: true, isOnTarget: true)
            }
            guard let spec = catalogue?.spec(effect.kind) else {
                return FadeEffect(entry: effect, isStored: false, isOnTarget: true)
            }
            var start = CueEffect(new: relative ? spec.asAmounts : spec, id: effect.id)
            for param in spec.params where param.isChoice { start.set(param.key, .double(effect.number(param))) }
            return FadeEffect(entry: start, isStored: false, isOnTarget: true)
        }
        let listed = Set(out.filter(\.isStored).map(\.entry.id))
        out += fade.filter { !listed.contains($0.id) }.map {
            FadeEffect(entry: $0, isStored: true, isOnTarget: false)
        }
        return out
    }

    /// The Fade's entries as its target's picture is now, each switched on and keeping its ticks: what the
    /// take-from-target button sends. A `relative` Fade adds, so there "as it is now" is no change.
    static func picturesFromTarget(
        fade: [CueEffect], target: [CueEffect], catalogue: EffectCatalogue?, relative: Bool
    ) -> [CueEffect] {
        target.compactMap { effect in
            guard let spec = catalogue?.spec(effect.kind) else { return nil }
            var copy = effect
            copy.raw.set("on", .bool(true))
            if relative { for param in spec.params where param.isNumber { copy.set(param.key, .double(0)) } }
            let ticks = fade.first { $0.id == effect.id && $0.kind == effect.kind }?.ticks ?? []
            copy.raw.set("fade", .array(ticks.map { .string($0) }))
            return copy
        }
    }
}
