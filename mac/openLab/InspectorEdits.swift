// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The inspector's text fields: the Basics tab's, the Triggers tab's times and level for other
/// cues, the Load Time tab's time, the Network cue's message and a Target cue's new target.
enum InspectorField: Hashable, CaseIterable {
    case number, name, notes, preWait, postWait, target, duration, loadTime, message, newTarget
    case fadeOthersTime, duckDb, duckTime, wallClock
    /// A Network cue's duration on its Settings tab, beside the fade and rate it governs.
    case networkDuration
    /// Where a Network cue's 1D fade starts and ends.
    case networkFrom, networkTo

    /// The fields that hold a time, shown as stored (`90` becomes `01:30.00`) once committed.
    static let times: Set<InspectorField> = [
        .preWait, .postWait, .duration, .loadTime, .fadeOthersTime, .duckTime, .networkDuration,
    ]
}

/// Turns what the user typed into a model command, or rejects it locally so nothing is sent.
/// Pure: the view controller supplies the cue and the model.
enum InspectorEdit {
    enum Rejection: Error, Equatable {
        case invalidTime
        case decimalComma
        case duplicateNumber
        case unknownTarget
        case selfTarget
        /// The engine would mark the cue broken: a Fade or Devamp cannot act on that kind of cue.
        case wrongTargetKind
        case notApplicable
        /// The cue's duration comes from its content (or it has none): only Wait and Fade cues, and stills.
        case noEditableDuration
        /// Only Load cues have a load time.
        case noLoadTime
        /// Not a load time: a time up to 24 hours, with a minus to count back from the end.
        case invalidLoadTime
        /// Only Network cues have a message.
        case noMessage
        /// The typed arguments cannot be read: an open quote, or an argument type the engine cannot send.
        case invalidMessage
        /// Not a number of dB (from -inf to +12).
        case invalidLevel
        /// Only Target cues have a new target.
        case noNewTarget
        /// A Target cue's new target names the cue it retargets (that cue would target itself).
        case newTargetIsTarget
        /// Not a time of day: hours, minutes and seconds (0 to 23, or 1 to 12 with AM or PM).
        case invalidWallClock
        /// Not a number a 1D fade can run from or to.
        case invalidFadeValue

        /// The `Localizable.strings` key of the message shown for it.
        var messageKey: String {
            switch self {
            case .invalidTime: return "inspector.invalid.time"
            case .duplicateNumber: return "inspector.invalid.duplicateNumber"
            case .unknownTarget: return "inspector.invalid.unknownTarget"
            case .selfTarget: return "inspector.invalid.selfTarget"
            case .wrongTargetKind: return "inspector.invalid.wrongTargetKind"
            case .notApplicable: return "inspector.invalid.notApplicable"
            case .decimalComma: return "inspector.invalid.decimalComma"
            case .noEditableDuration: return "inspector.invalid.noDuration"
            case .noLoadTime: return "inspector.invalid.noLoadTime"
            case .invalidLoadTime: return "inspector.invalid.loadTime"
            case .noMessage: return "inspector.invalid.noMessage"
            case .invalidMessage: return "inspector.invalid.networkMessage"
            case .invalidLevel: return "inspector.invalid.level"
            case .noNewTarget: return "inspector.invalid.noNewTarget"
            case .newTargetIsTarget: return "inspector.invalid.newTargetIsTarget"
            case .invalidWallClock: return "inspector.invalid.wallClock"
            case .invalidFadeValue: return "inspector.invalid.fadeValue"
            }
        }
    }

    /// Kinds whose duration is set by hand (QLab 5: "some cues" have an editable duration; an Audio
    /// cue's comes from its file and trims, a control cue's action is instant). A Network cue's is
    /// how long it resends or fades its message (manual p. 367); a Mic cue's how long it plays, 0 until
    /// stopped (manual p. 186).
    static let durationKinds: Set<String> = ["wait", "fade", "network", "mic"]

    /// The length a cue has at rest (a Fade's or Wait's duration, an Audio or Video cue's file, a group's
    /// as the engine works it out), nil for a kind without one. The list's Duration cell and an auto-follow
    /// cue's post-wait read it.
    static func restingDuration(_ cue: Cue, media: CueMediaDuration?, times: CueShownTimes? = nil) -> Double? {
        switch cue.kindType {
        case "group": return times?.length
        // Text and hex go out at once, whatever length is kept for an OSC patch.
        case "network" where cue.sends != .osc: return nil
        case "fade", "wait", "network": return cue.raw["kind"]?["duration"]?.doubleValue ?? 0
        // A Mic cue with none plays until stopped: no end, as a still with no duration.
        case "mic": return cue.raw["kind"]?["duration"]?.doubleValue.flatMap { $0 > 0 ? $0 : nil }
        case "audio": return media?.shownDuration
        case "video": return videoDuration(cue, media: media)
        case "timecode": return TimecodeSpec(kind: cue.raw["kind"])?.duration
        // A MIDI cue has a duration only while it fades a value (QLab 5 manual p. 373).
        case "midi": return MidiCueSpec(kind: cue.raw["kind"]).flatMap { $0.fades ? $0.duration : nil }
        default: return nil
        }
    }

    /// Whether `cue`'s duration is typed: a Wait or Fade cue's, and a Video cue's whose file is a still
    /// (QLab 5 p. 209: a still runs until stopped unless given a duration). A movie's comes from its
    /// file; a Video cue whose file is not probed yet (`media` nil) is taken as a still, so a typed
    /// duration is kept for when it is one, and the engine ignores it for a movie.
    static func editsDuration(_ cue: Cue, media: CueMediaDuration?) -> Bool {
        if cue.sends != .osc { return false }
        if durationKinds.contains(cue.kindType) || cue.kindType == "timecode" { return true }
        if cue.kindType == "midi" { return MidiCueSpec(kind: cue.raw["kind"])?.fades == true }
        return cue.kindType == "video" && media?.picture?.type != "video"
    }

    /// A Video cue's length as the Duration column and field show it: a movie's from its file, a
    /// still's the duration typed for it (nil: none, it shows until stopped).
    static func videoDuration(_ cue: Cue, media: CueMediaDuration?) -> Double? {
        if media?.picture?.type == "video" { return media?.shownDuration }
        return cue.raw["kind"]?["duration"]?.doubleValue
    }

    /// Kinds with a cue target (core's `CueKind::has_target`).
    static let targetKinds: Set<String> = [
        "fade", "start", "stop", "pause", "load", "reset", "devamp", "go_to", "target", "arm", "disarm",
    ]

    /// What the field shows for `cue`: times in milliseconds, or as the cue list draws them (`inList`: the
    /// list's in-place editor).
    static func display(
        _ field: InspectorField, cue: Cue, model: WorkspaceModel, media: CueMediaDuration? = nil,
        inList: Bool = false, find: ((ModelID) -> Cue?)? = nil, times: CueShownTimes? = nil
    ) -> String {
        let find = find ?? { model.targetCue($0) }
        let shown: (Double) -> String = { inList ? CueTime.format($0) : CueTime.precise($0) }
        switch field {
        case .number: return cue.number ?? ""
        // Real text, as in QLab: an unnamed cue shows the name it follows. Committing the text
        // unchanged sends nothing (below), so the derived name is never written back.
        case .name: return cue.kindType == "timecode" && cue.name.isEmpty ? "" : cue.displayName
        case .notes: return cue.raw["notes"]?.stringValue ?? ""
        case .preWait: return shown(cue.raw["pre_wait"]?.doubleValue ?? 0)
        case .postWait:
            // A playlist child's is its time to the next one, as the list's cell reads (not editable).
            if let join = times?.postWait { return shown(join) }
            // An auto-follow cue goes on when it ends: the post-wait reads its duration, as the list's
            // cell does (the field is not editable then).
            if cue.raw["continue_mode"]?.stringValue == "auto_follow",
                let length = restingDuration(cue, media: media, times: times)
            {
                return shown(length)
            }
            return shown(cue.postWait)
        case .duration:
            // A group's is read-only, blank when it has none.
            if cue.kindType == "group" { return times?.length.map(shown) ?? "" }
            // An Audio cue's length is read-only: what its file gives, as the cue list shows it.
            if cue.kindType == "audio" { return media?.shownDuration.map(shown) ?? "" }
            if cue.kindType == "video" {
                // A still with no duration reads zero, as the list's column does.
                return (videoDuration(cue, media: media) ?? (media?.picture?.type == "still" ? 0 : nil)).map(shown)
                    ?? ""
            }
            if cue.kindType == "timecode" { return shown(TimecodeSpec(kind: cue.raw["kind"])?.duration ?? 0) }
            if cue.kindType == "midi" { return shown(restingDuration(cue, media: nil) ?? 0) }
            // A kind with no duration of its own reads zero (off), as the list's column and QLab's field do.
            guard durationKinds.contains(cue.kindType), cue.sends == .osc else { return shown(0) }
            return shown(cue.raw["kind"]?["duration"]?.doubleValue ?? 0)
        case .networkDuration:
            guard cue.kindType == "network", cue.sends == .osc else { return "" }
            return shown(cue.raw["kind"]?["duration"]?.doubleValue ?? 0)
        case .networkFrom, .networkTo:
            guard cue.kindType == "network" else { return "" }
            return NetworkFadeValue.text(NetworkFadeValue.stored(field, in: cue))
        case .loadTime:
            guard cue.kindType == "load" else { return "" }
            let time = cue.raw["kind"]?["load_to_time"]?.doubleValue ?? 0
            // Negative: that long before the target's end (QLab 5).
            return time < 0 ? "-" + shown(-time) : shown(time)
        case .message:
            guard cue.kindType == "network" else { return "" }
            let kind = cue.raw["kind"]
            if cue.sends != .osc { return kind?["text"]?.stringValue ?? "" }
            return NetworkMessage.format(
                address: kind?["address"]?.stringValue ?? "", args: kind?["args"]?.arrayValue ?? [])
        case .target:
            guard let id = cue.raw["kind"]?["target"]?.stringValue else { return "" }
            // A target that is gone shows an empty field; the note beside it says why.
            // The number only; the name shows beside the field (QLab 5, manual p. 127).
            return find(ModelID(id)).flatMap { model.targetNumber($0) } ?? ""
        case .newTarget:
            // Set by its number (QLab 5, manual p. 686); one that is gone or lost its number shows
            // empty, and the cue's problem says why.
            guard cue.kindType == "target", let id = cue.raw["kind"]?["new_target"]?.stringValue else { return "" }
            return find(ModelID(id)).flatMap { model.targetNumber($0) } ?? ""
        case .fadeOthersTime: return shown(fadeOthers(cue).duration)
        case .duckDb: return OthersLevel.format(duckOthers(cue).db)
        case .duckTime: return shown(duckOthers(cue).duration)
        case .wallClock: return WallClockTrigger(json: cue.raw["triggers"]?["wall_clock"]).display
        }
    }

    /// The command for `text` in `field`; `.success(nil)` when it changes nothing. `notesRuns`: the notes'
    /// styled parts as typed (nil: plain words, which keep the cue's parts while the words are unchanged).
    /// `emptied`: the operator took away what the field held as it opened.
    static func command(
        _ field: InspectorField, text: String, cue: Cue, model: WorkspaceModel, typed: Bool = false,
        emptied: Bool = false, media: CueMediaDuration? = nil, notesRuns: [JSONValue]? = nil
    ) -> Result<Command?, Rejection> {
        if field == .notes, let runs = notesRuns {
            let same =
                text == display(.notes, cue: cue, model: model)
                && StyledText.canonical(runs) == StyledText.canonical(cue.raw["notes_runs"]?.arrayValue ?? [])
            return .success(same ? nil : .setProperty(cue.id, .notes(text, runs: runs)))
        }
        // An empty field over a target that is gone is a target to clear only when the operator emptied it:
        // a field that was only passed through must not change the cue.
        let dangling = typed && field == .target && hasMissingTarget(cue, model: model)
        // So is one that reads empty by now, its number having come to name something else, when the field
        // held it as it opened.
        let clears =
            emptied && (field == .target || field == .newTarget)
            && text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        if !dangling, !clears,
            text == display(field, cue: cue, model: model, media: media)
                || text == display(field, cue: cue, model: model, media: media, inList: true)
        {
            return .success(nil)
        }
        switch field {
        case .name:
            // Clearing an unnamed cue's field changes nothing: it goes on following its file.
            if text.isEmpty && cue.name.isEmpty { return .success(nil) }
            return .success(.setProperty(cue.id, .name(text)))
        case .notes: return .success(.setProperty(cue.id, .notes(text)))
        case .number:
            // Whitespace around a number is never meant; empty clears it (core refuses an empty number).
            let n = text.trimmingCharacters(in: .whitespacesAndNewlines)
            if n.isEmpty { return .success(cue.number == nil ? nil : .setNumber(cue.id, nil)) }
            if n == cue.number { return .success(nil) }
            if let other = model.cue(number: n), other.id != cue.id { return .failure(.duplicateNumber) }
            return .success(.setNumber(cue.id, n))
        case .preWait, .postWait:
            let seconds: Double
            switch time(text) {
            case .failure(let r): return .failure(r)
            case .success(let v): seconds = v
            }
            if seconds == (field == .preWait ? cue.raw["pre_wait"]?.doubleValue ?? 0 : cue.postWait) {
                return .success(nil)
            }
            return .success(.setProperty(cue.id, field == .preWait ? .preWait(seconds) : .postWait(seconds)))
        case .duration: return durationCommand(text: text, cue: cue, media: media)
        case .networkDuration:
            guard cue.kindType == "network", cue.sends == .osc else { return .failure(.noEditableDuration) }
            return durationCommand(text: text, cue: cue, media: media)
        case .networkFrom, .networkTo: return NetworkFadeValue.command(field, text: text, cue: cue)
        case .loadTime:
            guard cue.kindType == "load" else { return .failure(.noLoadTime) }
            // A leading minus counts back from the target's end (QLab 5, manual pp. 680-681).
            let t = text.trimmingCharacters(in: .whitespaces)
            let back = t.hasPrefix("-")
            switch time(back ? String(t.dropFirst()) : text) {
            case .failure(.decimalComma): return .failure(.decimalComma)
            case .failure: return .failure(.invalidLoadTime)
            case .success(let magnitude):
                let seconds = back ? -magnitude : magnitude
                if seconds == (cue.raw["kind"]?["load_to_time"]?.doubleValue ?? 0) { return .success(nil) }
                return .success(.setProperty(cue.id, .loadToTime(seconds)))
            }
        case .message: return messageCommand(text: text, cue: cue)
        case .newTarget: return newTargetCommand(text: text, cue: cue, model: model)
        case .fadeOthersTime, .duckDb, .duckTime: return othersCommand(field, text: text, cue: cue)
        case .wallClock: return wallClockCommand(text: text, cue: cue)
        case .target:
            guard targetKinds.contains(cue.kindType) else { return .failure(.notApplicable) }
            let n = text.trimmingCharacters(in: .whitespacesAndNewlines)
            if n.isEmpty {
                let has = cue.raw["kind"]?["target"]?.stringValue != nil
                return .success(has ? .setProperty(cue.id, .target(nil)) : nil)
            }
            guard let target = model.targetCue(number: n) else { return .failure(.unknownTarget) }
            if let rejection = targetRejection(of: cue, target: target) { return .failure(rejection) }
            return .success(.setProperty(cue.id, .target(target.id)))
        }
    }
}

extension InspectorEdit {
    /// Whether `cue` names a target that is no longer in the show.
    static func hasMissingTarget(_ cue: Cue, model: WorkspaceModel) -> Bool {
        guard let id = cue.raw["kind"]?["target"]?.stringValue else { return false }
        return model.targetCue(ModelID(id)) == nil
    }

    /// Why `cue` cannot act on `target`, nil when it can: the one check for every way of setting a
    /// cue target by hand (the inspector's field, the Target column, a drag). The kinds are core's
    /// `can_target`: Fade takes Audio, Video, Group and a cue list or cart (`target` its stand-in), Devamp
    /// takes Audio, Video and a playlist Group.
    static func targetRejection(of cue: Cue, target: Cue) -> Rejection? {
        if target.id == cue.id { return .selfTarget }
        return targetRejection(ofKind: cue.kindType, target: target)
    }

    /// The same for a cue of `kind` that is not `target` itself (a cue about to be made).
    static func targetRejection(ofKind kind: String, target: Cue) -> Rejection? {
        guard targetKinds.contains(kind) else { return .notApplicable }
        switch kind {
        // A Target cue retargets a cue that acts on a cue, never a Fade (QLab 5, manual p. 686).
        case "target":
            return targetKinds.contains(target.kindType) && target.kindType != "fade" ? nil : .wrongTargetKind
        case "fade":
            return ["audio", "mic", "video", "text", "group"].contains(target.kindType) || ListAsCue.isList(target)
                ? nil : .wrongTargetKind
        case "devamp":
            let playlist = target.kindType == "group" && target.raw["kind"]?["mode"]?["type"]?.stringValue == "playlist"
            return ["audio", "video"].contains(target.kindType) || playlist ? nil : .wrongTargetKind
        default: return nil
        }
    }

    /// A Target cue's new target from a typed cue number (QLab 5, manual p. 686), or why not: a number
    /// nothing has, the cue it retargets, or a cue or cue list that cue cannot act on (core's `retarget_problem`).
    /// Empty clears it. Judged against its target only while that is set and is a cue it can retarget.
    static func newTargetCommand(text: String, cue: Cue, model: WorkspaceModel) -> Result<Command?, Rejection> {
        guard cue.kindType == "target" else { return .failure(.noNewTarget) }
        let n = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let had = cue.raw["kind"]?["new_target"]?.stringValue
        if n.isEmpty {
            return .success(had == nil ? nil : .setProperty(cue.id, .kindFields(["new_target": .null])))
        }
        guard let new = model.targetCue(number: n) else { return .failure(.unknownTarget) }
        if let id = cue.raw["kind"]?["target"]?.stringValue, let target = model.cue(ModelID(id)),
            targetRejection(of: cue, target: target) == nil
        {
            if new.id == target.id { return .failure(.newTargetIsTarget) }
            if let rejection = targetRejection(ofKind: target.kindType, target: new) { return .failure(rejection) }
        }
        if new.id.raw == had { return .success(nil) }
        return .success(.setProperty(cue.id, .kindFields(["new_target": .string(new.id.raw)])))
    }

    /// Seconds from what the user typed (`CueTime.parse`), or why not: a decimal comma has
    /// its own message, since it is the likeliest slip.
    static func time(_ text: String) -> Result<Double, Rejection> {
        if let seconds = CueTime.parse(text) { return .success(seconds) }
        let dotted = text.replacingOccurrences(of: ",", with: ".")
        return .failure(text.contains(",") && CueTime.parse(dotted) != nil ? .decimalComma : .invalidTime)
    }

    /// A Wait or Fade cue's duration, or a still's, from typed text, for the inspector and the cue
    /// list's Duration column alike; `.success(nil)` when it is the duration the cue already has. A
    /// still's emptied field, or 0, clears its duration, so it shows until stopped again: a still
    /// that ended the moment it started would only flash on the stage.
    static func durationCommand(
        text: String, cue: Cue, media: CueMediaDuration? = nil
    ) -> Result<Command?, Rejection> {
        guard editsDuration(cue, media: media) else { return .failure(.noEditableDuration) }
        if cue.kindType == "video" {
            let had = cue.raw["kind"]?["duration"]?.doubleValue
            if text.trimmingCharacters(in: .whitespaces).isEmpty {
                return .success(had == nil ? nil : .setProperty(cue.id, .kindFields(["duration": .null])))
            }
            switch time(text) {
            case .failure(let r): return .failure(r)
            case .success(let seconds):
                let value: JSONValue = seconds > 0 ? .double(seconds) : .null
                return .success(
                    value == (had.map(JSONValue.double) ?? .null)
                        ? nil : .setProperty(cue.id, .kindFields(["duration": value])))
            }
        }
        switch time(text) {
        case .failure(let r): return .failure(r)
        case .success(let seconds):
            // A Timecode cue's duration is its end time less its start: the engine moves the end.
            if cue.kindType == "timecode" {
                let had = TimecodeSpec(kind: cue.raw["kind"])?.duration ?? 0
                return .success(abs(had - seconds) < 0.0005 ? nil : .setProperty(cue.id, .duration(seconds)))
            }
            if seconds == (cue.raw["kind"]?["duration"]?.doubleValue ?? 0) { return .success(nil) }
            if cue.kindType == "midi" {
                return .success(.setProperty(cue.id, .kindFields(["duration": .double(seconds)])))
            }
            return .success(.setProperty(cue.id, .duration(seconds)))
        }
    }

    /// A Network cue's message from typed text: the address and the arguments, each sent only if it
    /// changed. A malformed address is accepted (the cue shows broken until fixed, as in QLab);
    /// arguments that cannot be read are rejected, since the model has no way to hold them. On a patch that
    /// sends text or hex it is the text as typed: what cannot be sent shows the cue broken.
    static func messageCommand(text: String, cue: Cue) -> Result<Command?, Rejection> {
        guard cue.kindType == "network" else { return .failure(.noMessage) }
        if cue.sends != .osc {
            let text = NetworkMessageType.lines(text)
            if text == cue.raw["kind"]?["text"]?.stringValue ?? "" { return .success(nil) }
            return .success(.setProperty(cue.id, .kindFields(["text": .string(text)])))
        }
        guard case .success(let message) = NetworkMessage.parse(text) else { return .failure(.invalidMessage) }
        let kind = cue.raw["kind"]
        var commands: [Command] = []
        if message.address != (kind?["address"]?.stringValue ?? "") {
            commands.append(.setProperty(cue.id, .address(message.address)))
        }
        // Compared as the text they show, so 5 and 5.0 are told apart and an echo's number form is not.
        if NetworkMessage.format(address: "/", args: message.args)
            != NetworkMessage.format(address: "/", args: kind?["args"]?.arrayValue ?? [])
        {
            commands.append(.setProperty(cue.id, .args(message.args)))
        }
        return .success(Command.transaction(commands))
    }

    /// `triggers` with the hotkey replaced (`.some(nil)` clears it) and/or the hotkey trigger
    /// switched, whatever is not named kept as the cue has it (a show without the switch has it on).
    static func setTriggers(
        _ cue: Cue, hotkey: JSONValue?? = nil, enabled: Bool? = nil, wallClock: WallClockTrigger? = nil,
        midi: MidiTriggerSpec? = nil, timecode: TimecodeTriggerSpec? = nil
    ) -> Command {
        let current = cue.raw["triggers"]
        let kept: JSONValue? = current?["hotkey"].flatMap { $0 == .null ? nil : $0 }
        let on = enabled ?? (current?["hotkey_enabled"] != .bool(false))
        // The wall-clock trigger rides along unchanged unless this edit is of it.
        let clock = wallClock.map(\.json) ?? current?["wall_clock"].flatMap { $0 == .null ? nil : $0 }
        // So does the MIDI trigger.
        let note = midi.map(\.json) ?? current?["midi"].flatMap { $0 == .null ? nil : $0 }
        // And the timecode trigger.
        let code = timecode.map(\.json) ?? current?["timecode"].flatMap { $0 == .null ? nil : $0 }
        return .setProperty(
            cue.id, .triggers(hotkey: hotkey ?? kept, enabled: on, wallClock: clock, midi: note, timecode: code))
    }

    /// The cue's timecode trigger changed by `change`; nil when that changes nothing.
    static func setTimecodeTrigger(_ cue: Cue, _ change: (inout TimecodeTriggerSpec) -> Void) -> Command? {
        let old = TimecodeTriggerSpec(json: cue.raw["triggers"]?["timecode"])
        var new = old
        change(&new)
        return new == old ? nil : setTriggers(cue, timecode: new)
    }

    /// The cue's MIDI trigger changed by `change`; nil when that changes nothing.
    static func setMidiTrigger(_ cue: Cue, _ change: (inout MidiTriggerSpec) -> Void) -> Command? {
        let old = MidiTriggerSpec(json: cue.raw["triggers"]?["midi"])
        var new = old
        change(&new)
        return new == old ? nil : setTriggers(cue, midi: new)
    }

    /// A time typed in the wall-clock field, read on the cue's own clock (12-hour: its AM or PM
    /// half). The switch and the days are kept.
    static func wallClockCommand(text: String, cue: Cue) -> Result<Command?, Rejection> {
        let now = WallClockTrigger(json: cue.raw["triggers"]?["wall_clock"])
        guard let t = WallClockTrigger.parse(text, twelveHour: now.twelveHour, pm: now.isPM) else {
            return .failure(.invalidWallClock)
        }
        return .success(
            setWallClock(cue) {
                $0.hours = t.hours
                $0.minutes = t.minutes
                $0.seconds = t.seconds
            })
    }

    /// The cue's wall-clock trigger with `change` made to it, or nil when that changes nothing.
    static func setWallClock(_ cue: Cue, _ change: (inout WallClockTrigger) -> Void) -> Command? {
        let old = WallClockTrigger(json: cue.raw["triggers"]?["wall_clock"])
        var new = old
        change(&new)
        return new == old ? nil : setTriggers(cue, wallClock: new)
    }
}

extension WorkspaceModel {
    /// The cue numbered exactly `number` (numbers are unique in a workspace).
    func cue(number: String) -> Cue? {
        func find(_ cues: [Cue]) -> Cue? {
            for c in cues {
                if c.number == number { return c }
                if let hit = find(c.children) { return hit }
            }
            return nil
        }
        for l in cueLists { if let hit = find(l.cues) { return hit } }
        return nil
    }
}

/// Where a Network cue's 1D fade starts (`networkFrom`) and ends (`networkTo`), as typed and shown.
enum NetworkFadeValue {
    /// The largest value either way (core `MAX_FADE_VALUE`).
    static let largest = 1.0e9

    static func key(_ field: InspectorField) -> String { field == .networkFrom ? "fade_from" : "fade_to" }

    static func stored(_ field: InspectorField, in cue: Cue) -> Double {
        cue.raw["kind"]?[key(field)]?.doubleValue ?? (field == .networkFrom ? 0 : 1)
    }

    /// As few digits as read back as the same number.
    static func text(_ v: Double) -> String {
        guard v.isFinite else { return "" }
        return v == v.rounded() && abs(v) < 1e15 ? String(Int64(v)) : "\(v)"
    }

    static func command(
        _ field: InspectorField, text: String, cue: Cue
    ) -> Result<Command?, InspectorEdit.Rejection> {
        guard cue.kindType == "network" else { return .failure(.notApplicable) }
        let t = text.trimmingCharacters(in: .whitespaces)
        guard let v = Double(t), v.isFinite, abs(v) <= largest else {
            let comma = t.contains(",") && Double(t.replacingOccurrences(of: ",", with: ".")) != nil
            return .failure(comma ? .decimalComma : .invalidFadeValue)
        }
        if v == stored(field, in: cue) { return .success(nil) }
        return .success(.setProperty(cue.id, .kindFields([key(field): .double(v)])))
    }
}
