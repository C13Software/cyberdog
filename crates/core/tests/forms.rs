use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use cyberdog_core::{Browser, FormSubmission};

#[test]
fn forms_preserve_method_body_redirects_history_and_blocking() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for _ in 0..6 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            input.read_line(&mut request).unwrap();
            let mut length = 0;
            let mut content_type = String::new();
            loop {
                let mut header = String::new();
                input.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                    if name.eq_ignore_ascii_case("content-type") {
                        content_type = value.trim().to_owned();
                    }
                }
            }
            let mut body = vec![0; length];
            input.read_exact(&mut body).unwrap();
            let response = if request.starts_with("POST /blocked-redirect ") {
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://blocked.invalid/collect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else if request.starts_with("POST /submit ") {
                "HTTP/1.1 303 See Other\r\nLocation: /results?q=two+words\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else if request.starts_with("POST /stay ") {
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: /echo\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else {
                let html = "<title>Search results</title><p>Result found</p><script>shouldNotRun()</script>";
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len())
            };
            send.send((request, content_type, String::from_utf8(body).unwrap()))
                .unwrap();
            socket.write_all(response.as_bytes()).unwrap();
        }
    });
    let profile =
        std::env::temp_dir().join(format!("cyberdog-form-network-{}", std::process::id()));
    let browser = Browser::open(&profile).unwrap();
    let tab = browser.active_tab_id();
    let submit = |path: &str, method: &str, body: &str| {
        let generation = browser.interaction_snapshot_in_tab(tab).unwrap().0;
        browser.submit_form_in_tab(
            tab,
            generation,
            FormSubmission {
                url: format!("{origin}{path}"),
                method: method.into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: body.into(),
            },
        )
    };
    let body = "q=two+words&tag=a&tag=b&unicode=%E7%8C%AB";
    let results = submit("/submit", "POST", body).unwrap();
    assert_eq!(results.url, format!("{origin}/results?q=two+words"));
    assert!(!results.post_result);
    assert!(results.html.contains("Result found"));
    assert!(!results.html.contains("shouldNotRun"));
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        (
            "POST /submit HTTP/1.1\r\n".into(),
            "application/x-www-form-urlencoded".into(),
            body.into()
        )
    );
    let redirected = receive.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(redirected.0, "GET /results?q=two+words HTTP/1.1\r\n");
    assert!(redirected.2.is_empty());
    let results = submit("/stay", "POST", body).unwrap();
    assert!(results.post_result);
    assert_eq!(results.url, format!("{origin}/echo"));
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap().2,
        body
    );
    let retained = receive.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(retained.0, "POST /echo HTTP/1.1\r\n");
    assert_eq!(retained.2, body);
    assert!(browser
        .reload_in_tab(tab)
        .unwrap_err()
        .to_string()
        .contains("POST result"));
    let results = submit("/search?q=two+words&tag=a&tag=b", "GET", "").unwrap();
    assert!(!results.post_result);
    let get = receive.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(get.0, "GET /search?q=two+words&tag=a&tag=b HTTP/1.1\r\n");
    assert!(get.2.is_empty());
    browser.deny_host("blocked.invalid").unwrap();
    assert!(submit("/blocked-redirect", "POST", body)
        .unwrap_err()
        .to_string()
        .contains("blocked"));
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap().0,
        "POST /blocked-redirect HTTP/1.1\r\n"
    );
    assert_eq!(
        browser.download_in_tab(tab).blocked_domains,
        ["blocked.invalid"]
    );
    server.join().unwrap();
    browser.deny_host("127.0.0.1").unwrap();
    assert!(submit("/blocked", "POST", body)
        .unwrap_err()
        .to_string()
        .contains("blocked"));
    let stale = FormSubmission {
        url: format!("{origin}/stale"),
        method: "POST".into(),
        content_type: "application/x-www-form-urlencoded".into(),
        body: body.into(),
    };
    assert_eq!(
        browser
            .submit_form_in_tab(tab, 0, stale)
            .unwrap_err()
            .to_string(),
        "superseded"
    );
    drop(browser);
    let _ = std::fs::remove_dir_all(profile);
}
