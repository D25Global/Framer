# Framer

Framer is an open-source Loom alternative built with Rust. Record your screen
locally, then share a recording through your own storage or server.

## What works today

- **Studio Mode:** capture a selected monitor to H.264 MP4, targeting 30 or
  60 fps using its native resolution (including 4K displays). Slow capture
  intervals are filled with duplicate frames to keep playback in real time.
- **Auto-zoom:** optionally follow the pointer with a smooth 1.6x crop.
- **Instant Mode:** upload the most recent recording to a self-hosted endpoint,
  an S3-compatible presigned PUT URL, or Google Drive.
- Recording stays local unless you explicitly start an upload. Upload
  credentials and URLs are only kept in memory while the app is running.

Instant Mode integrations:

- **Self-hosted:** configure an endpoint that accepts `multipart/form-data`
  with a `file` field and returns JSON containing a `url` string.
- **S3-compatible storage:** provide a presigned `PUT` URL and the public URL
  that should be shared after a successful upload. Framer does not store AWS
  keys or generate signatures.
- **Google Drive:** provide an OAuth access token with Drive file permissions.
  Framer uploads the video, makes it readable by anyone with the link, and
  returns the Drive viewer URL. The token is not saved.

## Requirements

- Rust 1.95 or newer.
- FFmpeg available on `PATH` with the `libx264` encoder enabled.
- Linux build dependencies: `pkg-config`, PipeWire development headers, and
  libclang (for example, `libpipewire-0.3-dev` and `libclang-dev` on
  Debian/Ubuntu).
- Windows, macOS, or Linux with a supported display capture backend. Linux
  capture depends on the active X11/Wayland environment and its permissions.

On Windows, install FFmpeg and add its `bin` directory to `PATH`. On macOS,
grant screen recording permission to Framer (or the terminal used to launch
it). On Linux, ensure the desktop session permits monitor capture.

## Run

```sh
cargo run --release
```

Select a monitor and frame rate in Studio Mode, then choose **Start recording**.
The MP4 is saved under `Videos/Framer` in your home directory. Stop the
recording before switching to Instant Mode to upload it.

## Build and test

```sh
cargo fmt --check
cargo test
cargo build --release
```

## Current limitations

This first version records monitor video only: microphone, system audio, webcam
overlays, recording region selection, and OAuth sign-in are not included yet.
Google Drive tokens must be obtained externally. S3 uploads require a
pre-generated presigned URL.

## License

MIT
