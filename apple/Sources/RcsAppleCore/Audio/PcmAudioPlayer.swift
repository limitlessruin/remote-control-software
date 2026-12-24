import AVFoundation
import Foundation

/// Low-latency player for 48kHz stereo interleaved PCM s16le frames (10ms = 1920 bytes).
public final class PcmAudioPlayer: @unchecked Sendable {
    public static let sampleRate: Double = 48_000
    public static let channels: AVAudioChannelCount = 2

    private let engine = AVAudioEngine()
    private let playerNode = AVAudioPlayerNode()
    private let format: AVAudioFormat
    private let lock = NSLock()
    private var isStarted = false
    private var queuedBuffers = 0
    private let maxQueuedBuffers: Int

    public init(maxQueuedBuffers: Int = 6) {
        self.maxQueuedBuffers = max(2, maxQueuedBuffers)
        self.format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: Self.sampleRate,
            channels: Self.channels,
            interleaved: false
        )!
        engine.attach(playerNode)
        engine.connect(playerNode, to: engine.mainMixerNode, format: format)
    }

    deinit {
        stop()
    }

    public func start() {
        lock.lock()
        defer { lock.unlock() }
        guard !isStarted else { return }

        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
        try? session.setPreferredSampleRate(Self.sampleRate)
        try? session.setPreferredIOBufferDuration(0.005)
        try? session.setActive(true)
        #endif

        do {
            try engine.start()
            playerNode.play()
            isStarted = true
        } catch {
            isStarted = false
        }
    }

    public func stop() {
        lock.lock()
        let wasStarted = isStarted
        isStarted = false
        queuedBuffers = 0
        lock.unlock()

        if wasStarted {
            playerNode.stop()
            engine.stop()
        }
    }

    /// Enqueues a raw PCM s16le 48kHz stereo frame for immediate low-latency playback.
    public func enqueuePcmS16Le(_ data: Data) {
        let frameCount = data.count / 4
        guard frameCount > 0 else { return }

        lock.lock()
        if !isStarted {
            lock.unlock()
            start()
            lock.lock()
            guard isStarted else {
                lock.unlock()
                return
            }
        }

        // Drop stale frames if playback queue backs up past target latency ceiling.
        if queuedBuffers >= maxQueuedBuffers {
            lock.unlock()
            return
        }
        queuedBuffers += 1
        lock.unlock()

        guard let buffer = AVAudioPCMBuffer(
            pcmFormat: format,
            frameCapacity: AVAudioFrameCount(frameCount)
        ) else {
            decrementQueue()
            return
        }
        buffer.frameLength = AVAudioFrameCount(frameCount)

        guard let channelData = buffer.floatChannelData else {
            decrementQueue()
            return
        }
        let leftOut = channelData[0]
        let rightOut = channelData[1]
        let scale: Float = 1.0 / 32768.0

        data.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            let samples = base.assumingMemoryBound(to: Int16.self)
            for i in 0..<frameCount {
                let l = Int16(littleEndian: samples[i * 2])
                let r = Int16(littleEndian: samples[i * 2 + 1])
                leftOut[i] = Float(l) * scale
                rightOut[i] = Float(r) * scale
            }
        }

        if !engine.isRunning {
            try? engine.start()
        }
        if !playerNode.isPlaying {
            playerNode.play()
        }

        playerNode.scheduleBuffer(buffer) { [weak self] in
            self?.decrementQueue()
        }
    }

    private func decrementQueue() {
        lock.lock()
        queuedBuffers = max(0, queuedBuffers - 1)
        lock.unlock()
    }
}
