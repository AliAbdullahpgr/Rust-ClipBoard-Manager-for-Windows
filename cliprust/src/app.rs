use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc::Receiver, Arc, Mutex};
use std::time::Duration;

use arboard::Clipboard;
use chrono::{DateTime, Utc};
use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[cfg(windows)]
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, 
    GetWindowThreadProcessId, MoveWindow, SetForegroundWindow, ShowWindow,
    SW_HIDE, SW_RESTORE, SW_SHOW,
};

use crate::db::Db;
use crate::models::{Clip, Settings};
use crate::AppEvent;

// Global state for window management
static WINDOW_HWND: AtomicUsize = AtomicUsize::new(0);
static WANT_VISIBLE: AtomicBool = AtomicBool::new(true);

// Store original window position
static ORIGINAL_X: AtomicUsize = AtomicUsize::new(100);
static ORIGINAL_Y: AtomicUsize = AtomicUsize::new(100);
static ORIGINAL_W: AtomicUsize = AtomicUsize::new(420);
static ORIGINAL_H: AtomicUsize = AtomicUsize::new(600);

pub struct ClipboardApp {
    db: Db,
    settings: Arc<Mutex<Settings>>,
    settings_path: PathBuf,
    receiver: Receiver<AppEvent>,
    clips: Vec<Clip>,
    search: String,
    selected_index: Option<usize>,
    scroll_to_selected: bool,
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
    repaint_thread_started: bool,
    window_visible: bool,
    first_frame: bool,
    frame_count: u32,
    clear_confirm: bool,
    show_settings: bool,
    quitting: bool,
    error: Option<String>,
    debug_msg: Option<String>,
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

#[cfg(windows)]
fn get_current_process_id() -> u32 {
    std::process::id()
}

#[cfg(windows)]
unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let our_pid = lparam.0 as u32;
    let mut window_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
    
    if window_pid == our_pid {
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buffer: Vec<u16> = vec![0; (len + 1) as usize];
            let actual_len = GetWindowTextW(hwnd, &mut buffer);
            if actual_len > 0 {
                let title = String::from_utf16_lossy(&buffer[..actual_len as usize]);
                if title.contains("ClipRust") {
                    WINDOW_HWND.store(hwnd.0 as usize, Ordering::SeqCst);
                    
                    // Save original position
                    let mut rect = RECT::default();
                    if GetWindowRect(hwnd, &mut rect).is_ok() {
                        ORIGINAL_X.store(rect.left as usize, Ordering::SeqCst);
                        ORIGINAL_Y.store(rect.top as usize, Ordering::SeqCst);
                        ORIGINAL_W.store((rect.right - rect.left) as usize, Ordering::SeqCst);
                        ORIGINAL_H.store((rect.bottom - rect.top) as usize, Ordering::SeqCst);
                    }
                    
                    return BOOL(0);
                }
            }
        }
    }
    BOOL(1)
}

#[cfg(windows)]
fn find_our_window() -> bool {
    let pid = get_current_process_id();
    unsafe {
        let _ = EnumWindows(Some(enum_windows_callback), LPARAM(pid as isize));
    }
    WINDOW_HWND.load(Ordering::SeqCst) != 0
}

#[cfg(not(windows))]
fn find_our_window() -> bool {
    true
}

#[cfg(windows)]
fn native_show_window() -> bool {
    let hwnd_val = WINDOW_HWND.load(Ordering::SeqCst);
    if hwnd_val != 0 {
        unsafe {
            let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
            
            // Move window back to original position
            let x = ORIGINAL_X.load(Ordering::SeqCst) as i32;
            let y = ORIGINAL_Y.load(Ordering::SeqCst) as i32;
            let w = ORIGINAL_W.load(Ordering::SeqCst) as i32;
            let h = ORIGINAL_H.load(Ordering::SeqCst) as i32;
            
            let _ = MoveWindow(hwnd, x, y, w, h, true);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        true
    } else {
        false
    }
}

#[cfg(not(windows))]
fn native_show_window() -> bool {
    true
}

#[cfg(windows)]
fn native_hide_window() -> bool {
    let hwnd_val = WINDOW_HWND.load(Ordering::SeqCst);
    if hwnd_val != 0 {
        unsafe {
            let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
            
            // Save current position before hiding
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                // Only save if window is in a reasonable position (not off-screen)
                if rect.left > -5000 {
                    ORIGINAL_X.store(rect.left as usize, Ordering::SeqCst);
                    ORIGINAL_Y.store(rect.top as usize, Ordering::SeqCst);
                    ORIGINAL_W.store((rect.right - rect.left) as usize, Ordering::SeqCst);
                    ORIGINAL_H.store((rect.bottom - rect.top) as usize, Ordering::SeqCst);
                }
            }
            
            // Move window off-screen AND hide it
            let w = ORIGINAL_W.load(Ordering::SeqCst) as i32;
            let h = ORIGINAL_H.load(Ordering::SeqCst) as i32;
            let _ = MoveWindow(hwnd, -10000, -10000, w, h, false);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        true
    } else {
        false
    }
}

#[cfg(not(windows))]
fn native_hide_window() -> bool {
    true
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

        WANT_VISIBLE.store(!start_hidden, Ordering::SeqCst);

        let mut app = Self {
            db,
            settings,
            settings_path,
            receiver,
            clips: Vec::new(),
            search: String::new(),
            selected_index: if start_hidden { None } else { Some(0) },
            scroll_to_selected: !start_hidden,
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
            repaint_thread_started: false,
            window_visible: !start_hidden,
            first_frame: true,
            frame_count: 0,
            clear_confirm: false,
            show_settings: false,
            quitting: false,
            error: None,
            debug_msg: None,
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

        self.clamp_selection();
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

    fn search_id() -> egui::Id {
        egui::Id::new("search_input")
    }

    fn set_selected(&mut self, index: Option<usize>) {
        if self.selected_index != index {
            self.selected_index = index;
            self.scroll_to_selected = index.is_some();
        }
    }

    fn select_top(&mut self) {
        let next = if self.clips.is_empty() { None } else { Some(0) };
        self.set_selected(next);
    }

    fn clamp_selection(&mut self) {
        let len = self.clips.len();
        let next = match self.selected_index {
            Some(_) if len == 0 => None,
            Some(index) if index >= len => Some(len.saturating_sub(1)),
            other => other,
        };
        self.set_selected(next);
    }

    fn move_selection(&mut self, delta: isize) {
        if self.clips.is_empty() {
            self.set_selected(None);
            return;
        }

        let len = self.clips.len();
        let current = self.selected_index.unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, (len - 1) as isize) as usize;
        self.set_selected(Some(next));
    }

    fn copy_to_clipboard(&mut self, content: &str) {
        if self.clipboard.is_none() {
            self.clipboard = Clipboard::new().ok();
        }

        if let Some(clipboard) = self.clipboard.as_mut() {
            let _ = clipboard.set_text(content.to_string());
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.debug_msg = Some(format!("show_window called, hwnd={}", WINDOW_HWND.load(Ordering::SeqCst)));
        
        self.window_visible = true;
        WANT_VISIBLE.store(true, Ordering::SeqCst);
        
        let success = native_show_window();
        self.debug_msg = Some(format!("native_show_window returned: {}", success));
        
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        
        self.select_top();
        self.refresh_needed = true;
        ctx.request_repaint();
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.debug_msg = Some(format!("hide_window called, hwnd={}", WINDOW_HWND.load(Ordering::SeqCst)));
        
        self.window_visible = false;
        WANT_VISIBLE.store(false, Ordering::SeqCst);
        
        let success = native_hide_window();
        self.debug_msg = Some(format!("native_hide_window returned: {}", success));
        
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        ctx.request_repaint();
    }

    fn toggle_visibility(&mut self, ctx: &egui::Context) {
        self.debug_msg = Some(format!("toggle called, visible={}, hwnd={}", 
            self.window_visible, WINDOW_HWND.load(Ordering::SeqCst)));
        
        if self.window_visible {
            self.hide_window(ctx);
        } else {
            self.show_window(ctx);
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
            self.hide_window(ctx);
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
                self.debug_msg = Some("Tray menu event received".to_string());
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
                self.debug_msg = Some(format!("Tray click: {:?} {:?}", button, button_state));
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
            self.debug_msg = Some(format!("Hotkey event: id={}, state={:?}", event.id, event.state));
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

    fn ensure_repaint_driver(&mut self, ctx: &egui::Context) {
        if self.repaint_thread_started {
            return;
        }

        self.repaint_thread_started = true;
        let ctx = ctx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(50));
            ctx.request_repaint();
        });
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        let search_id = Self::search_id();
        let search_has_focus = ctx.memory(|mem| mem.has_focus(search_id));

        if search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
            self.search.clear();
            self.refresh_needed = true;
            self.set_selected(Some(0));
            ctx.memory_mut(|mem| mem.surrender_focus(search_id));
            return;
        }

        if !search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::S)) {
            ctx.memory_mut(|mem| mem.request_focus(search_id));
        }

        if !search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::ArrowUp)) {
            self.move_selection(-1);
        }

        if !search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::ArrowDown)) {
            self.move_selection(1);
        }

        if !search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
            if let Some(index) = self.selected_index {
                if let Some(clip) = self.clips.get(index) {
                    let clip_id = clip.id;
                    let clip_content = clip.content.clone();
                    self.copy_to_clipboard(&clip_content);
                    let _ = self.db.update_clip_timestamp(clip_id);
                    self.refresh_needed = true;
                    self.set_selected(Some(0));
                    self.hide_window(ctx);
                }
            }
        }

        if !search_has_focus && ctx.input(|input| input.key_pressed(egui::Key::D)) {
            if let Some(index) = self.selected_index {
                if let Some(clip) = self.clips.get(index) {
                    let _ = self.db.delete_clip(clip.id);
                    self.refresh_needed = true;
                }
            }
        }

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if search_has_focus {
                ctx.memory_mut(|mem| mem.surrender_focus(search_id));
            }
            if self.selected_index.is_some() {
                self.set_selected(None);
            } else {
                self.hide_window(ctx);
            }
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label("Search:");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .id(Self::search_id())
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
        let hwnd = WINDOW_HWND.load(Ordering::SeqCst);
        let label = if self.current_search().is_some() {
            format!("{} of {} clips | HWND: {}", self.filtered_count, self.total_count, hwnd)
        } else {
            format!("{} clips | HWND: {} | vis: {}", self.total_count, hwnd, self.window_visible)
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
        let mut clicked_selection = None;
        let selected_index = self.selected_index;
        let mut scroll_to_selected = self.scroll_to_selected;
        let hover_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(80, 140, 255));
        let selected_stroke = egui::Stroke::new(2.0, egui::Color32::RED);
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (index, clip) in self.clips.iter().enumerate() {
                let selected = selected_index == Some(index);
                let frame = egui::Frame::group(ui.style());
                let rounding = frame.rounding;
                let inner = frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let preview = clip_preview(&clip.content, 120);
                        let response = ui.add(
                            egui::Label::new(preview)
                                .wrap()
                                .sense(egui::Sense::click()),
                        );
                        if response.clicked() {
                            actions.push(ClipAction::Copy(clip.content.clone()));
                            clicked_selection = Some(index);
                        }

                        if clip.pinned {
                            ui.label("PIN");
                        }

                        let pin_label = if clip.pinned { "Unpin" } else { "Pin" };
                        if ui.small_button(pin_label).clicked() {
                            actions.push(ClipAction::TogglePin(clip.id, !clip.pinned));
                            clicked_selection = Some(index);
                        }
                        if ui.small_button("Delete").clicked() {
                            actions.push(ClipAction::Delete(clip.id));
                            clicked_selection = Some(index);
                        }
                    });

                    ui.add_space(2.0);
                    let time_label = relative_time(clip.created_at);
                    ui.label(egui::RichText::new(time_label).weak());
                });
                let response = inner.response.interact(egui::Sense::click());

                if response.clicked() {
                    clicked_selection = Some(index);
                }

                if selected && scroll_to_selected {
                    response.scroll_to_me(Some(egui::Align::Center));
                    scroll_to_selected = false;
                }

                if selected {
                    ui.painter()
                        .rect_stroke(response.rect, rounding, selected_stroke);
                } else if response.hovered() {
                    ui.painter()
                        .rect_stroke(response.rect, rounding, hover_stroke);
                }
                ui.add_space(4.0);
            }
        });

        self.scroll_to_selected = scroll_to_selected;
        if let Some(index) = clicked_selection {
            self.set_selected(Some(index));
        }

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
        self.frame_count += 1;

        // Find our window handle in the first few frames
        if self.frame_count <= 20 && WINDOW_HWND.load(Ordering::SeqCst) == 0 {
            find_our_window();
        }

        // Handle first frame / start hidden
        if self.first_frame {
            self.first_frame = false;
            let initial_settings = self.settings
                .lock()
                .map(|s| s.clone())
                .unwrap_or_default();
            if initial_settings.start_minimized {
                // Delay hiding a bit to allow HWND capture
                if self.frame_count > 5 {
                    self.hide_window(ctx);
                }
            }
        }

        // Start repaint driver for event polling
        self.ensure_repaint_driver(ctx);

        // Setup tray and hotkey
        self.ensure_tray();
        self.ensure_hotkey();

        // Handle all events
        self.handle_tray_events(ctx);
        self.handle_hotkey_events(ctx);
        self.handle_events();
        self.handle_close_request(ctx);

        if self.refresh_needed {
            self.refresh_clips();
            self.refresh_needed = false;
        }

        self.handle_keyboard(ctx);

        egui::TopBottomPanel::top("top_panel").show(ctx, |ui| {
            if self.draw_top_bar(ui) {
                self.refresh_needed = true;
            }
        });

        egui::TopBottomPanel::bottom("bottom_panel").show(ctx, |ui| {
            self.draw_footer(ui);
            
            // Show debug message if any
            if let Some(msg) = self.debug_msg.take() {
                ui.colored_label(egui::Color32::YELLOW, msg);
            }
            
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

        // Keep requesting repaints for event responsiveness
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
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
