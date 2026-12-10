// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import os

/// Where a Save puts a show: the file the Save panel chose and whether the show goes into a new
/// show folder of its own with a copy of its media (QLab 5, Managing Workspaces, manual p. 117),
/// or is saved as the file alone.
struct SaveTarget: Equatable {
    var url: URL
    var newFolder = false

    /// Most numbered folder names tried when the show's own is taken (`Show 2` ...).
    static let maxFolderNumber = 1000

    /// The Save panel's choice: a new show folder with the media (first), or the show file only.
    @MainActor
    static func choicePopup(newFolder: Bool) -> NSPopUpButton {
        let popup = NSPopUpButton(frame: .zero, pullsDown: false)
        popup.addItems(withTitles: [loc("save.choice.folder"), loc("save.choice.fileOnly")])
        popup.selectItem(at: newFolder ? 0 : 1)
        popup.setAX(AX.saveChoice, label: loc("save.choice.label"))
        return popup
    }

    /// The popup with its label, as the panel's accessory view.
    @MainActor
    static func accessory(_ popup: NSPopUpButton) -> NSView {
        let label = NSTextField(labelWithString: loc("save.choice.label"))
        let row = NSStackView(views: [label, popup])
        row.orientation = .horizontal
        row.spacing = 8
        row.edgeInsets = NSEdgeInsets(top: 8, left: 16, bottom: 8, right: 16)
        return row
    }

    /// Makes the show folder for a show saved as `url` (`/X/Show.openlab`): `/X/Show`, or the first
    /// free `/X/Show 2` ..., never an existing folder, with `icon` as its Finder icon (the folder
    /// keeps it when moved or renamed); answers the show file inside it. Made off the main thread: a
    /// slow volume must not hold up the window.
    static func makeShowFolder(for url: URL, icon: CGImage? = nil) async -> Result<URL, Error> {
        let parent = url.deletingLastPathComponent()
        let base = url.deletingPathExtension().lastPathComponent
        let file = url.lastPathComponent
        return await Task.detached(priority: .userInitiated) { () -> Result<URL, Error> in
            var lastError: Error = CocoaError(.fileWriteFileExists)
            for n in 1...maxFolderNumber {
                let name = n == 1 ? base : "\(base) \(n)"
                let folder = parent.appendingPathComponent(name, isDirectory: true)
                do {
                    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
                    if let icon { markShowFolder(folder, icon: icon) }
                    return .success(folder.appendingPathComponent(file))
                } catch let error as CocoaError where error.code == .fileWriteFileExists {
                    lastError = error
                } catch {
                    return .failure(error)
                }
            }
            return .failure(lastError)
        }.value
    }

    /// Gives a folder the app made for a show the show-folder icon. Only a folder the app made: a
    /// show saved into a folder of the user's leaves that folder's icon alone. A volume that keeps no
    /// custom icons is no fault: the folder is drawn as any other, and the log says so.
    static func markShowFolder(_ folder: URL, icon: CGImage) {
        let image = NSImage(cgImage: icon, size: NSSize(width: icon.width / 2, height: icon.height / 2))
        if !NSWorkspace.shared.setIcon(image, forFile: folder.path, options: []) {
            Logger(subsystem: "dev.openlab.openLab", category: "save").notice(
                "the show folder's icon was not set: \(folder.path, privacy: .private)")
        }
    }

    /// The show-folder icon: the system's folder with the app's icon on its front, drawn now (as
    /// pixels, so it can be written from any thread).
    @MainActor
    static func showFolderIcon() -> CGImage? {
        let side: CGFloat = 512
        let folder = NSWorkspace.shared.icon(for: .folder)
        let app = NSApp?.applicationIconImage ?? NSImage(named: NSImage.applicationIconName)
        guard
            let rep = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(side) * 2, pixelsHigh: Int(side) * 2, bitsPerSample: 8,
                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0,
                bitsPerPixel: 0)
        else { return nil }
        rep.size = NSSize(width: side, height: side)
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        folder.draw(in: NSRect(x: 0, y: 0, width: side, height: side))
        // On the folder's front, below its tab, as the system draws a badge on a special folder.
        let badge = side * 0.42
        app?.draw(in: NSRect(x: (side - badge) / 2, y: side * 0.17, width: badge, height: badge))
        NSGraphicsContext.current?.flushGraphics()
        return rep.cgImage
    }
}
