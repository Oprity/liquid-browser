# Liquid

A low-RAM desktop browser built in Rust with a React + Tailwind shell.

- **No Chromium in the page engine** — pages are fetched with `ureq` (rustls), parsed with `html5ever`, laid out by a small custom engine, and returned to the UI as flat draw commands. No JavaScript execution, no image decoding.
- **Compatibility view** — JS-only sites (YouTube, LinkedIn…) can be opened in a separate window backed by the system WebView with a single click; the main browsing window stays on Liquid's lightweight engine.
- **Our own search engine** — Liquid Index is a polite same-origin crawler feeding an inverted index with BM25 ranking, persisted on disk. Crawl any site from the gear menu and it is searched first, entirely on-device. Liquid Search then merges live indexes (DuckDuckGo, Bing, Google when an API key is set) with its own ranking and boosts pages from your history.
- **Custom title bar** with a frameless window, tabs, omnibox with suggestions, bookmarks, history sidebar, zoom, and a live RAM readout.

## Layout

```
src/                    React + Tailwind UI (Vite)
src-tauri/src/engine.rs  Fetch → parse → CSS → layout → draw commands
src-tauri/src/crawl.rs   Liquid Index: crawler + inverted index + BM25
src-tauri/src/search.rs  Liquid Search (multi-index aggregation + ranking)
src-tauri/src/lib.rs    Tauri commands: navigate, search, search_images, crawl_site, index_stats, clear_index, get_ram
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
