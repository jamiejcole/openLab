// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Where the workspace's backups are (beside its show file, in a folder named for it) and how much
/// room they take, for the General page's reveal button.
extension WorkspaceSettingsModel {
    /// The show file; nil until the workspace has been saved once.
    var showFileURL: URL? { store.document?.path.map { URL(fileURLWithPath: $0) } }

    /// "<name> backups" beside the show file, as the engine names it.
    var backupsFolder: URL? {
        guard let file = showFileURL else { return nil }
        let stem = file.deletingPathExtension().lastPathComponent
        return file.deletingLastPathComponent().appendingPathComponent("\(stem) backups", isDirectory: true)
    }

    /// Reads the size of the backups folder on a background thread: a folder of thousands of files
    /// must not stop the window.
    func refreshBackupsSize() async {
        guard let folder = backupsFolder else {
            if backupsSize != 0 { backupsSize = 0 }
            return
        }
        let size = await Task.detached { Self.folderSize(folder) }.value
        if backupsSize != size { backupsSize = size }
    }

    /// Bytes of the files in `folder` (0 when there is none).
    nonisolated static func folderSize(_ folder: URL) -> Int64 {
        let keys: [URLResourceKey] = [.fileSizeKey, .isRegularFileKey]
        guard
            let items = FileManager.default.enumerator(
                at: folder, includingPropertiesForKeys: keys, options: [.skipsHiddenFiles])
        else { return 0 }
        var total: Int64 = 0
        for case let url as URL in items {
            let values = try? url.resourceValues(forKeys: Set(keys))
            if values?.isRegularFile == true { total += Int64(values?.fileSize ?? 0) }
        }
        return total
    }

    /// "1.9 MB", or "0 bytes" before any backup exists.
    var backupsSizeText: String {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        formatter.allowsNonnumericFormatting = false
        return formatter.string(fromByteCount: backupsSize)
    }
}
