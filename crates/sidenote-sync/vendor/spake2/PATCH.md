Vendored RustCrypto spake2 0.4.0 from the crates.io archive. The protocol and group calculations are unchanged. Local changes: zeroize Password buffers on drop, and store password_vec in Zeroizing<Vec<u8>>. This addresses owned password copies without changing cryptography. Keep the non-RFC/timing caveats documented; a separate RFC 9382 evaluation remains follow-up work.

The local manifest requires curve25519-dalek 5.1 for RUSTSEC-2026-0620. Scalar generation still fills 64 random bytes and reduces them modulo the group order. The temporary bytes are zeroized on drop.
