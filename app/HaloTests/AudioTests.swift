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
}
