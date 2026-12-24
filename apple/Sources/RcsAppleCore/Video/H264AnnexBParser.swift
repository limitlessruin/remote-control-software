import CoreMedia
import Foundation

public struct H264NALUnit: Equatable, Sendable {
    public let nalType: UInt8
    public let payload: Data

    public init(payload: Data) {
        self.payload = payload
        self.nalType = payload.first.map { $0 & 0x1F } ?? 0
    }

    public var isSPS: Bool { nalType == 7 }
    public var isPPS: Bool { nalType == 8 }
    public var isIDR: Bool { nalType == 5 }
    public var isVCL: Bool { nalType >= 1 && nalType <= 5 }
}

public enum H264AnnexBParser {
    /// Splits an Annex-B H.264 byte stream (00 00 01 or 00 00 00 01 start codes) into raw NAL units without start codes.
    public static func parseNALUnits(from data: Data) -> [H264NALUnit] {
        guard data.count >= 4 else { return [] }

        return data.withUnsafeBytes { rawBuffer -> [H264NALUnit] in
            guard let bytes = rawBuffer.bindMemory(to: UInt8.self).baseAddress else {
                return []
            }
            let count = rawBuffer.count
            var starts: [(nalStart: Int, scStart: Int)] = []
            starts.reserveCapacity(8)

            var i = 0
            while i + 3 <= count {
                if bytes[i] == 0 && bytes[i + 1] == 0 {
                    if bytes[i + 2] == 1 {
                        starts.append((nalStart: i + 3, scStart: i))
                        i += 3
                        continue
                    } else if i + 4 <= count && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                        starts.append((nalStart: i + 4, scStart: i))
                        i += 4
                        continue
                    }
                }
                i += 1
            }

            guard !starts.isEmpty else { return [] }

            var units: [H264NALUnit] = []
            units.reserveCapacity(starts.count)

            for idx in 0..<starts.count {
                let nalStart = starts[idx].nalStart
                let nalEnd = (idx + 1 < starts.count) ? starts[idx + 1].scStart : count
                guard nalStart < nalEnd else { continue }
                let slice = Data(bytes: bytes.advanced(by: nalStart), count: nalEnd - nalStart)
                units.append(H264NALUnit(payload: slice))
            }
            return units
        }
    }

    /// Converts raw NAL units into 4-byte big-endian length-prefixed AVCC payload suitable for VideoToolbox decoding.
    public static func makeAVCCPayload(from units: [H264NALUnit]) -> Data {
        let totalLength = units.reduce(0) { $0 + 4 + $1.payload.count }
        var output = Data(capacity: totalLength)
        for unit in units {
            var lengthBE = UInt32(unit.payload.count).bigEndian
            withUnsafeBytes(of: &lengthBE) { output.append(contentsOf: $0) }
            output.append(unit.payload)
        }
        return output
    }

    /// Converts an encoded AVCC CMSampleBuffer from VideoToolbox into Annex-B (00 00 00 01 start codes).
    /// On keyframes, prepends inline SPS and PPS parameter sets per the RCS media contract.
    public static func makeAnnexB(from sampleBuffer: CMSampleBuffer, isKeyframe: Bool) -> Data? {
        guard let dataBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else {
            return nil
        }

        var totalLength = 0
        var dataPointer: UnsafeMutablePointer<Int8>?
        let status = CMBlockBufferGetDataPointer(
            dataBuffer,
            atOffset: 0,
            lengthAtOffsetOut: nil,
            totalLengthOut: &totalLength,
            dataPointerOut: &dataPointer
        )
        guard status == kCMBlockBufferNoErr, let basePtr = dataPointer, totalLength > 0 else {
            return nil
        }

        let startCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]
        var output = Data(capacity: totalLength + 128)
        var nalLengthHeaderSize = 4

        if let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
            var headerSize: Int32 = 4
            var paramSetCount = 0
            let countStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                formatDesc,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: &paramSetCount,
                nalUnitHeaderLengthOut: &headerSize
            )
            if countStatus == noErr {
                nalLengthHeaderSize = max(1, Int(headerSize))
                if isKeyframe && paramSetCount > 0 {
                    for index in 0..<paramSetCount {
                        var psPtr: UnsafePointer<UInt8>?
                        var psSize = 0
                        let psStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                            formatDesc,
                            parameterSetIndex: index,
                            parameterSetPointerOut: &psPtr,
                            parameterSetSizeOut: &psSize,
                            parameterSetCountOut: nil,
                            nalUnitHeaderLengthOut: nil
                        )
                        if psStatus == noErr, let psPtr, psSize > 0 {
                            output.append(contentsOf: startCode)
                            output.append(psPtr, count: psSize)
                        }
                    }
                }
            }
        }

        let rawPtr = UnsafeRawPointer(basePtr).assumingMemoryBound(to: UInt8.self)
        var offset = 0
        while offset + nalLengthHeaderSize <= totalLength {
            var nalLength = 0
            for b in 0..<nalLengthHeaderSize {
                nalLength = (nalLength << 8) | Int(rawPtr[offset + b])
            }
            offset += nalLengthHeaderSize
            guard nalLength > 0, offset + nalLength <= totalLength else {
                break
            }
            output.append(contentsOf: startCode)
            output.append(rawPtr.advanced(by: offset), count: nalLength)
            offset += nalLength
        }

        return output.isEmpty ? nil : output
    }
}
