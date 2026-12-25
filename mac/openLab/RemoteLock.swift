// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Greys the controls of a settings page or an editor that another computer's show does not let be used from
/// here: all of them without the right to edit, and always those about the show computer itself (its devices,
/// displays and disk). In a show of ours it does nothing.
@MainActor
final class RemoteLock {
    /// What this turned off, which a page that is drawn again gets back first.
    private let dimmed = NSHashTable<NSControl>.weakObjects()

    /// Before the page is drawn, which then turns off what it wants to be off itself. A field stays off while
    /// the show stays locked: AppKit may order in a closed window whose field is turned on.
    func lift(_ store: WorkspaceStore) {
        for control in dimmed.allObjects where !(control is NSTextField && store.editRefusal != nil) {
            dimmed.remove(control)
            control.enable(true)
        }
    }

    /// After the page is drawn. `theirs`: what is only chosen on the show computer. `open`: what works for who
    /// may only look. `whole`: the whole page is about the show computer.
    func put(
        _ store: WorkspaceStore, over root: NSView?, theirs: [NSControl] = [], open: [NSControl] = [],
        whole: Bool = false
    ) {
        guard store.isRemote else { return }
        if whole || store.editRefusal != nil, let root { dim(under: root, but: open) }
        for control in theirs { turnOff(control) }
    }

    private func dim(under view: NSView, but open: [NSControl]) {
        if open.contains(where: { $0 === view }) { return }
        switch view {
        // Lists and scroll bars are for looking; a label is no control.
        case is NSTableView, is NSScroller: break
        case let field as NSTextField: if field.isEditable || field is HotkeyRecorder { turnOff(field) }
        case let control as NSControl: turnOff(control)
        default: break
        }
        for child in view.subviews { dim(under: child, but: open) }
    }

    private func turnOff(_ control: NSControl) {
        guard control.isEnabled else { return }
        control.enable(false)
        dimmed.add(control)
    }
}
