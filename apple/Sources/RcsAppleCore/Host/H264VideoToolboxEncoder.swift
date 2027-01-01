#if os(macOS)
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

/// Low-latency VideoToolbox H.264 hardware encoder for macOS Host mode.
/// Enforces zero B-frames (`AllowFrameReordering = false`) and outputs Annex-B with SPS+PPS inline on every IDR.
public final class H264VideoToolboxEncoder: @unchecked Sendable {
    public var onEncodedFrame: ((_ annexB: Data, _ isKeyframe: Bool, _ timestampUs: UInt64) -> Void)?

    private let lock = NSLock()
    private var session: VTCompressionSession?
    private let width: Int32
    private let height: Int32
    private let fps: Int32
    private var bitrateKbps: Int32
    private var forceKeyframeNext = true
    private var currentSize: (width: Int32, height: Int32)

    public init(width: Int32, height: Int32, fps: Int32, bitrateKbps: Int32) throws {
        // Ensure even dimensions for 4:2:0 H.264
        self.width = max(2, width & ~1)
        self.height = max(2, height & ~1)
        self.fps = max(1, fps)
        self.bitrateKbps = max(500, bitrateKbps)

        self.currentSize = (self.width, self.height)
        self.session = try Self.makeSession(width: self.width, height: self.height, fps: self.fps, bitrateKbps: self.bitrateKbps)
    }

    private static func makeSession(width: Int32, height: Int32, fps: Int32, bitrateKbps: Int32) throws -> VTCompressionSession {
        var newSession: VTCompressionSession?
        let encoderSpec: [CFString: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true,
        ]
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: width,
            height: height,
            codecType: kCMVideoCodecType_H264,
            encoderSpecification: encoderSpec as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: nil,
            refcon: nil,
            compressionSessionOut: &newSession
        )
        guard status == noErr, let created = newSession else {
            throw NSError(
                domain: "H264VideoToolboxEncoder",
                code: Int(status),
                userInfo: [NSLocalizedDescriptionKey: "VTCompressionSessionCreate failed (OSStatus \(status))"]
            )
        }

        VTSessionSetProperty(created, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(created, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(
            created,
            key: kVTCompressionPropertyKey_ProfileLevel,
            value: kVTProfileLevel_H264_High_AutoLevel
        )
        VTSessionSetProperty(
            created,
            key: kVTCompressionPropertyKey_ExpectedFrameRate,
            value: NSNumber(value: fps)
        )
        // A keyframe costs so much on a slow link that the picture visibly blurs each time.
        // Clients ask for one when they lose a frame, so regular ones are only a fallback.
        VTSessionSetProperty(
            created,
            key: kVTCompressionPropertyKey_MaxKeyFrameInterval,
            value: NSNumber(value: fps * 10)
        )
        VTSessionSetProperty(
            created,
            key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
            value: NSNumber(value: 10.0)
        )

        apply(bitrateKbps: bitrateKbps, to: created)

        VTCompressionSessionPrepareToEncodeFrames(created)
        return created
    }

    /// Encodes the picture no higher than this, or in its original size for 0. VideoToolbox does the scaling.
    public func setMaxHeight(_ maxHeight: UInt32) {
        lock.lock()
        let size = Self.scaledSize(width: width, height: height, maxHeight: maxHeight)
        guard session != nil, size != currentSize,
              let new = try? Self.makeSession(width: size.width, height: size.height, fps: fps, bitrateKbps: bitrateKbps)
        else {
            lock.unlock()
            return
        }
        let old = session
        session = new
        currentSize = size
        forceKeyframeNext = true
        lock.unlock()
        if let old {
            VTCompressionSessionCompleteFrames(old, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(old)
        }
    }

    static func scaledSize(width: Int32, height: Int32, maxHeight: UInt32) -> (width: Int32, height: Int32) {
        guard maxHeight > 0, maxHeight < UInt32(height) else { return (width, height) }
        let scaled = Int32((Double(width) * Double(maxHeight) / Double(height)).rounded())
        return (max(2, (scaled + 1) & ~1), max(2, Int32(maxHeight) & ~1))
    }

    deinit {
        invalidate()
    }

    private static func apply(bitrateKbps: Int32, to session: VTCompressionSession) {
        let avgBitrateBps = Int64(bitrateKbps) * 1000
        VTSessionSetProperty(
            session,
            key: kVTCompressionPropertyKey_AverageBitRate,
            value: NSNumber(value: avgBitrateBps)
        )
        // Soft peak data rate limit (bytes per second, window = 1.0s)
        let bytesPerSec = Double(avgBitrateBps) * 1.25 / 8.0
        let limits: [NSNumber] = [NSNumber(value: bytesPerSec), NSNumber(value: 1.0)]
        VTSessionSetProperty(
            session,
            key: kVTCompressionPropertyKey_DataRateLimits,
            value: limits as CFArray
        )
    }

    /// Follows the bandwidth estimate. Changes below 4% are not worth disturbing the encoder.
    public func setBitrate(kbps: Int32) {
        lock.lock()
        defer { lock.unlock() }
        guard let session, kbps > 0, abs(kbps - bitrateKbps) > bitrateKbps / 25 else { return }
        bitrateKbps = kbps
        Self.apply(bitrateKbps: kbps, to: session)
    }

    public func forceNextKeyframe() {
        lock.lock()
        forceKeyframeNext = true
        lock.unlock()
    }

    public func invalidate() {
        lock.lock()
        let old = session
        session = nil
        lock.unlock()
        if let old {
            VTCompressionSessionCompleteFrames(old, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(old)
        }
    }

    public func encode(pixelBuffer: CVPixelBuffer, presentationTimeStamp: CMTime) {
        lock.lock()
        guard let activeSession = session else {
            lock.unlock()
            return
        }
        let shouldForce = forceKeyframeNext
        forceKeyframeNext = false
        lock.unlock()

        var frameProperties: CFDictionary?
        if shouldForce {
            frameProperties = [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary
        }

        let tsUs: UInt64 = presentationTimeStamp.isValid
            ? UInt64(max(0, CMTimeConvertScale(presentationTimeStamp, timescale: 1_000_000, method: .default).value))
            : UInt64(Date().timeIntervalSince1970 * 1_000_000)

        var infoFlags = VTEncodeInfoFlags()
        VTCompressionSessionEncodeFrame(
            activeSession,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: presentationTimeStamp,
            duration: CMTime(value: 1, timescale: fps),
            frameProperties: frameProperties,
            infoFlagsOut: &infoFlags
        ) { [weak self] status, _, sampleBuffer in
            guard let self, status == noErr, let sampleBuffer else { return }
            let isKeyframe = Self.isSampleBufferKeyframe(sampleBuffer)
            guard let annexB = H264AnnexBParser.makeAnnexB(from: sampleBuffer, isKeyframe: isKeyframe) else {
                return
            }
            self.onEncodedFrame?(annexB, isKeyframe, tsUs)
        }
    }

    private static func isSampleBufferKeyframe(_ sampleBuffer: CMSampleBuffer) -> Bool {
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
              let first = attachments.first else {
            return true
        }
        let notSync = (first[kCMSampleAttachmentKey_NotSync] as? Bool) ?? false
        return !notSync
    }
}
#endif
