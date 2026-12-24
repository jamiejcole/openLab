// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// #708: every question the app asks stands the stage on the display with the menu bar back while it
/// is up (`StandBack`), and only then.
@MainActor
final class StandBackTests: XCTestCase {
    private var told: [Bool] = []
    private var before: (@MainActor (Bool) -> Void)?

    override func setUp() async throws {
        before = StandBack.shared.changed
        StandBack.shared.changed = { [weak self] in self?.told.append($0) }
    }

    override func tearDown() async throws {
        StandBack.shared.changed = before
    }

    /// A real alert's modal run: standing back from before it shows until after it is answered, told
    /// once each way.
    func testARealAlertStandsTheStageBackWhileItIsUp() {
        let alert = NSAlert()
        alert.messageText = "Question"
        alert.addButton(withTitle: "OK")
        var askingWhileUp: Bool?
        DispatchQueue.main.async {
            askingWhileUp = StandBack.shared.isAsking
            NSApp.stopModal(withCode: .alertFirstButtonReturn)
        }
        let answer = StandBack.runModal(alert)
        XCTAssertEqual(answer, .alertFirstButtonReturn)
        XCTAssertEqual(askingWhileUp, true)
        XCTAssertFalse(StandBack.shared.isAsking)
        XCTAssertEqual(told, [true, false])
    }

    /// A sheet: standing back until it ends, Cancel included; questions on top of each other are one
    /// stand-back.
    func testASheetStandsTheStageBackUntilItEndsAndNestedQuestionsAreOne() {
        let window = NSWindow(
            contentRect: NSRect(x: -30000, y: -30000, width: 400, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let alert = NSAlert()
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        var answered: NSApplication.ModalResponse?
        StandBack.beginSheet(alert, for: window) { answered = $0 }
        XCTAssertTrue(StandBack.shared.isAsking)
        StandingBackAlerts(base: ScriptedAlerts()).showError("and another")
        XCTAssertTrue(StandBack.shared.isAsking, "still the sheet")
        window.endSheet(alert.window, returnCode: .alertSecondButtonReturn)
        XCTAssertEqual(answered, .alertSecondButtonReturn)
        XCTAssertFalse(StandBack.shared.isAsking)
        XCTAssertEqual(told, [true, false])
    }

    /// An open panel as a sheet (the stage editor's mask file): standing back until it is answered,
    /// Cancel included.
    func testAnOpenPanelSheetStandsTheStageBackUntilItIsAnswered() {
        let window = NSWindow(
            contentRect: NSRect(x: -30000, y: -30000, width: 400, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let panel = NSOpenPanel()
        let answered = expectation(description: "answered")
        var response: NSApplication.ModalResponse?
        StandBack.beginSheet(panel, for: window) {
            response = $0
            answered.fulfill()
        }
        XCTAssertTrue(StandBack.shared.isAsking)
        window.endSheet(panel, returnCode: .cancel)
        wait(for: [answered], timeout: 20)
        XCTAssertEqual(response, .cancel)
        XCTAssertFalse(StandBack.shared.isAsking)
        XCTAssertEqual(told, [true, false])
    }

    /// A window closed while its sheet is up (its workspace dropped): the question ends with it, once,
    /// so the stage never stays standing back.
    func testASheetsWindowClosedWhileItIsUpEndsTheQuestion() {
        let window = NSWindow(
            contentRect: NSRect(x: -30000, y: -30000, width: 400, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let alert = NSAlert()
        alert.addButton(withTitle: "OK")
        StandBack.beginSheet(alert, for: window)
        XCTAssertTrue(StandBack.shared.isAsking)
        window.close()
        XCTAssertFalse(StandBack.shared.isAsking, "ended with its window")
        window.endSheet(alert.window)
        XCTAssertEqual(StandBack.shared.questions, 0, "not ended twice")
        XCTAssertEqual(told, [true, false])
    }

    private func makeWindow() -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: -30000, y: -30000, width: 400, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        return window
    }

    private func question() -> NSAlert {
        let alert = NSAlert()
        alert.addButton(withTitle: "Delete")
        alert.addButton(withTitle: "Cancel")
        return alert
    }

    /// Asked over a window that has closed (an answer that came late), in every form: nothing goes up,
    /// nothing is counted, and who asked is told it was cancelled, which is none of an alert's buttons.
    func testAQuestionOverAClosedWindowIsCancelledAndNeverUp() {
        let window = makeWindow()
        window.close()
        var answers: [NSApplication.ModalResponse] = []
        var cancelled = 0
        StandBack.beginSheet(question(), for: window) { answers.append($0) }
        StandBack.beginSheet(NSOpenPanel(), for: window) { answers.append($0) }
        StandBack.beginSheet(makeWindow(), on: window) { cancelled += 1 }
        XCTAssertEqual(answers, [.cancel, .cancel])
        XCTAssertEqual(cancelled, 1)
        XCTAssertNil(window.attachedSheet)
        XCTAssertEqual(StandBack.shared.questions, 0)
        XCTAssertEqual(told, [], "the stage never stood back")
    }

    /// Asked while the window closes, when AppKit still has it on the screen.
    func testAQuestionAskedAsItsWindowClosesIsCancelled() {
        let window = makeWindow()
        window.orderFront(nil)
        let late = LateAnswer()
        let asks = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: window, queue: .main
        ) { _ in
            MainActor.assumeIsolated { StandBack.beginSheet(NSAlert(), for: window) { late.answer = $0 } }
        }
        defer { NotificationCenter.default.removeObserver(asks) }
        window.close()
        XCTAssertEqual(late.answer, .cancel)
        XCTAssertNil(window.attachedSheet)
        XCTAssertEqual(StandBack.shared.questions, 0)
    }

    /// A window shown again after a close is open, also once it is no longer visible (in the Dock).
    func testAWindowShownAgainAfterACloseGetsItsSheet() async {
        let window = makeWindow()
        window.orderFront(nil)
        window.close()
        // The close is over once the main queue has turned.
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        window.orderFront(nil)
        NotificationCenter.default.post(name: NSWindow.willMiniaturizeNotification, object: window)
        window.orderOut(nil)
        var answer: NSApplication.ModalResponse?
        let alert = question()
        StandBack.beginSheet(alert, for: window) { answer = $0 }
        XCTAssertTrue(StandBack.shared.isAsking)
        XCTAssertNil(answer)
        window.endSheet(alert.window, returnCode: .alertSecondButtonReturn)
        XCTAssertEqual(answer, .alertSecondButtonReturn)
        XCTAssertFalse(StandBack.shared.isAsking)
        window.close()
    }

    /// A sheet up and one waiting behind it as their window closes: both are cancelled, once each, and
    /// the one that waited is not put up on the closed window.
    func testASheetWaitingBehindAnotherIsCancelledWithItsWindow() {
        let window = makeWindow()
        let (first, second) = (question(), question())
        var answers: [String] = []
        StandBack.beginSheet(first, for: window) { answers.append("first \($0.rawValue)") }
        StandBack.beginSheet(second, for: window) { answers.append("second \($0.rawValue)") }
        XCTAssertEqual(StandBack.shared.questions, 2)
        window.close()
        let cancel = NSApplication.ModalResponse.cancel.rawValue
        XCTAssertEqual(answers.sorted(), ["first \(cancel)", "second \(cancel)"])
        XCTAssertNil(window.attachedSheet)
        XCTAssertFalse(second.window.isVisible)
        XCTAssertEqual(StandBack.shared.questions, 0)
        XCTAssertEqual(told, [true, false])
    }

    /// What Esc does on the app's alerts: AppKit gives Esc to a button titled Cancel; an alert with
    /// only OK has no Esc button, so there Esc answers nothing (the app's key monitor still panics
    /// first, as everywhere). Return answers OK.
    func testEscOnAnOKOnlyAlertAnswersNothingAndOnACancelButtonCancels() {
        let ok = NSAlert()
        ok.addButton(withTitle: loc("alert.ok"))
        ok.layout()
        XCTAssertEqual(ok.buttons.map(\.keyEquivalent), ["\r"])
        let cancel = NSAlert()
        cancel.addButton(withTitle: loc("alert.save"))
        cancel.addButton(withTitle: loc("alert.cancel"))
        cancel.layout()
        XCTAssertEqual(cancel.buttons.map(\.keyEquivalent), ["\r", "\u{1b}"])
    }
}

/// What a question asked from a notification was answered.
@MainActor private final class LateAnswer {
    var answer: NSApplication.ModalResponse?
}
