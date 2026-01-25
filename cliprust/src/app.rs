use std::path::PathBuf;
use std::sync::{mpsc::Receiver, Arc, Mutex};

use arboard::Clipboard;
use chrono::{DateTime, Utc};
use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::db::Db;
use crate::models::{Clip, Settings};
use crate::AppEvent;

pub struct ClipboardApp {
    db: Db,
    settings: Arc<Mutex<Settings>>,
    settings_path: PathBuf,
    receiver: Receiver<AppEvent>,
    clips: Vec<Clip>,
    search: String,
    total_count: usize,
    filtered_count: usize,
    refresh_needed: bool,
    clipboard: Option<Clipboard>,
    tray_icon: Option<TrayIcon>,
    tray_menu_ids: Option<TrayMenuIds>,
    tray_failed: bool,
    hotkey_manager: Option<GlobalHotKeyManager>,
    hotkey_id: Option<u32>,
    hotkey_failed: bool,
    window_visible: bool,
    pending_visibility: Option<bool>,
    clear_confirm: bool,
    show_settings: bool,
    quitting: bool,
    error: Option<String>,
}

struct TrayMenuIds {
    toggle: MenuId,
    quit: MenuId,
}

enum ClipAction {
    Copy(String),
    Delete(i64),
    TogglePin(i64, bool),
}

impl ClipboardApp {
    pub fn new(
        db: Db,
        settings: Arc<Mutex<Settings>>,
        settings_path: PathBuf,
        receiver: Receiver<AppEvent>,
    ) -> Self {
        let initial_settings = settings
            .lock()
            .map(|settings| settings.clone())
            .unwrap_or_default();
        let start_hidden = initial_settings.start_minimized;

        let mut app = Self {
            db,
            settings,
            settings_path,
            receiver,
            clips: Vec::new(),
            search: String::new(),
            total_count: 0,
            filtered_count: 0,
            refresh_needed: true,
            clipboard: None,
            tray_icon: None,
            tray_menu_ids: None,
            tray_failed: false,
            hotkey_manager: None,
            hotkey_id: None,
            hotkey_failed: false,
            window_visible: !start_hidden,
            pending_visibility: if start_hidden { Some(false) } else { None },
            clear_confirm: false,
            show_settings: false,
            quitting: false,
            error: None,
        };

        app.refresh_clips();
        app
    }

    fn refresh_clips(&mut self) {
        let search = self.current_search();
        match self.db.list_clips(search) {
            Ok(clips) => {
                self.filtered_count = clips.len();
                self.clips = clips;
            }
            Err(err) => self.error = Some(err.to_string()),
        }

        self.total_count = self.db.count(None).unwrap_or(self.filtered_count);
    }

    fn current_search(&self) -> Option<&str> {
        let trimmed = self.search.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    fn copy_to_clipboard(&mut self, content: &str) {
        if self.clipboard.is_none() {
            self.clipboard = Clipboard::new().ok();
        }

        if let Some(clipboard) = self.clipboard.as_mut() {
            let _ = clipboard.set_text(content.to_string());
        }
    }

    fn toggle_visibility(&mut self, ctx: &egui::Context) {
        let visible = !self.window_visible;
        self.set_visibility(ctx, visible);
    }

    fn set_visibility(&mut self, ctx: &egui::Context, visible: bool) {
        self.window_visible = visible;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn request_quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if self.quitting {
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_visibility(ctx, false);
        }
    }

    fn ensure_tray(&mut self) {
        if self.tray_icon.is_some() || self.tray_failed {
            return;
        }

        let Some(icon) = build_tray_icon() else {
            self.tray_failed = true;
            return;
        };

        let menu = Menu::new();
        let toggle_item = MenuItem::new("Show/Hide", true, None);
        let quit_item = MenuItem::new("Quit", true, None);
        let toggle_id = toggle_item.id().clone();
        let quit_id = quit_item.id().clone();
        let _ = menu.append(&toggle_item);
        let _ = menu.append(&quit_item);

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("ClipRust")
            .with_icon(icon)
            .build();

        match tray {
            Ok(tray) => {
                self.tray_icon = Some(tray);
                self.tray_menu_ids = Some(TrayMenuIds {
                    toggle: toggle_id,
                    quit: quit_id,
                });
            }
            Err(err) => {
                self.error = Some(format!("tray error: {err}"));
                self.tray_failed = true;
            }
        }
    }

    fn ensure_hotkey(&mut self) {
        if self.hotkey_manager.is_some() || self.hotkey_failed {
            return;
        }

        let manager = match GlobalHotKeyManager::new() {
            Ok(manager) => manager,
            Err(err) => {
                self.error = Some(format!("hotkey error: {err}"));
                self.hotkey_failed = true;
                return;
            }
        };

        let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyV);
        let hotkey_id = hotkey.id();
        if let Err(err) = manager.register(hotkey) {
            self.error = Some(format!("hotkey register error: {err}"));
            self.hotkey_failed = true;
            return;
        }

        self.hotkey_id = Some(hotkey_id);
        self.hotkey_manager = Some(manager);
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        if let Some(menu_ids) = self.tray_menu_ids.as_ref() {
            let toggle_id = menu_ids.toggle.clone();
            let quit_id = menu_ids.quit.clone();
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == toggle_id {
                    self.toggle_visibility(ctx);
                } else if event.id == quit_id {
                    self.request_quit(ctx);
                }
            }
        }

        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                if button == tray_icon::MouseButton::Left
                    && button_state == tray_icon::MouseButtonState::Up
                {
                    self.toggle_visibility(ctx);
                }
            }
        }
    }

    fn handle_hotkey_events(&mut self, ctx: &egui::Context) {
        let Some(hotkey_id) = self.hotkey_id else {
            return;
        };

        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.id == hotkey_id && event.state == HotKeyState::Pressed {
                self.toggle_visibility(ctx);
            }
        }
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                AppEvent::NewClip => self.refresh_needed = true,
            }
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label("Search:");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search clips...")
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                refresh = true;
            }

            if ui.button("Settings").clicked() {
                self.show_settings = true;
            }
        });
        refresh
    }

    fn draw_footer(&mut self, ui: &mut egui::Ui) {
        let label = if self.current_search().is_some() {
            format!(
                "{} of {} clips",
                self.filtered_count, self.total_count
            )
        } else {
            format!("{} clips stored", self.total_count)
        };

        ui.horizontal(|ui| {
            ui.label(label);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear All").clicked() {
                    self.clear_confirm = true;
                }
            });
        });
    }

    fn draw_clip_list(&mut self, ui: &mut egui::Ui) -> Vec<ClipAction> {
        let mut actions = Vec::new();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for clip in &self.clips {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        let preview = clip_preview(&clip.content, 120);
                        let response = ui.add(
                            egui::Label::new(preview)
                                .wrap()
                                .sense(egui::Sense::click()),
                        );
                        if response.clicked() {
                            actions.push(ClipAction::Copy(clip.content.clone()));
                        }

                        if clip.pinned {
                            ui.label("PIN");
                        }

                        let pin_label = if clip.pinned { "Unpin" } else { "Pin" };
                        if ui.small_button(pin_label).clicked() {
                            actions.push(ClipAction::TogglePin(clip.id, !clip.pinned));
                        }
                        if ui.small_button("Delete").clicked() {
                            actions.push(ClipAction::Delete(clip.id));
                        }
                    });

                    ui.add_space(2.0);
                    let time_label = relative_time(clip.created_at);
                    ui.label(egui::RichText::new(time_label).weak());
                });
                ui.add_space(4.0);
            }
        });

        actions
    }

    fn draw_settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }

        let mut open = self.show_settings;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let mut settings = self
                    .settings
                    .lock()
                    .map(|settings| settings.clone())
                    .unwrap_or_default();
                let mut changed = false;

                ui.horizontal(|ui| {
                    ui.label("Max clips:");
                    let response = ui.add(
                        egui::DragValue::new(&mut settings.max_clips)
                            .range(0..=5000)
                            .speed(1),
                    );
                    if response.changed() {
                        changed = true;
                    }
                });

                let response = ui.checkbox(&mut settings.start_minimized, "Start minimized");
                if response.changed() {
                    changed = true;
                }

                if changed {
                    if let Ok(mut guard) = self.settings.lock() {
                        *guard = settings.clone();
                    }
                    if let Err(err) = settings.save(&self.settings_path) {
                        self.error = Some(err.to_string());
                    }
                    let _ = self.db.trim_unpinned(settings.max_clips);
                    self.refresh_needed = true;
                }
            });

        self.show_settings = open;
    }

    fn draw_clear_confirm(&mut self, ctx: &egui::Context) {
        if !self.clear_confirm {
            return;
        }

        let mut open = self.clear_confirm;
        let mut close_requested = false;
        let mut clear_requested = false;
        egui::Window::new("Clear All")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Clear all clips? This cannot be undone.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close_requested = true;
                    }
                    if ui.button("Clear").clicked() {
                        clear_requested = true;
                        close_requested = true;
                    }
                });
            });

        if clear_requested {
            let _ = self.db.clear_all();
            self.refresh_needed = true;
        }
        if close_requested {
            open = false;
        }

        self.clear_confirm = open;
    }
}

impl eframe::App for ClipboardApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(visible) = self.pending_visibility.take() {
            self.set_visibility(ctx, visible);
        }

        self.ensure_tray();
        self.ensure_hotkey();
        self.handle_tray_events(ctx);
        self.handle_hotkey_events(ctx);
        self.handle_events();
        self.handle_close_request(ctx);

        if self.refresh_needed {
            self.refresh_clips();
            self.refresh_needed = false;
        }

        egui::TopBottomPanel::top("top_panel").show(ctx, |ui| {
            if self.draw_top_bar(ui) {
                self.refresh_needed = true;
            }
        });

        egui::TopBottomPanel::bottom("bottom_panel").show(ctx, |ui| {
            self.draw_footer(ui);
            if let Some(error) = self.error.take() {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let actions = self.draw_clip_list(ui);
            for action in actions {
                match action {
                    ClipAction::Copy(content) => self.copy_to_clipboard(&content),
                    ClipAction::Delete(id) => {
                        let _ = self.db.delete_clip(id);
                        self.refresh_needed = true;
                    }
                    ClipAction::TogglePin(id, pinned) => {
                        let _ = self.db.set_pinned(id, pinned);
                        self.refresh_needed = true;
                    }
                }
            }
        });

        self.draw_settings_window(ctx);
        self.draw_clear_confirm(ctx);
    }
}

fn relative_time(timestamp: DateTime<Utc>) -> String {
    let now = Utc::now();
    let delta = now.signed_duration_since(timestamp);
    let seconds = delta.num_seconds();

    if seconds <= 0 {
        return "just now".to_string();
    }
    if seconds < 60 {
        return format!("{}s ago", seconds);
    }
    if seconds < 60 * 60 {
        return format!("{}m ago", seconds / 60);
    }
    if seconds < 60 * 60 * 24 {
        return format!("{}h ago", seconds / 3600);
    }
    if seconds < 60 * 60 * 24 * 7 {
        return format!("{}d ago", seconds / 86400);
    }

    format!("{}w ago", seconds / 604800)
}

fn clip_preview(content: &str, max_len: usize) -> String {
    let mut preview = content.trim_end().lines().next().unwrap_or("").to_string();
    if content.lines().count() > 1 {
        preview.push_str(" ...");
    }

    let count = preview.chars().count();
    if count > max_len {
        preview = preview.chars().take(max_len).collect();
        preview.push_str("...");
    }

    preview
}

fn build_tray_icon() -> Option<Icon> {
    let size = 16u32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);

    for y in 0..size {
        for x in 0..size {
            let dx = x as i32 - 8;
            let dy = y as i32 - 8;
            let dist = dx * dx + dy * dy;
            if dist <= 36 {
                rgba.extend_from_slice(&[40, 200, 120, 255]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }

    Icon::from_rgba(rgba, size, size).ok()
}
