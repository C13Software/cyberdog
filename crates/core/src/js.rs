//! One-shot JavaScript. The context and its pending evaluation are dropped
//! together, including when an execution budget or deadline is reached.

use std::future::Future;
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use boa_engine::{Context, Script, Source};

const VM_SLICE: u32 = 256;
const MAX_SOURCE_BYTES: usize = 256 * 1024;
const MAX_REPLACEMENT_BYTES: usize = 8 * 1024 * 1024;

pub fn run_temporary(
    html: &str,
    url: &str,
    source: &str,
    timeout: Duration,
) -> Result<Option<String>, String> {
    if timeout.is_zero() {
        return Err("JavaScript timeout is zero".into());
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err("JavaScript source exceeds the size limit".into());
    }
    let timeout = timeout.min(Duration::from_secs(10));
    let started = Instant::now();
    let timeout_ms = timeout.as_millis().max(1) as u64;
    let url_lit = serde_json::to_string(url).map_err(|err| err.to_string())?;
    let html_lit = serde_json::to_string(html).map_err(|err| err.to_string())?;
    let source = format!(
        "var cyberdogUrl = {url_lit};\nvar cyberdogHtml = {html_lit};\n{source}\ncyberdogHtml;\n"
    );
    let mut context = Context::default();
    let limits = context.runtime_limits_mut();
    limits.set_loop_iteration_limit(timeout_ms.saturating_mul(1_000));
    limits.set_recursion_limit(128);
    limits.set_stack_size_limit(16 * 1024);
    let script = Script::parse(Source::from_bytes(source.as_bytes()), None, &mut context)
        .map_err(|err| err.to_string())?;

    // Boa cooperatively yields after a bounded number of VM operations. Poll
    // on this thread so timing out drops the evaluation rather than abandoning
    // a worker that keeps executing. The loop limit also bounds nested eval,
    // whose synchronous VM execution does not yield to this executor.
    let value = {
        let mut evaluation =
            std::pin::pin!(script.evaluate_async_with_budget(&mut context, VM_SLICE));
        let mut task = TaskContext::from_waker(Waker::noop());
        let max_slices = timeout_ms.saturating_mul(16);
        let mut slices = 0;
        loop {
            if started.elapsed() >= timeout {
                return Err("JavaScript exceeded its time limit".into());
            }
            if slices >= max_slices {
                return Err("JavaScript exceeded its execution budget".into());
            }
            slices += 1;
            match evaluation.as_mut().poll(&mut task) {
                Poll::Ready(result) => break result.map_err(|err| err.to_string())?,
                Poll::Pending => {}
            }
        }
    };
    if started.elapsed() >= timeout {
        return Err("JavaScript exceeded its time limit".into());
    }
    // Converting an arbitrary object can invoke its user-defined toString and
    // start synchronous JavaScript outside the evaluation budget.
    let text = value.as_string().ok_or("cyberdogHtml must be a string")?;
    let updated = text.to_std_string_escaped();
    if updated.len() > MAX_REPLACEMENT_BYTES {
        return Err("JavaScript replacement exceeds the size limit".into());
    }
    if updated == html {
        Ok(None)
    } else {
        Ok(Some(updated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_replacement_and_unchanged_html_finish() {
        assert_eq!(
            run_temporary(
                "<p>Original</p>",
                "https://example.com/",
                "",
                Duration::from_secs(2)
            )
            .unwrap(),
            None
        );
        assert_eq!(
            run_temporary(
                "<p>Original</p>",
                "https://example.com/",
                "cyberdogHtml = '<p>Updated</p>'",
                Duration::from_secs(2)
            )
            .unwrap(),
            Some("<p>Updated</p>".into())
        );
    }

    #[test]
    fn infinite_loops_and_nested_eval_stop_on_this_thread() {
        for source in ["while (true) {}", "eval('while (true) {}')"] {
            let started = Instant::now();
            let error = run_temporary(
                "",
                "https://example.com/",
                source,
                Duration::from_millis(20),
            )
            .unwrap_err();
            assert!(
                error.contains("limit") || error.contains("budget"),
                "{error}"
            );
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }

    #[test]
    fn recursion_has_a_finite_limit() {
        let started = Instant::now();
        let error = run_temporary(
            "",
            "https://example.com/",
            "function recurse() { recurse(); } recurse();",
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            error.contains("recursive") || error.contains("stack"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn output_conversion_cannot_invoke_unbounded_user_code() {
        let error = run_temporary(
            "",
            "https://example.com/",
            "cyberdogHtml = { toString() { while(true) {} } };",
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert_eq!(error, "cyberdogHtml must be a string");
    }
}
