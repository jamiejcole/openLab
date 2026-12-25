// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import UniformTypeIdentifiers

/// The templates on this Mac, as the engine last listed them, without the built-in blank one.
struct TemplateListing: Equatable, Sendable {
    var entries: [TemplateEntry] = []
    /// The one New copies; nil is blank. It may name a template that is gone.
    var defaultName: String?
    var warning: String?
    /// Where their files are.
    var folder = ""
    /// The engine has listed them: until then nothing is called the default.
    var known = false

    /// The default as the settings page names it, with what keeps it from being used.
    var defaultShown: String? {
        guard known else { return nil }
        guard let defaultName else { return loc("template.blank") }
        guard let entry = entries.first(where: { $0.name == defaultName }) else {
            return "\(defaultName) \(loc("template.mark.gone"))"
        }
        return entry.valid ? defaultName : "\(defaultName) \(loc("template.mark.invalid"))"
    }
}

/// Which template a row or tile stands for.
enum TemplateChoice: Equatable {
    case blank
    case template(String)

    /// The wire's name of it: nil is blank.
    var name: String? {
        if case .template(let name) = self { return name }
        return nil
    }
}

/// A template as the launcher and the template windows list it.
struct TemplateItem: Equatable {
    var choice: TemplateChoice
    var isDefault: Bool
    var valid: Bool

    var title: String { choice.name ?? loc("template.blank") }

    /// What marks it: the default, or a file that cannot be used.
    var marks: [String] {
        (isDefault ? [loc("template.mark.default")] : []) + (valid ? [] : [loc("template.mark.invalid")])
    }

    /// Its whole title with its marks.
    var marked: String { ([title] + marks).joined(separator: " ") }

    /// Blank first, then the engine's order.
    static func all(_ listing: TemplateListing) -> [TemplateItem] {
        [TemplateItem(choice: .blank, isDefault: listing.known && listing.defaultName == nil, valid: true)]
            + listing.entries.map {
                TemplateItem(choice: .template($0.name), isDefault: $0.name == listing.defaultName, valid: $0.valid)
            }
    }
}

extension AX {
    static let settingsManageTemplates = "settings-manage-templates"
    static let settingsDefaultTemplate = "settings-default-template"
    static let templateChooser = "template-chooser"
    static let templateManager = "template-manager"
    static let templateSaver = "template-saver"
    static let templateRenamer = "template-renamer"
    static let templateTilePrefix = "template-tile-"
    static let templateSelect = "template-select"
    static let templateCancel = "template-cancel"
    static let templateSetDefault = "template-set-default"
    static let templateDelete = "template-delete"
    static let templateRename = "template-rename"
    static let templateDone = "template-done"
    static let templateName = "template-name"
    static let templateSave = "template-save"
    static let templateMessage = "template-message"
    static let templateRenameField = "template-rename-field"
    static let templateRenameOK = "template-rename-ok"
    static let templateMenuOpen = "template-menu-open"
    static let templateMenuDefault = "template-menu-default"
    static let templateMenuRename = "template-menu-rename"
    static let templateMenuDelete = "template-menu-delete"
    static let templateMenuReveal = "template-menu-reveal"
    static let templateMenuExport = "template-menu-export"
    static let templateDeleteOK = "template-delete-ok"
    static let templateDeleteCancel = "template-delete-cancel"
}

/// The app's side of workspace templates: the listing, the windows that open, manage and save them,
/// and the requests they make. Everything that lists or changes a template is the engine's work;
/// here a template's file is only shown in Finder or copied out.
@MainActor
final class TemplateCenter {
    private unowned let app: AppController
    private(set) var listing = TemplateListing()
    private(set) var chooser: TemplateWindowController?
    private(set) var manager: TemplateWindowController?
    private(set) var saver: TemplateWindowController?
    private(set) var renamer: TemplateRenameController?
    private(set) var deleteQuestion: FloatingAlert?
    /// The workspace window the save sheet was asked from.
    private weak var saveFrom: WorkspaceWindowController?
    /// A request that opens or changes something is on its way: a second click adds nothing.
    private(set) var busy = false
    /// Only the newest listing is shown.
    private var asked = 0
    /// Draws the File menu's templates again when a listing arrives while it is open.
    var menuRefill: (@MainActor () -> Void)?
    /// Shows a window without giving it the keys: GO, Space and Esc go on reaching the workspace.
    var present: @MainActor (NSWindow) -> Void = { window in
        window.center()
        window.orderFrontRegardless()
    }
    /// Shows a window to type in.
    var presentForTyping: @MainActor (NSWindow) -> Void = { window in
        window.center()
        window.makeKeyAndOrderFront(nil)
    }
    /// Puts a sheet on a window; the last is told when it goes, or never comes up, with that window.
    var presentSheet: @MainActor (NSWindow, NSWindow, @escaping @MainActor () -> Void) -> Void = {
        StandBack.beginSheet($0, on: $1, cancelled: $2)
    }
    var presentAlert:
        @MainActor (NSAlert, NSWindow, @escaping @MainActor (NSApplication.ModalResponse) -> Void) -> Void =
            { StandBack.beginSheet($0, for: $1, completion: $2) }

    /// Shows a file in Finder.
    var reveal: @MainActor (URL) -> Void = { NSWorkspace.shared.activateFileViewerSelecting([$0]) }
    /// Asks where a copy of the template of this name goes; nil: cancelled.
    var pickExportURL: @MainActor (String) -> URL? = { name in
        let panel = NSSavePanel()
        panel.nameFieldStringValue = name
        if let type = UTType(filenameExtension: "openlab") { panel.allowedContentTypes = [type] }
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }

    init(app: AppController) { self.app = app }

    var available: Bool { app.session.connectionState == .connected }
    private var inShow: Bool { app.allWindows.contains { $0.isShowMode && !$0.store.isRemote } }

    // MARK: Listing

    func refresh() async {
        // Nobody waits for a listing, so it can be answered after its app has gone.
        let app = app
        defer { withExtendedLifetime(app) {} }
        guard available else { return }
        asked += 1
        let mine = asked
        let result = await app.session.listTemplates()
        guard mine == asked else { return }
        switch result {
        case .success(let new): listing = new
        case .failure(let e):
            listing.warning = app.describe(e)
        }
        draw()
    }

    /// The engine came or went: the windows' actions follow, and what they show is read again.
    func connectionChanged() {
        draw()
        if available { renamer?.reconnected() }
        guard
            available,
            chooser != nil || manager != nil || saver != nil || app.launcher.window?.isVisible == true
                || app.allWindows.contains(where: { $0.existingSettingsWindow?.showsTemplates == true })
        else { return }
        Task { await self.refresh() }
    }

    private func draw() {
        for window in [chooser, manager, saver].compactMap({ $0 }) {
            window.show(listing, available: available, busy: busy)
        }
        app.launcher.reload(templates: listing)
        for wc in app.allWindows { wc.existingSettingsWindow?.show(templates: listing) }
        menuRefill?()
    }

    /// The settings page that names the default was shown.
    func settingsPageShown() {
        draw()
        Task { await self.refresh() }
    }

    private func setBusy(_ on: Bool) {
        busy = on
        draw()
    }

    // MARK: Windows

    func showNew() {
        let window = chooser ?? TemplateWindowController(mode: .new)
        chooser = window
        window.onAccept = { [weak self] choice in Task { await self?.open(choice) } }
        window.onCancel = { [weak self] in self?.closeChooser() }
        window.onClosed = { [weak self] in self?.chooser = nil }
        connectFiles(window)
        show(window)
    }

    func showManage() {
        let window = manager ?? TemplateWindowController(mode: .manage)
        manager = window
        window.onAccept = { [weak self] choice in Task { await self?.open(choice) } }
        window.onCancel = { [weak self] in self?.closeManager() }
        window.onSetDefault = { [weak self] choice in Task { await self?.setDefault(choice) } }
        window.onDelete = { [weak self] name in self?.askDelete(name) }
        window.onRename = { [weak self] name in self?.showRename(name) }
        window.onClosed = { [weak self] in
            self?.manager = nil
            self?.closeRename()
            self?.closeDeleteQuestion()
        }
        connectFiles(window)
        show(window)
    }

    /// What a tile's menu does with the template's file.
    private func connectFiles(_ window: TemplateWindowController) {
        window.onReveal = { [weak self] name in self?.showFile(of: name) }
        window.onExport = { [weak self, weak window] name in Task { await self?.export(name, from: window) } }
        // A save panel takes the keys, which in a show are the show's.
        window.canExport = { [weak self] in self.map { !$0.inShow } ?? false }
    }

    private func show(_ controller: TemplateWindowController) {
        controller.say(nil)
        controller.show(listing, available: available, busy: busy)
        if let window = controller.window { present(window) }
        Task { await self.refresh() }
    }

    /// The sheet that saves the workspace as a template. Not in Show Mode, where no sheet may hold
    /// the keys.
    func showSaveAs(for wc: WorkspaceWindowController) {
        guard available, !wc.isShowMode, !wc.store.isRemote, saver == nil, let parent = wc.window,
            parent.attachedSheet == nil
        else {
            app.beep()
            return
        }
        let controller = TemplateWindowController(mode: .save)
        saver = controller
        saveFrom = wc
        controller.onSave = { [weak self] name in Task { await self?.save(name, replace: false) } }
        controller.onCancel = { [weak self] in self?.closeSaver() }
        controller.show(listing, available: available, busy: busy)
        if let sheet = controller.window {
            presentSheet(sheet, parent) { [weak self, weak controller] in
                if let self, saver === controller { closeSaver() }
            }
        }
        Task { await self.refresh() }
    }

    /// Show Mode came on in `wc`: what holds the keys is cancelled.
    func showModeStarted(in wc: WorkspaceWindowController) {
        if saveFrom === wc { closeSaver() }
        closeRename()
    }

    func workspaceClosed(_ wc: WorkspaceWindowController) {
        if saveFrom === wc || saveFrom == nil { closeSaver() }
    }

    private func closeSaver() {
        guard let sheet = saver?.window else { return }
        saver = nil
        saveFrom = nil
        // A replace question still up goes first, answered as cancelled.
        if let question = sheet.attachedSheet { sheet.endSheet(question, returnCode: .cancel) }
        if let parent = sheet.sheetParent { parent.endSheet(sheet) }
        sheet.orderOut(nil)
    }

    private func closeChooser() { chooser?.window?.close() }
    private func closeManager() { manager?.window?.close() }

    private func closeRename() {
        renamer?.window?.close()
        renamer = nil
    }

    private func closeDeleteQuestion() {
        deleteQuestion?.window.close()
        deleteQuestion = nil
    }

    /// A Return pressed in the launcher while a template window, which takes no keys, stands over it:
    /// it opens the template picked there and never what is selected behind it. False: none is up.
    func takesReturn() -> Bool {
        if deleteQuestion != nil { return true }
        if let chooser {
            chooser.acceptButton?.performClick(nil)
            return true
        }
        return manager != nil
    }

    func closeAll() {
        closeSaver()
        closeChooser()
        closeManager()
        closeRename()
        closeDeleteQuestion()
    }

    // MARK: Opening

    /// A new workspace copied from `choice`. A failure is said where it was asked for.
    func open(_ choice: TemplateChoice) async {
        await app.afterLaunch()
        guard !busy else { return }
        setBusy(true)
        var refused: EngineError?
        let create = { await self.app.session.newWorkspace(template: choice.name) }
        let result = await app.opened(onFailure: { refused = $0 }, create)
        setBusy(false)
        if case .success = result {
            closeChooser()
        } else if let refused {
            if chooser == nil { showNew() }
            chooser?.say(words(for: refused), untilConnected: refused.isConnectionLoss)
            await refresh()
        }
    }

    // MARK: Files

    private func file(of name: String) -> URL {
        URL(fileURLWithPath: listing.folder, isDirectory: true).appendingPathComponent("\(name).openlab")
    }

    /// Shows a template's file in Finder; the folder when the file is gone.
    private func showFile(of name: String) {
        let url = file(of: name)
        // Its own attributes: a link whose target is gone is still there to be shown.
        let there = (try? FileManager.default.attributesOfItem(atPath: url.path)) != nil
        reveal(there ? url : url.deletingLastPathComponent())
    }

    /// Copies a template's file to where the operator says, never over the file of an open show: its
    /// window would go on over a file that is another's.
    func export(_ name: String, from window: TemplateWindowController?) async {
        guard !inShow, let to = pickExportURL(name) else { return }
        window?.say(nil)
        var refused: String?
        if await EngineSession.first(of: app.session.openPaths, sameFileAs: to.path) != nil {
            refused = loc("template.error.exportOpen")
        } else {
            let from = file(of: name)
            let why = await Task.detached { () -> String? in
                do {
                    try Self.copyFile(from, to: to)
                    return nil
                } catch { return error.localizedDescription }
            }.value
            refused = why.map { String(format: loc("template.error.export"), $0) }
        }
        if let refused {
            if let window, window === chooser || window === manager {
                window.say(refused)
            } else {
                app.gatedAlerts.showError(refused)
            }
        }
        // It may have been put among the templates.
        await refresh()
    }

    /// The whole file or nothing, over what is at `to`: onto the template itself it changes nothing.
    nonisolated static func copyFile(_ from: URL, to: URL) throws {
        let kind = try FileManager.default.attributesOfItem(atPath: from.path)[.type] as? FileAttributeType
        guard kind == .typeRegular else { throw CocoaError(.fileReadUnknown) }
        try Data(contentsOf: from).write(to: to, options: .atomic)
    }

    // MARK: Changes

    private func words(for e: EngineError) -> String {
        if case .engine(let code, let message) = e {
            switch code {
            case .alreadyExists: return loc("template.error.exists")
            case .alreadyOpen: return loc("template.error.inUse")
            case .notFound: return loc("template.error.gone")
            case .badShowFile: return loc("template.error.damaged")
            case .showFileTooNew: return loc("error.common.tooNew")
            // The engine's sentence says what is wrong with the name.
            case .badRequest: return String(format: loc("template.error.name"), ProblemText.sentence(message))
            default: break
            }
        }
        return app.describe(e)
    }

    /// Runs one change, saying why on `window` if it is refused, then lists again.
    private func change(
        on window: TemplateWindowController?, _ work: () async -> Result<Void, EngineError>
    ) async -> Bool {
        guard !busy else { return false }
        setBusy(true)
        window?.say(nil)
        let result = await work()
        setBusy(false)
        if case .failure(let e) = result { window?.say(words(for: e), untilConnected: e.isConnectionLoss) }
        await refresh()
        if case .success = result { return true }
        return false
    }

    func setDefault(_ choice: TemplateChoice) async {
        _ = await change(on: manager) { await self.app.session.setDefaultTemplate(choice.name) }
    }

    private func askDelete(_ name: String) {
        closeDeleteQuestion()
        let question = Self.deleteQuestion(name) { [weak self] delete in
            self?.closeDeleteQuestion()
            if delete { Task { await self?.delete(name) } }
        }
        deleteQuestion = question
        present(question.window)
    }

    /// Whether to delete the template `name`; `answer` is told `true` for Delete.
    static func deleteQuestion(_ name: String, answer: @escaping (Bool) -> Void) -> FloatingAlert {
        FloatingAlert(
            critical: false, title: loc("template.delete.title"),
            message: String(format: loc("template.delete.message"), name),
            buttons: [
                .init(title: loc("template.delete"), id: AX.templateDeleteOK) { answer(true) },
                .init(title: loc("template.cancel"), id: AX.templateDeleteCancel) { answer(false) },
            ])
    }

    func delete(_ name: String) async {
        _ = await change(on: manager) { await self.app.session.deleteTemplate(name) }
    }

    private func showRename(_ name: String) {
        closeRename()
        let controller = TemplateRenameController(name: name)
        renamer = controller
        controller.onCancel = { [weak self] in self?.closeRename() }
        controller.onRename = { [weak self] new in Task { await self?.rename(name, to: new) } }
        controller.onClosed = { [weak self] in self?.renamer = nil }
        // In Show Mode the box waits for a click in its field before it takes the keys.
        if let window = controller.window { inShow ? present(window) : presentForTyping(window) }
    }

    /// A refused name keeps the box open with the reason under it.
    func rename(_ name: String, to newName: String) async {
        guard !busy, let box = renamer else { return }
        guard newName != name else { return closeRename() }
        setBusy(true)
        let result = await app.session.renameTemplate(name, to: newName)
        setBusy(false)
        switch result {
        case .success:
            if renamer === box { closeRename() }
            manager?.select(.template(newName))
        case .failure(let e): box.say(words(for: e), untilConnected: e.isConnectionLoss)
        }
        await refresh()
    }

    /// Saves the workspace as the template `name`; an existing one is replaced only after asking.
    func save(_ name: String, replace: Bool) async {
        guard !busy, let controller = saver, let wc = saveFrom, let doc = app.session.doc(of: wc.store) else {
            return
        }
        setBusy(true)
        controller.say(nil)
        // What is typed in the inspector goes into the template, as it goes into a saved file.
        // Show Mode or a close may have taken the sheet away meanwhile.
        let committed = await app.commitEdits(doc)
        guard committed, saver === controller else {
            setBusy(false)
            if !committed { controller.say(loc("template.error.edit")) }
            return
        }
        let result = await wc.store.client.send { .request(id: $0, .saveTemplate(name: name, replace: replace)) }
        setBusy(false)
        switch result {
        case .success:
            if saver === controller { closeSaver() }
        case .failure(.engine(.alreadyExists, _)) where !replace:
            if saver === controller { askReplace(name) }
        case .failure(let e): controller.say(words(for: e), untilConnected: e.isConnectionLoss)
        }
        await refresh()
    }

    private func askReplace(_ name: String) {
        guard let sheet = saver?.window else { return }
        presentAlert(Self.replaceQuestion(name), sheet) { [weak self] response in
            guard response == .alertFirstButtonReturn else { return }
            Task { await self?.save(name, replace: true) }
        }
    }

    /// Whether to replace the template `name`.
    static func replaceQuestion(_ name: String) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = loc("template.replace.title")
        alert.informativeText = String(format: loc("template.replace.message"), name)
        alert.addButton(withTitle: loc("template.replace"))
        alert.addButton(withTitle: loc("template.cancel")).keyEquivalent = "\u{1b}"
        return alert
    }
}

extension EngineError {
    /// The request failed because there was no connection to the engine.
    fileprivate var isConnectionLoss: Bool { self == .notConnected || self == .disconnected }
}
