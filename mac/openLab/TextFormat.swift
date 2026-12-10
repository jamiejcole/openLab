// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What Edit > Format does to the Text cue being edited. A Text cue holds one font, one size, one colour
/// and one alignment for all its text (docs/file-format.md `text`), so each item restyles the cue as a
/// whole, whatever range is selected; Underline has nowhere to be stored and stays off.
enum TextFormat: String, CaseIterable {
    case showFonts, bold, italic, underline, bigger, smaller, showColours, copyStyle, pasteStyle
    case alignLeft, alignCentre, alignRight

    /// The cue's `align` value of an alignment item.
    var align: String? {
        switch self {
        case .alignLeft: return "left"
        case .alignCentre: return "centre"
        case .alignRight: return "right"
        default: return nil
        }
    }

    var titleKey: String { "menu.edit.format.\(rawValue)" }
}

/// The style Copy Style took, for Paste Style: the font, size, colour and alignment of a Text cue.
@MainActor
final class TextStyleBoard {
    static let shared = TextStyleBoard()
    private(set) var style: [String: JSONValue]?

    func copy(_ spec: TextSpec) {
        style = [
            "font": .string(spec.font), "font_size": .double(spec.size), "text_colour": .string(spec.colour),
            "align": .string(spec.align),
        ]
    }
}

extension TextSpec {
    /// The sizes Bigger and Smaller step through, as the system font panel's size list does.
    private static let sizeSteps: [Double] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 18, 24, 36, 48, 60, 72, 96, 120, 144, 192, 240, 300, 400,
        500, 600, 800, 1000,
    ]

    /// The next size up or down the list from `size` (the ends stay where they are).
    func steppedSize(bigger: Bool) -> Double {
        if bigger { return Self.sizeSteps.first { $0 > size } ?? 1000 }
        return Self.sizeSteps.last { $0 < size } ?? 1
    }

    /// The font with its bold or italic trait flipped, by the family's own faces; the font itself where the
    /// family has none.
    func fontToggling(_ trait: NSFontTraitMask) -> NSFont {
        let font = drawnFont()
        let manager = NSFontManager.shared
        let has = manager.traits(of: font).contains(trait)
        return has ? manager.convert(font, toNotHaveTrait: trait) : manager.convert(font, toHaveTrait: trait)
    }
}
