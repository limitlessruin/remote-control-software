import Foundation
import GameController
import RcsFFI

/// Monitors Bluetooth / USB gamepads via GameController and emits `FfiInputEvent.gamepad`.
public final class GamepadMonitor: @unchecked Sendable {
    public var onGamepadEvent: ((FfiInputEvent) -> Void)?

    private var observers: [NSObjectProtocol] = []
    private var isRunning = false

    public init() {}

    deinit {
        stop()
    }

    public func start() {
        guard !isRunning else { return }
        isRunning = true

        let center = NotificationCenter.default
        let connectObs = center.addObserver(
            forName: .GCControllerDidConnect,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.attachAllControllers()
        }
        let disconnectObs = center.addObserver(
            forName: .GCControllerDidDisconnect,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.attachAllControllers()
        }
        observers = [connectObs, disconnectObs]
        attachAllControllers()
    }

    public func stop() {
        guard isRunning else { return }
        isRunning = false
        for obs in observers {
            NotificationCenter.default.removeObserver(obs)
        }
        observers.removeAll()
        for controller in GCController.controllers() {
            controller.extendedGamepad?.valueChangedHandler = nil
        }
    }

    private func attachAllControllers() {
        for (idx, controller) in GCController.controllers().prefix(4).enumerated() {
            let controllerIndex = UInt8(idx)
            controller.extendedGamepad?.valueChangedHandler = { [weak self] gamepad, _ in
                guard let self else { return }
                let state = Self.makeState(from: gamepad, index: controllerIndex)
                self.onGamepadEvent?(.gamepad(state: state))
            }
        }
    }

    /// Encodes GCExtendedGamepad into XInput-compatible bitmask + triggers + sticks.
    public static func makeState(from gamepad: GCExtendedGamepad, index: UInt8) -> FfiGamepadState {
        var buttons: UInt16 = 0
        if gamepad.dpad.up.isPressed { buttons |= 0x0001 }
        if gamepad.dpad.down.isPressed { buttons |= 0x0002 }
        if gamepad.dpad.left.isPressed { buttons |= 0x0004 }
        if gamepad.dpad.right.isPressed { buttons |= 0x0008 }
        if gamepad.buttonMenu.isPressed { buttons |= 0x0010 }
        if gamepad.buttonOptions?.isPressed == true { buttons |= 0x0020 }
        if gamepad.leftThumbstickButton?.isPressed == true { buttons |= 0x0040 }
        if gamepad.rightThumbstickButton?.isPressed == true { buttons |= 0x0080 }
        if gamepad.leftShoulder.isPressed { buttons |= 0x0100 }
        if gamepad.rightShoulder.isPressed { buttons |= 0x0200 }
        if gamepad.buttonA.isPressed { buttons |= 0x1000 }
        if gamepad.buttonB.isPressed { buttons |= 0x2000 }
        if gamepad.buttonX.isPressed { buttons |= 0x4000 }
        if gamepad.buttonY.isPressed { buttons |= 0x8000 }

        func toTrigger(_ v: Float) -> UInt8 {
            UInt8(min(max(v, 0.0), 1.0) * 255.0)
        }

        func toAxis(_ v: Float) -> Int16 {
            let clamped = min(max(v, -1.0), 1.0)
            return Int16(clamped * 32767.0)
        }

        return FfiGamepadState(
            controllerIndex: index,
            buttons: buttons,
            leftTrigger: toTrigger(gamepad.leftTrigger.value),
            rightTrigger: toTrigger(gamepad.rightTrigger.value),
            leftStickX: toAxis(gamepad.leftThumbstick.xAxis.value),
            leftStickY: toAxis(gamepad.leftThumbstick.yAxis.value),
            rightStickX: toAxis(gamepad.rightThumbstick.xAxis.value),
            rightStickY: toAxis(gamepad.rightThumbstick.yAxis.value)
        )
    }
}
