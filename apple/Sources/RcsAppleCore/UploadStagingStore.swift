import Foundation

public struct StagedUpload: Encodable, Equatable, Sendable {
    public let stagingId: String
    public let name: String
    public let size: UInt64

    public init(stagingId: String, name: String, size: UInt64) {
        self.stagingId = stagingId
        self.name = name
        self.size = size
    }
}

public enum UploadStagingError: LocalizedError, Equatable {
    case directoryNotSupported
    case unreadable(String)

    public var errorDescription: String? {
        switch self {
        case .directoryNotSupported:
            return "暂不支持直接上传文件夹"
        case let .unreadable(reason):
            return "无法读取文件：\(reason)"
        }
    }
}

/// Manages temporary local copies of picked uploads and iOS Documents download paths
/// so large files stream between Swift/disk and Rust without entering WebView JavaScript.
public final class UploadStagingStore: @unchecked Sendable {
    public struct RewriteResult: Equatable {
        public let rewritten: String
        public let op: String?
        public let failedTransferId: Int?
        public let failedError: String?
    }

    public let stagingRoot: URL
    public let downloadsRoot: URL

    private let lock = NSLock()
    private var pending: [String: URL] = [:]
    private var activeTransferDirs: [Int: URL] = [:]
    private var activeTransferIds = Set<Int>()

    public init(
        stagingRoot: URL = FileManager.default.temporaryDirectory
            .appendingPathComponent("rcs-upload-staging", isDirectory: true),
        downloadsRoot: URL = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
    ) {
        self.stagingRoot = stagingRoot
        self.downloadsRoot = downloadsRoot
    }

    /// Removes leftovers from crashes or forced quits on startup.
    public func cleanupStaleFiles() {
        let fm = FileManager.default
        if fm.fileExists(atPath: stagingRoot.path) {
            try? fm.removeItem(at: stagingRoot)
        }
        if let items = try? fm.contentsOfDirectory(at: downloadsRoot, includingPropertiesForKeys: nil) {
            for item in items {
                let name = item.lastPathComponent
                if name.hasPrefix(".rcs-") && name.hasSuffix(".part") {
                    try? fm.removeItem(at: item)
                }
            }
        }
    }

    /// Produces a filename accepted by `rcs_net::files::check_name` across macOS and Windows hosts.
    public static func sanitizeFileName(_ raw: String, fallbackExtension: String? = nil) -> String {
        let cleaned = raw.unicodeScalars.map { scalar -> Character in
            if scalar.value < 0x20 || scalar == "/" || scalar == "\\" || scalar == ":" {
                return "_"
            }
            return Character(scalar)
        }
        var name = String(cleaned).trimmingCharacters(in: .whitespacesAndNewlines)
        while name.hasSuffix(" ") || name.hasSuffix(".") {
            name.removeLast()
        }
        if name.isEmpty || name == "." || name == ".." {
            if let ext = fallbackExtension?.trimmingCharacters(in: CharacterSet(charactersIn: ". /\\:")),
               !ext.isEmpty
            {
                name = "file.\(ext)"
            } else {
                name = "file"
            }
        }
        return name
    }

    /// Copies a picked file into a unique temporary directory on disk without loading its bytes into memory.
    public func stageFile(
        from sourceURL: URL,
        preferredName: String? = nil,
        fallbackExtension: String? = nil,
        securityScoped: Bool = false
    ) throws -> StagedUpload {
        let accessed = securityScoped ? sourceURL.startAccessingSecurityScopedResource() : false
        defer {
            if accessed { sourceURL.stopAccessingSecurityScopedResource() }
        }

        let fm = FileManager.default
        let stagingId = UUID().uuidString
        let dirURL = stagingRoot.appendingPathComponent(stagingId, isDirectory: true)
        let name = Self.sanitizeFileName(preferredName ?? sourceURL.lastPathComponent, fallbackExtension: fallbackExtension)
        let dstURL = dirURL.appendingPathComponent(name, isDirectory: false)

        do {
            try fm.createDirectory(at: dirURL, withIntermediateDirectories: true)
            if securityScoped {
                var coordError: NSError?
                var copyError: Error?
                NSFileCoordinator().coordinate(readingItemAt: sourceURL, options: .withoutChanges, error: &coordError) { url in
                    do {
                        try fm.copyItem(at: url, to: dstURL)
                    } catch {
                        copyError = error
                    }
                }
                if let coordError { throw coordError }
                if let copyError { throw copyError }
            } else {
                try fm.copyItem(at: sourceURL, to: dstURL)
            }

            let values = try dstURL.resourceValues(forKeys: [.isRegularFileKey, .isDirectoryKey, .fileSizeKey])
            if values.isDirectory == true || values.isRegularFile == false {
                throw UploadStagingError.directoryNotSupported
            }
            let attrs = try fm.attributesOfItem(atPath: dstURL.path)
            let size = (attrs[.size] as? NSNumber)?.uint64Value ?? UInt64(values.fileSize ?? 0)

            lock.withLock {
                pending[stagingId] = dirURL
            }
            return StagedUpload(stagingId: stagingId, name: name, size: size)
        } catch let err as UploadStagingError {
            try? fm.removeItem(at: dirURL)
            throw err
        } catch {
            try? fm.removeItem(at: dirURL)
            throw UploadStagingError.unreadable(error.localizedDescription)
        }
    }

    public func discardStaged(_ stagingIds: [String]) {
        let dirs: [URL] = lock.withLock {
            stagingIds.compactMap { pending.removeValue(forKey: $0) }
        }
        for dir in dirs {
            try? FileManager.default.removeItem(at: dir)
        }
    }

    public func cleanupAllActive() {
        let dirs: [URL] = lock.withLock {
            let all = Array(pending.values) + Array(activeTransferDirs.values)
            pending.removeAll()
            activeTransferDirs.removeAll()
            activeTransferIds.removeAll()
            return all
        }
        for dir in dirs {
            try? FileManager.default.removeItem(at: dir)
        }
    }

    public var hasActiveTransfers: Bool {
        lock.withLock { !activeTransferIds.isEmpty }
    }

    public func interruptActiveTransfers() -> [Int] {
        let (ids, dirs): ([Int], [URL]) = lock.withLock {
            let active = Array(activeTransferIds)
            let allDirs = Array(pending.values) + Array(activeTransferDirs.values)
            pending.removeAll()
            activeTransferDirs.removeAll()
            activeTransferIds.removeAll()
            return (active, allDirs)
        }
        for dir in dirs {
            try? FileManager.default.removeItem(at: dir)
        }
        return ids
    }

    /// Injects real local paths for mobile transfers while leaving desktop commands untouched.
    public func rewriteOutgoingCommand(_ raw: String) -> RewriteResult {
        guard let data = raw.data(using: .utf8),
              var obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let op = obj["op"] as? String
        else {
            return RewriteResult(rewritten: raw, op: nil, failedTransferId: nil, failedError: nil)
        }

        if op == "open" || op == "close" {
            cleanupAllActive()
            return RewriteResult(rewritten: raw, op: op, failedTransferId: nil, failedError: nil)
        }

        guard op == "transfer",
              let id = obj["id"] as? Int,
              var file = obj["file"] as? [String: Any],
              let upload = file["upload"] as? Bool
        else {
            return RewriteResult(rewritten: raw, op: op, failedTransferId: nil, failedError: nil)
        }

        if upload {
            guard let stagingId = file["stagingId"] as? String else {
                return RewriteResult(rewritten: raw, op: op, failedTransferId: nil, failedError: nil)
            }
            let dirURL: URL? = lock.withLock {
                guard let dir = pending.removeValue(forKey: stagingId) else { return nil }
                activeTransferDirs[id] = dir
                activeTransferIds.insert(id)
                return dir
            }
            guard let dirURL else {
                return RewriteResult(
                    rewritten: raw,
                    op: op,
                    failedTransferId: id,
                    failedError: "临时文件已失效，请重新选择"
                )
            }
            file["local"] = dirURL.path
            file.removeValue(forKey: "stagingId")
            obj["file"] = file
        } else {
            let localPath = file["local"] as? String ?? ""
            guard localPath.isEmpty else {
                return RewriteResult(rewritten: raw, op: op, failedTransferId: nil, failedError: nil)
            }
            try? FileManager.default.createDirectory(at: downloadsRoot, withIntermediateDirectories: true)
            lock.withLock {
                _ = activeTransferIds.insert(id)
            }
            file["local"] = downloadsRoot.path
            obj["file"] = file
        }

        guard let encoded = try? JSONSerialization.data(withJSONObject: obj, options: [.withoutEscapingSlashes]),
              let rewritten = String(data: encoded, encoding: .utf8)
        else {
            return RewriteResult(rewritten: raw, op: op, failedTransferId: nil, failedError: nil)
        }
        return RewriteResult(rewritten: rewritten, op: op, failedTransferId: nil, failedError: nil)
    }

    /// Cleans up staged copies as soon as transfers end or the tool session errors out.
    public func observeToolEvents(_ rawReply: String) {
        guard let data = rawReply.data(using: .utf8),
              let events = (try? JSONSerialization.jsonObject(with: data)) as? [[String: Any]]
        else {
            return
        }
        var dirsToDelete: [URL] = []
        var sessionFailed = false
        lock.withLock {
            for event in events {
                guard let type = event["type"] as? String else { continue }
                if type == "end", let id = event["id"] as? Int {
                    activeTransferIds.remove(id)
                    if let dir = activeTransferDirs.removeValue(forKey: id) {
                        dirsToDelete.append(dir)
                    }
                } else if type == "error" {
                    sessionFailed = true
                }
            }
            if sessionFailed {
                dirsToDelete.append(contentsOf: pending.values)
                dirsToDelete.append(contentsOf: activeTransferDirs.values)
                pending.removeAll()
                activeTransferDirs.removeAll()
                activeTransferIds.removeAll()
            }
        }
        for dir in dirsToDelete {
            try? FileManager.default.removeItem(at: dir)
        }
    }

    /// Resolves a single downloaded file inside `downloadsRoot`, rejecting path traversal.
    public func downloadedFileURL(name: String) -> URL? {
        guard !name.isEmpty,
              name != ".",
              name != "..",
              !name.contains("/"),
              !name.contains("\\"),
              !name.contains("\0")
        else {
            return nil
        }
        let url = downloadsRoot.appendingPathComponent(name, isDirectory: false)
        return FileManager.default.fileExists(atPath: url.path) ? url : nil
    }
}
