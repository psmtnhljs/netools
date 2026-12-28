use super::{drain, millis, trim_log, waker};
use crate::i18n::tr;
use crate::net::tcping::{Config, Event, run};
use crate::net::{Fail, Family, Job, Stats, spawn, targets};
use crate::theme::{Palette, palette};
use crate::widgets::*;
use eframe::egui::{Color32, RichText, Ui};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    /// Which of the two checks is on screen. Each keeps running while the other is shown.
    many: bool,
    one: One,
    // The rest is the check of many ports.
    targets: String,
    family: Family,
    count: u32,
    interval: u32,
    timeout: u32,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    rows: Vec<Row>,
    #[serde(skip)]
    skipped: Vec<String>,
    #[serde(skip)]
    error: Option<String>,
}

/// One port, probed over and over the way ping does it.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct One {
    host: String,
    port: u16,
    family: Family,
    count: u32,
    interval: u32,
    timeout: u32,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    last: Option<Result<f64, Fail>>,
    #[serde(skip)]
    stats: Stats,
    #[serde(skip)]
    log: Vec<String>,
    #[serde(skip)]
    error: Option<String>,
}

struct Row {
    host: String,
    port: u16,
    ip: Option<IpAddr>,
    last: Option<Result<f64, Fail>>,
    stats: Stats,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            many: false,
            one: One::default(),
            targets: String::new(),
            family: Family::Auto,
            count: 3,
            interval: 1000,
            // Windows retries a refused port for about two seconds before giving up.
            timeout: 3000,
            job: None,
            rows: Vec::new(),
            skipped: Vec::new(),
            error: None,
        }
    }
}

impl Default for One {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 443,
            family: Family::Auto,
            count: 0,
            interval: 1000,
            timeout: 3000,
            job: None,
            last: None,
            stats: Stats::default(),
            log: Vec::new(),
            error: None,
        }
    }
}

fn state_color(last: &Option<Result<f64, Fail>>, p: &Palette) -> Color32 {
    match last {
        None => p.dim,
        Some(Ok(_)) => p.good,
        Some(Err(Fail::Timeout)) => p.warn,
        Some(Err(_)) => p.bad,
    }
}

impl One {
    fn start(&mut self, ui: &Ui) {
        self.job = None;
        self.last = None;
        self.stats = Stats::default();
        self.log.clear();
        self.error = None;
        match targets::single(&self.host, self.port) {
            Ok((host, port)) => (self.host, self.port) = (host, port),
            Err(e) => {
                self.error = Some(e);
                return;
            }
        }
        let cfg = Config {
            endpoints: vec![(self.host.clone(), self.port)],
            family: self.family,
            rounds: self.count,
            interval: millis(self.interval),
            timeout: millis(self.timeout),
        };
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let Self { job, last, stats, log, error, port, .. } = self;
        drain(job, |event| match event {
            Event::Resolved { result: Ok(ip), .. } => {
                log.push(format!("TCPING {}", std::net::SocketAddr::new(ip, *port)));
            }
            Event::Resolved { result: Err(e), .. } => *error = Some(e),
            Event::Reply { result, .. } => {
                stats.add(result.as_ref().ok().copied());
                let text = match &result {
                    Ok(v) => format!("{:>9}", ms(Some(*v))),
                    Err(e) => e.text(),
                };
                log.push(format!("#{:<5} {text}", stats.sent));
                *last = Some(result);
            }
        });
        trim_log(log);
    }

    /// The input fields. True when the check should start.
    fn inputs(&mut self, ui: &mut Ui) -> bool {
        let running = self.job.is_some();
        let mut go = false;
        ui.horizontal_wrapped(|ui| {
            go |= field(ui, tr("主机", "Host"), 250.0, |ui| line(ui, &mut self.host, "example.com / 1.1.1.1", 250.0));
            number(ui, tr("端口", "Port"), &mut self.port, 1..=65535, "");
            family(ui, &mut self.family);
            count(ui, &mut self.count);
            number(ui, tr("间隔", "Interval"), &mut self.interval, 100..=60_000, " ms");
            number(ui, tr("超时", "Timeout"), &mut self.timeout, 100..=30_000, " ms");
            if run_button(ui, running, tr("开始", "Start")) {
                if running { self.job = None } else { go = true }
            }
        });
        note(
            ui,
            tr(
                "主机一栏也可以粘贴 主机:端口 或网址，端口会自动填好。",
                "You can also paste host:port or a URL as the host; the port is filled in for you.",
            ),
        );
        go
    }

    fn results(&self, ui: &mut Ui) {
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if self.log.is_empty() {
            return;
        }
        let state = self.last.as_ref().map(|last| {
            let text = last.as_ref().map_or_else(Fail::text, |_| tr("开放", "open").into());
            (text, state_color(&self.last, palette(ui)))
        });
        series(ui, "tcping-log", state, &self.stats, &self.log);
    }
}

impl Row {
    fn state(&self, running: bool) -> String {
        match &self.last {
            None if running => tr("检测中", "checking").into(),
            None => tr("未检测", "not checked").into(),
            Some(Ok(_)) => tr("开放", "open").into(),
            Some(Err(Fail::Refused)) => tr("关闭（拒绝连接）", "closed (refused)").into(),
            Some(Err(Fail::Timeout)) => tr("超时（可能被防火墙拦截）", "timed out (maybe filtered)").into(),
            Some(Err(e)) => e.text(),
        }
    }
}

impl Page {
    fn start(&mut self, ui: &Ui) {
        self.error = None;
        let endpoints = match targets::endpoints(&self.targets) {
            Ok(e) => {
                self.skipped = e.skipped;
                e.list
            }
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        self.rows = endpoints
            .iter()
            .map(|(host, port)| Row { host: host.clone(), port: *port, ip: None, last: None, stats: Stats::default() })
            .collect();
        let cfg = Config {
            endpoints,
            family: self.family,
            rounds: self.count,
            interval: millis(self.interval),
            timeout: millis(self.timeout),
        };
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let rows = &mut self.rows;
        drain(&mut self.job, |event| match event {
            Event::Resolved { index, result: Ok(ip) } => rows[index].ip = Some(ip),
            Event::Resolved { index, result: Err(e) } => rows[index].last = Some(Err(Fail::Other(e))),
            Event::Reply { index, result } => {
                rows[index].stats.add(result.as_ref().ok().copied());
                rows[index].last = Some(result);
            }
        });
    }

    fn as_text(&self) -> String {
        let mut out = String::from("host\tport\tip\tstate\tok/sent\tavg_ms\n");
        for r in &self.rows {
            let ip = r.ip.map(|i| i.to_string()).unwrap_or_default();
            let avg = r.stats.avg().map(|v| format!("{v:.2}")).unwrap_or_default();
            out += &format!(
                "{}\t{}\t{ip}\t{}\t{}/{}\t{avg}\n",
                r.host,
                r.port,
                r.state(self.job.is_some()),
                r.stats.received,
                r.stats.sent
            );
        }
        out
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        self.one.poll();
        let mut go = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.many, false, tr("单个端口", "One port"));
                ui.selectable_value(&mut self.many, true, tr("批量检测", "Many ports"));
            });
            if self.many { self.inputs(ui) } else { go = self.one.inputs(ui) }
        });
        if go {
            self.one.start(ui);
        }
        if self.many { self.results(ui) } else { self.one.results(ui) }
    }

    fn inputs(&mut self, ui: &mut Ui) {
        let running = self.job.is_some();
        let width = ui.available_width();
        field(ui, tr("目标，每行一个", "Targets, one per line"), width, |ui| {
            let hint = "example.com:80,443,8000-8010\nhttps://api.example.com/v1\nproxy_pass http://10.0.0.5:3000;";
            area(ui, "tcping-targets", &mut self.targets, hint, 5);
        });
        note(
            ui,
            tr(
                "可以直接粘贴整段 nginx 配置，会自动取出 proxy_pass 和 upstream 里的地址。注意 127.0.0.1 指的是运行本软件的电脑，不是服务器。",
                "You can paste a whole nginx config; proxy_pass and upstream addresses are picked out. Note that 127.0.0.1 means this computer, not your server.",
            ),
        );
        ui.horizontal_wrapped(|ui| {
            family(ui, &mut self.family);
            count(ui, &mut self.count);
            number(ui, tr("间隔", "Interval"), &mut self.interval, 100..=60_000, " ms");
            number(ui, tr("超时", "Timeout"), &mut self.timeout, 100..=30_000, " ms");
            if run_button(ui, running, tr("检测端口", "Check ports")) {
                if running { self.job = None } else { self.start(ui) }
            }
        });
    }

    fn results(&self, ui: &mut Ui) {
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if self.rows.is_empty() {
            return;
        }
        if !self.skipped.is_empty() {
            ui.label(RichText::new(targets::skipped_text(&self.skipped)).color(palette(ui).warn));
        }
        let open = self.rows.iter().filter(|r| matches!(r.last, Some(Ok(_)))).count();
        let title = format!("{} {open} / {}", tr("开放", "Open"), self.rows.len());
        section(ui, &title, Some(&|| self.as_text()));
        let p = palette(ui);
        let columns = [
            Column { title: tr("主机", "Host"), share: 2.6 },
            Column { title: tr("端口", "Port"), share: 0.8 },
            Column { title: tr("状态", "State"), share: 2.6 },
            Column { title: tr("延迟", "Latency"), share: 1.0 },
            Column { title: tr("平均", "Average"), share: 1.0 },
            Column { title: tr("成功", "OK"), share: 0.8 },
            Column { title: "IP", share: 1.8 },
        ];
        table(ui, "tcping-table", &columns, self.rows.len(), |i| {
            let r = &self.rows[i];
            vec![
                (r.host.clone(), None),
                (r.port.to_string(), None),
                (r.state(self.job.is_some()), Some(state_color(&r.last, p))),
                (ms(r.last.as_ref().and_then(|l| l.as_ref().ok()).copied()), None),
                (ms(r.stats.avg()), None),
                (format!("{}/{}", r.stats.received, r.stats.sent), None),
                (r.ip.map(|ip| ip.to_string()).unwrap_or("—".into()), Some(p.dim)),
            ]
        });
    }
}
