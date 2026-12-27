#if os(macOS)
import AppKit
import CoreMedia
import XCTest
@testable import RcsAppleCore

final class StillFrameTests: XCTestCase {
    private let w = 1280, h = 720

    /// A page of small text, scrolled by `offset`.
    private func page(_ offset: Int) -> CVPixelBuffer {
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_32BGRA, [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
        let b = pb!
        CVPixelBufferLockBaseAddress(b, []); defer { CVPixelBufferUnlockBaseAddress(b, []) }
        let ctx = CGContext(data: CVPixelBufferGetBaseAddress(b), width: w, height: h, bitsPerComponent: 8,
                            bytesPerRow: CVPixelBufferGetBytesPerRow(b), space: CGColorSpaceCreateDeviceRGB(),
                            bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)!
        ctx.setFillColor(gray: 0.12, alpha: 1); ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
        let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.monospacedSystemFont(ofSize: 11, weight: .regular), .foregroundColor: NSColor.white]
        for row in 0..<50 {
            let n = row + offset
            ("\(n) let v\(n * 7919) = f(\(n * 104729), \"\(n * 31337)\") 远程画面 清晰度 " as NSString)
                .appending(String(n * 15485863)).appending(" return x\(n * 6151) == y\(n * 3571) // \(n * 999983) comment text")
                .draw(at: NSPoint(x: 8, y: row * 14), withAttributes: attrs)
        }
        return b
    }

    private func luma(_ b: CVPixelBuffer) -> [Float] {
        CVPixelBufferLockBaseAddress(b, .readOnly); defer { CVPixelBufferUnlockBaseAddress(b, .readOnly) }
        var out = [Float](); out.reserveCapacity(w * h)
        let bgra = CVPixelBufferGetPlaneCount(b) == 0
        let base = (bgra ? CVPixelBufferGetBaseAddress(b) : CVPixelBufferGetBaseAddressOfPlane(b, 0))!.assumingMemoryBound(to: UInt8.self)
        let stride = bgra ? CVPixelBufferGetBytesPerRow(b) : CVPixelBufferGetBytesPerRowOfPlane(b, 0)
        for y in 0..<h { for x in 0..<w {
            // The page is gray, so any BGRA channel is the luma; scale it to video range.
            out.append(bgra ? 16 + Float(base[y * stride + x * 4 + 1]) * 219 / 255 : Float(base[y * stride + x]))
        } }
        return out
    }

    /// PSNR of what the client shows after a fast scroll stops.
    private func sharpness(refine: Bool) throws -> Double {
        let enc = try H264VideoToolboxEncoder(width: Int32(w), height: Int32(h), fps: 60, bitrateKbps: 3000)
        let dec = H264VideoToolboxDecoder()
        let lock = NSLock(); var shown: CVPixelBuffer?
        dec.onFrameDecoded = { b, _ in lock.lock(); shown = b; lock.unlock() }
        enc.onEncodedFrame = { data, key, ts in dec.decode(annexB: data, timestampUs: ts, isKeyframeHint: key) }
        let refiner = StillFrameRefiner { enc.encode(pixelBuffer: $0, presentationTimeStamp: $1) }
        let pages = (0..<30).map { page($0 * 3) }
        for p in pages {
            let pts = CMClockGetTime(CMClockGetHostTimeClock())
            if refine { refiner.push(p, pts: pts) } else { enc.encode(pixelBuffer: p, presentationTimeStamp: pts) }
            usleep(16_000)
        }
        usleep(2_200_000)
        lock.lock(); defer { lock.unlock() }
        let a = luma(try XCTUnwrap(shown)), b = luma(pages.last!)
        let mse = zip(a, b).reduce(0.0) { $0 + Double(($1.0 - $1.1) * ($1.0 - $1.1)) } / Double(a.count)
        refiner.stop(); enc.invalidate()
        return 10 * log10(255 * 255 / max(mse, 0.001))
    }

    func testStillPictureSharpensAfterScrolling() throws {
        let before = try sharpness(refine: false), after = try sharpness(refine: true)
        print("PSNR without refinement \(before), with \(after)")
        XCTAssertGreaterThan(after, before + 6)
    }

    func testStretchCoversTheWholeView() {
        let video = CGSize(width: 2560, height: 1440), view = CGSize(width: 1180, height: 820)
        let p = AspectFitMapper.normalizedPoint(viewPoint: CGPoint(x: 295, y: 205), videoSize: video, viewSize: view, stretch: true)
        XCTAssertEqual(p.x, 0.25, accuracy: 0.001)
        XCTAssertEqual(p.y, 0.25, accuracy: 0.001)
    }
}
#endif
