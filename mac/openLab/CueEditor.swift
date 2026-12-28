// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Structural edits to the cue list (add, delete, reorder, renumber, undo, redo) for one window.
/// Every entry point refuses in Show Mode (`isLocked`), commits what is typed in the inspector
/// first, and sends core's commands through the store; the cue list follows the engine's echo.
///
/// Why it behaves this way (QLab 5's shortcuts page gives the keys only; where it is silent the safest
/// live-show choice is used): a new cue goes after the last selected cue, beside it, in the same
/// group; with a group selected it goes into that group, as its last child (assumed, QLab's pages
/// are silent). A new Group made with two or more cues selected takes those cues in, in list order, at
/// the place of the first (QLab's Group cue page), as one undo step of existing commands; a selected
/// child of a selected group goes with its group, and busy cues are moved, never stopped or started
/// (a group answers only runs it started). Delete has no prompt (one undo step) but refuses a cue that is running, paused,
/// waiting, fading, stopping or previewing, or a group holding one; deleting a group deletes its
/// children; a drop on a group appends to it, on a cue goes after it, never into the cue's own
/// descendants; the audio cue needs a patch. Undo and redo are the engine's and are not guarded: an
/// undo can remove an active cue (#238).
///
/// Part 2 (CueEditor+Clipboard.swift; QLab's pages are silent on drops): a Finder drop makes one audio
/// cue per file in drop order (one undo step), leaves out and counts folders and files of other kinds;
/// one file dropped on an idle audio cue replaces its file. A cue dropped on another's Target cell sets
/// a target (`targetDrop`, QLab's p. 94); dropped anywhere else it only reorders. Copy, cut and paste carry cue subtrees as JSON on a private pasteboard
/// type (versioned); paste goes where a new cue would, as core's `paste` with the cues prepared like `prepare_paste`. Cmd-D clears
/// the selected cues' numbers (undoable, no prompt).
@MainActor
final class CueEditor {
    let store: WorkspaceStore
    weak var cueList: CueListViewController?
    var pasteboard: NSPasteboard = .general
    var isLocked: () -> Bool = { false }
    /// Whether notes and flags are locked too: another computer's show leaves them open to a computer that
    /// may only watch.
    var isNotesLocked: () -> Bool = { false }
    /// Asked before cues are deleted while another person can edit the show, when nothing brings them back.
    var confirmFinalDelete: (Int) async -> Bool = { _ in true }
    var commitPending: () async -> Bool = { true }
    /// Whether the operator types, sets a hotkey, has a menu open or holds a control: what comes by itself
    /// then (a drop read in the background) moves neither the focus nor the selection.
    var isOperatorBusy: () -> Bool = { false }
    /// Tells the operator why an edit was refused (a sheet in the app; recorded by tests).
    var notify: (String) -> Void = { _ in NSSound.beep() }
    /// Tells the operator something about a dropped folder in the footer: it is read after the drop, and a sheet
    /// that comes up by itself would take the GO key.
    var footnote: (String) -> Void = { _ in NSSound.beep() }
    /// A Target typed in the list that cannot be set: said where the inspector says it for its own field
    /// (never a sheet), the cell going back to what the cue holds.
    var refuseTarget: (String) -> Void = { _ in NSSound.beep() }
    /// Typed notes that were not saved: tells the operator and offers the text (Copy Text). Nothing
    /// is held afterwards; the fields show what the cue holds.
    var notesNotSaved: (NotesNotice) -> Void = { _ in NSSound.beep() }
    /// Tells the inspector a kind edit is in flight, so its own kind edits build on it; the result
    /// is called when the engine has answered.
    var trackPending: (Command, ModelID) -> () -> Void = { _, _ in {} }

    /// Finds out whether a file dropped on or chosen for a cue is a folder, off the main thread.
    let folderFinder = FileReachChecker()
    /// Reads what was dropped on the list, folders and all, off the main thread.
    let dropReader = DropReader()

    init(store: WorkspaceStore, cueList: CueListViewController) {
        folderFinder.exists = {
            var isFolder: ObjCBool = false
            return FileManager.default.fileExists(atPath: $0.path, isDirectory: &isFolder) && isFolder.boolValue
        }
        self.store = store
        self.cueList = cueList
        wireCart(cueList)
    }

    // MARK: Pure rules (tested without a window)

    /// Cmd-Z / Shift-Cmd-Z while text is being edited belong to the text, never to the workspace:
    /// nil when no text is being edited (use the workspace), true when the text undid or redid,
    /// false when its undo stack is empty (beep).
    static func textUndo(_ text: NSText?, redo: Bool) -> Bool? {
        guard let text else { return nil }
        guard let manager = text.undoManager, redo ? manager.canRedo : manager.canUndo else { return false }
        if redo { manager.redo() } else { manager.undo() }
        return true
    }

    /// Where a new cue goes: right after the last selected cue, beside it in the same group; a
    /// selected group takes it in as its last child; with nothing selected, at the end of the list.
    static func insertion(selected: [CueNode], roots: [CueNode]) -> (parent: ModelID?, index: Int) {
        guard let last = selected.last else { return (nil, roots.count) }
        if last.isGroup { return (last.id, last.children.count) }
        let siblings = last.parent?.children ?? roots
        let at = siblings.firstIndex { $0 === last } ?? siblings.count - 1
        return (last.parent?.id, at + 1)
    }

    /// The commands that make the new group `group` (id `groupID`) from `selected` (in list order):
    /// the group goes where the first selected cue is, then each selected cue moves into it in order.
    /// A selected cue inside a selected group goes with its group. Nil when fewer than two cues are
    /// selected: the group is then added as any new cue. Ancestors precede descendants in list order,
    /// so no selected cue holds the first one and the group never lands inside a cue it takes in.
    static func groupCommands(
        list: ModelID, group: JSONValue, groupID: ModelID, selected: [CueNode], roots: [CueNode]
    ) -> [Command]? {
        guard selected.count >= 2 else { return nil }
        let nodes = topLevel(selected)
        guard let first = nodes.first else { return nil }
        let siblings = first.parent?.children ?? roots
        guard let at = siblings.firstIndex(where: { $0 === first }) else { return nil }
        let add = Command.addCue(group, list: list, parent: first.parent?.id, index: at)
        return [add]
            + nodes.enumerated().map { i, node in .reparentCue(node.id, list: list, parent: groupID, index: i) }
    }

    /// The nodes whose ancestors are not in the set, in the given order.
    static func topLevel(_ nodes: [CueNode]) -> [CueNode] {
        let ids = Set(nodes.map(\.id))
        return nodes.filter { node in
            var p = node.parent
            while let a = p {
                if ids.contains(a.id) { return false }
                p = a.parent
            }
            return true
        }
    }

    /// A drop into `parent` is refused when `parent` is a dragged cue or inside one.
    static func canDrop(_ dragged: [CueNode], into parent: CueNode?) -> Bool {
        var p = parent
        while let a = p {
            if dragged.contains(where: { $0 === a }) { return false }
            p = a.parent
        }
        return !dragged.isEmpty
    }

    /// The commands that put `dragged` (top-level, in list order) before child `index` of `parent`
    /// (nil: the list's top level), keeping their order. Each cue goes before the first child at or
    /// after `index` that is not itself dragged, so the indices stay right as the cues move one by one.
    static func moveCommands(
        list: ModelID, dragged: [CueNode], parent: CueNode?, index: Int, roots: [CueNode]
    ) -> [Command] {
        let children = parent?.children ?? roots
        let draggedIDs = Set(dragged.map(\.id))
        let anchor = children.dropFirst(max(0, index)).first { !draggedIDs.contains($0.id) }?.id
        var sim = children.map(\.id)
        var commands: [Command] = []
        for d in dragged {
            let same = d.parent === parent
            let from = sim.firstIndex(of: d.id)
            if same { sim.removeAll { $0 == d.id } }
            let at = anchor.flatMap { a in sim.firstIndex(of: a) } ?? sim.count
            sim.insert(d.id, at: at)
            // Already there: a command would only leave an undo step that does nothing.
            if same && from == at { continue }
            commands.append(
                same ? .moveCue(d.id, index: at) : .reparentCue(d.id, list: list, parent: parent?.id, index: at))
        }
        return commands
    }

    /// Cues are busy when running, fading, waiting, paused or stopping, or being previewed; replacing
    /// the file of one would change a sound the audience may be hearing.
    func isBusy(_ cue: Cue) -> Bool {
        if store.previewing.contains(cue.id) { return true }
        switch store.cueStates[cue.id]?.state ?? .idle {
        case .idle, .loaded, .broken: break
        default: return true
        }
        return cue.children.contains { isBusy($0) }
    }

    // MARK: Actions

    /// Whether an edit may be made, once what is typed has been taken. `notes`: it changes only notes or a
    /// flag. Another computer's show says why not; Show Mode here says nothing, as its window does.
    func begin(notes: Bool = false) async -> Bool {
        guard mayEdit(notes: notes) else { return false }
        guard await commitPending() else {
            NSSound.beep()
            return false
        }
        return mayEdit(notes: notes)
    }

    func mayEdit(notes: Bool) -> Bool {
        guard notes ? isNotesLocked() : isLocked() else { return true }
        _ = store.refuses(notes ? store.noteRefusal : store.editRefusal)
        return false
    }

    /// `begin` for an edit of the list shown, whose places and selected cues are that list's: the list, or nil
    /// too when another one came up while what was typed was being saved (a Delete would take the cues
    /// selected there). `asked`: the list shown when the edit was asked for, when that was before this call.
    func beginInList(_ asked: ModelID? = nil) async -> ModelID? {
        let list = asked ?? cueList?.listID
        guard await begin(), let list else { return nil }
        guard cueList?.listID == list else {
            NSSound.beep()
            return nil
        }
        return list
    }

    /// Selects `cues` as a click would, once the engine has answered an edit asked for in `list`: only while
    /// that list is still the one shown. In another list the selection, and the playhead with it, are not
    /// this edit's to move: the next GO would start the wrong cue. Every selection made after an answer goes
    /// through here; `cues` is read only then, as it is read from the list shown.
    func selectAnswered(in list: ModelID?, _ cues: () -> [ModelID]) {
        guard let cueList, let list, cueList.listID == list else { return }
        let ids = cues()
        if !ids.isEmpty { cueList.selectAsUser(ids) }
    }

    /// `cues` (nil: the selection) that are still in the list. An edit of the selection reads it before it
    /// waits for anything (`beginInList`, a disk), and passes it here: the operator can choose another cue
    /// meanwhile, and the edit is for what was selected when it was asked for.
    func selectedNodes(of cues: [ModelID]? = nil) -> [CueNode] {
        (cues ?? cueList?.selectedIDs() ?? []).compactMap { cueList?.node($0) }
    }

    /// The destination a Network cue gets in a workspace with none: this Mac's OSC port over UDP.
    static func defaultNetworkPatch(id: ModelID) -> JSONValue {
        .object([
            "id": .string(id.raw), "name": .string(loc("edit.networkPatch.defaultName")),
            "host": .string("127.0.0.1"), "port": .int(53000), "protocol": .string("udp"),
        ])
    }

    @discardableResult
    func add(
        _ kind: NewCueKind, after cues: [ModelID]? = nil, at place: (parent: ModelID?, index: Int)? = nil,
        tile: CartPosition? = nil, in asked: ModelID? = nil
    )
        async -> ModelID?
    {
        let cues = cues ?? cueList?.selectedIDs()
        let tile = tile ?? cueList?.cartGrid.chosenEmpty
        guard let list = await beginInList(asked) else { return nil }
        // A cart holds no Group cue (QLab 5, manual p. 136); the engine refuses one too.
        let cart = cueList?.showsCart == true
        if cart, kind == .group {
            notify(loc("edit.error.groupInCart"))
            return nil
        }
        let id = ModelID(UUID().uuidString.lowercased())
        // A Network cue needs a destination. A workspace with none gets a default one in the same
        // undo step (the workspace settings edit it; the inspector picks among them).
        var setup: [Command] = []
        var network = store.model?.networkPatches.first
        if kind == .network, network == nil {
            let patch = Self.defaultNetworkPatch(id: ModelID(UUID().uuidString.lowercased()))
            setup = [.addNetworkPatch(patch, index: 0)]
            network = patch["id"]?.stringValue.map { ModelObject(id: ModelID($0), raw: patch) }
        }
        let selected = selectedNodes(of: cues)
        // A new cue that takes a target starts on the one selected cue when that cue can be its
        // target (QLab 5: a Fade made with an Audio cue selected fades that cue).
        let target =
            selected.count == 1
                && InspectorEdit.targetRejection(ofKind: kind.wireType, target: selected[0].cue) == nil
            ? selected[0].id : nil
        guard
            var cue = kind.cueJSON(
                id: id, patch: store.model?.patches.first, networkPatch: network, target: target,
                stage: store.model?.stages.first?.id, model: store.model)
        else {
            notify(loc(kind == .timecode ? "edit.error.noPatchTimecode" : "edit.error.noPatch"))
            return nil
        }
        let roots = cueList?.roots ?? []
        let command: Command
        if cart {
            // On the tile asked for, else the empty tile chosen, else the engine's first free tile.
            if let tile { cue.set("cart_position", tile.json) }
            command = Command.addCue(cue, list: list, parent: nil, index: roots.count)
        } else if let place {
            command = Command.addCue(cue, list: list, parent: place.parent, index: place.index)
        } else if kind == .group,
            let wrap = Self.groupCommands(list: list, group: cue, groupID: id, selected: selected, roots: roots),
            let all = Command.transaction(wrap)
        {
            command = all
        } else {
            let place = Self.insertion(selected: selected, roots: roots)
            command = Command.addCue(cue, list: list, parent: place.parent, index: place.index)
        }
        let all = Command.transaction(setup + [command]) ?? command
        guard report(await store.send(command: all)) else { return nil }
        selectAnswered(in: list) { [id] }
        return id
    }

    /// The cue and all the cues in it.
    private static func count(_ node: CueNode) -> Int { 1 + node.children.reduce(0) { $0 + count($1) } }

    /// Deletes `cues` (nil: the selection). The selection moves on only if it was on them.
    func deleteSelection(of cues: [ModelID]? = nil) async {
        let cues = cues ?? cueList?.selectedIDs()
        guard let list = await beginInList() else { return }
        var nodes = Self.topLevel(selectedNodes(of: cues))
        guard !nodes.isEmpty else { return }
        if store.sharesEditing {
            guard await confirmFinalDelete(nodes.reduce(0) { $0 + Self.count($1) }), mayEdit(notes: false) else {
                return
            }
            // Another person may have edited, or the operator gone to another list, while it was asked.
            guard cueList?.listID == list else { return }
            nodes = nodes.compactMap { cueList?.node($0.id) }
            guard !nodes.isEmpty else { return }
        }
        // The cue that takes the selection: the one after the last deleted, else the one before the first.
        let gone = Set(nodes.map(\.id))
        let siblings = nodes[0].parent?.children ?? (cueList?.roots ?? [])
        let first = siblings.firstIndex { gone.contains($0.id) } ?? 0
        let last = siblings.lastIndex { gone.contains($0.id) } ?? 0
        let after = siblings.dropFirst(last + 1).first { !gone.contains($0.id) }
        let before = siblings.prefix(first).last { !gone.contains($0.id) }
        let successor = (after ?? before ?? nodes[0].parent)?.id
        let selectionGoes = !gone.isDisjoint(with: cueList?.selectedIDs() ?? [])
        guard let command = Command.transaction(nodes.map { .removeCue($0.id) }) else { return }
        // The list selects the successor in the turn that draws the removal; the line below covers a
        // reply that arrives first.
        cueList?.successorOnDelete = selectionGoes ? successor : nil
        defer { cueList?.successorOnDelete = nil }
        guard report(await store.send(command: command)) else { return }
        guard selectionGoes, let successor else { return }
        selectAnswered(in: list) {
            cueList?.node(successor) != nil && cueList?.selectedIDs().isEmpty == true ? [successor] : []
        }
    }

    func renumberSelection(
        of cues: [ModelID]? = nil, start: Double, increment: Double, prefix: String = "", suffix: String = ""
    ) async {
        let cues = cues ?? cueList?.selectedIDs()
        guard await beginInList() != nil else { return }
        let ids = selectedNodes(of: cues).map(\.id)
        guard !ids.isEmpty else { return }
        guard start.isFinite, increment.isFinite, start >= 0, increment > 0 else {
            notify(loc("edit.error.renumberValues"))
            return
        }
        _ = report(
            await store.send(
                command: .renumber(ids, start: start, increment: increment, prefix: prefix, suffix: suffix)))
    }

    /// Moves the selected cues one place up (`by` -1) or down (+1) among their siblings. A cue
    /// already at the end of its group stays; the others of the selection still move.
    func moveSelection(by step: Int, of cues: [ModelID]? = nil) async {
        let cues = cues ?? cueList?.selectedIDs()
        guard await beginInList() != nil else { return }
        let nodes = Self.topLevel(selectedNodes(of: cues))
        var commands: [Command] = []
        let ordered = step < 0 ? nodes : nodes.reversed()
        for node in ordered {
            let siblings = node.parent?.children ?? (cueList?.roots ?? [])
            guard let i = siblings.firstIndex(where: { $0 === node }) else { continue }
            let to = i + step
            guard siblings.indices.contains(to) else { continue }
            // A neighbour that is selected too and could not move blocks this one as well.
            if nodes.contains(where: { $0 === siblings[to] })
                && !commands.contains(where: { moved(siblings[to].id, in: $0) })
            {
                continue
            }
            commands.append(.moveCue(node.id, index: to))
        }
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    private func moved(_ id: ModelID, in command: Command) -> Bool { command.json["id"]?.stringValue == id.raw }

    /// Picks a new order for a group's children; a test fixes it.
    var shuffler: ([ModelID]) -> [ModelID] = { $0.shuffled() }

    /// Tools > Shuffle Order of Cues in Group: the group's children take a new random order (never the one
    /// they have), as one undo step. Only the cues' places in the list change: a child that is playing keeps
    /// playing.
    func shuffleChildren(of group: ModelID) async {
        guard await beginInList() != nil, let node = cueList?.node(group), node.isGroup else { return }
        let ids = node.children.map(\.id)
        guard ids.count > 1 else { return }
        var order = shuffler(ids)
        if Set(order) != Set(ids) || order.count != ids.count || order == ids {
            order = Array(ids.dropFirst()) + [ids[0]]
        }
        var current = ids
        var commands: [Command] = []
        for (i, id) in order.enumerated() where current[i] != id {
            commands.append(.moveCue(id, index: i))
            current.removeAll { $0 == id }
            current.insert(id, at: i)
        }
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    /// A drop in the outline (already validated): `ids` go before child `index` of `parent`.
    func move(_ ids: [ModelID], to parent: ModelID?, at index: Int) async {
        guard let list = await beginInList() else { return }
        let parentNode = parent.flatMap { cueList?.node($0) }
        if parent != nil && parentNode == nil { return }
        let dragged = Self.topLevel(ids.compactMap { cueList?.node($0) })
        guard Self.canDrop(dragged, into: parentNode) else { return }
        let commands = Self.moveCommands(
            list: list, dragged: dragged, parent: parentNode, index: index, roots: (cueList?.roots ?? []))
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    /// Cues dropped on `onto`'s Target cell: which cues get a target and which cue that is, or nil when
    /// neither way round can be done. If both could target each other the dragged cue becomes the target
    /// of the one it is dropped on (QLab 5 change log, pp. 5-7). Several cues dragged can only all
    /// target the one they land on: a cue holds one target.
    static func targetDrop(_ dragged: [Cue], onto: Cue) -> (cues: [ModelID], target: ModelID)? {
        if dragged.count == 1, let cue = dragged.first, InspectorEdit.targetRejection(of: onto, target: cue) == nil {
            return ([onto.id], cue.id)
        }
        guard dragged.allSatisfy({ InspectorEdit.targetRejection(of: $0, target: onto) == nil }) else { return nil }
        return (dragged.map(\.id), onto.id)
    }

    /// A drop on a Target cell (already validated; checked again here, as the commit before it may have
    /// changed the model): `cues` now target `target` (a cue, cue list or cart), as one undo step. Cues already
    /// on it send nothing.
    func setTarget(of cues: [ModelID], to target: ModelID) async {
        guard await begin(), let model = store.model, let targetCue = model.targetCue(target) else { return }
        let commands = cues.compactMap { model.cue($0) }.filter { cue in
            InspectorEdit.targetRejection(of: cue, target: targetCue) == nil
                && cue.raw["kind"]?["target"]?.stringValue != target.raw
        }.map { Command.setProperty($0.id, .target(target)) }
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    /// The cue list's in-place Duration (QLab: double-click the column): checked as the inspector
    /// checks it, so a bad time or a cue without a settable duration is refused here and never sent.
    /// True when there was nothing to send or the engine took it.
    @discardableResult
    func setDuration(of id: ModelID, text: String, begun: Bool = false) async -> Bool {
        if !begun { guard await begin() else { return false } }
        guard let cue = store.model?.cue(id) else { return false }
        switch InspectorEdit.durationCommand(text: text, cue: cue, media: store.mediaDurations[id]) {
        case .failure(let rejection):
            notify(loc(rejection.messageKey))
            return false
        case .success(nil): return true
        case .success(let command?):
            let answered = trackPending(command, id)
            defer { answered() }
            return report(await store.send(command: command))
        }
    }

    /// Sends what was typed in a cue list cell (`column`: number, name, target or duration) for the cue the
    /// edit was begun for. `begun`: it was taken before the lock that is on by now, so it is not asked about.
    @discardableResult
    func setCell(_ column: String, of id: ModelID, text: String, begun: Bool = false) async -> Bool {
        switch CueListViewController.editableColumns[column] {
        case .number?: return await setCellText(.number, of: id, text: text, begun: begun)
        case .name?: return await setCellText(.name, of: id, text: text, begun: begun)
        case .target?: return await setCellText(.target, of: id, text: text, begun: begun)
        case .preWait?: return await setCellText(.preWait, of: id, text: text, begun: begun)
        case .postWait?: return await setCellText(.postWait, of: id, text: text, begun: begun)
        default: return await setDuration(of: id, text: text, begun: begun)
        }
    }

    /// Sets a cue's number, name or target (`field`) from the cue list's in-place editor, through the
    /// inspector's own check: a number another cue has is refused with the inspector's message,
    /// an emptied name goes back to the cue's default. The cue is the one the edit was begun for.
    /// True when there was nothing to send or the engine took it.
    @discardableResult
    func setCellText(
        _ field: InspectorField, of id: ModelID, text: String, begun: Bool = false
    ) async -> Bool {
        if !begun { guard await begin() else { return false } }
        guard let cue = store.model?.cue(id), let model = store.model else {
            notify(loc("cuelist.edit.cueGone"))
            return false
        }
        // Only text changed since the cell opened comes here (`takeCellEdit`): an empty one was emptied.
        switch InspectorEdit.command(
            field, text: text, cue: cue, model: model, emptied: true, media: store.mediaDurations[id])
        {
        case .failure(let rejection):
            if field == .target { refuseTarget(loc(rejection.messageKey)) } else { notify(loc(rejection.messageKey)) }
            return false
        case .success(nil): return true
        case .success(let command?): return report(await store.send(command: command))
        }
    }

    /// A continue mode chosen from the row's own menu.
    func setContinue(of id: ModelID, to mode: String) async {
        await setProperty(.continueMode(mode), of: [id])
    }

    /// One property set on every cue of `cues` still in the show, as one undo step (the row menu's
    /// Edit items: continue mode, flagged, armed, colour for the whole selection).
    func setProperty(_ property: CueProperty, of cues: [ModelID]) async {
        var flag = false
        if case .flagged = property { flag = true }
        guard await begin(notes: flag), let model = store.model else { return }
        let commands = cues.filter { model.cue($0) != nil }.map { Command.setProperty($0, property) }
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    /// Each cue's own kind fields, as one undo step (the cue-editing key that steps the target type).
    func setKindFields(_ edits: [(ModelID, [String: JSONValue])]) async {
        guard await begin(), let model = store.model else { return }
        let commands = edits.filter { model.cue($0.0) != nil }.map { Command.setProperty($0.0, .kindFields($0.1)) }
        guard let command = Command.transaction(commands) else { return }
        _ = report(await store.send(command: command))
    }

    /// Sets a cue's notes from the masthead, through the inspector's notes command. Refused in
    /// Show Mode like every edit. Notes the engine refuses or cannot receive, or whose cue is gone,
    /// raise the notice with Copy Text (`notesNotSaved`) and are `.notSaved`; `.blocked`: another
    /// typed edit is invalid, so the edit never started (Save must stop), and the notice says so.
    enum NotesOutcome { case saved, notSaved, blocked }

    @discardableResult
    func setNotes(of id: ModelID, text: String, runs: [JSONValue]? = nil) async -> NotesOutcome {
        guard await begin(notes: true) else {
            if !isNotesLocked() {
                notesNotSaved(NotesNotice(message: loc("notes.notSaved.blocked"), text: text))
            }
            return .blocked
        }
        return await sendNotes(of: id, text: text, runs: runs)
    }

    /// `setNotes` for notes taken before the lock that is on by now.
    @discardableResult
    func sendNotes(of id: ModelID, text: String, runs: [JSONValue]?) async -> NotesOutcome {
        guard let cue = store.model?.cue(id), let model = store.model else {
            notesNotSaved(NotesNotice(message: loc("notes.notSaved.cueGone"), text: text))
            return .notSaved
        }
        if case .success(let command?) = InspectorEdit.command(
            .notes, text: text, cue: cue, model: model, notesRuns: runs)
        {
            if case .failure(let error) = await store.send(command: command) {
                reportNotesNotSaved(of: id, text: text, error)
                return .notSaved
            }
        }
        return .saved
    }

    /// The notice for notes typed for `id` that `error` kept from being saved. Both notes fields use it.
    func reportNotesNotSaved(of id: ModelID, text: String, _ error: EngineError) {
        if let list = store.model?.cueLists.first(where: { $0.id == id }) {
            return notesNotSaved(
                NotesNotice(
                    message: Self.notSaved(String(format: loc("notes.listLabel"), list.name), error), text: text))
        }
        guard let model = store.model, let cue = model.cue(id) else {
            return notesNotSaved(NotesNotice(message: loc("notes.notSaved.cueGone"), text: text))
        }
        let name = [cue.number, model.listName(cue)].compactMap { $0 }.filter { !$0.isEmpty }
            .joined(separator: " \u{00B7} ")
        let label = String(format: loc("notes.cueLabel"), name.isEmpty ? CueKindStyle.kindLabel(cue.kindType) : name)
        notesNotSaved(NotesNotice(message: Self.notSaved(label, error), text: text))
    }

    /// Why the notes of `label` (a cue or a list, named) were not saved.
    private static func notSaved(_ label: String, _ error: EngineError) -> String {
        if case .engine = error {
            return String(format: loc("notes.notSaved.refused"), label, FailureText.editReason(error))
        }
        return String(format: loc("notes.notSaved.notDelivered"), label)
    }

    func undo() async {
        guard await begin() else { return }
        // An undone delete leaves the selection where it is (QLab 5).
        _ = report(await store.undo())
    }

    /// Cues a redo brought back (a redone add) are selected, so the list and the inspector agree on what
    /// the operator is looking at.
    func redo() async {
        guard await begin() else { return }
        let list = cueList?.listID
        let before = cueList?.nodeIDs ?? []
        guard report(await store.redo()) else { return }
        selectAnswered(in: list) { Array((cueList?.nodeIDs ?? []).subtracting(before)) }
    }

    var canUndo: Bool { !isLocked() && store.document?.canUndo == true }
    var canRedo: Bool { !isLocked() && store.document?.canRedo == true }

    /// True when the engine took the edit; otherwise tells the operator (`say`; nil: as `notify` does).
    func report(_ result: Result<OkBody, EngineError>, _ say: ((String) -> Void)? = nil) -> Bool {
        let notify = say ?? notify
        switch result {
        case .success: return true
        case .failure(let error):
            if case .engine = error {
                notify(String(format: loc("edit.error.refused"), FailureText.editReason(error)))
            } else {
                notify(loc("edit.error.notConnected"))
            }
            return false
        }
    }
}
