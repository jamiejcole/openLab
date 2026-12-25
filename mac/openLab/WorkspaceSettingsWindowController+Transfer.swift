// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import UniformTypeIdentifiers

/// Another open workspace an import can read from.
struct SettingsSource {
    let name: String
    let store: WorkspaceStore
}

/// Where an import reads from.
enum ImportSource {
    case file(URL)
    case workspace(SettingsSource)
    case defaults
}

/// The open and save panels of the settings window's Import and Export (a test gives its own).
@MainActor
enum SettingsFilePanels {
    private static func type(_ ext: String) -> [UTType] { UTType(filenameExtension: ext).map { [$0] } ?? [] }

    static func chooseFile() -> URL? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = type(SettingsFile.fileExtension)
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }

    static func chooseSaveLocation(_ name: String) -> URL? {
        let panel = NSSavePanel()
        panel.allowedContentTypes = type(SettingsFile.fileExtension)
        panel.nameFieldStringValue = name
        panel.canCreateDirectories = true
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }
}

/// Import and Export in the footer of the workspace settings window (QLab 5 manual p. 99), and the
/// patch rows that are dragged out as files and dropped in again (manual p. 114).
extension WorkspaceSettingsWindowController {
    nonisolated static let gripWidth: CGFloat = 14

    // MARK: Buttons

    func configureTransferButtons() {
        importButton.bezelStyle = .rounded
        importButton.target = self
        importButton.action = #selector(importClicked(_:))
        importButton.toolTip = loc("settings.transfer.importTip")
        importButton.setAX(AX.settingsImport, label: loc("settings.transfer.import"))
        exportButton.bezelStyle = .rounded
        exportButton.target = self
        exportButton.action = #selector(exportClicked)
        exportButton.toolTip = loc("settings.transfer.exportTip")
        exportButton.setAX(AX.settingsExport, label: loc("settings.transfer.export"))
        for button in [importButton, exportButton] {
            button.setContentHuggingPriority(.required, for: .horizontal)
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
    }

    /// The menu under Import: a file, each other open workspace by name, the app's defaults.
    func importMenu() -> NSMenu {
        let menu = NSMenu()
        func add(_ title: String, _ source: ImportSource) {
            let item = NSMenuItem(title: title, action: #selector(importChosen(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = ImportChoice(source)
            menu.addItem(item)
        }
        let file = NSMenuItem(
            title: loc("settings.transfer.fromFile"), action: #selector(importFileChosen), keyEquivalent: "")
        file.target = self
        menu.addItem(file)
        menu.addItem(.separator())
        let others = otherWorkspaces()
        if others.isEmpty {
            let none = NSMenuItem(title: loc("settings.transfer.noWorkspaces"), action: nil, keyEquivalent: "")
            none.isEnabled = false
            menu.addItem(none)
        }
        for other in others {
            add(String(format: loc("settings.transfer.workspaceItem"), other.name), .workspace(other))
        }
        menu.addItem(.separator())
        add(loc("settings.transfer.fromDefaults"), .defaults)
        return menu
    }

    @objc private func importClicked(_ sender: NSButton) {
        guard !model.store.showMode else {
            model.message = loc("settings.transfer.showMode")
            return
        }
        let menu = importMenu()
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.height + 2), in: sender)
    }

    @objc private func importFileChosen() {
        guard let url = chooseImportFile() else { return }
        beginImport(.file(url))
    }

    @objc private func importChosen(_ sender: NSMenuItem) {
        guard let choice = sender.representedObject as? ImportChoice else { return }
        beginImport(choice.source)
    }

    @objc private func exportClicked() { exportSettings() }

    // MARK: Export

    /// Saves this workspace's settings (not its cues or media) as a file the operator names. Allowed in
    /// Show Mode: it changes nothing.
    @discardableResult
    func exportSettings() -> Task<Void, Never> {
        Task { [self] in
            guard let file = await model.settingsFile() else { return }
            let base = String(format: loc("settings.transfer.exportName"), model.store.model?.name ?? "")
            guard let url = chooseExportFile(base) else { return }
            do {
                try file.encoded().write(to: url, options: .atomic)
                model.message = nil
            } catch {
                model.message = String(
                    format: loc("settings.transfer.error.writeFailed"), (error as NSError).localizedDescription)
            }
            redraw()
        }
    }

    // MARK: Import

    /// Reads `source` and asks which groups to bring in. Refused in Show Mode. The task's value tells
    /// tests the sheet is up (or the refusal said).
    @discardableResult
    func beginImport(_ source: ImportSource) -> Task<Void, Never> {
        Task { [self] in
            guard !model.store.showMode else {
                model.message = loc("settings.transfer.showMode")
                return redraw()
            }
            var name = ""
            var file: SettingsFile
            switch source {
            case .defaults:
                name = loc("settings.transfer.defaultsName")
                file = SettingsFile.defaults
            case .workspace(let other):
                guard let theirs = other.store.model else { return }
                name = "“\(other.name)”"
                file = SettingsFile.of(theirs, mappings: await WorkspaceSettingsModel.mappings(of: other.store))
            case .file(let url):
                name = "“\(url.lastPathComponent)”"
                switch Self.readFile(url) {
                case .success(let read): file = read
                case .failure(let error):
                    model.message = loc(error.textKey)
                    return redraw()
                }
            }
            offerImport(file, from: name)
        }
    }

    /// The file's bytes, its size looked at before they are read.
    static func readFile(_ url: URL) -> Result<SettingsFile, SettingsFileError> {
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize
        guard let size else { return .failure(.notAFile) }
        guard size <= SettingsFile.maxBytes else { return .failure(.tooLarge) }
        guard let data = try? Data(contentsOf: url) else { return .failure(.notAFile) }
        return SettingsFile.read(data)
    }

    func offerImport(_ file: SettingsFile, from name: String) {
        let sheet = SettingsImportSheet(source: name, groups: file.groups, warnings: file.warnings)
        sheet.onCancel = { [weak self] in self?.endImportSheet() }
        sheet.onImport = { [weak self] ticked in
            guard let self else { return }
            endImportSheet()
            act("import") { [model] in await model.apply(file, groups: ticked) }
        }
        importSheet = sheet
        if let presentImportSheet {
            presentImportSheet(sheet.window)
        } else if let window {
            StandBack.beginSheet(sheet.window, on: window) { [weak self] in self?.endImportSheet() }
        }
    }

    private func endImportSheet() {
        guard let sheet = importSheet else { return }
        importSheet = nil
        if sheet.window.sheetParent != nil { window?.endSheet(sheet.window) }
        sheet.window.orderOut(nil)
    }

    // MARK: Patch rows dragged out and in

    static func dropKind(of tab: String) -> PatchKind? {
        switch tab {
        case "audio": return .audio
        case "network": return .network
        case "video": return .stage
        case "videoRouting": return .route
        default: return nil
        }
    }

    func configureDrop(_ drop: PatchDropView) {
        drop.onDrop = { [weak self] dropped in
            guard let self else { return }
            // It brings its device or display along, which another computer's show does not take from here.
            if model.store.isRemote {
                model.message = loc("collab.refused.host_only")
                return redraw()
            }
            act("patch-drop") { [model] in await model.addDropped(dropped) }
        }
        drop.onRefuse = { [weak self] text in self?.model.message = text }
    }

    /// The handle at the head of a patch row that the row is dragged by.
    func makeGrip(kind: PatchKind, id: ModelID, number: Int) -> PatchGripView {
        let grip = PatchGripView(kind: kind)
        grip.patch = { [model] in model.draggable(id, kind: kind) }
        // A Video grip also moves its row within the window.
        let moves = kind == .stage || kind == .route
        let tip = loc(moves ? "settings.transfer.moveOrDragTip" : "settings.transfer.dragTip")
        grip.setAX("\(AX.settingsPatchGrip)-\(kind.rawValue)-\(number)", label: tip)
        grip.toolTip = tip
        return grip
    }
}

/// Menu items carry one choice as an object.
private final class ImportChoice: NSObject {
    let source: ImportSource
    init(_ source: ImportSource) { self.source = source }
}

extension WorkspaceSettingsModel {
    /// The patch row `id` as it is dragged: its values and, for an audio patch, where it plays here.
    func draggable(_ id: ModelID, kind: PatchKind) -> DroppedPatch? {
        guard let model = store.model else { return nil }
        let rows: [ModelObject]
        switch kind {
        case .audio: rows = model.patches
        case .network: rows = model.networkPatches
        case .route: rows = model.routes
        case .stage: rows = model.stages
        }
        guard let object = rows.first(where: { $0.id == id }) else { return nil }
        let mapping = kind == .audio ? patches.first { $0.id == id }?.mapping : nil
        let display = kind == .route ? store.videoOutputs.route(id)?.mapping.map(RouteDisplayChoice.init) : nil
        let raw = kind == .stage ? SettingsFile.withoutMask(object.raw) : object.raw
        return DroppedPatch(kind: kind, patch: raw, mapping: mapping, display: display)
    }
}

// MARK: Dragging

extension NSPasteboard.PasteboardType {
    /// A patch dragged between this app's windows, as the same JSON a patch file holds.
    static let openLabPatch = NSPasteboard.PasteboardType("app.openlab.settings-patch")
}

/// The handle of a patch row, the one grip at the head of each Audio, Network, Video Outputs and Output Routing
/// row. Dragged out of its window it carries the patch as a file (a Finder folder takes it) and as data a
/// settings window takes directly; it is always a copy, so the source keeps the patch. On a page whose rows
/// can be reordered (`onDrop` set) a drag inside the window moves the row instead, and leaving the window
/// turns it into the copy.
@MainActor
final class PatchGripView: NSView, NSDraggingSource {
    let kind: PatchKind
    var patch: () -> DroppedPatch? = { nil }
    private var written: URL?
    /// The row it moves, as the other controls' tags say.
    private var row = 0
    override var tag: Int {
        get { row }
        set { row = newValue }
    }
    /// Whether a drag inside the window may move the row (off: a drag only copies it out).
    var isEnabled = true {
        didSet { needsDisplay = true }
    }
    /// The pointer moved inside the window while pressed, and where it was let go (window coordinates).
    var onDrag: ((PatchGripView, NSPoint) -> Void)?
    var onDrop: ((PatchGripView, NSPoint) -> Void)?
    /// The move ended without a drop: the pointer left the window and the drag became a copy.
    var onLeave: (() -> Void)?
    private var pressed = false
    private var moved = false

    init(kind: PatchKind) {
        self.kind = kind
        super.init(frame: NSRect(x: 0, y: 0, width: WorkspaceSettingsWindowController.gripWidth, height: 18))
        translatesAutoresizingMaskIntoConstraints = false
        widthAnchor.constraint(equalToConstant: WorkspaceSettingsWindowController.gripWidth).isActive = true
        heightAnchor.constraint(equalToConstant: 18).isActive = true
        setAccessibilityRole(.handle)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirty: NSRect) {
        let image = NSImage(systemSymbolName: "line.3.horizontal", accessibilityDescription: nil)
        let tint = isEnabled || onDrop == nil ? NSColor.secondaryLabelColor : NSColor.tertiaryLabelColor
        let side = min(bounds.width, 12)
        let rect = NSRect(x: (bounds.width - side) / 2, y: (bounds.height - side) / 2, width: side, height: side)
        image?.withSymbolConfiguration(.init(pointSize: 10, weight: .regular))?.tinted(tint).draw(in: rect)
    }

    override func resetCursorRects() { addCursorRect(bounds, cursor: .openHand) }

    /// The file a drag writes for the patch (named after it, in the temporary folder) and the pasteboard
    /// item that names it. nil when the patch is gone or the file could not be written.
    func pasteboardItem() -> NSPasteboardItem? {
        guard let dropped = patch(),
            let data = try? SettingsFile.patchFile(
                kind: dropped.kind, patch: dropped.patch, mapping: dropped.mapping, display: dropped.display)
        else { return nil }
        let name = Self.fileName(dropped.patch["name"]?.stringValue ?? "")
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(
            "openlab-patch-" + UUID().uuidString, isDirectory: true)
        let url = folder.appendingPathComponent(name + "." + SettingsFile.patchExtension)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: url, options: .atomic)
        } catch {
            return nil
        }
        written = folder
        let item = NSPasteboardItem()
        item.setString(url.absoluteString, forType: .fileURL)
        item.setData(data, forType: .openLabPatch)
        return item
    }

    /// A patch's name as a file name: no path separators, never empty.
    static func fileName(_ name: String) -> String {
        let cleaned = name.map { "/:\\".contains($0) || $0.isNewline ? "-" : $0 }
        let text = String(cleaned).trimmingCharacters(in: .whitespaces)
        return String(text.prefix(100)).isEmpty ? "Patch" : String(text.prefix(100))
    }

    override func mouseDown(with event: NSEvent) {
        pressed = true
        moved = false
    }

    override func mouseDragged(with event: NSEvent) {
        guard pressed else { return }
        if movesRows, let content = window?.contentView,
            content.bounds.contains(content.convert(event.locationInWindow, from: nil))
        {
            moved = true
            onDrag?(self, event.locationInWindow)
            return
        }
        pressed = false
        if moved { onLeave?() }
        moved = false
        copyOut(with: event)
    }

    override func mouseUp(with event: NSEvent) {
        guard pressed else { return }
        pressed = false
        if moved { onDrop?(self, event.locationInWindow) }
        moved = false
    }

    /// A drag inside the window moves the row: the page reorders and the grip may move it now.
    var movesRows: Bool { onDrop != nil && isEnabled }

    /// Hands the drag to AppKit as a copy of the patch, for a Finder folder or another workspace.
    private func copyOut(with event: NSEvent) {
        guard let item = pasteboardItem() else { return }
        let dragging = NSDraggingItem(pasteboardWriter: item)
        dragging.setDraggingFrame(bounds, contents: NSImage(size: bounds.size, flipped: false) { _ in true })
        beginDraggingSession(with: [dragging], event: event, source: self)
    }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext)
        -> NSDragOperation
    { .copy }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        if let written { try? FileManager.default.removeItem(at: written) }
        written = nil
    }
}

extension NSImage {
    fileprivate func tinted(_ colour: NSColor) -> NSImage {
        let copy = self.copy() as? NSImage ?? self
        copy.lockFocus()
        colour.set()
        NSRect(origin: .zero, size: copy.size).fill(using: .sourceAtop)
        copy.unlockFocus()
        copy.isTemplate = false
        return copy
    }
}

/// The page of the settings window that takes a dropped patch of its own kind: a patch row from
/// any workspace's settings window, or a patch file from a Finder window.
@MainActor
final class PatchDropView: NSView {
    let kind: PatchKind
    var onDrop: (DroppedPatch) -> Void = { _ in }
    var onRefuse: (String) -> Void = { _ in }

    init(kind: PatchKind) {
        self.kind = kind
        super.init(frame: .zero)
        registerForDraggedTypes([.openLabPatch, .fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        takes(from: sender.draggingSource) ? .copy : []
    }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        takes(from: sender.draggingSource) ? .copy : []
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        accept(sender.draggingPasteboard, from: sender.draggingSource)
    }

    /// A row's grip of this same window is never a copy here: a row dragged to reorder that strays out of the
    /// window and comes back is let go with nothing added.
    func takes(from source: Any?) -> Bool {
        guard let grip = source as? PatchGripView else { return true }
        return grip.window == nil || grip.window !== window
    }

    /// Takes the patch on `pasteboard` dragged from `source`; false for a grip of this same window.
    @discardableResult
    func accept(_ pasteboard: NSPasteboard, from source: Any?) -> Bool {
        takes(from: source) && accept(pasteboard)
    }

    /// Takes the patch on `pasteboard`; false when there is none, or it is not a readable patch of
    /// this page's kind (the reason goes to `onRefuse`).
    @discardableResult
    func accept(_ pasteboard: NSPasteboard) -> Bool {
        let data: Data?
        if let direct = pasteboard.data(forType: .openLabPatch) {
            data = direct
        } else {
            let urls =
                (pasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
                    as? [URL]) ?? []
            guard let url = urls.first(where: { $0.pathExtension == SettingsFile.patchExtension }) else {
                return false
            }
            let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? Int.max
            guard size <= SettingsFile.maxBytes else {
                onRefuse(loc(SettingsFileError.tooLarge.textKey))
                return false
            }
            data = try? Data(contentsOf: url)
        }
        guard let data else {
            onRefuse(loc(SettingsFileError.notAFile.textKey))
            return false
        }
        switch SettingsFile.readPatch(data) {
        case .failure(let error):
            onRefuse(loc(error.textKey))
            return false
        case .success(let dropped):
            guard dropped.kind == kind else {
                onRefuse(loc("settings.transfer.dropWrongPage"))
                return false
            }
            onDrop(dropped)
            return true
        }
    }
}
