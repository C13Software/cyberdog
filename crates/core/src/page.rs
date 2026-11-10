use serde::Serialize;
use url::Url;

use crate::render::render_document;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Navigated {
        url: String,
        title: String,
        rewritten: bool,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Inline {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

impl Inline {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            href: None,
        }
    }

    pub fn link(text: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            href: Some(href.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph { inlines: Vec<Inline> },
    Pre { text: String },
    ListItem { text: String },
    Image { alt: String, src: String },
    Quote { text: String },
    Rule,
}

#[derive(Clone, Debug, Serialize)]
pub struct Page {
    pub url: String,
    pub requested_url: String,
    pub title: String,
    pub html: String,
    #[serde(skip)]
    pub source_html: String,
    pub status: u16,
    pub content_type: String,
    pub rewritten: bool,
    pub scripts_run: Vec<String>,
    pub blocked: bool,
    pub errors: Vec<String>,
    pub blocks: Vec<Block>,
    pub same_domains: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkSnap {
    pub text: String,
    pub href: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub links: Vec<LinkSnap>,
    pub rewritten: bool,
    pub blocked: bool,
    pub scripts_run: Vec<String>,
    pub errors: Vec<String>,
}

impl Page {
    pub fn new(
        url: &str,
        requested_url: &str,
        title: impl Into<String>,
        html: impl Into<String>,
        source_html: impl Into<String>,
        status: u16,
        content_type: &str,
        rewritten: bool,
        scripts_run: Vec<String>,
        blocked: bool,
        errors: Vec<String>,
        same_domains: Vec<String>,
    ) -> Self {
        let html = html.into();
        let base =
            Url::parse(url).unwrap_or_else(|_| Url::parse("https://example.invalid/").unwrap());
        let blocks = render_document(&html, &base);
        Self {
            url: url.to_string(),
            requested_url: requested_url.to_string(),
            title: title.into(),
            html,
            source_html: source_html.into(),
            status,
            content_type: content_type.to_string(),
            rewritten,
            scripts_run,
            blocked,
            errors,
            blocks,
            same_domains,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        use scraper::{Html, Selector};
        let document = Html::parse_document(&self.html);
        let text = collapse(&document.root_element().text().collect::<String>());
        let text = text.chars().take(100_000).collect();
        let mut links = Vec::new();
        if let Ok(selector) = Selector::parse("a[href]") {
            let base = Url::parse(&self.url).ok();
            for anchor in document.select(&selector) {
                let href = anchor.value().attr("href").unwrap_or("");
                if href.is_empty() || href.to_ascii_lowercase().starts_with("javascript:") {
                    continue;
                }
                let absolute = base
                    .as_ref()
                    .and_then(|base| base.join(href).ok())
                    .map(|url| url.to_string())
                    .unwrap_or_else(|| href.to_string());
                links.push(LinkSnap {
                    text: collapse(&anchor.text().collect::<String>()),
                    href: absolute,
                });
                if links.len() == 500 {
                    break;
                }
            }
        }
        Snapshot {
            url: self.url.clone(),
            title: self.title.clone(),
            text,
            links,
            rewritten: self.rewritten,
            blocked: self.blocked,
            scripts_run: self.scripts_run.clone(),
            errors: self.errors.clone(),
        }
    }
}

pub fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
