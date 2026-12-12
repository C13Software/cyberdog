use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use ego_tree::{NodeId, Tree};
use fixscript::{Host, Value};
use html5ever::tendril::StrTendril;
use html5ever::{local_name, ns, LocalName, QualName};
use scraper::node::{Element, Node};
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::error::Error;
use crate::net::{FetchRequest, Loader, SCRIPT_LIMIT};
use crate::page::collapse;
use crate::policy::Policy;

pub const ACTION_REDIRECT: u32 = 0x01;
pub const ACTION_SET_HEADERS: u32 = 0x02;
pub const ACTION_CONTENT_REPLACE: u32 = 0x04;
pub const ACTION_DOCUMENT_REPLACE: u32 = 0x08;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Request,
    Document,
}

pub struct DomHost {
    html: Html,
    url: Url,
    slots: Vec<NodeId>,
    pub redirect: Option<Url>,
    pub replacement: Option<String>,
    pub replacement_type: Option<String>,
    response_headers: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub same_domains: Vec<String>,
    pub touched: bool,
    pub actions: u32,
    loader: Arc<dyn Loader>,
    policy: Policy,
    stop: Arc<AtomicBool>,
}

impl DomHost {
    pub fn from_html(
        url: Url,
        html: &str,
        loader: Arc<dyn Loader>,
        policy: Policy,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            html: Html::parse_document(html),
            url,
            slots: Vec::new(),
            redirect: None,
            replacement: None,
            replacement_type: None,
            response_headers: Vec::new(),
            headers: Vec::new(),
            same_domains: Vec::new(),
            touched: false,
            actions: 0,
            loader,
            policy,
            stop,
        }
    }

    pub fn page_url(&self) -> &Url {
        &self.url
    }

    pub fn serialize(&self) -> String {
        // Match Html::parse_document's scripting flag. scraper's html() uses
        // scripting_enabled=false, which escapes raw noscript markup before
        // the upstream parser can recover the page's fallback pictures.
        let mut bytes = Vec::new();
        html5ever::serialize(
            &mut bytes,
            &self.html,
            html5ever::serialize::SerializeOpts {
                scripting_enabled: true,
                traversal_scope: html5ever::serialize::TraversalScope::IncludeNode,
                ..Default::default()
            },
        )
        .expect("serializing a DOM into memory");
        String::from_utf8(bytes).expect("HTML serialization produces UTF-8")
    }

    pub(crate) fn policy(&self) -> &Policy {
        &self.policy
    }
    pub(crate) fn stop_flag(&self) -> &Arc<AtomicBool> {
        &self.stop
    }
    pub(crate) fn allows_upstream_network(&self) -> bool {
        self.loader.allows_upstream_network()
    }
    pub(crate) fn response_headers(&self) -> &[(String, String)] {
        &self.response_headers
    }
    pub(crate) fn set_response_headers(&mut self, headers: &[(String, String)]) {
        self.response_headers = headers.to_vec();
    }

    pub(crate) fn apply_upstream_state(&mut self, state: &serde_json::Value) -> Result<(), String> {
        if let Some(html) = state["html"].as_str() {
            if html.len() > crate::net::NAV_LIMIT {
                return Err("rewritten document exceeds the size limit".into());
            }
            if html != self.serialize() {
                self.html = Html::parse_document(html);
                self.slots.clear();
                self.touched = true;
            }
        }
        if let Some(redirect) = state["redirect"].as_str() {
            self.set_redirect(redirect)
                .map_err(|error| error.to_string())?;
        }
        let replacement = state["replacement"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                let bytes: Option<Vec<u8>> = state["replacement_bytes"]
                    .as_array()?
                    .iter()
                    .map(|value| value.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect();
                bytes.map(|bytes| {
                    crate::net::decode_body(
                        &bytes,
                        state["content_type"]
                            .as_str()
                            .unwrap_or("text/html; charset=UTF-8"),
                    )
                })
            });
        if let Some(replacement) = replacement {
            if replacement.len() > crate::net::NAV_LIMIT {
                return Err("script replacement exceeds the size limit".into());
            }
            self.replacement = Some(replacement);
            self.replacement_type = state["content_type"].as_str().map(str::to_owned);
            self.actions |= ACTION_CONTENT_REPLACE;
            self.touched = true;
        }
        for pair in state["headers"].as_array().into_iter().flatten() {
            let Some(name) = pair[0].as_str() else {
                return Err("invalid header name".into());
            };
            let Some(value) = pair[1].as_str() else {
                return Err("invalid header value".into());
            };
            self.headers
                .retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
            self.headers.push((name.to_owned(), value.to_owned()));
            self.actions |= ACTION_SET_HEADERS;
        }
        for domain in state["same_domains"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            if !self.same_domains.iter().any(|existing| existing == domain) {
                self.same_domains.push(domain.to_owned());
            }
        }
        Ok(())
    }

    pub fn document_title(&self) -> String {
        let Ok(selector) = Selector::parse("title") else {
            return String::new();
        };
        self.html
            .select(&selector)
            .next()
            .map(|element| collapse(&element.text().collect::<String>()))
            .unwrap_or_default()
    }
}

impl Host for DomHost {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>, String> {
        let value = match name {
            "query" => self.query(args)?,
            "query_all" => self.query_all(args)?,
            "get_attr" => Value::str(self.attr_string(args)?),
            "set_attr" => self.set_attr(args)?,
            "has_attr" => Value::Int(if self.has_attr(args)? { 1 } else { 0 }),
            "remove" => self.remove(args)?,
            "remove_all" => self.remove_all(args)?,
            "unwrap" => self.unwrap_element(args)?,
            "tag" | "get_type" => Value::str(self.tag(args)?),
            "text" | "extract_text" => Value::str(self.text(args)?),
            "html" => Value::str(self.outer_html(args)?),
            "set_html" => self.set_html(args)?,
            "append_html" => self.append_html(args)?,
            "request_url" => Value::str(self.url.to_string()),
            "request_host" => Value::str(self.url.host_str().unwrap_or("")),
            "request_path" => Value::str(self.url.path()),
            "request_query" => Value::str(query_of(&self.url)),
            "request_method" => Value::str("GET"),
            "set_redirect" => {
                self.set_redirect(&required_str(args, 0)?)?;
                Value::Int(1)
            }
            "replace_with_html" => {
                self.replacement = Some(required_str(args, 0)?);
                self.actions |= ACTION_DOCUMENT_REPLACE;
                self.touched = true;
                Value::Int(1)
            }
            "add_same_domain" => {
                self.same_domains.push(required_str(args, 0)?);
                Value::Int(1)
            }
            "set_header" => {
                self.headers
                    .push((required_str(args, 0)?, required_str(args, 1)?));
                self.actions |= ACTION_SET_HEADERS;
                Value::Int(1)
            }
            "http_get" => Value::str(self.http_get(&required_str(args, 0)?)?),
            "resolve_url" => Value::str(self.resolve(args)?),
            "html_escape" => Value::str(crate::page::escape_html(&required_str(args, 0)?)),
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}

impl DomHost {
    fn query(&mut self, args: &[Value]) -> Result<Value, String> {
        let (root, selector) = self.rooted_selector(args)?;
        let ids = self.query_ids(&selector, root)?;
        match ids.first().copied() {
            Some(id) => Ok(self.intern(id)),
            None => Ok(Value::Null),
        }
    }

    fn query_all(&mut self, args: &[Value]) -> Result<Value, String> {
        let (root, selector) = self.rooted_selector(args)?;
        let ids = self.query_ids(&selector, root)?;
        let handles = ids.into_iter().map(|id| self.intern(id)).collect();
        Ok(Value::arr(handles))
    }

    fn attr_string(&self, args: &[Value]) -> Result<String, String> {
        if args.first().is_some_and(is_null_handle) {
            return Ok(String::new());
        }
        let id = self.lookup(required(args, 0)?)?;
        let name = required_str(args, 1)?;
        let node = self.html.tree.get(id).ok_or("stale element")?;
        let Some(element) = node.value().as_element() else {
            return Err("not an element".into());
        };
        Ok(attribute(element, &name).unwrap_or_default())
    }

    fn has_attr(&self, args: &[Value]) -> Result<bool, String> {
        if args.first().is_some_and(is_null_handle) {
            return Ok(false);
        }
        let id = self.lookup(required(args, 0)?)?;
        let name = required_str(args, 1)?;
        let node = self.html.tree.get(id).ok_or("stale element")?;
        let Some(element) = node.value().as_element() else {
            return Err("not an element".into());
        };
        Ok(attribute(element, &name).is_some())
    }

    fn set_attr(&mut self, args: &[Value]) -> Result<Value, String> {
        let id = self.lookup(required(args, 0)?)?;
        let name = required_str(args, 1)?;
        let value = required_str(args, 2)?;
        let mut node = self.html.tree.get_mut(id).ok_or("stale element")?;
        let Node::Element(element) = node.value() else {
            return Err("not an element".into());
        };
        if assign_attr(element, &name, &value) {
            self.touched = true;
        }
        Ok(Value::Int(1))
    }

    fn remove(&mut self, args: &[Value]) -> Result<Value, String> {
        if args.first().is_some_and(is_null_handle) {
            return Ok(Value::Int(0));
        }
        let id = self.lookup(required(args, 0)?)?;
        let mut node = self.html.tree.get_mut(id).ok_or("stale element")?;
        if node.parent().is_some() {
            node.detach();
            self.touched = true;
            return Ok(Value::Int(1));
        }
        Ok(Value::Int(0))
    }

    fn remove_all(&mut self, args: &[Value]) -> Result<Value, String> {
        let selector = required_str(args, 0)?;
        let ids = self.query_ids(&selector, None)?;
        let mut count = 0i32;
        for id in ids {
            if let Some(mut node) = self.html.tree.get_mut(id) {
                if node.parent().is_some() {
                    node.detach();
                    count += 1;
                }
            }
        }
        if count > 0 {
            self.touched = true;
        }
        Ok(Value::Int(count))
    }

    fn unwrap_element(&mut self, args: &[Value]) -> Result<Value, String> {
        let id = self.lookup(required(args, 0)?)?;
        let children: Vec<NodeId> = {
            let node = self.html.tree.get(id).ok_or("stale element")?;
            if node.parent().is_none() {
                return Err("element has no parent".into());
            }
            node.children().map(|child| child.id()).collect()
        };
        for child in children {
            self.html
                .tree
                .get_mut(id)
                .ok_or("stale element")?
                .insert_id_before(child);
        }
        self.html.tree.get_mut(id).ok_or("stale element")?.detach();
        self.touched = true;
        Ok(Value::Int(1))
    }

    fn tag(&self, args: &[Value]) -> Result<String, String> {
        let id = self.lookup(required(args, 0)?)?;
        let node = self.html.tree.get(id).ok_or("stale element")?;
        node.value()
            .as_element()
            .map(|element| element.name().to_string())
            .ok_or_else(|| "not an element".into())
    }

    fn text(&self, args: &[Value]) -> Result<String, String> {
        if args.is_empty() {
            return Ok(self.html.root_element().text().collect());
        }
        if args.first().is_some_and(is_null_handle) {
            return Ok(String::new());
        }
        let id = self.lookup(required(args, 0)?)?;
        let node = self.html.tree.get(id).ok_or("stale element")?;
        Ok(raw_text(node))
    }

    fn outer_html(&self, args: &[Value]) -> Result<String, String> {
        if args.is_empty() {
            return Ok(self.html.html());
        }
        let id = self.lookup(required(args, 0)?)?;
        let node = self.html.tree.get(id).ok_or("stale element")?;
        if !node.value().is_element() {
            return Ok(raw_text(node));
        }
        Ok(ElementRef::wrap(node).ok_or("not an element")?.html())
    }

    fn set_html(&mut self, args: &[Value]) -> Result<Value, String> {
        let id = self.lookup(required(args, 0)?)?;
        let markup = required_str(args, 1)?;
        self.replace_children(id, &markup, true)?;
        self.actions |= ACTION_CONTENT_REPLACE;
        Ok(Value::Int(1))
    }

    fn append_html(&mut self, args: &[Value]) -> Result<Value, String> {
        let id = self.lookup(required(args, 0)?)?;
        let markup = required_str(args, 1)?;
        self.replace_children(id, &markup, false)?;
        Ok(Value::Int(1))
    }

    fn replace_children(&mut self, id: NodeId, markup: &str, clear: bool) -> Result<(), String> {
        if clear {
            let children: Vec<NodeId> = self
                .html
                .tree
                .get(id)
                .ok_or("stale element")?
                .children()
                .map(|child| child.id())
                .collect();
            for child in children {
                if let Some(mut node) = self.html.tree.get_mut(child) {
                    node.detach();
                }
            }
        }
        let fragment = Html::parse_fragment(markup);
        let sources = fragment_nodes(&fragment);
        let added = !sources.is_empty();
        for source in sources {
            clone_into(&mut self.html.tree, id, &fragment.tree, source);
        }
        if clear || added {
            self.touched = true;
        }
        Ok(())
    }

    fn set_redirect(&mut self, raw: &str) -> Result<(), String> {
        let next = if raw.contains("://") {
            Url::parse(raw).map_err(|err| err.to_string())?
        } else {
            self.url.join(raw).map_err(|err| err.to_string())?
        };
        match next.scheme() {
            "http" | "https" | "file" | "cyberdog" => {}
            other => return Err(format!("cannot redirect to {other}")),
        }
        self.redirect = Some(next);
        self.actions |= ACTION_REDIRECT;
        self.touched = true;
        Ok(())
    }

    fn resolve(&self, args: &[Value]) -> Result<String, String> {
        let (base, relative) = if args.len() >= 2 {
            let base = Url::parse(&required_str(args, 0)?).map_err(|err| err.to_string())?;
            (base, required_str(args, 1)?)
        } else {
            (self.url.clone(), required_str(args, 0)?)
        };
        base.join(&relative)
            .map(|url| url.to_string())
            .map_err(|err| err.to_string())
    }

    fn http_get(&self, raw: &str) -> Result<String, String> {
        let target = self
            .url
            .join(raw)
            .or_else(|_| Url::parse(raw))
            .map_err(|err: url::ParseError| err.to_string())?;
        if target.scheme() != "https" {
            return Err("http_get only fetches https URLs".into());
        }
        if self.policy.blocks(&target) {
            return Err(format!(
                "blocked {}",
                target.host_str().unwrap_or(&target.to_string())
            ));
        }
        let request = FetchRequest {
            url: &target,
            stop: &self.stop,
            headers: &[],
            max_bytes: SCRIPT_LIMIT,
            timeout: Duration::from_secs(15),
        };
        let fetched = self
            .loader
            .load_with_policy(&request, &self.policy)
            .map_err(|err: Error| err.to_string())?;
        if !fetched.textual {
            return Err("http_get response is not text".into());
        }
        Ok(fetched.body)
    }

    fn query_ids(&self, selector: &str, root: Option<NodeId>) -> Result<Vec<NodeId>, String> {
        let expanded = expand_selector(selector);
        let parsed = Selector::parse(&expanded).map_err(|err| format!("bad selector: {err:?}"))?;
        if let Some(id) = root {
            let node = self.html.tree.get(id).ok_or("stale element")?;
            if !node.value().is_element() {
                return Err("not an element".into());
            }
            let element = ElementRef::wrap(node).ok_or("not an element")?;
            return Ok(element.select(&parsed).map(|item| item.id()).collect());
        }
        Ok(self.html.select(&parsed).map(|item| item.id()).collect())
    }

    fn lookup(&self, value: &Value) -> Result<NodeId, String> {
        if is_null_handle(value) {
            return Err("null element".into());
        }
        let Value::Handle(handle) = value else {
            return Err("expected an element".into());
        };
        let index = usize::try_from(*handle)
            .map_err(|_| "bad handle")?
            .checked_sub(1)
            .ok_or("bad handle")?;
        self.slots
            .get(index)
            .copied()
            .ok_or_else(|| "stale element".into())
    }

    fn intern(&mut self, id: NodeId) -> Value {
        if let Some(index) = self.slots.iter().position(|slot| *slot == id) {
            return Value::Handle((index + 1) as u64);
        }
        self.slots.push(id);
        Value::Handle(self.slots.len() as u64)
    }
}

fn selector_args(args: &[Value]) -> Result<(Option<NodeId>, String), String> {
    Ok((None, required_str(args, 0)?))
}

fn required<'a>(args: &'a [Value], index: usize) -> Result<&'a Value, String> {
    args.get(index)
        .ok_or_else(|| format!("missing argument {}", index + 1))
}

fn required_str(args: &[Value], index: usize) -> Result<String, String> {
    required(args, index)?
        .borrow_str()
        .ok_or_else(|| "expected a string".into())
}

fn is_null_handle(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Int(0) | Value::Handle(0))
}

fn query_of(url: &Url) -> String {
    url.query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default()
}

fn attribute(element: &Element, name: &str) -> Option<String> {
    element
        .attrs
        .iter()
        .find(|(qual, _)| {
            let local: &str = &qual.local;
            local.eq_ignore_ascii_case(name)
        })
        .map(|(_, value)| value.to_string())
}

fn assign_attr(element: &mut Element, name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let qual = QualName::new(None, ns!(), LocalName::from(name.as_str()));
    if let Ok(index) = element.attrs.binary_search_by(|attr| attr.0.cmp(&qual)) {
        if element.attrs[index].1.as_ref() == value {
            return false;
        }
        element.attrs[index].1 = StrTendril::from(value);
        return true;
    }
    element.attrs.push((qual, StrTendril::from(value)));
    element
        .attrs
        .sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let _ = local_name!("div");
    true
}

fn expand_selector(input: &str) -> String {
    let mut out = String::new();
    let mut in_bracket = false;
    let mut quote = None;
    for ch in input.chars() {
        match ch {
            '\'' | '"' if in_bracket => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                }
                out.push(ch);
            }
            '[' if quote.is_none() => {
                in_bracket = true;
                out.push(ch);
            }
            ']' if quote.is_none() => {
                in_bracket = false;
                out.push(ch);
            }
            ',' if in_bracket && quote.is_none() => {
                out.push(']');
                out.push('[');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn fragment_nodes(html: &Html) -> Vec<NodeId> {
    if let Ok(selector) = Selector::parse("body") {
        if let Some(body) = html.select(&selector).next() {
            return body.children().map(|child| child.id()).collect();
        }
    }
    html.tree
        .root()
        .children()
        .map(|child| child.id())
        .collect()
}

fn clone_into(dst: &mut Tree<Node>, parent: NodeId, src: &Tree<Node>, id: NodeId) {
    let Some(node) = src.get(id) else {
        return;
    };
    let value = node.value().clone();
    let Some(mut parent_node) = dst.get_mut(parent) else {
        return;
    };
    let new_id = parent_node.append(value).id();
    drop(parent_node);
    let children: Vec<NodeId> = src
        .get(id)
        .map(|node| node.children().map(|child| child.id()).collect())
        .unwrap_or_default();
    for child in children {
        clone_into(dst, new_id, src, child);
    }
}

fn raw_text(node: ego_tree::NodeRef<'_, Node>) -> String {
    if let Some(text) = node.value().as_text() {
        return text.text.to_string();
    }
    let mut out = String::new();
    for child in node.children() {
        out.push_str(&raw_text(child));
    }
    out
}

// `query(element, selector)` needs the element id, which `selector_args` cannot
// see without the slot table. The two-argument form is handled here.
impl DomHost {
    fn rooted_selector(&self, args: &[Value]) -> Result<(Option<NodeId>, String), String> {
        if args.len() >= 2 {
            if is_null_handle(&args[0]) {
                return Ok((None, required_str(args, 1)?));
            }
            if matches!(args[0], Value::Handle(_)) {
                return Ok((Some(self.lookup(&args[0])?), required_str(args, 1)?));
            }
        }
        selector_args(args)
    }
}
