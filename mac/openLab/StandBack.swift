// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import os

/// #708: a stage covers its whole display over every app's window, the display with the menu bar
/// (the operator's, a laptop's only one) included. Whenever the app asks the operator something (an
/// alert, a sheet, an open or save panel) the stage on that display stands back under the app's
/// windows until it is answered (Cancel included), so the question can be seen. Nothing it draws
/// changes and no cue stops or fades. Every modal alert, sheet and panel the app runs goes through
/// here (`scripts/check-repo.sh` fails on one that does not).
///
/// A question in a sheet goes with its window. One asked over a window that has closed already (an
/// edit's refusal that came late) is not put up and not counted, as that window never closes again
/// and nothing else would end it; one up as its window closes, or waiting there behind another, ends.
/// Both are answered `.cancel`, which is no button of an alert.
@MainActor
final class StandBack {
    static let shared = StandBack()

    /// Questions up now.
    private(set) var questions = 0
    /// Told when the first question goes up (`true`) and when the last is answered (`false`).
    var changed: (@MainActor (Bool) -> Void)?
    /// The questions in sheets, up or waiting behind another, in the order they were asked.
    private var sheets: [SheetQuestion] = []
    /// Windows that closed and were not seen on screen since. A window that is not visible may as well
    /// be in the Dock, in a hidden app or not shown yet, so closing is noted as it happens.
    private let closed = NSHashTable<NSWindow>.weakObjects()
    /// Those of `closed` still in the middle of it: AppKit takes a window off the screen only after
    /// it told that it closes, so that it is visible says nothing yet.
    private let closing = NSHashTable<NSWindow>.weakObjects()

    var isAsking: Bool { questions > 0 }

    private init() {
        watch(NSWindow.willCloseNotification) { stand, window in
            if let window { stand.closes(window) }
        }
        // Shown again after a close and then put where it is not visible: it is open all the same.
        watch(NSWindow.willMiniaturizeNotification) { stand, _ in stand.forgetShownAgain() }
        watch(NSApplication.willHideNotification) { stand, _ in stand.forgetShownAgain() }
    }

    private func watch(_ name: Notification.Name, _ then: @escaping @MainActor (StandBack, NSWindow?) -> Void) {
        _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] note in
            let window = note.object as? NSWindow
            MainActor.assumeIsolated {
                if let self { then(self, window) }
            }
        }
    }

    func begin() {
        questions += 1
        if questions == 1 { changed?(true) }
    }

    func end() {
        guard questions > 0 else { return }
        questions -= 1
        if questions == 0 { changed?(false) }
    }

    private func closes(_ window: NSWindow) {
        closed.add(window)
        closing.add(window)
        DispatchQueue.main.async { [weak self] in self?.closing.removeAllObjects() }
        let going = sheets.filter { $0.window === window }
        // Those waiting first, so that none of them is put up as the one before it ends.
        for question in going.reversed() { question.cancel() }
        for sheet in going.compactMap(\.sheet) where window.attachedSheet === sheet {
            window.endSheet(sheet, returnCode: .cancel)
        }
    }

    /// Whether `window` closed and was not shown again.
    private func hasClosed(_ window: NSWindow) -> Bool {
        forgetShownAgain()
        return closed.contains(window)
    }

    private func forgetShownAgain() {
        for window in closed.allObjects where window.isVisible && !closing.contains(window) {
            closed.remove(window)
        }
    }

    /// `alert`'s modal run, the stage standing back meanwhile.
    @discardableResult
    static func runModal(_ alert: NSAlert) -> NSApplication.ModalResponse {
        shared.begin()
        defer { shared.end() }
        return alert.runModal()
    }

    /// An open or save panel's modal run, the stage standing back meanwhile.
    static func runModal(_ panel: NSSavePanel) -> NSApplication.ModalResponse {
        shared.begin()
        defer { shared.end() }
        return panel.runModal()
    }

    /// A window of the app's own run modally (the QLab import steps), the stage standing back
    /// meanwhile; `NSApp.stopModal(withCode:)` ends it.
    static func runModal(_ window: NSWindow) -> NSApplication.ModalResponse {
        shared.begin()
        defer { shared.end() }
        return NSApp.runModal(for: window)
    }

    /// `alert` as a sheet on `window`, the stage standing back until it is answered or `window`
    /// closes. `completion` is called once in every case: `.cancel` when `window` closes or has closed.
    static func beginSheet(
        _ alert: NSAlert, for window: NSWindow,
        completion: (@MainActor (NSApplication.ModalResponse) -> Void)? = nil
    ) {
        let asked = shared.ask(alert.window, on: window, alert.messageText) { completion?($0) }
        guard let question = asked else { return }
        alert.beginSheetModal(for: window) { response in
            MainActor.assumeIsolated { question.answer(response) }
        }
    }

    /// An open or save panel as a sheet on `window`, the stage standing back until it is answered
    /// or `window` closes. `completion` is called as an alert's is.
    static func beginSheet(
        _ panel: NSSavePanel, for window: NSWindow,
        completion: @escaping @MainActor (NSApplication.ModalResponse) -> Void
    ) {
        guard let question = shared.ask(panel, on: window, "a file panel", completion: completion) else { return }
        panel.beginSheetModal(for: window) { response in
            MainActor.assumeIsolated { question.answer(response) }
        }
    }

    /// `sheet` on `window`, the stage standing back until the sheet ends or `window` closes. What the
    /// operator chooses in it is the sheet's own to tell; `cancelled` does what its Cancel would when
    /// `window` closes, or has closed and the sheet is never seen. It may come after the sheet was let go.
    static func beginSheet(_ sheet: NSWindow, on window: NSWindow, cancelled: @escaping @MainActor () -> Void) {
        let asked = shared.ask(sheet, on: window, sheet.title) { if $0 == .cancel { cancelled() } }
        guard let question = asked else { return }
        window.beginSheet(sheet) { response in
            MainActor.assumeIsolated { question.answer(response) }
        }
    }

    /// Counts a question about to go up in `sheet` on `window`. Nil when that window has closed:
    /// `completion` was told `.cancel`, and nothing is to be put up.
    private func ask(
        _ sheet: NSWindow, on window: NSWindow, _ what: String,
        completion: @escaping @MainActor (NSApplication.ModalResponse) -> Void
    ) -> SheetQuestion? {
        guard !hasClosed(window) else {
            questionLog.notice("not asked, as its window has closed: \(what, privacy: .public)")
            completion(.cancel)
            return nil
        }
        let question = SheetQuestion(stand: self, sheet: sheet, window: window, completion: completion)
        sheets.append(question)
        begin()
        return question
    }

    /// `question` is answered: false when it was before.
    fileprivate func ends(_ question: SheetQuestion) -> Bool {
        guard let at = sheets.firstIndex(where: { $0 === question }) else { return false }
        sheets.remove(at: at)
        end()
        return true
    }
}

private let questionLog = Logger(subsystem: Bundle.main.bundleIdentifier ?? "openLab", category: "questions")

/// A question in a sheet, answered once.
@MainActor
private final class SheetQuestion {
    private let stand: StandBack
    private(set) weak var sheet: NSWindow?
    private(set) weak var window: NSWindow?
    private var completion: (@MainActor (NSApplication.ModalResponse) -> Void)?

    init(
        stand: StandBack, sheet: NSWindow, window: NSWindow,
        completion: @escaping @MainActor (NSApplication.ModalResponse) -> Void
    ) {
        self.stand = stand
        self.sheet = sheet
        self.window = window
        self.completion = completion
    }

    func answer(_ response: NSApplication.ModalResponse) {
        guard stand.ends(self) else { return }
        let told = completion
        completion = nil
        told?(response)
    }

    /// Its window closes: AppKit may never call the sheet's handler then.
    func cancel() {
        if let sheet { window?.endSheet(sheet, returnCode: .cancel) }
        answer(.cancel)
    }
}

/// Every question `base` asks, with the stage standing back while it is up (`StandBack`). The app
/// asks through this, whatever `base` is.
@MainActor
struct StandingBackAlerts: WorkspaceAlerts {
    let base: WorkspaceAlerts

    private func asking<T>(_ question: () -> T) -> T {
        StandBack.shared.begin()
        defer { StandBack.shared.end() }
        return question()
    }

    func confirmCloseWhilePlaying(workspace: String) -> Bool {
        asking { base.confirmCloseWhilePlaying(workspace: workspace) }
    }
    func confirmQuitWhilePlaying() -> Bool { asking { base.confirmQuitWhilePlaying() } }
    func confirmCloseInShowMode(workspace: String) -> Bool {
        asking { base.confirmCloseInShowMode(workspace: workspace) }
    }
    func confirmQuitInShowMode() -> Bool { asking { base.confirmQuitInShowMode() } }
    func confirmQuitDisconnected() -> Bool { asking { base.confirmQuitDisconnected() } }
    func unsavedChanges(workspace: String) -> SaveChoice { asking { base.unsavedChanges(workspace: workspace) } }
    func closeCueQuestion(workspace: String, cue: String, context: CloseCueContext) -> CloseCueChoice {
        asking { base.closeCueQuestion(workspace: workspace, cue: cue, context: context) }
    }
    func confirmRunOpenCue(workspace: String, cue: String) -> Bool {
        asking { base.confirmRunOpenCue(workspace: workspace, cue: cue) }
    }
    func showError(_ message: String) { asking { base.showError(message) } }
    func showInfo(_ message: String) { asking { base.showInfo(message) } }
    func recoveryOffer(workspace: String, modifiedMs: Int64) -> RecoveryChoice? {
        asking { base.recoveryOffer(workspace: workspace, modifiedMs: modifiedMs) }
    }
    func offerAutosave(name: String, modifiedMs: Int64?, setAside: Bool) -> AutosaveChoice {
        asking { base.offerAutosave(name: name, modifiedMs: modifiedMs, setAside: setAside) }
    }
    func confirmDeleteAutosave(name: String) -> Bool { asking { base.confirmDeleteAutosave(name: name) } }
}
