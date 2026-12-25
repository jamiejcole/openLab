// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine
import UniformTypeIdentifiers

/// One region of a stage as the stage editor shows it.
struct RegionRow: Equatable {
    var id: ModelID
    var route: ModelID?
    var bounds: RegionBounds
    /// Its warp as the model holds it (docs/file-format.md §4.8); nil when unwarped.
    var warp: JSONValue? = nil
    /// Its edge blends as the model holds them.
    var blend = EdgeBlend()

    /// Where it is and where it goes, without its warp: what the region table is drawn from.
    var placing: [String] { [id.raw, route?.raw ?? "", "\(bounds)"] }

    /// A stage's regions as the model holds them (docs/file-format.md §4.8).
    static func of(_ stage: ModelObject) -> [RegionRow] {
        (stage.raw["regions"]?.arrayValue ?? []).compactMap { r in
            guard let id = r["id"]?.stringValue else { return nil }
            let n = { (key: String) in Int(r[key]?.doubleValue ?? 0) }
            return RegionRow(
                id: ModelID(id), route: r["route"]?.stringValue.map { ModelID($0) },
                bounds: RegionBounds(x: n("x"), y: n("y"), width: n("width"), height: n("height")),
                warp: r["warp"].flatMap { $0 == .null ? nil : $0 }, blend: EdgeBlend(r["blend"]))
        }
    }
}

/// The stage editor (VID-01; QLab 5 manual pp. 227-229, UI map `window.video-stage-editor.*.demo`), a
/// window per stage opened by Edit on the stage's row of the Video Outputs page (or beside a Video
/// cue's stage pop-up). At the top the stage's name, its layer (a number, or a word for the top and
/// bottom), whether its black stays up between cues, and its size as text with a button that opens
/// the resize dialog. Below, its regions: a table (each region's letter, colour, a thumbnail of the
/// stage with the region lit, the output route it is sent to, a remove button) beside a box with the
/// selected region's size (a lock links width and height), lower-left corner (measured from the
/// stage's centre, upwards) and upper-right corner; then a pop-up that adds a region on a route; the
/// canvas (`StageCanvasView`, in a scroll view: fitted, or at a scale the pop-up at the foot picks);
/// at the foot the box showing the guides of the routes the stage uses.
///
/// It holds nothing the engine does not: every control is drawn from the model, every edit is one
/// engine command and one undo step; a value that would put a region outside the stage is refused
/// here with a message and the field shows the old value again. The window closes when its stage
/// is removed.
@MainActor
final class StageEditorWindowController: NSWindowController, NSTextFieldDelegate, NSWindowDelegate {
    let store: WorkspaceStore
    let stageID: ModelID
    let nameField = NSTextField()
    let layerField = NSTextField()
    let layerStepper = NSStepper()
    let blackCheck = NSButton(checkboxWithTitle: loc("settings.video.black"), target: nil, action: nil)
    /// The stage's size, read only: the resize dialog changes it.
    let sizeLabel = NSTextField(labelWithString: "")
    let loadMaskButton = NSButton(title: loc("stageEditor.mask.load"), target: nil, action: nil)
    /// The mask's file name, or the hint while the stage has none.
    let maskText = NSTextField(labelWithString: "")
    let clearMaskButton = NSButton(title: "", target: nil, action: nil)
    /// The selected region's blend widths: top, left, right, bottom.
    let blendFields = (0..<4).map { _ in NSTextField() }
    let autoBlendCheck = NSButton(checkboxWithTitle: loc("stageEditor.blend.auto"), target: nil, action: nil)
    let gammaField = NSTextField()
    let resizeButton = NSButton(title: loc("stageEditor.resize"), target: nil, action: nil)
    /// Shows the alignment guides on every route the stage's regions use (QLab 5 manual p. 230):
    /// the same state as those routes' boxes on Output Routing, mixed when only some show them.
    let guidesCheck = NSButton(checkboxWithTitle: loc("stageEditor.guides"), target: nil, action: nil)
    /// The region table's rows, rebuilt when the regions or routes change.
    let regionList = NSStackView()
    private(set) var regionRows: [RegionRowView] = []
    /// The region table's rows scroll in this, under its titles.
    let listScroll = NSScrollView()
    private static let regionListHeight: CGFloat = 128
    private let regionTitles = NSStackView()
    private(set) var regionLetters: [NSTextField] = []
    /// Each row's colour dot (a click selects the region).
    private(set) var regionChips: [RegionChip] = []
    private(set) var regionThumbnails: [RegionThumbnail] = []
    private(set) var regionRoutePopups: [NSPopUpButton] = []
    private(set) var regionRemoveButtons: [NSButton] = []
    /// Each row's Grid box: shows that region's test grid on the canvas and on its route's display.
    private(set) var gridChecks: [NSButton] = []
    let newRegionPopup = NSPopUpButton(frame: .zero, pullsDown: true)
    /// Move Regions or Draw Regions: what a drag on the canvas does.
    let modeControl = NSSegmentedControl(
        labels: [loc("stageEditor.mode.move"), loc("stageEditor.mode.draw")], trackingMode: .selectOne, target: nil,
        action: nil)
    /// The grid options at the foot: a popover with the grids' appearance, show and hide all, and
    /// the export of the grid as an image.
    let gridOptionsButton = NSButton(title: loc("stageEditor.gridOptions"), target: nil, action: nil)
    let gridPopover = NSPopover()
    let gridTitle = NSTextField(labelWithString: "")
    let gridShadeControl = NSSegmentedControl(
        labels: [loc("stageEditor.grid.dark"), loc("stageEditor.grid.light")], trackingMode: .selectOne, target: nil,
        action: nil)
    /// Blends of overlapping regions are not built (#889 leaves them out): the switch is drawn off and disabled.
    let edgeBlendsSwitch = NSSwitch()
    let showAllGridsButton = NSButton(title: loc("stageEditor.grid.showAll"), target: nil, action: nil)
    let hideAllGridsButton = NSButton(title: loc("stageEditor.grid.hideAll"), target: nil, action: nil)
    let exportGridButton = NSButton(title: loc("stageEditor.grid.export"), target: nil, action: nil)
    private var modeDecided = false
    private var dragCounter = 0
    private var dragKey: String?
    private var dragPending: (region: ModelID, bounds: RegionBounds, key: String)?
    private var dragScheduled = false
    private var nudgeBase: (region: ModelID, bounds: RegionBounds)?
    private var nudgesSent = 0
    private var shownNewRegionItems: [String]?
    /// The selected region's box: its heading names it, or says none is selected.
    let regionHeading = NSTextField(labelWithString: "")
    let regionWidthField = NSTextField()
    let regionHeightField = NSTextField()
    /// Links the region's width and height: typing one sets the other in the same shape. A view
    /// aid, not saved and no undo step.
    let aspectLock = NSButton(title: "", target: nil, action: nil)
    let lowerLeftXField = NSTextField()
    let lowerLeftYField = NSTextField()
    let upperRightXLabel = NSTextField(labelWithString: "")
    let upperRightYLabel = NSTextField(labelWithString: "")
    /// Layout or Warping: what the box beside the table, the row under it and the canvas show.
    let tabControl = NSSegmentedControl(
        labels: [loc("stageEditor.tab.layout"), loc("stageEditor.tab.warping")], trackingMode: .selectOne,
        target: nil, action: nil)
    /// The Warping tab's controls and canvas.
    private(set) lazy var warping = StageWarpingTab(editor: self)
    private var regionBox = NSBox()
    private var regionTools = NSStackView()
    let canvas = StageCanvasView()
    let canvasScroll = NSScrollView()
    /// Fit, or a scale of the stage's pixels in points.
    let scalePopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    /// The selected region.
    private(set) var selected: ModelID?
    /// A region just added: selected once the model has it.
    private var selectWhenAdded: ModelID?
    private var vanishedSelection: ModelID?
    private var scrolledTo: ModelID?
    /// The region the four region fields were drawn for: what is typed in them goes to it, or to
    /// nothing once it is gone, never to whichever region is selected by then.
    private var fieldsRegion: ModelID?
    private var subs: [AnyCancellable] = []
    /// Edits on their way, one after another (tests wait for them).
    private(set) var editing: Task<Void, Never>?
    /// What the controls were last drawn from.
    private var drawn: Drawn?
    /// Each field's text as last drawn or committed: a field still holding the caret with other
    /// text (typed, not committed) keeps it; one holding this text shows the model's value (an
    /// undo's, a refusal's), as after Return, which leaves the caret in the field.
    private var drawnText: [ObjectIdentifier: String] = [:]
    /// The stage was in the workspace at some draw: its going since closes the window.
    private var seenStage = false
    /// Told when the window closes because its stage went (the settings window forgets it).
    var onGone: (() -> Void)?
    /// Whether the resize dialog is run on screen (a scenario or test drives it off screen).
    var presentsDialogs = true
    /// The resize dialog while it is up.
    private(set) var resizeDialog: ResizeStageDialog?

    private struct Drawn: Equatable {
        var name: String
        var layer: Int
        var keepBlack: Bool
        var width: Int
        var height: Int
        var regions: [RegionRow]
        var routes: [String]
        var selected: ModelID?
        var guides: NSControl.StateValue
        var guided: Bool
        var locked: Bool
        var grids: [ModelID]
        var shade: String
        var warping: Bool
        var kinds: [String]
        var gamma: Double
        var mask: String?
        var maskProblem: String?
        var blendsOff: Bool
    }

    /// Wide enough that a region's route menu shows a short route and its display whole.
    static let minSize = NSSize(width: 800, height: 480)
    /// The selected region's box: its labels, two number fields and the lock between them, then
    /// its four blend widths in a cross with the Auto box under them.
    static let regionBoxWidth: CGFloat = 420
    static let id = "stage-editor"
    /// The scale pop-up's choices after Fit, in percent of a stage pixel per point.
    static let scales: [Int] = [10, 25, 50, 75, 100, 150, 200, 300, 400]

    init(store: WorkspaceStore, stage: ModelID) {
        self.store = store
        stageID = stage
        let window = PanicKeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 700),
            styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
        window.identifier = NSUserInterfaceItemIdentifier(Self.id)
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.minSize
        super.init(window: window)
        window.delegate = self
        window.contentView = buildContent()
        window.center()
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$videoOutputs.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.rightsChanged.sink { [weak self] in MainActor.assumeIsolated { self?.lockForRights() } })
        for scroll in [canvasScroll, warping.scroll] {
            scroll.contentView.postsFrameChangedNotifications = true
            NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll.contentView)
                .sink { [weak self] _ in MainActor.assumeIsolated { self?.layoutCanvas() } }
                .store(in: &subs)
        }
        render()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Brings the window up with no field focused.
    func present() {
        showWindow(nil)
        window?.makeFirstResponder(nil)
        render()
    }

    // MARK: Building

    private func label(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.alignment = .right
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        l.setContentHuggingPriority(.required, for: .horizontal)
        l.setContentCompressionResistancePriority(.required, for: .horizontal)
        return l
    }

    private func number(_ field: NSTextField, _ id: String, _ label: String, width: CGFloat = 60) {
        field.setAX("\(Self.id)-\(id)", label: label)
        field.controlSize = .small
        field.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        field.alignment = .right
        field.delegate = self
        field.widthAnchor.constraint(equalToConstant: width).isActive = true
    }

    private func value(_ label: NSTextField, _ id: String) {
        label.setAX("\(Self.id)-\(id)")
        label.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        label.alignment = .right
        label.widthAnchor.constraint(equalToConstant: 60).isActive = true
    }

    private func small(_ control: NSControl) {
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
    }

    private func buildContent() -> NSView {
        // Top: name, layer and keep-black; then the size and the resize button.
        nameField.setAX("\(Self.id)-name", label: loc("stageEditor.name"))
        small(nameField)
        nameField.delegate = self
        nameField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        nameField.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(250), for: .horizontal)
        nameField.widthAnchor.constraint(greaterThanOrEqualToConstant: 120).isActive = true
        number(layerField, "layer", loc("settings.video.col.layer"), width: 56)
        layerField.alignment = .left
        layerField.toolTip = loc("stageEditor.layer.tip")
        layerStepper.setAX("\(Self.id)-layer-stepper", label: loc("settings.video.col.layer"))
        layerStepper.controlSize = .small
        layerStepper.minValue = Double(StageLayer.bottom)
        layerStepper.maxValue = Double(StageLayer.top)
        layerStepper.increment = 1
        layerStepper.valueWraps = false
        layerStepper.target = self
        layerStepper.action = #selector(layerStepped)
        blackCheck.setAX("\(Self.id)-black", label: loc("settings.video.black"))
        small(blackCheck)
        blackCheck.target = self
        blackCheck.action = #selector(blackClicked)
        blackCheck.toolTip = loc("stageEditor.black.tip")
        let layerPair = NSStackView(views: [layerField, layerStepper])
        layerPair.spacing = 2
        let nameRow = NSStackView(views: [label("stageEditor.name"), nameField, label("stageEditor.layer"), layerPair])
        nameRow.spacing = 8
        nameRow.setCustomSpacing(16, after: nameField)
        nameRow.addView(blackCheck, in: .trailing)
        nameRow.setCustomSpacing(16, after: layerPair)
        sizeLabel.setAX("\(Self.id)-size", label: loc("stageEditor.size"))
        sizeLabel.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        sizeLabel.isSelectable = false
        resizeButton.setAX("\(Self.id)-resize", label: loc("stageEditor.resize"))
        small(resizeButton)
        resizeButton.bezelStyle = .rounded
        resizeButton.target = self
        resizeButton.action = #selector(resizeClicked)
        resizeButton.toolTip = loc("stageEditor.resize.tip")
        loadMaskButton.setAX("\(Self.id)-load-mask", label: loc("stageEditor.mask.load"))
        small(loadMaskButton)
        loadMaskButton.bezelStyle = .rounded
        loadMaskButton.target = self
        loadMaskButton.action = #selector(loadMaskClicked)
        loadMaskButton.toolTip = loc("stageEditor.mask.tip")
        maskText.setAX("\(Self.id)-mask")
        maskText.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        maskText.lineBreakMode = .byTruncatingMiddle
        maskText.isSelectable = false
        maskText.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        maskText.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        clearMaskButton.setAX("\(Self.id)-clear-mask", label: loc("stageEditor.mask.clear"))
        clearMaskButton.isBordered = false
        clearMaskButton.imagePosition = .imageOnly
        clearMaskButton.image = NSImage(
            systemSymbolName: "xmark.circle", accessibilityDescription: loc("stageEditor.mask.clear"))
        clearMaskButton.toolTip = loc("stageEditor.mask.clear")
        clearMaskButton.target = self
        clearMaskButton.action = #selector(clearMaskClicked)
        let maskBox = NSStackView(views: [loadMaskButton, maskText, clearMaskButton])
        maskBox.spacing = 8
        maskBox.edgeInsets = NSEdgeInsets(top: 3, left: 4, bottom: 3, right: 6)
        maskBox.wantsLayer = true
        maskBox.layer?.cornerRadius = 4
        maskBox.layer?.borderWidth = 1
        maskBox.layer?.borderColor = NSColor.separatorColor.cgColor
        maskBox.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let sizeRow = NSStackView(views: [
            label("stageEditor.size"), sizeLabel, resizeButton, label("stageEditor.mask"), maskBox,
        ])
        sizeRow.spacing = 8
        sizeRow.setCustomSpacing(12, after: sizeLabel)
        sizeRow.setCustomSpacing(16, after: resizeButton)

        // The region table.
        regionList.orientation = .vertical
        regionList.alignment = .leading
        regionList.spacing = 0
        regionList.setAX("\(Self.id)-regions")
        let listHolder = FlippedView()
        regionList.translatesAutoresizingMaskIntoConstraints = false
        listHolder.addSubview(regionList)
        listScroll.hasVerticalScroller = true
        listScroll.autohidesScrollers = true
        // One floating over the rows would take the press on a row's remove button.
        listScroll.scrollerStyle = .legacy
        listScroll.borderType = .bezelBorder
        listScroll.drawsBackground = false
        listHolder.translatesAutoresizingMaskIntoConstraints = false
        listScroll.documentView = listHolder
        listScroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        NSLayoutConstraint.activate([
            listHolder.topAnchor.constraint(equalTo: listScroll.contentView.topAnchor),
            listHolder.leadingAnchor.constraint(equalTo: listScroll.contentView.leadingAnchor),
            listHolder.widthAnchor.constraint(equalTo: listScroll.contentView.widthAnchor),
            regionList.topAnchor.constraint(equalTo: listHolder.topAnchor),
            regionList.leadingAnchor.constraint(equalTo: listHolder.leadingAnchor),
            regionList.trailingAnchor.constraint(equalTo: listHolder.trailingAnchor),
            regionList.bottomAnchor.constraint(equalTo: listHolder.bottomAnchor),
            listScroll.widthAnchor.constraint(greaterThanOrEqualToConstant: 220),
            listScroll.heightAnchor.constraint(equalToConstant: Self.regionListHeight),
        ])

        // The selected region's box.
        regionHeading.setAX("\(Self.id)-region-heading")
        regionHeading.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        number(regionWidthField, "region-width", loc("stageEditor.regionWidth"))
        number(regionHeightField, "region-height", loc("stageEditor.regionHeight"))
        number(lowerLeftXField, "lower-left-x", loc("stageEditor.lowerLeftX"))
        number(lowerLeftYField, "lower-left-y", loc("stageEditor.lowerLeftY"))
        value(upperRightXLabel, "upper-right-x")
        value(upperRightYLabel, "upper-right-y")
        aspectLock.setAX("\(Self.id)-aspect-lock", label: loc("stageEditor.aspectLock"))
        aspectLock.setButtonType(.pushOnPushOff)
        aspectLock.isBordered = false
        aspectLock.imagePosition = .imageOnly
        aspectLock.toolTip = loc("stageEditor.aspectLock.tip")
        aspectLock.target = self
        aspectLock.action = #selector(lockClicked)
        aspectLock.widthAnchor.constraint(equalToConstant: 18).isActive = true
        let params = NSGridView(views: [
            [label("stageEditor.regionSize"), regionWidthField, aspectLock, regionHeightField],
            [label("stageEditor.lowerLeft"), lowerLeftXField, NSGridCell.emptyContentView, lowerLeftYField],
            [label("stageEditor.upperRight"), upperRightXLabel, NSGridCell.emptyContentView, upperRightYLabel],
        ])
        params.rowAlignment = .firstBaseline
        params.rowSpacing = 8
        params.columnSpacing = 6
        params.column(at: 0).xPlacement = .trailing
        params.column(at: 2).xPlacement = .center
        params.cell(atColumnIndex: 2, rowIndex: 0).yPlacement = .center
        params.cell(atColumnIndex: 2, rowIndex: 0).rowAlignment = .none
        let blendIDs = ["top", "left", "right", "bottom"]
        for (i, f) in blendFields.enumerated() {
            number(f, "blend-\(blendIDs[i])", loc("stageEditor.blend.\(blendIDs[i])"), width: 46)
            f.alignment = .center
        }
        autoBlendCheck.setAX("\(Self.id)-blend-auto", label: loc("stageEditor.blend.auto"))
        small(autoBlendCheck)
        autoBlendCheck.target = self
        autoBlendCheck.action = #selector(autoBlendClicked)
        autoBlendCheck.toolTip = loc("stageEditor.blend.auto.tip")
        let blendTitle = label("stageEditor.blend")
        blendTitle.alignment = .center
        let cross = NSGridView(views: [
            [NSGridCell.emptyContentView, blendFields[0], NSGridCell.emptyContentView],
            [blendFields[1], NSGridCell.emptyContentView, blendFields[2]],
            [NSGridCell.emptyContentView, blendFields[3], NSGridCell.emptyContentView],
        ])
        cross.rowSpacing = 4
        cross.columnSpacing = 4
        let blendStack = NSStackView(views: [blendTitle, cross, autoBlendCheck])
        blendStack.orientation = .vertical
        blendStack.alignment = .centerX
        blendStack.spacing = 6
        let boxRow = NSStackView(views: [params, blendStack])
        boxRow.alignment = .top
        boxRow.spacing = 14
        // The rows keep their own spacing; the room left over goes below them.
        for v in [params, cross, blendStack, boxRow] as [NSView] {
            v.setContentHuggingPriority(.required, for: .vertical)
            v.setContentHuggingPriority(.required, for: .horizontal)
        }
        let boxFill = NSView()
        boxFill.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        let boxStack = NSStackView(views: [regionHeading, boxRow, boxFill])
        boxStack.orientation = .vertical
        boxStack.alignment = .leading
        boxStack.spacing = 6
        boxStack.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 10, right: 10)
        regionBox.boxType = .custom
        regionBox.cornerRadius = 6
        regionBox.borderWidth = 1
        regionBox.borderColor = .separatorColor
        regionBox.fillColor = .clear
        regionBox.contentViewMargins = .zero
        regionBox.contentView = boxStack
        regionBox.setAX("\(Self.id)-region-box")
        // The box keeps its own width; the table takes the rest of the row, as QLab 5's does.
        regionBox.widthAnchor.constraint(equalToConstant: Self.regionBoxWidth).isActive = true
        regionBox.setContentCompressionResistancePriority(.required, for: .horizontal)
        let tableBox = NSStackView(views: [buildRegionTitles(), listScroll])
        tableBox.orientation = .vertical
        tableBox.alignment = .leading
        tableBox.spacing = 2
        let middle = NSStackView(views: [tableBox, regionBox, warping.box])
        middle.alignment = .top
        middle.distribution = .fill
        middle.spacing = 12
        // With no row in it the table asks for no width of its own: it still takes what is left.
        tableBox.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        tableBox.heightAnchor.constraint(equalTo: regionBox.heightAnchor).isActive = true
        listScroll.widthAnchor.constraint(equalTo: tableBox.widthAnchor).isActive = true
        tableBox.arrangedSubviews[0].widthAnchor.constraint(equalTo: tableBox.widthAnchor).isActive = true
        warping.box.heightAnchor.constraint(equalTo: regionBox.heightAnchor).isActive = true
        tabControl.setAX("\(Self.id)-tabs", label: loc("stageEditor.tabs"))
        tabControl.selectedSegment = 0
        tabControl.setWidth(130, forSegment: 0)
        tabControl.setWidth(130, forSegment: 1)
        tabControl.target = self
        tabControl.action = #selector(tabChosen)

        newRegionPopup.setAX("\(Self.id)-new-region", label: loc("stageEditor.newRegion"))
        small(newRegionPopup)
        newRegionPopup.target = self
        newRegionPopup.action = #selector(newRegionChosen(_:))
        newRegionPopup.setContentHuggingPriority(.required, for: .horizontal)

        // The canvas: fitted to the scroll view, or at a scale (then scrolled when larger).
        canvas.setAX("\(Self.id)-canvas", label: loc("stageEditor.canvas"))
        canvas.onSelect = { [weak self] i in self?.select(index: i) }
        canvas.onRegionChanged = { [weak self] i, b, final in self?.regionDragged(i, b, final: final) }
        canvas.onDrawn = { [weak self] b in self?.regionDrawn(b) }
        canvas.onNudge = { [weak self] dx, dy, resize in self?.regionNudged(dx, dy, resize: resize) }
        modeControl.setAX("\(Self.id)-mode", label: loc("stageEditor.mode"))
        small(modeControl)
        modeControl.selectedSegment = 0
        modeControl.target = self
        modeControl.action = #selector(modeChanged)
        gridOptionsButton.setAX("\(Self.id)-grid-options", label: loc("stageEditor.gridOptions"))
        small(gridOptionsButton)
        gridOptionsButton.bezelStyle = .rounded
        gridOptionsButton.target = self
        gridOptionsButton.action = #selector(gridOptionsClicked)
        buildGridPopover()
        canvas.translatesAutoresizingMaskIntoConstraints = true
        canvasScroll.documentView = canvas
        canvasScroll.hasVerticalScroller = true
        canvasScroll.hasHorizontalScroller = true
        canvasScroll.autohidesScrollers = true
        canvasScroll.drawsBackground = true
        canvasScroll.backgroundColor = .underPageBackgroundColor
        canvasScroll.borderType = .noBorder
        canvasScroll.setAX("\(Self.id)-canvas-scroll")
        canvasScroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        canvasScroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        canvasScroll.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        canvasScroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 120).isActive = true

        // The foot: guides on the left, the scale on the right.
        guidesCheck.setAX("\(Self.id)-guides", label: loc("stageEditor.guides"))
        small(guidesCheck)
        guidesCheck.allowsMixedState = true
        guidesCheck.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(700), for: .horizontal)
        guidesCheck.target = self
        guidesCheck.action = #selector(guidesClicked)
        guidesCheck.toolTip = loc("stageEditor.guides.tip")
        scalePopup.setAX("\(Self.id)-scale", label: loc("stageEditor.scale"))
        small(scalePopup)
        scalePopup.addItem(withTitle: loc("stageEditor.scale.fit"))
        scalePopup.lastItem?.representedObject = 0
        for p in Self.scales {
            scalePopup.addItem(withTitle: String(format: loc("stageEditor.scale.percent"), p))
            scalePopup.lastItem?.representedObject = p
        }
        scalePopup.target = self
        scalePopup.action = #selector(scaleChosen)
        scalePopup.setContentHuggingPriority(.required, for: .horizontal)
        scalePopup.setContentCompressionResistancePriority(.required, for: .horizontal)
        let foot = NSStackView(views: [gridOptionsButton, guidesCheck])
        foot.addView(warping.guidesLabel, in: .trailing)
        foot.addView(warping.guidesPopup, in: .trailing)
        foot.addView(scalePopup, in: .trailing)
        foot.setCustomSpacing(4, after: warping.guidesLabel)
        foot.spacing = 12

        messageLabel.setAX("\(Self.id)-message")
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let divider = NSBox()
        divider.boxType = .separator
        let footDivider = NSBox()
        footDivider.boxType = .separator
        number(gammaField, "blend-gamma", loc("stageEditor.gamma"), width: 46)
        gammaField.toolTip = loc("stageEditor.gamma.tip")
        regionTools.setViews([newRegionPopup, modeControl], in: .leading)
        regionTools.setViews([label("stageEditor.gamma"), gammaField], in: .trailing)
        regionTools.spacing = 10
        let stack = NSStackView(views: [
            nameRow, sizeRow, tabControl, divider, middle, regionTools, warping.tools, canvasScroll, warping.scroll,
            messageLabel, footDivider, foot,
        ])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 14, left: 16, bottom: 10, right: 16)
        stack.setCustomSpacing(0, after: canvasScroll)
        stack.setCustomSpacing(0, after: warping.scroll)
        stack.setCustomSpacing(0, after: tabControl)
        stack.setCustomSpacing(4, after: messageLabel)
        for v in [nameRow, sizeRow, divider, middle, regionTools, warping.tools, footDivider, foot] {
            v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -32).isActive = true
        }
        // The canvas runs to the window's sides, as a stage editor's does.
        canvasScroll.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        warping.scroll.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        showTab(warping: false)
        messageLabel.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -32).isActive = true
        return stack
    }

    // MARK: Drawing

    var stage: ModelObject? { store.model?.stages.first { $0.id == stageID } }
    var routes: [ModelObject] { store.model?.routes ?? [] }

    /// The regions as the model holds them now.
    var regions: [RegionRow] { stage.map(RegionRow.of) ?? [] }

    /// The routes the stage's regions are sent to, in route order, each once (a region with no
    /// route, or one the workspace lacks, adds none).
    var guidedRoutes: [ModelID] {
        let used = Set(regions.compactMap(\.route))
        return routes.map(\.id).filter { used.contains($0) }
    }

    /// The guides box's state: on when every route of the stage shows its guides, off when none
    /// does, mixed between.
    private var guidesState: NSControl.StateValue {
        let shown = guidedRoutes.map { store.videoOutputs.route($0)?.guides ?? false }
        if shown.isEmpty || !shown.contains(true) { return .off }
        return shown.contains(false) ? .mixed : .on
    }

    /// This stage's entry in the engine's `video_outputs`: its grids and their shade.
    private var gridEntry: StageEntry? { store.videoOutputs.stage(stageID) }

    /// Greys what another computer's show does not allow.
    private let remoteLock = RemoteLock()

    /// The rights in another computer's show, or the link to it, changed: what is typed when it locks is dropped,
    /// as it could not be sent.
    private func lockForRights() {
        if store.editRefusal != nil, let field = (window?.firstResponder as? NSTextView)?.delegate as? NSTextField {
            field.abortEditing()
        }
        messageLabel.stringValue = ""
        drawn = nil
        render()
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    private func routeName(_ id: ModelID?) -> String? {
        guard let id else { return nil }
        return routes.first { $0.id == id }?.raw["name"]?.stringValue
    }

    /// The stage's size.
    private var stageSize: (Int, Int) {
        (Int(stage?.raw["width"]?.doubleValue ?? 0), Int(stage?.raw["height"]?.doubleValue ?? 0))
    }

    /// The layer as its field shows it: a word for the top and the bottom, else the number.
    static func layerText(_ layer: Int) -> String {
        switch layer {
        case StageLayer.top: return loc("stageEditor.layer.top")
        case StageLayer.bottom: return loc("stageEditor.layer.bottom")
        default: return String(layer)
        }
    }

    /// A layer typed: a whole number from the bottom to the top, or either word; nil otherwise.
    static func layer(typed text: String) -> Int? {
        let t = text.trimmingCharacters(in: .whitespaces)
        if t.caseInsensitiveCompare(loc("stageEditor.layer.top")) == .orderedSame { return StageLayer.top }
        if t.caseInsensitiveCompare(loc("stageEditor.layer.bottom")) == .orderedSame { return StageLayer.bottom }
        guard let n = Int(t), (StageLayer.bottom...StageLayer.top).contains(n) else { return nil }
        return n
    }

    /// Draws the window from the model: a field typed in and not committed keeps its text.
    func render() {
        guard let raw = stage?.raw else {
            // The stage is gone (removed here or by another client): its editor goes with it, and
            // an undo that brings the stage back does not reopen it.
            if seenStage, store.model != nil { closeGone() }
            return
        }
        seenStage = true
        let regions = self.regions
        if let id = selectWhenAdded, regions.contains(where: { $0.id == id }) {
            selected = id
            selectWhenAdded = nil
        }
        // A selected region that goes (an undo of a drawn one) is selected again when it comes back
        // (its redo), as a cue is.
        if let id = selected, !regions.contains(where: { $0.id == id }) { vanishedSelection = id }
        if let id = vanishedSelection, regions.contains(where: { $0.id == id }) {
            selected = id
            vanishedSelection = nil
        }
        if selected == nil || !regions.contains(where: { $0.id == selected }) { selected = regions.first?.id }
        let (width, height) = stageSize
        let state = Drawn(
            name: raw["name"]?.stringValue ?? "", layer: Int(raw["layer"]?.doubleValue ?? 1),
            keepBlack: raw["keep_black"] == .bool(true), width: width, height: height, regions: regions,
            routes: routes.map { "\($0.id.raw)\u{0}\(VideoSettingsPane.routeTitle($0, outputs: store.videoOutputs))" },
            selected: selected, guides: guidesState, guided: !guidedRoutes.isEmpty, locked: aspectLock.state == .on,
            grids: gridEntry?.grids ?? [], shade: gridEntry?.gridShade ?? "dark",
            warping: tabControl.selectedSegment == 1,
            kinds: routes.map { $0.raw["warp"]?.stringValue ?? "" },
            gamma: raw["blend_gamma"]?.doubleValue ?? BlendGamma.standard,
            mask: raw["mask"]?.stringValue, maskProblem: gridEntry?.maskProblem,
            blendsOff: gridEntry?.gridBlendsOff ?? false)
        guard state != drawn else { return }
        remoteLock.lift(store)
        defer {
            // The mask is a file there; the grids and guides are drawn on its displays.
            let theirs = [loadMaskButton, clearMaskButton, guidesCheck, gridOptionsButton] + gridChecks
            remoteLock.put(store, over: window?.contentView, theirs: theirs, open: [scalePopup, tabControl])
        }
        let regionsChanged =
            drawn?.regions.map(\.placing) != state.regions.map(\.placing) || drawn?.routes != state.routes
        let sizeChanged = drawn?.width != width || drawn?.height != height
        drawn = state
        window?.title = String(format: loc("stageEditor.title"), state.name)
        guidesCheck.isEnabled = state.guided
        guidesCheck.state = state.guides
        show(nameField, state.name)
        show(layerField, Self.layerText(state.layer))
        layerStepper.integerValue = state.layer
        sizeLabel.stringValue = String(format: loc("settings.video.resolution"), String(width), String(height))
        blackCheck.state = state.keepBlack ? .on : .off
        show(gammaField, BlendGamma.text(state.gamma))
        if let mask = state.mask {
            let name = (mask as NSString).lastPathComponent
            maskText.stringValue =
                state.maskProblem.map { String(format: loc("stageEditor.mask.problem"), name, $0) } ?? name
            maskText.textColor = state.maskProblem == nil ? .labelColor : .systemRed
            maskText.toolTip = mask
            maskText.lineBreakMode = .byTruncatingMiddle
        } else {
            maskText.stringValue = loc("stageEditor.mask.hint")
            maskText.textColor = .secondaryLabelColor
            maskText.toolTip = loc("stageEditor.mask.tip")
            maskText.lineBreakMode = .byTruncatingTail
        }
        clearMaskButton.isHidden = state.mask == nil
        edgeBlendsSwitch.state = state.blendsOff ? .off : .on
        aspectLock.image = (state.locked ? Icon.aspectLocked : Icon.aspectUnlocked).image(
            loc("stageEditor.aspectLock"), compact: true)
        if regionsChanged || regionRows.count != regions.count { buildRegionList(regions) }
        for (i, r) in regions.enumerated() {
            regionChips[i].isSelected = r.id == selected
            regionRows[i].isSelected = r.id == selected
            regionThumbnails[i].stageSize = NSSize(width: width, height: height)
            regionThumbnails[i].regionBounds = r.bounds
        }
        if let id = selected, id != scrolledTo || regionsChanged,
            let row = regionRows.first(where: { $0.tag == regions.firstIndex { $0.id == id } })
        {
            scrolledTo = id
            // The new selection's row is scrolled into the table (a region drawn past the visible rows).
            regionList.layoutSubtreeIfNeeded()
            row.enclosingScrollView?.documentView?.layoutSubtreeIfNeeded()
            row.scrollToVisible(row.bounds)
        }
        fillNewRegionPopup()
        let index = regions.firstIndex { $0.id == selected }
        let region = index.map { regions[$0] }
        let regionFields = [regionWidthField, regionHeightField, lowerLeftXField, lowerLeftYField]
        for f in regionFields { f.isEnabled = region != nil }
        aspectLock.isEnabled = region != nil
        autoBlendCheck.isEnabled = region != nil
        let inForce = blendsInForce(regions)
        for f in blendFields {
            // Auto widths are worked out, not typed: shown, read only.
            f.isEnabled = region.map { !$0.blend.auto } ?? false
        }
        if fieldsRegion != region?.id {
            // Another region (or none): what was typed for the old one is dropped, not committed.
            for f in regionFields + blendFields {
                f.abortEditing()
                drawnText[ObjectIdentifier(f)] = nil
            }
            fieldsRegion = region?.id
        }
        if let region, let index {
            regionHeading.stringValue = String(format: loc("stageEditor.regionHeading"), RegionColour.letter(index))
            let corners = Self.corners(region.bounds, stageWidth: width, stageHeight: height)
            show(regionWidthField, String(region.bounds.width))
            show(regionHeightField, String(region.bounds.height))
            show(lowerLeftXField, Self.format(corners.lowerLeft.x))
            show(lowerLeftYField, Self.format(corners.lowerLeft.y))
            upperRightXLabel.stringValue = Self.format(corners.upperRight.x)
            upperRightYLabel.stringValue = Self.format(corners.upperRight.y)
            autoBlendCheck.state = region.blend.auto ? .on : .off
            let widths = region.blend.auto ? inForce[index] : region.blend.sides
            for (f, w) in zip(blendFields, widths) { show(f, String(w)) }
        } else {
            // No region selected: every field shows a dash and takes nothing.
            regionHeading.stringValue = loc("stageEditor.noRegion")
            for f in regionFields + blendFields { show(f, Self.dash) }
            autoBlendCheck.state = .off
            upperRightXLabel.stringValue = Self.dash
            upperRightYLabel.stringValue = Self.dash
        }
        canvas.stageName = state.name
        canvas.stageSize = NSSize(width: width, height: height)
        // The switch in Grid Settings turns the blends off while one of the stage's grids shows.
        let hard = state.blendsOff && !state.grids.isEmpty
        canvas.hatchesOverlaps = !hard
        var shown = regions.enumerated().map { i, r in
            CanvasRegion(
                letter: RegionColour.letter(i), colour: RegionColour.of(i), route: routeName(r.route), bounds: r.bounds,
                grid: state.grids.contains(r.id), blend: hard ? [0, 0, 0, 0] : inForce[i], autoBlend: r.blend.auto)
        }
        // A region under the pointer keeps the place the drag shows until the engine has it.
        if let d = canvas.draggedIndex, shown.indices.contains(d), canvas.regions.indices.contains(d) {
            shown[d].bounds = canvas.regions[d].bounds
        }
        canvas.regions = shown
        canvas.gridLight = state.shade == "light"
        gridShadeControl.selectedSegment = state.shade == "light" ? 1 : 0
        gridTitle.stringValue = String(format: loc("stageEditor.gridOptions.title"), state.name)
        for (i, r) in regions.enumerated() where gridChecks.indices.contains(i) {
            gridChecks[i].state = state.grids.contains(r.id) ? .on : .off
        }
        showAllGridsButton.isEnabled = !regions.isEmpty
        hideAllGridsButton.isEnabled = !regions.isEmpty
        exportGridButton.isEnabled = width > 0 && height > 0
        if !modeDecided {
            // A stage with no region opens ready to draw one.
            modeDecided = true
            setMode(drawing: regions.isEmpty)
        }
        canvas.selected = index
        if state.warping {
            warping.render(regions: regions, selected: index)
            // The route shown, or its size, may have changed: the canvas is sized for it.
            layoutCanvas()
        } else if sizeChanged {
            layoutCanvas()
        }
    }

    /// Each region's blend widths in force, as the engine works them out: a region on no route of
    /// the workspace is not blended against.
    func blendsInForce(_ regions: [RegionRow]) -> [[Int]] {
        let known = Set(routes.map(\.id))
        return EdgeBlend.inForce(regions) { $0.route.map(known.contains) ?? false }
    }

    /// What an empty region field shows.
    static let dash = "—"

    /// Shows `text` in `field` unless the operator has typed something else there and not
    /// committed it.
    func show(_ field: NSTextField, _ text: String) {
        let key = ObjectIdentifier(field)
        if let editor = field.currentEditor(), editor.string != drawnText[key] { return }
        field.stringValue = text
        field.currentEditor()?.string = text
        drawnText[key] = text
    }

    /// The region table's column titles, laid out as a row is: the letter and colour dot, the
    /// thumbnail, the route, the Grid box, the remove button.
    private func buildRegionTitles() -> NSView {
        func title(_ key: String, width: CGFloat? = nil) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
            l.textColor = .secondaryLabelColor
            l.lineBreakMode = .byTruncatingTail
            l.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(250), for: .horizontal)
            if let width { l.widthAnchor.constraint(equalToConstant: width).isActive = true }
            return l
        }
        let route = title("stageEditor.column.route")
        route.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let blank = NSView()
        blank.widthAnchor.constraint(equalToConstant: 6).isActive = true
        let row = regionTitles
        for v in [
            title("stageEditor.column.region", width: 42),
            title("stageEditor.column.preview", width: RegionThumbnail.size.width),
            route, title("stageEditor.column.grid", width: 24), blank,
        ] {
            row.addArrangedSubview(v)
        }
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 8
        row.edgeInsets = NSEdgeInsets(top: 0, left: 6, bottom: 0, right: 6)
        row.setAX("\(Self.id)-region-header")
        return row
    }

    /// The region table's rows: letter, colour dot, thumbnail, route pop-up, remove.
    private func buildRegionList(_ regions: [RegionRow]) {
        for row in regionRows { row.removeFromSuperview() }
        regionRows = []
        regionLetters = []
        regionChips = []
        regionThumbnails = []
        regionRoutePopups = []
        regionRemoveButtons = []
        gridChecks = []
        let (width, height) = stageSize
        for (i, r) in regions.enumerated() {
            let n = i + 1
            let letter = RegionColour.letter(i)
            let letterLabel = NSTextField(labelWithString: letter)
            letterLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
            letterLabel.alignment = .center
            letterLabel.widthAnchor.constraint(equalToConstant: 18).isActive = true
            letterLabel.setAX("\(Self.id)-region-letter-\(n)")
            let chip = RegionChip()
            chip.letter = letter
            chip.colour = RegionColour.of(i)
            chip.tag = i
            chip.target = self
            chip.action = #selector(chipClicked(_:))
            chip.setAX("\(Self.id)-region-\(n)", label: String(format: loc("stageEditor.region.ax"), letter))
            let thumbnail = RegionThumbnail()
            thumbnail.colour = RegionColour.of(i)
            thumbnail.stageSize = NSSize(width: width, height: height)
            thumbnail.regionBounds = r.bounds
            thumbnail.setAX(
                "\(Self.id)-region-thumbnail-\(n)", label: String(format: loc("stageEditor.thumbnail.ax"), letter))
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            popup.cell = MiddleCutPopUpCell(textCell: "", pullsDown: false)
            small(popup)
            let menu = NSMenu()
            let none = NSMenuItem(title: loc("stageEditor.noRoute"), action: nil, keyEquivalent: "")
            menu.addItem(none)
            if !routes.isEmpty { menu.addItem(.separator()) }
            var chosen = none
            for route in routes {
                let item = NSMenuItem(
                    title: VideoSettingsPane.routeTitle(route, outputs: store.videoOutputs), action: nil,
                    keyEquivalent: "")
                item.representedObject = route.id.raw
                menu.addItem(item)
                if route.id == r.route { chosen = item }
            }
            popup.menu = menu
            popup.select(chosen)
            // The closed pop-up may cut the title (`MiddleCutPopUpCell`): the tip has it whole.
            popup.toolTip = chosen.title
            popup.tag = i
            popup.identifier = NSUserInterfaceItemIdentifier(r.id.raw)
            popup.target = self
            popup.action = #selector(regionRouteChosen(_:))
            popup.setAX(
                "\(Self.id)-region-route-\(n)", label: String(format: loc("stageEditor.regionRoute.ax"), letter))
            popup.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            popup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(250), for: .horizontal)
            popup.widthAnchor.constraint(greaterThanOrEqualToConstant: 80).isActive = true
            let gridCheck = NSButton(checkboxWithTitle: "", target: self, action: #selector(gridClicked(_:)))
            gridCheck.identifier = NSUserInterfaceItemIdentifier(r.id.raw)
            gridCheck.setAX(
                "\(Self.id)-region-grid-\(n)", label: String(format: loc("stageEditor.grid.ax"), letter))
            gridCheck.toolTip = loc("stageEditor.grid.tip")
            let remove = NSButton(title: "", target: self, action: #selector(removeRegionClicked(_:)))
            remove.image = Icon.fieldClear.image(loc("settings.video.remove"), compact: true)
            remove.isBordered = false
            remove.imagePosition = .imageOnly
            remove.tag = i
            remove.identifier = NSUserInterfaceItemIdentifier(r.id.raw)
            remove.setAX(
                "\(Self.id)-region-remove-\(n)", label: String(format: loc("stageEditor.removeRegion.ax"), letter))
            let row = RegionRowView(views: [letterLabel, chip, thumbnail, popup, gridCheck, remove])
            row.tag = i
            row.onClick = { [weak self] in self?.select(index: i) }
            regionList.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: regionList.widthAnchor).isActive = true
            regionRows.append(row)
            regionLetters.append(letterLabel)
            regionChips.append(chip)
            regionThumbnails.append(thumbnail)
            regionRoutePopups.append(popup)
            gridChecks.append(gridCheck)
            regionRemoveButtons.append(remove)
        }
        keepTitlesOverRows()
    }

    /// With more rows than the table shows, its scroll bar takes room from them and not from their titles above.
    private func keepTitlesOverRows() {
        let overflows = regionList.fittingSize.height > Self.regionListHeight - 2  // its border
        let bar = NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
        regionTitles.edgeInsets.right = 6 + (overflows ? bar : 0)
    }

    /// The new-region pop-up: a region on each route, or on none. Rebuilt only when its items
    /// change, so a pick is not dropped by a redraw that lands while the menu is open.
    private func fillNewRegionPopup() {
        let titles = routes.map { VideoSettingsPane.routeTitle($0, outputs: store.videoOutputs) }
        let key = zip(routes, titles).map { "\($0.id.raw)\u{0}\($1)" }
        guard key != shownNewRegionItems else { return }
        shownNewRegionItems = key
        let menu = NSMenu()
        menu.addItem(withTitle: loc("stageEditor.newRegion"), action: nil, keyEquivalent: "")
        for (route, title) in zip(routes, titles) {
            let item = NSMenuItem(
                title: String(format: loc("stageEditor.newRegionOn"), title), action: nil, keyEquivalent: "")
            item.representedObject = route.id.raw
            menu.addItem(item)
        }
        if !routes.isEmpty { menu.addItem(.separator()) }
        let none = NSMenuItem(title: loc("stageEditor.newRegionNone"), action: nil, keyEquivalent: "")
        none.representedObject = ""
        menu.addItem(none)
        newRegionPopup.menu = menu
    }

    /// The scale chosen at the foot: nil fits the stage to the canvas's room.
    var canvasScale: Int? {
        let p = scalePopup.selectedItem?.representedObject as? Int ?? 0
        return p > 0 ? p : nil
    }

    /// Sizes the canvas in its scroll view: the whole room when fitted, else the stage at the
    /// chosen scale (a stage pixel is that percent of a point) with its margin, scrolled when larger.
    func layoutCanvas() {
        let warpingShown = tabControl.selectedSegment == 1
        let scroll = warpingShown ? warping.scroll : canvasScroll
        let view: NSView = warpingShown ? warping.canvas : canvas
        let room = scroll.contentView.bounds.size
        guard let p = canvasScale else {
            view.frame = NSRect(origin: .zero, size: room)
            return
        }
        let (w, h) =
            warpingShown
            ? (Int(warping.canvas.routeSize.width), Int(warping.canvas.routeSize.height)) : stageSize
        let m = (warpingShown ? WarpCanvasView.margin : StageCanvasView.margin) * 2
        let size = NSSize(
            width: max(room.width, (CGFloat(w) * CGFloat(p) / 100).rounded() + m),
            height: max(room.height, (CGFloat(h) * CGFloat(p) / 100).rounded() + m))
        view.frame = NSRect(origin: .zero, size: size)
    }

    /// Which tab shows: Layout's box, tools and canvas, or Warping's.
    func showTab(warping on: Bool) {
        tabControl.selectedSegment = on ? 1 : 0
        for v in [regionBox, regionTools, canvasScroll] as [NSView] { v.isHidden = on }
        for v in [warping.box, warping.tools, warping.scroll, warping.guidesLabel, warping.guidesPopup] as [NSView] {
            v.isHidden = !on
        }
    }

    @objc func tabChosen() {
        endTyping()
        showTab(warping: tabControl.selectedSegment == 1)
        window?.contentView?.layoutSubtreeIfNeeded()
        redraw()
        layoutCanvas()
    }

    /// A region's lower-left and upper-right corners measured from the stage's centre, x to the
    /// right and y upwards (QLab 5 manual p. 229), in pixels (a half where the stage's size is odd).
    static func corners(_ b: RegionBounds, stageWidth: Int, stageHeight: Int) -> (
        lowerLeft: (x: Double, y: Double), upperRight: (x: Double, y: Double)
    ) {
        let cx = Double(stageWidth) / 2
        let cy = Double(stageHeight) / 2
        return (
            (Double(b.x) - cx, cy - Double(b.y + b.height)),
            (Double(b.x + b.width) - cx, cy - Double(b.y))
        )
    }

    /// A corner coordinate: whole numbers as such, a half with one decimal.
    static func format(_ v: Double) -> String {
        Int(exactly: v).map(String.init) ?? String(format: "%.1f", v)
    }

    /// The stage went: the window closes and the settings window forgets it.
    private func closeGone() {
        seenStage = false
        resizeDialog?.cancel()
        for f in [
            nameField, layerField, regionWidthField, regionHeightField, lowerLeftXField, lowerLeftYField,
            warping.centreXField, warping.centreYField, warping.pointXField, warping.pointYField,
        ] {
            f.abortEditing()
        }
        close()
        onGone?()
    }

    // MARK: Selecting

    /// Selects region `index` (the Layout and Warping canvases and the table).
    func selectRegion(index: Int) { select(index: index) }

    /// Draws every control again from the model.
    func redraw() {
        drawn = nil
        render()
    }

    /// Whether a field's text was changed since it was drawn (so its end commits it); either way
    /// it is no longer being typed in.
    func committed(_ field: NSTextField) -> Bool {
        let key = ObjectIdentifier(field)
        let unchanged = field.stringValue == drawnText[key]
        drawnText[key] = field.stringValue
        return !unchanged && stage != nil
    }

    private func select(index: Int) {
        let regions = self.regions
        guard regions.indices.contains(index) else { return }
        endTyping()
        selected = regions[index].id
        render()
    }

    /// Ends the typing in a field, which commits it (before what the operator clicked next).
    /// True when typing ended: that edit's reason, if refused, must stand.
    @discardableResult
    func endTyping() -> Bool {
        guard window?.firstResponder is NSText else { return false }
        window?.makeFirstResponder(nil)
        return true
    }

    @objc private func chipClicked(_ sender: RegionChip) { select(index: sender.tag) }

    @objc private func scaleChosen() {
        layoutCanvas()
        if canvasScale != nil {
            // The stage's centre in view, as a zoom does.
            let warpingShown = tabControl.selectedSegment == 1
            let view: NSView = warpingShown ? warping.canvas : canvas
            let room = (warpingShown ? warping.scroll : canvasScroll).contentView.bounds.size
            view.scroll(
                NSPoint(
                    x: max(0, (view.frame.width - room.width) / 2), y: max(0, (view.frame.height - room.height) / 2)))
        }
    }

    @objc private func lockClicked() {
        endTyping()
        render()
    }

    // MARK: Editing

    /// Runs `edit` after the edits before it; a refusal shows why, and every field shows the
    /// model's value again. `typed` is true for a click that ended typing: the typed value's
    /// reason (shown now, or on its way from the engine) is not cleared by the click's edit.
    func edit(after typed: Bool = false, _ body: @escaping @MainActor () async -> Result<OkBody, EngineError>) {
        if !typed { messageLabel.stringValue = "" }
        if let code = store.editRefusal {
            return refuse(EngineError.engine(code: code, message: "").detailText)
        }
        let previous = editing
        editing = Task { [weak self] in
            await previous?.value
            let result = await body()
            guard let self else { return }
            if case .failure(let e) = result {
                self.messageLabel.stringValue =
                    self.stage == nil ? loc("settings.video.gone") : e.detailText
            }
            self.drawn = nil
            self.render()
        }
    }

    /// Refuses a value here: says why and shows the model's values again.
    func refuse(_ reason: String) {
        messageLabel.stringValue = reason
        drawn = nil
        render()
    }

    private func setStage(after typed: Bool = false, _ property: [String: JSONValue]) {
        let id = stageID
        edit(after: typed) { [store] in await store.send(command: .setStage(id, .object(property))) }
    }

    /// Auto ticked takes the widths from the overlaps again (the typed ones are dropped);
    /// unticked starts the typed widths from those shown, so nothing changes on the output.
    @objc func autoBlendClicked() {
        let typed = endTyping()
        guard let region = regions.first(where: { $0.id == fieldsRegion }),
            let index = regions.firstIndex(where: { $0.id == region.id })
        else { return }
        let auto = autoBlendCheck.state == .on
        var blend = EdgeBlend(auto: auto)
        if !auto { blend.sides = blendsInForce(regions)[index] }
        guard blend != region.blend else { return }
        let stage = stageID
        edit(after: typed) { [store] in await store.send(command: .setRegionBlend(stage: stage, region.id, blend)) }
    }

    /// Chooses a still image for the stage's mask.
    @objc private func loadMaskClicked() {
        let typed = endTyping()
        guard presentsDialogs, let window else { return }
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.image]
        panel.message = loc("stageEditor.mask.tip")
        StandBack.beginSheet(panel, for: window) { [weak self] response in
            guard response == .OK, let url = panel.url else { return }
            self?.loadMask(url, after: typed)
        }
    }

    /// Sets the stage's mask to the image at `url`: one undo step.
    func loadMask(_ url: URL, after typed: Bool = false) {
        setStage(after: typed, ["type": .string("mask"), "value": .string(url.path)])
    }

    @objc func clearMaskClicked() {
        let typed = endTyping()
        setStage(after: typed, ["type": .string("mask"), "value": .null])
    }

    @objc func edgeBlendsSwitched() {
        let on = edgeBlendsSwitch.state == .on
        let stage = stageID
        edit { [store] in await store.setGridBlends(stage, blends: on) }
    }

    @objc private func blackClicked() {
        let on = blackCheck.state == .on
        let typed = endTyping()
        setStage(after: typed, ["type": .string("keep_black"), "value": .bool(on)])
    }

    @objc private func layerStepped() {
        let typed = endTyping()
        let layer = layerStepper.integerValue
        guard layer != drawn?.layer else { return }
        show(layerField, Self.layerText(layer))
        setStage(after: typed, ["type": .string("layer"), "value": .int(Int64(layer))])
    }

    /// Shows the guides on every route of the stage, unless all show them already: then hides
    /// them all (a mixed box shows the rest). Decided from what the routes show, whatever state
    /// the click left the box in; the box is then drawn from the engine.
    @objc private func guidesClicked() {
        let typed = endTyping()
        let routes = guidedRoutes
        let show = guidesState != .on
        guard !routes.isEmpty else { return }
        edit(after: typed) { [store] in await store.setRouteGuides(routes, show: show) }
    }

    /// Opens the resize dialog on the stage's size; its OK sends the new size and regions as one
    /// undo step, its Cancel nothing.
    @objc func resizeClicked() {
        let typed = endTyping()
        guard resizeDialog == nil else {
            resizeDialog?.window?.makeKeyAndOrderFront(nil)
            return
        }
        let (width, height) = stageSize
        let dialog = ResizeStageDialog(width: width, height: height, regions: regions)
        resizeDialog = dialog
        dialog.onDone = { [weak self] result in
            guard let self else { return }
            self.resizeDialog = nil
            guard let result else { return }
            let id = self.stageID
            let command: Command
            switch result.mode {
            case .scale:
                // The engine scales the regions with the stage (rounded, kept inside).
                command = .setStage(
                    id,
                    .object([
                        "type": .string("size"), "width": .int(Int64(result.width)),
                        "height": .int(Int64(result.height)),
                    ]))
            case .cropOrPad:
                command = .resizeStage(id, width: result.width, height: result.height, regions: result.regions)
            }
            self.edit(after: typed) { [store] in await store.send(command: command) }
        }
        if presentsDialogs, let parent = window {
            dialog.run(over: parent)
        }
    }

    @objc private func newRegionChosen(_ sender: NSPopUpButton) {
        guard let object = sender.selectedItem?.representedObject as? String else { return }
        let typed = endTyping()
        let (width, height) = stageSize
        let id = ModelID(UUID().uuidString.lowercased())
        let index = regions.count
        selectWhenAdded = id
        let stage = stageID
        let route = object.isEmpty ? nil : ModelID(object)
        // A new region covers the whole stage.
        edit(after: typed) { [store] in
            await store.send(
                command: .addRegion(
                    stage: stage, index: index, id: id, route: route,
                    bounds: RegionBounds(x: 0, y: 0, width: width, height: height)))
        }
    }

    @objc private func regionRouteChosen(_ sender: NSPopUpButton) {
        // The region the pop-up was drawn for, by the id it carries: a menu open while the regions
        // change still delivers its choice, and its tag may by then name another region.
        guard let region = regions.first(where: { $0.id.raw == sender.identifier?.rawValue }) else { return }
        let route = (sender.selectedItem?.representedObject as? String).map { ModelID($0) }
        let typed = endTyping()
        guard route != region.route else { return }
        let stage = stageID
        edit(after: typed) { [store] in
            await store.send(command: .setRegionRoute(stage: stage, region.id, route: route))
        }
    }

    // MARK: Grids

    /// A region's Grid box: shows or hides its grid (a view aid: no undo step, not saved).
    @objc private func gridClicked(_ sender: NSButton) {
        guard let region = regions.first(where: { $0.id.raw == sender.identifier?.rawValue }) else { return }
        let show = sender.state == .on
        let typed = endTyping()
        let stage = stageID
        edit(after: typed) { [store] in await store.setRegionGrids(stage, regions: [region.id], show: show) }
    }

    @objc func showAllGridsClicked() { setAllGrids(true) }
    @objc func hideAllGridsClicked() { setAllGrids(false) }

    private func setAllGrids(_ show: Bool) {
        let ids = regions.map(\.id)
        guard !ids.isEmpty else { return }
        let stage = stageID
        edit { [store] in await store.setRegionGrids(stage, regions: ids, show: show) }
    }

    @objc func gridShadeChanged() {
        let shade = gridShadeControl.selectedSegment == 1 ? "light" : "dark"
        let stage = stageID
        edit { [store] in await store.setGridShade(stage, shade: shade) }
    }

    @objc private func gridOptionsClicked() {
        if gridPopover.isShown {
            gridPopover.close()
        } else {
            gridPopover.show(relativeTo: gridOptionsButton.bounds, of: gridOptionsButton, preferredEdge: .maxY)
        }
    }

    private func buildGridPopover() {
        gridTitle.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        gridTitle.setAX("\(Self.id)-grid-title")
        gridShadeControl.setAX("\(Self.id)-grid-shade", label: loc("stageEditor.grid.appearance"))
        gridShadeControl.selectedSegment = 0
        gridShadeControl.target = self
        gridShadeControl.action = #selector(gridShadeChanged)
        edgeBlendsSwitch.setAX("\(Self.id)-grid-edge-blends", label: loc("stageEditor.grid.edgeBlends"))
        edgeBlendsSwitch.state = .on
        edgeBlendsSwitch.target = self
        edgeBlendsSwitch.action = #selector(edgeBlendsSwitched)
        edgeBlendsSwitch.toolTip = loc("stageEditor.grid.edgeBlends.tip")
        for (button, id, action) in [
            (showAllGridsButton, "grid-show-all", #selector(showAllGridsClicked)),
            (hideAllGridsButton, "grid-hide-all", #selector(hideAllGridsClicked)),
            (exportGridButton, "grid-export", #selector(exportGridClicked)),
        ] {
            button.setAX("\(Self.id)-\(id)", label: button.title)
            button.bezelStyle = .rounded
            button.target = self
            button.action = action
        }
        let appearance = NSStackView(views: [label("stageEditor.grid.appearance"), gridShadeControl])
        let blends = NSStackView(views: [label("stageEditor.grid.edgeBlends"), edgeBlendsSwitch])
        let both = NSStackView(views: [showAllGridsButton, hideAllGridsButton])
        both.distribution = .fillEqually
        let stack = NSStackView(views: [gridTitle, appearance, blends, both, exportGridButton])
        stack.orientation = .vertical
        stack.alignment = .centerX
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 14, left: 16, bottom: 14, right: 16)
        exportGridButton.widthAnchor.constraint(equalTo: both.widthAnchor).isActive = true
        let holder = NSViewController()
        holder.view = stack
        gridPopover.contentViewController = holder
        gridPopover.behavior = .transient
    }

    /// Save Grid Image…: a panel for the PNG's name, then the file.
    @objc private func exportGridClicked() {
        guard presentsDialogs else { return }
        let panel = NSSavePanel()
        panel.allowedFileTypes = ["png"]
        panel.nameFieldStringValue = String(
            format: loc("stageEditor.grid.exportName"), stage?.raw["name"]?.stringValue ?? "Stage")
        panel.canCreateDirectories = true
        gridPopover.close()
        if StandBack.runModal(panel) == .OK, let url = panel.url { exportGrid(to: url) }
    }

    /// Writes the stage's grid, in the chosen appearance, as a PNG of the stage's size to `url`. A
    /// failure (too large, or the folder will not take it) is said in the editor, which stays open.
    func exportGrid(to url: URL) {
        let (width, height) = stageSize
        guard
            let data = StageGrid.png(
                stageWidth: width, stageHeight: height, light: gridShadeControl.selectedSegment == 1)
        else {
            return fail(export: loc("stageEditor.grid.exportTooBig"))
        }
        do {
            try data.write(to: url, options: .atomic)
            messageLabel.stringValue = ""
        } catch {
            fail(export: String(format: loc("stageEditor.grid.exportFailed"), error.localizedDescription))
        }
    }

    private func fail(export reason: String) {
        messageLabel.stringValue = reason
        guard presentsDialogs, let window else { return }
        let alert = NSAlert()
        alert.messageText = loc("stageEditor.grid.exportAlert")
        alert.informativeText = reason
        StandBack.beginSheet(alert, for: window)
    }

    // MARK: Modes and gestures

    var drawing: Bool { canvas.mode == .draw }

    private func setMode(drawing: Bool) {
        canvas.mode = drawing ? .draw : .move
        modeControl.selectedSegment = drawing ? 1 : 0
    }

    @objc private func modeChanged() {
        modeDecided = true
        messageLabel.stringValue = ""
        setMode(drawing: modeControl.selectedSegment == 1)
    }

    /// A region dragged on the canvas: each step goes to the engine as one edit of its bounds, all
    /// the steps of a drag with one key so they are one undo step; the output follows. Steps that
    /// arrive while one is on its way are folded into the latest.
    private func regionDragged(_ index: Int, _ bounds: RegionBounds, final: Bool) {
        let regions = self.regions
        guard regions.indices.contains(index) else { return }
        if dragKey == nil {
            dragCounter += 1
            dragKey = "region-drag-\(dragCounter)"
        }
        let key = dragKey ?? ""
        if final { dragKey = nil }
        guard dragPending != nil || regions[index].bounds != bounds else { return }
        dragPending = (regions[index].id, bounds, key)
        guard !dragScheduled else { return }
        dragScheduled = true
        let stage = stageID
        edit { [weak self, store] in
            self?.dragScheduled = false
            guard let self, let next = self.dragPending else {
                // Folded into an earlier step: nothing left to send.
                return .success(OkBody(revision: nil, data: nil))
            }
            self.dragPending = nil
            return await store.send(
                command: .setRegionBounds(stage: stage, next.region, next.bounds), coalesce: next.key)
        }
    }

    /// A rectangle drawn on the canvas becomes a region on no route, selected; a stage with all
    /// the regions it may have says so instead.
    private func regionDrawn(_ bounds: RegionBounds) {
        guard regions.count < MaxStageRegions.count else {
            messageLabel.stringValue = String(format: loc("stageEditor.tooManyRegions"), MaxStageRegions.count)
            return
        }
        let id = ModelID(UUID().uuidString.lowercased())
        let index = regions.count
        selectWhenAdded = id
        let stage = stageID
        edit { [store] in
            await store.send(command: .addRegion(stage: stage, index: index, id: id, route: nil, bounds: bounds))
        }
    }

    /// An arrow key on the canvas: the selected region steps (or, with Option, is resized); at the
    /// stage's edge nothing happens.
    private func regionNudged(_ dx: Int, _ dy: Int, resize: Bool) {
        guard let region = regions.first(where: { $0.id == selected }) else { return }
        let (width, height) = stageSize
        // A held key repeats faster than the engine answers: each step builds on the last one sent.
        let base = nudgeBase.flatMap { $0.region == region.id ? $0.bounds : nil } ?? region.bounds
        let b = RegionGesture.nudge(base, dx: dx, dy: dy, resize: resize, stageWidth: width, stageHeight: height)
        guard b != base else { return }
        nudgeBase = (region.id, b)
        nudgesSent += 1
        let stage = stageID
        edit { [weak self, store] in
            let result = await store.send(command: .setRegionBounds(stage: stage, region.id, b))
            self?.nudgesSent -= 1
            if self?.nudgesSent == 0 { self?.nudgeBase = nil }
            return result
        }
    }

    @objc private func removeRegionClicked(_ sender: NSButton) {
        guard let region = regions.first(where: { $0.id.raw == sender.identifier?.rawValue }) else { return }
        let typed = endTyping()
        let stage = stageID
        edit(after: typed) { [store] in await store.send(command: .removeRegion(stage: stage, region.id)) }
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField, stage != nil else { return }
        let key = ObjectIdentifier(field)
        let text = field.stringValue.trimmingCharacters(in: .whitespaces)
        let unchanged = field.stringValue == drawnText[key]
        // Committed: no longer typing, whatever the answer (the model's value shows next).
        drawnText[key] = field.stringValue
        guard !unchanged else { return }
        let (width, height) = stageSize
        switch field {
        case nameField:
            guard !text.isEmpty else { return refuse(loc("settings.video.badName")) }
            setStage(["type": .string("name"), "value": .string(field.stringValue)])
        case layerField:
            guard let layer = Self.layer(typed: text) else { return refuse(loc("settings.video.badLayer")) }
            setStage(["type": .string("layer"), "value": .int(Int64(layer))])
        case regionWidthField, regionHeightField, lowerLeftXField, lowerLeftYField:
            regionField(field, text: text, stageWidth: width, stageHeight: height)
        case gammaField:
            guard let gamma = BlendGamma.typed(text) else {
                return refuse(
                    String(
                        format: loc("stageEditor.gamma.bad"), BlendGamma.text(BlendGamma.least),
                        BlendGamma.text(BlendGamma.most)))
            }
            setStage(["type": .string("blend_gamma"), "value": .double(gamma)])
        case _ where blendFields.contains(field):
            blendField(field, text: text)
        default:
            break
        }
    }

    /// A region's size or lower-left corner typed: the corner stays where it is for a size, the
    /// size for a corner. With the lock on, a width sets the height in the same shape and the
    /// other way round. Refused here when the region would not lie wholly inside the stage.
    private func regionField(_ field: NSTextField, text: String, stageWidth: Int, stageHeight: Int) {
        guard let region = regions.first(where: { $0.id == fieldsRegion }) else { return }
        var b = region.bounds
        let bottom = b.y + b.height
        let outside = String(format: loc("stageEditor.outside"), stageWidth, stageHeight)
        switch field {
        case regionWidthField, regionHeightField:
            // Any whole number of a pixel or more: `inside` says whether the region still fits, and
            // no sum here can overflow before it does.
            guard let side = Int(text), side >= 1, side <= MaxStagePixels.side else {
                return refuse(
                    Int(text).map { $0 >= 1 } == true ? outside : loc("stageEditor.badNumber"))
            }
            let locked = aspectLock.state == .on
            if field === regionWidthField {
                b.width = side
                if locked {
                    b.height = max(
                        1, Int((Double(side) * Double(region.bounds.height) / Double(region.bounds.width)).rounded()))
                }
            } else {
                b.height = side
                if locked {
                    b.width = max(
                        1, Int((Double(side) * Double(region.bounds.width) / Double(region.bounds.height)).rounded()))
                }
            }
            // The lower-left corner stays where it is.
            b.y = bottom - b.height
        default:
            guard let v = Double(text), v.isFinite, abs(v) <= 100_000 else {
                return refuse(loc("stageEditor.badNumber"))
            }
            if field === lowerLeftXField {
                b.x = Int((v + Double(stageWidth) / 2).rounded())
            } else {
                b.y = Int((Double(stageHeight) / 2 - v).rounded()) - b.height
            }
        }
        guard b.inside(width: stageWidth, height: stageHeight) else { return refuse(outside) }
        guard b != region.bounds else { return }
        let stage = stageID
        edit { [store] in await store.send(command: .setRegionBounds(stage: stage, region.id, b)) }
    }

    /// A blend width typed (Auto unticked): a whole number of pixels from 0 to the side it runs
    /// across, else refused with the old value shown again.
    private func blendField(_ field: NSTextField, text: String) {
        guard let region = regions.first(where: { $0.id == fieldsRegion }), !region.blend.auto,
            let side = blendFields.firstIndex(of: field)
        else { return }
        let most = EdgeBlend.most(side, region.bounds)
        guard let w = Int(text), w >= 0, w <= most else {
            return refuse(String(format: loc("stageEditor.blend.bad"), most))
        }
        var blend = region.blend
        blend.sides[side] = w
        guard blend != region.blend else { return }
        let stage = stageID
        edit { [store] in await store.send(command: .setRegionBlend(stage: stage, region.id, blend)) }
    }

    /// Return commits the field and keeps the window open; Esc drops what was typed.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            control.abortEditing()
            drawn = nil
            drawnText = [:]
            render()
            return true
        }
        guard selector == #selector(NSResponder.insertNewline(_:)) else { return false }
        window?.makeFirstResponder(nil)
        return true
    }
}

/// The most regions a stage has (docs/file-format.md §4.8).
enum MaxStageRegions {
    static let count = 16
}

/// The largest stage side (docs/file-format.md §4.7).
enum MaxStagePixels {
    static let side = 16384
}

/// A row of the stage editor's region table: its controls in a line, the selected row drawn
/// highlighted; a click on it (not on a control) selects its region.
@MainActor
final class RegionRowView: NSStackView {
    var isSelected = false { didSet { needsDisplay = true } }
    var onClick: (() -> Void)?
    private var row = 0
    override var tag: Int {
        get { row }
        set { row = newValue }
    }

    convenience init(views: [NSView]) {
        self.init(frame: .zero)
        for v in views { addArrangedSubview(v) }
        orientation = .horizontal
        alignment = .centerY
        spacing = 8
        edgeInsets = NSEdgeInsets(top: 3, left: 6, bottom: 3, right: 6)
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        if isSelected {
            NSColor.unemphasizedSelectedContentBackgroundColor.setFill()
            bounds.fill()
        }
    }

    override func mouseDown(with event: NSEvent) { onClick?() }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .row }
    override func isAccessibilitySelected() -> Bool { isSelected }
}

/// A pop-up whose closed title is cut in the middle. At the stage editor's least width the route
/// column holds a few letters, and a title's end names its display, so the routes still read apart.
/// (The pop-up cell truncates at the tail whatever `lineBreakMode` says, so the cut is made here.)
final class MiddleCutPopUpCell: NSPopUpButtonCell {
    /// The title as it was last drawn.
    private(set) var drawnTitle = ""

    override func drawTitle(_ title: NSAttributedString, withFrame frame: NSRect, in controlView: NSView) -> NSRect {
        drawnTitle = title.string
        // The frame is as wide as what AppKit will draw: at least the title when that is whole, narrower,
        // if only by a fraction of a point, when AppKit would cut its end.
        guard title.length > 0, title.size().width > frame.width else {
            return super.drawTitle(title, withFrame: frame, in: controlView)
        }
        let attributes = title.attributes(at: 0, effectiveRange: nil)
        // The text is inset a little inside its frame: without the margin AppKit cuts it again.
        drawnTitle = LevelMatrixView.middleCut(
            title.string, width: frame.width - 4, font: attributes[.font] as? NSFont ?? font ?? .systemFont(ofSize: 11))
        return super.drawTitle(
            NSAttributedString(string: drawnTitle, attributes: attributes), withFrame: frame, in: controlView)
    }
}

/// A small picture of the stage with one region lit in its colour (the region table's thumbnail).
@MainActor
final class RegionThumbnail: NSView {
    var stageSize = NSSize(width: 1920, height: 1080) { didSet { needsDisplay = true } }
    /// The region, in stage pixels from the top left.
    var regionBounds = RegionBounds(x: 0, y: 0, width: 1920, height: 1080) { didSet { needsDisplay = true } }
    var colour = NSColor.systemBlue { didSet { needsDisplay = true } }

    static let size = NSSize(width: 48, height: 28)

    override var intrinsicContentSize: NSSize { Self.size }
    nonisolated override var isFlipped: Bool { true }

    /// The stage's rectangle in the view: fitted, its shape kept, centred.
    var stageFrame: NSRect {
        guard stageSize.width > 0, stageSize.height > 0 else { return .zero }
        let scale = min(bounds.width / stageSize.width, bounds.height / stageSize.height)
        let w = stageSize.width * scale
        let h = stageSize.height * scale
        return NSRect(x: (bounds.width - w) / 2, y: (bounds.height - h) / 2, width: w, height: h)
    }

    /// The region's rectangle in the view.
    var regionFrame: NSRect {
        let s = stageFrame
        guard stageSize.width > 0, stageSize.height > 0 else { return .zero }
        let sx = s.width / stageSize.width
        let sy = s.height / stageSize.height
        return NSRect(
            x: s.minX + CGFloat(regionBounds.x) * sx, y: s.minY + CGFloat(regionBounds.y) * sy,
            width: CGFloat(regionBounds.width) * sx, height: CGFloat(regionBounds.height) * sy)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let s = stageFrame
        NSColor(white: 0.9, alpha: 1).setFill()
        s.fill()
        colour.setFill()
        regionFrame.fill()
        NSColor(white: 0.45, alpha: 1).setStroke()
        let edge = NSBezierPath(rect: s.insetBy(dx: 0.5, dy: 0.5))
        edge.lineWidth = 1
        edge.stroke()
    }

    override func mouseDown(with event: NSEvent) { superview?.mouseDown(with: event) }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .image }
}
