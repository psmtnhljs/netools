use super::{drain, waker};
use crate::i18n::tr;
use crate::net::iperf::{Config, Event, Summary, run};
use crate::net::{Family, Job, spawn};
use crate::theme::palette;
use crate::widgets::*;
use eframe::egui::Ui;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    host: String,
    port: u16,
    family: Family,
    udp: bool,
    reverse: bool,
    seconds: u32,
    parallel: u32,
    udp_mbps: f64,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    speeds: Vec<Option<f32>>,
    #[serde(skip)]
    log: Vec<String>,
    #[serde(skip)]
    summary: Option<Summary>,
    #[serde(skip)]
    error: Option<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 5201,
            family: Family::Auto,
            udp: false,
            reverse: false,
            seconds: 10,
            parallel: 1,
            udp_mbps: 10.0,
            job: None,
            speeds: Vec::new(),
            log: Vec::new(),
            summary: None,
            error: None,
        }
    }
}

impl Page {
    fn start(&mut self, ui: &Ui) {
        self.speeds.clear();
        self.log.clear();
        self.summary = None;
        self.error = None;
        let cfg = Config {
            host: self.host.clone(),
            port: self.port,
            family: self.family,
            udp: self.udp,
            reverse: self.reverse,
            seconds: self.seconds,
            parallel: self.parallel,
            udp_mbps: self.udp_mbps,
        };
        self.log.push(tr("正在连接…", "Connecting…").into());
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let Self { job, speeds, log, summary, error, .. } = self;
        drain(job, |event| match event {
            Event::Connected(addr) => log.push(format!("{} {addr}", tr("已连接", "Connected to"))),
            Event::Interval { end, mbps, bytes: b } => {
                speeds.push(Some(mbps as f32));
                log.push(format!("{end:>7.1} s  {:>10}  {:>14}", bytes(b), rate(mbps)));
            }
            Event::Done(s) => {
                for (name, b) in [(tr("发送", "sent"), s.sent_bytes), (tr("接收", "received"), s.received_bytes)] {
                    log.push(format!("{name}  {}  {}", bytes(b), rate(b as f64 * 8e-6 / s.seconds)));
                }
                *summary = Some(s);
            }
            Event::Error(e) => *error = Some(e),
        });
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let running = self.job.is_some();
        let mut go = false;
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                go |= field(ui, tr("iperf3 服务器", "iperf3 server"), 250.0, |ui| {
                    line(ui, &mut self.host, "iperf.example.com", 250.0)
                });
                number(ui, tr("端口", "Port"), &mut self.port, 1..=65535, "");
                family(ui, &mut self.family);
                number(ui, tr("时长", "Duration"), &mut self.seconds, 1..=3600, " s");
                number(ui, tr("并发连接", "Streams"), &mut self.parallel, 1..=64, "");
            });
            ui.horizontal_wrapped(|ui| {
                field(ui, tr("协议", "Protocol"), 110.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.udp, false, "TCP");
                        ui.selectable_value(&mut self.udp, true, "UDP");
                    })
                });
                field(ui, tr("方向", "Direction"), 190.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.reverse, false, tr("上传", "Upload"));
                        ui.selectable_value(&mut self.reverse, true, tr("下载 (-R)", "Download (-R)"));
                    })
                });
                if self.udp {
                    number(ui, tr("每连接速率", "Rate per stream"), &mut self.udp_mbps, 0.1..=100_000.0, " Mbit/s");
                }
                if run_button(ui, running, tr("开始测速", "Start test")) {
                    if running { self.job = None } else { go = true }
                }
            });
            note(
                ui,
                tr(
                    "对端需要先运行 iperf3 -s，并放行对应端口。",
                    "The other end must be running iperf3 -s with its port open.",
                ),
            );
        });
        if go {
            self.start(ui);
        }
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if !self.speeds.is_empty() {
            card(ui, |ui| {
                let p = palette(ui);
                let mut items = Vec::new();
                if let Some(s) = &self.summary {
                    let speed = |b: u64| rate(b as f64 * 8e-6 / s.seconds);
                    items.push((tr("接收速率", "Received"), speed(s.received_bytes), Some(p.good)));
                    items.push((tr("发送速率", "Sent"), speed(s.sent_bytes), None));
                    items.push((tr("流量", "Transfer"), bytes(s.received_bytes), None));
                    if let Some(r) = s.retransmits {
                        items.push((tr("重传", "Retransmits"), r.to_string(), None));
                    }
                    if let Some(u) = &s.udp {
                        let percent = u.lost as f64 * 100.0 / u.packets.max(1) as f64;
                        let color = if u.lost == 0 { p.good } else { p.warn };
                        items.push((
                            tr("丢包", "Loss"),
                            format!("{percent:.2}% ({}/{})", u.lost, u.packets),
                            Some(color),
                        ));
                        items.push((tr("抖动", "Jitter"), ms(Some(u.jitter_ms)), None));
                    }
                } else {
                    let now = self.speeds.last().copied().flatten().unwrap_or(0.0);
                    let mean = self.speeds.iter().flatten().sum::<f32>() / self.speeds.len() as f32;
                    items.push((tr("当前", "Now"), rate(now.into()), None));
                    items.push((tr("平均", "Average"), rate(mean.into()), None));
                }
                figures(ui, &items);
                strip(ui, &self.speeds, 90.0, |v| rate(v.into()));
            });
        }
        if !self.log.is_empty() {
            section(ui, tr("输出", "Output"), Some(&|| self.log.join("\n")));
            log(ui, "iperf-log", &self.log, true);
        }
    }
}
