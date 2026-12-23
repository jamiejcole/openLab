// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// One line of the Triggers tab that shows on a single line where the tab is wide enough and breaks
/// its tail onto a second line, indented, where it is not (the inspector narrowed by the sidebar at
/// the least window).
@MainActor
final class WrappingRow {
    let view: NSStackView
    private let first = NSStackView()
    private let second = NSStackView()
    private let head: [NSView]
    private let tail: [NSView]

    /// `indent` is how far the second line starts from the left edge.
    init(head: [NSView], tail: [NSView], indent: CGFloat, spacing: CGFloat = 6) {
        self.head = head
        self.tail = tail
        for s in [first, second] {
            s.orientation = .horizontal
            s.alignment = .firstBaseline
            s.spacing = spacing
        }
        second.edgeInsets = NSEdgeInsets(top: 0, left: indent, bottom: 0, right: 0)
        view = NSStackView(views: [first, second])
        view.orientation = .vertical
        view.distribution = .fill
        view.alignment = .leading
        view.spacing = 4
        setWrapped(false)
    }

    func setWrapped(_ wrapped: Bool) {
        first.setViews(wrapped ? head : head + tail, in: .leading)
        second.setViews(wrapped ? tail : [], in: .leading)
        second.isHidden = !wrapped || tail.isEmpty
    }
}

/// The Triggers tab's two columns with a divider between them. Wide enough for every row on one
/// line they are laid out so; narrower, their rows wrap (`WrappingRow`). The width a one-line
/// layout needs is measured while it is shown, so a longer translation moves the break.
@MainActor
final class TriggersColumns: NSStackView {
    var rows: [WrappingRow] = []
    private(set) var compact = false
    /// The width there is to lay out in: what the page shows beside its scroller. The columns' own width is no
    /// measure of it: left alone they keep the width their controls ask for.
    var room: CGFloat = 0 { didSet { if room != oldValue { needsLayout = true } } }
    private var wideWidth: CGFloat = 0

    override func layout() {
        super.layout()
        if !compact { wideWidth = fittingSize.width }
        let narrow = room < wideWidth
        if narrow != compact {
            compact = narrow
            for row in rows { row.setWrapped(narrow) }
            needsLayout = true
        }
    }
}

/// The Triggers tab's page: its columns, which scroll where the tab is shorter than their rows (the least
/// window with a cart above it), with a scroller that stands there as long as there is more. Rows a little
/// higher than the tab take the page's margins, the lower first, before they scroll.
@MainActor
final class TriggersPage: NSScrollView {
    let columns: TriggersColumns

    init(columns: TriggersColumns, insets: NSEdgeInsets) {
        self.columns = columns
        super.init(frame: .zero)
        setAX("inspector-triggers-scroll")
        let page = FlippedView()
        columns.edgeInsets = NSEdgeInsets(top: 0, left: insets.left, bottom: 0, right: insets.right)
        for v in [page, columns] { v.translatesAutoresizingMaskIntoConstraints = false }
        page.addSubview(columns)
        documentView = page
        hasVerticalScroller = true
        autohidesScrollers = true
        // Seen whatever the system's scroll bar setting, as the Paste Properties sheet's.
        scrollerStyle = .legacy
        drawsBackground = false
        borderType = .noBorder
        let clip = contentView
        // The page is as wide as what is shown. Weaker than a window's hold on its own size: controls that
        // need more never widen the window.
        let wide = page.widthAnchor.constraint(equalTo: clip.widthAnchor)
        wide.priority = NSLayoutConstraint.Priority(490)
        // It fills the tab and is higher only by what its rows need.
        let tall = page.heightAnchor.constraint(equalTo: clip.heightAnchor)
        tall.priority = NSLayoutConstraint.Priority(250)
        let above = columns.topAnchor.constraint(equalTo: page.topAnchor, constant: insets.top)
        above.priority = NSLayoutConstraint.Priority(240)
        let below = page.bottomAnchor.constraint(equalTo: columns.bottomAnchor, constant: insets.bottom)
        below.priority = NSLayoutConstraint.Priority(230)
        NSLayoutConstraint.activate([
            page.topAnchor.constraint(equalTo: clip.topAnchor),
            page.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            wide,
            page.heightAnchor.constraint(greaterThanOrEqualTo: clip.heightAnchor),
            tall,
            columns.leadingAnchor.constraint(equalTo: page.leadingAnchor),
            columns.trailingAnchor.constraint(equalTo: page.trailingAnchor),
            columns.topAnchor.constraint(greaterThanOrEqualTo: page.topAnchor),
            columns.topAnchor.constraint(lessThanOrEqualTo: page.topAnchor, constant: insets.top),
            above,
            page.bottomAnchor.constraint(greaterThanOrEqualTo: columns.bottomAnchor),
            page.bottomAnchor.constraint(lessThanOrEqualTo: columns.bottomAnchor, constant: insets.bottom),
            below,
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func tile() {
        super.tile()
        columns.room = contentView.bounds.width
    }
}

/// The thin vertical rule between the columns, in the system's separator colour in either appearance.
final class SeparatorLine: NSView {
    override var wantsUpdateLayer: Bool { true }
    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
    }
    required init?(coder: NSCoder) { nil }
    override var intrinsicContentSize: NSSize { NSSize(width: 1, height: NSView.noIntrinsicMetric) }
    override func updateLayer() {
        layer?.backgroundColor = NSColor.separatorColor.cgColor
    }
    override func viewDidChangeEffectiveAppearance() { needsDisplay = true }
}
