// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The two start-cue rows of the General settings: the cue started when the workspace opens and the
/// one offered before it closes (`settings.open_cue` / `open_cue_on`, `close_cue` / `close_cue_on`;
/// manual p. 100). Each is a tick and a cue stored by id, so a new number keeps the link; the cue is
/// kept while the row is unticked, as QLab keeps the number beside an empty box.
enum StartCue: String, CaseIterable, Sendable {
    case open = "open_cue"
    case close = "close_cue"

    var onKey: String { rawValue + "_on" }
}

/// What a start-cue row means now: whether it runs, and which cue.
enum StartCueState: Equatable {
    /// Not ticked.
    case off
    /// Ticked, naming a cue of the workspace; its number is what the field shows (empty when the cue has none).
    case cue(id: ModelID, number: String)
    /// Ticked, but the id the show names is not a cue of the workspace (deleted since; an Undo may bring it back).
    case missing
}

extension Command {
    /// `SetWorkspaceSetting { open_cue | close_cue }`: the tick and the cue in one undoable step.
    static func setStartCue(_ which: StartCue, on: Bool, cue: ModelID?) -> Command {
        let setting = JSONValue.object([
            "type": .string(which.rawValue), "on": .bool(on), "cue": cue.map { .string($0.raw) } ?? .null,
        ])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

extension WorkspaceModel {
    /// The cue id a start-cue row names, ticked or not; nil: none.
    func startCueID(_ which: StartCue) -> ModelID? {
        settings[which.rawValue]?.stringValue.map { ModelID($0) }
    }

    /// Whether a start-cue row is ticked.
    func startCueOn(_ which: StartCue) -> Bool { settings[which.onKey] == .bool(true) }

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
    /// How the show has `which`; `.off` while the show is not in or the row is unticked.
    func startCue(_ which: StartCue) -> StartCueState {
        guard let model, model.startCueOn(which), let id = model.startCueID(which) else { return .off }
        guard let cue = model.cue(id) else { return .missing }
        return .cue(id: id, number: cue.number ?? "")
    }

    /// The number of the cue a start-cue row names, ticked or not, as its field shows it; empty when it
    /// names none, or a cue that is gone or has no number.
    func startCueNumber(_ which: StartCue) -> String {
        guard let model, let id = model.startCueID(which) else { return "" }
        return model.cue(id)?.number ?? ""
    }

    /// The cue a start-cue row names, if the workspace has it: what a tick turns back on.
    func keptStartCue(_ which: StartCue) -> ModelID? {
        guard let model, let id = model.startCueID(which), model.cue(id) != nil else { return nil }
        return id
    }
}

extension WorkspaceSettingsModel {
    /// Ticks `which` with the cue numbered `text` (the field's text). Refused, with the reason in
    /// `message`: an empty field (a tick needs a number) or a number no cue has.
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
        return await sendStartCue(which, on: true, cue: cue.id)
    }

    /// Ticks `which` again with the cue it kept.
    func tickStartCue(_ which: StartCue, cue: ModelID) async -> Bool {
        await sendStartCue(which, on: true, cue: cue)
    }

    /// Unticks `which`; the cue it names is kept.
    func untickStartCue(_ which: StartCue) async -> Bool {
        guard store.model?.startCueOn(which) == true else { return true }
        return await sendStartCue(which, on: false, cue: store.model?.startCueID(which))
    }

    /// A tick left without a cue: nothing is stored and the operator is told why.
    func refuseEmptyStartCue() { message = loc("settings.general.startCue.empty") }

    private func sendStartCue(_ which: StartCue, on: Bool, cue: ModelID?) async -> Bool {
        switch await store.send(command: .setStartCue(which, on: on, cue: cue)) {
        case .success:
            message = nil
            return true
        case .failure(let e):
            message = e.detailText
            return false
        }
    }
}
