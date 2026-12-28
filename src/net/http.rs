//! HTTP requests through a bundled libcurl, with per-phase timing.

use super::Tx;
use crate::i18n::tr;
use curl::easy::{Easy2, Handler, HttpVersion, List, WriteError};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Bodies past this size are counted but not kept.
const KEEP: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Version {
    #[default]
    Auto,
    Http1,
    Http2,
}

#[derive(Clone, Default)]
pub struct Config {
    pub method: String,
    pub url: String,
    pub headers: Vec<String>,
    pub body: String,
    pub follow: bool,
    pub insecure: bool,
    pub version: Version,
    pub timeout: Duration,
    /// Send the request to this host[:port] instead, keeping Host and SNI.
    pub connect_to: String,
}

pub enum Event {
    Progress(u64),
    Done(Box<Response>),
    Error(String),
}

#[derive(Clone, Default, Debug)]
pub struct Response {
    pub code: u32,
    pub status_line: String,
    pub remote: String,
    /// Response headers; with redirects, those of every hop.
    pub headers: String,
    pub body: Vec<u8>,
    pub body_size: u64,
    pub timing: Timing,
}

/// Length of each phase in milliseconds, added up over all redirects.
#[derive(Clone, Default, Debug)]
pub struct Timing {
    pub dns: f64,
    pub tcp: f64,
    pub tls: f64,
    pub wait: f64,
    pub download: f64,
    pub total: f64,
}

/// libcurl's connect and TLS timers after one hop, in seconds since the start of
/// that hop and added up over the hops before it. A phase that was skipped adds 0.
#[derive(Clone, Copy, Default)]
struct Hop {
    connect: f64,
    tls: f64,
}

impl Timing {
    /// All arguments are libcurl's sums over every hop, in seconds. With an http ->
    /// https redirect those alone do not tell how long TLS took: the connect time
    /// covers both hops and the TLS mark only the second. Hence `hops`.
    fn new(dns: f64, hops: &[Hop], first_byte: f64, total: f64) -> Self {
        let (mut tls, mut connected, mut before) = (0.0, 0.0, Hop::default());
        for hop in hops {
            let connect = hop.connect - before.connect;
            let secured = hop.tls - before.tls;
            tls += if secured > 0.0 { (secured - connect).max(0.0) } else { 0.0 };
            connected += connect.max(secured);
            before = *hop;
        }
        let ms = |seconds: f64| seconds.max(0.0) * 1000.0;
        Self {
            dns: ms(dns),
            tcp: ms(before.connect - dns),
            tls: ms(tls),
            wait: ms(first_byte - connected),
            download: ms(total - first_byte),
            total: ms(total),
        }
    }
}

struct Collect<'a> {
    headers: Vec<u8>,
    body: Vec<u8>,
    size: u64,
    last_report: Instant,
    tx: &'a Tx<Event>,
    /// The handle this belongs to; null until the transfer starts.
    easy: *mut curl_sys::CURL,
    hops: Vec<Hop>,
}

impl Collect<'_> {
    /// Notes the timers of the current hop. A hop can have several status lines (a proxy's
    /// answer to CONNECT, "100 Continue"), of which the last has the final figures.
    fn note_hop(&mut self) {
        if self.easy.is_null() {
            return;
        }
        let mut hop = Hop::default();
        let mut redirects: std::ffi::c_long = 0;
        // SAFETY: libcurl is calling us from inside this handle's transfer, so it is alive, and
        // reading its info in a callback is allowed. Each pointer has the type its item asks for.
        unsafe {
            curl_sys::curl_easy_getinfo(self.easy, curl_sys::CURLINFO_CONNECT_TIME, &raw mut hop.connect);
            curl_sys::curl_easy_getinfo(self.easy, curl_sys::CURLINFO_APPCONNECT_TIME, &raw mut hop.tls);
            curl_sys::curl_easy_getinfo(self.easy, curl_sys::CURLINFO_REDIRECT_COUNT, &raw mut redirects);
        }
        self.hops.truncate(redirects as usize);
        self.hops.push(hop);
    }
}

impl Handler for Collect<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        self.size += data.len() as u64;
        let room = KEEP.saturating_sub(self.body.len());
        self.body.extend_from_slice(&data[..data.len().min(room)]);
        if self.last_report.elapsed() > Duration::from_millis(150) {
            self.last_report = Instant::now();
            self.tx.send(Event::Progress(self.size));
        }
        Ok(data.len())
    }

    fn header(&mut self, data: &[u8]) -> bool {
        // A new status line after a redirect: forget the previous hop's body.
        if data.starts_with(b"HTTP/") {
            self.body.clear();
            self.size = 0;
            self.note_hop();
        }
        self.headers.extend_from_slice(data);
        true
    }

    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self.tx.stopped()
    }
}

fn takes_body(method: &str) -> bool {
    !matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// The headers that will be sent: the user's, plus a JSON content type when
/// the body is JSON and no type was given.
fn effective_headers(cfg: &Config) -> Vec<String> {
    let mut headers: Vec<String> = cfg.headers.iter().map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()).collect();
    let has_type = headers.iter().any(|h| h.to_ascii_lowercase().starts_with("content-type"));
    let is_json = serde_json::from_str::<serde_json::Value>(&cfg.body).is_ok_and(|v| v.is_object() || v.is_array());
    if takes_body(&cfg.method) && !has_type && is_json {
        headers.push("Content-Type: application/json".into());
    }
    headers
}

/// `connect_to` in libcurl's HOST1:PORT1:HOST2:PORT2 form; empty parts mean "any / unchanged".
fn connect_to_entry(target: &str) -> String {
    let target = target.trim();
    let bare_v6 = target.parse::<std::net::Ipv6Addr>().is_ok();
    let has_port = !bare_v6 && target.rsplit(']').next().unwrap_or("").contains(':');
    match (bare_v6, has_port) {
        (true, _) => format!("::[{target}]:"),
        (_, true) => format!("::{target}"),
        _ => format!("::{target}:"),
    }
}

pub fn run(cfg: &Config, tx: &Tx<Event>) {
    match request(cfg, tx) {
        Ok(r) => tx.send(Event::Done(Box::new(r))),
        Err(e) => tx.send(Event::Error(e)),
    }
}

fn request(cfg: &Config, tx: &Tx<Event>) -> Result<Response, String> {
    let handler = Collect {
        headers: Vec::new(),
        body: Vec::new(),
        size: 0,
        last_report: Instant::now(),
        tx,
        easy: std::ptr::null_mut(),
        hops: Vec::new(),
    };
    let mut easy = Easy2::new(handler);
    configure(cfg, &mut easy).map_err(|e| e.to_string())?;
    easy.get_mut().easy = easy.raw();
    if let Err(e) = easy.perform() {
        let detail = e.extra_description().unwrap_or(e.description()).to_owned();
        return Err(format!("curl ({}): {detail}", e.code()));
    }

    let seconds = |d: Result<Duration, curl::Error>| d.unwrap_or_default().as_secs_f64();
    let timing = Timing::new(
        seconds(easy.namelookup_time()),
        &easy.get_ref().hops,
        seconds(easy.starttransfer_time()),
        seconds(easy.total_time()),
    );
    let remote = match easy.primary_ip() {
        Ok(Some(ip)) => {
            let port = easy.primary_port().unwrap_or(0);
            if ip.contains(':') { format!("[{ip}]:{port}") } else { format!("{ip}:{port}") }
        }
        _ => String::new(),
    };
    let code = easy.response_code().unwrap_or(0);
    let got = easy.get_mut();
    let headers = String::from_utf8_lossy(&got.headers).replace("\r\n", "\n").trim_end().to_owned();
    let status_line = headers.lines().rfind(|l| l.starts_with("HTTP/")).unwrap_or("").trim().to_owned();
    Ok(Response {
        code,
        status_line,
        remote,
        headers,
        body: std::mem::take(&mut got.body),
        body_size: got.size,
        timing,
    })
}

fn configure(cfg: &Config, easy: &mut Easy2<Collect<'_>>) -> Result<(), curl::Error> {
    easy.url(cfg.url.trim())?;
    easy.useragent(concat!("netools/", env!("CARGO_PKG_VERSION")))?;
    easy.accept_encoding("")?; // whatever this libcurl can decode
    easy.connect_timeout(cfg.timeout)?;
    easy.timeout(cfg.timeout)?;
    easy.progress(true)?;
    easy.follow_location(cfg.follow)?;
    easy.max_redirections(10)?;
    if cfg.insecure {
        easy.ssl_verify_peer(false)?;
        easy.ssl_verify_host(false)?;
    }
    easy.http_version(match cfg.version {
        Version::Auto => HttpVersion::V2TLS,
        Version::Http1 => HttpVersion::V11,
        Version::Http2 => HttpVersion::V2PriorKnowledge,
    })?;
    if !cfg.connect_to.trim().is_empty() {
        let mut list = List::new();
        list.append(&connect_to_entry(&cfg.connect_to))?;
        easy.connect_to(list)?;
    }
    match cfg.method.as_str() {
        "GET" => easy.get(true)?,
        "HEAD" => easy.nobody(true)?,
        method => {
            if takes_body(method) && (method == "POST" || !cfg.body.is_empty()) {
                easy.post(true)?;
                easy.post_fields_copy(cfg.body.as_bytes())?;
            }
            // Plain POST must stay unset so a 303 redirect can turn into GET.
            if method != "POST" {
                easy.custom_request(method)?;
            }
        }
    }
    let headers = effective_headers(cfg);
    if !headers.is_empty() {
        let mut list = List::new();
        for h in &headers {
            list.append(h)?;
        }
        easy.http_headers(list)?;
    }
    Ok(())
}

/// The same request as a command line, for pasting into a server's shell.
pub fn command_line(cfg: &Config) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut out = String::from("curl -i");
    match cfg.method.as_str() {
        "GET" => {}
        "HEAD" => out = "curl -I".into(),
        // --data-raw below makes it a POST. -X would also repeat it after a 303 redirect,
        // which is to be followed with GET.
        "POST" => {}
        m => out += &format!(" -X {m}"),
    }
    if cfg.follow {
        out += " -L";
    }
    if cfg.insecure {
        out += " -k";
    }
    match cfg.version {
        Version::Auto => {}
        Version::Http1 => out += " --http1.1",
        Version::Http2 => out += " --http2-prior-knowledge",
    }
    out += &format!(" -m {}", cfg.timeout.as_secs());
    if !cfg.connect_to.trim().is_empty() {
        out += &format!(" --connect-to {}", quote(&connect_to_entry(&cfg.connect_to)));
    }
    for h in effective_headers(cfg) {
        out += &format!(" -H {}", quote(&h));
    }
    if cfg.method == "POST" || takes_body(&cfg.method) && !cfg.body.is_empty() {
        out += &format!(" --data-raw {}", quote(&cfg.body));
    }
    out + " " + &quote(cfg.url.trim())
}

/// What a gateway error from a reverse proxy usually means.
pub fn gateway_hint(code: u32) -> Option<&'static str> {
    Some(match code {
        502 => tr(
            "502：反向代理连不上后端，或后端返回了无效响应。常见原因是 proxy_pass 端口写错，或后端没有启动。",
            "502: the proxy could not reach the backend, or got an invalid answer. Often a wrong proxy_pass port or a stopped backend.",
        ),
        503 => tr(
            "503：服务暂时不可用。常见原因是后端过载、限流，或 upstream 里没有可用的服务器。",
            "503: service unavailable. Often an overloaded backend, rate limiting, or no live server in the upstream.",
        ),
        504 => tr(
            "504：反向代理等待后端超时。常见原因是防火墙丢弃了数据包，或后端处理太慢。",
            "504: the proxy timed out waiting for the backend. Often a firewall dropping packets, or a slow backend.",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn base(url: &str) -> Config {
        Config { method: "GET".into(), url: url.into(), timeout: Duration::from_secs(5), ..Default::default() }
    }

    /// Answers one request and returns what it received.
    fn serve_once(answer: &'static [u8]) -> (u16, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = s.read(&mut buf) {
                got.extend_from_slice(&buf[..n]);
                if n == 0 {
                    break;
                }
            }
            s.write_all(answer).unwrap();
            String::from_utf8(got).unwrap()
        });
        (port, t)
    }

    fn fetch(cfg: Config) -> Result<Response, String> {
        for e in crate::net::test_run(move |tx| run(&cfg, tx)) {
            match e {
                Event::Done(r) => return Ok(*r),
                Event::Error(e) => return Err(e),
                Event::Progress(_) => {}
            }
        }
        panic!("no result")
    }

    #[test]
    fn posts_json_through_connect_to() {
        let (port, server) =
            serve_once(b"HTTP/1.1 502 Bad Gateway\r\nX-Test: 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
        let r = fetch(Config {
            method: "POST".into(),
            body: r#"{"a":1}"#.into(),
            headers: vec!["X-Key: k".into()],
            connect_to: format!("127.0.0.1:{port}"),
            ..base("http://api.example.invalid/v1")
        })
        .unwrap();
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1 HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Host: api.example.invalid\r\n"));
        assert!(request.contains("X-Key: k\r\n") && request.contains("Content-Type: application/json\r\n"));
        assert!(request.ends_with(r#"{"a":1}"#));
        assert_eq!((r.code, r.body.as_slice(), r.body_size), (502, &b"hi"[..], 2));
        assert_eq!(r.status_line, "HTTP/1.1 502 Bad Gateway");
        assert_eq!(r.remote, format!("127.0.0.1:{port}"));
        assert!(gateway_hint(r.code).is_some());
    }

    #[test]
    fn reports_refused_connection() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let e = fetch(base(&format!("http://127.0.0.1:{port}/"))).unwrap_err();
        assert!(e.starts_with("curl (7)"), "{e}");
    }

    #[test]
    fn connect_to_forms() {
        assert_eq!(connect_to_entry("10.0.0.1"), "::10.0.0.1:");
        assert_eq!(connect_to_entry("10.0.0.1:8443"), "::10.0.0.1:8443");
        assert_eq!(connect_to_entry("::1"), "::[::1]:");
        assert_eq!(connect_to_entry("[::1]:80"), "::[::1]:80");
    }

    #[test]
    fn command_line_quotes() {
        let cfg = Config { method: "POST".into(), body: "it's".into(), follow: true, ..base("http://a/") };
        assert_eq!(command_line(&cfg), r"curl -i -L -m 5 --data-raw 'it'\''s' 'http://a/'");
        let with = |method: &str, body: &str| {
            command_line(&Config { method: method.into(), body: body.into(), ..base("http://a/") })
        };
        assert_eq!(with("POST", ""), "curl -i -m 5 --data-raw '' 'http://a/'");
        assert_eq!(with("PUT", "x"), "curl -i -X PUT -m 5 --data-raw 'x' 'http://a/'");
        assert_eq!(with("DELETE", ""), "curl -i -X DELETE -m 5 'http://a/'");
    }

    fn assert_timing(t: &Timing, expected: [f64; 6]) {
        let got = [t.dns, t.tcp, t.tls, t.wait, t.download, t.total];
        assert!(got.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-6), "{got:?} is not {expected:?}");
    }

    #[test]
    fn timing_of_one_request() {
        let plain = Hop { connect: 0.030, tls: 0.0 };
        assert_timing(&Timing::new(0.010, &[plain], 0.070, 0.075), [10.0, 20.0, 0.0, 40.0, 5.0, 75.0]);
        let secure = Hop { connect: 0.030, tls: 0.080 };
        assert_timing(&Timing::new(0.010, &[secure], 0.100, 0.100), [10.0, 20.0, 50.0, 20.0, 0.0, 100.0]);
    }

    #[test]
    fn timing_across_redirects() {
        // http: dns 10, tcp 20, wait 40. Then https: dns 5, tcp 20, tls 50, wait 30.
        let http = Hop { connect: 0.030, tls: 0.0 };
        let https = Hop { connect: 0.055, tls: 0.075 };
        let sums = (0.015, 0.175, 0.175);
        assert_timing(&Timing::new(sums.0, &[http, https], sums.1, sums.2), [15.0, 40.0, 50.0, 70.0, 0.0, 175.0]);
        // A third hop on the same connection adds neither connect nor TLS time.
        assert_timing(&Timing::new(0.015, &[http, https, https], 0.2, 0.2), [15.0, 40.0, 50.0, 95.0, 0.0, 200.0]);
    }

    #[test]
    fn follows_a_redirect() {
        let (port, target) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let answer = format!(
            "HTTP/1.1 303 See Other\r\nLocation: http://127.0.0.1:{port}/b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (first_port, first) = serve_once(answer.leak().as_bytes());
        let r = fetch(Config {
            method: "POST".into(),
            body: "x".into(),
            follow: true,
            ..base(&format!("http://127.0.0.1:{first_port}/a"))
        })
        .unwrap();
        assert!(first.join().unwrap().starts_with("POST /a "));
        assert!(target.join().unwrap().starts_with("GET /b "));
        assert_eq!((r.code, r.body.as_slice()), (200, &b"ok"[..]));
        // Both servers wait 300 ms before they answer.
        let t = &r.timing;
        assert!(t.wait > 500.0 && t.tls == 0.0 && t.tcp < 100.0, "{t:?}");
        assert!((t.dns + t.tcp + t.wait + t.download - t.total).abs() < 5.0, "{t:?}");
    }
}
