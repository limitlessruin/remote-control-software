#if os(macOS)
import CoreMedia
import CoreVideo
import Foundation

/// ScreenCaptureKit delivers nothing while the screen is still, which would leave the last,
/// possibly heavily compressed, frame on the client. This keeps encoding that frame for a
/// moment so the picture sharpens, and answers keyframe requests while nothing moves.
final class StillFrameRefiner: @unchecked Sendable {
    /// Keeps going this long after the last change.
    static let refineSeconds = 1.5
    private static let interval = 0.05

    private let queue = DispatchQueue(label: "rcs.host.refine", qos: .userInteractive)
    /// Called on the queue before each frame. Set before the first frame.
    var beforeEncode: (() -> Void)?
    private let encode: (CVPixelBuffer, CMTime) -> Void
    private var timer: DispatchSourceTimer?
    private var last: CVPixelBuffer?
    private var lastPts = CMTime.invalid
    private var lastSent = 0.0
    private var refineUntil = 0.0

    init(encode: @escaping (CVPixelBuffer, CMTime) -> Void) {
        self.encode = encode
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + Self.interval, repeating: Self.interval)
        timer.setEventHandler { [weak self] in self?.tick() }
        timer.resume()
        self.timer = timer
    }

    deinit { timer?.cancel() }

    func push(_ buffer: CVPixelBuffer, pts: CMTime) {
        queue.async { [self] in
            last = buffer
            refineUntil = Self.now() + Self.refineSeconds
            send(buffer, pts: pts)
        }
    }

    /// Repeats the current picture, for example because a keyframe was requested.
    func refresh() {
        queue.async { [self] in refineUntil = Self.now() + Self.refineSeconds }
    }

    func stop() {
        queue.async { [self] in
            timer?.cancel()
            timer = nil
            last = nil
            beforeEncode = nil
        }
    }

    private static func now() -> Double { CMClockGetTime(CMClockGetHostTimeClock()).seconds }

    private func tick() {
        let now = Self.now()
        guard let last, now < refineUntil, now - lastSent >= Self.interval * 0.9 else { return }
        send(last, pts: CMClockGetTime(CMClockGetHostTimeClock()))
    }

    private func send(_ buffer: CVPixelBuffer, pts: CMTime) {
        // Repeated frames are stamped now, so a captured frame can carry a slightly older time.
        var pts = pts
        if lastPts.isValid, pts <= lastPts { pts = lastPts + CMTime(value: 1, timescale: 1000) }
        lastPts = pts
        lastSent = Self.now()
        beforeEncode?()
        encode(buffer, pts)
    }
}
#endif
