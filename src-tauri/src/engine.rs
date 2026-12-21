// Liquid — a deliberately tiny browser in Rust.
//
// No Chromium/WebView inside: networking is ureq+rustls, HTML parsing is
// html5ever, layout is a small custom engine, rendering is a software
// framebuffer (winit + softbuffer + fontdue). One process, no tabs-per-
// process, no JavaScript, no image decoding: that's how the RAM stays low.
// The status bar shows the live working-set size so you can check.

use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};
use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const START_URL: &str = "about:liquid";

const START_HTML: &str = r#"<!doctype html>
<html><head><title>Liquid start</title>
<style>
 body { font-family: sans-serif; color: #14532d; margin: 40px; }
 h1 { font-size: 40px; }
 a { color: #166534; }
 .dim { color: #666; }
</style></head>
<body>
<h1>Liquid</h1>
<p>A browser with (almost) no RAM. No Chromium, no JavaScript engine,
no image decoding, one process. It renders plain HTML and CSS.</p>
<p class="dim">Type an address above and press Enter. Click a link to follow it.
Ctrl+L focuses the address bar, Ctrl+R reloads, Ctrl+= / Ctrl+- zoom.</p>
<ul>
 <li><a href="https://example.com">example.com</a></li>
 <li><a href="https://news.ycombinator.com">Hacker News</a></li>
 <li><a href="https://en.wikipedia.org/wiki/Rust_(programming_language)">Wikipedia: Rust</a></li>
 <li><a href="https://developer.mozilla.org/en-US/docs/Web/HTML">MDN: HTML</a></li>
</ul>
<p class="dim">JavaScript and images are not executed/decoded in this build —
that is the trade-off that keeps memory tiny.</p>
</body></html>"#;

// ---------------------------------------------------------------------------
// Live RAM readout (Windows working set via psapi, no extra dependency)
// ---------------------------------------------------------------------------
#[cfg(windows)]
pub fn working_set_mb() -> f64 {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_non_paged: usize,
        quota_non_paged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private_usage: usize,
    }
    #[link(name = "psapi")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    unsafe {
        let mut c = Counters {
            cb: std::mem::size_of::<Counters>() as u32,
            page_faults: 0,
            peak_ws: 0,
            ws: 0,
            quota_peak_paged: 0,
            quota_paged: 0,
            quota_peak_non_paged: 0,
            quota_non_paged: 0,
            pagefile: 0,
            peak_pagefile: 0,
            private_usage: 0,
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) != 0 && c.ws > 0 {
            return c.ws as f64 / (1024.0 * 1024.0);
        }
    }
    0.0
}
#[cfg(not(windows))]
pub fn working_set_mb() -> f64 {
    0.0
}

// ---------------------------------------------------------------------------
// Fonts (system fonts at runtime; nothing bundled, nothing downloaded)
// ---------------------------------------------------------------------------
pub struct Fonts {
    reg: fontdue::Font,
    bold: fontdue::Font,
    mono: fontdue::Font,
    glyphs: HashMap<(u8, char, u16), (fontdue::Metrics, Vec<u8>)>,
    widths: HashMap<(u8, u16, String), f32>,
}

fn load_font(candidates: &[&str]) -> Option<fontdue::Font> {
    for name in candidates {
        let path = format!(r"C:\Windows\Fonts\{}", name);
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(f) = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
                return Some(f);
            }
        }
    }
    None
}

impl Fonts {
    pub fn load() -> Option<Fonts> {
        let reg = load_font(&["arial.ttf", "segoeui.ttf"])?;
        let bold = load_font(&["arialbd.ttf", "segoeuib.ttf"]).unwrap_or_else(|| load_font(&["arial.ttf"]).unwrap());
        let mono = load_font(&["consola.ttf", "cour.ttf"]).unwrap_or_else(|| load_font(&["arial.ttf"]).unwrap());
        Some(Fonts {
            reg,
            bold,
            mono,
            glyphs: HashMap::new(),
            widths: HashMap::new(),
        })
    }
    fn font(&self, kind: u8) -> &fontdue::Font {
        match kind {
            1 => &self.bold,
            2 => &self.mono,
            _ => &self.reg,
        }
    }
    fn glyph(&mut self, kind: u8, ch: char, px: f32) -> &(fontdue::Metrics, Vec<u8>) {
        let pxu = px.round().clamp(1.0, 400.0) as u16;
        let key = (kind, ch, pxu);
        if !self.glyphs.contains_key(&key) && self.glyphs.len() > 6000 {
            self.glyphs.clear(); // hard cap: the cache must never eat the RAM we saved
        }
        let font = match kind {
            1 => &self.bold,
            2 => &self.mono,
            _ => &self.reg,
        };
        let raster = font.rasterize(ch, pxu as f32);
        // SAFETY of borrow: we return a ref into the cache; callers use it
        // immediately and only touch the pixel buffer meanwhile.
        self.glyphs.entry(key).or_insert(raster)
    }
    pub fn measure(&mut self, text: &str, kind: u8, px: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let pxu = px.round().clamp(1.0, 400.0) as u16;
        let key = (kind, pxu, text.to_string());
        if let Some(w) = self.widths.get(&key) {
            return *w;
        }
        let font = self.font(kind).clone_metrics_source();
        let w: f32 = text.chars().map(|c| font.metrics(c, pxu as f32).advance_width).sum();
        if self.widths.len() > 8000 {
            self.widths.clear();
        }
        self.widths.insert(key, w);
        w
    }
    fn ascent(&self, kind: u8, px: f32) -> f32 {
        self.font(kind)
            .horizontal_line_metrics(px)
            .map(|m| m.ascent)
            .unwrap_or(px * 0.85)
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        buf: &mut [u32],
        bw: usize,
        bh: usize,
        clip_top: i32,
        clip_bot: i32,
        x: f32,
        y_top: f32,
        text: &str,
        kind: u8,
        px: f32,
        fg: Rgb,
    ) {
        let baseline = y_top + self.ascent(kind, px);
        let mut cursor = x;
        for ch in text.chars() {
            if ch == '\n' || ch == '\r' {
                continue;
            }
            let (m, bmp) = self.glyph(kind, ch, px);
            let (m, bmp_len) = (*m, bmp.len());
            let bmp_ref = bmp;
            let left = (cursor + m.xmin as f32).round() as i32;
            let top = (baseline - m.ymin as f32 - m.height as f32).round() as i32;
            for row in 0..m.height {
                let dy = top + row as i32;
                if dy < clip_top || dy >= clip_bot || dy < 0 || dy as usize >= bh {
                    continue;
                }
                let row_base = (dy as usize) * bw;
                for col in 0..m.width {
                    let idx = row * m.width + col;
                    if idx >= bmp_len {
                        break;
                    }
                    let a = bmp_ref[idx] as u32;
                    if a == 0 {
                        continue;
                    }
                    let dx = left + col as i32;
                    if dx < 0 || dx as usize >= bw {
                        continue;
                    }
                    let dst = buf[row_base + dx as usize];
                    let blend = |f: u32, d: u32| ((f * a + d * (255 - a)) / 255) as u32;
                    let r = blend(fg.0 as u32, (dst >> 16) & 0xff);
                    let g = blend(fg.1 as u32, (dst >> 8) & 0xff);
                    let b = blend(fg.2 as u32, dst & 0xff);
                    buf[row_base + dx as usize] = (r << 16) | (g << 8) | b;
                }
            }
            cursor += m.advance_width;
        }
    }
}

// fontdue::Font isn't Clone; measure via metrics on a re-borrowed reference.
trait MetricsSource {
    fn clone_metrics_source(&self) -> &fontdue::Font;
}
impl MetricsSource for fontdue::Font {
    fn clone_metrics_source(&self) -> &fontdue::Font {
        self
    }
}

// ---------------------------------------------------------------------------
// Colours & tiny CSS
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);
impl Rgb {
    pub fn pack(self) -> u32 {
        ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | self.2 as u32
    }
}
const WHITE: Rgb = Rgb(255, 255, 255);
const INK: Rgb = Rgb(17, 17, 17);
const LINK_BLUE: Rgb = Rgb(0, 102, 204);

fn named_color(s: &str) -> Option<Rgb> {
    Some(match s {
        "black" => Rgb(0, 0, 0),
        "white" => Rgb(255, 255, 255),
        "red" => Rgb(255, 0, 0),
        "green" => Rgb(0, 128, 0),
        "blue" => Rgb(0, 0, 255),
        "gray" | "grey" => Rgb(128, 128, 128),
        "silver" => Rgb(192, 192, 192),
        "maroon" => Rgb(128, 0, 0),
        "olive" => Rgb(128, 128, 0),
        "lime" => Rgb(0, 255, 0),
        "aqua" | "cyan" => Rgb(0, 255, 255),
        "teal" => Rgb(0, 128, 128),
        "navy" => Rgb(0, 0, 128),
        "fuchsia" | "magenta" => Rgb(255, 0, 255),
        "purple" => Rgb(128, 0, 128),
        "yellow" => Rgb(255, 255, 0),
        "orange" => Rgb(255, 165, 0),
        "pink" => Rgb(255, 192, 203),
        "brown" => Rgb(165, 42, 42),
        "transparent" => return None,
        _ => return None,
    })
}

fn parse_color(raw: &str) -> Option<Rgb> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(c) = named_color(&s) {
        return Some(c);
    }
    // search for a colour token inside a longer value (e.g. "1px solid #333")
    for tok in s.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        if let Some(c) = named_color(tok) {
            return Some(c);
        }
        if tok.starts_with('#') {
            if let Some(c) = hex_color(tok) {
                return Some(c);
            }
        }
        if tok.starts_with("rgb") {
            if let Some(c) = rgb_func(tok) {
                return Some(c);
            }
        }
    }
    if s.starts_with('#') {
        return hex_color(&s);
    }
    if s.starts_with("rgb") {
        return rgb_func(&s);
    }
    None
}

fn hex_color(tok: &str) -> Option<Rgb> {
    let h = tok.trim_start_matches('#');
    let hv = |i: usize, n: usize| u32::from_str_radix(h.get(i..i + n)?, 16).ok();
    match h.len() {
        3 => Some(Rgb(
            (((hv(0, 1)? << 4) | hv(0, 1)?) & 0xff) as u8,
            (((hv(1, 1)? << 4) | hv(1, 1)?) & 0xff) as u8,
            (((hv(2, 1)? << 4) | hv(2, 1)?) & 0xff) as u8,
        )),
        6 | 8 => Some(Rgb(
            hv(0, 2)? as u8,
            hv(2, 2)? as u8,
            hv(4, 2)? as u8,
        )),
        _ => None,
    }
}

fn rgb_func(tok: &str) -> Option<Rgb> {
    let inner = tok.split('(').nth(1)?.split(')').next()?;
    let parts: Vec<&str> = inner.split(|c| c == ',' || c == '/').collect();
    if parts.len() < 3 {
        return None;
    }
    let mut v = [0u8; 3];
    for i in 0..3 {
        let p = parts[i].trim();
        v[i] = if let Some(pct) = p.strip_suffix('%') {
            (pct.parse::<f32>().ok()? * 255.0 / 100.0) as u8
        } else {
            p.parse::<u8>().ok()?
        };
    }
    Some(Rgb(v[0], v[1], v[2]))
}

fn parse_len(raw: &str, font_px: f32, root_px: f32) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    let s = s.strip_suffix("!important").map(|x| x.trim()).unwrap_or(&s);
    if s == "auto" || s == "none" || s.is_empty() {
        return Some(0.0);
    }
    if let Some(n) = s.strip_suffix("rem") {
        return n.trim().parse::<f32>().ok().map(|v| v * root_px);
    }
    if let Some(n) = s.strip_suffix("px") {
        return n.trim().parse::<f32>().ok();
    }
    if let Some(n) = s.strip_suffix("pt") {
        return n.trim().parse::<f32>().ok().map(|v| v * 96.0 / 72.0);
    }
    if let Some(n) = s.strip_suffix("em") {
        return n.trim().parse::<f32>().ok().map(|v| v * font_px);
    }
    if let Some(n) = s.strip_suffix('%') {
        return n.trim().parse::<f32>().ok().map(|v| v / 100.0 * font_px);
    }
    s.parse::<f32>().ok()
}

fn parse_font_size(raw: &str, parent_px: f32, root_px: f32) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    Some(match s.as_str() {
        "xx-small" => root_px * 0.55,
        "x-small" => root_px * 0.7,
        "small" => root_px * 0.82,
        "medium" => root_px,
        "large" => root_px * 1.2,
        "x-large" => root_px * 1.5,
        "xx-large" => root_px * 2.0,
        "larger" => parent_px * 1.2,
        "smaller" => parent_px * 0.83,
        _ => return parse_len(&s, parent_px, root_px).filter(|v| *v > 0.0),
    })
}

#[derive(Clone)]
struct CssRule {
    tag: Option<String>,
    classes: Vec<String>,
    id: Option<String>,
    spec: u32,
    order: usize,
    decls: Vec<(String, String)>,
}

/// Resolve `var(--name, fallback)` references, including nested ones.
fn substitute_vars(value: &str, vars: &HashMap<String, String>) -> String {
    let mut cur = value.to_string();
    for _ in 0..6 {
        let Some(start) = cur.find("var(") else { break };
        let bytes = cur.as_bytes();
        let mut depth = 0i32;
        let mut end = None;
        for (i, b) in bytes.iter().enumerate().skip(start + 4) {
            match *b as char {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        let inner = &cur[start + 4..end];
        let (name, fallback) = match inner.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inner.trim(), None),
        };
        let replacement = vars
            .get(name)
            .cloned()
            .or_else(|| fallback.map(|f| f.to_string()))
            .unwrap_or_default();
        cur = format!("{}{}{}", &cur[..start], replacement, &cur[end + 1..]);
    }
    cur
}

fn parse_css(text: &str) -> (Vec<CssRule>, HashMap<String, String>) {
    let mut no_comment = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(c2) = chars.next() {
                if c2 == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            no_comment.push(c);
        }
    }
    let mut rules = Vec::new();
    let mut order = 0usize;
    for chunk in no_comment.split('}') {
        let Some(open) = chunk.find('{') else { continue };
        let (sel_text, decl_text) = chunk.split_at(open);
        let decl_text = &decl_text[1..];
        let mut decls = Vec::new();
        for d in decl_text.split(';') {
            if let Some((k, v)) = d.split_once(':') {
                decls.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        if decls.is_empty() {
            continue;
        }
        for sel_raw in sel_text.split(',') {
            let sel = sel_raw.trim();
            if sel.is_empty() || sel.starts_with('@') {
                continue;
            }
            // crude: keep the last compound (div .x, ul > li a): take its tail
            let compound = sel
                .split(|c: char| c.is_whitespace() || c == '>' || c == '+' || c == '~')
                .filter(|t| !t.is_empty())
                .last()
                .unwrap_or(sel);
            let compound = compound.split(':').next().unwrap_or(compound);
            let compound = compound.split('[').next().unwrap_or(compound);
            let (tag, classes, id) = parse_compound(compound);
            let spec = (if id.is_some() { 100 } else { 0 })
                + 10 * classes.len() as u32
                + (if tag.is_some() { 1 } else { 0 });
            // require at least a tag/class/id filter, "*" alone matches none specifically
            rules.push(CssRule {
                tag,
                classes,
                id,
                spec,
                order,
                decls: decls.clone(),
            });
            order += 1;
        }
    }
    // Custom properties (CSS variables) are collected globally, then every
    // `var(--x)` reference is resolved. This is what modern sites style with.
    let mut vars: HashMap<String, String> = HashMap::new();
    for r in &rules {
        for (k, v) in &r.decls {
            if k.starts_with("--") {
                vars.insert(k.clone(), v.clone());
            }
        }
    }
    for r in &mut rules {
        for (_, v) in &mut r.decls {
            if v.contains("var(") {
                *v = substitute_vars(v, &vars);
            }
        }
    }
    (rules, vars)
}

fn parse_compound(s: &str) -> (Option<String>, Vec<String>, Option<String>) {
    let mut tag = None;
    let mut classes: Vec<String> = Vec::new();
    let mut id = None;
    let mut name = String::new();
    let mut mode = 0u8; // 0 tag, 1 class, 2 id
    let mut flush = |mode: &mut u8,
                     name: &mut String,
                     tag: &mut Option<String>,
                     classes: &mut Vec<String>,
                     id: &mut Option<String>| {
        if name.is_empty() {
            return;
        }
        match *mode {
            0 => {
                if name != "*" {
                    *tag = Some(name.to_ascii_lowercase());
                }
            }
            1 => classes.push(name.clone()),
            _ => {
                if id.is_none() {
                    *id = Some(name.clone());
                }
            }
        }
        name.clear();
    };
    for c in s.chars() {
        match c {
            '.' => {
                flush(&mut mode, &mut name, &mut tag, &mut classes, &mut id);
                mode = 1;
            }
            '#' => {
                flush(&mut mode, &mut name, &mut tag, &mut classes, &mut id);
                mode = 2;
            }
            _ => name.push(c),
        }
    }
    flush(&mut mode, &mut name, &mut tag, &mut classes, &mut id);
    (tag, classes, id)
}

fn parse_decls(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for d in text.split(';') {
        if let Some((k, v)) = d.split_once(':') {
            out.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Computed style
// ---------------------------------------------------------------------------
#[derive(Clone)]
struct Style {
    color: Rgb,
    bg: Option<Rgb>,
    font_px: f32,
    root_px: f32,
    bold: bool,
    mono: bool,
    underline: bool,
    align: u8, // 0 left 1 center 2 right
    tt: u8,    // text-transform: 0 none 1 upper 2 lower 3 capitalize
    display_none: bool,
    force_block: Option<bool>,
    mt: f32,
    mb: f32,
    ml: f32,
    mr: f32,
    pt: f32,
    pb: f32,
    pl: f32,
    pr: f32,
    lh_px: f32,
    lh_set: bool,
    width: Option<f32>,
    link: Option<String>,
}

impl Style {
    fn root(s: f32) -> Style {
        let font = 16.0 * s;
        Style {
            color: INK,
            bg: None,
            font_px: font,
            root_px: font,
            bold: false,
            mono: false,
            underline: false,
            align: 0,
            tt: 0,
            display_none: false,
            force_block: None,
            mt: 0.0,
            mb: 0.0,
            ml: 0.0,
            mr: 0.0,
            pt: 0.0,
            pb: 0.0,
            pl: 0.0,
            pr: 0.0,
            lh_px: font * 1.3,
            lh_set: false,
            width: None,
            link: None,
        }
    }
    fn kind(&self) -> u8 {
        if self.mono {
            2
        } else if self.bold {
            1
        } else {
            0
        }
    }
}

fn apply_decls(st: &mut Style, decls: &[(String, String)]) {
    for (prop, val) in decls {
        let v = val.trim().to_ascii_lowercase();
        match prop.as_str() {
            "color" => {
                if let Some(c) = parse_color(&v) {
                    st.color = c;
                }
            }
            "background" | "background-color" => {
                if v.contains("url(") && !v.starts_with('#') && named_color(&v).is_none() {
                    // image-only background: ignore (keeps RAM at zero)
                } else if let Some(c) = parse_color(&v) {
                    st.bg = Some(c);
                }
            }
            "font-size" => {
                if let Some(px) = parse_font_size(&v, st.font_px, st.root_px) {
                    st.font_px = px.clamp(4.0, 400.0);
                }
            }
            "font-weight" => {
                st.bold = matches!(v.as_str(), "bold" | "bolder" | "600" | "700" | "800" | "900");
                if matches!(v.as_str(), "normal" | "400" | "lighter" | "100" | "200" | "300" | "500") {
                    st.bold = false;
                } else if let Ok(n) = v.parse::<i32>() {
                    st.bold = n >= 600;
                }
            }
            "font-family" => {
                if v.contains("mono") || v.contains("consol") || v.contains("courier") || v.contains("menlo") {
                    st.mono = true;
                }
            }
            "font" => {
                // shorthand: find a size token
                for tok in v.split_whitespace() {
                    if let Some(px) = parse_font_size(tok.split('/').next().unwrap_or(tok), st.font_px, st.root_px) {
                        st.font_px = px.clamp(4.0, 400.0);
                    }
                }
                if v.contains("bold") {
                    st.bold = true;
                }
                if v.contains("mono") || v.contains("consol") || v.contains("courier") {
                    st.mono = true;
                }
            }
            "display" => match v.as_str() {
                "none" => st.display_none = true,
                "block" | "list-item" | "table" | "table-row" | "flex" | "grid" => st.force_block = Some(true),
                "inline" | "inline-block" => st.force_block = Some(false),
                _ => {}
            },
            "visibility" => {
                if v == "hidden" || v == "collapse" {
                    st.display_none = true;
                }
            }
            "text-align" => {
                st.align = match v.as_str() {
                    "center" => 1,
                    "right" | "end" => 2,
                    _ => 0,
                };
            }
            "text-transform" => {
                st.tt = match v.as_str() {
                    "uppercase" => 1,
                    "lowercase" => 2,
                    "capitalize" => 3,
                    _ => 0,
                };
            }
            "text-decoration" | "text-decoration-line" => {
                st.underline = v.contains("underline");
            }
            "line-height" => {
                if v == "normal" {
                    st.lh_set = false;
                } else if let Ok(m) = v.parse::<f32>() {
                    if m > 0.0 && m < 10.0 {
                        st.lh_px = st.font_px * m;
                        st.lh_set = true;
                    }
                } else if let Some(px) = parse_len(&v, st.font_px, st.root_px) {
                    st.lh_px = px;
                    st.lh_set = true;
                }
            }
            "width" | "max-width" => {
                if !v.ends_with('%') && v != "auto" && v != "none" {
                    if let Some(w) = parse_len(&v, st.font_px, st.root_px).filter(|w| *w > 0.0) {
                        st.width = Some(st.width.map_or(w, |old: f32| old.min(w)));
                    }
                }
            }
            "margin" | "padding" => {
                let parts: Vec<f32> = v
                    .split_whitespace()
                    .map(|t| parse_len(t, st.font_px, st.root_px).unwrap_or(0.0))
                    .collect();
                if !parts.is_empty() {
                    let (t, r, b, l) = match parts.len() {
                        1 => (parts[0], parts[0], parts[0], parts[0]),
                        2 => (parts[0], parts[1], parts[0], parts[1]),
                        3 => (parts[0], parts[1], parts[2], parts[1]),
                        _ => (parts[0], parts[1], parts[2], parts[3]),
                    };
                    if prop == "margin" {
                        st.mt = t; st.mr = r; st.mb = b; st.ml = l;
                    } else {
                        st.pt = t; st.pr = r; st.pb = b; st.pl = l;
                    }
                }
            }
            "margin-top" | "margin-bottom" | "margin-left" | "margin-right" => {
                let x = parse_len(&v, st.font_px, st.root_px).unwrap_or(0.0);
                match prop.as_str() {
                    "margin-top" => st.mt = x,
                    "margin-bottom" => st.mb = x,
                    "margin-left" => st.ml = x,
                    _ => st.mr = x,
                }
            }
            "padding-top" | "padding-bottom" | "padding-left" | "padding-right" => {
                let x = parse_len(&v, st.font_px, st.root_px).unwrap_or(0.0);
                match prop.as_str() {
                    "padding-top" => st.pt = x,
                    "padding-bottom" => st.pb = x,
                    "padding-left" => st.pl = x,
                    _ => st.pr = x,
                }
            }
            _ => {}
        }
    }
}

fn compute_style(
    tag: &str,
    attrs: &HashMap<String, String>,
    parent: &Style,
    rules: &[CssRule],
    elem_classes: &[String],
    elem_id: Option<&str>,
    vars: &HashMap<String, String>,
) -> Style {
    let mut st = parent.clone();
    st.bg = None;
    st.underline = false;
    st.display_none = false;
    st.force_block = None;
    st.width = None;
    st.link = None;
    st.mt = 0.0; st.mb = 0.0; st.ml = 0.0; st.mr = 0.0;
    st.pt = 0.0; st.pb = 0.0; st.pl = 0.0; st.pr = 0.0;
    st.lh_set = false;

    let rp = st.root_px;
    // UA stylesheet (1920s edition, rewritten in Rust)
    match tag {
        "h1" => { st.font_px = parent.font_px * 2.0; st.bold = true; st.mt = st.font_px * 0.67; st.mb = st.font_px * 0.67; }
        "h2" => { st.font_px = parent.font_px * 1.5; st.bold = true; st.mt = st.font_px * 0.75; st.mb = st.font_px * 0.75; }
        "h3" => { st.font_px = parent.font_px * 1.17; st.bold = true; st.mt = st.font_px * 0.8; st.mb = st.font_px * 0.8; }
        "h4" => { st.bold = true; st.mt = st.font_px; st.mb = st.font_px; }
        "h5" => { st.font_px = parent.font_px * 0.83; st.bold = true; st.mt = st.font_px * 1.2; st.mb = st.font_px * 1.2; }
        "h6" => { st.font_px = parent.font_px * 0.67; st.bold = true; st.mt = st.font_px * 1.3; st.mb = st.font_px * 1.3; }
        "p" | "dl" => { st.mt = st.font_px; st.mb = st.font_px; }
        "ul" | "ol" | "menu" => { st.mt = st.font_px; st.mb = st.font_px; st.pl = 40.0 * rp / 16.0; }
        "blockquote" | "figure" => { st.ml = 40.0 * rp / 16.0; st.mr = 40.0 * rp / 16.0; st.mt = st.font_px; st.mb = st.font_px; }
        "pre" => { st.mono = true; st.font_px = rp * 0.85; st.mt = st.font_px; st.mb = st.font_px; }
        "body" => { let m = 8.0 * rp / 16.0; st.mt = m; st.mb = m; st.ml = m; st.mr = m; }
        "a" => { st.color = LINK_BLUE; st.underline = true; }
        "b" | "strong" => st.bold = true,
        "code" | "kbd" | "samp" | "tt" => st.mono = true,
        "small" => st.font_px = parent.font_px * 0.8,
        "big" => st.font_px = parent.font_px * 1.2,
        "sub" | "sup" => st.font_px = parent.font_px * 0.7,
        "dt" => st.bold = true,
        "center" => st.align = 1,
        _ => {}
    }

    // author rules, low to high specificity
    let mut matched: Vec<&CssRule> = rules
        .iter()
        .filter(|r| {
            r.tag.as_deref().is_none_or(|t| t == tag)
                && r.classes.iter().all(|c| elem_classes.iter().any(|e| e == c))
                && r.id.as_deref().is_none_or(|i| Some(i) == elem_id)
        })
        .collect();
    matched.sort_by_key(|r| (r.spec, r.order));
    for r in matched {
        apply_decls(&mut st, &r.decls);
    }
    if let Some(inline) = attrs.get("style") {
        let decls: Vec<(String, String)> = parse_decls(inline)
            .into_iter()
            .map(|(k, v)| (k, substitute_vars(&v, vars)))
            .collect();
        apply_decls(&mut st, &decls);
    }
    if attrs.contains_key("hidden") {
        st.display_none = true;
    }
    if !st.lh_set {
        let mult = if tag == "pre" { 1.25 } else { 1.3 };
        st.lh_px = st.font_px * mult;
    }
    st
}

// ---------------------------------------------------------------------------
// DOM helpers
// ---------------------------------------------------------------------------
pub fn tag_of(node: &Handle) -> Option<String> {
    if let NodeData::Element { name, .. } = &node.data {
        Some(name.local.to_string())
    } else {
        None
    }
}

pub fn attrs_of(node: &Handle) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let NodeData::Element { attrs, .. } = &node.data {
        for a in attrs.borrow().iter() {
            map.insert(a.name.local.to_string(), a.value.to_string());
        }
    }
    map
}

fn class_id(attrs: &HashMap<String, String>) -> (Vec<String>, Option<String>) {
    let classes = attrs
        .get("class")
        .map(|c| c.split_whitespace().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    let id = attrs.get("id").cloned();
    (classes, id)
}

pub fn children_of(node: &Handle) -> Vec<Handle> {
    node.children.borrow().iter().cloned().collect()
}

pub fn text_of(node: &Handle) -> String {
    let mut out = String::new();
    fn walk(n: &Handle, out: &mut String) {
        match &n.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            _ => {
                for c in n.children.borrow().iter() {
                    walk(c, out);
                }
            }
        }
    }
    walk(node, &mut out);
    out
}

pub fn find_first(node: &Handle, tag: &str) -> Option<Handle> {
    if tag_of(node).as_deref() == Some(tag) {
        return Some(node.clone());
    }
    for c in node.children.borrow().iter() {
        if let Some(found) = find_first(c, tag) {
            return Some(found);
        }
    }
    None
}

fn collect_style_texts(node: &Handle, out: &mut String) {
    if tag_of(node).as_deref() == Some("style") {
        out.push_str(&text_of(node));
        out.push('\n');
        return;
    }
    for c in node.children.borrow().iter() {
        collect_style_texts(c, out);
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address" | "article" | "aside" | "blockquote" | "body" | "center" | "details" | "div" | "dl" | "dt" | "dd"
            | "fieldset" | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5"
            | "h6" | "header" | "hr" | "html" | "li" | "main" | "menu" | "nav" | "ol" | "p" | "pre"
            | "search" | "section" | "summary" | "table" | "tbody" | "thead" | "tfoot" | "tr" | "ul"
    )
}

fn skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "head" | "meta" | "link" | "base" | "title" | "noscript-src" | "iframe"
            | "object" | "embed" | "svg" | "math" | "video" | "audio" | "source" | "track" | "map"
            | "area" | "canvas" | "template" | "slot" | "wbr"
    )
}

// ---------------------------------------------------------------------------
// Layout: DOM -> flat draw commands + link rects (page coordinates)
// ---------------------------------------------------------------------------
#[derive(Clone)]
pub enum Cmd {
    Rect { x: f32, y: f32, w: f32, h: f32, c: Rgb },
    Img { x: f32, y: f32, w: f32, h: f32, src: String },
    Text { x: f32, y: f32, s: String, px: f32, kind: u8, c: Rgb, underline: bool, href: Option<String> },
}

#[derive(Clone)]
pub struct LinkRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    href: String,
}

pub struct Page {
    pub cmds: Vec<Cmd>,
    pub links: Vec<LinkRect>,
    pub height: f32,
    pub title: String,
}

#[derive(Clone)]
enum ItemKind {
    Word(String),
    Space,
    Br,
    Img { w: f32, h: f32, alt: String, src: Option<String> },
    Box { label: String },
}

#[derive(Clone)]
struct Item {
    kind: ItemKind,
    st: Style,
}

struct Ctx {
    rules: Vec<CssRule>,
    vars: HashMap<String, String>,
    base_url: String,
    scale: f32,
}

fn push_space(items: &mut Vec<Item>, st: &Style) {
    match items.last().map(|i| &i.kind) {
        Some(ItemKind::Word(_)) | Some(ItemKind::Img { .. }) | Some(ItemKind::Box { .. }) => {
            items.push(Item { kind: ItemKind::Space, st: st.clone() });
        }
        _ => {}
    }
}

fn collect_text_into(text: &str, st: &Style, items: &mut Vec<Item>) {
    let starts_ws = text.chars().next().is_some_and(|c| c.is_whitespace());
    if starts_ws {
        push_space(items, st);
    }
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            push_space(items, st);
        }
        items.push(Item {
            kind: ItemKind::Word(word.to_string()),
            st: st.clone(),
        });
    }
    let ends_ws = text.chars().last().is_some_and(|c| c.is_whitespace());
    if ends_ws {
        push_space(items, st);
    }
}

fn style_for(node: &Handle, parent: &Style, ctx: &Ctx) -> (String, HashMap<String, String>, Style) {
    let tag = tag_of(node).unwrap_or_default();
    let attrs = attrs_of(node);
    let (classes, id) = class_id(&attrs);
    let st = compute_style(&tag, &attrs, parent, &ctx.rules, &classes, id.as_deref(), &ctx.vars);
    (tag, attrs, st)
}

fn collect_inline(node: &Handle, parent_st: &Style, ctx: &Ctx, items: &mut Vec<Item>) {
    match &node.data {
        NodeData::Text { contents } => {
            let t = contents.borrow().to_string();
            collect_text_into(&t, parent_st, items);
        }
        NodeData::Element { .. } => {
            let (tag, attrs, mut st) = style_for(node, parent_st, ctx);
            if st.display_none || skip_tag(&tag) {
                return;
            }
            match tag.as_str() {
                "br" => items.push(Item { kind: ItemKind::Br, st }),
                "img" => {
                    let w = st
                        .width
                        .or_else(|| attrs.get("width").and_then(|v| v.trim().parse::<f32>().ok()))
                        .unwrap_or(140.0 * ctx.scale)
                        .max(8.0);
                    let h = attrs
                        .get("height")
                        .and_then(|v| v.trim().parse::<f32>().ok())
                        .unwrap_or((w * 0.7).min(220.0 * ctx.scale));
                    let alt = attrs.get("alt").cloned().unwrap_or_default();
                    let src = attrs
                        .get("src")
                        .and_then(|s| resolve_url(&ctx.base_url, s));
                    items.push(Item { kind: ItemKind::Img { w, h, alt, src }, st });
                }
                "input" => {
                    let ty = attrs.get("type").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
                    let label = attrs
                        .get("value")
                        .cloned()
                        .or_else(|| attrs.get("placeholder").cloned())
                        .unwrap_or_else(|| if ty == "submit" { "Submit".into() } else { String::new() });
                    items.push(Item { kind: ItemKind::Box { label }, st });
                }
                "button" => {
                    let mut label = text_of(node).split_whitespace().collect::<Vec<_>>().join(" ");
                    label.truncate(48);
                    items.push(Item { kind: ItemKind::Box { label }, st });
                }
                "textarea" => {
                    let label = attrs.get("placeholder").cloned().unwrap_or_default();
                    items.push(Item { kind: ItemKind::Box { label }, st });
                }
                "select" => {
                    let label = find_first(node, "option").map(|o| text_of(&o).trim().to_string()).unwrap_or_default();
                    items.push(Item { kind: ItemKind::Box { label }, st });
                }
                "a" => {
                    if let Some(href) = attrs.get("href") {
                        if let Some(resolved) = resolve_url(&ctx.base_url, href) {
                            st.link = Some(resolved);
                        }
                    }
                    for child in children_of(node) {
                        collect_inline(&child, &st, ctx, items);
                    }
                }
                "li" => {
                    // flattened table-cell style handled by caller; here just recurse
                    for child in children_of(node) {
                        collect_inline(&child, &st, ctx, items);
                    }
                }
                _ => {
                    for child in children_of(node) {
                        collect_inline(&child, &st, ctx, items);
                    }
                }
            }
        }
        _ => {}
    }
}

fn item_width(item: &Item, fonts: &mut Fonts) -> f32 {
    match &item.kind {
        ItemKind::Word(w) => fonts.measure(w, item.st.kind(), item.st.font_px),
        ItemKind::Space => fonts.measure(" ", item.st.kind(), item.st.font_px),
        ItemKind::Br => 0.0,
        ItemKind::Img { w, .. } => *w,
        ItemKind::Box { label } => {
            fonts.measure(label, item.st.kind(), item.st.font_px) + 20.0 * item.st.root_px / 16.0
        }
    }
}

fn split_long_word(word: &str, st: &Style, avail: f32, fonts: &mut Fonts) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for ch in word.chars() {
        let candidate = format!("{}{}", cur, ch);
        if !cur.is_empty() && fonts.measure(&candidate, st.kind(), st.font_px) > avail {
            chunks.push(cur);
            cur = ch.to_string();
        } else {
            cur = candidate;
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    if chunks.is_empty() {
        chunks.push(word.to_string());
    }
    chunks
}

#[allow(clippy::too_many_arguments)]
fn emit_line(
    line: &[(Item, f32)],
    x: f32,
    y: f32,
    avail_w: f32,
    align: u8,
    block_font_lh: f32,
    page: &mut Page,
) -> f32 {
    let line_w: f32 = line.iter().map(|(_, w)| *w).sum();
    let mut line_h = block_font_lh;
    for (item, _) in line {
        line_h = line_h.max(match &item.kind {
            ItemKind::Img { h, .. } => *h,
            _ => item.st.lh_px,
        });
    }
    let start_x = match align {
        1 => x + ((avail_w - line_w) / 2.0).max(0.0),
        2 => x + (avail_w - line_w).max(0.0),
        _ => x,
    };
    let mut cx = start_x;
    for (item, w) in line {
        match &item.kind {
            ItemKind::Word(word) => {
                let text_h = item.st.font_px;
                let ty = y + (line_h - text_h) / 2.0;
                if let Some(bg) = item.st.bg {
                    page.cmds.push(Cmd::Rect { x: cx, y: ty, w: *w, h: text_h, c: bg });
                }
                let word = match item.st.tt {
                    1 => word.to_uppercase(),
                    2 => word.to_lowercase(),
                    3 => word
                        .split(' ')
                        .map(|part| {
                            let mut cs = part.chars();
                            match cs.next() {
                                Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
                                None => String::new(),
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => word.clone(),
                };
                page.cmds.push(Cmd::Text {
                    x: cx,
                    y: ty,
                    s: word,
                    px: item.st.font_px,
                    kind: item.st.kind(),
                    c: item.st.color,
                    underline: item.st.underline || item.st.link.is_some(),
                    href: item.st.link.clone(),
                });
                if let Some(href) = &item.st.link {
                    page.links.push(LinkRect { x: cx, y: ty, w: *w, h: item.st.lh_px, href: href.clone() });
                }
                cx += w;
            }
            ItemKind::Img { w: iw, h, alt, src } => {
                let ty = y + (line_h - *h) / 2.0;
                if let Some(src) = src {
                    // The UI shell is a real webview, so it can show the image
                    // even though our engine never decodes pixels itself.
                    page.cmds.push(Cmd::Img {
                        x: cx,
                        y: ty,
                        w: *iw,
                        h: *h,
                        src: src.clone(),
                    });
                    if !alt.trim().is_empty() {
                        page.cmds.push(Cmd::Text {
                            x: cx + 4.0,
                            y: ty + 2.0,
                            s: alt.chars().take(24).collect(),
                            px: item.st.root_px * 0.8,
                            kind: 0,
                            c: Rgb(90, 90, 90),
                            underline: false,
                            href: None,
                        });
                    }
                } else {
                    page.cmds.push(Cmd::Rect { x: cx, y: ty, w: *iw, h: *h, c: Rgb(232, 232, 232) });
                    page.cmds.push(Cmd::Rect { x: cx, y: ty, w: *iw, h: 1.0, c: Rgb(150, 150, 150) });
                    page.cmds.push(Cmd::Rect { x: cx, y: ty + *h - 1.0, w: *iw, h: 1.0, c: Rgb(150, 150, 150) });
                    if !alt.trim().is_empty() {
                        page.cmds.push(Cmd::Text {
                            x: cx + 4.0,
                            y: ty + 2.0,
                            s: alt.chars().take(24).collect(),
                            px: item.st.root_px * 0.8,
                            kind: 0,
                            c: Rgb(90, 90, 90),
                            underline: false,
                            href: None,
                        });
                    }
                }
                cx += w;
            }
            ItemKind::Box { label } => {
                let bh = item.st.lh_px + 6.0 * item.st.root_px / 16.0;
                let ty = y + (line_h - bh) / 2.0;
                page.cmds.push(Cmd::Rect { x: cx, y: ty, w: *w, h: bh, c: Rgb(224, 224, 224) });
                page.cmds.push(Cmd::Rect { x: cx, y: ty, w: *w, h: 1.0, c: Rgb(120, 120, 120) });
                page.cmds.push(Cmd::Rect { x: cx, y: ty + bh - 1.0, w: *w, h: 1.0, c: Rgb(120, 120, 120) });
                page.cmds.push(Cmd::Rect { x: cx, y: ty, w: 1.0, h: bh, c: Rgb(120, 120, 120) });
                page.cmds.push(Cmd::Rect { x: cx + *w - 1.0, y: ty, w: 1.0, h: bh, c: Rgb(120, 120, 120) });
                if !label.is_empty() {
                    page.cmds.push(Cmd::Text {
                        x: cx + 10.0 * item.st.root_px / 16.0,
                        y: ty + 3.0 * item.st.root_px / 16.0,
                        s: label.clone(),
                        px: item.st.font_px,
                        kind: item.st.kind(),
                        c: item.st.color,
                        underline: false,
                        href: None,
                    });
                }
                cx += w;
            }
            ItemKind::Space | ItemKind::Br => cx += w,
        }
    }
    line_h
}

fn flush_items(
    items: &[Item],
    x: f32,
    y: f32,
    avail_w: f32,
    align: u8,
    block_st: &Style,
    page: &mut Page,
    fonts: &mut Fonts,
) -> f32 {
    if items.is_empty() {
        return 0.0;
    }
    let mut cy = y;
    let mut line: Vec<(Item, f32)> = Vec::new();
    let mut line_w = 0.0f32;
    let mut pending_space: Option<(Item, f32)> = None;

    let mut finish_line = |line: &mut Vec<(Item, f32)>, cy: &mut f32, page: &mut Page| {
        // trim trailing space
        while matches!(line.last().map(|(i, _)| &i.kind), Some(ItemKind::Space)) {
            line.pop();
        }
        *cy += emit_line(line, x, *cy, avail_w, align, block_st.lh_px, page);
        line.clear();
    };

    for item in items {
        match &item.kind {
            ItemKind::Br => {
                pending_space = None;
                finish_line(&mut line, &mut cy, page);
                line_w = 0.0;
            }
            ItemKind::Space => {
                if !line.is_empty() {
                    pending_space = Some((item.clone(), item_width(item, fonts)));
                }
            }
            _ => {
                let mut words: Vec<Item> = Vec::new();
                let mut widths: Vec<f32> = Vec::new();
                if let ItemKind::Word(w) = &item.kind {
                    let wdt = item_width(item, fonts);
                    if wdt > avail_w && avail_w > 40.0 {
                        for chunk in split_long_word(w, &item.st, avail_w, fonts) {
                            let ci = Item { kind: ItemKind::Word(chunk.clone()), st: item.st.clone() };
                            widths.push(fonts.measure(&chunk, item.st.kind(), item.st.font_px));
                            words.push(ci);
                        }
                    } else {
                        words.push(item.clone());
                        widths.push(wdt);
                    }
                } else {
                    words.push(item.clone());
                    widths.push(item_width(item, fonts));
                }
                for (wi, wdt) in words.iter().zip(widths.iter()) {
                    let extra = match &pending_space {
                        Some((_, sw)) if !line.is_empty() => *sw,
                        _ => 0.0,
                    };
                    if !line.is_empty() && line_w + extra + *wdt > avail_w {
                        pending_space = None;
                        finish_line(&mut line, &mut cy, page);
                        line_w = 0.0;
                        line.push((wi.clone(), *wdt));
                        line_w = *wdt;
                    } else {
                        if let Some(sp) = pending_space.take() {
                            if !line.is_empty() {
                                line.push(sp);
                                line_w += extra;
                            }
                        }
                        line.push((wi.clone(), *wdt));
                        line_w += *wdt;
                    }
                }
                pending_space = None;
            }
        }
    }
    if !line.is_empty() {
        finish_line(&mut line, &mut cy, page);
    }
    cy - y
}

fn layout_block(
    node: &Handle,
    parent_st: &Style,
    x: f32,
    y: f32,
    avail_w: f32,
    ctx: &Ctx,
    page: &mut Page,
    fonts: &mut Fonts,
    depth: usize,
) -> f32 {
    if depth > 60 {
        return 0.0;
    }
    let (tag, _attrs, st) = if matches!(&node.data, NodeData::Element { .. }) {
        let (t, a, s) = style_for(node, parent_st, ctx);
        (t, a, s)
    } else {
        (String::new(), HashMap::new(), parent_st.clone())
    };
    if st.display_none {
        return 0.0;
    }
    let content_x = x + st.ml + st.pl;
    let mut content_w = (avail_w - st.ml - st.mr - st.pl - st.pr).max(10.0);
    if let Some(w) = st.width {
        content_w = content_w.min(w);
    }
    let mut cur_y = y + st.mt + st.pt;
    let bg_index = page.cmds.len();

    if tag == "pre" {
        let text = text_of(node);
        for line in text.lines() {
            page.cmds.push(Cmd::Text {
                x: content_x,
                y: cur_y,
                s: line.to_string(),
                px: st.font_px,
                kind: 2,
                c: st.color,
                underline: false,
                href: None,
            });
            cur_y += st.lh_px;
        }
        if text.is_empty() {
            cur_y += st.lh_px;
        }
    } else if tag == "hr" {
        let h = (2.0 * st.root_px / 16.0).max(1.0);
        page.cmds.push(Cmd::Rect { x: content_x, y: cur_y + st.font_px * 0.3, w: content_w, h, c: Rgb(140, 140, 140) });
        cur_y += st.font_px * 0.6 + h;
    } else {
        let mut items: Vec<Item> = Vec::new();
        for child in children_of(node) {
            match &child.data {
                NodeData::Text { contents } => {
                    let t = contents.borrow().to_string();
                    collect_text_into(&t, &st, &mut items);
                }
                NodeData::Element { .. } => {
                    let ctag = tag_of(&child).unwrap_or_default();
                    if skip_tag(&ctag) {
                        continue;
                    }
                    if ctag == "li" && tag_of(node) != Some("li".to_string()) {
                        // handled generically below as a block; bullet added there
                        if !items.is_empty() {
                            cur_y += flush_items(&items, content_x, cur_y, content_w, st.align, &st, page, fonts);
                            items.clear();
                        }
                        cur_y += layout_block(&child, &st, content_x, cur_y, content_w, ctx, page, fonts, depth + 1);
                        continue;
                    }
                    // peek style only for display override
                    let (_, cattrs, cst) = style_for(&child, &st, ctx);
                    if cst.display_none {
                        continue;
                    }
                    let child_is_block = is_block_tag(&ctag) || cst.force_block == Some(true);
                    let is_cell = matches!(ctag.as_str(), "td" | "th");
                    if child_is_block && !is_cell {
                        if !items.is_empty() {
                            cur_y += flush_items(&items, content_x, cur_y, content_w, st.align, &st, page, fonts);
                            items.clear();
                        }
                        cur_y += layout_block(&child, &st, content_x, cur_y, content_w, ctx, page, fonts, depth + 1);
                    } else {
                        if is_cell {
                            let pad = 12.0 * st.root_px / 16.0;
                            items.push(Item {
                                kind: ItemKind::Space,
                                st: st.clone(),
                            });
                            let _ = pad;
                        }
                        collect_inline(&child, &st, ctx, &mut items);
                        if is_cell {
                            push_space(&mut items, &st);
                        }
                    }
                    let _ = cattrs;
                }
                _ => {}
            }
        }
        if tag == "li" {
            items.insert(
                0,
                Item {
                    kind: ItemKind::Word("•".to_string()),
                    st: st.clone(),
                },
            );
            items.insert(
                1,
                Item {
                    kind: ItemKind::Space,
                    st: st.clone(),
                },
            );
        }
        if !items.is_empty() {
            cur_y += flush_items(&items, content_x, cur_y, content_w, st.align, &st, page, fonts);
        }
    }

    let content_h = cur_y - (y + st.mt + st.pt);
    if let Some(bg) = st.bg {
        let rect = Cmd::Rect {
            x: x + st.ml,
            y: y + st.mt,
            w: (avail_w - st.ml - st.mr).max(0.0),
            h: st.pt + content_h + st.pb,
            c: bg,
        };
        page.cmds.insert(bg_index, rect);
    }
    st.mt + st.pt + content_h + st.pb + st.mb
}

pub fn layout_page(
    doc: &Handle,
    width: f32,
    scale: f32,
    base_url: &str,
    fonts: &mut Fonts,
    extra_css: &str,
) -> Page {
    let mut css_text = String::new();
    collect_style_texts(doc, &mut css_text);
    css_text.push('\n');
    css_text.push_str(extra_css);
    let (rules, vars) = parse_css(&css_text);
    let ctx = Ctx {
        rules,
        vars,
        base_url: base_url.to_string(),
        scale,
    };
    let title = find_first(doc, "title")
        .map(|t| text_of(&t).split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let mut page = Page {
        cmds: Vec::new(),
        links: Vec::new(),
        height: 0.0,
        title,
    };
    let root = Style::root(scale);
    let start = find_first(doc, "body")
        .or_else(|| find_first(doc, "html"))
        .unwrap_or_else(|| doc.clone());
    // The page canvas takes the body's background colour when it has one,
    // so dark sites don't render as black text on white.
    let body_bg = {
        let attrs = attrs_of(&start);
        let (classes, id) = class_id(&attrs);
        let tag = tag_of(&start).unwrap_or_default();
        compute_style(&tag, &attrs, &root, &ctx.rules, &classes, id.as_deref(), &ctx.vars).bg
    };
    let h = layout_block(&start, &root, 0.0, 0.0, width, &ctx, &mut page, fonts, 0);
    page.height = h.max(1.0);
    page.cmds.insert(
        0,
        Cmd::Rect { x: 0.0, y: 0.0, w: width, h: page.height, c: body_bg.unwrap_or(WHITE) },
    );
    page
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------
pub fn normalize_url(input: &str) -> String {
    let t = input.trim();
    if t == START_URL || t.eq_ignore_ascii_case("about:blank") {
        return START_URL.to_string();
    }
    if t.contains("://") {
        return t.to_string();
    }
    if let Some(rest) = t.strip_prefix("//") {
        return format!("https://{}", rest);
    }
    format!("https://{}", t)
}

pub fn origin_of(url: &str) -> String {
    if let Some(pos) = url.find("://") {
        let after = &url[pos + 3..];
        let end = after.find('/').map(|i| pos + 3 + i).unwrap_or(url.len());
        return url[..end].to_string();
    }
    url.to_string()
}

pub fn resolve_url(base: &str, href: &str) -> Option<String> {
    let h = href.trim();
    if h.is_empty() {
        return None;
    }
    let lower = h.to_ascii_lowercase();
    if lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("mailto:")
        || lower.starts_with("tel:") || h.starts_with('#')
    {
        return None;
    }
    if h.contains("://") {
        return Some(h.to_string());
    }
    if let Some(rest) = h.strip_prefix("//") {
        let scheme = base.split("://").next().unwrap_or("https");
        return Some(format!("{}://{}", scheme, rest));
    }
    let origin = origin_of(base);
    if let Some(path) = h.strip_prefix('/') {
        return Some(format!("{}/{}", origin, path));
    }
    if let Some(q) = h.strip_prefix('?') {
        let noq = base.split(['?', '#']).next().unwrap_or(base);
        return Some(format!("{}?{}", noq, q));
    }
    // relative to the directory of the current path
    let path_part = base.split(['?', '#']).next().unwrap_or(base);
    let dir_end = path_part.rfind('/').filter(|&i| i > origin.len());
    let dir = match dir_end {
        Some(i) => &path_part[..=i],
        None => return Some(format!("{}/{}", origin, h)),
    };
    Some(normalize_dots(&format!("{}{}", dir, h)))
}

fn normalize_dots(url: &str) -> String {
    let Some(sep) = url.find("://") else { return url.to_string() };
    let prefix = &url[..sep + 3];
    let rest = &url[sep + 3..];
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("{}{}/{}", prefix, host, parts.join("/"))
}

// ---------------------------------------------------------------------------
// Networking (blocking, in its own thread; result comes back as a user event)
// ---------------------------------------------------------------------------
fn sniff_charset(bytes: &[u8]) -> Option<String> {
    let head: String = bytes.iter().take(2048).map(|b| b.to_ascii_lowercase() as char).collect();
    let pos = head.find("charset")?;
    let after = &head[pos + 7..];
    let after = after.trim_start_matches(|c| c == '=' || c == ':' || c == ' ' || c == '"' || c == '\'');
    let tok: String = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if tok.is_empty() {
        None
    } else {
        Some(tok)
    }
}

pub fn decode_html(bytes: &[u8], content_type: Option<&str>) -> String {
    let mut label: Option<String> = None;
    if let Some(ct) = content_type {
        for part in ct.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("charset=") {
                label = Some(v.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
    }
    if label.is_none() {
        label = sniff_charset(bytes);
    }
    let enc = label
        .as_deref()
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    enc.decode(bytes).0.into_owned()
}

/// Returns (final_url, html).
pub fn fetch_url(url: &str) -> Result<(String, String), String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(10)
        .timeout(Duration::from_secs(20))
        .user_agent("Liquid/0.1 (Rust; no-JS; low-RAM)")
        .build();
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("HTTP {}", code),
        ureq::Error::Transport(t) => format!("Network error: {}", t.message().unwrap_or("connection failed")),
    })?;
    let final_url = resp.get_url().to_string();
    let ct = resp.header("content-type").map(|s| s.to_string());
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Read error: {}", e))?;
    let truncated = bytes.len() as u64 > MAX_BYTES;
    if truncated {
        bytes.truncate(MAX_BYTES as usize);
    }
    let mut html = decode_html(&bytes, ct.as_deref());
    if truncated {
        html.push_str("\n<!-- truncated at 5 MB to save RAM -->");
    }
    Ok((final_url, html))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn error_html(url: &str, msg: &str) -> String {
    format!(
        "<!doctype html><html><head><title>Load error</title></head><body>\
         <h1>Could not load page</h1><p>{}</p><p class=\"dim\" style=\"color:#666\">{}</p>\
         <p>Check the address and your connection, then press Ctrl+R.</p></body></html>",
        escape_html(msg),
        escape_html(url)
    )
}

pub fn parse_html(html: &str) -> Handle {
    use html5ever::tendril::stream::TendrilSink;
    let mut parser = html5ever::parse_document(RcDom::default(), Default::default()).from_utf8();
    parser.process(html.as_bytes().into());
    parser.finish().document
}

// ---------------------------------------------------------------------------
// Drawing helpers
// ---------------------------------------------------------------------------
fn fill_rect(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    clip_top: i32,
    clip_bot: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    c: Rgb,
) {
    let x0 = x.round() as i32;
    let y0 = y.round() as i32;
    let x1 = (x + w).round() as i32;
    let y1 = (y + h).round() as i32;
    let packed = c.pack();
    for yy in y0.max(clip_top).max(0)..y1.min(clip_bot).min(bh as i32) {
        let row = yy as usize * bw;
        for xx in x0.max(0)..x1.min(bw as i32) {
            buf[row + xx as usize] = packed;
        }
    }
}

fn draw_border(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    clip_top: i32,
    clip_bot: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    c: Rgb,
    t: f32,
) {
    fill_rect(buf, bw, bh, clip_top, clip_bot, x, y, w, t, c);
    fill_rect(buf, bw, bh, clip_top, clip_bot, x, y + h - t, w, t, c);
    fill_rect(buf, bw, bh, clip_top, clip_bot, x, y, t, h, c);
    fill_rect(buf, bw, bh, clip_top, clip_bot, x + w - t, y, t, h, c);
}

// ---------------------------------------------------------------------------
// App
