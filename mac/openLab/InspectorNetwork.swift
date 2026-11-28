// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

extension InspectorViewController {
    /// The Settings tab of a Network cue (CT-30; QLab 5, manual p. 366): the patch it sends to, its
    /// message as one line of text, and a Send button that sends the message now.
    func networkTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        networkPatchPopup.setAX("inspector-network-patch")
        networkPatchPopup.target = self
        networkPatchPopup.action = #selector(networkPatchChosen)
        networkPatchPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 160).isActive = true
        networkMessageField.placeholderString = loc("inspector.network.messageHint")
        networkMessageField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        networkMessageField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        networkSendButton.setAX("inspector-network-send")
        networkSendButton.target = self
        networkSendButton.action = #selector(networkSendClicked)
        networkSendButton.setContentHuggingPriority(.required, for: .horizontal)
        // The message is an area over the tab's whole width, as QLab's is; Return still ends the edit.
        networkMessageField.cell?.wraps = true
        networkMessageField.cell?.isScrollable = false
        networkMessageField.lineBreakMode = .byWordWrapping
        networkMessageField.usesSingleLineMode = false
        networkMessageField.maximumNumberOfLines = 0
        networkMessageField.cell?.usesSingleLineMode = false
        networkMessageField.alignment = .left
        networkMessageField.heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
        let patchLabel = NSTextField(labelWithString: loc("inspector.network.patch"))
        patchLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        patchLabel.textColor = .secondaryLabelColor
        let patchRow = NSStackView(views: [patchLabel, networkPatchPopup, networkSendButton])
        patchRow.spacing = 6
        patchRow.distribution = .fill
        networkPatchPopup.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let content = column([patchRow, networkMessageField], nil)
        content.edgeInsets = NSEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)
        for v in content.arrangedSubviews {
            v.widthAnchor.constraint(equalTo: content.widthAnchor, constant: -24).isActive = true
        }
        let item = NSTabViewItem(identifier: "network")
        item.label = loc("inspector.tab.network")
        // The tab view sizes its item's view by frame; a stack view given that frame keeps its own fitted
        // width until the next resize, so the area sat small. A plain container takes the frame and
        // the stack is pinned to its edges.
        let container = NSView()
        content.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            content.topAnchor.constraint(equalTo: container.topAnchor),
            // Pinned at the bottom too: the message area takes the tab's height under the patch row, as QLab's.
            content.bottomAnchor.constraint(equalTo: container.bottomAnchor),
        ])
        item.view = container
        return item
    }

    /// The destination pop-up follows the model: every network destination, then "no destination",
    /// and a destination the cue names that the workspace no longer has as a last item, chosen, so
    /// the tab shows what its problem says. Rebuilt only when the list changes, so an open menu is
    /// not disturbed.
    func renderNetwork(_ cue: Cue, model: WorkspaceModel) {
        guard cue.kindType == "network" else { return }
        let patches = model.networkPatches
        let destination = cue.raw["kind"]?["destination"]?.stringValue
        let gone = destination.map { d in d != ModelID.unpatched.raw && !patches.contains { $0.id.raw == d } } ?? false
        let names = patches.map { $0.raw["name"]?.stringValue ?? "" }
        var ids: [ModelID?] = patches.map { $0.id } + (patches.isEmpty ? [] : [nil]) + [nil]
        // Choosing the gone item again sends nothing: it stands for the cue's own value.
        if gone, let destination { ids += [nil, ModelID(destination)] }
        if ids != networkPatchIDs || names != networkPatchNames {
            networkPatchIDs = ids
            networkPatchNames = names
            networkPatchPopup.menu?.removeAllItems()
            for name in names {
                networkPatchPopup.menu?.addItem(NSMenuItem(title: name, action: nil, keyEquivalent: ""))
            }
            if !patches.isEmpty { networkPatchPopup.menu?.addItem(.separator()) }
            networkPatchPopup.menu?.addItem(
                NSMenuItem(title: loc("inspector.network.unpatched"), action: nil, keyEquivalent: ""))
            if gone {
                networkPatchPopup.menu?.addItem(.separator())
                networkPatchPopup.menu?.addItem(
                    NSMenuItem(title: loc("inspector.network.gone"), action: nil, keyEquivalent: ""))
            }
        }
        let unpatched = (patches.isEmpty ? 0 : patches.count + 1)
        let chosen = patches.firstIndex { $0.id.raw == destination } ?? (gone ? ids.count - 1 : unpatched)
        if networkPatchPopup.indexOfSelectedItem != chosen { networkPatchPopup.selectItem(at: chosen) }
    }

    @objc func networkPatchChosen() {
        let i = networkPatchPopup.indexOfSelectedItem
        guard networkPatchIDs.indices.contains(i), networkPatchPopup.selectedItem?.isSeparatorItem != true else {
            return
        }
        let id = networkPatchIDs[i] ?? .unpatched
        sendEach(key: "destination") { cue in
            guard cue.kindType == "network", id.raw != (cue.raw["kind"]?["destination"]?.stringValue ?? "") else {
                return nil
            }
            return .setProperty(cue.id, .destination(id))
        }
    }

    /// Sends the message now (the engine's send-now, `preview` on a Network cue). Text typed and not
    /// yet committed goes first, so what is sent is what the field shows; if it cannot be committed
    /// nothing is sent.
    @objc func networkSendClicked() {
        guard !isLocked, let cue, cue.kindType == "network" else { return }
        let id = cue.id
        // The click ends the typing, as Return does, so Space fires GO next (the field would keep
        // the focus and take the space as text otherwise).
        view.window?.makeFirstResponder(nil)
        Task { @MainActor [weak self] in
            guard let self, await commitPendingEdits(), !isLocked else { return }
            onTransport?(.preview(cue: id))
        }
    }
}
