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
    /// free `/X/Show 2` ..., never an existing folder; answers the show file inside it. Made off the
    /// main thread: a slow volume must not hold up the window.
    static func makeShowFolder(for url: URL) async -> Result<URL, Error> {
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

    /// Gives a folder the app made for a show the show-folder icon, once the show is saved in it.
    /// Only a folder the app made: a show saved into a folder of the user's leaves that folder's icon
    /// alone. Returns at once: the drawing and the write are done off the main thread and nothing
    /// waits for them, so a slow volume holds up neither the window nor the save. A volume that keeps
    /// no custom icons is no fault: the folder is drawn as any other, and the log says so.
    static func markShowFolder(_ folder: URL) {
        DispatchQueue.global(qos: .utility).async {
            guard let icon = ShowFolderIcon.image() else { return }
            let image = NSImage(cgImage: icon, size: NSSize(width: icon.width / 2, height: icon.height / 2))
            if !NSWorkspace.shared.setIcon(image, forFile: folder.path, options: []) {
                Logger(subsystem: Bundle.main.bundleIdentifier ?? "openLab", category: "save").notice(
                    "the show folder's icon was not set: \(folder.path, privacy: .private)")
            }
        }
    }
}
