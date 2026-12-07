// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A Fade or Reset cue's target type (CT-10, CT-15; QLab 5 manual pp. 119-121): a cue, or an output
/// patch (`kind.target_type` `patch`, `kind.target_patch`). The cue target is kept while the cue is
/// aimed at a patch, so switching back finds it again. Every way the app aims a cue (the inspector's
/// pop-ups, the cue-editing key, the Target cell's menu) builds its kind fields here.
enum PatchTarget {
    /// The cue kinds that can be aimed at a patch.
    static let kinds: Set<String> = ["fade", "reset"]

    static func takesPatch(_ cue: Cue) -> Bool { kinds.contains(cue.kindType) }

    /// Whether `cue` is aimed at a patch now.
    static func isPatch(_ cue: Cue) -> Bool {
        takesPatch(cue) && cue.raw["kind"]?["target_type"]?.stringValue == "patch"
    }

    /// The patch `cue` names (whether or not the workspace still has it).
    static func patchID(of cue: Cue) -> ModelID? {
        cue.raw["kind"]?["target_patch"]?.stringValue.map { ModelID($0) }
    }

    /// The patch `cue` is aimed at, when the workspace has it.
    static func patch(of cue: Cue, model: WorkspaceModel) -> ModelObject? {
        guard isPatch(cue), let id = patchID(of: cue) else { return nil }
        return model.patches.first { $0.id == id }
    }

    /// A patch's name as lists show it (an unnamed one reads as untitled).
    static func name(_ patch: ModelObject) -> String {
        let name = patch.raw["name"]?.stringValue ?? ""
        return name.isEmpty ? loc("settings.audio.untitledPatch") : name
    }

    /// The kind fields that aim `cue` at `patch`.
    static func aim(at patch: ModelID) -> [String: JSONValue] {
        ["target_type": .string("patch"), "target_patch": .string(patch.raw)]
    }

    /// The kind fields that aim `cue` back at its cue target.
    static let aimAtCue: [String: JSONValue] = ["target_type": .string("cue")]

    /// What choosing Patch does to `cue`: its own patch when the workspace still has it, else the
    /// workspace's first. Nil when the workspace has no patch to aim at.
    static func toPatch(_ cue: Cue, model: WorkspaceModel) -> [String: JSONValue]? {
        let own = patchID(of: cue).flatMap { id in model.patches.first { $0.id == id } }
        guard let patch = own ?? model.patches.first else { return nil }
        return aim(at: patch.id)
    }

    /// The cue-editing key's step (Option-T by default): a cue target becomes a patch target and a
    /// patch target a cue target. Nil for a cue that takes no patch, or one that stays on its cue
    /// because the workspace has no patch.
    static func cycled(_ cue: Cue, model: WorkspaceModel) -> [String: JSONValue]? {
        guard takesPatch(cue) else { return nil }
        return isPatch(cue) ? aimAtCue : toPatch(cue, model: model)
    }
}
