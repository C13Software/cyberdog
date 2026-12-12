//! Preparing and sanitizing a document for one user-initiated JavaScript action.
//!
//! These functions never execute JavaScript or fetch resources. The desktop
//! host creates an isolated, bounded Servo view only after a user action, loads
//! the prepared document there, and destroys that view after taking its result.

use std::collections::{HashMap, HashSet};

use ego_tree::{NodeId, NodeRef, Tree};
use html5ever::{local_name, ns, QualName};
use scraper::{node::Node, ElementRef, Html, Selector};
use url::Url;

use crate::Page;
use serde::{Deserialize, Serialize};

const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_INLINE_SCRIPT_BYTES: usize = 512 * 1024;
const MAX_SCRIPT_COUNT: usize = 64;
const MAX_SELECTOR_BYTES: usize = 16 * 1024;
const TARGET_ATTRIBUTE: &str = "data-cyberdog-activation-target";
const CONTROL_HINT_ATTRIBUTE: &str = "data-cyberdog-js-control";
const MAX_CONTROL_SCAN: usize = 50_000;
const PREPARED_TARGET_SELECTOR: &str = "[data-cyberdog-activation-target=\"current\"]";

/// A snapshot of the browser's current resource policy for a disposable worker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InteractionPolicy {
    pub enabled: bool,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

impl Default for InteractionPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }
}

impl InteractionPolicy {
    pub fn blocks(&self, url: &Url) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let extra = self.deny.iter().cloned().collect();
        cyberdog_blocklist::BlockList::embedded().blocked(host, &extra, &self.allow)
    }
}

/// Input to a separately killable, short-lived renderer process.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionWorkerInput {
    pub url: String,
    pub html: String,
    pub target_selector: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub timeout_ms: u64,
    pub policy: InteractionPolicy,
}

impl InteractionWorkerInput {
    pub fn to_json(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        if json.len() > 32 * 1024 * 1024 {
            return Err("Interaction input exceeds the size limit".into());
        }
        let value: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), String> {
        if self.html.len() > MAX_DOCUMENT_BYTES + MAX_INLINE_SCRIPT_BYTES {
            return Err("Interaction document exceeds the size limit".into());
        }
        if self.target_selector.is_empty() || self.target_selector.len() > MAX_SELECTOR_BYTES {
            return Err("Interaction target is invalid".into());
        }
        Selector::parse(&self.target_selector).map_err(|_| "Interaction target is invalid")?;
        let url = Url::parse(&self.url).map_err(|_| "Interaction URL is invalid")?;
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err("Interaction URL scheme is not supported".into());
        }
        if self.policy.blocks(&url) {
            return Err("Interaction page is blocked".into());
        }
        if !(1..=4096).contains(&self.viewport_width)
            || !(1..=4096).contains(&self.viewport_height)
            || self.viewport_width as u64 * self.viewport_height as u64 > 8 * 1024 * 1024
        {
            return Err("Interaction viewport is invalid".into());
        }
        if self.timeout_ms == 0 || self.timeout_ms > 10_000 {
            return Err("Interaction timeout must be between 1 and 10000 milliseconds".into());
        }
        Ok(())
    }
}

/// Only static markup or a navigation address survives the worker's lifetime.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionWorkerOutput {
    pub html: Option<String>,
    pub navigation: Option<String>,
    pub error: Option<String>,
}

impl InteractionWorkerOutput {
    pub fn to_json(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        if json.len() > 32 * 1024 * 1024 {
            return Err("Interaction result exceeds the size limit".into());
        }
        let value: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), String> {
        if self
            .html
            .as_ref()
            .is_some_and(|html| html.len() > MAX_DOCUMENT_BYTES)
        {
            return Err("Interaction result exceeds the size limit".into());
        }
        if self
            .navigation
            .as_ref()
            .is_some_and(|url| url.len() > 64 * 1024)
        {
            return Err("Interaction navigation exceeds the size limit".into());
        }
        if self
            .error
            .as_ref()
            .is_some_and(|error| error.len() > 16 * 1024)
        {
            return Err("Interaction error exceeds the size limit".into());
        }
        Ok(())
    }
}

/// The markup is for a disposable script-capable view, never the browsing view.
#[derive(Debug)]
pub struct PreparedInteraction {
    pub html: String,
    pub target_selector: String,
    pub script_count: usize,
}

/// Mark controls whose original inline JavaScript was removed while cleaning.
/// Hints are inert and contain no executable code. Ordinary links stay ordinary.
/// Matching uses unique IDs first, then unique short control signatures; this
/// deliberately declines ambiguous matches rather than activating a wrong link.
pub fn annotate_interaction_controls(page: &Page) -> String {
    if page.html.len() > MAX_DOCUMENT_BYTES || page.source_html.len() > MAX_DOCUMENT_BYTES {
        return page.html.clone();
    }
    if page.source_html.is_empty() && !page.html.contains(CONTROL_HINT_ATTRIBUTE) {
        return page.html.clone();
    }
    let source = Html::parse_document(&page.source_html);
    let mut document = Html::parse_document(&page.html);
    let Some(matches) = original_control_matches(&document, &source) else {
        return page.html.clone();
    };
    for id in matches.into_keys() {
        if let Some(mut node) = document.tree.get_mut(id) {
            if let Node::Element(element) = node.value() {
                set_attribute(element, CONTROL_HINT_ATTRIBUTE, "true");
            }
        }
    }
    document.html()
}

/// The exact same conservative identity map drives inert presentation hints
/// and executable handler restoration. Structural selectors are used only to
/// identify the clicked node in the current DOM, never as original identity.
fn original_control_matches(document: &Html, source: &Html) -> Option<HashMap<NodeId, NodeId>> {
    let all = Selector::parse("*").expect("static selector");
    let source_nodes: Vec<_> = source.select(&all).take(MAX_CONTROL_SCAN + 1).collect();
    let clean_nodes: Vec<_> = document.select(&all).take(MAX_CONTROL_SCAN + 1).collect();
    if source_nodes.len() > MAX_CONTROL_SCAN || clean_nodes.len() > MAX_CONTROL_SCAN {
        return None;
    }
    let mut source_ids: HashMap<String, Option<NodeId>> = HashMap::new();
    let mut clean_ids: HashMap<String, Option<NodeId>> = HashMap::new();
    let mut action_tags = HashSet::new();
    for element in &source_nodes {
        if let Some(id) = element.value().attr("id") {
            record_unique(&mut source_ids, id.to_owned(), element.id());
        }
        if has_javascript_control(*element) {
            action_tags.insert(element.value().name().to_owned());
        }
    }
    for element in &clean_nodes {
        if let Some(id) = element.value().attr("id") {
            record_unique(&mut clean_ids, id.to_owned(), element.id());
        }
    }
    let mut source_signatures = HashMap::new();
    let mut clean_signatures = HashMap::new();
    for element in &source_nodes {
        if element.value().attr("id").is_none() && action_tags.contains(element.value().name()) {
            if let Some(signature) = control_signature(*element) {
                record_unique(&mut source_signatures, signature, element.id());
            }
        }
    }
    for element in &clean_nodes {
        if element.value().attr("id").is_none() && action_tags.contains(element.value().name()) {
            if let Some(signature) = control_signature(*element) {
                record_unique(&mut clean_signatures, signature, element.id());
            }
        }
    }
    let mut matches = HashMap::new();
    for element in clean_nodes {
        let id = element.id();
        let source_id = if let Some(name) = element.value().attr("id") {
            if clean_ids.get(name) != Some(&Some(id)) {
                continue;
            }
            source_ids.get(name).copied().flatten()
        } else {
            let Some(signature) = control_signature(element) else {
                continue;
            };
            if clean_signatures.get(&signature) != Some(&Some(id)) {
                continue;
            }
            source_signatures.get(&signature).copied().flatten()
        };
        let Some(original) = source_id
            .and_then(|id| source.tree.get(id))
            .and_then(ElementRef::wrap)
        else {
            continue;
        };
        if original.value().name() == element.value().name() && has_javascript_control(original) {
            matches.insert(id, original.id());
        }
    }
    Some(matches)
}

fn record_unique<K: std::hash::Hash + Eq>(
    map: &mut HashMap<K, Option<NodeId>>,
    key: K,
    id: NodeId,
) {
    map.entry(key)
        .and_modify(|current| *current = None)
        .or_insert(Some(id));
}

fn has_javascript_control(element: ElementRef<'_>) -> bool {
    element.value().attrs.iter().any(|(name, value)| {
        (&*name.local).starts_with("on") || (&*name.local == "href" && javascript_url(value))
    })
}

type ControlSignature = (String, String, String, String, String, String);
fn control_signature(element: ElementRef<'_>) -> Option<ControlSignature> {
    // Bound both characters and traversed nodes. A very deep wrapper chain
    // with one text leaf must not make signatures quadratic in document size.
    let mut text = String::new();
    let mut characters = 0usize;
    for (index, node) in element.descendants().enumerate() {
        if index >= 256 {
            return None;
        }
        if let Node::Text(value) = node.value() {
            for character in value.chars() {
                characters += 1;
                if characters > 256 {
                    return None;
                }
                text.push(character);
            }
        }
    }
    let label = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let href = element
        .value()
        .attr("href")
        .filter(|href| !javascript_url(href))
        .unwrap_or("");
    Some((
        element.value().name().to_owned(),
        href.to_owned(),
        element.value().attr("name").unwrap_or("").to_owned(),
        element.value().attr("type").unwrap_or("").to_owned(),
        element.value().attr("role").unwrap_or("").to_owned(),
        label,
    ))
}

/// Reconstruct a clean DOM with its original script sources after a click.
///
/// `rendered_html` must be the current browsing view's DOM snapshot, including
/// current form values. The selector must identify exactly one clicked element.
pub fn prepare_interaction(
    page: &Page,
    target_selector: &str,
    rendered_html: &str,
) -> Result<PreparedInteraction, String> {
    prepare_interaction_with_bootstrap(page, target_selector, rendered_html, "")
}

/// As above, with a trusted lifecycle monitor inserted before page scripts.
/// The host must supply its own static monitor, never text from the website.
pub fn prepare_interaction_with_bootstrap(
    page: &Page,
    target_selector: &str,
    rendered_html: &str,
    bootstrap: &str,
) -> Result<PreparedInteraction, String> {
    if page.blocked {
        return Err("JavaScript cannot run on a blocked page".into());
    }
    if rendered_html.len() > MAX_DOCUMENT_BYTES || page.source_html.len() > MAX_DOCUMENT_BYTES {
        return Err("Interaction document exceeds the size limit".into());
    }
    if target_selector.is_empty() || target_selector.len() > MAX_SELECTOR_BYTES {
        return Err("Interaction target is missing or too long".into());
    }
    let page_url = Url::parse(&page.url).map_err(|_| "The page URL is invalid")?;
    if !matches!(page_url.scheme(), "http" | "https" | "file") {
        return Err("This page does not support JavaScript interactions".into());
    }
    let target_query =
        Selector::parse(target_selector).map_err(|_| "Interaction target is invalid")?;
    let mut document = Html::parse_document(rendered_html);
    let target_nodes: Vec<_> = document
        .select(&target_query)
        .map(|node| node.id())
        .collect();
    if target_nodes.len() != 1 {
        return Err("The clicked control is no longer uniquely present on the page".into());
    }
    let target_id = target_nodes[0];
    let source = Html::parse_document(&page.source_html);
    let base_url = original_base(&source, &page_url);
    let scripts = Selector::parse("script").expect("static selector");
    let mut script_nodes = Vec::new();
    let mut inline_bytes = 0usize;
    let mut executable_count = 0usize;
    for script in source.select(&scripts) {
        if script_nodes.len() == MAX_SCRIPT_COUNT {
            return Err("This page exceeds the interaction script-count limit".into());
        }
        let mut tree = copy_subtree(script);
        if let Some(src) = script.value().attr("src") {
            let url = base_url
                .join(src)
                .map_err(|_| "A page script URL is invalid")?;
            if !matches!(url.scheme(), "http" | "https")
                && !(page_url.scheme() == "file" && url.scheme() == "file")
            {
                return Err("A page script uses an unsupported URL scheme".into());
            }
            if let Node::Element(element) = tree.root_mut().value() {
                set_attribute(element, "src", url.as_str());
            }
        } else {
            inline_bytes = inline_bytes.saturating_add(script.text().map(str::len).sum::<usize>());
            if inline_bytes > MAX_INLINE_SCRIPT_BYTES {
                return Err("This page exceeds the inline JavaScript size limit".into());
            }
        }
        if executable_script(script.value().attr("type")) {
            executable_count += 1;
        }
        script_nodes.push(tree);
    }

    // A prior fallback snapshot has no event attributes. Restore only the
    // clicked control's original handlers when it can be matched confidently.
    let original_target = find_original_target(&document, target_id, &source);
    if let Some(original_target) = original_target {
        let attributes: Vec<_> = original_target
            .value()
            .attrs
            .iter()
            .filter(|(name, value)| {
                (&*name.local).starts_with("on")
                    || (&*name.local == "href" && javascript_url(value))
            })
            .cloned()
            .collect();
        if let Some(mut node) = document.tree.get_mut(target_id) {
            if let Node::Element(element) = node.value() {
                for (name, value) in attributes {
                    if !element.attrs.iter().any(|(existing, _)| *existing == name) {
                        element.attrs.push((name, value));
                    }
                }
            }
        }
    }
    let has_inline_action = document
        .tree
        .get(target_id)
        .and_then(ElementRef::wrap)
        .is_some_and(|target| {
            target.value().attrs.iter().any(|(name, value)| {
                (&*name.local).starts_with("on")
                    || (&*name.local == "href" && javascript_url(value))
            })
        });
    if executable_count == 0 && !has_inline_action {
        return Err("This control has no available JavaScript fallback".into());
    }

    // The main view's CSP intentionally disables scripts. It belongs to the
    // main view, not to the explicitly requested disposable execution view.
    // The disposable host must still enforce its own CSP and resource policy.
    detach_matching(
        &mut document,
        "script, base, iframe, frame, object, embed, meta[http-equiv]",
        |element| {
            if element.value().name() != "meta" {
                return true;
            }
            element.value().attr("http-equiv").is_some_and(|name| {
                name.eq_ignore_ascii_case("content-security-policy")
                    || name.eq_ignore_ascii_case("refresh")
            })
        },
    );
    let head = document
        .select(&Selector::parse("head").expect("static selector"))
        .next()
        .expect("HTML parser creates head")
        .id();
    let metadata = Html::parse_document(&format!(
        "<!doctype html><head><meta charset=\"utf-8\"><base href=\"{}\"></head>",
        escape_attribute(base_url.as_str()),
    ));
    let base = metadata
        .select(&Selector::parse("base").expect("static selector"))
        .next()
        .unwrap();
    document
        .tree
        .get_mut(head)
        .unwrap()
        .prepend_subtree(copy_subtree(base));
    if !bootstrap.is_empty() {
        // The bridge owns this string; parse no website-provided string as a
        // bootstrap. Script text is appended as a DOM text node below.
        let element = scraper::node::Element::new(
            QualName::new(None, ns!(html), local_name!("script")),
            Vec::new(),
        );
        let mut tree = Tree::new(Node::Element(element));
        tree.root_mut().append(Node::Text(scraper::node::Text {
            text: bootstrap.into(),
        }));
        document.tree.get_mut(head).unwrap().append_subtree(tree);
    }
    let body = document
        .select(&Selector::parse("body").expect("static selector"))
        .next()
        .expect("HTML parser creates body")
        .id();
    for script in script_nodes {
        document.tree.get_mut(body).unwrap().append_subtree(script);
    }
    // Stable target identity survives removing frames and appending scripts;
    // structural nth-child paths can otherwise shift in the disposable DOM.
    let element_ids: Vec<_> = document
        .select(&Selector::parse("*").unwrap())
        .map(|element| element.id())
        .collect();
    for id in element_ids {
        if let Some(mut node) = document.tree.get_mut(id) {
            if let Node::Element(element) = node.value() {
                element
                    .attrs
                    .retain(|(name, _)| &*name.local != TARGET_ATTRIBUTE);
                if id == target_id {
                    set_attribute(element, TARGET_ATTRIBUTE, "current");
                }
            }
        }
    }
    let html = document.html();
    if html.len() > MAX_DOCUMENT_BYTES + MAX_INLINE_SCRIPT_BYTES {
        return Err("Prepared interaction exceeds the size limit".into());
    }
    Ok(PreparedInteraction {
        html,
        target_selector: PREPARED_TARGET_SELECTOR.to_owned(),
        script_count: executable_count,
    })
}

/// Convert a completed temporary DOM back to a script-free browsing document.
/// The host must apply its trusted script-disabled CSP presentation afterwards.
pub fn sanitize_interaction_html(html: &str) -> Result<String, String> {
    if html.len() > MAX_DOCUMENT_BYTES {
        return Err("Interaction result exceeds the size limit".into());
    }
    let mut document = Html::parse_document(html);
    detach_matching(
        &mut document,
        "script, iframe, frame, object, embed, base, meta[http-equiv]",
        |element| {
            element.value().name() != "meta"
                || element.value().attr("http-equiv").is_some_and(|name| {
                    name.eq_ignore_ascii_case("refresh")
                        || name.eq_ignore_ascii_case("content-security-policy")
                })
        },
    );
    let ids: Vec<_> = document
        .select(&Selector::parse("*").unwrap())
        .map(|node| node.id())
        .collect();
    for id in ids {
        let Some(mut node) = document.tree.get_mut(id) else {
            continue;
        };
        let Node::Element(element) = node.value() else {
            continue;
        };
        let had_action = element.attrs.iter().any(|(name, value)| {
            (&*name.local).starts_with("on") || (&*name.local == "href" && javascript_url(value))
        });
        if had_action {
            set_attribute(element, CONTROL_HINT_ATTRIBUTE, "");
        }
        element.attrs.retain(|(name, value)| {
            let name: &str = &name.local;
            !name.starts_with("on")
                && name != TARGET_ATTRIBUTE
                && !(matches!(
                    name,
                    "href" | "src" | "action" | "formaction" | "xlink:href"
                ) && javascript_url(value))
        });
    }
    Ok(document.html())
}

fn detach_matching(document: &mut Html, query: &str, predicate: impl Fn(ElementRef<'_>) -> bool) {
    let selector = Selector::parse(query).expect("static selector");
    let ids: Vec<_> = document
        .select(&selector)
        .filter(|element| predicate(*element))
        .map(|element| element.id())
        .collect();
    for id in ids {
        if let Some(mut node) = document.tree.get_mut(id) {
            node.detach();
        }
    }
}

fn original_base(source: &Html, page_url: &Url) -> Url {
    source
        .select(&Selector::parse("base[href]").unwrap())
        .filter_map(|element| element.value().attr("href"))
        .filter_map(|href| page_url.join(href).ok())
        .find(|url| {
            matches!(url.scheme(), "http" | "https")
                || (page_url.scheme() == "file" && url.scheme() == "file")
        })
        .unwrap_or_else(|| page_url.clone())
}

fn executable_script(kind: Option<&str>) -> bool {
    matches!(
        kind.map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "" | "module"
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    )
}

fn javascript_url(value: &str) -> bool {
    // HTML URLs permit embedded tab/newline whitespace before parsing schemes.
    let prefix: String = value
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .take(16)
        .flat_map(char::to_lowercase)
        .collect();
    prefix.starts_with("javascript:") || prefix.starts_with("vbscript:")
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn set_attribute(element: &mut scraper::node::Element, name: &str, value: &str) {
    if let Some((_, current)) = element
        .attrs
        .iter_mut()
        .find(|(key, _)| &*key.local == name)
    {
        *current = value.into();
    } else {
        element
            .attrs
            .push((QualName::new(None, ns!(), name.into()), value.into()));
    }
}

fn copy_subtree(element: ElementRef<'_>) -> Tree<Node> {
    fn copy_children(source: NodeRef<'_, Node>, target: &mut ego_tree::NodeMut<'_, Node>) {
        for child in source.children() {
            let mut copied = target.append(child.value().clone());
            copy_children(child, &mut copied);
        }
    }
    let mut tree = Tree::new(Node::Element(element.value().clone()));
    copy_children(*element, &mut tree.root_mut());
    tree
}

fn find_original_target<'a>(
    document: &Html,
    target_id: NodeId,
    source: &'a Html,
) -> Option<ElementRef<'a>> {
    let source_id = original_control_matches(document, source)?
        .get(&target_id)
        .copied()?;
    source.tree.get(source_id).and_then(ElementRef::wrap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(source: &str) -> Page {
        Page::new(
            "https://example.com/path/page",
            "https://example.com/path/page",
            "Test",
            "",
            source,
            200,
            "text/html",
            false,
            Vec::new(),
            false,
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn sanitization_keeps_an_inert_hint_for_repeated_user_actions() {
        let html =
            sanitize_interaction_html("<a id='again' href='javascript:next()'>Next</a>").unwrap();
        let document = Html::parse_document(&html);
        let link = document
            .select(&Selector::parse("#again").unwrap())
            .next()
            .unwrap();
        assert!(link.value().attr("href").is_none());
        assert!(link.value().attr("data-cyberdog-js-control").is_some());
    }

    #[test]
    fn original_scripts_are_restored_only_in_explicit_preparation_and_keep_order() {
        let source = "<button id='next'>Next</button><script>window.order=['one']</script><script src='../two.js' defer></script><script type='module' src='/three.js'></script><script type='application/json' id='state'>{\"a\":1}</script>";
        let page = page(source);
        let rendered = "<button id='next'>Next</button><p>Cleaned content</p>";
        assert!(!rendered.contains("script"));
        let prepared = prepare_interaction(&page, "#next", rendered).unwrap();
        let html = Html::parse_document(&prepared.html);
        let scripts: Vec<_> = html.select(&Selector::parse("script").unwrap()).collect();
        assert_eq!(prepared.script_count, 3);
        assert_eq!(scripts.len(), 4);
        assert!(scripts[0].text().collect::<String>().contains("one"));
        assert_eq!(
            scripts[1].value().attr("src"),
            Some("https://example.com/two.js")
        );
        assert_eq!(
            scripts[2].value().attr("src"),
            Some("https://example.com/three.js")
        );
        assert_eq!(scripts[3].value().attr("type"), Some("application/json"));
        assert!(prepared.html.contains("Cleaned content"));
        assert!(!rendered.contains("script"));
    }

    #[test]
    fn inline_clicked_handler_is_recovered_from_source_without_restoring_other_source_markup() {
        let page = page("<p id='removed'>Unwanted original content</p><button id='next' onclick=\"document.querySelector('#result').textContent='Ready'\">Next</button>");
        let prepared = prepare_interaction(
            &page,
            "#next",
            "<button id='next'>Next</button><p id='result'></p>",
        )
        .unwrap();
        let html = Html::parse_document(&prepared.html);
        let button = html
            .select(&Selector::parse("#next").unwrap())
            .next()
            .unwrap();
        assert!(button.value().attr("onclick").unwrap().contains("Ready"));
        assert!(!prepared.html.contains("Unwanted original content"));
        assert_eq!(prepared.script_count, 0);
    }

    #[test]
    fn unsafe_script_schemes_and_missing_or_ambiguous_targets_fail() {
        let page =
            page("<script src='file:///etc/passwd'></script><button id='next'>Next</button>");
        assert!(
            prepare_interaction(&page, "#next", "<button id='next'>Next</button>")
                .unwrap_err()
                .contains("scheme")
        );
        assert!(prepare_interaction(&page, "#missing", "<button id='next'>Next</button>").is_err());
        assert!(
            prepare_interaction(&page, "button", "<button>A</button><button>B</button>").is_err()
        );
    }

    #[test]
    fn result_cannot_reactivate_scripts_or_handlers_in_main_view() {
        let input = "<script>run()</script><iframe src='https://elsewhere.test'></iframe><button onclick='run()'>Changed</button><a href='java\nscript:run()'>Bad</a><p>Result content</p>";
        let output = sanitize_interaction_html(input).unwrap();
        let document = Html::parse_document(&output);
        assert_eq!(
            document
                .select(&Selector::parse("script,iframe").unwrap())
                .count(),
            0
        );
        assert!(document
            .select(&Selector::parse("button").unwrap())
            .next()
            .unwrap()
            .value()
            .attr("onclick")
            .is_none());
        assert!(document
            .select(&Selector::parse("a").unwrap())
            .next()
            .unwrap()
            .value()
            .attr("href")
            .is_none());
        assert!(output.contains("Result content"));
    }

    #[test]
    fn preparation_limits_inline_sources_before_execution() {
        let source = format!(
            "<button id='next'>Next</button><script>{}</script>",
            "x".repeat(MAX_INLINE_SCRIPT_BYTES + 1)
        );
        let page = page(&source);
        assert!(
            prepare_interaction(&page, "#next", "<button id='next'>Next</button>")
                .unwrap_err()
                .contains("size limit")
        );
    }

    #[test]
    fn target_identity_survives_removing_a_preceding_frame() {
        let page = page("<iframe></iframe><button onclick='doSomething()'>Next</button>");
        let prepared = prepare_interaction(
            &page,
            "body > button:nth-child(2)",
            "<iframe></iframe><button onclick='doSomething()'>Next</button>",
        )
        .unwrap();
        let document = Html::parse_document(&prepared.html);
        let selector = Selector::parse(&prepared.target_selector).unwrap();
        let target = document.select(&selector).next().unwrap();
        assert_eq!(target.value().name(), "button");
        assert_eq!(target.text().collect::<String>(), "Next");
        let cleaned = sanitize_interaction_html(&prepared.html).unwrap();
        assert!(!cleaned.contains(TARGET_ATTRIBUTE));
    }

    #[test]
    fn worker_contract_round_trip_preserves_policy_and_rejects_unbounded_execution() {
        let input = InteractionWorkerInput {
            url: "https://example.com/".into(),
            html: "<button id='go'>Go</button>".into(),
            target_selector: "#go".into(),
            viewport_width: 800,
            viewport_height: 600,
            timeout_ms: 3000,
            policy: InteractionPolicy::default(),
        };
        let encoded = input.to_json().unwrap();
        let decoded = InteractionWorkerInput::from_json(&encoded).unwrap();
        assert_eq!(decoded.target_selector, "#go");
        let mut unbounded = input;
        unbounded.timeout_ms = 0;
        assert!(unbounded.to_json().is_err());
        let output = InteractionWorkerOutput {
            html: Some("<p>Finished</p>".into()),
            ..Default::default()
        };
        assert_eq!(
            InteractionWorkerOutput::from_json(&output.to_json().unwrap())
                .unwrap()
                .html
                .as_deref(),
            Some("<p>Finished</p>")
        );
    }

    #[test]
    fn worker_policy_matches_embedded_and_custom_rules_with_allow_override() {
        let mut policy = InteractionPolicy::default();
        policy.deny.push("blocked.example".into());
        let url = Url::parse("https://child.blocked.example/path").unwrap();
        assert!(policy.blocks(&url));
        policy.allow.push("blocked.example".into());
        assert!(!policy.blocks(&url));
        policy.enabled = false;
        assert!(!policy.blocks(&Url::parse("https://doubleclick.net/").unwrap()));
    }

    #[test]
    fn inert_control_hints_recover_stripped_inline_handlers_without_marking_ordinary_links() {
        let mut page = page("<a id='next' href='/next' onclick='return showNext(event)'>Next</a><a id='plain' href='/plain'>Plain</a>");
        page.html =
            "<a id='next' href='/next'>Next</a><a id='plain' href='/plain'>Plain</a>".into();
        let html = annotate_interaction_controls(&page);
        let document = Html::parse_document(&html);
        let next = document
            .select(&Selector::parse("#next").unwrap())
            .next()
            .unwrap();
        let plain = document
            .select(&Selector::parse("#plain").unwrap())
            .next()
            .unwrap();
        assert!(next.value().attr(CONTROL_HINT_ATTRIBUTE).is_some());
        assert!(next.value().attr("onclick").is_none());
        assert_eq!(next.value().attr("href"), Some("/next"));
        assert!(plain.value().attr(CONTROL_HINT_ATTRIBUTE).is_none());
        assert!(!html.contains("showNext"));
    }

    #[test]
    fn control_hints_reject_duplicate_ids_and_ambiguous_no_id_controls() {
        let mut page = page("<a id='dup' href='/same' onclick='run()'>Same</a><a id='dup' href='/same'>Same</a><button onclick='run()'>Go</button><button>Go</button>");
        page.html = "<a id='dup' href='/same'>Same</a><button>Go</button>".into();
        let html = annotate_interaction_controls(&page);
        assert!(!html.contains(CONTROL_HINT_ATTRIBUTE));
    }

    #[test]
    fn unique_no_id_control_hints_preserve_javascript_target_knowledge() {
        let mut page =
            page("<a href='javascript:showNext()'>Show next</a><a href='/other'>Other</a>");
        page.html = "<a>Show next</a><a href='/other'>Other</a>".into();
        let html = annotate_interaction_controls(&page);
        let document = Html::parse_document(&html);
        let anchors: Vec<_> = document.select(&Selector::parse("a").unwrap()).collect();
        assert!(anchors[0].value().attr(CONTROL_HINT_ATTRIBUTE).is_some());
        assert!(anchors[0].value().attr("href").is_none());
        assert!(anchors[1].value().attr(CONTROL_HINT_ATTRIBUTE).is_none());
    }

    #[test]
    fn handler_restoration_matches_the_hint_after_a_preceding_sibling_is_removed() {
        let mut page = page("<button>Removed</button><button onclick='rightHandler()'>Go</button>");
        page.html = "<button>Go</button>".into();
        let hinted = annotate_interaction_controls(&page);
        assert!(hinted.contains(CONTROL_HINT_ATTRIBUTE));
        let prepared = prepare_interaction(&page, "body > button:nth-of-type(1)", &hinted).unwrap();
        let document = Html::parse_document(&prepared.html);
        let button = document
            .select(&Selector::parse(&prepared.target_selector).unwrap())
            .next()
            .unwrap();
        assert_eq!(button.value().attr("onclick"), Some("rightHandler()"));
    }

    #[test]
    fn reordered_no_id_controls_restore_their_unique_handler_instead_of_the_old_position() {
        let mut page = page("<button onclick='otherHandler()'>Other</button><button onclick='rightHandler()'>Go</button>");
        page.html = "<button>Go</button><button>Other</button>".into();
        let prepared = prepare_interaction(
            &page,
            "body > button:nth-of-type(1)",
            &annotate_interaction_controls(&page),
        )
        .unwrap();
        let document = Html::parse_document(&prepared.html);
        let button = document
            .select(&Selector::parse(&prepared.target_selector).unwrap())
            .next()
            .unwrap();
        assert_eq!(button.value().attr("onclick"), Some("rightHandler()"));
    }

    #[test]
    fn ambiguous_same_label_handlers_are_never_restored_from_structural_position() {
        let mut page = page("<button onclick='firstHandler()'>Go</button><button onclick='secondHandler()'>Go</button>");
        page.html = "<button>Go</button>".into();
        let hinted = annotate_interaction_controls(&page);
        assert!(!hinted.contains(CONTROL_HINT_ATTRIBUTE));
        let error =
            prepare_interaction(&page, "body > button:nth-of-type(1)", &hinted).unwrap_err();
        assert!(error.contains("no available JavaScript fallback"));
    }
}
