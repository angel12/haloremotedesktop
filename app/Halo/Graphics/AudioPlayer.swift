import AVFoundation
import Foundation

/// Where an `AudioPlayer`'s sound goes: AVAudioEngine in the app, a recorder in tests.
@MainActor
protocol AudioOutput: AnyObject {
    /// Starts (or restarts) playing, at this rate and channel count. False if it can't.
    func start(sampleRate: Double, channels: Int) -> Bool
    var isRunning: Bool { get }
    /// The output's clock, in frames since it started.
    var now: Int64 { get }
    /// Plays these samples (one array per channel) from frame `at`.
    func schedule(_ samples: [[Float]], at frame: Int64)
    func stop()
}

/// One RDP tab's sound (spec §8): blocks from `next_audio()` play through an
/// `AudioOutput`, timed by an `AudioJitterBuffer`, while the tab is in front.
/// A tab that isn't in front reads its sound and discards it. The output
/// stops when the remote has been quiet for two seconds.
@MainActor
final class AudioPlayer {
    /// Where the sound goes; tests swap in a fake.
    var output: AudioOutput
    private var buffer: AudioJitterBuffer?
    /// When an output that couldn't start may be tried again.
    private var retryAt: TimeInterval = -.infinity
    /// Looks for silence while the output runs.
    private var idleWatch: Task<Void, Never>?
    /// Blocks received, and those dropped for arriving too late (tests read them).
    private(set) var received = 0
    private(set) var dropped = 0

    /// How long to wait before trying an output that couldn't start again.
    static let retryDelay: TimeInterval = 1
    /// How often a running output looks for silence.
    static let idleCheck: Duration = .milliseconds(500)

    init(output: AudioOutput = EngineOutput()) {
        self.output = output
    }

    /// A block of the remote's sound. `front`: the tab is the one on screen.
    func play(_ chunk: AudioChunk, front: Bool, at time: TimeInterval) {
        received += 1
        guard front else { return stop() }
        let channels = Int(chunk.channels)
        let rate = Double(chunk.sampleRate)
        guard channels > 0, rate > 0, chunk.pcm.count >= 2 * channels else { return }
        if buffer?.plays(sampleRate: rate, channels: channels) != true || !output.isRunning {
            guard time >= retryAt else { return }
            guard output.start(sampleRate: rate, channels: channels) else {
                buffer = nil
                retryAt = time + Self.retryDelay
                return
            }
            buffer = AudioJitterBuffer(sampleRate: rate, channels: channels)
            watchForIdle()
        }
        let samples = PCM16.channels(chunk.pcm, count: channels)
        guard let start = buffer?.place(frames: samples[0].count, now: output.now) else {
            dropped += 1
            return
        }
        output.schedule(samples, at: start)
    }

    /// Stops the output once the remote has been quiet for two seconds
    /// (`AudioJitterBuffer.isIdle`), so the engine and, on iOS, the audio
    /// session don't stay on. The next block starts it again.
    func stopIfIdle() {
        // An engine that stopped itself (an interruption) reports a clock of 0, which is never idle.
        if !output.isRunning { stop(); return }
        guard let buffer, buffer.isIdle(now: output.now) else { return }
        stop()
    }

    private func watchForIdle() {
        idleWatch?.cancel()
        idleWatch = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.idleCheck)
                guard let self, !Task.isCancelled else { return }
                self.stopIfIdle()
            }
        }
    }

    /// Stops the sound (the tab went to the back, its session ended, or it went quiet).
    func stop() {
        idleWatch?.cancel()
        idleWatch = nil
        guard buffer != nil else { return }
        buffer = nil
        output.stop()
    }

    /// Whether sound is playing (tests read it).
    var isPlaying: Bool { buffer != nil }
}

/// An `AudioOutput` on AVAudioEngine: a player node feeding the main mixer,
/// which converts to the device's rate. On iOS the audio session plays like
/// a video app's: it ignores the silent switch but mixes with other apps.
@MainActor
final class EngineOutput: AudioOutput {
    private var engine: AVAudioEngine?
    private var node: AVAudioPlayerNode?
    private var format: AVAudioFormat?

    func start(sampleRate: Double, channels: Int) -> Bool {
        stop()
        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, options: .mixWithOthers)
        try? session.setActive(true)
        #endif
        guard let format = AVAudioFormat(standardFormatWithSampleRate: sampleRate,
                                         channels: AVAudioChannelCount(channels)) else {
            releaseSession()
            return false
        }
        let engine = AVAudioEngine()
        let node = AVAudioPlayerNode()
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        do {
            try engine.start()
        } catch {
            releaseSession()
            return false
        }
        node.play()
        self.engine = engine
        self.node = node
        self.format = format
        return true
    }

    var isRunning: Bool { engine?.isRunning ?? false }

    var now: Int64 {
        guard let node, let render = node.lastRenderTime, let time = node.playerTime(forNodeTime: render) else {
            return 0
        }
        return time.sampleTime
    }

    func schedule(_ samples: [[Float]], at frame: Int64) {
        guard let node, let format, let frames = samples.first?.count,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let channels = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(frames)
        for (i, channel) in samples.enumerated() where i < Int(format.channelCount) {
            channel.withUnsafeBufferPointer { channels[i].update(from: $0.baseAddress!, count: frames) }
        }
        node.scheduleBuffer(buffer, at: AVAudioTime(sampleTime: frame, atRate: format.sampleRate))
    }

    func stop() {
        guard engine != nil else { return }
        node?.stop()
        engine?.stop()
        releaseSession()
        engine = nil
        node = nil
        format = nil
    }

    /// Lets go of the iOS audio session so other apps' sound comes back.
    private func releaseSession() {
        #if os(iOS)
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        #endif
    }
}
