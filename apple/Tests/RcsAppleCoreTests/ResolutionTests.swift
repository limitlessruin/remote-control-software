#if os(macOS)
import CoreMedia
import XCTest
@testable import RcsAppleCore

final class ResolutionTests: XCTestCase {
    func testScaledSizeKeepsTheShape() {
        func size(_ w: Int32, _ h: Int32, _ max: UInt32) -> [Int32] {
            let s = H264VideoToolboxEncoder.scaledSize(width: w, height: h, maxHeight: max)
            return [s.width, s.height]
        }
        XCTAssertEqual(size(2560, 1440, 0), [2560, 1440])
        XCTAssertEqual(size(2560, 1440, 1080), [1920, 1080])
        XCTAssertEqual(size(1920, 1080, 1440), [1920, 1080])
        XCTAssertEqual(size(1710, 1106, 720), [1114, 720])
    }

    /// The client has to follow the size while the stream runs, in both directions.
    func testTheStreamChangesSizeWhileRunning() throws {
        let enc = try H264VideoToolboxEncoder(width: 1920, height: 1080, fps: 60, bitrateKbps: 8000)
        let dec = H264VideoToolboxDecoder()
        let lock = NSLock(); var shown = CGSize.zero
        dec.onFrameDecoded = { b, _ in
            lock.lock(); shown = CGSize(width: CVPixelBufferGetWidth(b), height: CVPixelBufferGetHeight(b)); lock.unlock()
        }
        enc.onEncodedFrame = { data, key, ts in dec.decode(annexB: data, timestampUs: ts, isKeyframeHint: key) }
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(nil, 1920, 1080, kCVPixelFormatType_32BGRA,
                            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
        for (max, width, height) in [(UInt32(0), 1920, 1080), (720, 1280, 720), (1080, 1920, 1080), (720, 1280, 720), (0, 1920, 1080)] {
            enc.setMaxHeight(max)
            for _ in 0..<5 {
                enc.encode(pixelBuffer: pb!, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()))
                usleep(16_000)
            }
            usleep(300_000)
            lock.lock(); let size = shown; lock.unlock()
            XCTAssertEqual(size, CGSize(width: width, height: height), "max \(max)")
        }
        enc.invalidate()
    }
}
#endif
