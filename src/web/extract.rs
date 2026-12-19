use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub title: String,
    pub url: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub url: String,
    pub title: String,
    pub content: String,
    pub links: Vec<Link>,
    pub published: Option<String>,
    pub modified: Option<String>,
    pub fetched_at: String,
    pub bytes: usize,
    pub truncated: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}
pub fn id(url: &str) -> String {
    format!("page_{}", &super::hash(url)[..24])
}
pub fn plain(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect()
}
fn selector(s: &str) -> Selector {
    Selector::parse(s).expect("static valid selector")
}
fn meta(html: &Html, names: &[&str]) -> Option<String> {
    html.select(&selector("meta")).find_map(|e| {
        let name = e
            .value()
            .attr("property")
            .or_else(|| e.value().attr("name"))?;
        names
            .contains(&name)
            .then(|| e.value().attr("content").map(str::to_owned))
            .flatten()
    })
}
fn newline(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}
fn children(
    element: ElementRef<'_>,
    base: &reqwest::Url,
    out: &mut String,
    links: &mut Vec<Link>,
    depth: usize,
) {
    for child in element.children() {
        if let Some(text) = child.value().as_text() {
            out.push_str(&text.text);
        } else if let Some(e) = ElementRef::wrap(child) {
            render(e, base, out, links, depth + 1);
        }
        if out.len() > 4 * 1024 * 1024 {
            break;
        }
    }
}
fn render(
    element: ElementRef<'_>,
    base: &reqwest::Url,
    out: &mut String,
    links: &mut Vec<Link>,
    depth: usize,
) {
    if depth > 100 {
        return;
    }
    let name = element.value().name();
    if matches!(
        name,
        "script" | "style" | "noscript" | "nav" | "footer" | "svg" | "form" | "iframe" | "button"
    ) || element.value().attr("hidden").is_some()
        || element.value().attr("aria-hidden") == Some("true")
    {
        return;
    }
    let block = matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "main"
            | "blockquote"
            | "dl"
            | "dt"
            | "dd"
            | "ul"
            | "ol"
            | "table"
            | "tr"
    );
    if block {
        newline(out);
    }
    match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            newline(out);
            out.push_str(&"#".repeat(name.as_bytes()[1] as usize - b'0' as usize));
            out.push(' ');
            children(element, base, out, links, depth);
            newline(out);
        }
        "pre" => {
            newline(out);
            let text = element.text().collect::<String>();
            // Fence length must exceed source backticks to preserve real code.
            let fence = "`".repeat(
                text.split(|c| c != '`')
                    .map(str::len)
                    .max()
                    .unwrap_or(0)
                    .max(2)
                    + 1,
            );
            let lang = element
                .select(&selector("code"))
                .next()
                .and_then(|c| c.value().attr("class"))
                .and_then(|c| {
                    c.split_whitespace()
                        .find_map(|s| s.strip_prefix("language-"))
                })
                .filter(|s| {
                    s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                })
                .unwrap_or("");
            out.push_str(&format!("{fence}{lang}\n{text}\n{fence}\n"));
        }
        "code" => {
            out.push('`');
            children(element, base, out, links, depth);
            out.push('`');
        }
        "br" => out.push('\n'),
        "li" => {
            newline(out);
            out.push_str("- ");
            children(element, base, out, links, depth);
            newline(out);
        }
        "a" => {
            let title = plain(&element.text().collect::<String>(), 200);
            if let Some(url) = element
                .value()
                .attr("href")
                .and_then(|u| base.join(u).ok())
                .filter(|u| super::transport::validate_url(u).is_ok())
            {
                if !title.is_empty() {
                    out.push_str(&format!("[{title}]({url})"));
                    if links.len() < 200 {
                        links.push(Link {
                            title,
                            url: url.into(),
                        });
                    }
                }
            } else {
                children(element, base, out, links, depth);
            }
        }
        "table" => {
            let mut first = true;
            for row in element.select(&selector("tr")) {
                let cells = row
                    .select(&selector("th,td"))
                    .map(|e| {
                        let mut text = String::new();
                        children(e, base, &mut text, links, depth);
                        plain(&text, usize::MAX).replace('|', "\\|")
                    })
                    .collect::<Vec<_>>();
                if cells.is_empty() {
                    continue;
                }
                out.push_str(&format!("| {} |\n", cells.join(" | ")));
                if first {
                    out.push_str(&format!("| {} |\n", vec!["---"; cells.len()].join(" | ")));
                    first = false;
                }
            }
        }
        _ => children(element, base, out, links, depth),
    }
    if block {
        newline(out);
    }
}
pub fn extract(url: &str, bytes: &[u8], content_type: &str) -> Result<Page, String> {
    let base = reqwest::Url::parse(url).map_err(|_| "Invalid page URL")?;
    let body = String::from_utf8_lossy(bytes);
    if content_type.contains("pdf") || bytes.starts_with(b"%PDF-") {
        return Err("PDF requires the PDF extraction backend".into());
    }
    let (title, content, mut links, published, modified) = if content_type.contains("html")
        || body.trim_start().starts_with("<!DOCTYPE")
        || body.trim_start().starts_with("<html")
    {
        let html = Html::parse_document(&body);
        let title = html
            .select(&selector("title"))
            .next()
            .map(|e| plain(&e.text().collect::<String>(), 300))
            .unwrap_or_default();
        let root = html
            .select(&selector(
                "main,article,[role=main],.markdown-body,.docblock",
            ))
            .max_by_key(|e| e.text().map(str::len).sum::<usize>())
            .or_else(|| html.select(&selector("body")).next())
            .unwrap_or_else(|| html.root_element());
        let mut content = String::new();
        let mut links = Vec::new();
        render(root, &base, &mut content, &mut links, 0);
        (
            title,
            content,
            links,
            meta(&html, &["article:published_time", "date", "datePublished"]),
            meta(
                &html,
                &["article:modified_time", "last-modified", "dateModified"],
            ),
        )
    } else if content_type.starts_with("text/")
        || content_type.contains("json")
        || content_type.is_empty()
    {
        (String::new(), body.into_owned(), vec![], None, None)
    } else {
        return Err(format!("Unsupported page content type: {content_type}"));
    };
    let mut seen = HashSet::new();
    links.retain(|l| seen.insert(l.url.clone()));
    // Collapse HTML whitespace without flattening paragraphs or fenced code.
    let html = content_type.contains("html");
    let mut in_code = false;
    let mut previous_blank = false;
    let mut lines = Vec::new();
    for line in content.lines() {
        let fence = line.trim_start().starts_with("```");
        let line = if in_code || fence || !html {
            line.to_owned()
        } else {
            plain(line, usize::MAX)
        };
        if fence {
            in_code = !in_code;
        }
        let blank = line.trim().is_empty();
        if !blank || !previous_blank || in_code {
            lines.push(line);
        }
        previous_blank = blank;
    }
    let content = lines
        .join("\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>();
    let truncated = content.len() > 2 * 1024 * 1024;
    let content = super::clip_bytes(&content, 2 * 1024 * 1024)
        .trim()
        .to_owned();
    Ok(Page {
        id: id(url),
        url: url.into(),
        title,
        content,
        links,
        published,
        modified,
        fetched_at: chrono::Utc::now().to_rfc3339(),
        bytes: bytes.len(),
        truncated,
        etag: None,
        last_modified: None,
    })
}
