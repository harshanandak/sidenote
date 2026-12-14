//! Property: reading the header of a small file is quick, whatever the file
//! holds. `found_models::scan` and `hex_models::validate_hex_gguf` call
//! `gguf_header::read` on GGUF files they did not write (the Hugging Face
//! cache, Hex's models folder).

use std::time::{Duration, Instant};
use tear_pbt::prelude::*;

/// A GGUF v3 header with no tensors and one array key of `count` items of
/// fixed-width type `item`, followed by `tail` zero bytes.
fn header_with_array(item: u32, count: u64, tail: usize) -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3_u32.to_le_bytes());
    bytes.extend(0_u64.to_le_bytes());
    bytes.extend(1_u64.to_le_bytes());
    let key = b"tokenizer.ggml.token_type";
    bytes.extend((key.len() as u64).to_le_bytes());
    bytes.extend(key);
    bytes.extend(9_u32.to_le_bytes());
    bytes.extend(item.to_le_bytes());
    bytes.extend(count.to_le_bytes());
    bytes.extend(vec![0_u8; tail]);
    bytes
}

/// Found bug G1 (sidenote-219): a 73-byte file declaring a 2^26-item array
/// took ~55 s to reject. Release builds keep each case cheap:
/// `cargo test --release`.
#[tear_pbt::test]
fn header_read_of_a_small_file_is_quick() {
    let count = r#gen::constant_from([0_u64, 1_000, 1 << 26]);
    let input = (
        r#gen::constant_from([0_u32, 4, 10]),
        count,
        r#gen::usize_range(0..=64),
    );
    property(input, |cx, (item, count, tail)| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        let bytes = header_with_array(item, count, tail);
        std::fs::write(&path, &bytes).unwrap();
        let started = Instant::now();
        let result = sidenote_recorder::gguf_header::read(&path);
        let took = started.elapsed();
        cx.collect(if result.is_ok() { "ok" } else { "err" });
        let width = match item {
            0 => 1,
            4 => 4,
            _ => 8,
        };
        let header_end = (bytes.len() - tail) as u64 + count * width;
        let fits = header_end.div_ceil(32) * 32 <= bytes.len() as u64;
        prop_assert!(
            result.is_ok() == fits,
            "header-read-refuses-short-array: item type {item}, count {count}, tail {tail}, ok={}",
            result.is_ok()
        );
        prop_assert!(
            took < Duration::from_secs(1),
            "header-read-quick: reading a {}-byte file took {took:?} (item type {item}, count {count}, ok={})",
            bytes.len(),
            result.is_ok()
        );
    })
    .runs(20)
    .max_shrink_trials(10)
    .failure_dir("none")
    .check();
}
