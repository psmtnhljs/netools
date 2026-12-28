//! An iperf3 client: speaks the iperf3 control protocol, so it works against
//! any stock `iperf3 -s`.

use super::{Fail, Family, Tx, resolve};
use crate::i18n::tr;
use serde_json::{Value, json};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TEST_START: i8 = 1;
const TEST_RUNNING: i8 = 2;
const TEST_END: i8 = 4;
const PARAM_EXCHANGE: i8 = 9;
const CREATE_STREAMS: i8 = 10;
const SERVER_TERMINATE: i8 = 11;
const CLIENT_TERMINATE: i8 = 12;
const EXCHANGE_RESULTS: i8 = 13;
const DISPLAY_RESULTS: i8 = 14;
const IPERF_DONE: i8 = 16;
const ACCESS_DENIED: i8 = -1;
const SERVER_ERROR: i8 = -2;

const TCP_BLOCK: usize = 128 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub family: Family,
    pub udp: bool,
    /// Server sends, we receive (`-R`).
    pub reverse: bool,
    pub seconds: u32,
    pub parallel: u32,
    /// Total UDP rate per stream in Mbit/s (`-b`).
    pub udp_mbps: f64,
}

pub enum Event {
    Connected(SocketAddr),
    /// Megabits per second over one interval (about a second).
    Interval {
        end: f64,
        mbps: f64,
        bytes: u64,
    },
    Done(Summary),
    Error(String),
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub seconds: f64,
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub retransmits: Option<i64>,
    pub udp: Option<UdpSummary>,
}

#[derive(Clone, Debug, Default)]
pub struct UdpSummary {
    pub jitter_ms: f64,
    pub lost: u64,
    pub packets: u64,
}

#[derive(Default)]
struct Counters {
    bytes: AtomicU64,
    packets: AtomicU64,
    udp: Mutex<UdpReceive>,
}

#[derive(Default, Clone)]
struct UdpReceive {
    highest: u64,
    lost: i64,
    jitter: f64,
    last_transit: Option<f64>,
}

enum Stream {
    Tcp(TcpStream),
    Udp(UdpSocket),
}

pub fn run(cfg: &Config, tx: &Tx<Event>) {
    match test(cfg, tx) {
        Ok(Some(summary)) => tx.send(Event::Done(summary)),
        Ok(None) => {}
        Err(e) => tx.send(Event::Error(e)),
    }
}

fn io_text(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe => tr(
            "服务器断开了连接，请确认对端运行的是 iperf3 -s",
            "The server closed the connection. Is it running iperf3 -s?",
        )
        .into(),
        _ => Fail::from_io(&e).text(),
    }
}

/// iperf3 identifies a test by 36 characters plus a NUL.
fn cookie() -> [u8; 37] {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = [0u8; 37];
    for chunk in out[..36].chunks_mut(12) {
        let mut random = RandomState::new().build_hasher().finish();
        for b in chunk {
            *b = ALPHABET[(random & 31) as usize];
            random >>= 5;
        }
    }
    out
}

fn send_state(control: &mut TcpStream, state: i8) -> io::Result<()> {
    control.write_all(&[state as u8])
}

fn read_i32(control: &mut TcpStream) -> io::Result<i32> {
    let mut b = [0u8; 4];
    control.read_exact(&mut b)?;
    Ok(i32::from_be_bytes(b))
}

fn send_json(control: &mut TcpStream, value: &Value) -> io::Result<()> {
    let text = value.to_string();
    control.write_all(&(text.len() as u32).to_be_bytes())?;
    control.write_all(text.as_bytes())
}

fn read_json(control: &mut TcpStream) -> Result<Value, String> {
    let len = read_i32(control).map_err(io_text)?;
    if !(0..16 << 20).contains(&len) {
        return Err(tr("服务器返回了无效的数据", "The server sent invalid data").into());
    }
    let mut buf = vec![0u8; len as usize];
    control.read_exact(&mut buf).map_err(io_text)?;
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}

fn check_state(control: &mut TcpStream, state: i8) -> Result<i8, String> {
    match state {
        ACCESS_DENIED => Err(tr("服务器正忙，另一个测试正在进行", "The server is busy with another test").into()),
        SERVER_TERMINATE => Err(tr("服务器中止了测试", "The server ended the test").into()),
        SERVER_ERROR => {
            let code = read_i32(control).unwrap_or(0);
            let _errno = read_i32(control);
            Err(format!("{} (iperf3 error {code})", tr("服务器报告错误", "The server reported an error")))
        }
        s => Ok(s),
    }
}

fn read_state(control: &mut TcpStream) -> Result<i8, String> {
    let mut b = [0u8];
    control.read_exact(&mut b).map_err(io_text)?;
    check_state(control, b[0] as i8)
}

fn open_stream(addr: SocketAddr, udp: bool, cookie: &[u8]) -> Result<Stream, String> {
    if !udp {
        let mut s = TcpStream::connect_timeout(&addr, CONTROL_TIMEOUT).map_err(io_text)?;
        s.write_all(cookie).map_err(io_text)?;
        return Ok(Stream::Tcp(s));
    }
    let any: IpAddr = if addr.is_ipv4() { [0, 0, 0, 0].into() } else { [0u16; 8].into() };
    let s = UdpSocket::bind((any, 0)).map_err(io_text)?;
    s.connect(addr).map_err(io_text)?;
    // Say hello so the server learns our port, then wait for its answer.
    s.set_read_timeout(Some(Duration::from_secs(5))).map_err(io_text)?;
    s.send(b"6789").map_err(io_text)?;
    s.recv(&mut [0u8; 64]).map_err(|_| {
        tr(
            "UDP 数据包没有得到回应，请检查服务器防火墙是否放行该 UDP 端口",
            "No answer over UDP. Check that the server's firewall allows this UDP port",
        )
        .to_owned()
    })?;
    // Short timeouts let the worker threads notice the end of the test.
    s.set_read_timeout(Some(Duration::from_millis(100))).map_err(io_text)?;
    Ok(Stream::Udp(s))
}

fn tcp_send(mut s: TcpStream, c: &Counters, stop: &AtomicBool) {
    let block = vec![0x5au8; TCP_BLOCK];
    while !stop.load(Relaxed) {
        match s.write(&block) {
            Ok(n) if n > 0 => c.bytes.fetch_add(n as u64, Relaxed),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            _ => break,
        };
    }
}

fn tcp_receive(mut s: TcpStream, c: &Counters, stop: &AtomicBool) {
    let mut block = vec![0u8; TCP_BLOCK];
    // Keeps draining after `stop` so the server is never stuck in a write;
    // ends when the main thread shuts the socket down.
    loop {
        match s.read(&mut block) {
            Ok(n) if n > 0 => {
                if !stop.load(Relaxed) {
                    c.bytes.fetch_add(n as u64, Relaxed);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => break,
        }
    }
}

fn udp_send(s: &UdpSocket, c: &Counters, stop: &AtomicBool, len: usize, mbps: f64) {
    let mut packet = vec![0u8; len];
    let rate = mbps * 1e6 / 8.0;
    let start = Instant::now();
    let (mut sent, mut count) = (0u64, 0u32);
    while !stop.load(Relaxed) {
        let ahead = sent as f64 / rate - start.elapsed().as_secs_f64();
        if ahead > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(ahead.min(0.05)));
            continue;
        }
        count = count.wrapping_add(1);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        packet[0..4].copy_from_slice(&(now.as_secs() as u32).to_be_bytes());
        packet[4..8].copy_from_slice(&now.subsec_micros().to_be_bytes());
        packet[8..12].copy_from_slice(&count.to_be_bytes());
        // A full send buffer drops the packet; the receiver counts it as lost.
        let _ = s.send(&packet);
        sent += len as u64;
        c.bytes.fetch_add(len as u64, Relaxed);
        c.packets.fetch_add(1, Relaxed);
    }
}

fn udp_receive(s: &UdpSocket, c: &Counters, stop: &AtomicBool) {
    let mut buf = vec![0u8; 65536];
    while !stop.load(Relaxed) {
        let Ok(n) = s.recv(&mut buf) else { continue };
        if n < 12 {
            continue;
        }
        c.bytes.fetch_add(n as u64, Relaxed);
        let word = |i: usize| u32::from_be_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        let sent = f64::from(word(0)) + f64::from(word(4)) / 1e6;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        c.udp.lock().unwrap().packet(u64::from(word(8)), now - sent);
    }
}

impl UdpReceive {
    fn packet(&mut self, number: u64, transit: f64) {
        if number > self.highest {
            self.lost += (number - self.highest - 1) as i64;
            self.highest = number;
        } else {
            self.lost -= 1; // late, not lost
        }
        // RFC 1889 jitter, as iperf3 computes it.
        if let Some(last) = self.last_transit.replace(transit) {
            self.jitter += ((transit - last).abs() - self.jitter) / 16.0;
        }
    }
}

#[cfg(target_os = "linux")]
fn retransmits(s: &TcpStream) -> Option<i64> {
    use std::os::fd::AsRawFd;
    // SAFETY: tcp_info is plain data and the kernel writes at most `len` bytes.
    unsafe {
        let mut info: libc::tcp_info = std::mem::zeroed();
        let mut len = size_of::<libc::tcp_info>() as libc::socklen_t;
        let r =
            libc::getsockopt(s.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_INFO, (&raw mut info).cast(), &raw mut len);
        (r == 0).then(|| i64::from(info.tcpi_total_retrans))
    }
}

#[cfg(not(target_os = "linux"))]
fn retransmits(_: &TcpStream) -> Option<i64> {
    None
}

/// Returns `None` when the user stopped the test.
fn test(cfg: &Config, tx: &Tx<Event>) -> Result<Option<Summary>, String> {
    let addr = SocketAddr::new(resolve(&cfg.host, cfg.family)?, cfg.port);
    let mut control = TcpStream::connect_timeout(&addr, CONTROL_TIMEOUT)
        .map_err(|e| format!("{addr}: {}", Fail::from_io(&e).text()))?;
    control.set_nodelay(true).ok();
    control.set_read_timeout(Some(CONTROL_TIMEOUT)).ok();
    let cookie = cookie();
    control.write_all(&cookie).map_err(io_text)?;

    let block = match (cfg.udp, addr.is_ipv4()) {
        (false, _) => TCP_BLOCK,
        (true, true) => 1448,
        (true, false) => 1428,
    };
    let mut streams: Vec<Stream> = Vec::new();
    loop {
        match read_state(&mut control)? {
            PARAM_EXCHANGE => {
                let mut params = json!({
                    "omit": 0, "time": cfg.seconds, "num": 0, "blockcount": 0,
                    "parallel": cfg.parallel, "len": block, "pacing_timer": 1000,
                    "client_version": "3.17",
                });
                params[if cfg.udp { "udp" } else { "tcp" }] = true.into();
                if cfg.reverse {
                    params["reverse"] = true.into();
                }
                if cfg.udp {
                    params["bandwidth"] = ((cfg.udp_mbps * 1e6) as u64).into();
                }
                send_json(&mut control, &params).map_err(io_text)?;
            }
            CREATE_STREAMS => {
                for i in 0..cfg.parallel {
                    let stream = open_stream(addr, cfg.udp, &cookie).map_err(|e| {
                        if cfg.udp && i > 0 {
                            // The first stream got through, so it is not the firewall.
                            tr(
                                "服务器没有接受第二个 UDP 连接。Windows 版 iperf3 服务端有这个限制，请把并发连接改为 1",
                                "The server did not accept a second UDP stream. iperf3 servers on Windows have this limit; set Streams to 1",
                            )
                            .into()
                        } else {
                            e
                        }
                    })?;
                    streams.push(stream);
                }
            }
            TEST_START => {}
            TEST_RUNNING => break,
            _ => {}
        }
    }
    tx.send(Event::Connected(addr));

    let counters: Vec<Counters> = streams.iter().map(|_| Counters::default()).collect();
    let stop = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        for (stream, c) in streams.iter().zip(&counters) {
            let stop = &*stop;
            match stream {
                Stream::Tcp(s) => {
                    let s = s.try_clone().map_err(io_text)?;
                    if cfg.reverse {
                        scope.spawn(move || tcp_receive(s, c, stop));
                    } else {
                        scope.spawn(move || tcp_send(s, c, stop));
                    }
                }
                Stream::Udp(s) if cfg.reverse => {
                    scope.spawn(move || udp_receive(s, c, stop));
                }
                Stream::Udp(s) => {
                    scope.spawn(move || udp_send(s, c, stop, block, cfg.udp_mbps));
                }
            }
        }
        let result = measure(cfg, tx, &mut control, &streams, &counters, &stop);
        // Whatever happened, release the workers so the scope can end.
        stop.store(true, Relaxed);
        for s in &streams {
            if let Stream::Tcp(s) = s {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        result
    })
}

fn measure(
    cfg: &Config,
    tx: &Tx<Event>,
    control: &mut TcpStream,
    streams: &[Stream],
    counters: &[Counters],
    stop: &AtomicBool,
) -> Result<Option<Summary>, String> {
    let total = || counters.iter().map(|c| c.bytes.load(Relaxed)).sum::<u64>();
    let start = Instant::now();
    let length = Duration::from_secs(cfg.seconds.into());
    let (mut last_time, mut last_bytes, mut tick) = (0.0, 0u64, 1u32);

    control.set_nonblocking(true).map_err(io_text)?;
    loop {
        let finished = start.elapsed() >= length;
        let now = start.elapsed().as_secs_f64();
        // Leave out a sliver of an interval at the very end.
        if start.elapsed() >= Duration::from_secs(tick.into()) || (finished && now - last_time > 0.2) {
            let bytes = total();
            let delta = bytes - last_bytes;
            tx.send(Event::Interval { end: now, bytes: delta, mbps: delta as f64 * 8e-6 / (now - last_time) });
            (last_time, last_bytes) = (now, bytes);
            tick += 1;
        }
        if finished {
            break;
        }
        if tx.stopped() {
            let _ = send_state(control, CLIENT_TERMINATE);
            return Ok(None);
        }
        let mut b = [0u8];
        match control.read(&mut b) {
            Ok(0) => return Err(io_text(io::ErrorKind::UnexpectedEof.into())),
            Ok(_) => {
                control.set_nonblocking(false).map_err(io_text)?;
                check_state(control, b[0] as i8)?;
                control.set_nonblocking(true).map_err(io_text)?;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(io_text(e)),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Relaxed);
    let seconds = start.elapsed().as_secs_f64();
    control.set_nonblocking(false).map_err(io_text)?;
    let resent: Vec<Option<i64>> = streams
        .iter()
        .map(|s| match s {
            Stream::Tcp(s) if !cfg.reverse => retransmits(s),
            _ => None,
        })
        .collect();
    send_state(control, TEST_END).map_err(io_text)?;

    let mut theirs = Value::Null;
    loop {
        match read_state(control)? {
            EXCHANGE_RESULTS => {
                send_json(control, &our_results(cfg, counters, &resent, seconds)).map_err(io_text)?;
                theirs = read_json(control)?;
            }
            DISPLAY_RESULTS => {
                let _ = send_state(control, IPERF_DONE);
                break;
            }
            _ => {}
        }
    }
    Ok(Some(summarize(cfg, total(), counters, &resent, &theirs, seconds)))
}

fn our_results(cfg: &Config, counters: &[Counters], resent: &[Option<i64>], seconds: f64) -> Value {
    let streams: Vec<Value> = counters
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let udp = c.udp.lock().unwrap().clone();
            let packets = if cfg.reverse { udp.highest } else { c.packets.load(Relaxed) };
            json!({
                // iperf3 numbers its streams 1, 3, 4, 5, ...
                "id": if i == 0 { 1 } else { i + 2 },
                "bytes": c.bytes.load(Relaxed),
                "retransmits": resent[i].unwrap_or(-1),
                "jitter": udp.jitter, "errors": udp.lost.max(0), "omitted_errors": 0,
                "packets": packets, "omitted_packets": 0,
                "start_time": 0, "end_time": seconds,
            })
        })
        .collect();
    json!({
        "cpu_util_total": 0.0, "cpu_util_user": 0.0, "cpu_util_system": 0.0,
        "sender_has_retransmits": if cfg.reverse { -1 } else { i32::from(resent.iter().all(Option::is_some)) },
        "streams": streams,
    })
}

fn summarize(
    cfg: &Config,
    ours: u64,
    counters: &[Counters],
    resent: &[Option<i64>],
    theirs: &Value,
    seconds: f64,
) -> Summary {
    let remote = theirs["streams"].as_array().cloned().unwrap_or_default();
    let sum = |key: &str| remote.iter().filter_map(|s| s[key].as_f64()).sum::<f64>();
    let their_bytes = sum("bytes") as u64;
    let udp = cfg.udp.then(|| {
        if cfg.reverse {
            let all: Vec<UdpReceive> = counters.iter().map(|c| c.udp.lock().unwrap().clone()).collect();
            UdpSummary {
                jitter_ms: all.iter().map(|u| u.jitter).sum::<f64>() * 1000.0 / all.len() as f64,
                lost: all.iter().map(|u| u.lost.max(0) as u64).sum(),
                packets: all.iter().map(|u| u.highest).sum(),
            }
        } else {
            UdpSummary {
                jitter_ms: sum("jitter") * 1000.0 / remote.len().max(1) as f64,
                lost: sum("errors") as u64,
                packets: counters.iter().map(|c| c.packets.load(Relaxed)).sum(),
            }
        }
    });
    let retransmits = if cfg.udp {
        None
    } else if cfg.reverse {
        (theirs["sender_has_retransmits"].as_i64() == Some(1)).then(|| sum("retransmits") as i64)
    } else {
        resent.iter().copied().sum()
    };
    let (sent_bytes, received_bytes) = if cfg.reverse { (their_bytes, ours) } else { (ours, their_bytes) };
    Summary { seconds, sent_bytes, received_bytes, retransmits, udp }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_shape() {
        let c = cookie();
        assert_eq!(c[36], 0);
        assert!(c[..36].iter().all(u8::is_ascii_alphanumeric));
        assert_ne!(c, cookie());
    }

    #[test]
    fn udp_loss_and_reordering() {
        let mut u = UdpReceive::default();
        for n in [1, 2, 5, 4, 6] {
            u.packet(n, 0.0);
        }
        assert_eq!((u.highest, u.lost), (6, 1)); // only 3 is missing
    }

    /// Runs against a real server when NETOOLS_IPERF3=host:port is set (CI does this).
    #[test]
    fn against_real_server() {
        let Ok(server) = std::env::var("NETOOLS_IPERF3") else { return };
        let (host, port) = server.rsplit_once(':').unwrap();
        for (udp, reverse, parallel) in
            [(false, false, 1), (false, true, 1), (false, false, 3), (true, false, 1), (true, true, 1), (true, true, 2)]
        {
            let what = format!("udp={udp} reverse={reverse} parallel={parallel}");
            let cfg = Config {
                host: host.into(),
                port: port.parse().unwrap(),
                family: Family::Auto,
                udp,
                reverse,
                seconds: 2,
                parallel,
                udp_mbps: 20.0,
            };
            let events = crate::net::test_run(move |tx| run(&cfg, tx));
            let summary = events.iter().find_map(|e| match e {
                Event::Done(s) => Some(s.clone()),
                Event::Error(e) => panic!("{what}: {e}"),
                _ => None,
            });
            let s = summary.unwrap_or_else(|| panic!("{what}: no summary"));
            eprintln!("{what}: {s:?}");
            assert!(s.received_bytes > 0 && s.sent_bytes > 0, "{what}: {s:?}");
            assert_eq!(events.iter().filter(|e| matches!(e, Event::Interval { .. })).count(), 2, "{what}");
            if udp {
                let mbps = s.received_bytes as f64 * 8e-6 / s.seconds / f64::from(parallel);
                assert!((15.0..25.0).contains(&mbps), "{what}: {mbps} Mbit/s");
            }
            // The server needs a moment before it takes the next test.
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}
