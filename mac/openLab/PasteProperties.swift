// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A property Paste Cue Properties can copy from the copied cue onto the selected cues (ED-06; QLab 5,
/// manual p. 154), and the category the sheet lists it under. A property is offered when the copied
/// cue has it and every selected cue can take it, so it is set on all of them. Pure: the editor
/// supplies the cues.
enum PasteProperty: String, CaseIterable {
    case name, notes, preWait, postWait, duration, continueMode, colour, secondColour, flagged, autoLoad, armed
    case skipIfDisarmed
    case fadeAndStopOthers, duckOthers, secondTrigger, secondTriggerOnRelease, wallClock
    case outputPatch, stage
    /// An Audio or Video cue's playback rate and preserve pitch, between those kinds either way.
    case rate, preservePitch
    case levels
    case videoGeometry, fadeGeometry
    case textStyle
    case fadeCurve, fadeMode, fadeStopTarget
    /// The shape and length of an Audio or Video cue's built-in fades, or a Fade cue's curve, between those kinds.
    case integratedFade
    case groupMode
    case loadTime
    case devampMode, devampStartNext, devampStopTarget
    case networkDestination, networkMessage
    case audioEffects
    case blendMode, videoEffects

    enum Category: String, CaseIterable {
        case basics, triggers, io, timeLoops, levels, geometry, text, fade, mode, loadTime, devamp, network
        case audioEffects, videoEffects

        var titleKey: String { "paste.category.\(rawValue)" }
        var properties: [PasteProperty] { PasteProperty.allCases.filter { $0.category == self } }
    }

    var category: Category {
        switch self {
        case .name, .notes, .preWait, .postWait, .duration, .continueMode, .colour, .secondColour, .flagged,
            .autoLoad, .armed, .skipIfDisarmed:
            return .basics
        case .fadeAndStopOthers, .duckOthers, .secondTrigger, .secondTriggerOnRelease, .wallClock: return .triggers
        case .outputPatch, .stage: return .io
        case .rate, .preservePitch: return .timeLoops
        case .levels: return .levels
        case .videoGeometry, .fadeGeometry: return .geometry
        case .textStyle: return .text
        case .fadeCurve, .fadeMode, .fadeStopTarget, .integratedFade: return .fade
        case .groupMode: return .mode
        case .loadTime: return .loadTime
        case .devampMode, .devampStartNext, .devampStopTarget: return .devamp
        case .networkDestination, .networkMessage: return .network
        case .audioEffects: return .audioEffects
        case .blendMode, .videoEffects: return .videoEffects
        }
    }

    var titleKey: String { "paste.property.\(rawValue)" }

    /// Whether a cue of kind `to` can take this property from a cue of kind `from`.
    func applies(from: String, to: String) -> Bool {
        switch category {
        case .basics:
            guard self == .duration else { return true }
            // A still's duration goes to another Video cue; which of them are stills is the cue's
            // own question (`applies(from:to:media:)`).
            return InspectorEdit.durationKinds.contains(from) && InspectorEdit.durationKinds.contains(to)
                || from == "video" && to == "video"
        case .triggers: return true
        case .timeLoops: return Self.rateKinds.contains(from) && Self.rateKinds.contains(to)
        case .io:
            if self == .stage { return pictureKinds.contains(from) && pictureKinds.contains(to) }
            return Self.soundKinds.contains(from) && Self.soundKinds.contains(to)
        // An Audio cue's levels and a Video cue's are the same thing; a Fade's go to a Fade, and a sound
        // cue's go onto a Fade as the levels it fades to (QLab 5, manual pp. 154, 199-200).
        case .levels:
            return from == to && from == "fade"
                || Self.soundKinds.contains(from) && (Self.soundKinds.contains(to) || to == "fade")
        case .geometry:
            return self == .fadeGeometry
                ? from == "fade" && to == "fade" : pictureKinds.contains(from) && pictureKinds.contains(to)
        case .text: return from == "text" && to == "text"
        case .fade:
            // A Video cue's built-in fades have lengths and curves but no shape of their own, so a Fade's
            // shape has nothing to go to there.
            if self == .integratedFade {
                return Self.fadeShapeKinds.contains(from) && Self.fadeShapeKinds.contains(to)
                    && !(from == "fade" && to == "video")
            }
            return from == "fade" && to == "fade"
        case .mode: return from == "group" && to == "group"
        case .loadTime: return from == "load" && to == "load"
        case .devamp: return from == "devamp" && to == "devamp"
        case .network: return from == "network" && to == "network"
        // A Fade's go to another Fade: its entries say where the effects end, not what the cue goes through.
        case .audioEffects:
            return Self.soundKinds.contains(from) && Self.soundKinds.contains(to) || from == "fade" && to == "fade"
        // A Fade has no blend mode of its own.
        case .videoEffects:
            return pictureKinds.contains(from) && pictureKinds.contains(to)
                || self == .videoEffects && from == "fade" && to == "fade"
        }
    }

    /// The fields of a Video cue's kind that say how its picture sits on the stage (the engine's
    /// `VideoGeometry`), each set on its own as a geometry edit sets it.
    static let geometryKeys = [
        "fill_stage", "fill_style", "translation", "scale", "scale_locked", "orientation", "crop", "anchor",
        "opacity", "layer", "smooth",
    ]

    /// The kinds with an output patch and levels: which Video cues have sound is the cue's own
    /// question (`applies(from:to:media:)`).
    static let soundKinds: Set<String> = ["audio", "mic", "video"]

    /// The kinds with a playback rate: a Mic cue plays its input as it comes.
    static let rateKinds: Set<String> = ["audio", "video"]

    /// The kinds with a fade shape to give or take (`integratedFade`).
    static let fadeShapeKinds: Set<String> = ["audio", "video", "fade"]

    /// The kinds that draw a picture on a stage: a stage and a placement go between them.
    var pictureKinds: Set<String> { ["video", "text"] }

    /// The fields of a Text cue's kind that are its text and style (the engine's `TextStyle`).
    static let textKeys = [
        "text", "runs", "font", "font_size", "text_colour", "background", "align", "width", "line_spacing",
    ]

    /// Whether `cue` can take this property from `source`: by their kinds; an output patch or levels
    /// only from and to a cue with sound (an Audio cue, a Video cue whose movie has sound: a silent
    /// one shows neither); a duration only from and
    /// to a cue whose duration is typed (a still, not a movie: `media` holds what the probes read); a
    /// stage or output patch only when `model`, the targets' workspace, has it (a cue copied from
    /// another workspace, or whose stage or patch went since, would be left broken). A stage of none
    /// is always pasteable.
    func applies(
        from source: Cue, to cue: Cue, media: [ModelID: CueMediaDuration], model: WorkspaceModel? = nil
    ) -> Bool {
        guard applies(from: source.kindType, to: cue.kindType) else { return false }
        let kind = source.raw["kind"]
        switch self {
        case .duration:
            return InspectorEdit.editsDuration(source, media: media[source.id])
                && InspectorEdit.editsDuration(cue, media: media[cue.id])
        case .stage:
            guard let model, let stage = kind?["stage"]?.stringValue else { return true }
            return model.stages.contains { $0.id.raw == stage }
        case .outputPatch:
            guard source.sounds(media[source.id]), cue.sounds(media[cue.id]) else { return false }
            // A patch of none goes to Video and Mic cues only: an Audio cue always has a patch.
            guard let patch = kind?["patch"]?.stringValue else {
                return cue.kindType == "video" || cue.kindType == "mic"
            }
            guard let model else { return true }
            return model.patches.contains { $0.id.raw == patch }
        case .audioEffects:
            if source.kindType == "fade" { return true }
            return source.sounds(media[source.id]) && cue.sounds(media[cue.id])
        case .levels:
            if source.kindType == "fade" { return true }
            return source.sounds(media[source.id]) && (cue.kindType == "fade" || cue.sounds(media[cue.id]))
        default: return true
        }
    }

    /// The categories the sheet lists for `source` pasted onto `cues`, each with the properties every
    /// one of the cues can take, in the sheet's order. Categories with none are left out.
    static func offered(
        from source: Cue, to cues: [Cue], media: [ModelID: CueMediaDuration] = [:], model: WorkspaceModel? = nil
    ) -> [(category: Category, properties: [PasteProperty])] {
        Category.allCases.compactMap { category in
            let properties = category.properties.filter { p in
                cues.allSatisfy { p.applies(from: source, to: $0, media: media, model: model) }
            }
            return properties.isEmpty ? nil : (category, properties)
        }
    }

    /// Every command that sets the `ticked` properties of `source` on `cues`, in list order and then
    /// the sheet's order: the caller sends them as one transaction (one undo step). A cue that cannot
    /// take a property is left out of it; one that has it already is sent it anyway (the engine
    /// counts that as no change).
    static func commands(
        _ ticked: Set<PasteProperty>, from source: Cue, to cues: [Cue], media: [ModelID: CueMediaDuration] = [:],
        model: WorkspaceModel? = nil
    ) -> [Command] {
        cues.flatMap { cue in
            allCases.filter(ticked.contains).flatMap { $0.commands(from: source, to: cue, media: media, model: model) }
        }
    }

    /// The commands that set this property of `source` on `cue`; none when `cue` cannot take it or
    /// `source` has nothing to give.
    func commands(
        from source: Cue, to cue: Cue, media: [ModelID: CueMediaDuration] = [:], model: WorkspaceModel? = nil
    ) -> [Command] {
        guard applies(from: source, to: cue, media: media, model: model) else { return [] }
        let raw = source.raw
        let kind = raw["kind"] ?? .null
        let id = cue.id
        func set(_ p: CueProperty) -> [Command] { [.setProperty(id, p)] }
        func field(_ name: String) -> [Command] {
            guard let value = kind[name], value != .null else { return [] }
            return set(.kindFields([name: value]))
        }
        switch self {
        case .name: return set(.name(source.name))
        case .notes: return set(.notes(raw["notes"]?.stringValue ?? "", runs: raw["notes_runs"]?.arrayValue ?? []))
        case .preWait: return set(.preWait(raw["pre_wait"]?.doubleValue ?? 0))
        case .postWait: return set(.postWait(source.postWait))
        case .duration:
            // A still's "until stopped" (no duration) goes over as itself, never as 0.
            if cue.kindType == "video" { return set(.kindFields(["duration": kind["duration"] ?? .null])) }
            return set(.duration(kind["duration"]?.doubleValue ?? 0))
        case .continueMode: return set(.continueMode(raw["continue_mode"]?.stringValue ?? "do_not_continue"))
        case .colour: return set(.color(raw["color"]?.stringValue ?? "none"))
        case .secondColour: return set(.secondColor(raw["second_color"]?.stringValue ?? "none"))
        case .flagged: return set(.flagged(raw["flagged"] == .bool(true)))
        case .autoLoad: return set(.autoLoad(raw["auto_load"] == .bool(true)))
        case .armed: return set(.armed(raw["armed"] != .bool(false)))
        case .skipIfDisarmed: return set(.skipIfDisarmed(raw["skip_if_disarmed"] == .bool(true)))
        case .fadeAndStopOthers:
            let f = InspectorEdit.fadeOthers(source)
            return set(.fadeAndStopOthers(enabled: f.enabled, scope: f.scope, duration: f.duration))
        case .duckOthers:
            let d = InspectorEdit.duckOthers(source)
            return set(.duckOthers(enabled: d.enabled, db: d.db, duration: d.duration))
        case .secondTrigger: return set(.secondTrigger(raw["second_trigger"]?.stringValue ?? "nothing"))
        case .secondTriggerOnRelease:
            return set(.secondTriggerOnRelease(raw["second_trigger_on_release"] == .bool(true)))
        case .wallClock:
            // The time-of-day trigger alone: the cue keeps its own hotkey.
            return [InspectorEdit.setTriggers(cue, wallClock: WallClockTrigger(json: raw["triggers"]?["wall_clock"]))]
        case .outputPatch: return set(.kindFields(["patch": kind["patch"] ?? .null]))
        case .stage: return set(.stage(kind["stage"]?.stringValue.map { ModelID($0) }))
        // A cue with none plays at 1 and moves its pitch with the rate: that is what goes over.
        case .rate: return set(.kindFields(["rate": .double(PlaybackRate.of(kind["rate"]))]))
        case .preservePitch: return set(.kindFields(["preserve_pitch": .bool(kind["preserve_pitch"] == .bool(true))]))
        case .levels:
            if cue.kindType == "fade" {
                // A Fade's patch levels go with its cue levels, for a Fade aimed at a patch.
                if source.kindType == "fade" { return field("levels") + field("patch_levels") }
                // A sound cue's levels become the levels the Fade fades to.
                guard let from = LevelSet(kind: kind), let to = LevelSet(kind: cue.raw["kind"] ?? .null),
                    let levels = from.pastedOntoFade(to).json(into: .object([:]))["levels"]
                else { return [] }
                return set(.kindFields(["levels": levels]))
            }
            // An Audio or Video cue keeps its own outputs: the levels are fitted to them. Its trims
            // stay its own: no change to its levels moves them.
            let own = cue.raw["kind"] ?? .null
            guard let from = LevelSet(kind: kind), let to = LevelSet(kind: own) else { return [] }
            guard let levels = from.pasted(onto: to).json(into: own)["levels"] else { return [] }
            return set(.kindFields(["levels": levels]))
        case .videoGeometry: return Self.geometryKeys.flatMap { field($0) }
        // A background of none and an automatic width are values too: they go over as themselves.
        case .textStyle:
            return set(
                .kindFields(
                    Dictionary(uniqueKeysWithValues: Self.textKeys.compactMap { key in kind[key].map { (key, $0) } })))
        case .fadeGeometry: return field("geometry") + field("path")
        case .fadeCurve: return field("curve")
        case .integratedFade:
            if cue.kindType == "fade" {
                if source.kindType == "fade" { return field("curve") }
                // A sound cue's built-in shape gives the Fade its rising and falling shapes.
                guard let shape = kind["fade_shape"], shape != .null, var curve = cue.raw["kind"]?["curve"] else {
                    return []
                }
                curve.set("rising", shape["rising"] ?? .null)
                curve.set("falling", shape["falling"] ?? .null)
                return set(.kindFields(["curve": curve]))
            }
            var fields: [String: JSONValue] = [:]
            if source.kindType == "fade" {
                guard let curve = kind["curve"] else { return [] }
                fields["fade_shape"] = .object([
                    "rising": curve["rising"] ?? .null, "falling": curve["falling"] ?? .null, "lock": .bool(false),
                ])
            } else {
                for key in ["fade_in", "fade_out"] { if let v = kind[key], v != .null { fields[key] = v } }
                if cue.kindType == "audio" { fields["fade_shape"] = kind["fade_shape"] ?? .null }
            }
            return fields.isEmpty ? [] : set(.kindFields(fields))
        case .fadeMode: return field("mode")
        case .fadeStopTarget: return field("stop_target_when_done")
        case .groupMode:
            guard let mode = kind["mode"], let type = mode["type"]?.stringValue else { return [] }
            // The crossfade goes with the mode.
            return set(
                .groupMode(type: type, loop: mode["loop"] == .bool(true), shuffle: mode["shuffle"] == .bool(true)))
                + set(.crossfade(PlaylistCrossfade(json: kind["crossfade"])))
        case .loadTime: return set(.loadToTime(kind["load_to_time"]?.doubleValue ?? 0))
        case .devampMode: return field("devamp_mode")
        case .devampStartNext: return field("start_next_cue")
        case .devampStopTarget: return field("stop_target_when_slice_ends")
        case .networkDestination:
            guard let destination = kind["destination"]?.stringValue else { return [] }
            return set(.destination(ModelID(destination)))
        case .networkMessage:
            // All of it: which part a cue sends is its patch's to say.
            return set(.address(kind["address"]?.stringValue ?? "")) + set(.args(kind["args"]?.arrayValue ?? []))
                + set(.kindFields(["text": .string(kind["text"]?.stringValue ?? "")]))
        // They replace the cue's own, and a cue with none clears them. They keep their ids, so a Fade aimed at
        // the one cue finds them in the other.
        case .audioEffects: return set(.kindFields(["effects": .array(kind["effects"]?.arrayValue ?? [])]))
        case .videoEffects:
            return set(.kindFields(["picture_effects": .array(kind["picture_effects"]?.arrayValue ?? [])]))
        case .blendMode: return set(.blendMode(kind["blend_mode"]?.stringValue ?? "normal"))
        }
    }
}

extension LevelSet {
    /// These levels as an Audio or Video cue with `dest`'s outputs takes them: the main level, each output
    /// both have, the input levels, the whole routing (a route to an output the cue's patch lacks is kept, silent, as
    /// the engine keeps one; entries this app cannot read go too), and the gangs of its outputs. An
    /// output fader the cue lacks is left out; one these levels lack keeps the cue's own.
    func pasted(onto dest: LevelSet) -> LevelSet {
        var d = dest
        d.master = master
        for o in d.outputs.indices where outputs.indices.contains(o) { d.outputs[o] = outputs[o] }
        let count = d.outputs.count
        d.crosspoints = crosspoints
        d.inputs = inputs
        d.unread = unread
        d.gangs = gangs.map { $0.filter { $0 < count } }.filter { !$0.isEmpty }
        return d
    }

    /// These levels of an Audio or Video cue as the levels a Fade with `dest`'s settings fades to: the
    /// main level, every output's level, each routed crosspoint and each input level the cue lists (at
    /// most 0 dB; mutes are not a fade's to set, and a silent crosspoint stays unlisted, as Set Levels
    /// from Target does).
    func pastedOntoFade(_ dest: LevelSet) -> LevelSet {
        var d = dest
        d.master = master
        d.outputs = outputs.map { Output(db: $0.db) }
        d.crosspoints = crosspoints.filter { $0.value.db > LevelText.silence }.mapValues { Cross(db: $0.db) }
        d.fadeInputs = inputs.map { min($0, 0) }
        return d
    }

    /// What one action in the Levels tab did, so each of several cues can do the same to its own levels.
    enum Edit: Equatable {
        /// A fader, a drag or a typed value moved this level.
        case level(Slot)
        case mute(Slot)
        case gang(output: Int, letter: String)
        case silenceAll
        case clearMutes
        /// Set Default Levels: the workspace's Audio cue template's levels, or the built-in ones (nil).
        case defaults(template: LevelSet?)
    }

    /// These levels after `edit`, which left the shown levels as `shown`: the one level moved (an
    /// output with this cue's own gang, as a drag on it would), its mute, its gang, or the whole-set
    /// action. Nothing else is written, and a level this cue does not have is left alone. `outputs`:
    /// the cue outputs its patch has, each this cue's even where its levels do not name it yet.
    func taking(
        _ edit: Edit, from shown: LevelSet, limits: VolumeLimits, drag: Bool = false, outputs: Int = 0
    ) -> LevelSet {
        var s = self
        let width = max(s.outputs.count, min(outputs, Self.maxCueOutputs))
        func has(_ slot: Slot) -> Bool {
            switch slot {
            case .master: return true
            case .output(let o): return o >= 0 && o < width
            case .cross(_, let o): return o >= 0 && o < width
            case .input(let i): return i >= 0 && i < Self.maxInputs
            }
        }
        switch edit {
        case .level(let slot):
            guard has(slot), let db = shown.db(slot) else { return s }
            s.set(slot, db: db, drag: drag, limits: limits)
        case .mute(let slot):
            guard has(slot) else { return s }
            s.setMute(slot, shown.isMuted(slot))
        case .gang(let o, let letter):
            s.setGang(of: o, letter: letter)
        case .silenceAll: s.silenceAll()
        case .clearMutes: s.clearMutes()
        case .defaults(let template): s.setDefaults(template: template)
        }
        return s
    }

    /// The levels of a grid of `inputs` x `outputs` whose value or mute is not the same in all of `sets`.
    static func mixedSlots(_ sets: [LevelSet], inputs: Int, outputs: Int) -> Set<Slot> {
        guard let first = sets.first else { return [] }
        var slots: [Slot] = [.master] + (0..<max(0, outputs)).map { .output($0) }
        for i in 0..<max(0, inputs) {
            slots.append(.input(i))
            for o in 0..<max(0, outputs) { slots.append(.cross(input: i, output: o)) }
        }

        return Set(
            slots.filter { slot in
                sets.dropFirst().contains { $0.db(slot) != first.db(slot) || $0.isMuted(slot) != first.isMuted(slot) }
            })
    }
}
