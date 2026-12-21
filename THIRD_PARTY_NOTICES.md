# Third-Party Notices and License Compliance

Lumen (`lumen.exe`) is licensed under the **MIT License** (see [LICENSE](LICENSE)).

## 1. Upstream Research Boundaries (Clean-Room Compliance)

During architecture research, open-source projects including `Arke`, `rustyfiles`, `Pulse`, `QuickLook`, and `Files` were studied:
- **Arke** (`AGPL-3.0-only`): Studied strictly for architectural concepts (GPUI DX11 rendering trade-offs, ICU pinyin generation approach). Zero source code from Arke was copied into Lumen, preserving Lumen's clean MIT licensing.
- **rustyfiles** (`MIT`) & **Pulse** (`Apache-2.0`): Architectural ideas (per-drive unprivileged USN cursor sync, Fast NTFS `$R/$I` Recycle Bin pairs, justified aspect-preserving Photo Wall) were independently implemented inside Lumen's workspace crates.

## 2. Embedded Data & Fonts

- `crates/core/data/pinyin.txt` & `crates/core/data/pinyin_poly.txt`: Generated locally via `tools/gen_pinyin.ps1` using Windows `System32\icu.dll` (`Han-Latin` transliteration data, subject to the **Unicode License v3**).
- `crates/app/assets/fonts/HarmonyOS_Sans_SC_Regular.ttf` & `HarmonyOS_Sans_SC_Medium.ttf`: Unmodified copies of **HarmonyOS Sans SC** (Copyright © 2021 Huawei Device Co., Ltd.), bundled under the **HarmonyOS Sans Fonts License Agreement** (retained verbatim at [crates/app/assets/fonts/HARMONYOS_LICENSE.txt](crates/app/assets/fonts/HARMONYOS_LICENSE.txt)). Not redistributed as standalone font files.

## 3. Rust Crate Dependencies (Permissive Licenses)

All workspace runtime dependencies use permissive open-source licenses (`MIT`, `Apache-2.0`, `BSD-3-Clause`, `Zlib`, `Unicode-3.0`, or `ISC`), verified from `Cargo.toml` / `Cargo.lock`:

| Component / Crate | Purpose | License |
| --- | --- | --- |
| `gpui-pre`, `gpui-pre-platform`, `gpui-pre-windows` (`=0.3.14`) | GPU-accelerated UI rendering (DX11 / DirectWrite) | Apache-2.0 |
| `windows`, `windows-core`, `windows-collections` | Win32 File/Shell/Recycle/Media/RestartManager APIs | MIT OR Apache-2.0 |
| `nucleo` | Fuzzy filename matching | MPL-2.0 (weak copyleft; unmodified library dependency) |
| `notify` | Live directory file-system notifications | CC0-1.0 OR Artistic-2.0 |
| `image`, `jpeg-decoder`, `resvg` | Image & SVG rasterization | MIT / Apache-2.0 / MPL-2.0 (resvg) |
| `syntect` | Syntax highlighting for code preview | MIT |
| `pulldown-cmark` | Markdown parsing for preview | MIT |
| `zip`, `sevenz-rust2`, `tar`, `flate2` | Archive inspection & safe extraction/compression | MIT / Apache-2.0 |
| `sha2`, `md-5`, `crc32fast` | File integrity verification & duplicate hashing | MIT OR Apache-2.0 |
| `serde`, `serde_json` | Settings, workspaces, and index persistence | MIT OR Apache-2.0 |
| `parking_lot`, `flume`, `futures`, `rayon-core` | Bounded concurrency & channels | MIT OR Apache-2.0 |
| `anyhow`, `thiserror`, `log`, `env_logger`, `dirs`, `chrono`, `unicode-segmentation` | Core utilities | MIT OR Apache-2.0 |
