import Foundation

/// When each block of an RDP session's sound plays, on the output's clock
/// (frames at `sampleRate`). The first block after a start or a gap waits
/// `delay`, about 100 ms, so blocks that arrive a little late still follow
/// on without a gap. Audio that arrives too late to keep up is dropped
/// instead of drifting: once more than `limit` is queued, blocks are dropped
/// until the queue is back down to `delay`. Two seconds after the queued
/// audio ran out, the sound is idle and the output can stop.
struct AudioJitterBuffer: Equatable {
    let sampleRate: Double
    let channels: Int
    /// Where the audio queued so far ends; `nil` before the first block.
    private(set) var end: Int64?
    /// Dropping blocks until the queue is back down to `delay`.
    private(set) var catchingUp = false

    static let delaySeconds = 0.1
    static let limitSeconds = 0.2
    static let idleSeconds = 2.0

    init(sampleRate: Double, channels: Int) {
        self.sampleRate = sampleRate
        self.channels = channels
    }

    var delay: Int64 { Int64((sampleRate * Self.delaySeconds).rounded()) }
    var limit: Int64 { Int64((sampleRate * Self.limitSeconds).rounded()) }
    var idle: Int64 { Int64((sampleRate * Self.idleSeconds).rounded()) }

    /// No block has been queued for `idle` past the end of the last one.
    func isIdle(now: Int64) -> Bool {
        guard let end else { return false }
        return now - end >= idle
    }

    /// Whether a block in this format can join the queue (or the output starts again).
    func plays(sampleRate: Double, channels: Int) -> Bool {
        self.sampleRate == sampleRate && self.channels == channels
    }

    /// Where a block of `frames` starts, with the output at `now`; `nil` drops it.
    mutating func place(frames: Int, now: Int64) -> Int64? {
        let start: Int64
        if let end, end > now {
            let queued = end - now
            if queued > limit { catchingUp = true }
            if catchingUp, queued > delay { return nil }
            catchingUp = false
            start = end
        } else {
            // Nothing left to play: start again `delay` ahead.
            catchingUp = false
            start = now + delay
        }
        end = start + Int64(frames)
        return start
    }
}

/// 16-bit PCM as RDP sends it.
enum PCM16 {
    /// Little-endian interleaved samples as floats from −1 to 1, one array per
    /// channel (AVAudioEngine's standard format). A trailing partial frame is ignored.
    static func channels(_ pcm: Data, count channels: Int) -> [[Float]] {
        guard channels > 0 else { return [] }
        let frames = pcm.count / (2 * channels)
        var out = [[Float]](repeating: [Float](repeating: 0, count: frames), count: channels)
        pcm.withUnsafeBytes { raw in
            for frame in 0..<frames {
                for channel in 0..<channels {
                    let offset = (frame * channels + channel) * 2
                    let sample = Int16(littleEndian: raw.loadUnaligned(fromByteOffset: offset, as: Int16.self))
                    out[channel][frame] = Float(sample) / 32768
                }
            }
        }
        return out
    }
}
