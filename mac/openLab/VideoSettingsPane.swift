// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// One stage as the Video Outputs page lists it, or one output route as the Output Routing page
/// does.
struct StageRow: Equatable {
    var id: ModelID
    var name: String
    var width: Int
    var height: Int
    /// A stage's: where its regions' routes reach on this machine, in route order (a display's
    /// name, one not connected marked, a route with no display named so); empty when no region
    /// goes to a route.
    var devices: [String] = []
    /// A route's scaling (`centre`, `fit`, `stretch`, `fill`), set in its editor.
    var scaling: String = "fill"
    /// A route's display chosen on this machine (an id `list_displays` gives), and its name then.
    var display: String?
    var displayName: String?
    /// The part of that display the route is shown on (a splitter's output); nil: the whole display.
    var partial: DisplayPart?
    /// Why the row's route (or every route of the stage) cannot be seen now, in words; nil when
    /// it is shown or shows nothing between cues.
    var warning: String?
    /// A route's alignment guides show, and their colour (`#rrggbb`; nil: not said yet).
    var guides: Bool = false
    var guideColour: String?
}

/// The Video pages of the workspace settings (VID-01, VID-12; QLab 5 manual pp. 225-234), one
/// `VideoSettingsPane` per section as QLab 5 splits them (UI map `settings.video.*`), only for what
/// openLab has:
/// - Video Outputs: the workspace's stages, one row each with a handle that drags it to another
///   place, its icon and name (typed in place), its pixel size, where its regions' output routes
///   reach (or that they go nowhere), and buttons that open its editor
///   (`StageEditorWindowController`) and its monitor window (a live copy of the stage, QLab 5
///   manual p. 157) and remove it; above them a pop-up that adds an empty stage (its editor opens)
///   or one on a route.
/// - Output Routing: the workspace's output routes, one row each with a handle that drags it to
///   another place, its name (typed in place), its size, the display it is shown on on this machine
///   (QLab 5 manual p. 232), its layout on that display (the whole of it, or one part of a display a
///   splitter presents as one: `layoutPopups`, p. 234; its scaling is in its editor), its alignment guides (a box that shows them on the
///   route's display and a swatch for their colour, p. 233), a button that opens its editor
///   (`RouteEditorController`) and one that removes it; a route that cannot be seen says why under
///   its row. Above them a
///   pop-up that adds a route (on a display, or on none) and a button that opens the Mac's
///   Displays settings.
/// - Output Devices: the displays this computer has, one row each: Device N, its name, its size in
///   pixels and its refresh rate.
/// Every control sends its edit to the engine and a page is drawn from what the engine then holds
/// (the model for the stages and routes, `video_outputs` for displays and states), so a refused
/// edit shows the old state.
@MainActor
final class VideoSettingsPane: NSObject, NSTextFieldDelegate, SettingsPane {
    /// The sections QLab 5's Video settings are split into (no Video Inputs: openLab has no camera cues).
    enum Section: Equatable { case outputs, routing, devices }

    /// A column of a section's table.
    enum Col: Equatable {
        case handle, name, size, display, layout, guides, devices, edit, monitor, remove, device, resolution, rate

        /// The key of its title (`settings.video.col.<key>`).
        var key: String {
            switch self {
            case .handle: return "handle"
            case .name: return "name"
            case .size: return "size"
            case .display: return "display"
            case .layout: return "layout"
            case .guides: return "guides"
            case .devices: return "devices"
            case .edit: return "edit"
            case .monitor: return "monitor"
            case .remove: return "remove"
            case .device: return "device"
            case .resolution: return "resolution"
            case .rate: return "rate"
            }
        }

        var width: CGFloat {
            switch self {
            case .handle: return WorkspaceSettingsWindowController.gripWidth
            case .name: return 90
            case .size: return 72
            case .display: return VideoSettingsPane.leastDisplayWidth
            case .layout: return 84  // "4 high · 4" whole in a small pop-up
            case .guides: return VideoSettingsPane.guidesWidth
            case .devices: return VideoSettingsPane.leastDisplayWidth
            case .edit: return 34
            case .monitor: return VideoSettingsPane.monitorWidth
            case .remove: return 16
            case .device: return 70
            case .resolution: return 100
            case .rate: return 80
            }
        }
    }

    /// A route's scalings, in the order its pop-ups list them (QLab 5 manual p. 233).
    static let scalings = ["centre", "fit", "stretch", "fill"]

    let section: Section
    let store: WorkspaceStore
    let view: PageStack
    /// Adds a stage (empty, or on a route) or a route (on a display, or on none).
    let addPopup = NSPopUpButton(frame: .zero, pullsDown: true)
    /// Output Routing and Output Devices: opens the Mac's Displays settings.
    let displaysButton = NSButton(title: loc("settings.video.displaysButton"), target: nil, action: nil)
    /// The table, built afresh on each draw: an `NSGridView` cannot remove a row holding merged
    /// cells (a warning line), so rows are never removed from it.
    private(set) var grid = NSGridView()
    /// The column titles, above the scrolling rows so they stay in sight.
    let header: NSGridView
    let holder = RowsHolder()
    let scroll = NSScrollView()
    /// The flexible columns' widths: what the table's width leaves after the other columns goes
    /// to the display (or devices) column first, then to the name.
    private(set) var displayWidth: CGFloat = VideoSettingsPane.leastDisplayWidth
    private(set) var nameWidth: CGFloat = Col.name.width
    private var wideWidths: [NSLayoutConstraint] = []
    /// Each name cell's width constraint and what the cell holds beside it (a route's icon).
    private var nameWidths: [(NSLayoutConstraint, CGFloat)] = []
    /// Counts edits tried, so an older edit's answer does not overwrite a newer one's reason.
    private var attempt = 0
    let emptyLabel: NSTextField
    let noVideoLabel = NSTextField(wrappingLabelWithString: loc("settings.video.noVideo"))
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    /// The rows as last drawn; the controls find their stage or route here by their tag.
    private(set) var shown: [StageRow]?
    private(set) var displays: [StageDisplay] = []
    /// The add pop-up's items as last drawn.
    private var shownAddItems: [String] = []
    private(set) var nameFields: [NSTextField] = []
    private(set) var sizeLabels: [NSTextField] = []
    private(set) var deviceCells: [NSTextField] = []
    private(set) var displayPopups: [NSPopUpButton] = []
    /// Routes just added whose display is still being chosen (the add is two requests: the route,
    /// then its display on this Mac), each with the display awaited: the row says nothing of a missing
    /// display until the engine reports the route on that display, so no warning flashes under a new
    /// route, not even from the state the engine pushed before the choice.
    private var settling: [ModelID: String] = [:]
    /// Whether a route just added still waits for the engine to report its display.
    var isSettling: Bool { !settling.isEmpty }

    /// Output Routing: each route's layout pop-up, which lays it out on the whole display or on a
    /// part of it. A pull-down whose title is the layout now; its items are the layouts.
    private(set) var layoutPopups: [NSPopUpButton] = []
    /// Output Routing: each route's guides box and colour swatch.
    private(set) var guideChecks: [NSButton] = []
    private(set) var guideSwatches: [GuideSwatch] = []
    /// The route whose guide colour the colour panel is picking now, if any.
    private(set) var pickingColourFor: ModelID?
    /// The colour picked last that is not yet sent, and whether a send is under way: the panel
    /// sends a colour for each step of a drag, and only the newest goes to the engine.
    private var colourWanted: (ModelID, String)?
    private var colourSending = false
    private(set) var handles: [PatchGripView] = []
    private(set) var editButtons: [NSButton] = []
    private(set) var monitorButtons: [NSButton] = []
    private(set) var removeButtons: [NSButton] = []
    private(set) var warningLabels: [NSTextField] = []
    /// The Output Devices rows: each display's number, name, size and refresh rate.
    private(set) var deviceLabels: [[NSTextField]] = []
    /// The line drawn where a dragged row would go.
    let dropLine = NSBox()
    /// The selected row (Video Outputs and Output Routing): a click on a row's background or a
    /// row just added selects it; drawn as a highlight behind the row (`selectionBox`).
    private(set) var selectedRow: ModelID?
    let selectionBox = NSBox()
    private var subs: [AnyCancellable] = []
    /// Edits on their way to the engine, one after another.
    private var commits: Task<Void, Never>?
    private(set) var refusals = 0

    /// Opens a stage's or a route's editor (the settings window owns them).
    var onEditStage: ((ModelID) -> Void)?
    var onEditRoute: ((ModelID) -> Void)?
    /// Makes the grip at the head of a row (the settings window gives it, so a stage or route also goes to a
    /// Finder folder or another workspace as a patch does); nil: a grip that only moves the row.
    var makeGrip: ((PatchKind, ModelID, Int) -> PatchGripView)?
    /// Opens a URL outside the app (the Displays settings); tests give their own.
    var openURL: (URL) -> Void = { NSWorkspace.shared.open($0) }
    /// Opens the add pop-up's menu, as Command-N on the page does (tests give their own: a menu
    /// opened by code waits for real input).
    var openAddMenu: ((NSPopUpButton) -> Void)?

    static let id = "settings-video"
    /// macOS's Displays settings.
    static let displaysSettings = URL(string: "x-apple.systempreferences:com.apple.preference.displays")

    /// The columns of `section`'s table, left to right.
    static func columns(of section: Section) -> [Col] {
        switch section {
        case .outputs: return [.handle, .name, .size, .devices, .edit, .monitor, .remove]
        case .routing: return [.handle, .name, .size, .display, .layout, .guides, .edit, .remove]
        case .devices: return [.device, .name, .resolution, .rate]
        }
    }

    var cols: [Col] { Self.columns(of: section) }
    /// Greys what another computer's show does not allow.
    private let remoteLock = RemoteLock()

    init(store: WorkspaceStore, section: Section = .outputs) {
        self.store = store
        self.section = section
        view = PageStack()
        header = Self.makeGrid(rows: false, cols: Self.columns(of: section))
        emptyLabel = NSTextField(
            labelWithString: loc(
                section == .devices
                    ? "settings.video.noDisplays"
                    : section == .routing ? "settings.video.noRoutes" : "settings.video.none"))
        super.init()
        build()
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        subs.append(
            store.$videoOutputs.sink { [weak self] outputs in
                guard let self else { return }
                settling = settling.filter { id, display in
                    outputs.video != false && outputs.route(id)?.mapping?.display != display
                }
                renderSoon()
            })
        subs.append(store.rightsChanged.sink { [weak self] _ in self?.renderSoon() })
        scroll.contentView.postsFrameChangedNotifications = true
        NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll.contentView)
            .sink { [weak self] _ in MainActor.assumeIsolated { self?.fitColumns() } }
            .store(in: &subs)
        render()
    }

    /// Reads the displays and states again; the page then follows the engine's pushes.
    func refresh() async {
        await store.refreshVideoOutputs()
        render()
    }

    // MARK: Building

    /// The monitor button's column.
    nonisolated static let monitorWidth: CGFloat = 56
    /// The guides column: a small box with its title and the colour swatch beside it.
    nonisolated static let guidesWidth: CGFloat = 78
    nonisolated static let leastDisplayWidth: CGFloat = 120
    static let mostDisplayWidth: CGFloat = 260
    /// The name column takes what is over `comfortDisplay`, up to this, before the display column grows on.
    static let comfortName: CGFloat = 90
    /// A virtual display's name with its size, whole.
    static let comfortDisplay: CGFloat = 168
    static let columnSpacing: CGFloat = 5
    /// Between the table's edge and its rows.
    static let inset: CGFloat = 6
    /// A route's icon and the gap after it, in its name cell.
    static let iconRoom: CGFloat = 20

    private func build() {
        addPopup.setAX(
            Self.id + "-add", label: loc(section == .routing ? "settings.video.newRoute" : "settings.video.add"))
        addPopup.controlSize = .small
        addPopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        addPopup.target = self
        addPopup.action = #selector(addChosen(_:))
        addPopup.setContentHuggingPriority(.required, for: .horizontal)
        displaysButton.setAX(Self.id + "-displays-settings")
        displaysButton.controlSize = .small
        displaysButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        displaysButton.bezelStyle = .rounded
        displaysButton.toolTip = loc("settings.video.displaysButton.tip")
        displaysButton.target = self
        displaysButton.action = #selector(displaysClicked)
        // One line, as the page's caption; cut with an ellipsis in a narrow window, whole in its tip.
        // Only Video Outputs says what a stage and a route are.
        let note = NSTextField(labelWithString: section == .outputs ? loc("settings.video.note.\(noteKey)") : "")
        note.font = .systemFont(ofSize: 11)
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        note.toolTip = note.stringValue
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        note.setAX("\(Self.id)-\(noteKey)-note")
        var topViews: [NSView] = section == .outputs ? [addPopup, note] : section == .routing ? [addPopup] : []
        if section != .outputs {
            let spring = NSView()
            spring.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            topViews += [spring, displaysButton]
        }
        let top = NSStackView(views: topViews)
        top.orientation = .horizontal
        top.spacing = 12
        noVideoLabel.textColor = .systemOrange
        noVideoLabel.setAX(Self.id + "-no-video")
        emptyLabel.textColor = .secondaryLabelColor
        emptyLabel.setAX(Self.id + "-empty")
        messageLabel.textColor = .systemRed
        messageLabel.setAX(Self.id + "-message")

        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.borderType = .bezelBorder
        holder.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = holder
        install(Self.makeGrid(rows: true, cols: cols))
        dropLine.boxType = .custom
        dropLine.fillColor = .controlAccentColor
        dropLine.borderWidth = 0
        dropLine.isHidden = true
        selectionBox.boxType = .custom
        selectionBox.fillColor = .unemphasizedSelectedContentBackgroundColor
        selectionBox.borderWidth = 0
        selectionBox.cornerRadius = 4
        selectionBox.isHidden = true
        selectionBox.setAX(Self.id + "-selection")
        holder.onPress = { [weak self] point in self?.rowsPressed(at: point) }
        holder.onLayout = { [weak self] in self?.drawSelection() }
        NSLayoutConstraint.activate([
            holder.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            holder.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            holder.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            scroll.widthAnchor.constraint(greaterThanOrEqualToConstant: 300),
            scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 160),
        ])
        scroll.setAX(Self.id + "-table", label: loc("settings.tab.video"))

        // The titles sit above the table's border, lined up with its columns.
        let titles = NSView()
        header.translatesAutoresizingMaskIntoConstraints = false
        titles.addSubview(header)
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: titles.topAnchor),
            header.bottomAnchor.constraint(equalTo: titles.bottomAnchor),
            header.leadingAnchor.constraint(equalTo: titles.leadingAnchor, constant: Self.inset + 1),
        ])
        for v in [top, noVideoLabel, titles, scroll, emptyLabel, messageLabel] as [NSView] {
            view.addArrangedSubview(v)
        }
        view.orientation = .vertical
        view.alignment = .leading
        view.distribution = .fill
        view.spacing = 10
        view.setCustomSpacing(4, after: titles)
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        // The table takes the page's width; the display column takes what the others leave.
        scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor).isActive = true
        titles.trailingAnchor.constraint(equalTo: view.trailingAnchor).isActive = true
        top.trailingAnchor.constraint(equalTo: view.trailingAnchor).isActive = true
        view.setAX(section == .outputs ? Self.id : "\(Self.id)-\(noteKey)")
        // Command-N on the page opens its add pop-up (QLab 5 manual pp. 226, 233).
        if section != .devices {
            view.onCommandN = { [weak self] in
                guard let self, self.addPopup.isEnabled else { return false }
                if let open = self.openAddMenu { open(self.addPopup) } else { self.addPopup.performClick(nil) }
                return true
            }
        }
    }

    /// The section's name in identifiers and the key of its note.
    private var noteKey: String {
        switch section {
        case .outputs: return "outputs"
        case .routing: return "routing"
        case .devices: return "devices"
        }
    }

    /// The column titles (`rows` false), or an empty table for the rows, with the column sizes.
    private static func makeGrid(rows: Bool, cols: [Col]) -> NSGridView {
        let grid: NSGridView
        if rows {
            grid = NSGridView(numberOfColumns: cols.count, rows: 0)
        } else {
            let titles = cols.map { col -> NSView in
                let label = NSTextField(labelWithString: loc("settings.video.col.\(col.key)"))
                label.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
                return label
            }
            grid = NSGridView(views: [titles])
        }
        grid.rowSpacing = 6
        grid.columnSpacing = columnSpacing
        for (c, col) in cols.enumerated() {
            grid.column(at: c).width = col.width
            if [.edit, .monitor, .remove, .handle].contains(col) { grid.column(at: c).xPlacement = .center }
        }
        grid.yPlacement = .center
        return grid
    }

    /// The table's second flexible column after the name: the display choice, or the displays a
    /// stage reaches.
    private var wideIndex: Int? { cols.firstIndex { $0 == .display || $0 == .devices } }

    /// The name's column: the table's first flexible one.
    private var nameIndex: Int { cols.firstIndex { $0 == .name } ?? 0 }

    /// The name column's least width: a route's (icon and a short name) gives up a little to the
    /// display beside it, so a display's name reads whole at the window's least size.
    private var leastName: CGFloat { section == .routing ? 74 : Col.name.width }

    /// Shares what the table's width leaves after the fixed columns, in the titles and the rows alike:
    /// the display column up to `comfortDisplay`, the name up to `comfortName`, then the display column (so a display's name and "not connected"
    /// read whole) up to its most, then the name again.
    func fitColumns() {
        let wide = wideIndex
        let nameIndex = nameIndex
        let fixed = cols.enumerated().filter { $0.offset != nameIndex && $0.offset != wide }
            .reduce(0) { $0 + $1.element.width }
        let spare =
            (scroll.contentView.bounds.width - 2 * Self.inset - fixed
            - Self.columnSpacing * CGFloat(cols.count - 1)).rounded(.down)
        let display: CGFloat
        let name: CGFloat
        if wide != nil {
            let kept = max(leastName, min(Self.comfortName, spare - Self.comfortDisplay))
            display = min(Self.mostDisplayWidth, max(Self.leastDisplayWidth, spare - kept))
            // The name takes all the rest, so a wide window shows a long name whole.
            name = max(leastName, spare - display)
        } else {
            display = Self.leastDisplayWidth
            name = max(leastName, spare)
        }
        displayWidth = display
        nameWidth = name
        for g in [header, grid] {
            g.column(at: nameIndex).width = name
            if let wide { g.column(at: wide).width = display }
        }
        for c in wideWidths { c.constant = display }
        for (c, beside) in nameWidths { c.constant = name - beside }
        drawSelection()
    }

    /// Puts `new` in the old table's place (the old one goes with every view it holds).
    private func install(_ new: NSGridView) {
        grid.removeFromSuperview()
        grid = new
        new.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(new, positioned: .below, relativeTo: nil)
        NSLayoutConstraint.activate([
            new.topAnchor.constraint(equalTo: holder.topAnchor, constant: Self.inset),
            new.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: Self.inset),
            new.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -Self.inset),
        ])
        // Not required: the columns are fitted to the page's width, and a table that is
        // momentarily wider must not hold the window wide (nor outweigh the page's own sizing).
        let trailing = new.trailingAnchor.constraint(lessThanOrEqualTo: holder.trailingAnchor, constant: -Self.inset)
        trailing.priority = NSLayoutConstraint.Priority(250)
        trailing.isActive = true
    }

    // MARK: Drawing

    /// The stages (Video Outputs) or routes (Output Routing) as the engine has them, a route with
    /// its display on this machine and its state, a stage with the displays it reaches.
    func rows() -> [StageRow] {
        let outputs = store.videoOutputs
        let routes = store.model?.routes ?? []
        if section == .routing {
            return routes.map { r in
                let entry = outputs.route(r.id)
                return StageRow(
                    id: r.id, name: r.raw["name"]?.stringValue ?? "", width: Int(r.raw["width"]?.doubleValue ?? 0),
                    height: Int(r.raw["height"]?.doubleValue ?? 0),
                    scaling: r.raw["scaling"]?.stringValue ?? "fill",
                    display: entry?.mapping?.display, displayName: entry?.mapping?.name,
                    partial: entry?.mapping?.partial,
                    // A route with no display shows none in its pop-up and draws no line under its
                    // row (the Warnings page says it); a display that went missing or failed does.
                    warning: settling[r.id] != nil ? nil : entry?.state.flatMap(Self.rowWarning),
                    guides: entry?.guides ?? false, guideColour: entry?.guideColour)
            }
        }
        return (store.model?.stages ?? []).map { s in
            let raw = s.raw
            let devices = Self.destinations(of: s, routes: routes, outputs: outputs)
            // A stage whose regions go to routes none of which shows here warns; one whose regions
            // go nowhere says so in its destinations instead (QLab 5 does the same).
            let shownHere = !Self.devices(of: s, routes: routes, outputs: outputs).isEmpty
            return StageRow(
                id: s.id, name: raw["name"]?.stringValue ?? "", width: Int(raw["width"]?.doubleValue ?? 0),
                height: Int(raw["height"]?.doubleValue ?? 0), devices: devices,
                warning: devices.isEmpty || shownHere ? nil : loc("settings.video.warn.stageNoDisplay"))
        }
    }

    /// The displays `stage` reaches through its regions' routes on this machine, in route order,
    /// each once: a display not connected now is named as missing.
    static func devices(of stage: ModelObject, routes: [ModelObject], outputs: VideoOutputs) -> [String] {
        let used = Set(
            (stage.raw["regions"]?.arrayValue ?? []).compactMap { $0["route"]?.stringValue })
        var names: [String] = []
        var seen: Set<String> = []
        for route in routes where used.contains(route.id.raw) {
            guard let mapping = outputs.route(route.id)?.mapping, seen.insert(mapping.display).inserted else {
                continue
            }
            if let d = outputs.displays.first(where: { $0.id == mapping.display }) {
                names.append(d.name)
            } else {
                names.append(String(format: loc("settings.video.displayAbsent"), mapping.name))
            }
        }
        return names
    }

    /// Where `stage`'s regions go on this machine, in route order, each once: a route's display by
    /// its name (one not connected marked so), or the route named with no display here. Empty when
    /// no region goes to a route of the workspace.
    static func destinations(of stage: ModelObject, routes: [ModelObject], outputs: VideoOutputs) -> [String] {
        let used = Set((stage.raw["regions"]?.arrayValue ?? []).compactMap { $0["route"]?.stringValue })
        var names: [String] = []
        for route in routes where used.contains(route.id.raw) {
            let name: String
            if let mapping = outputs.route(route.id)?.mapping {
                name =
                    outputs.displays.first { $0.id == mapping.display }?.name
                    ?? String(format: loc("settings.video.displayAbsent"), mapping.name)
            } else {
                name = String(format: loc("video.route.noDisplayNamed"), route.raw["name"]?.stringValue ?? "")
            }
            if !names.contains(name) { names.append(name) }
        }
        return names
    }

    /// A route as the region and cue pop-ups name it: its name, then in brackets its display here
    /// (or that it has none, or that it is not connected) and its rotation when turned, e.g.
    /// "Output 2 (Projector, 90°)".
    static func routeTitle(_ route: ModelObject, outputs: VideoOutputs) -> String {
        var parts: [String] = []
        if let mapping = outputs.route(route.id)?.mapping {
            parts.append(
                outputs.displays.first { $0.id == mapping.display }?.name
                    ?? String(format: loc("settings.video.displayAbsent"), mapping.name))
        } else {
            parts.append(loc("video.route.noDisplay"))
        }
        let rotation = Int(route.raw["rotation"]?.doubleValue ?? 0)
        if rotation != 0 { parts.append(String(format: loc("routeEditor.degrees"), rotation)) }
        return String(
            format: loc("video.route.title"), route.raw["name"]?.stringValue ?? "", parts.joined(separator: ", "))
    }

    /// A stage as the cue's stage pop-up names it: its name, then in brackets where it goes (its
    /// destinations), or that it goes nowhere.
    static func stageTitle(_ stage: ModelObject, routes: [ModelObject], outputs: VideoOutputs) -> String {
        let goes = destinations(of: stage, routes: routes, outputs: outputs)
        return String(
            format: loc("video.route.title"), stage.raw["name"]?.stringValue ?? "",
            goes.isEmpty ? loc("video.stage.noOutputs") : goes.joined(separator: ", "))
    }

    /// The line under a route's row: a display that went missing or failed; none for a route
    /// without a display, whose pop-up already says so.
    static func rowWarning(_ state: RouteState) -> String? {
        state.state == "no_display" ? nil : warning(state)
    }

    /// What a route's state says to the operator; nil for a route that is fine.
    static func warning(_ state: RouteState) -> String? {
        switch state.state {
        case "no_display": return loc("settings.video.warn.noDisplay")
        case "display_missing": return loc("settings.video.warn.missing")
        case "failed": return String(format: loc("settings.video.warn.failed"), state.reason ?? "")
        default: return nil
        }
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    /// Every field typed in.
    private var textFields: [NSTextField] { nameFields }

    /// Whether a name is being typed in.
    var typing: Bool { textFields.contains { $0.currentEditor() != nil } }

    /// Ends the typing in a name field, which commits it (before what the operator clicked next).
    /// True when typing ended: that edit's reason, if refused, must stand.
    @discardableResult
    private func endTyping() -> Bool {
        guard typing else { return false }
        view.window?.makeFirstResponder(nil)
        return true
    }

    /// Draws the page: always what the workspace and the engine hold now, while a name is typed
    /// in too. That field is drawn again with what was typed and the caret where it was (unless
    /// its row is gone); nothing typed is committed by the redraw.
    func render(forced: Bool = false) {
        remoteLock.lift(store)
        defer {
            let theirs: [[NSControl]] = [
                monitorButtons, displayPopups, layoutPopups, guideChecks, [displaysButton],
            ]
            remoteLock.put(
                store, over: view, theirs: theirs.flatMap { $0 }, open: editButtons, whole: section == .devices)
            for handle in handles { handle.isEnabled = store.model != nil && store.editRefusal == nil }
        }
        let rows = rows()
        let list = store.videoOutputs.displays
        let enabled = store.model != nil
        renderAddPopup(enabled: enabled, displays: list)
        noVideoLabel.isHidden = store.videoOutputs.video != false
        emptyLabel.isHidden = section == .devices ? !list.isEmpty : !rows.isEmpty
        if !forced, shown == rows, displays == list { return }
        let resume = typedIn()
        // The old fields leave the window with the table: their end of editing is not an edit.
        for field in textFields { field.delegate = nil }
        shown = rows
        displays = list
        wideWidths = []
        nameWidths = []
        let grid = Self.makeGrid(rows: true, cols: cols)
        deviceLabels = []
        nameFields = []
        sizeLabels = []
        deviceCells = []
        displayPopups = []
        layoutPopups = []
        guideChecks = []
        guideSwatches = []
        handles = []
        editButtons = []
        monitorButtons = []
        removeButtons = []
        warningLabels = []
        func addWarning(_ row: StageRow, _ n: Int) {
            let warning = NSTextField(wrappingLabelWithString: row.warning ?? "")
            warning.textColor = .systemOrange
            // A selectable label takes the press; the line is part of its row's block.
            warning.isSelectable = false
            warning.font = .systemFont(ofSize: 11)
            warning.setAX("\(Self.id)-warning-\(n)")
            warningLabels.append(warning)
            if row.warning != nil {
                let r = grid.addRow(with: [warning])
                r.mergeCells(in: NSRange(location: 0, length: cols.count))
                // Under the row from its start, whatever the first column's own placement.
                grid.cell(for: warning)?.xPlacement = .leading
            }
        }
        if section == .devices {
            for (i, d) in list.enumerated() {
                let texts = Self.deviceTexts(number: i + 1, display: d)
                let number = Self.cellLabel(texts[0], key: "number", n: i + 1)
                let name = Self.cellLabel(texts[1], key: "name", n: i + 1)
                nameWidths.append((Self.widthConstraint(of: name, nameWidth), 0))
                let size = Self.cellLabel(texts[2], key: "resolution", n: i + 1)
                let rate = Self.cellLabel(texts[3], key: "rate", n: i + 1)
                grid.addRow(with: [number, name, size, rate])
                deviceLabels.append([number, name, size, rate])
            }
        }
        for (i, row) in (section == .devices ? [] : rows).enumerated() {
            let n = i + 1
            let name = nameField(row, tag: i, enabled: enabled)
            let size = Self.cellLabel(
                String(format: loc("settings.video.resolution"), String(row.width), String(row.height)),
                key: "size", n: n)
            sizeLabels.append(size)
            let edit = smallButton(loc("settings.video.edit"), action: #selector(editClicked(_:)), tag: i)
            edit.isEnabled = enabled
            edit.setAX("\(Self.id)-edit-\(n)", label: String(format: loc("settings.video.edit.ax"), row.name))
            edit.toolTip = String(format: loc("settings.video.edit.ax"), row.name)
            editButtons.append(edit)
            let remove = NSButton(title: "", target: self, action: #selector(removeClicked(_:)))
            remove.image = Icon.fieldClear.image(loc("settings.video.remove"), compact: true)
            remove.isBordered = false
            remove.imagePosition = .imageOnly
            remove.tag = i
            remove.isEnabled = enabled
            remove.setAX("\(Self.id)-remove-\(n)", label: "\(loc("settings.video.remove")) \(row.name)")
            removeButtons.append(remove)
            // One grip per row: a drag inside the window moves the row, one out of it copies it.
            let kind: PatchKind = section == .routing ? .route : .stage
            let handle = makeGrip?(kind, row.id, n) ?? PatchGripView(kind: kind)
            if makeGrip == nil { handle.setAX("\(Self.id)-handle-\(n)") }
            handle.setAccessibilityLabel(String(format: loc("settings.video.handle.ax"), row.name))
            handle.tag = i
            handle.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
            handle.isEnabled = enabled
            handle.onDrag = { [weak self] handle, point in self?.dragged(handle, to: point) }
            handle.onDrop = { [weak self] handle, point in self?.dropped(handle, at: point) }
            handle.onLeave = { [weak self] in self?.dropLine.isHidden = true }
            handles.append(handle)
            let icon = NSImageView(
                image: section == .routing
                    ? Icon.videoRoute.image(loc("settings.video.routeIcon"))
                    : Icon.videoStage.image(loc("settings.video.stageIcon")))
            icon.contentTintColor = .secondaryLabelColor
            icon.setContentHuggingPriority(.required, for: .horizontal)
            icon.setAX("\(Self.id)-icon-\(n)")
            let cell = NSStackView(views: [icon, name])
            cell.orientation = .horizontal
            cell.spacing = Self.iconRoom - 16
            nameWidths.append((Self.widthConstraint(of: name, nameWidth - Self.iconRoom), Self.iconRoom))
            if section == .routing {
                let popup = displayPopup(row, tag: i, enabled: enabled)
                popup.setAX("\(Self.id)-display-\(n)", label: "\(row.name), \(loc("settings.video.col.display"))")
                displayPopups.append(popup)
                let layout = layoutPopup(row, tag: i, enabled: enabled)
                layout.setAX("\(Self.id)-layout-\(n)", label: "\(row.name), \(loc("settings.video.col.layout"))")
                layoutPopups.append(layout)
                let guides = guidesCell(row, tag: i, enabled: enabled)
                grid.addRow(with: [handle, cell, size, popup, layout, guides, edit, remove])
            } else {
                let devices = Self.cellLabel(
                    row.devices.isEmpty ? loc("settings.video.noDestinations") : row.devices.joined(separator: ", "),
                    key: "devices", n: n)
                if row.devices.isEmpty { devices.textColor = .secondaryLabelColor }
                wideWidths.append(Self.widthConstraint(of: devices, displayWidth))
                deviceCells.append(devices)
                let monitor = smallButton(loc("settings.video.monitor"), action: #selector(monitorClicked(_:)), tag: i)
                monitor.isEnabled = enabled && store.videoOutputs.video != false
                monitor.toolTip = loc("settings.video.monitor.tip")
                monitor.setAX("\(Self.id)-monitor-\(n)", label: "\(row.name), \(loc("settings.video.monitor.ax"))")
                monitorButtons.append(monitor)
                grid.addRow(with: [handle, cell, size, devices, edit, monitor, remove])
            }
            nameFields.append(name)
            addWarning(row, n)
        }
        install(grid)
        holder.addSubview(dropLine)
        dropLine.isHidden = true
        fitColumns()
        grid.layoutSubtreeIfNeeded()
        drawSelection()
        if let resume { self.resume(resume) }
    }

    /// The add pop-up's items: an empty stage and a stage on each route (Video Outputs), or a
    /// route on each display and one on none (Output Routing). Rebuilt only when they change, so
    /// an open menu is not pulled from under the operator.
    private func renderAddPopup(enabled: Bool, displays: [StageDisplay]) {
        addPopup.isEnabled = enabled
        guard section != .devices else { return }
        var items: [(String, String?, Bool)] = []  // title, represented object, enabled
        if section == .outputs {
            items.append((loc("settings.video.addEmpty"), "", true))
            let routes = store.model?.routes ?? []
            if !routes.isEmpty {
                items.append(("-", nil, false))
                items.append((loc("settings.video.addOnRouteHeader"), nil, false))
            }
            for r in routes {
                items.append(("   " + Self.routeTitle(r, outputs: store.videoOutputs), r.id.raw, true))
            }
        } else {
            if !displays.isEmpty { items.append((loc("settings.video.addRouteWith"), nil, false)) }
            for d in displays {
                items.append(
                    (
                        "   " + String(format: loc("settings.video.displayItem"), d.name, d.width, d.height), d.id,
                        true
                    ))
            }
            if !displays.isEmpty { items.append(("-", nil, false)) }
            items.append((loc("settings.video.addRouteNone"), "", true))
        }
        let key = items.map { "\($0.0)\u{0}\($0.1 ?? "\u{1}")" }
        guard key != shownAddItems else { return }
        shownAddItems = key
        let menu = NSMenu()
        menu.autoenablesItems = false
        // The title names its key, Command-N on the page, as QLab 5's does.
        let title = NSMenuItem(
            title: loc(section == .routing ? "settings.video.newRoute.key" : "settings.video.add.key"), action: nil,
            keyEquivalent: "")
        menu.addItem(title)
        for (text, object, on) in items {
            if text == "-" {
                menu.addItem(.separator())
                continue
            }
            let item = NSMenuItem(title: text, action: nil, keyEquivalent: "")
            item.representedObject = object
            item.isEnabled = on
            menu.addItem(item)
        }
        addPopup.menu = menu
    }

    /// A name typed in place.
    private func nameField(_ row: StageRow, tag: Int, enabled: Bool) -> NSTextField {
        let name = NSTextField(string: row.name)
        name.controlSize = .small
        name.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        name.usesSingleLineMode = true
        name.lineBreakMode = .byTruncatingTail
        name.cell?.truncatesLastVisibleLine = true
        name.toolTip = row.name
        name.isEditable = enabled
        name.delegate = self
        name.tag = tag
        name.identifier = NSUserInterfaceItemIdentifier(TypedField.name.rawValue)
        name.setAX("\(Self.id)-name-\(tag + 1)", label: "\(row.name), \(loc("settings.video.col.name"))")
        return name
    }

    private func smallButton(_ title: String, action: Selector, tag: Int) -> NSButton {
        let button = NSButton(title: title, target: self, action: action)
        button.controlSize = .small
        button.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        button.bezelStyle = .rounded
        button.tag = tag
        return button
    }

    /// A read-only cell: one line, cut at the end, its whole text in the tooltip.
    private static func cellLabel(_ text: String, key: String, n: Int) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        label.lineBreakMode = .byTruncatingTail
        label.toolTip = text
        label.setAX("\(id)-\(key)-\(n)", label: text)
        return label
    }

    /// Holds `view` at `width`, to move with the table's columns.
    private static func widthConstraint(of view: NSView, _ width: CGFloat) -> NSLayoutConstraint {
        view.translatesAutoresizingMaskIntoConstraints = false
        let c = view.widthAnchor.constraint(equalToConstant: width)
        c.isActive = true
        return c
    }

    /// What an Output Devices row shows for the display numbered `number`: "Device N:", its name,
    /// its size in pixels and its refresh rate (empty when the stage host did not know it).
    static func deviceTexts(number: Int, display d: StageDisplay) -> [String] {
        [
            String(format: loc("settings.video.deviceNumber"), number),
            d.name,
            String(format: loc("settings.video.resolution"), String(d.width), String(d.height)),
            d.fps > 0 ? String(format: loc("settings.video.rate"), d.fps) : "",
        ]
    }

    /// The fields typed in place, by their identifier.
    enum TypedField: String { case name }

    /// The field being typed in: its row, the text so far and the selection.
    private struct Typed {
        var row: ModelID
        var text: String?
        var selection: NSRange
    }

    /// The field holding the caret, and what was typed in it: nil text when it holds what the
    /// page last drew there (a value already committed, as after Return), so a redraw shows the
    /// workspace's value (an undo's, another client's), never a stale one a later click would send.
    private func typedIn() -> Typed? {
        guard let field = textFields.first(where: { $0.currentEditor() != nil }),
            let editor = field.currentEditor(), let row = row(field.tag)
        else { return nil }
        let typed = editor.string == row.name ? nil : editor.string
        return Typed(row: row.id, text: typed, selection: editor.selectedRange)
    }

    /// Puts the caret back in the redrawn field of the row that was being typed in, with what
    /// was typed, or the workspace's value when nothing new was.
    private func resume(_ typed: Typed) {
        guard let i = shown?.firstIndex(where: { $0.id == typed.row }) else { return }
        let field = nameFields[i]
        guard view.window?.makeFirstResponder(field) == true, let editor = field.currentEditor() else { return }
        let text = typed.text ?? field.stringValue
        editor.string = text
        let length = (text as NSString).length
        let start = min(typed.selection.location, length)
        editor.selectedRange = NSRange(location: start, length: min(typed.selection.length, length - start))
    }

    /// "None", then the displays; a chosen display that is not connected stays listed, marked.
    private func displayPopup(_ row: StageRow, tag: Int, enabled: Bool) -> NSPopUpButton {
        let popup = NSPopUpButton(frame: .zero, pullsDown: false)
        popup.controlSize = .small
        popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        Self.fillDisplays(popup, displays: displays, chosen: row.display, chosenName: row.displayName)
        popup.tag = tag
        popup.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
        popup.target = self
        popup.action = #selector(displayChosen(_:))
        popup.isEnabled = enabled
        popup.toolTip = popup.titleOfSelectedItem
        wideWidths.append(Self.widthConstraint(of: popup, displayWidth))
        return popup
    }

    /// Fills `popup` with "None", then `displays`, and chooses `chosen`; a chosen display that is
    /// not connected stays listed, marked (the route editor's pop-up too).
    static func fillDisplays(_ popup: NSPopUpButton, displays: [StageDisplay], chosen: String?, chosenName: String?) {
        let menu = NSMenu()
        let none = NSMenuItem(title: loc("settings.video.displayNone"), action: nil, keyEquivalent: "")
        menu.addItem(none)
        var selected = none
        for d in displays {
            let item = NSMenuItem(
                title: String(format: loc("settings.video.displayItem"), d.name, d.width, d.height), action: nil,
                keyEquivalent: "")
            item.representedObject = d.id
            menu.addItem(item)
            if d.id == chosen { selected = item }
        }
        if let chosen, !displays.contains(where: { $0.id == chosen }) {
            let item = NSMenuItem(
                title: String(format: loc("settings.video.displayAbsent"), chosenName ?? chosen), action: nil,
                keyEquivalent: "")
            item.representedObject = chosen
            menu.addItem(item)
            selected = item
        }
        popup.menu = menu
        popup.select(selected)
    }

    /// What a layout choice sends: route `route` on its display's part `part`, or on the whole
    /// display (nil).
    struct LayoutPick {
        let route: ModelID
        let part: DisplayPart?
    }

    /// The route's layout on its display (QLab 5 manual p. 234: a route can use one part of a
    /// display that a splitter presents as one large display, and behave as though that part were
    /// a whole display): a pull-down whose title says the layout now. Its scaling is in its editor.
    private func layoutPopup(_ row: StageRow, tag: Int, enabled: Bool) -> NSPopUpButton {
        let popup = NSPopUpButton(frame: .zero, pullsDown: true)
        popup.controlSize = .small
        popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        Self.fillLayouts(popup, route: row.id, chosen: row.partial, target: self, action: #selector(layoutPicked(_:)))
        popup.tag = tag
        popup.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
        // A layout is a part of the display the route is on: with none, or one not connected now,
        // there is nothing to lay out.
        popup.isEnabled = enabled && row.display != nil && displays.contains { $0.id == row.display }
        popup.toolTip = loc("settings.video.layout.tip")
        _ = Self.widthConstraint(of: popup, Col.layout.width)
        return popup
    }

    /// The words for a layout: "Full", or "2 wide · 1" (the layout and the part).
    static func layoutTitle(_ part: DisplayPart?) -> String {
        guard let part else { return loc("settings.video.layout.full") }
        return String(
            format: loc("settings.video.layout.titled"), layoutName(columns: part.columns, rows: part.rows),
            part.index + 1)
    }

    /// "2 wide", "3 high" or "2 × 2" (columns by rows).
    static func layoutName(columns: Int, rows: Int) -> String {
        if rows == 1 { return String(format: loc("settings.video.layout.wide"), columns) }
        if columns == 1 { return String(format: loc("settings.video.layout.high"), rows) }
        return String(format: loc("settings.video.layout.grid"), columns, rows)
    }

    /// Fills the pull-down `popup` of route `route`: its title (the layout `chosen`), then Full, and
    /// the layouts: wide, high, and the grids by their rows, each a sub-menu of its parts, the
    /// chosen one ticked (the menu QLab 5 offers beside a route's device).
    static func fillLayouts(
        _ popup: NSPopUpButton, route: ModelID, chosen: DisplayPart?, target: AnyObject, action: Selector
    ) {
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.addItem(NSMenuItem(title: layoutTitle(chosen), action: nil, keyEquivalent: ""))
        func leaf(_ title: String, _ part: DisplayPart?, in menu: NSMenu) {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
            item.target = target
            item.representedObject = LayoutPick(route: route, part: part)
            item.state = part == chosen ? .on : .off
            item.image = layoutIcon(part)
            menu.addItem(item)
        }
        func header(_ title: String) {
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            item.isEnabled = false
            menu.addItem(item)
        }
        func group(_ layouts: [(columns: Int, rows: Int)]) {
            for l in layouts {
                let item = NSMenuItem(
                    title: layoutName(columns: l.columns, rows: l.rows), action: nil, keyEquivalent: "")
                item.image = layoutIcon(DisplayPart(columns: l.columns, rows: l.rows, index: -1))
                let parts = NSMenu()
                parts.autoenablesItems = false
                for index in 0..<(l.columns * l.rows) {
                    leaf(
                        String(format: loc("settings.video.layout.part"), index + 1),
                        DisplayPart(columns: l.columns, rows: l.rows, index: index), in: parts)
                }
                item.submenu = parts
                item.state = chosen.map { $0.columns == l.columns && $0.rows == l.rows } == true ? .on : .off
                menu.addItem(item)
            }
        }
        leaf(loc("settings.video.layout.full"), nil, in: menu)
        menu.addItem(.separator())
        header(loc("settings.video.layout.horizontal"))
        group(DisplayPart.wide)
        menu.addItem(.separator())
        header(loc("settings.video.layout.vertical"))
        group(DisplayPart.high)
        for rows in 2...4 {
            menu.addItem(.separator())
            header(String(format: loc("settings.video.layout.rows"), rows))
            group(DisplayPart.grids(rows: rows))
        }
        popup.menu = menu
    }

    /// A layout item's small picture of a display: its outline cut into the layout's columns and
    /// rows, the part filled (the whole display for "Full", none for a layout whose parts are in its
    /// sub-menu: `index` -1). A template image, so a menu draws it in its text's colour.
    static func layoutIcon(_ part: DisplayPart?) -> NSImage {
        let size = NSSize(width: 18, height: 12)
        let image = NSImage(size: size, flipped: true) { _ in
            let frame = NSRect(x: 0.5, y: 0.5, width: size.width - 1, height: size.height - 1)
            NSColor.black.setStroke()
            NSColor.black.setFill()
            let outline = NSBezierPath(roundedRect: frame, xRadius: 1.5, yRadius: 1.5)
            outline.lineWidth = 1
            guard let part else {
                outline.fill()
                return true
            }
            if part.columns >= 1, part.rows >= 1, part.index >= 0, part.index < part.columns * part.rows {
                let cell = NSSize(width: frame.width / CGFloat(part.columns), height: frame.height / CGFloat(part.rows))
                NSBezierPath(
                    rect: NSRect(
                        x: frame.minX + CGFloat(part.index % part.columns) * cell.width,
                        y: frame.minY + CGFloat(part.index / part.columns) * cell.height, width: cell.width,
                        height: cell.height)
                ).fill()
            }
            outline.stroke()
            let lines = NSBezierPath()
            lines.lineWidth = 0.75
            for c in 1..<max(part.columns, 1) {
                let x = frame.minX + frame.width * CGFloat(c) / CGFloat(part.columns)
                lines.move(to: NSPoint(x: x, y: frame.minY))
                lines.line(to: NSPoint(x: x, y: frame.maxY))
            }
            for r in 1..<max(part.rows, 1) {
                let y = frame.minY + frame.height * CGFloat(r) / CGFloat(part.rows)
                lines.move(to: NSPoint(x: frame.minX, y: y))
                lines.line(to: NSPoint(x: frame.maxX, y: y))
            }
            lines.stroke()
            return true
        }
        image.isTemplate = true
        return image
    }

    /// A layout picked: the route's display kept, its part changed (this Mac's choice, no undo step).
    @objc private func layoutPicked(_ sender: NSMenuItem) {
        guard let pick = sender.representedObject as? LayoutPick else { return }
        let typed = endTyping()
        commit(pick.route, after: typed) { [self] in
            // Read as its turn comes: a display chosen just before is kept.
            guard let row = rows().first(where: { $0.id == pick.route }), let display = row.display,
                pick.part != row.partial
            else { return .success(OkBody()) }
            return await store.setRouteDisplay(row.id, display: display, partial: pick.part)
        }
    }

    /// A route's guides: a box that shows them on its display, and the swatch of their colour
    /// that opens the colour panel (UI map `settings.video.output-routing`, our own controls).
    private func guidesCell(_ row: StageRow, tag: Int, enabled: Bool) -> NSView {
        let n = tag + 1
        let check = NSButton(
            checkboxWithTitle: loc("settings.video.guides.show"), target: self, action: #selector(guidesClicked(_:)))
        check.controlSize = .small
        check.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        check.state = row.guides ? .on : .off
        check.tag = tag
        check.isEnabled = enabled
        check.toolTip = loc("settings.video.guides.tip")
        check.setAX("\(Self.id)-guides-\(n)", label: String(format: loc("settings.video.guides.ax"), row.name))
        guideChecks.append(check)
        let swatch = GuideSwatch(target: self, action: #selector(swatchClicked(_:)))
        swatch.colour = row.guideColour.flatMap(GuideSwatch.colour(hex:))
        swatch.tag = tag
        swatch.isEnabled = enabled
        swatch.toolTip = loc("settings.video.guideColour.tip")
        swatch.setAX(
            "\(Self.id)-guide-colour-\(n)", label: String(format: loc("settings.video.guideColour.ax"), row.name))
        guideSwatches.append(swatch)
        let cell = NSStackView(views: [check, swatch])
        cell.orientation = .horizontal
        cell.spacing = 4
        _ = Self.widthConstraint(of: cell, Col.guides.width)
        return cell
    }

    /// Fills `popup` with the scalings and chooses `chosen`.
    static func fillScalings(_ popup: NSPopUpButton, chosen: String) {
        popup.removeAllItems()
        for s in scalings {
            popup.addItem(withTitle: loc("settings.video.scaling.\(s)"))
            popup.lastItem?.representedObject = s
        }
        popup.selectItem(at: scalings.firstIndex(of: chosen) ?? 3)
    }

    // MARK: Selecting a row

    /// Selects the row `id` (nil: none) and draws its highlight.
    func select(_ id: ModelID?) {
        selectedRow = id
        drawSelection()
    }

    /// The highlight behind the selected row, over its whole block and the holder's width; hidden with no row
    /// selected (or the selected one gone).
    private func drawSelection() {
        guard section != .devices, let id = selectedRow, let i = shown?.firstIndex(where: { $0.id == id }),
            nameFields.indices.contains(i)
        else {
            selectionBox.isHidden = true
            return
        }
        // A rebuilt table is added under every view, the highlight included, so the highlight is
        // put back beneath the current table each time (above it, it would hide the row's controls).
        let order = holder.subviews
        if selectionBox.superview !== holder
            || (order.firstIndex(of: selectionBox) ?? 0) > (order.firstIndex(of: grid) ?? 0)
        {
            holder.addSubview(selectionBox, positioned: .below, relativeTo: grid)
        }
        let block = blockSpan(of: i)
        selectionBox.frame = NSRect(
            x: Self.inset / 2, y: block.minY, width: max(0, holder.bounds.width - Self.inset),
            height: block.maxY - block.minY)
        selectionBox.isHidden = false
    }

    /// The vertical span, in the holder, of row `i`'s whole block: its controls and the warning
    /// line under it, up to the next row's block (or the end of the table).
    private func blockSpan(of i: Int) -> (minY: CGFloat, maxY: CGFloat) {
        let pad = grid.rowSpacing / 2
        let f = nameFields[i].convert(nameFields[i].bounds, to: holder)
        if i + 1 < nameFields.count {
            let next = nameFields[i + 1].convert(nameFields[i + 1].bounds, to: holder)
            return (f.minY - pad, next.minY - pad)
        }
        var bottom = f.maxY
        if warningLabels.indices.contains(i), warningLabels[i].superview != nil {
            bottom = max(bottom, warningLabels[i].convert(warningLabels[i].bounds, to: holder).maxY)
        }
        return (f.minY - pad, bottom + pad)
    }

    /// A click among the rows (not on a control that takes it) selects the row whose block is under it.
    private func rowsPressed(at point: NSPoint) {
        let hit = nameFields.indices.first { i in
            let span = blockSpan(of: i)
            return point.y >= span.minY && point.y < span.maxY
        }
        guard let hit, let row = row(hit) else { return }
        select(row.id)
    }

    // MARK: Dragging a row

    /// The gap among the rows `point` (in the window) is nearest: 0 above the first, the count
    /// below the last.
    func gap(at point: NSPoint) -> Int {
        let y = holder.convert(point, from: nil).y
        return nameFields.filter { field in
            let frame = field.convert(field.bounds, to: holder)
            return frame.midY < y
        }.count
    }

    /// Where the line for `gap` goes, in the table's view.
    private func lineY(_ gap: Int) -> CGFloat {
        guard !nameFields.isEmpty else { return Self.inset }
        if gap < nameFields.count {
            let f = nameFields[gap].convert(nameFields[gap].bounds, to: holder)
            return f.minY - grid.rowSpacing / 2 - 1
        }
        let last = nameFields[nameFields.count - 1]
        let f = last.convert(last.bounds, to: holder)
        return f.maxY + grid.rowSpacing / 2 - 1
    }

    private func dragged(_ handle: PatchGripView, to point: NSPoint) {
        let y = lineY(gap(at: point))
        dropLine.frame = NSRect(x: Self.inset, y: y, width: max(0, holder.bounds.width - 2 * Self.inset), height: 2)
        dropLine.isHidden = false
    }

    private func dropped(_ handle: PatchGripView, at point: NSPoint) {
        dropLine.isHidden = true
        // The row the handle was drawn for, found where it is now: the rows may have changed
        // during the drag, and the handle's tag then names another row (or none).
        guard let id = handle.identifier?.rawValue, let from = shown?.firstIndex(where: { $0.id.raw == id }) else {
            return
        }
        move(from: from, toGap: gap(at: point))
    }

    /// Moves the stage or route at `from` into `gap` (0 above the first row, the count below the
    /// last): one undo step; nothing when it lands where it is.
    func move(from: Int, toGap gap: Int) {
        let typed = endTyping()
        guard let row = row(from) else { return }
        let index = gap > from ? gap - 1 : gap
        guard index != from, let count = shown?.count, (0..<count).contains(index) else { return }
        let command: Command = section == .routing ? .moveRoute(row.id, to: index) : .moveStage(row.id, to: index)
        commit(row.id, after: typed) { [store] in await store.send(command: command) }
    }

    // MARK: Editing

    /// The row a pop-up was drawn for, by the id it carries: a menu open while the rows change
    /// still delivers its choice from the pop-up it came from, whose tag may by then name another row.
    private func row(of popup: NSPopUpButton) -> StageRow? {
        guard let id = popup.identifier?.rawValue else { return nil }
        return shown?.first { $0.id.raw == id }
    }

    private func row(_ tag: Int) -> StageRow? {
        guard let shown, shown.indices.contains(tag) else { return nil }
        return shown[tag]
    }

    /// Shows why a value was refused, the same way for every refusal, the page's or the
    /// engine's (empty: none).
    private func tell(_ reason: String) {
        attempt += 1
        if !reason.isEmpty { refusals += 1 }
        messageLabel.stringValue = reason
    }

    /// Runs `edit` for `item` after the edits before it, shows its refusal (or clears the last
    /// one, unless a newer edit has said something since), and redraws from the engine.
    /// A refused edit of a typed name puts its value back. `after` is true for a click that ended
    /// typing: the typed edit's reason (shown now, or on its way from the engine) is not cleared
    /// or outrun by the click's edit.
    private func commit(
        _ item: ModelID?, typed field: Bool = false, after typed: Bool = false,
        _ edit: @escaping @MainActor () async -> Result<OkBody, EngineError>
    ) {
        if !typed { tell("") }
        let mine = attempt
        let previous = commits
        commits = Task { [weak self] in
            await previous?.value
            let result = await edit()
            guard let self else { return }
            await refresh()
            if case .failure(let e) = result {
                refusals += 1
                if let item, field { putBack(item) }
                if mine == attempt { messageLabel.stringValue = reason(e, item) }
            }
            render(forced: true)
        }
    }

    /// Puts the row's name as the workspace has it back in its field (the one drawn now), also
    /// while it is typed in.
    private func putBack(_ item: ModelID) {
        guard let i = shown?.firstIndex(where: { $0.id == item }), let row = rows().first(where: { $0.id == item })
        else { return }
        let field = nameFields[i]
        field.stringValue = row.name
        field.currentEditor()?.string = row.name
    }

    /// A refusal in words, never with an internal id: a stage or route gone since it was drawn
    /// says so.
    private func reason(_ e: EngineError, _ item: ModelID?) -> String {
        let listed = section == .routing ? store.model?.routes : store.model?.stages
        if let item, listed?.contains(where: { $0.id == item }) != true {
            return loc(section == .routing ? "settings.video.routeGone" : "settings.video.gone")
        }
        if let item, let cue = Self.cueUsing(e), let name = rows().first(where: { $0.id == item })?.name {
            return String(format: loc("settings.video.inUse"), name, cue)
        }
        return e.detailText
    }

    /// The cue the engine names when it refuses to remove a stage a cue uses (docs/protocol.md,
    /// `remove_stage`: `stage "<name>" cannot be removed while cue "<cue>" uses it`).
    static func cueUsing(_ e: EngineError) -> String? {
        guard case .engine(_, let text) = e, text.hasSuffix("\" uses it"),
            let start = text.range(of: "while cue \"", options: .backwards)
        else { return nil }
        return String(text[start.upperBound..<text.index(text.endIndex, offsetBy: -"\" uses it".count)])
    }

    /// The edits still on their way (tests wait for them).
    var pending: Task<Void, Never>? { commits }
    func answered() async { await waitForLast { commits } }

    /// "<format> N", N one past the highest such number `names` use (as the engine names a new
    /// route).
    static func nextName(_ format: String, after names: [String]) -> String {
        let prefix = format.replacingOccurrences(of: "%d", with: "")
        // Numbers as the engine reads them (32 bits, never past the largest): a typed name with
        // a huge number cannot overflow.
        let highest =
            names.compactMap { name -> UInt32? in
                guard name.hasPrefix(prefix) else { return nil }
                return UInt32(name.dropFirst(prefix.count))
            }.max() ?? 0
        let next = highest == UInt32.max ? highest : highest + 1
        return format.replacingOccurrences(of: "%d", with: String(next))
    }

    @objc private func addChosen(_ sender: NSPopUpButton) {
        let object = sender.selectedItem?.representedObject as? String
        let typed = endTyping()
        guard let object else { return }
        if section == .routing {
            addRoute(on: object.isEmpty ? nil : displays.first { $0.id == object }, after: typed)
        } else {
            addStage(on: object.isEmpty ? nil : ModelID(object), after: typed)
        }
    }

    /// A new stage on the top layer, selected: 1920 x 1080 with no region (QLab 5 manual p. 226: an
    /// empty stage), whose editor then opens to draw its regions, or sized as `route` with one
    /// region covering it sent there (no editor: it is ready to use).
    private func addStage(on route: ModelID?, after typed: Bool) {
        let (id, command) = Self.newStage(on: route, in: store.model)
        commit(nil, after: typed) { [weak self, store] in
            let added = await store.send(command: command)
            guard case .success = added else { return added }
            self?.select(id)
            if route == nil { self?.onEditStage?(id) }
            return added
        }
    }

    /// A new stage "Stage N" after the workspace's stages (the add pop-ups here and in a Video
    /// cue's I/O tab): 1920 x 1080 with no region, or sized as `route` with one region covering it
    /// sent there. Its id and the command that adds it.
    static func newStage(on route: ModelID?, in model: WorkspaceModel?) -> (ModelID, Command) {
        let stages = model?.stages ?? []
        let id = ModelID(UUID().uuidString.lowercased())
        let name = nextName(loc("settings.video.newName"), after: stages.map { $0.raw["name"]?.stringValue ?? "" })
        let routeRow = route.flatMap { r in model?.routes.first { $0.id == r } }
        let width = routeRow.map { Int($0.raw["width"]?.doubleValue ?? 1920) } ?? 1920
        let height = routeRow.map { Int($0.raw["height"]?.doubleValue ?? 1080) } ?? 1080
        let region = routeRow.map { _ in ModelID(UUID().uuidString.lowercased()) }
        return (
            id,
            .addStage(
                id: id, name: name, width: width, height: height, index: stages.count, route: routeRow?.id,
                region: region)
        )
    }

    /// A new route "Output N": sized as `display` and shown on it on this machine (QLab 5 manual
    /// p. 233), or 1920 x 1080 on none. The display is this machine's choice, not an undo step.
    private func addRoute(on display: StageDisplay?, after typed: Bool) {
        let routes = store.model?.routes ?? []
        let id = ModelID(UUID().uuidString.lowercased())
        let name = Self.nextName(
            loc("settings.video.routeName"), after: routes.map { $0.raw["name"]?.stringValue ?? "" })
        if let display { settling[id] = display.id }
        commit(nil, after: typed) { [weak self, store] in
            let added = await store.send(
                command: .addRoute(
                    id: id, name: name, width: display.map { Int($0.width) } ?? 1920,
                    height: display.map { Int($0.height) } ?? 1080,
                    index: routes.count))
            guard case .success = added else {
                self?.settling[id] = nil
                self?.renderSoon()
                return added
            }
            self?.select(id)
            guard let display else { return added }
            let chosen = await store.setRouteDisplay(id, display: display.id)
            if case .failure = chosen { self?.settling[id] = nil }
            self?.renderSoon()
            return chosen
        }
    }

    @objc private func displaysClicked() {
        if let url = Self.displaysSettings { openURL(url) }
    }

    @objc private func editClicked(_ sender: NSButton) {
        endTyping()
        guard let row = row(sender.tag) else { return }
        select(row.id)
        if section == .routing { onEditRoute?(row.id) } else { onEditStage?(row.id) }
    }

    @objc private func removeClicked(_ sender: NSButton) {
        let typed = endTyping()
        guard let row = row(sender.tag) else { return }
        let command: Command = section == .routing ? .removeRoute(row.id) : .removeStage(row.id)
        // A route goes at once (QLab 5 asks nothing); a stage some cue is on asks first.
        let users = section == .outputs ? Self.cues(onStage: row.id, in: store.model) : []
        // The engine keeps a stage while a cue on it is loaded or playing: said at once, not after the question.
        if let model = store.model, let cue = users.first(where: holdsItsStage) {
            let name = cue.number.flatMap { $0.isEmpty ? nil : $0 } ?? model.listName(cue)
            return tell(String(format: loc("settings.video.inUse"), row.name, name))
        }
        guard !users.isEmpty else {
            commit(row.id, after: typed) { [store] in await store.send(command: command) }
            return
        }
        let alert = Self.removeStageAlert(stage: row.name, cues: Self.labels(of: users, in: store.model))
        commit(row.id, after: typed) { [weak self, store] in
            guard let self, await self.presentAlert(alert) == .alertSecondButtonReturn else {
                return .success(OkBody(revision: nil, data: nil))
            }
            return await store.send(command: command)
        }
    }

    /// Shows `alert` and answers what was pressed: the settings window's sheet; tests and the
    /// scenario runner answer it themselves.
    lazy var presentAlert: @MainActor (NSAlert) async -> NSApplication.ModalResponse = { @MainActor [weak self] alert in
        guard let window = self?.view.window else { return .cancel }
        return await withCheckedContinuation {
            (continuation: CheckedContinuation<NSApplication.ModalResponse, Never>) in
            StandBack.beginSheet(alert, for: window) { continuation.resume(returning: $0) }
        }
    }

    /// The states in which the engine refuses to remove a cue's stage.
    private func holdsItsStage(_ cue: Cue) -> Bool {
        switch store.cueStates[cue.id]?.state ?? .idle {
        case .loaded, .preWaiting, .running, .paused, .fading, .stopping: return true
        case .idle, .postWaiting, .broken: return false
        }
    }

    /// `cues` as a sentence names them (number and name).
    static func labels(of cues: [Cue], in model: WorkspaceModel?) -> [String] {
        cues.map { WarningRows.cueLabel($0, name: model?.listName($0) ?? "") }
    }

    /// The cues of every list (groups' children too) whose stage is `stage`, in list order.
    static func cues(onStage stage: ModelID, in model: WorkspaceModel?) -> [Cue] {
        guard let model else { return [] }
        var found: [Cue] = []
        func walk(_ cues: [Cue]) {
            for cue in cues {
                if cue.hasPicture, cue.raw["kind"]?["stage"]?.stringValue == stage.raw {
                    found.append(cue)
                }
                walk(cue.children)
            }
        }
        for list in model.cueLists { walk(list.cues) }
        return found
    }

    /// The question before a stage that cues use goes: names the stage and the cues, says they will
    /// be broken until they are given a stage again, and that undo brings it back. Cancel is the
    /// default button, so a stray key during a show keeps the stage.
    static func removeStageAlert(stage: String, cues: [String]) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = String(format: loc("settings.video.removeStage.title"), stage)
        let shown = cues.prefix(6).joined(separator: ", ")
        let named =
            cues.count > 6
            ? String(format: loc("settings.video.removeStage.more"), shown, cues.count - 6) : shown
        alert.informativeText =
            cues.isEmpty
            ? loc("settings.video.removeStage.none")
            : cues.count == 1
                ? String(format: loc("settings.video.removeStage.one"), named)
                : String(format: loc("settings.video.removeStage.many"), named)
        alert.alertStyle = .warning
        alert.addButton(withTitle: loc("edit.cancel"))
        alert.addButton(withTitle: loc("settings.video.removeStage.ok"))
        return alert
    }

    /// Opens the stage's monitor window, or brings it to the front when it is open (the stage host
    /// draws it; nothing on this page changes).
    @objc private func monitorClicked(_ sender: NSButton) {
        let typed = endTyping()
        guard let row = row(sender.tag) else { return }
        commit(row.id, after: typed) { [store] in await store.setStageMonitor(row.id, open: true) }
    }

    @objc private func displayChosen(_ sender: NSPopUpButton) {
        let display = sender.selectedItem?.representedObject as? String
        let typed = endTyping()
        guard let id = row(of: sender)?.id else { return }
        commit(id, after: typed) { [self] in
            // Compared as its turn comes: another display and the first again must end on the first. The
            // same one chosen again keeps its layout.
            guard let row = rows().first(where: { $0.id == id }), display != row.display else {
                return .success(OkBody())
            }
            return await store.setRouteDisplay(id, display: display)
        }
    }

    /// Shows or hides the route's guides: a view aid, kept by the engine while the workspace is
    /// open, never an undo step; the box is then drawn from what the engine holds.
    @objc private func guidesClicked(_ sender: NSButton) {
        let typed = endTyping()
        guard let row = row(sender.tag) else { return }
        let show = sender.state == .on
        commit(row.id, after: typed) { [store] in await store.setRouteGuides([row.id], show: show) }
    }

    /// Opens the colour panel on the route's guide colour; what is picked there goes to the
    /// route (`guideColourPicked`).
    @objc private func swatchClicked(_ sender: GuideSwatch) {
        endTyping()
        guard let row = row(sender.tag) else { return }
        pickingColourFor = row.id
        let panel = NSColorPanel.shared
        panel.setTarget(nil)
        panel.setAction(nil)
        if let colour = sender.colour { panel.color = colour }
        panel.showsAlpha = false
        // The panel outlives this page and does not keep its target: it sends to a target that
        // lives as long as the app, which passes the pick on while this page is there.
        GuideColourPick.shared.pane = self
        panel.setTarget(GuideColourPick.shared)
        panel.setAction(#selector(GuideColourPick.picked(_:)))
        panel.orderFront(nil)
    }

    /// The colour panel's colour, for the route its swatch opened it on: saved with the show,
    /// never an undo step, and the guides redrawn in it at once when they show. Only the newest
    /// of a drag's colours is sent once the one before is answered.
    @objc func guideColourPicked(_ sender: NSColorPanel) {
        guard let route = pickingColourFor, let hex = GuideSwatch.hex(sender.color) else { return }
        colourWanted = (route, hex)
        guard !colourSending else { return }
        colourSending = true
        commit(route) { [weak self, store] in
            var result: Result<OkBody, EngineError> = .success(OkBody(revision: nil, data: nil))
            while let self, let (id, hex) = self.colourWanted {
                self.colourWanted = nil
                result = await store.send(command: .setRouteGuideColour(id, hex: hex))
            }
            self?.colourSending = false
            return result
        }
    }

    /// Return in a name field ends its editing, which commits the text: with no handler the key
    /// goes on to the window's Done button, which closes Workspace Settings. Esc drops the text.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            // Esc (the app has already panicked) drops what was typed: the old name shows and
            // nothing is sent, as in every other field.
            if let row = row(control.tag) { textView.string = row.name }
            view.window?.makeFirstResponder(nil)
            return true
        }
        guard selector == #selector(NSResponder.insertNewline(_:)) else { return false }
        view.window?.makeFirstResponder(nil)
        return true
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField, let row = row(field.tag) else { return }
        let text = field.stringValue
        guard text != row.name else { return }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            tell(loc(section == .routing ? "settings.video.badRouteName" : "settings.video.badName"))
            field.stringValue = row.name
            return
        }
        let property: JSONValue = .object(["type": .string("name"), "value": .string(text)])
        let command: Command = section == .routing ? .setRoute(row.id, property) : .setStage(row.id, property)
        commit(row.id, typed: true) { [store] in await store.send(command: command) }
    }
}

/// The shared colour panel's target while a guide colour is picked: it outlives the page that
/// opened the panel, so a pick after the page closed goes nowhere instead of to a freed object.
@MainActor
final class GuideColourPick: NSObject {
    static let shared = GuideColourPick()
    /// The page whose swatch opened the panel last; nil once it is gone.
    weak var pane: VideoSettingsPane?

    @objc func picked(_ sender: NSColorPanel) { pane?.guideColourPicked(sender) }
}

/// A route's guide colour as a small round swatch (UI map `settings.video.output-routing`): a
/// click opens the colour panel on it.
final class GuideSwatch: NSButton {
    /// The colour drawn; nil: not known yet (drawn hollow).
    var colour: NSColor? { didSet { needsDisplay = true } }

    static let side: CGFloat = 14

    convenience init(target: AnyObject?, action: Selector?) {
        self.init(frame: NSRect(x: 0, y: 0, width: Self.side, height: Self.side))
        self.target = target
        self.action = action
        isBordered = false
        title = ""
        setButtonType(.momentaryChange)
        widthAnchor.constraint(equalToConstant: Self.side).isActive = true
        heightAnchor.constraint(equalToConstant: Self.side).isActive = true
    }

    override var intrinsicContentSize: NSSize { NSSize(width: Self.side, height: Self.side) }

    override func draw(_ dirtyRect: NSRect) {
        let ring = NSBezierPath(ovalIn: bounds.insetBy(dx: 1, dy: 1))
        if let colour {
            (isEnabled ? colour : colour.withAlphaComponent(0.4)).setFill()
            ring.fill()
        }
        NSColor.secondaryLabelColor.setStroke()
        ring.lineWidth = 1
        ring.stroke()
    }

    /// `#rrggbb` as a colour (sRGB); nil for anything else.
    static func colour(hex: String) -> NSColor? {
        guard hex.count == 7, hex.hasPrefix("#"), let v = UInt32(hex.dropFirst(), radix: 16) else { return nil }
        return NSColor(
            srgbRed: CGFloat((v >> 16) & 0xff) / 255, green: CGFloat((v >> 8) & 0xff) / 255,
            blue: CGFloat(v & 0xff) / 255, alpha: 1)
    }

    /// A colour as `#rrggbb` (in sRGB); nil when it has no such form (a pattern).
    static func hex(_ colour: NSColor) -> String? {
        guard let c = colour.usingColorSpace(.sRGB) else { return nil }
        let byte = { (v: CGFloat) in Int((min(max(v, 0), 1) * 255).rounded()) }
        return String(format: "#%02x%02x%02x", byte(c.redComponent), byte(c.greenComponent), byte(c.blueComponent))
    }
}

/// The scrolled holder of a Video page's rows: a press on the empty space among the controls
/// (one on a control never reaches it) is reported, in the holder's own coordinates. Not a
/// gesture recogniser on the holder, which takes the press from the buttons in the rows.
final class RowsHolder: NSView {
    var onPress: ((NSPoint) -> Void)?
    /// Called after each layout, so the selected row's highlight follows the holder's width.
    var onLayout: (() -> Void)?
    nonisolated override var isFlipped: Bool { true }

    override func layout() {
        super.layout()
        onLayout?()
    }

    override func mouseDown(with event: NSEvent) {
        onPress?(convert(event.locationInWindow, from: nil))
    }
}

/// A settings page's stack: Command-N on it is the page's own add (not New Workspace).
@MainActor
final class PageStack: NSStackView {
    /// Answers Command-N; false lets it go on to the menu.
    var onCommandN: (() -> Bool)?

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if let onCommandN, window != nil, !isHiddenOrHasHiddenAncestor,
            event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command,
            event.charactersIgnoringModifiers == "n", onCommandN()
        {
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}
