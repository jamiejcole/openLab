// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace settings' Audition page (PB-09, `settings.audition`): where the cues that are auditioned
/// play, a row each for sound, pictures, MIDI, timecode and network, and one for what a cue aimed at a patch
/// does. A row's pop-up offers the cue's own output (the show's), none, and each patch, stage or
/// destination of the workspace; the button beside it opens the chosen one's settings. A button under the rows
/// opens the windows auditioned pictures are shown in, which the engine keeps.
/// Every choice is one engine command (one undo step) and the page is drawn from what the engine then
/// holds, so a refused edit shows the old state and the reason under the page.
@MainActor
final class AuditionPane: NSObject, SettingsPane {
    static let id = "settings-audition"

    let store: WorkspaceStore
    let view = PageStack()
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    private(set) var popups: [AuditionRow: NSPopUpButton] = [:]
    /// Every row's but the patch-targeting cues', which name no patch.
    private(set) var editButtons: [AuditionRow: NSButton] = [:]
    let windowsButton = NSButton(title: loc("settings.audition.windows"), target: nil, action: nil)
    /// The Edit button was used on a row's chosen patch or stage.
    var onEdit: ((AuditionRow, AuditionValue) -> Void)?
    /// The edits sent and not answered yet, one after another.
    private(set) var pending: Task<Void, Never>?
    private(set) var refusals = 0
    func answered() async { await waitForLast { pending } }
    private var subs: [AnyCancellable] = []
    /// Greys what another computer's show does not allow.
    private let remoteLock = RemoteLock()

    /// An item of a row's pop-up: a choice, or with no value a heading over the workspace's own.
    struct Item: Equatable {
        var title: String
        var value: AuditionValue?
    }

    init(store: WorkspaceStore) {
        self.store = store
        super.init()
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: 11)
        messageLabel.setAX("\(Self.id)-message")
        view.orientation = .vertical
        view.alignment = .leading
        view.spacing = 12
        build()
        view.addArrangedSubview(messageLabel)
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        // A stage's item says where it goes, which moves with the displays.
        subs.append(store.$videoOutputs.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.rightsChanged.sink { [weak self] _ in self?.renderSoon() })
        render()
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    private func build() {
        let intro = NSTextField(wrappingLabelWithString: loc("settings.audition.intro"))
        intro.font = .systemFont(ofSize: 12)
        let note = NSTextField(wrappingLabelWithString: loc("settings.audition.note"))
        note.font = .systemFont(ofSize: 11)
        note.textColor = .secondaryLabelColor
        for label in [intro, note, messageLabel] {
            label.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        }
        let grid = NSGridView()
        grid.rowSpacing = 8
        grid.columnSpacing = 8
        for row in AuditionRow.allCases {
            let title = loc("settings.audition.row.\(row.rawValue)")
            let name = NSTextField(labelWithString: title)
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            popup.target = self
            popup.action = #selector(chosen(_:))
            popup.identifier = NSUserInterfaceItemIdentifier(row.rawValue)
            popup.setAX("\(Self.id)-\(row.rawValue)", label: title)
            popup.widthAnchor.constraint(equalToConstant: 300).isActive = true
            (popup.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
            popups[row] = popup
            var cells: [NSView] = [name, popup]
            if row != .patchCues {
                let edit = NSButton(
                    title: loc("settings.audition.edit"), target: self, action: #selector(editClicked(_:)))
                edit.bezelStyle = .rounded
                edit.identifier = NSUserInterfaceItemIdentifier(row.rawValue)
                edit.setAX("\(Self.id)-edit-\(row.rawValue)", label: "\(loc("settings.audition.edit")) \(title)")
                editButtons[row] = edit
                cells.append(edit)
            }
            grid.addRow(with: cells)
        }
        grid.column(at: 0).xPlacement = .trailing
        grid.rowAlignment = .firstBaseline
        windowsButton.bezelStyle = .rounded
        windowsButton.target = self
        windowsButton.action = #selector(windowsClicked)
        windowsButton.toolTip = loc("settings.audition.windows.tip")
        windowsButton.setAX("\(Self.id)-windows", label: loc("settings.audition.windows"))
        for v in [intro, grid, windowsButton, note] { view.addArrangedSubview(v) }
        for v in [intro, note] { v.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true }
    }

    /// The choices of `row`'s pop-up, in order.
    static func items(_ row: AuditionRow, _ model: WorkspaceModel?, outputs: VideoOutputs) -> [Item] {
        let none = Item(title: loc("settings.audition.none"), value: AuditionValue.none)
        func own(_ key: String) -> Item { Item(title: loc("settings.audition.own.\(key)"), value: .unchanged) }
        func patches(_ heading: String, _ all: [ModelObject]) -> [Item] {
            guard !all.isEmpty else { return [] }
            return [Item(title: loc(heading), value: nil)]
                + all.map { patch in
                    let name = patch.raw["name"]?.stringValue ?? ""
                    return Item(
                        title: name.isEmpty ? loc("settings.audio.untitledPatch") : name, value: .patch(patch.id))
                }
        }
        switch row {
        case .audio, .timecode:
            return [own("patch"), none] + patches("settings.audition.patches", model?.patches ?? [])
        case .midi:
            return [own("patch"), none] + patches("settings.audition.midiPatches", model?.midiPatches ?? [])
        case .network:
            return [own("destination"), none]
                + patches("settings.audition.destinations", model?.networkPatches ?? [])
        case .video:
            let window = Item(title: loc("settings.audition.window"), value: .window)
            let stages = (model?.stages ?? []).map { stage in
                Item(
                    title: VideoSettingsPane.stageTitle(stage, routes: model?.routes ?? [], outputs: outputs),
                    value: .stage(stage.id))
            }
            let heading = stages.isEmpty ? [] : [Item(title: loc("settings.audition.stages"), value: nil)]
            return [own("stage"), none, window] + heading + stages
        case .patchCues:
            return [
                Item(title: loc("settings.audition.patchCues.none"), value: AuditionValue.none),
                Item(title: loc("settings.audition.patchCues.act"), value: .unchanged),
            ]
        }
    }

    func value(_ row: AuditionRow) -> AuditionValue { store.model?.audition[row] ?? row.fallback }

    func render() {
        remoteLock.lift(store)
        // The windows would open on the show computer; the editors can be looked at.
        defer {
            let editors: [NSControl] = editButtons.values.map { $0 }
            remoteLock.put(store, over: view, theirs: [windowsButton], open: editors)
        }
        let loaded = store.model != nil
        windowsButton.isEnabled = loaded && store.videoOutputs.video != false
        for (row, popup) in popups {
            let items = Self.items(row, store.model, outputs: store.videoOutputs)
            fill(popup, items)
            let value = value(row)
            // Two patches can have one name: an item is found by what it stands for.
            if let at = popup.itemArray.firstIndex(where: { $0.representedObject as? AuditionValue == value }) {
                popup.selectItem(at: at)
            }
            popup.toolTip = popup.titleOfSelectedItem
            popup.isEnabled = loaded
            guard let edit = editButtons[row] else { continue }
            let names = Self.namesOne(value)
            edit.isEnabled = loaded && names
            let words = row == .video ? (names ? "stage" : "noStage") : (names ? "patch" : "none")
            edit.toolTip = loc("settings.audition.edit.\(words)")
        }
    }

    private static func namesOne(_ value: AuditionValue) -> Bool {
        switch value {
        case .patch, .stage: return true
        case .unchanged, .none, .window: return false
        }
    }

    /// Rebuilds `popup`'s menu only when its items changed, so an open one is not closed by a redraw.
    private func fill(_ popup: NSPopUpButton, _ items: [Item]) {
        let shown = popup.itemArray.filter { !$0.isSeparatorItem }.map {
            Item(title: $0.title, value: $0.representedObject as? AuditionValue)
        }
        guard shown != items else { return }
        popup.removeAllItems()
        for item in items {
            if item.value == nil { popup.menu?.addItem(.separator()) }
            let entry = NSMenuItem(title: item.title, action: nil, keyEquivalent: "")
            entry.representedObject = item.value
            // A heading cannot be chosen.
            entry.isEnabled = item.value != nil
            popup.menu?.addItem(entry)
        }
        popup.autoenablesItems = false
    }

    @objc func chosen(_ sender: NSPopUpButton) {
        guard let row = sender.identifier.flatMap({ AuditionRow(rawValue: $0.rawValue) }),
            let value = sender.selectedItem?.representedObject as? AuditionValue, value != self.value(row)
        else { return render() }
        let previous = pending
        pending = Task { [weak self] in
            await previous?.value
            guard let self else { return }
            switch await self.store.send(command: .setAudition(row, value)) {
            case .success: self.messageLabel.stringValue = ""
            case .failure(let e):
                self.messageLabel.stringValue = e.detailText
                self.refusals += 1
            }
            self.render()
        }
    }

    /// Opens the audition windows, or brings those that are open to the front; a refusal says why.
    @objc private func windowsClicked() {
        Task { [weak self, store] in
            var refused = ""
            if case .failure(let e) = await store.showAuditionWindows() { refused = e.detailText }
            self?.messageLabel.stringValue = refused
        }
    }

    @objc func editClicked(_ sender: NSButton) {
        guard let row = sender.identifier.flatMap({ AuditionRow(rawValue: $0.rawValue) }) else { return }
        let value = value(row)
        guard Self.namesOne(value) else { return }
        onEdit?(row, value)
    }
}

extension WorkspaceSettingsWindowController {
    /// The Audition page's Edit: the patch's or stage's own editor; a MIDI patch and a destination are
    /// edited on their pages.
    func editAuditionOutput(_ row: AuditionRow, _ value: AuditionValue) {
        switch (row, value) {
        case (.audio, .patch(let id)), (.timecode, .patch(let id)): _ = openPatchEditor(id)
        case (.video, .stage(let id)): _ = openStageEditor(id)
        case (.midi, _): show(page: .midi)
        case (.network, _): show(page: .network)
        default: break
        }
    }
}
