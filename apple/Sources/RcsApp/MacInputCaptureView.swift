#if os(macOS)
import AppKit
import CoreGraphics
import RcsAppleCore
import RcsFFI
import SwiftUI

struct MacInputCaptureView: NSViewRepresentable {
    @ObservedObject var client: RcsClientController

    @Binding var menuOpen: Bool

    func makeNSView(context: Context) -> MacInputNSView {
        let view = MacInputNSView(client: client)
        return view
    }

    func updateNSView(_ nsView: MacInputNSView, context: Context) {
        nsView.client = client
        nsView.toggleMenu = { menuOpen.toggle() }
        nsView.setPointerLocked(client.isGamingMode && !menuOpen && !client.state.isReconnecting)
    }
}

final class MacInputNSView: NSView {
    var client: RcsClientController
    var toggleMenu: (() -> Void)?
    private var trackingArea: NSTrackingArea?
    private var isPointerLocked = false
    private var resignObserver: NSObjectProtocol?

    init(client: RcsClientController) {
        self.client = client
        super.init(frame: .zero)
        resignObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didResignKeyNotification,
            object: nil,
            queue: .main
        ) { [weak self] note in
            let resigned = (note.object as? NSWindow).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                guard let self else { return }
                self.releasePointerLock()
                // Also sent when the whole app goes to the background.
                if let window = self.window, resigned == ObjectIdentifier(window) {
                    self.client.releaseHeldInput()
                }
            }
        }
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    deinit {
        if let resignObserver {
            NotificationCenter.default.removeObserver(resignObserver)
        }
        releasePointerLock()
    }

    override var acceptsFirstResponder: Bool { true }

    override func resignFirstResponder() -> Bool {
        client.releaseHeldInput()
        return super.resignFirstResponder()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil {
            window?.acceptsMouseMovedEvents = true
            window?.makeFirstResponder(self)
        } else {
            releasePointerLock()
            client.releaseHeldInput()
        }
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeInKeyWindow, .mouseMoved, .inVisibleRect, .mouseEnteredAndExited],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    func setPointerLocked(_ shouldLock: Bool) {
        let canLock = shouldLock && (window?.isKeyWindow ?? false)
        guard canLock != isPointerLocked else { return }
        if canLock {
            CGAssociateMouseAndMouseCursorPosition(boolean_t(0))
            NSCursor.hide()
            isPointerLocked = true
        } else {
            releasePointerLock()
            client.releaseHeldInput()
        }
    }

    private func releasePointerLock() {
        guard isPointerLocked else { return }
        CGAssociateMouseAndMouseCursorPosition(boolean_t(1))
        NSCursor.unhide()
        isPointerLocked = false
    }

    private func sendPointerPosition(from event: NSEvent) {
        // The pointer stays free for the button that ends the attempts.
        guard !client.state.isReconnecting else { return }
        if client.isGamingMode {
            setPointerLocked(true)
            let dx = Int32(event.deltaX.rounded())
            let dy = Int32(event.deltaY.rounded())
            client.sendMouseMoveRelative(dx: dx, dy: dy)
        } else {
            releasePointerLock()
            let local = convert(event.locationInWindow, from: nil)
            // NSView has bottom-left origin; flip Y to top-left origin for host screen space.
            let topLeftPoint = CGPoint(x: local.x, y: bounds.height - local.y)
            let normalized = AspectFitMapper.normalizedPoint(
                viewPoint: topLeftPoint,
                videoSize: client.videoSize,
                viewSize: bounds.size
            )
            client.sendMouseMoveAbsolute(x: normalized.x, y: normalized.y)
        }
    }

    override func mouseMoved(with event: NSEvent) {
        sendPointerPosition(from: event)
    }

    override func mouseDragged(with event: NSEvent) {
        sendPointerPosition(from: event)
    }

    override func rightMouseDragged(with event: NSEvent) {
        sendPointerPosition(from: event)
    }

    override func otherMouseDragged(with event: NSEvent) {
        sendPointerPosition(from: event)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        sendPointerPosition(from: event)
        client.sendMouseButton(.left, pressed: true)
    }

    override func mouseUp(with event: NSEvent) {
        sendPointerPosition(from: event)
        client.sendMouseButton(.left, pressed: false)
    }

    override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        sendPointerPosition(from: event)
        client.sendMouseButton(.right, pressed: true)
    }

    override func rightMouseUp(with event: NSEvent) {
        sendPointerPosition(from: event)
        client.sendMouseButton(.right, pressed: false)
    }

    override func otherMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        sendPointerPosition(from: event)
        if let btn = mapOtherButton(event.buttonNumber) {
            client.sendMouseButton(btn, pressed: true)
        }
    }

    override func otherMouseUp(with event: NSEvent) {
        sendPointerPosition(from: event)
        if let btn = mapOtherButton(event.buttonNumber) {
            client.sendMouseButton(btn, pressed: false)
        }
    }

    private func mapOtherButton(_ buttonNumber: Int) -> FfiMouseButton? {
        switch buttonNumber {
        case 2: return .middle
        case 3: return .back
        case 4: return .forward
        default: return nil
        }
    }

    override func scrollWheel(with event: NSEvent) {
        // Scale trackpad/wheel delta to Windows WHEEL_DELTA (120 per notch)
        let multiplier: CGFloat = event.hasPreciseScrollingDeltas ? 4.0 : 120.0
        let dy = Int32((event.scrollingDeltaY * multiplier).rounded())
        let dx = Int32((event.scrollingDeltaX * multiplier).rounded())
        client.sendMouseWheel(dx: dx, dy: dy)
    }

    override func keyDown(with event: NSEvent) {
        if event.keyCode == 0x64 {
            if !event.isARepeat { toggleMenu?() }
            return
        }
        // F9 (0x65) toggles Gaming pointer lock locally, matching Windows client shortcut.
        if event.keyCode == 0x65 {
            client.isGamingMode.toggle()
            setPointerLocked(client.isGamingMode)
            return
        }
        // Option + G also toggles pointer lock
        if event.keyCode == 0x05 && event.modifierFlags.contains(.option) {
            client.isGamingMode.toggle()
            setPointerLocked(client.isGamingMode)
            return
        }
        guard let hid = HidKeyMapper.macKeyCodeToHid(event.keyCode) else { return }
        client.sendKey(hidUsage: hid, pressed: true)
    }

    override func keyUp(with event: NSEvent) {
        if event.keyCode == 0x65 || event.keyCode == 0x64 {
            return
        }
        guard let hid = HidKeyMapper.macKeyCodeToHid(event.keyCode) else { return }
        client.sendKey(hidUsage: hid, pressed: false)
    }

    override func flagsChanged(with event: NSEvent) {
        let keyCode = event.keyCode
        guard let hid = HidKeyMapper.macKeyCodeToHid(keyCode) else { return }
        if keyCode == 0x39 {
            // Caps Lock reports being switched on or off, not being held.
            client.sendKey(hidUsage: hid, pressed: true)
            client.sendKey(hidUsage: hid, pressed: false)
            return
        }
        guard let isDown = HidKeyMapper.isModifierDown(macKeyCode: keyCode, flags: event.modifierFlags.rawValue)
        else { return }
        if !isDown && (keyCode == 0x37 || keyCode == 0x36) {
            client.releaseHeldOrdinaryKeys()
        }
        client.sendKey(hidUsage: hid, pressed: isDown)
    }
}
#endif
