// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A window with no Cancel button in which Esc does nothing but panic (settings, editors, the
/// launcher, missing files, the QLab import's notes). The app's key monitor has
/// already panicked when Esc reaches the window, and a field being typed in still takes Esc to
/// end its editing first. A plain window's own cancelOperation answers Esc with macOS's "no such
/// key" beep after every panic.
final class PanicKeyWindow: NSWindow {
    /// What else Esc does in this window (the settings: ends a wait for an OSC message).
    var onCancel: (() -> Void)?

    override func cancelOperation(_ sender: Any?) { onCancel?() }
}
