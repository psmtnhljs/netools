use super::{drain, millis, waker};
use crate::i18n::tr;
use crate::net::fping::{Config, Event, run};
use crate::net::{Fail, Family, Job, Stats, spawn, targets};
use crate::theme::palette;
use crate::widgets::*;
use eframe::egui::Ui;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    targets: String,
    family: Family,
    count: u32,
    interval: u32,
    timeout: u32,
    only_alive: bool,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    rows: Vec<Row>,
    #[serde(skip)]
    error: Option<String>,
}

struct Row {
    host: String,
    ip: Option<IpAddr>,
    failure: Option<Fail>,
    stats: Stats,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            targets: String::new(),
            family: Family::Auto,
            count: 3,
            interval: 1000,
            timeout: 1000,
            only_alive: false,
            job: None,
            rows: Vec::new(),
            error: None,
        }
    }
}

impl Row {
    fn state(&self, running: bool) -> String {
        match &self.failure {
            _ if self.stats.received > 0 => tr("在线", "alive").into(),
            Some(Fail::Timeout) => tr("无响应", "no answer").into(),
            Some(e) => e.text(),
            None if running => tr("检测中", "checking").into(),
            None => tr("未检测", "not checked").into(),
        }
    }
}

impl Page {
    fn start(&mut self, ui: &Ui) {
        self.error = None;
        let hosts = match targets::hosts(&self.targets) {
            Ok(h) => h,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        self.rows =
            hosts.iter().map(|h| Row { host: h.clone(), ip: None, failure: None, stats: Stats::default() }).collect();
        let cfg = Config {
            hosts,
            family: self.family,
            rounds: self.count,
            interval: millis(self.interval),
            timeout: millis(self.timeout),
            size: 56,
        };
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let rows = &mut self.rows;
        drain(&mut self.job, |event| match event {
            Event::Resolved { index, result: Ok(ip) } => rows[index].ip = Some(ip),
            Event::Resolved { index, result: Err(e) } => rows[index].failure = Some(Fail::Other(e)),
            Event::Reply { index, result } => {
                rows[index].stats.add(result.as_ref().ok().copied());
                rows[index].failure = result.err();
            }
        });
    }

    fn as_text(rows: &[&Row], running: bool) -> String {
        let mut out = String::from("host\tip\tstate\tloss%\tmin_ms\tavg_ms\tmax_ms\n");
        for r in rows {
            let ip = r.ip.map(|i| i.to_string()).unwrap_or_default();
            let times = match r.stats.avg() {
                Some(avg) => format!("{:.2}\t{avg:.2}\t{:.2}", r.stats.min, r.stats.max),
                None => "\t\t".into(),
            };
            out += &format!("{}\t{ip}\t{}\t{:.0}\t{times}\n", r.host, r.state(running), r.stats.loss_percent());
        }
        out
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let running = self.job.is_some();
        card(ui, |ui| {
            let width = ui.available_width();
            field(
                ui,
                tr("主机或网段，用换行、空格或逗号分隔", "Hosts or networks, separated by lines, spaces or commas"),
                width,
                |ui| {
                    area(ui, "fping-targets", &mut self.targets, "1.1.1.1 example.com\n192.168.1.0/24\n10.0.0.1-50", 4);
                },
            );
            ui.horizontal_wrapped(|ui| {
                family(ui, &mut self.family);
                count(ui, &mut self.count);
                number(ui, tr("间隔", "Interval"), &mut self.interval, 100..=60_000, " ms");
                number(ui, tr("超时", "Timeout"), &mut self.timeout, 100..=30_000, " ms");
                if run_button(ui, running, tr("批量 Ping", "Ping all")) {
                    if running { self.job = None } else { self.start(ui) }
                }
            });
        });
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if self.rows.is_empty() {
            return;
        }
        ui.checkbox(&mut self.only_alive, tr("只显示在线主机", "Show only hosts that are alive"));
        let rows: Vec<&Row> = self.rows.iter().filter(|r| !self.only_alive || r.stats.received > 0).collect();
        let alive = self.rows.iter().filter(|r| r.stats.received > 0).count();
        let title = format!("{} {alive} / {}", tr("在线", "Alive"), self.rows.len());
        section(ui, &title, Some(&|| Self::as_text(&rows, self.job.is_some())));
        let p = palette(ui);
        let running = self.job.is_some(); // as of now, not of before the button was drawn
        let columns = [
            Column { title: tr("主机", "Host"), share: 2.4 },
            Column { title: tr("状态", "State"), share: 1.8 },
            Column { title: tr("丢包", "Loss"), share: 0.8 },
            Column { title: tr("最小", "Min"), share: 1.0 },
            Column { title: tr("平均", "Average"), share: 1.0 },
            Column { title: tr("最大", "Max"), share: 1.0 },
            Column { title: "IP", share: 1.8 },
        ];
        table(ui, "fping-table", &columns, rows.len(), |i| {
            let r = rows[i];
            let s = &r.stats;
            let color = match &r.failure {
                _ if s.received == s.sent && s.sent > 0 => p.good,
                _ if s.received > 0 => p.warn,
                None => p.dim,
                Some(_) => p.bad,
            };
            let loss = if s.sent > 0 { format!("{:.0}%", s.loss_percent()) } else { "—".into() };
            vec![
                (r.host.clone(), None),
                (r.state(running), Some(color)),
                (loss, None),
                (ms(s.avg().map(|_| s.min)), None),
                (ms(s.avg()), None),
                (ms(s.avg().map(|_| s.max)), None),
                (r.ip.map(|ip| ip.to_string()).unwrap_or("—".into()), Some(p.dim)),
            ]
        });
    }
}
