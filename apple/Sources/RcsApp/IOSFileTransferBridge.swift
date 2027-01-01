#if os(iOS)
import Foundation
import PhotosUI
import RcsAppleCore
import UIKit
import UniformTypeIdentifiers

/// Presents iOS Photos, Files, and Share sheets for mobile file transfer.
@MainActor
final class IOSFileTransferBridge: NSObject, PHPickerViewControllerDelegate, UIDocumentPickerDelegate {
    private let staging: UploadStagingStore
    private var pickCompletion: (([StagedUpload], [String]) -> Void)?

    init(staging: UploadStagingStore) {
        self.staging = staging
    }

    func pickPhotos(from anchorView: UIView?, completion: @escaping ([StagedUpload], [String]) -> Void) {
        guard let presenter = Self.topViewController(from: anchorView), presenter.presentedViewController == nil else {
            completion([], ["当前有其他界面打开，请关闭后再试"])
            return
        }
        pickCompletion = completion
        var config = PHPickerConfiguration()
        config.selectionLimit = 0
        config.filter = .any(of: [.images, .videos])
        config.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: config)
        picker.delegate = self
        presenter.present(picker, animated: true)
    }

    func pickFiles(from anchorView: UIView?, completion: @escaping ([StagedUpload], [String]) -> Void) {
        guard let presenter = Self.topViewController(from: anchorView), presenter.presentedViewController == nil else {
            completion([], ["当前有其他界面打开，请关闭后再试"])
            return
        }
        pickCompletion = completion
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: false)
        picker.allowsMultipleSelection = true
        picker.shouldShowFileExtensions = true
        picker.delegate = self
        presenter.present(picker, animated: true)
    }

    @discardableResult
    func shareFile(url: URL, from anchorView: UIView?) -> Bool {
        guard FileManager.default.fileExists(atPath: url.path),
              let presenter = Self.topViewController(from: anchorView),
              presenter.presentedViewController == nil
        else {
            return false
        }
        let activity = UIActivityViewController(activityItems: [url], applicationActivities: nil)
        if let popover = activity.popoverPresentationController, let source = anchorView ?? presenter.view {
            popover.sourceView = source
            popover.sourceRect = CGRect(x: source.bounds.midX, y: source.bounds.midY, width: 1, height: 1)
            popover.permittedArrowDirections = []
        }
        presenter.present(activity, animated: true)
        return true
    }

    // MARK: - PHPickerViewControllerDelegate

    nonisolated func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        Task { @MainActor in
            picker.dismiss(animated: true)
            guard !results.isEmpty else {
                finishPick(items: [], errors: [])
                return
            }
            let staging = self.staging
            let group = DispatchGroup()
            let lock = NSLock()
            var staged: [StagedUpload] = []
            var errors: [String] = []

            for result in results {
                let provider = result.itemProvider
                guard let typeId = Self.preferredTypeIdentifier(for: provider) else {
                    lock.withLock { errors.append("无法读取所选媒体项") }
                    continue
                }
                group.enter()
                provider.loadFileRepresentation(forTypeIdentifier: typeId) { url, error in
                    defer { group.leave() }
                    if let error {
                        lock.withLock { errors.append("读取媒体失败：\(error.localizedDescription)") }
                        return
                    }
                    guard let url else {
                        lock.withLock { errors.append("未能获取媒体文件") }
                        return
                    }
                    let ext = url.pathExtension.isEmpty
                        ? UTType(typeId)?.preferredFilenameExtension
                        : url.pathExtension
                    let preferred = Self.buildMediaName(suggested: provider.suggestedName, url: url, ext: ext)
                    do {
                        // Copy immediately before loadFileRepresentation deletes its temporary URL.
                        let item = try staging.stageFile(
                            from: url,
                            preferredName: preferred,
                            fallbackExtension: ext,
                            securityScoped: false
                        )
                        lock.withLock { staged.append(item) }
                    } catch {
                        lock.withLock { errors.append(error.localizedDescription) }
                    }
                }
            }

            group.notify(queue: .main) { [weak self] in
                self?.finishPick(items: staged, errors: errors)
            }
        }
    }

    // MARK: - UIDocumentPickerDelegate

    nonisolated func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        Task { @MainActor in
            guard !urls.isEmpty else {
                finishPick(items: [], errors: [])
                return
            }
            let staging = self.staging
            DispatchQueue.global(qos: .userInitiated).async {
                var staged: [StagedUpload] = []
                var errors: [String] = []
                for url in urls {
                    do {
                        let item = try staging.stageFile(
                            from: url,
                            preferredName: url.lastPathComponent,
                            fallbackExtension: url.pathExtension,
                            securityScoped: true
                        )
                        staged.append(item)
                    } catch {
                        errors.append("\(url.lastPathComponent)：\(error.localizedDescription)")
                    }
                }
                DispatchQueue.main.async { [weak self] in
                    self?.finishPick(items: staged, errors: errors)
                }
            }
        }
    }

    nonisolated func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        Task { @MainActor in
            finishPick(items: [], errors: [])
        }
    }

    private func finishPick(items: [StagedUpload], errors: [String]) {
        let completion = pickCompletion
        pickCompletion = nil
        completion?(items, errors)
    }

    private nonisolated static func preferredTypeIdentifier(for provider: NSItemProvider) -> String? {
        let registered = provider.registeredTypeIdentifiers
        let preferred: [UTType] = [.movie, .video, .heic, .jpeg, .png, .gif, .image, .item]
        for target in preferred {
            if let match = registered.first(where: { UTType($0)?.conforms(to: target) == true }) {
                return match
            }
        }
        return registered.first
    }

    private nonisolated static func buildMediaName(suggested: String?, url: URL, ext: String?) -> String {
        if let suggested = suggested?.trimmingCharacters(in: .whitespacesAndNewlines), !suggested.isEmpty {
            if !URL(fileURLWithPath: suggested).pathExtension.isEmpty {
                return suggested
            }
            if let ext, !ext.isEmpty {
                return "\(suggested).\(ext)"
            }
            return suggested
        }
        return url.lastPathComponent
    }

    private static func topViewController(from anchorView: UIView?) -> UIViewController? {
        let root = anchorView?.window?.rootViewController
            ?? UIApplication.shared.connectedScenes
                .compactMap { $0 as? UIWindowScene }
                .flatMap(\.windows)
                .first(where: \.isKeyWindow)?
                .rootViewController
        var current = root
        while let presented = current?.presentedViewController {
            current = presented
        }
        return current
    }
}
#endif
