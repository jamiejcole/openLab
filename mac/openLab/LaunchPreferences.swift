// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What the app does once it is running and the engine is up (WS-08).
enum LaunchBehavior: String, CaseIterable {
    case launcher, restore, newBlank, nothing

    var titleKey: String {
        switch self {
        case .launcher: return "prefs.launch.launcher"
        case .restore: return "prefs.launch.restore"
        case .newBlank: return "prefs.launch.newBlank"
        case .nothing: return "prefs.launch.nothing"
        }
    }
}

/// The app-wide launch preference and the files that were open at the last quit. `defaults` is
/// nil in tests that do not look at it: nothing is read or written then.
struct LaunchPreferences {
    let defaults: UserDefaults?
    private static let behaviorKey = "launch-behavior"
    private static let filesKey = "launch-open-files"
    private static let askOpenCueKey = "ask-before-open-cue"
    private static let holdKeysKey = "hold-keys-in-show-mode"
    private static let tellOfUpdatesKey = "tell-of-updates"
    private static let updateDayKey = "update-last-looked-day"
    private static let updateLeftOutKey = "update-left-out"

    var behavior: LaunchBehavior {
        get { defaults?.string(forKey: Self.behaviorKey).flatMap(LaunchBehavior.init) ?? .launcher }
        nonmutating set { defaults?.set(newValue.rawValue, forKey: Self.behaviorKey) }
    }

    /// Ask before running the cue a workspace starts when it opens (QLab 5's "Prompt before running
    /// the workspace open cue"); off until chosen.
    var askBeforeOpenCue: Bool {
        get { defaults?.bool(forKey: Self.askOpenCueKey) ?? false }
        nonmutating set { defaults?.set(newValue, forKey: Self.askOpenCueKey) }
    }

    /// Keep the keyboard with openLab while a workspace is in Show Mode (`ShowHold`); on until unticked.
    var holdKeysInShowMode: Bool {
        get { defaults?.object(forKey: Self.holdKeysKey) as? Bool ?? true }
        nonmutating set { defaults?.set(newValue, forKey: Self.holdKeysKey) }
    }

    /// Look by itself for a newer openLab (`UpdateCheck`); off until chosen.
    var tellOfUpdates: Bool {
        get { defaults?.bool(forKey: Self.tellOfUpdatesKey) ?? false }
        nonmutating set { defaults?.set(newValue, forKey: Self.tellOfUpdatesKey) }
    }

    /// The day it last looked by itself, as a count of days.
    var updateDay: Int? {
        get { defaults?.object(forKey: Self.updateDayKey) as? Int }
        nonmutating set { defaults?.set(newValue, forKey: Self.updateDayKey) }
    }

    /// The version not to be told of again, nor any older one.
    var updateLeftOut: String? {
        get { defaults?.string(forKey: Self.updateLeftOutKey) }
        nonmutating set { defaults?.set(newValue, forKey: Self.updateLeftOutKey) }
    }

    /// The saved files open at the last quit, in open order.
    var openFiles: [String] {
        get { defaults?.stringArray(forKey: Self.filesKey) ?? [] }
        nonmutating set { defaults?.set(newValue, forKey: Self.filesKey) }
    }
}
