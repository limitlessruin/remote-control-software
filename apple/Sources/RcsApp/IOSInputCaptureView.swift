#if os(iOS)
import GameController
import RcsAppleCore
import RcsFFI
import SwiftUI
import UIKit

enum TouchMode: String {
    /// A mouse on the screen that is dragged around; outside it the screen works like a trackpad.
    case mouse
    /// The finger touches the spot below it, so there is no cursor to show.
    case direct

    init?(rawValue: String) {
        switch rawValue {
        case "mouse": self = .mouse
        // "trackpad" was what closing the mouse used to store.
        case "direct", "trackpad": self = .direct
        default: return nil
        }
    }
}

struct IOSInputCaptureView: UIViewRepresentable {
    @ObservedObject var client: RcsClientController
    @Binding var showKeyboard: Bool
    @Binding var touchMode: TouchMode
    // Only here so that a change moves the cursor to its new place.
    let stretch: Bool

    func makeUIView(context: Context) -> IOSInputUIView {
        let view = IOSInputUIView(client: client)
        view.onKeyboardDismissed = {
            DispatchQueue.main.async {
                showKeyboard = false
            }
        }
        view.onMouseClosed = { touchMode = .direct }
        return view
    }

    func updateUIView(_ uiView: IOSInputUIView, context: Context) {
        uiView.client = client
        uiView.touchMode = touchMode
        uiView.updateCursor()
        uiView.setSoftKeyboardVisible(showKeyboard)
    }
}

final class IOSInputUIView: UIView, UIKeyInput, UIGestureRecognizerDelegate, UIPointerInteractionDelegate {
    var client: RcsClientController
    var onKeyboardDismissed: (() -> Void)?
    var onMouseClosed: (() -> Void)?

    private var lastPanPoint: CGPoint = .zero
    private var lastScrollPoint: CGPoint = .zero
    private var mouseObservers: [NSObjectProtocol] = []
    private var softKeyboardVisible = false
    private let hiddenKeyboard = UIView()
    private let secondaryClick = UITapGestureRecognizer()
    private let doubleTap = UITapGestureRecognizer()
    private let cursorView = UIImageView(image: IOSInputUIView.arrowImage())
    /// Where the host's cursor is, 0...1 inside the picture.
    private var cursor = CGPoint(x: 0.5, y: 0.5)
    private var touchIsFinger = true
    private var panMovesCursor = false
    private var holdsButton = false

    private let mouseView = VirtualMouseView()
    private let closeMouse = UIButton(type: .system)
    private var mouseOnLeft = false

    var touchMode = TouchMode.mouse {
        // Two quick taps already are two clicks; waiting for a second one would only delay the first.
        didSet { doubleTap.isEnabled = touchMode == .direct }
    }

    private var movesCursor: Bool { touchMode != .direct && touchIsFinger && !client.isGamingMode }

    init(client: RcsClientController) {
        self.client = client
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        backgroundColor = .clear
        setupGestures()
        setupExternalMouse()
        setupMouse()
        addSubview(cursorView)
        // `cursorView` or the picture shows the cursor, so hide the system's.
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

    override func layoutSubviews() {
        super.layoutSubviews()
        updateCursor()
    }

    func updateCursor() {
        // A finger that touches the spot itself needs no arrow; a real mouse does.
        cursorView.isHidden = client.isGamingMode || client.hostIsMac || client.videoSize.width <= 0
            || (touchMode == .direct && touchIsFinger)
        // The arrow's tip sits at the image's top-left corner.
        cursorView.frame.origin = AspectFitMapper.viewPoint(
            normalized: cursor, videoSize: client.videoSize, viewSize: bounds.size,
            stretch: client.frameStore.stretchesToFill)
        placeMouse(at: cursorView.frame.origin)
    }

    private func setupMouse() {
        mouseView.onMove = { [weak self] travel in
            guard let self else { return }
            // One to one, so the mouse stays under the finger.
            let rect = AspectFitMapper.videoRect(videoSize: self.client.videoSize, viewSize: self.bounds.size,
                                                 stretch: self.client.frameStore.stretchesToFill)
            self.moveCursor(to: TrackpadMotion.moved(self.cursor, by: travel, speed: 0, in: rect))
        }
        mouseView.onButton = { [weak self] button, pressed in
            guard let self else { return }
            if pressed { self.moveCursor(to: self.cursor) }
            self.client.sendMouseButton(button, pressed: pressed)
        }
        mouseView.onWheel = { [weak self] in self?.client.sendMouseWheel(dx: 0, dy: $0) }
        addSubview(mouseView)

        closeMouse.setImage(UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(
            pointSize: 12, weight: .bold)), for: .normal)
        closeMouse.tintColor = .white
        closeMouse.backgroundColor = UIColor.black.withAlphaComponent(0.45)
        closeMouse.layer.cornerRadius = 13
        closeMouse.accessibilityLabel = "关闭虚拟鼠标"
        closeMouse.addAction(UIAction { [weak self] _ in self?.onMouseClosed?() }, for: .touchUpInside)
        addSubview(closeMouse)
    }

    private func placeMouse(at tip: CGPoint) {
        // With a real mouse or trackpad in use this one would only be in the way.
        let hidden = touchMode != .mouse || !touchIsFinger || client.isGamingMode || client.videoSize.width <= 0
        if hidden && !mouseView.isHidden { mouseView.releaseAll() }
        mouseView.isHidden = hidden
        closeMouse.isHidden = hidden
        guard !hidden else { return }
        let place = VirtualMouseLayout.frame(cursor: tip, size: VirtualMouseView.size, gap: 16, margin: 8,
                                             in: bounds.size, wasOnLeft: mouseOnLeft)
        let apply = {
            self.mouseView.frame = place.frame
            // At the outer corner; inside the screen even when the mouse touches the edge.
            let x = place.onLeft ? place.frame.minX - 16 : place.frame.maxX + 16
            self.closeMouse.frame = CGRect(x: min(max(x, 15), self.bounds.width - 15) - 13,
                                           y: max(place.frame.minY - 13, 2), width: 26, height: 26)
        }
        if place.onLeft != mouseOnLeft {
            mouseOnLeft = place.onLeft
            UIView.animate(withDuration: 0.18, delay: 0, options: [.allowUserInteraction, .beginFromCurrentState],
                           animations: apply)
        } else {
            apply()
        }
    }

    private static func arrowImage() -> UIImage {
        let path = UIBezierPath()
        path.move(to: CGPoint(x: 1, y: 1))
        for p in [(1, 18), (5, 14.2), (7.8, 20.6), (10.8, 19.3), (8, 13), (13.4, 13)] as [(CGFloat, CGFloat)] {
            path.addLine(to: CGPoint(x: p.0, y: p.1))
        }
        path.close()
        path.lineWidth = 1.4
        path.lineJoinStyle = .round
        return UIGraphicsImageRenderer(size: CGSize(width: 16, height: 23)).image { _ in
            UIColor.black.setFill()
            UIColor.white.setStroke()
            path.fill()
            path.stroke()
        }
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

        doubleTap.addTarget(self, action: #selector(handleDoubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        doubleTap.numberOfTouchesRequired = 1
        doubleTap.isEnabled = touchMode == .direct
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
        moveCursor(to: CGPoint(x: CGFloat(norm.x), y: CGFloat(norm.y)))
    }

    private func setTouchIsFinger(_ finger: Bool) {
        guard touchIsFinger != finger else { return }
        touchIsFinger = finger
        updateCursor()
    }

    private func moveCursor(to position: CGPoint) {
        cursor = position
        updateCursor()
        client.sendMouseMoveAbsolute(x: Float(position.x), y: Float(position.y))
    }

    /// Puts the cursor where a click has to land.
    private func aim(at point: CGPoint) {
        if client.isGamingMode { return }
        if movesCursor { moveCursor(to: cursor) } else { sendNormalized(at: point) }
    }

    private func moveCursor(from last: CGPoint, to point: CGPoint, speed: CGFloat) {
        let rect = AspectFitMapper.videoRect(videoSize: client.videoSize, viewSize: bounds.size,
                                             stretch: client.frameStore.stretchesToFill)
        moveCursor(to: TrackpadMotion.moved(cursor, by: CGPoint(x: point.x - last.x, y: point.y - last.y),
                                            speed: speed, in: rect))
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        setTouchIsFinger(touch.type == .direct)
        // The mouse and its close button handle their own touches.
        return touch.view === self || touch.view == nil
    }

    @objc private func handleSingleTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        aim(at: pt)
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
    }

    @objc private func handleDoubleTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        aim(at: pt)
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
        client.sendMouseButton(.left, pressed: true)
        client.sendMouseButton(.left, pressed: false)
    }

    @objc private func handleTwoFingerTap(_ gesture: UITapGestureRecognizer) {
        let pt = gesture.location(in: self)
        aim(at: pt)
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
        let pt = gesture.location(in: self)
        if holdsButton || (gesture.state == .began && movesCursor) {
            dragWithHeldButton(gesture, at: pt)
            return
        }
        guard gesture.state == .began else { return }
        aim(at: pt)
        client.sendMouseButton(.right, pressed: true)
        client.sendMouseButton(.right, pressed: false)
    }

    /// Hold, then move, to drag.
    private func dragWithHeldButton(_ gesture: UILongPressGestureRecognizer, at pt: CGPoint) {
        switch gesture.state {
        case .began:
            holdsButton = true
            lastPanPoint = pt
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            moveCursor(to: cursor)
            client.sendMouseButton(.left, pressed: true)
        case .changed:
            moveCursor(from: lastPanPoint, to: pt, speed: 0)
            lastPanPoint = pt
        default:
            holdsButton = false
            client.sendMouseButton(.left, pressed: false)
        }
    }

    @objc private func handleOneFingerPan(_ gesture: UIPanGestureRecognizer) {
        let pt = gesture.location(in: self)
        if gesture.state == .began { panMovesCursor = movesCursor }
        if panMovesCursor {
            if gesture.state == .changed {
                let v = gesture.velocity(in: self)
                moveCursor(from: lastPanPoint, to: pt, speed: hypot(v.x, v.y))
            }
            lastPanPoint = pt
            return
        }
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
            setTouchIsFinger(false)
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

/// The mouse on the screen: left and right button, a wheel, and the rest of the body to drag it by.
final class VirtualMouseView: UIView {
    static let size = CGSize(width: 112, height: 124)

    var onMove: ((CGPoint) -> Void)?
    var onButton: ((FfiMouseButton, Bool) -> Void)?
    var onWheel: ((Int32) -> Void)?

    private enum Part { case left, right, wheel, body }
    private struct Hold {
        let part: Part
        let start: CGPoint
        var last: CGPoint
        var moved = false
    }

    private var holds: [UITouch: Hold] = [:]
    private var wheelRepeat: Timer?
    private let wheelRect = CGRect(x: 41, y: 11, width: 30, height: 38)
    private let gripRect = CGRect(x: 41, y: 58, width: 30, height: 28)
    private let split: CGFloat = 72

    init() {
        super.init(frame: CGRect(origin: .zero, size: Self.size))
        isOpaque = false
        backgroundColor = .clear
        isMultipleTouchEnabled = true
        contentMode = .redraw
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func part(at p: CGPoint) -> Part {
        // Fingers are wider than the drawing.
        if wheelRect.insetBy(dx: -5, dy: -8).contains(p) { return .wheel }
        if gripRect.insetBy(dx: -4, dy: 0).contains(p) || p.y > split { return .body }
        return p.x < bounds.midX ? .left : .right
    }

    private func isHeld(_ part: Part) -> Bool { holds.values.contains { $0.part == part } }

    // Positions come from the superview, because this view moves along with the finger.
    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches {
            let part = part(at: touch.location(in: self)), at = touch.location(in: superview)
            let first = !isHeld(part)
            holds[touch] = Hold(part: part, start: at, last: at)
            guard first else { continue }
            switch part {
            case .left: onButton?(.left, true)
            case .right: onButton?(.right, true)
            case .wheel: startWheel(up: touch.location(in: self).y < wheelRect.midY)
            case .body: break
            }
        }
        setNeedsDisplay()
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches {
            guard var hold = holds[touch] else { continue }
            let at = touch.location(in: superview)
            if !hold.moved {
                // A click must not slip, so a button or the wheel needs a clear movement first.
                let slack: CGFloat = hold.part == .body ? 0 : 8
                guard hypot(at.x - hold.start.x, at.y - hold.start.y) > slack else { continue }
                hold.moved = true
                if hold.part == .wheel { stopWheel() }
                hold.last = hold.part == .body ? hold.start : at
            }
            let travel = CGPoint(x: at.x - hold.last.x, y: at.y - hold.last.y)
            if hold.part == .wheel {
                let steps = (-travel.y * 6).rounded()
                if steps != 0 {
                    onWheel?(Int32(steps))
                    hold.last = at
                }
            } else {
                onMove?(travel)
                hold.last = at
            }
            holds[touch] = hold
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { end(touches) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { end(touches) }

    func releaseAll() { end(Set(holds.keys)) }

    private func end(_ touches: Set<UITouch>) {
        for touch in touches {
            guard let hold = holds.removeValue(forKey: touch), !isHeld(hold.part) else { continue }
            switch hold.part {
            case .left: onButton?(.left, false)
            case .right: onButton?(.right, false)
            case .wheel: stopWheel()
            case .body: break
            }
        }
        setNeedsDisplay()
    }

    /// One notch now, more while the arrow stays held.
    private func startWheel(up: Bool) {
        let notch: Int32 = up ? 120 : -120
        onWheel?(notch)
        wheelRepeat?.invalidate()
        let timer = Timer(fire: Date(timeIntervalSinceNow: 0.4), interval: 0.1, repeats: true) { [weak self] timer in
            MainActor.assumeIsolated {
                guard let self, self.window != nil else { return timer.invalidate() }
                self.onWheel?(notch)
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        wheelRepeat = timer
    }

    private func stopWheel() {
        wheelRepeat?.invalidate()
        wheelRepeat = nil
    }

    override func draw(_ rect: CGRect) {
        let fill = UIColor(red: 0.87, green: 0.92, blue: 1, alpha: 0.92)
        let held = UIColor(red: 0.55, green: 0.71, blue: 1, alpha: 0.95)
        let line = UIColor(white: 0.53, alpha: 1)
        let outline = UIBezierPath(cgPath: CGPath(roundedRect: bounds.insetBy(dx: 1.5, dy: 1.5),
                                                  cornerWidth: 38, cornerHeight: 38, transform: nil))

        guard let context = UIGraphicsGetCurrentContext() else { return }
        context.saveGState()
        outline.addClip()
        fill.setFill()
        UIRectFill(bounds)
        held.setFill()
        if isHeld(.left) { UIRectFill(CGRect(x: 0, y: 0, width: bounds.midX, height: split)) }
        if isHeld(.right) { UIRectFill(CGRect(x: bounds.midX, y: 0, width: bounds.midX, height: split)) }
        context.restoreGState()

        line.setStroke()
        outline.lineWidth = 2.5
        outline.stroke()
        let lines = UIBezierPath()
        for (a, b) in [(CGPoint(x: bounds.midX, y: 2), CGPoint(x: bounds.midX, y: wheelRect.minY)),
                       (CGPoint(x: bounds.midX, y: wheelRect.maxY), CGPoint(x: bounds.midX, y: gripRect.minY)),
                       (CGPoint(x: 2, y: split), CGPoint(x: gripRect.minX, y: split)),
                       (CGPoint(x: gripRect.maxX, y: split), CGPoint(x: bounds.maxX - 2, y: split))] {
            lines.move(to: a)
            lines.addLine(to: b)
        }
        lines.lineWidth = 2
        lines.stroke()

        for (box, part) in [(wheelRect, Part.wheel), (gripRect, Part.body)] {
            let path = UIBezierPath(roundedRect: box, cornerRadius: 9)
            path.lineWidth = 2
            (isHeld(part) ? held : fill.withAlphaComponent(1)).setFill()
            path.fill()
            path.stroke()
        }
        let grip = UIBezierPath()
        for y in [gripRect.midY - 4, gripRect.midY + 4] {
            grip.move(to: CGPoint(x: gripRect.midX - 6, y: y))
            grip.addLine(to: CGPoint(x: gripRect.midX + 6, y: y))
        }
        grip.lineWidth = 2
        grip.stroke()
        line.setFill()
        for (tip, base) in [(wheelRect.minY + 9, wheelRect.minY + 15), (wheelRect.maxY - 9, wheelRect.maxY - 15)] {
            let arrow = UIBezierPath()
            arrow.move(to: CGPoint(x: wheelRect.midX, y: tip))
            arrow.addLine(to: CGPoint(x: wheelRect.midX - 5, y: base))
            arrow.addLine(to: CGPoint(x: wheelRect.midX + 5, y: base))
            arrow.close()
            arrow.fill()
        }
    }
}
#endif
