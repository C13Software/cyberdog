//! Readable document view. This is the default [`Renderer`]. A future Servo
//! backend can implement the same trait and paint the page itself.

use scraper::{Html, Node, Selector};
use url::Url;

use crate::page::{collapse, Block, Inline};

pub trait Renderer: Send + Sync {
    fn name(&self) -> &'static str;
    fn render(&self, html: &str, base: &Url) -> Vec<Block>;
}

pub struct ReadableRenderer;

impl Renderer for ReadableRenderer {
    fn name(&self) -> &'static str {
        "readable"
    }

    fn render(&self, html: &str, base: &Url) -> Vec<Block> {
        render_document(html, base)
    }
}

pub fn render_document(html: &str, base: &Url) -> Vec<Block> {
    let document = Html::parse_document(html);
    let mut blocks = Vec::new();
    if let Ok(selector) = Selector::parse("body") {
        if let Some(body) = document.select(&selector).next() {
            for child in body.children() {
                walk(child, base, &mut blocks);
            }
        }
    }
    if blocks.is_empty() {
        let text = collapse(&document.root_element().text().collect::<String>());
        if !text.is_empty() {
            blocks.push(Block::Paragraph {
                inlines: vec![Inline::text(text)],
            });
        }
    }
    blocks
}

fn walk(node: ego_tree::NodeRef<Node>, base: &Url, blocks: &mut Vec<Block>) {
    let Some(element) = node.value().as_element() else {
        return;
    };
    let name = element.name();
    match name {
        "script" | "style" | "noscript" | "iframe" | "svg" | "template" | "head" => {}
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = name.as_bytes().get(1).copied().unwrap_or(b'1') - b'0';
            let text = text_of(node);
            if !text.is_empty() {
                blocks.push(Block::Heading { level, text });
            }
        }
        "pre" => {
            let text = raw_text(node);
            if !text.trim().is_empty() {
                blocks.push(Block::Pre { text });
            }
        }
        "hr" => blocks.push(Block::Rule),
        "img" => {
            let alt = element.attr("alt").unwrap_or("").to_string();
            let src = element
                .attr("src")
                .map(|src| absolute(base, src))
                .unwrap_or_default();
            if !alt.is_empty() || !src.is_empty() {
                blocks.push(Block::Image { alt, src });
            }
        }
        "ul" | "ol" => {
            for child in node.children() {
                if child
                    .value()
                    .as_element()
                    .is_some_and(|el| el.name() == "li")
                {
                    let text = text_of(child);
                    if !text.is_empty() {
                        blocks.push(Block::ListItem { text });
                    }
                }
            }
        }
        "blockquote" => {
            let text = text_of(node);
            if !text.is_empty() {
                blocks.push(Block::Quote { text });
            }
        }
        "p" => push_paragraph(node, base, blocks),
        "a" => {
            let text = text_of(node);
            if text.is_empty() {
                return;
            }
            if let Some(href) = link_href(node, base) {
                blocks.push(Block::Paragraph {
                    inlines: vec![Inline::link(text, href)],
                });
            } else {
                blocks.push(Block::Paragraph {
                    inlines: vec![Inline::text(text)],
                });
            }
        }
        _ => {
            for child in node.children() {
                if child.value().is_element() {
                    walk(child, base, blocks);
                }
            }
        }
    }
}

fn push_paragraph(node: ego_tree::NodeRef<Node>, base: &Url, blocks: &mut Vec<Block>) {
    let mut inlines = Vec::new();
    for child in node.children() {
        if let Some(text) = child.value().as_text() {
            inlines.push(Inline::text(text.text.to_string()));
        } else if child
            .value()
            .as_element()
            .is_some_and(|el| el.name() == "br")
        {
            inlines.push(Inline::text("\n"));
        } else if child
            .value()
            .as_element()
            .is_some_and(|el| el.name() == "a")
        {
            let text = text_of(child);
            if let Some(href) = link_href(child, base) {
                inlines.push(Inline::link(text, href));
            } else if !text.is_empty() {
                inlines.push(Inline::text(text));
            }
        } else if child.value().is_element() {
            let text = text_of(child);
            if !text.is_empty() {
                inlines.push(Inline::text(text));
            }
        }
    }
    let visible = inlines.iter().any(|inline| !inline.text.trim().is_empty());
    if visible {
        blocks.push(Block::Paragraph { inlines });
    }
}

fn link_href(node: ego_tree::NodeRef<Node>, base: &Url) -> Option<String> {
    let href = node.value().as_element()?.attr("href")?;
    if href.trim().is_empty() || href.to_ascii_lowercase().starts_with("javascript:") {
        return None;
    }
    Some(absolute(base, href))
}

fn absolute(base: &Url, href: &str) -> String {
    base.join(href)
        .map(|url| url.to_string())
        .unwrap_or_else(|_| href.to_string())
}

fn text_of(node: ego_tree::NodeRef<Node>) -> String {
    collapse(&raw_text(node))
}

fn raw_text(node: ego_tree::NodeRef<Node>) -> String {
    if let Some(text) = node.value().as_text() {
        return text.text.to_string();
    }
    let mut out = String::new();
    for child in node.children() {
        out.push_str(&raw_text(child));
    }
    out
}
