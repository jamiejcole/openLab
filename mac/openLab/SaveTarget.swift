// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import os

/// Where a Save puts a show: the file the Save panel chose and whether the show goes into a new
/// show folder of its own and whether a copy of its media goes into the folder the show sits in
/// (QLab 5, Managing Workspaces, manual pp. 117-118: the Save panel's Customize ticks). Both
/// off: the show file alone.
struct SaveTarget: Equatable {
    var url: URL
    var newFolder = false
    var copyMedia = false

    /// `copyMedia` follows `newFolder` unless said: the old single choice (folder and media, or file only).
    init(url: URL, newFolder: Bool = false, copyMedia: Bool? = nil) {
        self.url = url
        self.newFolder = newFolder
        self.copyMedia = copyMedia ?? newFolder
    }

    /// Most numbered folder names tried when the show's own is taken (`Show 2` ...).
    static let maxFolderNumber = 1000

    /// The Save panel's Customize area: a disclosure that shows two ticks, a new show folder and a
    /// copy of the media into it. Made fresh for every panel, so one save's choice never carries to
    /// the next; both start as `on` (the workspace's copy-media setting).
    @MainActor
    final class Customize {
        let disclosure = NSButton(title: loc("save.customize"), target: nil, action: nil)
        let folderCheck = NSButton(checkboxWithTitle: loc("save.customize.folder"), target: nil, action: nil)
        let copyCheck = NSButton(checkboxWithTitle: loc("save.customize.copy"), target: nil, action: nil)
        let view = NSStackView()

        init(on: Bool) {
            disclosure.setButtonType(.pushOnPushOff)
            disclosure.bezelStyle = .disclosure
            disclosure.state = .off
            disclosure.target = self
            disclosure.action = #selector(toggled)
            disclosure.setAX(AX.saveCustomize, label: loc("save.customize"))
            for (box, id) in [(folderCheck, AX.saveNewFolder), (copyCheck, AX.saveCopyMedia)] {
                box.state = on ? .on : .off
                box.setAX(id)
                box.isHidden = true
            }
            let header = NSStackView(views: [disclosure, NSTextField(labelWithString: loc("save.customize"))])
            header.spacing = 6
            view.setViews([header, folderCheck, copyCheck], in: .top)
            view.orientation = .vertical
            view.alignment = .leading
            view.spacing = 6
            view.edgeInsets = NSEdgeInsets(top: 8, left: 16, bottom: 8, right: 16)
        }

        @objc private func toggled() {
            let open = disclosure.state == .on
            folderCheck.isHidden = !open
            copyCheck.isHidden = !open
        }

        /// What the ticks say for the chosen file.
        func target(for url: URL) -> SaveTarget {
            SaveTarget(url: url, newFolder: folderCheck.state == .on, copyMedia: copyCheck.state == .on)
        }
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
            Logger(subsystem: Bundle.main.bundleIdentifier ?? "openLab", category: "save").notice(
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
