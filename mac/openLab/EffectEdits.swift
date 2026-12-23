// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

/// The edits of cues' effects, from the inspector's tabs and the effect windows of one workspace: sends
/// each, and holds the ones the engine has not answered, so every view shows a cue's effects as they were
/// last set and a drag never springs back.
@MainActor
final class EffectEdits {
    let store: WorkspaceStore
    /// A cue's effects as shown changed other than by the model: an edit sent, answered or refused.
    let changed = PassthroughSubject<ModelID, Never>()
    /// The words of a refused or failed edit.
    var onRefused: ((ModelID, String) -> Void)?
    private struct Waiting {
        let number: Int
        let cue: ModelID
        let medium: EffectMedium
        let edit: EffectEdit
    }
    private var waiting: [Waiting] = []
    private var inFlight: [Int: Task<Void, Never>] = [:]
    private var sent = 0
    /// Edits refused so far, so a caller that waits for the answers knows whether one was.
    private(set) var refusals = 0
    /// Template types whose first edit, which also stores the template, is not answered yet.
    private var templateSetups = Set<String>()

    init(store: WorkspaceStore) { self.store = store }

    /// The cue `id`, or the template a Cue Templates page shows under it.
    func cue(_ id: ModelID) -> Cue? {
        if let cue = store.model?.cue(id) { return cue }
        guard let kind = templateKind(id), let model = store.model else { return nil }
        return CueTemplates.shown(kind, in: model)
    }

    private func templateKind(_ id: ModelID) -> String? {
        CueTemplates.order.map(\.wireType).first { CueTemplates.id(for: $0) == id }
    }

    /// The effects of `cue` (its sound's, or its picture's) with every unanswered edit made to them.
    func effects(of cue: ModelID, _ medium: EffectMedium = .sound) -> [CueEffect] {
        waiting.filter { $0.cue == cue && $0.medium == medium }
            .reduce(CueEffect.list(of: self.cue(cue), medium)) { $1.edit.applied(to: $0) }
    }

    /// Sends `edits` to the effects of `cue`. Every edit with the same `gesture` is one undo step. Nothing is
    /// sent in Show Mode, in another computer's show that this one may not edit, or for a cue that has gone.
    func send(_ edits: [EffectEdit], to cue: ModelID, in medium: EffectMedium = .sound, gesture: String? = nil) {
        guard !store.showMode, store.editRefusal == nil, self.cue(cue) != nil else { return }
        for edit in edits { send(edit, to: cue, medium, gesture: gesture) }
        if !edits.isEmpty { changed.send(cue) }
    }

    /// Sets `values` of `shown`, an effect of `cue`'s: only those that differ from what it has, in one undo step.
    /// On a Fade that has no entry for the effect yet, the first change adds one that carries it. False: nothing
    /// differed.
    @discardableResult
    func set(
        _ values: [(key: String, value: JSONValue)], of shown: FadeEffect, in medium: EffectMedium = .sound,
        cue: ModelID, gesture: String?
    ) -> Bool {
        guard let spec = store.effects?.spec(shown.entry.kind) else { return false }
        let new = values.filter { value in
            guard let param = spec.param(value.key) else { return false }
            if case .bool(let on) = value.value { return shown.entry.isTicked(param) != on }
            return value.value.doubleValue != shown.entry.number(param)
        }
        guard !new.isEmpty else { return false }
        // Several values of one change share a key too, so they are one undo step.
        let key = gesture ?? (new.count > 1 ? Self.gesture(cue, shown.entry.id) : nil)
        if shown.isStored {
            send(new.map { .setParam(shown.entry.id, key: $0.key, $0.value) }, to: cue, in: medium, gesture: key)
        } else {
            var entry = shown.entry
            for value in new { entry.set(value.key, value.value) }
            send([.add(entry, at: effects(of: cue, medium).count)], to: cue, in: medium, gesture: key)
        }
        return true
    }

    private func send(_ edit: EffectEdit, to cue: ModelID, _ medium: EffectMedium, gesture: String?) {
        sent += 1
        let number = sent
        waiting.append(Waiting(number: number, cue: cue, medium: medium, edit: edit))
        let command = Command(
            .object([
                "type": .string("set_cue_property"), "id": .string(cue.raw), "property": edit.property(in: medium),
            ]))
        let kind = store.model?.cue(cue) == nil ? templateKind(cue) : nil
        inFlight[number] = Task { [weak self] in
            guard let self else { return }
            let outcome = await store.send(command: templated(command, kind: kind), coalesce: gesture)
            if let kind { templateSetups.remove(kind) }
            // Answered: the model holds the edit already, or the engine refused it.
            waiting.removeAll { $0.number == number }
            inFlight[number] = nil
            if case .failure(let error) = outcome {
                refusals += 1
                if case .engine = error {
                    onRefused?(cue, String(format: loc("inspector.refused"), FailureText.editReason(error)))
                } else {
                    onRefused?(cue, loc("inspector.failed"))
                }
            }
            changed.send(cue)
        }
    }

    /// `command` as an edit of the template of `kind`: the first one also stores the template.
    private func templated(_ command: Command, kind: String?) -> Command {
        guard let kind, let model = store.model else { return command }
        let setsUp = !templateSetups.contains(kind) && CueTemplates.stored(kind, in: model) == nil
        if setsUp { templateSetups.insert(kind) }
        return CueTemplates.rewrite(command, wireType: kind, model: model, setUp: setsUp)
    }

    /// Waits until the engine has answered every edit sent; false when it refused one meanwhile.
    func settle() async -> Bool {
        let before = refusals
        while let task = inFlight.values.first { await task.value }
        return refusals == before
    }

    private static var gestures = 0
    /// A key for one drag's edits, of no other drag, launch or client.
    static func gesture(_ cue: ModelID, _ effect: String) -> String {
        gestures += 1
        return "effect:\(cue.raw):\(effect):\(InspectorViewController.launchToken):\(gestures)"
    }
}
