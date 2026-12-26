// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The question whether a new computer may join this show (NET-06; QLab 5 manual p. 104): a strip over the
/// footer of the show's window, and on the Collaboration page. Nothing waits for it but that computer, and left
/// alone it goes by itself, which lets nobody in. It stands where nothing of the GO area moves as it comes and
/// goes. Hidden while nobody asks.
final class AskStrip: QuietStrip {
    /// What its buttons answer, from the left.
    private static let answers: [(id: String, rights: CollabRights?)] = [
        ("turnAway", nil), ("view", CollabRights(view: true, edit: false, control: false)),
        ("edit", CollabRights(view: true, edit: true, control: false)),
        ("control", CollabRights(view: true, edit: true, control: true)),
    ]

    var askLabel: NSTextField { line }
    /// Turn away, let in to view, to edit, and to control too.
    var answerButtons: [NSButton] { buttons }
    /// The computer asked about; nil: nobody asks.
    private(set) var asker: AskingGuest?
    private var others = 0
    /// The computer's key and what it may do; nil: it is turned away.
    var onAnswer: ((String, CollabRights?) -> Void)?

    /// `id`: what its parts are named by; there is one in the window and one on the page.
    init(id: String) {
        super.init(
            id: id, lineID: "\(id)-who",
            buttons: Self.answers.map { (id: $0.id, title: loc("collab.ask.\($0.id)")) })
        for (button, answer) in zip(buttons, Self.answers) { button.toolTip = loc("collab.ask.\(answer.id).tip") }
    }

    /// Asks about the first of the computers that wait.
    func show(_ asking: [AskingGuest]) {
        let new = asking.first
        others = max(0, asking.count - 1)
        if new?.key != asker?.key { settleAnew(saying: new != nil) }
        asker = new
        isHidden = new == nil
        for (button, answer) in zip(buttons, Self.answers) {
            button.setAccessibilityLabel("\(new?.name ?? ""), \(loc("collab.ask.\(answer.id)"))")
        }
        if let new { line.toolTip = "\(RemoteText.asks(new, others: others))\n\(loc("collab.ask.tip"))" }
        needsLayout = true
        place()
    }

    override func chosen(_ index: Int) {
        guard let asker, Self.answers.indices.contains(index) else { return }
        onAnswer?(asker.key, Self.answers[index].rights)
    }

    /// The address goes first, then the name is cut in its middle, never the words after it.
    override func text(in width: CGFloat) -> String {
        guard let asker else { return "" }
        let whole = RemoteText.asks(asker, others: others)
        guard let font = line.font, self.width(of: whole) > width else { return whole }
        let left = width - self.width(of: RemoteText.asksShort("", others: others))
        let name = LevelMatrixView.middleCut(asker.name, width: max(0, left), font: font)
        return RemoteText.asksShort(name, others: others)
    }
}
