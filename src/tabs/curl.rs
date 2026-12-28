use super::{drain, waker};
use crate::i18n::tr;
use crate::net::http::{Config, Event, Response, Timing, Version, command_line, gateway_hint, run};
use crate::net::{Job, spawn};
use crate::theme::{mono, palette};
use crate::widgets::*;
use eframe::egui::{self, Color32, Rect, RichText, Sense, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Default)]
enum View {
    #[default]
    Body,
    Headers,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    method: String,
    #[serde(serialize_with = "save_url")]
    url: String,
    connect_to: String,
    follow: bool,
    insecure: bool,
    version: Version,
    timeout: u32,
    pretty: bool,
    // Never written to disk: these often hold API keys.
    #[serde(skip)]
    headers: String,
    #[serde(skip)]
    body: String,
    #[serde(skip)]
    job: Option<Job<Event>>,
    #[serde(skip)]
    progress: u64,
    #[serde(skip)]
    response: Option<Shown>,
    #[serde(skip)]
    error: Option<String>,
    #[serde(skip)]
    view: View,
}

/// A response with its text already split into lines for display.
struct Shown {
    response: Response,
    raw: Vec<String>,
    pretty: Option<Vec<String>>,
    headers: Vec<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            method: "GET".into(),
            url: String::new(),
            connect_to: String::new(),
            follow: false,
            insecure: false,
            version: Version::Auto,
            timeout: 15,
            pretty: true,
            headers: String::new(),
            body: String::new(),
            job: None,
            progress: 0,
            response: None,
            error: None,
            view: View::Body,
        }
    }
}

/// The URL as it may be written to disk: no user name, password or query string,
/// since those are where API keys go.
fn without_secrets(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let start = url.find("://").map_or(0, |i| i + 3);
    let (scheme, rest) = url.split_at(start);
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    format!("{scheme}{host}{path}")
}

fn save_url<S: serde::Serializer>(url: &str, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&without_secrets(url))
}

fn lines(text: &str) -> Vec<String> {
    // Very long lines (minified files) would be slow to lay out in one piece.
    const LONGEST: usize = 2000;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.replace('\t', "    ");
        if line.len() <= LONGEST {
            out.push(line);
        } else {
            let chars: Vec<char> = line.chars().collect();
            out.extend(chars.chunks(LONGEST).map(|c| c.iter().collect::<String>()));
        }
    }
    out
}

impl Shown {
    fn new(response: Response) -> Self {
        let looks_binary = response.body.iter().take(4096).any(|b| *b == 0);
        let raw = if looks_binary {
            vec![tr("（二进制内容，不显示）", "(binary content, not shown)").to_owned()]
        } else {
            lines(&String::from_utf8_lossy(&response.body))
        };
        let pretty = serde_json::from_slice::<serde_json::Value>(&response.body)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .map(|t| lines(&t));
        let headers = lines(&response.headers);
        Self { response, raw, pretty, headers }
    }
}

impl Page {
    fn config(&self) -> Config {
        Config {
            method: self.method.clone(),
            url: self.url.clone(),
            headers: self.headers.lines().map(str::to_owned).collect(),
            body: self.body.clone(),
            follow: self.follow,
            insecure: self.insecure,
            version: self.version,
            timeout: Duration::from_secs(self.timeout.into()),
            connect_to: self.connect_to.clone(),
        }
    }

    fn start(&mut self, ui: &Ui) {
        self.response = None;
        self.error = None;
        self.progress = 0;
        if self.url.trim().is_empty() {
            self.error = Some(tr("请填写网址", "Enter a URL").into());
            return;
        }
        let cfg = self.config();
        self.job = Some(spawn(waker(ui), move |tx| run(&cfg, tx)));
    }

    fn poll(&mut self) {
        let Self { job, progress, response, error, .. } = self;
        drain(job, |event| match event {
            Event::Progress(n) => *progress = n,
            Event::Done(r) => *response = Some(Shown::new(*r)),
            Event::Error(e) => *error = Some(e),
        });
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let running = self.job.is_some();
        let mut go = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                field(ui, tr("方法", "Method"), 92.0, |ui| {
                    egui::ComboBox::from_id_salt("method").width(92.0).selected_text(&self.method).show_ui(ui, |ui| {
                        for m in ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"] {
                            ui.selectable_value(&mut self.method, m.to_owned(), m);
                        }
                    });
                });
                let width = (ui.available_width() - 118.0).max(200.0);
                go |= field(ui, tr("网址", "URL"), width, |ui| {
                    line(ui, &mut self.url, "https://api.example.com/v1/models", width)
                });
                if run_button(ui, running, tr("发送", "Send")) {
                    if running { self.job = None } else { go = true }
                }
            });
            ui.horizontal_wrapped(|ui| {
                field(
                    ui,
                    tr("改连到（保留域名和证书校验）", "Connect to instead (keeps Host and SNI)"),
                    230.0,
                    |ui| line(ui, &mut self.connect_to, "10.0.0.5:8443", 230.0),
                );
                field(ui, "HTTP", 92.0, |ui| {
                    let name = |v| match v {
                        Version::Auto => tr("自动", "Auto"),
                        Version::Http1 => "1.1",
                        Version::Http2 => tr("2（直连）", "2 (prior knowledge)"),
                    };
                    egui::ComboBox::from_id_salt("version").width(92.0).selected_text(name(self.version)).show_ui(
                        ui,
                        |ui| {
                            for v in [Version::Auto, Version::Http1, Version::Http2] {
                                ui.selectable_value(&mut self.version, v, name(v));
                            }
                        },
                    );
                });
                number(ui, tr("超时", "Timeout"), &mut self.timeout, 1..=600, " s");
                field(ui, "", 330.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.follow, tr("跟随重定向", "Follow redirects"));
                        ui.checkbox(&mut self.insecure, tr("忽略证书错误", "Ignore certificate errors"));
                    })
                });
            });
            egui::CollapsingHeader::new(tr("请求头和正文", "Headers and body")).id_salt("extra").show(ui, |ui| {
                let width = (ui.available_width() - 8.0) / 2.0;
                ui.columns(2, |c| {
                    field(&mut c[0], tr("请求头，每行一个", "Headers, one per line"), width, |ui| {
                        area(ui, "curl-headers", &mut self.headers, "Authorization: Bearer sk-…", 5)
                    });
                    field(
                        &mut c[1],
                        tr("正文（GET 和 HEAD 不发送）", "Body (not sent with GET or HEAD)"),
                        width,
                        |ui| area(ui, "curl-body", &mut self.body, "{\"model\": \"…\"}", 5),
                    );
                });
                note(
                    ui,
                    tr(
                        "请求头、正文，以及网址里的密码和 ? 后面的参数不会保存到磁盘。",
                        "Headers, body, and any password or ?query in the URL are never saved to disk.",
                    ),
                );
            });
            if !self.url.trim().is_empty() && ui.button(tr("复制为 curl 命令", "Copy as curl command")).clicked() {
                ui.ctx().copy_text(command_line(&self.config()));
            }
        });
        if go {
            self.start(ui);
        }
        if let Some(e) = &self.error {
            error(ui, e);
        }
        if self.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.progress > 0 {
                    bytes(self.progress)
                } else {
                    tr("请求中…", "Waiting…").into()
                });
            });
        }
        let Some(shown) = &self.response else { return };
        let r = &shown.response;
        card(ui, |ui| {
            let p = palette(ui);
            let color = match r.code {
                200..=299 => p.good,
                300..=399 => p.text,
                400..=499 => p.warn,
                _ => p.bad,
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&r.status_line).font(mono(16.0)).color(color));
                ui.label(RichText::new(format!("{}   {}", r.remote, bytes(r.body_size))).font(mono(13.0)).color(p.dim));
            });
            if let Some(hint) = gateway_hint(r.code) {
                ui.label(RichText::new(hint).color(p.warn));
            }
            timing_bar(ui, &r.timing);
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view, View::Body, tr("正文", "Body"));
            ui.selectable_value(&mut self.view, View::Headers, tr("响应头", "Headers"));
            if self.view == View::Body && shown.pretty.is_some() {
                ui.checkbox(&mut self.pretty, tr("格式化 JSON", "Format JSON"));
            }
        });
        let text = match (self.view, &shown.pretty) {
            (View::Headers, _) => &shown.headers,
            (View::Body, Some(pretty)) if self.pretty => pretty,
            _ => &shown.raw,
        };
        let title = if self.view == View::Body && r.body_size > r.body.len() as u64 {
            format!("{} {}", tr("只显示前", "Showing the first"), bytes(r.body.len() as u64))
        } else {
            tr("内容", "Content").to_owned()
        };
        section(ui, &title, Some(&|| text.join("\n")));
        log(ui, if self.view == View::Body { "curl-body-out" } else { "curl-headers-out" }, text, false);
    }
}

/// Where the time went, as one proportional bar with a legend.
fn timing_bar(ui: &mut Ui, t: &Timing) {
    let p = palette(ui);
    let phases: [(&str, f64, Color32); 5] = [
        ("DNS", t.dns, Color32::from_rgb(0x8a, 0x7c, 0xe8)),
        ("TCP", t.tcp, Color32::from_rgb(0x3c, 0x8d, 0xe0)),
        ("TLS", t.tls, Color32::from_rgb(0x2a, 0xa8, 0xa0)),
        (tr("等待响应", "Waiting"), t.wait, Color32::from_rgb(0xd9, 0x92, 0x2e)),
        (tr("下载", "Download"), t.download, Color32::from_rgb(0x6f, 0x9f, 0x45)),
    ];
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    ui.painter().rect_filled(rect, 3, p.field);
    let total: f64 = phases.iter().map(|x| x.1).sum::<f64>().max(0.001);
    let mut x = rect.left();
    for (_, v, color) in &phases {
        let w = (v / total) as f32 * rect.width();
        ui.painter().rect_filled(Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom())), 0, *color);
        x += w;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (name, v, color) in phases.iter().filter(|x| x.1 > 0.0) {
            let (dot, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
            ui.painter().rect_filled(dot, 2, *color);
            ui.label(RichText::new(format!("{name} {}", ms(Some(*v)))).small());
            ui.add_space(8.0);
        }
        ui.label(RichText::new(format!("{} {}", tr("总计", "Total"), ms(Some(t.total)))).small().strong());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_url_has_no_secrets() {
        for (url, saved) in [
            ("https://api.example.com/v1/models", "https://api.example.com/v1/models"),
            ("https://me:secret@a.com:8443/v1?key=secret#x", "https://a.com:8443/v1"),
            ("a.com?key=secret", "a.com"),
            ("https://a.com/@scope/pkg", "https://a.com/@scope/pkg"),
        ] {
            assert_eq!(without_secrets(url), saved);
        }
        let page = Page { url: "https://a.com/?key=secret".into(), headers: "X: secret".into(), ..Page::default() };
        assert!(!serde_json::to_string(&page).unwrap().contains("secret"));
    }
}
