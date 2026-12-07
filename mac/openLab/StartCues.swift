// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The two start-cue rows of the General settings: the cue started when the workspace opens and the
/// one offered before it closes (`settings.open_cue`, `settings.close_cue`; manual p. 100). Each is
/// stored by cue id, so a new number keeps the link.
enum StartCue: String, CaseIterable, Sendable {
    case open = "open_cue"
    case close = "close_cue"
}

/// What the row of a start cue says about it now.
enum StartCueState: Equatable {
    /// Not ticked.
    case off
    /// A cue of the workspace; its number is what the field shows (empty when the cue has none).
    case cue(id: ModelID, number: String)
    /// The id the show names is not a cue of the workspace (deleted since; an Undo may bring it back).
    case missing
}

extension Command {
    /// `SetWorkspaceSetting { open_cue | close_cue }`: undoable like every setting; nil clears it.
    static func setStartCue(_ which: StartCue, _ cue: ModelID?) -> Command {
        let setting = JSONValue.object([
            "type": .string(which.rawValue), "value": cue.map { .string($0.raw) } ?? .null,
        ])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

extension WorkspaceModel {
    /// The cue id a start-cue row holds; nil: not ticked.
    func startCueID(_ which: StartCue) -> ModelID? {
        settings[which.rawValue]?.stringValue.map { ModelID($0) }
    }

    /// The first cue (list order, a group's children after it) whose number is `number`.
    func cue(numbered number: String) -> Cue? {
        func find(_ cues: [Cue]) -> Cue? {
            for cue in cues {
                if cue.number == number { return cue }
                if let hit = find(cue.children) { return hit }
            }
            return nil
        }
        for list in cueLists { if let hit = find(list.cues) { return hit } }
        return nil
    }
}

extension WorkspaceStore {
    /// How the show has `which`; `.off` while the show is not in.
    func startCue(_ which: StartCue) -> StartCueState {
        guard let model, let id = model.startCueID(which) else { return .off }
        guard let cue = model.cue(id) else { return .missing }
        return .cue(id: id, number: cue.number ?? "")
    }
}

extension WorkspaceSettingsModel {
    /// Sets `which` to the cue numbered `text` (the field's text). Refused, with the reason in `message`:
    /// an empty field (a tick needs a number) or a number no cue has.
    func setStartCue(_ which: StartCue, number text: String) async -> Bool {
        let number = text.trimmingCharacters(in: .whitespaces)
        guard !number.isEmpty else {
            message = loc("settings.general.startCue.empty")
            return false
        }
        guard let cue = store.model?.cue(numbered: number) else {
            message = String(format: loc("settings.general.startCue.noCue"), number)
            return false
        }
        if store.startCue(which) == .cue(id: cue.id, number: number) {
            message = nil
            return true
        }
        return await sendStartCue(which, cue.id)
    }

    /// Unticks `which`.
    func clearStartCue(_ which: StartCue) async -> Bool {
        store.startCue(which) == .off ? true : await sendStartCue(which, nil)
    }

    private func sendStartCue(_ which: StartCue, _ cue: ModelID?) async -> Bool {
        switch await store.send(command: .setStartCue(which, cue)) {
        case .success:
            message = nil
            return true
        case .failure(let e):
            message = e.detailText
            return false
        }
    }
}
