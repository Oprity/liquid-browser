mod crawl;
mod engine;
mod search;

use crawl::SearchIndex;
use engine::{fetch_url, layout_page, normalize_url, parse_html, working_set_mb, Cmd, Fonts, Rgb};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tauri::Manager;

fn index_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("no app data dir: {}", e))?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn index_state(dir: &Path) -> &'static Mutex<SearchIndex> {
    static INDEX: OnceLock<Mutex<SearchIndex>> = OnceLock::new();
    INDEX.get_or_init(|| Mutex::new(SearchIndex::load(dir)))
}

fn fonts() -> &'static Mutex<Option<Fonts>> {
    static FONTS: OnceLock<Mutex<Option<Fonts>>> = OnceLock::new();
    FONTS.get_or_init(|| Mutex::new(Fonts::load()))
}

fn css(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum CmdOut {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: String,
    },
    Img {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        src: String,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        px: f32,
        kind: u8,
        color: String,
        underline: bool,
        href: Option<String>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PageData {
    title: String,
    height: f32,
    final_url: String,
    cmds: Vec<CmdOut>,
}

/// Fetch + parse + lay out a page with the Rust engine (no Chromium, no JS).
/// Returns flat draw commands the React UI renders as positioned elements.
/// Runs off the UI thread so a slow site can never freeze the window.
#[tauri::command]
async fn navigate(url: String, width: f64, zoom: f64) -> Result<PageData, String> {
    tauri::async_runtime::spawn_blocking(move || navigate_sync(url, width, zoom))
        .await
        .map_err(|e| format!("navigate task failed: {}", e))?
}

fn collect_stylesheets(node: &markup5ever_rcdom::Handle, base: &str, out: &mut Vec<String>) {
    if engine::tag_of(node).as_deref() == Some("link") {
        let attrs = engine::attrs_of(node);
        let rel = attrs.get("rel").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        let media = attrs.get("media").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        if rel.split_whitespace().any(|r| r == "stylesheet") && !media.contains("print") {
            if let Some(href) = attrs.get("href") {
                if let Some(u) = engine::resolve_url(base, href) {
                    if !out.contains(&u) {
                        out.push(u);
                    }
                }
            }
        }
    }
    for child in engine::children_of(node) {
        collect_stylesheets(&child, base, out);
    }
}

/// Liquid's own skin, injected when a Google page is rendered.
const GOOGLE_SKIN: &str = r#"
body { margin: 24px auto; max-width: 760px; font-family: sans-serif; }
#searchform, #gb, #top_nav, #fbar, .sfbg, .appbar, .MUFPAc, .hdtb-mitem { display: none; }
a { color: #0ea5e9; text-decoration: none; }
a:hover { text-decoration: underline; }
.g, .MjjYud { margin: 14px 0; padding-bottom: 10px; }
h3 { font-size: 20px; margin: 4px 0; }
cite, .tjvcx { color: #10b981; }
"#;

fn navigate_sync(url: String, width: f64, zoom: f64) -> Result<PageData, String> {
    let url = normalize_url(&url);
    if url == "about:blank" {
        return Ok(PageData {
            title: String::new(),
            height: 300.0,
            final_url: url,
            cmds: Vec::new(),
        });
    }
    let (final_url, html) = fetch_url(&url)?;
    let doc = parse_html(&html);
    let w = (width as f32).clamp(240.0, 4000.0);
    let z = (zoom as f32).clamp(0.5, 2.5);

    // Real pages keep most of their looks in external stylesheets; fetch a
    // few of them so pages aren't rendered unstyled.
    let mut sheet_urls = Vec::new();
    collect_stylesheets(&doc, &final_url, &mut sheet_urls);
    let mut extra_css = String::new();
    for sheet in sheet_urls.into_iter().take(8) {
        if extra_css.len() > 1024 * 1024 {
            break;
        }
        if let Ok((_, css_text)) = fetch_url(&sheet) {
            extra_css.push_str(&css_text);
            extra_css.push('\n');
        }
    }
    if final_url.contains("google.") {
        extra_css.push_str(GOOGLE_SKIN);
    }

    let mut guard = fonts().lock().map_err(|_| "font lock poisoned".to_string())?;
    let fonts = guard
        .as_mut()
        .ok_or_else(|| "No usable system font found".to_string())?;
    let page = layout_page(&doc, w, z, &final_url, fonts, &extra_css);

    // Coalesce neighbouring word boxes into single text runs so the UI
    // doesn't create thousands of DOM nodes.
    let mut out: Vec<CmdOut> = Vec::with_capacity(page.cmds.len());
    for cmd in &page.cmds {
        match cmd {
            Cmd::Rect { x, y, w, h, c } => out.push(CmdOut::Rect {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                color: css(*c),
            }),
            Cmd::Img { x, y, w, h, src } => out.push(CmdOut::Img {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                src: src.clone(),
            }),
            Cmd::Text { x, y, s, px, kind, c, underline, href } => {
                let mut merged = false;
                if let Some(CmdOut::Text {
                    x: px0,
                    y: py0,
                    text: ptext,
                    px: ppx,
                    kind: pk,
                    color: pcolor,
                    underline: pu,
                    href: phref,
                }) = out.last_mut()
                {
                    if (*py0 - *y).abs() < 0.6
                        && *ppx == *px
                        && *pk == *kind
                        && *pcolor == css(*c)
                        && *pu == *underline
                        && phref == href
                    {
                        let prev_w = fonts.measure(ptext, *kind, *px);
                        let gap = *x - (*px0 + prev_w);
                        let space_w = fonts.measure(" ", *kind, *px);
                        if gap > -2.0 && gap < space_w * 2.2 {
                            if gap > space_w * 0.4 {
                                ptext.push(' ');
                            }
                            ptext.push_str(s);
                            merged = true;
                        }
                    }
                }
                if !merged {
                    out.push(CmdOut::Text {
                        x: *x,
                        y: *y,
                        text: s.clone(),
                        px: *px,
                        kind: *kind,
                        color: css(*c),
                        underline: *underline,
                        href: href.clone(),
                    });
                }
            }
        }
    }

    Ok(PageData {
        title: page.title,
        height: page.height,
        final_url,
        cmds: out,
    })
}

/// Custom Liquid Search: our own crawled index first, then live indexes,
/// plus a boost for pages in the local browsing history.
#[tauri::command]
async fn search(
    app: tauri::AppHandle,
    query: String,
    local: Vec<search::LocalItem>,
) -> Result<search::SearchResponse, String> {
    if query.trim().is_empty() {
        return Err("Empty query".to_string());
    }
    let dir = index_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut resp = search::search(&query, local, None, None);
        let (hits, docs) = {
            let idx = index_state(&dir)
                .lock()
                .map_err(|_| "index lock poisoned".to_string())?;
            (idx.search(&query, 8), idx.docs.len())
        };
        resp.index_docs = docs;
        if !hits.is_empty() {
            resp.sources_ok.insert(0, "Liquid Index".to_string());
        }
        for (i, hit) in hits.into_iter().enumerate() {
            let pos = i.min(resp.results.len());
            resp.results.insert(
                pos,
                search::SearchResult {
                    title: hit.title,
                    url: hit.url,
                    snippet: hit.snippet,
                    source: "Liquid Index".to_string(),
                    score: 6.0 - i as f32 * 0.1,
                },
            );
        }
        Ok(resp)
    })
    .await
    .map_err(|e| format!("search task failed: {}", e))?
}

#[derive(Serialize)]
struct IndexStats {
    docs: usize,
    terms: usize,
}

/// Crawl a site (same host, robots.txt-respecting, throttled) into our index.
#[tauri::command]
async fn crawl_site(
    app: tauri::AppHandle,
    url: String,
    max_pages: usize,
    max_depth: usize,
) -> Result<crawl::CrawlReport, String> {
    let dir = index_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut idx = index_state(&dir)
            .lock()
            .map_err(|_| "index lock poisoned".to_string())?;
        let report = crawl::crawl(&url, max_pages, max_depth, &mut idx)?;
        idx.save(&dir);
        Ok(report)
    })
    .await
    .map_err(|e| format!("crawl task failed: {}", e))?
}

#[tauri::command]
async fn index_stats(app: tauri::AppHandle) -> Result<IndexStats, String> {
    let dir = index_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let idx = index_state(&dir)
            .lock()
            .map_err(|_| "index lock poisoned".to_string())?;
        let (docs, terms) = idx.stats();
        Ok(IndexStats { docs, terms })
    })
    .await
    .map_err(|e| format!("stats task failed: {}", e))?
}

#[tauri::command]
async fn clear_index(app: tauri::AppHandle) -> Result<IndexStats, String> {
    let dir = index_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut idx = index_state(&dir)
            .lock()
            .map_err(|_| "index lock poisoned".to_string())?;
        idx.clear();
        idx.save(&dir);
        let (docs, terms) = idx.stats();
        Ok(IndexStats { docs, terms })
    })
    .await
    .map_err(|e| format!("clear task failed: {}", e))?
}

/// Compatibility view: open a JS-heavy page in a separate window backed by
/// the system WebView (which runs JavaScript), while the main window keeps
/// Liquid's own lightweight engine for normal pages.
#[tauri::command]
async fn open_compat_window(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let url = normalize_url(&url);
    if !url.starts_with("http") {
        return Err(format!("Not a web address: {}", url));
    }
    let mut n = 1usize;
    while app.get_webview_window(&format!("compat-{}", n)).is_some() {
        n += 1;
    }
    let parsed = url
        .parse()
        .map_err(|e| format!("Invalid address: {}", e))?;
    tauri::WebviewWindowBuilder::new(
        &app,
        format!("compat-{}", n),
        tauri::WebviewUrl::External(parsed),
    )
    .title(format!("Liquid Compatibility View — {}", url))
    .inner_size(1200.0, 800.0)
    .build()
    .map_err(|e| format!("Could not open window: {}", e))?;
    Ok(())
}

/// Image results for the Images tab (Openverse + Wikimedia Commons).
#[tauri::command]
async fn search_images(query: String) -> Result<search::ImageResponse, String> {
    if query.trim().is_empty() {
        return Err("Empty query".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || search::search_images(&query))
        .await
        .map_err(|e| format!("image search task failed: {}", e))
}

/// Live working-set size in MB, shown in the status bar.
#[tauri::command]
fn get_ram() -> f64 {
    working_set_mb()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            navigate,
            search,
            search_images,
            open_compat_window,
            crawl_site,
            index_stats,
            clear_index,
            get_ram
        ])
        .run(tauri::generate_context!())
        .expect("error while running Liquid");
}
