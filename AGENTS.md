# AGENTS.md — Lumen Engineering Guide

## Project Goal
**Lumen** is a lightweight, fast, native-rendering Windows File Explorer written in Rust + GPUI (`gpui-pre` DX11) under the MIT License. Reliability and file safety come first, followed by responsiveness, low resource footprint, and clean UI order.

## Architecture & Dependency Rules
Workspace crates in dependency order (`crates/*`):
1. `lumen-core`: Pure domain logic (entries, sorting, Pinyin matching, batch rename planner, directory compare, justified photo wall layout, treemap, history, undo log, workspace models). **Constraint: ZERO Windows APIs (`windows::`) or GUI dependencies.**
2. `lumen-formats`: File format parsers & safe archive handling (`zip`, `7z`, `tar`, `tar.gz`, `syntect` code highlighting, `pulldown-cmark`, JPEG/PNG/MP4 headers). Must guard against path traversal (`sanitize_rel_path`).
3. `lumen-platform`: Windows API adapters (`FindFirstFileExW` batched enumeration, `CopyFile2` + atomic replace + integrity verify, NTFS `$R/$I` fast recycle + `IFileOperation` fallback, Win32 Shell context menu, `IShellItemImageFactory` thumbnails, USN incremental polling, `RmGetList` lock inspection).
4. `lumen-index`: In-memory deduplicated filename index + cached Pinyin spellings + snapshot persistence + USN incremental sync.
5. `lumen-ui`: Design tokens (`ThemePalette`), typography helpers (`scaled_px`, `tnum`), reusable primitives (`action_button`, `icon_btn`, `toolbar_chip`, `switch_control`, `TextField` with IME).
6. `lumen-app` (`lumen.exe`): Window management, tabs/dual-pane state, preview loader, live `notify` directory watcher, dialogs, headless `--bench`, and settings persistence.

## Non-Negotiable Safety & Quality Invariants
- Never delete source files on cross-volume `Move` before `CopyFile2` + integrity verification succeed.
- Never overwrite destination files directly in-place; write `.lumen_tmp` + verify + `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)`.
- Never promise `Undo` for operations that cannot be reliably reversed (only same-volume moves, renames, empty new folders, and `$R/$I` fast-recycled items push to `UndoStack`).
- Never auto-delete duplicate files or compare duplicates without full SHA-256 verification.
- Never block the UI thread on file I/O, folder sizing, hashing, thumbnail decoding, or search indexing.
- All automated destructive tests must operate exclusively inside isolated `tempfile::TempDir` sandboxes (`LUMEN_PROFILE_DIR` for GUI tests).

## Key Verification Commands
- Unit & safety tests: `cargo test --workspace --offline`
- Zero Win32 check in core: verify `crates/core/src/*.rs` contains no `windows::`
- Release build: `cargo build --release -p lumen-app --offline`
- Headless 100k benchmark: `target\release\lumen.exe --bench <temp_dir>`
- Packaging: `powershell -NoProfile -ExecutionPolicy Bypass -File tools\build_dist.ps1`

## Further Docs
- Product scope & exclusions: `docs/PRODUCT_SCOPE.md`
- Architecture decisions (ADR): `docs/DECISIONS.md`
- Visual design system: `docs/DESIGN_SYSTEM.md`
- Extending Lumen: `docs/EXTENDING.md`
- Benchmark methodology & results: `docs/BENCHMARKS.md`
- Acceptance checklist: `docs/ACCEPTANCE.md`
