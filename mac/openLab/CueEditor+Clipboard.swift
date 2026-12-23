// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Finder drops, copy / cut / paste and Delete Numbers. Same rules as `CueEditor`: refuse in
/// Show Mode, commit the inspector first, one transaction per gesture.
extension CueEditor {
    static let pasteType = NSPasteboard.PasteboardType("dev.openlab.cue-data")
    /// What the engine's decoder reads (WAV, AIFF, FLAC, MP3, AAC, OGG).
    static let audioExtensions: Set<String> = ["wav", "aif", "aiff", "flac", "mp3", "aac", "m4a", "ogg"]
    /// What a Video cue plays: movies (QuickTime and MPEG-4 containers) and stills (PNG, JPEG, TIFF).
    /// The engine's probe says which codecs inside them it can show.
    static let videoExtensions: Set<String> = ["mov", "mp4", "m4v", "png", "jpg", "jpeg", "tif", "tiff"]

    // MARK: Pure rules

    /// The kind of cue a file makes: Audio for a sound file, Video for a movie or still; nil for a
    /// folder (even `Stems.wav`), a non-file URL or any other file.
    static func cueKind(forFile url: URL) -> NewCueKind? {
        var isDir: ObjCBool = false
        guard url.isFileURL,
            !(FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir) && isDir.boolValue)
        else { return nil }
        let ext = url.pathExtension.lowercased()
        if audioExtensions.contains(ext) { return .audio }
        if videoExtensions.contains(ext) { return .video }
        return nil
    }

    /// The dropped files when every one makes a cue; nil when any is a folder or other kind.
    static func mediaFiles(_ urls: [URL]) -> [URL]? {
        guard !urls.isEmpty, urls.allSatisfy({ cueKind(forFile: $0) != nil }) else { return nil }
        return urls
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

    /// The plain files of a mixed drop that make a cue (`cueKind(forFile:)`); folders and other
    /// files are skipped.
    static func mediaExtensionFiles(_ urls: [URL]) -> [URL] { urls.filter { cueKind(forFile: $0) != nil } }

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

    /// One cue per file, in drop order, at child `index` of `parent`; one undo step. A sound file
    /// makes an Audio cue, a movie or still a Video cue on the workspace's first stage.
    @discardableResult
    func addFiles(_ urls: [URL], parent: ModelID?, index: Int, skipped: Int = 0, tile: CartPosition? = nil) async
        -> [ModelID]
    {
        if store.refusesFiles() { return [] }
        // The inspector commit below can take a while and the list can change meanwhile: remember the cue
        // the drop landed before and find its place again afterwards.
        let anchor = children(of: parent).dropFirst(max(0, index)).first?.id
        guard let list = await beginInList() else { return [] }
        let siblings = children(of: parent)
        if let parent, cueList?.node(parent) == nil { return [] }
        let index = anchor.flatMap { a in siblings.firstIndex { $0.id == a } } ?? siblings.count
        guard let files = Self.mediaFiles(urls) else {
            notify(loc("edit.error.dropNotMedia"))
            return []
        }
        var ids: [ModelID] = []
        var commands: [Command] = []
        for (n, url) in files.enumerated() {
            let id = ModelID(UUID().uuidString.lowercased())
            guard let made = Self.cueKind(forFile: url),
                var cue = made.cueJSON(
                    id: id, patch: store.model?.patches.first, stage: store.model?.stages.first?.id,
                    model: store.model),
                var kind = cue["kind"]
            else {
                notify(loc("edit.error.noPatch"))
                return []
            }
            kind.set("media", .string(Self.mediaPath(url)))
            cue.set("kind", kind)
            // In a cart the first file takes the tile it was dropped on, the others the first free ones.
            if n == 0, let tile { cue.set("cart_position", tile.json) }
            // The template's name, if it has one; else none, so the cue follows its file and a renamed file shows at once.
            commands.append(.addCue(cue, list: list, parent: parent, index: index + n))
            ids.append(id)
        }
        guard let command = Command.transaction(commands), report(await store.send(command: command)) else {
            return []
        }
        selectAnswered(in: list) { ids }
        // Say what a mixed drop left out, so the operator does not think a file was lost.
        if skipped > 0 {
            notify(String(format: loc(skipped == 1 ? "edit.drop.skipped.one" : "edit.drop.skipped"), skipped))
        }
        return ids
    }

    private func children(of parent: ModelID?) -> [CueNode] {
        parent.flatMap { cueList?.node($0) }?.children ?? cueList?.roots ?? []
    }

    /// A file dropped on (or chosen for) an Audio or Video cue replaces its file; a running cue is
    /// left alone, and a file of the other kind is refused (a sound cannot be a Video cue's picture).
    func replaceFile(of id: ModelID, with url: URL) async {
        if store.refusesFiles() { return }
        guard await begin() else { return }
        guard let made = Self.cueKind(forFile: url) else { return notify(loc("edit.error.dropNotMedia")) }
        guard let node = cueList?.node(id), node.cue.takesFile else { return }
        guard made.wireType == node.cue.kindType else {
            return notify(loc(made == .audio ? "edit.error.notAPicture" : "edit.error.notASound"))
        }
        if isBusy(node) { return notify(loc("edit.error.replaceBusy")) }
        // The file alone: the cue's other settings are the engine's, not this copy of them.
        _ = report(await store.send(command: .setProperty(id, .media(Self.mediaPath(url)))))
    }

    // MARK: Copy, cut, paste

    /// Puts `cues` (nil: the selection), with their children, on the pasteboard.
    @discardableResult
    func copySelection(of cues: [ModelID]? = nil) async -> Bool {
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
        guard await beginInList() != nil else { return }
        let nodes = Self.topLevel(selectedNodes(of: cues))
        guard writePasteboard(nodes) else { return }
        await deleteSelection(of: cues)
    }

    /// Pastes after `cues` (nil: the selection; see `insertion`) as one undo step, with fresh ids and
    /// automatic numbers.
    func paste(after cues: [ModelID]? = nil) async {
        guard let list = await beginInList() else { return }
        guard let text = pasteboard.string(forType: Self.pasteType), var clipboard = Self.decodeClipboard(text) else {
            return NSSound.beep()
        }
        if Self.isForeignFiles(text, in: store) { return notify(loc("collab.paste.files")) }
        let place: (parent: ModelID?, index: Int)
        if cueList?.showsCart == true {
            // A cart pastes at its end, the first cue on the empty tile chosen (else its own tile if free,
            // else the first free one, as the engine places it); the others on the first free tiles.
            place = (nil, cueList?.roots.count ?? 0)
            clipboard = Self.cartPaste(clipboard, onto: cueList?.cartGrid.chosenEmpty)
        } else {
            place = Self.insertion(selected: selectedNodes(of: cues), roots: cueList?.roots ?? [])
        }
        let at = Command.position(list: list, parent: place.parent, index: place.index)
        guard
            report(
                await store.send(
                    command: .pasteClipboard(at: at, cues: clipboard, sourceDir: Self.clipboardSourceDir(text))))
        else { return }
        // The engine made the ids; the cues it added are the ones now at the place pasted to (its
        // `model_changed` arrives before the result).
        selectAnswered(in: list) {
            children(of: place.parent).dropFirst(place.index).prefix(clipboard.count).map(\.id)
        }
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
        return try? Cue(json: first)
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
        guard await beginInList() != nil else { return }
        let ids = selectedNodes(of: cues).filter { $0.cue.number != nil }.map(\.id)
        guard !ids.isEmpty else { return }
        _ = report(await store.send(command: .clearNumbers(ids)))
    }
}
