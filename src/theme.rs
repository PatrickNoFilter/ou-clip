//! Theme integration with OU Desktop.
//!
//! OU Desktop stores its look in `~/.config/ou-desktop/config.json`. We read
//! the day/night mode and accent so the clipboard popup feels native; when
//! that file is missing we simply pick a sensible light/dark palette.

use crate::config::{ThemeMode, UiConfig};
use egui::{Color32, Context, FontFamily, FontId, TextStyle};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color32,
}

impl Theme {
    pub fn background(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(22, 25, 30)
        } else {
            Color32::from_rgb(248, 250, 252)
        }
    }

    pub fn card(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(32, 36, 43)
        } else {
            Color32::from_rgb(255, 255, 255)
        }
    }

    pub fn text(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(228, 233, 239)
        } else {
            Color32::from_rgb(24, 38, 52)
        }
    }

    pub fn dim(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(145, 155, 168)
        } else {
            Color32::from_rgb(96, 112, 128)
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct OuDesktopConfig {
    #[serde(default)]
    appearance: OuAppearance,
}

#[derive(Debug, Deserialize, Default)]
struct OuAppearance {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    accent: String,
    #[serde(default)]
    night_start: String,
    #[serde(default)]
    night_end: String,
}

pub fn ou_desktop_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ou-desktop")
        .join("config.json")
}

fn read_ou_desktop() -> Option<OuDesktopConfig> {
    let text = std::fs::read_to_string(ou_desktop_config_path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// Resolve the theme from ouclip's settings and (optionally) OU Desktop's.
pub fn resolve(ui: &UiConfig) -> Theme {
    let ou = if ui.respect_ou_desktop {
        read_ou_desktop()
    } else {
        None
    };
    let dark = match ui.theme {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::Auto => match ou.as_ref().map(|config| config.appearance.mode.as_str()) {
            Some("night") => true,
            Some("schedule") => {
                let appearance = &ou.as_ref().unwrap().appearance;
                is_night(
                    &appearance.night_start,
                    &appearance.night_end,
                    local_minutes(),
                )
            }
            _ => false,
        },
    };

    let accent = ou
        .as_ref()
        .and_then(|config| parse_hex(&config.appearance.accent))
        .unwrap_or_else(|| {
            if dark {
                Color32::from_rgb(90, 142, 213)
            } else {
                Color32::from_rgb(18, 102, 184)
            }
        });

    Theme { dark, accent }
}

/// Apply the palette and a few layout tweaks to an egui context.
pub fn apply(ctx: &Context, theme: &Theme) {
    let mut visuals = if theme.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = theme.background();
    visuals.window_fill = theme.background();
    visuals.extreme_bg_color = theme.card();
    visuals.faint_bg_color = theme.card();
    visuals.override_text_color = Some(theme.text());
    visuals.selection.bg_fill = theme.accent.gamma_multiply(0.45);
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, theme.accent);
    visuals.widgets.hovered.bg_fill = theme.accent.gamma_multiply(0.18);
    visuals.widgets.active.bg_fill = theme.accent.gamma_multiply(0.30);
    visuals.hyperlink_color = theme.accent;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.scroll.bar_width = 8.0;
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
        (
            TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(11.5, FontFamily::Proportional),
        ),
    ]
    .into();
    ctx.set_style(style);
}

pub fn parse_hex(value: &str) -> Option<Color32> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

/// Local wall clock as minutes since midnight.
fn local_minutes() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::localtime_r(&now, &mut tm) };
    if result.is_null() {
        return 0;
    }
    (tm.tm_hour.max(0) as u32) * 60 + tm.tm_min.max(0) as u32
}

fn parse_clock(value: &str) -> Option<u32> {
    let (hours, minutes) = value.split_once(':')?;
    let hours: u32 = hours.trim().parse().ok()?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

fn is_night(start: &str, end: &str, now: u32) -> bool {
    let (Some(start), Some(end)) = (parse_clock(start), parse_clock(end)) else {
        return false;
    };
    if start == end {
        return false;
    }
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colours() {
        assert_eq!(
            parse_hex("#1266b8"),
            Some(Color32::from_rgb(0x12, 0x66, 0xb8))
        );
        assert_eq!(
            parse_hex("ff8a1f"),
            Some(Color32::from_rgb(0xff, 0x8a, 0x1f))
        );
        assert_eq!(parse_hex(""), None);
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
    }

    #[test]
    fn night_window_handles_midnight() {
        // 19:00 -> 06:00
        assert!(is_night("19:00", "06:00", 20 * 60));
        assert!(is_night("19:00", "06:00", 2 * 60));
        assert!(!is_night("19:00", "06:00", 12 * 60));
        // Daytime window.
        assert!(is_night("08:00", "18:00", 9 * 60));
        assert!(!is_night("08:00", "18:00", 19 * 60));
        // Invalid input is never night.
        assert!(!is_night("", "", 0));
    }

    #[test]
    fn explicit_theme_wins_without_ou_desktop() {
        let dark = UiConfig {
            respect_ou_desktop: false,
            theme: ThemeMode::Dark,
            ..Default::default()
        };
        assert!(resolve(&dark).dark);
        let light = UiConfig {
            respect_ou_desktop: false,
            theme: ThemeMode::Light,
            ..Default::default()
        };
        assert!(!resolve(&light).dark);
    }
}
