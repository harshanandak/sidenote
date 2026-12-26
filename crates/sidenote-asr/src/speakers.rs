//! The one-shot speaker mode: one request in, one `label_voices` pass, one answer out.
//!
//! It loads neither the speech engine, Vulkan nor the speech detector, and needs no
//! AVX2: `tract` and `rustfft` choose their code by what the processor has. Nothing
//! about a voice, a path or a turn is ever printed, so a panic says only that it
//! happened.

use sidenote_recorder::Source;
use sidenote_recorder::protocol::{SpeakersNotRun, serve_speaker_request};
use sidenote_speakers::{NotRun, SpeechSource, SpeechTurn, label_voices};
use std::io::{self, Write};

/// Serves the one request on standard input. A panic in the pass ends the process
/// with a failure code and no answer.
pub fn serve() -> io::Result<()> {
    std::panic::set_hook(Box::new(|_| {
        let _ = writeln!(io::stderr(), "sidenote-asr: the speaker pass panicked");
    }));
    let output = io::stdout().lock();
    serve_speaker_request(io::stdin(), output, |request, deadline, cancelled| {
        let turns: Vec<SpeechTurn> = request
            .turns
            .iter()
            .map(|turn| SpeechTurn {
                source: match turn.source {
                    Source::Microphone => SpeechSource::Microphone,
                    Source::System => SpeechSource::System,
                },
                start_ms: turn.start_ms,
                end_ms: turn.end_ms,
            })
            .collect();
        let (model, wav) = (&request.model_path, &request.system_wav);
        label_voices(model, wav, &turns, deadline, cancelled).map_err(|reason| match reason {
            NotRun::Model => SpeakersNotRun::Model,
            NotRun::Audio => SpeakersNotRun::Audio,
            NotRun::Deadline => SpeakersNotRun::Deadline,
            NotRun::Cancelled => SpeakersNotRun::Cancelled,
        })
    })
}
