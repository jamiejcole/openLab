// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The pages of the workspace settings (`id`s are the window's tab identifiers) and the categories
/// they are listed under, as in QLab 5's settings window: a list of categories on the left and the
/// pages of the chosen one on the right (UI map `settings.*`).
enum SettingsPage: String, CaseIterable {
    case general, files, display, keys, oscControls, midiControls, cueTemplates, workspaceTemplates, audio, audioInputs
    case video, videoRouting, videoDevices
    case midi, network
    case osc
    case collaboration
    case audition

    var titleKey: String {
        switch self {
        case .general: return "settings.page.general"
        case .files: return "settings.page.files"
        case .display: return "settings.page.display"
        case .keys: return "settings.page.keys"
        case .oscControls: return "settings.page.oscControls"
        case .midiControls: return "settings.page.midiControls"
        case .midi: return "settings.page.midi"
        case .cueTemplates: return "settings.page.cueTemplates"
        case .workspaceTemplates: return "settings.page.workspaceTemplates"
        case .audio: return "settings.page.audio"
        case .audioInputs: return "settings.page.audioInputs"
        case .video: return "settings.page.video"
        case .videoRouting: return "settings.page.videoRouting"
        case .videoDevices: return "settings.page.videoDevices"
        case .network: return "settings.page.network"
        case .osc: return "settings.page.osc"
        case .collaboration: return "settings.page.collaboration"
        case .audition: return "settings.page.audition"
        }
    }

    /// The whole page is about the computer the show is on, and no part of the show: another computer cannot
    /// use it.
    var isTheComputers: Bool {
        switch self {
        case .workspaceTemplates, .videoDevices, .osc, .collaboration: return true
        default: return false
        }
    }

    var category: SettingsCategory {
        switch self {
        case .general, .files, .display: return .general
        case .keys, .midiControls, .oscControls: return .controls
        case .midi: return .midi
        case .cueTemplates, .workspaceTemplates: return .templates
        case .audio, .audioInputs: return .audio
        case .video, .videoRouting, .videoDevices: return .video
        case .network, .osc: return .network
        case .collaboration: return .collaboration
        case .audition: return .audition
        }
    }
}

enum SettingsCategory: String, CaseIterable {
    case general, controls, templates, audio, video, midi, network, collaboration, audition

    var titleKey: String { "settings.category.\(rawValue)" }

    /// The category's pages, the first shown when it is picked.
    var pages: [SettingsPage] { SettingsPage.allCases.filter { $0.category == self } }
}

/// A page that sends its own edits instead of through `SettingsEdits`. The window ends the typing on it and
/// waits for its answers before Show Mode, Close and Quit, as for its own fields; it knows its panes from the
/// list of pages (`buildContent`).
@MainActor
protocol SettingsPane: AnyObject {
    /// The line that says why an entry was refused.
    var messageLabel: NSTextField { get }
    /// How many entries were refused so far, by the page or by the engine.
    var refusals: Int { get }
    /// Returns once every edit sent so far is answered.
    func answered() async
}

extension SettingsPane {
    /// For a pane whose edits go out one after another: waits for the last one, and for one sent meanwhile.
    func waitForLast(_ pending: () -> Task<Void, Never>?) async {
        while let last = pending() {
            await last.value
            if pending() == last { return }
        }
    }
}
