//! One ICMP echo at a time, without needing administrator rights where the
//! system allows it.
//!
//! * Windows: the `IcmpSendEcho2` API, which any user may call.
//! * Linux / macOS: an unprivileged ICMP datagram socket, then a raw socket,
//!   then the system's own `ping` program.

use super::Fail;
use std::net::IpAddr;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct Reply {
    pub ms: f64,
    pub ttl: Option<u8>,
}

pub struct Pinger(imp::Pinger);

impl Pinger {
    pub fn new(ip: IpAddr, size: usize) -> Result<Self, String> {
        imp::Pinger::new(ip, size).map(Self)
    }

    pub fn ping(&mut self, timeout: Duration) -> Result<Reply, Fail> {
        self.0.ping(timeout)
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use crate::i18n::tr;
    use socket2::{Domain, Protocol, Socket, Type};
    use std::io;
    use std::net::SocketAddr;
    use std::os::fd::AsRawFd;
    use std::process::Command;
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::time::Instant;

    pub struct Pinger {
        ip: IpAddr,
        size: usize,
        seq: u16,
        /// Opened by the first ping, and again by later ones while there is no route.
        backend: Option<Backend>,
    }

    enum Backend {
        /// `id` is set for raw sockets, where we have to filter replies ourselves.
        Socket {
            sock: Socket,
            id: Option<u16>,
        },
        Program,
    }

    static NEXT_ID: AtomicU16 = AtomicU16::new(0);

    impl Pinger {
        pub fn new(ip: IpAddr, size: usize) -> Result<Self, String> {
            Ok(Self { ip, size, seq: 0, backend: None })
        }

        pub fn ping(&mut self, timeout: Duration) -> Result<Reply, Fail> {
            self.seq = self.seq.wrapping_add(1);
            let backend = match &mut self.backend {
                Some(b) => b,
                none => none.insert(open(self.ip).map_err(|e| Fail::from_io(&e))?),
            };
            match backend {
                Backend::Socket { sock, id } => echo(sock, self.ip, *id, self.seq, self.size, timeout),
                Backend::Program => program(self.ip, self.size, timeout),
            }
        }
    }

    /// Fails when there is no route to `ip`.
    fn open(ip: IpAddr) -> io::Result<Backend> {
        let (domain, proto) = match ip {
            IpAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4),
            IpAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6),
        };
        let (sock, id) = match Socket::new(domain, Type::DGRAM, Some(proto)) {
            Ok(s) => (s, None),
            Err(_) => {
                let salt = std::process::id() as u16;
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(salt);
                match Socket::new(domain, Type::RAW, Some(proto)) {
                    Ok(s) => (s, Some(id)),
                    Err(_) => return Ok(Backend::Program),
                }
            }
        };
        // Ask for the TTL of each reply; it is only informational.
        match ip {
            IpAddr::V4(_) => switch_on(&sock, libc::IPPROTO_IP, libc::IP_RECVTTL),
            IpAddr::V6(_) => switch_on(&sock, libc::IPPROTO_IPV6, libc::IPV6_RECVHOPLIMIT),
        }
        // Without this Linux keeps "host unreachable" to itself, and it looks like a timeout.
        #[cfg(target_os = "linux")]
        match ip {
            IpAddr::V4(_) => switch_on(&sock, libc::IPPROTO_IP, libc::IP_RECVERR),
            IpAddr::V6(_) => switch_on(&sock, libc::IPPROTO_IPV6, libc::IPV6_RECVERR),
        }
        // Connecting makes the kernel drop other hosts' packets.
        sock.connect(&SocketAddr::new(ip, 0).into())?;
        Ok(Backend::Socket { sock, id })
    }

    /// Sets a yes/no socket option. Failing only costs detail in the results.
    fn switch_on(sock: &Socket, level: libc::c_int, option: libc::c_int) {
        let on: libc::c_int = 1;
        // SAFETY: `on` outlives the call and its size is passed along.
        unsafe {
            libc::setsockopt(
                sock.as_raw_fd(),
                level,
                option,
                (&raw const on).cast(),
                size_of_val(&on) as libc::socklen_t,
            );
        }
    }

    fn checksum(data: &[u8]) -> u16 {
        let mut sum: u32 = data.chunks(2).map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))).sum();
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }

    fn echo(
        sock: &Socket,
        ip: IpAddr,
        id: Option<u16>,
        seq: u16,
        size: usize,
        timeout: Duration,
    ) -> Result<Reply, Fail> {
        let (request, reply) = if ip.is_ipv4() { (8u8, 0u8) } else { (128, 129) };
        let mut packet = vec![request, 0, 0, 0];
        packet.extend(id.unwrap_or(0).to_be_bytes());
        packet.extend(seq.to_be_bytes());
        packet.extend((0..size).map(|i| i as u8));
        if ip.is_ipv4() {
            let sum = checksum(&packet).to_be_bytes();
            packet[2..4].copy_from_slice(&sum);
        }

        let is_ours = |data: &[u8], kind: u8| {
            data.len() >= 8
                && data[0] == kind
                && data[6..8] == seq.to_be_bytes()
                && id.is_none_or(|id| data[4..6] == id.to_be_bytes())
        };
        let mut buf = vec![0u8; size + 256];
        // A late error about an earlier packet would make this send fail.
        queued_errors(sock, &mut buf, |_| false);
        let start = Instant::now();
        sock.send(&packet).map_err(|e| Fail::from_io(&e))?;
        loop {
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(Fail::Timeout);
            }
            sock.set_read_timeout(Some(left.max(Duration::from_millis(1)))).map_err(|e| Fail::from_io(&e))?;
            let (len, mut ttl) = match receive(sock, &mut buf, 0) {
                Ok(v) => v,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(Fail::Timeout),
                // An error queue that only speaks of other packets says nothing about this one.
                Err(e) => match queued_errors(sock, &mut buf, |data| is_ours(data, request)) {
                    Some(false) => continue,
                    _ => return Err(Fail::from_io(&e)),
                },
            };
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let mut data = &buf[..len];
            // Raw IPv4 sockets (and macOS datagram ones) deliver the IP header too.
            if ip.is_ipv4() && data.first().is_some_and(|b| b >> 4 == 4) {
                ttl = data.get(8).copied();
                data = data.get(usize::from(data[0] & 15) * 4..).unwrap_or(&[]);
            }
            if is_ours(data, reply) {
                return Ok(Reply { ms, ttl });
            }
        }
    }

    /// Empties the queue of ICMP errors, each of which quotes the packet it is about.
    /// Returns whether `ours` recognised one of them, or `None` if the queue was empty.
    #[cfg(target_os = "linux")]
    fn queued_errors(sock: &Socket, buf: &mut [u8], ours: impl Fn(&[u8]) -> bool) -> Option<bool> {
        let mut found = None;
        while let Ok((len, _)) = receive(sock, buf, libc::MSG_ERRQUEUE) {
            found = Some(found == Some(true) || ours(&buf[..len]));
        }
        found
    }

    #[cfg(not(target_os = "linux"))]
    fn queued_errors(_: &Socket, _: &mut [u8], _: impl Fn(&[u8]) -> bool) -> Option<bool> {
        None
    }

    /// `recvmsg`, returning the length and the TTL / hop limit.
    fn receive(sock: &Socket, buf: &mut [u8], flags: libc::c_int) -> io::Result<(usize, Option<u8>)> {
        let mut control = [0u64; 16]; // u64 for cmsghdr alignment
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        // SAFETY: all-zero is a valid msghdr; every pointer set below outlives the call,
        // and the CMSG macros only walk the control bytes the kernel filled in.
        unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &raw mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = size_of_val(&control) as _;
            let n = libc::recvmsg(sock.as_raw_fd(), &raw mut msg, flags);
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut ttl = None;
            let mut c = libc::CMSG_FIRSTHDR(&raw const msg);
            while !c.is_null() {
                let kind = ((*c).cmsg_level, (*c).cmsg_type);
                if kind == (libc::IPPROTO_IP, libc::IP_TTL)
                    || kind == (libc::IPPROTO_IP, libc::IP_RECVTTL)
                    || kind == (libc::IPPROTO_IPV6, libc::IPV6_HOPLIMIT)
                {
                    // An int on Linux, a single byte on macOS for IPv4.
                    let data = libc::CMSG_DATA(c);
                    let whole = (*c).cmsg_len as usize >= libc::CMSG_LEN(4) as usize;
                    ttl = Some(if whole { data.cast::<libc::c_int>().read_unaligned() as u8 } else { *data });
                }
                c = libc::CMSG_NXTHDR(&raw const msg, c);
            }
            Ok((n as usize, ttl))
        }
    }

    /// Last resort: the system `ping`, which is installed with the needed rights.
    fn program(ip: IpAddr, size: usize, timeout: Duration) -> Result<Reply, Fail> {
        let wait = if cfg!(target_os = "macos") {
            timeout.as_millis().to_string()
        } else {
            timeout.as_secs_f64().ceil().max(1.0).to_string()
        };
        let mut cmd = Command::new(if cfg!(target_os = "macos") && ip.is_ipv6() { "ping6" } else { "ping" });
        cmd.env("LC_ALL", "C").args(["-n", "-c", "1", "-s", &size.to_string()]);
        if !(cfg!(target_os = "macos") && ip.is_ipv6()) {
            cmd.args(["-W", &wait]);
        }
        let out = cmd.arg(ip.to_string()).output().map_err(|_| {
            Fail::Other(
                tr(
                    "系统不允许普通用户发送 ICMP。请执行 sudo sysctl -w net.ipv4.ping_group_range=\"0 2147483647\"，或安装 iputils-ping",
                    "ICMP is not allowed for normal users. Run: sudo sysctl -w net.ipv4.ping_group_range=\"0 2147483647\", or install iputils-ping",
                )
                .into(),
            )
        })?;
        parse_program(&String::from_utf8_lossy(&out.stdout), &String::from_utf8_lossy(&out.stderr))
    }

    fn parse_program(text: &str, errors: &str) -> Result<Reply, Fail> {
        let after = |key: &str| {
            let rest = &text[text.find(key)? + key.len()..];
            rest.split(|c: char| !c.is_ascii_digit() && c != '.').next()
        };
        if let Some(ms) = after("time=").or_else(|| after("time<")).and_then(|v| v.parse().ok()) {
            let ttl = after("ttl=").or_else(|| after("hlim=")).and_then(|v| v.parse().ok());
            return Ok(Reply { ms, ttl });
        }
        let unreachable = |s: &str| s.to_lowercase().contains("unreachable");
        Err(match errors.lines().next() {
            _ if unreachable(text) || unreachable(errors) => Fail::Unreachable,
            // It gave up before sending anything, for example for lack of permission.
            Some(why) if text.trim().is_empty() => Fail::Other(why.to_owned()),
            _ => Fail::Timeout,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_ping_output() {
            let ok = parse_program("64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=3.42 ms", "").unwrap();
            assert_eq!((ok.ms, ok.ttl), (3.42, Some(57)));
            let gone = "From 10.0.0.1 icmp_seq=1 Destination Host Unreachable";
            assert_eq!(parse_program(gone, "").unwrap_err(), Fail::Unreachable);
            assert_eq!(parse_program("1 packets transmitted, 0 received", "").unwrap_err(), Fail::Timeout);
            let no_route = "ping: connect: Network is unreachable";
            assert_eq!(parse_program("", no_route).unwrap_err(), Fail::Unreachable);
            let denied = "ping: socket: Operation not permitted";
            assert_eq!(parse_program("", denied).unwrap_err(), Fail::Other(denied.into()));
        }

        #[test]
        fn checksum_of_checked_packet_is_zero() {
            let mut p = vec![8, 0, 0, 0, 1, 2, 3, 4, 9];
            let sum = checksum(&p).to_be_bytes();
            p[2..4].copy_from_slice(&sum);
            assert_eq!(checksum(&p), 0);
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::io;
    use std::ptr::{null, null_mut};
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY_LH, IP_OPTION_INFORMATION, Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle,
        IcmpCreateFile, IcmpSendEcho2,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};

    pub struct Pinger {
        ip: IpAddr,
        data: Vec<u8>,
        handle: HANDLE,
    }

    impl Drop for Pinger {
        fn drop(&mut self) {
            // SAFETY: the handle came from Icmp(6)CreateFile and is closed once.
            unsafe { IcmpCloseHandle(self.handle) };
        }
    }

    impl Pinger {
        pub fn new(ip: IpAddr, size: usize) -> Result<Self, String> {
            // SAFETY: no arguments; the result is checked.
            let handle = unsafe { if ip.is_ipv4() { IcmpCreateFile() } else { Icmp6CreateFile() } };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error().to_string());
            }
            Ok(Self { ip, data: (0..size).map(|i| i as u8).collect(), handle })
        }

        pub fn ping(&mut self, timeout: Duration) -> Result<Reply, Fail> {
            let options = IP_OPTION_INFORMATION { Ttl: 128, Tos: 0, Flags: 0, OptionsSize: 0, OptionsData: null_mut() };
            // Room for the reply, the echoed data, an ICMP error and an IO_STATUS_BLOCK.
            // u64 keeps the structures inside aligned.
            let mut buf = vec![0u64; (self.data.len() + 256) / 8 + 1];
            let bytes = (buf.len() * 8) as u32;
            let wait = timeout.as_millis() as u32;
            let start = Instant::now();
            // SAFETY: the buffers outlive the synchronous calls and their sizes are passed
            // along; the reply is only read when the API says it wrote one.
            let (count, elapsed, status, ttl) = unsafe {
                match self.ip {
                    IpAddr::V4(ip) => {
                        let n = IcmpSendEcho2(
                            self.handle,
                            null_mut(),
                            None,
                            null(),
                            u32::from_ne_bytes(ip.octets()),
                            self.data.as_ptr().cast(),
                            self.data.len() as u16,
                            &raw const options,
                            buf.as_mut_ptr().cast(),
                            bytes,
                            wait,
                        );
                        let elapsed = start.elapsed();
                        let r = &*buf.as_ptr().cast::<ICMP_ECHO_REPLY>();
                        (n, elapsed, r.Status, Some(r.Options.Ttl))
                    }
                    IpAddr::V6(ip) => {
                        let source = SOCKADDR_IN6 { sin6_family: AF_INET6, ..std::mem::zeroed() };
                        let mut dest = source;
                        dest.sin6_addr.u.Byte = ip.octets();
                        let n = Icmp6SendEcho2(
                            self.handle,
                            null_mut(),
                            None,
                            null(),
                            &raw const source,
                            &raw const dest,
                            self.data.as_ptr().cast(),
                            self.data.len() as u16,
                            &raw const options,
                            buf.as_mut_ptr().cast(),
                            bytes,
                            wait,
                        );
                        let elapsed = start.elapsed();
                        let r = &*buf.as_ptr().cast::<ICMPV6_ECHO_REPLY_LH>();
                        (n, elapsed, r.Status, None)
                    }
                }
            };
            let status =
                if count == 0 { io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32 } else { status };
            match status {
                0 if count > 0 => Ok(Reply { ms: elapsed.as_secs_f64() * 1000.0, ttl }),
                0 | 11010 => Err(Fail::Timeout),
                // Net, host, protocol, port unreachable; TTL expired; bad route.
                11002..=11005 | 11012..=11014 => Err(Fail::Unreachable),
                1231 | 1232 => Err(Fail::Unreachable),
                other => Err(Fail::Other(io::Error::from_raw_os_error(other as i32).to_string())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pings_loopback() {
        let mut p = Pinger::new("127.0.0.1".parse().unwrap(), 56).unwrap();
        for _ in 0..3 {
            let reply = p.ping(Duration::from_secs(2)).expect("127.0.0.1 answers ping");
            assert!(reply.ms < 1000.0);
            assert!(reply.ttl.is_some());
        }
    }

    #[test]
    fn pings_loopback_v6() {
        if std::net::TcpListener::bind("[::1]:0").is_err() {
            return; // no IPv6 on this machine
        }
        let mut p = Pinger::new("::1".parse().unwrap(), 56).unwrap();
        p.ping(Duration::from_secs(2)).expect("::1 answers ping");
    }

    #[test]
    fn silent_host_is_not_a_reply() {
        // TEST-NET-2 is never routed.
        let mut p = Pinger::new("198.51.100.7".parse().unwrap(), 56).unwrap();
        assert!(p.ping(Duration::from_millis(300)).is_err());
    }
}
