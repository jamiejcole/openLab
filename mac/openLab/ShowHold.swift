// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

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

    /// What AppKit itself sets while a window of the app is in full screen. The app's options replace those,
    /// so each set has them too there: without them the menu bar stays out of reach until full screen ends.
    static let fullScreenOptions: NSApplication.PresentationOptions = [
        .fullScreen, .autoHideMenuBar, .autoHideDock,
    ]
    static let keyOptionsInFullScreen: NSApplication.PresentationOptions = [
        .fullScreen, .autoHideMenuBar, .autoHideDock, .disableProcessSwitching, .disableHideApplication,
    ]
    @available(macOS 27.0, *)
    static let keyOptionsAndCornersInFullScreen: NSApplication.PresentationOptions = [
        .fullScreen, .autoHideMenuBar, .autoHideDock, .disableProcessSwitching, .disableHideApplication,
        .disableScreenCornerInteractions,
    ]

    func presentation(fullScreen: Bool) -> NSApplication.PresentationOptions {
        guard keys else { return fullScreen ? Self.fullScreenOptions : [] }
        if #available(macOS 27.0, *) {
            return fullScreen ? Self.keyOptionsAndCornersInFullScreen : Self.keyOptionsAndCorners
        }
        return fullScreen ? Self.keyOptionsInFullScreen : Self.keyOptions
    }

    /// Computer sleep is not this activity's: the engine holds that off, whatever the app does.
    static let activity: ProcessInfo.ActivityOptions = [.userInitiatedAllowingIdleSystemSleep, .latencyCritical]
}

/// Where the app is in full screen.
enum FullScreen {
    case nowhere
    /// On the screen now, as AppKit has it.
    case here
    /// A window is, but AppKit does not have the app in full screen: in a space that is not shown, or on its way.
    case elsewhere

    /// AppKit ignores options with `.fullScreen` while it does not have the app in full screen itself, so it is
    /// asked rather than the windows.
    @MainActor static var now: FullScreen {
        if NSApp.presentationOptions.contains(.fullScreen) { return .here }
        return NSApp.windows.contains { $0.styleMask.contains(.fullScreen) } ? .elsewhere : .nowhere
    }
}

/// The system the hold is asked of. The app has the real one; an `AppController` without one (a test's) leaves
/// this Mac's Dock and keys alone.
@MainActor
final class ShowHoldSystem {
    private let present: @MainActor (NSApplication.PresentationOptions) -> Void
    private let fullScreen: @MainActor () -> FullScreen
    private let begin: @MainActor () -> NSObjectProtocol
    private let end: @MainActor (NSObjectProtocol) -> Void
    private var activity: NSObjectProtocol?
    private var hold = ShowHold()
    /// The keys were held at some time: until then the options are AppKit's alone.
    private var hasHeldKeys = false
    private var wasFullScreen = false
    private var optionsSub: AnyCancellable?

    init(
        present: @escaping @MainActor (NSApplication.PresentationOptions) -> Void = {
            // After a change of space AppKit can have none left while the system still has some, and setting none
            // again does nothing: another set first makes it a change.
            if $0.isEmpty, !NSApp.currentSystemPresentationOptions.isEmpty { NSApp.presentationOptions = .autoHideDock }
            NSApp.presentationOptions = $0
        },
        fullScreen: @escaping @MainActor () -> FullScreen = { .now },
        begin: @escaping @MainActor () -> NSObjectProtocol = {
            ProcessInfo.processInfo.beginActivity(options: ShowHold.activity, reason: "openLab: a show is running")
        },
        end: @escaping @MainActor (NSObjectProtocol) -> Void = { ProcessInfo.processInfo.endActivity($0) }
    ) {
        self.present = present
        self.fullScreen = fullScreen
        self.begin = begin
        self.end = end
        // What is asked for as a full screen space comes up stays on until full screen ends, whatever is asked
        // for there: nothing may be then. Once it is up, or gone, or another space is shown, AppKit sets options of
        // its own, some just after telling, and ours are asked for again after that. The observers are never taken
        // off, as this lives as long as the app.
        let center = NotificationCenter.default
        _ = center.addObserver(forName: NSWindow.willEnterFullScreenNotification, object: nil, queue: nil) {
            [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.hasHeldKeys else { return }
                self.present([])
            }
        }
        let again: @Sendable (Notification) -> Void = { [weak self] _ in
            DispatchQueue.main.async { self?.presentAgain() }
        }
        for name in [NSWindow.didExitFullScreenNotification, NSWindow.didEnterFullScreenNotification] {
            _ = center.addObserver(forName: name, object: nil, queue: nil, using: again)
        }
        _ = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.activeSpaceDidChangeNotification, object: nil, queue: nil, using: again)
        // Only full screen coming or going, never what is asked for here, or each asking would lead to another.
        optionsSub = NSApp.publisher(for: \.currentSystemPresentationOptions).sink { [weak self] _ in
            DispatchQueue.main.async {
                guard let self else { return }
                let isFull = NSApp.presentationOptions.contains(.fullScreen)
                guard isFull != self.wasFullScreen else { return }
                self.wasFullScreen = isFull
                self.presentAgain()
            }
        }
    }

    func apply(_ wanted: ShowHold) {
        let before = hold
        hold = wanted
        if wanted.keys != before.keys {
            hasHeldKeys = true
            presentAgain()
        }
        if wanted.awake, activity == nil {
            activity = begin()
        } else if !wanted.awake, let held = activity {
            activity = nil
            end(held)
        }
    }

    private func presentAgain() {
        guard hasHeldKeys else { return }
        switch fullScreen() {
        case .nowhere: present(hold.presentation(fullScreen: false))
        case .here: present(hold.presentation(fullScreen: true))
        // The keys are the system's here: held, they would stay so in the full screen space (see `init`).
        case .elsewhere: present([])
        }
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
            case .model, .progress, .waits, .shownTimes, .notices: return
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
        if isShowOn { updates.showCameOn() }
        let wanted = ShowHold.wanted(for: shows.values, tick: launchPreferences.holdKeysInShowMode)
        guard wanted != showHold else { return }
        showHold = wanted
        showHoldSystem?.apply(wanted)
    }
}
