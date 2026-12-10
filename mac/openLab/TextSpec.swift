// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Text cue's text and style as the app reads it from the cue's `kind` (the engine's `TextStyle`, QLab 5
/// manual pp. 222-224): what the Text tab shows, and what the Geometry tab's preview draws. The stage host
/// draws the cue's picture itself; this measures and draws the same text with the same AppKit calls so the
/// size beside the width field is the picture's.
struct TextSpec: Equatable, Sendable {
    var text = "Text"
    /// The font's PostScript name, kept as chosen where this Mac has no such font.
    var font = "Helvetica-Bold"
    var size = 72.0
    /// `#rrggbb`.
    var colour = "#ffffff"
    /// `#rrggbb`, or nil: clear, so the stage's black shows through.
    var background: String?
    var align = "centre"
    /// Pixels, or nil: as wide as the text.
    var width: Double?
    var lineSpacing = 1.0
    /// Parts of the text styled apart from the rest (core's `TextRun`s, as JSON).
    var runs: [JSONValue] = []

    /// The widest picture width the engine takes (core's `MAX_TEXT_WIDTH`).
    static let maxWidth = 10_000_000.0

    static let aligns = ["left", "centre", "justified", "right"]

    init() {}

    /// The spec a cue's `kind` holds; a missing or mistyped field is its default, as the engine reads a file.
    init(kind: JSONValue?) {
        guard let kind else { return }
        text = kind["text"]?.stringValue ?? text
        font = kind["font"]?.stringValue ?? font
        size = kind["font_size"]?.doubleValue ?? size
        colour = kind["text_colour"]?.stringValue ?? colour
        background = kind["background"]?.stringValue
        align = kind["align"]?.stringValue ?? align
        width = kind["width"]?.doubleValue
        lineSpacing = kind["line_spacing"]?.doubleValue ?? lineSpacing
        runs = kind["runs"]?.arrayValue ?? []
    }

    /// The font on this Mac, or nil where it has none (the cue is broken: `missing_font`).
    func installedFont(scale: Double = 1) -> NSFont? {
        NSFont(name: font, size: max(1, size * scale))
    }

    /// The font drawn: the chosen one, or a stand-in while this Mac lacks it (the stored name is kept).
    func drawnFont(scale: Double = 1) -> NSFont {
        installedFont(scale: scale) ?? NSFont.boldSystemFont(ofSize: max(1, size * scale))
    }

    static func nsColour(_ hex: String) -> NSColor? {
        guard hex.count == 7, hex.hasPrefix("#"), let value = UInt32(hex.dropFirst(), radix: 16) else { return nil }
        return NSColor(
            srgbRed: CGFloat((value >> 16) & 0xff) / 255, green: CGFloat((value >> 8) & 0xff) / 255,
            blue: CGFloat(value & 0xff) / 255, alpha: 1)
    }

    /// `#rrggbb` for a colour, in sRGB.
    static func hex(_ colour: NSColor) -> String {
        let c = colour.usingColorSpace(.sRGB) ?? colour
        let part = { (v: CGFloat) in Int((min(1, max(0, v)) * 255).rounded()) }
        return String(format: "#%02x%02x%02x", part(c.redComponent), part(c.greenComponent), part(c.blueComponent))
    }

    var textColour: NSColor { Self.nsColour(colour) ?? .white }
    var backgroundColour: NSColor? { background.flatMap(Self.nsColour) }

    var paragraph: NSParagraphStyle {
        let p = NSMutableParagraphStyle()
        switch align {
        case "left": p.alignment = .left
        case "right": p.alignment = .right
        case "justified": p.alignment = .justified
        default: p.alignment = .center
        }
        p.lineHeightMultiple = max(0.1, lineSpacing)
        p.lineBreakMode = .byWordWrapping
        return p
    }

    /// The attributes the text is drawn with at `scale` (the editor's preview zoom; 1 for the picture).
    func attributes(scale: Double = 1, multiple: Double? = nil) -> [NSAttributedString.Key: Any] {
        let style = (paragraph.mutableCopy() as? NSMutableParagraphStyle) ?? NSMutableParagraphStyle()
        if let multiple { style.lineHeightMultiple = CGFloat(multiple) }
        return [.font: drawnFont(scale: scale), .foregroundColor: textColour, .paragraphStyle: style]
    }

    /// The cue's own style at `scale`, which its styled parts are read against; `editor`: with its background
    /// behind the characters, as the Text tab draws it.
    func base(scale: Double = 1, editor: Bool = false, multiple: Double? = nil) -> TextBase {
        let style = (paragraph.mutableCopy() as? NSMutableParagraphStyle) ?? NSMutableParagraphStyle()
        if let multiple { style.lineHeightMultiple = CGFloat(multiple) }
        return TextBase(
            font: drawnFont(scale: scale), colour: textColour, background: editor ? backgroundColour : nil,
            scale: scale, paragraph: style)
    }

    /// The text with its styled parts, as the stage host draws it.
    func attributed(scale: Double = 1) -> NSAttributedString {
        StyledText.attributed(text, runs: runs, base: base(scale: scale))
    }

    static let options: NSString.DrawingOptions = [.usesLineFragmentOrigin, .usesFontLeading]
    /// Room offered to the layout when a size is free: far beyond any picture.
    static let unbounded: CGFloat = 1.0e7

    /// The picture's size in pixels as the stage host makes it: as wide as the width (or the text), as tall as
    /// the lines. Nil where it is empty or no stage plays it (the cue is broken: `invalid_size`).
    /// What a spacing under 1 takes off the first line's box: its glyphs would stand above the picture, so
    /// the picture is this much taller and the text is drawn this much lower (as the stage host does).
    func topPad() -> CGFloat {
        guard lineSpacing < 1 else { return 0 }
        let one = ("A" as NSString).boundingRect(
            with: CGSize(width: Self.unbounded, height: Self.unbounded), options: Self.options,
            attributes: attributes(multiple: 1))
        return ceil((1 - CGFloat(lineSpacing)) * one.height)
    }

    func pictureSize() -> CGSize? {
        let room = CGSize(width: width.map { CGFloat($0) } ?? Self.unbounded, height: Self.unbounded)
        let bounds = attributed().boundingRect(with: room, options: Self.options)
        guard bounds.width.isFinite, bounds.height.isFinite else { return nil }
        let height = max(1, ceil(bounds.height + topPad()))
        let w = width?.rounded() ?? max(1, ceil(bounds.width))
        guard w >= 1, w <= 16384, height <= 16384, w * height <= 16384 * 16384 / 4 else { return nil }
        return CGSize(width: w, height: height)
    }

    /// The picture drawn, for the Geometry tab's preview.
    func image() -> NSImage? {
        guard let size = pictureSize(), size.width * size.height <= 4_000_000 else { return nil }
        let spec = self
        return NSImage(size: size, flipped: false) { rect in
            if let back = spec.backgroundColour {
                back.setFill()
                rect.fill()
            }
            let lowered = NSRect(x: rect.minX, y: rect.minY - spec.topPad(), width: rect.width, height: rect.height)
            spec.attributed().draw(with: lowered, options: Self.options, context: nil)
            return true
        }
    }
}
