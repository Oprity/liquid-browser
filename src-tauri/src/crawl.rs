// Liquid Index — our own little search engine.
//
// A polite same-origin crawler feeds an inverted index with BM25 ranking,
// persisted as JSON in the app data directory. It searches what you crawl
// (plus everything you visit, if you crawl those hosts), fully on-device:
// no third-party index, no API keys.

use crate::engine::{find_first, parse_html, resolve_url, text_of, fetch_url, attrs_of};
use markup5ever_rcdom::{Handle, NodeData};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

const INDEX_FILE: &str = "index.json";

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was",
    "is", "of", "to", "in", "on", "at", "by", "or", "as", "an", "it", "be", "do", "if", "so",
    "we", "he", "me", "my", "no", "up", "us", "am", "go",
    "one", "our", "out", "has", "have", "his", "how", "its", "may", "new", "now", "old", "see",
    "two", "who", "did", "get", "him", "let", "put", "say", "she", "too", "use", "that", "this",
    "with", "from", "they", "will", "would", "there", "their", "what", "about", "which", "when",
    "make", "like", "time", "just", "know", "take", "into", "your", "some", "them", "than",
    "then", "only", "come", "over", "also", "back", "after", "could", "these", "most", "been",
    "were", "being", "where", "while", "more", "other", "such", "unto", "upon", "here", "each",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Doc {
    pub url: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub score: f32,
}

#[derive(Serialize, Deserialize)]
struct StoredIndex {
    docs: Vec<Doc>,
}

pub struct SearchIndex {
    pub docs: Vec<Doc>,
    postings: HashMap<String, Vec<(usize, u32)>>,
    doc_len: Vec<u32>,
    avg_len: f32,
}

fn tokenize(text: &str) -> impl Iterator<Item = String> + '_ {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for low in ch.to_lowercase() {
                cur.push(low);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter()
        .filter(|t| t.chars().count() >= 2 && !STOPWORDS.contains(&t.as_str()))
}

impl SearchIndex {
    pub fn new() -> Self {
        SearchIndex {
            docs: Vec::new(),
            postings: HashMap::new(),
            doc_len: Vec::new(),
            avg_len: 1.0,
        }
    }

    pub fn load(dir: &Path) -> Self {
        let path = dir.join(INDEX_FILE);
        let mut idx = Self::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(stored) = serde_json::from_str::<StoredIndex>(&raw) {
                idx.docs = stored.docs;
            }
        }
        idx.rebuild();
        idx
    }

    pub fn save(&self, dir: &Path) {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let stored = StoredIndex { docs: self.docs.clone() };
        if let Ok(json) = serde_json::to_string(&stored) {
            // atomic-ish write: temp file then rename
            let tmp = dir.join("index.json.tmp");
            let final_path = dir.join(INDEX_FILE);
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &final_path);
            }
        }
    }

    pub fn add_doc(&mut self, url: String, title: String, text: String) {
        if let Some(slot) = self.docs.iter_mut().find(|d| d.url == url) {
            *slot = Doc { url, title, text };
        } else {
            self.docs.push(Doc { url, title, text });
        }
    }

    pub fn rebuild(&mut self) {
        self.postings.clear();
        self.doc_len = Vec::with_capacity(self.docs.len());
        for (i, doc) in self.docs.iter().enumerate() {
            let mut len = 0u32;
            let mut tf: HashMap<String, u32> = HashMap::new();
            let body = format!("{} {}", doc.title, doc.text);
            for tok in tokenize(&body) {
                len += 1;
                *tf.entry(tok).or_insert(0) += 1;
            }
            for (term, count) in tf {
                self.postings.entry(term).or_default().push((i, count));
            }
            self.doc_len.push(len.max(1));
        }
        let total: u64 = self.doc_len.iter().map(|&l| l as u64).sum();
        self.avg_len = if self.doc_len.is_empty() {
            1.0
        } else {
            (total as f32 / self.doc_len.len() as f32).max(1.0)
        };
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.docs.len(), self.postings.len())
    }

    pub fn clear(&mut self) {
        self.docs.clear();
        self.rebuild();
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let terms: Vec<String> = tokenize(query).collect();
        if terms.is_empty() || self.docs.is_empty() {
            return Vec::new();
        }
        let n = self.docs.len() as f32;
        let k1 = 1.2f32;
        let b = 0.75f32;
        let mut scores: HashMap<usize, f32> = HashMap::new();
        for term in &terms {
            let Some(list) = self.postings.get(term) else { continue };
            let df = list.len() as f32;
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for &(doc, tf) in list {
                let dl = self.doc_len[doc] as f32;
                let tf = tf as f32;
                let denom = tf + k1 * (1.0 - b + b * dl / self.avg_len);
                let mut s = idf * tf * (k1 + 1.0) / denom;
                // title matches are what people usually mean
                if self.docs[doc].title.to_lowercase().contains(term.as_str()) {
                    s *= 2.5;
                }
                *scores.entry(doc).or_insert(0.0) += s;
            }
        }
        let mut ranked: Vec<(usize, f32)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked
            .into_iter()
            .take(limit)
            .map(|(i, score)| {
                let doc = &self.docs[i];
                Hit {
                    url: doc.url.clone(),
                    title: if doc.title.is_empty() { doc.url.clone() } else { doc.title.clone() },
                    snippet: snippet_for(&doc.text, &terms),
                    score,
                }
            })
            .collect()
    }
}

fn snippet_for(text: &str, terms: &[String]) -> String {
    let lower = text.to_lowercase();
    let pos = terms.iter().filter_map(|t| lower.find(t.as_str())).min();
    let Some(pos) = pos else {
        return text.chars().take(160).collect();
    };
    let start = text
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|&i| i + 60 < pos)
        .last()
        .unwrap_or(0);
    let snippet: String = text[start..].chars().take(180).collect();
    let snippet = snippet.trim();
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        snippet,
        if text.len() > start + snippet.len() { "…" } else { "" }
    )
}

// ---------------------------------------------------------------------------
// Crawler
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrawlReport {
    pub start_url: String,
    pub pages_crawled: usize,
    pub pages_indexed: usize,
    pub failed: usize,
    pub took_ms: u64,
}

fn host_of(url: &str) -> String {
    let no_scheme = url.split("://").nth(1).unwrap_or(url);
    no_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn path_of(url: &str) -> String {
    let no_scheme = url.split("://").nth(1).unwrap_or(url);
    match no_scheme.find('/') {
        Some(i) => no_scheme[i..].to_string(),
        None => "/".to_string(),
    }
}

fn robots_disallowed(origin: &str) -> Vec<String> {
    let mut rules = Vec::new();
    if let Ok((_, txt)) = fetch_url(&format!("{}/robots.txt", origin)) {
        let mut applies = false;
        for line in txt.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("user-agent:") {
                applies = rest.trim() == "*";
            } else if applies {
                if let Some(rest) = lower.strip_prefix("disallow:") {
                    let path = rest.trim();
                    if !path.is_empty() {
                        rules.push(path.to_string());
                    }
                }
            }
        }
    }
    rules
}

fn visible_text(node: &Handle, out: &mut String) {
    match &node.data {
        NodeData::Text { contents } => {
            out.push_str(&contents.borrow());
            out.push(' ');
        }
        NodeData::Element { name, .. } => {
            let tag = name.local.to_string();
            if matches!(tag.as_str(), "script" | "style" | "noscript" | "head" | "template" | "svg" | "math") {
                return;
            }
            for child in node.children.borrow().iter() {
                visible_text(child, out);
            }
        }
        _ => {
            // Document, doctype, comments…: walk into children.
            for child in node.children.borrow().iter() {
                visible_text(child, out);
            }
        }
    }
}

fn links_of(node: &Handle, base: &str, out: &mut Vec<String>) {
    if matches!(node.data, NodeData::Element { .. }) {
        if crate::engine::tag_of(node).as_deref() == Some("a") {
            if let Some(href) = attrs_of(node).get("href") {
                if let Some(mut resolved) = resolve_url(base, href) {
                    if let Some(cut) = resolved.find('#') {
                        resolved.truncate(cut);
                    }
                    if resolved.starts_with("http") {
                        out.push(resolved);
                    }
                }
            }
        }
    }
    for child in node.children.borrow().iter() {
        links_of(child, base, out);
    }
}

/// Crawl `start` (same host only), respect robots.txt, throttle requests,
/// and add every page to the index. Returns what happened.
pub fn crawl(
    start: &str,
    max_pages: usize,
    max_depth: usize,
    index: &mut SearchIndex,
) -> Result<CrawlReport, String> {
    let started = Instant::now();
    let start = if start.contains("://") {
        start.trim().to_string()
    } else {
        format!("https://{}", start.trim())
    };
    if !start.starts_with("http") {
        return Err(format!("Not a web address: {}", start));
    }
    let host = host_of(&start);
    if host.is_empty() {
        return Err(format!("Not a web address: {}", start));
    }
    let origin = format!("https://{}", host);
    let disallow = robots_disallowed(&origin);

    let mut queue: VecDeque<(String, usize)> = VecDeque::from([(start.clone(), 0usize)]);
    let mut seen: HashSet<String> = HashSet::from([start.clone()]);
    let (mut pages_crawled, mut pages_indexed, mut failed) = (0usize, 0usize, 0usize);
    let max_pages = max_pages.clamp(1, 200);
    let max_depth = max_depth.min(3);

    while let Some((url, depth)) = queue.pop_front() {
        if pages_crawled >= max_pages {
            break;
        }
        let path = path_of(&url);
        if disallow.iter().any(|r| path.starts_with(r.as_str())) {
            continue;
        }
        // politeness: one request at a time, with a breather
        std::thread::sleep(Duration::from_millis(120));
        match fetch_url(&url) {
            Ok((final_url, html)) => {
                pages_crawled += 1;
                let doc = parse_html(&html);
                let title = find_first(&doc, "title")
                    .map(|t| text_of(&t).split_whitespace().collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                let mut raw = String::new();
                visible_text(&doc, &mut raw);
                let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    index.add_doc(final_url.clone(), title, text);
                    pages_indexed += 1;
                }
                if depth < max_depth {
                    let mut links = Vec::new();
                    links_of(&doc, &final_url, &mut links);
                    for link in links {
                        if host_of(&link) == host && seen.insert(link.clone()) {
                            queue.push_back((link, depth + 1));
                        }
                    }
                }
            }
            Err(_) => failed += 1,
        }
    }
    index.rebuild();
    Ok(CrawlReport {
        start_url: start,
        pages_crawled,
        pages_indexed,
        failed,
        took_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_index() -> SearchIndex {
        let mut idx = SearchIndex::new();
        idx.add_doc(
            "https://a.example/rust".into(),
            "Rust programming".into(),
            "Rust is a systems programming language focused on safety and speed.".into(),
        );
        idx.add_doc(
            "https://b.example/cooking".into(),
            "Cooking recipes".into(),
            "How to cook rice and beans with a nice sauce.".into(),
        );
        idx.add_doc(
            "https://c.example/other".into(),
            "Notes".into(),
            "Some notes that mention rust once in passing.".into(),
        );
        idx.rebuild();
        idx
    }

    #[test]
    fn bm25_ranks_relevant_docs_first() {
        let idx = tiny_index();
        let hits = idx.search("rust programming", 10);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].url, "https://a.example/rust");
        assert!(hits.iter().all(|h| h.url != "https://b.example/cooking"));
    }

    #[test]
    fn title_matches_outrank_body_matches() {
        let idx = tiny_index();
        let hits = idx.search("rust", 10);
        assert_eq!(hits[0].url, "https://a.example/rust");
    }

    #[test]
    fn tokenizer_drops_stopwords_and_short_tokens() {
        let toks: Vec<String> = tokenize("The Rust is a language, of course!").collect();
        assert_eq!(toks, vec!["rust", "language", "course"]);
    }

    #[test]
    fn re_adding_a_url_replaces_the_document() {
        let mut idx = tiny_index();
        let before = idx.docs.len();
        idx.add_doc(
            "https://a.example/rust".into(),
            "Rust renamed".into(),
            "New text.".into(),
        );
        idx.rebuild();
        assert_eq!(idx.docs.len(), before);
        assert_eq!(idx.docs[0].title, "Rust renamed");
    }

    #[test]
    fn live_crawl_indexes_a_page() {
        let mut idx = SearchIndex::new();
        let report = crawl("https://example.com", 2, 1, &mut idx).expect("crawl works");
        eprintln!("crawl report: {:?}", report);
        assert!(report.pages_crawled >= 1);
        assert!(!idx.docs.is_empty());
        let hits = idx.search("domain documentation examples", 5);
        eprintln!("index hits: {}", hits.len());
        assert!(!hits.is_empty());
    }
}
