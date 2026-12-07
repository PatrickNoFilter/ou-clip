//! The popup picker, drawn with egui.
//!
//! Two variants share one app:
//! * `ouclip popup` - full history window.
//! * `ouclip popup --quick` - compact window for the `Super+V` menu.
//!
//! The GUI is a pure IPC client. It never touches the X11 clipboard itself;
//! the daemon does that, which also means the selection stays served after
//! the popup exits.

use crate::config::Config;
use crate::ipc::{Client, Request};
use crate::model::ItemSummary;
use crate::theme::{self, Theme};
use crate::util::{format_ago, human_size, now_secs};
use anyhow::Result;
use base64::Engine;
use egui::{Align, Color32, Key, Layout, RichText, Sense, TextureHandle, TextureOptions};
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Open the popup. Blocks until the window is closed.
pub fn run(quick: bool) -> Result<()> {
    let config = Config::load();
    let theme = theme::resolve(&config.ui);
    let size = if quick {
        [config.ui.popup_width, config.ui.popup_height.min(420.0)]
    } else {
        [config.ui.popup_width, config.ui.popup_height]
    };

    let viewport = egui::ViewportBuilder::default()
        .with_inner_size(size)
        .with_min_inner_size([340.0, 220.0])
        .with_resizable(true)
        .with_always_on_top();

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "OuClip",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, quick, config, theme)))),
    )
    .map_err(|error| anyhow::anyhow!("cannot open the popup: {error}"))
}

/// Mouse pointer position in physical pixels (X11 via xdotool).
fn pointer_position() -> Option<(f32, f32)> {
    let output = std::process::Command::new("xdotool")
        .args(["getmouselocation", "--shell"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut x = None;
    let mut y = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("X=") {
            x = value.trim().parse::<f32>().ok();
        } else if let Some(value) = line.strip_prefix("Y=") {
            y = value.trim().parse::<f32>().ok();
        }
    }
    Some((x?, y?))
}

/// Where to put the popup: at the pointer, flipped above it and clamped to the
/// screen when there is not enough room below. Runs after the window exists so
/// the real DPI scale and window size are known.
fn popup_position(ctx: &egui::Context, config: &Config) -> Option<egui::Pos2> {
    let (pointer_x, pointer_y) = pointer_position()?;
    let scale = ctx.pixels_per_point();
    let pointer = egui::pos2(pointer_x / scale, pointer_y / scale);
    let (monitor, outer) = ctx.input(|input| {
        let viewport = input.viewport();
        (
            viewport.monitor_size.unwrap_or(egui::vec2(1920.0, 1080.0)),
            viewport.outer_rect.map(|rect| rect.size()),
        )
    });
    // The outer rect includes the WM title bar and borders.
    let size = outer.unwrap_or_else(|| {
        egui::vec2(
            config.ui.popup_width + 4.0,
            config.ui.popup_height.min(420.0) + 34.0,
        )
    });
    let margin = 8.0;
    let panel = 40.0;

    let mut x = pointer.x - size.x * 0.5;
    let mut y = pointer.y - 16.0;
    if y + size.y > monitor.y - margin {
        y = pointer.y - size.y - 16.0;
    }
    let max_x = (monitor.x - size.x - margin).max(margin);
    let min_y = panel;
    let max_y = (monitor.y - size.y - margin).max(min_y);
    x = x.clamp(margin, max_x);
    y = y.clamp(min_y, max_y);
    log::debug!(
        "popup position: pointer={pointer:?} monitor={monitor:?} size={size:?} -> ({x}, {y})"
    );
    Some(egui::pos2(x, y))
}

enum Action {
    Activate(i64, bool),
    Pin(i64, bool),
    Delete(i64),
}

struct App {
    config: Config,
    theme: Theme,
    quick: bool,
    client: Option<Client>,
    query: String,
    last_query: String,
    items: Vec<ItemSummary>,
    selected: usize,
    pinned_filter: Option<bool>,
    textures: HashMap<i64, Option<TextureHandle>>,
    error: Option<String>,
    status: Option<String>,
    last_refresh: Instant,
    needs_refresh: bool,
    focused_once: bool,
    search_focused_once: bool,
    scroll_to_selected: bool,
    position_pending: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, quick: bool, config: Config, theme: Theme) -> Self {
        theme::apply(&cc.egui_ctx, &theme);
        let position_pending = config.ui.popup_at_cursor;
        let mut app = Self {
            config,
            theme,
            quick,
            client: None,
            query: String::new(),
            last_query: String::from("\u{0}"),
            items: Vec::new(),
            selected: 0,
            pinned_filter: None,
            textures: HashMap::new(),
            error: None,
            status: None,
            last_refresh: Instant::now() - Duration::from_secs(10),
            needs_refresh: true,
            focused_once: false,
            search_focused_once: false,
            scroll_to_selected: false,
            position_pending,
        };
        app.refresh();
        app
    }

    fn request(&mut self, request: &Request) -> Result<Value> {
        if self.client.is_none() {
            self.client = Some(Client::connect()?);
        }
        let first = self.client.as_mut().expect("client").request(request);
        match first {
            Ok(value) => Ok(value),
            Err(_) => {
                // The daemon may have restarted; reconnect once.
                self.client = None;
                let mut client = Client::connect()?;
                let value = client.request(request)?;
                self.client = Some(client);
                Ok(value)
            }
        }
    }

    fn refresh(&mut self) {
        let limit = if self.quick {
            self.config.ui.quick_limit
        } else {
            200
        };
        let query = {
            let trimmed = self.query.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
        let request = Request::List {
            query,
            tag: None,
            pinned: self.pinned_filter,
            limit,
            offset: 0,
        };
        match self.request(&request) {
            Ok(value) => {
                self.items = serde_json::from_value(value).unwrap_or_default();
                if self.query != self.last_query {
                    self.selected = 0;
                }
                self.selected = self.selected.min(self.items.len().saturating_sub(1));
                self.error = None;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        self.last_query = self.query.clone();
        self.last_refresh = Instant::now();
        self.needs_refresh = false;
    }

    fn activate(&mut self, index: usize, paste: bool, ctx: &egui::Context) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        match self.request(&Request::Copy { id: item.id, paste }) {
            Ok(_) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn delete(&mut self, index: usize) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        match self.request(&Request::Delete { ids: vec![item.id] }) {
            Ok(_) => {
                self.status = Some(format!("Deleted #{}", item.id));
                self.needs_refresh = true;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn set_pin(&mut self, index: usize, pinned: bool) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        match self.request(&Request::Pin {
            id: item.id,
            pinned,
        }) {
            Ok(_) => {
                self.status = Some(if pinned {
                    format!("Pinned #{}", item.id)
                } else {
                    format!("Unpinned #{}", item.id)
                });
                self.needs_refresh = true;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn toggle_pin(&mut self, index: usize) {
        let pinned = self
            .items
            .get(index)
            .map(|item| item.pinned)
            .unwrap_or(false);
        self.set_pin(index, !pinned);
    }

    fn ensure_texture(&mut self, ctx: &egui::Context, id: i64) {
        if self.textures.contains_key(&id) {
            return;
        }
        let texture = (|| -> Option<TextureHandle> {
            let value = self.request(&Request::GetImage { id }).ok()?;
            let encoded = value.as_str()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .ok()?;
            let image = image::load_from_memory(&bytes).ok()?;
            let thumb = image.thumbnail(128, 96).to_rgba8();
            let size = [thumb.width() as usize, thumb.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
            Some(ctx.load_texture(format!("ouclip-image-{id}"), color, TextureOptions::LINEAR))
        })();
        self.textures.insert(id, texture);
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let (up, down, enter, escape, delete, pin, shift) = ctx.input(|input| {
            (
                input.key_pressed(Key::ArrowUp),
                input.key_pressed(Key::ArrowDown),
                input.key_pressed(Key::Enter),
                input.key_pressed(Key::Escape),
                input.key_pressed(Key::Delete),
                input.key_pressed(Key::P) && input.modifiers.command,
                input.modifiers.shift,
            )
        });
        if escape {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.items.is_empty() {
            if up {
                self.selected = self.selected.saturating_sub(1);
                self.scroll_to_selected = true;
            }
            if down {
                self.selected = (self.selected + 1).min(self.items.len() - 1);
                self.scroll_to_selected = true;
            }
            if enter {
                // Enter pastes into the previous window; Shift+Enter only copies.
                self.activate(self.selected, !shift, ctx);
            }
            if delete {
                self.delete(self.selected);
            }
            if pin {
                self.toggle_pin(self.selected);
            }
        }
    }

    fn draw_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        index: usize,
        item: &ItemSummary,
    ) -> Option<Action> {
        let mut action = None;
        let selected = index == self.selected;
        let fill = if selected {
            self.theme.accent.gamma_multiply(0.22)
        } else if index.is_multiple_of(2) {
            self.theme
                .card()
                .gamma_multiply(if self.theme.dark { 0.55 } else { 0.75 })
        } else {
            Color32::TRANSPARENT
        };

        if item.has_image {
            self.ensure_texture(ctx, item.id);
        }

        let frame = egui::Frame::none()
            .fill(fill)
            .rounding(egui::Rounding::same(8.0))
            .inner_margin(egui::Margin::symmetric(10.0, 7.0));

        let inner = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let badge_color = match item.kind {
                    crate::model::ItemKind::Text => self.theme.dim(),
                    crate::model::ItemKind::Html => self.theme.accent,
                    crate::model::ItemKind::Image => Color32::from_rgb(76, 175, 120),
                    crate::model::ItemKind::Files => Color32::from_rgb(230, 160, 60),
                };
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if item.pinned {
                            ui.label(
                                RichText::new("★")
                                    .color(Color32::from_rgb(240, 180, 60))
                                    .size(13.0),
                            );
                        }
                        ui.label(RichText::new("●").color(badge_color).size(8.0));
                        ui.label(
                            RichText::new(&item.preview)
                                .size(14.0)
                                .color(self.theme.text()),
                        );
                    });
                    let mut meta = format!(
                        "{} · {} · {}",
                        format_ago(item.updated_at, now_secs()),
                        human_size(item.byte_size.max(0) as u64),
                        item.kind.label()
                    );
                    if !item.tags.is_empty() {
                        meta.push_str(" · ");
                        meta.push_str(&item.tags.join(", "));
                    }
                    ui.label(RichText::new(meta).size(11.5).color(self.theme.dim()));
                });
                if let Some(Some(texture)) = self.textures.get(&item.id) {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.image((texture.id(), texture.size_vec2()));
                    });
                }
            });
        });

        let response = inner.response.interact(Sense::click());
        if response.clicked() {
            self.selected = index;
        }
        if index == self.selected && self.scroll_to_selected {
            ui.scroll_to_rect(response.rect, Some(egui::Align::Center));
            self.scroll_to_selected = false;
        }
        if response.double_clicked() {
            action = Some(Action::Activate(item.id, true));
        }
        response.context_menu(|ui| {
            if ui.button("Paste").clicked() {
                action = Some(Action::Activate(item.id, true));
                ui.close_menu();
            }
            if ui.button("Copy only").clicked() {
                action = Some(Action::Activate(item.id, false));
                ui.close_menu();
            }
            if ui
                .button(if item.pinned { "Unpin" } else { "Pin" })
                .clicked()
            {
                action = Some(Action::Pin(item.id, !item.pinned));
                ui.close_menu();
            }
            if ui.button("Delete").clicked() {
                action = Some(Action::Delete(item.id));
                ui.close_menu();
            }
        });
        action
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.focused_once {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.focused_once = true;
        }
        if self.position_pending {
            self.position_pending = false;
            if let Some(position) = popup_position(ctx, &self.config) {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
            }
        }
        if self.needs_refresh
            || self.query != self.last_query
            || self.last_refresh.elapsed() > Duration::from_secs(2)
        {
            self.refresh();
        }

        self.handle_keys(ctx);

        egui::TopBottomPanel::top("search")
            .frame(
                egui::Frame::none()
                    .fill(self.theme.background())
                    .inner_margin(egui::Margin::symmetric(12.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("🔎").size(15.0));
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search clipboard history")
                            .desired_width(f32::INFINITY)
                            .frame(false)
                            .text_color(self.theme.text()),
                    );
                    if !self.search_focused_once {
                        response.request_focus();
                        self.search_focused_once = true;
                    }
                });
                if !self.quick {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (label, value) in [("All", None), ("Pinned", Some(true))] {
                            let active = self.pinned_filter == value;
                            if ui
                                .selectable_label(active, RichText::new(label).size(12.0))
                                .clicked()
                            {
                                self.pinned_filter = value;
                                self.needs_refresh = true;
                            }
                        }
                        if let Some(status) = &self.status {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(status).size(11.0).color(self.theme.dim()));
                            });
                        }
                    });
                }
            });

        if !self.quick {
            egui::TopBottomPanel::bottom("hints")
                .frame(
                    egui::Frame::none()
                        .fill(self.theme.background())
                        .inner_margin(egui::Margin::symmetric(12.0, 8.0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} entries", self.items.len()))
                                .size(11.0)
                                .color(self.theme.dim()),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("Enter paste · Shift+Enter copy · Del delete · Ctrl+P pin · Esc close")
                                    .size(11.0)
                                    .color(self.theme.dim()),
                            );
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(self.theme.background())
                    .inner_margin(egui::Margin::symmetric(8.0, 4.0)),
            )
            .show(ctx, |ui| {
                if let Some(error) = &self.error {
                    ui.label(
                        RichText::new(format!("⚠ {error}"))
                            .size(12.0)
                            .color(Color32::from_rgb(220, 90, 80)),
                    );
                    ui.add_space(4.0);
                }

                if self.items.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(40.0);
                        ui.label(
                            RichText::new(if self.query.trim().is_empty() {
                                "Nothing copied yet"
                            } else {
                                "No matching entries"
                            })
                            .size(15.0)
                            .color(self.theme.dim()),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Copy something and it will show up here.")
                                .size(12.0)
                                .color(self.theme.dim()),
                        );
                    });
                    return;
                }

                let items = self.items.clone();
                let mut action = None;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (index, item) in items.iter().enumerate() {
                            if let Some(row_action) = self.draw_row(ui, ctx, index, item) {
                                action = Some(row_action);
                            }
                            ui.add_space(2.0);
                        }
                    });

                match action {
                    Some(Action::Activate(id, paste)) => {
                        if let Some(index) = self.items.iter().position(|item| item.id == id) {
                            self.activate(index, paste, ctx);
                        }
                    }
                    Some(Action::Pin(id, pinned)) => {
                        if let Some(index) = self.items.iter().position(|item| item.id == id) {
                            self.set_pin(index, pinned);
                        }
                    }
                    Some(Action::Delete(id)) => {
                        if let Some(index) = self.items.iter().position(|item| item.id == id) {
                            self.delete(index);
                        }
                    }
                    None => {}
                }
            });
    }
}
