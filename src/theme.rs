//! Fonts and colours.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, vec2,
};
use std::sync::Arc;

pub struct Palette {
    pub nav: Color32,
    pub page: Color32,
    pub card: Color32,
    pub field: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const DARK: Palette = Palette {
    nav: Color32::from_rgb(0x12, 0x16, 0x1c),
    page: Color32::from_rgb(0x18, 0x1d, 0x25),
    card: Color32::from_rgb(0x20, 0x27, 0x31),
    field: Color32::from_rgb(0x14, 0x19, 0x20),
    line: Color32::from_rgb(0x35, 0x3f, 0x4d),
    text: Color32::from_rgb(0xe3, 0xe8, 0xee),
    dim: Color32::from_rgb(0x97, 0xa3, 0xb2),
    accent: Color32::from_rgb(0x2f, 0x6f, 0xde),
    accent_soft: Color32::from_rgb(0x25, 0x37, 0x57),
    good: Color32::from_rgb(0x4c, 0xc3, 0x8a),
    warn: Color32::from_rgb(0xe5, 0xa9, 0x3c),
    bad: Color32::from_rgb(0xf0, 0x6a, 0x62),
};

const LIGHT: Palette = Palette {
    nav: Color32::from_rgb(0xe6, 0xea, 0xf0),
    page: Color32::from_rgb(0xf5, 0xf7, 0xfa),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    field: Color32::from_rgb(0xf5, 0xf7, 0xfa),
    line: Color32::from_rgb(0xcb, 0xd3, 0xde),
    text: Color32::from_rgb(0x1c, 0x24, 0x2e),
    dim: Color32::from_rgb(0x58, 0x65, 0x75),
    accent: Color32::from_rgb(0x1f, 0x5f, 0xd0),
    accent_soft: Color32::from_rgb(0xd3, 0xe1, 0xfa),
    good: Color32::from_rgb(0x14, 0x80, 0x4c),
    warn: Color32::from_rgb(0x9a, 0x62, 0x00),
    bad: Color32::from_rgb(0xc5, 0x30, 0x2b),
};

pub fn palette(ui: &egui::Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let cjk = FontData::from_static(include_bytes!("../assets/NotoSansSC-Subset.otf"));
    fonts.font_data.insert("cjk".into(), Arc::new(cjk));
    // Noto first for running text; after Hack where columns must line up.
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "cjk".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(1, "cjk".into());
    ctx.set_fonts(fonts);

    for (theme, p) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles = [
                (TextStyle::Small, FontId::proportional(12.0)),
                (TextStyle::Body, FontId::proportional(14.0)),
                (TextStyle::Button, FontId::proportional(14.0)),
                (TextStyle::Monospace, mono(13.0)),
                (TextStyle::Heading, FontId::proportional(20.0)),
            ]
            .into();
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(10.0, 4.0);
            s.spacing.interact_size.y = 28.0;
            s.spacing.menu_margin = Margin::same(6);

            let v = &mut s.visuals;
            v.panel_fill = p.page;
            v.window_fill = p.card;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.extreme_bg_color = p.field;
            v.text_edit_bg_color = Some(p.field);
            v.faint_bg_color = p.field;
            v.selection.bg_fill = p.accent_soft;
            v.selection.stroke = Stroke::new(1.0, p.text); // also the ink of selected buttons
            v.hyperlink_color = p.accent;
            v.weak_text_color = Some(p.dim);
            let w = &mut v.widgets;
            for state in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                state.corner_radius = CornerRadius::same(5);
                state.fg_stroke = Stroke::new(1.0, p.text);
                state.bg_stroke = Stroke::new(1.0, p.line);
                state.bg_fill = p.field;
                state.weak_bg_fill = p.field;
                state.expansion = 0.0;
            }
            for state in [&mut w.hovered, &mut w.active, &mut w.open] {
                state.bg_stroke = Stroke::new(1.0, p.accent);
                state.weak_bg_fill = p.accent_soft;
            }
        });
    }
}
