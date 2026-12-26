// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What the app asks of the system while a show of this computer runs: that the keyboard stays with
/// openLab in Show Mode (no switching to another app, no hiding, the Dock out of the way), and that the app
/// is not slowed down when its windows are covered. Both end with the process, however it ends.
struct ShowHold: Equatable {
    /// The keyboard stays with openLab: a workspace is in Show Mode and the Preferences tick is on.
    var keys = false
    /// The app is not to be slowed down: a workspace is in Show Mode or a cue runs. The tick has no part in it.
    var awake = false

    /// One open workspace, as far as this goes.
    struct Show: Equatable {
        /// Another computer's show, joined from here: its Show Mode takes nothing from this computer.
        var isRemote: Bool
        var showMode: Bool
        var running: Bool
    }

    static func wanted(for shows: some Sequence<Show>, tick: Bool) -> ShowHold {
        let ours = shows.filter { !$0.isRemote }
        let showMode = ours.contains(where: \.showMode)
        return ShowHold(keys: showMode && tick, awake: showMode || ours.contains(where: \.running))
    }

    /// The presentation options that keep the keyboard here. AppKit throws on a combination it does not allow,
    /// which would end the app, so each of these is a whole of its own that a test applies; none is ever
    /// put together from parts while running. Force quit, log out, shut down and the Apple menu stay as they are.
    static let keyOptions: NSApplication.PresentationOptions = [
        .autoHideDock, .disableProcessSwitching, .disableHideApplication,
    ]
    /// With the screen corners off as well, which macOS 27 can do.
    @available(macOS 27.0, *)
    static let keyOptionsAndCorners: NSApplication.PresentationOptions = [
        .autoHideDock, .disableProcessSwitching, .disableHideApplication, .disableScreenCornerInteractions,
    ]

    var presentation: NSApplication.PresentationOptions {
        guard keys else { return [] }
        if #available(macOS 27.0, *) { return Self.keyOptionsAndCorners }
        return Self.keyOptions
    }

    /// Computer sleep is not this activity's: the engine holds that off, whatever the app does.
    static let activity: ProcessInfo.ActivityOptions = [.userInitiatedAllowingIdleSystemSleep, .latencyCritical]
}

/// The system the hold is asked of. The app has the real one; an `AppController` without one (a test's) leaves
/// this Mac's Dock and keys alone.
@MainActor
final class ShowHoldSystem {
    private let present: @MainActor (NSApplication.PresentationOptions) -> Void
    private let begin: @MainActor () -> NSObjectProtocol
    private let end: @MainActor (NSObjectProtocol) -> Void
    private var activity: NSObjectProtocol?
    private var hold = ShowHold()

    init(
        present: @escaping @MainActor (NSApplication.PresentationOptions) -> Void = { NSApp.presentationOptions = $0 },
        begin: @escaping @MainActor () -> NSObjectProtocol = {
            ProcessInfo.processInfo.beginActivity(options: ShowHold.activity, reason: "openLab: a show is running")
        },
        end: @escaping @MainActor (NSObjectProtocol) -> Void = { ProcessInfo.processInfo.endActivity($0) }
    ) {
        self.present = present
        self.begin = begin
        self.end = end
        // AppKit drops the options when a window leaves full screen: they are asked for again. Never taken
        // off, as this lives as long as the app.
        for name in [NSWindow.didExitFullScreenNotification, NSWindow.didEnterFullScreenNotification] {
            _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: nil) { [weak self] _ in
                MainActor.assumeIsolated { self?.presentAgain() }
            }
        }
    }

    func apply(_ wanted: ShowHold) {
        let before = hold
        hold = wanted
        if wanted.keys != before.keys { present(wanted.presentation) }
        if wanted.awake, activity == nil {
            activity = begin()
        } else if !wanted.awake, let held = activity {
            activity = nil
            end(held)
        }
    }

    private func presentAgain() {
        if hold.keys { present(hold.presentation) }
    }
}

extension AppController {
    /// Follows a workspace's Show Mode and whether a cue of it runs, from now until its window goes.
    func watchShowHold(of store: WorkspaceStore) {
        let id = ObjectIdentifier(store)
        // `$showMode` publishes before the property changes: the delivered value is used.
        let mode = store.$showMode.removeDuplicates().sink { [weak self, weak store] on in
            MainActor.assumeIsolated {
                guard let self, let store else { return }
                self.shows[id] = ShowHold.Show(isRemote: store.isRemote, showMode: on, running: self.isPlaying(store))
                self.syncShowHold()
            }
        }
        let cues = store.changes.sink { [weak self, weak store] change in
            switch change {
            case .reset, .runtime: break
            case .model, .progress, .waits, .notices: return
            }
            MainActor.assumeIsolated {
                guard let self, let store, self.shows[id] != nil else { return }
                self.shows[id]?.running = self.isPlaying(store)
                self.shows[id]?.isRemote = store.isRemote
                self.syncShowHold()
            }
        }
        showSubs[id] = [mode, cues]
    }

    func dropShowHold(of id: ObjectIdentifier) {
        showSubs[id] = nil
        shows[id] = nil
        syncShowHold()
    }

    /// Asks the system for what the open workspaces and the Preferences tick now want.
    func syncShowHold() {
        let wanted = ShowHold.wanted(for: shows.values, tick: launchPreferences.holdKeysInShowMode)
        guard wanted != showHold else { return }
        showHold = wanted
        showHoldSystem?.apply(wanted)
    }
}
