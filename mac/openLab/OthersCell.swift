// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Who else on a shared show has a row's cue selected (NET-06): a dot in the colour of each, up to three, else
/// two and how many more there are. Its tooltip and label name them all. In the list's last column, which is
/// there only while another computer is on the show (QLab 5 manual p. 329).
final class OthersCell: NSTableCellView {
    static let column = NSUserInterfaceItemIdentifier("others")
    static let width: CGFloat = 40
    static let dotSide: CGFloat = 8
    private static let step: CGFloat = 10

    /// The colours that stand for people, by their number: the show computer's first. The same in both looks
    /// and on both systems; a tenth person has the second's.
    private static let rgb: [(CGFloat, CGFloat, CGFloat)] = [
        (10, 132, 255), (255, 149, 0), (175, 82, 222), (52, 199, 89), (255, 45, 85), (90, 200, 250),
        (255, 214, 10), (162, 132, 94),
    ]

    static func colour(_ number: UInt8) -> NSColor {
        let (red, green, blue) = rgb[Int(number) % rgb.count]
        return NSColor(srgbRed: red / 255, green: green / 255, blue: blue / 255, alpha: 1)
    }

    private(set) var others: [Other] = []

    /// How many dots there are, and how many people more.
    var shown: (dots: Int, more: Int) {
        let dots = others.count > 3 ? 2 : others.count
        return (dots, others.count - dots)
    }

    init() {
        super.init(frame: .zero)
        identifier = Self.column
        setAccessibilityIdentifier("cue-selected-by")
        setAccessibilityRole(.image)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func show(_ others: [Other]) {
        self.others = others
        let said = others.isEmpty ? nil : RemoteText.selected(by: others)
        toolTip = said
        setAccessibilityElement(said != nil)
        setAccessibilityLabel(said)
        needsDisplay = true
    }

    override var backgroundStyle: NSView.BackgroundStyle { didSet { needsDisplay = true } }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        var x: CGFloat = 2
        for other in others.prefix(shown.dots) {
            let rect = NSRect(x: x, y: bounds.midY - Self.dotSide / 2, width: Self.dotSide, height: Self.dotSide)
            let dot = NSBezierPath(ovalIn: rect)
            Self.colour(other.colour).setFill()
            dot.fill()
            // On the selection's own blue the show computer's dot would not be seen.
            if backgroundStyle == .emphasized {
                NSColor.white.setStroke()
                dot.stroke()
            }
            x += Self.step
        }
        guard shown.more > 0 else { return }
        let colour: NSColor = backgroundStyle == .emphasized ? .alternateSelectedControlTextColor : .labelColor
        let text = "+\(shown.more)" as NSString
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 10), .foregroundColor: colour,
        ]
        let height = text.size(withAttributes: attributes).height
        text.draw(at: NSPoint(x: x, y: bounds.midY - height / 2), withAttributes: attributes)
    }
}

extension CueListViewController {
    /// Somebody came to the show or left it, or what others have selected changed on `cues`: the column comes
    /// or goes, and those rows are drawn again.
    func othersChanged(_ cues: Set<ModelID>) {
        let at = outlineView.column(withIdentifier: OthersCell.column)
        if store.othersHere, at < 0 {
            let column = NSTableColumn(identifier: OthersCell.column)
            column.title = ""
            column.minWidth = OthersCell.width
            column.maxWidth = OthersCell.width
            column.width = OthersCell.width
            column.resizingMask = []
            outlineView.addTableColumn(column)
        } else if !store.othersHere, at >= 0 {
            outlineView.removeTableColumn(outlineView.tableColumns[at])
        } else {
            if at >= 0, !cues.isEmpty { refresh(cues, columns: [OthersCell.column.rawValue]) }
            return
        }
        // The gap beside each column counts too: measured again, and the columns fitted.
        measuredExtra = nil
        view.needsLayout = true
    }
}
