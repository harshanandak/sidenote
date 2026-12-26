# Third-party notices

Sidenote is licensed under AGPL-3.0-or-later. The components below are included under
their own licenses, reproduced here as those licenses require.

## transcribe.cpp

`transcribe.cpp` 0.6.0 (MIT), pinned at
https://github.com/anomalyco/transcribe.cpp/tree/e5570b1e4584eacfb075d245366dc22a940e0f6e:
the speech engine behind every GGUF model, statically linked through the
`transcribe-cpp` and `transcribe-cpp-sys` crates in `crates/sidenote-asr`. It
vendors ggml (MIT), the Silero VAD runtime code (MIT), and miniz (MIT); its
`THIRD-PARTY-LICENSES.md` is the authority for those terms.

## Hex

Source: <https://github.com/anomalyco/hex> (base commit
`e8cbeb9805616d053d44a0a1ca850156076b7ad1`). File headers that name `007218615` mean an
unpublished local commit whose parent is that base. `UPSTREAM_MANIFEST.toml` maps every
adapted file to its Hex source, revision and later ported commits.
Used in: `crates/sidenote-recorder`, `crates/sidenote-asr` and `crates/sidenote-speakers`.
Files adapted from Hex name the Hex source file in their module documentation. See
`docs/architecture/adr-0011-native-recorder.md`.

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

## Speech models in the recorder catalog

The catalog pins in `crates/sidenote-recorder/src/artifacts.rs` name GGUF
files converted by the repository beside each pin, which repackages the
upstream weights at reduced numeric precision (Q8_0, Q5_0, or F32 where
noted); no model was retrained or fine-tuned by Sidenote. Sidenote downloads
catalog models on demand through its app model store (or reuses a verified
copy already in Hex's shared models folder, read-only) and ships no weights
in this repository.

SenseVoice Small is no longer in the catalog: its upstream weights carry
Alibaba's FunASR Model License 1.1. A `sensevoice` GGUF already on disk still
profiles as a found file, but nothing downloads it.

## Parakeet Ultra

Parakeet Ultra by Moondream, based on NVIDIA Parakeet TDT 0.6B v3. GGUF
conversion and quantization by handy-computer. Creative Commons Attribution
4.0 International (CC BY 4.0). The catalog pins `parakeet-ultra-Q8_0.gguf` from
https://huggingface.co/handy-computer/parakeet-ultra-gguf/tree/a1539be1b849ea7463b88343e5277b373d0c4ea9
and does not ship the weights.

License: https://creativecommons.org/licenses/by/4.0/legalcode.en

Notice supplied with the files:

> Modifications: handy-computer converted
> https://huggingface.co/moondream/parakeet-ultra at commit 73175eb to GGUF for
> transcribe.cpp (https://github.com/handy-computer/transcribe.cpp). Conversion
> repackages the weights, renaming and re-laying-out tensors; the quantized
> files (Q8_0, Q6_K, Q5_K_M, Q4_K_M) also store them at reduced numeric
> precision. The weights were not retrained or fine-tuned.

The weights are provided as-is, without warranties, as the licence states.

## Orukeet

Orukeet by Oruk AI, based on NVIDIA Parakeet TDT 0.6B v3. GGUF conversion and
quantization by handy-computer. Creative Commons Attribution-ShareAlike 4.0
International (CC BY-SA 4.0); the base NVIDIA weights are CC BY 4.0. The
catalog pins `orukeet-Q8_0.gguf` from
https://huggingface.co/handy-computer/orukeet-gguf/tree/c5511a3850fce1cbbfa5d94ef815966e1d99275f
and does not ship the weights. Oruk AI's changes comprise multilingual/accent
continuation training, parameter blending, fitted and frozen Gabor-kernel
replacement and recovery, and evaluation; handy-computer converted
https://huggingface.co/oruk/orukeet at commit b59c13a to GGUF for
transcribe.cpp. The full attribution and data-credit notice ships with the
pinned files at the link above.

License: https://creativecommons.org/licenses/by-sa/4.0/legalcode.en

## Parakeet Unified English

NVIDIA's Parakeet Unified English 0.6B (`nvidia/parakeet-unified-en-0.6b`), the
default English model, converted to GGUF and quantized by handy-computer.
NVIDIA Open Model License. The catalog pins
`parakeet-unified-en-0.6b-Q8_0.gguf` from
https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/tree/7e948f21b7bdbac698d3318db9d350f1096f3b6c
and does not ship the weights.

License: https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/

## Parakeet v2 and v3

NVIDIA's Parakeet TDT 0.6B v2 and v3 (`nvidia/parakeet-tdt-0.6b-v2` and
`nvidia/parakeet-tdt-0.6b-v3`), converted to GGUF and quantized by
handy-computer. Creative Commons Attribution 4.0 International (CC BY 4.0).
The catalog pins:

- `parakeet-tdt-0.6b-v2-Q8_0.gguf` from
  https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v2-gguf/tree/07cee0616125a08ef619729bb47f40ef747e4bc4
- `parakeet-tdt-0.6b-v3-Q8_0.gguf` from
  https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/tree/85ac09ea12fc4b1112fa76810059364bc6adc9de

and does not ship the weights.

License: https://creativecommons.org/licenses/by/4.0/legalcode.en

## Whisper large-v3-turbo

OpenAI's Whisper large-v3-turbo (`openai/whisper-large-v3-turbo`), converted to
GGUF and quantized by handy-computer. The MIT License. The catalog pins
`whisper-large-v3-turbo-Q8_0.gguf` from
https://huggingface.co/handy-computer/whisper-large-v3-turbo-gguf/tree/d222c9f621c1128299248f2ded4d8a1820519780
and does not ship the weights.

License: https://opensource.org/license/mit

## Whisper Hindi2Hinglish Swift

Oriserve's Whisper-base Hindi/Hinglish fine-tune, converted by rohitag13 to the
pinned whisper.cpp Q5_1 export. The Apache License 2.0. The catalog pins
`ggml-hinglish-swift-q5_1.bin` from
https://huggingface.co/rohitag13/whisper-hindi2hinglish-swift-GGUF/tree/c630ccae346b7d84a809c9f758b72b2825d14aae
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Qwen3-ASR 0.6B

Alibaba Qwen's Qwen3-ASR 0.6B (`Qwen/Qwen3-ASR-0.6B`), converted to GGUF and
quantized by handy-computer. The Apache License 2.0. The catalog pins
`Qwen3-ASR-0.6B-Q8_0.gguf` from
https://huggingface.co/handy-computer/Qwen3-ASR-0.6B-gguf/tree/e4e16599b900eb0cb36e524514756bb92eb092b7
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## QwenCleo-ASR 1.7B

Mohammed Aly's QwenCleo-ASR (`mohammedaly22/QwenCleo-ASR`), an Egyptian Arabic
and Arabic/English code-switching fine-tune of Qwen3-ASR 1.7B, converted to GGUF
and quantized by reomar15. The Apache License 2.0. The catalog pins
`QwenCleo-ASR-1.7B-Q8_0.gguf` from
https://huggingface.co/reomar15/QwenCleo-ASR-transcribe-cpp-GGUF/tree/08c66976a0496e1e3f1a88965eea123631e634fa
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## ivrit.ai Whisper large-v3-turbo

ivrit.ai's Hebrew fine-tune of Whisper large-v3-turbo
(`ivrit-ai/whisper-large-v3-turbo`), converted to GGUF and quantized by adolan.
The Apache License 2.0. The catalog pins `ivrit-whisper-large-v3-turbo-Q8_0.gguf`
from
https://huggingface.co/adolan/ivrit-whisper-large-v3-turbo-gguf/tree/a12befaff80add995ac6a8fe10cbb7f38438c7b5
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Cohere Transcribe

Cohere's Cohere Transcribe models (`CohereLabs/cohere-transcribe-03-2026`,
`CohereLabs/cohere-transcribe-2.0`, and `CohereLabs/cohere-transcribe-2.0-nano`),
converted to GGUF and quantized by handy-computer. The Apache License 2.0. The
catalog pins:

- `cohere-transcribe-03-2026-Q8_0.gguf` from
  https://huggingface.co/handy-computer/cohere-transcribe-03-2026-gguf/tree/dfa4adebb64f3076b7b6b90b721275cc069cb421
- `cohere-transcribe-2.0-Q8_0.gguf` from
  https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/tree/c5ee570b152bafdede71a08da15a10526d889209
- `cohere-transcribe-2.0-nano-Q8_0.gguf` from
  https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf/tree/e964315c3683c5c767418452ccce0819f455ac11

and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Underdog Bark 3.0 Pro and Clean

Conway Research's Underdog Bark 3.0 Pro and Clean
(`ConwayResearch/Underdog-Bark-3.0-Pro` and `-Clean`), Parakeet TDT 0.6B v3
fine-tunes converted to GGUF and quantized by joshthomasdev. Creative Commons
Attribution 4.0 International (CC BY 4.0). The catalog pins:

- `underdog-bark-3.0-pro-Q8_0.gguf` from
  https://huggingface.co/joshthomasdev/underdog-bark-3.0-pro-gguf/tree/5c10586263806666c0a8b4905a3346a7c679803e
- `underdog-bark-3.0-clean-Q8_0.gguf` from
  https://huggingface.co/joshthomasdev/underdog-bark-3.0-clean-gguf/tree/868701fd53d62c59d759ed1d79e095118f3fa7b9

and does not ship the weights.

License: https://creativecommons.org/licenses/by/4.0/legalcode.en

## Nemotron 3.5 ASR

NVIDIA's Nemotron 3.5 ASR Streaming 0.6B
(`nvidia/nemotron-3.5-asr-streaming-0.6b`), converted to GGUF and quantized by
handy-computer. Open Model Development Weight License 1.1 (OpenMDW-1.1). The
catalog pins `nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf` from
https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/tree/53ce288f69326b415aeef030cfcb02a08a8096dd
and does not ship the weights.

License: https://openmdw.ai/license/1-1/

## GigaAM v3

ai-sage's GigaAM v3 e2e RNN-T (`ai-sage/GigaAM-v3`), Russian only, converted to
GGUF and quantized by handy-computer. The MIT License. The catalog pins
`gigaam-v3-e2e-rnnt-Q8_0.gguf` from
https://huggingface.co/handy-computer/gigaam-v3-e2e-rnnt-gguf/tree/3efd5b39882ceadca5570a8fb9fa1a2c801d6d6d
and does not ship the weights.

License: https://opensource.org/license/mit

## NB-Whisper Medium

The National Library of Norway's NB-Whisper Medium (`NbAiLab/nb-whisper-medium`),
a Whisper medium fine-tune for Norwegian. The repository publishes a whisper.cpp
Q5_0 file, which the catalog pins unchanged. The Apache License 2.0. The catalog
pins `ggml-model-q5_0.bin` from
https://huggingface.co/NbAiLab/nb-whisper-medium/tree/0ed074d5985bd56ca4140159a9dbffbc3fb5117e
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Granite Speech 5.0

IBM's Granite Speech 5.0 470M TurboCTC
(`ibm-granite/granite-speech-5.0-470m-turboctc`), the multilingual release,
converted to GGUF and quantized by 17slever17. The Apache License 2.0. The
catalog pins `granite-speech-5.0-470m-turboctc-multilingual-Q8_0.gguf` from
https://huggingface.co/17slever17/granite-speech-5.0-470m-turboctc-multilingual-GGUF/tree/62f64d9d5ad35989b06caf199cafe7155944a22b
and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Silero VAD v6.2

Silero VAD v6.2 by Silero (`snakers4/silero-vad`), converted to GGUF by
handy-computer. The MIT License. The catalog pins `silero-vad-v6.2-F32.gguf` from
https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/tree/a9b2d61c20ae4ddf3644edb34969e8185a485448
with every speech model, so transcription can skip audio with no speech; it
does not ship the weights.

License: https://opensource.org/license/mit

## 3D-Speaker CAM++

3D-Speaker `CAM++` (`speech_campplus_sv_zh_en_16k-common_advanced`) by Alibaba
DAMO Academy / ModelScope (`https://github.com/modelscope/3D-Speaker`), with
ONNX packaging from `k2-fsa/sherpa-onnx`
(`https://github.com/k2-fsa/sherpa-onnx`), both licensed under the Apache
License 2.0. Sidenote downloads
`3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx` only when the user
installs it, and does not ship the weights.

License: https://www.apache.org/licenses/LICENSE-2.0

## Hex Cleanup Tagger v3.1

Hex Cleanup Tagger v3.1 (`jhu-clsp/ettin-encoder-32m` 15-state Span-CRF, INT8
ONNX export) published by Anomaly Innovations / Hex at
https://github.com/anomalyco/hex/releases/tag/model-cleanup-tagger-3, licensed
under the Apache License 2.0. Sidenote downloads `HexCleanupTagger-3-onnx.zip`
(26,975,342 bytes, SHA-256
`e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce`) only on
explicit user opt-in (off by default) and does not ship the weights in this
repository.

License: https://www.apache.org/licenses/LICENSE-2.0

## Compiled Rust components

Sidenote's binaries link the Rust crates locked in the workspace `Cargo.lock`
files. Each keeps its own license (see `THIRD_PARTY.md` for the full inventory).
Checked against those lockfiles, the one crate that declares MPL-2.0 is:

| Crate | Version | Source |
|-------|---------|--------|
| `spellbook` | 0.4.2 | https://crates.io/crates/spellbook |

License: https://www.mozilla.org/en-US/MPL/2.0/
