#if os(iOS)
import GameController
import RcsAppleCore
import RcsFFI
import SwiftUI
import UIKit

struct IOSInputCaptureView: UIViewRepresentable {
    @ObservedObject var client: RcsClientController
    @Binding var showKeyboard: Bool

    func makeUIView(context: Context) -> IOSInputUIView {
        let view = IOSInputUIView(client: client)
        view.onKeyboardDismissed = {
            DispatchQueue.main.async {
                showKeyboard = false
            }
        }
        return view
    }

    func updateUIView(_ uiView: IOSInputUIView, context: Context) {
        uiView.client = client
        uiView.setSoftKeyboardVisible(showKeyboard)
    }
}

final class IOSInputUIView: UIView, UIKeyInput, UIGestureRecognizerDelegate, UIPointerInteractionDelegate {
    var client: RcsClientController
    var onKeyboardDismissed: (() -> Void)?

    private var lastPanPoint: CGPoint = .zero
    private var lastScrollPoint: CGPoint = .zero
    private var mouseObservers: [NSObjectProtocol] = []
    private var softKeyboardVisible = false
    private let hiddenKeyboard = UIView()
    private let secondaryClick = UITapGestureRecognizer()

    init(client: RcsClientController) {
        self.client = client
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        backgroundColor = .clear
        setupGestures()
        setupExternalMouse()
        // The host's cursor is already in the video, so hide the local one.
        addInteraction(UIPointerInteraction(delegate: self))
        inputAssistantItem.leadingBarButtonGroups = []
        inputAssistantItem.trailingBarButtonGroups = []
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    deinit {
        for obs in mouseObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        for mouse in GCMouse.mice() {
            mouse.mouseInput?.mouseMovedHandler = nil
            mouse.mouseInput?.leftButton.pressedChangedHandler = nil
            mouse.mouseInput?.rightButton?.pressedChangedHandler = nil
            mouse.mouseInput?.middleButton?.pressedChangedHandler = nil
            mouse.mouseInput?.scroll.valueChangedHandler = nil
        }
    }

    override var canBecomeFirstResponder: Bool { true }

    // Hardware keys only reach the first responder, so this view keeps that role for the
    // whole session and swaps in an empty input view while the on-screen keyboard is hidden.
    override var inputView: UIView? { softKeyboardVisible ? nil : hiddenKeyboard }

    func setSoftKeyboardVisible(_ visible: Bool) {
        if softKeyboardVisible != visible {
            softKeyboardVisible = visible
            if isFirstResponder { reloadInputViews() }
        }
        if window != nil && !isFirstResponder { becomeFirstResponder() }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { becomeFirstResponder() }
    }

    override func resignFirstResponder() -> Bool {
        client.releaseHeldInput()
        let resigned = super.resignFirstResponder()
        if resigned && softKeyboardVisible { onKeyboardDismissed?() }
        return resigned
    }

    func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        .hidden()
    }

    // The host does its own text input, so send plain keystrokes without local corrections.
    var keyboardType: UIKeyboardType = .asciiCapable
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no

    // MARK: - UIKeyInput (iOS software keyboard fallback)
    var hasText: Bool { true }

    func insertText(_ text: String) {
        for scalar in text.unicodeScalars {
            if let (hid, needsShift) = Self.asciiScalarToHid(scalar) {
                if needsShift {
                    client.sendInput(.key(hidUsage: HidKeyMapper.hidLeftShift, pressed: true))
                }
                client.sendInput(.key(hidUsage: hid, pressed: true))
                client.sendInput(.key(hidUsage: hid, pressed: false))
                if needsShift {
                    client.sendInput(.key(hidUsage: HidKeyMapper.hidLeftShift, pressed: false))
                }
            }
        }
    }

    func deleteBackward() {
        client.sendInput(.key(hidUsage: 0x2A, pressed: true))
        client.sendInput(.key(hidUsage: 0x2A, pressed: false))
    }

    // MARK: - Hardware Keyboard (iPadOS Magic Keyboard / Bluetooth Keyboard)
    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var handled = false
        for press in presses {
            if let key = press.key {
                let hid = UInt16(key.keyCode.rawValue)
                if hid != 0 {
                    client.sendKey(hidUsage: hid, pressed: true)
                    handled = true
                }
            }
        }
        if !handled {
            super.pressesBegan(presses, with: event)
        }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var handled = false
        for press in presses {
            if let key = press.key {
                let hid = UInt16(key.keyCode.rawValue)
                if hid != 0 {
                    client.sendKey(hidUsage: hid, pressed: false)
                    handled = true
                }
            }
        }
        if !handled {
            super.pressesEnded(presses, with: event)
        }
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        client.releaseHeldInput()
        super.pressesCancelled(presses, with: event)
    }

    // MARK: - Touch & Indirect Pointer Gestures
    private func setupGestures() {
        let singleTap = UITapGestureRecognizer(target: self, action: #selector(handleSingleTap(_:)))
        singleTap.numberOfTapsRequired = 1
        singleTap.numberOfTouchesRequired = 1

        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        doubleTap.numberOfTouchesRequired = 1
        singleTap.require(toFail: doubleTap)

        let twoFingerTap = UITapGestureRecognizer(target: self, action: #selector(handleTwoFingerTap(_:)))
        twoFingerTap.numberOfTapsRequired = 1
        twoFingerTap.numberOfTouchesRequired = 2

        let longPress = UILongPressGestureRecognizer(target: self, action: #selector(handleLongPress(_:)))
        longPress.minimumPressDuration = 0.45

        let oneFingerPan = UIPanGestureRecognizer(target: self, action: #selector(handleOneFingerPan(_:)))
        oneFingerPan.minimumNumberOfTouches = 1
        oneFingerPan.maximumNumberOfTouches = 1

        let twoFingerScroll = UIPanGestureRecognizer(target: self, action: #selector(handleTwoFingerScroll(_:)))
        twoFingerScroll.minimumNumberOfTouches = 2
        twoFingerScroll.maximumNumberOfTouches = 2

        let hover = UIHoverGestureRecognizer(target: self, action: #selector(handleHover(_:)))

        // Trackpad two-finger click or mouse right button.
        secondaryClick.addTarget(self, action: #selector(handleSecondaryClick(_:)))
        secondaryClick.buttonMaskRequired = .secondary
        secondaryClick.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]

        // Trackpad and wheel scrolling carries no touches, so it needs its own recognizer.
        let pointerScroll = UIPanGestureRecognizer(target: self, action: #selector(handleTwoFingerScroll(_:)))
        pointerScroll.allowedScrollTypesMask = .all
        pointerScroll.allowedTouchTypes = []

        for g in [singleTap, doubleTap, twoFingerTap, longPress, oneFingerPan, twoFingerScroll, hover,
                  secondaryClick, pointerScroll] {
            g.delegate = self
            addGestureRecognizer(g)
        }
    }

    private func sendNormalized(at point: CGPoint) {
        let norm = AspectFitMapper.normalizedPoint(
            viewPoint: point,
            videoSize: client.videoSize,
            viewSize: bounds.size,
            stretch: client.frameStore.stretchesToFill
        )
        client.sendMouseMoveAbsolute(x: norm.x, y: norm.y)
    }

    @objc private func handleSingleTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        if !client.isGamingMode {
            sendNormalized(at: pt)
        }
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
    }

    @objc private func handleDoubleTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        if !client.isGamingMode {
            sendNormalized(at: pt)
        }
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
    }

    @objc private func handleTwoFingerTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        if !client.isGamingMode {
            sendNormalized(at: pt)
        }
        client.sendMouseButton(.right, pressed: true)
        client.sendMouseButton(.right, pressed: false)
    }

    // Keep a held right button from also triggering the long-press or drag gestures.
    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive event: UIEvent) -> Bool {
        !event.buttonMask.contains(.secondary) || gestureRecognizer === secondaryClick
    }

    @objc private func handleSecondaryClick(_ gesture: UITapGestureRecognizer) {
        // Pointer-lock mode gets its buttons from GCMouse.
        guard !client.isGamingMode else { return }
        sendNormalized(at: gesture.location(in: self))
        client.sendMouseButton(.right, pressed: true)
        client.sendMouseButton(.right, pressed: false)
    }

    @objc private func handleLongPress(_ gesture: UILongPressGestureRecognizer) {
        guard gesture.state == .began else { return }
        let pt = gesture.location(in: self)
        if !client.isGamingMode {
            sendNormalized(at: pt)
        }
        client.sendMouseButton(.right, pressed: true)
        client.sendMouseButton(.right, pressed: false)
    }

    @objc private func handleOneFingerPan(_ gesture: UIPanGestureRecognizer) {
        let pt = gesture.location(in: self)
        switch gesture.state {
        case .began:
            lastPanPoint = pt
            if !client.isGamingMode {
                sendNormalized(at: pt)
                client.sendMouseButton(.left, pressed: true)
            }
        case .changed:
            if client.isGamingMode {
                let dx = Int32(((pt.x - lastPanPoint.x) * 1.6).rounded())
                let dy = Int32(((pt.y - lastPanPoint.y) * 1.6).rounded())
                lastPanPoint = pt
                client.sendMouseMoveRelative(dx: dx, dy: dy)
            } else {
                sendNormalized(at: pt)
            }
        case .ended, .cancelled, .failed:
            if !client.isGamingMode {
                sendNormalized(at: pt)
                client.sendMouseButton(.left, pressed: false)
            }
        default:
            break
        }
    }

    @objc private func handleTwoFingerScroll(_ gesture: UIPanGestureRecognizer) {
        let pt = gesture.location(in: self)
        switch gesture.state {
        case .began:
            lastScrollPoint = pt
        case .changed:
            let dx = Int32(((pt.x - lastScrollPoint.x) * 3.0).rounded())
            let dy = Int32(((pt.y - lastScrollPoint.y) * 3.0).rounded())
            lastScrollPoint = pt
            client.sendMouseWheel(dx: dx, dy: dy)
        default:
            break
        }
    }

    @objc private func handleHover(_ gesture: UIHoverGestureRecognizer) {
        guard !client.isGamingMode else { return }
        if gesture.state == .began || gesture.state == .changed {
            sendNormalized(at: gesture.location(in: self))
        }
    }

    // MARK: - External Mouse via GameController (GCMouse)
    private func setupExternalMouse() {
        let center = NotificationCenter.default
        let connectObs = center.addObserver(
            forName: .GCMouseDidConnect,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.attachMice()
        }
        let inactiveObs = center.addObserver(
            forName: UIApplication.willResignActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.client.releaseHeldInput() }
        }
        mouseObservers = [connectObs, inactiveObs]
        attachMice()
    }

    private func attachMice() {
        for mouse in GCMouse.mice() {
            guard let input = mouse.mouseInput else { continue }
            input.mouseMovedHandler = { [weak self] _, deltaX, deltaY in
                Task { @MainActor [weak self] in
                    guard let self, self.client.isGamingMode else { return }
                    // GCMouse deltaY is positive upward; screen/Windows Y is positive downward.
                    self.client.sendMouseMoveRelative(
                        dx: Int32(deltaX.rounded()),
                        dy: Int32((-deltaY).rounded())
                    )
                }
            }
            input.leftButton.pressedChangedHandler = { [weak self] _, _, pressed in
                Task { @MainActor [weak self] in
                    guard let self, self.client.isGamingMode else { return }
                    self.client.sendMouseButton(.left, pressed: pressed)
                }
            }
            input.rightButton?.pressedChangedHandler = { [weak self] _, _, pressed in
                Task { @MainActor [weak self] in
                    guard let self, self.client.isGamingMode else { return }
                    self.client.sendMouseButton(.right, pressed: pressed)
                }
            }
            input.middleButton?.pressedChangedHandler = { [weak self] _, _, pressed in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.client.sendMouseButton(.middle, pressed: pressed)
                }
            }
            input.scroll.valueChangedHandler = { [weak self] _, xValue, yValue in
                Task { @MainActor [weak self] in
                    // Otherwise the scroll recognizer already sends it.
                    guard let self, self.client.isGamingMode else { return }
                    let dx = Int32((xValue * 120.0).rounded())
                    let dy = Int32((yValue * 120.0).rounded())
                    self.client.sendMouseWheel(dx: dx, dy: dy)
                }
            }
        }
    }

    private static func asciiScalarToHid(_ scalar: UnicodeScalar) -> (UInt16, Bool)? {
        let v = scalar.value
        switch v {
        case 0x61...0x7A: return (UInt16(0x04 + (v - 0x61)), false) // a-z
        case 0x41...0x5A: return (UInt16(0x04 + (v - 0x41)), true)  // A-Z
        case 0x31...0x39: return (UInt16(0x1E + (v - 0x31)), false) // 1-9
        case 0x30: return (0x27, false) // 0
        case 0x0A, 0x0D: return (0x28, false) // Enter
        case 0x09: return (0x2B, false) // Tab
        case 0x20: return (0x2C, false) // Space
        case 0x2D: return (0x2D, false) // -
        case 0x5F: return (0x2D, true)  // _
        case 0x3D: return (0x2E, false) // =
        case 0x2B: return (0x2E, true)  // +
        case 0x5B: return (0x2F, false) // [
        case 0x7B: return (0x2F, true)  // {
        case 0x5D: return (0x30, false) // ]
        case 0x7D: return (0x30, true)  // }
        case 0x5C: return (0x31, false) // \
        case 0x7C: return (0x31, true)  // |
        case 0x3B: return (0x33, false) // ;
        case 0x3A: return (0x33, true)  // :
        case 0x27: return (0x34, false) // '
        case 0x22: return (0x34, true)  // "
        case 0x60: return (0x35, false) // `
        case 0x7E: return (0x35, true)  // ~
        case 0x2C: return (0x36, false) // ,
        case 0x3C: return (0x36, true)  // <
        case 0x2E: return (0x37, false) // .
        case 0x3E: return (0x37, true)  // >
        case 0x2F: return (0x38, false) // /
        case 0x3F: return (0x38, true)  // ?
        case 0x21: return (0x1E, true)  // !
        case 0x40: return (0x1F, true)  // @
        case 0x23: return (0x20, true)  // #
        case 0x24: return (0x21, true)  // $
        case 0x25: return (0x22, true)  // %
        case 0x5E: return (0x23, true)  // ^
        case 0x26: return (0x24, true)  // &
        case 0x2A: return (0x25, true)  // *
        case 0x28: return (0x26, true)  // (
        case 0x29: return (0x27, true)  // )
        default: return nil
        }
    }
}
#endif
