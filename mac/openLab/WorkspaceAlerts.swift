// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

enum SaveChoice: Equatable { case save, dontSave, cancel }

/// The answer to the question a workspace with a close cue asks before it closes.
enum CloseCueChoice: Equatable { case run, closeWithout, cancel }

/// What the close-cue question says about the workspace besides the cue: closing it while cues play,
/// or in Show Mode, would otherwise each ask a question of its own (one question, not a pair).
struct CloseCueContext: Equatable {
    var playing = false
    var showMode = false
}

/// Typed notes that were not saved: what to tell the operator, and the text itself so it can be
/// copied out instead of lost. Nothing is held afterwards.
struct NotesNotice: Equatable {
    let message: String
    let text: String

    /// The Copy Text button.
    func copyText(to pasteboard: NSPasteboard) {
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
    }
}

/// Every prompt the window/quit flows can raise. A protocol so tests script the answers instead
/// of running a modal loop.
@MainActor
protocol WorkspaceAlerts {
    /// Close a workspace while cues play. True: close it.
    func confirmCloseWhilePlaying(workspace: String) -> Bool
    /// Quit while cues play anywhere. True: go on to the save prompts and quit.
    func confirmQuitWhilePlaying() -> Bool
    /// Close or quit a workspace that is in Show Mode and not playing (SM-05). True: go on.
    func confirmCloseInShowMode(workspace: String) -> Bool
    func confirmQuitInShowMode() -> Bool
    /// The engine is not answering at quit. True: quit anyway.
    func confirmQuitDisconnected() -> Bool
    func unsavedChanges(workspace: String) -> SaveChoice
    /// A workspace with a close cue is closing (Close, Close All or Quit): run `cue` first, close
    /// without running it, or cancel the close.
    func closeCueQuestion(workspace: String, cue: String, context: CloseCueContext) -> CloseCueChoice
    /// A workspace with an open cue was opened and the app is set to ask first. True: run `cue`.
    func confirmRunOpenCue(workspace: String, cue: String) -> Bool
    func showError(_ message: String)
    func showInfo(_ message: String)
    /// `open` found an autosave newer than the show file (NFR-05). nil: Cancel, nothing opens.
    func recoveryOffer(workspace: String, modifiedMs: Int64) -> RecoveryChoice?
    /// After an unclean engine exit: open this autosave as an untitled workspace? `setAside`: the
    /// engine set it aside as not newer than its show file (it may still be); only then can the
    /// operator choose `delete`.
    func offerAutosave(name: String, modifiedMs: Int64?, setAside: Bool) -> AutosaveChoice
    /// Delete is final: True when the operator confirms it.
    func confirmDeleteAutosave(name: String) -> Bool
}

enum AutosaveChoice: Equatable { case restore, skip, delete }

/// The words of a confirmation: its title, what it means, and its buttons in order. The first
/// button is the default (Return); the confirmations that stop or close something put Cancel
/// first, so a stray key during a show does nothing.
struct AlertSpec: Equatable {
    let title: String
    let message: String
    let buttons: [String]

    static func closePlaying(workspace: String) -> AlertSpec {
        AlertSpec(
            title: String(format: loc("alert.closePlaying.title"), workspace),
            message: loc("alert.closePlaying.message"),
            buttons: [loc("alert.cancel"), loc("alert.closePlaying.confirm")])
    }

    static var quitPlaying: AlertSpec {
        AlertSpec(
            title: loc("alert.quitPlaying.title"), message: loc("alert.quitPlaying.message"),
            buttons: [loc("alert.cancel"), loc("alert.quitPlaying.confirm")])
    }

    static func closeShowMode(workspace: String) -> AlertSpec {
        AlertSpec(
            title: String(format: loc("alert.closeShowMode.title"), workspace),
            message: loc("alert.closeShowMode.message"),
            buttons: [loc("alert.cancel"), loc("alert.closeShowMode.confirm")])
    }

    static var quitShowMode: AlertSpec {
        AlertSpec(
            title: loc("alert.quitShowMode.title"), message: loc("alert.quitShowMode.message"),
            buttons: [loc("alert.cancel"), loc("alert.quit")])
    }

    static var quitDisconnected: AlertSpec {
        AlertSpec(
            title: loc("alert.quitDisconnected.title"), message: loc("alert.quitDisconnected.message"),
            buttons: [loc("alert.cancel"), loc("alert.quitAnyway")])
    }

    static func unsaved(workspace: String) -> AlertSpec {
        AlertSpec(
            title: String(format: loc("alert.unsaved.title"), workspace), message: loc("alert.unsaved.message"),
            buttons: [loc("alert.save"), loc("alert.cancel"), loc("alert.dontSave")])
    }

    /// The close-cue question. The buttons follow the save question's: the action first, the way
    /// out without it, Cancel.
    static func closeCue(workspace: String, cue: String, context: CloseCueContext) -> AlertSpec {
        var message = loc("alert.closeCue.message")
        if context.playing { message += " " + loc("alert.closeCue.playing") }
        if context.showMode { message += " " + loc("alert.closeCue.showMode") }
        return AlertSpec(
            title: String(format: loc("alert.closeCue.title"), cue, workspace), message: message,
            buttons: [loc("alert.closeCue.run"), loc("alert.closeCue.skip"), loc("alert.cancel")])
    }

    /// The open-cue question: not running is the default button, as the preference is there to
    /// protect against a cue nobody expected.
    static func openCue(workspace: String, cue: String) -> AlertSpec {
        AlertSpec(
            title: String(format: loc("alert.openCue.title"), cue, workspace), message: loc("alert.openCue.message"),
            buttons: [loc("alert.openCue.skip"), loc("alert.openCue.run")])
    }

    static func deleteAutosave(name: String) -> AlertSpec {
        AlertSpec(
            title: String(format: loc("alert.autosaveDelete.title"), name),
            message: loc("alert.autosaveDelete.message"),
            buttons: [loc("alert.cancel"), loc("alert.autosaveDelete.delete")])
    }

    /// An error or notice: its headline, and below it what to do when the text has a second paragraph.
    static func notice(_ message: String) -> AlertSpec {
        AlertSpec(
            title: FailureText.headline(of: message), message: FailureText.informative(of: message) ?? "",
            buttons: [loc("alert.dismiss")])
    }
}

/// The real thing. Cancel is the default (Return) button on the destructive prompts: a stray
/// keypress during a show must not close a playing workspace.
@MainActor
struct AppKitAlerts: WorkspaceAlerts {
    func confirmCloseWhilePlaying(workspace: String) -> Bool {
        run(.closePlaying(workspace: workspace)) == 1
    }

    func confirmQuitWhilePlaying() -> Bool { run(.quitPlaying) == 1 }

    func confirmCloseInShowMode(workspace: String) -> Bool {
        run(.closeShowMode(workspace: workspace)) == 1
    }

    func confirmQuitInShowMode() -> Bool { run(.quitShowMode) == 1 }

    func confirmQuitDisconnected() -> Bool { run(.quitDisconnected) == 1 }

    func unsavedChanges(workspace: String) -> SaveChoice {
        switch run(.unsaved(workspace: workspace)) {
        case 0: return .save
        case 2: return .dontSave
        default: return .cancel
        }
    }

    func closeCueQuestion(workspace: String, cue: String, context: CloseCueContext) -> CloseCueChoice {
        switch run(.closeCue(workspace: workspace, cue: cue, context: context)) {
        case 0: return .run
        case 1: return .closeWithout
        default: return .cancel
        }
    }

    func confirmRunOpenCue(workspace: String, cue: String) -> Bool {
        run(.openCue(workspace: workspace, cue: cue)) == 1
    }

    func showError(_ message: String) {
        let alert = Self.alert(.notice(message))
        alert.alertStyle = .warning
        StandBack.runModal(alert)
    }

    func showInfo(_ message: String) {
        StandBack.runModal(Self.alert(.notice(message)))
    }

    func recoveryOffer(workspace: String, modifiedMs: Int64) -> RecoveryChoice? {
        let alert = NSAlert()
        alert.messageText = String(format: loc("alert.recoveryOffer.title"), workspace)
        alert.informativeText = String(format: loc("alert.recoveryOffer.message"), Self.date(modifiedMs))
        for key in ["alert.recoveryOffer.restore", "alert.cancel", "alert.recoveryOffer.ignore"] {
            alert.addButton(withTitle: loc(key))
        }
        switch StandBack.runModal(alert) {
        case .alertFirstButtonReturn: return .restore
        case .alertThirdButtonReturn: return .ignore
        default: return nil
        }
    }

    func confirmDeleteAutosave(name: String) -> Bool {
        let alert = Self.alert(.deleteAutosave(name: name))
        alert.alertStyle = .warning
        return StandBack.runModal(alert) == .alertSecondButtonReturn
    }

    func offerAutosave(name: String, modifiedMs: Int64?, setAside: Bool) -> AutosaveChoice {
        let alert = NSAlert()
        alert.messageText = String(format: loc("alert.autosave.title"), name)
        alert.informativeText = String(
            format: loc(setAside ? "alert.autosave.setAsideMessage" : "alert.autosave.message"),
            modifiedMs.map(Self.date) ?? "?")
        for key in ["alert.autosave.open", "alert.autosave.skip"] { alert.addButton(withTitle: loc(key)) }
        if setAside { alert.addButton(withTitle: loc("alert.autosave.delete")) }
        switch StandBack.runModal(alert) {
        case .alertFirstButtonReturn: return .restore
        case .alertThirdButtonReturn: return .delete
        default: return .skip
        }
    }

    private static func date(_ ms: Int64) -> String {
        DateFormatter.localizedString(
            from: Date(timeIntervalSince1970: Double(ms) / 1000), dateStyle: .medium, timeStyle: .medium)
    }

    static func alert(_ spec: AlertSpec) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = spec.title
        alert.informativeText = spec.message
        for button in spec.buttons { alert.addButton(withTitle: button) }
        return alert
    }

    /// Index of the clicked button.
    private func run(_ spec: AlertSpec) -> Int {
        StandBack.runModal(Self.alert(spec)).rawValue - NSApplication.ModalResponse.alertFirstButtonReturn.rawValue
    }
}

/// Show Mode raises nothing modal that is not a safety confirmation (NFR-10): errors and notices go
/// to `divert` first, which says whether a Show Mode window took them (log and footer); otherwise
/// the base alerts show them. Confirmations and decisions pass through untouched.
@MainActor
struct ShowModeGatedAlerts: WorkspaceAlerts {
    let base: WorkspaceAlerts
    /// True when it took the message (some window is in Show Mode); `error` tells its severity.
    let divert: @MainActor (_ message: String, _ error: Bool) -> Bool

    func showError(_ message: String) {
        if !divert(FailureText.oneLine(message), true) { base.showError(message) }
    }

    func showInfo(_ message: String) {
        if !divert(FailureText.oneLine(message), false) { base.showInfo(message) }
    }

    func confirmCloseWhilePlaying(workspace: String) -> Bool { base.confirmCloseWhilePlaying(workspace: workspace) }
    func confirmQuitWhilePlaying() -> Bool { base.confirmQuitWhilePlaying() }
    func confirmCloseInShowMode(workspace: String) -> Bool { base.confirmCloseInShowMode(workspace: workspace) }
    func confirmQuitInShowMode() -> Bool { base.confirmQuitInShowMode() }
    func confirmQuitDisconnected() -> Bool { base.confirmQuitDisconnected() }
    func unsavedChanges(workspace: String) -> SaveChoice { base.unsavedChanges(workspace: workspace) }
    func closeCueQuestion(workspace: String, cue: String, context: CloseCueContext) -> CloseCueChoice {
        base.closeCueQuestion(workspace: workspace, cue: cue, context: context)
    }
    func confirmRunOpenCue(workspace: String, cue: String) -> Bool {
        base.confirmRunOpenCue(workspace: workspace, cue: cue)
    }
    func recoveryOffer(workspace: String, modifiedMs: Int64) -> RecoveryChoice? {
        base.recoveryOffer(workspace: workspace, modifiedMs: modifiedMs)
    }
    func offerAutosave(name: String, modifiedMs: Int64?, setAside: Bool) -> AutosaveChoice {
        base.offerAutosave(name: name, modifiedMs: modifiedMs, setAside: setAside)
    }
    func confirmDeleteAutosave(name: String) -> Bool { base.confirmDeleteAutosave(name: name) }
}
