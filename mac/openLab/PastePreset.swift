// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A preset of the Paste Cue Properties sheet (ED-06; QLab 5, manual p. 154): a key that toggles a set of
/// boxes, and the choices of the sheet's Default pop-up. The list is fixed; the sheet shows only the
/// boxes its categories offer, so a preset touches only what is visible. Pure.
enum PastePreset: String, CaseIterable {
    case all, clear, previous
    case audioLevelsAndPatch, videoGeometry, fadeCurve, audioLevels, audioPatch

    /// The key that applies it (the list's left column).
    var key: String {
        switch self {
        case .all: return "a"
        case .clear: return "c"
        case .previous: return "p"
        case .audioLevelsAndPatch: return "1"
        case .videoGeometry: return "2"
        case .fadeCurve: return "3"
        case .audioLevels: return "4"
        case .audioPatch: return "5"
        }
    }

    static func forKey(_ key: String) -> PastePreset? { allCases.first { $0.key == key.lowercased() } }

    var titleKey: String { "paste.preset.\(rawValue)" }

    /// The properties a numbered preset names (every one, shown or not).
    private var named: Set<PasteProperty> {
        switch self {
        case .audioLevelsAndPatch: return [.levels, .outputPatch]
        case .videoGeometry: return [.videoGeometry]
        case .fadeCurve: return [.fadeCurve]
        case .audioLevels: return [.levels]
        case .audioPatch: return [.outputPatch]
        case .all, .clear, .previous: return []
        }
    }

    /// The boxes this preset acts on: the ones it names that the sheet shows (`visible`); all of them for
    /// "all"; the last applied set (`previous`) for "previous set", less what is not shown.
    func properties(visible: Set<PasteProperty>, previous: Set<PasteProperty>) -> Set<PasteProperty> {
        switch self {
        case .all: return visible
        case .clear: return []
        case .previous: return previous.intersection(visible)
        default: return named.intersection(visible)
        }
    }

    /// The ticks after the key: its boxes cleared when all of them are ticked, else all ticked; the
    /// other boxes are left as they are. A preset with no visible box changes nothing; "clear" clears all.
    func toggled(
        _ ticked: Set<PasteProperty>, visible: Set<PasteProperty>, previous: Set<PasteProperty>
    ) -> Set<PasteProperty> {
        if self == .clear { return [] }
        let mine = properties(visible: visible, previous: previous)
        guard !mine.isEmpty else { return ticked }
        return mine.isSubset(of: ticked) ? ticked.subtracting(mine) : ticked.union(mine)
    }

    // MARK: The Default, kept per Mac

    static let defaultKey = "PastePropertiesDefault"

    /// The stored Default; a missing or unknown value is "clear".
    static func stored(_ defaults: UserDefaults) -> PastePreset {
        defaults.string(forKey: defaultKey).flatMap(PastePreset.init(rawValue:)) ?? .clear
    }

    func store(in defaults: UserDefaults) { defaults.set(rawValue, forKey: Self.defaultKey) }
}
