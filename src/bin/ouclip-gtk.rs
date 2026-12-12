//! OuClip GTK3 popup - native GTK frontend for OuClip.
//!
//! Build: cargo build --release --bin ouclip-gtk
//! It talks to the running daemon over the same IPC socket as the egui app.
//! Features: searchable history, image thumbnails, pin/tag/delete menu and a
//! StatusNotifier tray icon that can show or hide the window.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use gtk::prelude::*;
use gtk::{
    gdk, gdk_pixbuf, glib, Application, ApplicationWindow, Box as GtkBox, Dialog, Entry, Image,
    Label, ListBox, ListBoxRow, Orientation, Popover, ScrolledWindow, SearchEntry, Separator,
};

use ouclip::ipc::{self, Request};
use ouclip::model::ItemSummary;

#[derive(Clone, Copy)]
enum TrayCommand {
    Toggle,
    Quit,
}

struct GtkTray {
    commands: Arc<Mutex<Vec<TrayCommand>>>,
}

impl ksni::Tray for GtkTray {
    fn id(&self) -> String {
        "org.ouclip.GtkFrontend".into()
    }

    fn title(&self) -> String {
        "OuClip".into()
    }

    fn icon_name(&self) -> String {
        "ouclip-symbolic".into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.commands.lock().unwrap().push(TrayCommand::Toggle);
    }

    fn menu(&self) -> Vec<ksni::menu::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Show / hide OuClip".into(),
                activate: Box::new(|tray: &mut GtkTray| {
                    tray.commands.lock().unwrap().push(TrayCommand::Toggle)
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut GtkTray| {
                    tray.commands.lock().unwrap().push(TrayCommand::Quit)
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn fetch(query: &str) -> Vec<ItemSummary> {
    let request = Request::List {
        query: if query.is_empty() {
            None
        } else {
            Some(query.to_string())
        },
        tag: None,
        pinned: None,
        limit: 200,
        offset: 0,
    };
    match ipc::request(&request) {
        Ok(value) => serde_json::from_value(value).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn ago(ts: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let delta = (now - ts).max(0);
    if delta < 60 {
        format!("{delta}s ago")
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

/// Decode a stored clipboard image into a GTK thumbnail.
fn thumbnail(id: i64, width: u32, height: u32) -> Option<gdk_pixbuf::Pixbuf> {
    let value = ipc::request(&Request::GetImage { id }).ok()?;
    let encoded = value.as_str()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    let thumb = image.thumbnail(width, height).to_rgba8();
    let (w, h) = (thumb.width(), thumb.height());
    let rowstride = (w * 4) as i32;
    let data = glib::Bytes::from_owned(thumb.into_raw());
    Some(gdk_pixbuf::Pixbuf::from_bytes(
        &data,
        gdk_pixbuf::Colorspace::Rgb,
        true,
        8,
        w as i32,
        h as i32,
        rowstride,
    ))
}

struct Popup {
    window: ApplicationWindow,
    search: SearchEntry,
    list: ListBox,
    items: RefCell<Vec<ItemSummary>>,
    status: Label,
    popup_menu: RefCell<Option<Popover>>,
}

impl Popup {
    fn new(application: &Application) -> Rc<Self> {
        let window = ApplicationWindow::builder()
            .application(application)
            .title("OuClip")
            .default_width(640)
            .default_height(580)
            .build();
        window.set_decorated(false);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        window.set_keep_above(true);
        window.set_type_hint(gdk::WindowTypeHint::Utility);
        window.set_position(gtk::WindowPosition::Center);

        let popup = Rc::new(Self {
            window: window.clone(),
            search: SearchEntry::new(),
            list: ListBox::new(),
            items: RefCell::new(Vec::new()),
            status: Label::new(None),
            popup_menu: RefCell::new(None),
        });

        let root = GtkBox::new(Orientation::Vertical, 6);
        root.set_border_width(10);
        let head = GtkBox::new(Orientation::Horizontal, 8);
        let title = Label::new(None);
        title.set_markup("<b>OuClip</b>");
        head.pack_start(&title, false, false, 0);
        popup.search.set_placeholder_text(Some("Search clipboard history"));
        head.pack_start(&popup.search, true, true, 0);
        root.pack_start(&head, false, false, 0);
        root.pack_start(&Separator::new(Orientation::Horizontal), false, false, 0);

        let scroller = ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        popup.list.set_selection_mode(gtk::SelectionMode::Single);
        scroller.add(&popup.list);
        root.pack_start(&scroller, true, true, 0);
        popup.status.style_context().add_class("dim-label");
        popup.status.set_xalign(0.0);
        root.pack_start(&popup.status, false, false, 0);
        window.add(&root);

        popup.search.connect_search_changed({
            let popup = popup.clone();
            move |_| popup.reload()
        });
        popup.list.connect_row_activated({
            let popup = popup.clone();
            move |_, row| popup.copy_row(row.index() as usize)
        });
        popup.list.connect_button_press_event({
            let popup = popup.clone();
            move |list, event| popup.list_press(list, event)
        });
        popup.window.connect_key_press_event({
            let popup = popup.clone();
            move |_, event| popup.key(event)
        });

        // ---- tray icon -------------------------------------------------------
        let commands = Arc::new(Mutex::new(Vec::new()));
        {
            use ksni::blocking::TrayMethods;
            let tray = GtkTray {
                commands: commands.clone(),
            };
            match tray.spawn() {
                Ok(handle) => std::mem::forget(handle), // lives as long as the app
                Err(error) => eprintln!("ouclip-gtk: tray icon unavailable: {error}"),
            }
        }
        {
            let popup = popup.clone();
            glib::timeout_add_local(Duration::from_millis(250), move || {
                let queued: Vec<TrayCommand> = commands.lock().unwrap().drain(..).collect();
                for command in queued {
                    match command {
                        TrayCommand::Toggle => {
                            if popup.window.get_visible() {
                                popup.window.hide();
                            } else {
                                popup.reload();
                                popup.window.show_all();
                                popup.window.present();
                                popup.search.grab_focus();
                            }
                        }
                        TrayCommand::Quit => {
                            // destroying a widget is unsafe in gtk-rs; the app exits right after
                            unsafe { popup.window.destroy() };
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        popup.reload();
        window.show_all();
        popup.search.grab_focus();
        window.present();
        popup
    }

    fn reload(self: &Rc<Self>) {
        for child in self.list.children() {
            self.list.remove(&child);
        }
        let items = fetch(&self.search.text().to_string());
        let mut images = 0;
        for item in &items {
            let row = ListBoxRow::new();
            let line = GtkBox::new(Orientation::Horizontal, 10);
            line.set_border_width(6);
            if item.has_image && images < 24 {
                images += 1;
                let image = Image::new();
                if let Some(pixbuf) = thumbnail(item.id, 64, 48) {
                    image.set_from_pixbuf(Some(&pixbuf));
                }
                line.pack_start(&image, false, false, 0);
            } else {
                let badge = Label::new(Some(item.kind.label()));
                badge.set_width_chars(8);
                badge.set_xalign(0.0);
                badge.style_context().add_class("dim-label");
                line.pack_start(&badge, false, false, 0);
            }
            let preview = Label::new(Some(&item.preview));
            preview.set_hexpand(true);
            preview.set_xalign(0.0);
            preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
            line.pack_start(&preview, true, true, 0);
            let meta = Label::new(Some(&format!(
                "{}{} · {}",
                if item.pinned { "📌 " } else { "" },
                ago(item.updated_at),
                if item.byte_size >= 1024 {
                    format!("{} KB", item.byte_size / 1024)
                } else {
                    format!("{} B", item.byte_size)
                }
            )));
            meta.set_xalign(1.0);
            meta.style_context().add_class("dim-label");
            line.pack_start(&meta, false, false, 0);
            row.add(&line);
            self.list.add(&row);
        }
        self.status.set_text(&format!("{} items", items.len()));
        *self.items.borrow_mut() = items;
        self.list.show_all();
    }

    fn copy_row(&self, index: usize) {
        let id = self.items.borrow().get(index).map(|i| i.id);
        if let Some(id) = id {
            let _ = ipc::request(&Request::Copy { id, paste: false });
            self.window.hide();
        }
    }

    fn list_press(self: &Rc<Self>, list: &ListBox, event: &gdk::EventButton) -> glib::Propagation {
        if event.button() != 3 {
            return glib::Propagation::Proceed;
        }
        let Some(row) = list.row_at_y(event.position().1 as i32) else {
            return glib::Propagation::Proceed;
        };
        self.show_item_menu(row.index() as usize, event.position());
        glib::Propagation::Stop
    }

    fn show_item_menu(self: &Rc<Self>, index: usize, at: (f64, f64)) {
        let Some(item) = self.items.borrow().get(index).cloned() else {
            return;
        };
        let mut actions: Vec<(String, Box<dyn Fn()>)> = Vec::new();
        let id = item.id;
        {
            let popup = self.clone();
            let pinned = item.pinned;
            actions.push((
                if pinned { "Unpin".into() } else { "Pin".into() },
                Box::new(move || {
                    let _ = ipc::request(&Request::Pin { id, pinned: !pinned });
                    popup.reload();
                }),
            ));
        }
        {
            let popup = self.clone();
            actions.push((
                "Add tag…".into(),
                Box::new(move || {
                    popup.ask_tag(id, false);
                }),
            ));
        }
        {
            let popup = self.clone();
            actions.push((
                "Remove tag…".into(),
                Box::new(move || {
                    popup.ask_tag(id, true);
                }),
            ));
        }
        {
            let popup = self.clone();
            actions.push((
                "Delete".into(),
                Box::new(move || {
                    let _ = ipc::request(&Request::Delete { ids: vec![id] });
                    popup.reload();
                }),
            ));
        }

        let popover = Popover::new(Some(&self.list));
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_pointing_to(&gdk::Rectangle::new(at.0 as i32, at.1 as i32, 1, 1));
        let content = GtkBox::new(Orientation::Vertical, 2);
        content.set_border_width(6);
        for (label, action) in actions {
            let button = gtk::Button::with_label(&label);
            button.set_relief(gtk::ReliefStyle::None);
            if let Some(child) = button.child() {
                if let Some(text) = child.downcast_ref::<Label>() {
                    text.set_xalign(0.0);
                }
            }
            let pop = popover.clone();
            button.connect_clicked(move |_| {
                pop.popdown();
                action();
            });
            content.add(&button);
        }
        popover.add(&content);
        popover.show_all();
        *self.popup_menu.borrow_mut() = Some(popover.clone());
        popover.popup();
    }

    fn ask_tag(self: &Rc<Self>, id: i64, remove: bool) {
        let dialog = Dialog::new();
        dialog.set_title(if remove { "Remove tag" } else { "Add tag" });
        dialog.set_transient_for(Some(&self.window));
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        dialog.add_button("OK", gtk::ResponseType::Ok);
        dialog.set_default_response(gtk::ResponseType::Ok);
        let entry = Entry::new();
        entry.set_activates_default(true);
        dialog.content_area().pack_start(&entry, false, false, 0);
        dialog.show_all();
        if dialog.run() == gtk::ResponseType::Ok {
            let tag = entry.text().to_string();
            let tag = tag.trim();
            if !tag.is_empty() {
                let _ = ipc::request(&Request::Tag {
                    id,
                    tags: vec![tag.to_string()],
                    remove,
                });
                self.reload();
            }
        }
        dialog.close();
    }

    fn key(self: &Rc<Self>, event: &gdk::EventKey) -> glib::Propagation {
        use gdk::keys::constants as k;
        match event.keyval() {
            k::Escape => {
                self.window.hide();
                glib::Propagation::Stop
            }
            k::Delete => {
                if let Some(row) = self.list.selected_row() {
                    if let Some(id) = self.items.borrow().get(row.index() as usize).map(|i| i.id) {
                        let _ = ipc::request(&Request::Delete { ids: vec![id] });
                        self.reload();
                    }
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }
}

thread_local! {
    static POPUP: RefCell<Option<Rc<Popup>>> = const { RefCell::new(None) };
}

fn main() -> glib::ExitCode {
    let _ = ipc::ensure_daemon();
    let application = Application::builder()
        .application_id("org.ouclip.GtkFrontend")
        .build();
    application.connect_activate(|application| {
        // GtkApplication is single-instance: a second launch (e.g. from the
        // tray) activates this process, so show the existing window instead
        // of creating another one.
        POPUP.with(|slot| {
            let mut slot = slot.borrow_mut();
            match slot.as_ref() {
                Some(popup) => {
                    popup.window.show_all();
                    popup.window.present();
                    popup.search.grab_focus();
                }
                None => *slot = Some(Popup::new(application)),
            }
        });
    });
    application.run()
}
