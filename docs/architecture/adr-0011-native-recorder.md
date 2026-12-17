# ADR 0011: Native recorder, with Hex no longer a recording backend

Status: accepted (owner decisions 2026-12-09). Skeleton on `dev`; Wave 1 fills it.

## Context

Sidenote records meetings only through Hex, a separate process it talks to over an
authenticated loopback API (`src/hex_engine.rs`, protocol 6) and whose meeting folders it
ingests (`src/core/recording_source/`, `src/listener/completion.rs`). Hex instability
becomes Sidenote instability, and users without Hex cannot record at all.

Hex is MIT licensed (`anomalyco/hex`), so its capture and segmentation code can be
adapted into AGPL-3.0-or-later Sidenote with the MIT notice kept
(`THIRD_PARTY_NOTICES.md`).

## Verified facts this design rests on

Each fact names how it was checked.

1. **Sidenote ingests Hex's on-disk meeting folder, not Hex's API, for completed
   meetings.** `core::meetings_dir()` defaults to `<data_home>/hex/meetings`
   (`src/core/meetings.rs:18`). `Snapshot::capture` (`src/core/meeting_router/inputs.rs:426`)
   reads `manifest.json` (required), `hex-original/transcript.ndjson` or
   `transcript.ndjson` (required), `audio-evidence.json`, `system.wav`, `microphone.wav`.
   `CompletedMeeting::capture_using` (`src/core/recording_source.rs:50`) requires
   `manifest.status == "complete"` and every transcript line to parse with a `text` field.
   IDs must be ASCII digits and `-`, 1 to 100 bytes, with a digit
   (`recording_source.rs:86`). Read at those lines.
2. **Hex's manifest schema** is `MeetingManifest` (`hex-upstream/src/meeting.rs:162-226`):
   `schema_version, id, title, status, created_at_ms, ended_at_ms, duration_ms,
   system: TrackManifest, microphone: TrackManifest, error, app, …`; status values
   `starting | recording | transcribing | complete | interrupted | failed`
   (`meeting.rs:251-260`); transcript lines are `TranscriptEntry { source, start_ms,
   end_ms, text }` with `source` `system | microphone` (`meeting.rs:326-360`). Sidenote
   reads `id, status, created_at_ms, duration_ms, title, speakers, notes_requested_at_ms`
   (grep of `manifest["…"]` under `src/core`). Read at those lines.
3. **Sidenote's UI drives Hex through `HexEngine`** (`src/ui/hex.rs:1992` start,
   `:2027` stop, `:711` status watch; `src/hex_engine/meeting_levels.rs` levels).
   Read at those lines.
4. **Sidenote's Windows target is `x86_64-pc-windows-gnu`** with `rust-lld` and
   `+crt-static` (`.cargo/config.toml`; CI and release use MSYS2 MINGW64,
   `.github/workflows/ci.yml:397-420`, `release.yml:230`). Hex builds
   `x86_64-pc-windows-msvc` with `+crt-static`, `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`,
   the Vulkan SDK, and `/DELAYLOAD:vulkan-1.dll` + `delayimp`
   (`hex-upstream/.cargo/config.toml`, `build.rs:25-41`, `build-desktop.yml:183-245`).
   Read at those lines.
5. **transcribe-cpp 0.6.0 at Hex's patched rev `48a10063` builds on Linux with Vulkan.**
   On `boxes-hex` (Ubuntu 24.04, gcc 13.3) after installing `cmake ninja-build pkg-config
   libvulkan-dev glslc libasound2-dev spirv-headers`, a probe crate depending on
   `transcribe-cpp = { "=0.6.0", features = ["vulkan"] }` finished `cargo build` in 2 min
   11 s. Ran it. The MSVC Windows build is unverified here: the recipe is Hex's shipped
   one (fact 4), and the CI job that proves it is a Wave 1 slice.
6. **Dependency versions** already in Sidenote's `Cargo.lock`: `windows 0.62.2`,
   `windows-core 0.62.2`, `windows-sys 0.61.2`, `hound 3.5.1`, `thiserror 2.0.21` (same
   as Hex). New: `cpal 0.18.2` (Windows only) and `rubato 5.0.1`, the versions in Hex's
   `Cargo.lock`. Read from both lockfiles.
7. **Sidenote already has engine traits** `LanguageId` and `SpeechEngine`
   (`src/core/asr/mod.rs:39-45`) for its ONNX Anuvani LID and IndicConformer models, and
   a Silero VAD stage (`src/core/meeting_router/vad.rs`). Read at those lines.

## Decision

### D1. The native recorder writes Hex's meeting folder format into `meetings_dir()`

Same files, same manifest schema, same ID format. The listener, router, notes, Ask, and
sync ingest native recordings with no change. The one rule: only one backend records at
a time (the backend setting picks it; both use the same ID format and folder root).

### D2. Two seams, in `crates/sidenote-recorder`

- `RecorderBackend` (`src/backend.rs`): `kind, availability, start(&StartRequest) ->
  RecordingId, stop(&RecordingId) -> StopReport, status() -> RecorderStatus,
  levels() -> Option<Levels>`. Implemented by the native recorder
  (`session::NativeRecorder`, Wave 2) and by the app's Hex adapter
  (`src/recorder/hex_backend.rs`).
- `Transcriber` (`src/transcriber.rs`): `id, supports(language), transcribe(&Chunk,
  &LanguageHint) -> Transcript`. Implemented by the `sidenote-asr` worker client
  (`asr_client.rs`), the app's ONNX Indic adapter (`src/recorder/onnx_transcriber.rs`,
  feature `asr-runtime`), and later cloud ASR. ADR 0009 per-chunk routing chooses a
  `Transcriber` per chunk and never depends on which one.

Both files, `protocol.rs`, and `capture.rs` are frozen while Wave 1 runs.

### D3. transcribe.cpp runs out of process, in `crates/sidenote-asr`

The app stays on windows-gnu (fact 4). transcribe.cpp's CMake build, static MSVC CRT,
and delay-loaded Vulkan loader are proven only on MSVC (Hex), so the worker is a
separate binary, `sidenote-asr`, in its own Cargo workspace (root `exclude`), built for
`x86_64-pc-windows-msvc` on Windows and natively on Linux. The app spawns it hidden and
speaks `sidenote_recorder::protocol` over stdio (length-prefixed JSON header plus raw
`f32` audio). Benefits: no toolchain change for the app; a GPU driver fault or OOM abort
kills only the worker, while capture keeps writing WAV and the final pass retranscribes.
Primary models: Parakeet v2/v3, Whisper large-v3-turbo, Whisper Hindi2Hinglish, with
Silero VAD; Vulkan with CPU fallback; no VC++ Redistributable.

### D4. Capture stays in process

WASAPI microphone capture and loopback use the `windows` crate and `cpal` (Windows-only
dependency), both of which build on windows-gnu. No `cpal` on Linux, so CI needs no ALSA.

Windows records one application's system audio through WASAPI process loopback; Linux
uses PipeWire's `pw-record` and `pw-dump` child processes for microphones, all system
audio, and per-application output streams, linking no PipeWire library. A chosen
application never falls back to all computer audio. Process loopback needs Windows build
20348, the minimum Microsoft documents (Windows 11 or Server 2022); an older Windows lists
no applications and refuses a saved one.

### D5. Hex is no longer a recording backend (amended 2026-12-12)

Owner decision 2026-12-12: Sidenote records only with the built-in engine
(`NativeRecorder` in `crates/sidenote-recorder` plus the `sidenote-asr` worker).
Hex is never a recording backend, and no Hex install state, pin, connection,
status, "Meetings in Hex" setting or auto-launch gates recording. Recording
readiness keys off the built-in recorder alone: the speech worker beside the
app, a GGUF model (Sidenote's own, or shared read-only from Hex's models
folder), and Windows or Linux capture. This replaces the earlier "Hex stays, opt-in
only" decision. Sidenote keeps reading Hex's models
(`sidenote_recorder::hex_models`) and meetings from `meetings_dir()`; the
folder format in D1 is unchanged, so ingestion needs no change. There is no
recorder picker and no stored `recorder_choice` preference; an old value left in
a saved `local/ui.json` is ignored on load.

### D6. Multi-language specialists stay in the app

Anuvani LID and IndicConformer (`ort`, `src/core/asr/onnx.rs`) stay where they are and
gain a `Transcriber` adapter. Routing (ADR 0009) can send a Hindi chunk to IndicConformer
and an English chunk to Parakeet in the same meeting.

## Module ownership (zero-overlap)

| Path | Owner |
|---|---|
| `crates/sidenote-recorder/{Cargo.toml, src/lib.rs, backend.rs, transcriber.rs, protocol.rs, capture.rs}`, `crates/sidenote-asr/{Cargo.toml, .cargo/config.toml, build.rs}`, root `Cargo.toml`, both `Cargo.lock` | lead only |
| `src/folder.rs`, `src/track.rs` | W1 |
| `src/dsp.rs`, `src/segment.rs` | W2 |
| `src/capture/wasapi.rs` | W3 |
| `src/capture/loopback.rs` | W4 |
| `src/echo.rs` | W5 |
| `crates/sidenote-asr/src/*` | W6 |
| `src/asr_client.rs`, app `src/recorder/hex_backend.rs`, `src/recorder/onnx_transcriber.rs` | W7 |
| app `src/ui/live/pill.rs`, `src/ui/live/recording_control.rs`, `src/ui/ask.rs` | W8 (sidenote-214 B2) |
| `src/session.rs`, app `src/ui/hex.rs` backend switch, settings | Wave 2 |

Paths without a crate prefix are under `crates/sidenote-recorder/`. Each slice edits only
its rows; a slice that needs a new dependency or a frozen-type change stops and asks the
lead.

## Consequences

- Release and CI gain an MSVC job for `sidenote-asr` (Vulkan SDK, SPIRV-Headers,
  import check that `vulkan-1.dll` is delay-loaded and no VC++ runtime DLL is imported),
  and the installer bundles `sidenote-asr.exe` beside `sidenote.exe`.
- Linux CI's `--workspace` runs compile and test `sidenote-recorder`; Windows CI runs
  `-p sidenote` only, so a Windows step for `-p sidenote-recorder` is needed before the
  capture slices count as tested.
- Two lockfiles: root `Cargo.lock` and `crates/sidenote-asr/Cargo.lock`.
- Rejected: switching the app to MSVC (touches every build, ort loading and velopack
  packaging for one dependency); building transcribe.cpp under MinGW (Vulkan delay-load
  and static C++ runtime unproven there); linking transcribe.cpp in process (a driver
  fault would take down the app, the instability this ADR exists to remove).
