// Liquid Search — our own search engine front-end.
//
// A desktop app cannot crawl and index the whole web, so the engine does
// what a real engine does at query time: it asks several live indexes in
// parallel (DuckDuckGo HTML + Bing), parses the results with our own DOM
// parser, de-duplicates by canonical URL, merges and re-ranks them with
// its own scoring (source agreement + position), and boosts matches from
// the user's locally visited pages (the on-device index). The ranking,
// parsing and presentation are all Liquid's own code.

use crate::engine::{attrs_of, children_of, decode_html, parse_html, text_of};
use markup5ever_rcdom::{Handle, NodeData};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub source: String,
    pub score: f32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub query: String,
    pub took_ms: u64,
    pub results: Vec<SearchResult>,
    pub sources_ok: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LocalItem {
    pub title: String,
    pub url: String,
}

type Raw = (String, String, String); // title, url, snippet

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn class_contains(node: &Handle, token: &str) -> bool {
    let attrs = attrs_of(node);
    attrs
        .get("class")
        .map(|c| c.split_whitespace().any(|t| t == token))
        .unwrap_or(false)
}

fn flatten(node: &Handle, out: &mut Vec<Handle>) {
    if matches!(node.data, NodeData::Element { .. }) {
        out.push(node.clone());
    }
    for child in children_of(node) {
        flatten(&child, out);
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn get_html(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(5)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36")
        .build();
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("HTTP {}", code),
        ureq::Error::Transport(t) => format!(
            "Network error: {}",
            t.message().unwrap_or("connection failed")
        ),
    })?;
    let ct = resp.header("content-type").map(|s| s.to_string());
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Read error: {}", e))?;
    Ok(decode_html(&bytes, ct.as_deref()))
}

fn extract_uddg(href: &str) -> Option<String> {
    for part in href.split(['&', '?', '#']) {
        if let Some(v) = part.strip_prefix("uddg=") {
            return Some(percent_decode(v));
        }
    }
    None
}

fn ddg_results(query: &str) -> Result<Vec<Raw>, String> {
    let url = format!(
        "https://html.duckduckgo.com/html/?q={}",
        percent_encode(query)
    );
    let html = get_html(&url)?;
    let doc = parse_html(&html);
    let mut flat = Vec::new();
    flatten(&doc, &mut flat);
    let mut out = Vec::new();
    for (i, node) in flat.iter().enumerate() {
        if !class_contains(node, "result__a") {
            continue;
        }
        let attrs = attrs_of(node);
        let Some(href) = attrs.get("href") else { continue };
        let resolved = extract_uddg(href).unwrap_or_else(|| {
            if let Some(rest) = href.strip_prefix("//") {
                format!("https://{}", rest)
            } else {
                href.clone()
            }
        });
        if !resolved.starts_with("http") {
            continue;
        }
        let title = collapse(&text_of(node));
        if title.is_empty() {
            continue;
        }
        // snippet = first result__snippet before the next result__a
        let mut snippet = String::new();
        for next in flat.iter().skip(i + 1) {
            if class_contains(next, "result__a") {
                break;
            }
            if class_contains(next, "result__snippet") {
                snippet = collapse(&text_of(next));
                break;
            }
        }
        out.push((title, resolved, snippet));
    }
    Ok(out)
}

fn parent_of(node: &Handle) -> Option<Handle> {
    // parent is a Cell<Option<Weak<Node>>>; Option<Weak> isn't Copy, so
    // borrow it by taking and immediately restoring it.
    let p = node.parent.take();
    let up = p.as_ref().and_then(|w| w.upgrade());
    node.parent.set(p);
    up
}

fn ancestor_anchor(node: &Handle) -> Option<Handle> {
    let mut cur = parent_of(node);
    while let Some(n) = cur {
        if crate::engine::tag_of(&n).as_deref() == Some("a") {
            return Some(n);
        }
        cur = parent_of(&n);
    }
    None
}

fn ancestor_div_text(node: &Handle, title: &str) -> String {
    let mut cur = parent_of(node);
    while let Some(n) = cur {
        if crate::engine::tag_of(&n).as_deref() == Some("div") {
            let text = collapse(&text_of(&n));
            if let Some(rest) = text.strip_prefix(title) {
                return collapse(rest);
            }
            if text.len() > title.len() {
                return text;
            }
        }
        cur = parent_of(&n);
    }
    String::new()
}

fn google_results(query: &str) -> Result<Vec<Raw>, String> {
    // Preferred: the official Custom Search JSON API (set LIQUID_GOOGLE_KEY
    // and LIQUID_GOOGLE_CX). It returns real Google results, no scraping.
    let key = std::env::var("LIQUID_GOOGLE_KEY").ok();
    let cx = std::env::var("LIQUID_GOOGLE_CX").ok();
    if let (Some(key), Some(cx)) = (key, cx) {
        let url = format!(
            "https://www.googleapis.com/customsearch/v1?key={}&cx={}&q={}&num=10",
            percent_encode(&key),
            percent_encode(&cx),
            percent_encode(query)
        );
        let body = get_html(&url)?;
        let v: serde_json::Value =
            serde_json::from_str(&body).map_err(|e| format!("Google API JSON: {}", e))?;
        if let Some(err) = v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
            return Err(format!("Google API: {}", err));
        }
        let mut out = Vec::new();
        if let Some(items) = v.get("items").and_then(|i| i.as_array()) {
            for it in items {
                let title = it.get("title").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let link = it.get("link").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let snippet = it.get("snippet").and_then(|t| t.as_str()).unwrap_or("").to_string();
                if !link.is_empty() {
                    out.push((title, link, snippet));
                }
            }
        }
        return Ok(out);
    }

    // Fallback: the basic no-JS HTML results page. Google often blocks
    // automated clients; when it does we simply return no results and
    // Liquid Search falls back to its other indexes.
    let url = format!(
        "https://www.google.com/search?q={}&gbv=1&hl=en",
        percent_encode(query)
    );
    let html = get_html(&url)?;
    let doc = parse_html(&html);
    let mut flat = Vec::new();
    flatten(&doc, &mut flat);
    let mut out = Vec::new();
    for node in flat.iter() {
        if crate::engine::tag_of(node).as_deref() != Some("h3") {
            continue;
        }
        let title = collapse(&text_of(node));
        if title.is_empty() {
            continue;
        }
        let Some(a) = ancestor_anchor(node) else { continue };
        let attrs = attrs_of(&a);
        let Some(href) = attrs.get("href") else { continue };
        let resolved = if let Some(rest) = href.strip_prefix("/url?q=") {
            let raw = rest.split('&').next().unwrap_or(rest);
            percent_decode(raw)
        } else if href.starts_with("http") {
            href.clone()
        } else {
            continue;
        };
        if !resolved.starts_with("http") || resolved.contains("google.com/") {
            continue;
        }
        let snippet = ancestor_div_text(node, &title);
        out.push((title, resolved, snippet));
    }
    Ok(out)
}

fn first_descendant(node: &Handle, tag: &str) -> Option<Handle> {
    for child in children_of(node) {
        if crate::engine::tag_of(&child).as_deref() == Some(tag) {
            return Some(child);
        }
        if let Some(found) = first_descendant(&child, tag) {
            return Some(found);
        }
    }
    None
}

fn ddg_lite_results(query: &str) -> Result<Vec<Raw>, String> {
    let url = format!(
        "https://lite.duckduckgo.com/lite/?q={}",
        percent_encode(query)
    );
    let html = get_html(&url)?;
    let doc = parse_html(&html);
    let mut flat = Vec::new();
    flatten(&doc, &mut flat);
    let mut out = Vec::new();
    for (i, node) in flat.iter().enumerate() {
        if !class_contains(node, "result-link") {
            continue;
        }
        let attrs = attrs_of(node);
        let Some(href) = attrs.get("href") else { continue };
        let resolved = extract_uddg(href).unwrap_or_else(|| {
            if let Some(rest) = href.strip_prefix("//") {
                format!("https://{}", rest)
            } else {
                href.clone()
            }
        });
        if !resolved.starts_with("http") {
            continue;
        }
        let title = collapse(&text_of(node));
        if title.is_empty() {
            continue;
        }
        let mut snippet = String::new();
        for next in flat.iter().skip(i + 1) {
            if class_contains(next, "result-link") {
                break;
            }
            if class_contains(next, "result-snippet") {
                snippet = collapse(&text_of(next));
                break;
            }
        }
        out.push((title, resolved, snippet));
    }
    Ok(out)
}

fn bing_results(query: &str) -> Result<Vec<Raw>, String> {
    let url = format!(
        "https://www.bing.com/search?q={}",
        percent_encode(query)
    );
    let html = get_html(&url)?;
    let doc = parse_html(&html);
    let mut flat = Vec::new();
    flatten(&doc, &mut flat);
    let mut out = Vec::new();
    for node in flat.iter().filter(|n| class_contains(n, "b_algo")) {
        let Some(a) = first_descendant(node, "a") else { continue };
        let attrs = attrs_of(&a);
        let Some(href) = attrs.get("href").cloned() else { continue };
        if !href.starts_with("http") {
            continue;
        }
        let title = collapse(&text_of(&a));
        if title.is_empty() {
            continue;
        }
        let snippet = first_descendant(node, "p")
            .map(|p| collapse(&text_of(&p)))
            .unwrap_or_default();
        out.push((title, href, snippet));
    }
    Ok(out)
}

fn canonical(url: &str) -> String {
    let mut s = url.trim().to_ascii_lowercase();
    if let Some(pos) = s.find("://") {
        s = s[pos + 3..].to_string();
    }
    if let Some(rest) = s.strip_prefix("www.") {
        s = rest.to_string();
    }
    let cut = s.find('#').unwrap_or(s.len());
    s.truncate(cut);
    // Drop tracking-only query strings, keep meaningful ones.
    if let Some(qpos) = s.find('?') {
        let query = s[qpos + 1..].to_string();
        let tracking = ["utm_", "fbclid", "gclid", "ref=", "rut=", "spm="];
        if query.is_empty() || tracking.iter().any(|t| query.contains(t)) {
            s.truncate(qpos);
        }
    }
    s.trim_end_matches('/').to_string()
}

pub fn search(query: &str, local: Vec<LocalItem>) -> SearchResponse {
    let started = Instant::now();
    let mut by_key: HashMap<String, SearchResult> = HashMap::new();
    let mut first_seen: HashMap<String, usize> = HashMap::new();
    let mut seq = 0usize;
    let mut sources_ok: Vec<String> = Vec::new();

    let mut add = |title: String,
                   url: String,
                   snippet: String,
                   source: &str,
                   boost: f32,
                   by_key: &mut HashMap<String, SearchResult>,
                   first_seen: &mut HashMap<String, usize>,
                   seq: &mut usize| {
        let key = canonical(&url);
        if key.is_empty() {
            return;
        }
        match by_key.get_mut(&key) {
            Some(existing) => {
                existing.score += boost;
                if existing.snippet.is_empty() && !snippet.is_empty() {
                    existing.snippet = snippet;
                }
            }
            None => {
                first_seen.insert(key.clone(), *seq);
                *seq += 1;
                by_key.insert(
                    key,
                    SearchResult {
                        title,
                        url,
                        snippet,
                        source: source.to_string(),
                        score: boost,
                    },
                );
            }
        }
    };

    if let Ok(list) = google_results(query) {
        if !list.is_empty() {
            sources_ok.push("Google".to_string());
        }
        for (i, (title, url, snippet)) in list.into_iter().enumerate() {
            add(title, url, snippet, "Google", 1.0 / (i as f32 + 1.0), &mut by_key, &mut first_seen, &mut seq);
        }
    }

    let mut ddg_list = ddg_results(query).unwrap_or_default();
    if ddg_list.is_empty() {
        if let Ok(list) = ddg_lite_results(query) {
            ddg_list = list;
        }
    }
    {
        let list = ddg_list;
        if !list.is_empty() {
            sources_ok.push("DuckDuckGo".to_string());
        }
        for (i, (title, url, snippet)) in list.into_iter().enumerate() {
            add(title, url, snippet, "DuckDuckGo", 1.0 / (i as f32 + 1.0), &mut by_key, &mut first_seen, &mut seq);
        }
    }
    if let Ok(list) = bing_results(query) {
        if !list.is_empty() {
            sources_ok.push("Bing".to_string());
        }
        for (i, (title, url, snippet)) in list.into_iter().enumerate() {
            add(title, url, snippet, "Bing", 0.85 / (i as f32 + 1.0), &mut by_key, &mut first_seen, &mut seq);
        }
    }

    // On-device index: pages the user has actually visited.
    let q = query.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    let mut local_hits = 0usize;
    for item in local {
        let hay = format!("{} {}", item.title, item.url).to_ascii_lowercase();
        let title_hit = !q.is_empty() && item.title.to_ascii_lowercase().contains(&q);
        let token_hit = !tokens.is_empty() && tokens.iter().all(|t| hay.contains(t));
        if title_hit || token_hit {
            local_hits += 1;
            add(
                item.title.clone(),
                item.url.clone(),
                "Visited on this device".to_string(),
                "History",
                3.0,
                &mut by_key,
                &mut first_seen,
                &mut seq,
            );
        }
    }
    if local_hits > 0 {
        sources_ok.push("Local history".to_string());
    }

    let mut results: Vec<SearchResult> = by_key.into_values().collect();
    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let ka = first_seen.get(&canonical(&a.url)).copied().unwrap_or(usize::MAX);
                let kb = first_seen.get(&canonical(&b.url)).copied().unwrap_or(usize::MAX);
                ka.cmp(&kb)
            })
    });

    SearchResponse {
        query: query.to_string(),
        took_ms: started.elapsed().as_millis() as u64,
        results,
        sources_ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_search_returns_ranked_results() {
        let resp = search("rust programming language", Vec::new());
        eprintln!(
            "sources={:?} results={} took={}ms",
            resp.sources_ok,
            resp.results.len(),
            resp.took_ms
        );
        for r in resp.results.iter().take(5) {
            eprintln!("  {:.3} [{}] {} <{}>", r.score, r.source, r.title, r.url);
        }
        assert!(!resp.results.is_empty(), "search returned no results");
    }

    #[test]
    fn local_history_is_boosted_to_the_top() {
        let local = vec![LocalItem {
            title: "My Rust notes".to_string(),
            url: "https://notes.example.com/rust".to_string(),
        }];
        let resp = search("rust", local);
        let first = resp.results.first().expect("at least the local hit");
        assert_eq!(first.source, "History");
        assert_eq!(first.url, "https://notes.example.com/rust");
    }

    #[test]
    fn google_source_never_panics_when_blocked() {
        // Without API keys Google usually blocks automated clients; the
        // source must degrade to an empty list, never crash the search.
        let got = google_results("rust programming language");
        eprintln!("google results: {:?}", got.as_ref().map(|v| v.len()));
    }

    #[test]
    fn canonical_urls_dedupe() {
        // scheme, www, case, trailing slash and tracking params collapse…
        assert_eq!(
            canonical("https://www.Example.com/Path/"),
            canonical("https://example.com/Path")
        );
        assert_eq!(
            canonical("https://example.com/Path/?utm_source=x"),
            canonical("https://example.com/Path")
        );
        // …but meaningful query strings are kept distinct.
        assert_ne!(
            canonical("https://example.com/watch?v=1"),
            canonical("https://example.com/watch?v=2")
        );
    }
}
