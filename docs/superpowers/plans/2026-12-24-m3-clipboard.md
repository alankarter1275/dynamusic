# Milestone 3: Unified Clipboard Frontend Implementation Plan

> **For agentic workers:** Use `executing-plans` (Native mode + 1 fresh whole-branch review at the end).

**Goal:** Add a native GTK4 Clipboard frontend inside `dynamusic` (Text + Images, History + Pinned) over the existing `cliphist` databases and pinned vaults, keeping all existing actions (`waytator`, `swayimg`, `tesseract`, `l3afpad`, `~/Notes`, `~/Pictures/Screenshots`, `gio trash`, multi-select, wipe unpinned).

**Spec:** `/home/kunalsingh/Projects/dynamusic/docs/superpowers/specs/2026-12-19-unified-pill-design.md` (Milestone 3)

## Global Constraints
- Keep `wl-paste` + `cliphist` background watchers, DBs (`~/.cache/cliphist/text.db`, `image.db`), and pinned vaults (`~/.local/share/cliphist_text_pinned/*.txt`, `~/.local/share/cliphist_pinned/*.png`) untouched and 100% compatible (`txt_<sha1-12>.txt`, `img_<sha1-12>.png`).
- Zero `.unwrap()`, `.expect()`, or `unsafe` in production code.
- **Lazy-load & unload-on-close rule:** decode image thumbnails/previews only while Clipboard is open; clear all textures, previews, and list rows immediately on close or room switch.
- Back up `~/dotfiles/sway/.config/sway/config` before updating `Mod+C`/`Mod+V`, keeping old `clip-toggle` lines commented out. Use full path `~/.local/bin/dynamusic`.
- End with `cargo test --all-targets`, 1 fresh whole-branch review, live smoke test, and RAM check (`VmHWM` / `Pss + SwapPss`).

## Tasks
1. **`src/clipboard_backend.rs` (pure parsers + I/O helpers + tests):**
   - Parse `cliphist list` output for text and binary image entries (`id`, `preview`, `mime/type`, `dims`, `size`).
   - Read/list pinned vaults (`txt_*.txt`, `img_*.png`) preserving mtime ordering and first non-empty line preview.
   - SHA-1 12-char hex hash helper (reusing `sha1sum` or pure Rust — shelling out to `sha1sum` keeps zero new crates!).
   - Slug builder for `~/Notes/Note_YYYYMMDD_HHMMSS_<slug>.txt` matching `cliptext.sh`.
   - Actions: `decode_text`, `decode_image_bytes`, `copy_text`, `copy_image`, `pin_text`/`pin_image`, `delete_history`/`trash_pinned`, `wipe_history`, `save_notes` (single/discrete/combined), `save_image_to_screenshots`, `edit_text_in_l3afpad`, `edit_image_in_waytator`, `view_image_in_swayimg`, `run_ocr_tesseract`.
2. **`src/clipboard_view.rs` (GTK4 UI panel + lazy image previews + unload on close):**
   - Header: `Text` / `Images` mode toggle + `History` / `Pinned` toggle + `Wipe` (inline 2-click confirm, history only).
   - Search bar (text fuzzy filter via `fuzzy-matcher` / substring fallback; hidden or optional on images).
   - Split pane: left scrollable list with multi-select check toggles; right preview pane (wrapped text preview or native `gtk4::Picture` scaled preview).
   - Action bar: `Copy`, `Silent`, `Pin` (history) / `Trash` (pinned), `Edit`, `Save` (+ `OCR` / `View` on images), `Del`.
   - Keyboard shortcuts: `Up`/`Down`, `Enter` (copy + close), `Tab` (History/Pinned), `Escape` (close).
   - `set_open(bool, ClipMode)`: loads list lazily on open; **drops all rows, cached textures, and preview image immediately on close**.
3. **Wire into `src/ui.rs`, `src/style.css`, `src/main.rs`:**
   - Add `Clip` tab button in `room_tabs` (routing `Room::ClipboardText` / `Room::ClipboardImage`).
   - Make `#morph_box.expanded.clipboard-mode` comfortably sized (`720×440`, still smooth inside `Overlay` mode!).
   - Support aliases in `Room::from_name`: `"clip-text"` / `"clipboard_text"` and `"clip-image"` / `"clipboard_image"`.
4. **Fresh whole-branch review, fix pass, build/install, Sway `Mod+C`/`Mod+V` cutover, smoke test & RAM check.**
