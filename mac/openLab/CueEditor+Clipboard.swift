// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Finder drops, copy / cut / paste and Delete Numbers. Same rules as `CueEditor`: refuse in
/// Show Mode, commit the inspector first, one transaction per gesture.
extension CueEditor {
    static let pasteType = NSPasteboard.PasteboardType("dev.openlab.cue-data")
    /// What the engine's decoder reads (WAV, AIFF, FLAC, MP3, AAC, OGG).
    nonisolated static let audioExtensions: Set<String> = ["wav", "aif", "aiff", "flac", "mp3", "aac", "m4a", "ogg"]
    /// What a Video cue plays: movies (QuickTime and MPEG-4 containers) and stills (PNG, JPEG, TIFF).
    /// The engine's probe says which codecs inside them it can show.
    nonisolated static let videoExtensions: Set<String> = ["mov", "mp4", "m4v", "png", "jpg", "jpeg", "tif", "tiff"]

    // MARK: Pure rules

    /// The kind of cue a file makes, by its name alone: Audio for a sound file, Video for a movie or still;
    /// nil for a URL that says it is a folder, a non-file URL or any other file. The disk is not asked: this
    /// runs at each move of a drag, and a share that has stopped answering would hold the main thread, and GO.
    nonisolated static func cueKind(forFile url: URL) -> NewCueKind? {
        guard url.isFileURL, !url.hasDirectoryPath else { return nil }
        let ext = url.pathExtension.lowercased()
        if audioExtensions.contains(ext) { return .audio }
        if videoExtensions.contains(ext) { return .video }
        return nil
    }

    /// Whether `url` is a folder (one can be called `Stems.wav`), looked for off the main thread. When the
    /// disk does not answer in time the name decides: the engine says of a cue what it cannot read.
    private func isFolder(_ url: URL) async -> Bool {
        let outcome = await withCheckedContinuation { done in
            folderFinder.look(for: [url]) { done.resume(returning: $0) }
        }
        return outcome == .found(url)
    }

    /// A media path as core stores it: absolute, forward slashes, NFC (docs/file-format.md §4.3).
    /// The engine owns turning it into a show-relative path.
    static func mediaPath(_ url: URL) -> String { url.standardizedFileURL.path.precomposedStringWithCanonicalMapping }

    /// A cue and its descendants as one JSON cue (the model keeps children apart from the kind).
    static func fullJSON(_ node: CueNode) -> JSONValue {
        var cue = node.cue.raw
        if node.isGroup, var kind = cue["kind"] {
            kind.set("children", .array(node.children.map(fullJSON)))
            cue.set("kind", kind)
        }
        return cue
    }

    /// What a mixed drop can make cues of, by its names: the files that make a cue (`cueKind(forFile:)`) and
    /// the folders, which are read once dropped.
    static func droppable(_ urls: [URL]) -> [URL] {
        urls.filter { cueKind(forFile: $0) != nil || ($0.isFileURL && $0.hasDirectoryPath) }
    }

    /// The private pasteboard payload; bump `version` when its shape changes.
    static let clipboardVersion = 1

    /// The cues of a pasteboard payload; nil for anything that is not exactly what `copySelection` writes.
    static func decodeClipboard(_ text: String) -> [JSONValue]? {
        guard let root = JSONValue.parse(text), case .int(let v)? = root["version"], v == Int64(clipboardVersion),
            let cues = root["cues"]?.arrayValue, !cues.isEmpty
        else { return nil }
        func valid(_ cue: JSONValue) -> Bool {
            guard case .object = cue, cue["id"]?.stringValue != nil, case .object? = cue["kind"] else { return false }
            return (cue["kind"]?["children"]?.arrayValue ?? []).allSatisfy(valid)
        }
        return cues.allSatisfy(valid) ? cues : nil
    }

    /// The folder of the show file at `path`; nil for a show never saved (or a path that is not absolute).
    static func sourceDir(showPath path: String?) -> String? {
        guard let path, path.hasPrefix("/") else { return nil }
        return (path as NSString).deletingLastPathComponent.precomposedStringWithCanonicalMapping
    }

    /// The folder recorded with a pasteboard payload when it was copied; nil when it came from an unsaved show.
    static func clipboardSourceDir(_ text: String) -> String? {
        JSONValue.parse(text)?["source_dir"]?.stringValue
    }

    /// The show on another computer the store holds, for what is copied from it; nil for one of ours.
    static func farShow(_ store: WorkspaceStore) -> String? { store.isRemote ? store.model?.id.raw : nil }

    /// Cues with files copied from a show on another computer, to be pasted into another one than that: the
    /// same path may be another file here, or none.
    static func isForeignFiles(_ text: String, in store: WorkspaceStore) -> Bool {
        guard let payload = JSONValue.parse(text), let far = payload["remote_show"]?.stringValue,
            far != store.model?.id.raw
        else { return false }
        func hasFile(_ cue: JSONValue) -> Bool {
            cue["kind"]?["media"]?.stringValue?.isEmpty == false
                || (cue["kind"]?["children"]?.arrayValue ?? []).contains(where: hasFile)
        }
        return (payload["cues"]?.arrayValue ?? []).contains(where: hasFile)
    }

    // MARK: Finder drops

    /// The most an edit may take of a message to the engine, which ends a connection that sends it one over
    /// 1 MiB; the rest is what the message says beside the edit.
    static let maxEditBytes = 1024 * 1024 - 64 * 1024

    /// One cue per file, in drop order, at child `index` of `parent`; one undo step. A folder makes one for
    /// each file in it, in the order Finder lists them (`DroppedFiles`). A sound file makes an Audio cue, a
    /// movie or still a Video cue on the workspace's first stage.
    /// They land in the list they were dropped on (`asked`; nil: the one shown now), whichever is shown by
    /// the time they are added: only in the one shown are they selected and the playhead moved, and only
    /// while what was selected at the drop still is, or the next GO would leave the cue it stood on. While
    /// the operator is busy (`isOperatorBusy`) nothing typed is committed and nothing is selected.
    @discardableResult
    func addFiles(
        _ urls: [URL], parent: ModelID?, index: Int, skipped: Int = 0, tile: CartPosition? = nil,
        in asked: ModelID? = nil
    ) async -> [ModelID] {
        if store.refusesFiles() { return [] }
        // The look at the disk and the inspector's commit below can take seconds, and the list can change
        // meanwhile: remember the list and the cue the drop landed before, and find the place again afterwards.
        guard let list = asked ?? cueList?.listID else { return [] }
        let anchor = children(of: parent, in: list)?.dropFirst(max(0, index)).first
        let selected = cueList?.selectedIDs()
        var told = false
        let read: DropReader.Answer
        if urls.isEmpty || Self.droppable(urls).count < urls.count {
            read = DropReader.Answer(dropped: DroppedFiles())
        } else {
            read = await dropReader.read(urls) { [weak self] in
                told = true
                self?.footnote(loc("edit.drop.reading"))
            }
        }
        guard cueList != nil, await beginLate() else { return [] }
        let say = lateNotice(quiet: read.folders)
        guard let siblings = children(of: parent, in: list) else {
            say(loc("edit.error.dropPlaceGone"))
            return []
        }
        let index = anchor.flatMap { siblings.firstIndex(of: $0) } ?? siblings.count
        guard !read.dropped.files.isEmpty else {
            say(loc(Self.nothingDropped(read)))
            return []
        }
        var ids: [ModelID] = []
        var commands: [Command] = []
        var bytes = 0
        for url in read.dropped.files {
            let id = ModelID(UUID().uuidString.lowercased())
            guard let made = Self.cueKind(forFile: url),
                var cue = made.cueJSON(
                    id: id, patch: store.model?.patches.first, stage: store.model?.stages.first?.id,
                    model: store.model),
                var kind = cue["kind"]
            else {
                say(loc("edit.error.noPatch"))
                return []
            }
            kind.set("media", .string(Self.mediaPath(url)))
            cue.set("kind", kind)
            // In a cart the first file takes the tile it was dropped on, the others the first free ones.
            if ids.isEmpty, let tile { cue.set("cart_position", tile.json) }
            // The template's name, if it has one; else none, so the cue follows its file and a renamed file shows at once.
            let command = Command.addCue(cue, list: list, parent: parent, index: index + ids.count)
            // A template can hold long notes or many effects, which every cue made from it repeats.
            bytes += ((try? command.json.text())?.utf8.count ?? 0) + 1
            if bytes > Self.maxEditBytes { break }
            commands.append(command)
            ids.append(id)
        }
        guard let command = Command.transaction(commands), report(await store.send(command: command), say) else {
            return []
        }
        let busy = isOperatorBusy()
        // With nothing selected the playhead went to the first new cue, and the list has followed it: no choice.
        let now = cueList?.selectedIDs() ?? []
        let followed = selected?.isEmpty == true && now == ids.first.map { [$0] }
        if !busy, followed || now == selected { selectAnswered(in: list) { ids } }
        // Say what a mixed drop left out, so the operator does not think a file was lost.
        let tells = told || (busy && read.folders)
        if let said = Self.dropNotice(read, made: ids.count, skipped: skipped, told: tells) { say(said) }
        return ids
    }

    /// `begin` for what was dropped, once the disk has answered: that can be seconds later, and to end typing
    /// begun meanwhile would make the next space typed a GO.
    private func beginLate() async -> Bool { isOperatorBusy() ? mayEdit(notes: false) : await begin() }

    /// Says something about a drop: in the footer when `quiet`, and while the operator is busy, as a sheet
    /// that comes up by itself takes the keys.
    private func lateNotice(quiet: Bool) -> (String) -> Void {
        { [weak self] message in
            guard let self else { return }
            if quiet || isOperatorBusy() { footnote(message) } else { notify(message) }
        }
    }

    /// Why a drop made no cue.
    private static func nothingDropped(_ read: DropReader.Answer) -> String {
        if read.unanswered { return "edit.drop.unanswered" }
        if read.dropped.cut { return "edit.drop.cut" }
        return read.folders ? "edit.drop.emptyFolder" : "edit.error.dropNotMedia"
    }

    /// What is said of a drop that made cues: what was left out and why, or that the folder the notice said
    /// was being read, or whose cues are not selected, is read (`told`); nil for nothing.
    private static func dropNotice(_ read: DropReader.Answer, made: Int, skipped: Int, told: Bool) -> String? {
        var said: [String] = []
        let skipped = skipped + read.dropped.leftOut
        if skipped > 0 {
            said.append(String(format: loc(skipped == 1 ? "edit.drop.skipped.one" : "edit.drop.skipped"), skipped))
        }
        let over = read.dropped.over + read.dropped.files.count - made
        if over > 0 {
            said.append(String(format: loc(over == 1 ? "edit.drop.over.one" : "edit.drop.over"), made, over))
        }
        if read.unanswered {
            said.append(loc("edit.drop.unanswered"))
        } else if read.dropped.cut {
            said.append(loc("edit.drop.cut"))
        }
        if said.isEmpty, told { said.append(String(format: loc("edit.drop.read"), made)) }
        return said.isEmpty ? nil : said.joined(separator: " ")
    }

    /// The cues directly in `parent` (nil: at the top) of `list`, shown or not; nil when either is gone.
    private func children(of parent: ModelID?, in list: ModelID) -> [ModelID]? {
        guard let top = store.model?.cueLists.first(where: { $0.id == list })?.cues else { return nil }
        guard let parent else { return top.map(\.id) }
        func find(_ cues: [Cue]) -> Cue? {
            for cue in cues {
                if cue.id == parent { return cue }
                if let hit = find(cue.children) { return hit }
            }
            return nil
        }
        return find(top)?.children.map(\.id)
    }

    /// A file dropped on (or chosen for) an Audio or Video cue replaces its file; a running cue is
    /// left alone, and a file of the other kind is refused (a sound cannot be a Video cue's picture).
    func replaceFile(of id: ModelID, with url: URL) async {
        if store.refusesFiles() { return }
        let isFile = await !isFolder(url)
        guard await beginLate() else { return }
        let say = lateNotice(quiet: false)
        guard isFile, let made = Self.cueKind(forFile: url) else { return say(loc("edit.error.dropNotMedia")) }
        guard cueList != nil else { return }  // its window is gone
        // Read from the show, not the list shown: another one can be up since the drop.
        guard let cue = store.model?.cue(id) else { return say(loc("cuelist.edit.cueGone")) }
        guard cue.takesFile else { return }
        guard made.wireType == cue.kindType else {
            return say(loc(made == .audio ? "edit.error.notAPicture" : "edit.error.notASound"))
        }
        if isBusy(cue) { return say(loc("edit.error.replaceBusy")) }
        // The file alone: the cue's other settings are the engine's, not this copy of them.
        _ = report(await store.send(command: .setProperty(id, .media(Self.mediaPath(url)))), say)
    }

    // MARK: Copy, cut, paste

    /// Puts `cues` (nil: the selection), with their children, on the pasteboard.
    @discardableResult
    func copySelection(of cues: [ModelID]? = nil) async -> Bool {
        let cues = cues ?? cueList?.selectedIDs()
        guard await beginInList() != nil else { return false }
        return writePasteboard(Self.topLevel(selectedNodes(of: cues)))
    }

    private func writePasteboard(_ nodes: [CueNode]) -> Bool {
        Self.write(
            nodes.map(Self.fullJSON), showPath: store.document?.path, to: pasteboard, from: Self.farShow(store))
    }

    /// `cues` (and their children) on `pasteboard` as a copy of them would put them there.
    static func copyCues(
        _ cues: [Cue], showPath: String?, to pasteboard: NSPasteboard, from far: String? = nil
    ) -> Bool {
        func full(_ cue: Cue) -> JSONValue {
            var raw = cue.raw
            if cue.kindType == "group", var kind = raw["kind"] {
                kind.set("children", .array(cue.children.map(full)))
                raw.set("kind", kind)
            }
            return raw
        }
        return write(cues.map(full), showPath: showPath, to: pasteboard, from: far)
    }

    private static func write(
        _ cues: [JSONValue], showPath: String?, to pasteboard: NSPasteboard, from far: String?
    ) -> Bool {
        var payload: JSONValue = .object([
            "version": .int(Int64(clipboardVersion)), "cues": .array(cues),
        ])
        // Relative media paths mean the folder of the show they were copied from.
        if let dir = sourceDir(showPath: showPath) { payload.set("source_dir", .string(dir)) }
        if let far { payload.set("remote_show", .string(far)) }
        guard !cues.isEmpty, let text = try? payload.text() else { return false }
        pasteboard.clearContents()
        return pasteboard.setString(text, forType: pasteType)
    }

    /// Copy, then delete (a running cue stops, as for Delete).
    func cutSelection(of cues: [ModelID]? = nil) async {
        let cues = cues ?? cueList?.selectedIDs()
        guard await beginInList() != nil else { return }
        let nodes = Self.topLevel(selectedNodes(of: cues))
        guard writePasteboard(nodes) else { return }
        await deleteSelection(of: cues)
    }

    /// Pastes after `cues` (nil: the selection; see `insertion`) as one undo step, with fresh ids and
    /// automatic numbers.
    func paste(after cues: [ModelID]? = nil, in asked: ModelID? = nil) async {
        let cues = cues ?? cueList?.selectedIDs()
        let tile = cueList?.cartGrid.chosenEmpty
        guard let list = await beginInList(asked) else { return }
        guard let text = pasteboard.string(forType: Self.pasteType), var clipboard = Self.decodeClipboard(text) else {
            return NSSound.beep()
        }
        if Self.isForeignFiles(text, in: store) { return notify(loc("collab.paste.files")) }
        let place: (parent: ModelID?, index: Int)
        if cueList?.showsCart == true {
            // A cart pastes at its end, the first cue on the empty tile chosen (else its own tile if free,
            // else the first free one, as the engine places it); the others on the first free tiles.
            place = (nil, cueList?.roots.count ?? 0)
            clipboard = Self.cartPaste(clipboard, onto: tile)
        } else {
            place = Self.insertion(selected: selectedNodes(of: cues), roots: cueList?.roots ?? [])
        }
        await sendPaste(of: clipboard, sourceDir: Self.clipboardSourceDir(text), to: place, in: list)
    }

    /// Sends a paste of `cues` to `place` of `list` and selects what it added.
    private func sendPaste(
        of cues: [JSONValue], sourceDir: String?, to place: (parent: ModelID?, index: Int), in list: ModelID
    ) async {
        let at = Command.position(list: list, parent: place.parent, index: place.index)
        let command = Command.pasteClipboard(at: at, cues: cues, sourceDir: sourceDir)
        guard ((try? command.json.text())?.utf8.count ?? 0) <= Self.maxEditBytes else {
            return notify(loc("edit.error.tooMuchToCopy"))
        }
        guard report(await store.send(command: command)) else { return }
        // The engine made the ids; the cues it added are the ones now at the place pasted to (its
        // `model_changed` arrives before the result).
        selectAnswered(in: list) {
            Array((children(of: place.parent, in: list) ?? []).dropFirst(place.index).prefix(cues.count))
        }
    }

    /// Cues dropped with Option held: copies of those of `ids` still in the list, as they are now and in list
    /// order, go before child `index` of `parent` in the list they were dropped on (`asked`), as a paste of them
    /// would put them there. The pasteboard is left as it is.
    func copy(_ ids: [ModelID], to parent: ModelID?, at index: Int, in asked: ModelID?) async {
        // Ending what was typed waits for the engine, and the list can change meanwhile.
        let anchor = asked.flatMap { children(of: parent, in: $0) }?.dropFirst(max(0, index)).first
        guard let list = await beginInList(asked), let cueList, let siblings = children(of: parent, in: list) else {
            return
        }
        let cues = Self.inListOrder(Set(ids), in: cueList.roots).map(Self.fullJSON)
        guard !cues.isEmpty else { return }
        let index = anchor.map { siblings.firstIndex(of: $0) ?? min(index, siblings.count) } ?? siblings.count
        await sendPaste(
            of: cues, sourceDir: Self.sourceDir(showPath: store.document?.path), to: (parent, index), in: list)
    }

    /// The cues of `ids` under `nodes`, in list order; one inside another of them goes with it.
    private static func inListOrder(_ ids: Set<ModelID>, in nodes: [CueNode]) -> [CueNode] {
        nodes.flatMap { ids.contains($0.id) ? [$0] : inListOrder(ids, in: $0.children) }
    }

    /// Copied cues as a paste into a cart lays them out: the first on `tile` when one is chosen, the others
    /// with no tile of their own, so the engine puts them on the first free tiles in order.
    static func cartPaste(_ cues: [JSONValue], onto tile: CartPosition?) -> [JSONValue] {
        guard let tile else { return cues }
        return cues.enumerated().map { n, cue in
            var cue = cue
            if n == 0 { cue.set("cart_position", tile.json) } else { cue.set("cart_position", .null) }
            return cue
        }
    }

    /// A cart's cue to an empty tile of its cart (a drag); the engine refuses a tile another cue holds.
    func moveCartCue(_ id: ModelID, to tile: CartPosition) async {
        guard await begin() else { return }
        _ = report(await store.send(command: .moveCartCue(id, to: tile)))
    }

    // MARK: Paste Cue Properties

    /// The cue Paste Cue Properties copies from: the first cue on the pasteboard (QLab 5, manual
    /// p. 154); nil when the pasteboard holds no cue copied in openLab.
    var clipboardCue: Cue? {
        guard let text = pasteboard.string(forType: Self.pasteType), let first = Self.decodeClipboard(text)?.first
        else { return nil }
        return (try? Cue(json: first))?.typed(store.model?.networkMessageTypes ?? [:])
    }

    /// Sets the `ticked` properties of `source` on `cues` (those still in the show) as one undo step.
    /// A cue that cannot take a property is left as it is. Playing cues take the new values at once,
    /// as any edit of them does (a level is heard changing).
    func pasteProperties(_ ticked: Set<PasteProperty>, from source: Cue, onto cues: [ModelID]) async {
        guard await begin(), let model = store.model else { return }
        let targets = cues.compactMap { model.cue($0) }
        guard
            let command = Command.transaction(
                PasteProperty.commands(ticked, from: source, to: targets, media: store.mediaDurations, model: model))
        else {
            return
        }
        _ = report(await store.send(command: command))
    }

    // MARK: Delete numbers

    /// Clears the number of every selected cue (QLab: Tools > Delete Numbers of Selected Cues, Cmd-D).
    func deleteNumbers(of cues: [ModelID]? = nil) async {
        let cues = cues ?? cueList?.selectedIDs()
        guard await beginInList() != nil else { return }
        let ids = selectedNodes(of: cues).filter { $0.cue.number != nil }.map(\.id)
        guard !ids.isEmpty else { return }
        _ = report(await store.send(command: .clearNumbers(ids)))
    }
}
