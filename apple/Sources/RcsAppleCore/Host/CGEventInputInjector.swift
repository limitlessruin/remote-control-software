#if os(macOS)
import ApplicationServices
import CoreGraphics
import Foundation
import RcsFFI

/// Injects incoming RCS `FfiInputEvent` mouse and keyboard events into macOS via Quartz `CGEvent`.
public final class CGEventInputInjector: @unchecked Sendable {
    private let lock = NSLock()
    private let eventSource: CGEventSource?
    private var currentCursorPosition: CGPoint
    private var pressedButtons: Set<FfiMouseButton> = []
    private var activeModifierFlags: CGEventFlags = []

    public init() {
        self.eventSource = CGEventSource(stateID: .hidSystemState)
        let current = CGEvent(source: nil)?.location ?? CGPoint(x: 100, y: 100)
        self.currentCursorPosition = current
    }

    public static func hasAccessibilityPermission() -> Bool {
        AXIsProcessTrusted()
    }

    public static func promptAccessibilityPermission() {
        let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        let options = [key: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(options)
    }

    private var displayID = CGMainDisplayID()

    func selectDisplay(_ id: CGDirectDisplayID) {
        lock.lock()
        defer { lock.unlock() }
        displayID = id
        let bounds = CGDisplayBounds(id)
        if !bounds.contains(currentCursorPosition) {
            currentCursorPosition = CGPoint(x: bounds.midX, y: bounds.midY)
        }
    }

    public func inject(_ event: FfiInputEvent) {
        lock.lock()
        defer { lock.unlock() }

        switch event {
        case let .mouseMoveAbsolute(x, y):
            let bounds = CGDisplayBounds(displayID)
            let cx = bounds.minX + CGFloat(min(max(x, 0.0), 1.0)) * (bounds.width - 1)
            let cy = bounds.minY + CGFloat(min(max(y, 0.0), 1.0)) * (bounds.height - 1)
            let target = CGPoint(x: cx, y: cy)
            let dx = Int64((target.x - currentCursorPosition.x).rounded())
            let dy = Int64((target.y - currentCursorPosition.y).rounded())
            currentCursorPosition = target
            postMove(to: target, dx: dx, dy: dy)

        case let .mouseMoveRelative(dx, dy):
            let bounds = CGDisplayBounds(displayID)
            let nextX = min(max(currentCursorPosition.x + CGFloat(dx), bounds.minX), bounds.maxX - 1)
            let nextY = min(max(currentCursorPosition.y + CGFloat(dy), bounds.minY), bounds.maxY - 1)
            let target = CGPoint(x: nextX, y: nextY)
            currentCursorPosition = target
            postMove(to: target, dx: Int64(dx), dy: Int64(dy))

        case let .mouseButton(button, pressed):
            if pressed {
                pressedButtons.insert(button)
            } else {
                pressedButtons.remove(button)
            }
            postMouseButton(button, pressed: pressed, at: currentCursorPosition)

        case let .mouseWheel(dx, dy):
            // Convert Windows WHEEL_DELTA (120 per notch) into smooth pixel/line deltas
            let linesY = Int32((Double(dy) / 120.0 * 3.0).rounded())
            let linesX = Int32((Double(dx) / 120.0 * 3.0).rounded())
            if let scrollEv = CGEvent(
                scrollWheelEvent2Source: eventSource,
                units: .line,
                wheelCount: 2,
                wheel1: linesY,
                wheel2: linesX,
                wheel3: 0
            ) {
                scrollEv.post(tap: .cghidEventTap)
            }

        case let .key(hidUsage, pressed):
            updateModifierFlags(for: hidUsage, pressed: pressed)
            guard let macKeyCode = HidKeyMapper.hidToMacKeyCode(hidUsage) else { return }
            if let keyEv = CGEvent(
                keyboardEventSource: eventSource,
                virtualKey: CGKeyCode(macKeyCode),
                keyDown: pressed
            ) {
                // Real keyboards mark these keys; system shortcuts such as F11 do not react without it.
                keyEv.flags = activeModifierFlags.union(HidKeyMapper.functionFlags(hid: hidUsage))
                keyEv.post(tap: .cghidEventTap)
            }

        case .nextDisplay: break // Handled by the capture controller.
        case .gamepad:
            // macOS virtual gamepad injection requires a DriverKit HID user client; skipped in MVP.
            break
        }
    }

    private func postMove(to point: CGPoint, dx: Int64, dy: Int64) {
        let (evType, button): (CGEventType, CGMouseButton) = {
            if pressedButtons.contains(.left) {
                return (.leftMouseDragged, .left)
            } else if pressedButtons.contains(.right) {
                return (.rightMouseDragged, .right)
            } else if pressedButtons.contains(.middle) {
                return (.otherMouseDragged, .center)
            }
            return (.mouseMoved, .left)
        }()

        if let ev = CGEvent(
            mouseEventSource: eventSource,
            mouseType: evType,
            mouseCursorPosition: point,
            mouseButton: button
        ) {
            ev.setIntegerValueField(.mouseEventDeltaX, value: dx)
            ev.setIntegerValueField(.mouseEventDeltaY, value: dy)
            ev.flags = activeModifierFlags
            ev.post(tap: .cghidEventTap)
        }
    }

    private func postMouseButton(_ button: FfiMouseButton, pressed: Bool, at point: CGPoint) {
        let evType: CGEventType
        let cgButton: CGMouseButton
        var otherButtonNumber: Int64?

        switch button {
        case .left:
            evType = pressed ? .leftMouseDown : .leftMouseUp
            cgButton = .left
        case .right:
            evType = pressed ? .rightMouseDown : .rightMouseUp
            cgButton = .right
        case .middle:
            evType = pressed ? .otherMouseDown : .otherMouseUp
            cgButton = .center
            otherButtonNumber = 2
        case .back:
            evType = pressed ? .otherMouseDown : .otherMouseUp
            cgButton = .center
            otherButtonNumber = 3
        case .forward:
            evType = pressed ? .otherMouseDown : .otherMouseUp
            cgButton = .center
            otherButtonNumber = 4
        }

        if let ev = CGEvent(
            mouseEventSource: eventSource,
            mouseType: evType,
            mouseCursorPosition: point,
            mouseButton: cgButton
        ) {
            if let num = otherButtonNumber {
                ev.setIntegerValueField(.mouseEventButtonNumber, value: num)
            }
            ev.flags = activeModifierFlags
            ev.post(tap: .cghidEventTap)
        }
    }

    private func updateModifierFlags(for hid: UInt16, pressed: Bool) {
        let flag: CGEventFlags?
        switch hid {
        case HidKeyMapper.hidLeftControl, HidKeyMapper.hidRightControl:
            flag = .maskControl
        case HidKeyMapper.hidLeftShift, HidKeyMapper.hidRightShift:
            flag = .maskShift
        case HidKeyMapper.hidLeftAlt, HidKeyMapper.hidRightAlt:
            flag = .maskAlternate
        case HidKeyMapper.hidLeftGUI, HidKeyMapper.hidRightGUI:
            flag = .maskCommand
        default:
            flag = nil
        }

        if let flag {
            if pressed {
                activeModifierFlags.insert(flag)
            } else {
                activeModifierFlags.remove(flag)
            }
        }
    }
}
#endif
