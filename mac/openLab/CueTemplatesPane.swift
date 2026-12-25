// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The Cue Templates page of the workspace settings (CUE-10; QLab 5 manual p. 105; UI map
/// `settings.templates.cue-templates`): a list of the cue types, and under it the inspector showing the picked
/// type's template, edited with the same controls and limits as a cue's. Every edit is a template command (the
/// inspector sends them, `CueTemplates.rewrite`), so it is undoable, and the engine refuses what it refuses on a
/// cue. A reset button gives the type its built-in default again. Show Mode locks the page.
@MainActor
final class CueTemplatesPane: NSObject, NSTableViewDataSource, NSTableViewDelegate, SettingsPane {
    let store: WorkspaceStore
    let inspector: InspectorViewController
    let view = NSStackView()
    let table = NSTableView()
    let resetButton = NSButton(title: loc("settings.templates.reset"), target: nil, action: nil)
    let resetMessage = NSTextField(labelWithString: "")
    /// The types listed, in order.
    let kinds = CueTemplates.order
    private var subs: [AnyCancellable] = []
    private var resetting = false

    /// The type picked, nil before the first pick.
    private(set) var pickedKind: NewCueKind?

    /// Chooses the file of a template's Audio or Video cue (the workspace window's chooser; nil here: none).
    var onChooseFile: ((NewCueKind) -> URL?)?

    init(store: WorkspaceStore) {
        self.store = store
        inspector = InspectorViewController(store: store)
        super.init()
        build()
        subs.append(store.$model.sink { [weak self] _ in DispatchQueue.main.async { self?.syncReset() } })
        subs.append(
            store.$showMode.removeDuplicates().sink { [weak self] locked in
                guard let self else { return }
                inspector.isLocked = locked || store.editRefusal != nil
                DispatchQueue.main.async { self.syncReset() }
            })
        subs.append(
            store.rightsChanged.sink { [weak self] _ in
                guard let self else { return }
                inspector.isLocked = store.showMode || store.editRefusal != nil
                DispatchQueue.main.async { self.syncReset() }
            })
        inspector.isLocked = store.showMode || store.editRefusal != nil
        inspector.effectWindows.beside = { [weak self] in self?.view.window }
        inspector.onChooseFile = { [weak self] _ in self?.chooseFile() }
        select(.group)
    }

    private func build() {
        let intro = NSTextField(wrappingLabelWithString: loc("settings.templates.intro"))
        intro.setAX(AX.settingsTemplateIntro)
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("type"))
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = 22
        table.usesAlternatingRowBackgroundColors = true
        table.dataSource = self
        table.delegate = self
        table.setAX(AX.settingsTemplateList, label: loc("settings.page.cueTemplates"))
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.heightAnchor.constraint(equalToConstant: 132).isActive = true

        resetButton.target = self
        resetButton.action = #selector(resetClicked)
        resetButton.setAX(AX.settingsTemplateReset, label: loc("settings.templates.reset"))
        resetButton.toolTip = loc("settings.templates.reset.tip")
        resetMessage.textColor = .systemRed
        resetMessage.font = .systemFont(ofSize: 11)
        resetMessage.lineBreakMode = .byTruncatingTail
        resetMessage.setAX(AX.settingsTemplateMessage)
        resetMessage.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let resetRow = NSStackView(views: [resetButton, resetMessage])
        resetRow.orientation = .horizontal
        resetRow.spacing = 10

        let inspectorView = inspector.view
        view.orientation = .vertical
        view.alignment = .leading
        view.distribution = .fill
        view.spacing = 8
        for part in [intro, scroll, resetRow, inspectorView] {
            view.addArrangedSubview(part)
            part.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        }
        inspectorView.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        inspectorView.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(250), for: .vertical)
        inspectorView.heightAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
    }

    // MARK: Typed text

    var messageLabel: NSTextField { inspector.messageLabel }
    var refusals: Int { inspector.refusals }
    func answered() async { await inspector.answered() }

    // MARK: Picking

    /// Shows the template of `kind` in the inspector (the Tools menu's item and a click on its row).
    func select(_ kind: NewCueKind) {
        guard let row = kinds.firstIndex(of: kind) else { return }
        pickedKind = kind
        if table.selectedRow != row { table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false) }
        table.scrollRowToVisible(row)
        resetMessage.stringValue = ""
        inspector.showTemplate(kind.wireType)
        syncReset()
    }

    /// The inspector's file chooser (Choose... on an Audio or Video template): the chosen file is the
    /// template's, an absolute path.
    private func chooseFile() {
        // A file of this Mac is of no use to another computer's show.
        if store.isRemote {
            resetMessage.stringValue = loc("collab.settings.templateFile")
            return
        }
        guard let kind = pickedKind, !inspector.isLocked, let url = onChooseFile?(kind) else { return }
        let id = CueTemplates.id(for: kind.wireType)
        inspector.send(
            .setProperty(id, .media(CueEditor.mediaPath(url))), cue: id, key: "media", revert: [])
    }

    func numberOfRows(in tableView: NSTableView) -> Int { kinds.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let kind = kinds[row]
        let cell = NSTableCellView()
        let label = NSTextField(labelWithString: loc(kind.titleKey))
        label.setAX("settings-template-\(kind.wireType)", label: loc(kind.titleKey))
        label.lineBreakMode = .byTruncatingTail
        label.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(label)
        cell.textField = label
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 6),
            label.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -6),
            label.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
        ])
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard kinds.indices.contains(table.selectedRow), kinds[table.selectedRow] != pickedKind else { return }
        select(kinds[table.selectedRow])
    }

    // MARK: Reset

    /// Whether the picked type has a template of its own to give up.
    var canReset: Bool {
        guard let kind = pickedKind, let model = store.model, !store.showMode, store.editRefusal == nil else {
            return false
        }
        return CueTemplates.stored(kind.wireType, in: model) != nil
    }

    private func syncReset() { resetButton.isEnabled = canReset && !resetting }

    @objc func resetClicked() {
        guard canReset, let kind = pickedKind else { return }
        resetting = true
        syncReset()
        resetMessage.stringValue = ""
        Task {
            let outcome = await store.send(command: CueTemplates.setCommand(kind.wireType, nil))
            resetting = false
            syncReset()
            if case .failure(let error) = outcome {
                if case .engine = error {
                    resetMessage.stringValue = String(format: loc("inspector.refused"), FailureText.editReason(error))
                } else {
                    resetMessage.stringValue = loc("inspector.failed")
                }
            }
        }
    }
}
