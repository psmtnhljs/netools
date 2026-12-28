//! Network engines. Nothing in here knows about the UI: every tool runs on
//! background threads and reports through a [`Tx`].

pub mod fping;
pub mod http;
pub mod icmp;
pub mod iperf;
pub mod ping;
pub mod targets;
pub mod tcping;

use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A running background task. Dropping it stops the task.
pub struct Job<E> {
    pub rx: Receiver<E>,
    cancel: Arc<AtomicBool>,
}

impl<E> Drop for Job<E> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The sending half handed to an engine.
pub struct Tx<E> {
    tx: Sender<E>,
    cancel: Arc<AtomicBool>,
    wake: Wake,
}

impl<E> Clone for Tx<E> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), cancel: self.cancel.clone(), wake: self.wake.clone() }
    }
}

impl<E> Tx<E> {
    pub fn send(&self, event: E) {
        if self.tx.send(event).is_err() {
            self.cancel.store(true, Ordering::Relaxed);
        }
        (self.wake)();
    }

    pub fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Sleeps until `deadline`, returning early (false) when the job is stopped.
    pub fn sleep_until(&self, deadline: Instant) -> bool {
        loop {
            if self.stopped() {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }
}

/// Runs `work` on its own thread. The receiver disconnects when it is done.
pub fn spawn<E: Send + 'static>(wake: Wake, work: impl FnOnce(&Tx<E>) + Send + 'static) -> Job<E> {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let tx = Tx { tx, cancel: cancel.clone(), wake: wake.clone() };
    std::thread::spawn(move || {
        work(&tx);
        drop(tx);
        wake(); // let the UI notice the disconnect
    });
    Job { rx, cancel }
}

/// Calls `f(0..count)` from up to `workers` threads and waits for all of them.
pub fn parallel(count: usize, workers: usize, f: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(count) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    f(i);
                }
            });
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Family {
    #[default]
    Auto,
    V4,
    V6,
}

pub fn resolve(host: &str, family: Family) -> Result<IpAddr, String> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(tr("请填写主机", "Enter a host").into());
    }
    let found =
        (host, 0u16).to_socket_addrs().map_err(|_| format!("{} {host}", tr("无法解析域名", "Cannot resolve")))?;
    let mut any = false;
    for ip in found.map(|a: SocketAddr| a.ip()) {
        any = true;
        match family {
            Family::V4 if !ip.is_ipv4() => {}
            Family::V6 if !ip.is_ipv6() => {}
            _ => return Ok(ip),
        }
    }
    Err(if any {
        format!("{host} {}", tr("没有所选类型的 IP 地址", "has no address of the chosen IP version"))
    } else {
        format!("{} {host}", tr("无法解析域名", "Cannot resolve"))
    })
}

/// Why one probe got no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Timeout,
    Refused,
    Unreachable,
    Other(String),
}

impl Fail {
    pub fn from_io(e: &io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            TimedOut | WouldBlock => Self::Timeout,
            ConnectionRefused => Self::Refused,
            HostUnreachable | NetworkUnreachable | NetworkDown => Self::Unreachable,
            _ => Self::Other(e.to_string()),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Timeout => tr("超时", "timed out").into(),
            Self::Refused => tr("拒绝连接", "refused").into(),
            Self::Unreachable => tr("不可达", "unreachable").into(),
            Self::Other(s) => s.clone(),
        }
    }
}

/// Running statistics for a series of probes. All times are milliseconds.
#[derive(Clone, Default, Debug)]
pub struct Stats {
    pub sent: u64,
    pub received: u64,
    pub min: f64,
    pub max: f64,
    sum: f64,
    jitter_sum: f64,
    last_ok: Option<f64>,
    /// The latest probes, oldest first; `None` is a lost one.
    pub history: std::collections::VecDeque<Option<f32>>,
}

const HISTORY: usize = 400;

impl Stats {
    pub fn add(&mut self, rtt: Option<f64>) {
        self.sent += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(rtt.map(|v| v as f32));
        let Some(ms) = rtt else { return };
        self.min = if self.received == 0 { ms } else { self.min.min(ms) };
        self.max = self.max.max(ms);
        self.sum += ms;
        self.received += 1;
        if let Some(prev) = self.last_ok.replace(ms) {
            self.jitter_sum += (ms - prev).abs();
        }
    }

    pub fn avg(&self) -> Option<f64> {
        (self.received > 0).then(|| self.sum / self.received as f64)
    }

    /// Mean difference between consecutive replies.
    pub fn jitter(&self) -> Option<f64> {
        (self.received > 1).then(|| self.jitter_sum / (self.received - 1) as f64)
    }

    pub fn loss_percent(&self) -> f64 {
        if self.sent == 0 { 0.0 } else { (self.sent - self.received) as f64 * 100.0 / self.sent as f64 }
    }
}

/// Resolves many hosts at once; duplicates are looked up only once each.
pub fn resolve_all(hosts: &[String], family: Family) -> Vec<Result<IpAddr, String>> {
    let mut unique: Vec<&String> = hosts.iter().collect();
    unique.sort();
    unique.dedup();
    let found = Mutex::new(std::collections::HashMap::new());
    parallel(unique.len(), 32, |i| {
        let result = resolve(unique[i], family);
        found.lock().unwrap().insert(unique[i].clone(), result);
    });
    let found = found.into_inner().unwrap();
    hosts.iter().map(|h| found[h].clone()).collect()
}

#[cfg(test)]
pub fn test_run<E: Send + 'static>(work: impl FnOnce(&Tx<E>) + Send + 'static) -> Vec<E> {
    let job = spawn(Arc::new(|| {}), work);
    let mut out = Vec::new();
    while let Ok(e) = job.rx.recv() {
        out.push(e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_count_loss_and_jitter() {
        let mut s = Stats::default();
        for v in [Some(10.0), None, Some(14.0), Some(12.0)] {
            s.add(v);
        }
        assert_eq!((s.sent, s.received), (4, 3));
        assert_eq!((s.min, s.max, s.avg()), (10.0, 14.0, Some(12.0)));
        assert_eq!(s.jitter(), Some(3.0));
        assert_eq!(s.loss_percent(), 25.0);
    }

    #[test]
    fn resolves_literals() {
        assert_eq!(resolve("127.0.0.1", Family::Auto), Ok("127.0.0.1".parse().unwrap()));
        assert_eq!(resolve("[::1]", Family::V6), Ok("::1".parse().unwrap()));
        assert!(resolve("127.0.0.1", Family::V6).is_err());
        assert!(resolve(" ", Family::Auto).is_err());
    }
}
