// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What Edit > Format does to the styled text being edited: with characters selected (in a cue's notes or a
/// Text cue's text), those characters (`SelectionFormat`); with none selected in a Text cue, the cue's own
/// style as a whole. The alignments are always the Text cue's whole (all its text shares one alignment,
/// QLab 5 manual p. 223), and notes have none.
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

/// The style Copy Style took, for Paste Style: a font (with its size in stored units), a colour, an underline,
/// and a Text cue's alignment when it was copied from the cue as a whole.
struct CopiedStyle {
    var font: NSFont
    var size: Double
    var colour: NSColor
    var underline = false
    var align: String?
}

@MainActor
final class TextStyleBoard {
    static let shared = TextStyleBoard()
    private(set) var copied: CopiedStyle?

    /// A Text cue's own style, copied with no characters selected.
    func copy(_ spec: TextSpec) {
        copied = CopiedStyle(font: spec.drawnFont(), size: spec.size, colour: spec.textColour, align: spec.align)
    }

    /// The style of the first selected character, `font` drawn at `scale` times its stored size.
    func copy(font: NSFont, scale: Double, colour: NSColor, underline: Bool) {
        copied = CopiedStyle(
            font: font, size: (Double(font.pointSize) / scale * 100).rounded() / 100, colour: colour,
            underline: underline)
    }

    /// The copied style as a Text cue's own fields (Paste Style with no characters selected): its font when it
    /// has a name to store, size, colour and alignment.
    var cueFields: [String: JSONValue]? {
        guard let c = copied else { return nil }
        var fields: [String: JSONValue] = [
            "font_size": .double(min(1000, max(1, c.size))), "text_colour": .string(TextSpec.hex(c.colour)),
        ]
        if !c.font.fontName.hasPrefix(".") { fields["font"] = .string(c.font.fontName) }
        if let align = c.align { fields["align"] = .string(align) }
        return fields
    }
}

extension TextSpec {
    /// The sizes Bigger and Smaller step through, as the system font panel's size list does.
    private static let sizeSteps: [Double] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 18, 24, 36, 48, 60, 72, 96, 120, 144, 192, 240, 300, 400,
        500, 600, 800, 1000,
    ]

    /// The next size up or down the list from `size` (the ends stay where they are).
    func steppedSize(bigger: Bool) -> Double { Self.steppedSize(size, bigger: bigger) }

    static func steppedSize(_ size: Double, bigger: Bool) -> Double {
        if bigger { return sizeSteps.first { $0 > size + 0.001 } ?? 1000 }
        return sizeSteps.last { $0 < size - 0.001 } ?? 1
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
