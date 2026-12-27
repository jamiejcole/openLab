// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// A window on another computer's show (NET-06): marked as such in its title and its strip, where what may be
/// done from here stands too, with what its rights leave out greyed and, when asked for all the same, refused
/// with the reason. And, in a window
/// on a show of ours, the question before a delete that another editor's presence makes final.
extension WorkspaceWindowController {
    /// Cues cannot be edited now: Show Mode, or another computer's show that does not allow it.
    var isEditLocked: Bool { isShowMode || store.editRefusal != nil }

    /// Notes and flags cannot be changed either.
    var isNotesLocked: Bool { isShowMode || store.noteRefusal != nil }

    /// The workspace's name in titles: another computer's show names that computer.
    var titledName: String {
        guard store.isRemote, let host = store.remote?.host else { return workspaceName }
        return String(format: loc("collab.window.title"), workspaceName, host)
    }

    func followRemote() {
        remoteSubs = [
            store.rightsChanged.sink { [weak self] in MainActor.assumeIsolated { self?.remoteChanged() } },
            store.refused.sink { [weak self] refusal in MainActor.assumeIsolated { self?.sayRefused(refusal) } },
            store.selectionMoved.sink { [weak self] in MainActor.assumeIsolated { self?.tellSelection() } },
            store.othersChanged.sink { [weak self] _ in MainActor.assumeIsolated { self?.tellSelection() } },
            // Published before it changes: the delivered value is the new one.
            store.$collaboration.sink { [weak self] state in
                MainActor.assumeIsolated { self?.showAsking(state?.asking ?? []) }
            },
        ]
        remoteStrip.onChoose = { [weak self] rights in self?.choose(rights) }
        askStrip.onAnswer = { [weak self] key, rights in self?.answer(key, rights) }
        if store.isRemote { remoteChanged() }
    }

    /// Tells the others on the show what is selected in the window the keys are in: only while there are any,
    /// only when it changed, and one telling at a time.
    func tellSelection() {
        guard store.othersHere else {
            toldSelection = nil
            return
        }
        guard telling == nil else { return }
        let cues = Array(keyList.selectedIDs().prefix(Self.mostSelected))
        guard cues != toldSelection else { return }
        toldSelection = cues
        telling = Task { [weak self, store] in
            await store.tellSelection(cues)
            self?.telling = nil
            self?.tellSelection()
        }
    }

    /// The most cues of a selection the others are told of (docs/protocol.md "Collaboration").
    static let mostSelected = 200

    // MARK: A new computer asks to join

    private func showAsking(_ asking: [AskingGuest]) {
        let was = askStrip.isHidden
        askStrip.show(asking)
        if askStrip.isHidden != was {
            show(update: updateStrip.version)
            syncRowSizeMinimums()
        }
    }

    /// The line that a newer openLab is out, or none. It gives way to a computer that asks.
    func show(update version: AppVersion?) {
        let was = updateStrip.isHidden
        updateStrip.show(version, isBehind: !askStrip.isHidden)
        if updateStrip.isHidden != was { syncRowSizeMinimums() }
    }

    /// The operator's answer. Refused by the engine, the question stays and the footer says why.
    private func answer(_ key: String, _ rights: CollabRights?) {
        answering = Task { [weak self, store] in
            if case .failure(let e) = await store.answerGuest(key, rights) {
                self?.quietNotice(e.detailText, error: true)
            }
        }
    }

    /// Fewer rights than were given, or those again. `remote_show` says what is in force then.
    private func choose(_ rights: CollabRights) {
        choosing = Task { [weak self, store] in
            if case .failure(let e) = await store.chooseRights(rights) {
                self?.quietNotice(e.detailText, error: true)
            }
        }
    }

    private func remoteChanged() {
        guard store.isRemote else { return }
        tellSelection()
        applyLocks()
        inspector.syncFileButtons()
        if remoteStrip.isHidden {
            remoteStrip.isHidden = false
            syncRowSizeMinimums()
        }
        dropUntrueRefusals()
        remoteStrip.show(
            store.remote, given: store.rightsGiven, chosen: store.rightsChosen, showMode: store.isShowModeThere)
        footer.showRemote()
        refreshTitle()
    }

    /// Why something asked for in another computer's show was not done: on the strip (and in the list window
    /// the keys are in), and in the show log. Never an alert: it would hold the keys of a show that runs.
    private func sayRefused(_ refusal: RemoteRefusal) {
        _ = store.receive(.log(.warn, refusal.text))
        remoteStrip.showRefusal(refusal.text, code: refusal.code)
        let keys = keyWindow()?.withHosts() ?? []
        for open in listWindows {
            open.showRefusal(keys.contains { $0 === open.window } ? refusal.text : "", code: refusal.code)
        }
    }

    /// The rights or the link changed: what was refused for want of them and is not any more is no longer said,
    /// once it could be read.
    private func dropUntrueRefusals() {
        if !store.stillHolds(remoteStrip.refusalCode) {
            remoteStrip.refusalIsOver { [weak self] in self?.dropListRefusals() }
        } else if !remoteStrip.isRefusalGoing {
            dropListRefusals()
        }
    }

    private func dropListRefusals() {
        for open in listWindows where !store.stillHolds(open.refusalCode) { open.showRefusal("") }
    }

    /// Another computer's show enters and leaves Show Mode there: says so. False for a show of ours.
    func refusesShowMode() -> Bool { store.refuses(store.isRemote ? .hostOnly : nil) }

    /// Notes half typed when they are locked are not sent, and not lost: they go to the notes file.
    func keepTypedNotes() {
        var typed: [String] = []
        if let notes = masthead.pendingNotes(),
            notes.text != store.model?.cue(notes.id)?.raw["notes"]?.stringValue ?? ""
        {
            typed.append(notes.text)
        }
        if let text = inspector.takePendingNotes() { typed.append(text) }
        for text in typed {
            let reason = "\(window?.title ?? "workspace"): locked by the show computer while typed"
            guard let file = NotesKeeper.keep(text, reason: reason) else { continue }
            quietNotice(String(format: loc("notes.kept.footer"), file.lastPathComponent), error: true)
        }
    }

    // MARK: A delete nobody can undo

    /// True to go on. `host`: the window of the list the delete is in (this one when nil).
    func confirmFinalDelete(cues: Int, over host: NSWindow? = nil) async -> Bool {
        guard finalQuestion == nil else { return false }
        questionHost = host
        defer { questionHost = nil }
        // Cancel is the default: a stray key must not lose cues for good.
        return await presentAlert(AppKitAlerts.alert(.finalDelete(cues: cues))) == .alertSecondButtonReturn
    }

    func askInSheet(_ alert: NSAlert) async -> NSApplication.ModalResponse {
        guard let window = questionHost ?? window, window.attachedSheet == nil else { return .cancel }
        finalQuestion = alert.window
        let answer = await withCheckedContinuation {
            (continuation: CheckedContinuation<NSApplication.ModalResponse, Never>) in
            StandBack.beginSheet(alert, for: window) { continuation.resume(returning: $0) }
        }
        finalQuestion = nil
        return answer
    }

    /// Ends the question as its Cancel would: Show Mode has nothing over the show, and what is locked is not
    /// deleted.
    func endFinalQuestion() {
        guard let sheet = finalQuestion, let host = sheet.sheetParent else { return }
        host.endSheet(sheet, returnCode: .cancel)
    }
}

extension AlertSpec {
    /// Before cues go that nobody can bring back, as another person can edit the show now.
    static func finalDelete(cues: Int) -> AlertSpec {
        AlertSpec(
            title: cues == 1 ? loc("collab.delete.one") : String(format: loc("collab.delete.many"), cues),
            message: loc("collab.delete.final"), buttons: [loc("alert.cancel"), loc("collab.delete.confirm")])
    }
}
