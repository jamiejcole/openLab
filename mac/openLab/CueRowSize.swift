// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What each display size of a cue list's rows draws: the row, its text and its icons scale together
/// (QLab 5, Workspace Settings, General, Display).
extension RowSize {
    /// The row's height.
    var rowHeight: CGFloat {
        switch self {
        case .small: return 20
        case .medium: return 24
        case .large: return 34
        }
    }

    /// The text's point size.
    var fontSize: CGFloat {
        switch self {
        case .small: return 11
        case .medium: return NSFont.systemFontSize
        case .large: return 18
        }
    }

    /// How much larger than medium the icons and the first column are drawn.
    var scale: CGFloat {
        switch self {
        case .small: return 0.875
        case .medium: return 1
        case .large: return 1.5
        }
    }

    var font: NSFont { .systemFont(ofSize: fontSize) }

    /// The side of a mark in the list (16 points at medium).
    var iconSide: CGFloat { (16 * scale).rounded() }

    /// The first column's width: its marks keep their slots at every size.
    var statusWidth: CGFloat { (CueCell.statusWidth * scale).rounded() }
}
