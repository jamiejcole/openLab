// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Cue templates (CUE-10): per cue type, the cue a new cue of that type starts as. They are stored in the
/// workspace's settings (`cue_templates`, docs/file-format.md section 4.2); a type with none starts as the
/// built-in default (`NewCueKind.kindJSON`). The engine keeps them valid; the app builds new cues from them.
enum CueTemplates {
    /// The cue types the Cue Templates page lists, in the order it lists them.
    static let order: [NewCueKind] = [
        .group, .audio, .mic, .video, .text, .fade, .network, .midi, .timecode, .start, .stop, .pause, .load, .reset,
        .devamp,
        .goto, .target, .arm, .disarm, .memo, .wait,
    ]

    /// The id the inspector shows the template of the type `wireType` under: fixed per type, so a selection of
    /// it stays the same selection across edits. No cue has it.
    static func id(for wireType: String) -> ModelID {
        let n = order.firstIndex { $0.wireType == wireType } ?? 0
        return ModelID(String(format: "ffffffff-0000-4000-8000-%012x", n + 1))
    }

    /// The template stored for the type `wireType`, if there is one.
    static func stored(_ wireType: String, in model: WorkspaceModel) -> JSONValue? {
        guard let template = model.settings["cue_templates"]?[wireType], case .object = template else { return nil }
        return template
    }

    /// The template of the type as the inspector shows it: the stored one, or the built-in default a new cue of
    /// the type starts as, under the type's template id. Nil for a type the app does not make, and for one that
    /// cannot be built yet (an Audio cue needs a patch).
    static func shown(_ wireType: String, in model: WorkspaceModel) -> Cue? {
        shownJSON(wireType, in: model).flatMap { try? Cue(json: $0) }?.typed(model.networkMessageTypes)
    }

    /// `shown` as the whole cue the engine reads: a decoded `Cue` keeps a Group's `children` apart from its
    /// `raw`, and the engine refuses a Group kind without them.
    static func shownJSON(_ wireType: String, in model: WorkspaceModel) -> JSONValue? {
        var json: JSONValue
        if let template = stored(wireType, in: model) {
            json = template
        } else {
            guard let kind = NewCueKind.allCases.first(where: { $0.wireType == wireType }),
                let built = kind.cueJSON(
                    id: id(for: wireType), patch: model.patches.first, networkPatch: model.networkPatches.first,
                    stage: model.stages.first?.id)
            else { return nil }
            json = built
        }
        json.set("id", .string(id(for: wireType).raw))
        return json
    }

    /// The whole cue `kind` starts as when the workspace holds a template for it: the template with a new id, no
    /// number, no hotkey, and what the workspace no longer has (its patch, destination, stage, a target cue)
    /// replaced by what a built-in new cue takes or cleared. Nil when there is no template.
    static func newCue(
        from template: JSONValue, kind: NewCueKind, id: ModelID, model: WorkspaceModel?, patch: ModelObject?,
        networkPatch: ModelObject?, stage: ModelID?
    ) -> JSONValue? {
        guard case .object = template, var fields = template["kind"] else { return nil }
        var cue = template
        cue.set("id", .string(id.raw))
        cue.set("number", .null)
        cue.set("triggers", mended(triggers: template["triggers"]))
        let patchIDs = Set(model?.patches.map(\.id.raw) ?? [])
        let networkIDs = Set(model?.networkPatches.map(\.id.raw) ?? [])
        let inputIDs = Set(model?.inputPatches.map(\.id.raw) ?? [])
        let stageIDs = Set(model?.stages.map(\.id.raw) ?? [])
        // A patch the workspace no longer has: the first one, as a new cue takes.
        if let held = fields["patch"]?.stringValue, !patchIDs.contains(held) {
            fields.set("patch", patch.map { .string($0.id.raw) } ?? .null)
        }
        // A Mic cue's input patch likewise.
        if let held = fields["input_patch"]?.stringValue, !inputIDs.contains(held) {
            fields.set("input_patch", model?.inputPatches.first.map { .string($0.id.raw) } ?? .null)
        }
        if let held = fields["destination"]?.stringValue, !networkIDs.contains(held) {
            guard let networkPatch else { return nil }
            fields.set("destination", .string(networkPatch.id.raw))
        }
        if let held = fields["stage"]?.stringValue, !stageIDs.contains(held) {
            fields.set("stage", stage.map { .string($0.raw) } ?? .null)
        }
        // A cue or cue list the template aims at that is gone: no target, as a new cue of the type starts.
        for key in ["target", "new_target"] {
            if let held = fields[key]?.stringValue, model?.targetCue(ModelID(held)) == nil { fields.set(key, .null) }
        }
        cue.set("kind", fields)
        return cue
    }

    /// A new cue has no hotkey: the box unticked beside an empty field.
    private static func mended(triggers: JSONValue?) -> JSONValue {
        var t = triggers ?? .object([:])
        t.set("hotkey", .null)
        t.set("hotkey_enabled", .bool(false))
        return t
    }

    // MARK: Commands

    /// `SetCueTemplate`: the type's template becomes `template`, or the built-in default again (nil).
    static func setCommand(_ wireType: String, _ template: JSONValue?) -> Command {
        Command(
            .object(["type": .string("set_cue_template"), "kind": .string(wireType), "template": template ?? .null]))
    }

    /// What an edit of the shown template is sent as: an edit of the cue the inspector shows (`set_cue_property`
    /// on the template's id) becomes the template's own, and a template not stored yet is first set to the
    /// built-in default the inspector shows, in the same undo step. Anything else goes unchanged.
    /// `setUp` false leaves that first step out: an earlier edit still unanswered already carries it, and a second
    /// copy sent behind it would put the type back to the default over that edit.
    static func rewrite(_ command: Command, wireType: String, model: WorkspaceModel, setUp: Bool = true) -> Command {
        let own = id(for: wireType).raw
        func property(_ json: JSONValue) -> Bool {
            json["type"]?.stringValue == "set_cue_property" && json["id"]?.stringValue == own
        }
        func template(_ json: JSONValue) -> JSONValue {
            .object([
                "type": .string("set_cue_template_property"), "kind": .string(wireType),
                "property": json["property"] ?? .null,
            ])
        }
        var edited = false
        var json = command.json
        if property(json) {
            json = template(json)
            edited = true
        } else if json["type"]?.stringValue == "transaction", let steps = json["commands"]?.arrayValue {
            json.set(
                "commands",
                .array(
                    steps.map { step in
                        guard property(step) else { return step }
                        edited = true
                        return template(step)
                    }))
        }
        guard edited else { return command }
        guard setUp, stored(wireType, in: model) == nil, let first = shownJSON(wireType, in: model) else {
            return Command(json)
        }
        let setup = setCommand(wireType, first).json
        let steps = json["type"]?.stringValue == "transaction" ? (json["commands"]?.arrayValue ?? []) : [json]
        return Command(.object(["type": .string("transaction"), "commands": .array([setup] + steps)]))
    }
}

extension NewCueKind {
    /// The kind of the wire type `wireType` (`go_to` for Go To).
    init?(wireType: String) {
        guard let kind = Self.allCases.first(where: { $0.wireType == wireType }) else { return nil }
        self = kind
    }
}
