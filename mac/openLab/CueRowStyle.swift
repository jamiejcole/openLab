// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// How one cue state looks in the list. Every state the list marks has its own symbol, so state never rests on
/// colour alone (UI-04); `tint` only adds to it. Idle shows no symbol (it is the common state of a 2,000-cue
/// list) but still has an accessibility label. A cue in its pre-wait or post-wait shows the running mark, as
/// QLab has no mark of its own for a wait; its label still names the wait.
struct CueStateStyle: Equatable {
    var icon: Icon?
    var labelKey: String
    var tint: NSColor?

    var label: String { loc(labelKey) }

    static func style(for state: WireCueState) -> CueStateStyle {
        switch state {
        case .idle: return CueStateStyle(icon: nil, labelKey: "cue.state.idle", tint: nil)
        case .loaded: return CueStateStyle(icon: .stateLoaded, labelKey: "cue.state.loaded", tint: MarkColour.caution)
        case .preWaiting:
            return CueStateStyle(icon: .stateRunning, labelKey: "cue.state.preWaiting", tint: .systemGreen)
        case .running: return CueStateStyle(icon: .stateRunning, labelKey: "cue.state.running", tint: .systemGreen)
        case .paused: return CueStateStyle(icon: .statePaused, labelKey: "cue.state.paused", tint: MarkColour.caution)
        case .postWaiting:
            return CueStateStyle(icon: .stateRunning, labelKey: "cue.state.postWaiting", tint: .systemGreen)
        // A Fade cue moving a cue's levels leaves that cue looking as it did: playing.
        case .fading: return CueStateStyle(icon: .stateRunning, labelKey: "cue.state.running", tint: .systemGreen)
        // A cue on its way out (a panic, a stop with a fade): the turning dots, drawn in the plain text colour.
        case .stopping:
            return CueStateStyle(icon: .stateStopping, labelKey: "cue.state.stopping", tint: MarkColour.stopping)
        case .broken: return CueStateStyle(icon: .stateBroken, labelKey: "cue.state.broken", tint: .systemRed)
        }
    }

    /// A cue that has ended while its effects still sound: echoes growing smaller.
    static let tailing = CueStateStyle(
        icon: .stateTailing, labelKey: "cue.state.tailing", tint: MarkColour.caution)

    /// A playlist's child on its way out while the next one comes up: two lines that cross.
    static let crossfading = CueStateStyle(
        icon: .stateCrossfading, labelKey: "cue.state.crossfading", tint: MarkColour.caution)

    /// Why a cue is broken, for the tooltip: a run-time reason, else its static problems, else a
    /// group's warning about a descendant.
    /// Problems read as the Warnings list words them, fields filled in (`label` names ids).
    static func brokenDetail(
        reason: WireBrokenReason?, problems: [WireProblem], groupWarning: Bool, label: ProblemText.Label,
        kind: String? = nil, tabs: [String] = []
    ) -> String? {
        if let reason { return ProblemText.reason(reason) }
        if !problems.isEmpty {
            return problems.map { ProblemText.problem($0, label: label, kind: kind, tabs: tabs) }
                .joined(separator: "\n")
        }
        return groupWarning ? loc("cue.broken.group") : nil
    }
}

/// What a row draws over its colour: a disarmed cue a slanted stripe, and a disarmed cue that is
/// skipped (QLab 5, manual p. 128) upright wavy lines of its own.
enum RowPattern: Equatable {
    case disarmed, skipped

    static func of(_ cue: Cue) -> RowPattern? {
        guard cue.raw["armed"] == .bool(false) else { return nil }
        return cue.isSkipped ? .skipped : .disarmed
    }
}

/// The playhead's pointer: white on a dark list and near-black on a light one, never the green of
/// a running cue.
enum PlayheadStyle {
    static let colour = NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? .white : NSColor(white: 0.15, alpha: 1)
    }
}

/// The yellow of every caution mark (paused, loaded, a warning): the system yellow on a dark
/// list, a deeper golden yellow on a light one, where the system yellow is too pale to read on white.
enum MarkColour {
    /// White on the dark list; the text colour on a light one.
    static let stopping = NSColor.labelColor

    static let caution = NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? .systemYellow : NSColor(srgbRed: 0.72, green: 0.53, blue: 0, alpha: 1)
    }

    /// A picture drawn on a bright face (the sidebar's yellow Pause All, green Resume All): dark, as white
    /// on those faces cannot be read.
    static let onCaution = NSColor(white: 0.1, alpha: 1)

    /// What plays outside the show: an audition's marks and the footer's words while always audition is on.
    static let audition = NSColor.systemBlue
}

/// Where a cue's audition mark goes (PB-09): one per cue, so it never reads as playing in the house.
enum AuditionMark: Equatable {
    /// In the state mark's place for as long as it lasts: the cue's own run is the audition. Paused or on its
    /// way out, that state's mark stands beside it.
    case run
    /// Beside the state mark: a preview, whose cue may be playing in the show meanwhile.
    case beside
}

extension CueStateStyle {
    /// The mark of a cue whose run is an audition: another shape than the running mark, and a paused one's
    /// bars in the audition's colour; every label says it auditions.
    static func auditioning(_ state: WireCueState) -> CueStateStyle {
        switch state {
        case .preWaiting:
            return CueStateStyle(icon: .audition, labelKey: "cue.audition.preWaiting", tint: MarkColour.audition)
        case .postWaiting:
            return CueStateStyle(icon: .audition, labelKey: "cue.audition.postWaiting", tint: MarkColour.audition)
        case .running, .fading:
            return CueStateStyle(icon: .audition, labelKey: "cue.auditioning", tint: MarkColour.audition)
        case .paused:
            return CueStateStyle(icon: .statePaused, labelKey: "cue.audition.paused", tint: MarkColour.audition)
        case .idle, .loaded, .stopping, .broken: return style(for: state)
        }
    }
}

extension WorkspaceStore {
    /// The audition mark of a cue; nil when it does not audition. The engine gives a cue one state, its
    /// audition's only while it does not play in the show; one it also previews may be the show's.
    func auditionMark(_ id: ModelID) -> AuditionMark? {
        guard auditioning.contains(id) else { return nil }
        return previewing.contains(id) || cueStates[id]?.state.isActive != true ? .beside : .run
    }

    /// The state a cue shows, in the cue list and the sidebar alike: its run state, else broken when it has
    /// static problems. A cue its lost device stopped reads paused, with the loss as its detail.
    func displayState(_ id: ModelID) -> (state: WireCueState, detail: String?) {
        let run = cueStates[id]
        let found = problems[id] ?? []
        let state = run?.state ?? (found.isEmpty ? .idle : .broken)
        if state == .paused, let reason = run?.reason { return (state, ProblemText.pausedReason(reason)) }
        guard state == .broken else { return (state, nil) }
        let detail = CueStateStyle.brokenDetail(
            reason: run?.reason, problems: found, groupWarning: groupWarnings.contains(id),
            label: WarningRows.labeler(model, find: targetByID), kind: cueByID(id)?.kindType, tabs: tickingTabs(id))
        return (state, detail)
    }

    /// The tabs of the Fade `id` that have something to tick, by name; none for another cue.
    func tickingTabs(_ id: ModelID) -> [String] {
        guard let model, let cue = cueByID(id), cue.kindType == "fade" else { return [] }
        return InspectorTabs.ticking(cue, model: model, media: mediaDurations, find: targetByID)
    }

    /// The cue has ended and its effects still sound. One started again meanwhile runs, and one that has
    /// become broken says so.
    func isRingingOut(_ id: ModelID) -> Bool {
        guard tailing.contains(id) else { return false }
        let state = displayState(id).state
        return state == .idle || state == .loaded
    }

    /// The cue plays on its way out of its playlist's crossfade. Paused or stopped there, it says that instead.
    func isCrossfadingOut(_ id: ModelID) -> Bool {
        guard crossfadingOut.contains(id) else { return false }
        return [.running, .fading, .postWaiting].contains(displayState(id).state)
    }

    /// The mark of the state a cue shows, wherever cues are listed, with what its tooltip adds. Grey while the
    /// link to the show computer is down: the state is the last one heard of, not the cue's now.
    func stateMark(_ id: ModelID) -> (style: CueStateStyle, state: WireCueState, detail: String?) {
        let (state, detail) = displayState(id)
        let own = auditioning.contains(id) && !previewing.contains(id)
        var style: CueStateStyle =
            isRingingOut(id)
            ? .tailing : own ? .auditioning(state) : isCrossfadingOut(id) ? .crossfading : .style(for: state)
        if isLinkDown, state != .broken { style.tint = .secondaryLabelColor }
        return (style, state, detail)
    }
}

/// Symbols and labels for the cue kinds, colours and continue modes (cell content).
enum CueKindStyle {
    static let kinds: [String: (icon: Icon, labelKey: String)] = [
        "audio": (.kindAudio, "cue.type.audio"), "mic": (.kindMic, "cue.type.mic"),
        "group": (.kindGroup, "cue.type.group"),
        "memo": (.kindMemo, "cue.type.memo"), "wait": (.kindWait, "cue.type.wait"),
        "fade": (.kindFade, "cue.type.fade"), "start": (.kindStart, "cue.type.start"),
        "stop": (.kindStop, "cue.type.stop"), "pause": (.kindPause, "cue.type.pause"),
        "load": (.kindLoad, "cue.type.load"), "reset": (.kindReset, "cue.type.reset"),
        "devamp": (.kindDevamp, "cue.type.devamp"), "go_to": (.kindGoTo, "cue.type.goto"),
        "target": (.kindTarget, "cue.type.target"), "arm": (.kindArm, "cue.type.arm"),
        "disarm": (.kindDisarm, "cue.type.disarm"),
        "network": (.kindNetwork, "cue.type.network"), "video": (.kindVideo, "cue.type.video"),
        "text": (.kindText, "cue.type.text"),
        "timecode": (.kindTimecode, "cue.type.timecode"),
        "midi": (.kindMidi, "cue.type.midi"),
    ]

    static func kindLabel(_ type: String) -> String { kinds[type].map { loc($0.labelKey) } ?? type }

    /// A Group cue's icon and label for each mode (the type column follows the mode, as QLab's does).
    static let groupModes: [String: (icon: Icon, labelKey: String)] = [
        "timeline": (.kindGroup, "cue.type.group.timeline"),
        "playlist": (.kindGroupPlaylist, "cue.type.group.playlist"),
        "start_first_and_enter": (.kindGroupEnter, "cue.type.group.enter"),
        "start_first_and_go_to_next": (.kindGroupNext, "cue.type.group.next"),
        "start_random": (.kindGroupRandom, "cue.type.group.random"),
    ]

    /// The icon and label the type column shows for a cue of `kind` (its `kind` object in the model).
    static func typeStyle(kind: JSONValue?) -> (icon: Icon, label: String)? {
        let type = kind?["type"]?.stringValue ?? ""
        if type == "group", let mode = groupModes[kind?["mode"]?["type"]?.stringValue ?? ""] {
            return (mode.icon, loc(mode.labelKey))
        }
        return kinds[type].map { ($0.icon, loc($0.labelKey)) }
    }

    /// The cue colours in the order the colour menus list them (QLab 5, manual p. 127: eight basic
    /// and twelve extended), under the show file's names.
    static let basicColours = ["red", "orange", "yellow", "green", "cyan", "blue", "purple", "magenta"]
    static let extendedColours = [
        "dark_red", "apricot", "olive", "dark_green", "light_blue", "navy", "indigo", "lilac", "plum", "raspberry",
        "pink", "grey",
    ]

    /// A cue colour only tints its row, as in QLab; it is not a state, so it has no shape. A colour
    /// this app does not know is drawn as none.
    static let colours: [String: (labelKey: String, tint: NSColor)] = {
        func rgb(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> NSColor {
            NSColor(srgbRed: r, green: g, blue: b, alpha: 1)
        }
        let tints: [String: NSColor] = [
            "red": .systemRed, "orange": .systemOrange, "yellow": .systemYellow, "green": .systemGreen,
            "cyan": rgb(0.20, 0.78, 0.86), "blue": .systemBlue, "purple": .systemPurple,
            "magenta": rgb(0.88, 0.20, 0.82),
            "dark_red": rgb(0.62, 0.10, 0.12), "apricot": rgb(0.98, 0.69, 0.47), "olive": rgb(0.55, 0.56, 0.12),
            "dark_green": rgb(0.10, 0.45, 0.18), "light_blue": rgb(0.55, 0.78, 1.0), "navy": rgb(0.20, 0.27, 0.66),
            "indigo": rgb(0.36, 0.20, 0.72), "lilac": rgb(0.78, 0.64, 0.92), "plum": rgb(0.56, 0.26, 0.50),
            "raspberry": rgb(0.86, 0.12, 0.40), "pink": rgb(1.0, 0.60, 0.76), "grey": rgb(0.56, 0.56, 0.58),
        ]
        var out: [String: (labelKey: String, tint: NSColor)] = [:]
        for key in basicColours + extendedColours { out[key] = ("cue.colour.\(key)", tints[key] ?? .gray) }
        return out
    }()

    /// The colour a cue's row shows: its second colour once it has been started since its last
    /// reset (QLab 5, manual p. 127), else its colour.
    static func shownColour(of cue: Cue, played: Bool) -> String {
        let second = cue.raw["second_color"]?.stringValue ?? "none"
        if played, colours[second] != nil { return second }
        return cue.raw["color"]?.stringValue ?? "none"
    }

    /// A round swatch of `key`'s tint for the colour menus; an empty ring for none (or a colour this
    /// app does not know). Drawn when shown, so its ring follows the menu's appearance.
    static func swatch(_ key: String, size: CGFloat = 12) -> NSImage {
        let tint = colours[key]?.tint
        let image = NSImage(size: NSSize(width: size, height: size), flipped: false) { rect in
            let circle = NSBezierPath(ovalIn: rect.insetBy(dx: 0.75, dy: 0.75))
            circle.lineWidth = 1
            if let tint {
                tint.setFill()
                circle.fill()
            }
            NSColor.secondaryLabelColor.setStroke()
            circle.stroke()
            return true
        }
        image.accessibilityDescription = loc(colours[key]?.labelKey ?? "cue.colour.none")
        return image
    }

    static let continueModes: [String: (icon: Icon, labelKey: String)] = [
        "auto_continue": (.continueAuto, "cue.continue.autoContinue"),
        "auto_follow": (.continueFollow, "cue.continue.autoFollow"),
    ]
}
