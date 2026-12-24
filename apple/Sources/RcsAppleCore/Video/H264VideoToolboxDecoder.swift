import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

public final class H264VideoToolboxDecoder: @unchecked Sendable {
    public var onFrameDecoded: ((CVPixelBuffer, UInt64) -> Void)?
    public var onNeedsKeyframe: (() -> Void)?

    private let lock = NSLock()
    private var formatDescription: CMVideoFormatDescription?
    private var session: VTDecompressionSession?
    private var cachedSPS: Data?
    private var cachedPPS: Data?
    private var awaitingKeyframe = true
    private var lastKeyframeRequestTime: CFAbsoluteTime = 0

    public init() {}

    deinit {
        invalidate()
    }

    public func invalidate() {
        lock.lock()
        let oldSession = session
        session = nil
        formatDescription = nil
        cachedSPS = nil
        cachedPPS = nil
        awaitingKeyframe = true
        lock.unlock()

        if let oldSession {
            VTDecompressionSessionInvalidate(oldSession)
        }
    }

    /// Decodes a complete Annex-B H.264 access unit (IDR keyframes carry inline SPS/PPS).
    public func decode(annexB: Data, timestampUs: UInt64, isKeyframeHint: Bool) {
        let units = H264AnnexBParser.parseNALUnits(from: annexB)
        guard !units.isEmpty else { return }

        var newSPS: Data?
        var newPPS: Data?
        var hasIDR = isKeyframeHint
        var vclUnits: [H264NALUnit] = []
        vclUnits.reserveCapacity(units.count)

        for unit in units {
            if unit.isSPS {
                newSPS = unit.payload
            } else if unit.isPPS {
                newPPS = unit.payload
            } else if unit.isVCL {
                if unit.isIDR {
                    hasIDR = true
                }
                vclUnits.append(unit)
            }
        }

        lock.lock()

        var paramsChanged = false
        if let sps = newSPS, sps != cachedSPS {
            cachedSPS = sps
            paramsChanged = true
        }
        if let pps = newPPS, pps != cachedPPS {
            cachedPPS = pps
            paramsChanged = true
        }

        if paramsChanged || session == nil {
            if let sps = cachedSPS, let pps = cachedPPS {
                if !recreateSessionLocked(sps: sps, pps: pps) {
                    lock.unlock()
                    requestKeyframeThrottled()
                    return
                }
            }
        }

        guard let activeSession = session, let activeFormat = formatDescription else {
            lock.unlock()
            requestKeyframeThrottled()
            return
        }

        if awaitingKeyframe {
            if !hasIDR {
                lock.unlock()
                requestKeyframeThrottled()
                return
            }
            awaitingKeyframe = false
        }

        lock.unlock()

        guard !vclUnits.isEmpty else { return }

        let avcc = H264AnnexBParser.makeAVCCPayload(from: vclUnits)
        guard !avcc.isEmpty else { return }

        var blockBuffer: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: avcc.count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard createStatus == kCMBlockBufferNoErr, let blockBuffer else { return }

        let replaceStatus = avcc.withUnsafeBytes { rawBuf -> OSStatus in
            guard let ptr = rawBuf.baseAddress else { return kCMBlockBufferBadPointerParameterErr }
            return CMBlockBufferReplaceDataBytes(
                with: ptr,
                blockBuffer: blockBuffer,
                offsetIntoDestination: 0,
                dataLength: avcc.count
            )
        }
        guard replaceStatus == kCMBlockBufferNoErr else { return }

        var sampleSize = avcc.count
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: CMTimeValue(timestampUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )

        var sampleBuffer: CMSampleBuffer?
        let sbStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: activeFormat,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard sbStatus == noErr, let sampleBuffer else { return }

        let decodeFlags: VTDecodeFrameFlags = [._EnableAsynchronousDecompression]
        var infoFlags = VTDecodeInfoFlags()

        let decodeStatus = VTDecompressionSessionDecodeFrame(
            activeSession,
            sampleBuffer: sampleBuffer,
            flags: decodeFlags,
            infoFlagsOut: &infoFlags
        ) { [weak self] status, _, imageBuffer, pts, _ in
            guard let self else { return }
            guard status == noErr, let pixelBuffer = imageBuffer else {
                if status == kVTInvalidSessionErr {
                    self.resetForRecovery()
                }
                return
            }
            let outTs = pts.isValid ? UInt64(max(0, CMTimeConvertScale(pts, timescale: 1_000_000, method: .default).value)) : timestampUs
            self.onFrameDecoded?(pixelBuffer, outTs)
        }

        if decodeStatus == kVTInvalidSessionErr {
            resetForRecovery()
        } else if decodeStatus != noErr {
            requestKeyframeThrottled()
        }
    }

    private func resetForRecovery() {
        lock.lock()
        let oldSession = session
        session = nil
        awaitingKeyframe = true
        lock.unlock()

        if let oldSession {
            VTDecompressionSessionInvalidate(oldSession)
        }
        requestKeyframeThrottled()
    }

    private func requestKeyframeThrottled() {
        let now = CFAbsoluteTimeGetCurrent()
        lock.lock()
        let shouldRequest = (now - lastKeyframeRequestTime) >= 0.4
        if shouldRequest {
            lastKeyframeRequestTime = now
        }
        lock.unlock()
        if shouldRequest {
            onNeedsKeyframe?()
        }
    }

    private func recreateSessionLocked(sps: Data, pps: Data) -> Bool {
        if let old = session {
            VTDecompressionSessionInvalidate(old)
            session = nil
        }
        formatDescription = nil

        var newFormatDesc: CMVideoFormatDescription?
        let formatStatus: OSStatus = sps.withUnsafeBytes { spsBuf in
            pps.withUnsafeBytes { ppsBuf in
                guard let spsBase = spsBuf.bindMemory(to: UInt8.self).baseAddress,
                      let ppsBase = ppsBuf.bindMemory(to: UInt8.self).baseAddress else {
                    return kCMFormatDescriptionError_InvalidParameter
                }
                let pointers: [UnsafePointer<UInt8>] = [spsBase, ppsBase]
                let sizes: [Int] = [sps.count, pps.count]
                return pointers.withUnsafeBufferPointer { ptrBuf in
                    sizes.withUnsafeBufferPointer { sizeBuf in
                        CMVideoFormatDescriptionCreateFromH264ParameterSets(
                            allocator: kCFAllocatorDefault,
                            parameterSetCount: 2,
                            parameterSetPointers: ptrBuf.baseAddress!,
                            parameterSetSizes: sizeBuf.baseAddress!,
                            nalUnitHeaderLength: 4,
                            formatDescriptionOut: &newFormatDesc
                        )
                    }
                }
            }
        }

        guard formatStatus == noErr, let newFormatDesc else {
            return false
        }

        let destinationAttributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferMetalCompatibilityKey: true,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]

        var newSession: VTDecompressionSession?
        let sessionStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: newFormatDesc,
            decoderSpecification: nil,
            imageBufferAttributes: destinationAttributes as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &newSession
        )

        guard sessionStatus == noErr, let newSession else {
            return false
        }

        VTSessionSetProperty(newSession, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)

        self.formatDescription = newFormatDesc
        self.session = newSession
        return true
    }
}
