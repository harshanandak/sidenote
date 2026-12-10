# Third-party notices

Sidenote is licensed under AGPL-3.0-or-later. The components below are included under
their own licenses, reproduced here as those licenses require.

## transcribe.cpp

`transcribe.cpp` 0.6.0 (MIT), pinned at
https://github.com/anomalyco/transcribe.cpp/tree/48a100638f108a5c65ebce08658fb05a08cdf000:
the speech engine behind every GGUF model, statically linked through the
`transcribe-cpp` and `transcribe-cpp-sys` crates in `crates/sidenote-asr`. It
vendors ggml (MIT), the Silero VAD runtime code (MIT), and miniz (MIT); its
`THIRD-PARTY-LICENSES.md` is the authority for those terms.

## Hex

Source: <https://github.com/anomalyco/hex> (commit `007218615`).
Used in: `crates/sidenote-recorder` and `crates/sidenote-asr`. Files adapted from Hex
name the Hex source file in their module documentation. See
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
