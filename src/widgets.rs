//! Small pieces shared by the tool pages.

use crate::i18n::tr;
use crate::net::{Family, Stats};
use crate::theme::{mono, palette};
use eframe::egui::{
    self, Align, Align2, Button, Color32, Frame, Key, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui, pos2, vec2,
};

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(8)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A caption with its control underneath. The width is stated up front so that
/// a wrapping row knows when to continue on the next line.
pub fn field<R>(ui: &mut Ui, label: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, 48.0), Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(egui::Label::new(RichText::new(label).small().color(palette(ui).dim)).extend());
        add(ui)
    })
    .inner
}

/// A one-line input; true when Enter was pressed in it.
pub fn line(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let r = ui.add(
        TextEdit::singleline(text)
            .hint_text(RichText::new(hint).font(mono(13.0)).color(palette(ui).dim.gamma_multiply(0.6)))
            .font(mono(13.0))
            .desired_width(width)
            .margin(Margin::symmetric(8, 6)),
    );
    r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

pub fn area(ui: &mut Ui, id: &str, text: &mut String, hint: &str, rows: usize) {
    let height = rows as f32 * 17.0 + 14.0;
    ScrollArea::vertical().id_salt(id).max_height(height).min_scrolled_height(height).show(ui, |ui| {
        ui.add(
            TextEdit::multiline(text)
                .hint_text(RichText::new(hint).font(mono(13.0)).color(palette(ui).dim.gamma_multiply(0.6)))
                .font(mono(13.0))
                .desired_width(f32::INFINITY)
                .desired_rows(rows)
                .margin(Margin::symmetric(8, 6)),
        );
    });
}

pub fn number<N: egui::emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    v: &mut N,
    range: std::ops::RangeInclusive<N>,
    unit: &str,
) {
    field(ui, label, 84.0, |ui| {
        let step = if N::INTEGRAL { 0.2 } else { 0.05 };
        ui.add_sized([84.0, 28.0], egui::DragValue::new(v).range(range).speed(step).suffix(unit.to_owned()));
    });
}

/// Number of rounds, where 0 runs until stopped.
pub fn count(ui: &mut Ui, v: &mut u32) {
    field(ui, tr("次数", "Count"), 84.0, |ui| {
        let widget = egui::DragValue::new(v)
            .range(0..=1_000_000)
            .speed(0.1)
            .custom_formatter(|n, _| if n == 0.0 { tr("不限", "endless").into() } else { format!("{n}") });
        ui.add_sized([84.0, 28.0], widget)
            .on_hover_text(tr("0 表示一直运行，直到点停止", "0 runs until you press Stop"));
    });
}

pub fn family(ui: &mut Ui, v: &mut Family) {
    field(ui, tr("IP 版本", "IP version"), 76.0, |ui| {
        let name = |f| match f {
            Family::Auto => tr("自动", "Auto"),
            Family::V4 => "IPv4",
            Family::V6 => "IPv6",
        };
        egui::ComboBox::from_id_salt("family").width(76.0).selected_text(name(*v)).show_ui(ui, |ui| {
            for f in [Family::Auto, Family::V4, Family::V6] {
                ui.selectable_value(v, f, name(f));
            }
        });
    });
}

/// The start / stop button, lined up with captioned fields. True when clicked.
pub fn run_button(ui: &mut Ui, running: bool, start: &str) -> bool {
    let p = palette(ui);
    field(ui, "", 104.0, |ui| {
        let (text, fill, ink) = if running {
            (tr("停止", "Stop"), Color32::TRANSPARENT, p.bad)
        } else {
            (start, p.accent, Color32::WHITE)
        };
        let edge = Stroke::new(1.0, if running { p.bad } else { p.accent });
        let button =
            Button::new(RichText::new(text).color(ink)).fill(fill).stroke(edge).wrap_mode(egui::TextWrapMode::Extend);
        // Centred by the layout: a bare minimum size would leave the text on the left.
        ui.add_sized([104.0, 28.0], button).clicked()
    })
}

pub fn error(ui: &mut Ui, text: &str) {
    let p = palette(ui);
    Frame::new()
        .fill(p.bad.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, p.bad))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).color(p.bad));
        });
}

pub fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(palette(ui).dim));
}

/// Roughly how wide `text` is in the 16-point figures below; Chinese characters are square.
fn figure_width(text: &str) -> f32 {
    text.chars().map(|c| if c.is_ascii() { 9.8 } else { 16.0 }).sum()
}

/// Figures in a row: caption above, value below.
pub fn figures(ui: &mut Ui, items: &[(&str, String, Option<Color32>)]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        for (label, value, color) in items {
            // Close enough to the text's real width to decide where to wrap.
            let width = figure_width(value).max(label.chars().count() as f32 * 9.0);
            field(ui, label, width, |ui| {
                let color = color.unwrap_or(palette(ui).text);
                ui.add(egui::Label::new(RichText::new(value).font(mono(16.0)).color(color)).extend());
            });
        }
    });
}

pub fn ms(v: Option<f64>) -> String {
    match v {
        None => "—".into(),
        Some(v) if v < 10.0 => format!("{v:.2} ms"),
        Some(v) if v < 100.0 => format!("{v:.1} ms"),
        Some(v) => format!("{v:.0} ms"),
    }
}

pub fn bytes(v: u64) -> String {
    let v = v as f64;
    match v {
        _ if v < 1024.0 => format!("{v} B"),
        _ if v < 1048576.0 => format!("{:.1} KB", v / 1024.0),
        _ if v < 1073741824.0 => format!("{:.1} MB", v / 1048576.0),
        _ => format!("{:.2} GB", v / 1073741824.0),
    }
}

pub fn rate(mbps: f64) -> String {
    if mbps >= 1000.0 { format!("{:.2} Gbit/s", mbps / 1000.0) } else { format!("{mbps:.1} Mbit/s") }
}

fn loss_color(ui: &Ui, s: &Stats) -> Color32 {
    let p = palette(ui);
    match (s.sent, s.received) {
        (0, _) => p.dim,
        (_, 0) => p.bad,
        (a, b) if a == b => p.good,
        _ => p.warn,
    }
}

/// One bar per probe, newest on the right. A missing answer is a full-height red bar,
/// so an outage stands out in the same strip as the latency.
pub fn strip(ui: &mut Ui, values: &[Option<f32>], height: f32, show: impl Fn(f32) -> String) {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4, p.field);
    let (bar, gap) = (5.0, 2.0);
    let fits = ((rect.width() - 8.0) / (bar + gap)) as usize;
    let shown = &values[values.len().saturating_sub(fits)..];
    let top = shown.iter().flatten().copied().fold(0.0f32, f32::max).max(0.001) * 1.15;
    let room = height - 8.0;
    let left = rect.left() + 4.0;
    for (i, v) in shown.iter().enumerate() {
        let x = left + i as f32 * (bar + gap);
        let (h, color) = match v {
            Some(v) => ((v / top * room).max(2.0), p.accent),
            None => (room, p.bad),
        };
        let r = Rect::from_min_max(pos2(x, rect.bottom() - 4.0 - h), pos2(x + bar, rect.bottom() - 4.0));
        painter.rect_filled(r, 1, color);
    }
    if let Some(at) = response.hover_pos() {
        let i = ((at.x - left) / (bar + gap)).max(0.0) as usize;
        if let Some(v) = shown.get(i) {
            response.on_hover_text(v.map_or_else(|| tr("没有回应", "no answer").to_owned(), show));
        }
    }
}

/// The results of probing one target over and over: figures, a bar per probe, and the log.
/// `state` is shown in front of the other figures.
pub fn series(ui: &mut Ui, id: &str, state: Option<(String, Color32)>, s: &Stats, lines: &[String]) {
    card(ui, |ui| {
        let mut items = Vec::new();
        if let Some((text, color)) = state {
            items.push((tr("状态", "State"), text, Some(color)));
        }
        items.extend([
            (tr("丢包", "Loss"), format!("{:.1}%", s.loss_percent()), Some(loss_color(ui, s))),
            (tr("已收 / 已发", "Received / sent"), format!("{} / {}", s.received, s.sent), None),
            (tr("最小", "Min"), ms(s.avg().map(|_| s.min)), None),
            (tr("平均", "Average"), ms(s.avg()), None),
            (tr("最大", "Max"), ms(s.avg().map(|_| s.max)), None),
            (tr("抖动", "Jitter"), ms(s.jitter()), None),
        ]);
        figures(ui, &items);
        let history: Vec<_> = s.history.iter().copied().collect();
        strip(ui, &history, 72.0, |v| ms(Some(v.into())));
    });
    section(ui, tr("输出", "Output"), Some(&|| lines.join("\n")));
    log(ui, id, lines, true);
}

pub struct Column {
    pub title: &'static str,
    /// Share of the table's width.
    pub share: f32,
}

/// A table that only draws the visible rows. `cells` returns text and colour per column.
pub fn table(
    ui: &mut Ui,
    id: &str,
    columns: &[Column],
    rows: usize,
    cells: impl Fn(usize) -> Vec<(String, Option<Color32>)>,
) {
    let p = palette(ui);
    let row_height = 26.0;
    let total: f32 = columns.iter().map(|c| c.share).sum();
    let width = ui.available_width() - 14.0;
    let edges: Vec<(f32, f32)> = columns
        .iter()
        .scan(0.0, |x, c| {
            let w = c.share / total * width;
            *x += w;
            Some((*x - w, w))
        })
        .collect();
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::hover());
    for (c, (x, _)) in columns.iter().zip(&edges) {
        let font = egui::FontId::proportional(12.0);
        ui.painter().text(pos2(head.left() + x + 8.0, head.center().y), Align2::LEFT_CENTER, c.title, font, p.dim);
    }
    ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, p.line));
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical().id_salt(id).auto_shrink([false, true]).show_rows(ui, row_height, rows, |ui, range| {
        for row in range {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::hover());
            if row % 2 == 1 {
                ui.painter().rect_filled(rect, 3, p.field);
            }
            let mut cut = false;
            let texts = cells(row);
            for ((text, color), (x, w)) in texts.iter().zip(&edges) {
                let mut job =
                    egui::text::LayoutJob::simple_singleline(text.clone(), mono(13.0), color.unwrap_or(p.text));
                job.wrap = egui::text::TextWrapping::truncate_at_width(w - 14.0);
                let galley = ui.painter().layout_job(job);
                cut |= galley.elided;
                let y = rect.center().y - galley.size().y / 2.0;
                ui.painter().galley(pos2(rect.left() + x + 8.0, y), galley, p.text);
            }
            if cut {
                let full: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
                response.on_hover_text(full.join("   "));
            }
        }
    });
}

/// Text output with its own scroll area. Laid out line by line, so long logs stay cheap.
/// `follow` keeps the newest line in view.
pub fn log(ui: &mut Ui, id: &str, lines: &[String], follow: bool) {
    const ROW: f32 = 18.0;
    let p = palette(ui);
    Frame::new().fill(p.field).corner_radius(6).inner_margin(Margin::same(10)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.spacing_mut().interact_size.y = ROW; // `horizontal` makes every row exactly this high
        ScrollArea::both().id_salt(id).auto_shrink(false).stick_to_bottom(follow).show_rows(
            ui,
            ROW,
            lines.len(),
            |ui, range| {
                for l in &lines[range] {
                    ui.horizontal(|ui| ui.add(egui::Label::new(RichText::new(l).font(mono(13.0))).extend()));
                }
            },
        );
    });
}

/// A section caption with a copy button on the right.
pub fn section(ui: &mut Ui, title: &str, copy: Option<&dyn Fn() -> String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).color(palette(ui).dim));
        if let Some(copy) = copy {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("复制", "Copy")).clicked() {
                    ui.ctx().copy_text(copy());
                }
            });
        }
    });
}
