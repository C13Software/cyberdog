//! One-shot JavaScript. A context is created, the script runs, and the context
//! is dropped. Nothing from it is kept except an optional replacement of
//! `cyberdogHtml`.

use std::time::Duration;

use boa_engine::{Context, Source};

pub fn run_temporary(
    html: &str,
    url: &str,
    source: &str,
    timeout: Duration,
) -> Result<Option<String>, String> {
    if timeout.is_zero() {
        return Err("JavaScript timeout is zero".into());
    }
    let url_lit = serde_json::to_string(url).map_err(|err| err.to_string())?;
    let html_lit = serde_json::to_string(html).map_err(|err| err.to_string())?;
    let script = format!(
        "var cyberdogUrl = {url_lit};\nvar cyberdogHtml = {html_lit};\n{source}\ncyberdogHtml;\n"
    );
    let mut context = Context::default();
    let started = std::time::Instant::now();
    let value = context
        .eval(Source::from_bytes(script.as_bytes()))
        .map_err(|err| err.to_string())?;
    if started.elapsed() > timeout {
        return Err("JavaScript exceeded its time limit".into());
    }
    let text = value
        .to_string(&mut context)
        .map_err(|err| err.to_string())?;
    let updated = js_string(&text);
    if updated == html {
        Ok(None)
    } else {
        Ok(Some(updated))
    }
}

fn js_string(value: &boa_engine::JsString) -> String {
    value.to_std_string_escaped()
}
