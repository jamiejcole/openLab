// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

// What an operator's request does to a playhead (NET-06; Rust: openlab-core `head_use.rs`, the same list).
// Beside other people a GO comes with what its operator saw, or after a request of theirs that is not
// answered yet. No arm for "any other": a new action has to say what it does.

/// What a request does to a playhead.
enum HeadUse: Equatable {
    case nothing
    /// A GO for a cue it names or that was seen: where the playhead is after it only the engine knows.
    case go(ModelID)
    /// Goes or moves from wherever the playhead is by then, which nobody may have seen.
    case blind(ModelID)
    /// Puts it on this cue.
    case put(ModelID, ModelID?)
    /// Puts every list's on its first cue.
    case first
    /// Starts these cues: a GoTo among them or behind them moves one, no matter whose.
    case starts([ModelID])
}

/// Where a request leaves the playhead of one list, as far as its sender can tell.
enum HeadLeaves: Equatable {
    case known(ModelID?)
    case unknown
}

extension TransportAction {
    var headUse: HeadUse {
        switch self {
        case .goFrom(let list, _, _), .goSeen(let list, _, _): return .go(list)
        case .go(let list, _), .startList(let list), .listTriggerReleased(let list),
            .setPlayheadByNumber(let list, _), .playheadNext(let list), .playheadPrevious(let list),
            .playheadNextSequence(let list), .playheadPreviousSequence(let list):
            return .blind(list)
        case .setPlayhead(let list, let cue): return .put(list, cue)
        case .resetAll: return .first
        case .start(let cue, _), .preview(let cue, _), .triggerReleased(let cue): return .starts([cue])
        case .batch(let actions):
            let starts = actions.flatMap { action -> [ModelID] in
                switch action.headUse {
                case .starts(let cues): return cues
                case .nothing, .go, .blind, .put, .first: return []
                }
            }
            return starts.isEmpty ? .nothing : .starts(starts)
        // What a cue does once its wait goes on or is over it does by itself.
        case .panic, .stopAll, .hardStopAll, .panicCue, .pauseAll, .resumeAll, .stop, .hardStop, .pause, .resume,
            .load, .seek, .reset, .revertFade, .stopPreview:
            return .nothing
        }
    }
}

extension HotkeyModifiers {
    /// Those of a show-file hotkey.
    init(of hotkey: JSONValue) {
        let m = hotkey["modifiers"]
        self.init(
            shift: m?["shift"] == .bool(true), control: m?["control"] == .bool(true),
            alt: m?["alt"] == .bool(true), command: m?["command"] == .bool(true))
    }
}

extension WorkspaceModel {
    /// The lists whose playhead `action` may move, and where to.
    func headsMoved(by action: TransportAction) -> [(list: ModelID, leaves: HeadLeaves)] {
        switch action.headUse {
        case .nothing: return []
        case .go(let list), .blind(let list): return [(list, .unknown)]
        case .put(let list, let cue): return [(list, .known(cue))]
        case .first: return cueLists.filter { !$0.isCart }.map { ($0.id, .known($0.cues.first?.id)) }
        case .starts(let cues): return cues.contains(where: mayGoTo) ? anyHead : []
        }
    }

    /// The same for a key that starts cues and lists. `up`: it was let go.
    func headsMoved(
        byKey key: String, _ modifiers: HotkeyModifiers, up: Bool
    ) -> [(list: ModelID, leaves: HeadLeaves)] {
        func fires(_ triggers: JSONValue?, onRelease: JSONValue?) -> Bool {
            guard let triggers, triggers["hotkey_enabled"] != .bool(false), !up || onRelease == .bool(true),
                let hotkey = triggers["hotkey"], hotkey["key"]?.stringValue == key
            else { return false }
            return HotkeyModifiers(of: hotkey) == modifiers
        }
        func goesTo(_ cues: [Cue]) -> Bool {
            cues.contains { cue in
                fires(cue.raw["triggers"], onRelease: cue.raw["second_trigger_on_release"]) && mayGoTo(cue.id)
                    || goesTo(cue.children)
            }
        }
        if cueLists.contains(where: { goesTo($0.cues) }) { return anyHead }
        return cueLists.filter { list in
            !list.isCart
                && fires(list.settings?["triggers"], onRelease: list.settings?["second_trigger_on_release"])
        }.map { ($0.id, .unknown) }
    }

    private var anyHead: [(list: ModelID, leaves: HeadLeaves)] {
        cueLists.filter { !$0.isCart }.map { ($0.id, .unknown) }
    }

    /// Whether starting `cue` may run a GoTo cue: itself, one in it, or one it takes along or starts. Which
    /// list that moves a Target cue may have changed, so nobody asks here.
    private func mayGoTo(_ cue: ModelID) -> Bool {
        var next = [cue]
        var seen: Set<ModelID> = []
        while let id = next.popLast() {
            guard seen.insert(id).inserted, let (cue, after) = cueAndNext(id) else { continue }
            switch cue.kindType {
            case "go_to": return true
            case "start":
                if let target = cue.raw["kind"]?["target"]?.stringValue { next.append(ModelID(target)) }
            default: next += cue.children.map(\.id)
            }
            if ["auto_continue", "auto_follow"].contains(cue.raw["continue_mode"]?.stringValue ?? ""), let after {
                next.append(after)
            }
        }
        return false
    }

    /// The cue, and the one after it in its list or group.
    private func cueAndNext(_ id: ModelID) -> (Cue, ModelID?)? {
        func find(_ cues: [Cue]) -> (Cue, ModelID?)? {
            for (i, cue) in cues.enumerated() {
                if cue.id == id { return (cue, i + 1 < cues.count ? cues[i + 1].id : nil) }
                if let hit = find(cue.children) { return hit }
            }
            return nil
        }
        for list in cueLists { if let hit = find(list.cues) { return hit } }
        return nil
    }
}
