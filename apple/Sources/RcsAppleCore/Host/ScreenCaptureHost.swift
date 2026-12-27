#if os(macOS)
import AVFoundation
import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

/// Captures the selected macOS display video (NV12) and system audio (48kHz stereo PCM s16le 10ms frames) via ScreenCaptureKit.
public final class ScreenCaptureHost: NSObject, @unchecked Sendable {
    public var onVideoPixelBuffer: ((CVPixelBuffer, CMTime) -> Void)?
    public var onAudioPcmFrame: ((Data, UInt64) -> Void)?
    public var onError: ((Error) -> Void)?

    private var stream: SCStream?
    private(set) var displayID = CGMainDisplayID()
    @MainActor private var switching = false

    @MainActor
    func nextDisplay() async throws -> CGDirectDisplayID? {
        guard !switching, let active = stream else { return nil }
        switching = true
        defer { switching = false }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        let screens = content.displays.sorted { $0.displayID < $1.displayID }
        guard !screens.isEmpty, active === stream else { return nil }
        let index = screens.firstIndex { $0.displayID == displayID } ?? -1
        let next = screens[(index + 1) % screens.count]
        guard next.displayID != displayID else { return nil }
        try await active.updateContentFilter(SCContentFilter(display: next, excludingWindows: []))
        guard active === stream else { return nil }
        displayID = next.displayID
        return displayID
    }

    private let videoQueue = DispatchQueue(label: "rcs.host.video.capture", qos: .userInteractive)
    private let audioQueue = DispatchQueue(label: "rcs.host.audio.capture", qos: .userInteractive)

    // Accumulates s16le stereo audio bytes into exact 10ms (1920 bytes = 480 frames * 4 bytes) packets.
    private var pcmAccumulator = Data(capacity: 4096)
    private let chunkBytes = 1920

    public static func hasScreenCapturePermission() -> Bool {
        CGPreflightScreenCaptureAccess()
    }

    @discardableResult
    public static func requestScreenCapturePermission() -> Bool {
        CGRequestScreenCaptureAccess()
    }

    public func start(fps: Int, captureAudio: Bool = true) async throws -> (width: Int, height: Int) {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let display = content.displays.first(where: { $0.displayID == CGMainDisplayID() }) ?? content.displays.first else {
            throw NSError(
                domain: "ScreenCaptureHost",
                code: -1,
                userInfo: [NSLocalizedDescriptionKey: "No active display found for ScreenCaptureKit."]
            )
        }

        // Keep capture resolution crisp and even-aligned (cap at 1920x1080 or native display points*scale if smaller)
        let nativeW = Int(display.width)
        let nativeH = Int(display.height)
        let width = max(2, nativeW & ~1)
        let height = max(2, nativeH & ~1)

        let filter = SCContentFilter(display: display, excludingWindows: [])
        let config = SCStreamConfiguration()
        config.scalesToFit = true
        config.preservesAspectRatio = false
        config.width = width
        config.height = height
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(max(1, fps)))
        config.queueDepth = 5 // one is held to repeat a still picture
        config.showsCursor = true
        config.capturesAudio = captureAudio
        config.excludesCurrentProcessAudio = true
        config.sampleRate = 48_000
        config.channelCount = 2

        let scStream = SCStream(filter: filter, configuration: config, delegate: self)
        try scStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
        if captureAudio {
            try scStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
        }

        try await scStream.startCapture()
        self.displayID = display.displayID
        self.stream = scStream
        return (width: width, height: height)
    }

    public func stop() async {
        guard let active = stream else { return }
        stream = nil
        try? await active.stopCapture()
        audioQueue.async { [weak self] in
            self?.pcmAccumulator.removeAll(keepingCapacity: false)
        }
    }
}

extension ScreenCaptureHost: SCStreamDelegate {
    public func stream(_ stream: SCStream, didStopWithError error: Error) {
        onError?(error)
    }
}

extension ScreenCaptureHost: SCStreamOutput {
    public func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard CMSampleBufferIsValid(sampleBuffer) else { return }

        switch type {
        case .screen:
            guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
            let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
            onVideoPixelBuffer?(pixelBuffer, pts)

        case .audio:
            handleAudioSampleBuffer(sampleBuffer)

        default:
            break
        }
    }

    private func handleAudioSampleBuffer(_ sampleBuffer: CMSampleBuffer) {
        guard let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(formatDesc) else {
            return
        }
        let asbd = asbdPtr.pointee
        let numSamples = CMSampleBufferGetNumSamples(sampleBuffer)
        guard numSamples > 0 else { return }

        var blockBuffer: CMBlockBuffer?
        var ablSizeNeeded = 0
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: &ablSizeNeeded,
            bufferListOut: nil,
            bufferListSize: 0,
            blockBufferAllocator: kCFAllocatorDefault,
            blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: 0,
            blockBufferOut: nil
        )
        guard ablSizeNeeded > 0 else { return }

        let ablRaw = UnsafeMutableRawPointer.allocate(
            byteCount: ablSizeNeeded,
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { ablRaw.deallocate() }
        let ablPtr = ablRaw.assumingMemoryBound(to: AudioBufferList.self)

        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: ablSizeNeeded,
            blockBufferAllocator: kCFAllocatorDefault,
            blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else { return }

        let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
        let isFloat = (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
        let isNonInterleaved = (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0
        let channels = Int(asbd.mChannelsPerFrame)

        if isFloat {
            var interleaved = [Int16](repeating: 0, count: numSamples * 2)
            if isNonInterleaved {
                guard let leftRaw = buffers.first?.mData else { return }
                let leftPtr = leftRaw.assumingMemoryBound(to: Float.self)
                let rightPtr: UnsafePointer<Float> = (buffers.count >= 2 && buffers[1].mData != nil)
                    ? UnsafePointer(buffers[1].mData!.assumingMemoryBound(to: Float.self))
                    : UnsafePointer(leftPtr)

                for i in 0..<numSamples {
                    let l = max(-1.0, min(1.0, leftPtr[i]))
                    let r = max(-1.0, min(1.0, rightPtr[i]))
                    interleaved[i * 2] = Int16(l * 32767.0).littleEndian
                    interleaved[i * 2 + 1] = Int16(r * 32767.0).littleEndian
                }
            } else if let raw = buffers.first?.mData, channels >= 1 {
                let floatPtr = raw.assumingMemoryBound(to: Float.self)
                for i in 0..<numSamples {
                    let l = max(-1.0, min(1.0, floatPtr[i * channels]))
                    let r = channels >= 2 ? max(-1.0, min(1.0, floatPtr[i * channels + 1])) : l
                    interleaved[i * 2] = Int16(l * 32767.0).littleEndian
                    interleaved[i * 2 + 1] = Int16(r * 32767.0).littleEndian
                }
            }

            interleaved.withUnsafeBytes { bytes in
                pcmAccumulator.append(contentsOf: bytes)
            }
        } else if asbd.mBitsPerChannel == 16, let raw = buffers.first?.mData, !isNonInterleaved, channels == 2 {
            pcmAccumulator.append(raw.assumingMemoryBound(to: UInt8.self), count: Int(buffers[0].mDataByteSize))
        }

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let baseTsUs: UInt64 = pts.isValid
            ? UInt64(max(0, CMTimeConvertScale(pts, timescale: 1_000_000, method: .default).value))
            : UInt64(Date().timeIntervalSince1970 * 1_000_000)

        var chunkOffsetUs: UInt64 = 0
        while pcmAccumulator.count >= chunkBytes {
            let chunk = Data(pcmAccumulator.prefix(chunkBytes))
            pcmAccumulator.removeFirst(chunkBytes)
            onAudioPcmFrame?(chunk, baseTsUs + chunkOffsetUs)
            chunkOffsetUs += 10_000
        }
    }
}
#endif
