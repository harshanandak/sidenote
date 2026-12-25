# Third-party notices

Sidenote is AGPL-3.0-or-later. Dependencies retain their own licences.

- [Hex](https://github.com/anomalyco/hex) is the recording and dictation application Sidenote accompanies. Copyright (c) 2026 Christopher Langton, MIT License. Recording capsule source ref: 7ed860ff.
  Sidenote's recording pill adapts Hex's meeting capsule layout and motion.
- [Rune](https://github.com/anomalyco/rune) supplies the UI crates, MIT, pinned to
  979e013df78e6d735e93a76376e48c7a0855da20 in Cargo.lock.
- Bundled Inter fonts use the SIL Open Font License 1.1. The original notice is
  in [assets/fonts/Inter-LICENSE.txt](assets/fonts/Inter-LICENSE.txt).
- Bundled Fraunces (titles), Figtree (text) and, on Linux, Noto Sans Devanagari and
  Noto Sans Telugu (fallback for Hindi and Telugu) use the same licence. Their notices are
  [Fraunces](assets/fonts/Fraunces-LICENSE.txt), [Figtree](assets/fonts/Figtree-LICENSE.txt),
  [Noto Sans Devanagari](assets/fonts/NotoSansDevanagari-LICENSE.txt) and
  [Noto Sans Telugu](assets/fonts/NotoSansTelugu-LICENSE.txt). The files come from the
  google/fonts repository's `ofl` folder.

The following MIT notice applies to Hex and Rune (upstream notice retained):

```text
MIT License

Copyright (c) 2026 Christopher Langton

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Locked Cargo inventory

Checked against `Cargo.lock` and the cached package manifests, including optional,
build, development and other-platform packages. This lists all 565 dependency
package versions, excluding workspace packages, not just the Windows runtime subset. No incompatible licence
was identified in their declared expressions. For OR expressions, use MIT,
Apache-2.0 or another compatible permissive option; in particular r-efi does not
require its LGPL alternative. Legacy slash expressions denote alternative licences.
Combined AND expressions retain both notices. Unicode-3.0 notices must be retained.

This is a metadata licence screen, not an audit of every dependency's source,
bundled assets, binary redistribution notices or future releases. Preserve upstream
licence and copyright notices when distributing builds. Licence texts can be found
in each downloaded Cargo source package. AGPL requirements apply to this project.
SIL OFL applies separately to the bundled fonts, which are not relicensed as AGPL.

The compatibility screen uses the [GNU licence list](https://www.gnu.org/licenses/license-list.html),
[Apache licensing FAQ](https://www.apache.org/foundation/license-faq.html), and
[Unicode licence terms](https://www.unicode.org/license.txt). The classifications
below are an inference from those terms and the package declarations.

| Package | Version | Declared licence | Screen |
| --- | --- | --- | --- |
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | Compatible permissive option |
| aead | 0.5.2 | MIT OR Apache-2.0 | Compatible permissive option |
| aead | 0.6.1 | MIT OR Apache-2.0 | Compatible permissive option |
| ahash | 0.8.12 | MIT OR Apache-2.0 | Compatible permissive option |
| aho-corasick | 1.1.5 | Unlicense OR MIT | Compatible permissive option |
| alloc-no-stdlib | 2.0.4 | BSD-3-Clause | Compatible permissive option |
| alloc-stdlib | 0.2.4 | BSD-3-Clause | Compatible permissive option |
| allocator-api2 | 0.2.21 | MIT OR Apache-2.0 | Compatible permissive option |
| alsa | 0.11.0 | Apache-2.0/MIT | Compatible permissive option |
| alsa-sys | 0.4.0 | MIT | Compatible permissive option |
| android_system_properties | 0.1.6 | MIT OR Apache-2.0 | Compatible permissive option |
| anstyle | 1.0.15 | MIT OR Apache-2.0 | Compatible permissive option |
| anyhow | 1.0.104 | MIT OR Apache-2.0 | Compatible permissive option |
| anymap3 | 1.1.0 | BlueOak-1.0.0 OR MIT OR Apache-2.0 | Compatible permissive option |
| arbitrary | 1.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| arrayvec | 0.7.8 | MIT OR Apache-2.0 | Compatible permissive option |
| as-raw-xcb-connection | 1.0.1 | MIT OR Apache-2.0 | Compatible permissive option |
| ash | 0.38.0+1.3.281 | MIT OR Apache-2.0 | Compatible permissive option |
| async-trait | 0.1.92 | MIT OR Apache-2.0 | Compatible permissive option |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT | Compatible permissive option |
| audio-codec-algorithms | 0.8.1 | 0BSD OR Apache-2.0 | Compatible permissive option |
| audioadapter | 5.0.0 | MIT OR Apache-2.0 | Compatible permissive option |
| audioadapter-buffers | 5.2.0 | MIT OR Apache-2.0 | Compatible permissive option |
| audioadapter-sample | 5.2.0 | MIT OR Apache-2.0 | Compatible permissive option |
| autocfg | 1.5.1 | Apache-2.0 OR MIT | Compatible permissive option |
| automerge | 0.12.0 | MIT | Compatible permissive option |
| axum | 0.8.9 | MIT | Compatible permissive option |
| axum-core | 0.5.6 | MIT | Compatible permissive option |
| base16ct | 1.0.0 | Apache-2.0 OR MIT | Compatible permissive option |
| base64 | 0.22.1 | MIT OR Apache-2.0 | Compatible permissive option |
| base64 | 0.23.1 | MIT OR Apache-2.0 | Compatible permissive option |
| base64ct | 1.8.3 | Apache-2.0 OR MIT | Compatible permissive option |
| bit-set | 0.11.1 | Apache-2.0 OR MIT | Compatible permissive option |
| bit-set | 0.8.0 | Apache-2.0 OR MIT | Compatible permissive option |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT | Compatible permissive option |
| bit-vec | 0.8.0 | Apache-2.0 OR MIT | Compatible permissive option |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | Compatible permissive option |
| blake2 | 0.11.0 | MIT OR Apache-2.0 | Compatible permissive option |
| blake3 | 1.8.7 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | Compatible permissive option |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | Compatible permissive option |
| block-buffer | 0.12.1 | MIT OR Apache-2.0 | Compatible permissive option |
| block2 | 0.6.2 | MIT | Compatible permissive option |
| borrow-or-share | 0.2.4 | MIT-0 | Compatible permissive option |
| borsh | 1.8.1 | MIT OR Apache-2.0 | Compatible permissive option |
| borsh-derive | 1.8.1 | Apache-2.0 | Compatible permissive option |
| brotli-decompressor | 5.0.3 | BSD-3-Clause/MIT | Compatible permissive option |
| bumpalo | 3.20.3 | MIT OR Apache-2.0 | Compatible permissive option |
| bytecount | 0.6.9 | Apache-2.0/MIT | Compatible permissive option |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| bytemuck_derive | 1.12.1 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| byteorder | 1.5.1 | Unlicense OR MIT | Compatible permissive option |
| byteorder-lite | 0.1.0 | Unlicense OR MIT | Compatible permissive option |
| bytes | 1.12.1 | MIT | Compatible permissive option |
| cc | 1.11.0 | MIT OR Apache-2.0 | Compatible permissive option |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | Compatible permissive option |
| cfg_aliases | 0.2.2 | MIT | Compatible permissive option |
| chacha20 | 0.9.1 | Apache-2.0 OR MIT | Compatible permissive option |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | Compatible permissive option |
| chacha20poly1305 | 0.10.1 | Apache-2.0 OR MIT | Compatible permissive option |
| chacha20poly1305 | 0.11.0 | Apache-2.0 OR MIT | Compatible permissive option |
| chrono | 0.4.45 | MIT OR Apache-2.0 | Compatible permissive option |
| cipher | 0.4.4 | MIT OR Apache-2.0 | Compatible permissive option |
| cipher | 0.5.2 | MIT OR Apache-2.0 | Compatible permissive option |
| clap | 4.6.10 | MIT OR Apache-2.0 | Compatible permissive option |
| clap_builder | 4.6.10 | MIT OR Apache-2.0 | Compatible permissive option |
| clap_derive | 4.6.9 | MIT OR Apache-2.0 | Compatible permissive option |
| clap_lex | 1.1.2 | MIT OR Apache-2.0 | Compatible permissive option |
| cmov | 0.5.4 | Apache-2.0 OR MIT | Compatible permissive option |
| cobs | 0.3.0 | MIT OR Apache-2.0 | Compatible permissive option |
| combine | 4.6.9 | MIT | Compatible permissive option |
| console_error_panic_hook | 0.1.7 | Apache-2.0/MIT | Compatible permissive option |
| const-oid | 0.10.2 | Apache-2.0 OR MIT | Compatible permissive option |
| constant_time_eq | 0.4.2 | CC0-1.0 OR MIT-0 OR Apache-2.0 | Compatible permissive option |
| core-foundation | 0.10.1 | MIT OR Apache-2.0 | Compatible permissive option |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | Compatible permissive option |
| core_detect | 1.0.0 | MIT/Apache-2.0 | Compatible permissive option |
| coreaudio-rs | 0.14.2 | MIT/Apache-2.0 | Compatible permissive option |
| cpal | 0.18.2 | Apache-2.0 | Compatible permissive option |
| cpubits | 0.1.1 | MIT OR Apache-2.0 | Compatible permissive option |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | Compatible permissive option |
| cpufeatures | 0.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| crc32fast | 1.5.4 | MIT OR Apache-2.0 | Compatible permissive option |
| crunchy | 0.2.4 | MIT | Compatible permissive option |
| crypto-bigint | 0.7.11 | Apache-2.0 OR MIT | Compatible permissive option |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | Compatible permissive option |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 | Compatible permissive option |
| ctutils | 0.4.8 | Apache-2.0 OR MIT | Compatible permissive option |
| curve25519-dalek | 5.1.0 | BSD-3-Clause | Compatible permissive option |
| curve25519-dalek-derive | 0.1.1 | MIT/Apache-2.0 | Compatible permissive option |
| dasp_sample | 0.11.0 | MIT OR Apache-2.0 | Compatible permissive option |
| data-encoding | 2.11.1 | MIT | Compatible permissive option |
| der | 0.8.3 | Apache-2.0 OR MIT | Compatible permissive option |
| derivative | 2.2.0 | MIT/Apache-2.0 | Compatible permissive option |
| derive-new | 0.7.0 | MIT | Compatible permissive option |
| derive_arbitrary | 1.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| digest | 0.10.7 | MIT OR Apache-2.0 | Compatible permissive option |
| digest | 0.11.3 | MIT OR Apache-2.0 | Compatible permissive option |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | Compatible permissive option |
| dlib | 0.5.3 | MIT | Compatible permissive option |
| downcast-rs | 1.2.1 | MIT/Apache-2.0 | Compatible permissive option |
| downcast-rs | 2.0.2 | MIT OR Apache-2.0 | Compatible permissive option |
| dyn-clone | 1.0.20 | MIT OR Apache-2.0 | Compatible permissive option |
| dyn-hash | 1.0.0 | MIT OR Apache-2.0 | Compatible permissive option |
| ecdsa | 0.17.0 | Apache-2.0 OR MIT | Compatible permissive option |
| ed25519 | 3.0.0 | Apache-2.0 OR MIT | Compatible permissive option |
| ed25519-dalek | 3.0.0 | BSD-3-Clause | Compatible permissive option |
| either | 1.19.0 | MIT OR Apache-2.0 | Compatible permissive option |
| elliptic-curve | 0.14.3 | Apache-2.0 OR MIT | Compatible permissive option |
| email_address | 0.2.9 | MIT | Compatible permissive option |
| embedded-io | 0.4.0 | MIT OR Apache-2.0 | Compatible permissive option |
| embedded-io | 0.6.1 | MIT OR Apache-2.0 | Compatible permissive option |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | Compatible permissive option |
| erased-serde | 0.4.12 | MIT OR Apache-2.0 | Compatible permissive option |
| errno | 0.3.14 | MIT OR Apache-2.0 | Compatible permissive option |
| fallible-iterator | 0.3.0 | MIT/Apache-2.0 | Compatible permissive option |
| fallible-streaming-iterator | 0.1.9 | MIT/Apache-2.0 | Compatible permissive option |
| fancy-regex | 0.16.2 | MIT | Compatible permissive option |
| fastrand | 2.5.0 | Apache-2.0 OR MIT | Compatible permissive option |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 | Compatible permissive option |
| ff | 0.14.0 | MIT/Apache-2.0 | Compatible permissive option |
| fiat-crypto | 0.3.0 | MIT OR Apache-2.0 OR BSD-1-Clause | Compatible permissive option |
| filetime | 0.2.30 | MIT/Apache-2.0 | Compatible permissive option |
| find-msvc-tools | 0.1.15 | MIT OR Apache-2.0 | Compatible permissive option |
| flate2 | 1.1.10 | MIT OR Apache-2.0 | Compatible permissive option |
| fluent-uri | 0.4.1 | MIT | Compatible permissive option |
| foldhash | 0.2.0 | Zlib | Compatible permissive option |
| font-types | 0.12.7 | MIT OR Apache-2.0 | Compatible permissive option |
| foreign-types | 0.3.2 | MIT/Apache-2.0 | Compatible permissive option |
| foreign-types-shared | 0.1.1 | MIT/Apache-2.0 | Compatible permissive option |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 | Compatible permissive option |
| fraction | 0.15.4 | MIT OR Apache-2.0 | Compatible permissive option |
| futures | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-channel | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-executor | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-io | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-macro | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-sink | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| generic-array | 0.14.7 | MIT | Compatible permissive option |
| gethostname | 1.1.0 | Apache-2.0 | Compatible permissive option |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | Compatible permissive option |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | Compatible permissive option |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | Compatible permissive option |
| glob | 0.3.4 | MIT OR Apache-2.0 | Compatible permissive option |
| group | 0.14.0 | MIT/Apache-2.0 | Compatible permissive option |
| half | 2.7.1 | MIT OR Apache-2.0 | Compatible permissive option |
| harfrust | 0.12.0 | MIT | Compatible permissive option |
| hashbrown | 0.16.1 | MIT OR Apache-2.0 | Compatible permissive option |
| hashbrown | 0.17.1 | MIT OR Apache-2.0 | Compatible permissive option |
| hashlink | 0.12.2 | MIT OR Apache-2.0 | Compatible permissive option |
| heck | 0.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| hex | 0.4.3 | MIT OR Apache-2.0 | Compatible permissive option |
| hexane | 1.0.0-alpha.5 | MIT | Compatible permissive option |
| hkdf | 0.12.4 | MIT OR Apache-2.0 | Compatible permissive option |
| hkdf | 0.13.0 | MIT OR Apache-2.0 | Compatible permissive option |
| hmac | 0.12.1 | MIT OR Apache-2.0 | Compatible permissive option |
| hmac | 0.13.0 | MIT OR Apache-2.0 | Compatible permissive option |
| hound | 3.5.1 | Apache-2.0 | Compatible permissive option |
| http | 1.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| http-body | 1.1.0 | MIT | Compatible permissive option |
| http-body-util | 0.1.5 | MIT | Compatible permissive option |
| httparse | 1.10.1 | MIT OR Apache-2.0 | Compatible permissive option |
| httpdate | 1.0.3 | MIT OR Apache-2.0 | Compatible permissive option |
| hybrid-array | 0.4.15 | MIT OR Apache-2.0 | Compatible permissive option |
| hyper | 1.12.0 | MIT | Compatible permissive option |
| hyper-util | 0.1.21 | MIT | Compatible permissive option |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 | Compatible permissive option |
| iana-time-zone-haiku | 0.1.2 | MIT OR Apache-2.0 | Compatible permissive option |
| icu_collections | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_locale_core | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_locale_fallback | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_locale_fallback_data | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_normalizer | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_properties | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_properties_data | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_provider | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_segmenter | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| icu_segmenter_data | 2.4.0 | Unicode-3.0 | Compatible permissive option |
| idna | 1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT | Compatible permissive option |
| image | 0.25.10 | MIT OR Apache-2.0 | Compatible permissive option |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | Compatible permissive option |
| inotify | 0.11.5 | ISC | Compatible permissive option |
| inotify-sys | 0.1.8 | ISC | Compatible permissive option |
| inout | 0.1.4 | MIT OR Apache-2.0 | Compatible permissive option |
| inout | 0.2.6 | MIT OR Apache-2.0 | Compatible permissive option |
| inventory | 0.3.27 | MIT OR Apache-2.0 | Compatible permissive option |
| itertools | 0.15.0 | MIT OR Apache-2.0 | Compatible permissive option |
| itoa | 1.0.18 | MIT OR Apache-2.0 | Compatible permissive option |
| jiff | 1.1.1 | Unlicense OR MIT | Compatible permissive option |
| jiff-core | 1.1.1 | Unlicense OR MIT | Compatible permissive option |
| jiff-static | 1.1.1 | Unlicense OR MIT | Compatible permissive option |
| jni | 0.22.4 | MIT OR Apache-2.0 | Compatible permissive option |
| jni-macros | 0.22.4 | MIT OR Apache-2.0 | Compatible permissive option |
| jni-sys | 0.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| jni-sys | 0.4.1 | MIT OR Apache-2.0 | Compatible permissive option |
| jni-sys-macros | 0.4.1 | MIT OR Apache-2.0 | Compatible permissive option |
| js-sys | 0.3.107 | MIT OR Apache-2.0 | Compatible permissive option |
| jsonschema | 0.37.4 | MIT | Compatible permissive option |
| kaldi-fbank | 0.1.0 | Apache-2.0 | Compatible permissive option |
| kqueue | 1.2.1 | MIT | Compatible permissive option |
| kqueue-sys | 1.1.2 | MIT | Compatible permissive option |
| lazy_static | 1.5.1 | MIT OR Apache-2.0 | Compatible permissive option |
| leb128 | 0.2.7 | MIT OR Apache-2.0 | Compatible permissive option |
| libc | 0.2.191 | MIT OR Apache-2.0 | Compatible permissive option |
| libloading | 0.8.9 | ISC | Compatible permissive option |
| libm | 0.2.16 | MIT | Compatible permissive option |
| libsqlite3-sys | 0.39.1 | MIT | Compatible permissive option |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| litemap | 0.8.3 | Unicode-3.0 | Compatible permissive option |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | Compatible permissive option |
| log | 0.4.35 | MIT OR Apache-2.0 | Compatible permissive option |
| mach2 | 0.6.0 | BSD-2-Clause OR MIT OR Apache-2.0 | Compatible permissive option |
| maplit | 1.0.2 | MIT/Apache-2.0 | Compatible permissive option |
| matchit | 0.8.4 | MIT AND BSD-3-Clause | Compatible, retain both notices |
| matrixmultiply | 0.3.11 | MIT/Apache-2.0 | Compatible permissive option |
| memchr | 2.8.3 | Unlicense OR MIT | Compatible permissive option |
| memmap2 | 0.9.12 | MIT OR Apache-2.0 | Compatible permissive option |
| metrics | 0.24.6 | MIT | Compatible permissive option |
| mime | 0.3.18 | MIT OR Apache-2.0 | Compatible permissive option |
| minijinja | 3.1.0 | Apache-2.0 | Compatible permissive option |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 | Compatible permissive option |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | Compatible permissive option |
| mio | 1.2.4 | MIT | Compatible permissive option |
| moxcms | 0.8.1 | BSD-3-Clause OR Apache-2.0 | Compatible permissive option |
| native-tls | 0.2.18 | MIT OR Apache-2.0 | Compatible permissive option |
| ndarray | 0.16.1 | MIT OR Apache-2.0 | Compatible permissive option |
| ndarray | 0.17.2 | MIT OR Apache-2.0 | Compatible permissive option |
| ndk | 0.9.0 | MIT OR Apache-2.0 | Compatible permissive option |
| ndk-context | 0.1.1 | MIT OR Apache-2.0 | Compatible permissive option |
| ndk-sys | 0.6.0+11769913 | MIT OR Apache-2.0 | Compatible permissive option |
| nom | 8.0.0 | MIT | Compatible permissive option |
| nom-language | 0.1.0 | MIT | Compatible permissive option |
| normpath | 1.5.2 | MIT OR Apache-2.0 | Compatible permissive option |
| notify | 9.0.0 | CC0-1.0 | Compatible permissive option |
| notify-types | 2.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| num | 0.4.3 | MIT OR Apache-2.0 | Compatible permissive option |
| num-bigint | 0.4.8 | MIT OR Apache-2.0 | Compatible permissive option |
| num-cmp | 0.1.0 | MIT/Apache-2.0 | Compatible permissive option |
| num-complex | 0.4.6 | MIT OR Apache-2.0 | Compatible permissive option |
| num-derive | 0.4.2 | MIT OR Apache-2.0 | Compatible permissive option |
| num-integer | 0.1.47 | MIT OR Apache-2.0 | Compatible permissive option |
| num-iter | 0.1.46 | MIT OR Apache-2.0 | Compatible permissive option |
| num-rational | 0.4.2 | MIT OR Apache-2.0 | Compatible permissive option |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | Compatible permissive option |
| num_enum | 0.7.6 | BSD-3-Clause OR MIT OR Apache-2.0 | Compatible permissive option |
| num_enum_derive | 0.7.6 | BSD-3-Clause OR MIT OR Apache-2.0 | Compatible permissive option |
| objc2 | 0.6.5 | MIT | Compatible permissive option |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-audio-toolbox | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-avf-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-audio-types | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-graphics | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-services | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-text | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-core-video | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-encode | 4.1.0 | MIT | Compatible permissive option |
| objc2-foundation | 0.3.2 | MIT | Compatible permissive option |
| objc2-io-surface | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-metal | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| objc2-uniform-type-identifiers | 0.3.2 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | Compatible permissive option |
| opaque-debug | 0.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| openssl | 0.10.82 | Apache-2.0 | Compatible permissive option |
| openssl-macros | 0.1.1 | MIT/Apache-2.0 | Compatible permissive option |
| openssl-probe | 0.2.2 | MIT OR Apache-2.0 | Compatible permissive option |
| openssl-sys | 0.9.118 | MIT | Compatible permissive option |
| ort | 2.0.0-rc.10 | MIT OR Apache-2.0 | Compatible permissive option |
| ort-sys | 2.0.0-rc.10 | MIT OR Apache-2.0 | Compatible permissive option |
| outref | 0.5.2 | MIT | Compatible permissive option |
| p256 | 0.14.0 | Apache-2.0 OR MIT | Compatible permissive option |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | Compatible permissive option |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | Compatible permissive option |
| pastey | 0.2.3 | MIT OR Apache-2.0 | Compatible permissive option |
| pem-rfc7468 | 1.0.0 | Apache-2.0 OR MIT | Compatible permissive option |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | Compatible permissive option |
| pin-project-lite | 0.2.17 | Apache-2.0 OR MIT | Compatible permissive option |
| pkcs8 | 0.11.0 | Apache-2.0 OR MIT | Compatible permissive option |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | Compatible permissive option |
| png | 0.18.1 | MIT OR Apache-2.0 | Compatible permissive option |
| pollster | 1.0.1 | Apache-2.0/MIT | Compatible permissive option |
| poly1305 | 0.8.0 | Apache-2.0 OR MIT | Compatible permissive option |
| poly1305 | 0.9.1 | Apache-2.0 OR MIT | Compatible permissive option |
| portable-atomic | 1.15.0 | Apache-2.0 OR MIT | Compatible permissive option |
| portable-atomic-util | 0.2.8 | Apache-2.0 OR MIT | Compatible permissive option |
| postcard | 1.1.3 | MIT OR Apache-2.0 | Compatible permissive option |
| potential_utf | 0.1.6 | Unicode-3.0 | Compatible permissive option |
| ppv-lite86 | 0.2.21 | MIT OR Apache-2.0 | Compatible permissive option |
| primal-check | 0.3.4 | MIT OR Apache-2.0 | Compatible permissive option |
| primefield | 0.14.0 | Apache-2.0 OR MIT | Compatible permissive option |
| primeorder | 0.14.0 | Apache-2.0 OR MIT | Compatible permissive option |
| proc-macro-crate | 3.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | Compatible permissive option |
| procwatch | 0.1.0 | MIT | Compatible permissive option |
| proptest | 1.12.0 | MIT OR Apache-2.0 | Compatible permissive option |
| prost | 0.14.6 | Apache-2.0 | Compatible permissive option |
| prost-derive | 0.14.6 | Apache-2.0 | Compatible permissive option |
| pulldown-cmark | 0.13.6 | MIT | Compatible permissive option |
| pxfm | 0.1.30 | BSD-3-Clause OR Apache-2.0 | Compatible permissive option |
| quick-xml | 0.41.0 | MIT | Compatible permissive option |
| quote | 1.0.47 | MIT OR Apache-2.0 | Compatible permissive option |
| r-efi | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | Compatible permissive option |
| r-efi | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | Compatible permissive option |
| rand | 0.8.8 | MIT OR Apache-2.0 | Compatible permissive option |
| rand | 0.9.5 | MIT OR Apache-2.0 | Compatible permissive option |
| rand | 0.10.3 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_chacha | 0.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_chacha | 0.9.0 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_core | 0.9.5 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_core | 0.10.1 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_distr | 0.6.0 | MIT OR Apache-2.0 | Compatible permissive option |
| rand_xorshift | 0.5.0 | MIT OR Apache-2.0 | Compatible permissive option |
| rapidhash | 4.5.1 | MIT OR Apache-2.0 | Compatible permissive option |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib | Compatible permissive option |
| rawpointer | 0.2.1 | MIT/Apache-2.0 | Compatible permissive option |
| read-fonts | 0.41.0 | MIT OR Apache-2.0 | Compatible permissive option |
| realfft | 3.5.1 | MIT | Compatible permissive option |
| redox_syscall | 0.5.18 | MIT | Compatible permissive option |
| ref-cast | 1.0.27 | MIT OR Apache-2.0 | Compatible permissive option |
| ref-cast-impl | 1.0.27 | MIT OR Apache-2.0 | Compatible permissive option |
| referencing | 0.37.4 | MIT | Compatible permissive option |
| regex | 1.13.1 | MIT OR Apache-2.0 | Compatible permissive option |
| regex-automata | 0.4.18 | MIT OR Apache-2.0 | Compatible permissive option |
| regex-syntax | 0.8.11 | MIT OR Apache-2.0 | Compatible permissive option |
| rfd | 0.18.0 | MIT | Compatible permissive option |
| ring | 0.17.14 | Apache-2.0 AND ISC | Compatible, retain both notices |
| rmcp | 3.12.0 | Apache-2.0 | Compatible permissive option |
| rsqlite-vfs | 0.2.0 | MIT | Compatible permissive option |
| rubato | 5.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| rune | 0.0.1 | MIT | Compatible permissive option |
| rune-a11y | 0.0.1 | MIT | Compatible permissive option |
| rune-core | 0.0.1 | MIT | Compatible permissive option |
| rune-dbus | 0.0.1 | MIT | Compatible permissive option |
| rune-edit | 0.0.1 | MIT | Compatible permissive option |
| rune-gpu | 0.0.1 | MIT | Compatible permissive option |
| rune-headless | 0.0.1 | MIT | Compatible permissive option |
| rune-highlights | 0.0.1 | MIT AND Apache-2.0 | Compatible, retain both notices |
| rune-image | 0.0.1 | MIT | Compatible permissive option |
| rune-justify | 0.1.0 | MIT | Compatible permissive option |
| rune-kit | 0.0.1 | MIT | Compatible permissive option |
| rune-kit-core | 0.0.1 | MIT | Compatible permissive option |
| rune-motion | 0.1.0 | MIT | Compatible permissive option |
| rune-paint | 0.0.1 | MIT | Compatible permissive option |
| rune-perf | 0.1.0 | MIT | Compatible permissive option |
| rune-present | 0.0.1 | MIT | Compatible permissive option |
| rune-preview | 0.0.1 | MIT | Compatible permissive option |
| rune-render | 0.0.1 | MIT | Compatible permissive option |
| rune-spell | 0.0.1 | MIT | Compatible permissive option |
| rune-staging | 0.0.1 | MIT | Compatible permissive option |
| rune-svg | 0.0.1 | MIT AND BSD-3-Clause | Compatible, retain both notices |
| rune-taffy | 0.0.1 | MIT | Compatible permissive option |
| rune-text | 0.0.1 | MIT AND BSD-3-Clause AND OFL-1.1 | Compatible, retain all notices |
| rune-theme-opencode | 0.0.1 | MIT | Compatible permissive option |
| rune-transfer | 0.0.1 | MIT | Compatible permissive option |
| rune-window | 0.0.1 | MIT | Compatible permissive option |
| rusqlite | 0.41.1 | MIT | Compatible permissive option |
| rustc-demangle | 0.1.28 | MIT/Apache-2.0 | Compatible permissive option |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT | Compatible permissive option |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 | Compatible permissive option |
| rustfft | 6.4.1 | MIT OR Apache-2.0 | Compatible permissive option |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| rustls | 0.23.46 | Apache-2.0 OR ISC OR MIT | Compatible permissive option |
| rustls-pki-types | 1.15.1 | MIT OR Apache-2.0 | Compatible permissive option |
| rustls-webpki | 0.103.16 | ISC | Compatible permissive option |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | Compatible permissive option |
| same-file | 1.0.6 | Unlicense/MIT | Compatible permissive option |
| schannel | 0.1.31 | MIT | Compatible permissive option |
| schemars | 1.2.3 | MIT | Compatible permissive option |
| schemars_derive | 1.2.3 | MIT | Compatible permissive option |
| scoped-tls | 1.0.1 | MIT/Apache-2.0 | Compatible permissive option |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | Compatible permissive option |
| sec1 | 0.8.1 | Apache-2.0 OR MIT | Compatible permissive option |
| security-framework | 3.7.0 | MIT OR Apache-2.0 | Compatible permissive option |
| security-framework-sys | 2.17.0 | MIT OR Apache-2.0 | Compatible permissive option |
| semver | 1.0.28 | MIT OR Apache-2.0 | Compatible permissive option |
| serde | 1.0.229 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_bytes | 0.11.19 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_derive | 1.0.229 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_derive_internals | 0.30.0 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | Compatible permissive option |
| serdect | 0.4.3 | Apache-2.0 OR MIT | Compatible permissive option |
| sha1 | 0.10.7 | MIT OR Apache-2.0 | Compatible permissive option |
| sha1_smol | 1.0.1 | BSD-3-Clause | Compatible permissive option |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | Compatible permissive option |
| sha2 | 0.11.1 | MIT OR Apache-2.0 | Compatible permissive option |
| shlex | 2.0.1 | MIT OR Apache-2.0 | Compatible permissive option |
| signal-hook-registry | 1.4.8 | MIT OR Apache-2.0 | Compatible permissive option |
| signature | 3.0.0 | Apache-2.0 OR MIT | Compatible permissive option |
| simd-adler32 | 0.3.10 | MIT | Compatible permissive option |
| simd_cesu8 | 1.2.0 | Apache-2.0 OR MIT | Compatible permissive option |
| simdutf8 | 0.1.5 | MIT OR Apache-2.0 | Compatible permissive option |
| skrifa | 0.44.0 | MIT OR Apache-2.0 | Compatible permissive option |
| slab | 0.4.12 | MIT | Compatible permissive option |
| slotmap | 1.1.1 | Zlib | Compatible permissive option |
| smallvec | 1.16.4 | MIT OR Apache-2.0 | Compatible permissive option |
| smallvec | 2.0.0-alpha.10 | MIT OR Apache-2.0 | Compatible permissive option |
| smol_str | 0.3.7 | MIT OR Apache-2.0 | Compatible permissive option |
| snow | 0.10.2 | Apache-2.0 OR MIT | Compatible permissive option |
| socket2 | 0.6.5 | MIT OR Apache-2.0 | Compatible permissive option |
| spake2 | 0.4.0 | MIT OR Apache-2.0 | Compatible permissive option |
| spki | 0.8.1 | Apache-2.0 OR MIT | Compatible permissive option |
| sqlite-wasm-rs | 0.6.3 | MIT | Compatible permissive option |
| sse-stream | 0.2.6 | MIT OR Apache-2.0 | Compatible permissive option |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | Compatible permissive option |
| strength_reduce | 0.2.4 | MIT OR Apache-2.0 | Compatible permissive option |
| string-interner | 0.20.0 | MIT/Apache-2.0 | Compatible permissive option |
| subtle | 2.6.1 | BSD-3-Clause | Compatible permissive option |
| syn | 1.0.109 | MIT OR Apache-2.0 | Compatible permissive option |
| syn | 2.0.119 | MIT OR Apache-2.0 | Compatible permissive option |
| syn | 3.0.10 | MIT OR Apache-2.0 | Compatible permissive option |
| sync_wrapper | 1.0.2 | Apache-2.0 | Compatible permissive option |
| synstructure | 0.14.0 | MIT | Compatible permissive option |
| taffy | 0.15.1 | MIT | Compatible permissive option |
| tar | 0.4.47 | MIT OR Apache-2.0 | Compatible permissive option |
| tear-pbt | 0.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| tear-pbt-core | 0.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| tear-pbt-macros | 0.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| tempfile | 3.27.0 | MIT OR Apache-2.0 | Compatible permissive option |
| thiserror | 1.0.69 | MIT OR Apache-2.0 | Compatible permissive option |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | Compatible permissive option |
| thiserror-impl | 1.0.69 | MIT OR Apache-2.0 | Compatible permissive option |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | Compatible permissive option |
| tinystr | 0.8.5 | Unicode-3.0 | Compatible permissive option |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT | Compatible permissive option |
| tokio | 1.54.1 | MIT | Compatible permissive option |
| tokio-macros | 2.7.2 | MIT | Compatible permissive option |
| tokio-rustls | 0.26.6 | MIT OR Apache-2.0 | Compatible permissive option |
| tokio-stream | 0.1.19 | MIT | Compatible permissive option |
| tokio-tungstenite | 0.28.0 | MIT | Compatible permissive option |
| tokio-util | 0.7.20 | MIT | Compatible permissive option |
| toml_datetime | 1.1.2+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| toml_edit | 0.25.18+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| toml_parser | 1.1.5+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| tower | 0.5.3 | MIT | Compatible permissive option |
| tower-layer | 0.3.3 | MIT | Compatible permissive option |
| tower-service | 0.3.3 | MIT | Compatible permissive option |
| tracing | 0.1.44 | MIT | Compatible permissive option |
| tracing-attributes | 0.1.31 | MIT | Compatible permissive option |
| tracing-core | 0.1.36 | MIT | Compatible permissive option |
| tract-core | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-data | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-extra | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-hir | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-linalg | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-nnef | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-onnx | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| tract-onnx-opl | 0.23.11 | MIT OR Apache-2.0 | Compatible permissive option |
| transpose | 0.2.3 | MIT OR Apache-2.0 | Compatible permissive option |
| tungstenite | 0.28.0 | MIT OR Apache-2.0 | Compatible permissive option |
| typeid | 1.0.3 | MIT OR Apache-2.0 | Compatible permissive option |
| typenum | 1.20.1 | MIT OR Apache-2.0 | Compatible permissive option |
| unarray | 0.1.4 | MIT OR Apache-2.0 | Compatible permissive option |
| unicase | 2.10.0 | MIT OR Apache-2.0 | Compatible permissive option |
| unicode-general-category | 1.1.0 | Apache-2.0 | Compatible permissive option |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | Compatible permissive option |
| unicode-normalization | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | Compatible permissive option |
| unicode-segmentation | 1.13.3 | MIT OR Apache-2.0 | Compatible permissive option |
| universal-hash | 0.5.1 | MIT OR Apache-2.0 | Compatible permissive option |
| universal-hash | 0.6.1 | MIT OR Apache-2.0 | Compatible permissive option |
| untrusted | 0.9.0 | ISC | Compatible permissive option |
| ureq | 3.5.1 | MIT OR Apache-2.0 | Compatible permissive option |
| ureq-proto | 0.7.1 | MIT OR Apache-2.0 | Compatible permissive option |
| url | 2.5.9 | MIT OR Apache-2.0 | Compatible permissive option |
| utf-8 | 0.7.6 | MIT OR Apache-2.0 | Compatible permissive option |
| utf8-zero | 0.8.1 | MIT OR Apache-2.0 | Compatible permissive option |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | Compatible permissive option |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | Compatible permissive option |
| uuid | 1.29.0 | Apache-2.0 OR MIT | Compatible permissive option |
| uuid-simd | 0.8.0 | MIT | Compatible permissive option |
| vcpkg | 0.2.15 | MIT/Apache-2.0 | Compatible permissive option |
| velopack | 0.0.1298 | MIT | Compatible permissive option |
| version_check | 0.9.5 | MIT/Apache-2.0 | Compatible permissive option |
| visibility | 0.1.1 | Zlib OR MIT OR Apache-2.0 | Compatible permissive option |
| vsimd | 0.8.0 | MIT | Compatible permissive option |
| walkdir | 2.5.0 | Unlicense/MIT | Compatible permissive option |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 | Compatible permissive option |
| wasm-bindgen-futures | 0.4.80 | MIT OR Apache-2.0 | Compatible permissive option |
| wasm-bindgen-macro | 0.2.130 | MIT OR Apache-2.0 | Compatible permissive option |
| wasm-bindgen-macro-support | 0.2.130 | MIT OR Apache-2.0 | Compatible permissive option |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 | Compatible permissive option |
| wasmparser | 0.239.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| wayland-backend | 0.3.17 | MIT | Compatible permissive option |
| wayland-client | 0.31.15 | MIT | Compatible permissive option |
| wayland-protocols | 0.32.13 | MIT | Compatible permissive option |
| wayland-protocols-plasma | 0.3.12 | MIT | Compatible permissive option |
| wayland-protocols-wlr | 0.3.12 | MIT | Compatible permissive option |
| wayland-scanner | 0.31.11 | MIT | Compatible permissive option |
| wayland-sys | 0.31.11 | MIT | Compatible permissive option |
| web-sys | 0.3.107 | MIT OR Apache-2.0 | Compatible permissive option |
| web-time | 1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| webpki-roots | 0.26.11 | CDLA-Permissive-2.0 | Certificate data, retain licence notice |
| webpki-roots | 1.0.11 | CDLA-Permissive-2.0 | Certificate data, retain licence notice |
| winapi-util | 0.1.11 | Unlicense OR MIT | Compatible permissive option |
| windowfunctions | 0.1.1 | MIT | Compatible permissive option |
| windows | 0.61.3 | MIT OR Apache-2.0 | Compatible permissive option |
| windows | 0.62.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-collections | 0.2.0 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-collections | 0.3.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-core | 0.61.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-core | 0.62.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-future | 0.2.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-future | 0.3.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-implement | 0.60.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-interface | 0.59.3 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-link | 0.1.3 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-numerics | 0.2.0 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-numerics | 0.3.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-registry | 0.6.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-result | 0.3.4 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-result | 0.4.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-strings | 0.4.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-sys | 0.52.0 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-sys | 0.59.0 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-targets | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-threading | 0.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| windows-threading | 0.2.1 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_aarch64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_aarch64_msvc | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_i686_gnu | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_i686_gnullvm | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_i686_msvc | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_x86_64_gnu | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_x86_64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| windows_x86_64_msvc | 0.52.6 | MIT OR Apache-2.0 | Compatible permissive option |
| winnow | 1.0.5 | MIT | Compatible permissive option |
| wit-bindgen | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Compatible permissive option |
| wnaf | 0.14.1 | Apache-2.0 OR MIT | Compatible permissive option |
| writeable | 0.6.4 | Unicode-3.0 | Compatible permissive option |
| x11rb | 0.13.2 | MIT OR Apache-2.0 | Compatible permissive option |
| x11rb-protocol | 0.13.2 | MIT OR Apache-2.0 | Compatible permissive option |
| xattr | 1.7.0 | MIT OR Apache-2.0 | Compatible permissive option |
| xkbcommon-dl | 0.4.2 | MIT | Compatible permissive option |
| xkeysym | 0.2.1 | MIT OR Apache-2.0 OR Zlib | Compatible permissive option |
| xml | 0.8.20 | MIT | Compatible permissive option |
| xml-rs | 0.8.29 | MIT | Compatible permissive option |
| xxhash-rust | 0.8.21 | BSL-1.0 | Compatible permissive option |
| yoke | 0.8.4 | Unicode-3.0 | Compatible permissive option |
| yoke-derive | 0.8.4 | Unicode-3.0 | Compatible permissive option |
| zeno | 0.3.3 | Apache-2.0 OR MIT | Compatible permissive option |
| zerocopy | 0.8.63 | BSD-2-Clause OR Apache-2.0 OR MIT | Compatible permissive option |
| zerocopy-derive | 0.8.63 | BSD-2-Clause OR Apache-2.0 OR MIT | Compatible permissive option |
| zerofrom | 0.1.8 | Unicode-3.0 | Compatible permissive option |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | Compatible permissive option |
| zeroize | 1.9.1 | Apache-2.0 OR MIT | Compatible permissive option |
| zeroize_derive | 1.5.0 | Apache-2.0 OR MIT | Compatible permissive option |
| zerotrie | 0.2.5 | Unicode-3.0 | Compatible permissive option |
| zerovec | 0.11.9 | Unicode-3.0 | Compatible permissive option |
| zerovec-derive | 0.11.7 | Unicode-3.0 | Compatible permissive option |
| zip | 3.0.0 | MIT | Compatible permissive option |
| zlib-rs | 0.6.8 | Zlib | Compatible permissive option |
| zmij | 1.0.23 | MIT | Compatible permissive option |
| zopfli | 0.8.4 | Apache-2.0 | Compatible permissive option |

## Speech engine Cargo inventory

Checked against `crates/sidenote-asr/Cargo.lock` and the cached package
manifests, including optional, build, development and other-platform packages.
This lists all 21 dependency package versions that are in
`crates/sidenote-asr/Cargo.lock` and not in the root `Cargo.lock`, excluding
workspace packages. Packages shared with the app are in the table above. This
lockfile screen does not prove that every listed package is compiled into the
shipped `sidenote-asr` binary.

| Package | Version | Declared licence | Screen |
| --- | --- | --- | --- |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 | Compatible permissive option |
| bytes | 1.12.2 | MIT | Compatible permissive option |
| cc | 1.13.0 | MIT OR Apache-2.0 | Compatible permissive option |
| cmake | 0.1.58 | MIT OR Apache-2.0 | Compatible permissive option |
| combine | 4.6.10 | MIT | Compatible permissive option |
| find-msvc-tools | 0.1.17 | MIT OR Apache-2.0 | Compatible permissive option |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | Compatible permissive option |
| itoa | 1.0.19 | MIT OR Apache-2.0 | Compatible permissive option |
| memchr | 2.8.4 | Unlicense OR MIT | Compatible permissive option |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT | Compatible permissive option |
| serde | 1.0.230 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | Compatible permissive option |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 | Compatible permissive option |
| simd_cesu8 | 1.2.1 | Apache-2.0 OR MIT | Compatible permissive option |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| toml_edit | 0.25.21+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | Compatible permissive option |
| transcribe-cpp | 0.6.0 | MIT | Compatible permissive option |
| transcribe-cpp-sys | 0.6.0 | MIT | Compatible permissive option |
| transcribe-cpp-types | 0.6.0 | MIT | Compatible permissive option |
| walkdir | 2.5.1 | Unlicense/MIT | Compatible permissive option |

### Bundled native code in transcribe.cpp

`transcribe-cpp-sys` builds C and C++ sources from `anomalyco/transcribe.cpp`
(`e5570b1e4584eacfb075d245366dc22a940e0f6e`), which also bundles `ggml`,
`miniz`, Silero VAD, YaRN, `llamafile` SGEMM and a scalar port of Sleef. No
other added package is a `-sys` crate. Because `tools/pack_release.ps1`,
`tools/pack_linux.py` and `tests/linux_package.py` copy an explicit list of
licence files, the required notices are included directly here instead of as new
files under `assets/licenses/`. Notices in backends Sidenote does not build
(such as SYCL, CANN, OpenVINO, CUDA, HIP, Metal, Arm KleidiAI and RISC-V
SpacemiT) are omitted.

Shared MIT notice — applies to:

- `transcribe.cpp` (and Rust crates `transcribe-cpp`, `transcribe-cpp-sys`,
  `transcribe-cpp-types` — `LICENSE`, `bindings/rust/transcribe-cpp/LICENSE`,
  `bindings/rust/sys/LICENSE`, `bindings/rust/transcribe-cpp-types/LICENSE`):
  `Copyright (c) 2026 The transcribe.cpp authors`
- `ggml` (`ggml/LICENSE`):
  `Copyright (c) 2023-2026 The ggml authors`
- `Silero VAD` (`src/third_party/silero_vad/LICENSE`, `src/transcribe-vad.cpp`):
  `Copyright (c) 2020-present Silero Team`
- YaRN rotary scaling (`ggml/src/ggml-cpu/ops.cpp`):
  `MIT licensed. Copyright (c) 2023 Jeffrey Quesnelle and Bowen Peng.`

```text
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`llamafile` SGEMM kernels (`ggml/src/ggml-cpu/llamafile/sgemm.cpp`, compiled
with `GGML_LLAMAFILE=ON`):

```text
Copyright 2024 Mozilla Foundation

Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS
BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN
ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`miniz` (`src/third_party/miniz/LICENSE`, `src/third_party/miniz/miniz.c`):

```text
Copyright 2013-2014 RAD Game Tools and Valve Software
Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC

All Rights Reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`Sleef` scalar port (`src/arch/nemotron3_diar/torch_logf.h`, included by
`src/arch/nemotron3_diar/stream.cpp`):
`Sleef is Copyright Naoki Shibata and contributors, distributed under the Boost Software License 1.0 (https://www.boost.org/LICENSE_1_0.txt).`

```text
Boost Software License - Version 1.0 - August 17th, 2003

Permission is hereby granted, free of charge, to any person or organization
obtaining a copy of the software and accompanying documentation covered by
this license (the "Software") to use, reproduce, display, distribute,
execute, and transmit the Software, and to prepare derivative works of the
Software, and to permit third-parties to whom the Software is furnished to
do so, all subject to the following:

The copyright notices in the Software and this entire statement, including
the above license grant, this restriction and the following disclaimer,
must be included in all copies of the Software, in whole or in part, and
all derivative works of the Software, unless such copies or derivative
works are solely in the form of machine-executable object code generated by
a source language processor.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE, TITLE AND NON-INFRINGEMENT. IN NO EVENT
SHALL THE COPYRIGHT HOLDERS OR ANYONE DISTRIBUTING THE SOFTWARE BE LIABLE
FOR ANY DAMAGES OR OTHER LIABILITY, WHETHER IN CONTRACT, TORT OR OTHERWISE,
ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

`transcribe.cpp` also includes conversion-time Python tooling at
`scripts/lib/phonon.py` under Apache-2.0 (Copyright 2026 Fermion Research),
which is not linked into native binaries.

## Model download dependencies

- [ureq](https://docs.rs/ureq/), MIT OR Apache-2.0, supplies blocking HTTP on a worker with rustls. It provides streaming bodies, Range headers, explicit redirect control and bounded network reads without an async runtime. Default features are disabled; only rustls is enabled, with no cookies, compression, archive extraction or remote code. Keep the locked version and its Mozilla root bundle current.
- [sha2](https://docs.rs/sha2/), MIT OR Apache-2.0, verifies catalogue SHA-256 before files become installable. [url](https://docs.rs/url/), MIT OR Apache-2.0, parses and resolves redirects before enforcing the HTTPS host allowlist. sha2 was already in the dependency tree; url is added explicitly for redirect validation.
- Models are downloaded only on request. IndicConformer exports retain AI4Bharat's MIT terms; Oriserve Swift and CIIL Anuvani retain Apache-2.0. Source pages are pinned in the catalogue. Nemotron is a Hex-managed reference under OpenMDW-1.1; Sidenote does not redistribute its weights.

Hex Cleanup Tagger v3.1 is based on [Ettin encoder 32M](https://huggingface.co/jhu-clsp/ettin-encoder-32m).
[Its release](https://github.com/anomalyco/hex/releases/tag/model-cleanup-tagger-3) says Apache-2.0; Ettin is MIT.
Sidenote does not ship the weights of either. Ettin's notice:

```text
MIT License

Copyright (c) 2025 Johns Hopkins University Center for Language and Speech Processing

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

The Mozilla certificate data in webpki-roots uses [CDLA-Permissive-2.0](https://cdla.dev/permissive-2-0/). The full text is retained in [assets/licenses/webpki-roots-CDLA-Permissive-2.0.txt](assets/licenses/webpki-roots-CDLA-Permissive-2.0.txt) and must accompany distributed certificate data. It is separate from the software licences above.

Lucide 1.61.0 icons: ISC, with Feather-derived icons under MIT. Both notices are in `assets/licenses/lucide-LICENSE.txt`, included in the app package.

Solar Linear icons by 480 Design and Damir Tuarshe use CC BY 4.0. The shape data
comes from [Iconify’s pinned Solar snapshot](https://github.com/iconify/icon-sets/blob/d1fdcf54272b299075b4fbf21851147e8c3846f9/json/solar.json).
Sidenote normalizes the shape attributes and adds two stroke widths.
See [the Solar notice](assets/licenses/solar-LICENSE.txt) for attribution and licence terms.

Claude and OpenAI provider logo paths come from `@lobehub/icons-static-svg` 1.73.0
(`icons/claude.svg` and `icons/openai.svg`, MIT License for the icon collection).
Sidenote embeds the path data verbatim with a uniform 20/24 inset transform and
`currentColor` fill. See [the LobeHub icons notice](assets/licenses/lobehub-icons-LICENSE.txt).
The Claude and OpenAI marks remain trademarks of Anthropic PBC and OpenAI.
