//! ICMP echo to many hosts at once.

use super::{Fail, Family, Tx, icmp::Pinger, parallel, resolve_all};
use std::net::IpAddr;
use std::time::{Duration, Instant};

const WORKERS: usize = 128;

#[derive(Clone)]
pub struct Config {
    pub hosts: Vec<String>,
    pub family: Family,
    /// 0 = until stopped
    pub rounds: u32,
    pub interval: Duration,
    pub timeout: Duration,
    pub size: usize,
}

pub enum Event {
    Resolved { index: usize, result: Result<IpAddr, String> },
    Reply { index: usize, result: Result<f64, Fail> },
}

pub fn run(cfg: &Config, tx: &Tx<Event>) {
    let resolved = resolve_all(&cfg.hosts, cfg.family);
    let mut alive = Vec::new();
    for (index, result) in resolved.into_iter().enumerate() {
        if let Ok(ip) = result {
            alive.push((index, ip));
        }
        tx.send(Event::Resolved { index, result });
    }
    let mut round = 0;
    while !alive.is_empty() && !tx.stopped() && (cfg.rounds == 0 || round < cfg.rounds) {
        let next = Instant::now() + cfg.interval;
        round += 1;
        parallel(alive.len(), WORKERS, |i| {
            if tx.stopped() {
                return;
            }
            let (index, ip) = alive[i];
            let result =
                Pinger::new(ip, cfg.size).map_err(Fail::Other).and_then(|mut p| p.ping(cfg.timeout)).map(|r| r.ms);
            tx.send(Event::Reply { index, result });
        });
        if cfg.rounds != 0 && round == cfg.rounds || !tx.sleep_until(next) {
            break;
        }
    }
}
