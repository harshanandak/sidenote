//! `sidenote-asr`: reads `sidenote_recorder::protocol` frames on stdin and answers on
//! stdout. One process serves one app; it exits at end of input or on `Shutdown`.
//!
//! Wave 1 slice W6 replaces the placeholder handling below with transcribe.cpp
//! (`engine.rs`) and Silero VAD (`vad.rs`); see ADR 0011.

use sidenote_recorder::protocol::{
    ErrorKind, PROTOCOL_VERSION, Request, Response, read_header, read_samples, write_frame,
};
use std::io::{self, BufReader, BufWriter};

fn main() -> io::Result<()> {
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    while let Some(request) = read_header::<Request>(&mut input)? {
        let _audio = read_samples(&mut input, request.payload_samples())?;
        let response = match request {
            Request::Hello { version } if version == PROTOCOL_VERSION => Response::Ready {
                version: PROTOCOL_VERSION,
                backends: vec!["cpu".into()],
            },
            Request::Hello { version } => Response::Error {
                id: None,
                kind: ErrorKind::Version,
                message: format!("worker speaks {PROTOCOL_VERSION}, app sent {version}"),
            },
            Request::Shutdown => break,
            Request::Load { .. } => Response::Error {
                id: None,
                kind: ErrorKind::Model,
                message: "model loading is not implemented yet".into(),
            },
            Request::Transcribe { id, .. } | Request::Detect { id, .. } => Response::Error {
                id: Some(id),
                kind: ErrorKind::NotLoaded,
                message: "no model loaded".into(),
            },
        };
        write_frame(&mut output, &response, &[])?;
    }
    Ok(())
}
