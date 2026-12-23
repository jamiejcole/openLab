// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The pages of the workspace settings (`id`s are the window's tab identifiers) and the categories
/// they are listed under, as in QLab 5's settings window: a list of categories on the left and the
/// pages of the chosen one on the right (UI map `settings.*`).
enum SettingsPage: String, CaseIterable {
    case general, keys, oscControls, midiControls, cueTemplates, audio, audioInputs, video, videoRouting, videoDevices
    case midi, network
    case osc
    case collaboration

    var titleKey: String {
        switch self {
        case .general: return "settings.page.general"
        case .keys: return "settings.page.keys"
        case .oscControls: return "settings.page.oscControls"
        case .midiControls: return "settings.page.midiControls"
        case .midi: return "settings.page.midi"
        case .cueTemplates: return "settings.page.cueTemplates"
        case .audio: return "settings.page.audio"
        case .audioInputs: return "settings.page.audioInputs"
        case .video: return "settings.page.video"
        case .videoRouting: return "settings.page.videoRouting"
        case .videoDevices: return "settings.page.videoDevices"
        case .network: return "settings.page.network"
        case .osc: return "settings.page.osc"
        case .collaboration: return "settings.page.collaboration"
        }
    }

    var category: SettingsCategory {
        switch self {
        case .general: return .general
        case .keys, .midiControls, .oscControls: return .controls
        case .midi: return .midi
        case .cueTemplates: return .templates
        case .audio, .audioInputs: return .audio
        case .video, .videoRouting, .videoDevices: return .video
        case .network, .osc: return .network
        case .collaboration: return .collaboration
        }
    }
}

enum SettingsCategory: String, CaseIterable {
    case general, controls, templates, audio, video, midi, network, collaboration

    var titleKey: String { "settings.category.\(rawValue)" }

    /// The category's pages, the first shown when it is picked.
    var pages: [SettingsPage] { SettingsPage.allCases.filter { $0.category == self } }
}
