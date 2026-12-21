# Liquid

A low-RAM desktop browser built in Rust with a React + Tailwind shell.

- **No Chromium in the page engine** — pages are fetched with `ureq` (rustls), parsed with `html5ever`, laid out by a small custom engine, and returned to the UI as flat draw commands. No JavaScript execution, no image decoding.
- **Custom search engine** — Liquid Search aggregates live indexes, de-duplicates and re-ranks results with its own scoring, and boosts pages from your on-device history. Google results are used when the official Custom Search API is configured (`LIQUID_GOOGLE_KEY` + `LIQUID_GOOGLE_CX`); DuckDuckGo is the always-on fallback.
- **Custom title bar** with a frameless window, tabs, omnibox with suggestions, bookmarks, history sidebar, zoom, and a live RAM readout.

## Layout

```
src/                    React + Tailwind UI (Vite)
src-tauri/src/engine.rs  Fetch → parse → CSS → layout → draw commands
src-tauri/src/search.rs  Liquid Search (multi-index aggregation + ranking)
src-tauri/src/lib.rs    Tauri commands: navigate, search, get_ram
```

## Run

```powershell
npm install
npm run tauri:dev     # development
npm run tauri:build   # release build
```

Rust tests (search engine, live query):

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --lib
```
