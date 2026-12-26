// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The line that a newer openLab is out, over the footer of each workspace window and at the launcher's foot
/// (`UpdateCheck`). Hidden while there is none to name.
final class UpdateStrip: QuietStrip {
    /// From the left. Each puts the line away.
    enum Choice: String, CaseIterable { case openPage, leaveOut, notNow }

    private(set) var version: AppVersion?
    var onChoice: ((Choice) -> Void)?

    init() {
        super.init(
            id: AX.updateStrip, lineID: "\(AX.updateStrip)-line",
            buttons: Choice.allCases.map { (id: $0.rawValue, title: loc("update.\($0.rawValue)")) })
    }

    /// `isBehind`: another strip has the place for now.
    func show(_ new: AppVersion?, isBehind: Bool = false) {
        let hides = new == nil || isBehind
        if new != version || hides != isHidden { settleAnew(saying: !hides) }
        version = new
        isHidden = hides
        line.toolTip = new.map(UpdateText.isOut)
        needsLayout = true
        place()
    }

    override func chosen(_ index: Int) {
        guard version != nil, Choice.allCases.indices.contains(index) else { return }
        onChoice?(Choice.allCases[index])
    }

    override func text(in width: CGFloat) -> String {
        guard let version, let font = line.font else { return "" }
        let whole = UpdateText.isOut(version)
        return self.width(of: whole) > width ? LevelMatrixView.middleCut(whole, width: width, font: font) : whole
    }
}
