//! Reads a finished meeting's saved tracks through the recorder's own
//! transcription pass once more, in a language the caller picks. Nothing in
//! the meeting folder is written: the caller gets the lines and decides.
//!
//! Adapted from Hex `src/meeting/retranscribe.rs` (MIT, #3734). Sidenote runs
//! it over the live pass, so cutting, quiet-microphone gain, echo and
//! announcement handling match what a recording gets.

use std::{collections::VecDeque, fs::File, io, path::Path};

use super::*;

/// Unread chunks the transcriber may fall behind before reading the tracks
/// waits for it. The pass takes every chunk it is offered, so without this its
/// backlog would copy the whole meeting to disk.
const MAX_WAITING_CHUNKS: usize = 16;
const TRACKS: [(Source, &str); 2] = [
    (Source::System, "system.wav"),
    (Source::Microphone, "microphone.wav"),
];

/// The lines a run produced, ready to replace `transcript.ndjson`.
#[derive(Clone, Debug, PartialEq)]
pub struct Retranscribed {
    pub entries: Vec<TranscriptEntry>,
    /// Stretches that were skipped or may be incomplete.
    pub warnings: Vec<String>,
    pub echo_suppressed_utterances: u64,
}

/// Why a run produced no lines.
#[derive(Debug, thiserror::Error)]
pub enum RetranscribeError {
    #[error("transcription was cancelled")]
    Cancelled,
    #[error("the meeting has no saved audio")]
    NoAudio,
    #[error("could not read the saved audio: {0}")]
    Audio(String),
    #[error("{0}")]
    Engine(String),
}

/// Stops the pass at its next chunk once cancelled; a dead worker is the one
/// failure after which the pass asks for nothing more.
struct Cancelable {
    inner: Box<dyn Transcriber>,
    cancel: Arc<AtomicBool>,
}

impl Transcriber for Cancelable {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn supports(&self, language: &str) -> bool {
        self.inner.supports(language)
    }

    fn transcribe(
        &mut self,
        chunk: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<crate::Transcript, TranscribeError> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(TranscribeError::WorkerExited);
        }
        self.inner.transcribe(chunk, hint)
    }
}

/// One saved track, read a second at a time.
struct SavedTrack {
    pipeline: Pipeline,
    reader: hound::WavReader<io::BufReader<File>>,
    resampler: Resampler,
    block: usize,
    total_ms: u64,
    done: bool,
}

impl SavedTrack {
    /// Opens `folder/name`; a missing or empty track is no track.
    fn open(
        folder: &Path,
        (source, name): (Source, &'static str),
        stop: &Arc<AtomicBool>,
    ) -> Result<Option<Self>, RetranscribeError> {
        let path = folder.join(name);
        let failed = |error: String| RetranscribeError::Audio(format!("{name}: {error}"));
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed(error.to_string())),
        };
        if file.metadata().is_ok_and(|meta| meta.len() < 44) {
            return Ok(None);
        }
        let reader = hound::WavReader::new(io::BufReader::new(file))
            .map_err(|error| failed(error.to_string()))?;
        let spec = reader.spec();
        if spec.channels != 1
            || spec.bits_per_sample != 16
            || spec.sample_format != hound::SampleFormat::Int
            || spec.sample_rate == 0
        {
            return Err(failed("unsupported audio format".to_owned()));
        }
        let samples = u64::from(reader.duration());
        if samples == 0 {
            return Ok(None);
        }
        Ok(Some(Self {
            pipeline: Pipeline::new(source, None, path, name, Arc::clone(stop)),
            resampler: Resampler::new(spec.sample_rate)
                .map_err(|error| failed(error.to_string()))?,
            block: spec.sample_rate as usize,
            total_ms: samples * 1_000 / u64::from(spec.sample_rate),
            reader,
            done: false,
        }))
    }

    /// Feeds the next second, or the last chunk once the track is read.
    fn advance(
        &mut self,
        jobs: &SyncSender<ChunkJob>,
        envelope: &mut EchoEnvelope,
    ) -> Result<(), RetranscribeError> {
        let block = self
            .reader
            .samples::<i16>()
            .take(self.block)
            .map(|sample| sample.map(|sample| f32::from(sample) / 32_768.0))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                RetranscribeError::Audio(format!("{}: {error}", self.pipeline.file))
            })?;
        let ended = block.len() < self.block;
        let mut samples = self.resampler.push(&block);
        if ended {
            samples.extend(self.resampler.flush());
        }
        let mut open = true;
        envelope.push(
            self.pipeline.source,
            ms_of(self.pipeline.fed),
            &samples,
            ASR_SAMPLE_RATE,
        );
        self.pipeline.feed_asr(&samples, jobs, &mut open);
        if ended {
            self.done = true;
            self.pipeline
                .finish_audio(jobs, &mut open, envelope, &mut None);
        }
        Ok(())
    }
}

/// Transcribes the tracks saved in `folder` again. `scratch` is an existing
/// empty directory the pass may write to and the caller removes. `progress`
/// gets the milliseconds of audio taken up so far and in all. Blocks until
/// the pass ends; setting `cancel` ends it after the chunk being read, or at once when
/// the transcriber watches the same flag. Tracks that recovery found damaged
/// are skipped with a warning.
pub fn retranscribe(
    folder: &Path,
    scratch: &Path,
    hint: LanguageHint,
    make_transcriber: TranscriberFactory,
    cancel: &Arc<AtomicBool>,
    progress: impl FnMut(u64, u64),
) -> Result<Retranscribed, RetranscribeError> {
    selected(
        folder,
        scratch,
        hint,
        make_transcriber,
        cancel,
        progress,
        &recovery::damaged_tracks(folder),
    )
}

pub(super) fn selected(
    folder: &Path,
    scratch: &Path,
    hint: LanguageHint,
    mut make_transcriber: TranscriberFactory,
    cancel: &Arc<AtomicBool>,
    mut progress: impl FnMut(u64, u64),
    damaged: &[String],
) -> Result<Retranscribed, RetranscribeError> {
    let mut tracks = Vec::new();
    let usable = |name: &str| !damaged.iter().any(|bad| bad == name);
    for track in TRACKS.into_iter().filter(|(_, name)| usable(name)) {
        tracks.extend(SavedTrack::open(folder, track, cancel)?);
    }
    let total_ms: u64 = tracks.iter().map(|track| track.total_ms).sum();
    if total_ms == 0 {
        return Err(RetranscribeError::NoAudio);
    }
    progress(0, total_ms);

    let engine = |error: String| RetranscribeError::Engine(error);
    let live = Arc::new(
        MeetingFolder::create(scratch, &scratch_manifest())
            .map_err(|error| engine(error.to_string()))?,
    );
    let stop = Arc::clone(cancel);
    let factory: TranscriberFactory = Box::new(move || {
        if stop.load(Ordering::Acquire) {
            return Err(RecorderError::Other("cancelled".to_owned()));
        }
        let inner = make_transcriber()?;
        Ok(Box::new(Cancelable {
            inner,
            cancel: Arc::clone(&stop),
        }))
    });
    let (sender, receiver) = mpsc::sync_channel(MAX_WAITING_CHUNKS);
    let pass = Arc::new(TranscriptionProgress::new());
    let worker = {
        let (pass, live) = (Arc::clone(&pass), Arc::clone(&live));
        thread::Builder::new()
            .name("sidenote-retranscribe".to_owned())
            .spawn(move || {
                run_transcription(
                    Arc::new(Mutex::new(factory)),
                    receiver,
                    live,
                    hint,
                    Arc::default(),
                    pass,
                )
            })
            .map_err(|error| engine(error.to_string()))?
    };

    let (cut, chunks) = mpsc::sync_channel(CHUNKS_PER_SECOND);
    let mut envelope = EchoEnvelope::default();
    let mut waiting = Waiting::default();
    let mut read = Ok(());
    'tracks: while tracks.iter().any(|track| !track.done) {
        for track in tracks.iter_mut().filter(|track| !track.done) {
            read = track.advance(&cut, &mut envelope);
            if read.is_err() {
                break 'tracks;
            }
            for job in chunks.try_iter().flat_map(fitting) {
                waiting
                    .chunks_ms
                    .push_back(job.end_ms.saturating_sub(job.start_ms));
                if sender.send(job).is_err() {
                    break 'tracks;
                }
            }
            loop {
                progress(waiting.settle(&pass).min(total_ms), total_ms);
                if cancel.load(Ordering::Acquire) || worker.is_finished() {
                    break 'tracks;
                }
                if waiting.chunks_ms.len() < MAX_WAITING_CHUNKS {
                    break;
                }
                thread::sleep(SEND_POLL_INTERVAL);
            }
        }
    }
    drop(sender);
    while !worker.is_finished() {
        progress(waiting.settle(&pass).min(total_ms), total_ms);
        thread::sleep(SEND_POLL_INTERVAL);
    }
    let outcome = worker
        .join()
        .map_err(|payload| engine(panic_message(payload.as_ref())))?;
    if cancel.load(Ordering::Acquire) {
        return Err(RetranscribeError::Cancelled);
    }
    read?;
    if let Some(error) = outcome.dropped_error {
        return Err(engine(error));
    }
    progress(total_ms, total_ms);
    let (entries, echo_suppressed_utterances) = final_entries(outcome.entries, &envelope);
    let mut warnings = outcome.warnings;
    warnings.extend(
        damaged
            .iter()
            .map(|file| format!("Skipped damaged track {file}.")),
    );
    Ok(Retranscribed {
        entries,
        warnings,
        echo_suppressed_utterances,
    })
}

/// Splits a chunk the worker would refuse, such as a long silence before someone speaks. The
/// pieces are half its limit, so two joined at a pause still fit.
fn fitting(job: ChunkJob) -> Vec<ChunkJob> {
    const LIMIT: usize = crate::protocol::MAX_SAMPLES as usize;
    if job.samples.len() <= LIMIT {
        return vec![job];
    }
    let mut start = 0;
    job.samples
        .chunks(LIMIT / 2)
        .map(|piece| {
            let start_ms = job.start_ms + ms_of(start);
            start += piece.len();
            ChunkJob {
                source: job.source,
                start_ms,
                end_ms: job.start_ms + ms_of(start),
                samples: piece.to_vec(),
            }
        })
        .collect()
}

/// Chunks handed to the pass that it has not taken up yet.
#[derive(Default)]
struct Waiting {
    chunks_ms: VecDeque<u64>,
    taken: usize,
    taken_ms: u64,
}

impl Waiting {
    /// Forgets what the pass took since the last call; returns all it took.
    fn settle(&mut self, pass: &TranscriptionProgress) -> u64 {
        let taken = pass.chunks_taken.load(Ordering::Acquire);
        for length in self.chunks_ms.drain(..taken - self.taken) {
            self.taken_ms += length;
        }
        self.taken = taken;
        self.taken_ms
    }
}

/// More chunks than one second of both tracks can be cut into.
const CHUNKS_PER_SECOND: usize = 64;

/// The pass appends its live lines beside a manifest, so the scratch folder
/// has one that names no meeting.
fn scratch_manifest() -> MeetingManifest {
    MeetingManifest {
        schema_version: crate::folder::SCHEMA_VERSION,
        id: "retranscribe".to_owned(),
        title: String::new(),
        status: MeetingStatus::Transcribing,
        created_at_ms: 0,
        ended_at_ms: None,
        duration_ms: None,
        system: TrackManifest::default(),
        microphone: TrackManifest::default(),
        error: None,
        app: None,
        tags: Vec::new(),
        extra: serde_json::Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transcript;

    /// Answers every loud chunk with the language it was asked for.
    struct Echoing {
        heard: Arc<Mutex<Vec<(Source, LanguageHint)>>>,
        fail: bool,
    }

    impl Transcriber for Echoing {
        fn id(&self) -> &str {
            "echoing"
        }

        fn supports(&self, _: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            lock(&self.heard).push((chunk.source, hint.clone()));
            if self.fail {
                return Err(TranscribeError::WorkerExited);
            }
            Ok(Transcript {
                text: format!(
                    "{} {} words",
                    hint.forced.as_deref().unwrap_or("auto"),
                    chunk.source.label()
                ),
                ..Transcript::default()
            })
        }
    }

    /// A tone in the seconds `speaks` picks, with silence between them. Tracks that sound
    /// at the same time count as echo, so tests of both take turns.
    fn track(path: &Path, seconds: usize, rate: u32, speaks: fn(usize) -> bool) {
        let mut writer = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for index in 0..seconds * rate as usize {
            let phase = index as f32 * 440.0 * std::f32::consts::TAU / rate as f32;
            let level = f32::from(u8::from(speaks(index / rate as usize))) * 15_000.0;
            writer.write_sample((phase.sin() * level) as i16).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn run(
        folder: &Path,
        cancel: &Arc<AtomicBool>,
        fail: bool,
        progress: impl FnMut(u64, u64),
    ) -> (
        Result<Retranscribed, RetranscribeError>,
        Vec<(Source, LanguageHint)>,
    ) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&heard);
        let scratch = tempfile::tempdir().unwrap();
        let result = retranscribe(
            folder,
            scratch.path(),
            LanguageHint {
                declared: vec!["hi".into()],
                forced: Some("hi".into()),
            },
            Box::new(move || {
                Ok(Box::new(Echoing {
                    heard: Arc::clone(&shared),
                    fail,
                }))
            }),
            cancel,
            progress,
        );
        let heard = lock(&heard).clone();
        (result, heard)
    }

    #[test]
    fn both_tracks_are_read_in_the_language_and_the_folder_is_untouched() {
        let root = tempfile::tempdir().unwrap();
        track(&root.path().join("system.wav"), 40, 16_000, |at| at < 15);
        track(&root.path().join("microphone.wav"), 40, 48_000, |at| {
            at > 24
        });
        let before: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let mut seen = Vec::new();
        let (result, heard) = run(root.path(), &Arc::default(), false, |done, total| {
            seen.push((done, total));
        });
        let result = result.unwrap();
        assert!(
            heard
                .iter()
                .all(|(_, hint)| hint.forced.as_deref() == Some("hi"))
        );
        for source in [Source::System, Source::Microphone] {
            assert!(heard.iter().any(|(heard, _)| *heard == source));
            assert!(result.entries.iter().any(|entry| entry.source == source));
        }
        assert!(result.entries.iter().all(|e| e.text.starts_with("hi ")));
        assert_eq!(seen.first(), Some(&(0, 80_000)));
        assert_eq!(seen.last(), Some(&(80_000, 80_000)));
        assert!(seen.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        let after: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn a_chunk_over_the_workers_limit_is_split_without_losing_audio() {
        let limit = crate::protocol::MAX_SAMPLES as usize;
        let job = |samples: usize| ChunkJob {
            source: Source::Microphone,
            start_ms: 5_000,
            end_ms: 5_000 + ms_of(samples),
            samples: vec![0.0; samples],
        };
        assert_eq!(fitting(job(limit)).len(), 1);
        let pieces = fitting(job(limit + 16_000));
        assert!(pieces.iter().all(|piece| piece.samples.len() <= limit / 2));
        let total: usize = pieces.iter().map(|piece| piece.samples.len()).sum();
        assert_eq!(total, limit + 16_000);
        assert_eq!(pieces[0].start_ms, 5_000);
        assert!(
            pieces
                .windows(2)
                .all(|pair| pair[0].end_ms == pair[1].start_ms)
        );
        assert_eq!(pieces.last().unwrap().end_ms, 5_000 + ms_of(limit + 16_000));
    }

    #[test]
    fn a_long_track_waits_for_the_transcriber_instead_of_filling_the_disk() {
        let root = tempfile::tempdir().unwrap();
        track(&root.path().join("system.wav"), 900, 16_000, |at| {
            at % 15 < 12
        });
        let (result, heard) = run(root.path(), &Arc::default(), false, |_, _| {});
        assert!(result.is_ok());
        assert!(heard.len() > MAX_WAITING_CHUNKS);
    }

    #[test]
    fn cancelling_a_failure_and_missing_audio_give_no_lines() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            run(root.path(), &Arc::default(), false, |_, _| {}).0,
            Err(RetranscribeError::NoAudio)
        ));
        track(&root.path().join("system.wav"), 40, 16_000, |_| true);
        assert!(matches!(
            run(root.path(), &Arc::default(), true, |_, _| {}).0,
            Err(RetranscribeError::Engine(_))
        ));
        let cancel = Arc::new(AtomicBool::new(true));
        let (result, heard) = run(root.path(), &cancel, false, |_, _| {});
        assert!(matches!(result, Err(RetranscribeError::Cancelled)));
        assert!(heard.is_empty());
    }
}
