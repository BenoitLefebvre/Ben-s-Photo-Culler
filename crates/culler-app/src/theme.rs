//! Colors, text sizes and spacing.
//!
//! Every gray has equal red, green and blue, so that nothing near a photo tints
//! how its color is judged. The only color of the interface itself is `ACCENT`.
//! The window is tagged Display P3, so these are Display P3 values.

use culler_xmp::Label;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals, vec2,
};

/// Behind the photos.
pub const GRID: Color32 = Color32::from_gray(0x24);
/// The side panels and bars.
pub const PANEL: Color32 = Color32::from_gray(0x2c);
/// Lines between panels.
pub const LINE: Color32 = Color32::from_gray(0x1a);
/// Where a photo will appear.
pub const PLACEHOLDER: Color32 = Color32::from_gray(0x2e);
/// Behind a selected photo or folder.
pub const SELECTED: Color32 = Color32::from_gray(0x40);
pub const HOVERED: Color32 = Color32::from_gray(0x33);
pub const TEXT: Color32 = Color32::from_gray(0xdc);
/// Less important text. At least 4.5 to 1 on every gray above.
pub const WEAK_TEXT: Color32 = Color32::from_gray(0xb4);
/// What cannot be used now, such as a folder on a drive that is not connected.
pub const DIMMED: Color32 = Color32::from_gray(0x94);
/// Marks that show what could be there, such as empty stars.
pub const FAINT: Color32 = Color32::from_gray(0x84);
/// Selection and focus. Far from all five label colors.
pub const ACCENT: Color32 = Color32::from_rgb(0x5c, 0xcb, 0xd8);
/// The icon of a folder that is not there, seen on a selected row too.
pub const GONE: Color32 = Color32::from_gray(0x6c);
/// The X over it.
pub const MISSING: Color32 = Color32::from_rgb(0xff, 0x5c, 0x52);

/// What has to be solved, or may do harm.
pub const WARNING: Color32 = MISSING;

/// Marks on what is pure white, pure black, and where the camera focused. They
/// have to be seen on any photo.
pub const PURE_WHITE: Color32 = Color32::from_rgb(0xff, 0x46, 0x3c);
pub const PURE_BLACK: Color32 = Color32::from_rgb(0x3c, 0x7d, 0xff);
pub const FOCUS: Color32 = Color32::from_rgb(0x8c, 0xff, 0x5a);

pub const SMALL: f32 = 11.5;
pub const BODY: f32 = 13.0;

pub fn small() -> FontId {
    FontId::proportional(SMALL)
}

pub fn body() -> FontId {
    FontId::proportional(BODY)
}

/// The color of a label; gray for one that the app does not know.
pub fn label_color(label: &Label) -> Color32 {
    match label {
        Label::Red => Color32::from_rgb(0xd9, 0x44, 0x3f),
        Label::Yellow => Color32::from_rgb(0xe3, 0xc1, 0x2b),
        Label::Green => Color32::from_rgb(0x3f, 0x9e, 0x4d),
        Label::Blue => Color32::from_rgb(0x3e, 0x78, 0xdc),
        Label::Purple => Color32::from_rgb(0x9a, 0x5b, 0xdc),
        Label::Other(_) => Color32::from_gray(0x9c),
    }
}

/// The name of a label as shown and as used by the filter.
pub fn label_name(label: &Label) -> &str {
    match label {
        Label::Red => "Red",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
        Label::Other(name) => name,
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, SMALL),
            (TextStyle::Body, BODY),
            (TextStyle::Button, BODY),
            (TextStyle::Heading, 16.0),
        ]
        .map(|(name, size)| (name, FontId::proportional(size)))
        .into();
        let monospace = FontId::new(BODY, FontFamily::Monospace);
        style.text_styles.insert(TextStyle::Monospace, monospace);

        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(8.0, 6.0);
        spacing.button_padding = vec2(8.0, 3.0);
        spacing.interact_size = vec2(24.0, 22.0);
        spacing.slider_width = 110.0;
        spacing.slider_rail_height = 3.0;
        spacing.tooltip_width = 360.0;
        spacing.scroll = egui::style::ScrollStyle::solid();
        spacing.scroll.bar_width = 8.0;
        spacing.scroll.bar_outer_margin = 2.0;
        style.interaction.tooltip_delay = 0.4;
        style.interaction.selectable_labels = false;
        style.animation_time = 0.08;
        visuals(&mut style.visuals);
    });
}

fn visuals(visuals: &mut Visuals) {
    *visuals = Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, Color32::from_gray(0x4a));
    visuals.extreme_bg_color = LINE;
    visuals.faint_bg_color = HOVERED;
    visuals.weak_text_color = Some(WEAK_TEXT);
    visuals.warn_fg_color = TEXT;
    visuals.error_fg_color = TEXT;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = Color32::from_gray(0x55);
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.slider_trailing_fill = false;
    let radius = CornerRadius::same(3);
    let widgets = &mut visuals.widgets;
    for (widget, fill, line, text) in [
        (&mut widgets.noninteractive, PANEL, LINE, TEXT),
        (
            &mut widgets.inactive,
            Color32::from_gray(0x3a),
            Color32::TRANSPARENT,
            TEXT,
        ),
        (
            &mut widgets.hovered,
            Color32::from_gray(0x46),
            Color32::TRANSPARENT,
            Color32::WHITE,
        ),
        (
            &mut widgets.active,
            Color32::from_gray(0x52),
            Color32::TRANSPARENT,
            Color32::WHITE,
        ),
        (
            &mut widgets.open,
            Color32::from_gray(0x46),
            Color32::TRANSPARENT,
            Color32::WHITE,
        ),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, line);
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = radius;
        widget.expansion = 0.0;
    }
    // Checkboxes and the handles of sliders have to stand out.
    widgets.inactive.bg_fill = Color32::from_gray(0x6a);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f32 {
        let [r, g, b, _] = egui::Rgba::from(color).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
        (a / b).max(b / a)
    }

    #[test]
    fn text_is_readable_on_every_gray() {
        for background in [GRID, PANEL, LINE, PLACEHOLDER, SELECTED, HOVERED] {
            for text in [TEXT, WEAK_TEXT] {
                let contrast = contrast(text, background);
                assert!(contrast >= 4.5, "{text:?} on {background:?}: {contrast}");
            }
        }
        // Large shapes need less than text.
        for background in [PANEL, HOVERED, SELECTED] {
            assert!(contrast(MISSING, background) >= 3.0);
        }
        let widgets = Visuals::dark();
        let mut themed = widgets;
        visuals(&mut themed);
        let widgets = themed.widgets;
        for widget in [widgets.inactive, widgets.hovered, widgets.active] {
            assert!(contrast(widget.fg_stroke.color, widget.weak_bg_fill) >= 4.5);
        }
    }

    #[test]
    fn grays_are_neutral() {
        for gray in [GRID, PANEL, LINE, PLACEHOLDER, SELECTED, HOVERED] {
            assert!(gray.r() == gray.g() && gray.g() == gray.b());
        }
    }
}
