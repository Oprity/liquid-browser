mod engine;
mod search;

use engine::{fetch_url, layout_page, normalize_url, parse_html, working_set_mb, Cmd, Fonts, Rgb};
use serde::Serialize;
use std::sync::{Mutex, OnceLock};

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

    let mut guard = fonts().lock().map_err(|_| "font lock poisoned".to_string())?;
    let fonts = guard
        .as_mut()
        .ok_or_else(|| "No usable system font found".to_string())?;
    let page = layout_page(&doc, w, z, &final_url, fonts);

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

/// Custom Liquid Search: live multi-index aggregation + local history boost.
/// Google is queried through its official API when a key/CX is configured.
#[tauri::command]
async fn search(
    query: String,
    local: Vec<search::LocalItem>,
    google_key: Option<String>,
    google_cx: Option<String>,
) -> Result<search::SearchResponse, String> {
    if query.trim().is_empty() {
        return Err("Empty query".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        search::search(&query, local, google_key.as_deref(), google_cx.as_deref())
    })
    .await
    .map_err(|e| format!("search task failed: {}", e))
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
        .invoke_handler(tauri::generate_handler![navigate, search, search_images, get_ram])
        .run(tauri::generate_context!())
        .expect("error while running Liquid");
}
