// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// A cue's row or tile in words for a screen reader, the same as the Windows app's: its number and name, its
/// state and marks, then why it is broken, its type, target and the times that are not zero. No running
/// time: it would never be the same. Worked out only when the reader asks (`CueRowView`, `CartTileView`).
enum SpokenCue {
    /// "12 · Thunder", or the name alone; a cue with none is called by its type.
    static func title(_ cue: Cue, name: String) -> String {
        [cue.number ?? "", name.isEmpty ? CueKindStyle.kindLabel(cue.kindType) : name]
            .filter { !$0.isEmpty }.joined(separator: " \u{00B7} ")
    }

    /// A state in words; nil for a cue that does nothing.
    static func state(_ state: WireCueState) -> String? {
        switch state {
        case .idle: return nil
        case .loaded: return loc("spoken.state.loaded")
        case .preWaiting: return loc("spoken.state.preWaiting")
        case .running, .fading: return loc("spoken.state.running")
        case .postWaiting: return loc("spoken.state.postWaiting")
        case .paused: return loc("spoken.state.paused")
        case .stopping: return loc("spoken.state.stopping")
        case .broken: return loc("spoken.state.broken")
        }
    }

    /// A reason's sentences run on in one line of words.
    static func oneLine(_ text: String) -> String {
        text.split(separator: "\n").map { $0.hasSuffix(".") ? String($0.dropLast()) : String($0) }
            .joined(separator: ", ")
    }

    /// A time in words, to the hundredth as the list draws it: "1 minute 2.5 seconds".
    static func time(_ seconds: Double) -> String {
        let hundredths = Int((min(max(seconds, 0), 1e9) * 100).rounded())
        let (whole, part) = (hundredths / 100, hundredths % 100)
        func unit(_ n: Int, _ key: String) -> String? {
            n == 0 ? nil : n == 1 ? loc("spoken.time.\(key).one") : String(format: loc("spoken.time.\(key)"), String(n))
        }
        var left = unit(whole % 60, "second")
        if part > 0 {
            let fraction = part % 10 == 0 ? String(part / 10) : String(format: "%02d", part)
            left = String(format: loc("spoken.time.second"), "\(whole % 60).\(fraction)")
        }
        let parts = [unit(whole / 3600, "hour"), unit(whole / 60 % 60, "minute"), left].compactMap { $0 }
        return parts.isEmpty ? String(format: loc("spoken.time.second"), "0") : parts.joined(separator: " ")
    }

    static func said(_ first: [String], details: [String]) -> String {
        let row = first.joined(separator: ", ")
        return details.isEmpty ? row : "\(row); \(details.joined(separator: ", "))"
    }
}

extension CueListViewController {
    /// What a screen reader says of `node`'s row, or with `asTile` of its tile. Whether a group is open and
    /// whether the row is selected AppKit says itself.
    func spokenRow(_ node: CueNode, asTile: Bool = false) -> String {
        let cue = node.cue
        let (state, detail) = displayState(node.id)
        var first = [SpokenCue.title(cue, name: shownName(cue))]
        if let words = SpokenCue.state(state) { first.append(words) }
        if !asTile, isPlayheadRow(node.id) { first.append(loc("spoken.standingBy")) }
        if isHeldBack(cue) { first.append(loc("spoken.heldBack")) }
        if store.isRingingOut(node.id) { first.append(loc("spoken.ringing")) }
        if store.isCrossfadingOut(node.id) { first.append(loc("spoken.crossfading")) }
        if store.auditioning.contains(node.id) { first.append(loc("spoken.auditioning")) }
        switch RowPattern.of(cue) {
        case .disarmed: first.append(loc("spoken.disarmed"))
        case .skipped: first.append(loc("spoken.skipped"))
        case nil: break
        }
        switch flagMarker(node, expanded: asTile || outlineView.isItemExpanded(node)) {
        case .solid: first.append(loc("spoken.flagged"))
        case .hollow: first.append(loc("spoken.flaggedInside"))
        case nil: break
        }

        var details: [String] = []
        // A group with a broken cue inside says so though it is not broken itself.
        let inside = store.groupWarnings.contains(node.id) ? loc("cue.broken.group") : nil
        if let why = detail ?? inside { details.append(SpokenCue.oneLine(why)) }
        details.append(CueKindStyle.kindLabel(cue.kindType))
        if let target = spokenTarget(cue) { details.append(target) }
        func time(_ key: String, _ seconds: Double) {
            if seconds > 0 { details.append(String(format: loc(key), SpokenCue.time(seconds))) }
        }
        time("spoken.preWait", cue.raw["pre_wait"]?.doubleValue ?? 0)
        time("spoken.duration", restingDuration(node) ?? 0)
        if !asTile {
            let mode = cue.raw["continue_mode"]?.stringValue ?? ""
            // An auto-follow and a Wait cue's post-wait column reads the duration, said already.
            if let join = store.shownTimes[node.id]?.postWait {
                time("spoken.postWait", join)
            } else if mode != "auto_follow", cue.kindType != "wait" {
                time("spoken.postWait", cue.postWait)
            }
            if let mode = CueKindStyle.continueModes[mode] { details.append(loc(mode.labelKey)) }
            var (depth, around) = (0, node.parent)
            while let group = around { (depth, around) = (depth + 1, group.parent) }
            if depth > 0 { details.append(String(format: loc("spoken.level"), String(depth + 1))) }
        }
        return SpokenCue.said(first, details: details)
    }

    private func spokenTarget(_ cue: Cue) -> String? {
        if cue.takesFile {
            guard let file = cue.raw["kind"]?["media"]?.stringValue else { return loc("spoken.noFile") }
            return String(format: loc("spoken.file"), (file as NSString).lastPathComponent)
        }
        let name: String?
        if PatchTarget.isPatch(cue) {
            name = store.model.flatMap { PatchTarget.patch(of: cue, model: $0) }.map(PatchTarget.name)
        } else if InspectorEdit.targetKinds.contains(cue.kindType) {
            let id = cue.raw["kind"]?["target"]?.stringValue.map { ModelID($0) }
            name = id.flatMap { store.targetByID($0) }.map {
                ListAsCue.isList($0) ? $0.name : SpokenCue.title($0, name: shownName($0))
            }
        } else {
            return nil
        }
        return name.map { String(format: loc("spoken.target"), $0) } ?? loc("spoken.noTarget")
    }
}

extension NSView {
    /// A sheet is on the view's window or a modal window is up elsewhere. AppKit keeps the mouse from the view
    /// then, but not a screen reader's press: whatever takes one asks this first.
    var isUnderQuestion: Bool {
        if window?.attachedSheet != nil { return true }
        guard let modal = NSApp.modalWindow else { return false }
        return modal !== window
    }
}

/// The few notices VoiceOver is told, each once: a cue that breaks, Show Mode on and off, and the engine
/// lost and back. Nothing is worked out while it does not run, and nothing takes the focus.
@MainActor
final class SpokenNotices {
    /// Whether VoiceOver runs (tests say so themselves).
    static var isListening: @MainActor () -> Bool = { NSWorkspace.shared.isVoiceOverEnabled }
    /// Has a text said (tests keep it).
    static var announce: @MainActor (String, NSAccessibilityPriorityLevel) -> Void = { text, priority in
        var element: Any = NSApp as Any
        if let window = NSApp.mainWindow { element = window }
        NSAccessibility.post(
            element: element, notification: .announcementRequested,
            userInfo: [.announcement: text, .priority: priority.rawValue])
    }

    static func tell(_ text: String, urgent: Bool = false) {
        guard isListening() else { return }
        announce(text, urgent ? .high : .medium)
    }

    /// How long cues that break are gathered after one was told of.
    static let gather: TimeInterval = 2
    /// Ends the gathering after a delay (a test ends it by hand).
    var schedule: (TimeInterval, DispatchWorkItem) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }

    private let store: WorkspaceStore
    private var subs: [AnyCancellable] = []
    /// The cues known to be broken; nil while VoiceOver does not run.
    private var broken: Set<ModelID>?
    /// Those that broke since the last notice of any, while `gathering` stands.
    private var breaking: Set<ModelID> = []
    private var gathering: DispatchWorkItem?

    init(store: WorkspaceStore) {
        self.store = store
        subs.append(
            store.$showMode.removeDuplicates().dropFirst().sink { on in
                MainActor.assumeIsolated { Self.tell(loc(on ? "spoken.showModeOn" : "spoken.showModeOff")) }
            })
        subs.append(
            store.changes.sink { [weak self] change in
                MainActor.assumeIsolated { self?.look(change) }
            })
    }

    private func look(_ change: StoreChange) {
        let touched: Set<ModelID>
        switch change {
        case .runtime(let cues, _): touched = cues
        case .reset: touched = []
        default: return
        }
        guard Self.isListening() else {
            broken = nil
            breaking = []
            return
        }
        let now = Set(store.problems.keys)
        // VoiceOver started since: only what has just changed is news.
        let new = now.subtracting(broken ?? now.subtracting(touched))
        broken = now
        breaking.formUnion(new)
        tellBroken()
    }

    private func tellBroken() {
        // One mended meanwhile is no news.
        breaking = breaking.filter { store.problems[$0] != nil }
        guard gathering == nil, let one = breaking.first else { return }
        if breaking.count == 1, let cue = store.cueByID(one) {
            let title = SpokenCue.title(cue, name: cue.shownName(lookup: store.targetByID))
            let why = store.displayState(one).detail.map(SpokenCue.oneLine) ?? ""
            Self.tell(String(format: loc("spoken.broken"), title, why))
        } else {
            Self.tell(String(format: loc("spoken.manyBroken"), String(breaking.count)))
        }
        breaking = []
        let end = DispatchWorkItem { [weak self] in
            self?.gathering = nil
            self?.tellBroken()
        }
        gathering = end
        schedule(Self.gather, end)
    }
}
