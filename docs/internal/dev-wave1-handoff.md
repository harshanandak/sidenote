# Wave 1 handoff: native recorder + sidenote-214 B2 (for the swarm orchestrator)

Written by the Opus core-audit lead, 2026-12-09. Design: `docs/architecture/adr-0011-native-recorder.md`.
Branch: `private/dev` (unprotected fast trunk). Hex source: `E:/Personal-Projects/hex-upstream` at `007218615`.
Line numbers below are from that commit.

## Rules for every worker

- Model: Pi `openrouter-meta/meta/muse-ember-1.1:free`, `thinking: high` (owner: no Savant; Devin only as last resort for Windows COM).
- Run on `boxes-hex` (T3 env `f598b21a-057b-499a-a3fc-48b110fff72e`, project `863d5315-7973-41e9-aeb0-40ecc1a724b8`). Repo there: `/home/boxes/sidenote`. Start each worktree from `origin/dev`.
- Edit **only** the owned files listed for your slice. Never edit `Cargo.toml`, `Cargo.lock`, `lib.rs`, `backend.rs`, `transcriber.rs`, `protocol.rs`, `capture.rs`, or another slice's file. Need a dependency or a frozen-type change: stop and report.
- **No `cargo` in writers** (8 GiB box). `rustfmt --edition 2024 <your files>` is allowed.
- Comments: only `///`, `//!`, `// SAFETY:` (CI `no_comments_diff.py` rejects any other added `//` comment).
- Each adapted file keeps a `//!` line naming the Hex source file and "(MIT)". No `unwrap`/`expect` outside tests. Synthetic audio fixtures only; never real meetings, logs, or the installed apps.
- Errors: return `std::io::Result` or the frozen error types; no `color_eyre`, no `anyhow` in `sidenote-recorder`.
- Hex-only concerns to drop while porting: `app_settings`, `labs`, `rune_ui`, `desktop`, the Hex virtual microphone (`hex_microphone`), dictation, tray.
- Done = commit on your branch with message `recorder: <slice> (ADR 0011 W<n>)` and report: files touched, Hex lines ported, what was dropped, open questions.

Paths without a crate prefix are under `crates/sidenote-recorder/`.

## Slices

### W1: meeting folder + track writer
Owns: `src/folder.rs`, `src/track.rs`.
Port: Hex `src/meeting.rs` 162-360 (manifest, status, track manifest, gap padding, transcript entry, coalesce), 427-470 (record setup: id, initial manifest), 780-935 (track writing, finalize, ndjson temp+rename), 1402-1414 (`write_manifest`).
Implement:
```rust
// folder.rs
pub const SCHEMA_VERSION: u8 = 1;
pub enum MeetingStatus { Starting, Recording, Transcribing, Complete, Interrupted, Failed } // serde snake_case
pub struct MeetingManifest { pub schema_version: u8, pub id: String, pub title: String, pub status: MeetingStatus,
  pub created_at_ms: u64, pub ended_at_ms: Option<u64>, pub duration_ms: Option<u64>,
  pub system: TrackManifest, pub microphone: TrackManifest, pub error: Option<String>, pub app: Option<String>,
  #[serde(flatten)] pub extra: serde_json::Map<String, serde_json::Value> } // keeps Hex/Sidenote fields it does not model
pub struct TrackManifest { file, sample_rate: Option<u32>, first_pts_us: Option<i64>, last_pts_us: Option<i64>,
  first_arrival_us: Option<u64>, samples: u64, dropped_packets: u64, gaps: Vec<TrackGap> } // field names exactly Hex's
pub struct TrackGap { pub start_ms: u64, pub duration_ms: u64 }
pub struct TranscriptEntry { pub source: crate::Source, pub start_ms: u64, pub end_ms: u64, pub text: String }
pub fn new_recording_id(created_at_ms: u64) -> crate::RecordingId; // "{created_at_ms}-{pid}", Hex meeting.rs:442
pub fn coalesce_transcript(entries: impl IntoIterator<Item = TranscriptEntry>) -> Vec<TranscriptEntry>;
pub struct MeetingFolder { /* dir */ }
impl MeetingFolder {
  pub fn create(root: &Path, manifest: &MeetingManifest) -> io::Result<Self>; // root/<id>/manifest.json
  pub fn path(&self) -> &Path;
  pub fn write_manifest(&self, manifest: &MeetingManifest) -> io::Result<()>; // temp file + rename
  pub fn append_live(&self, entry: &TranscriptEntry) -> io::Result<()>;       // live ndjson beside the manifest
  pub fn finalize_transcript(&self, entries: &[TranscriptEntry]) -> io::Result<()>; // temp + rename to transcript.ndjson
}
// track.rs
pub struct TrackWriter { /* hound writer + TrackManifest */ }
impl TrackWriter {
  pub fn create(path: &Path, sample_rate: u32) -> io::Result<Self>; // 16-bit PCM mono WAV
  pub fn push(&mut self, packet: &crate::capture::Packet) -> io::Result<()>; // pads gaps >= 1 s (Hex missing_samples, 303-324)
  pub fn manifest(&self) -> &crate::folder::TrackManifest;
  pub fn finish(self) -> io::Result<crate::folder::TrackManifest>;
}
```
Tests: manifest JSON round trip; a folder written by W1 passes Sidenote's ingest rules (status `complete`, every ndjson line has `text`, ID valid); gap padding with `FixtureSource`.

### W2: DSP + pause segmenter
Owns: `src/dsp.rs`, `src/segment.rs`.
Port: Hex `src/audio/input_level.rs` 1-70, `src/audio/mix_format.rs` 1-248, `src/dictation.rs` 578-~660 (`StreamingResampler`, rubato), `src/transcription/pause_segmenter.rs` 1-238 (incl. its tests and `noise`/`utterance` test helpers).
Implement:
```rust
// dsp.rs
pub struct LevelMeter { /* smoothed RMS */ } impl LevelMeter { pub fn new() -> Self; pub fn push(&mut self, samples: &[f32]); pub fn level(&self) -> f32 /* 0..=1 */ }
pub struct MixFormat { /* as Hex */ } impl MixFormat { pub fn parse(bytes: &[u8]) -> Option<Self>; pub fn is_decodable(&self) -> bool; pub fn decode_mono(&self, bytes: &[u8]) -> Vec<f32> }
pub fn downmix(interleaved: &[f32], channels: u16) -> Vec<f32>;
pub struct Resampler { /* rubato 5 */ } impl Resampler { pub fn new(from_rate: u32) -> io::Result<Self>; pub fn push(&mut self, samples: &[f32]) -> Vec<f32> /* at ASR_SAMPLE_RATE */; pub fn flush(&mut self) -> Vec<f32> }
// segment.rs
pub struct PauseSegmenter { .. } impl PauseSegmenter { pub fn new(sample_rate: u32) -> Self; pub fn push(&mut self, samples: &[f32]) -> Option<usize> } // Hex semantics: returns a cut offset
```
Hex's `input_level` keeps a global; make `LevelMeter` an owned value instead. rubato's resolved version is 5.1.0.

### W3: Windows microphone capture
Owns: `src/capture/wasapi.rs`.
Port: Hex `src/audio/wasapi_capture.rs` 1-657, `src/audio/input_format.rs` 1-295, `src/audio/call_input.rs` 1-35. Drop `hex_microphone` feeds and `CaptureFeedSwitch`.
Implement:
```rust
pub struct MicrophoneCapture { .. }
impl MicrophoneCapture {
  pub fn open(endpoint_id: Option<&str>, clock: std::time::Instant) -> Result<Self, crate::RecorderError>; // None = default eCapture/eConsole
  pub fn devices() -> Result<Vec<(String /*id*/, String /*name*/)>, crate::RecorderError>;
}
impl crate::capture::AudioSource for MicrophoneCapture { /* source() = Source::Microphone; mono packets; arrival_us from clock */ }
```
Uses `windows 0.62.2` features already enabled (Media_Audio, Com, Threading, KernelStreaming, Variant) and `cpal 0.18.2`. Everything `#[cfg(windows)]` already via `capture.rs`. Every `unsafe` block needs `// SAFETY:`.

### W4: Windows system loopback
Owns: `src/capture/loopback.rs`.
Port: Hex `src/meeting/windows.rs` 1-342 (cpal loopback on the default render device, xrun and realtime-denied handling). Drop `reveal` (Explorer) and Hex `mix`/`warning` glue; downmix inline or call `crate::dsp::downmix` once W2 lands (coordinate through the orchestrator; until then a private helper).
Implement:
```rust
pub struct SystemCapture { .. }
impl SystemCapture { pub fn open(clock: std::time::Instant) -> Result<Self, crate::RecorderError>; }
impl crate::capture::AudioSource for SystemCapture { /* source() = Source::System */ }
```

### W5: echo suppression
Owns: `src/echo.rs`.
Port: Hex `src/meeting/echo.rs` 1-498 (`EchoEnvelope`, `Signal`, `Locality`, constants, fixtures `speech`/`room_noise`/`bleed`/`envelope` 353-410) and `src/meeting/echo_replay_tests.rs` 1-366 as `#[cfg(test)] mod tests` inside `echo.rs`. Replace `super::MeetingSource` with `crate::Source`. Make `EchoEnvelope`, `Signal`, `Locality` `pub`.

### W6: sidenote-asr worker (transcribe.cpp + Silero VAD)
Owns: `crates/sidenote-asr/src/main.rs` and new files under `crates/sidenote-asr/src/` (`engine.rs`, `vad.rs`).
Port: Hex `src/transcription/gguf_session.rs` 1-769 (session lifecycle, `OfflineGgufSession::new/run/transcribe_chunked`, cancel token), `src/transcription/speech_detector.rs` 1-221 (Silero VAD via transcribe_cpp, `contains_speech`), backend init from `src/transcription/local_transcriber.rs` (`init_backends`). Drop downloads, catalog, dictation, Hex globals.
Implement the protocol in `sidenote_recorder::protocol`: `Hello` → `Ready{backends}` (report `"vulkan"` only when a Vulkan device initialises, else `"cpu"`); `Load{kind, model_path, vocabulary, gpu}` → `Loaded`; `Transcribe` → `Transcript` (words relative to chunk start); `Detect` → `Speech{spans}`; errors as `Response::Error` with the right `ErrorKind`; never panic on bad input. Model loads once per process. Unit tests use protocol round trips only (no model files on CI).

### W7: worker client + app adapters
Owns: `src/asr_client.rs`; app `src/recorder/hex_backend.rs`, `src/recorder/onnx_transcriber.rs`.
Implement:
```rust
// asr_client.rs
pub struct WorkerTranscriber { .. }
impl WorkerTranscriber {
  pub fn spawn(exe: &Path, model: &Path, kind: protocol::ModelKind, vocabulary: Vec<String>) -> Result<Self, TranscribeError>;
  // Windows: CREATE_NO_WINDOW (0x0800_0000) via std::os::windows::process::CommandExt; Hello/Ready handshake; restart once after WorkerExited
}
impl Transcriber for WorkerTranscriber { .. } // words: chunk.start_ms + wire offsets
// app src/recorder/hex_backend.rs
pub struct HexBackend(crate::hex_engine::HexEngine);
impl sidenote_recorder::RecorderBackend for HexBackend { .. } // start -> HexEngine::record_start(title, &capabilities); stop -> record_stop(id, &caps); status -> status(); levels -> MeetingLevelsReader
// app src/recorder/onnx_transcriber.rs (feature asr-runtime)
pub struct IndicTranscriber(crate::core::asr::IndicConformer);
impl sidenote_recorder::Transcriber for IndicTranscriber { .. } // map Reading{text,tokens,confidence} -> Transcript; Token.seconds -> Word ms
```
Do not change `hex_engine.rs`, `core/asr/*`, or any caller. Read `src/hex_engine.rs:1301-1490` and `src/core/asr/mod.rs` first.

### W8: sidenote-214 B2 (Track 2, UI)
Owns: `src/ui/live/pill.rs`, `src/ui/live/recording_control.rs`, `src/ui/ask.rs` (Forge `sidenote-214` expectedFiles).
Spec: `forge-next issue show sidenote-214`, slice B2: nub in its own floating capsule left of the Ask bar, same baseline, 32 px high, chip fill, 12 px gap; Ask input starts at its own left padding; at phone width the capsule stacks inside the bar as today. No change to pause/resume or a11y labels. Verify by headless render (render workflow / `sidenote-160` helper), light and dark, 1320 and 360 widths; no new exact-pixel x/y pin tests.
`sidenote-213` (PR #1144) is merged, so B2 is unblocked.

## Batch compile pass (orchestrator, once per wave, on boxes-hex)

Merge slice branches onto `dev` first (files are disjoint, so no conflicts). Then, in one worktree:
```bash
export PATH=/home/boxes/bin:$HOME/.cargo/bin:$PATH RUSTUP_TOOLCHAIN=stable CARGO_INCREMENTAL=0  # /home/boxes/bin has windres for the app's build.rs
L=x86_64-unknown-linux-gnu; W=x86_64-pc-windows-gnu
flock /home/boxes/box-check.lock bash -c "
  cargo test   -j2 --locked --target $L -p sidenote-recorder &&
  cargo clippy -j2 --locked --target $L -p sidenote-recorder --all-targets -- -D warnings &&
  cargo clippy -j2 --locked --target $W -p sidenote-recorder --all-targets -- -D warnings &&
  cargo clippy -j2 --locked --target $W -p sidenote --all-targets --features dev,asr-runtime -- -D warnings &&
  cargo clippy -j2 --locked --target $L -p sidenote --all-targets -- -D warnings &&
  (cd crates/sidenote-asr && cargo clippy -j2 --locked --target $L --all-targets -- -D warnings && cargo test -j2 --locked --target $L) &&
  python3 -I tools/prove_linux_boundaries.py ."
```
The windows-gnu clippy runs compile the `cfg(windows)` capture code on Linux (check only, no link). Feed every compiler error back to the owning slice's worker by file path. `sidenote-asr` for MSVC cannot be built on Linux; that is the CI job below.

## Gotchas

- **pre-push hook** (`E:/Personal-Projects/tools/automation/sidenote/githooks/pre-push`): every pushed SHA needs `<git-common-dir>/sidenote-receipts/<sha>.json` from `node E:/Personal-Projects/tools/automation/sidenote/record-receipt.mjs --repo <wt> --head HEAD --base <remote dev sha> --clippy <sha>:0 --tests <full-sha>:boxes-hex:0 --test-command "<each command run>" --limit <n>`. `review-unit.py` then checks the line limit, the Clippy and Linux-test receipts for the exact head. `dev` has no 399-line slicing (owner 2026-12-09), so set `--limit` to the wave's real diff size; Clippy and box tests on the exact head still apply. Never `--no-verify`.
- **No cargo on the laptop.** All Rust compile happens on boxes-hex.
- **boxes-hex sleeps** after 5-15 idle minutes; long `scp`/`ssh` can drop mid-transfer (a lockfile copy was truncated once). Wake with `node E:/Personal-Projects/tools/automation/boxes/boxes-power.mjs wake --box hex-meetings`, and compare `sha256sum` after copying files.
- **boxes-hex toolchain** now has `cmake ninja-build pkg-config libvulkan-dev glslc libasound2-dev spirv-headers` (installed 2026-12-09). transcribe-cpp + Vulkan builds there in ~2 min.
- **Two lockfiles:** root `Cargo.lock` and `crates/sidenote-asr/Cargo.lock`. Only the orchestrator regenerates them.
- **CI follow-ups (orchestrator, own commit):** (1) Windows job: `cargo clippy/test -p sidenote-recorder` on windows-gnu (today Windows CI is `-p sidenote` only). (2) MSVC job for `sidenote-asr`: `windows-latest`, `dtolnay/rust-toolchain` with `x86_64-pc-windows-msvc`, Vulkan SDK (`humbletim/install-vulkan-sdk@30ba978f…` v1.2) + SPIRV-Headers, `cargo build --release --target x86_64-pc-windows-msvc` in `crates/sidenote-asr`, then fail if `dumpbin /imports` shows `vulkan-1.dll` as a static import or any `VCRUNTIME|MSVCP|vcomp`. Copy the steps from `hex-upstream/.github/workflows/build-desktop.yml` 173-252. (3) Release: bundle `sidenote-asr.exe` beside `sidenote.exe`.
- **Wave 2 (not this wave):** `src/session.rs` `NativeRecorder` (orchestrates W1-W7; reference Hex `src/meeting/capture.rs` 1-523 and `meeting.rs` 427-954), backend setting and the `src/ui/hex.rs` switch to `dyn RecorderBackend`, Settings "Recording & Audio". Then a Windows `.exe` build on `dev` for owner testing.
- **sidenote-213 deferred follow-ups** (from Forge comment on merge of #1144): `has_content` sole-source test; chevron overhang for a 30-37 px gutter; `notes_fact` pending-vs-Paused precedence; negative live Ended test with `terminal_reason: None`; no 760-wide render scene in `render.yml`. Ships in dev.5.
- **Track 2 backlog to file on Forge** (not in Wave 1): `sidenote-158` Phase 2 (A1 Home+Diary merge, B1 Notes inspector + `This week` chip, 640 px Ask chat sheet + Chats, dual-column Ctrl+K, People grouping + Companies, unified Recording & Audio settings), `sidenote-160` render helper, fast startup `#760` S2-S5. Spec: `E:/Personal-Projects/reviews/hex-meetings-2026-12-06/ui-product-overhaul-spec.md`.
