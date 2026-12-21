import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Bookmark,
  Clock,
  Droplets,
  ExternalLink,
  Gauge,
  Globe,
  History,
  Copy,
  Home,
  Image as ImageIcon,
  Lock,
  Minus,
  Settings,
  Square,
  Plus,
  RotateCw,
  Search,
  Sparkles,
  Star,
  Trash2,
  X,
} from "lucide-react";

/* ------------------------------------------------------------------ types */

type DrawCmd =
  | { type: "rect"; x: number; y: number; w: number; h: number; color: string }
  | { type: "img"; x: number; y: number; w: number; h: number; src: string }
  | {
      type: "text";
      x: number;
      y: number;
      text: string;
      px: number;
      kind: number;
      color: string;
      underline: boolean;
      href: string | null;
    };

interface PageData {
  title: string;
  height: number;
  finalUrl: string;
  cmds: DrawCmd[];
}

interface SearchResult {
  title: string;
  url: string;
  snippet: string;
  source: string;
  score: number;
}

interface SearchResponse {
  query: string;
  tookMs: number;
  results: SearchResult[];
  sourcesOk: string[];
  indexDocs: number;
}

interface IndexStats {
  docs: number;
  terms: number;
}

interface CrawlReport {
  startUrl: string;
  pagesCrawled: number;
  pagesIndexed: number;
  failed: number;
  tookMs: number;
}

interface ImageResult {
  title: string;
  image: string;
  thumbnail: string;
  sourceUrl: string;
  source: string;
}

interface ImageResponse {
  query: string;
  tookMs: number;
  images: ImageResult[];
  sourcesOk: string[];
}

interface LocalItem {
  title: string;
  url: string;
}

interface HistoryItem {
  url: string;
  title: string;
  time: number;
}

interface BookmarkItem {
  url: string;
  title: string;
}

type TabKind = "start" | "page" | "search";

interface TabEntry {
  url: string;
  title: string;
  kind: TabKind;
  query?: string;
}

interface Tab {
  id: number;
  entries: TabEntry[];
  index: number;
  page: PageData | null;
  pageUrl: string;
  loadedKey: string;
  results: SearchResponse | null;
  error: string | null;
  loading: boolean;
}

/* --------------------------------------------------------------- helpers */

function loadLS<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : fallback;
  } catch {
    return fallback;
  }
}

function loadHistory(): HistoryItem[] {
  const v = loadLS<unknown>("liquid-history", []);
  if (!Array.isArray(v)) return [];
  return v.flatMap((h) => {
    if (!h || typeof h !== "object") return [];
    const o = h as Partial<HistoryItem>;
    if (typeof o.url !== "string" || !o.url) return [];
    return [
      {
        url: o.url,
        title: typeof o.title === "string" && o.title ? o.title : o.url,
        time: typeof o.time === "number" ? o.time : Date.now(),
      },
    ];
  });
}

function loadBookmarks(): BookmarkItem[] {
  const v = loadLS<unknown>("liquid-bookmarks", []);
  if (!Array.isArray(v)) return [];
  return v.flatMap((b) => {
    if (!b || typeof b !== "object") return [];
    const o = b as Partial<BookmarkItem>;
    if (typeof o.url !== "string" || !o.url) return [];
    return [
      {
        url: o.url,
        title: typeof o.title === "string" && o.title ? o.title : o.url,
      },
    ];
  });
}

function saveLS(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* storage full/unavailable */
  }
}

const START_ENTRY: TabEntry = { url: "about:liquid", title: "New Tab", kind: "start" };

function blankTab(id: number): Tab {
  return {
    id,
    entries: [{ ...START_ENTRY }],
    index: 0,
    page: null,
    pageUrl: "",
    loadedKey: "",
    results: null,
    error: null,
    loading: false,
  };
}

function entryOf(tab: Tab): TabEntry {
  return tab.entries[tab.index] ?? START_ENTRY;
}

function looksLikeUrl(raw: string): boolean {
  const q = raw.trim();
  if (!q || /\s/.test(q)) return false;
  if (/^about:/i.test(q)) return true;
  if (/^https?:\/\//i.test(q)) return true;
  if (/^localhost(:\d+)?([/?#]|$)/i.test(q)) return true;
  return /^[^\s]+\.[^\s]{2,}$/.test(q);
}

function withScheme(q: string): string {
  const t = q.trim();
  if (/^https?:\/\//i.test(t) || /^about:/i.test(t)) return t;
  return `https://${t}`;
}

function hostOf(url: string): string {
  if (typeof url !== "string" || !url) return "";
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function displayUrl(url: string): string {
  return url.replace(/^https?:\/\//, "").replace(/\/$/, "");
}

const AVATAR_COLORS = [
  "bg-cyan-500/20 text-cyan-300",
  "bg-emerald-500/20 text-emerald-300",
  "bg-amber-500/20 text-amber-300",
  "bg-rose-500/20 text-rose-300",
  "bg-violet-500/20 text-violet-300",
  "bg-sky-500/20 text-sky-300",
];

function colorFor(host: string): string {
  let h = 0;
  for (const ch of host) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return AVATAR_COLORS[h % AVATAR_COLORS.length];
}

function SiteMark({ url, size = "md" }: { url: string; size?: "md" | "sm" }) {
  const host = hostOf(url);
  const letter = (host.replace(/^www\./, "")[0] ?? "?").toUpperCase();
  const cls =
    size === "sm"
      ? "h-5 w-5 text-[10px] rounded-md"
      : "h-9 w-9 text-sm rounded-lg";
  return (
    <span
      className={`flex shrink-0 items-center justify-center font-semibold ${cls} ${colorFor(host)}`}
    >
      {letter}
    </span>
  );
}

/* ------------------------------------------------------------ page view */

function PageView({
  page,
  onNavigate,
  onOpenCompat,
}: {
  page: PageData;
  onNavigate: (url: string) => void;
  onOpenCompat: (url: string) => void;
}) {
  const hasReadableText = page.cmds.some(
    (c) => c.type === "text" && c.text.trim().length > 0,
  );
  if (!hasReadableText) {
    return (
      <div className="animate-fade flex min-h-full items-center justify-center bg-white px-6 py-24 text-zinc-700">
        <div className="max-w-md text-center">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-2xl bg-amber-100">
            <AlertTriangle className="h-6 w-6 text-amber-600" />
          </div>
          <h2 className="text-lg font-semibold text-zinc-900">
            This page has no readable content
          </h2>
          <p className="mt-2 text-sm leading-relaxed text-zinc-600">
            The address loaded, but the site sent an empty shell — most likely it
            needs JavaScript to build the page, and Liquid doesn't run JavaScript.
          </p>
          <p className="mt-3 truncate rounded-lg bg-zinc-100 px-3 py-2 font-mono text-xs text-zinc-500">
            {page.finalUrl}
          </p>
          <button
            onClick={() => onOpenCompat(page.finalUrl)}
            className="mt-4 inline-flex items-center gap-2 rounded-full bg-gradient-to-r from-cyan-500 to-emerald-500 px-4 py-2 text-sm font-medium text-white transition hover:brightness-110"
          >
            <ExternalLink className="h-4 w-4" />
            Open with JavaScript (compatibility view)
          </button>
          <p className="mt-3 text-xs text-zinc-500">
            Runs the page in the system web engine in a separate window. It uses
            more memory than Liquid&apos;s own engine, but JS-heavy sites work there.
          </p>
        </div>
      </div>
    );
  }
  return (
    <div
      className="animate-fade relative w-full bg-white"
      style={{ height: page.height }}
    >
      {page.cmds.map((c, i) => {
        if (c.type === "rect") {
          return (
            <div
              key={i}
              style={{
                position: "absolute",
                left: c.x,
                top: c.y,
                width: c.w,
                height: c.h,
                background: c.color,
              }}
            />
          );
        }
        if (c.type === "img") {
          return (
            <img
              key={i}
              src={c.src}
              alt=""
              loading="lazy"
              referrerPolicy="no-referrer"
              onError={(e) => {
                e.currentTarget.style.display = "none";
              }}
              style={{
                position: "absolute",
                left: c.x,
                top: c.y,
                width: c.w,
                height: c.h,
                objectFit: "cover",
              }}
            />
          );
        }
        return (
          <div
            key={i}
            title={c.href ?? undefined}
            onClick={c.href ? () => onNavigate(c.href!) : undefined}
            style={{
              position: "absolute",
              left: c.x,
              top: c.y,
              fontSize: c.px,
              lineHeight: 1.15,
              fontFamily:
                c.kind === 2
                  ? "ui-monospace, Consolas, 'Courier New', monospace"
                  : "Arial, Helvetica, sans-serif",
              fontWeight: c.kind === 1 ? 700 : 400,
              color: c.color,
              textDecoration: c.underline ? "underline" : "none",
              whiteSpace: "pre",
              cursor: c.href ? "pointer" : "default",
            }}
          >
            {c.text}
          </div>
        );
      })}
    </div>
  );
}

/* ------------------------------------------------------------ start page */

const SHORTCUTS: { name: string; url: string; blurb: string }[] = [
  { name: "Wikipedia", url: "https://en.wikipedia.org", blurb: "The free encyclopedia" },
  { name: "Hacker News", url: "https://news.ycombinator.com", blurb: "Tech news, plain HTML" },
  { name: "MDN Web Docs", url: "https://developer.mozilla.org", blurb: "Web platform reference" },
  { name: "Rust", url: "https://www.rust-lang.org", blurb: "Systems language" },
  { name: "Example", url: "https://example.com", blurb: "IANA example domain" },
  { name: "DuckDuckGo", url: "https://duckduckgo.com", blurb: "Private search" },
];

function StartPage({
  query,
  setQuery,
  onSearch,
  onOpen,
  recents,
}: {
  query: string;
  setQuery: (q: string) => void;
  onSearch: () => void;
  onOpen: (url: string) => void;
  recents: HistoryItem[];
}) {
  return (
    <div className="relative flex min-h-full flex-col items-center overflow-hidden bg-zinc-950 px-6 py-16 text-zinc-100">
      <div className="pointer-events-none absolute -top-32 left-1/4 h-96 w-96 rounded-full bg-cyan-500/10 blur-3xl" />
      <div className="pointer-events-none absolute right-1/4 top-48 h-96 w-96 rounded-full bg-emerald-500/10 blur-3xl" />
      <div className="animate-fade relative flex w-full max-w-2xl flex-col items-center">
        <div className="mb-5 flex h-16 w-16 items-center justify-center rounded-2xl bg-gradient-to-br from-cyan-400 to-emerald-500 shadow-lg shadow-cyan-500/20">
          <Droplets className="h-9 w-9 text-white" strokeWidth={2.2} />
        </div>
        <h1 className="text-center text-5xl font-bold tracking-tight">
          Liquid
        </h1>
        <p className="mt-3 text-center text-sm text-zinc-400">
          A browser with almost no RAM. Custom Rust engine, custom search —
          no Chromium, no JavaScript engine.
        </p>

        <form
          className="mt-9 w-full"
          onSubmit={(e) => {
            e.preventDefault();
            onSearch();
          }}
        >
          <div className="group flex items-center gap-3 rounded-full border border-white/10 bg-white/[0.06] px-5 py-3.5 shadow-xl transition focus-within:border-cyan-400/50 focus-within:ring-4 focus-within:ring-cyan-400/10">
            <Search className="h-5 w-5 shrink-0 text-zinc-400" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search the web or type an address"
              className="min-w-0 flex-1 bg-transparent text-base outline-none"
              autoFocus
            />
            <button
              type="submit"
              className="shrink-0 rounded-full bg-gradient-to-r from-cyan-500 to-emerald-500 px-4 py-1.5 text-sm font-medium text-white transition hover:brightness-110"
            >
              Search
            </button>
          </div>
        </form>

        <div className="mt-10 grid w-full grid-cols-2 gap-3 sm:grid-cols-3">
          {SHORTCUTS.map((s) => (
            <button
              key={s.url}
              onClick={() => onOpen(s.url)}
              className="flex items-center gap-3 rounded-2xl border border-white/[0.07] bg-white/[0.04] p-3.5 text-left transition hover:border-cyan-400/30 hover:bg-white/[0.08]"
            >
              <SiteMark url={s.url} />
              <span className="min-w-0">
                <span className="block truncate text-sm font-medium">{s.name}</span>
                <span className="block truncate text-xs text-zinc-500">{s.blurb}</span>
              </span>
            </button>
          ))}
        </div>

        {recents.length > 0 && (
          <div className="mt-8 w-full">
            <div className="mb-2 flex items-center gap-2 text-xs font-medium uppercase tracking-wider text-zinc-500">
              <Clock className="h-3.5 w-3.5" /> Recently visited
            </div>
            <div className="flex flex-wrap gap-2">
              {recents.slice(0, 8).map((r) => (
                <button
                  key={r.url}
                  onClick={() => onOpen(r.url)}
                  title={r.url}
                  className="max-w-full truncate rounded-full border border-white/10 bg-white/[0.05] px-3 py-1.5 text-xs text-zinc-300 transition hover:border-cyan-400/40 hover:text-white"
                >
                  {r.title || hostOf(r.url)}
                </button>
              ))}
            </div>
          </div>
        )}

        <p className="mt-10 text-xs text-zinc-600">
          <kbd className="rounded bg-white/10 px-1.5 py-0.5">Ctrl+L</kbd> address bar ·{" "}
          <kbd className="rounded bg-white/10 px-1.5 py-0.5">Ctrl+T</kbd> new tab ·{" "}
          <kbd className="rounded bg-white/10 px-1.5 py-0.5">Ctrl+R</kbd> reload ·{" "}
          <kbd className="rounded bg-white/10 px-1.5 py-0.5">Ctrl+=</kbd> zoom
        </p>
      </div>
    </div>
  );
}

/* ---------------------------------------------------------- search page */

function SearchResultsView({
  resp,
  loading,
  onOpen,
  images,
  imagesLoading,
  onLoadImages,
}: {
  resp: SearchResponse | null;
  loading: boolean;
  onOpen: (url: string) => void;
  images: ImageResponse | null;
  imagesLoading: boolean;
  onLoadImages: () => void;
}) {
  const [mode, setMode] = useState<"web" | "images">("web");

  if (loading && !resp) {
    return (
      <div className="min-h-full bg-zinc-950 px-6 py-10 text-zinc-100">
        <div className="mx-auto max-w-3xl animate-pulse space-y-4">
          <div className="h-8 w-1/2 rounded bg-white/10" />
          <div className="h-24 rounded-2xl bg-white/[0.06]" />
          <div className="h-24 rounded-2xl bg-white/[0.06]" />
          <div className="h-24 rounded-2xl bg-white/[0.06]" />
          <p className="text-sm text-zinc-500">Liquid Search is querying its indexes…</p>
        </div>
      </div>
    );
  }
  if (!resp) return null;

  return (
    <div className="min-h-full bg-zinc-950 px-6 py-10 text-zinc-100">
      <div className="animate-fade mx-auto max-w-3xl">
        <div className="flex flex-wrap items-center gap-3">
          <span className="inline-flex items-center gap-1.5 rounded-full bg-gradient-to-r from-cyan-500/20 to-emerald-500/20 px-3 py-1 text-xs font-semibold text-cyan-300 ring-1 ring-cyan-400/30">
            <Sparkles className="h-3.5 w-3.5" /> Liquid Search
          </span>
          <span className="text-xs text-zinc-500">
            {resp.results.length} results in {(resp.tookMs / 1000).toFixed(2)}s
            {resp.sourcesOk.length > 0 && <> · via {resp.sourcesOk.join(" + ")}</>}
          </span>
          {resp.indexDocs === 0 ? (
            <span className="rounded-full bg-white/[0.06] px-2.5 py-1 text-[11px] text-zinc-400 ring-1 ring-white/10">
              Own index empty · add sites with the gear icon
            </span>
          ) : (
            <span className="rounded-full bg-emerald-500/10 px-2.5 py-1 text-[11px] text-emerald-300 ring-1 ring-emerald-400/20">
              Own index: {resp.indexDocs} pages
            </span>
          )}
        </div>
        <h1 className="mt-3 break-words text-2xl font-semibold tracking-tight">
          {resp.query}
        </h1>

        <div className="mt-5 flex items-center gap-1 border-b border-white/[0.08]">
          {(
            [
              ["web", "Web", Globe],
              ["images", "Images", ImageIcon],
            ] as const
          ).map(([id, label, Icon]) => (
            <button
              key={id}
              onClick={() => {
                setMode(id);
                if (id === "images") onLoadImages();
              }}
              className={`-mb-px flex items-center gap-1.5 border-b-2 px-4 py-2 text-sm font-medium transition ${
                mode === id
                  ? "border-cyan-400 text-cyan-300"
                  : "border-transparent text-zinc-500 hover:text-zinc-200"
              }`}
            >
              <Icon className="h-4 w-4" /> {label}
            </button>
          ))}
        </div>

        {mode === "images" ? (
          <div className="mt-6">
            {imagesLoading && !images ? (
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4">
                {Array.from({ length: 8 }).map((_, i) => (
                  <div key={i} className="aspect-[4/3] animate-pulse rounded-xl bg-white/[0.06]" />
                ))}
              </div>
            ) : images && images.images.length > 0 ? (
              <>
                <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4">
                  {images.images.map((img, i) => (
                    <button
                      key={`${img.image}-${i}`}
                      onClick={() => onOpen(img.sourceUrl || img.image)}
                      title={`${img.title}\n${img.source}`}
                      className="group overflow-hidden rounded-xl border border-white/[0.07] bg-white/[0.03] text-left transition hover:border-cyan-400/40"
                    >
                      <div className="aspect-[4/3] overflow-hidden bg-zinc-900">
                        <img
                          src={img.thumbnail}
                          alt={img.title}
                          loading="lazy"
                          referrerPolicy="no-referrer"
                          onError={(e) => {
                            const el = e.currentTarget;
                            if (el.src !== img.image) el.src = img.image;
                          }}
                          className="h-full w-full object-cover transition duration-300 group-hover:scale-105"
                        />
                      </div>
                      <div className="p-2.5">
                        <div className="truncate text-xs font-medium text-zinc-200">
                          {img.title || "Untitled"}
                        </div>
                        <div className="mt-0.5 truncate text-[11px] text-zinc-500">
                          {img.source}
                        </div>
                      </div>
                    </button>
                  ))}
                </div>
                <p className="mt-6 text-center text-xs text-zinc-600">
                  {images.images.length} images in {(images.tookMs / 1000).toFixed(2)}s
                  {images.sourcesOk.length > 0 && <> · via {images.sourcesOk.join(" + ")}</>}
                </p>
              </>
            ) : (
              <div className="rounded-2xl border border-white/10 bg-white/[0.04] p-6 text-center">
                <p className="font-medium">No images found</p>
                <p className="mt-1 text-sm text-zinc-500">Try different keywords.</p>
              </div>
            )}
          </div>
        ) : (
        <div className="mt-6 space-y-1.5">
          {resp.results.map((r, i) => (
            <div
              key={`${r.url}-${i}`}
              onClick={() => onOpen(r.url)}
              className="group cursor-pointer rounded-2xl border border-transparent p-4 transition hover:border-white/10 hover:bg-white/[0.04]"
            >
              <div className="flex items-center gap-2.5">
                <SiteMark url={r.url} size="sm" />
                <span className="truncate text-xs text-zinc-400">{hostOf(r.url)}</span>
                <span className="rounded-full bg-white/[0.07] px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-zinc-400">
                  {r.source}
                </span>
              </div>
              <div className="mt-2 text-[17px] leading-snug text-cyan-300 group-hover:underline">
                {r.title}
              </div>
              <div className="mt-0.5 truncate text-xs text-emerald-400/90">
                {displayUrl(r.url)}
              </div>
              {r.snippet && (
                <p className="mt-1.5 line-clamp-3 text-sm leading-relaxed text-zinc-400">
                  {r.snippet}
                </p>
              )}
            </div>
          ))}
          {resp.results.length === 0 && (
            <div className="rounded-2xl border border-white/10 bg-white/[0.04] p-6 text-center">
              <p className="font-medium">No results found</p>
              <p className="mt-1 text-sm text-zinc-500">
                Check your spelling, try different keywords, or type a full address
                in the bar above.
              </p>
            </div>
          )}
        </div>
        )}

        <p className="mt-8 text-center text-xs text-zinc-600">
          Ranked by Liquid&apos;s own scoring across live indexes and your on-device
          history.
        </p>
      </div>
    </div>
  );
}

/* -------------------------------------------------------------- the app */

export default function App() {
  const idRef = useRef(1);
  const [tabs, setTabs] = useState<Tab[]>(() => [blankTab(0)]);
  const [activeId, setActiveId] = useState(0);
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;

  const [omnibox, setOmnibox] = useState("");
  const [omniFocused, setOmniFocused] = useState(false);
  const [suggIndex, setSuggIndex] = useState(-1);
  const omniRef = useRef<HTMLInputElement>(null);

  const [bookmarks, setBookmarks] = useState<BookmarkItem[]>(() => loadBookmarks());
  const [historyItems, setHistoryItems] = useState<HistoryItem[]>(() => loadHistory());
  const historyRef = useRef(historyItems);
  historyRef.current = historyItems;

  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [sidebarTab, setSidebarTab] = useState<"history" | "bookmarks">("history");
  const [zoom, setZoom] = useState<number>(() => loadLS("liquid-zoom", 1));
  const [ram, setRam] = useState<number | null>(null);
  const [isMax, setIsMax] = useState(false);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [indexStats, setIndexStats] = useState<IndexStats | null>(null);
  const [crawlUrl, setCrawlUrl] = useState("");
  const [crawlPages, setCrawlPages] = useState(50);
  const [crawlDepth, setCrawlDepth] = useState(1);
  const [crawling, setCrawling] = useState(false);
  const [crawlReport, setCrawlReport] = useState("");

  const [imageCache, setImageCache] = useState<
    Record<string, { data: ImageResponse | null; loading: boolean }>
  >({});

  const viewportRef = useRef<HTMLDivElement>(null);
  const [viewportW, setViewportW] = useState(1200);
  const scrollRef = useRef<Map<number, number>>(new Map());
  const [startQuery, setStartQuery] = useState("");

  const activeTab = tabs.find((t) => t.id === activeId) ?? tabs[0];
  const entry = entryOf(activeTab);

  /* ---------------------------------------------------------- state utils */

  const patchTab = useCallback((id: number, patch: Partial<Tab>) => {
    setTabs((prev) => prev.map((t) => (t.id === id ? { ...t, ...patch } : t)));
  }, []);

  const recordHistory = useCallback((url: string, title: string) => {
    if (!url) return;
    setHistoryItems((prev) => {
      const next = [
        { url, title, time: Date.now() },
        ...prev.filter((h) => h.url !== url),
      ].slice(0, 200);
      saveLS("liquid-history", next);
      return next;
    });
  }, []);

  const layoutKey = useCallback(
    (url: string) => `${url}|${Math.round(viewportW / 10) * 10}|${zoom}`,
    [viewportW, zoom],
  );

  const loadPageInto = useCallback(
    async (tabId: number, url: string, key: string, knownTitle: string) => {
      try {
        const page = await invoke<PageData>("navigate", {
          url,
          width: viewportW,
          zoom,
        });
        setTabs((prev) =>
          prev.map((t) => {
            if (t.id !== tabId) return t;
            const entries = t.entries.map((e, i) =>
              i === t.index
                ? { ...e, url: page.finalUrl, title: page.title || knownTitle, kind: "page" as TabKind }
                : e,
            );
            return { ...t, entries, page, pageUrl: page.finalUrl, loadedKey: key, loading: false, error: null };
          }),
        );
        recordHistory(page.finalUrl, page.title || hostOf(page.finalUrl));
      } catch (e) {
        patchTab(tabId, { loading: false, error: String(e) });
      }
    },
    [viewportW, zoom, patchTab, recordHistory],
  );

  const loadSearchInto = useCallback(
    async (tabId: number, query: string) => {
      try {
        const local: LocalItem[] = historyRef.current.map((h) => ({
          title: h.title,
          url: h.url,
        }));
        const resp = await invoke<SearchResponse>("search", { query, local });
        setTabs((prev) =>
          prev.map((t) =>
            t.id === tabId ? { ...t, results: resp, loading: false, error: null } : t,
          ),
        );
      } catch (e) {
        patchTab(tabId, { loading: false, error: String(e) });
      }
    },
    [patchTab],
  );

  const loadImages = useCallback(
    async (query: string) => {
      let already = false;
      setImageCache((prev) => {
        already = Boolean(prev[query]);
        if (already) return prev;
        return { ...prev, [query]: { data: null, loading: true } };
      });
      if (already) return;
      try {
        const data = await invoke<ImageResponse>("search_images", { query });
        setImageCache((prev) => ({ ...prev, [query]: { data, loading: false } }));
      } catch {
        setImageCache((prev) => ({ ...prev, [query]: { data: null, loading: false } }));
      }
    },
    [],
  );

  const loadEntry = useCallback(
    (tabId: number, target: TabEntry) => {
      if (target.kind === "start") {
        patchTab(tabId, { page: null, pageUrl: "", results: null, error: null, loading: false });
      } else if (target.kind === "search") {
        patchTab(tabId, { loading: true, error: null, page: null });
        void loadSearchInto(tabId, target.query ?? target.url);
      } else {
        patchTab(tabId, { loading: true, error: null, results: null });
        void loadPageInto(tabId, target.url, layoutKey(target.url), target.title);
      }
    },
    [patchTab, loadPageInto, loadSearchInto, layoutKey],
  );

  /** Push (or replace) an entry in a tab and load it. */
  const go = useCallback(
    (tabId: number, target: TabEntry, push = true) => {
      let effective = target;
      setTabs((prev) =>
        prev.map((t) => {
          if (t.id !== tabId) return t;
          if (push) {
            effective = target;
            const entries = [...t.entries.slice(0, t.index + 1), target];
            return {
              ...t,
              entries,
              index: entries.length - 1,
              page: null,
              results: null,
              error: null,
              loading: target.kind !== "start",
            };
          }
          const entries = t.entries.map((e, i) => (i === t.index ? target : e));
          return { ...t, entries, loading: target.kind !== "start" };
        }),
      );
      loadEntry(tabId, effective);
    },
    [loadEntry],
  );

  const goUrl = useCallback(
    (tabId: number, url: string) =>
      go(tabId, { url, title: hostOf(url), kind: "page" }),
    [go],
  );

  const goSearch = useCallback(
    (tabId: number, query: string) =>
      go(tabId, { url: query, title: `${query} — Search`, kind: "search", query }),
    [go],
  );

  const submitText = useCallback(
    (tabId: number, raw: string) => {
      const q = raw.trim();
      if (!q) return;
      if (looksLikeUrl(q)) goUrl(tabId, withScheme(q));
      else goSearch(tabId, q);
    },
    [goUrl, goSearch],
  );

  const historyNav = useCallback(
    (tabId: number, delta: number) => {
      const tab = tabsRef.current.find((t) => t.id === tabId);
      if (!tab) return;
      const next = tab.index + delta;
      if (next < 0 || next >= tab.entries.length) return;
      const target = tab.entries[next];
      setTabs((prev) =>
        prev.map((t) =>
          t.id === tabId
            ? { ...t, index: next, loading: target.kind !== "start", error: null }
            : t,
        ),
      );
      scrollbarReset(tabId);
      loadEntry(tabId, target);
    },
    [loadEntry],
  );

  const scrollbarReset = (tabId: number) => {
    scrollRef.current.set(tabId, 0);
    const vp = viewportRef.current;
    if (vp && tabsRef.current.find((t) => t.id === activeId)?.id === tabId) {
      vp.scrollTop = 0;
    }
  };

  const reloadActive = useCallback(() => {
    const tab = tabsRef.current.find((t) => t.id === activeId);
    if (!tab) return;
    setTabs((prev) =>
      prev.map((t) =>
        t.id === tab.id ? { ...t, loadedKey: "", loading: entryOf(t).kind !== "start" } : t,
      ),
    );
    loadEntry(tab.id, entryOf(tab));
  }, [activeId, loadEntry]);

  const newTab = useCallback((url?: string) => {
    const id = idRef.current++;
    setTabs((prev) => [...prev, blankTab(id)]);
    setActiveId(id);
    if (url) {
      // load after state settles via the tab-ref effect below
      requestAnimationFrame(() => {
        if (looksLikeUrl(url)) goUrl(id, withScheme(url));
        else goSearch(id, url);
      });
    }
  }, [goUrl, goSearch]);

  const closeTab = useCallback(
    (id: number) => {
      setTabs((prev) => {
        if (prev.length <= 1) {
          const nid = idRef.current++;
          setActiveId(nid);
          return [blankTab(nid)];
        }
        const idx = prev.findIndex((t) => t.id === id);
        const next = prev.filter((t) => t.id !== id);
        if (id === activeId) {
          const neighbor = next[Math.min(idx, next.length - 1)];
          setActiveId(neighbor.id);
        }
        return next;
      });
    },
    [activeId],
  );

  /* ------------------------------------------------------------- effects */

  // Keep the omnibox in sync with the active entry (unless the user is typing).
  useEffect(() => {
    if (!omniFocused) {
      setOmnibox(entry.kind === "search" ? (entry.query ?? "") : entry.url === "about:liquid" ? "" : entry.url);
      setSuggIndex(-1);
    }
  }, [activeId, entry.url, entry.kind, entry.query, omniFocused]);

  // Measure the viewport; relayout pages when width/zoom changes.
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
    const ro = new ResizeObserver((es) => {
      const w = Math.floor(es[0].contentRect.width);
      if (w > 0) setViewportW(w);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    saveLS("liquid-zoom", zoom);
  }, [zoom]);

  useEffect(() => {
    const tab = activeTab;
    const e = entryOf(tab);
    if (e.kind !== "page" || !tab.page || tab.loading) return;
    const key = layoutKey(tab.pageUrl || e.url);
    if (tab.loadedKey === key || !tab.loadedKey) return;
    void loadPageInto(tab.id, tab.pageUrl || e.url, key, e.title);
  }, [activeTab, entry, layoutKey, loadPageInto]);

  // Restore scroll when switching tabs.
  useEffect(() => {
    const vp = viewportRef.current;
    if (vp) {
      requestAnimationFrame(() => {
        vp.scrollTop = scrollRef.current.get(activeId) ?? 0;
      });
    }
  }, [activeId]);

  // Custom title bar: track maximize state for the restore icon.
  useEffect(() => {
    const win = getCurrentWindow();
    let alive = true;
    win
      .isMaximized()
      .then((v) => alive && setIsMax(v))
      .catch(() => undefined);
    const unlisten = win.onResized(() => {
      win
        .isMaximized()
        .then((v) => alive && setIsMax(v))
        .catch(() => undefined);
    });
    return () => {
      alive = false;
      unlisten.then((f) => f()).catch(() => undefined);
    };
  }, []);

  // RAM meter.
  useEffect(() => {
    let alive = true;
    const tick = () =>
      invoke<number>("get_ram")
        .then((v) => alive && setRam(v))
        .catch(() => undefined);
    void tick();
    const iv = setInterval(tick, 2000);
    return () => {
      alive = false;
      clearInterval(iv);
    };
  }, []);

  // Keyboard shortcuts.
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      const mod = ev.ctrlKey || ev.metaKey;
      if (!mod) {
        if (ev.altKey && ev.key === "ArrowLeft") {
          ev.preventDefault();
          historyNav(activeId, -1);
        } else if (ev.altKey && ev.key === "ArrowRight") {
          ev.preventDefault();
          historyNav(activeId, 1);
        }
        return;
      }
      const k = ev.key.toLowerCase();
      if (k === "l") {
        ev.preventDefault();
        omniRef.current?.focus();
        omniRef.current?.select();
      } else if (k === "t") {
        ev.preventDefault();
        newTab();
      } else if (k === "w") {
        ev.preventDefault();
        closeTab(activeId);
      } else if (k === "r") {
        ev.preventDefault();
        reloadActive();
      } else if (k === "=" || k === "+") {
        ev.preventDefault();
        setZoom((z) => Math.min(2.5, Math.round((z + 0.1) * 10) / 10));
      } else if (k === "-") {
        ev.preventDefault();
        setZoom((z) => Math.max(0.5, Math.round((z - 0.1) * 10) / 10));
      } else if (k === "0") {
        ev.preventDefault();
        setZoom(1);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activeId, closeTab, historyNav, newTab, reloadActive]);

  /* ------------------------------------------------------------ omnibox */

  const suggestions = useMemo(() => {
    const q = omnibox.trim().toLowerCase();
    const out: { label: string; sub: string; url: string; kind: "search" | "page" }[] = [];
    if (!q) return out;
    out.push({ label: omnibox.trim(), sub: "Liquid Search", url: omnibox.trim(), kind: "search" });
    const seen = new Set<string>();
    for (const h of historyItems) {
      if (out.length >= 7) break;
      if (seen.has(h.url)) continue;
      if ((h.url ?? "").toLowerCase().includes(q) || (h.title ?? "").toLowerCase().includes(q)) {
        seen.add(h.url);
        out.push({ label: h.title || h.url, sub: displayUrl(h.url), url: h.url, kind: "page" });
      }
    }
    for (const b of bookmarks) {
      if (out.length >= 7) break;
      if (seen.has(b.url)) continue;
      if ((b.url ?? "").toLowerCase().includes(q) || (b.title ?? "").toLowerCase().includes(q)) {
        seen.add(b.url);
        out.push({ label: b.title || b.url, sub: displayUrl(b.url), url: b.url, kind: "page" });
      }
    }
    return out;
  }, [omnibox, historyItems, bookmarks]);

  const pickSuggestion = (s: { url: string; kind: "search" | "page" }) => {
    if (s.kind === "search") goSearch(activeTab.id, s.url);
    else goUrl(activeTab.id, s.url);
    setOmniFocused(false);
    omniRef.current?.blur();
  };

  const onOmniKey = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSuggIndex((i) => Math.min(suggestions.length - 1, i + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSuggIndex((i) => Math.max(-1, i - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (suggIndex >= 0 && suggestions[suggIndex]) pickSuggestion(suggestions[suggIndex]);
      else {
        submitText(activeTab.id, omnibox);
        setOmniFocused(false);
        omniRef.current?.blur();
      }
    } else if (e.key === "Escape") {
      omniRef.current?.blur();
    }
  };

  /* ----------------------------------------------------------- bookmarks */

  const isBookmarked =
    entry.kind === "page" &&
    bookmarks.some((b) => b.url === (activeTab.pageUrl || entry.url));

  const toggleBookmark = () => {
    if (entry.kind !== "page") return;
    const url = activeTab.pageUrl || entry.url;
    const title = activeTab.page?.title || entry.title;
    setBookmarks((prev) => {
      const next = prev.some((b) => b.url === url)
        ? prev.filter((b) => b.url !== url)
        : [{ url, title }, ...prev];
      saveLS("liquid-bookmarks", next);
      return next;
    });
  };

  /* -------------------------------------------------------------- render */

  const statusText = activeTab.loading
    ? `Loading ${entry.kind === "search" ? "search results" : displayUrl(entry.url)}…`
    : entry.kind === "start"
      ? "Ready — type to search or enter an address"
      : entry.kind === "search"
        ? `${activeTab.results?.results.length ?? 0} results · Liquid Search`
        : activeTab.error
          ? activeTab.error
          : activeTab.page?.title || entry.title;

  return (
    <div className="flex h-screen w-screen select-none flex-col overflow-hidden bg-zinc-950 text-zinc-100">
      {/* custom title bar (window is frameless; drag via data-tauri-drag-region) */}
      <div className="flex h-9 shrink-0 items-stretch bg-zinc-950">
        <div
          data-tauri-drag-region
          className="flex items-center gap-2 pl-3 pr-2"
        >
          <span className="pointer-events-none flex h-5 w-5 items-center justify-center rounded-md bg-gradient-to-br from-cyan-400 to-emerald-500">
            <Droplets className="h-3.5 w-3.5 text-white" strokeWidth={2.4} />
          </span>
          <span className="pointer-events-none text-[13px] font-medium tracking-wide text-zinc-200">
            Liquid
          </span>
          <span className="pointer-events-none max-w-64 truncate text-xs text-zinc-600">
            {entry.kind === "start"
              ? ""
              : entry.kind === "search"
                ? `— ${entry.query ?? ""}`
                : `— ${activeTab.page?.title || entry.title}`}
          </span>
        </div>
        <div data-tauri-drag-region className="min-w-4 flex-1" />
        <div className="flex items-stretch">
          <button
            onClick={() => void getCurrentWindow().minimize().catch(() => undefined)}
            title="Minimize"
            className="flex w-11 items-center justify-center text-zinc-300 transition hover:bg-white/10 hover:text-white"
          >
            <Minus className="h-4 w-4" />
          </button>
          <button
            onClick={() => void getCurrentWindow().toggleMaximize().catch(() => undefined)}
            title={isMax ? "Restore" : "Maximize"}
            className="flex w-11 items-center justify-center text-zinc-300 transition hover:bg-white/10 hover:text-white"
          >
            {isMax ? <Copy className="h-3.5 w-3.5" /> : <Square className="h-3.5 w-3.5" />}
          </button>
          <button
            onClick={() => void getCurrentWindow().close().catch(() => undefined)}
            title="Close"
            className="flex w-11 items-center justify-center text-zinc-300 transition hover:bg-red-600 hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {/* tab strip */}
      <div className="flex items-end gap-1 bg-gradient-to-b from-zinc-900 to-zinc-950 px-2 pt-1.5">
        <div className="flex min-w-0 flex-1 items-end gap-1 overflow-x-auto">
          {tabs.map((t) => {
            const e = entryOf(t);
            const active = t.id === activeId;
            return (
              <button
                key={t.id}
                onClick={() => setActiveId(t.id)}
                className={`group flex w-52 shrink-0 items-center gap-2 rounded-t-xl px-3 py-2 text-left text-[13px] transition ${
                  active
                    ? "bg-zinc-800 text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.08)]"
                    : "text-zinc-400 hover:bg-white/[0.05] hover:text-zinc-200"
                }`}
              >
                {e.kind === "search" ? (
                  <Search className="h-3.5 w-3.5 shrink-0 text-cyan-300" />
                ) : e.kind === "page" ? (
                  <SiteMark url={t.pageUrl || e.url} size="sm" />
                ) : (
                  <Droplets className="h-3.5 w-3.5 shrink-0 text-emerald-300" />
                )}
                <span className="min-w-0 flex-1 truncate">
                  {e.kind === "start"
                    ? "New Tab"
                    : t.page?.title && t.id === activeId
                      ? t.page.title
                      : e.title}
                </span>
                {t.loading && (
                  <RotateCw className="h-3 w-3 shrink-0 animate-spin text-cyan-300" />
                )}
                <span
                  role="button"
                  aria-label="Close tab"
                  onClick={(ev) => {
                    ev.stopPropagation();
                    closeTab(t.id);
                  }}
                  className="rounded-full p-0.5 opacity-0 transition hover:bg-white/15 group-hover:opacity-100"
                >
                  <X className="h-3 w-3" />
                </span>
              </button>
            );
          })}
          <button
            onClick={() => newTab()}
            title="New tab (Ctrl+T)"
            className="mb-1 shrink-0 rounded-full p-1.5 text-zinc-400 transition hover:bg-white/10 hover:text-white"
          >
            <Plus className="h-4 w-4" />
          </button>
        </div>
        <button
          onClick={() => setSidebarOpen((o) => !o)}
          title="History & bookmarks"
          className={`mb-1 rounded-full p-1.5 transition ${
            sidebarOpen
              ? "bg-cyan-500/20 text-cyan-300"
              : "text-zinc-400 hover:bg-white/10 hover:text-white"
          }`}
        >
          <History className="h-4 w-4" />
        </button>
      </div>

      {/* toolbar */}
      <div className="relative flex items-center gap-1.5 border-b border-white/[0.06] bg-zinc-900/80 px-3 py-2">
        <button
          onClick={() => historyNav(activeTab.id, -1)}
          disabled={activeTab.index <= 0}
          title="Back (Alt+Left)"
          className="rounded-full p-2 text-zinc-300 transition hover:bg-white/10 disabled:opacity-30 disabled:hover:bg-transparent"
        >
          <ArrowLeft className="h-4.5 w-4.5" />
        </button>
        <button
          onClick={() => historyNav(activeTab.id, 1)}
          disabled={activeTab.index >= activeTab.entries.length - 1}
          title="Forward (Alt+Right)"
          className="rounded-full p-2 text-zinc-300 transition hover:bg-white/10 disabled:opacity-30 disabled:hover:bg-transparent"
        >
          <ArrowRight className="h-4.5 w-4.5" />
        </button>
        <button
          onClick={reloadActive}
          title="Reload (Ctrl+R)"
          className="rounded-full p-2 text-zinc-300 transition hover:bg-white/10"
        >
          <RotateCw className={`h-4.5 w-4.5 ${activeTab.loading ? "animate-spin" : ""}`} />
        </button>
        <button
          onClick={() => go(activeTab.id, { ...START_ENTRY })}
          title="Home"
          className="rounded-full p-2 text-zinc-300 transition hover:bg-white/10"
        >
          <Home className="h-4.5 w-4.5" />
        </button>

        {/* omnibox */}
        <div className="relative min-w-0 flex-1">
          <div
            className={`flex items-center gap-2.5 rounded-full border bg-white/[0.06] px-4 py-2 transition ${
              omniFocused
                ? "border-cyan-400/60 ring-4 ring-cyan-400/10"
                : "border-white/[0.08] hover:border-white/20"
            }`}
          >
            {entry.kind === "search" ? (
              <Search className="h-4 w-4 shrink-0 text-cyan-300" />
            ) : entry.url.startsWith("https://") ? (
              <Lock className="h-4 w-4 shrink-0 text-emerald-400" />
            ) : (
              <Globe className="h-4 w-4 shrink-0 text-zinc-500" />
            )}
            <input
              ref={omniRef}
              value={omnibox}
              onChange={(e) => {
                setOmnibox(e.target.value);
                setSuggIndex(-1);
              }}
              onFocus={(e) => {
                setOmniFocused(true);
                e.target.select();
              }}
              onBlur={() => {
                window.setTimeout(() => setOmniFocused(false), 120);
              }}
              onKeyDown={onOmniKey}
              placeholder="Search or enter address"
              spellCheck={false}
              className="min-w-0 flex-1 bg-transparent text-sm outline-none"
            />
            {omnibox && omniFocused && (
              <button
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => setOmnibox("")}
                className="shrink-0 rounded-full p-0.5 text-zinc-400 hover:text-white"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          {omniFocused && suggestions.length > 0 && (
            <div className="absolute inset-x-0 top-full z-50 mt-2 overflow-hidden rounded-2xl border border-white/10 bg-zinc-900 shadow-2xl shadow-black/60">
              {suggestions.map((s, i) => (
                <button
                  key={`${s.kind}-${s.url}-${i}`}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => pickSuggestion(s)}
                  onMouseEnter={() => setSuggIndex(i)}
                  className={`flex w-full items-center gap-3 px-4 py-2.5 text-left transition ${
                    i === suggIndex ? "bg-cyan-500/15" : "hover:bg-white/[0.05]"
                  }`}
                >
                  {s.kind === "search" ? (
                    <Search className="h-4 w-4 shrink-0 text-cyan-300" />
                  ) : (
                    <Clock className="h-4 w-4 shrink-0 text-zinc-500" />
                  )}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-sm">{s.label}</span>
                    <span className="block truncate text-xs text-zinc-500">{s.sub}</span>
                  </span>
                  {s.kind === "search" && (
                    <span className="shrink-0 text-[11px] font-medium text-cyan-300">Search</span>
                  )}
                </button>
              ))}
            </div>
          )}
        </div>

        <button
          onClick={toggleBookmark}
          disabled={entry.kind !== "page"}
          title={isBookmarked ? "Remove bookmark" : "Bookmark this page"}
          className="rounded-full p-2 transition hover:bg-white/10 disabled:opacity-30"
        >
          <Star
            className={`h-4.5 w-4.5 ${isBookmarked ? "fill-amber-300 text-amber-300" : "text-zinc-300"}`}
          />
        </button>

        <button
          onClick={() =>
            entry.kind === "page" &&
            void invoke("open_compat_window", {
              url: activeTab.pageUrl || entry.url,
            }).catch(() => undefined)
          }
          disabled={entry.kind !== "page"}
          title="Open with JavaScript (compatibility view)"
          className="rounded-full p-2 transition hover:bg-white/10 disabled:opacity-30"
        >
          <ExternalLink className="h-4.5 w-4.5 text-zinc-300" />
        </button>

        <button
          onClick={() => {
            setCrawlReport("");
            setSettingsOpen(true);
            invoke<IndexStats>("index_stats")
              .then(setIndexStats)
              .catch(() => setIndexStats(null));
          }}
          title="Your search index"
          className="rounded-full p-2 transition hover:bg-white/10"
        >
          <Settings className="h-4.5 w-4.5 text-zinc-300" />
        </button>

        {activeTab.loading && (
          <div className="absolute inset-x-0 bottom-0 h-[2px] overflow-hidden">
            <div className="loading-bar h-full w-2/5 rounded-full bg-gradient-to-r from-cyan-400 to-emerald-400" />
          </div>
        )}
      </div>

      {/* bookmarks bar */}
      {bookmarks.length > 0 && (
        <div className="flex items-center gap-1 overflow-x-auto border-b border-white/[0.05] bg-zinc-900/50 px-3 py-1">
          <Bookmark className="h-3.5 w-3.5 shrink-0 text-zinc-500" />
          {bookmarks.map((b) => (
            <button
              key={b.url}
              onClick={() => goUrl(activeTab.id, b.url)}
              title={b.url}
              className="flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-1 text-xs text-zinc-300 transition hover:bg-white/10 hover:text-white"
            >
              <SiteMark url={b.url} size="sm" />
              <span className="max-w-40 truncate">{b.title || hostOf(b.url)}</span>
            </button>
          ))}
        </div>
      )}

      {/* content + sidebar */}
      <div className="flex min-h-0 flex-1">
        <main className="flex min-w-0 flex-1 flex-col">
          <div
            ref={viewportRef}
            onScroll={(e) => {
              scrollRef.current.set(activeId, e.currentTarget.scrollTop);
            }}
            className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto bg-zinc-950"
          >
            {entry.kind === "start" ? (
              <StartPage
                query={startQuery}
                setQuery={setStartQuery}
                onSearch={() => submitText(activeTab.id, startQuery)}
                onOpen={(u) => goUrl(activeTab.id, u)}
                recents={historyItems}
              />
            ) : entry.kind === "search" ? (
              activeTab.error && !activeTab.loading ? (
                <ErrorView
                  message={activeTab.error}
                  onRetry={reloadActive}
                  onHome={() => go(activeTab.id, { ...START_ENTRY })}
                />
              ) : (
                <SearchResultsView
                  resp={activeTab.results}
                  loading={activeTab.loading}
                  onOpen={(u) => goUrl(activeTab.id, u)}
                  images={
                    activeTab.results
                      ? imageCache[activeTab.results.query]?.data ?? null
                      : null
                  }
                  imagesLoading={
                    activeTab.results
                      ? imageCache[activeTab.results.query]?.loading ?? false
                      : false
                  }
                  onLoadImages={() =>
                    activeTab.results && void loadImages(activeTab.results.query)
                  }
                />
              )
            ) : activeTab.error && !activeTab.loading ? (
              <ErrorView
                message={activeTab.error}
                onRetry={reloadActive}
                onHome={() => go(activeTab.id, { ...START_ENTRY })}
              />
            ) : activeTab.page ? (
              <PageView
                page={activeTab.page}
                onNavigate={(u) => goUrl(activeTab.id, u)}
                onOpenCompat={(u) =>
                  void invoke("open_compat_window", { url: u }).catch(() => undefined)
                }
              />
            ) : (
              <div className="flex h-full items-center justify-center bg-zinc-950">
                <RotateCw className="h-6 w-6 animate-spin text-cyan-300" />
              </div>
            )}
            <div className="h-6 bg-zinc-950" />
          </div>
        </main>

        {sidebarOpen && (
          <aside className="flex w-80 shrink-0 flex-col border-l border-white/[0.08] bg-zinc-900">
            <div className="flex items-center gap-1 border-b border-white/[0.06] p-2">
              <button
                onClick={() => setSidebarTab("history")}
                className={`flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition ${
                  sidebarTab === "history" ? "bg-cyan-500/20 text-cyan-200" : "text-zinc-400 hover:bg-white/[0.06]"
                }`}
              >
                <History className="h-3.5 w-3.5" /> History
              </button>
              <button
                onClick={() => setSidebarTab("bookmarks")}
                className={`flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium transition ${
                  sidebarTab === "bookmarks" ? "bg-cyan-500/20 text-cyan-200" : "text-zinc-400 hover:bg-white/[0.06]"
                }`}
              >
                <Bookmark className="h-3.5 w-3.5" /> Bookmarks
              </button>
              <button
                onClick={() => setSidebarOpen(false)}
                className="ml-auto rounded-full p-1.5 text-zinc-400 hover:bg-white/10 hover:text-white"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-2">
              {sidebarTab === "history" ? (
                historyItems.length === 0 ? (
                  <p className="p-3 text-sm text-zinc-500">No history yet. Pages you visit will appear here.</p>
                ) : (
                  <ul className="space-y-0.5">
                    {historyItems.map((h) => (
                      <li key={h.url}>
                        <button
                          onClick={() => goUrl(activeTab.id, h.url)}
                          className="flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition hover:bg-white/[0.06]"
                        >
                          <SiteMark url={h.url} size="sm" />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-[13px]">{h.title || h.url}</span>
                            <span className="block truncate text-[11px] text-zinc-500">
                              {displayUrl(h.url)} · {new Date(h.time).toLocaleDateString()}
                            </span>
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                )
              ) : bookmarks.length === 0 ? (
                <p className="p-3 text-sm text-zinc-500">
                  No bookmarks yet. Use the star in the toolbar to save a page.
                </p>
              ) : (
                <ul className="space-y-0.5">
                  {bookmarks.map((b) => (
                    <li key={b.url} className="group flex items-center gap-1 rounded-xl px-2.5 py-1 hover:bg-white/[0.06]">
                      <button
                        onClick={() => goUrl(activeTab.id, b.url)}
                        className="flex min-w-0 flex-1 items-center gap-2.5 py-1 text-left"
                      >
                        <SiteMark url={b.url} size="sm" />
                        <span className="min-w-0">
                          <span className="block truncate text-[13px]">{b.title || b.url}</span>
                          <span className="block truncate text-[11px] text-zinc-500">{displayUrl(b.url)}</span>
                        </span>
                      </button>
                      <button
                        onClick={() => {
                          setBookmarks((prev) => {
                            const next = prev.filter((x) => x.url !== b.url);
                            saveLS("liquid-bookmarks", next);
                            return next;
                          });
                        }}
                        className="rounded-full p-1 text-zinc-500 opacity-0 transition hover:bg-white/10 hover:text-white group-hover:opacity-100"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>

            {sidebarTab === "history" && historyItems.length > 0 && (
              <div className="border-t border-white/[0.06] p-2">
                <button
                  onClick={() => {
                    setHistoryItems([]);
                    saveLS("liquid-history", []);
                  }}
                  className="flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs text-rose-300 transition hover:bg-rose-500/10"
                >
                  <Trash2 className="h-3.5 w-3.5" /> Clear history
                </button>
              </div>
            )}
          </aside>
        )}
      </div>

      {/* status bar */}
      <footer className="flex items-center gap-3 border-t border-white/[0.06] bg-zinc-900 px-3 py-1.5 text-xs">
        <span className="min-w-0 flex-1 truncate text-zinc-400">{statusText}</span>
        <span className="hidden items-center gap-1.5 text-zinc-600 lg:flex">
          <Gauge className="h-3.5 w-3.5" /> Liquid engine · no JS · no images
        </span>
        <div className="flex items-center gap-1 text-zinc-400">
          <button
            onClick={() => setZoom((z) => Math.max(0.5, Math.round((z - 0.1) * 10) / 10))}
            className="rounded-full p-1 hover:bg-white/10 hover:text-white"
            title="Zoom out (Ctrl+-)"
          >
            <Minus className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={() => setZoom(1)}
            className="min-w-11 rounded-full px-1 py-0.5 text-center hover:bg-white/10 hover:text-white"
            title="Reset zoom (Ctrl+0)"
          >
            {Math.round(zoom * 100)}%
          </button>
          <button
            onClick={() => setZoom((z) => Math.min(2.5, Math.round((z + 0.1) * 10) / 10))}
            className="rounded-full p-1 hover:bg-white/10 hover:text-white"
            title="Zoom in (Ctrl+=)"
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </div>
        <span
          className="flex items-center gap-1.5 rounded-full bg-emerald-500/10 px-2.5 py-1 font-medium text-emerald-300 ring-1 ring-emerald-400/20"
          title="Live working-set memory of the Liquid process"
        >
          <Gauge className="h-3.5 w-3.5" />
          {ram !== null ? `${ram.toFixed(1)} MB RAM` : "— MB RAM"}
        </span>
      </footer>

      {/* search index */}
      {settingsOpen && (
        <div
          className="fixed inset-0 z-[100] flex items-center justify-center bg-black/60 p-6 backdrop-blur-sm"
          onMouseDown={() => setSettingsOpen(false)}
        >
          <div
            className="animate-fade w-full max-w-lg rounded-3xl border border-white/10 bg-zinc-900 p-6 shadow-2xl"
            onMouseDown={(e) => e.stopPropagation()}
          >
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-gradient-to-br from-cyan-400 to-emerald-500">
                <Search className="h-4.5 w-4.5 text-white" />
              </div>
              <div>
                <h2 className="text-sm font-semibold">Your search index</h2>
                <p className="text-xs text-zinc-500">
                  Liquid crawls sites you choose and searches them locally
                </p>
              </div>
              <button
                onClick={() => setSettingsOpen(false)}
                className="ml-auto rounded-full p-1.5 text-zinc-400 hover:bg-white/10 hover:text-white"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <p className="mt-4 text-xs leading-relaxed text-zinc-400">
              This is Liquid&apos;s own index: pages are crawled on this machine,
              ranked with BM25, and searched before any online source. Coverage is
              exactly what you crawl, so add sites you care about (your docs, your
              blog, a favorite wiki).
            </p>

            <div className="mt-4 flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-3 py-2 text-xs">
              <span className="h-2 w-2 rounded-full bg-emerald-400" />
              {indexStats ? (
                <span className="text-zinc-300">
                  {indexStats.docs} pages · {indexStats.terms} terms indexed
                </span>
              ) : (
                <span className="text-zinc-500">index not loaded</span>
              )}
              {indexStats && indexStats.docs > 0 && (
                <button
                  onClick={async () => {
                    try {
                      const s = await invoke<IndexStats>("clear_index");
                      setIndexStats(s);
                      setCrawlReport("Index cleared.");
                    } catch (e) {
                      setCrawlReport(`Clear failed: ${String(e)}`);
                    }
                  }}
                  className="ml-auto rounded-full px-2 py-0.5 text-rose-300 transition hover:bg-rose-500/10"
                >
                  Clear
                </button>
              )}
            </div>

            <label className="mt-4 block text-xs font-medium text-zinc-400">
              Site to crawl
              <input
                value={crawlUrl}
                onChange={(e) => setCrawlUrl(e.target.value)}
                placeholder="https://doc.rust-lang.org/book/"
                spellCheck={false}
                onKeyDown={(e) => {
                  if (e.key === "Enter") (e.currentTarget as HTMLInputElement).blur();
                }}
                className="mt-1.5 w-full rounded-xl border border-white/10 bg-white/[0.05] px-3 py-2 font-mono text-xs text-zinc-200 outline-none transition focus:border-cyan-400/60 focus:ring-4 focus:ring-cyan-400/10"
              />
            </label>

            <div className="mt-3 flex flex-wrap items-end gap-4 text-xs text-zinc-400">
              <label className="flex items-center gap-2">
                Pages
                <select
                  value={crawlPages}
                  onChange={(e) => setCrawlPages(Number(e.target.value))}
                  className="rounded-lg border border-white/10 bg-zinc-800 px-2 py-1 text-zinc-200 outline-none"
                >
                  {[25, 50, 100, 200].map((n) => (
                    <option key={n} value={n}>
                      {n}
                    </option>
                  ))}
                </select>
              </label>
              <label className="flex items-center gap-2">
                Depth
                <select
                  value={crawlDepth}
                  onChange={(e) => setCrawlDepth(Number(e.target.value))}
                  className="rounded-lg border border-white/10 bg-zinc-800 px-2 py-1 text-zinc-200 outline-none"
                >
                  {[1, 2, 3].map((n) => (
                    <option key={n} value={n}>
                      {n}
                    </option>
                  ))}
                </select>
              </label>
              <span className="text-[11px] text-zinc-600">
                same site only · respects robots.txt
              </span>
            </div>

            <div className="mt-4 flex items-center gap-3">
              <button
                disabled={crawling || !crawlUrl.trim()}
                onClick={async () => {
                  if (crawling || !crawlUrl.trim()) return;
                  setCrawling(true);
                  setCrawlReport("");
                  try {
                    const r = await invoke<CrawlReport>("crawl_site", {
                      url: crawlUrl.trim(),
                      maxPages: crawlPages,
                      maxDepth: crawlDepth,
                    });
                    setCrawlReport(
                      `Crawled ${r.pagesCrawled} pages · indexed ${r.pagesIndexed}` +
                        (r.failed ? ` · ${r.failed} failed` : "") +
                        ` · ${(r.tookMs / 1000).toFixed(1)}s`,
                    );
                    const s = await invoke<IndexStats>("index_stats");
                    setIndexStats(s);
                  } catch (e) {
                    setCrawlReport(`Crawl failed: ${String(e)}`);
                  } finally {
                    setCrawling(false);
                  }
                }}
                className="flex items-center gap-2 rounded-full bg-gradient-to-r from-cyan-500 to-emerald-500 px-4 py-2 text-xs font-medium text-white transition hover:brightness-110 disabled:opacity-40"
              >
                {crawling ? (
                  <>
                    <RotateCw className="h-3.5 w-3.5 animate-spin" /> Crawling…
                  </>
                ) : (
                  <>
                    <Plus className="h-3.5 w-3.5" /> Crawl &amp; index
                  </>
                )}
              </button>
              {crawlReport && <span className="min-w-0 flex-1 truncate text-xs text-zinc-400">{crawlReport}</span>}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

/* ------------------------------------------------------------ error view */

function ErrorView({
  message,
  onRetry,
  onHome,
}: {
  message: string;
  onRetry: () => void;
  onHome: () => void;
}) {
  return (
    <div className="flex min-h-full items-center justify-center bg-zinc-950 px-6 text-zinc-100">
      <div className="animate-fade w-full max-w-md rounded-3xl border border-white/10 bg-white/[0.04] p-8 text-center">
        <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-2xl bg-rose-500/15">
          <AlertTriangle className="h-6 w-6 text-rose-300" />
        </div>
        <h2 className="text-lg font-semibold">Couldn&apos;t load this page</h2>
        <p className="mt-2 break-all font-mono text-xs leading-relaxed text-zinc-500">
          {message}
        </p>
        <p className="mt-3 text-sm text-zinc-400">
          Check the address and your connection, then try again.
        </p>
        <div className="mt-6 flex justify-center gap-2">
          <button
            onClick={onRetry}
            className="rounded-full bg-gradient-to-r from-cyan-500 to-emerald-500 px-4 py-2 text-sm font-medium text-white transition hover:brightness-110"
          >
            Retry
          </button>
          <button
            onClick={onHome}
            className="rounded-full border border-white/15 px-4 py-2 text-sm text-zinc-200 transition hover:bg-white/10"
          >
            Home
          </button>
        </div>
      </div>
    </div>
  );
}
