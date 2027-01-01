import Foundation
import RcsAppleCore
import XCTest

final class UploadStagingTests: XCTestCase {
    private var root: URL!
    private var stagingRoot: URL!
    private var downloadsRoot: URL!
    private var sourceRoot: URL!
    private var store: UploadStagingStore!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("rcs-staging-tests-\(UUID().uuidString)", isDirectory: true)
        stagingRoot = root.appendingPathComponent("staging", isDirectory: true)
        downloadsRoot = root.appendingPathComponent("documents", isDirectory: true)
        sourceRoot = root.appendingPathComponent("source", isDirectory: true)
        try FileManager.default.createDirectory(at: downloadsRoot, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: sourceRoot, withIntermediateDirectories: true)
        store = UploadStagingStore(stagingRoot: stagingRoot, downloadsRoot: downloadsRoot)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    func testSanitizeFileNameRejectsUnsafeCharacters() {
        XCTAssertEqual(UploadStagingStore.sanitizeFileName("a/b\\c:d.txt"), "a_b_c_d.txt")
        XCTAssertEqual(UploadStagingStore.sanitizeFileName("photo. "), "photo")
        XCTAssertEqual(UploadStagingStore.sanitizeFileName("..", fallbackExtension: "jpg"), "file.jpg")
        XCTAssertEqual(UploadStagingStore.sanitizeFileName("   ", fallbackExtension: nil), "file")
        XCTAssertEqual(UploadStagingStore.sanitizeFileName("中文 图片 01.HEIC"), "中文 图片 01.HEIC")
    }

    func testStagedCopyRemovedAfterDoneCancelAndError() throws {
        let src = sourceRoot.appendingPathComponent("clip.mov")
        let bytes = Data(repeating: 0xAB, count: 4096)
        try bytes.write(to: src)

        for (id, endReply) in [
            (1, #"[{"type":"end","id":1,"data":"done","error":null}]"#),
            (2, #"[{"type":"end","id":2,"data":"cancelled","error":null}]"#),
            (3, #"[{"type":"end","id":3,"data":null,"error":"远端: 已存在同名文件"}]"#),
        ] {
            let staged = try store.stageFile(from: src)
            XCTAssertEqual(staged.name, "clip.mov")
            XCTAssertEqual(staged.size, 4096)

            let stagedDir = stagingRoot.appendingPathComponent(staged.stagingId, isDirectory: true)
            XCTAssertTrue(FileManager.default.fileExists(atPath: stagedDir.appendingPathComponent("clip.mov").path))

            let cmd = #"{"op":"transfer","id":\#(id),"file":{"name":"clip.mov","size":4096,"upload":true,"local":"","remote":"/tmp","stagingId":"\#(staged.stagingId)"}}"#
            let result = store.rewriteOutgoingCommand(cmd)
            XCTAssertNil(result.failedError)
            XCTAssertTrue(result.rewritten.contains(stagedDir.path))
            XCTAssertFalse(result.rewritten.contains("stagingId"))
            XCTAssertTrue(store.hasActiveTransfers)

            store.observeToolEvents(endReply)
            XCTAssertFalse(FileManager.default.fileExists(atPath: stagedDir.path), "temp copy must be deleted for \(endReply)")
            XCTAssertFalse(store.hasActiveTransfers)
        }
        // Original source file must never be removed.
        XCTAssertTrue(FileManager.default.fileExists(atPath: src.path))
    }

    func testStagedCopiesRemovedOnSessionErrorCloseBackgroundAndRestart() throws {
        let src = sourceRoot.appendingPathComponent("doc.pdf")
        try Data("pdf".utf8).write(to: src)

        // Session error removes active and pending staged copies.
        let s1 = try store.stageFile(from: src)
        let s2 = try store.stageFile(from: src)
        _ = store.rewriteOutgoingCommand(
            #"{"op":"transfer","id":10,"file":{"name":"doc.pdf","size":3,"upload":true,"local":"","remote":"/tmp","stagingId":"\#(s1.stagingId)"}}"#
        )
        store.observeToolEvents(#"[{"type":"error","error":"与远端的连接已断开"}]"#)
        XCTAssertFalse(FileManager.default.fileExists(atPath: stagingRoot.appendingPathComponent(s1.stagingId).path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: stagingRoot.appendingPathComponent(s2.stagingId).path))

        // Close cleans up active staged copies.
        let s3 = try store.stageFile(from: src)
        _ = store.rewriteOutgoingCommand(
            #"{"op":"transfer","id":11,"file":{"name":"doc.pdf","size":3,"upload":true,"local":"","remote":"/tmp","stagingId":"\#(s3.stagingId)"}}"#
        )
        _ = store.rewriteOutgoingCommand(#"{"op":"close"}"#)
        XCTAssertFalse(FileManager.default.fileExists(atPath: stagingRoot.appendingPathComponent(s3.stagingId).path))

        // Background interruption returns active transfer IDs and deletes temp copies.
        let s4 = try store.stageFile(from: src)
        _ = store.rewriteOutgoingCommand(
            #"{"op":"transfer","id":12,"file":{"name":"doc.pdf","size":3,"upload":true,"local":"","remote":"/tmp","stagingId":"\#(s4.stagingId)"}}"#
        )
        let interrupted = store.interruptActiveTransfers()
        XCTAssertEqual(interrupted, [12])
        XCTAssertFalse(FileManager.default.fileExists(atPath: stagingRoot.appendingPathComponent(s4.stagingId).path))

        // Restart sweep removes leftover staged directories and orphaned .rcs-*.part files.
        let staleDir = stagingRoot.appendingPathComponent("orphan-uuid", isDirectory: true)
        try FileManager.default.createDirectory(at: staleDir, withIntermediateDirectories: true)
        try Data("leftover".utf8).write(to: staleDir.appendingPathComponent("video.mp4"))
        let stalePart = downloadsRoot.appendingPathComponent(".rcs-0123456789abcdef.part")
        let keptDoc = downloadsRoot.appendingPathComponent("saved.txt")
        try Data("partial".utf8).write(to: stalePart)
        try Data("keep".utf8).write(to: keptDoc)

        store.cleanupStaleFiles()
        XCTAssertFalse(FileManager.default.fileExists(atPath: stagingRoot.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: stalePart.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: keptDoc.path))
    }

    func testDirectoryUploadIsRejectedWithoutLeavingTempCopy() throws {
        let dir = sourceRoot.appendingPathComponent("folder", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        XCTAssertThrowsError(try store.stageFile(from: dir)) { error in
            XCTAssertEqual(error as? UploadStagingError, .directoryNotSupported)
        }
        let leftover = (try? FileManager.default.contentsOfDirectory(atPath: stagingRoot.path)) ?? []
        XCTAssertTrue(leftover.isEmpty)
    }

    func testDownloadInjectsDocumentsPathAndRejectsTraversal() throws {
        let cmd = #"{"op":"transfer","id":20,"file":{"name":"report.pdf","size":128,"upload":false,"local":"","remote":"/Users/a"}}"#
        let result = store.rewriteOutgoingCommand(cmd)
        XCTAssertNil(result.failedError)
        XCTAssertTrue(result.rewritten.contains(downloadsRoot.path))
        XCTAssertTrue(store.hasActiveTransfers)

        let saved = downloadsRoot.appendingPathComponent("report.pdf")
        try Data("ok".utf8).write(to: saved)
        XCTAssertEqual(store.downloadedFileURL(name: "report.pdf")?.path, saved.path)
        XCTAssertNil(store.downloadedFileURL(name: "../secret"))
        XCTAssertNil(store.downloadedFileURL(name: "a/b.txt"))
        XCTAssertNil(store.downloadedFileURL(name: "missing.pdf"))

        // Desktop commands with an explicit local path are untouched.
        let desktopCmd = #"{"op":"transfer","id":21,"file":{"name":"a.txt","size":1,"upload":false,"local":"/Users/mac/Downloads","remote":"/tmp"}}"#
        XCTAssertEqual(store.rewriteOutgoingCommand(desktopCmd).rewritten, desktopCmd)
    }
}
