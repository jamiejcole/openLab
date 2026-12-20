// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A cart (CL-04) shown in the cue list's place: `CartGridView` over the list, drawn from the same tree. The
/// list stays underneath and keeps the selection, so the inspector, the Edit menu, the keys and the row menu
/// act on the tiles chosen as on rows. A cart has no playhead: a selection never moves one, and GO starts the
/// selected tiles (QLab 5, manual pp. 136-137).
extension CueListViewController {
    /// The grid of the list shown when it is a cart; nil for a cue list.
    var shownCart: CartGrid? { listID.flatMap { id in store.model?.cueLists.first { $0.id == id }?.cart } }
    var showsCart: Bool { shownCart != nil }

    /// Lays the cart's scroll view over the list's, filling it; hidden while a cue list is shown.
    func installCart(over scroll: NSScrollView) {
        cartScroll.documentView = cartGrid
        cartScroll.hasVerticalScroller = true
        cartScroll.hasHorizontalScroller = true
        cartScroll.autohidesScrollers = true
        cartScroll.drawsBackground = true
        cartScroll.backgroundColor = .controlBackgroundColor
        cartScroll.borderType = .noBorder
        cartScroll.frame = scroll.bounds
        cartScroll.autoresizingMask = [.width, .height]
        cartScroll.setAccessibilityIdentifier("cart-scroll")
        cartScroll.isHidden = true
        scroll.addSubview(cartScroll)
        cartGrid.onPress = { [weak self] at, flags in self?.cartPressed(at, flags) }
        cartGrid.onStart = { [weak self] id in self?.onCommand?(.startSelected, [id]) }
        cartGrid.onRelease = { [weak self] id in
            guard let self else { return }
            Task { [store] in _ = await store.transport(.triggerReleased(cue: id)) }
        }
        cartGrid.menuFor = { [weak self] at in self?.cartMenu(at) }
        cartGrid.onMoveCue = { [weak self] id, at in self?.onMoveCartCue?(id, at) }
        cartGrid.onDropKind = { [weak self] kind, at in self?.onCartKindDrop?(kind, at) }
        cartGrid.onDropFiles = { [weak self] urls, at in self?.onCartFileDrop?(urls, at) }
    }

    /// The cue of the shown cart on `tile`, if any.
    func cartCue(at tile: CartPosition) -> CueNode? { roots.first { $0.cue.cartPosition == tile } }

    /// Draws the cart again from the tree (a reset, a model change, a selection change, the tile size); hides
    /// the grid while a cue list is shown.
    func syncCart() {
        guard let grid = shownCart else {
            if !cartScroll.isHidden {
                cartScroll.isHidden = true
                cartGrid.chosenEmpty = nil
            }
            return
        }
        cartScroll.isHidden = false
        cartGrid.isLocked = isEditLocked
        var content = (0..<(grid.rows * grid.columns)).map { _ in CartTileContent() }
        let selected = Set(selectedIDs())
        for node in roots {
            guard let at = node.cue.cartPosition, (1...grid.rows).contains(at.row),
                (1...grid.columns).contains(at.column)
            else { continue }
            content[(at.row - 1) * grid.columns + at.column - 1] = cartContent(node, selected: selected)
        }
        cartGrid.show(grid: grid, size: store.cartTileSize, content: content)
        // A cue now on the tile chosen as empty (a paste, a new cue) takes the choice over.
        if let chosen = cartGrid.chosenEmpty, cartCue(at: chosen) != nil { cartGrid.chosenEmpty = nil }
    }

    /// Redraws the tiles of `ids` only (a runtime or progress change).
    func refreshCart(_ ids: Set<ModelID>) {
        guard !cartScroll.isHidden else { return }
        let selected = Set(selectedIDs())
        var content: [ModelID: CartTileContent] = [:]
        for id in ids {
            if let node = nodes[id], node.parent == nil { content[id] = cartContent(node, selected: selected) }
        }
        if !content.isEmpty { cartGrid.refresh(content) }
    }

    /// What the tile of `node` shows, read as the list's row reads it: number and name, colour (the second
    /// once played), type, state, the Duration column's time and progress, and a broken cue's reason.
    func cartContent(_ node: CueNode, selected: Set<ModelID>) -> CartTileContent {
        let cue = node.cue
        var c = CartTileContent(id: node.id)
        let shown = shownName(cue)
        let name = shown.isEmpty ? CueKindStyle.kindLabel(cue.kindType) : shown
        c.title = [cue.number ?? "", name].filter { !$0.isEmpty }.joined(separator: " \u{00B7} ")
        c.tint = CueKindStyle.colours[CueKindStyle.shownColour(of: cue, played: store.played.contains(node.id))]?.tint
        if let kind = CueKindStyle.typeStyle(kind: cue.raw["kind"]) {
            c.kindIcon = kind.icon.image(kind.label, compact: true)
        }
        let (state, detail) = displayState(node.id)
        let style = CueStateStyle.style(for: state)
        c.stateLabel = style.label
        if state == .broken {
            c.broken = detail ?? style.label
        } else if let icon = style.icon {
            c.stateIcon = icon.image(style.label, compact: true)
            c.stateTint = style.tint
        }
        c.time = durationText(node)
        c.progress = durationProgress(node)
        c.armed = cue.raw["armed"] != .bool(false)
        c.selected = selected.contains(node.id)
        return c
    }

    /// A press on a tile's body: a cue's tile is selected (Shift adds it, Command toggles it), as a click on a
    /// row; an empty tile is chosen as the place for a paste or a new cue, and the cues are deselected. The
    /// list underneath takes the keys, so Delete, the Edit menu and the cue keys act on the tiles.
    func cartPressed(_ at: CartPosition, _ flags: NSEvent.ModifierFlags) {
        view.window?.makeFirstResponder(outlineView)
        guard let node = cartCue(at: at) else {
            if flags.intersection([.shift, .command]).isEmpty { selectAsUser([]) }
            cartGrid.chosenEmpty = at
            return
        }
        cartGrid.chosenEmpty = nil
        var ids = selectedIDs()
        if flags.contains(.command) {
            if let i = ids.firstIndex(of: node.id) { ids.remove(at: i) } else { ids.append(node.id) }
        } else if flags.contains(.shift) {
            if !ids.contains(node.id) { ids.append(node.id) }
        } else {
            ids = [node.id]
        }
        selectAsUser(ids)
    }

    /// The right-click menu of a tile: a cue's is the row menu (less the playhead and continue items a cart
    /// has no use for); an empty tile's holds Paste, onto that tile, and Help.
    func cartMenu(_ at: CartPosition) -> NSMenu? {
        let menu = NSMenu()
        if let node = cartCue(at: at) {
            cartGrid.chosenEmpty = nil
            prepareRowMenu(menu, row: outlineView.row(forItem: node))
            return menu.items.isEmpty ? nil : menu
        }
        selectAsUser([])
        cartGrid.chosenEmpty = at
        menu.autoenablesItems = false
        let paste = menu.addItem(withTitle: loc("menu.edit.paste"), action: #selector(cartPaste(_:)), keyEquivalent: "")
        paste.target = self
        paste.isEnabled = pasteboard.data(forType: CueEditor.pasteType) != nil && !store.showMode
        menu.addItem(.separator())
        let help = menu.addItem(
            withTitle: loc("menu.help.openLabHelp"), action: #selector(NSApplication.showHelp(_:)), keyEquivalent: "")
        help.target = NSApp
        return menu
    }

    @objc func cartPaste(_ sender: Any?) { Task { await editor?.paste() } }
}

extension CueEditor {
    /// A cart's drags and drops go to this editor: a tile moved to an empty tile, a cue type or files dropped on one.
    func wireCart(_ list: CueListViewController) {
        list.onMoveCartCue = { [weak self] id, at in Task { await self?.moveCartCue(id, to: at) } }
        list.onCartKindDrop = { [weak self] kind, at in Task { await self?.add(kind, tile: at) } }
        list.onCartFileDrop = { [weak self, weak list] urls, at in
            let media = CueEditor.mediaExtensionFiles(urls)
            Task {
                await self?.addFiles(
                    media, parent: nil, index: list?.roots.count ?? 0, skipped: urls.count - media.count, tile: at)
            }
        }
    }
}

extension WorkspaceStore {
    /// The workspace's cart tile size; medium while the show has no word on it (or one this app does not know).
    var cartTileSize: RowSize {
        model?.settings["cart_tile_size"]?.stringValue.flatMap(RowSize.init(rawValue:)) ?? .medium
    }
}

extension Command {
    /// `SetWorkspaceSetting { cart_tile_size }`: undoable like every setting.
    static func setCartTileSize(_ size: RowSize) -> Command {
        let setting = JSONValue.object(["type": .string("cart_tile_size"), "value": .string(size.rawValue)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}
