// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

/// The sidebar on the real engine's demo show: GO starts Intro, which is listed in Active Cues
/// until its panic button fades it out; the Warnings list is on the status window.
@MainActor
final class SidebarUITests: XCTestCase {
    func testRunningCueAppearsInActiveCuesAndItsPanicButtonStopsIt() {
        let app = launchDemo()
        app.checkBoxes["toggle-sidebar"].click()
        tabButton("0 Active Cues", in: app).click()  // the tab counts them
        let panics = app.buttons.matching(identifier: "active-cue-panic")
        XCTAssertEqual(panics.count, 0, "nothing plays when the show opens")

        app.typeKey(XCUIKeyboardKey.space.rawValue, modifierFlags: [])  // GO: Intro starts
        XCTAssertTrue(waitFor("count == 1", panics), "the started cue is listed")
        XCTAssertTrue(app.staticTexts["1  Intro"].exists)

        panics.element(boundBy: 0).click()  // Intro's own panic button: it fades out and stops
        XCTAssertTrue(waitFor("count == 0", panics), "a panicked cue leaves the panel")
        XCTAssertFalse(app.staticTexts["1  Intro"].exists)
        XCTAssertEqual(cueStates("Running", in: app).count, 0, "and it stopped")
    }

    /// A real pointer on a running cue's row: a drag held while the row above it ends moves the cue to
    /// where it was let go, a click near the start moves it back, and the row's buttons stay buttons.
    func testActiveCueRowIsDraggedAndClickedByTheRealPointer() {
        let app = launchApp(opening: ["Demo"]) { copies in
            try writeWAV(copies.appendingPathComponent("Demo/media/a.wav"), seconds: 120)
            try writeWAV(copies.appendingPathComponent("Demo/media/d.wav"), seconds: 10)
        }
        app.checkBoxes["toggle-sidebar"].click()
        tabButton("0 Active Cues", in: app).click()
        let panics = app.buttons.matching(identifier: "active-cue-panic")
        selectCue("Door slam", in: app)
        app.typeKey(XCUIKeyboardKey.space.rawValue, modifierFlags: [])  // the short cue, in the top row
        XCTAssertTrue(waitFor("count == 1", panics), "Door slam plays")
        selectCue("Intro", in: app)
        app.typeKey(XCUIKeyboardKey.space.rawValue, modifierFlags: [])  // the long cue, under it

        let row = app.descendants(matching: .any)["sidebar-active-cues"].cells.containing(
            NSPredicate(format: "value == %@", "1  Intro")
        ).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "Intro is listed")
        let times = row.staticTexts["active-cue-times"]
        XCTAssertTrue(waitForElapsed(times, in: 0...30), "near its start: \(text(times))")

        func at(_ fraction: Double) -> XCUICoordinate {
            row.coordinate(withNormalizedOffset: CGVector(dx: fraction, dy: 0.5))
        }
        XCTAssertTrue(row.isHittable, "the row is what is found at its own place")
        row.hover()
        let middle = at(0.5)  // resolved before the rows move
        XCTAssertEqual(panics.count, 2, "both cues play as the row is pressed")
        at(0.3).press(forDuration: 0.2, thenDragTo: middle, withVelocity: .slow, thenHoldForDuration: 10)
        XCTAssertTrue(waitFor("count == 1", panics), "the short cue ended")
        XCTAssertTrue(waitForElapsed(times, in: 55...75), "moved to the middle of 120 s: \(text(times))")

        at(0.2).click()
        XCTAssertTrue(waitForElapsed(times, in: 20...40), "a click near the start jumps back: \(text(times))")

        row.buttons["active-cue-pause"].click()
        XCTAssertTrue(waitFor("value BEGINSWITH 'Paused'", times), "paused: \(text(times))")
        XCTAssertTrue(waitForElapsed(times, in: 20...45), "and not moved by the button: \(text(times))")
        row.buttons["active-cue-panic"].click()
        XCTAssertTrue(waitFor("count == 0", panics), "stopped")
        XCTAssertFalse(app.staticTexts["1  Intro"].exists)
    }

    /// True once the row's time reads an elapsed time in `range` ("Paused  00:20.00  -01:40.00").
    private func waitForElapsed(_ times: XCUIElement, in range: ClosedRange<Double>) -> Bool {
        let there = NSPredicate { _, _ in
            MainActor.assumeIsolated {
                let shown = self.text(times).components(separatedBy: "-")[0].replacingOccurrences(
                    of: "Paused", with: "")
                return self.seconds(shown).map(range.contains) ?? false
            }
        }
        let expectation = XCTNSPredicateExpectation(predicate: there, object: nil)
        return XCTWaiter().wait(for: [expectation], timeout: 10) == .completed
    }

    /// CL-01: New List adds a list and shows it; New Cart stands beside it.
    func testNewListAddsAListAndNewCartStandsBesideIt() {
        let app = launchDemo()
        app.checkBoxes["toggle-sidebar"].click()
        XCTAssertTrue(app.buttons["new-cart-button"].isEnabled)
        app.buttons["new-list-button"].click()
        let intro = app.staticTexts["Intro"]
        XCTAssertTrue(waitFor("exists == false", intro), "the new empty list is shown in place of the demo cues")
    }

    /// In Show Mode New List is off (QLab 5 manual, Show Mode); Edit Mode gives it back.
    func testShowModeLocksNewList() {
        let app = launchDemo()
        app.checkBoxes["toggle-sidebar"].click()
        let newList = app.buttons["new-list-button"]
        XCTAssertTrue(waitFor("isEnabled == true", newList))
        app.radioGroups["mode-switch"].radioButtons["Show"].click()
        XCTAssertTrue(waitFor("isEnabled == false", newList), "New List is off in Show Mode")
        newList.click()
        let two = app.descendants(matching: .any).matching(
            NSPredicate(format: "label == '2 Cue Lists' OR title == '2 Cue Lists'")
        ).firstMatch
        XCTAssertFalse(two.waitForExistence(timeout: 2), "no list was added")
        XCTAssertTrue(tabButton("1 Cue List", in: app).exists)
        app.radioGroups["mode-switch"].radioButtons["Edit"].click()
        XCTAssertTrue(waitFor("isEnabled == true", newList), "and on again in Edit Mode")
    }
}
