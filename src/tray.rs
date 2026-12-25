//! 把 `CalApp` 接到真正的視窗：托盤圖示、視窗位置記憶、關閉改為隱藏。

use crate::app::{Act, CalApp, Stage};
use crate::layout::{Bounds, View, ease, place, union, view_of};
use crate::taskbar::{Signal, Taskbar};
use crate::{icon, platform};
use chrono::{Datelike, Local};
use egui::{Context, Rect, ViewportCommand, pos2, vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use tray_icon::menu::{
    CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

enum Cmd {
    Toggle,
    Show,
    Fold,
    Hide,
    New,
    Settings,
    Profile(String),
    Strip(Signal),
    ToggleStrip,
    Update,
    Quit,
}

/// 滑鼠離開多久才收起清單；要夠從工作列移到清單上。
const LINGER: Duration = Duration::from_millis(300);

/// 停在工作列上打開的清單。
struct Peek {
    /// 工作列上那一塊與清單在螢幕上的範圍。
    at: Bounds,
    card: Option<Bounds>,
    born: Instant,
    away: Option<Instant>,
}

/// 選單的內容跟著這些變：設定檔（id, 名稱, 是否使用中）、是否在工作列輪播、有沒有新版。
type MenuState = (Vec<(String, String, bool)>, bool, Option<String>);

/// Windows 的 `ControlNormalAnimationDuration` 與淡入時間。
const MORPH: Duration = Duration::from_millis(250);
const FADE: Duration = Duration::from_millis(83);

/// 視窗縮放動畫。視窗先一次變成能容納頭尾的大小，在裡面畫縮放，
/// 結束再收成最後大小；每格都移動視窗會抖動。
struct Morph {
    from: Bounds,
    to: Bounds,
    size: [f32; 2],
    far: [bool; 2],
    asked: Instant,
    /// 視窗真的變大後才開始計時。
    start: Option<Instant>,
    closing: bool,
}

pub struct Shell {
    app: CalApp,
    tray: TrayIcon,
    tray_day: u32,
    menu: Menu,
    menu_state: MenuState,
    taskbar: Taskbar,
    peek: Option<Peek>,
    /// 清單或輸入框剛收起，主視窗要再畫一次才會真的關掉它。
    popup_closed: bool,
    rx: Receiver<Cmd>,
    visible: bool,
    /// 只留工作列啟動時，已經跑過幾格。
    quiet: Option<u8>,
    quitting: bool,
    morph: Option<Morph>,
    /// （切換前的位置, 切換後應在的位置）：中間沒被移動過，就能精準回到原位。
    home: Option<(Bounds, Bounds)>,
    /// 因對話框而暫時放大，關閉後要回到的大小。
    back: Option<[f32; 2]>,
    had_modal: bool,
    /// 從當天點開的小月曆：點到別處就收回去。值為是否已取得過焦點。
    flyout: Option<bool>,
    /// 視窗移動後等它停下來再存檔。
    moved_at: Option<Instant>,
}

fn tray_image(day: u32) -> Result<Icon, tray_icon::BadIcon> {
    Icon::from_rgba(icon::render(32, day), 32, 32)
}

fn tooltip() -> String {
    format!("桌面行事曆　{}", Local::now().format("%Y/%m/%d"))
}

fn menu_state(app: &CalApp) -> MenuState {
    let profiles = app
        .data
        .profiles
        .iter()
        .map(|p| (p.id.clone(), p.name.clone(), p.id == app.data.profile))
        .collect();
    (
        profiles,
        app.data.settings.strip,
        app.new_version().map(|l| l.version.clone()),
    )
}

fn menu((profiles, strip, update): &MenuState) -> Result<Menu, tray_icon::menu::Error> {
    let menu = Menu::new();
    let add = |id: &str, text: &str| menu.append(&MenuItem::with_id(id, text, true, None));
    if let Some(v) = update {
        add("update", &format!("有新版 {v}，開啟下載頁"))?;
        menu.append(&PredefinedMenuItem::separator())?;
    }
    add("show", "顯示行事曆")?;
    add("fold", "縮小成當天／展開")?;
    add("hide", "縮小到工作列")?;
    add("new", "新增待辦或行程")?;
    if profiles.len() > 1 {
        let sub = Submenu::new("設定檔", true);
        for (id, name, on) in profiles {
            // `&` 在選單裡代表快速鍵，要寫兩次才會顯示。
            sub.append(&CheckMenuItem::with_id(
                format!("profile:{id}"),
                name.replace('&', "&&"),
                true,
                *on,
                None,
            ))?;
        }
        menu.append(&sub)?;
    }
    menu.append(&CheckMenuItem::with_id(
        "strip",
        "在工作列輪播",
        true,
        *strip,
        None,
    ))?;
    add("settings", "設定")?;
    menu.append(&PredefinedMenuItem::separator())?;
    add("quit", "結束")?;
    Ok(menu)
}

impl Shell {
    /// `quiet` 表示不開主視窗，只留工作列與通知區。
    pub fn new(cc: &eframe::CreationContext<'_>, app: CalApp, quiet: bool) -> anyhow::Result<Self> {
        platform::hold(quiet);
        if let RawWindowHandle::Win32(h) = cc.window_handle()?.as_raw() {
            platform::attach(h.hwnd.get(), app.data.settings.mode);
            let ctx = cc.egui_ctx.clone();
            platform::on_nudge(move || ctx.request_repaint());
        }
        let (tx, rx) = channel();
        let menu_state = menu_state(&app);
        let menu = menu(&menu_state)?;
        let send = |tx: Sender<Cmd>, ctx: Context| {
            move |c: Cmd| {
                // 接收端與程式同生共死，失敗只會發生在結束過程。
                let _ = tx.send(c);
                ctx.request_repaint();
            }
        };
        let on_menu = send(tx.clone(), cc.egui_ctx.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            match e.id.as_ref() {
                "show" => on_menu(Cmd::Show),
                "fold" => on_menu(Cmd::Fold),
                "hide" => on_menu(Cmd::Hide),
                "new" => on_menu(Cmd::New),
                "settings" => on_menu(Cmd::Settings),
                "strip" => on_menu(Cmd::ToggleStrip),
                "update" => on_menu(Cmd::Update),
                "quit" => on_menu(Cmd::Quit),
                id => {
                    if let Some(p) = id.strip_prefix("profile:") {
                        on_menu(Cmd::Profile(p.into()));
                    }
                }
            }
        })));
        let on_strip = send(tx.clone(), cc.egui_ctx.clone());
        let on_click = send(tx, cc.egui_ctx.clone());
        TrayIconEvent::set_event_handler(Some(move |e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                on_click(Cmd::Toggle);
            }
        }));
        let day = Local::now().day();
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_icon(tray_image(day)?)
            .with_tooltip(tooltip())
            .build()?;
        Ok(Self {
            app,
            tray,
            tray_day: day,
            menu,
            menu_state,
            taskbar: Taskbar::new(move |s| on_strip(Cmd::Strip(s))),
            peek: None,
            popup_closed: false,
            rx,
            visible: true,
            quiet: quiet.then_some(0),
            quitting: false,
            morph: None,
            home: None,
            back: None,
            had_modal: false,
            flyout: None,
            moved_at: None,
        })
    }

    fn show(&mut self, ctx: &Context) {
        self.visible = true;
        self.quiet = None;
        platform::hold(false);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        platform::raise();
    }

    fn hide(&mut self, ctx: &Context) {
        self.visible = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    /// 看得到就收起來，被蓋住或已經收起就叫到前面。
    fn toggle(&mut self, ctx: &Context) {
        if self.visible && platform::uncovered() {
            self.hide(ctx);
        } else {
            self.show(ctx);
        }
    }

    fn open_menu(&self) {
        // SAFETY: 主視窗在程式結束前都有效，而且屬於這條執行緒。
        unsafe {
            self.menu
                .show_context_menu_for_hwnd(platform::hwnd() as isize, None)
        };
    }

    fn close_peek(&mut self, ctx: &Context) {
        if self.peek.take().is_some() {
            self.popup_closed = true;
            ctx.request_repaint();
        }
    }

    /// 停在工作列上時的清單：移到清單上可以操作，離開兩邊就收起。
    fn show_peek(&mut self, ctx: &Context) {
        let Some(peek) = &mut self.peek else { return };
        let age = peek.born.elapsed().as_secs_f32() / FADE.as_secs_f32();
        let opacity = if self.app.animate { age.min(1.0) } else { 1.0 };
        let (card, act) = self.app.peek_window(ctx, peek.at, opacity);
        peek.card = Some(card);
        // 中間的縫隙也算在內，移過去時才不會關掉。
        let reach = if card[1] < peek.at[1] {
            [card[0], card[1], card[2], peek.at[1]]
        } else {
            [card[0], peek.at[3], card[2], card[3]]
        };
        if platform::pointer_in(peek.at) || platform::pointer_in(reach) {
            peek.away = None;
        } else {
            peek.away.get_or_insert_with(Instant::now);
        }
        if opacity < 1.0 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let left = peek.away.is_some_and(|t| t.elapsed() > LINGER);
        match act {
            Some(a @ Act::Toggle(_)) => self.app.act(a),
            Some(a) => {
                self.close_peek(ctx);
                self.show(ctx);
                self.app.act(a);
            }
            None if left => self.close_peek(ctx),
            None => {}
        }
    }

    fn size(ctx: &Context) -> [f32; 2] {
        ctx.content_rect().size().into()
    }

    /// 目前（或動畫結束後）的樣子。
    fn view(&self, ctx: &Context) -> View {
        let [w, h] = self
            .back
            .or(self.morph.as_ref().map(|m| m.size))
            .unwrap_or_else(|| Self::size(ctx));
        view_of(w, h)
    }

    /// 記住目前這種樣子的大小，下次切回來沿用。
    fn keep_size(&mut self, ctx: &Context) {
        if self.back.is_none() && self.morph.is_none() {
            let size = Self::size(ctx);
            *self.app.data.settings.size_slot(view_of(size[0], size[1])) = size;
        }
    }

    /// 處理切換大小的要求，以及對話框需要的暫時放大。
    fn resize(&mut self, ctx: &Context) {
        let modal = self.app.modal_open();
        let mut front = false;
        if let Some(v) = self.app.want.take() {
            let from = self.view(ctx);
            self.keep_size(ctx);
            self.back = None;
            self.flyout = (v == View::Month && from == View::Day).then_some(false);
            let mut size = *self.app.data.settings.size_slot(v);
            if view_of(size[0], size[1]) != v {
                // 記住的大小已經不屬於這種樣子（例如各樣子的界線改過）。
                size = *crate::model::Settings::default().size_slot(v);
            }
            self.go(ctx, size);
            front = v != View::Day;
        } else if modal && !self.had_modal && self.back.is_none() {
            let size = Self::size(ctx);
            let (min, want) = self.app.modal_size();
            if size[0] < min.x || size[1] < min.y {
                self.keep_size(ctx);
                self.go(ctx, [size[0].max(want.x), size[1].max(want.y)]);
                self.back = Some(size);
                front = true;
            }
        } else if !modal && let Some(size) = self.back.take() {
            self.go(ctx, size);
        }
        self.had_modal = modal;

        // 使用者自己把小月曆拉大，代表想留著，不再自動收合。
        if self.flyout.is_some() && self.view(ctx) == View::Full {
            self.flyout = None;
        }
        if let Some(seen) = &mut self.flyout {
            match ctx.input(|i| i.viewport().focused) {
                Some(true) => *seen = true,
                Some(false) if *seen && !modal && self.back.is_none() && self.morph.is_none() => {
                    self.app.want = Some(View::Day);
                }
                _ => {}
            }
            if self.app.want.is_some() {
                ctx.request_repaint();
            }
        }
        let small = self.view(ctx) == View::Day || self.flyout.is_some();
        let c = &self.app.data.settings;
        platform::set_mode(if small { c.small_mode } else { c.mode });
        if front {
            platform::raise();
        }
        self.step(ctx);
    }

    fn go(&mut self, ctx: &Context, size: [f32; 2]) {
        let Some(now) = platform::window_bounds() else {
            return;
        };
        let ppp = ctx.pixels_per_point();
        // 動畫中又切換時，從上一次的終點接續。
        let from = self.morph.take().map_or(now, |m| m.to);
        let home = self
            .home
            .filter(|(_, at)| *at == from)
            .map_or(from, |(h, _)| h);
        let (to, far) = place(
            home,
            size.map(|v| (v * ppp).round() as i32),
            platform::work_area_here(),
        );
        self.home = Some((home, to));
        if self.app.animate && self.visible {
            platform::move_to(union(from, to));
            self.morph = Some(Morph {
                from,
                to,
                size,
                far,
                asked: Instant::now(),
                start: None,
                closing: false,
            });
        } else {
            platform::move_to(to);
        }
        ctx.request_repaint();
    }

    fn step(&mut self, ctx: &Context) {
        self.app.stage = None;
        self.app.resizing = self.morph.is_some();
        let Some(m) = &mut self.morph else { return };
        ctx.request_repaint();
        let ppp = ctx.pixels_per_point();
        let all = union(m.from, m.to);
        let fits = |b: Bounds| {
            let s = ctx.content_rect().size() * ppp;
            (s.x - (b[2] - b[0]) as f32).abs() < 2.0 && (s.y - (b[3] - b[1]) as f32).abs() < 2.0
        };
        // 視窗沒有如預期改變大小時不能卡住。
        let late = m.asked.elapsed() > MORPH * 4;
        if (m.closing && fits(m.to)) || late {
            if late {
                platform::move_to(m.to);
            }
            self.morph = None;
            self.app.resizing = false;
            return;
        }
        if m.start.is_none() && !fits(all) {
            return;
        }
        let gone = m.start.get_or_insert_with(Instant::now).elapsed();
        let t = ease(gone.as_secs_f32() / MORPH.as_secs_f32());
        let edge = |k: usize| {
            (m.from[k] as f32 + (m.to[k] - m.from[k]) as f32 * t - all[k % 2] as f32) / ppp
        };
        self.app.stage = Some(Stage {
            panel: Rect::from_min_max(pos2(edge(0), edge(1)), pos2(edge(2), edge(3))),
            size: vec2((m.to[2] - m.to[0]) as f32, (m.to[3] - m.to[1]) as f32) / ppp,
            far: m.far,
            opacity: (gone.as_secs_f32() / FADE.as_secs_f32()).min(1.0),
        });
        if gone >= MORPH && !m.closing {
            m.closing = true;
            platform::move_to(m.to);
        }
    }

    fn remember_geometry(&mut self, ctx: &Context) {
        let zoom = ctx.zoom_factor();
        let Some((outer, inner)) =
            ctx.input(|i| i.viewport().outer_rect.zip(i.viewport().inner_rect))
        else {
            return;
        };
        let s = &mut self.app.data.settings;
        let pos = Some([(outer.min.x * zoom).round(), (outer.min.y * zoom).round()]);
        let size = [
            (inner.width() * zoom).round(),
            (inner.height() * zoom).round(),
        ];
        // 暫時的大小不算數，下次啟動要回到原本的樣子。
        let passing = self.back.is_some() || self.flyout.is_some();
        if !passing && inner.width() > 1.0 && (s.pos, s.size) != (pos, size) {
            (s.pos, s.size) = (pos, size);
            self.moved_at = Some(Instant::now());
        }
        if let Some(t) = self.moved_at {
            if t.elapsed() > Duration::from_secs(1) {
                self.moved_at = None;
                self.keep_size(ctx);
                self.app.save();
            } else {
                ctx.request_repaint_after(Duration::from_millis(1100));
            }
        }
    }
}

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        while let Ok(c) = self.rx.try_recv() {
            match c {
                Cmd::Toggle => self.toggle(ctx),
                Cmd::Show => self.show(ctx),
                Cmd::Hide => self.hide(ctx),
                Cmd::Fold => {
                    self.show(ctx);
                    self.app.want = Some(if self.view(ctx) == View::Day {
                        View::Full
                    } else {
                        View::Day
                    });
                }
                Cmd::New => {
                    self.show(ctx);
                    self.app.new_event_on_selected();
                }
                Cmd::Settings => {
                    self.show(ctx);
                    self.app.open_settings();
                }
                Cmd::Profile(id) => self.app.switch_profile(&id),
                Cmd::ToggleStrip => {
                    let on = &mut self.app.data.settings.strip;
                    *on = !*on;
                    self.app.save();
                }
                Cmd::Strip(Signal::Open) => {
                    self.close_peek(ctx);
                    self.toggle(ctx);
                }
                Cmd::Strip(Signal::Menu) => {
                    self.close_peek(ctx);
                    self.open_menu();
                }
                Cmd::Strip(Signal::Peek(at)) => {
                    let born = self.peek.as_ref().map_or_else(Instant::now, |p| p.born);
                    self.peek = Some(Peek {
                        at,
                        card: None,
                        born,
                        away: None,
                    });
                }
                Cmd::Update => {
                    if let Some(l) = self.app.new_version() {
                        platform::open(&l.page);
                    }
                }
                Cmd::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
        if platform::take_wake() {
            self.show(ctx);
        }
        self.app.hotkey_ok = platform::set_hotkey(self.app.data.settings.hotkey);
        if platform::take_hotkey() {
            self.app.toggle_jot();
            self.popup_closed |= self.app.jot.is_none();
        }
        if platform::leaving() && !self.quitting {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        // Alt+F4 只收起來；要結束請用托盤選單。
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide(ctx);
        }
        if std::mem::take(&mut self.app.minimize) {
            self.hide(ctx);
        }
        if std::mem::take(&mut self.app.menu) {
            self.open_menu();
        }
        // 框架在第一格畫完後會顯示視窗；等它做完再正式收起來，之後才叫得出來。
        match &mut self.quiet {
            Some(0..2) => {
                self.quiet = self.quiet.map(|n| n + 1);
                ctx.request_repaint();
            }
            Some(_) => {
                self.quiet = None;
                self.hide(ctx);
            }
            None => {}
        }
        self.app.tick(ctx);
        self.resize(ctx);
        let feed = self.app.strip();
        if !feed.on {
            self.close_peek(ctx);
        }
        self.taskbar.show(feed);
        self.app.strip_crowded = self.taskbar.crowded();
        self.app.strip_swapped = self.taskbar.swapped();
        let closing = std::mem::take(&mut self.popup_closed);
        if !self.visible
            && (self.app.has_reminders()
                || self.peek.is_some()
                || self.app.jot.is_some()
                || closing)
        {
            // 主視窗收起時也要能跳出提醒、輸入框與工作列的清單。
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
        let now = menu_state(&self.app);
        if now != self.menu_state {
            // 重建失敗時沿用舊選單，切換仍可從畫面上操作。
            if let Ok(m) = menu(&now) {
                self.tray.set_menu(Some(Box::new(m.clone())));
                self.menu = m;
            }
            self.menu_state = now;
        }
        let day = Local::now().day();
        if day != self.tray_day {
            self.tray_day = day;
            if let Ok(i) = tray_image(day) {
                // 圖示更新失敗只影響外觀，下次換日會再試。
                let _ = self.tray.set_icon(Some(i));
                let _ = self.tray.set_tooltip(Some(tooltip()));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.visible && self.morph.is_none() {
            self.remember_geometry(ui.ctx());
        }
        self.app.root(ui);
        if self.app.menu || self.app.minimize {
            // 這兩件事在下一格開頭處理；不要求重畫的話，畫面靜止時會等到下次有動靜才發生。
            ui.ctx().request_repaint();
        }
        self.app.reminder_window(ui.ctx());
        self.show_peek(ui.ctx());
        if self.app.jot.is_some() {
            self.app.jot_window(ui.ctx());
            if self.app.jot.is_none() {
                self.popup_closed = true;
                ui.ctx().request_repaint();
            }
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.app.save();
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}
