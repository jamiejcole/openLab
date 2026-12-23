// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A workspace action that can have an OSC address of the user's own (Workspace Settings,
/// Controls, OSC): core's `OscControlAction`, in the page's order.
enum OscControlAction: String, CaseIterable, Sendable {
    case go
    case auditionGo = "audition_go"
    case previewSelected = "preview_selected"
    case auditionPreview = "audition_preview"
    case loadSelected = "load_selected"
    case panicSelected = "panic_selected"
    case pauseResumeSelected = "pause_resume_selected"
    case playheadPrevious = "playhead_previous"
    case playheadNext = "playhead_next"
    case playheadPreviousSequence = "playhead_previous_sequence"
    case playheadNextSequence = "playhead_next_sequence"
    case panicAll = "panic_all"
    case pauseAll = "pause_all"
    case resumeAll = "resume_all"
    case resetAll = "reset_all"

    /// The actions with a row on the OSC and MIDI pages. The audition ones have none until the engine
    /// can audition (#692); an address or message set for one is kept.
    static let listed = allCases.filter { $0 != .auditionGo && $0 != .auditionPreview }

    var titleKey: String { "settings.oscControls.action.\(rawValue)" }

    /// Acts on every cue of the workspace, not on the selected cue or the main list's playhead.
    var isWorkspaceWide: Bool { [.panicAll, .pauseAll, .resumeAll, .resetAll].contains(self) }
}

extension Command {
    /// `SetWorkspaceSetting { osc_control }`: one action's custom OSC address; nil clears it. The
    /// engine judges the address (its syntax and size, another action's address, the OSC
    /// dictionary) and refuses it with the reason in words.
    static func setOscControl(_ action: OscControlAction, _ address: String?) -> Command {
        let setting = JSONValue.object([
            "type": .string("osc_control"), "action": .string(action.rawValue),
            "address": address.map(JSONValue.string) ?? .null,
        ])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

/// The custom OSC addresses of the workspace actions. Every change is one engine command, so one
/// undo step, saved with the show. The engine alone judges an address, on every path, so the
/// reason shown is the engine's.
extension WorkspaceSettingsModel {
    /// `action`'s address as the engine has it; nil: none.
    func oscControl(_ action: OscControlAction) -> String? {
        store.model?.settings["osc_controls"]?[action.rawValue]?.stringValue
    }

    /// Every action's address, for the page's redraw check.
    var oscControls: [OscControlAction: String] {
        Dictionary(uniqueKeysWithValues: OscControlAction.allCases.compactMap { a in oscControl(a).map { (a, $0) } })
    }

    /// Keeps `text`, trimmed, as `action`'s address; an empty field clears it (blanks alone are an
    /// empty address, which the engine refuses). False, with the engine's reason in `message`,
    /// when refused: the field shows the address the workspace keeps.
    func setOscControl(_ action: OscControlAction, _ text: String) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let address = text.isEmpty ? nil : trimmed
        if address == oscControl(action) {
            message = nil
            return true
        }
        switch await store.send(command: .setOscControl(action, address)) {
        case .success:
            message = nil
            return true
        case .failure(let e):
            message = String(format: loc("settings.oscControls.refused"), trimmed, e.detailText)
            return false
        }
    }
}
