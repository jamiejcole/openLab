// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Words for the engine's problems and warnings (DX-01). The engine sends a tagged variant; the
/// text comes from `Localizable.strings`, looked up by `problem.<type>` / `warning.<type>`, with
/// `.<reason>` (or `.<resolution type>`) appended when that more specific key exists. `{field}`
/// in a string is replaced by the variant's field of that name; ids show as cue or patch names.
/// A type this build has no text for reads as having no description (`problem.unknown`,
/// `warning.unknown`), never as its raw type name and never as nothing.
enum ProblemText {
    typealias Label = (ModelID) -> String

    /// What the engine resolves a patch on the system output to when the Mac has no output
    /// device selected (`docs/protocol.md`, `list_patch_mappings`).
    static let systemOutputName = "system output"

    /// `kind` is the wire kind of the cue the problem is on, for the problems whose fix is on another tab for it;
    /// `tabs` are those of a Fade's that have something to tick, for one that moves nothing.
    static func problem(_ p: WireProblem, label: Label, kind: String? = nil, tabs: [String] = []) -> String {
        if p.type == "nothing_to_fade", let last = tabs.last {
            let most = tabs.dropLast().joined(separator: ", ")
            let named = most.isEmpty ? last : String(format: loc("problem.nothing_to_fade.or"), most, last)
            return loc("problem.nothing_to_fade") + " " + String(format: loc("problem.nothing_to_fade.where"), named)
        }
        var fields = p.json
        // The resolution of a device problem is a variant of its own: its fields join the problem's.
        var specific: String?
        if let r = p.json["resolution"], case .object(let o) = r {
            specific = r["type"]?.stringValue
            for (k, v) in o where k != "type" { fields[k] = v }
            // A patch on the system output with no output device selected names no device: it
            // says so, as the settings table does.
            if specific == "device_missing", r["device"]?.stringValue == systemOutputName {
                specific = "system_output_missing"
            }
        }
        // The inspector's "no patch" choice is the nil id: say so instead of naming an id.
        if p.type == "network_patch_missing", p.json["patch"]?.stringValue == ModelID.unpatched.raw {
            specific = "none"
        }
        // A SysEx text's and a text or hex message's reason, and a MIDI patch with no device at all, have
        // words of their own.
        if p.type == "midi_sysex_invalid" || p.type == "network_text_invalid" {
            specific = p.json["problem"]?.stringValue
        }
        if p.type == "midi_device_missing", (p.json["device"] ?? .null) == .null { specific = "none" }
        // A Timecode cue's patch is chosen on its Settings tab, not the I/O tab.
        if p.type == "patch_missing", kind == "timecode" { specific = "timecode" }
        // An effect of the target's picture is ticked on another tab than one of its sound.
        if p.type == "effect_missing" { specific = p.json["list"]?.stringValue }
        // A Mic cue has no file: its missing output patch has words of its own.
        if p.type == "no_patch", kind == "mic" { specific = "mic" }
        // A Fade or Reset cue's patch is its target, chosen on the Basics tab.
        if p.type == "patch_missing", kind == "fade" || kind == "reset" { specific = "target" }
        return render("problem", p.type, specific: specific, fields: fields, label: label)
    }

    /// Whether `w` is about the effects on an output of a patch, not about a cue's own: the engine keeps it in
    /// force while it is so, and its text names the output.
    static func isOfOutputEffects(_ w: WireWarning) -> Bool {
        w.type == "notice" && w.json["cue"]?.stringValue == nil && w.json["patch"]?.stringValue != nil
            && ["effects_over_budget", "effects_failed", "effect_fault"].contains(w.json["code"]?.stringValue ?? "")
    }

    static func warning(_ w: WireWarning, label: Label) -> String {
        if w.type == "notice" {
            let code = w.json["code"]?.stringValue ?? ""
            if isOfOutputEffects(w), let text = text(for: "warning.output.\(code)") { return fill(text, w.json, label) }
            // A notice that names a patch has words with it and words without.
            if (w.json["patch"] ?? .null) == .null, let text = text(for: "warning.notice.\(code).noPatch") {
                return text
            }
            // A notice of a cue's trigger with no cue is about a list or cart that starts itself.
            if w.json["cue"] == nil, let text = text(for: "warning.notice.\(code).list") {
                return fill(text, w.json, label)
            }
            if let text = text(for: "warning.notice.\(code)") { return fill(text, w.json, label) }
            // A notice only the binary knows: its own (English) message beats an opaque code. The
            // codes that quote item ids have them named as the rest of the list names them; any
            // other text (file paths, volume names) is shown as it is, an id-shaped name included.
            if var message = w.json["message"]?.stringValue, !message.isEmpty {
                // A repair that names its cue starts with that cue's id; the entry's title names it.
                if idQuotingNotices.contains(code), let cue = w.json["cue"]?.stringValue,
                    message.hasPrefix("\(cue): ")
                {
                    message.removeFirst(cue.count + 2)
                }
                guard idQuotingNotices.contains(code) else { return message }
                // Quotes first, so a cue name put in by the naming keeps its own.
                return sentence(namingIDs(curlyQuotes(message), label), quotes: false)
            }
        }
        return render("warning", w.type, specific: w.json["reason"]?.stringValue, fields: w.json, label: label)
    }

    static func reason(_ r: WireBrokenReason) -> String { loc("broken.\(r.rawValue)") }

    /// Why a cue reads `paused` with a reason: its output device was lost while it played or
    /// waited, so there is nothing to resume.
    static func pausedReason(_ r: WireBrokenReason) -> String { loc("paused.\(r.rawValue)") }

    /// A run-time reason as the cue's state calls for it.
    static func reason(_ r: WireBrokenReason, state: WireCueState?) -> String {
        state == .paused ? pausedReason(r) : reason(r)
    }

    /// A warning's words under its cue's title in the Warnings list: `warning.<type>.detail`, which
    /// leaves the cue out (the title names it), else the whole warning.
    static func warningDetail(_ w: WireWarning, label: Label) -> String {
        if w.type != "notice", let template = text(for: "warning.\(w.type).detail") {
            return fill(template, w.json, label)
        }
        return warning(w, label: label)
    }

    private static func render(
        _ family: String, _ type: String, specific: String?, fields: JSONValue, label: Label
    ) -> String {
        let base = "\(family).\(type)"
        let template = specific.flatMap { text(for: "\(base).\($0)") } ?? text(for: base)
        guard let template else { return fill(loc("\(family).unknown"), .object(["type": .string(type)]), label) }
        return fill(template, fields, label)
    }

    /// The strings file's text for `key` with `fields` filled in (`{name}` placeholders); nil when
    /// it has no entry. For notices that quote no item ids.
    static func text(for key: String, filling fields: JSONValue) -> String? {
        text(for: key).map { fill($0, fields, { _ in loc("warnings.unknownItem") }) }
    }

    /// nil when the strings file has no entry (NSLocalizedString would hand back the key).
    static func text(for key: String) -> String? {
        let missing = "\u{1}"
        let value = NSLocalizedString(key, value: missing, comment: "")
        return value == missing ? nil : value
    }

    private static func fill(_ template: String, _ fields: JSONValue, _ label: Label) -> String {
        guard case .object(let o) = fields else { return template }
        var out = template
        for (key, value) in o where out.contains("{\(key)}") {
            let shown: String
            switch value {
            case .string(let s):
                if idKeys.contains(key) {
                    shown = label(ModelID(s))
                } else if key == "media" {
                    // The operator knows a file by its name; the folder is in the inspector.
                    shown = s.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? s
                } else if key == "state" {
                    shown = stateWords(s)
                } else {
                    shown = s
                }
            case .int(let n): shown = String(n)
            case .uint(let n): shown = String(n)
            case .double(let d): shown = String(d)
            // Channel lists are 0-based in the file and 1-based on screen.
            case .array(let a):
                shown = a.compactMap { value -> String? in
                    // A channel number beyond Int, or not a number, is left out rather than trapping.
                    guard let d = value.doubleValue, let n = Int(exactly: d.rounded(.towardZero)), n < Int.max
                    else { return nil }
                    return String(n + 1)
                }.joined(separator: ", ")
            default: shown = ""
            }
            out = out.replacingOccurrences(of: "{\(key)}", with: shown)
        }
        return out
    }

    /// A cue state sent as the wire writes it (`post_waiting`), in the words the cue list uses.
    static func stateWords(_ wire: String) -> String {
        let parts = wire.split(separator: "_").map(String.init)
        let camel =
            parts.prefix(1).joined() + parts.dropFirst().map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined()
        return text(for: "cue.state.\(camel)")?.lowercased() ?? parts.joined(separator: " ")
    }

    private static let idKeys: Set<String> = ["cue", "target", "patch", "list", "stage"]

    /// Notice codes whose engine text quotes cue, list, patch or stage ids: the show file's repairs.
    static let idQuotingNotices: Set<String> = ["load_repair"]

    /// Notice codes whose engine text names what the app's words cannot (a file, a drive, a
    /// patch, a destination and the system's reason, what an audio fault hit and did, when a cue was due): shown as
    /// a second line under ours.
    static let detailQuotingNotices: Set<String> = [
        "damaged_media", "preload_over_budget", "preload_failed", "media_volume_not_responding", "media_watch_stopped",
        "audio_fault", "patch_no_device", "mixer_patches_exhausted", "network_send_failed", "effects_over_budget",
        "effects_failed", "effect_fault", "template_unavailable", "audition_failed", "always_audition",
        "audition_output_missing", "wall_clock_missed", "network_input_off", "osc_edit_in_show_mode",
        "osc_left_show_mode",
    ]

    /// Notice codes that, with no cue, are about a cue list or cart named only in the engine's text: that
    /// text is their second line, so the row says which one.
    static let listNamingNotices: Set<String> = ["list_trigger_clash"]

    /// Straight double quotes in the engine's English made curly, in pairs, as the app's own text
    /// quotes names.
    static func curlyQuotes(_ text: String) -> String {
        var opening = true
        return String(
            text.map { c -> Character in
                guard c == "\"" else { return c }
                defer { opening.toggle() }
                return opening ? "\u{201C}" : "\u{201D}"
            })
    }

    /// The engine's English as a sentence of the list: quotes made curly (`quotes`), a first word
    /// in lower case capitalised (a file's name or "openLab" is left as it is), and a full stop.
    static func sentence(_ text: String, quotes: Bool = true) -> String {
        var out = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !out.isEmpty else { return out }
        if quotes { out = curlyQuotes(out) }
        let word = out.prefix { !$0.isWhitespace && $0 != ":" && $0 != "," && $0 != ";" }
        if word.allSatisfy({ $0.isLetter && $0.isLowercase }) { out = out.prefix(1).uppercased() + out.dropFirst() }
        if let last = out.last, !".!?".contains(last) { out += "." }
        return out
    }

    /// The engine's own sentence of a notice that names what ours cannot, for the line under ours,
    /// less the system's error number ("(os error 61)"); nil for any other notice.
    static func namedDetail(_ w: WireWarning) -> String? {
        let code = w.json["code"]?.stringValue ?? ""
        let names = detailQuotingNotices.contains(code) || (w.json["cue"] == nil && listNamingNotices.contains(code))
        guard w.type == "notice", names,
            var message = w.json["message"]?.stringValue, !message.isEmpty
        else { return nil }
        while let r = message.range(of: #"\s*\(os error -?\d+\)"#, options: .regularExpression) {
            message.removeSubrange(r)
        }
        return sentence(message)
    }

    private static let idPattern = try? NSRegularExpression(
        pattern: "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")

    /// `text` with every internal id in it replaced by what `label` names it.
    static func namingIDs(_ text: String, _ label: Label) -> String {
        guard let idPattern else { return text }
        var out = text
        let whole = NSRange(out.startIndex..., in: out)
        for match in idPattern.matches(in: out, range: whole).reversed() {
            guard let range = Range(match.range, in: out) else { continue }
            out.replaceSubrange(range, with: label(ModelID(String(out[range]).lowercased())))
        }
        return out
    }
}

/// One line of the Warnings list: a broken cue (with every reason it is broken) or a notice.
struct WarningRow: Hashable {
    let id: String
    /// The cue to select when the row is chosen.
    let cue: ModelID?
    let title: String
    let detail: String
    /// The cue is broken by media that cannot be found: the row offers Find Missing Files.
    let canRelink: Bool
    /// The inspector tab that holds what to fix (`basics`: the file and the target are chosen there).
    var inspectorTab: String?
    /// The row is a broken cue, marked as the cue list marks it (a red cross), not as a notice.
    var broken = false
}

enum WarningRows {
    /// The most of a stage's name a warning row shows before its reason.
    static let stageNameLength = 24

    /// A notice saying why a Video cue's picture broke its cue (it fails or cannot be shown).
    private static func isPictureFailure(_ w: WireWarning) -> Bool {
        guard w.type == "notice", w.json["cue"] != nil else { return false }
        return ["video_decode_failed", "video_unplayable"].contains(w.json["code"]?.stringValue ?? "")
    }

    /// The most of a device's name a warning row's title shows.
    static let deviceNameLength = 48

    /// Problems fixed on the Basics tab: the file and the target are chosen there.
    private static let basicsProblems: Set<String> = [
        "no_target", "target_missing", "target_self", "target_wrong_kind", "no_media", "media_missing",
        "media_unsupported",
    ]

    /// Broken cues in list order first, then workspace warnings, then runtime warnings (oldest
    /// first). Groups that are only flagged for a broken child are not listed: the child is.
    ///
    /// The list says what is wrong, once: the engine reports every refusal and every loss (the
    /// show log keeps each), and here repeats become one entry. A refusal to start a broken cue
    /// is told on that cue's own entry, with how often it happened, and goes once the cue is
    /// playable again. A warning that comes again is one entry with its latest words and a count.
    /// A device's notices are one entry per device and problem, worded here from the notice's
    /// code; the one sent at each loss is not listed, as the entry in force says the same. A notice
    /// that carries a `count` (a cue's underruns since its previous notice) adds it to the entry's.
    @MainActor
    static func make(store: WorkspaceStore) -> [WarningRow] {
        let model = store.model
        // Each broken cue asks for others by id: searched for in the show each time, a show whose drive or
        // device is gone would hold the keys up for the square of its cues at every message about one.
        var byID: [ModelID: Cue] = [:]
        func index(_ cues: [Cue]) {
            for cue in cues {
                byID[cue.id] = cue
                index(cue.children)
            }
        }
        for list in model?.cueLists ?? [] { index(list.cues) }
        // A cue may be aimed at a cue list or cart: found as `WorkspaceModel.targetCue` finds it.
        for list in model?.cueLists ?? [] where byID[list.id] == nil {
            guard var stand = ListAsCue.cue(list) else { continue }
            stand.children = list.cues
            byID[list.id] = stand
        }
        let find = { [byID] (id: ModelID) in byID[id] }
        let label = labeler(model, find: find)
        let notices = [("w", store.warnings), ("r", store.runtimeWarnings)].flatMap { prefix, list in
            list.map { (prefix, $0) }
        }
        var refusals: [ModelID: Int] = [:]
        // A load repair of a cue that has its own entry is told there, one entry per cue.
        var repairs: [ModelID: [String]] = [:]
        for (_, w) in notices where w.type == "notice" && w.json["code"]?.stringValue == "load_repair" {
            guard let id = w.json["cue"]?.stringValue.map({ ModelID($0) }) else { continue }
            repairs[id, default: []].append(ProblemText.warning(w, label: label))
        }
        var folded: Set<ModelID> = []
        // Why a cue's picture broke it, in the engine's words: told on that cue's entry in place
        // of the general reason, never as an entry of its own (one failure, one warning).
        var pictureFailures: [ModelID: String] = [:]
        for (_, w) in notices {
            guard let id = w.json["cue"]?.stringValue else { continue }
            if w.type == "cue_broken" { refusals[ModelID(id), default: 0] += 1 }
            if isPictureFailure(w) { pictureFailures[ModelID(id)] = ProblemText.warning(w, label: label) }
        }
        var rows: [WarningRow] = []
        func walk(_ cues: [Cue]) {
            for cue in cues {
                let problems = store.problems[cue.id] ?? []
                let run = store.cueStates[cue.id]
                let reason = run?.reason
                if !problems.isEmpty || reason != nil {
                    var tabs: [String] = []
                    if let model, cue.kindType == "fade", !problems.isEmpty {
                        tabs = InspectorTabs.ticking(cue, model: model, media: store.mediaDurations, find: find)
                    }
                    var reasons = problems.map {
                        ProblemText.problem($0, label: label, kind: cue.kindType, tabs: tabs)
                    }
                    if reason == .decodeFailed, let why = pictureFailures[cue.id] {
                        reasons.append(why)
                    } else if let reason {
                        reasons.append(ProblemText.reason(reason, state: run?.state))
                    }
                    if let told = repairs[cue.id] {
                        reasons += told
                        folded.insert(cue.id)
                    }
                    if let n = refusals[cue.id] {
                        reasons.append(
                            n == 1 ? loc("warnings.refused.one") : String(format: loc("warnings.refused.many"), n))
                    }
                    rows.append(
                        WarningRow(
                            id: "c:\(cue.id.raw)", cue: cue.id,
                            title: cueTitle(cue, name: cue.listName(lookup: find)),
                            detail: reasons.joined(separator: "\n"),
                            canRelink: problems.contains { $0.type == "media_missing" },
                            inspectorTab: problems.contains { basicsProblems.contains($0.type) } ? "basics" : nil,
                            // A cue paused by a lost device reads paused in the list, so its mark is not the cross.
                            broken: run?.state != .paused))
                }
                walk(cue.children)
            }
        }
        for list in model?.cueLists ?? [] { walk(list.cues) }
        // A list that cannot read its timecode (its source not here, no readable code, code running
        // backwards): each of its cues with a timecode trigger on will not start, one entry each.
        for list in model?.cueLists ?? [] {
            guard let problem = store.timecodeInputs[list.id]?.problem else { continue }
            func timed(_ cues: [Cue]) {
                for cue in cues {
                    if TimecodeTriggerSpec(json: cue.raw["triggers"]?["timecode"]).enabled {
                        rows.append(
                            WarningRow(
                                id: "t:\(cue.id.raw)", cue: cue.id,
                                title: cueTitle(cue, name: cue.listName(lookup: find)),
                                detail: String(
                                    format: loc("warnings.timecode"), list.name, TimecodeInputText.problem(problem)),
                                canRelink: false, inspectorTab: "triggers"))
                    }
                    timed(cue.children)
                }
            }
            timed(list.cues)
        }
        // Entries by key in the order each first came, with the latest warning and how many came.
        var order: [String] = []
        var latest: [String: (warning: WireWarning, count: Int)] = [:]
        var devices: [String: (name: String, codes: [String], fields: [String: JSONValue])] = [:]
        // A patch routing past its device: one entry per device and patch, naming both.
        var beyond: [String: (device: String, patch: String)] = [:]
        for (prefix, w) in notices {
            // Told on the broken cue's own entry, or past: the cue plays again.
            if w.type == "cue_broken" || isPictureFailure(w) { continue }
            // The one in force says the same, and goes once they are heard again.
            if prefix == "r", ProblemText.isOfOutputEffects(w) { continue }
            if w.json["code"]?.stringValue == "load_repair", let id = w.json["cue"]?.stringValue,
                folded.contains(ModelID(id))
            {
                continue
            }
            // The system output with no output device selected: one entry, as a device's, titled
            // as the patch pop-up names that choice, the reason under it in our words.
            if w.type == "notice", w.json["code"]?.stringValue == "patch_no_system_output" {
                let key = "s:system-output"
                if latest[key] == nil {
                    order.append(key)
                    latest[key] = (w, 1)
                }
                continue
            }
            if w.type == "notice", let device = w.json["device"]?.stringValue,
                w.json["code"]?.stringValue == "patch_routing_beyond_device",
                let patch = w.json["patch"]?.stringValue
            {
                let key = "b:\(device):\(patch)"
                if beyond[key] == nil {
                    order.append(key)
                    let name = model?.patches.first { $0.id == ModelID(patch) }?.raw["name"]?.stringValue ?? ""
                    beyond[key] = (device, name.isEmpty ? loc("settings.audio.untitledPatch") : name)
                }
                continue
            }
            if w.type == "notice", let device = w.json["device"]?.stringValue {
                let code = w.json["code"]?.stringValue ?? ""
                if prefix == "r", code == "device_lost" { continue }
                let key = "d:\(deviceFamily(code)):\(device)"
                if devices[key] == nil { order.append(key) }
                devices[key, default: (device, [], [:])].codes.append(code)
                // The latest of each code fills the row's text (the dropouts so far).
                devices[key]?.fields[code] = w.json
                continue
            }
            var fields = w.json
            // A late start is the same warning however late it was: the latest lateness shows.
            fields.set("late_ms", .null)
            // A repeat told with how many times it happened since: the same entry, counted up.
            fields.set("count", .null)
            // Bounded before the conversion: a number out of Int's range would trap.
            let raw = w.json["count"]?.doubleValue ?? 1
            let times = raw.isFinite ? Int(min(max(raw, 1), 1_000_000)) : 1
            let key = prefix + ((try? fields.text()) ?? w.type)
            if let seen = latest[key] {
                latest[key] = (w, seen.count + times)
            } else {
                order.append(key)
                latest[key] = (w, times)
            }
        }
        for key in order {
            if let device = devices[key] {
                rows.append(deviceRow(key: key, name: device.name, codes: device.codes, fields: device.fields))
            } else if let b = beyond[key] {
                rows.append(
                    WarningRow(
                        id: key, cue: nil,
                        title: String(
                            format: loc("warnings.device"),
                            WorkspaceSettingsModel.middleCut(b.device, limit: deviceNameLength)),
                        detail: String(format: loc("warnings.patchRoutingBeyond"), b.patch), canRelink: false))
            } else if key == "s:system-output" {
                rows.append(
                    WarningRow(
                        id: key, cue: nil, title: loc("settings.audio.systemOutputNone"),
                        detail: loc("warnings.systemOutputNone"), canRelink: false))
            } else if let (w, count) = latest[key] {
                rows.append(warningRow(key: key, w, count: count, model: model, label: label))
            }
        }
        for text in store.appNotices {
            rows.append(WarningRow(id: "k:\(text)", cue: nil, title: text, detail: "", canRelink: false))
        }
        // An output route that cannot be seen on this computer (VID-01): no display chosen, its
        // display unplugged, or failing.
        for entry in store.videoOutputs.routes {
            guard let state = entry.state, let why = Self.stageReason(state) else { continue }
            // A route gone from the workspace since the engine's last word has no row. The title is
            // the route's name (a long one shortened); the detail a reason short enough for one line.
            guard let full = model?.routes.first(where: { $0.id == entry.route })?.raw["name"]?.stringValue
            else { continue }
            let name = full.count > Self.stageNameLength ? full.prefix(Self.stageNameLength - 1) + "…" : full
            rows.append(
                WarningRow(
                    id: "v:\(entry.route.raw)", cue: nil, title: String(format: loc("warnings.stage"), String(name)),
                    detail: why, canRelink: false))
        }
        // A stage whose mask the stage host cannot read (missing, damaged, too large): the last
        // mask read stays in use. Find Missing Files can point it at another file when its file
        // is not there; it cannot mend one that is there but unreadable.
        for entry in store.videoOutputs.stages {
            guard let why = entry.maskProblem,
                let stage = model?.stages.first(where: { $0.id == entry.stage }),
                stage.raw["mask"]?.stringValue != nil
            else { continue }
            let full = stage.raw["name"]?.stringValue ?? ""
            let name = full.count > Self.stageNameLength ? full.prefix(Self.stageNameLength - 1) + "…" : full
            rows.append(
                WarningRow(
                    id: "mask:\(entry.stage.raw)", cue: nil, title: String(format: loc("warnings.mask"), String(name)),
                    detail: why.prefix(1).uppercased() + why.dropFirst(), canRelink: entry.maskMissing))
        }
        return rows
    }

    /// The device problems that are one entry: a device lost and a patch whose device is not
    /// connected say the same thing.
    private static func deviceFamily(_ code: String) -> String {
        code == "patch_device_missing" ? "device_lost" : code
    }

    /// One device's entry: its name as the title, what is wrong and what to do under it.
    @MainActor
    private static func deviceRow(
        key: String, name: String, codes: [String], fields: [String: JSONValue]
    ) -> WarningRow {
        // A lost device says more than a patch's device not being there.
        let code = codes.contains("device_lost") ? "device_lost" : codes.first ?? ""
        return WarningRow(
            id: key, cue: nil,
            title: String(
                format: loc("warnings.device"), WorkspaceSettingsModel.middleCut(name, limit: deviceNameLength)),
            detail: ProblemText.text(for: "warnings.device.\(code)", filling: fields[code] ?? .object([:]))
                ?? loc("warnings.device.other"),
            canRelink: false)
    }

    /// A workspace or runtime warning's entry, `count` the times it came.
    private static func warningRow(
        key: String, _ w: WireWarning, count: Int, model: WorkspaceModel?, label: ProblemText.Label
    ) -> WarningRow {
        func counted(_ text: String) -> String {
            count == 1 ? text : String(format: loc("warnings.repeated"), text, count)
        }
        if let id = w.json["cue"]?.stringValue.map({ ModelID($0) }) {
            // A warning about a cue reads as a broken cue's row: the cue as the title, what
            // happened on the line under it, so a long cue name never cuts the reason off. A cue
            // gone from the workspace is never named by its id.
            let cue = model?.cue(id)
            let title =
                cue.map { cueTitle($0, name: model?.listName($0) ?? CueKindStyle.kindLabel($0.kindType)) }
                ?? loc("warnings.cueGone")
            // What only the engine's sentence names (the destination and the reason a message was
            // not sent, what an audio fault did) goes on the line under ours.
            let detail = [counted(ProblemText.warningDetail(w, label: label)), ProblemText.namedDetail(w)]
            return WarningRow(
                id: key, cue: cue == nil ? nil : id, title: title,
                detail: detail.compactMap { $0 }.joined(separator: "\n"), canRelink: false)
        }
        // The notices that are about a file, a drive or a patch keep the engine's sentence under
        // ours: it is the only place the file's, drive's or patch's name is told.
        return WarningRow(
            id: key, cue: nil, title: counted(ProblemText.warning(w, label: label)),
            detail: ProblemText.namedDetail(w) ?? "", canRelink: false)
    }

    /// Why an output route cannot be seen, in a few words for the Warnings list; nil for one that
    /// is fine.
    static func stageReason(_ state: RouteState) -> String? {
        switch state.state {
        case "no_display": return loc("warnings.stage.noDisplay")
        case "display_missing": return loc("warnings.stage.missing")
        case "failed": return loc("warnings.stage.failed")
        default: return nil
        }
    }

    /// Names an id in problem and warning text: a cue's number and name, a patch or list name.
    /// `find`: how a cue, or a cue list as a stand-in, is found by its id, for a caller that names many (nil:
    /// searched for in the show).
    static func labeler(_ model: WorkspaceModel?, find: ((ModelID) -> Cue?)? = nil) -> ProblemText.Label {
        let find = find ?? { model?.targetCue($0) }
        return { id in
            if let cue = find(id), !ListAsCue.isList(cue) {
                return cueLabel(cue, name: cue.listName(lookup: find))
            }
            let patches =
                (model?.patches ?? []) + (model?.networkPatches ?? []) + (model?.midiPatches ?? [])
                + (model?.inputPatches ?? [])
            if let patch = patches.first(where: { $0.id == id }) { return PatchTarget.name(patch) }
            if let list = model?.cueLists.first(where: { $0.id == id }) { return list.name }
            if let stage = model?.stages.first(where: { $0.id == id })?.raw["name"]?.stringValue { return stage }
            if let stage = model?.formerStageNames[id] { return stage }
            // Never the id itself: it means nothing to the operator.
            return loc("warnings.unknownItem")
        }
    }

    /// A cue as a list row titles it: its number and name; a cue with neither is called by its kind.
    static func cueTitle(_ cue: Cue, name: String) -> String {
        let title = [cue.number, name].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: "  ")
        return title.isEmpty ? String(format: loc("warning.cue.untitled"), CueKindStyle.kindLabel(cue.kindType)) : title
    }

    /// A cue named inside a sentence: `Cue 3 “Name”`, `Cue 3`, or `Cue “Name”`; a cue with neither
    /// number nor name is called by its kind.
    static func cueLabel(_ cue: Cue, name: String) -> String {
        let number = cue.number.flatMap { $0.isEmpty ? nil : $0 }
        // The list's name for a cue with no name of its own is its kind: no quotes then.
        let named = name.isEmpty || name == CueKindStyle.kindLabel(cue.kindType) ? nil : name
        switch (number, named) {
        case (let n?, let t?): return String(format: loc("warning.cue.numberedNamed"), n, t)
        case (let n?, nil): return String(format: loc("warning.cue.numbered"), n)
        case (nil, let t?): return String(format: loc("warning.cue.named"), t)
        case (nil, nil): return String(format: loc("warning.cue.untitled"), CueKindStyle.kindLabel(cue.kindType))
        }
    }
}
