// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Fade cue's 2D path as the inspector shows it (VID-05; QLab 5 manual pp. 243-245): the kind's
/// `path`, each field its default when the kind lacks it (the engine's `FadePath`; docs/file-format.md
/// §5 `fade`).
struct FadePathModel: Equatable {
    var on = false
    /// What each axis moves: `none`, `translation_x`, `translation_y`, `rotation_x`, `rotation_y`,
    /// `rotation_z`, `scale_x`, `scale_y`.
    var x = "translation_x"
    var y = "translation_y"
    var points: [CGPoint] = []
    var width: Double = 1920
    var height: Double = 1080
    /// `centre`, `top_left`, `top_right`, `bottom_left`, `bottom_right`.
    var origin = "centre"
    /// 0 to 1.
    var merge: Double = 0
    var smooth = false
    var looped = false

    static let axes = [
        "none", "translation_x", "translation_y", "rotation_x", "rotation_y", "rotation_z", "scale_x", "scale_y",
    ]
    static let origins = ["centre", "top_left", "top_right", "bottom_left", "bottom_right"]
    /// The most points a path holds (core `MAX_PATH_POINTS`).
    static let maxPoints = 1000
    /// The largest value a point may have either way (core `MAX_PATH_VALUE`).
    static let maxValue = 10_000_000.0

    init() {}

    init(kind: JSONValue?) {
        guard let p = kind?["path"] else { return }
        if case .bool(let b)? = p["on"] { on = b }
        if let s = p["x"]?.stringValue { x = s }
        if let s = p["y"]?.stringValue { y = s }
        if case .array(let list)? = p["points"] {
            points = list.compactMap { q in
                guard let x = q["x"]?.doubleValue, let y = q["y"]?.doubleValue else { return nil }
                return CGPoint(x: x, y: y)
            }
        }
        width = p["width"]?.doubleValue ?? width
        height = p["height"]?.doubleValue ?? height
        if let s = p["origin"]?.stringValue { origin = s }
        merge = p["merge"]?.doubleValue ?? merge
        if case .bool(let b)? = p["smooth"] { smooth = b }
        if case .bool(let b)? = p["loop"] { looped = b }
    }

    static func pointsJSON(_ points: [CGPoint]) -> JSONValue {
        .array(points.map { VideoGeometry.pairJSON($0) })
    }

    /// The Parameters pop-up's choice: none, translation (x and y) or custom (anything else).
    var parameters: Int {
        switch (x, y) {
        case ("none", "none"): return 0
        case ("translation_x", "translation_y"): return 1
        default: return 2
        }
    }
}

/// A Fade's Path mode (QLab 5 manual pp. 243-245; UI map `inspector.fade.geometry`, its path demo
/// captures): the Parameters pop-up the left column holds, and in the middle and right of the tab the
/// canvas with its tool strip and the path's settings. Each change goes out through `onEdit` as the
/// parts of `path` it changed (a drag's moves with one coalesce key).
@MainActor
final class FadePathPanel: NSObject {
    let view = GeometryFieldsView()
    let parametersPopup = NSPopUpButton()
    var onEdit: (([String: JSONValue], _ coalesce: String?) -> Void)?
    var onRefuse: ((String) -> Void)?
    private(set) var path = FadePathModel()
    var isLocked = false {
        didSet { parametersPopup.isEnabled = !isLocked }
    }

    override init() {
        super.init()
        parametersPopup.setAX("fade-path-parameters", label: loc("inspector.fadePath.parameters"))
        parametersPopup.controlSize = .small
        parametersPopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        for key in ["none", "translation", "custom"] {
            parametersPopup.addItem(withTitle: loc("inspector.fadePath.parameters.\(key)"))
        }
        parametersPopup.target = self
        parametersPopup.action = #selector(parametersChosen)
    }

    /// Shows a Fade's `kind` aimed at a picture of geometry `target` (nil: no Video target) on a
    /// stage of `stage` pixels.
    func show(kind: JSONValue, target: VideoGeometry?, stage: CGSize?) {
        path = FadePathModel(kind: kind)
        parametersPopup.selectItem(at: path.parameters)
    }

    @objc private func parametersChosen() {
        guard !isLocked else { return }
        switch parametersPopup.indexOfSelectedItem {
        case 0: onEdit?(["x": .string("none"), "y": .string("none")], nil)
        case 1: onEdit?(["x": .string("translation_x"), "y": .string("translation_y")], nil)
        default: break
        }
    }
}
