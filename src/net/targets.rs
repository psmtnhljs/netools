//! Turns what people paste into the target boxes into hosts and ports.

use crate::i18n::tr;
use std::net::Ipv4Addr;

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
            let port = match scheme {
                "https" | "wss" | "grpcs" => 443,
                _ => 80,
            };
            (rest, Some(vec![port]))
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
    let ports = if spec.is_empty() { default? } else { ports(spec)? };
    Some((host.to_owned(), ports))
}

/// Pulls backend addresses out of an nginx configuration.
fn nginx_backends(text: &str) -> Vec<String> {
    let mut upstreams = Vec::new();
    let mut found = Vec::new();
    // Comments out, then one directive per item.
    let clean: Vec<&str> = text.lines().map(|l| l.split('#').next().unwrap_or("")).collect();
    let clean = clean.join("\n").replace('{', "{;").replace('}', ";");
    for directive in clean.split(';') {
        let mut words = directive.split_whitespace();
        let name = words.next().unwrap_or("");
        let Some(value) = words.next() else { continue };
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
    found.retain(|v| {
        let host = v.split_once("://").map_or(v.as_str(), |(_, r)| r);
        let host = host.split('/').next().unwrap_or("");
        !v.contains('$') && !v.contains("unix:") && !upstreams.iter().any(|u| u == host)
    });
    found
}

/// Reads the tcping box: one target per line, or a pasted nginx config.
pub fn endpoints(text: &str) -> Result<Vec<(String, u16)>, String> {
    let nginx = ["proxy_pass", "grpc_pass", "upstream"]
        .iter()
        .any(|k| text.split(|c: char| c.is_whitespace() || c == ';' || c == '{').any(|w| w == *k));
    let entries: Vec<String> = if nginx {
        nginx_backends(text)
    } else {
        text.lines()
            .map(|l| l.trim().trim_end_matches(';').trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect()
    };
    let mut out: Vec<(String, u16)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in &entries {
        let (host, ports) = host_ports(entry)
            .ok_or_else(|| format!("{}: {entry}", tr("看不懂这一行，格式应为 主机:端口", "Expected host:port, got")))?;
        for port in ports {
            if seen.insert((host.clone(), port)) {
                out.push((host.clone(), port));
            }
            if out.len() > MAX_TARGETS {
                return Err(too_many());
            }
        }
    }
    if out.is_empty() {
        return Err(if nginx {
            tr("这段 nginx 配置里没有找到后端地址", "No backend addresses in this nginx config")
        } else {
            tr("请至少填写一个 主机:端口", "Enter at least one host:port")
        }
        .into());
    }
    Ok(out)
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
        endpoints(text).unwrap().into_iter().map(|(h, p)| format!("{h}|{p}")).collect()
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
    fn single_proxy_pass_line() {
        assert_eq!(ep("proxy_pass http://10.1.1.1:9000;"), ["10.1.1.1|9000"]);
    }

    #[test]
    fn rejects_nonsense() {
        for text in ["", "example.com", "example.com:0", "example.com:99999", "a:9-3", "h:1-65535"] {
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
