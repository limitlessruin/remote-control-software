import CoreMedia
import CoreVideo
import Foundation
import RcsAppleCore
import RcsFFI
import XCTest

final class RcsAppleCoreTests: XCTestCase {
    func testAnnexBParsingAndAvccConversion() {
        // 4-byte start code SPS (0x67), 3-byte start code PPS (0x68), 4-byte start code IDR (0x65)
        let bytes: [UInt8] = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E,
            0x00, 0x00, 0x01, 0x68, 0xCE, 0x3C, 0x80,
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x01, 0x02,
        ]
        let units = H264AnnexBParser.parseNALUnits(from: Data(bytes))
        XCTAssertEqual(units.count, 3)
        XCTAssertTrue(units[0].isSPS)
        XCTAssertEqual(units[0].payload, Data([0x67, 0x42, 0x00, 0x1E]))
        XCTAssertTrue(units[1].isPPS)
        XCTAssertEqual(units[1].payload, Data([0x68, 0xCE, 0x3C, 0x80]))
        XCTAssertTrue(units[2].isIDR)
        XCTAssertTrue(units[2].isVCL)

        let avcc = H264AnnexBParser.makeAVCCPayload(from: [units[2]])
        XCTAssertEqual(avcc, Data([0x00, 0x00, 0x00, 0x05, 0x65, 0x88, 0x84, 0x01, 0x02]))
    }

    func testHidKeyMapperRoundtripAndModifierSwap() {
        // A, Z, Return, Escape, F9, LeftArrow
        let pairs: [(UInt16, UInt16)] = [
            (0x00, 0x04), // A
            (0x06, 0x1D), // Z
            (0x24, 0x28), // Return
            (0x35, 0x29), // Escape
            (0x65, 0x42), // F9
            (0x7B, 0x50), // LeftArrow
        ]
        for (mac, hid) in pairs {
            XCTAssertEqual(HidKeyMapper.macKeyCodeToHid(mac), hid)
            XCTAssertEqual(HidKeyMapper.hidToMacKeyCode(hid), mac)
        }

        // Cmd <-> Ctrl swap
        XCTAssertEqual(
            HidKeyMapper.macKeyCodeToHid(0x37, swapCommandAndControl: true),
            HidKeyMapper.hidLeftControl
        )
        XCTAssertEqual(
            HidKeyMapper.macKeyCodeToHid(0x3B, swapCommandAndControl: true),
            HidKeyMapper.hidLeftGUI
        )
    }

    func testHeldInputsAreReleasedOnceAndOnlyIfPressed() {
        func key(_ hid: UInt16, _ pressed: Bool) -> FfiInputEvent { .key(hidUsage: hid, pressed: pressed) }
        let ctrl = HidKeyMapper.hidLeftControl
        var held = HeldInputs()
        XCTAssertFalse(held.update(key(0xE3, false)), "never pressed")
        XCTAssertTrue(held.release().isEmpty)

        XCTAssertTrue(held.update(key(ctrl, true)))
        XCTAssertTrue(held.update(key(0x04, true)))
        XCTAssertTrue(held.update(key(0x04, true)), "keys repeat")
        XCTAssertTrue(held.update(.mouseButton(button: .left, pressed: true)))
        XCTAssertTrue(held.update(.mouseMoveRelative(dx: 1, dy: 1)))
        XCTAssertTrue(held.update(key(0x05, true)))
        XCTAssertTrue(held.update(key(0x05, false)))
        // The window loses focus.
        XCTAssertEqual(
            held.release(),
            [.mouseButton(button: .left, pressed: false), key(0x04, false), key(ctrl, false)]
        )
        // The real releases come later, if at all.
        XCTAssertFalse(held.update(key(0x04, false)))
        XCTAssertFalse(held.update(.mouseButton(button: .left, pressed: false)))
        XCTAssertTrue(held.release().isEmpty)
        XCTAssertTrue(held.update(key(0x04, true)))
        XCTAssertTrue(held.update(key(0x04, false)))
    }

    func testReleasingCommandReleasesOnlyOrdinaryKeys() {
        var held = HeldInputs()
        for hid in [HidKeyMapper.hidLeftControl, 0x06, HidKeyMapper.hidLeftShift] {
            XCTAssertTrue(held.update(.key(hidUsage: hid, pressed: true)))
        }
        XCTAssertTrue(held.update(.mouseButton(button: .left, pressed: true)))
        XCTAssertEqual(held.release(where: HeldInputs.isOrdinaryKey), [.key(hidUsage: 0x06, pressed: false)])
        XCTAssertEqual(held.release().count, 3)
    }

    func testModifiersOfBothSidesAreToldApart() {
        let shift: UInt = 1 << 17
        // Left and right Shift are down, then the left one is released.
        XCTAssertEqual(HidKeyMapper.isModifierDown(macKeyCode: 0x3C, flags: shift | 0x6), true)
        XCTAssertEqual(HidKeyMapper.isModifierDown(macKeyCode: 0x38, flags: shift | 0x4), false)
        XCTAssertEqual(HidKeyMapper.isModifierDown(macKeyCode: 0x3C, flags: 0), false)
        // Without the bits of the sides, the general flag decides.
        XCTAssertEqual(HidKeyMapper.isModifierDown(macKeyCode: 0x38, flags: shift), true)
        XCTAssertNil(HidKeyMapper.isModifierDown(macKeyCode: 0x39, flags: 1 << 16))
    }

    func testAspectFitMapperLetterboxAndPillarbox() {
        // 16:9 video in 16:10 view -> letterboxed vertically
        let rect = AspectFitMapper.videoRect(
            videoSize: CGSize(width: 1920, height: 1080),
            viewSize: CGSize(width: 1600, height: 1000)
        )
        XCTAssertEqual(rect.width, 1600, accuracy: 0.01)
        XCTAssertEqual(rect.height, 900, accuracy: 0.01)
        XCTAssertEqual(rect.minY, 50, accuracy: 0.01)

        let center = AspectFitMapper.normalizedPoint(
            viewPoint: CGPoint(x: 800, y: 500),
            videoSize: CGSize(width: 1920, height: 1080),
            viewSize: CGSize(width: 1600, height: 1000)
        )
        XCTAssertEqual(center.x, 0.5, accuracy: 0.001)
        XCTAssertEqual(center.y, 0.5, accuracy: 0.001)

        // Points inside top black bar clamp cleanly to y = 0.0
        let topBar = AspectFitMapper.normalizedPoint(
            viewPoint: CGPoint(x: 800, y: 10),
            videoSize: CGSize(width: 1920, height: 1080),
            viewSize: CGSize(width: 1600, height: 1000)
        )
        XCTAssertEqual(topBar.y, 0.0, accuracy: 0.001)
    }

    func testCursorIsDrawnWhereTheHostPutsIt() {
        let video = CGSize(width: 1920, height: 1080), view = CGSize(width: 1600, height: 1000)
        for stretch in [false, true] {
            let point = AspectFitMapper.viewPoint(normalized: CGPoint(x: 0.25, y: 0.75), videoSize: video,
                                                  viewSize: view, stretch: stretch)
            let back = AspectFitMapper.normalizedPoint(viewPoint: point, videoSize: video, viewSize: view, stretch: stretch)
            XCTAssertEqual(back.x, 0.25, accuracy: 0.001)
            XCTAssertEqual(back.y, 0.75, accuracy: 0.001)
        }
    }

    #if os(macOS)
    func testSystemShortcutKeysCarryTheFunctionFlag() {
        XCTAssertEqual(HidKeyMapper.functionFlags(hid: 0x44), .maskSecondaryFn) // F11
        XCTAssertTrue(HidKeyMapper.functionFlags(hid: 0x52).contains(.maskNumericPad)) // up arrow
        XCTAssertEqual(HidKeyMapper.functionFlags(hid: 0x07), [])
    }
    #endif

    func testVirtualMouseStaysOnScreenAndOffTheCursor() {
        let size = CGSize(width: 112, height: 124)
        for view in [CGSize(width: 402, height: 874), CGSize(width: 874, height: 402), CGSize(width: 1180, height: 820)] {
            var onLeft = false
            for y in stride(from: 0, through: view.height, by: 20) {
                let forth = Array(stride(from: 0, through: view.width, by: 2))
                for x in forth + forth.reversed() {
                    let cursor = CGPoint(x: x, y: y)
                    let place = VirtualMouseLayout.frame(cursor: cursor, size: size, gap: 16, margin: 8,
                                                         in: view, wasOnLeft: onLeft)
                    onLeft = place.onLeft
                    XCTAssertTrue(CGRect(origin: .zero, size: view).contains(place.frame), "\(cursor) \(view)")
                    XCTAssertFalse(place.frame.contains(cursor))
                }
            }
        }
        // It keeps its side while there is room.
        let middle = CGPoint(x: 590, y: 300), ipad = CGSize(width: 1180, height: 820)
        for side in [false, true] {
            XCTAssertEqual(VirtualMouseLayout.frame(cursor: middle, size: size, gap: 16, margin: 8, in: ipad,
                                                    wasOnLeft: side).onLeft, side)
        }
    }

    func testTrackpadMotionIsPreciseWhenSlowAndStaysInside() {
        let rect = CGRect(x: 0, y: 50, width: 1000, height: 500)
        let start = CGPoint(x: 0.5, y: 0.5)
        let slow = TrackpadMotion.moved(start, by: CGPoint(x: 10, y: -5), speed: 0, in: rect)
        XCTAssertEqual(slow.x, 0.51, accuracy: 0.0001)
        XCTAssertEqual(slow.y, 0.49, accuracy: 0.0001)
        XCTAssertGreaterThan(TrackpadMotion.moved(start, by: CGPoint(x: 10, y: 0), speed: 800, in: rect).x, slow.x)
        XCTAssertEqual(TrackpadMotion.moved(start, by: CGPoint(x: 9000, y: -9000), speed: 0, in: rect), CGPoint(x: 1, y: 0))
        XCTAssertEqual(TrackpadMotion.moved(start, by: CGPoint(x: 9, y: 9), speed: 0, in: .zero), start)
    }

    func testStretchFillsAnIpadButNotAnUprightPhone() {
        let video = CGSize(width: 2560, height: 1440)
        let ipad = CGSize(width: 1180, height: 820)
        XCTAssertEqual(AspectFitMapper.videoRect(videoSize: video, viewSize: ipad, stretch: true),
                       CGRect(origin: .zero, size: ipad))
        let phone = CGSize(width: 402, height: 874)
        XCTAssertEqual(AspectFitMapper.videoRect(videoSize: video, viewSize: phone, stretch: true),
                       AspectFitMapper.videoRect(videoSize: video, viewSize: phone))
    }

    func testFfiLoopbackHostAndClient() throws {
        final class TestHostCallback: RcsHostCallback {
            func onPower(action: FfiPowerAction) {}
            let inputExpectation: XCTestExpectation
            var receivedInput: FfiInputEvent?
            init(inputExpectation: XCTestExpectation) {
                self.inputExpectation = inputExpectation
            }
            func onClientConnected(peerAddr: String, clientName: String, profile: FfiStreamProfile) {}
            func onClientDisconnected(peerAddr: String) {}
            func onInput(event: FfiInputEvent) {
                receivedInput = event
                inputExpectation.fulfill()
            }
            func onRequestKeyframe() {}
            func onClipboardText(text: String) {}
        }

        final class TestClientCallback: RcsClientCallback {
            func onDisplay(info: FfiDisplayInfo) {}
            let videoExpectation: XCTestExpectation
            var receivedFrame: FfiVideoFrame?
            init(videoExpectation: XCTestExpectation) {
                self.videoExpectation = videoExpectation
            }
            func onVideoFrame(frame: FfiVideoFrame) {
                receivedFrame = frame
                videoExpectation.fulfill()
            }
            func onConnectStage(stage: FfiConnectStage) {}
            func onWallpaper(jpeg: Data) {}
            func onAudioFrame(frame: FfiAudioFrame) {}
            func onClipboardText(text: String) {}
            func onDisconnected(reason: String) {}
        }

        let inputExp = expectation(description: "Host received input")
        let videoExp = expectation(description: "Client received video frame")

        let hostCb = TestHostCallback(inputExpectation: inputExp)
        let host = try RcsHost.start(
            bindAddr: "127.0.0.1:0",
            token: "test-token",
            hostName: "apple-test-host",
            width: 1280,
            height: 720,
            fps: 60,
            videoCodec: .h264AnnexB,
            callback: hostCb
        )
        defer { host.stop() }

        let port = host.localPort()
        XCTAssertGreaterThan(port, 0)

        let clientCb = TestClientCallback(videoExpectation: videoExp)
        let client = try RcsClient.connect(
            serverAddr: "127.0.0.1:\(port)",
            token: "test-token",
            clientName: "apple-test-client",
            profile: .gaming,
            cancel: ConnectCancel(),
            callback: clientCb
        )
        defer { client.disconnect() }

        let info = client.sessionInfo()
        XCTAssertEqual(info.hostName, "apple-test-host")
        XCTAssertEqual(info.width, 1280)
        XCTAssertEqual(info.height, 720)
        XCTAssertEqual(info.route, .direct)

        try client.sendInput(event: .mouseMoveRelative(dx: 15, dy: -9))
        let payload = Data([0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E])
        host.pushVideoFrame(codec: .h264AnnexB, isKeyframe: true, timestampUs: 12345, data: payload)

        wait(for: [inputExp, videoExp], timeout: 5.0)
        XCTAssertEqual(hostCb.receivedInput, .mouseMoveRelative(dx: 15, dy: -9))
        XCTAssertEqual(clientCb.receivedFrame?.data, payload)
        XCTAssertEqual(clientCb.receivedFrame?.isKeyframe, true)
    }

    func testConnectionRouteDisplayNames() {
        XCTAssertEqual(FfiConnectionRoute.direct.displayName, "Direct")
        XCTAssertEqual(FfiConnectionRoute.p2pHolePunched.displayName, "P2P")
        XCTAssertEqual(FfiConnectionRoute.publicRelay.displayName, "Relay")
    }

    func testFfiHostStartWithRelayLoopback() throws {
        final class NoopHostCallback: RcsHostCallback {
            func onPower(action: FfiPowerAction) {}
            func onClientConnected(peerAddr: String, clientName: String, profile: FfiStreamProfile) {}
            func onClientDisconnected(peerAddr: String) {}
            func onInput(event: FfiInputEvent) {}
            func onRequestKeyframe() {}
            func onClipboardText(text: String) {}
        }

        let host = try RcsHost.startWithRelay(
            bindAddr: "127.0.0.1:0",
            token: "relay-test-token",
            hostName: "apple-relay-test-host",
            width: 1280,
            height: 720,
            fps: 60,
            videoCodec: .h264AnnexB,
            relayAddr: nil,
            relayToken: "",
            deviceId: "123-456-789",
            callback: NoopHostCallback()
        )
        defer { host.stop() }
        XCTAssertGreaterThan(host.localPort(), 0)
    }

    #if os(macOS)
    @MainActor
    func testHostDeviceIdGenerationAndPersistence() throws {
        let suiteName = "com.limitlessruin.rcs.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let generated = RcsHostController.loadOrGenerateDeviceId(defaults: defaults)
        let pattern = #"^\d{3}-\d{3}-\d{3}$"#
        XCTAssertNotNil(generated.range(of: pattern, options: .regularExpression))

        let reloaded = RcsHostController.loadOrGenerateDeviceId(defaults: defaults)
        XCTAssertEqual(generated, reloaded)
    }
    #endif

    #if os(macOS)
    func testVideoToolboxEncodeAndDecodeRoundtrip() throws {
        let width = 320
        let height = 180
        let encoder = try H264VideoToolboxEncoder(width: Int32(width), height: Int32(height), fps: 60, bitrateKbps: 2000)
        let decoder = H264VideoToolboxDecoder()

        let decodeExp = expectation(description: "VideoToolbox decoded keyframe")
        var decodedSize: (Int, Int)?
        var sawInlineSpsPps = false

        decoder.onFrameDecoded = { pixelBuffer, _ in
            decodedSize = (CVPixelBufferGetWidth(pixelBuffer), CVPixelBufferGetHeight(pixelBuffer))
            decodeExp.fulfill()
        }

        encoder.onEncodedFrame = { annexB, isKeyframe, tsUs in
            let units = H264AnnexBParser.parseNALUnits(from: annexB)
            if isKeyframe {
                let hasSps = units.contains(where: \.isSPS)
                let hasPps = units.contains(where: \.isPPS)
                let hasIdr = units.contains(where: \.isIDR)
                if hasSps && hasPps && hasIdr {
                    sawInlineSpsPps = true
                }
            }
            decoder.decode(annexB: annexB, timestampUs: tsUs, isKeyframeHint: isKeyframe)
        }

        var pixelBuffer: CVPixelBuffer?
        let attrs: [CFString: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            attrs as CFDictionary,
            &pixelBuffer
        )
        XCTAssertEqual(status, kCVReturnSuccess)
        let pb = try XCTUnwrap(pixelBuffer)

        encoder.forceNextKeyframe()
        encoder.encode(pixelBuffer: pb, presentationTimeStamp: CMTime(value: 0, timescale: 60))

        wait(for: [decodeExp], timeout: 5.0)
        XCTAssertTrue(sawInlineSpsPps, "Keyframe must carry inline SPS + PPS + IDR in Annex-B format")
        XCTAssertEqual(decodedSize?.0, width)
        XCTAssertEqual(decodedSize?.1, height)

        encoder.invalidate()
        decoder.invalidate()
    }
    #endif

    #if os(macOS)
    func testEncoderFollowsBitrateChanges() throws {
        let fps = 60
        guard let encoder = try? H264VideoToolboxEncoder(width: 1280, height: 720, fps: 60, bitrateKbps: 10_000) else {
            throw XCTSkip("no H.264 hardware encoder")
        }
        let lock = NSLock()
        var bytes = 0
        var keyframes = 0
        let count: (Data, Bool, UInt64) -> Void = { data, isKeyframe, _ in
            lock.lock()
            bytes += data.count
            keyframes += isKeyframe ? 1 : 0
            lock.unlock()
        }
        // Random tiles cost a lot at full quality but can still be compressed to any bitrate used here.
        let pictures = try (0..<6).map { seed in try Self.tiles(width: 1280, height: 720, seed: UInt32(seed + 1)) }
        var frame = 0
        /// Encodes three seconds and returns the bitrate of the last two.
        func measure(_ encoder: H264VideoToolboxEncoder) -> Double {
            encoder.onEncodedFrame = count
            for i in 0..<(3 * fps) {
                if i == fps {
                    lock.lock(); bytes = 0; lock.unlock()
                }
                encoder.encode(
                    pixelBuffer: pictures[frame % pictures.count],
                    presentationTimeStamp: CMTime(value: CMTimeValue(frame), timescale: CMTimeScale(fps))
                )
                frame += 1
                Thread.sleep(forTimeInterval: 1.0 / Double(fps))
            }
            lock.lock(); defer { lock.unlock() }
            return Double(bytes) * 8 / 2 / 1000
        }
        let before = measure(encoder)
        encoder.setBitrate(kbps: 3_000)
        let low = measure(encoder)
        encoder.setBitrate(kbps: 10_000)
        let after = measure(encoder)
        // An encoder that had the low bitrate from the start shows what these pictures allow.
        let reference = measure(try H264VideoToolboxEncoder(width: 1280, height: 720, fps: 60, bitrateKbps: 3_000))
        print("encoder output: \(Int(before)) -> \(Int(low)) -> \(Int(after)) kbps, \(Int(reference)) with 3000 from the start, \(keyframes) keyframes")
        XCTAssertLessThan(low, before * 0.7)
        XCTAssertLessThan(low, reference * 1.2)
        XCTAssertGreaterThan(after, low * 1.4)
        encoder.invalidate()
    }

    private static func tiles(width: Int, height: Int, seed: UInt32) throws -> CVPixelBuffer {
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA,
                            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &buffer)
        let picture = try XCTUnwrap(buffer)
        CVPixelBufferLockBaseAddress(picture, [])
        defer { CVPixelBufferUnlockBaseAddress(picture, []) }
        let base = try XCTUnwrap(CVPixelBufferGetBaseAddress(picture)).assumingMemoryBound(to: UInt32.self)
        let rowPixels = CVPixelBufferGetBytesPerRow(picture) / 4
        var x = seed &* 2_654_435_761
        for top in Swift.stride(from: 0, to: height, by: 16) {
            for left in Swift.stride(from: 0, to: width, by: 16) {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5
                for row in top..<min(top + 16, height) {
                    for column in left..<min(left + 16, width) {
                        base[row * rowPixels + column] = x
                    }
                }
            }
        }
        return picture
    }
    #endif
}
