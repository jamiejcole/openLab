// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Cue-list features that act on groups and on how cues relate: expand and collapse every group (the `>`
/// and `<` keys), Tools > Highlight Related Cues, and Tools > Shuffle Order of Cues in Group.
extension CueListViewController {
    // MARK: Expand and collapse all groups

    /// Opens (`open`) or closes every group of the list at every depth: no cell is edited, the playhead and
    /// the engine are not told (viewing, so Show Mode keeps it). A selected cue hidden by a closed group
    /// leaves the selection on the outermost group around it; the rows are scrolled to keep the selection
    /// in view.
    func setAllGroups(open: Bool) {
        let selected = selectedIDs()
        restoringSelection = true
        defer { restoringSelection = false }
        for root in roots where root.isGroup {
            if open {
                outlineView.expandItem(root, expandChildren: true)
            } else {
                outlineView.collapseItem(root, collapseChildren: true)
            }
        }
        let keep = selected.compactMap { id -> ModelID? in
            guard var node = nodes[id] else { return nil }
            while outlineView.row(forItem: node) < 0, let up = node.parent { node = up }
            return node.id
        }
        outlineView.selectRowIndexes(
            IndexSet(keep.compactMap { nodes[$0] }.map { outlineView.row(forItem: $0) }.filter { $0 >= 0 }),
            byExtendingSelection: false)
        if let row = outlineView.selectedRowIndexes.first { outlineView.scrollRowToVisible(row) }
        // The inspector shows the cue highlighted; the playhead stays, as the selection was not the operator's.
        if selectedIDs() != selected { onSelectionChange?(selectedIDs()) }
    }

    // MARK: Highlight related cues

    private static func highlightKey(_ workspace: ModelID) -> String { "highlightRelatedCues.\(workspace.raw)" }

    /// Reads the workspace's choice once, when its cues first arrive.
    func loadHighlightRelated() {
        guard !highlightLoaded, let workspace = store.model?.id else { return }
        highlightLoaded = true
        highlightRelated = UserDefaults.standard.bool(forKey: Self.highlightKey(workspace))
    }

    /// Tools > Highlight Related Cues: flips the choice for this workspace and keeps it for the next launch.
    func toggleHighlightRelated() {
        highlightRelated.toggle()
        if let workspace = store.model?.id {
            UserDefaults.standard.set(highlightRelated, forKey: Self.highlightKey(workspace))
        }
    }

    /// The cues the selected ones target, and those that target them, drawn grey while the choice is on.
    /// Hidden rows have no view, so a target inside a closed group is not tinted.
    func refreshRelated() {
        var related: Set<ModelID> = []
        if highlightRelated {
            let selected = Set(selectedIDs())
            for id in selected {
                if let target = nodes[id]?.targetID, nodes[target] != nil { related.insert(target) }
                related.formUnion(targeters[id] ?? [])
            }
            related.subtract(selected)
        }
        guard related != relatedIDs else { return }
        relatedIDs = related
        outlineView.enumerateAvailableRowViews { view, row in
            guard let view = view as? CueRowView, let node = outlineView.item(atRow: row) as? CueNode else { return }
            view.isRelated = related.contains(node.id)
        }
    }

    /// Find's matches, drawn yellow (the colour QLab gives Find, told from the grey of related cues); empty
    /// when the bar closes.
    func setFound(_ ids: [ModelID]) {
        let found = Set(ids)
        guard found != foundIDs else { return }
        foundIDs = found
        outlineView.enumerateAvailableRowViews { view, row in
            guard let view = view as? CueRowView, let node = outlineView.item(atRow: row) as? CueNode else { return }
            view.isFound = found.contains(node.id)
        }
    }

    // MARK: Shuffle a Playlist group

    /// The one selected cue when it is a Playlist group, for Tools > Shuffle Order of Cues in Group.
    var selectedPlaylist: CueNode? {
        let ids = selectedIDs()
        guard ids.count == 1, let node = nodes[ids[0]], node.isGroup,
            node.cue.raw["kind"]?["mode"]?["type"]?.stringValue == "playlist"
        else { return nil }
        return node
    }
}
