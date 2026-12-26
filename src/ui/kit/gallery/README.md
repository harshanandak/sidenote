# Kit gallery goldens

`check.py` renders the eighteen `kit-*` review scenes headless at a fixed 1320x900 viewport in dark and light, then compares RGBA pixels with the PNGs in `goldens/`.

Scenes: `kit-button`, `kit-card`, `kit-list-row`, `kit-nav-item`, `kit-settings-row`, `kit-empty-state`, `kit-chip`, `kit-segmented`, `kit-tabs`, `kit-menu`, `kit-sheet`, `kit-notice`, `kit-toast`, `kit-switch`, `kit-avatar`, `kit-search-field`, `kit-ask-pill`, `kit-live-pill`.

## Benchmark report

`benchmark_report.py` is report-only (it never blocks CI): it compares the geometry tokens in `../tokens.rs` with the approved HTML benchmark classes (`.seg`, `.k-seg`, `.k-tab`, `.menu`, `.mi`, `.k-sheet`, `.notice`, `.toast`, `.chip`, `.av`, `.k-search`, `.pill`, `.rpill`, `.sw2`) and prints any drift. When frozen benchmark crops exist in `benchmark-crops/` (named like the goldens), it also reports the mean per-channel pixel difference against each matching golden.

```powershell
python -I src/ui/kit/gallery/benchmark_report.py
```

The runner must be Windows, matching `render.yml`: `windows-latest`, `1.101.0-x86_64-pc-windows-gnu`, and a MinGW bin directory on `PATH`. The shared renderer uses `target/x86_64-pc-windows-gnu/debug/sidenote.exe` unless `--exe` points elsewhere.

## Local

From the repository root:

```powershell
cargo build --locked --features dev -p sidenote --bin sidenote
python -I src/ui/kit/gallery/check.py --output artifacts/kit
```

Compare a directory rendered earlier:

```powershell
python -I src/ui/kit/gallery/check.py --render-dir artifacts/kit
```

Rewrite every golden from a fresh render:

```powershell
python -I src/ui/kit/gallery/check.py --output artifacts/kit --update
```

`--update` also works with `--render-dir` when the rendered PNGs should be promoted without rendering again.

Exercise the compare logic alone, on tiny generated PNGs and without building or rendering:

```powershell
python -I src/ui/kit/gallery/check.py --self-test
```

## CI

The `ui-kit` job runs on `windows-latest` after the same build step used by the render workflow:

```powershell
cargo build --locked --features dev -p sidenote --bin sidenote
python -I src/ui/kit/gallery/check.py --output artifacts/kit
```

The job uploads `artifacts/kit` with `if: always()`. The artifact contains the canonical `<scene>-<theme>.png` files, the renderer's original `settings-<scene>-1320-<theme>.png` files and `.json` trees, and `kit-gallery-diff-summary.txt`.

## Bootstrap and updates

The first run after this directory lands has no checked-in goldens. Rendering still completes, comparison reports one missing golden per scene/theme, and the job exits non-zero. Download the uploaded `artifacts/kit` directory, create `src/ui/kit/gallery/goldens/` if needed, copy each canonical `<scene>-<theme>.png` into it, commit them, and rerun CI.

Later intentional visual changes use the local `--update` command above. Review the resulting PNG diffs before committing them.
