//! Repeated ICMP echo to one host.

use super::{Fail, Family, Tx, icmp::Pinger, resolve};
use std::net::IpAddr;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub family: Family,
    /// 0 = until stopped
    pub count: u32,
    pub interval: Duration,
    pub timeout: Duration,
    pub size: usize,
}

pub enum Event {
    Resolved(IpAddr),
    Reply { seq: u32, result: Result<super::icmp::Reply, Fail> },
    Error(String),
}

pub fn run(cfg: &Config, tx: &Tx<Event>) {
    let ip = match resolve(&cfg.host, cfg.family) {
        Ok(ip) => ip,
        Err(e) => return tx.send(Event::Error(e)),
    };
    tx.send(Event::Resolved(ip));
    let mut pinger = match Pinger::new(ip, cfg.size) {
        Ok(p) => p,
        Err(e) => return tx.send(Event::Error(e)),
    };
    let mut next = Instant::now();
    let mut seq = 0u32;
    while !tx.stopped() && (cfg.count == 0 || seq < cfg.count) {
        if !tx.sleep_until(next) {
            break;
        }
        next = Instant::now() + cfg.interval;
        seq += 1;
        let result = pinger.ping(cfg.timeout);
        tx.send(Event::Reply { seq, result });
    }
}
