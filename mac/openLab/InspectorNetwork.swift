// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

extension InspectorViewController {
    /// The fade choices, by their stored `fade_type`.
    static let networkFadeTypes = ["none", "fade_1d", "fade_2d"]
    /// The send rates the pop-up offers, QLab 5's. A cue set to another rate (by OSC) shows it as one
    /// more item.
    static let networkRates = [1, 10, 20, 30, 60, 100, 120]

    /// The Settings tab of a Network cue (CT-30; QLab 5, manual pp. 366-367): the patch it sends to,
    /// how it sends over its duration (once, again and again, or with faded values) and at what rate,
    /// its duration, a Send button that sends the message now, and the message as one line of text.
    func networkTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        networkPatchPopup.setAX("inspector-network-patch")
        networkPatchPopup.target = self
        networkPatchPopup.action = #selector(networkPatchChosen)
        networkPatchPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 60).isActive = true
        networkFade.numberPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 60).isActive = true
        networkMessageField.placeholderString = loc("inspector.network.messageHint")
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
        networkFade.numberPopup.target = self
        networkFade.numberPopup.action = #selector(networkNumberTypeChosen)
        for popup in [networkFadePopup, networkRatePopup, networkFade.numberPopup] {
            popup.controlSize = .small
            popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            popup.setContentHuggingPriority(.required, for: .horizontal)
        }
        networkDurationField.widthAnchor.constraint(equalToConstant: 80).isActive = true
        let patchRow = NSStackView(views: [
            patchLabel, networkPatchPopup, small("inspector.network.fade"), networkFadePopup,
            small("inspector.network.at"), networkRatePopup, networkFade.numberLabel, networkFade.numberPopup,
            small("cuelist.col.duration"),
            networkDurationField, networkSendButton,
        ])
        patchRow.spacing = 6
        patchRow.alignment = .firstBaseline
        patchRow.distribution = .fill
        // The destination takes the room the row has to spare, as QLab's. The number type keeps its place
        // while there is no fade, so choosing one moves nothing. In a narrow window these two give way.
        patchRow.detachesHiddenViews = false
        networkPatchPopup.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        for popup in [networkPatchPopup, networkFade.numberPopup] {
            popup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(240), for: .horizontal)
        }
        networkFade.numberLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        networkFade.numberLabel.textColor = .secondaryLabelColor
        networkFade.numberLabel.setContentHuggingPriority(.required, for: .horizontal)
        networkTokenHint.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        networkTokenHint.maximumNumberOfLines = 2
        networkTokenHint.setAX("inspector-network-token-hint")
        networkFade.previewButton.target = self
        networkFade.previewButton.action = #selector(networkPreviewClicked)
        networkFade.onCurve = { [weak self] edit in self?.sendNetworkCurve(edit) }
        networkFade.onPath = { [weak self] parts, coalesce in self?.sendNetworkPath(parts, coalesce: coalesce) }
        networkFade.path.onRefuse = { [weak self] message in self?.showRefusal(message) }
        networkFade.onHold = { [weak self] on in self?.gestureHold(on) }
        networkFade.layOut(top: patchRow, message: networkMessageField, hint: networkTokenHint)
        let item = NSTabViewItem(identifier: "network")
        item.label = loc("inspector.tab.network")
        item.view = networkFade.view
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
        let shown = cues.filter { $0.kindType == "network" }
        let kinds = shown.compactMap { $0.raw["kind"] }
        guard !kinds.isEmpty else { return }
        // Text and hex go out once: nothing about a fade or a length applies.
        let osc = shown.allSatisfy { $0.sends == .osc }
        let timed = osc && kinds.allSatisfy { ($0["duration"]?.doubleValue ?? 0) > 0 }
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
        networkFadePopup.isEnabled = osc && !isLocked
        networkRatePopup.isEnabled = timed && !isLocked
        let lacking = Self.networkHintLacking(shown)
        let alike = Set(shown.map { [$0.sends.rawValue, $0.raw["kind"]?["fade_type"]?.stringValue ?? ""] }).count == 1
        // Why a text or hex message cannot be sent, in the engine's words.
        let refused = shown.lazy.compactMap { [store] cue in
            // On an OSC patch again, the last fault may stand a moment longer.
            cue.sends == .osc ? nil : store.problems[cue.id]?.first { $0.type == "network_text_invalid" }
        }.first
        networkTokenHint.stringValue =
            refused.map { ProblemText.problem($0, label: { _ in "" }) }
            ?? loc(lacking ?? Self.networkHint(alike ? shown.first : nil))
        networkTokenHint.textColor = lacking == nil && refused == nil ? .secondaryLabelColor : MarkColour.caution
        renderNetworkFade(shown)
    }

    /// The help line for `cue`'s patch and fade: what to type in the message.
    static func networkHint(_ cue: Cue?) -> String {
        switch cue?.sends {
        case .text: return "inspector.network.hintText"
        case .hex: return "inspector.network.hintHex"
        case .osc, nil: break
        }
        switch cue?.raw["kind"]?["fade_type"]?.stringValue {
        case "fade_1d": return "inspector.network.tokenHint1d"
        case "fade_2d": return "inspector.network.tokenHint2d"
        default: return "inspector.network.hint"
        }
    }

    /// The help line of the first of `cues` whose message cannot be sent as it is: it has no address, or
    /// its fade has nowhere to put its values (a 1D fade needs `#v#` in the message, a 2D fade `#x#` and
    /// `#y#`; QLab 5, manual pp. 366-368). Nil when every cue's message has what it needs; a text or hex
    /// message's fault is the engine's to name.
    static func networkHintLacking(_ cues: [Cue]) -> String? {
        cues.first { cue in
            guard cue.sends == .osc, let kind = cue.raw["kind"] else { return false }
            guard kind["address"]?.stringValue?.hasPrefix("/") == true else { return true }
            let message = NetworkMessage.format(
                address: kind["address"]?.stringValue ?? "", args: kind["args"]?.arrayValue ?? [])
            switch kind["fade_type"]?.stringValue {
            case "fade_1d": return !message.contains("#v#")
            case "fade_2d": return !message.contains("#x#") || !message.contains("#y#")
            default: return false
            }
        }.map { networkHint($0) }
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
        onSend?(.preview(cue: id, audition: store.alwaysAudition)) { [weak self] in
            guard let self, await commitPendingEdits() else { return false }
            return !isLocked
        }
    }
}
