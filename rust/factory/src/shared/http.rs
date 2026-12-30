//! The factory Worker client: Python's `normalized_origin`, `api_url`, `api` and `cas`.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ureq::tls::{PemItem, RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;

use super::conf::{fm_get, frontmatter, read_conf};
use super::consts::{FALLBACK_CA_FILE, READ_CACHED, READ_TTL};
use super::exit::{fail, Exit, Res};
use super::py::{os_error, printable_line};

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// The first header with this name, compared case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body as strict UTF-8.
    pub fn text(&self) -> Res<String> {
        self.clone().into_text()
    }

    /// `text`, without a copy of the body.
    pub fn into_text(self) -> Res<String> {
        String::from_utf8(self.body)
            .map_err(|_| fail("the Worker sent a body that is not UTF-8", 1))
    }
}

/// `int(s, 10)` for a port: optional sign, ASCII digits, single underscores between digits.
fn parse_port(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let n: i64 = digits.replace('_', "").parse().ok()?;
    Some(if s.starts_with('-') { -n } else { n })
}

/// Python's `normalized_origin`: an https origin, or http for localhost and 127.0.0.1 tests.
pub fn normalized_origin(url: &str, https_only: bool) -> Result<String, ()> {
    if url.is_empty() || url.chars().any(|c| c as u32 <= 32 || c as u32 == 127) {
        return Err(());
    }
    if url.contains(['\\', '?', '#']) {
        return Err(());
    }
    let mut scheme = String::new();
    let mut rest = url;
    if let Some(i) = url.find(':').filter(|&i| i > 0) {
        let head = &url[..i];
        let tail = &url[i + 1..];
        if head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && (tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()))
        {
            scheme = head.to_ascii_lowercase();
            rest = tail;
        }
    }
    let (netloc, path) = match rest.strip_prefix("//") {
        Some(after) => after.split_at(after.find('/').unwrap_or(after.len())),
        None => ("", rest),
    };
    if netloc.contains('[') != netloc.contains(']') || netloc.contains('@') || netloc.ends_with(':')
    {
        return Err(());
    }
    let (host, port) = match netloc.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']').ok_or(())?;
            (host, after.strip_prefix(':').unwrap_or(""))
        }
        None => netloc.split_once(':').unwrap_or((netloc, "")),
    };
    let host = host.to_lowercase();
    if host.is_empty() || !(path.is_empty() || path == "/") {
        return Err(());
    }
    if !port.is_empty() {
        let port = parse_port(port).ok_or(())?;
        if !(1..=65535).contains(&port) {
            return Err(());
        }
    }
    if scheme != "https"
        && !(!https_only && scheme == "http" && (host == "localhost" || host == "127.0.0.1"))
    {
        return Err(());
    }
    Ok(url.strip_suffix('/').unwrap_or(url).to_string())
}

pub fn endpoint_message(config: &Path) -> String {
    format!(
        "api_url in {} must be an HTTPS origin (HTTP is allowed only for localhost or 127.0.0.1 tests).",
        config.display()
    )
}

pub fn token_message(env_file: &Path) -> String {
    format!(
        "Set FACTORY_ACCESS_CLIENT_ID and FACTORY_ACCESS_CLIENT_SECRET in {}, then run /factory init again.",
        env_file.display()
    )
}

pub fn access_message(env_file: &Path) -> String {
    format!(
        "Access rejected the service token; check FACTORY_ACCESS_CLIENT_ID/SECRET in {}",
        env_file.display()
    )
}

/// Python's `api_url`: config.md's `api_url`, normalized.
pub fn api_url(home: &Path) -> Res<String> {
    let config = home.join("config.md");
    let url = if config.exists() {
        let meta = frontmatter(&config)
            .map_err(|e| fail(os_error(&e, Some(&config)), 1))?
            .0;
        fm_get(&meta, "api_url").unwrap_or("").to_string()
    } else {
        String::new()
    };
    if url.is_empty() {
        return Err(fail(
            format!(
                "Set api_url in {}, then run /factory init again.",
                config.display()
            ),
            2,
        ));
    }
    normalized_origin(&url, false).map_err(|_| fail(endpoint_message(&config), 2))
}

/// `urllib.parse.quote(s, safe="/")`.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The proxy urllib would use for this origin: `<scheme>_proxy` (lowercase first), unless `no_proxy`
/// names the host. `ALL_PROXY` and the other scheme's proxy are ignored, as urllib ignores them.
fn proxy_url(origin: &str, var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (scheme, host) = origin.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let env = |name: &str| {
        var(&name.to_lowercase())
            .or_else(|| var(&name.to_uppercase()))
            .filter(|v| !v.is_empty())
    };
    let proxy = env(&format!("{scheme}_proxy"))?;
    let no_proxy = env("no_proxy").unwrap_or_default();
    if no_proxy == "*" {
        return None;
    }
    let host_only = match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    let names_host = |h: &str, name: &str| {
        let (h, name) = (h.to_lowercase(), name.to_lowercase());
        h == name || h.len() > name.len() + 1 && h.ends_with(&format!(".{name}"))
    };
    for name in no_proxy
        .split(',')
        .map(str::trim)
        .map(|n| n.trim_start_matches('.'))
    {
        if !name.is_empty() && (names_host(host_only, name) || names_host(host, name)) {
            return None;
        }
    }
    Some(proxy)
}

/// Each connect, send, read and write wait of every agent, a stalled response body included.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

fn http_timeout() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_HTTP_TIMEOUT.with(std::cell::Cell::get) {
        return limit;
    }
    HTTP_TIMEOUT
}

fn new_agent(roots: RootCerts, origin: &str) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(roots)
        .build();
    let proxy = proxy_url(origin, |name| std::env::var(name).ok())
        .and_then(|url| ureq::Proxy::new(&url).ok());
    let limit = Some(http_timeout());
    Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .user_agent("factory")
        .accept("")
        .proxy(proxy)
        .timeout_connect(limit)
        .timeout_send_request(limit)
        .timeout_recv_response(limit)
        .timeout_per_read(limit)
        .timeout_per_write(limit)
        .tls_config(tls)
        .build()
        .new_agent()
}

/// The largest response body any request reads.
pub const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

/// One agent per origin, so each origin gets its own proxy choice.
pub(crate) fn platform_agent(origin: &str) -> &'static Agent {
    // A shorter timeout gets its own agent, so the cached agents other tests share keep the real one.
    #[cfg(test)]
    if TEST_HTTP_TIMEOUT.with(std::cell::Cell::get).is_some() {
        return Box::leak(Box::new(new_agent(RootCerts::PlatformVerifier, origin)));
    }
    static AGENTS: OnceLock<Mutex<HashMap<String, &'static Agent>>> = OnceLock::new();
    let mut agents = AGENTS.get_or_init(Default::default).lock().unwrap();
    agents
        .entry(origin.to_string())
        .or_insert_with(|| Box::leak(Box::new(new_agent(RootCerts::PlatformVerifier, origin))))
}

#[cfg(test)]
thread_local! {
    /// A test's stand-in for FALLBACK_CA_FILE, so a test can trust its own certificate.
    static FALLBACK_CA_OVERRIDE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// A shorter HTTP_TIMEOUT for this test thread, so a stall test need not wait 30 s.
    pub(crate) static TEST_HTTP_TIMEOUT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn fallback_ca_file() -> String {
    #[cfg(test)]
    if let Some(path) = FALLBACK_CA_OVERRIDE.with(|o| o.borrow().clone()) {
        return path;
    }
    FALLBACK_CA_FILE.to_string()
}

fn fallback_agent(origin: &str) -> Option<Agent> {
    let pem = std::fs::read(fallback_ca_file()).ok()?;
    let certs: Vec<_> = ureq::tls::parse_pem(&pem)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(cert)) => Some(cert),
            _ => None,
        })
        .collect();
    Some(new_agent(RootCerts::new_with_certs(&certs), origin))
}

type Cache = Mutex<HashMap<(String, String), (Instant, Response)>>;

fn reads() -> &'static Cache {
    static READS: OnceLock<Cache> = OnceLock::new();
    READS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text.push_str(": ");
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}

fn cert_error(e: &ureq::Error) -> bool {
    let text = chain(e);
    ["certificate verify failed", "UnknownIssuer", "not trusted"]
        .iter()
        .any(|s| text.contains(s))
}

fn host_not_found() -> &'static str {
    if cfg!(windows) {
        "<urlopen error [Errno 11001] getaddrinfo failed>"
    } else if cfg!(target_os = "macos") {
        "<urlopen error [Errno 8] nodename nor servname provided, or not known>"
    } else {
        "<urlopen error [Errno -2] Name or service not known>"
    }
}

/// What Python's urllib prints for a failed request, untruncated.
pub fn urlopen_detail(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Io(io) if io.raw_os_error().is_some() => {
            format!("<urlopen error {}>", os_error(io, None))
        }
        ureq::Error::Timeout(ureq::Timeout::Connect) => "<urlopen error timed out>".to_string(),
        ureq::Error::Timeout(_) => "timed out".to_string(),
        ureq::Error::HostNotFound => host_not_found().to_string(),
        ureq::Error::BodyExceedsLimit(n) => format!("response body over {n} bytes"),
        other => format!("<urlopen error {other}>"),
    }
}

/// `urlopen_detail` on one line of at most 200 characters.
pub fn urlopen_error(e: &ureq::Error) -> String {
    printable_line(&urlopen_detail(e), 200)
}

pub(crate) fn send(
    agent: &Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    limit: u64,
) -> Result<Response, ureq::Error> {
    let mut request = ureq::http::Request::builder().method(method).uri(url);
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = match body {
        Some(body) => agent.run(request.body(body).map_err(ureq::Error::Http)?)?,
        None => agent.run(request.body(()).map_err(ureq::Error::Http)?)?,
    };
    let status = response.status().as_u16();
    let got = response
        .headers()
        .iter()
        // http.client decodes header values as Latin-1.
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                v.as_bytes().iter().map(|&b| b as char).collect(),
            )
        })
        .collect();
    let body = response
        .into_body()
        .with_config()
        .limit(limit)
        .read_to_vec()?;
    Ok(Response {
        status,
        headers: got,
        body,
    })
}

/// Python's `api`: one request to the factory Worker. Fails 5 on an auth or network failure or a
/// status outside ok. The service token goes only into the request headers.
pub fn api(
    home: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    ok: &[u16],
    headers: &[(&str, &str)],
) -> Res<Response> {
    let env_file = home.join(".env");
    let env = if env_file.exists() {
        read_conf(&env_file).map_err(|e| fail(os_error(&e, Some(&env_file)), 1))?
    } else {
        Default::default()
    };
    let mut sent: Vec<(String, String)> = vec![("User-Agent".into(), "factory".into())];
    let mut set = |name: &str, value: &str| {
        sent.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        sent.push((name.to_string(), value.to_string()));
    };
    for (name, value) in headers {
        set(name, value);
    }
    for (header, var) in [
        ("CF-Access-Client-Id", "FACTORY_ACCESS_CLIENT_ID"),
        ("CF-Access-Client-Secret", "FACTORY_ACCESS_CLIENT_SECRET"),
    ] {
        if let Some(value) = env.get(var).filter(|v| !v.is_empty()) {
            set(header, value);
        }
    }
    // urllib gives every request with a body this Content-Type unless the caller set one.
    if body.is_some()
        && !sent
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
    {
        sent.push((
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        ));
    }
    let origin = api_url(home)?;
    let url = format!("{origin}{path}");
    let key = (origin, path.to_string());
    let cached = method == "GET" && READ_CACHED.is_full(path);
    if method != "GET" && (path.starts_with("/api/pipeline/") || path.starts_with("/api/projects/"))
    {
        reads().lock().unwrap().clear();
    } else if cached {
        if let Some((at, hit)) = reads().lock().unwrap().get(&key) {
            if at.elapsed() < Duration::from_secs(READ_TTL) {
                return Ok(hit.clone());
            }
        }
    }
    let mut result = send(
        platform_agent(&key.0),
        method,
        &url,
        &sent,
        body,
        MAX_BODY_BYTES,
    );
    if result.as_ref().is_err_and(cert_error) {
        let ssl_env = std::env::var_os("SSL_CERT_FILE").is_some_and(|v| !v.is_empty())
            || std::env::var_os("SSL_CERT_DIR").is_some_and(|v| !v.is_empty());
        let fallback = if Path::new(&fallback_ca_file()).is_file() && !ssl_env {
            fallback_agent(&key.0)
        } else {
            None
        };
        if let Some(agent) = fallback {
            result = send(&agent, method, &url, &sent, body, MAX_BODY_BYTES);
        }
    }
    if let Err(e) = &result {
        let hint = if cert_error(e) {
            ". Set SSL_CERT_FILE to your system CA bundle and retry."
        } else {
            ""
        };
        return Err(fail(
            format!("can't reach {url}: {}{hint}", urlopen_error(e)),
            5,
        ));
    }
    let response = result.unwrap();
    let status = response.status;
    if !ok.contains(&status) && [301, 302, 303, 307, 308, 401, 403].contains(&status) {
        return Err(fail(access_message(&env_file), 5));
    }
    if !ok.contains(&status) {
        let detail = printable_line(&String::from_utf8_lossy(&response.body), 2000);
        let short: String = detail.chars().take(200).collect();
        return Err(Exit {
            code: 5,
            stderr: format!("{method} {url} returned {status}: {short}\n"),
            status: Some((status, detail)),
        });
    }
    if cached && status == 200 {
        reads()
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), response.clone()));
    }
    Ok(response)
}

pub(crate) fn jitter() -> Duration {
    let mut h = RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    Duration::from_millis(50 + h.finish() % 451)
}

/// Python's `cas`: read-modify-write one R2 file, retrying when another device wrote it first.
/// change(text, or None if absent) returns (new text or None to skip the write, result). The
/// board goes through `board_client`, which reads the daemon's mirror and writes rows.
pub fn cas<T>(
    home: &Path,
    path: &str,
    mut change: impl FnMut(Option<&str>) -> Res<(Option<String>, T)>,
) -> Res<T> {
    if path == "/api/board" {
        return super::board_client::cas(home, change);
    }
    for _ in 0..20 {
        let read = api(home, "GET", path, None, &[200, 404], &[])?;
        let cond = if read.status == 200 {
            let etag = read
                .header("ETag")
                .ok_or_else(|| fail(format!("{path}: the Worker sent no ETag"), 1))?;
            (
                "If-Match",
                etag.strip_prefix("W/").unwrap_or(etag).to_string(),
            )
        } else {
            ("If-None-Match", "*".to_string())
        };
        let text = if read.status == 200 {
            Some(read.text()?)
        } else {
            None
        };
        let (new, result) = change(text.as_deref())?;
        let Some(new) = new else { return Ok(result) };
        if api(
            home,
            "PUT",
            path,
            Some(new.as_bytes()),
            &[200, 412],
            &[(cond.0, &cond.1)],
        )?
        .status
            == 200
        {
            return Ok(result);
        }
        std::thread::sleep(jitter());
    }
    Err(fail(
        format!("{path} kept changing under us; gave up after 20 tries"),
        5,
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub(crate) struct Seen {
        pub method: String,
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub body: Vec<u8>,
    }

    impl Seen {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }

    /// A loopback server that answers each request with the next reply, as raw HTTP/1.0.
    pub(crate) fn serve(
        replies: Vec<(u16, &'static str, Vec<(&'static str, &'static str)>)>,
    ) -> (String, Arc<Mutex<Vec<Seen>>>) {
        serve_hooked(replies, |_| {})
    }

    /// `serve`, running `before_reply` with the request's index after the request is read and before
    /// its reply is sent, so a test can change a file while a request is in flight.
    pub(crate) fn serve_hooked(
        replies: Vec<(u16, &'static str, Vec<(&'static str, &'static str)>)>,
        before_reply: impl Fn(usize) + Send + 'static,
    ) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (index, (status, body, extra)) in replies.into_iter().enumerate() {
                // Only a request takes a reply: another test's bare connection to a port it freed,
                // which this listener now holds, is dropped.
                let (mut stream, mut reader, method, path) = loop {
                    let (stream, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let mut parts = line.split_whitespace();
                    if let (Some(method), Some(path)) = (parts.next(), parts.next()) {
                        let (method, path) = (method.to_string(), path.to_string());
                        break (stream, reader, method, path);
                    }
                };
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    headers.push((k.to_string(), v.trim().to_string()));
                }
                let length = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .map_or(0, |(_, v)| v.parse().unwrap());
                let mut data = vec![0; length];
                reader.read_exact(&mut data).unwrap();
                log.lock().unwrap().push(Seen {
                    method,
                    path,
                    headers,
                    body: data,
                });
                before_reply(index);
                let mut head = format!("HTTP/1.0 {status} X\r\n");
                for (k, v) in extra {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                stream
                    .write_all(format!("{head}\r\n{body}").as_bytes())
                    .unwrap();
            }
        });
        (origin, seen)
    }

    /// An `http://<host>:<port>` origin that refuses every connection. A child process that another test is
    /// starting holds a copy of every open listener until its exec, so a freed port can still accept a
    /// connection and then reset it. This takes new ports until one refuses.
    pub(crate) fn refused_origin(host: &str) -> String {
        loop {
            let freed = TcpListener::bind((host, 0)).unwrap().local_addr().unwrap();
            if std::net::TcpStream::connect(freed)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
            {
                return format!("http://{freed}");
            }
        }
    }

    pub(crate) fn home_for(name: &str, origin: &str) -> std::path::PathBuf {
        let home = temp_dir(name);
        std::fs::write(
            home.join("config.md"),
            format!("---\napi_url: {origin}\n---\n"),
        )
        .unwrap();
        std::fs::write(
            home.join(".env"),
            "FACTORY_ACCESS_CLIENT_ID=test-id\nFACTORY_ACCESS_CLIENT_SECRET=test-secret\n",
        )
        .unwrap();
        home
    }

    #[test]
    fn agents_are_per_origin() {
        let a = platform_agent("https://a.example");
        let b = platform_agent("https://b.example");
        assert!(!std::ptr::eq(a, b));
        assert!(std::ptr::eq(a, platform_agent("https://a.example")));
    }

    #[test]
    fn http_timeout_is_30s() {
        assert_eq!(HTTP_TIMEOUT, Duration::from_secs(30));
        assert_eq!(http_timeout(), HTTP_TIMEOUT);
    }

    #[test]
    fn body_over_cap_fails() {
        let (origin, _) = serve(vec![(200, "0123456789abcdef0123456789abcdef", vec![])]);
        let agent = platform_agent(&origin);
        let e = send(agent, "GET", &format!("{origin}/x"), &[], None, 16).unwrap_err();
        assert_eq!(urlopen_detail(&e), "response body over 16 bytes");
    }

    #[test]
    fn redirect_is_an_access_failure() {
        let (origin, _) = serve(vec![(
            302,
            "",
            vec![("Location", "https://example.invalid/login")],
        )]);
        let home = home_for("http-302", &origin);
        let e = api(&home, "GET", "/api/board", None, &[200], &[]).unwrap_err();
        assert_eq!(e.code, 5);
        assert_eq!(
            e.stderr,
            format!("{}\n", access_message(&home.join(".env")))
        );
        assert!(!e.stderr.contains("test-secret"));
    }

    #[test]
    fn status_outside_ok_keeps_the_detail() {
        let (origin, seen) = serve(vec![(500, "boom\nbang", vec![])]);
        let home = home_for("http-500", &origin);
        let e = api(&home, "GET", "/api/board", None, &[200], &[]).unwrap_err();
        assert_eq!(
            e.stderr,
            format!("GET {origin}/api/board returned 500: boom bang\n")
        );
        assert_eq!(e.status, Some((500, "boom bang".to_string())));
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].header("CF-Access-Client-Id"), Some("test-id"));
        assert_eq!(
            seen[0].header("CF-Access-Client-Secret"),
            Some("test-secret")
        );
        assert_eq!(seen[0].header("User-Agent"), Some("factory"));
        assert_eq!(seen[0].header("Accept"), None);
        assert_eq!(seen[0].header("Content-Type"), None);
    }

    #[test]
    fn body_gets_urllib_content_type() {
        let (origin, seen) = serve(vec![(200, "", vec![]), (200, "", vec![])]);
        let home = home_for("http-ctype", &origin);
        api(&home, "PUT", "/api/x", Some(b"a=1"), &[200], &[]).unwrap();
        api(
            &home,
            "PUT",
            "/api/x",
            Some(b"{}"),
            &[200],
            &[("Content-Type", "application/json")],
        )
        .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen[0].header("Content-Type"),
            Some("application/x-www-form-urlencoded")
        );
        assert_eq!(seen[0].body, b"a=1");
        assert_eq!(seen[1].header("Content-Type"), Some("application/json"));
    }

    static READ_CACHE_TESTS: Mutex<()> = Mutex::new(());
    const VIEW_PATH: &str = "/api/pipeline/effective/sample";

    fn paths(seen: &Arc<Mutex<Vec<Seen>>>) -> Vec<String> {
        let seen = seen.lock().unwrap();
        seen.iter()
            .filter(|s| s.method == "GET")
            .map(|s| s.path.clone())
            .collect()
    }

    #[test]
    fn test_clears_on_pipeline_write() {
        let _guard = READ_CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (origin, seen) = serve(vec![
            (200, "{}", vec![]),
            (200, "", vec![]),
            (200, "", vec![]),
            (200, "{}", vec![]),
            (200, "", vec![]),
            (200, "{}", vec![]),
        ]);
        let home = home_for("http-read-clears", &origin);
        let read = || api(&home, "GET", VIEW_PATH, None, &[200], &[]).unwrap();
        let put = |path: &str| api(&home, "PUT", path, Some(b"x"), &[200], &[]).unwrap();
        read();
        put("/api/board");
        read();
        assert_eq!(paths(&seen), [VIEW_PATH]);
        for path in ["/api/pipeline/retro/global", "/api/projects/sample.md"] {
            put(path);
            read();
        }
        assert_eq!(paths(&seen), [VIEW_PATH; 3]);
    }

    #[test]
    fn test_404_not_cached() {
        let _guard = READ_CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (origin, seen) = serve(vec![(404, "", vec![]), (404, "", vec![])]);
        let home = home_for("http-read-404", &origin);
        for _ in 0..2 {
            let e = api(&home, "GET", VIEW_PATH, None, &[200], &[]).unwrap_err();
            assert_eq!(e.status.map(|s| s.0), Some(404));
        }
        assert_eq!(paths(&seen), [VIEW_PATH; 2]);
    }

    #[test]
    fn test_expires_after_ttl() {
        let _guard = READ_CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (origin, seen) = serve(vec![(200, "{}", vec![]), (200, "{}", vec![])]);
        let home = home_for("http-read-ttl", &origin);
        let read = || api(&home, "GET", VIEW_PATH, None, &[200], &[]).unwrap();
        let age = |secs: u64| {
            let key = (origin.clone(), VIEW_PATH.to_string());
            reads().lock().unwrap().get_mut(&key).unwrap().0 =
                Instant::now() - Duration::from_secs(secs);
        };
        read();
        age(READ_TTL - 1);
        read();
        assert_eq!(paths(&seen), [VIEW_PATH]);
        age(READ_TTL);
        read();
        assert_eq!(paths(&seen), [VIEW_PATH; 2]);
    }

    #[test]
    fn cas_strips_weak_etags_and_retries_412() {
        let (origin, seen) = serve(vec![
            (200, "old", vec![("ETag", "W/\"x\"")]),
            (412, "", vec![]),
            (404, "", vec![]),
            (200, "", vec![]),
        ]);
        let home = home_for("http-cas", &origin);
        let mut calls = Vec::new();
        let got = cas(&home, "/api/board", |text| {
            calls.push(text.map(str::to_string));
            Ok((Some("new".to_string()), calls.len()))
        })
        .unwrap();
        assert_eq!(got, 2);
        assert_eq!(calls, vec![Some("old".to_string()), None]);
        let seen = seen.lock().unwrap();
        assert_eq!(seen[1].method, "PUT");
        assert_eq!(seen[1].header("If-Match"), Some("\"x\""));
        assert_eq!(seen[3].header("If-None-Match"), Some("*"));
        assert_eq!(seen[3].body, b"new");
    }

    /// A bare connection, as another test makes when it probes a port it freed, takes no reply.
    #[test]
    fn a_stray_connection_leaves_the_reply_for_the_request() {
        let (origin, seen) = serve(vec![(200, "ok", vec![])]);
        let port: u16 = origin.rsplit(':').next().unwrap().parse().unwrap();
        drop(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
        let home = home_for("http-stray", &origin);
        let r = api(&home, "GET", "/projects.json", None, &[200], &[]).unwrap();
        assert_eq!(r.text().unwrap(), "ok");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    // Other tests bind only 127.0.0.1, so on Linux none can take a port freed on 127.0.0.2.
    #[cfg(target_os = "linux")]
    #[test]
    fn refused_origin_refuses_while_children_start() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = AtomicBool::new(false);
        let accepted = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        std::process::Command::new("true").status().unwrap();
                    }
                });
            }
            let accepted = (0..1000)
                .filter(|_| {
                    let origin = refused_origin("127.0.0.2");
                    std::net::TcpStream::connect(origin.strip_prefix("http://").unwrap()).is_ok()
                })
                .count();
            stop.store(true, Ordering::Relaxed);
            accepted
        });
        assert_eq!(accepted, 0);
    }

    #[test]
    fn refused_connection_reads_like_urllib() {
        let origin = refused_origin("127.0.0.1");
        let home = home_for("http-refused", &origin);
        let e = api(&home, "GET", "/projects.json", None, &[200], &[]).unwrap_err();
        assert_eq!(e.code, 5);
        #[cfg(target_os = "linux")]
        assert_eq!(
            e.stderr,
            format!("can't reach {origin}/projects.json: <urlopen error [Errno 111] Connection refused>\n")
        );
        assert!(!e.stderr.contains("test-secret"));
    }

    /// A TLS server with a self-signed certificate that no system store trusts, from `openssl s_server`.
    /// It carries a serverAuth extended key usage because macOS rejects a TLS server certificate without one.
    /// Panics when openssl is missing, so a host without it fails these tests instead of skipping them.
    /// The child is killed when the guard drops.
    struct SelfSigned {
        origin: String,
        cert: std::path::PathBuf,
        child: std::process::Child,
    }

    impl Drop for SelfSigned {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn free_port() -> u16 {
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    }

    /// Starts on `port` and moves to a free one when another listener holds it. Returns only after the
    /// server answered a request under its own certificate, which no other listener can do.
    fn self_signed_server(name: &str, mut port: u16) -> SelfSigned {
        use std::process::{Command, Stdio};
        let dir = temp_dir(name);
        let (key, cert) = (dir.join("key.pem"), dir.join("cert.pem"));
        let made = Command::new("openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            ])
            .args([
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-addext",
                "extendedKeyUsage=serverAuth",
            ])
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("these TLS tests need openssl on PATH");
        assert!(made.success(), "openssl req failed");
        let pem = std::fs::read(&cert).unwrap();
        let trusted = ureq::tls::Certificate::from_pem(&pem).unwrap();
        for _ in 0..6 {
            let origin = format!("https://127.0.0.1:{port}");
            let child = Command::new("openssl")
                .args(["s_server", "-www", "-accept", &port.to_string()])
                .arg("-key")
                .arg(&key)
                .arg("-cert")
                .arg(&cert)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("these TLS tests need openssl on PATH");
            let mut server = SelfSigned {
                origin,
                cert: cert.clone(),
                child,
            };
            TEST_HTTP_TIMEOUT.with(|t| t.set(Some(Duration::from_secs(1))));
            let roots = RootCerts::new_with_certs(std::slice::from_ref(&trusted));
            let agent = new_agent(roots, &server.origin);
            TEST_HTTP_TIMEOUT.with(|t| t.set(None));
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until && server.child.try_wait().unwrap().is_none() {
                if send(&agent, "GET", &server.origin, &[], None, MAX_BODY_BYTES).is_ok() {
                    return server;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            port = free_port();
        }
        panic!("openssl s_server answered on none of 6 ports");
    }

    /// Runs one GET against the untrusted TLS server with the given CA env. The fallback bundle is the
    /// server's own certificate when `trusted_fallback` is set, and a missing file otherwise, so a
    /// fallback retry succeeds exactly when the client makes one.
    fn cert_get(
        name: &str,
        ssl_file: &str,
        ssl_dir: &str,
        trusted_fallback: bool,
    ) -> Res<Response> {
        let server = self_signed_server(name, free_port());
        // home_for clears temp_dir(name), which holds the server's certificate, so the home gets its own.
        let home = home_for(&format!("{name}-home"), &server.origin);
        let fallback = if trusted_fallback {
            server.cert.to_string_lossy().into_owned()
        } else {
            server
                .cert
                .with_file_name("absent.pem")
                .to_string_lossy()
                .into_owned()
        };
        FALLBACK_CA_OVERRIDE.with(|o| *o.borrow_mut() = Some(fallback));
        let _lock = crate::shared::test_env_lock();
        let old = (
            std::env::var_os("SSL_CERT_FILE"),
            std::env::var_os("SSL_CERT_DIR"),
        );
        std::env::set_var("SSL_CERT_FILE", ssl_file);
        std::env::set_var("SSL_CERT_DIR", ssl_dir);
        let result = api(&home, "GET", "/api/board", None, &[200], &[]);
        for (key, value) in [("SSL_CERT_FILE", old.0), ("SSL_CERT_DIR", old.1)] {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        FALLBACK_CA_OVERRIDE.with(|o| *o.borrow_mut() = None);
        std::fs::remove_dir_all(home).unwrap();
        result
    }

    #[test]
    fn self_signed_server_moves_off_a_taken_port() {
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let mut server = self_signed_server("http-taken-port", port);
        assert_ne!(server.origin, format!("https://127.0.0.1:{port}"));
        assert!(server.child.try_wait().unwrap().is_none());
    }

    #[test]
    fn cert_error_retries_with_fallback_bundle() {
        let response = cert_get("http-cert-retry", "", "", true).unwrap();
        assert_eq!(response.status, 200);
    }

    // The fallback bundle trusts the server here, so a retry would return 200. Exit 5 proves the
    // client skipped the retry because SSL_CERT_FILE or SSL_CERT_DIR is set.
    #[test]
    fn cert_error_respects_ssl_cert_file() {
        let e = cert_get("http-cert-file", "/synthetic/ca.pem", "", true).unwrap_err();
        assert_eq!(e.code, 5);
        assert!(
            e.stderr.contains("can't reach https://127.0.0.1:"),
            "{}",
            e.stderr
        );
    }

    #[test]
    fn cert_error_respects_ssl_cert_dir() {
        let e = cert_get("http-cert-dir", "", "/synthetic/certs", true).unwrap_err();
        assert_eq!(e.code, 5);
        assert!(
            e.stderr.contains("can't reach https://127.0.0.1:"),
            "{}",
            e.stderr
        );
    }

    #[test]
    fn cert_error_without_fallback_file_explains() {
        let e = cert_get("http-cert-explains", "", "", false).unwrap_err();
        assert_eq!(e.code, 5);
        assert!(
            e.stderr
                .contains("Set SSL_CERT_FILE to your system CA bundle and retry."),
            "{}",
            e.stderr
        );
    }

    #[test]
    fn proxy_follows_the_origin_scheme_like_urllib() {
        let pick = |origin: &str, env: &[(&str, &str)]| {
            proxy_url(origin, |name| {
                env.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            })
        };
        let p = "http://p:3128";
        assert_eq!(pick("http://127.0.0.1:9", &[("HTTPS_PROXY", p)]), None);
        assert_eq!(
            pick(
                "http://127.0.0.1:9",
                &[("HTTP_PROXY", p), ("NO_PROXY", "localhost,127.0.0.1")]
            ),
            None
        );
        assert_eq!(
            pick("http://127.0.0.1:9", &[("HTTP_PROXY", p)]).as_deref(),
            Some(p)
        );
        assert_eq!(
            pick("https://f.example", &[("HTTPS_PROXY", p)]).as_deref(),
            Some(p)
        );
        assert_eq!(
            pick(
                "https://f.example",
                &[
                    ("https_proxy", "http://low:1"),
                    ("HTTPS_PROXY", "http://up:2")
                ]
            )
            .as_deref(),
            Some("http://low:1")
        );
        assert_eq!(
            pick(
                "https://f.example",
                &[("HTTPS_PROXY", p), ("no_proxy", ".example")]
            ),
            None
        );
        assert_eq!(
            pick(
                "https://f.example:8443",
                &[("HTTPS_PROXY", p), ("NO_PROXY", "*")]
            ),
            None
        );
        assert_eq!(pick("https://f.example", &[("ALL_PROXY", p)]), None);
        assert_eq!(
            pick(
                "https://notexample",
                &[("HTTPS_PROXY", p), ("NO_PROXY", "example")]
            )
            .as_deref(),
            Some(p)
        );
        assert_eq!(pick("https://f.example", &[("HTTPS_PROXY", "")]), None);
    }

    #[test]
    fn origins_match_python() {
        for good in [
            "https://f.example",
            "https://f.example/",
            "HTTPS://F.example:443",
            "http://localhost:8787",
            "http://127.0.0.1:9/",
            "https://[::1]:8",
        ] {
            assert!(normalized_origin(good, false).is_ok(), "{good}");
        }
        assert_eq!(
            normalized_origin("https://f.example/", false).unwrap(),
            "https://f.example"
        );
        for bad in [
            "",
            "http://f.example",
            "https://f.example/x",
            "https://u@f.example",
            "https://f.example?x",
            "https://f.example#x",
            "https://f.example:",
            "https://f.example:0",
            "https://f.example:70000",
            "https://f.example:x",
            "https://f\\x",
            "https:// f.example",
            "https:///x",
            "ftp://f.example",
            "https://[::1",
            "f.example",
        ] {
            assert!(normalized_origin(bad, false).is_err(), "{bad}");
        }
        assert!(normalized_origin("http://localhost", true).is_err());
        assert_eq!(quote("009 gone/é~"), "009%20gone/%C3%A9~");
    }
}
