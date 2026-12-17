//! The chunks waiting for the transcription worker, spooled to disk once they
//! pass a memory limit. Sidenote's own; Hex has no counterpart.

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::Source;

/// Chunk audio the transcription backlog keeps in memory before it spools to
/// disk (about four minutes of two-track audio).
pub(super) const BACKLOG_MEMORY_BYTES: usize = 32 * 1024 * 1024;

/// One chunk queued for the transcription worker.
pub(super) struct ChunkJob {
    pub(super) source: Source,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) samples: Vec<f32>,
}

/// A chunk waiting behind the in-memory backlog. Its audio is in the spool
/// file, or `audio` says why it could not be written.
pub(super) struct SpooledChunk {
    source: Source,
    start_ms: u64,
    end_ms: u64,
    audio: Result<SpoolSpan, String>,
}

/// Where one chunk's little-endian `f32` samples sit in the spool file.
pub(super) struct SpoolSpan {
    offset: u64,
    bytes: usize,
}

/// A chunk whose audio never reached the transcriber.
pub(super) struct LostChunk {
    pub(super) source: Source,
    pub(super) error: String,
}

/// The transcription FIFO. The oldest chunks stay in memory up to `limit`
/// bytes; everything newer waits in a spool file in the meeting folder, so a
/// transcriber slower than capture costs disk instead of memory.
pub(super) struct ChunkBacklog {
    pub(super) memory: VecDeque<ChunkJob>,
    pub(super) memory_bytes: usize,
    limit: usize,
    pub(super) spooled: VecDeque<SpooledChunk>,
    folder: PathBuf,
    pub(super) file: Option<File>,
    file_end: u64,
}

impl ChunkBacklog {
    pub(super) fn new(folder: &Path, limit: usize) -> Self {
        Self {
            memory: VecDeque::new(),
            memory_bytes: 0,
            limit,
            spooled: VecDeque::new(),
            folder: folder.to_path_buf(),
            file: None,
            file_end: 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.memory.len() + self.spooled.len()
    }

    /// The memory one chunk's audio holds, including unused capacity.
    pub(super) fn resident_bytes(job: &ChunkJob) -> usize {
        job.samples.capacity() * size_of::<f32>()
    }

    /// Queues `job` last. Once anything is spooled, later chunks follow it to
    /// disk so the order holds.
    pub(super) fn push_back(&mut self, job: ChunkJob) {
        let bytes = Self::resident_bytes(&job);
        if self.spooled.is_empty() && self.memory_bytes + bytes <= self.limit {
            self.memory_bytes += bytes;
            self.memory.push_back(job);
            return;
        }
        let audio = self
            .spool(&job.samples)
            .map_err(|error| format!("could not spool audio: {error}"));
        self.spooled.push_back(SpooledChunk {
            source: job.source,
            start_ms: job.start_ms,
            end_ms: job.end_ms,
            audio,
        });
    }

    pub(super) fn pop_front(&mut self) -> Option<Result<ChunkJob, LostChunk>> {
        if let Some(job) = self.memory.pop_front() {
            self.memory_bytes -= Self::resident_bytes(&job);
            return Some(Ok(job));
        }
        let chunk = self.spooled.pop_front()?;
        let samples = chunk.audio.and_then(|span| {
            self.unspool(&span)
                .map_err(|error| format!("could not read spooled audio: {error}"))
        });
        if self.spooled.is_empty() {
            self.file_end = 0;
            if let Some(file) = &self.file {
                let _ = file.set_len(0);
            }
        }
        Some(match samples {
            Ok(samples) => Ok(ChunkJob {
                source: chunk.source,
                start_ms: chunk.start_ms,
                end_ms: chunk.end_ms,
                samples,
            }),
            Err(error) => Err(LostChunk {
                source: chunk.source,
                error,
            }),
        })
    }

    /// Appends `samples`. `file_end` moves only after a full write, so the
    /// next chunk overwrites a torn one.
    fn spool(&mut self, samples: &[f32]) -> io::Result<SpoolSpan> {
        if self.file.is_none() {
            self.file = Some(open_spool(&self.folder)?);
        }
        let file = self.file.as_mut().expect("the spool was just opened");
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        file.seek(SeekFrom::Start(self.file_end))?;
        file.write_all(&data)?;
        let span = SpoolSpan {
            offset: self.file_end,
            bytes: data.len(),
        };
        self.file_end += data.len() as u64;
        Ok(span)
    }

    fn unspool(&mut self, span: &SpoolSpan) -> io::Result<Vec<f32>> {
        let file = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
        let mut data = vec![0_u8; span.bytes];
        file.seek(SeekFrom::Start(span.offset))?;
        file.read_exact(&mut data)?;
        Ok(data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect())
    }
}

/// Opens the spool so the system removes it when the handle closes, even if
/// the recorder crashes.
fn open_spool(folder: &Path) -> io::Result<File> {
    let path = folder.join("transcription-backlog.tmp");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(&path)?;
    if cfg!(not(windows)) {
        fs::remove_file(&path)?;
    }
    Ok(file)
}
