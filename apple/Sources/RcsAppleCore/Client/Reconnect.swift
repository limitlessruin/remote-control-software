import Foundation
import RcsFFI

/// Why a connection failed or ended. The Rust core puts the kind in front of its messages, as in
/// `[offline] …` (see `crates/rcs-net/src/failure.rs`).
public struct ConnectionFailure: Equatable {
    public enum Kind: String, CaseIterable {
        case wrongPassword, wrongRelayPassword, hostNotVerified, lockedOut, incompatible, cancelled
        case offline, hostStopped, hostClosed, interrupted, gaveUp, unknown

        /// Whether the same attempt may work a little later.
        public var canRetry: Bool {
            switch self {
            case .offline, .hostClosed, .interrupted: return true
            case .wrongPassword, .wrongRelayPassword, .hostNotVerified, .lockedOut, .incompatible,
                 .cancelled, .hostStopped, .gaveUp, .unknown: return false
            }
        }
    }

    public var kind: Kind
    public var message: String

    public init(kind: Kind, message: String) {
        self.kind = kind
        self.message = message
    }

    public init(coded text: String) {
        if text.hasPrefix("["), let end = text.firstIndex(of: "]"),
           let kind = Kind(rawValue: String(text[text.index(after: text.startIndex)..<end]))
        {
            self.init(kind: kind, message: text[text.index(after: end)...].trimmingCharacters(in: .whitespaces))
        } else {
            self.init(kind: .unknown, message: text)
        }
    }

    public init(_ error: Error) {
        switch error {
        case let RcsError.Network(msg): self.init(coded: msg)
        case let RcsError.InvalidArgument(msg): self.init(kind: .unknown, message: msg)
        case RcsError.Closed: self.init(kind: .cancelled, message: "连接已取消")
        default: self.init(kind: .unknown, message: error.localizedDescription)
        }
    }
}

/// When to try again. `ReconnectPolicy` in `crates/rcs-net/src/reconnect.rs` does the same.
public struct ReconnectPolicy {
    /// Before the first attempt, in seconds. Doubles until `maxDelay`.
    public var firstDelay: TimeInterval = 1
    public var maxDelay: TimeInterval = 4
    /// For one attempt.
    public var patience: TimeInterval = 10
    /// For everything.
    public var limit: TimeInterval = 30

    public init() {}

    /// How long to wait before the next attempt. `nil` means to stop.
    public func delay(after last: ConnectionFailure.Kind, attempts: Int, elapsed: TimeInterval) -> TimeInterval? {
        guard last.canRetry else { return nil }
        let delay = min(maxDelay, firstDelay * pow(2, Double(min(attempts, 16))))
        return elapsed + delay < limit ? delay : nil
    }

    /// What to report once there are no more attempts.
    public static func final(_ last: ConnectionFailure) -> ConnectionFailure {
        guard last.kind.canRetry else { return last }
        // That the device is offline says more than that it took too long.
        return ConnectionFailure(
            kind: last.kind == .offline ? .offline : .gaveUp,
            message: "自动重连没有成功：\(last.message)"
        )
    }
}

/// Notices that nothing arrives any more, long before QUIC gives the connection up.
/// `LinkMonitor` in `crates/rcs-net/src/link_monitor.rs` does the same.
public struct LinkMonitor<Received: Equatable> {
    /// Something arrives at least every second, because clients ping that often.
    private let silence: TimeInterval = 3
    /// After a longer break between checks, nobody knows when something arrived last.
    private let maxBreak: TimeInterval = 2
    private var last: (received: Received, since: TimeInterval, checked: TimeInterval)?

    public init() {}

    /// Call this several times a second with something that changes when data arrives. Returns
    /// whether the connection seems to be interrupted.
    public mutating func isSilent(_ received: Received, now: TimeInterval) -> Bool {
        var since = now
        if let last, last.received == received, now - last.checked < maxBreak { since = last.since }
        last = (received, since, now)
        return now - since >= silence
    }
}
