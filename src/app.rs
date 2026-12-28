use crate::i18n::{set_english, tr};
use crate::theme::{self, mono, palette};
use crate::{tabs, widgets::note};
use eframe::egui::{
    self, Align, Align2, CentralPanel, Frame, Layout, Margin, Panel, RichText, Sense, ThemePreference, Ui, pos2, vec2,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
enum Tool {
    #[default]
    Tcping,
    Ping,
    Fping,
    Curl,
    Iperf,
}

impl Tool {
    const ALL: [Self; 5] = [Self::Tcping, Self::Ping, Self::Fping, Self::Curl, Self::Iperf];

    fn name(self) -> &'static str {
        match self {
            Self::Tcping => "tcping",
            Self::Ping => "ping",
            Self::Fping => "fping",
            Self::Curl => "curl",
            Self::Iperf => "iperf3",
        }
    }

    fn purpose(self) -> &'static str {
        match self {
            Self::Tcping => tr("端口检测", "Check ports"),
            Self::Ping => tr("延迟和丢包", "Latency and loss"),
            Self::Fping => tr("批量 Ping", "Ping many hosts"),
            Self::Curl => tr("HTTP 请求", "HTTP requests"),
            Self::Iperf => tr("带宽测速", "Bandwidth"),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct App {
    english: bool,
    theme: ThemePreference,
    tool: Tool,
    tcping: tabs::tcping::Page,
    ping: tabs::ping::Page,
    fping: tabs::fping::Page,
    curl: tabs::curl::Page,
    iperf: tabs::iperf::Page,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let app: Self = cc.storage.and_then(|s| eframe::get_value(s, eframe::APP_KEY)).unwrap_or_default();
        set_english(app.english);
        cc.egui_ctx.set_theme(app.theme);
        app
    }

    fn nav(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.label(RichText::new("netools").font(mono(18.0)).strong());
        ui.add_space(10.0);
        for tool in Tool::ALL {
            let p = palette(ui);
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
            let selected = self.tool == tool;
            if selected || response.hovered() {
                let fill = if selected { p.accent_soft } else { p.page };
                ui.painter().rect_filled(rect, 6, fill);
            }
            let x = rect.left() + 10.0;
            ui.painter().text(pos2(x, rect.top() + 7.0), Align2::LEFT_TOP, tool.name(), mono(14.0), p.text);
            let small = egui::FontId::proportional(12.0);
            ui.painter().text(pos2(x, rect.bottom() - 5.0), Align2::LEFT_BOTTOM, tool.purpose(), small, p.dim);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, tool.name()));
            if response.clicked() {
                self.tool = tool;
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            note(ui, concat!("v", env!("CARGO_PKG_VERSION")));
            if ui.button(if self.english { "中文" } else { "English" }).clicked() {
                self.english = !self.english;
                set_english(self.english);
            }
            let name = |t| match t {
                ThemePreference::System => tr("跟随系统", "System theme"),
                ThemePreference::Light => tr("浅色", "Light"),
                ThemePreference::Dark => tr("深色", "Dark"),
            };
            egui::ComboBox::from_id_salt("theme").width(112.0).selected_text(name(self.theme)).show_ui(ui, |ui| {
                for t in [ThemePreference::System, ThemePreference::Light, ThemePreference::Dark] {
                    if ui.selectable_value(&mut self.theme, t, name(t)).clicked() {
                        ui.ctx().set_theme(t);
                    }
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let p = palette(ui);
        let nav = Frame::new().fill(p.nav).inner_margin(Margin::same(12));
        Panel::left("nav").exact_size(160.0).resizable(false).show_separator_line(false).frame(nav).show(ui, |ui| {
            self.nav(ui);
        });
        let page = Frame::new().fill(p.page).inner_margin(Margin::same(16));
        CentralPanel::default().frame(page).show(ui, |ui| match self.tool {
            Tool::Tcping => self.tcping.show(ui),
            Tool::Ping => self.ping.show(ui),
            Tool::Fping => self.fping.show(ui),
            Tool::Curl => self.curl.show(ui),
            Tool::Iperf => self.iperf.show(ui),
        });
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, self);
    }

    fn persist_egui_memory(&self) -> bool {
        false // it would keep text the user typed, API keys included
    }
}
