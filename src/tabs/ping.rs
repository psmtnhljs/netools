use super::{drain, millis, waker};
use crate::i18n::tr;
use crate::net::ping::{Config, Event, run};
use crate::net::{Family, Job, Stats, spawn};
use crate::widgets::*;
use eframe::egui::Ui;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    host: String,
    family: Family,
    count: u32,
    interval: u32,
    timeout: u32,
    size: u32,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    stats: Stats,
    #[serde(skip)]
    log: Vec<String>,
    #[serde(skip)]
    error: Option<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            host: String::new(),
            family: Family::Auto,
            count: 0,
            interval: 1000,
            timeout: 2000,
            size: 56,
            job: None,
            stats: Stats::default(),
            log: Vec::new(),
            error: None,
        }
    }
}

impl Page {
    fn start(&mut self, ui: &Ui) {
        self.stats = Stats::default();
        self.log.clear();
        self.error = None;
        let cfg = Config {
            host: self.host.clone(),
            family: self.family,
            count: self.count,
            interval: millis(self.interval),
            timeout: millis(self.timeout),
            size: self.size as usize,
        };
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let Self { job, stats, log, error, host, size, .. } = self;
        drain(job, |event| match event {
            Event::Resolved(ip) => log.push(format!("PING {} ({ip}), {size} bytes", host.trim())),
            Event::Reply { seq, result: Ok(r) } => {
                stats.add(Some(r.ms));
                let ttl = r.ttl.map(|t| format!("  ttl={t}")).unwrap_or_default();
                log.push(format!("#{seq:<5} {:>9}{ttl}", ms(Some(r.ms))));
            }
            Event::Reply { seq, result: Err(e) } => {
                stats.add(None);
                log.push(format!("#{seq:<5} {}", e.text()));
            }
            Event::Error(e) => *error = Some(e),
        });
        if log.len() > 20_000 {
            log.drain(1..10_000);
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let running = self.job.is_some();
        let mut go = false;
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                go |= field(ui, tr("主机", "Host"), 250.0, |ui| {
                    line(ui, &mut self.host, "example.com / 1.1.1.1", 250.0)
                });
                family(ui, &mut self.family);
                count(ui, &mut self.count);
                number(ui, tr("间隔", "Interval"), &mut self.interval, 100..=60_000, " ms");
                number(ui, tr("超时", "Timeout"), &mut self.timeout, 100..=30_000, " ms");
                number(ui, tr("数据大小", "Payload"), &mut self.size, 0..=8000, " B");
                if run_button(ui, running, tr("开始", "Start")) {
                    if running { self.job = None } else { go = true }
                }
            });
        });
        if go {
            self.start(ui);
        }
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if self.log.is_empty() {
            return;
        }
        let s = &self.stats;
        card(ui, |ui| {
            let color = loss_color(ui, s);
            figures(
                ui,
                &[
                    (tr("丢包", "Loss"), format!("{:.1}%", s.loss_percent()), Some(color)),
                    (tr("已收 / 已发", "Received / sent"), format!("{} / {}", s.received, s.sent), None),
                    (tr("最小", "Min"), ms(s.avg().map(|_| s.min)), None),
                    (tr("平均", "Average"), ms(s.avg()), None),
                    (tr("最大", "Max"), ms(s.avg().map(|_| s.max)), None),
                    (tr("抖动", "Jitter"), ms(s.jitter()), None),
                ],
            );
            let history: Vec<_> = s.history.iter().copied().collect();
            strip(ui, &history, 72.0, |v| ms(Some(v.into())));
        });
        section(ui, tr("输出", "Output"), Some(&|| self.log.join("\n")));
        log(ui, "ping-log", &self.log, true);
    }
}
