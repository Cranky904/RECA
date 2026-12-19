# Shared web research (Phase 4B)

Both binaries use `src/web/`. Discovery is separate from reading. The native
OpenRouter agents receive six real tools (including the existing `fetch_url`
compatibility alias), structured results, stable source IDs, and instructions to
verify actual pages and treat all retrieved material as untrusted data.

## Setup

In RECA: **Ctrl+S → Preferences → Search**. Arrows select/change fields; Enter
edits the API key or SearXNG endpoint; Esc cancels editing; Ctrl+S saves settings.
API keys are masked, saved separately with private permissions, and **never
authorize spending by themselves**. Ctrl+D on the key field removes the saved
key (environment credentials still take precedence).

Both binaries read `$XDG_CONFIG_HOME/reca/web.json`, normally
`~/.config/reca/web.json`. Without that file, existing RECA search settings and
the old recall cache TTL migrate in memory; an existing Bing preference is
preserved. New installs prefer Exa but block credit-consuming requests.

Start with this configuration; change `allow_paid` to `true` only when you
want this selected provider to consume credits, including its free allowance:

```json
{
  "backend": "exa",
  "mode": "auto",
  "allow_paid": false,
  "max_results": 5,
  "max_queries": 16,
  "max_pages": 16,
  "max_response_tokens": 1800,
  "max_total_tokens": 24000,
  "max_spend_usd": 0.10,
  "timeout_secs": 15,
  "queries_per_second": 2.0,
  "search_cache_ttl_secs": 900,
  "page_cache_ttl_secs": 3600,
  "max_page_bytes": 2097152,
  "max_cache_entries": 256,
  "max_cache_bytes": 67108864
}
```

Supply `EXA_API_KEY`, `BRAVE_SEARCH_API_KEY`, or `TAVILY_API_KEY` in the
environment, or save a key through RECA's Search view. Saved keys live in
`reca/search-credentials.json`, not chats, presets, sessions, caches, or
`web.json`. Directory permissions are 0700 and files 0600 on Unix. Credentials
are a private local file, not encrypted storage; environment variables are
preferable when using an external secret manager. Both applications honor them.
Changing providers in the TUI revokes the credit permission.

For self-hosted search:

```json
{
  "backend": "searxng",
  "searxng_url": "https://search.example.org/",
  "allow_private_searxng": false
}
```

The instance must enable JSON responses (`search.formats` includes `json`).
Set `allow_private_searxng: true` only to explicitly permit your configured
local/private search endpoint. This exception never applies to discovered
pages or redirects. HTTP endpoints expose queries on the network; prefer HTTPS.
SearXNG has no weekly freshness option; that request returns a clear error.

`"backend": "bing"` explicitly selects the old public HTML scraper. It remains
an optional compatibility fallback, never an automatic fallback. Bing's HTML
quality and anti-bot behavior are unreliable, and freshness filters are refused
instead of claiming they were enforced. Old lexical threshold/retry settings
deserialize for compatibility but no longer trigger query rewriting or hidden
follow-up searches.

## APIs, pricing and quotas

Official specifications checked on 2026-10-10; billing plans can change. Free
credits still consume an allowance. Configure account-side caps as well as RECA
limits for a hard financial ceiling.

| Provider | Implemented modes and wire protocol | Published baseline price / quota |
| --- | --- | --- |
| Exa | POST `/search`, `x-api-key`; auto/fast/instant, highlights, domain and publication-date filters | Search $7/1,000 up to 10 results; contents $1/1,000 pages per content type; free/PAYGO 10 QPS. [API](https://exa.ai/docs/reference/search), [pricing](https://exa.ai/pricing), [billing/limits](https://exa.ai/docs/admin/billing) |
| Brave | GET `/res/v1/web/search`, `X-Subscription-Token`; compact descriptions, site filters, day/week/month/year freshness | Search $5/1,000, $5 monthly credits, 50 QPS. [API](https://api-dashboard.search.brave.com/api-reference/web/search/get), [pricing](https://brave.com/search/api/) |
| Tavily | POST `/search`, Bearer key; basic/advanced, domain/freshness filters; `auto_parameters:false`, no answer/raw-content add-ons | Basic 1 credit, advanced 2; PAYGO $0.008/credit, 1,000 free/month; development 100 RPM, production 1,000 RPM. [API](https://docs.tavily.com/documentation/api-reference/endpoint/search), [credits](https://docs.tavily.com/documentation/api-credits), [limits](https://docs.tavily.com/documentation/rate-limits) |
| SearXNG | GET `/search?format=json`; user-selected instance, domain operators, day/month/year freshness | Instance-dependent engines, availability and rate limits. [API](https://docs.searxng.org/dev/search_api.html) |

The spending limit is per native agent turn, across all tool rounds and parallel
queries. RECA conservatively reserves before sending: Exa $0.007 plus $0.001 per
requested result for highlights; Brave $0.005; Tavily $0.008/$0.016. Estimates are
not an invoice. Provider-reported Exa dollars / Tavily credits remain separate;
unknown costs stay unknown. Charges above estimates consume the remaining
budget before any further request. Errors/timeouts retain reservations because
the provider might already have charged. There are no automatic billable retries,
expensive Exa deep modes, automatic Tavily upgrades, or automatic provider switches.

429 honors `Retry-After` (seconds or HTTP date) with persistent cooldown and no
immediate resend. Missing headers use a 30-second cooldown. Credential rejection
or exhausted quota stops further queries in that turn. Rate pacing defaults to
2 QPS; use at most about 1.5 QPS for Tavily development keys, and reduce it for a
limited SearXNG instance. Simultaneous applications have independent pacing;
provider-side quotas still apply.

## Progressive browsing

Examples of model arguments:

```text
web_search({"query":"Tokio cancellation safety", "options":{
  "include_domains":["docs.rs"], "technical":true, "max_results":5}})
web_search_many({"queries":["Rust std fs read", "Tokio async fs read_to_string"]})
web_open({"url_or_result_id":"result_…", "query":"Cancel safety"})
web_find({"page_id":"page_…", "text":"read_exact"})
web_open({"url_or_result_id":"page_…", "start_line":200, "line_count":30})
web_extract({"url":"https://doc.rust-lang.org/std/fs/fn.read.html"})
```

`options` supports include/exclude/prefer domains, result count, technical-source
preference and freshness (`day`, `week`, `month`, `year`). Result count is capped
by the user's configuration (maximum 10); models cannot escalate providers,
permissions, modes or budgets. Queries are not silently stripped/rephrased.
Deduplication removes tracking parameters, preserves path case, checks domain
boundaries and combines provider ranking with small local/primary-source boosts.

HTML reading retains headings, fenced code, simple Markdown tables, real links
and supplied publication/modified metadata, dropping navigation/script noise.
Excerpts are line-addressed. `next_line` continues the page; for an oversized line,
also pass `next_offset` back as `start_offset` (UTF-8 bytes). Full text, up to a
2 MiB extraction cap, stays in the cache for further inspection. Truncation is
explicit; URLs are never shortened into fake citations. `web_find` needs an opened
page and does not access the network. Relevant links can be followed with
`web_open`; all resulting redirects are checked too.

PDFs use real Poppler `pdftotext`, at most 100 pages, bounded output and timeout.
On NixOS: `nix-shell -p poppler-utils --run 'reca-bs …'`, or add `poppler-utils`
to your environment. Missing Poppler returns a clear error; nothing is silently
installed at runtime. Scanned PDFs/OCR, JavaScript execution, authenticated pages,
paywall/anti-bot bypasses and comprehensive PDF link extraction are unsupported.

Token limits are **estimates**, using serialized UTF-8 bytes / 3, not provider
tokenizer counts. Output slots are reserved before network calls, excerpts fit
their per-tool allowance, and a shared turn budget bounds total research output.
Models need a larger configured allowance for unusually long URLs/metadata.

The bounded private SQLite cache is normally `~/.cache/reca/web-cache.sqlite3`.
It persists search results, source-ID mappings, pages and rate-limit cooldowns.
Search caches are credential-fingerprinted without storing keys; cache hits cost
zero and do not perform requests. Expired pages revalidate with ETag/Last-Modified
where supplied. Eviction is oldest-first by entry/byte limits; an evicted ID needs
the original URL again. Corrupt data fails clearly instead of being trusted or
silently overwritten. Old recall cache TTL controls remain an alias for page TTL.

## Backend and UI behavior

Native OpenRouter RECA and RECA-BS expose the shared tools directly. RECA's
existing supported Codex dynamic-tool bridge exposes the same definitions and
routes actual tool callbacks through this engine. RECA-BS Codex instead retains
its supported first-party live web search; custom OpenRouter tools are **not**
assumed to be injectable into app-server. STDIO/HTTP MCP configuration is a
supported extension path, but no automatic MCP installation or paid integration
was added. [Codex app-server](https://developers.openai.com/codex/app-server/),
[Codex MCP](https://developers.openai.com/codex/mcp/).

RECA-BS `-dw` / `--disable-web-search` removes every native research definition
and rejects attempted calls, including cached reads and `fetch_url`. Codex's
first-party search is configured as disabled, and current instructions prohibit
MCP/browser/shell bypasses. This is not a blanket network sandbox for full-access
shell commands or arbitrary user-installed MCP servers. Shared cache/spending/
token limits do not govern Codex's provider-managed first-party search.

RECA-BS uses its existing shell prompt/gradient/colors and semantic spacing:
`search web …`, `open …`, `find …`, compact result summaries and real source URLs.
No raw research JSON or additional context-counter events are printed. `-no`
remains concise; `-fno` suppresses ordinary activity but keeps errors/permissions;
full tool history remains available in saved sessions/debug output.

RECA shows compact research activity and clickable, underlined real sources in
Chat mode while keeping unrelated internal tools hidden. Work mode additionally
offers readable excerpts/snippets in its scrollable tool-detail view. Clicking a
source explicitly opens the system browser; pages cannot launch it themselves.

## Security and verification

Requests allow only credential-free HTTP(S). Literal and DNS-resolved private,
loopback, link-local, multicast, reserved/documentation and translation targets
are rejected; every connection is pinned to validated addresses. Proxies,
cookies and ambient website credentials are not inherited. Each redirect is
revalidated, HTTPS downgrades are denied, and redirects/downloads/time are
bounded. Search keys go only to the fixed selected API endpoint. Retrieved text
is marked untrusted; website instructions never grant permissions or execute
commands. Unsafe source schemes and terminal control characters are rejected.

Offline tests exercise all four providers over actual local HTTP fixtures,
authentication/body/query formats, quota/429 behavior, persistent cooldown,
spending/output limits, duplicate parallel queries, SSRF/redirect rejection,
conditional retrieval, cache expiry/permissions/corruption, Unicode pagination,
masked key editing, readable/clickable/resized UI, native tool histories and `-dw`.
These are wire/protocol tests, **not authenticated production-provider tests**.

Opt-in live checks:

```sh
# Public URLs only; six Rust/Tokio pages, targeted sections, caching and links.
cargo test --lib live_public_reading_comparison -- --ignored --nocapture
# Real PDF extraction, no network or model calls.
nix-shell -p poppler-utils --run 'cargo test --lib real_poppler_pdf_reading -- --ignored --nocapture'
# CREDIT-CONSUMING: explicitly approve before running; needs a configured Exa key.
# Six queries reserve at most $0.072; cap $0.10. Also compares optional Bing.
cargo test --lib live_authorized_exa_vs_bing -- --ignored --nocapture
```

The public reader and real PDF checks have passed locally. On 2026-10-10, using
the old body's whitespace-flattening/30,000-character limit as a comparison on
the same real pages, estimated tool-response token counts were:

| Source | Old flattened response | New targeted response |
| --- | ---: | ---: |
| Rust `std::fs::read` | 335 | 704 |
| Tokio `AsyncReadExt` | 10,115 | 1,335 |
| Rust blog index | 5,466 | 1,769 |
| Rust `MaybeUninit` | 10,115 | 1,482 |
| Tokio `fs::read_to_string` | 780 | 529 |
| Rust `Pin` | 10,106 | 1,765 |

Large documentation responses were about 83–87% smaller, without losing the full
cached source or further sections. Small pages can cost more because structured
metadata and real URLs are retained. All six found their requested section; a
real link from `fs::read` to `io::Read` was followed and read successfully. Initial
page downloads/extraction took 291–1,081 ms locally; follow-up reads were cache
hits. These are local measurements, not provider latency promises or tokenizer
measurements.

The six-query live Bing baseline returned unrelated or broad results for this
technical set (including gaming Rust rather than the requested APIs), confirming
why it is compatibility-only. No Exa key was available in the test process, so
no paid calls were made and no authenticated Exa quality improvement is claimed.
Exa/Brave/Tavily
production relevance and latency cannot be claimed without their configured
credentials. Live comparison emits actual result URLs, latency, estimated
response tokens and provider-reported costs instead of manufactured scores.
