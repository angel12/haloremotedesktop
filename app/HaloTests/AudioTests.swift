import XCTest
@testable import Halo

@MainActor
final class AudioTests: XCTestCase {
    /// 48 kHz: 100 ms is 4800 frames, 200 ms 9600; blocks of 20 ms are 960.
    private func buffer() -> AudioJitterBuffer { AudioJitterBuffer(sampleRate: 48_000, channels: 2) }

    func testTheFirstBlockWaitsAndTheNextFollowOn() {
        var b = buffer()
        XCTAssertEqual(b.delay, 4800)
        XCTAssertEqual(b.limit, 9600)
        XCTAssertEqual(b.place(frames: 960, now: 1000), 5800, "100 ms ahead")
        XCTAssertEqual(b.place(frames: 960, now: 1960), 6760, "straight after the first")
        XCTAssertEqual(b.place(frames: 960, now: 2920), 7720)
    }

    func testAGapStartsAgainWithTheDelay() {
        var b = buffer()
        XCTAssertEqual(b.place(frames: 960, now: 0), 4800)
        // The block ended at 5760; the next one is late, so it waits again.
        XCTAssertEqual(b.place(frames: 960, now: 6000), 10_800)
    }

    func testLateAudioIsDroppedUntilTheQueueIsBackToTheDelay() {
        var b = buffer()
        // A burst: 15 blocks at once, after a stall.
        var placed: [Int64?] = []
        for _ in 0..<15 { placed.append(b.place(frames: 960, now: 0)) }
        // 100 ms of delay, then 200 ms queued is the limit: blocks 1–6 fit
        // (ending at 4800 + 6 × 960 = 10560), and the rest are dropped.
        XCTAssertEqual(placed.prefix(6).compactMap { $0 }.count, 6)
        XCTAssertEqual(placed.prefix(6).last, 4800 + 5 * 960)
        XCTAssertTrue(placed.dropFirst(6).allSatisfy { $0 == nil }, "\(placed)")
        XCTAssertTrue(b.catchingUp)
        // Played down to 120 ms queued: still above the delay, still dropped.
        XCTAssertNil(b.place(frames: 960, now: 10_560 - 5760))
        // Back to 100 ms queued: blocks join again, straight after the queue.
        XCTAssertEqual(b.place(frames: 960, now: 10_560 - 4800), 10_560)
        XCTAssertFalse(b.catchingUp)
    }

    func testTwoSecondsOfSilenceIsIdle() {
        var b = buffer()
        XCTAssertFalse(b.isIdle(now: 1_000_000), "nothing queued yet")
        XCTAssertEqual(b.place(frames: 960, now: 0), 4800)
        XCTAssertEqual(b.idle, 96_000)
        XCTAssertFalse(b.isIdle(now: 5760 + 95_999))
        XCTAssertTrue(b.isIdle(now: 5760 + 96_000), "2 s after the last block ended")
    }

    func testPCMBecomesFloatsPerChannel() {
        // Two frames of stereo: (0, -32768), (16384, 32767), then half a frame.
        let pcm = Data([0x00, 0x00, 0x00, 0x80, 0x00, 0x40, 0xff, 0x7f, 0x01])
        let out = PCM16.channels(pcm, count: 2)
        XCTAssertEqual(out.count, 2)
        XCTAssertEqual(out[0], [0, 0.5])
        XCTAssertEqual(out[1], [-1, Float(32767) / 32768])
        XCTAssertEqual(PCM16.channels(Data([0x00, 0x40]), count: 1), [[0.5]])
        XCTAssertEqual(PCM16.channels(pcm, count: 0), [])
    }

    /// 20 ms of 48 kHz stereo silence.
    private let block = AudioChunk(sampleRate: 48_000, channels: 2, pcm: Data(count: 960 * 4))

    func testOnlyTheTabInFrontPlays() {
        let output = FakeAudioOutput()
        let player = AudioPlayer(output: output)
        player.play(block, front: false, at: 0)
        XCTAssertTrue(output.starts.isEmpty, "a tab in the back discards its sound")
        XCTAssertEqual(player.received, 1)
        player.play(block, front: true, at: 0)
        output.now = 960
        player.play(block, front: true, at: 0.02)
        XCTAssertEqual(output.starts.count, 1)
        XCTAssertEqual(output.starts.first?.0, 48_000)
        XCTAssertEqual(output.starts.first?.1, 2)
        XCTAssertEqual(output.scheduled, [4800, 5760], "100 ms ahead, then straight after")
        XCTAssertTrue(player.isPlaying)
        player.play(block, front: false, at: 0.04)
        XCTAssertEqual(output.stops, 1, "going to the back stops the sound")
        XCTAssertFalse(player.isPlaying)
        player.stop()
        XCTAssertEqual(output.stops, 1)
    }

    func testTheOutputStopsAfterTwoSecondsOfSilence() {
        let output = FakeAudioOutput()
        let player = AudioPlayer(output: output)
        player.play(block, front: true, at: 0) // plays from 4800 to 5760
        output.now = 5760 + 95_999
        player.stopIfIdle()
        XCTAssertTrue(player.isPlaying)
        output.now = 5760 + 96_000
        player.stopIfIdle()
        XCTAssertFalse(player.isPlaying, "2 s of silence")
        XCTAssertEqual(output.stops, 1)
        player.play(block, front: true, at: 3)
        XCTAssertEqual(output.starts.count, 2, "the next block starts it again")
    }

    func testAnOutputThatStoppedItselfStopsThePlayer() {
        let output = FakeAudioOutput()
        let player = AudioPlayer(output: output)
        player.play(block, front: true, at: 0)
        XCTAssertTrue(player.isPlaying)
        output.isRunning = false // the engine stopped during silence
        player.stopIfIdle()
        XCTAssertFalse(player.isPlaying)
        XCTAssertEqual(output.stops, 1)
    }

    func testANewFormatOrAStoppedOutputStartsAgain() {
        let output = FakeAudioOutput()
        let player = AudioPlayer(output: output)
        player.play(block, front: true, at: 0)
        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 882 * 4)), front: true, at: 0)
        XCTAssertEqual(output.starts.count, 2, "a new rate")
        XCTAssertEqual(output.scheduled.last, 4410, "100 ms at 44.1 kHz")
        output.isRunning = false // the device changed
        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 882 * 4)), front: true, at: 0)
        XCTAssertEqual(output.starts.count, 3)
        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 3)), front: true, at: 0)
        XCTAssertEqual(output.scheduled.count, 3, "less than a frame plays nothing")
    }

    func testAnOutputThatWontStartIsTriedAgainLater() {
        let output = FakeAudioOutput()
        output.canStart = false
        let player = AudioPlayer(output: output)
        player.play(block, front: true, at: 10)
        player.play(block, front: true, at: 10.5)
        XCTAssertEqual(output.starts.count, 1, "not again for a second")
        XCTAssertTrue(output.scheduled.isEmpty)
        output.canStart = true
        player.play(block, front: true, at: 11)
        XCTAssertEqual(output.starts.count, 2)
        XCTAssertEqual(output.scheduled.count, 1)
        XCTAssertEqual(player.received, 3)
    }

    func testABurstPlaysWhatKeepsUpAndDropsTheRest() {
        let output = FakeAudioOutput()
        let player = AudioPlayer(output: output)
        for _ in 0..<15 { player.play(block, front: true, at: 0) }
        XCTAssertEqual(output.scheduled.count, 6)
        XCTAssertEqual(player.dropped, 9)
    }
}

/// An `AudioOutput` that records what it's asked to play.
@MainActor
final class FakeAudioOutput: AudioOutput {
    var starts: [(Double, Int)] = []
    var scheduled: [Int64] = []
    var stops = 0
    var canStart = true
    var isRunning = false
    var now: Int64 = 0

    func start(sampleRate: Double, channels: Int) -> Bool {
        starts.append((sampleRate, channels))
        isRunning = canStart
        return canStart
    }

    func schedule(_ samples: [[Float]], at frame: Int64) { scheduled.append(frame) }

    func stop() {
        stops += 1
        isRunning = false
    }
}
