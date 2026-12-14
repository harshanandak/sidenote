//! `Silero::load` and `Silero::push` on Linux over the public 60 s `test_silero_vad.wav`,
//! through the GGUF detector in the `sidenote-asr` worker. Fetched files are hash
//! checked; a mismatch fails. The parity test compares the GGUF spans against the
//! spans recorded from the former ONNX detector on the same clip, within a
//! tolerance, and needs a built worker (`SIDENOTE_ASR_EXE`).
use super::*;
use crate::core::asr::fixtures::{silero_store, test_wav};
use std::fs;

/// Spans (sample offsets) from the pinned ONNX Silero pack on this clip.
const EXPECTED: &[Span] = &[
    (512, 32256),
    (43008, 74752),
    (79872, 109568),
    (149504, 212992),
    (217088, 241152),
    (245760, 253440),
    (261120, 286208),
    (294400, 313344),
    (325632, 521216),
    (523776, 569344),
    (572416, 601600),
    (607744, 622592),
    (638464, 692224),
    (698368, 713728),
    (720896, 748544),
    (781824, 799232),
    (817664, 867328),
    (871936, 918016),
    (920576, 952832),
];

fn worker_exe() -> PathBuf {
    PathBuf::from(
        std::env::var("SIDENOTE_ASR_EXE").expect("SIDENOTE_ASR_EXE names the built worker"),
    )
}

/// Coverage parity within `tolerance` samples: the GGUF detector may merge
/// spans the ONNX boundary rule split at a brief dip (and window seams may
/// split one span in two), so compare covered speech rather than identity.
fn assert_parity(actual: &[Span], expected: &[Span], tolerance: u64) {
    fn covered(span: Span, others: &[Span]) -> u64 {
        let mut total = 0;
        let mut cursor = span.0;
        for &(start, end) in others {
            let start = start.max(span.0);
            let end = end.min(span.1);
            if end > start.max(cursor) {
                total += end - start.max(cursor);
                cursor = end;
            }
        }
        total
    }
    for want in expected {
        let allowance = ((want.1 - want.0) / 4).min(tolerance);
        let got = covered(*want, actual);
        assert!(
            want.1 - want.0 - got <= allowance,
            "ONNX span {want:?} only {got} samples covered (allowance {allowance})\nactual: {actual:?}"
        );
    }
    for got_span in actual {
        let allowance = ((got_span.1 - got_span.0) / 4).min(tolerance);
        let got = covered(*got_span, expected);
        assert!(
            got_span.1 - got_span.0 - got <= allowance,
            "GGUF span {got_span:?} only {got} samples covered (allowance {allowance})\nexpected: {expected:?}"
        );
    }
}

#[test]
#[ignore = "requires SIDENOTE_ASR_EXE (built sidenote-asr worker); runs GGUF VAD vs stored ONNX spans"]
fn gguf_push_over_public_wav_matches_onnx_spans_and_resumes_across_a_cold_session() {
    let (_temp, store) = silero_store();
    let audio = test_wav();
    assert_eq!(audio.len(), 960_000);
    let exe = worker_exe();
    let mut vad = Silero::load_with(&store, Some(exe.clone()), &[]).expect("Silero::load on Linux");
    let id = ("job", "wav");
    let whole = vad
        .push(&mut Checkpoint::default(), id, 0, 16000, &audio, true)
        .unwrap();
    eprintln!("spans {whole:?}");
    assert!(whole.windows(2).all(|w| w[0].1 <= w[1].0));
    assert!(whole.iter().all(|s| s.1 - s.0 > 4000 && s.1 <= 960_000));
    assert_parity(&whole, EXPECTED, 16_000);

    let seam = 480_123;
    let mut state = Checkpoint::default();
    let mut resumed = vad
        .push(&mut state, id, 0, 16000, &audio[..seam], false)
        .unwrap();
    let mut restored = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    let mut cold = Silero::load_with(&store, Some(exe.clone()), &[]).unwrap();
    let tail = cold.push(&mut restored, id, seam as u64, 16000, &audio[seam..], true);
    resumed.extend(tail.unwrap());
    assert_eq!(resumed, whole, "cold seam");
    for key in [("new-job", "wav"), ("new-job", "other-track")] {
        let reset = cold
            .push(&mut restored, key, 0, 16000, &audio, true)
            .unwrap();
        assert_eq!(reset, whole);
    }
}

#[test]
fn a_changed_pack_is_refused() {
    let (temp, store) = silero_store();
    assert!(
        Silero::load_with(&store, None, &[]).is_ok(),
        "the intact pack loads (worker spawns lazily)"
    );
    let dir = temp.path().join("models/silero-vad");
    let model = dir.join(model_catalog::model(MODEL_ID).unwrap().files[0].name);
    let size = fs::metadata(&model).unwrap().len();
    fs::write(&model, vec![0; size as usize]).unwrap();
    assert!(matches!(
        Silero::load_with(&store, None, &[]),
        Err(Unavailable)
    ));
}
