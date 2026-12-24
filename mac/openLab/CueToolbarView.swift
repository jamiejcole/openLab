// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A group of cue-type buttons: a click acts as any segmented control's, a press that moves picks the
/// button up (`onDrag`), as QLab's toolbar buttons are dragged into the cue list.
final class CueToolbarButtons: NSSegmentedControl, NSDraggingSource {
    /// The pasteboard item for the segment pressed (nil: it adds nothing) and the picture to drag.
    var dragItem: ((Int) -> (NSPasteboardItem, NSImage)?)?
    /// A click (a press that did not move) on a segment. A momentary control reads no selected segment
    /// once its tracking ends, so a click tracked here names its segment itself.
    var onClick: ((Int) -> Void)?

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext)
        -> NSDragOperation
    { .copy }

    /// The segment under `point` (the segments are of one width).
    func segment(at point: NSPoint) -> Int? {
        guard segmentCount > 0, bounds.contains(point) else { return nil }
        return min(segmentCount - 1, Int(point.x / bounds.width * CGFloat(segmentCount)))
    }

    override func mouseDown(with event: NSEvent) {
        guard isEnabled, let window, let seg = segment(at: convert(event.locationInWindow, from: nil)),
            isEnabled(forSegment: seg), let (item, image) = dragItem?(seg)
        else { return super.mouseDown(with: event) }
        setSelected(true, forSegment: seg)
        var dragged = false
        window.trackEvents(matching: [.leftMouseDragged, .leftMouseUp], timeout: .infinity, mode: .eventTracking) {
            next, stop in
            guard let next else { return }
            if next.type == .leftMouseUp { stop.pointee = true }
            let (dx, dy) = (
                next.locationInWindow.x - event.locationInWindow.x, next.locationInWindow.y - event.locationInWindow.y
            )
            if next.type == .leftMouseDragged, dx * dx + dy * dy > 16 {
                dragged = true
                stop.pointee = true
            }
        }
        setSelected(false, forSegment: seg)
        if dragged {
            let drag = NSDraggingItem(pasteboardWriter: item)
            let at = convert(event.locationInWindow, from: nil)
            drag.setDraggingFrame(NSRect(x: at.x - 8, y: at.y - 8, width: 16, height: 16), contents: image)
            beginDraggingSession(with: [drag], event: event, source: self)
        } else {
            onClick?(seg)
        }
    }
}

/// Row of cue-type buttons in rounded segments; a click asks `onAdd` for a cue of that kind, and a
/// drag into the cue list makes one where it is dropped.
final class CueToolbarView: NSView {
    /// What a toolbar drag carries: the kind's raw value.
    static let dragType = NSPasteboard.PasteboardType("dev.openlab.new-cue-kind")

    /// The pasteboard item a drag of `group`'s `segment` button carries; nil for a button that adds nothing.
    func dragItem(group: Int, segment: Int) -> NSPasteboardItem? {
        guard Self.kinds.indices.contains(group), Self.kinds[group].indices.contains(segment),
            let kind = Self.kinds[group][segment], adds(kind)
        else { return nil }
        let item = NSPasteboardItem()
        item.setString(kind.rawValue, forType: Self.dragType)
        return item
    }

    /// QLab 5's order for the kinds openLab has: Group, Audio, Video, Fade, Network, MIDI and Timecode, then the cues
    /// that act on cues, with Wait and Memo last.
    static let groups: [[(icon: Icon, key: String)]] = [
        [(.kindGroup, "cue.type.group")],
        [(.kindAudio, "cue.type.audio"), (.kindMic, "cue.type.mic")],
        [(.kindVideo, "cue.type.video"), (.kindText, "cue.type.text")],
        [(.kindFade, "cue.type.fade")],
        [(.kindNetwork, "cue.type.network"), (.kindMidi, "cue.type.midi"), (.kindTimecode, "cue.type.timecode")],
        [
            (.kindStart, "cue.type.start"), (.kindStop, "cue.type.stop"),
            (.kindPause, "cue.type.pause"), (.kindLoad, "cue.type.load"),
            (.kindReset, "cue.type.reset"), (.kindDevamp, "cue.type.devamp"),
            (.kindGoTo, "cue.type.goto"), (.kindTarget, "cue.type.target"), (.kindArm, "cue.type.arm"),
            (.kindDisarm, "cue.type.disarm"),
            (.kindWait, "cue.type.wait"), (.kindMemo, "cue.type.memo"),
        ],
    ]

    /// The icon a button of `kind` shows (the Toolbox's rows use it too).
    static func icon(for kind: NewCueKind) -> Icon? {
        for (g, group) in kinds.enumerated() {
            if let i = group.firstIndex(where: { $0 == kind }) { return groups[g][i].icon }
        }
        return nil
    }

    /// The icons shown, for tests.
    static var icons: [Icon] { groups.flatMap { $0.map(\.icon) } }

    private(set) var segmentedControls: [CueToolbarButtons] = []
    private let stack = NSStackView()
    /// Each group's segment width as last set.
    private var segmentWidths: [CGFloat] = []

    /// The buttons share the row as QLab's do, however wide it is: from the GO button's left edge to the
    /// notes field's right (`inset` in from each end, as the GO area's row), `gap` between groups. Where it is narrower than they need, as beside the sidebar at the
    /// least window width, they shrink down to `leastSegmentWidth` so every button stays reachable. Where
    /// the regular buttons cannot be that narrow (some macOS versions keep a wider floor of their own), the
    /// small and then the mini buttons are used, whichever is the largest that fits.
    static let inset: CGFloat = 12
    static let gap: CGFloat = 14
    static let leastSegmentWidth: CGFloat = 16
    /// The width each segment is built and measured at, before the row is laid out.
    static let builtSegmentWidth: CGFloat = 34
    /// The sizes tried in turn, largest first.
    static let sizes: [NSControl.ControlSize] = [.regular, .small, .mini]

    /// What one group's control adds to its segments at a size, and the narrowest it draws a segment
    /// whatever width it is asked for, as measured on this macOS.
    struct Measure: Equatable {
        var segments: Int
        var bezel: CGFloat
        var floor: CGFloat

        /// The control's width with each segment asked to be `segment` wide.
        func width(_ segment: CGFloat) -> CGFloat { bezel + CGFloat(segments) * max(segment, floor) }
    }

    /// The groups' width, `spacing` apart, with every segment as narrow as it draws.
    static func leastTotal(_ groups: [Measure], spacing: CGFloat) -> CGFloat {
        groups.reduce(spacing * CGFloat(max(0, groups.count - 1))) { $0 + $1.width(0) }
    }

    /// The size and each group's segment width in `room` (the row less its insets), `spacing` apart: the
    /// first size of `sizes` whose least widths fit, its segments sharing the room. Where none fits, the
    /// size whose least widths are narrowest (the larger of two alike, so the buttons never get smaller
    /// for no room gained), at the least width (drawn at the floor); the row then clips what is left over.
    static func fit(room: CGFloat, spacing: CGFloat, sizes: [(NSControl.ControlSize, [Measure])])
        -> (size: NSControl.ControlSize, segments: [CGFloat])
    {
        if let (size, groups) = sizes.first(where: { leastTotal($0.1, spacing: spacing) <= room }) {
            return (size, share(room: room, spacing: spacing, groups: groups))
        }
        var best: (NSControl.ControlSize, [Measure])?
        for entry in sizes {
            if let b = best, leastTotal(entry.1, spacing: spacing) >= leastTotal(b.1, spacing: spacing) { continue }
            best = entry
        }
        guard let (size, groups) = best else { return (.regular, []) }
        return (size, groups.map { _ in leastSegmentWidth })
    }

    /// Each group's segment width when the groups, which fit at their least widths, fill `room`: every
    /// segment alike where its floor allows, the groups' edges on whole points so the row ends at the room's
    /// edge (AppKit rounds a control's width up to a whole point).
    static func share(room: CGFloat, spacing: CGFloat, groups: [Measure]) -> [CGFloat] {
        let content = room.rounded(.down) - spacing * CGFloat(max(0, groups.count - 1))
        // The common segment width: groups whose floor is wider are held at it and the rest share what is left.
        var held = Set<Int>()
        var common = leastSegmentWidth
        while true {
            let free = groups.indices.filter { !held.contains($0) }
            let used = groups.indices.reduce(CGFloat(0)) {
                $0 + (held.contains($1) ? groups[$1].width(0) : groups[$1].bezel)
            }
            let count = free.reduce(0) { $0 + groups[$1].segments }
            guard count > 0 else { break }
            common = max(leastSegmentWidth, (content - used) / CGFloat(count))
            let floored = free.filter { groups[$0].floor > common }
            if floored.isEmpty { break }
            held.formUnion(floored)
        }
        var edge: CGFloat = 0
        var placed: CGFloat = 0
        return groups.map { group in
            edge += group.width(common)
            let whole = edge.rounded() - placed
            placed += whole
            // A hair under the whole width, so a sum of thirds that lands a rounding error over it is not
            // rounded up to the next point.
            // A width asked under the floor is drawn at the floor, which the share has counted.
            let segment = (whole - group.bezel - 0.001) / CGFloat(max(1, group.segments))
            return max(segment, leastSegmentWidth)
        }
    }

    /// Each size's measures, taken once from controls built as the row's are but kept out of it, so a
    /// measure never changes the row (which would lay it out again).
    private(set) lazy var measures: [(NSControl.ControlSize, [Measure])] = Self.sizes.map { size in
        (
            size,
            Self.groups.map { group in
                let probe = NSSegmentedControl()
                Self.style(probe, group: group, size: size)
                let n = CGFloat(group.count)
                let wide = probe.fittingSize.width
                for i in 0..<group.count { probe.setWidth(Self.leastSegmentWidth, forSegment: i) }
                let narrow = probe.fittingSize.width
                let bezel = max(0, wide - n * Self.builtSegmentWidth)
                return Measure(
                    segments: group.count, bezel: bezel,
                    floor: max(Self.leastSegmentWidth, (narrow - bezel) / n))
            }
        )
    }

    override func layout() {
        if !segmentedControls.isEmpty {
            let (size, widths) = Self.fit(
                room: bounds.width - 2 * Self.inset, spacing: stack.spacing, sizes: measures)
            for control in segmentedControls where control.controlSize != size { control.controlSize = size }
            if widths != segmentWidths {
                segmentWidths = widths
                for (control, width) in zip(segmentedControls, widths) {
                    for i in 0..<control.segmentCount { control.setWidth(width, forSegment: i) }
                }
            }
        }
        super.layout()
    }

    /// Gives `control` the row's look for `group` at `size`: rounded segments, the group's icons, each
    /// segment `builtSegmentWidth` wide.
    private static func style(
        _ control: NSSegmentedControl, group: [(icon: Icon, key: String)], size: NSControl.ControlSize
    ) {
        control.segmentStyle = .texturedRounded
        control.controlSize = size
        control.segmentCount = group.count
        for (i, entry) in group.enumerated() {
            control.setImage(entry.icon.image(loc(entry.key), compact: true), forSegment: i)
            control.setWidth(builtSegmentWidth, forSegment: i)
        }
    }
    var onAdd: ((NewCueKind) -> Void)?

    /// The kind each button adds, in `groups` order.
    static let kinds: [[NewCueKind?]] = groups.map {
        $0.map { NewCueKind(rawValue: String($0.key.dropFirst("cue.type.".count))) }
    }

    /// Show Mode (SM-01): adding cues is locked.
    var isLocked = false {
        didSet { applyEnabled() }
    }

    /// A cart is shown: it holds no Group cue, so the Group button is off.
    var refusesGroup = false {
        didSet { if refusesGroup != oldValue { applyEnabled() } }
    }

    private func applyEnabled() {
        for (g, c) in segmentedControls.enumerated() {
            c.isEnabled = !isLocked && !(refusesGroup && Self.kinds[g].contains(.group))
        }
    }

    /// Whether `kind` can be added from the row now: under a sheet a screen reader's press adds nothing.
    private func adds(_ kind: NewCueKind) -> Bool {
        !isLocked && !isUnderQuestion && !(refusesGroup && kind == .group)
    }

    @objc private func clicked(_ sender: NSSegmentedControl) {
        guard let g = segmentedControls.firstIndex(where: { $0 === sender }) else { return }
        add(group: g, segment: sender.selectedSegment)
    }

    /// A click on a button; ignored while locked.
    func add(group: Int, segment: Int) {
        guard Self.kinds.indices.contains(group), Self.kinds[group].indices.contains(segment),
            let kind = Self.kinds[group][segment], adds(kind)
        else { return }
        onAdd?(kind)
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX(AX.cueToolbar)
        stack.spacing = Self.gap
        for group in Self.groups {
            let control = CueToolbarButtons()
            let groupIndex = segmentedControls.count
            control.dragItem = { [weak self, weak control] segment in
                guard let self, let item = self.dragItem(group: groupIndex, segment: segment),
                    let image = control?.image(forSegment: segment)
                else { return nil }
                return (item, image)
            }
            control.onClick = { [weak self] segment in self?.add(group: groupIndex, segment: segment) }
            control.target = self
            control.action = #selector(clicked(_:))
            Self.style(control, group: group, size: .regular)
            control.trackingMode = .momentary
            for (i, entry) in group.enumerated() {
                control.setToolTip(loc(entry.key), forSegment: i)
                control.setEnabled(Self.kinds[segmentedControls.count][i] != nil, forSegment: i)
            }
            control.setAccessibilityLabel(group.map { loc($0.key) }.joined(separator: ", "))
            segmentedControls.append(control)
            stack.addArrangedSubview(control)
        }
        stack.translatesAutoresizingMaskIntoConstraints = false
        // Where even the mini buttons do not fit (a row narrowed by a widened sidebar), the last are cut at
        // the row's edge rather than drawn over the sidebar.
        clipsToBounds = true
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Self.inset),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }
}
