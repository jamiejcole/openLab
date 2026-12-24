// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Where auditioned cues go (PB-09; Rust: openlab-core `audition.rs`).

/// A row of `settings.audition`, in the settings page's order.
enum AuditionRow: String, CaseIterable, Hashable, Sendable {
    case audio, video, midi, timecode, network
    /// What an auditioned Fade or Reset cue aimed at a patch does: `unchanged` or `none`.
    case patchCues = "patch_cues"

    /// What a row absent from the settings is: sound on the cue's own patch, pictures in a window, and nothing
    /// sent or changed by the rest, so a cue tried beside a running show reaches no desk and no stage.
    var fallback: AuditionValue {
        switch self {
        case .audio: return .unchanged
        case .video: return .window
        case .midi, .timecode, .network, .patchCues: return .none
        }
    }

    /// Whether `value` is one the row can have.
    func takes(_ value: AuditionValue) -> Bool {
        switch value {
        case .unchanged, .none: return true
        case .window: return self == .video
        case .stage(let id): return self == .video && UUID(uuidString: id.raw) != nil
        case .patch(let id): return self != .video && self != .patchCues && UUID(uuidString: id.raw) != nil
        }
    }
}

/// A row's value: `"unchanged"`, `"none"`, `"window"` (video), `{"patch": id}` or `{"stage": id}`
/// (video).
enum AuditionValue: Hashable, Sendable {
    /// The cue's own output: the show's.
    case unchanged
    /// Nowhere: the cue runs, silent and unseen.
    case none
    case window
    case patch(ModelID)
    case stage(ModelID)

    /// Nil for a value of another shape.
    init?(json: JSONValue) {
        if let id = json["patch"]?.stringValue {
            self = .patch(ModelID(id))
        } else if let id = json["stage"]?.stringValue {
            self = .stage(ModelID(id))
        } else {
            switch json.stringValue {
            case "unchanged": self = .unchanged
            case "none": self = .none
            case "window": self = .window
            default: return nil
            }
        }
    }

    var json: JSONValue {
        switch self {
        case .unchanged: return .string("unchanged")
        case .none: return .string("none")
        case .window: return .string("window")
        case .patch(let id): return .object(["patch": .string(id.raw)])
        case .stage(let id): return .object(["stage": .string(id.raw)])
        }
    }
}

/// The workspace's audition outputs.
struct AuditionOutputs: Hashable, Sendable {
    private var values: [AuditionRow: AuditionValue] = [:]

    /// `settings.audition`; nil: every row at its default. A value this app does not know reads as
    /// none, so that it is never shown as the show's output.
    init(json: JSONValue?) {
        for row in AuditionRow.allCases {
            guard let value = json?[row.rawValue] else { continue }
            values[row] = AuditionValue(json: value) ?? AuditionValue.none
        }
    }

    subscript(row: AuditionRow) -> AuditionValue { values[row] ?? row.fallback }

    /// The rows whose auditions go out in the show: left on the cues' own outputs, or pictures on a stage of
    /// the show.
    var inShow: [AuditionRow] {
        AuditionRow.allCases.filter { row in
            switch self[row] {
            case .unchanged, .stage: return true
            case .none, .window, .patch: return false
            }
        }
    }
}
