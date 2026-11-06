# Recorded KVM fixtures

Made by the `capture` example against a real GL.iNet / PiKVM, never by hand:

```sh
cargo run -p halo-proto-pikvm --features capture --example capture
```

It reads `~/.config/halo-spikes/.env` (`PIKVM_HOST`, `PIKVM_USER`,
`PIKVM_PASSWORD`, `PIKVM_FINGERPRINT`; see the example's header). Without the
fingerprint it only shows the certificate and stops.

| File                  | What it is                                                     |
| --------------------- | -------------------------------------------------------------- |
| `info.json`           | `GET /api/info`, redacted by an allowlist                      |
| `media-event.json`    | the first message of `/api/media/ws`                           |
| `streamer-event.json` | the first `streamer` event of `/api/ws`                        |
| `video.h264`          | the first seconds of video, from a key frame, as Annex-B       |
| `video-index.json`    | each access unit's `offset`, `len` and `key` in `video.h264`   |

The three JSON files are redacted by an allowlist (`capture.rs`: `INFO`,
`MEDIA`, `STREAMER`): only the listed paths keep their values, and every other
string, number and object key becomes `<redacted>`. **Read all three before
committing them**, in case a device puts something in a place the allowlist
keeps.

**`video.h264` shows the target's screen.** Put something harmless on it (an
empty desktop or a test pattern) before recording; the file is committed.

`tests/fixtures.rs` checks every file present against the shipping parsers and,
on Apple, the VideoToolbox decoder. It passes when none has been recorded.
