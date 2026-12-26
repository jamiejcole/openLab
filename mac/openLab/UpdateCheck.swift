// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import os

private let updateLog = Logger(subsystem: Bundle.main.bundleIdentifier ?? "openLab", category: "updates")

/// Whether a newer openLab has been released: when that may be asked and what there is to say. Asked only by
/// somebody who ticked it in Preferences or chose the menu item, never while a show is on, and nothing is ever
/// downloaded or installed. The request itself is behind `ReleaseSource`.
@MainActor
final class UpdateCheck {
    /// How long after the start the app looks by itself, and how long an answer is waited for, seconds.
    static let afterStart: Double = 10
    static let giveUp: Double = 10

    /// What the window that was asked for says.
    enum Says: Equatable {
        case looking
        case newer(AppRelease)
        case newest
        case unknown
        /// The browser did not take the page.
        case notOpened(AppRelease)
    }

    // What the check needs of the world: tests give others.
    var source: ReleaseSource = GitHubReleases()
    var scheduler: Scheduler = SystemScheduler()
    /// The day it is, as a count of days.
    var day: () -> Int = { Int(Date().timeIntervalSince1970 / 86_400) }
    /// The version that runs.
    var own = AboutWindowController.version
    var open: @MainActor (URL) async throws -> Void = { page in
        _ = try await NSWorkspace.shared.open(page, configuration: NSWorkspace.OpenConfiguration())
    }

    let preferences: LaunchPreferences
    /// A workspace open here, another computer's too, is in Show Mode or plays a cue.
    var isShowOn: () -> Bool = { false }
    /// No workspace is on its way in, whose show might be on.
    var isSettled: () -> Bool = { true }
    /// The notice or the window changed.
    var changed: () -> Void = {}

    /// The release the notice names.
    private(set) var notice: AppRelease?
    /// The window that was asked for; nil: closed.
    private(set) var says: Says?

    /// The app looking by itself, once; nil: not again before the next start.
    private var due: Task<Void, Never>?
    private struct Under {
        let asking: Task<Void, Never>
        let limit: Task<Void, Never>
        var byHand: Bool
    }
    private var under: Under?
    var isAsking: Bool { under != nil }
    /// Counts the requests: an answer to an earlier one is dropped.
    private var requests = 0

    init(preferences: LaunchPreferences) { self.preferences = preferences }

    /// The app is up and its launch choice carried out.
    func started() {
        due?.cancel()
        due = Task { [weak self, scheduler] in
            try? await scheduler.sleep(seconds: Self.afterStart)
            guard !Task.isCancelled else { return }
            self?.lookByItself()
        }
    }

    private func lookByItself() {
        guard due != nil else { return }
        due = nil
        let today = day()
        guard preferences.tellOfUpdates, preferences.updateDay != today, !isShowOn(), isSettled(), under == nil
        else { return }
        preferences.updateDay = today
        send(byHand: false)
    }

    /// A show is on: nothing is asked, nothing shown, and what the app would have looked for by itself waits for
    /// its next start.
    func showCameOn() {
        due?.cancel()
        due = nil
        giveUpRequest()
        guard notice != nil || says != nil else { return }
        notice = nil
        says = nil
        changed()
    }

    /// The menu item. While an answer is awaited it asks nothing more.
    func ask() {
        guard !isShowOn() else { return }
        if under != nil { under?.byHand = true } else { send(byHand: true) }
        says = .looking
        changed()
    }

    private func send(byHand: Bool) {
        requests += 1
        let mine = requests
        let version = AppVersion(own)
        let asking = Task { [weak self, source] in
            let found = await Self.found(source, own: version)
            self?.answered(mine, found)
        }
        let limit = Task { [weak self, scheduler] in
            try? await scheduler.sleep(seconds: Self.giveUp)
            guard !Task.isCancelled else { return }
            self?.answered(mine, .failure(ReleaseList.Unread(description: "it took too long")))
        }
        under = Under(asking: asking, limit: limit, byHand: byHand)
    }

    /// Asks and reads the answer, off the main thread.
    private nonisolated static func found(
        _ source: ReleaseSource, own: AppVersion?
    ) async -> Result<ReleaseList.Found, Error> {
        do {
            return .success(try ReleaseList.read(try await source.list(), own: own))
        } catch {
            return .failure(error)
        }
    }

    private func giveUpRequest() {
        under?.asking.cancel()
        under?.limit.cancel()
        under = nil
    }

    private func answered(_ request: Int, _ found: Result<ReleaseList.Found, Error>) {
        guard request == requests, let byHand = under?.byHand else { return }
        giveUpRequest()
        if case .failure(let why) = found {
            updateLog.notice("could not look for a newer openLab: \(String(describing: why), privacy: .public)")
        }
        // The show may have begun in this turn of the run loop.
        guard !isShowOn() else { return showCameOn() }
        if byHand {
            switch found {
            case .success(.newer(let release)): says = .newer(release)
            case .success(.newest): says = .newest
            case .failure: says = .unknown
            }
        } else if case .success(.newer(let release)) = found {
            if let left = preferences.updateLeftOut.flatMap(AppVersion.init), release.version <= left { return }
            notice = release
        }
        changed()
    }

    /// The window is closed; an answer still awaited for it alone is given up.
    func closeWindow() {
        if under?.byHand == true { giveUpRequest() }
        says = nil
        changed()
    }

    /// A button of the notice: each puts it away, in every window.
    func chosen(_ choice: UpdateStrip.Choice) {
        guard let release = notice else { return }
        notice = nil
        changed()
        switch choice {
        case .openPage: openPage(of: release)
        case .leaveOut: preferences.updateLeftOut = release.version.description
        case .notNow: break
        }
    }

    /// Opens a release's page in the browser, and puts the window away.
    func openPage(of release: AppRelease) {
        if says != nil { closeWindow() }
        guard let page = release.page else { return }
        Task { [weak self, open] in
            do {
                try await open(page)
            } catch {
                updateLog.error("the page of a release was not opened: \(error.localizedDescription, privacy: .public)")
                guard let self, says == nil, !isShowOn() else { return }
                says = .notOpened(release)
                changed()
            }
        }
    }
}

/// The words of it.
enum UpdateText {
    static func isOut(_ version: AppVersion) -> String { String(format: loc("update.isOut"), version.description) }

    static func window(_ says: UpdateCheck.Says, own: String) -> (title: String, detail: String) {
        switch says {
        case .looking: return (loc("update.looking"), loc("update.looking.note"))
        case .newer(let release): return (isOut(release.version), String(format: loc("update.newer.note"), own))
        case .newest: return (loc("update.newest"), String(format: loc("update.newest.note"), own))
        case .unknown: return (loc("update.unknown"), loc("update.unknown.note"))
        case .notOpened(let release):
            let page = release.page?.absoluteString ?? ""
            return (loc("update.notOpened"), String(format: loc("update.notOpened.note"), page))
        }
    }
}

extension AppController {
    /// Ties the check to this app's workspaces and windows.
    func bindUpdates() {
        updates.isShowOn = { [weak self] in self?.isShowOn == true }
        updates.isSettled = { [weak self] in
            guard let self else { return false }
            return launchApplied && !session.isReattaching && session.stores.values.allSatisfy { $0.model != nil }
        }
        updates.changed = { [weak self] in self?.showUpdates() }
        launcher.updateStrip.onChoice = { [weak self] in self?.updates.chosen($0) }
    }

    var isShowOn: Bool { shows.values.contains { $0.showMode || $0.running } }

    /// Draws the notice and the window that was asked for as they are now.
    func showUpdates() {
        for wc in controllers.values { wc.show(update: updates.notice?.version) }
        launcher.show(update: updates.notice?.version)
        showUpdateWindow()
    }

    /// The window is an alert that floats and never has the keys, so GO, Esc and typing go on beside it.
    private func showUpdateWindow() {
        guard updates.says != shownUpdate else { return }
        shownUpdate = updates.says
        let before = updateAlert?.window
        updateAlert = nil
        defer { before?.orderOut(nil) }
        guard let says = updates.says else { return }
        let words = UpdateText.window(says, own: updates.own)
        var buttons = [
            FloatingAlert.Button(
                title: loc("alert.dismiss"), id: AX.updateWindowDismiss,
                action: { [weak self] in self?.updates.closeWindow() })
        ]
        if case .newer(let release) = says {
            buttons.append(
                .init(
                    title: loc("update.openPage"), id: AX.updateWindowOpen,
                    action: { [weak self] in self?.updates.openPage(of: release) }))
        }
        let alert = FloatingAlert(
            critical: false, title: words.title, message: words.detail, buttons: buttons)
        let window = alert.window
        window.identifier = NSUserInterfaceItemIdentifier(AX.updateWindow)
        let size = window.frame.size
        if let before {
            // Where the one before it is, which the operator may have moved.
            window.setFrameOrigin(
                NSPoint(x: before.frame.midX - size.width / 2, y: before.frame.maxY - size.height))
        } else if let frame = (frontController?.window ?? keyWindow())?.frame {
            window.setFrameOrigin(NSPoint(x: frame.midX - size.width / 2, y: frame.maxY - size.height - 60))
        } else {
            window.center()
        }
        updateAlert = alert
        presentUpdate(window)
    }
}
