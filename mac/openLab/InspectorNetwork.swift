// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

extension InspectorViewController {
    /// The fade choices, by their stored `fade_type`.
    static let networkFadeTypes = ["none", "fade_1d", "fade_2d"]
    /// The send rates the pop-up offers (QLab 5, manual p. 367: several, from 1 to 120 a second). A
    /// cue set to another rate (by OSC) shows it as one more item.
    static let networkRates = [1, 2, 5, 10, 15, 20, 24, 25, 30, 48, 50, 60, 100, 120]

    /// The Settings tab of a Network cue (CT-30; QLab 5, manual pp. 366-367): the patch it sends to,
    /// how it sends over its duration (once, again and again, or with faded values) and at what rate,
    /// its duration, a Send button that sends the message now, and the message as one line of text.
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
        func small(_ key: String) -> NSTextField {
            let label = NSTextField(labelWithString: loc(key))
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
            label.setContentHuggingPriority(.required, for: .horizontal)
            return label
        }
        networkFadePopup.setAX("inspector-network-fade")
        networkFadePopup.target = self
        networkFadePopup.action = #selector(networkFadeChosen)
        networkFadePopup.menu?.removeAllItems()
        for key in ["inspector.network.noFade", "inspector.network.fade1d", "inspector.network.fade2d"] {
            networkFadePopup.menu?.addItem(NSMenuItem(title: loc(key), action: nil, keyEquivalent: ""))
        }
        networkRatePopup.setAX("inspector-network-rate")
        networkRatePopup.target = self
        networkRatePopup.action = #selector(networkRateChosen)
        for popup in [networkFadePopup, networkRatePopup] {
            popup.controlSize = .small
            popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            popup.setContentHuggingPriority(.required, for: .horizontal)
        }
        networkDurationField.widthAnchor.constraint(equalToConstant: 80).isActive = true
        // The duration sits at the row's end beside Send, the fade and rate after the patch (QLab's row).
        let gap = NSView()
        gap.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let patchRow = NSStackView(views: [
            patchLabel, networkPatchPopup, small("inspector.network.fade"), networkFadePopup,
            small("inspector.network.at"), networkRatePopup, gap, small("cuelist.col.duration"),
            networkDurationField, networkSendButton,
        ])
        patchRow.spacing = 6
        patchRow.alignment = .firstBaseline
        patchRow.distribution = .fill
        networkPatchPopup.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        networkTokenHint.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        networkTokenHint.textColor = .secondaryLabelColor
        networkTokenHint.setAX("inspector-network-token-hint")
        networkTokenHint.isHidden = true
        let content = column([patchRow, networkMessageField, networkTokenHint], nil)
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

    /// The fade and rate of `cues` (one, or a selection of Network cues): mixed where they differ.
    /// The first choice reads Resend once a cue has a duration, No Fade without one, and the rate
    /// counts only while there is a duration to send over (QLab 5, manual p. 367).
    func renderNetworkSend(_ cues: [Cue]) {
        let kinds = cues.filter { $0.kindType == "network" }.compactMap { $0.raw["kind"] }
        guard !kinds.isEmpty else { return }
        let timed = kinds.allSatisfy { ($0["duration"]?.doubleValue ?? 0) > 0 }
        networkFadePopup.item(at: 0)?.title = loc(timed ? "inspector.network.resend" : "inspector.network.noFade")
        showChoice(networkFadePopup, Self.networkFadeTypes, kinds.map { $0["fade_type"]?.stringValue ?? "none" })
        let rates = kinds.map { Int($0["fps"]?.doubleValue ?? 30) }
        let items = Set(Self.networkRates + rates.filter { (1...120).contains($0) }).sorted()
        if items != networkRateItems {
            networkRateItems = items
            networkRatePopup.menu?.removeAllItems()
            for rate in items {
                let title = String(format: loc("inspector.network.rate"), rate)
                networkRatePopup.menu?.addItem(NSMenuItem(title: title, action: nil, keyEquivalent: ""))
            }
        }
        showChoice(networkRatePopup, items.map(String.init), rates.map(String.init))
        networkRatePopup.isEnabled = timed && !isLocked
        let hint = Self.networkTokenHint(kinds)
        networkTokenHint.stringValue = hint ?? ""
        networkTokenHint.isHidden = hint == nil
    }

    /// The help line for cues whose fade has nowhere to put its values: a 1D fade needs `#v#` in the message,
    /// a 2D fade `#x#` and `#y#` (QLab 5, manual pp. 366-367). Nil when every cue's message has its tokens.
    static func networkTokenHint(_ kinds: [JSONValue]) -> String? {
        let lacking = kinds.compactMap { kind -> String? in
            let message = NetworkMessage.format(
                address: kind["address"]?.stringValue ?? "", args: kind["args"]?.arrayValue ?? [])
            switch kind["fade_type"]?.stringValue {
            case "fade_1d": return message.contains("#v#") ? nil : "inspector.network.tokenHint1d"
            case "fade_2d":
                return message.contains("#x#") && message.contains("#y#") ? nil : "inspector.network.tokenHint2d"
            default: return nil
            }
        }
        return lacking.first.map { loc($0) }
    }

    @objc func networkFadeChosen() {
        let i = networkFadePopup.indexOfSelectedItem
        guard Self.networkFadeTypes.indices.contains(i) else { return }
        let fade = Self.networkFadeTypes[i]
        sendKindEach(
            { cue, kind in
                guard cue.kindType == "network" else { return kind }
                var kind = kind
                kind["fade_type"] = .string(fade)
                return kind
            }, key: "fade_type")
    }

    @objc func networkRateChosen() {
        let i = networkRatePopup.indexOfSelectedItem
        guard networkRateItems.indices.contains(i) else { return }
        let rate = networkRateItems[i]
        sendKindEach(
            { cue, kind in
                guard cue.kindType == "network" else { return kind }
                var kind = kind
                kind["fps"] = .int(Int64(rate))
                return kind
            }, key: "fps")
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
