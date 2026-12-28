//! Turns what people paste into the target boxes into hosts and ports.

use crate::i18n::tr;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const MAX_TARGETS: usize = 4096;

fn too_many() -> String {
    format!("{} {MAX_TARGETS}", tr("目标太多，上限是", "Too many targets; the limit is"))
}

/// Parses "80,443,8000-8010".
fn ports(spec: &str) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (from, to) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse().ok()?, b.trim().parse().ok()?),
            None => {
                let p: u16 = part.parse().ok()?;
                (p, p)
            }
        };
        if from == 0 || from > to {
            return None;
        }
        out.extend(from..=to);
    }
    (!out.is_empty()).then_some(out)
}

/// Splits "host:ports", "[v6]:ports", "host ports", or a URL.
fn host_ports(entry: &str) -> Option<(String, Vec<u16>)> {
    let (entry, default) = match entry.split_once("://") {
        Some((scheme, rest)) => {
            let rest = rest.split(['/', '?', '#']).next()?;
            let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
            let port = match scheme.to_ascii_lowercase().as_str() {
                "https" | "wss" | "grpcs" => Some(443),
                "http" | "ws" | "grpc" => Some(80),
                _ => None, // redis://, mysql://...: the port has to be spelled out
            };
            (rest, port.map(|p| vec![p]))
        }
        None => (entry, None),
    };
    let (host, spec) = if let Some(rest) = entry.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        (host, rest.trim_start_matches(':').trim())
    } else if let Some((host, spec)) = entry.split_once(char::is_whitespace) {
        (host.trim_end_matches(':'), spec.trim())
    } else if entry.matches(':').count() == 1 {
        entry.split_once(':')?
    } else {
        (entry, "") // bare host or bare IPv6 address
    };
    if host.is_empty() || host.contains(['$', '/', ',', ';', '{', '}']) {
        return None;
    }
    // "a.com:80 443": what is left of the space is not a host.
    if host.contains(':') && host.split('%').next()?.parse::<Ipv6Addr>().is_err() {
        return None;
    }
    let ports = if spec.is_empty() { default? } else { ports(spec)? };
    Some((host.to_owned(), ports))
}

/// Drops a trailing comment. A `#` inside a word belongs to it, as in `https://a.com/#/login`.
fn without_comment(line: &str) -> &str {
    let starts = |i: usize| line[..i].chars().next_back().is_none_or(char::is_whitespace);
    let end = line.match_indices('#').map(|(i, _)| i).find(|i| starts(*i));
    &line[..end.unwrap_or(line.len())]
}

/// Splits an nginx configuration into directives. Block openers come out as "name args {".
fn nginx_directives(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut in_variable = false; // inside ${name}, whose braces are not a block
    for line in text.lines() {
        for c in line.split('#').next().unwrap_or("").chars() {
            let current = out.last_mut().expect("never empty");
            match c {
                '{' if current.ends_with('$') => {
                    in_variable = true;
                    current.push(c);
                }
                '}' if in_variable => {
                    in_variable = false;
                    current.push(c);
                }
                '{' => {
                    current.push(c);
                    out.push(String::new());
                }
                '}' | ';' => out.push(String::new()),
                c => current.push(c),
            }
        }
        out.last_mut().expect("never empty").push(' ');
    }
    out
}

/// The address in a `proxy_pass` or `server` value.
struct Backend<'a> {
    /// "host" or "host:port", up to the first variable.
    address: &'a str,
    /// Ready for `host_ports`; `None` when a variable decides where the request goes.
    target: Option<String>,
}

fn backend(value: &str) -> Backend<'_> {
    // These start with a slash (or a question mark), so the address ends before them.
    const PATHS: [&str; 6] = ["request_uri", "uri", "document_uri", "is_args", "args", "query_string"];
    let (scheme, rest) = value.split_once("://").unwrap_or(("", value));
    let whole = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (address, variable) = whole.split_once('$').map_or((whole, None), |(a, v)| (a, Some(v)));
    let port = address.rsplit(']').next().unwrap_or("").split_once(':').map(|(_, port)| port);
    let known = match (port, variable) {
        // A port in front of the variable: "127.0.0.1:3000$request_uri", "127.0.0.1:3000$1".
        (Some(port), _) => !port.is_empty(),
        (None, None) => true,
        (None, Some(v)) => {
            let name = v.trim_start_matches('{').split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next();
            name.is_some_and(|n| PATHS.contains(&n))
        }
    };
    let target = match scheme {
        _ if address.is_empty() || !known => None,
        // "$scheme://10.0.0.1:3000" is fine, but without a port it could be 80 or 443.
        s if s.contains('$') => port.map(|_| address.to_owned()),
        "" => Some(address.to_owned()),
        s => Some(format!("{s}://{address}")),
    };
    Backend { address, target }
}

/// Pulls backend addresses out of an nginx configuration. The second list holds the
/// ones that cannot be probed: unix sockets, and addresses that depend on a variable.
fn nginx_backends(text: &str) -> (Vec<String>, Vec<String>) {
    let mut upstreams = Vec::new();
    let mut found = Vec::new();
    for directive in nginx_directives(text) {
        let mut words = directive.split_whitespace();
        let name = words.next().unwrap_or("");
        let Some(value) = words.next() else { continue };
        let value = value.trim_matches(['"', '\'']);
        match name {
            "upstream" => upstreams.push(value.trim_end_matches('{').to_owned()),
            "proxy_pass" | "grpc_pass" => found.push(value.to_owned()),
            // "server {" is a virtual host, "server 10.0.0.1:80" a backend.
            "server" if value != "{" => {
                let has_port = value.starts_with("unix:") || value.rsplit(']').next().unwrap_or("").contains(':');
                found.push(if has_port { value.to_owned() } else { format!("{value}:80") });
            }
            _ => {}
        }
    }
    let (mut targets, mut skipped) = (Vec::new(), Vec::new());
    for value in found {
        let Backend { address, target } = backend(&value);
        if upstreams.iter().any(|u| u == address) {
            continue; // its servers are in the list already
        }
        match target {
            Some(target) if !value.contains("unix:") => targets.push(target),
            _ if skipped.contains(&value) => {}
            _ => skipped.push(value),
        }
    }
    (targets, skipped)
}

#[derive(Debug, Default)]
pub struct Endpoints {
    pub list: Vec<(String, u16)>,
    /// Backends of an nginx config that were left out, as written there.
    pub skipped: Vec<String>,
}

/// Reads the tcping box: one target per line, or a pasted nginx config.
pub fn endpoints(text: &str) -> Result<Endpoints, String> {
    let nginx = ["proxy_pass", "grpc_pass", "upstream"]
        .iter()
        .any(|k| text.split(|c: char| c.is_whitespace() || c == ';' || c == '{').any(|w| w == *k));
    let (entries, skipped) = if nginx {
        nginx_backends(text)
    } else {
        let lines = text.lines().map(|l| without_comment(l).trim().trim_end_matches(';').trim());
        (lines.filter(|l| !l.is_empty()).map(str::to_owned).collect(), Vec::new())
    };
    let mut list: Vec<(String, u16)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in &entries {
        let (host, ports) = host_ports(entry)
            .ok_or_else(|| format!("{}: {entry}", tr("看不懂这一行，格式应为 主机:端口", "Expected host:port, got")))?;
        for port in ports {
            if seen.insert((host.clone(), port)) {
                list.push((host.clone(), port));
            }
            if list.len() > MAX_TARGETS {
                return Err(too_many());
            }
        }
    }
    if !list.is_empty() {
        return Ok(Endpoints { list, skipped });
    }
    Err(if !skipped.is_empty() {
        skipped_text(&skipped)
    } else if nginx {
        tr("这段 nginx 配置里没有找到后端地址", "No backend addresses in this nginx config").into()
    } else {
        tr("请至少填写一个 主机:端口", "Enter at least one host:port").into()
    })
}

/// Tells the user which backends are missing from the results.
pub fn skipped_text(skipped: &[String]) -> String {
    let why = tr(
        "以下地址由变量决定或是 unix 套接字，无法检测",
        "Not checked, because a variable or a unix socket decides the address",
    );
    format!("{why}: {}", skipped.join("  "))
}

/// Reads the single-target boxes. A pasted "host:port" or URL brings its own port.
pub fn single(host: &str, port: u16) -> Result<(String, u16), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err(tr("请填写主机", "Enter a host").into());
    }
    match host_ports(host) {
        Some((host, ports)) if ports.len() == 1 => Ok((host, ports[0])),
        Some(_) => Err(tr(
            "这里只能填一个端口，多个端口请用批量检测",
            "Only one port fits here; use the batch check for several",
        )
        .into()),
        None => Ok((host.to_owned(), port)),
    }
}

/// Reads the fping box: hosts, CIDR blocks and IPv4 ranges, split by spaces, commas or lines.
pub fn hosts(text: &str) -> Result<Vec<String>, String> {
    let bad = |item: &str| format!("{}: {item}", tr("无法识别的网段", "Not a valid network"));
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let words = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .flat_map(|l| l.split(|c: char| c.is_whitespace() || c == ',' || c == ';'))
        .filter(|w| !w.is_empty());
    for word in words {
        let range: Option<(u32, u32)> = if let Some((ip, bits)) = word.split_once('/') {
            let ip: Ipv4Addr = ip.parse().map_err(|_| bad(word))?;
            let bits: u32 = bits.parse().ok().filter(|b| *b <= 32).ok_or_else(|| bad(word))?;
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            let (first, last) = (u32::from(ip) & mask, u32::from(ip) | !mask);
            // Skip the network and broadcast addresses, like `fping -g`.
            Some(if bits < 31 { (first + 1, last - 1) } else { (first, last) })
        } else if let Some((Ok(first), end)) = word.split_once('-').map(|(a, b)| (a.parse::<Ipv4Addr>(), b)) {
            let last = match end.parse::<u8>() {
                Ok(n) => (u32::from(first) & !0xff) | n as u32,
                Err(_) => end.parse::<Ipv4Addr>().map_err(|_| bad(word))?.into(),
            };
            if last < u32::from(first) {
                return Err(bad(word));
            }
            Some((first.into(), last))
        } else {
            None
        };
        match range {
            Some((first, last)) => {
                if (last - first) as usize >= MAX_TARGETS {
                    return Err(too_many());
                }
                for ip in first..=last {
                    let ip = Ipv4Addr::from(ip).to_string();
                    if seen.insert(ip.clone()) {
                        out.push(ip);
                    }
                }
            }
            None => {
                if seen.insert(word.to_owned()) {
                    out.push(word.to_owned());
                }
            }
        }
        if out.len() > MAX_TARGETS {
            return Err(too_many());
        }
    }
    if out.is_empty() {
        return Err(tr("请至少填写一个主机", "Enter at least one host").into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(text: &str) -> Vec<String> {
        endpoints(text).unwrap().list.into_iter().map(|(h, p)| format!("{h}|{p}")).collect()
    }

    #[test]
    fn plain_lines() {
        assert_eq!(
            ep("# api\nexample.com:80,443,8000-8002\n[::1]:22\n10.0.0.1 3306\n::1 53\nexample.com:80"),
            [
                "example.com|80",
                "example.com|443",
                "example.com|8000",
                "example.com|8001",
                "example.com|8002",
                "::1|22",
                "10.0.0.1|3306",
                "::1|53"
            ]
        );
    }

    #[test]
    fn urls() {
        assert_eq!(
            ep("https://api.example.com/v1/x?y=1\nhttp://u:p@h.example:8080/\nhttps://[2001:db8::1]:8443/a"),
            ["api.example.com|443", "h.example|8080", "2001:db8::1|8443"]
        );
    }

    #[test]
    fn nginx_config() {
        let conf = "
            upstream api_pool { server 10.0.0.1:3000 weight=5; server 10.0.0.2; server unix:/tmp/a.sock; }
            server {
                listen 443 ssl; server_name a.example.com;
                location /v1/ { proxy_pass http://127.0.0.1:8317/; } # proxy_pass http://9.9.9.9:1;
                location /v2/ { proxy_pass http://api_pool; }
                location /v3/ { proxy_pass https://api.example.com; }
                location /v4/ { proxy_pass http://$backend; }
            }";
        assert_eq!(ep(conf), ["10.0.0.1|3000", "10.0.0.2|80", "127.0.0.1|8317", "api.example.com|443"]);
    }

    #[test]
    fn nginx_variables() {
        // The address is fixed; only the path varies.
        for value in [
            "http://127.0.0.1:3000$request_uri",
            "http://127.0.0.1:3000${request_uri}",
            "http://127.0.0.1:3000$1",
            "http://127.0.0.1:3000/$1",
            "http://127.0.0.1:3000/a?b=$arg_b",
            "$scheme://127.0.0.1:3000",
            "'http://127.0.0.1:3000$uri$is_args$args'",
        ] {
            assert_eq!(ep(&format!("location / {{ proxy_pass {value}; }}")), ["127.0.0.1|3000"], "{value}");
        }
        assert_eq!(ep("proxy_pass http://10.0.0.1$request_uri;"), ["10.0.0.1|80"]);
        assert_eq!(ep("proxy_pass https://[::1]${uri};"), ["::1|443"]);
        assert_eq!(ep("upstream api { server 10.0.0.1:1; } proxy_pass http://api$request_uri;"), ["10.0.0.1|1"]);
    }

    #[test]
    fn nginx_names_what_it_skips() {
        let unknown = ["http://$backend", "http://${a}:80", "http://10.0.0.1:$port", "http://api$n", "$scheme://a.com"];
        for value in unknown {
            let found = endpoints(&format!("proxy_pass http://10.0.0.9:9; proxy_pass {value};")).unwrap();
            assert_eq!(found.list, [("10.0.0.9".to_owned(), 9)], "{value}");
            assert_eq!(found.skipped, [value]);
            assert!(endpoints(&format!("proxy_pass {value};")).unwrap_err().contains(value));
        }
        let found = endpoints("upstream a { server unix:/tmp/a.sock; server 10.0.0.1; }").unwrap();
        assert_eq!((found.list.len(), found.skipped), (1, vec!["unix:/tmp/a.sock".to_owned()]));
    }

    #[test]
    fn schemes_and_comments() {
        assert_eq!(ep("HTTPS://a.com\nredis://10.0.0.1:6379"), ["a.com|443", "10.0.0.1|6379"]);
        assert_eq!(ep("10.0.0.1:80 # db\nhttps://a.com/#/login\n  # note"), ["10.0.0.1|80", "a.com|443"]);
    }

    #[test]
    fn single_target() {
        let ok = |host, port| single(host, port).unwrap();
        assert_eq!(ok(" example.com ", 443), ("example.com".into(), 443));
        assert_eq!(ok("10.0.0.1:8080", 443), ("10.0.0.1".into(), 8080));
        assert_eq!(ok("https://a.com/x", 80), ("a.com".into(), 443));
        assert_eq!(ok("::1", 22), ("::1".into(), 22));
        assert_eq!(ok("[::1]:23", 22), ("::1".into(), 23));
        assert!(single(" ", 80).is_err() && single("a.com:80,81", 80).is_err());
    }

    #[test]
    fn single_proxy_pass_line() {
        assert_eq!(ep("proxy_pass http://10.1.1.1:9000;"), ["10.1.1.1|9000"]);
    }

    #[test]
    fn rejects_nonsense() {
        for text in
            ["", "example.com", "example.com:0", "example.com:99999", "a:9-3", "h:1-65535", "redis://a", "a.com:80 443"]
        {
            assert!(endpoints(text).is_err(), "{text}");
        }
    }

    #[test]
    fn host_lists() {
        assert_eq!(hosts("a.com, b.com\n1.1.1.1 a.com").unwrap(), ["a.com", "b.com", "1.1.1.1"]);
        assert_eq!(hosts("192.168.1.9/30").unwrap(), ["192.168.1.9", "192.168.1.10"]);
        assert_eq!(hosts("10.0.0.5/32").unwrap(), ["10.0.0.5"]);
        assert_eq!(hosts("10.0.0.254-10.0.1.1").unwrap().len(), 4);
        assert_eq!(hosts("10.0.0.1-3").unwrap().len(), 3);
        assert_eq!(hosts("my-host.example").unwrap(), ["my-host.example"]);
        assert_eq!(hosts("10.0.0.0/24").unwrap().len(), 254);
        for text in ["", "10.0.0.0/8", "0.0.0.0/0", "10.0.0.0/33", "x/24", "10.0.0.9-3"] {
            assert!(hosts(text).is_err(), "{text}");
        }
    }
}
