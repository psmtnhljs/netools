//! TCP connect probes to many host:port pairs at once.

use super::{Fail, Family, Tx, parallel, resolve_all};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const WORKERS: usize = 128;

#[derive(Clone)]
pub struct Config {
    pub endpoints: Vec<(String, u16)>,
    pub family: Family,
    /// 0 = until stopped
    pub rounds: u32,
    pub interval: Duration,
    pub timeout: Duration,
}

pub enum Event {
    Resolved { index: usize, result: Result<IpAddr, String> },
    Reply { index: usize, result: Result<f64, Fail> },
}

/// Opens and closes one connection; returns the handshake time in milliseconds.
pub fn probe(addr: SocketAddr, timeout: Duration) -> Result<f64, Fail> {
    let start = Instant::now();
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(_) => Ok(start.elapsed().as_secs_f64() * 1000.0),
        Err(e) => Err(Fail::from_io(&e)),
    }
}

pub fn run(cfg: &Config, tx: &Tx<Event>) {
    let hosts: Vec<String> = cfg.endpoints.iter().map(|(h, _)| h.clone()).collect();
    let mut live = Vec::new();
    for (index, result) in resolve_all(&hosts, cfg.family).into_iter().enumerate() {
        if let Ok(ip) = result {
            live.push((index, SocketAddr::new(ip, cfg.endpoints[index].1)));
        }
        tx.send(Event::Resolved { index, result });
    }
    let mut round = 0;
    while !live.is_empty() && !tx.stopped() && (cfg.rounds == 0 || round < cfg.rounds) {
        let next = Instant::now() + cfg.interval;
        round += 1;
        parallel(live.len(), WORKERS, |i| {
            if !tx.stopped() {
                let (index, addr) = live[i];
                tx.send(Event::Reply { index, result: probe(addr, cfg.timeout) });
            }
        });
        if cfg.rounds != 0 && round == cfg.rounds || !tx.sleep_until(next) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn tells_open_from_closed() {
        let open = TcpListener::bind("127.0.0.1:0").unwrap();
        let open_port = open.local_addr().unwrap().port();
        let closed_port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = Config {
            endpoints: vec![("127.0.0.1".into(), open_port), ("127.0.0.1".into(), closed_port)],
            family: Family::Auto,
            rounds: 2,
            interval: Duration::from_millis(10),
            timeout: Duration::from_secs(5),
        };
        let events = crate::net::test_run(move |tx| run(&cfg, tx));
        let replies: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Reply { index, result } => Some((*index, result.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(replies.len(), 4);
        for (index, result) in replies {
            match index {
                0 => assert!(result.is_ok(), "{result:?}"),
                _ => assert_eq!(result, Err(Fail::Refused)),
            }
        }
    }
}
