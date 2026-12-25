//! 主畫面：月曆、當日清單、快速新增、標籤篩選與提醒。

use crate::backup::RestoreDraft;
use crate::dialogs::{FileMsg, ImportDraft};
use crate::editor::{Editor, Outcome, weekday_name};
use crate::layout::{View, add_months, month_range, pack_week, view_of};
use crate::links::{self, Link};
use crate::lunar::{self, Lunar};
use crate::model::{
    Data, DayMark, Event, SourceKind, Store, ThemeChoice, is_weekend, midnight, new_id, next_day,
};
use crate::page::{Face, Page};
use crate::quick::Jot;
use crate::recur::{self, Occurrence};
use crate::settings::SettingsUi;
use crate::sync::{self, Done, Payload};
use crate::taskbar::{Feed, Line};
use crate::theme::{self, Icon, Pal, small, text_in};
use crate::update::Answer;
use crate::{editor, platform};
use chrono::{Datelike, Days, Duration, Local, NaiveDate, NaiveDateTime};
use egui::{
    Align, Color32, Context, CornerRadius, Id, Key, Layout, Popup, PopupCloseBehavior, Pos2, Rect,
    Role, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration as StdDuration, Instant};

pub const MIN_SIZE: Vec2 = vec2(88.0, 92.0);
/// 開著對話框時至少要這麼大。
const MODAL_MIN: Vec2 = vec2(420.0, 380.0);
/// 比這個窄就只剩日曆紙。
const SOLO: f32 = 200.0;
/// 行程開始前多久算「快到了」。
const SOON_MIN: i64 = 10;
const ROW: f32 = 19.0;
const URL_REFRESH_HOURS: i64 = 6;
const FILE_REFRESH_MINUTES: i64 = 10;
const HOLIDAY_REFRESH_DAYS: i64 = 7;
const RETRY: StdDuration = StdDuration::from_mins(30);

/// 展開後的一次行程，供畫面使用。
#[derive(Clone, Debug)]
pub struct Item {
    pub occ: Occurrence,
    pub title: String,
    pub location: String,
    pub color: Option<Color32>,
    pub tags: Vec<String>,
    pub all_day: bool,
    pub read_only: bool,
    pub recurring: bool,
    pub remind_min: Option<i64>,
    pub todo: bool,
    pub done: bool,
    /// 標題、地點與備註裡的網址，線上會議在最前面。
    pub links: Rc<[Link]>,
}

/// 清單上的一次點擊。
pub enum Act {
    Open(Item),
    Toggle(Item),
}

impl Item {
    pub fn first_day(&self) -> NaiveDate {
        self.occ.start.date()
    }
    pub fn last_day(&self) -> NaiveDate {
        (self.occ.end - Duration::nanoseconds(1))
            .date()
            .max(self.first_day())
    }
    fn is_bar(&self) -> bool {
        self.all_day || self.last_day() > self.first_day()
    }
    fn on(&self, d: NaiveDate) -> bool {
        self.first_day() <= d && d <= self.last_day()
    }
    fn remind_at(&self) -> Option<NaiveDateTime> {
        let base = if self.all_day {
            midnight(self.first_day()) + Duration::hours(9)
        } else {
            self.occ.start
        };
        Some(base - Duration::minutes(self.remind_min?))
    }
    /// 已經過去、不必再注意：待辦看有沒有勾，行程看有沒有結束。
    fn over(&self, now: NaiveDateTime) -> bool {
        if self.todo {
            self.done
        } else {
            self.occ.end <= now
        }
    }
    fn late(&self, today: NaiveDate) -> bool {
        self.todo && !self.done && self.last_day() < today
    }
    /// 當日清單的時間說明；只有日期的待辦不必寫。
    fn when(&self, today: NaiveDate) -> String {
        let d = self.first_day();
        if self.late(today) {
            format!(
                "{} 到期，逾期 {} 天",
                d.format("%-m/%-d"),
                (today - d).num_days()
            )
        } else if self.todo && self.all_day {
            String::new()
        } else if self.todo {
            format!("{} 到期", self.occ.start.format("%H:%M"))
        } else {
            self.time_text()
        }
    }
    fn time_text(&self) -> String {
        if self.todo {
            return if self.all_day {
                "待辦".into()
            } else {
                format!("待辦 {}", self.occ.start.format("%H:%M"))
            };
        }
        if self.all_day {
            return if self.last_day() > self.first_day() {
                format!(
                    "全天，{} 至 {}",
                    self.first_day().format("%-m/%-d"),
                    self.last_day().format("%-m/%-d")
                )
            } else {
                "全天".into()
            };
        }
        let (s, e) = (self.occ.start, self.occ.end);
        if s.date() == e.date() {
            format!("{}–{}", s.format("%H:%M"), e.format("%H:%M"))
        } else {
            format!(
                "{}–{}",
                s.format("%-m/%-d %H:%M"),
                e.format("%-m/%-d %H:%M")
            )
        }
    }
}

/// 工作列上的說明文字，以及要不要標紅。
fn note(i: &Item, now: NaiveDateTime) -> (String, bool) {
    let today = now.date();
    let wait = i.occ.start - now;
    let soon = wait > Duration::zero() && wait <= Duration::minutes(SOON_MIN);
    let minutes = (wait.num_seconds() + 59) / 60;
    if i.late(today) {
        (
            format!("逾期 {} 天", (today - i.first_day()).num_days()),
            true,
        )
    } else if i.all_day {
        let more = i.last_day() > today;
        (
            if i.todo {
                "今天".into()
            } else if more {
                format!("全天，到 {}", i.last_day().format("%-m/%-d"))
            } else {
                "全天".into()
            },
            false,
        )
    } else if i.todo {
        (
            if soon {
                format!("{minutes} 分後到期")
            } else {
                format!("{} 到期", i.occ.start.format("%H:%M"))
            },
            wait <= Duration::minutes(SOON_MIN),
        )
    } else if soon {
        (format!("{minutes} 分後開始"), true)
    } else if wait <= Duration::zero() {
        let end = i.occ.end.format(if i.occ.end.date() == today {
            "%H:%M"
        } else {
            "%-m/%-d %H:%M"
        });
        (format!("進行中，到 {end}"), false)
    } else {
        (i.time_text(), false)
    }
}

/// 懸停清單裡排好版的一項。
struct PeekRow {
    item: Item,
    title: Arc<egui::Galley>,
    sub: Arc<egui::Galley>,
    links: Vec<Arc<egui::Galley>>,
    height: f32,
}

/// 懸停清單每一項最多列幾個網址；其餘在內容裡。
const PEEK_LINKS: usize = 3;

const PEEK_WIDTH: f32 = 320.0;
const PEEK_PAD: f32 = 12.0;
const PEEK_HEAD: f32 = 32.0;

struct Toast {
    text: String,
    error: bool,
    undo: bool,
    at: Instant,
}

struct Reminder {
    title: String,
    when: String,
    /// 稍後提醒：到這個時間才再顯示。
    due: NaiveDateTime,
    /// 待辦的（行程 id, 例外鍵），可以直接在提醒上按完成。
    todo: Option<(String, NaiveDateTime)>,
    link: Option<Link>,
}

/// 視窗縮放動畫進行中：在（透明的）大視窗裡畫逐漸變化的範圍。
#[derive(Clone, Copy)]
pub struct Stage {
    /// 這一格的外框。
    pub panel: Rect,
    /// 最終大小；內容一開始就照它排版，不會邊縮邊重排。
    pub size: Vec2,
    /// 固定在右側、下側。
    pub far: [bool; 2],
    pub opacity: f32,
}

pub enum Modal {
    Editor(Box<Editor>),
    Settings(SettingsUi),
    Import(ImportDraft),
    Restore(RestoreDraft),
}

pub struct CalApp {
    pub data: Data,
    pub store: Option<Store>,
    month: NaiveDate,
    selected: NaiveDate,
    pub today: NaiveDate,
    modal: Option<Modal>,
    quick: String,
    search: Option<String>,
    search_focus: bool,
    show_panel: bool,
    toast: Option<Toast>,
    /// 畫面要求切換大小，由 `Shell` 執行。
    pub want: Option<View>,
    /// 要求把主視窗收起來，只留工作列。
    pub minimize: bool,
    /// 在視窗上按了右鍵，要打開和通知區圖示一樣的選單。
    pub menu: bool,
    pub stage: Option<Stage>,
    /// 視窗正在變大或變小；此時先不畫對話框，免得照錯的大小排版。
    pub resizing: bool,
    page: Page,
    /// 動態效果是否播放（使用者設定與 Windows 設定都要開）。
    pub animate: bool,
    last_soon: Option<NaiveDateTime>,
    undo: Option<Vec<Event>>,
    reminders: Vec<Reminder>,
    last_check: Option<NaiveDateTime>,
    drag: Option<(Item, NaiveDate)>,
    items: HashMap<(NaiveDate, NaiveDate), Rc<[Item]>>,
    agendas: HashMap<NaiveDate, Rc<[Item]>>,
    days: Option<Rc<HashMap<NaiveDate, DayMark>>>,
    lunar: HashMap<NaiveDate, Option<Rc<Lunar>>>,
    /// 只看當天時，直接在清單上方輸入。
    day_input: bool,
    pub syncing: HashSet<String>,
    attempted: HashMap<String, Instant>,
    /// 測試時關閉，避免連線。
    pub auto_sync: bool,
    /// 工作列放不下輪播，設定頁要說明。
    pub strip_crowded: bool,
    /// 工作列輪播選的那一側放不下，先放在另一側，設定頁要說明。
    pub strip_swapped: bool,
    /// 按快捷鍵跳出來的輸入框。
    pub jot: Option<Jot>,
    /// 快捷鍵登記成功；失敗表示被其他程式用了，設定頁要說明。
    pub hotkey_ok: bool,
    /// 可攜版：資料跟著程式走，不寫登錄檔。
    pub portable: bool,
    pub checking: bool,
    pub update_tried: Option<Instant>,
    pub update_error: Option<String>,
    pub update_tx: Sender<Answer>,
    update_rx: Receiver<Answer>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pub file_tx: Sender<FileMsg>,
    file_rx: Receiver<FileMsg>,
}

impl CalApp {
    pub fn new(data: Data, store: Option<Store>, notice: Option<String>) -> Self {
        let today = Local::now().date_naive();
        let (tx, rx) = channel();
        let (file_tx, file_rx) = channel();
        let (update_tx, update_rx) = channel();
        let mut app = Self {
            last_check: data.settings.last_reminder_check,
            data,
            store,
            month: today,
            selected: today,
            today,
            modal: None,
            quick: String::new(),
            search: None,
            search_focus: false,
            show_panel: true,
            toast: None,
            want: None,
            minimize: false,
            menu: false,
            stage: None,
            resizing: false,
            page: Page::default(),
            animate: false,
            last_soon: None,
            undo: None,
            reminders: vec![],
            drag: None,
            items: HashMap::new(),
            agendas: HashMap::new(),
            days: None,
            lunar: HashMap::new(),
            day_input: false,
            syncing: HashSet::new(),
            attempted: HashMap::new(),
            auto_sync: true,
            strip_crowded: false,
            strip_swapped: false,
            jot: None,
            hotkey_ok: true,
            portable: false,
            checking: false,
            update_tried: None,
            update_error: None,
            update_tx,
            update_rx,
            tx,
            rx,
            file_tx,
            file_rx,
        };
        if let Some(n) = notice {
            app.error(n);
        }
        if let Some(d) = app
            .data
            .settings
            .last_seen
            .replace(today)
            .filter(|d| *d < today)
        {
            app.page.tear(d);
        }
        app
    }

    // ---- 資料變更 ----

    pub fn save(&mut self) {
        // 記下檢查到什麼時候，重開後才不會補提醒當時被隱藏的項目。
        self.data.settings.last_reminder_check =
            self.last_check.or(self.data.settings.last_reminder_check);
        self.data.stash();
        let Some(s) = &self.store else { return };
        let kept = s.backup_today(self.today);
        if let Err(e) = s.save(&self.data) {
            self.error(format!("存檔失敗，剛才的變更還沒寫入磁碟：{e:#}"));
        } else if let Err(e) = kept {
            self.error(format!("已經存檔，但今天的備份沒有做成：{e:#}"));
        }
    }

    /// 內容整份換掉之後，拿掉只對舊內容有意義的東西。
    pub fn forget(&mut self) {
        self.undo = None;
        self.search = None;
        self.drag = None;
        self.reminders.clear();
        self.attempted.clear();
    }

    /// 資料有變：清快取並存檔。
    pub fn touch(&mut self) {
        self.items.clear();
        self.agendas.clear();
        self.days = None;
        self.lunar.clear();
        self.save();
    }

    /// 執行可復原的行程變更。
    pub fn mutate(&mut self, label: String, f: impl FnOnce(&mut Data)) {
        let before = self
            .data
            .events
            .iter()
            .filter(|e| e.source.is_none())
            .cloned()
            .collect();
        f(&mut self.data);
        self.undo = Some(before);
        self.toast = Some(Toast {
            text: label,
            error: false,
            undo: true,
            at: Instant::now(),
        });
        self.page.nod();
        self.touch();
    }

    pub fn undo(&mut self) {
        if let Some(before) = self.undo.take() {
            // 訂閱的行程可能已在期間同步過，保留現況。
            self.data.events.retain(|e| e.source.is_some());
            self.data.events.extend(before);
            self.data.drop_empty_files();
            self.notify("已復原");
            self.touch();
        }
    }

    pub fn switch_profile(&mut self, id: &str) {
        if self.data.switch_profile(id) {
            self.after_switch();
        }
    }

    /// 換了設定檔之後重算畫面。
    pub fn after_switch(&mut self) {
        self.touch();
        let name = self
            .data
            .active_profile()
            .map_or_default(|p| p.name.clone());
        self.notify(format!("設定檔：{name}"));
        self.page.nod();
    }

    fn next_profile(&mut self) {
        let list = &self.data.profiles;
        let at = list
            .iter()
            .position(|p| p.id == self.data.profile)
            .unwrap_or(0);
        let id = list[(at + 1) % list.len()].id.clone();
        self.switch_profile(&id);
    }

    /// 目前設定檔的名稱，點開可以切換；只有一個設定檔時不顯示。
    pub fn profile_menu(&mut self, ui: &mut Ui, size: f32, max: f32) {
        if self.data.profiles.len() < 2 || max < 34.0 {
            return;
        }
        let name = self
            .data
            .active_profile()
            .map_or_default(|p| p.name.clone());
        let text = egui::RichText::new(&name).font(theme::regular(size));
        let w = text_width(ui, &name, size) + 12.0;
        ui.scope(|ui| {
            ui.spacing_mut().button_padding = vec2(6.0, 1.0);
            ui.spacing_mut().interact_size.y = size + 8.0;
            let b = ui.add_sized(
                vec2(w.min(max), size + 8.0),
                egui::Button::new(text).truncate(),
            );
            let b = theme::named(b, &format!("設定檔 {name}")).on_hover_text("切換設定檔（P）");
            let mut pick = None;
            Popup::menu(&b).show(|ui| {
                for p in &self.data.profiles {
                    if ui
                        .selectable_label(p.id == self.data.profile, &p.name)
                        .clicked()
                    {
                        pick = Some(p.id.clone());
                        // 用鍵盤或輔助工具選取時，選單不會自己收起來。
                        ui.close();
                    }
                }
            });
            if let Some(id) = pick {
                self.switch_profile(&id);
            }
        });
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: false,
            undo: false,
            at: Instant::now(),
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: true,
            undo: false,
            at: Instant::now(),
        });
    }

    // ---- 查詢 ----

    /// `[from, to)` 期間可見的行程，跨日與全天在前。
    pub fn items(&mut self, from: NaiveDate, to: NaiveDate) -> Rc<[Item]> {
        if let Some(v) = self.items.get(&(from, to)) {
            return Rc::clone(v);
        }
        let mut out = vec![];
        for ev in self.data.events.iter().filter(|e| self.data.is_visible(e)) {
            out.extend(self.expand(ev, midnight(from), midnight(to)));
        }
        out.sort_by(|a, b| {
            let span = |i: &Item| (i.last_day() - i.first_day()).num_days();
            (
                a.first_day(),
                a.done,
                !a.is_bar(),
                -span(a),
                a.occ.start,
                &a.title,
            )
                .cmp(&(
                    b.first_day(),
                    b.done,
                    !b.is_bar(),
                    -span(b),
                    b.occ.start,
                    &b.title,
                ))
        });
        let rc: Rc<[Item]> = out.into();
        // 只有少數幾個範圍會用到；切很多月份後清掉重來即可。
        if self.items.len() > 24 {
            self.items.clear();
        }
        self.items.insert((from, to), Rc::clone(&rc));
        rc
    }

    fn expand(
        &self,
        ev: &Event,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> impl Iterator<Item = Item> + use<> {
        let tags: Vec<_> = ev.tags.iter().filter_map(|t| self.data.tag(t)).collect();
        let color = tags.first().map(|t| theme::color(t.color));
        let tags: Vec<String> = tags.iter().map(|t| t.name.clone()).collect();
        let occs = recur::expand(ev, from, to);
        // 絕大多數行程不在這段期間，沒有發生就不必複製內容。
        let ev = (!occs.is_empty()).then(|| ev.clone());
        let links: Rc<[Link]> = ev
            .as_ref()
            .map_or_default(|e| links::find(&[&e.title, &e.location, &e.notes]))
            .into();
        occs.into_iter()
            .zip(std::iter::repeat(ev))
            .filter_map(move |(occ, ev)| {
                let ev = ev?;
                Some(Item {
                    done: ev.is_done(occ.key),
                    occ,
                    color,
                    tags: tags.clone(),
                    all_day: ev.all_day,
                    read_only: ev.source.is_some(),
                    recurring: ev.rrule.is_some(),
                    remind_min: ev.remind_min,
                    todo: ev.todo,
                    title: ev.title,
                    location: ev.location,
                    links: Rc::clone(&links),
                })
            })
    }

    /// 某一天要列的事項：沒做完的在前，勾掉的在最後。
    /// 今天另外帶出過去沒做完的待辦；重複的待辦下一次還會出現，不往後帶。
    fn agenda(&mut self, d: NaiveDate) -> Rc<[Item]> {
        if let Some(v) = self.agendas.get(&d) {
            return Rc::clone(v);
        }
        let mut out: Vec<Item> = self.items(d, next_day(d)).to_vec();
        if d == self.today {
            let left = |e: &&Event| {
                e.todo && e.rrule.is_none() && e.done.is_empty() && e.start < midnight(d)
            };
            for ev in self
                .data
                .events
                .iter()
                .filter(left)
                .filter(|e| self.data.is_visible(e))
            {
                let from = ev.start - Duration::days(2);
                out.extend(self.expand(ev, from, midnight(d)).filter(|i| i.late(d)));
            }
        }
        out.sort_by_key(|i| (i.done, i.late(d), !i.all_day, i.occ.start));
        let rc: Rc<[Item]> = out.into();
        if self.agendas.len() > 24 {
            self.agendas.clear();
        }
        self.agendas.insert(d, Rc::clone(&rc));
        rc
    }

    /// 農曆與宜忌；有匯入農民曆的日子以匯入內容為準。
    fn lunar(&mut self, d: NaiveDate) -> Option<Rc<Lunar>> {
        if self.lunar.is_empty() {
            for (d, a) in self.data.almanac_index() {
                let day = lunar::of(d).map(|mut x| {
                    for (from, to) in [(a.good, &mut x.good), (a.bad, &mut x.bad)] {
                        if !from.is_empty() {
                            *to = from;
                        }
                    }
                    if !a.note.is_empty() {
                        x.festival = Some(a.note);
                    }
                    Rc::new(x)
                });
                self.lunar.insert(d, day);
            }
        }
        self.lunar
            .entry(d)
            .or_insert_with(|| lunar::of(d).map(Rc::new))
            .clone()
    }

    fn day_marks(&mut self) -> Rc<HashMap<NaiveDate, DayMark>> {
        Rc::clone(
            self.days
                .get_or_insert_with(|| Rc::new(self.data.day_index())),
        )
    }

    // ---- 定時工作（視窗收起時也會執行）----

    pub fn tick(&mut self, ctx: &Context) {
        let s = &self.data.settings;
        ctx.set_theme(match s.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        });
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        if (ctx.zoom_factor() - s.scale).abs() > 0.001 {
            ctx.set_zoom_factor(s.scale);
        }
        let now = Local::now().naive_local();
        if now.date() != self.today {
            // 換日：原本停在「今天」的話跟著前進。
            if self.selected == self.today {
                self.selected = now.date();
                self.month = now.date();
            }
            self.page.tear(self.today);
            self.today = now.date();
            self.agendas.clear();
            self.data.settings.last_seen = Some(self.today);
            self.save();
        }
        self.animate = self.data.settings.animate && platform::animations_on();
        while let Ok(d) = self.rx.try_recv() {
            self.apply_sync(d);
        }
        while let Ok(m) = self.file_rx.try_recv() {
            self.handle_file(m);
        }
        while let Ok(a) = self.update_rx.try_recv() {
            self.apply_update(a);
        }
        if self.auto_sync {
            self.sync_stale(ctx);
            self.check_update_daily(ctx);
        }
        self.check_reminders(now);
        self.check_soon(now);
        ctx.request_repaint_after(StdDuration::from_secs(20));
    }

    /// 今天的行程剩十分鐘、以及開始的當下，讓日曆紙晃一下。
    fn check_soon(&mut self, now: NaiveDateTime) -> bool {
        let Some(last) = self.last_soon.replace(now) else {
            return false;
        };
        let hit = self
            .agenda(self.today)
            .iter()
            .filter(|i| !i.all_day && !i.done)
            .any(|i| {
                [SOON_MIN, 0].iter().any(|m| {
                    let t = i.occ.start - Duration::minutes(*m);
                    last < t && t <= now
                })
            });
        if hit {
            self.page.ring();
        }
        hit
    }

    /// 工作列要輪播的內容。
    pub fn strip(&mut self) -> Feed {
        let s = &self.data.settings;
        if !s.strip {
            return Feed::default();
        }
        let (left, seconds, events) = (s.strip_left, s.strip_seconds, s.strip_events);
        let now = Local::now().naive_local();
        let today = self.today;
        let all = self.agenda(today);
        let wanted = || all.iter().filter(|i| i.todo || events);
        let lines = wanted()
            .filter(|i| !i.over(now))
            .map(|i| {
                let (mut text, urgent) = note(i, now);
                if !i.location.is_empty() {
                    text = format!("{text}　{}", i.location);
                }
                Line {
                    id: format!("{} {}", i.occ.event_id, i.occ.key),
                    title: i.title.clone(),
                    note: text,
                    color: i.color,
                    todo: i.todo,
                    urgent,
                }
            })
            .collect();
        let title = match (wanted().next().is_some(), events) {
            (true, _) => "今天都完成了",
            (_, true) => "今天沒有安排",
            _ => "今天沒有待辦",
        };
        let idle = Line {
            title: title.into(),
            note: self.date_line(),
            ..Default::default()
        };
        Feed {
            on: true,
            left,
            seconds,
            animate: self.animate,
            lines,
            idle,
        }
    }

    /// 今天的日期、星期，以及設定要顯示的節日、節氣或農曆。
    fn date_line(&mut self) -> String {
        let d = self.today;
        let lunar = self
            .lunar(d)
            .and_then(|l| self.data.settings.lunar_label(&l, Lunar::date))
            .unwrap_or_default();
        format!(
            "{}（{}）　{lunar}",
            d.format("%-m/%-d"),
            weekday_name(d.weekday())
        )
        .trim_end()
        .to_owned()
    }

    /// 停在工作列上時的完整清單。回傳這個視窗在螢幕上的範圍，以及點了什麼。
    pub fn peek_window(
        &mut self,
        ctx: &Context,
        at: [i32; 4],
        opacity: f32,
    ) -> ([i32; 4], Option<Act>) {
        let p = if ctx.theme() == egui::Theme::Dark {
            theme::DARK
        } else {
            theme::LIGHT
        };
        let rows = self.peek_rows(ctx, &p);
        let ppp = ctx.pixels_per_point();
        let work = platform::work_area();
        let tall = (work[3] - work[1]) as f32 / ppp;
        let list: f32 = rows.iter().map(|r| r.height).sum();
        let size = vec2(
            PEEK_WIDTH,
            (PEEK_HEAD + list.max(30.0) + 2.0 * PEEK_PAD)
                .min(tall * 0.7)
                .round(),
        );
        let px = [(size.x * ppp).round() as i32, (size.y * ppp).round() as i32];
        let gap = (8.0 * ppp) as i32;
        let x = ((at[0] + at[2] - px[0]) / 2)
            .min(work[2] - px[0] - gap)
            .max(work[0] + gap);
        // 工作列通常在下面；Windows 10 可以放到上面，清單就往下開。
        let y = if at[1] > i32::midpoint(work[1], work[3]) {
            at[1] - gap - px[1]
        } else {
            at[3] + gap
        };
        let builder = egui::ViewportBuilder::default()
            .with_title("今天的事項")
            .with_inner_size(size)
            .with_position(pos2(x as f32, y as f32) / ppp)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(false)
            .with_always_on_top();
        let act = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("peek"),
            builder,
            |ui, _| {
                ui.set_opacity(opacity);
                self.peek_ui(ui, &rows, &p)
            },
        );
        ([x, y, x + px[0], y + px[1]], act)
    }

    /// 清單的排版要先算好，視窗才能一開始就是對的高度。標題不截斷，太長就換行。
    fn peek_rows(&mut self, ctx: &Context, p: &Pal) -> Vec<PeekRow> {
        let now = Local::now().naive_local();
        let all = self.agenda(self.today);
        ctx.fonts_mut(|f| {
            all.iter()
                .map(|i| {
                    let over = i.over(now);
                    let (when, urgent) = if over && !i.todo {
                        (i.time_text(), false)
                    } else {
                        note(i, now)
                    };
                    let mut sub = vec![when, i.location.clone(), i.tags.join("、")];
                    sub.retain(|s| !s.is_empty());
                    let width = PEEK_WIDTH - 2.0 * PEEK_PAD - 28.0 - 4.0;
                    let title = f.layout(
                        i.title.clone(),
                        theme::bold(13.0),
                        if over { p.faint } else { p.text },
                        width,
                    );
                    let c = if urgent && !over { p.red } else { p.muted };
                    let sub = f.layout(sub.join("　"), theme::regular(11.5), c, width);
                    let line = |l: &Link| {
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            l.label(),
                            theme::regular(12.0),
                            p.link,
                        );
                        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                        f.layout_job(job)
                    };
                    let links: Vec<_> = i.links.iter().take(PEEK_LINKS).map(line).collect();
                    let below: f32 = links.iter().map(|g| g.size().y + 3.0).sum();
                    let height = (title.size().y + sub.size().y + below + 14.0).ceil();
                    PeekRow {
                        item: i.clone(),
                        title,
                        sub,
                        links,
                        height,
                    }
                })
                .collect()
        })
    }

    fn peek_ui(&mut self, ui: &mut Ui, rows: &[PeekRow], p: &Pal) -> Option<Act> {
        let window = ui.max_rect();
        ui.painter().rect(
            window.shrink(0.5),
            10.0,
            p.surface,
            Stroke::new(1.0, p.line),
            StrokeKind::Inside,
        );
        let inner = window.shrink(PEEK_PAD);
        let y = inner.top() + 9.0;
        let now = Local::now().naive_local();
        let left = rows.iter().filter(|r| !r.item.over(now)).count();
        let count = if left > 0 {
            format!("還有 {left} 項")
        } else {
            String::new()
        };
        let w = text_width(ui, &count, 11.5);
        let date = self.date_line();
        text_in(
            ui,
            pos2(inner.left() + 4.0, y),
            inner.width() - w - 20.0,
            &date,
            theme::bold(13.0),
            p.text,
        );
        text_in(
            ui,
            pos2(inner.right() - w - 4.0, y),
            w + 1.0,
            &count,
            theme::regular(11.5),
            p.muted,
        );
        ui.painter().hline(
            inner.x_range(),
            inner.top() + PEEK_HEAD - 7.0,
            Stroke::new(1.0, p.line),
        );
        let list = Rect::from_min_max(inner.min + vec2(0.0, PEEK_HEAD), inner.max);
        if rows.is_empty() {
            text_in(
                ui,
                list.left_top() + vec2(4.0, 13.0),
                list.width(),
                "今天沒有安排",
                theme::regular(12.5),
                p.muted,
            );
            return None;
        }
        let mut act = None;
        ui.scope_builder(UiBuilder::new().id_salt("peek").max_rect(list), |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for row in rows {
                        act = act.take().or(self.peek_row(ui, row, now, p));
                    }
                });
        });
        act
    }

    fn peek_row(&self, ui: &mut Ui, row: &PeekRow, now: NaiveDateTime, p: &Pal) -> Option<Act> {
        let i = &row.item;
        let (r, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), row.height), Sense::click());
        resp.widget_info(|| {
            WidgetInfo::labeled(
                Role::Button,
                true,
                format!("{} {}", i.title, row.sub.text()),
            )
        });
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(r, 6.0, p.hover);
        }
        let x = r.left() + 28.0;
        let top = r.top() + 6.0;
        let mut toggled = false;
        if i.todo {
            let line = row.title.rows.first().map_or(18.0, |r| r.height());
            let area =
                Rect::from_center_size(pos2(r.left() + 14.0, top + line / 2.0), Vec2::splat(22.0));
            toggled = check_box(ui, area, i, self.animate, p);
        } else {
            let color = if i.over(now) {
                p.faint
            } else {
                i.color.unwrap_or(p.faint)
            };
            let bar = Rect::from_min_max(
                pos2(r.left() + 12.5, top + 2.0),
                pos2(r.left() + 15.5, r.bottom() - 8.0),
            );
            ui.painter().rect_filled(bar, 1.5, color);
        }
        ui.painter()
            .galley(pos2(x, top), Arc::clone(&row.title), p.text);
        if i.done {
            for line in &row.title.rows {
                let b = line.rect().translate(vec2(x, top));
                ui.painter()
                    .hline(b.x_range(), b.center().y + 1.0, Stroke::new(1.0, p.faint));
            }
        }
        let mut y = top + row.title.size().y + 1.0;
        ui.painter()
            .galley(pos2(x, y), Arc::clone(&row.sub), p.muted);
        y += row.sub.size().y;
        for (g, l) in row.links.iter().zip(i.links.iter()) {
            y += 3.0;
            let area = Rect::from_min_size(pos2(x, y), g.size());
            let hot = open_on_click(ui, area, i, l);
            ui.painter().galley(area.min, Arc::clone(g), p.link);
            if hot {
                ui.painter().hline(
                    area.x_range(),
                    area.bottom() - 1.0,
                    Stroke::new(1.0, p.link),
                );
            }
            y += g.size().y;
        }
        if toggled {
            Some(Act::Toggle(i.clone()))
        } else {
            resp.clicked().then(|| Act::Open(i.clone()))
        }
    }

    pub fn modal_open(&self) -> bool {
        self.modal.is_some()
    }

    /// 目前的對話框至少要多大，以及不夠大時暫時放大成多大。
    pub fn modal_size(&self) -> (Vec2, Vec2) {
        match self.modal {
            Some(Modal::Settings(_)) => (vec2(600.0, 400.0), vec2(800.0, 580.0)),
            _ => (MODAL_MIN, vec2(500.0, 560.0)),
        }
    }

    /// 縮小鈕的說明：工作列沒有輪播時，要從通知區打開。
    fn minimize_label(&self) -> &'static str {
        if self.data.settings.strip && !self.strip_crowded {
            "縮小到工作列"
        } else {
            "縮小到通知區"
        }
    }

    fn check_reminders(&mut self, now: NaiveDateTime) {
        let Some(last) = self.last_check else {
            self.last_check = Some(now);
            self.save();
            return;
        };
        if now <= last {
            return;
        }
        // 關機期間錯過的只補一天內的。
        let from = last.max(now - Duration::days(1));
        let range = (self.today - Days::new(2), self.today + Days::new(16));
        let due: Vec<Item> = self
            .items(range.0, range.1)
            .iter()
            .filter(|i| !i.done && i.remind_at().is_some_and(|t| from < t && t <= now))
            .cloned()
            .collect();
        self.last_check = Some(now);
        if due.is_empty() {
            return;
        }
        self.page.ring();
        for i in due {
            let day = format!(
                "{}（{}）",
                i.first_day().format("%-m/%-d"),
                weekday_name(i.first_day().weekday())
            );
            self.reminders.push(Reminder {
                when: format!(
                    "{day} {}",
                    if i.todo {
                        i.when(i.first_day())
                    } else {
                        i.time_text()
                    }
                )
                .trim_end()
                .to_owned(),
                due: now,
                todo: i.todo.then(|| (i.occ.event_id.clone(), i.occ.key)),
                link: i.links.first().cloned(),
                title: i.title,
            });
        }
        self.save();
    }

    pub fn has_reminders(&self) -> bool {
        let now = Local::now().naive_local();
        self.reminders.iter().any(|r| r.due <= now)
    }

    fn sync_stale(&mut self, ctx: &Context) {
        let now = Local::now();
        let stale: Vec<String> = self
            .data
            .sources
            .iter()
            .filter(|s| s.enabled && !self.syncing.contains(&s.id))
            .filter(|s| {
                let every = match s.kind {
                    SourceKind::Url if sync::is_file(&s.url) => {
                        Duration::minutes(FILE_REFRESH_MINUTES)
                    }
                    SourceKind::Url => Duration::hours(URL_REFRESH_HOURS),
                    SourceKind::Holiday => Duration::days(HOLIDAY_REFRESH_DAYS),
                    SourceKind::DaysFile => return false,
                };
                let wait = every.to_std().map_or(RETRY, |e| e.min(RETRY));
                self.attempted.get(&s.id).is_none_or(|t| t.elapsed() > wait)
                    && s.last_sync.is_none_or(|t| now - t > every)
            })
            .map(|s| s.id.clone())
            .collect();
        for id in stale {
            self.start_sync(&id, ctx);
        }
    }

    pub fn start_sync(&mut self, id: &str, ctx: &Context) {
        let Some(s) = self.data.sources.iter().find(|s| s.id == id) else {
            return;
        };
        if !self.syncing.insert(id.to_owned()) {
            return;
        }
        self.attempted.insert(id.to_owned(), Instant::now());
        let (kind, url, year, ctx) = (s.kind, s.url.clone(), self.today.year(), ctx.clone());
        let job = move || match kind {
            SourceKind::Holiday => sync::fetch_holidays(year).map(Payload::Days),
            _ => sync::fetch_calendar(&url).map(Payload::Calendar),
        };
        sync::spawn(id.to_owned(), job, self.tx.clone(), move || {
            ctx.request_repaint();
        });
    }

    fn apply_sync(&mut self, d: Done) {
        self.syncing.remove(&d.source_id);
        let (ok, message) = match d.result {
            Ok(Payload::Calendar(p)) => {
                let warn = (!p.warnings.is_empty()).then(|| {
                    format!(
                        "已更新，但有 {} 則注意事項：{}",
                        p.warnings.len(),
                        p.warnings[0]
                    )
                });
                self.data.replace_source_events(&d.source_id, p.events);
                if let Some(s) = self.data.sources.iter_mut().find(|s| s.id == d.source_id) {
                    (s.days, s.almanac) = (p.days, p.almanac);
                }
                (true, warn)
            }
            Ok(Payload::Days(days)) => {
                self.data.merge_days(&d.source_id, days);
                (true, None)
            }
            // 失敗時保留上次的內容。
            Err(e) => (false, Some(format!("更新失敗，沿用上次內容：{e}"))),
        };
        if let Some(s) = self.data.sources.iter_mut().find(|s| s.id == d.source_id) {
            if ok {
                s.last_sync = Some(Local::now());
            }
            s.last_error = message;
        }
        self.touch();
    }

    // ---- 動作 ----

    pub fn new_event_on_selected(&mut self) {
        let todo = self.data.settings.quick_todo;
        let mut e = Editor::create(self.selected, Local::now().naive_local(), todo);
        e.draft.tags.extend(self.data.settings.default_tag.clone());
        self.modal = Some(Modal::Editor(Box::new(e)));
    }

    pub fn open_settings(&mut self) {
        self.modal = Some(Modal::Settings(SettingsUi::default()));
    }

    pub fn open_restore(&mut self, draft: RestoreDraft) {
        self.modal = Some(Modal::Restore(draft));
    }

    pub fn open_import(&mut self, draft: ImportDraft) {
        self.modal = Some(Modal::Import(draft));
    }

    fn select(&mut self, d: NaiveDate) {
        self.selected = d;
        if (d.year(), d.month()) != (self.month.year(), self.month.month()) {
            self.month = d;
        }
    }

    fn open(&mut self, i: &Item) {
        if let Some(ev) = self.data.events.iter().find(|e| e.id == i.occ.event_id) {
            self.modal = Some(Modal::Editor(Box::new(Editor::edit(
                ev,
                (i.occ.start, i.occ.end, i.occ.key),
            ))));
        }
    }

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Open(i) => self.open(&i),
            Act::Toggle(i) => self.set_done(&i.occ.event_id, i.occ.key, !i.done),
        }
    }

    /// 勾選或取消；訂閱來的待辦也能勾，狀態記在這台電腦。
    fn set_done(&mut self, id: &str, key: NaiveDateTime, on: bool) {
        let Some(ev) = self.data.events.iter_mut().find(|e| e.id == id) else {
            return;
        };
        ev.set_done(key, on);
        self.reminders
            .retain(|r| r.todo.as_ref().is_none_or(|(i, k)| i != id || *k != key));
        // 再按一次就能改回來；留著舊的復原點反而會把勾選一起還原。
        self.undo = None;
        self.touch();
        let today = self.agenda(self.today);
        let mut todos = today.iter().filter(|i| i.todo).peekable();
        if on && todos.peek().is_some() && todos.all(|i| i.done) {
            self.page.cheer();
        } else {
            self.page.nod();
        }
    }

    fn quick_add(&mut self) {
        let text = std::mem::take(&mut self.quick);
        if !self.add_quick(&text, self.selected, self.data.settings.quick_todo) {
            self.quick = text;
        }
    }

    /// 把行程移動幾天；重複行程只移動被拖曳的那一次。
    fn move_item(&mut self, i: &Item, days: i64) {
        let shift = Duration::days(days);
        let (occ, title) = (i.occ.clone(), i.title.clone());
        self.mutate(
            format!(
                "已把「{title}」移到 {}",
                (occ.start + shift).format("%-m/%-d")
            ),
            |data| {
                let Some(ev) = data.events.iter_mut().find(|e| e.id == occ.event_id) else {
                    return;
                };
                if ev.rrule.is_none() {
                    ev.start += shift;
                    ev.end += shift;
                    ev.done.iter_mut().for_each(|d| *d += shift);
                    return;
                }
                let done = if ev.is_done(occ.key) {
                    vec![occ.start + shift]
                } else {
                    vec![]
                };
                ev.exdates.push(occ.key);
                let single = Event {
                    id: new_id(),
                    uid: None,
                    tz: None,
                    rrule: None,
                    exdates: vec![],
                    done,
                    start: occ.start + shift,
                    end: occ.end + shift,
                    ..ev.clone()
                };
                data.events.push(single);
            },
        );
    }

    fn finish_editor(&mut self, e: Editor, out: &Outcome) -> Option<Modal> {
        let id = e.original.as_ref().map(|o| o.id.clone());
        let title = e.draft.title.trim().to_owned();
        match out {
            Outcome::Keep => return Some(Modal::Editor(Box::new(e))),
            Outcome::Close => {}
            Outcome::Save => match e.finish() {
                Err(m) => {
                    self.error(m);
                    return Some(Modal::Editor(Box::new(e)));
                }
                Ok(ev) => {
                    let (key, single) = (e.key, e.only_this);
                    let day = ev.start.date();
                    let verb = if id.is_some() {
                        "已更新"
                    } else {
                        "已新增"
                    };
                    self.mutate(format!("{verb}「{title}」"), |data| {
                        match data.events.iter_mut().find(|x| Some(&x.id) == id.as_ref()) {
                            Some(old) if single => {
                                old.exdates.extend(key);
                                data.events.push(ev);
                            }
                            Some(old) => *old = ev,
                            None => data.events.push(ev),
                        }
                    });
                    self.select(day);
                }
            },
            Outcome::Delete => {
                let (key, single) = (e.key, e.only_this);
                self.mutate(format!("已刪除「{title}」"), |data| {
                    if single {
                        if let Some(old) =
                            data.events.iter_mut().find(|x| Some(&x.id) == id.as_ref())
                        {
                            old.exdates.extend(key);
                        }
                    } else {
                        data.events.retain(|x| Some(&x.id) != id.as_ref());
                    }
                });
            }
            Outcome::Copy => {
                if let Some(o) = e.original {
                    let ev = Event {
                        id: new_id(),
                        uid: None,
                        source: None,
                        ..o
                    };
                    let kind = if ev.todo { "待辦" } else { "行程" };
                    self.mutate(format!("已複製「{title}」到我的{kind}"), |data| {
                        data.events.push(ev);
                    });
                }
            }
        }
        None
    }

    // ---- 畫面 ----

    pub fn root(&mut self, ui: &mut Ui) {
        let p = Pal::of(ui);
        let window = ui.max_rect();
        let (panel, rect) = match self.stage {
            Some(s) => {
                let x = if s.far[0] {
                    s.panel.right() - s.size.x
                } else {
                    s.panel.left()
                };
                let y = if s.far[1] {
                    s.panel.bottom() - s.size.y
                } else {
                    s.panel.top()
                };
                (s.panel, Rect::from_min_size(pos2(x, y), s.size))
            }
            None => (window, window),
        };
        let view = view_of(rect.width(), rect.height());
        // 視窗還在縮放時先畫原本的畫面，停下來才換成設定頁。
        let settings = matches!(self.modal, Some(Modal::Settings(_)))
            && self.stage.is_none()
            && !self.resizing;
        // 只剩日曆紙時不畫底板，讓桌面透出來。
        let solo = view == View::Day && rect.width() < SOLO && !settings;
        if !solo {
            let opacity = if settings {
                100
            } else {
                self.data.settings.opacity.clamp(30, 100)
            };
            let alpha = (f32::from(opacity) * 2.55).round() as u8;
            let bg = Color32::from_rgba_unmultiplied(p.bg.r(), p.bg.g(), p.bg.b(), alpha);
            ui.painter().rect(
                panel.shrink(0.5),
                10.0,
                bg,
                Stroke::new(1.0, p.line),
                StrokeKind::Inside,
            );
        }
        if let Some(s) = self.stage {
            ui.set_clip_rect(s.panel);
            ui.set_opacity(s.opacity);
        }

        let dropped = ui.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.handle_file(FileMsg::Import(path));
        }
        if self.modal.is_none() {
            self.shortcuts(ui.ctx());
            self.menu |=
                ui.input(|i| i.pointer.secondary_released()) && !Popup::is_any_open(ui.ctx());
        }

        match (settings.then(|| self.modal.take()).flatten(), view) {
            (Some(Modal::Settings(s)), _) => {
                let next = self.settings_page(ui, rect, s);
                // 設定頁裡可能已經開了另一個（例如匯入），以新開的為準。
                self.modal = self.modal.take().or(next);
            }
            (_, View::Day) => self.day_view(ui, rect, &p),
            (_, View::Month) => self.month_view(ui, rect, &p),
            (_, View::Full) => self.full_view(ui, rect, &p),
        }
        if self.stage.is_some() || self.resizing {
            return;
        }
        if !self.data.settings.locked {
            resize_handles(ui, rect);
        }
        self.show_modal(ui.ctx());
        // 只看當天時地方太小，一般訊息不顯示；錯誤要讓人看到。
        if view != View::Day
            || (!solo && self.toast.as_ref().is_some_and(|t| t.error))
            || self.modal.is_some()
        {
            self.show_toast(ui.ctx(), rect, &p);
        }
    }

    fn full_view(&mut self, ui: &mut Ui, rect: Rect, p: &Pal) {
        let inner = rect.shrink2(vec2(14.0, 10.0));
        let header = Rect::from_min_size(inner.min, vec2(inner.width(), 36.0));
        self.header(ui, header, rect, p);
        let footer = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 26.0), inner.max);
        let body = Rect::from_min_max(
            pos2(inner.left(), header.bottom() + 6.0),
            pos2(inner.right(), footer.top() - 6.0),
        );
        let (grid, panel) = if !self.show_panel && self.search.is_none() {
            (body, None)
        } else if body.width() >= 600.0 {
            let x = body.right() - (body.width() * 0.32).clamp(220.0, 320.0);
            (
                Rect::from_min_max(body.min, pos2(x - 14.0, body.bottom())),
                Some(Rect::from_min_max(pos2(x, body.top()), body.max)),
            )
        } else {
            let y = body.top() + body.height() * 0.58;
            (
                Rect::from_min_max(body.min, pos2(body.right(), y - 8.0)),
                Some(Rect::from_min_max(pos2(body.left(), y), body.max)),
            )
        };
        self.month_grid(ui, grid, p);
        if let Some(r) = panel {
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("area-0")
                    .max_rect(r)
                    .layout(Layout::top_down(Align::Min)),
                |ui| self.side_panel(ui, p),
            );
        }
        self.tag_bar(ui, footer, p);
    }

    /// 可拖曳視窗的底層區域；要最先放，後面的元件才會優先收到點擊。
    pub fn drag_area(&self, ui: &Ui, r: Rect) -> egui::Response {
        let drag = ui.interact(r, Id::unique("titlebar"), Sense::click_and_drag());
        if drag.drag_started() {
            self.drag_window(ui);
        }
        drag
    }

    fn drag_window(&self, ui: &Ui) {
        if !self.data.settings.locked {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }

    /// 只有今天：左邊一張日曆紙，右邊是今天的行程；再窄就只剩日曆紙。
    fn day_view(&mut self, ui: &mut Ui, rect: Rect, p: &Pal) {
        if self.drag_area(ui, rect).double_clicked() {
            self.want = Some(View::Full);
        }
        let (today, now) = (self.today, Local::now().naive_local());
        let items = self.agenda(today);
        let lunar = self.lunar(today);
        let mark = self.day_marks().get(&today).cloned();
        let off = mark.as_ref().map_or(is_weekend(today), |m| m.off);
        let solo = rect.width() < SOLO;
        let h = if solo {
            (rect.height() - 20.0)
                .min((rect.width() - 20.0) / 0.86)
                .max(40.0)
        } else {
            (rect.height() - 30.0).clamp(48.0, 106.0)
        };
        let size = vec2(h * 0.86, h);
        let sheet = if solo {
            Rect::from_center_size(rect.center(), size)
        } else {
            Rect::from_min_size(rect.min + vec2(16.0, 14.0), size)
        };

        let resp = ui.interact(sheet, Id::unique("page"), Sense::click_and_drag());
        let label = format!("{}月{}日，點一下展開月曆", today.month(), today.day());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if resp.drag_started() {
            self.drag_window(ui);
        }
        if resp.clicked() {
            self.want = Some(View::Month);
        }
        let near = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|q| rect.contains(*q));
        let lean = near.map_or(0.0, |q| (q.x - sheet.center().x) / (sheet.width() * 1.5));
        self.page.update(ui.ctx(), self.animate, lean);
        let hot = resp.hovered() || resp.has_focus();
        let fold = if self.animate {
            ui.ctx()
                .animate_bool_with_time(Id::unique("page-fold"), hot, 0.167)
        } else {
            f32::from(u8::from(hot))
        };
        let left = items.iter().filter(|i| !i.over(now)).count();
        let dots = if solo {
            items
                .iter()
                .filter(|i| !i.over(now))
                .take(4)
                .map(|i| i.color.unwrap_or(p.faint))
                .collect()
        } else {
            vec![]
        };
        let face = Face {
            date: today,
            off,
            lunar: lunar
                .as_ref()
                .and_then(|l| self.data.settings.lunar_label(l, Lunar::date))
                .unwrap_or_default(),
            dots,
            alert: solo && self.toast.as_ref().is_some_and(|t| t.error),
        };
        self.page.paint(ui.painter(), sheet, fold, &face, p);
        if solo {
            return;
        }

        let x = sheet.right() + 14.0;
        let bar = Rect::from_min_max(
            pos2(x, rect.top() + 8.0),
            pos2(rect.right() - 8.0, rect.top() + 30.0),
        );
        let mut typing = self.day_input;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("day-bar")
                .max_rect(bar)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if theme::icon_button_sized(ui, Icon::Minimize, self.minimize_label(), 22.0)
                    .clicked()
                {
                    self.minimize = true;
                }
                if theme::icon_button_sized(ui, Icon::Expand, "完整大小", 22.0).clicked() {
                    self.want = Some(View::Full);
                }
                if theme::icon_button_sized(ui, Icon::Down, "展開月曆", 22.0).clicked() {
                    self.want = Some(View::Month);
                }
                let (icon, name) = if typing {
                    (Icon::Close, "取消新增")
                } else {
                    (Icon::Plus, "新增")
                };
                if theme::icon_button_sized(ui, icon, name, 22.0).clicked() {
                    typing = !typing;
                }
            },
        );
        let (note, color) = match &mark {
            Some(m) if !m.name.is_empty() => (m.name.clone(), if m.off { p.red } else { p.muted }),
            _ if left == 0 => (String::new(), p.muted),
            _ => (format!("剩 {left} 項"), p.muted),
        };
        let mut room = bar.with_max_x(bar.right() - 96.0);
        // 兩個都放得下才並排；放不下時假日名稱優先，其次是設定檔。
        let chip = match self.data.active_profile() {
            Some(x) if self.data.profiles.len() > 1 => text_width(ui, &x.name, 11.5) + 18.0,
            _ => 0.0,
        };
        let both = chip + text_width(ui, &note, 12.0) <= room.width();
        let holiday = color == p.red;
        if both || !holiday {
            let layout = Layout::left_to_right(Align::Center);
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("day-profile")
                    .max_rect(room)
                    .layout(layout),
                |ui| {
                    self.profile_menu(ui, 11.5, room.width());
                },
            );
            room.min.x += chip;
        }
        if room.width() > 24.0 && (both || holiday || chip == 0.0) {
            text_in(
                ui,
                room.left_center(),
                room.width(),
                &note,
                theme::regular(12.0),
                color,
            );
        }

        let width = rect.right() - 10.0 - x;
        let mut top = bar.bottom() + 4.0;
        if typing {
            let field = Rect::from_min_size(pos2(x, top), vec2(width, 26.0));
            typing = self.day_field(ui, field, !self.day_input);
            top = field.bottom() + 4.0;
        }
        self.day_input = typing;

        // 拉高之後，下面多出來的地方放宜忌。
        let mut bottom = rect.bottom() - 8.0;
        if let Some(l) =
            lunar.filter(|_| self.data.settings.almanac && bottom - sheet.bottom() > 50.0)
        {
            bottom -= 42.0;
            let area = Rect::from_min_max(
                pos2(sheet.left(), bottom + 4.0),
                pos2(rect.right() - 12.0, rect.bottom() - 6.0),
            );
            ui.painter()
                .hline(area.x_range(), bottom, Stroke::new(1.0, p.line));
            almanac_lines(ui, area, &l, p);
        }

        let slots = ((bottom - top) / LINE).max(0.0) as usize;
        let (lines, more) = day_lines(&items, now, slots);
        let row = |k: usize| Rect::from_min_size(pos2(x, top + k as f32 * LINE), vec2(width, LINE));
        let mut act = None;
        for (k, i) in lines.iter().enumerate() {
            act = day_line(ui, row(k), i, now, self.animate, p).or(act);
        }
        let hidden = items.iter().filter(|i| i.late(today)).count()
            - lines.iter().filter(|i| i.late(today)).count();
        let tail = match (lines.is_empty(), more) {
            (_, 1..) if hidden > 0 => format!("還有 {more} 項，{hidden} 項逾期"),
            (_, 1..) => format!("還有 {more} 項"),
            (true, _) if items.is_empty() => "今天沒有待辦或行程".into(),
            (true, _) => "今天的事都完成了".into(),
            _ => String::new(),
        };
        if slots > 0 {
            text_in(
                ui,
                row(lines.len()).left_center(),
                width,
                &tail,
                theme::regular(12.0),
                p.muted,
            );
        }
        if let Some(a) = act {
            self.selected = today;
            self.act(a);
        }
    }

    /// 懸浮窗裡直接輸入；回傳是否繼續開著。
    fn day_field(&mut self, ui: &mut Ui, r: Rect, opened: bool) -> bool {
        let hint = if self.data.settings.quick_todo {
            "待辦，如 14:30 交報告"
        } else {
            "行程，如 14:30 開會"
        };
        let edit = TextEdit::singleline(&mut self.quick)
            .hint_text(hint)
            .margin(vec2(6.0, 4.0))
            .font(theme::regular(12.5));
        let q = theme::named(ui.put(r, edit), "新增到今天");
        if opened {
            q.request_focus();
        }
        if !q.lost_focus() {
            return true;
        }
        if ui.input(|i| i.key_pressed(Key::Enter)) && !self.quick.trim().is_empty() {
            self.selected = self.today;
            self.quick_add();
            q.request_focus();
            return true;
        }
        false
    }

    /// 小月曆：日期下方以色點表示行程，再下面是選取日的清單。
    fn month_view(&mut self, ui: &mut Ui, rect: Rect, p: &Pal) {
        let inner = rect.shrink2(vec2(12.0, 8.0));
        let header = Rect::from_min_size(inner.min, vec2(inner.width(), 30.0));
        self.drag_area(
            ui,
            Rect::from_min_max(rect.min, pos2(rect.right(), header.bottom())),
        );
        // 視窗窄，或還要放設定檔名稱時，標題列排緊一點。
        let tight = inner.width()
            < if self.data.profiles.len() > 1 {
                340.0
            } else {
                250.0
            };
        let (title, icon) = if tight { (14.0, 22.0) } else { (15.0, 26.0) };
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("month-bar")
                .max_rect(header)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                self.month_title(ui, p, title, icon);
                self.profile_menu(
                    ui,
                    11.5,
                    (ui.available_width() - 4.0 * icon - 2.0).min(90.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button_sized(ui, Icon::Minimize, self.minimize_label(), icon)
                        .clicked()
                    {
                        self.minimize = true;
                    }
                    if theme::icon_button_sized(ui, Icon::Expand, "完整大小", icon).clicked() {
                        self.want = Some(View::Full);
                    }
                    if theme::icon_button_sized(ui, Icon::Up, "縮小成當天", icon).clicked() {
                        self.want = Some(View::Day);
                    }
                    if theme::icon_button_sized(ui, Icon::Plus, "新增", icon).clicked() {
                        self.new_event_on_selected();
                    }
                });
            },
        );

        let (first, weeks) = month_range(self.month, self.data.settings.week_start());
        let items = self.items(first, first + Days::new(weeks as u64 * 7));
        let marks = self.day_marks();
        let top = header.bottom() + 24.0;
        let room = inner.bottom() - top;
        // 放得下清單時月曆約佔六成，否則整塊都給月曆。
        let row = if room > 6.0 * 26.0 + 110.0 {
            (room * 0.6 / 6.0).clamp(26.0, 40.0)
        } else {
            room / weeks as f32
        };
        let col = inner.width() / 7.0;
        let s = &self.data.settings;
        let with_lunar = (s.lunar || s.terms || s.festivals) && row >= 32.0;
        for i in 0..7 {
            let d = first + Days::new(i);
            let c = if is_weekend(d) { p.red } else { p.muted };
            let at = pos2(inner.left() + (i as f32 + 0.5) * col, top - 11.0);
            ui.painter().text(
                at,
                egui::Align2::CENTER_CENTER,
                weekday_name(d.weekday()),
                theme::regular(11.0),
                c,
            );
        }
        for i in 0..weeks * 7 {
            let d = first + Days::new(i as u64);
            let at = pos2(
                inner.left() + (i % 7) as f32 * col,
                top + (i / 7) as f32 * row,
            );
            let c = Rect::from_min_size(at, vec2(col, row));
            let resp = ui.interact(c, Id::unique(("day", d)), Sense::click());
            resp.widget_info(|| {
                WidgetInfo::selected(Role::Button, true, d == self.selected, d.to_string())
            });
            if resp.clicked() {
                self.selected = d;
            }
            if resp.double_clicked() {
                self.new_event_on_selected();
            }
            let off = marks.get(&d).map_or(is_weekend(d), |m| m.off);
            let outside = d.month() != self.month.month();
            // 有農曆時圓圈要包住兩行字。
            let ring = pos2(c.center().x, c.top() + row * 0.44);
            let radius = if with_lunar {
                (row * 0.43).min(col / 2.0)
            } else {
                (row * 0.36).min(13.0)
            };
            let num = if with_lunar {
                ring - vec2(0.0, row * 0.12)
            } else {
                ring
            };
            let lunar = if with_lunar { self.lunar(d) } else { None };
            let g = ui.painter();
            if d == self.today {
                g.circle_filled(ring, radius, p.text);
            } else if d == self.selected || resp.hovered() {
                g.circle_filled(
                    ring,
                    radius,
                    if d == self.selected {
                        p.selected
                    } else {
                        p.hover
                    },
                );
            }
            if d == self.selected && d == self.today {
                g.circle_stroke(ring, radius + 1.5, Stroke::new(1.0, p.text));
            }
            let color = match (d == self.today, outside, off) {
                (true, _, _) => p.bg,
                (_, true, _) => p.faint,
                (_, _, true) => p.red,
                _ => p.text,
            };
            let font = if d == self.today {
                theme::bold(12.5)
            } else {
                theme::regular(12.5)
            };
            g.text(num, egui::Align2::CENTER_CENTER, d.day(), font, color);
            if let Some(l) = lunar {
                let s = &self.data.settings;
                let plain = s.special(&l).is_none() && (color == p.text || color == p.red);
                let at = pos2(num.x, ring.y + row * 0.2);
                if let Some(t) = s.lunar_label(&l, Lunar::plain) {
                    g.text(
                        at,
                        egui::Align2::CENTER_CENTER,
                        t,
                        theme::regular(9.0),
                        if plain { p.muted } else { color },
                    );
                }
            }
            let on: Vec<_> = items
                .iter()
                .filter(|x| x.on(d) && !x.done)
                .take(3)
                .collect();
            for (k, x) in on.iter().enumerate() {
                let x0 = num.x + (k as f32 - (on.len() as f32 - 1.0) / 2.0) * 5.0;
                let dot = if outside {
                    p.faint
                } else {
                    x.color.unwrap_or(p.muted)
                };
                g.circle_filled(
                    pos2(x0, c.top() + row * if with_lunar { 0.95 } else { 0.9 }),
                    1.8,
                    dot,
                );
            }
            if let Some(m) = marks.get(&d).filter(|m| !m.name.is_empty()) {
                resp.on_hover_text(&m.name);
            }
        }
        let list = Rect::from_min_max(
            pos2(inner.left(), top + weeks as f32 * row + 8.0),
            inner.max,
        );
        if list.height() > 60.0 {
            ui.painter()
                .hline(inner.x_range(), list.top() - 2.0, Stroke::new(1.0, p.line));
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("month-list")
                    .max_rect(list.with_min_y(list.top() + 6.0))
                    .layout(Layout::top_down(Align::Min)),
                |ui| self.side_panel(ui, p),
            );
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k) && i.modifiers.is_none());
        for (k, d) in [
            (Key::ArrowLeft, -1),
            (Key::ArrowRight, 1),
            (Key::ArrowUp, -7),
            (Key::ArrowDown, 7),
        ] {
            if pressed(k) {
                self.select(self.selected + Duration::days(d));
            }
        }
        for (k, m) in [(Key::PageUp, -1), (Key::PageDown, 1)] {
            if pressed(k) {
                self.month = add_months(self.month, m);
            }
        }
        if pressed(Key::M) {
            let r = ctx.content_rect();
            self.want = Some(if view_of(r.width(), r.height()) == View::Day {
                View::Month
            } else {
                View::Day
            });
        }
        if pressed(Key::P) && self.data.profiles.len() > 1 {
            self.next_profile();
        }
        if pressed(Key::T) {
            self.select(self.today);
        }
        if pressed(Key::N) {
            self.new_event_on_selected();
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Z)) {
            self.undo();
        }
    }

    fn header(&mut self, ui: &mut Ui, r: Rect, window: Rect, p: &Pal) {
        self.drag_area(
            ui,
            Rect::from_min_max(window.min, pos2(window.right(), r.bottom())),
        );
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("area-1")
                .max_rect(r)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                self.month_title(ui, p, 20.0, 28.0);
                if ui.button("今天").clicked() {
                    self.select(self.today);
                }
                // 右邊留給六個圖示鈕。
                self.profile_menu(
                    ui,
                    13.0,
                    (ui.available_width() - 6.0 * 32.0 - 8.0).min(110.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Minimize, self.minimize_label()).clicked() {
                        self.minimize = true;
                    }
                    if theme::icon_button(ui, Icon::Up, "縮小成當天").clicked() {
                        self.want = Some(View::Day);
                    }
                    if theme::icon_button(ui, Icon::Gear, "設定").clicked() {
                        self.open_settings();
                    }
                    if theme::icon_button(ui, Icon::Panel, "顯示或收起清單").clicked() {
                        self.show_panel = !self.show_panel;
                    }
                    if theme::icon_button(ui, Icon::Search, "搜尋").clicked() {
                        self.search = if self.search.is_some() {
                            None
                        } else {
                            Some(String::new())
                        };
                        self.search_focus = self.search.is_some();
                    }
                    if theme::icon_button(ui, Icon::Plus, "新增").clicked() {
                        self.new_event_on_selected();
                    }
                });
            },
        );
    }

    /// 年月標題（點開可選月份）與前後月按鈕。
    fn month_title(&mut self, ui: &mut Ui, p: &Pal, size: f32, arrow: f32) {
        let title = egui::RichText::new(format!("{}年{}月", self.month.year(), self.month.month()))
            .font(theme::bold(size))
            .color(p.text);
        let t = ui
            .add(egui::Button::new(title).frame(false))
            .on_hover_text("選擇年月");
        Popup::menu(&t)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.month_picker(ui));
        if theme::icon_button_sized(ui, Icon::Prev, "上個月", arrow)
            .on_hover_text("上個月")
            .clicked()
        {
            self.month = add_months(self.month, -1);
        }
        if theme::icon_button_sized(ui, Icon::Next, "下個月", arrow)
            .on_hover_text("下個月")
            .clicked()
        {
            self.month = add_months(self.month, 1);
        }
    }

    fn month_picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if theme::icon_button(ui, Icon::Prev, "上一年").clicked() {
                self.month = add_months(self.month, -12);
            }
            ui.label(
                egui::RichText::new(format!("{}年", self.month.year())).font(theme::bold(14.0)),
            );
            if theme::icon_button(ui, Icon::Next, "下一年").clicked() {
                self.month = add_months(self.month, 12);
            }
        });
        egui::Grid::new("months")
            .spacing(vec2(4.0, 4.0))
            .show(ui, |ui| {
                for m in 1..=12u32 {
                    let b = egui::Button::new(format!("{m}月"))
                        .selected(m == self.month.month())
                        .min_size(vec2(48.0, 28.0));
                    if ui.add(b).clicked() {
                        self.month = add_months(self.month, m as i32 - self.month.month() as i32);
                        ui.close();
                    }
                    if m % 4 == 0 {
                        ui.end_row();
                    }
                }
            });
    }

    fn month_grid(&mut self, ui: &mut Ui, r: Rect, p: &Pal) {
        let (first, weeks) = month_range(self.month, self.data.settings.week_start());
        let items = self.items(first, first + Days::new(weeks as u64 * 7));
        let marks = self.day_marks();
        let col = r.width() / 7.0;
        let top = r.top() + 22.0;
        let row = (r.bottom() - top) / weeks as f32;
        let cell = |i: usize| {
            Rect::from_min_size(
                pos2(r.left() + (i % 7) as f32 * col, top + (i / 7) as f32 * row),
                vec2(col, row),
            )
        };
        let is_off = |d: NaiveDate| marks.get(&d).map_or(is_weekend(d), |m| m.off);

        for i in 0..7 {
            let d = first + Days::new(i);
            let c = if is_weekend(d) { p.red } else { p.muted };
            text_in(
                ui,
                pos2(r.left() + i as f32 * col + 8.0, r.top() + 10.0),
                col,
                weekday_name(d.weekday()),
                theme::regular(11.5),
                c,
            );
        }

        let hover = ui.input(|i| i.pointer.hover_pos());
        let target = hover.filter(|h| r.contains(*h) && h.y >= top).map(|h| {
            first
                + Days::new(
                    (((h.y - top) / row) as u64).min(weeks as u64 - 1) * 7
                        + (((h.x - r.left()) / col) as u64).min(6),
                )
        });
        for i in 0..weeks * 7 {
            let d = first + Days::new(i as u64);
            let c = cell(i);
            let resp = ui.interact(c, Id::unique(("day", d)), Sense::click());
            resp.widget_info(|| {
                WidgetInfo::selected(Role::Button, true, d == self.selected, d.to_string())
            });
            let g = ui.painter();
            let dropping = self.drag.is_some() && target == Some(d);
            if d == self.selected || dropping {
                g.rect_filled(c.shrink(1.0), 6.0, p.selected);
            } else if resp.hovered() {
                g.rect_filled(c.shrink(1.0), 6.0, p.hover);
            }
            g.hline(c.x_range(), c.top(), Stroke::new(1.0, p.line));
            if resp.clicked() {
                self.selected = d;
            }
            if resp.double_clicked() {
                self.new_event_on_selected();
            }

            let outside = d.month() != self.month.month();
            let mark = marks.get(&d);
            let num = pos2(c.left() + 14.0, c.top() + 13.0);
            let color = match (d == self.today, outside, is_off(d)) {
                (true, _, _) => p.bg,
                (_, true, _) => p.faint,
                (_, _, true) => p.red,
                _ => p.text,
            };
            if d == self.today {
                g.circle_filled(num, 10.5, p.text);
            }
            g.text(
                num,
                egui::Align2::CENTER_CENTER,
                d.day(),
                if d == self.today {
                    theme::bold(12.5)
                } else {
                    theme::regular(12.5)
                },
                color,
            );
            let makeup = mark.is_some_and(|m| !m.off) && is_weekend(d);
            let note = match mark {
                Some(m) if !m.name.is_empty() => m.name.as_str(),
                _ if makeup => "上班",
                _ => "",
            };
            let mut used = 28.0;
            if !note.is_empty() {
                let c2 = if outside {
                    p.faint
                } else if makeup {
                    p.muted
                } else {
                    p.red
                };
                used += text_in(
                    ui,
                    pos2(c.left() + 28.0, c.top() + 13.0),
                    col - 32.0,
                    note,
                    theme::regular(11.0),
                    c2,
                );
                if col < 70.0 {
                    resp.on_hover_text(note);
                }
            }
            if let Some(l) = self.lunar(d) {
                // 假日名稱已經寫了同一個節日時，改寫農曆日期。
                let s = &self.data.settings;
                let special = s.special(&l).filter(|s| !note.contains(s));
                let text = special.map_or_else(
                    || if s.lunar { l.plain() } else { String::new() },
                    Into::into,
                );
                let c2 = if special.is_some() && !outside {
                    p.muted
                } else {
                    p.faint
                };
                let g = ui.painter().layout_no_wrap(text, theme::regular(10.5), c2);
                // 放不下就不寫，日期和假日名稱比較重要。
                if used + g.size().x + 10.0 <= col {
                    let at = pos2(
                        c.right() - 6.0 - g.size().x,
                        c.top() + 13.0 - g.size().y / 2.0,
                    );
                    ui.painter().galley(at, g, c2);
                }
            }
        }

        let slots = ((row - 27.0) / ROW).max(0.0) as usize;
        let mut dropped = None;
        for w in 0..weeks {
            let start = first + Days::new(w as u64 * 7);
            let end = start + Days::new(6);
            let week: Vec<&Item> = items
                .iter()
                .filter(|i| i.first_day() <= end && i.last_day() >= start)
                .collect();
            let spans: Vec<_> = week
                .iter()
                .map(|i| {
                    (
                        (i.first_day().max(start) - start).num_days() as usize,
                        (i.last_day().min(end) - start).num_days() as usize,
                    )
                })
                .collect();
            let (rows, more) = pack_week(&spans, slots);
            for ((i, &(a, b)), lane) in week.iter().zip(&spans).zip(&rows) {
                let Some(lane) = lane else { continue };
                let y = cell(w * 7).top() + 25.0 + *lane as f32 * ROW;
                let bar = Rect::from_min_max(
                    pos2(cell(a).left() + 3.0, y),
                    pos2(cell(b).right() - 3.0, y + ROW - 2.0),
                );
                let id = Id::unique(("item", &i.occ.event_id, i.occ.key, w));
                let resp = ui.interact(
                    bar,
                    id,
                    if i.read_only {
                        Sense::click()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &i.title));
                paint_chip(
                    ui,
                    bar,
                    i,
                    p,
                    &Chip {
                        hot: resp.hovered(),
                        starts: i.first_day() >= start,
                        ends: i.last_day() <= end,
                    },
                );
                if resp.clicked() {
                    self.selected = start + Days::new(a as u64);
                    self.open(i);
                }
                if resp.drag_started()
                    && let Some(at) = ui.input(|x| x.pointer.press_origin())
                {
                    let grabbed = start + Days::new((((at.x - r.left()) / col) as u64).min(6));
                    self.drag = Some(((*i).clone(), grabbed));
                }
                if resp.drag_stopped() {
                    dropped = target;
                }
                resp.on_hover_text(format!(
                    "{}\n{}{}",
                    i.title,
                    i.time_text(),
                    if i.location.is_empty() {
                        String::new()
                    } else {
                        format!("\n{}", i.location)
                    }
                ));
            }
            for (k, n) in more.iter().enumerate().filter(|(_, n)| **n > 0) {
                let c = cell(w * 7 + k);
                let y = c.top() + 25.0 + (slots.saturating_sub(1)) as f32 * ROW + 8.0;
                let text = if col < 64.0 {
                    format!("+{n}")
                } else {
                    format!("還有 {n} 項")
                };
                text_in(
                    ui,
                    pos2(c.left() + 8.0, y),
                    col - 12.0,
                    &text,
                    theme::regular(11.0),
                    p.muted,
                );
            }
        }

        if let Some((i, from)) = self.drag.clone() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(h) = hover {
                let ghost = Rect::from_min_size(h + vec2(8.0, 6.0), vec2(col - 6.0, ROW - 2.0));
                let whole = Chip {
                    hot: true,
                    starts: true,
                    ends: true,
                };
                paint_chip(ui, ghost, &i, p, &whole);
            }
            if !ui.input(|x| x.pointer.any_down()) {
                self.drag = None;
                if let Some(to) = dropped.filter(|t| *t != from) {
                    self.move_item(&i, (to - from).num_days());
                }
            }
        }
    }

    fn side_panel(&mut self, ui: &mut Ui, p: &Pal) {
        if self.search.is_some() {
            return self.search_panel(ui, p);
        }
        let d = self.selected;
        // 矮的時候先省掉宜忌，再省掉農曆，把位置留給清單。
        let tall = ui.available_height();
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("{}月{}日", d.month(), d.day()))
                    .font(theme::bold(16.0))
                    .color(p.text),
            );
            ui.label(
                egui::RichText::new(format!("週{}", weekday_name(d.weekday()))).color(p.muted),
            );
            if let Some(m) = self.day_marks().get(&d) {
                let (t, c) = match (m.off, m.name.as_str()) {
                    (true, "") if is_weekend(d) => ("", p.muted),
                    (true, "") => ("放假", p.red),
                    (true, n) => (n, p.red),
                    (false, "") if is_weekend(d) => ("上班", p.muted),
                    (false, n) => (n, p.muted),
                };
                ui.label(egui::RichText::new(t).color(c));
            }
        });
        if let Some(l) = self.lunar(d).filter(|_| tall >= 150.0) {
            let s = &self.data.settings;
            let mut line = if s.lunar {
                format!("農曆{}　{}年（{}）　", l.date(), l.year, l.animal)
            } else {
                String::new()
            };
            line += s.special(&l).unwrap_or_default();
            if !line.is_empty() {
                ui.label(small(p, line.trim_end()));
            }
            if self.data.settings.almanac && tall >= 190.0 {
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                almanac_lines(ui, r, &l, p);
                resp.on_hover_text(format!("宜　{}\n忌　{}", l.good, l.bad));
            }
        }
        let q = ui.horizontal(|ui| {
            if editor::kind_buttons(ui, &mut self.data.settings.quick_todo) {
                self.save();
            }
            ui.add_space(4.0);
            let hint = if self.data.settings.quick_todo {
                "14:30 交報告 #重要"
            } else {
                "14:30-15:30 週會 #會議"
            };
            let edit = TextEdit::singleline(&mut self.quick)
                .hint_text(hint)
                .desired_width(f32::INFINITY);
            theme::named(ui.add(edit.margin(vec2(8.0, 6.0))), "快速新增")
                .on_hover_text("待辦填了時間，到時候會提醒你")
        });
        let q = q.inner;
        if q.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.quick_add();
            q.request_focus();
        }
        let (today, anim) = (self.today, self.animate);
        let agenda = self.agenda(d);
        let soon = self.items(next_day(d), d + Days::new(8));
        let mut act = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for i in agenda.iter() {
                    act = card(ui, i, p, &i.when(today), today, anim).or(act.take());
                }
                if agenda.is_empty() {
                    ui.label(small(p, "這天沒有待辦或行程"));
                }
                // 重複的只列最近一次，免得每天一筆把其他事擠掉。
                let mut seen = HashSet::new();
                let mut later = soon
                    .iter()
                    .filter(|i| {
                        i.first_day() > d
                            && !i.done
                            && (!i.recurring || seen.insert(&i.occ.event_id))
                    })
                    .peekable();
                if later.peek().is_some() {
                    ui.add_space(8.0);
                    ui.label(small(p, "接下來七天"));
                }
                for i in later {
                    let day = i.first_day();
                    let when = format!(
                        "{}（{}） {}",
                        day.format("%-m/%-d"),
                        weekday_name(day.weekday()),
                        i.when(today)
                    );
                    act = card(ui, i, p, &when, today, anim).or(act.take());
                }
            });
        if let Some(a) = act {
            self.act(a);
        }
    }

    fn search_panel(&mut self, ui: &mut Ui, p: &Pal) {
        let mut text = self.search.clone().unwrap_or_default();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("搜尋")
                    .font(theme::bold(16.0))
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = theme::icon_button(ui, Icon::Close, "關閉搜尋").clicked();
            });
        });
        let r = ui.add(
            TextEdit::singleline(&mut text)
                .hint_text("標題、地點、備註或標籤")
                .desired_width(f32::INFINITY)
                .margin(vec2(8.0, 6.0)),
        );
        // 要等搜尋框畫出來才能取焦點，提早要求會被 egui 收回。
        if std::mem::take(&mut self.search_focus) {
            r.request_focus();
        }
        let found = self.find(&text);
        let (today, anim) = (self.today, self.animate);
        let mut act = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if !text.trim().is_empty() {
                    ui.label(small(
                        p,
                        if found.is_empty() {
                            "前後一年內沒有符合的待辦或行程".into()
                        } else {
                            format!("前後一年內 {} 筆", found.len())
                        },
                    ));
                }
                for i in &found {
                    let when = format!("{} {}", i.first_day().format("%Y/%-m/%-d"), i.time_text());
                    act = card(ui, i, p, &when, today, anim).or(act.take());
                }
            });
        if let Some(a) = act {
            if let Act::Open(i) = &a {
                self.select(i.first_day());
            }
            self.act(a);
        }
        self.search = (!close && !ui.input(|i| i.key_pressed(Key::Escape))).then_some(text);
    }

    /// 搜尋前後一年；重複行程只列最近的下一次。
    fn find(&mut self, text: &str) -> Vec<Item> {
        let q = text.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        let hit: HashSet<&str> = self
            .data
            .events
            .iter()
            .filter(|e| {
                [&e.title, &e.location, &e.notes]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&q))
                    || e.tags
                        .iter()
                        .filter_map(|t| self.data.tag(t))
                        .any(|t| t.name.to_lowercase().contains(&q))
            })
            .map(|e| e.id.as_str())
            .collect();
        let hit: HashSet<String> = hit.into_iter().map(Into::into).collect();
        let today = self.today;
        let all = self.items(today - Days::new(365), today + Days::new(366));
        let mut last: HashMap<&str, usize> = HashMap::new();
        let mut out: Vec<Item> = vec![];
        for i in all.iter().filter(|i| hit.contains(&i.occ.event_id)) {
            match last.get(i.occ.event_id.as_str()) {
                Some(&k) if i.recurring => {
                    if out[k].last_day() < today {
                        out[k] = i.clone();
                    }
                }
                _ => {
                    last.insert(&i.occ.event_id, out.len());
                    out.push(i.clone());
                }
            }
        }
        out.sort_by_key(|i| i.occ.start);
        out
    }

    fn tag_bar(&mut self, ui: &mut Ui, r: Rect, p: &Pal) {
        let (mut toggle, mut solo) = (None, None);
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("area-2")
                .max_rect(r)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for t in &self.data.tags {
                        let resp =
                            editor::tag_chip(ui, p, &t.name, theme::color(t.color), !t.hidden)
                                .on_hover_text("點一下顯示或隱藏；按右鍵只看這個標籤");
                        if resp.clicked() {
                            toggle = Some(t.id.clone());
                        }
                        if resp.secondary_clicked() {
                            solo = Some(t.id.clone());
                        }
                    }
                });
            },
        );
        if let Some(id) = &toggle
            && let Some(t) = self.data.tags.iter_mut().find(|t| t.id == *id)
        {
            t.hidden = !t.hidden;
        }
        if let Some(id) = &solo {
            // 已經只看這一個時，再按一次恢復全部。
            let only = self.data.tags.iter().all(|t| t.hidden == (t.id != *id));
            for t in &mut self.data.tags {
                t.hidden = !only && t.id != *id;
            }
        }
        if solo.is_some() {
            // 標籤上的右鍵有自己的用途，不開選單。
            self.menu = false;
        }
        if toggle.is_some() || solo.is_some() {
            self.touch();
        }
    }

    fn show_modal(&mut self, ctx: &Context) {
        if matches!(self.modal, None | Some(Modal::Settings(_))) {
            return;
        }
        let mut slot = self.modal.take();
        let mut next = None;
        let shown = egui::Modal::new(Id::unique("modal")).show(ctx, |ui| {
            next = match slot.take() {
                Some(Modal::Editor(mut e)) => {
                    let out = e.ui(ui, &mut self.data);
                    self.finish_editor(*e, &out)
                }
                Some(Modal::Import(d)) => self.import_ui(ui, d),
                Some(Modal::Restore(d)) => self.restore_ui(ui, d),
                other => other,
            };
        });
        // 編輯中不因點到外面就丟掉內容，只接受 Esc 或按鈕；其他對話框點外面即關閉。
        let escape = shown.should_close()
            && (!shown.backdrop_response.clicked() || !matches!(next, Some(Modal::Editor(_))));
        // 對話框裡可能已經開了另一個（例如從設定按匯入），以新開的為準。
        if self.modal.is_none() && !escape {
            self.modal = next;
        }
    }

    fn show_toast(&mut self, ctx: &Context, r: Rect, p: &Pal) {
        let Some(t) = &self.toast else { return };
        let life = StdDuration::from_secs(6);
        if !t.error && t.at.elapsed() > life {
            self.toast = None;
            return;
        }
        let (text, error, undo) = (t.text.clone(), t.error, t.undo && self.undo.is_some());
        let (mut close, mut back) = (false, false);
        // 完整模式要讓開下方的標籤列；小月曆貼著底邊，免得蓋住剛新增的那一筆。
        let lift = if view_of(r.width(), r.height()) == View::Full {
            44.0
        } else {
            10.0
        };
        egui::Area::new(Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(r.center().x, r.bottom() - lift))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(if error { p.red } else { p.text })
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.set_max_width((r.width() - 60.0).max(120.0));
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&text).color(p.bg));
                            let mut link = |s: &str| {
                                ui.add(
                                    egui::Button::new(
                                        egui::RichText::new(s).color(p.bg).underline(),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            };
                            if undo {
                                back = link("復原");
                            }
                            if error {
                                close = link("知道了");
                            }
                        });
                    });
            });
        if back {
            self.undo();
        } else if close {
            self.toast = None;
        } else if !error {
            ctx.request_repaint_after(life);
        }
    }

    /// 提醒用獨立的置頂小視窗，主視窗在桌面底層時也看得到。
    pub fn reminder_window(&mut self, ctx: &Context) {
        if !self.has_reminders() {
            return;
        }
        let now = Local::now().naive_local();
        let count = self
            .reminders
            .iter()
            .filter(|r| r.due <= now)
            .count()
            .min(4);
        let size = vec2(360.0, 52.0 + 74.0 * count as f32);
        let ppp = ctx.pixels_per_point();
        let [_, _, right, bottom] = platform::work_area();
        let pos = pos2(
            right as f32 / ppp - size.x - 16.0,
            bottom as f32 / ppp - size.y - 16.0,
        );
        let builder = egui::ViewportBuilder::default()
            .with_title("提醒")
            .with_inner_size(size)
            .with_position(pos)
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(false)
            .with_always_on_top();
        let mut done = vec![];
        let mut finished = vec![];
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("reminder"),
            builder,
            |ui, _| {
                let p = Pal::of(ui);
                let r = ui.max_rect();
                ui.painter().rect(
                    r,
                    0.0,
                    p.surface,
                    Stroke::new(1.0, p.faint),
                    StrokeKind::Inside,
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .id_salt("reminder")
                        .max_rect(r.shrink(12.0)),
                    |ui| {
                        ui.label(
                            egui::RichText::new("提醒")
                                .font(theme::bold(14.0))
                                .color(p.text),
                        );
                        for (k, x) in self
                            .reminders
                            .iter_mut()
                            .enumerate()
                            .filter(|(_, x)| x.due <= now)
                            .take(4)
                        {
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if let Some(l) = &x.link {
                                        let name = if l.meeting {
                                            "加入會議"
                                        } else {
                                            "開啟連結"
                                        };
                                        ui.add(
                                            egui::Hyperlink::from_label_and_url(name, &l.url)
                                                .open_in_new_tab(true),
                                        );
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&x.title).color(p.text),
                                            )
                                            .truncate(),
                                        );
                                    });
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("知道了").clicked() {
                                        done.push(k);
                                    }
                                    if ui.small_button("10 分鐘後").clicked() {
                                        x.due = now + Duration::minutes(10);
                                    }
                                    if let Some(t) = &x.todo
                                        && ui.small_button("完成").clicked()
                                    {
                                        finished.push(t.clone());
                                    }
                                    // 時間放在按鈕剩下的位置，太長就截斷，不會疊到按鈕。
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(egui::Label::new(small(&p, &x.when)).truncate())
                                            .on_hover_text(&x.when);
                                    });
                                });
                            });
                        }
                    },
                );
            },
        );
        for k in done.into_iter().rev() {
            self.reminders.remove(k);
        }
        for (id, key) in finished {
            self.set_done(&id, key, true);
        }
    }
}

/// 月曆上色塊的狀態；行程跨週時，只有真正的頭尾才畫圓角。
struct Chip {
    hot: bool,
    starts: bool,
    ends: bool,
}

fn paint_chip(ui: &Ui, r: Rect, i: &Item, p: &Pal, chip: &Chip) {
    let &Chip { hot, starts, ends } = chip;
    let color = i.color.unwrap_or(p.faint);
    let mut x = r.left() + 5.0;
    if i.todo {
        if hot {
            ui.painter().rect_filled(r, 4.0, p.selected);
        }
        let c = Rect::from_center_size(pos2(r.left() + 8.0, r.center().y), Vec2::splat(11.0));
        paint_check(ui, c, i, if i.done { 1.0 } else { 0.0 }, p);
        x = c.right() + 5.0;
    } else if i.is_bar() {
        let (l, e) = (if starts { 4 } else { 0 }, if ends { 4 } else { 0 });
        let fill = p.tint(color);
        ui.painter().rect_filled(
            r,
            CornerRadius {
                nw: l,
                sw: l,
                ne: e,
                se: e,
            },
            if hot {
                theme::mix(fill, color, 0.15)
            } else {
                fill
            },
        );
    } else {
        if hot {
            ui.painter().rect_filled(r, 4.0, p.selected);
        }
        ui.painter().rect_filled(
            Rect::from_min_size(r.min + vec2(2.0, 3.0), vec2(3.0, r.height() - 6.0)),
            1.5,
            color,
        );
        x += 4.0;
        // 格子夠寬才放時間，窄的時候標題比較重要。
        if r.width() > 92.0 {
            x += text_in(
                ui,
                pos2(x, r.center().y),
                40.0,
                &i.occ.start.format("%H:%M").to_string(),
                theme::regular(11.0),
                p.muted,
            ) + 4.0;
        }
    }
    let ink = match (i.done, i.is_bar() && !i.todo) {
        (true, _) => p.faint,
        (_, true) => p.ink(color),
        _ => p.text,
    };
    let w = text_in(
        ui,
        pos2(x, r.center().y),
        r.right() - x - 3.0,
        &i.title,
        theme::regular(12.0),
        ink,
    );
    if i.done {
        ui.painter()
            .hline(x..=x + w, r.center().y + 1.0, Stroke::new(1.0, p.faint));
    }
}

/// 勾選框本體；`t` 是勾起來的程度（0 到 1）。
fn paint_check(ui: &Ui, r: Rect, i: &Item, t: f32, p: &Pal) {
    let g = ui.painter();
    let radius = r.width() * 0.25;
    g.rect_stroke(
        r,
        radius,
        Stroke::new(
            1.3,
            if i.done {
                p.muted
            } else {
                i.color.unwrap_or(p.muted)
            },
        ),
        StrokeKind::Inside,
    );
    if t > 0.0 {
        g.rect_filled(r.shrink((1.0 - t) * r.width() / 2.0), radius, p.muted);
        let at = |x: f32, y: f32| r.center() + vec2(x, y) * r.width() * t;
        g.line(
            vec![at(-0.24, 0.02), at(-0.06, 0.2), at(0.26, -0.18)],
            Stroke::new(1.5, p.bg),
        );
    }
}

/// 可以點的勾選框；`area` 比畫出來的框大，方便點。
fn check_box(ui: &Ui, area: Rect, i: &Item, animate: bool, p: &Pal) -> bool {
    let resp = ui.interact(
        area,
        Id::unique(("check", &i.occ.event_id, i.occ.key)),
        Sense::click(),
    );
    resp.widget_info(|| {
        WidgetInfo::selected(Role::CheckBox, true, i.done, format!("完成 {}", i.title))
    });
    let t = if animate {
        ui.ctx().animate_bool_with_time(resp.id, i.done, 0.167)
    } else {
        f32::from(u8::from(i.done))
    };
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(area, 5.0, p.selected);
    }
    paint_check(
        ui,
        Rect::from_center_size(area.center(), Vec2::splat(13.0)),
        i,
        t,
        p,
    );
    resp.clicked()
}

/// 點了就用瀏覽器開啟網址；回傳滑鼠或鍵盤是否停在上面。
fn open_on_click(ui: &Ui, area: Rect, i: &Item, l: &Link) -> bool {
    let resp = ui.interact(
        area,
        Id::unique(("link", &i.occ.event_id, i.occ.key, &l.url)),
        Sense::click(),
    );
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Link, true, format!("{} {}", l.label(), i.title))
    });
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(&l.url);
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(&l.url));
    }
    resp.hovered() || resp.has_focus()
}

/// 清單右側的開啟鈕；沒有網址時不畫，回傳用掉的寬度。有好幾個網址時開第一個。
fn link_icon(ui: &Ui, area: Rect, i: &Item, p: &Pal) -> f32 {
    let Some(l) = i.links.first() else { return 0.0 };
    if open_on_click(ui, area, i, l) {
        ui.painter().rect_filled(area, 5.0, p.selected);
    }
    theme::paint_icon(ui.painter(), Icon::Link, area.center(), p.link);
    area.width() + 2.0
}

fn text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), theme::regular(size), Color32::WHITE)
        .size()
        .x
}

/// 「宜」「忌」各一行，超出寬度截斷。
fn almanac_lines(ui: &Ui, r: Rect, l: &Lunar, p: &Pal) {
    let step = r.height() / 2.0;
    for (k, (head, text)) in [("宜", &l.good), ("忌", &l.bad)].into_iter().enumerate() {
        let y = r.top() + step * (k as f32 + 0.5);
        text_in(
            ui,
            pos2(r.left(), y),
            16.0,
            head,
            theme::bold(11.5),
            if k == 0 { p.text } else { p.red },
        );
        let text = if text.is_empty() { "無" } else { text };
        text_in(
            ui,
            pos2(r.left() + 18.0, y),
            r.width() - 18.0,
            text,
            theme::regular(11.5),
            p.muted,
        );
    }
}

fn card(
    ui: &mut Ui,
    i: &Item,
    p: &Pal,
    when: &str,
    today: NaiveDate,
    animate: bool,
) -> Option<Act> {
    let mut sub = vec![
        when.trim().to_owned(),
        i.location.clone(),
        i.tags.join("、"),
    ];
    sub.retain(|s| !s.is_empty());
    let (r, resp) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            if sub.is_empty() { 28.0 } else { 42.0 },
        ),
        Sense::click(),
    );
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{} {}", i.title, when)));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, 6.0, p.hover);
    }
    let mut toggled = false;
    let x = if i.todo {
        let area = Rect::from_min_size(r.min + vec2(0.0, 2.0), Vec2::splat(22.0));
        toggled = check_box(ui, area, i, animate, p);
        area.right() + 4.0
    } else {
        let bar = Rect::from_min_size(r.min + vec2(4.0, 6.0), vec2(3.0, r.height() - 12.0));
        ui.painter()
            .rect_filled(bar, 1.5, i.color.unwrap_or(p.faint));
        r.left() + 14.0
    };
    let icon = link_icon(
        ui,
        Rect::from_min_size(pos2(r.right() - 26.0, r.top() + 2.0), Vec2::splat(22.0)),
        i,
        p,
    );
    let w = r.right() - 6.0 - x - icon;
    let y = r.top() + 13.0;
    let used = text_in(
        ui,
        pos2(x, y),
        w,
        &i.title,
        theme::bold(13.0),
        if i.done { p.faint } else { p.text },
    );
    if i.done {
        ui.painter()
            .hline(x..=x + used, y + 1.0, Stroke::new(1.0, p.faint));
    }
    let c = if i.late(today) { p.red } else { p.muted };
    text_in(
        ui,
        pos2(x, r.top() + 30.0),
        w,
        &sub.join("　"),
        theme::regular(11.5),
        c,
    );
    if toggled {
        Some(Act::Toggle(i.clone()))
    } else {
        resp.clicked().then(|| Act::Open(i.clone()))
    }
}

const LINE: f32 = 21.0;

/// 今天要列哪些事項：放得下就全列；放不下先略過做完與結束的，再把最後一列留給「還有 N 項」。
fn day_lines(items: &[Item], now: NaiveDateTime, slots: usize) -> (Vec<&Item>, usize) {
    if items.len() <= slots {
        return (items.iter().collect(), 0);
    }
    let mut left: Vec<_> = items.iter().filter(|i| !i.over(now)).collect();
    if left.len() <= slots {
        return (left, 0);
    }
    let shown = slots.saturating_sub(1);
    let more = left.len() - shown;
    left.truncate(shown);
    (left, more)
}

/// 時間欄與要不要標紅：快開始的顯示倒數，昨天延續過來的顯示結束時間，逾期的待辦顯示到期日。
fn day_time(i: &Item, now: NaiveDateTime) -> (String, bool) {
    let wait = i.occ.start - now;
    if i.late(now.date()) {
        (i.first_day().format("%-m/%-d").to_string(), true)
    } else if i.todo && i.all_day {
        (String::new(), false)
    } else if i.todo && wait <= Duration::zero() {
        (i.occ.start.format("%H:%M").to_string(), !i.done)
    } else if i.all_day {
        ("全天".into(), false)
    } else if wait > Duration::zero() && wait <= Duration::minutes(SOON_MIN) {
        (format!("{} 分後", (wait.num_seconds() + 59) / 60), true)
    } else if i.first_day() < now.date() {
        (format!("至 {}", i.occ.end.format("%H:%M")), false)
    } else {
        (i.occ.start.format("%H:%M").to_string(), false)
    }
}

fn day_line(ui: &Ui, r: Rect, i: &Item, now: NaiveDateTime, animate: bool, p: &Pal) -> Option<Act> {
    let resp = ui.interact(
        r,
        Id::unique(("today", &i.occ.event_id, i.occ.key)),
        Sense::click(),
    );
    let (time, soon) = day_time(i, now);
    let late = if i.late(now.date()) { "逾期 " } else { "" };
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, format!("{} {late}{time}", i.title))
    });
    let g = ui.painter();
    if resp.hovered() || resp.has_focus() {
        g.rect_filled(r, 4.0, p.hover);
    }
    let done = i.over(now);
    let mut toggled = false;
    let x = if i.todo {
        toggled = check_box(
            ui,
            Rect::from_min_size(r.min, vec2(20.0, LINE)),
            i,
            animate,
            p,
        );
        r.left() + 23.0
    } else {
        let color = if done {
            p.faint
        } else {
            i.color.unwrap_or(p.faint)
        };
        g.rect_filled(
            Rect::from_min_size(r.min + vec2(2.0, 4.0), vec2(3.0, LINE - 8.0)),
            1.5,
            color,
        );
        r.left() + 11.0
    };
    let (tc, c) = match (done, soon) {
        (true, _) => (p.faint, p.faint),
        (_, true) => (p.red, p.text),
        _ => (p.muted, p.text),
    };
    // 太窄時只留名稱，快到或逾期的改用紅字表示。
    let narrow = r.width() < 110.0;
    let c = if narrow && soon && !done { p.red } else { c };
    let at = if time.is_empty() || narrow {
        x
    } else {
        x + text_in(
            ui,
            pos2(x, r.center().y),
            60.0,
            &time,
            theme::regular(11.5),
            tc,
        )
        .max(32.0)
            + 6.0
    };
    // 太窄時名稱比較重要，網址留在內容裡開。
    let link = Rect::from_center_size(pos2(r.right() - 11.0, r.center().y), Vec2::splat(19.0));
    let icon = if r.width() < 150.0 {
        0.0
    } else {
        link_icon(ui, link, i, p)
    };
    let used = text_in(
        ui,
        pos2(at, r.center().y),
        r.right() - 4.0 - at - icon,
        &i.title,
        theme::regular(12.5),
        c,
    );
    if i.done {
        g.hline(
            at..=at + used,
            r.center().y + 1.0,
            Stroke::new(1.0, p.faint),
        );
    }
    if toggled {
        Some(Act::Toggle(i.clone()))
    } else {
        resp.clicked().then(|| Act::Open(i.clone()))
    }
}

/// 無邊框視窗要自己處理邊緣縮放。
fn resize_handles(ui: &Ui, r: Rect) {
    use egui::{CursorIcon as C, ResizeDirection as D};
    let t = 5.0;
    let (l, rt, tp, b) = (r.left(), r.right(), r.top(), r.bottom());
    let edge = |x0: f32, y0: f32, x1: f32, y1: f32| {
        Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1))
    };
    for (k, (area, dir, cur)) in [
        (edge(l + t, tp, rt - t, tp + t), D::North, C::ResizeVertical),
        (edge(l + t, b - t, rt - t, b), D::South, C::ResizeVertical),
        (edge(l, tp + t, l + t, b - t), D::West, C::ResizeHorizontal),
        (
            edge(rt - t, tp + t, rt, b - t),
            D::East,
            C::ResizeHorizontal,
        ),
        (
            edge(l, tp, l + 2.0 * t, tp + 2.0 * t),
            D::NorthWest,
            C::ResizeNwSe,
        ),
        (
            edge(rt - 2.0 * t, tp, rt, tp + 2.0 * t),
            D::NorthEast,
            C::ResizeNeSw,
        ),
        (
            edge(l, b - 2.0 * t, l + 2.0 * t, b),
            D::SouthWest,
            C::ResizeNeSw,
        ),
        (
            edge(rt - 2.0 * t, b - 2.0 * t, rt, b),
            D::SouthEast,
            C::ResizeNwSe,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let resp = ui
            .interact(area, Id::unique(("resize", k)), Sense::drag())
            .on_hover_cursor(cur);
        if resp.drag_started() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HOLIDAY_ID;
    use chrono::NaiveTime;
    use egui_kittest::{Harness, kittest::Queryable as _};

    fn time(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn app() -> CalApp {
        let mut a = CalApp::new(Data::default(), None, None);
        a.auto_sync = false;
        a.data.settings.animate = false;
        a.data.settings.quick_todo = false;
        a
    }

    fn harness(a: CalApp) -> Harness<'static, CalApp> {
        harness_sized(a, vec2(900.0, 640.0))
    }

    fn harness_sized(a: CalApp, size: Vec2) -> Harness<'static, CalApp> {
        let mut ready = false;
        let mut h = Harness::builder().with_size(size).build_ui_state(
            move |ui, a: &mut CalApp| {
                // 字型在下一格才生效，第一格先不畫。
                if !std::mem::replace(&mut ready, true) {
                    theme::install_fonts(ui.ctx());
                    theme::install_style(ui.ctx());
                    ui.ctx()
                        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                    ui.ctx().request_repaint();
                    return;
                }
                a.root(ui);
            },
            a,
        );
        h.run();
        no_id_clash(&h);
        h
    }

    /// egui 在除錯版會把 ID 重複的警告畫在畫面上；有就代表元件會互相干擾。
    fn no_id_clash(h: &Harness<'_, CalApp>) {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) if t.galley.text().contains('\u{1F525}') => {
                    out.push(t.galley.text().to_owned());
                }
                _ => {}
            }
        }
        let mut found = vec![];
        h.output()
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut found));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn quick_add_overnight_and_undo() {
        let mut a = app();
        a.quick = "22:00-01:00 值班 #新標籤".into();
        a.quick_add();
        let e = &a.data.events[0];
        assert_eq!(e.end - e.start, Duration::hours(3));
        assert_eq!(a.data.tag(&e.tags[0]).unwrap().name, "新標籤");
        a.undo();
        assert!(a.data.events.is_empty());
    }

    #[test]
    fn moving_one_occurrence_keeps_series() {
        let mut a = app();
        let start = midnight(a.today) + Duration::hours(9);
        a.data.events.push(Event {
            title: "週會".into(),
            start,
            end: start + Duration::hours(1),
            rrule: Some("FREQ=DAILY;COUNT=3".into()),
            ..Default::default()
        });
        let (from, to) = (a.today, a.today + Days::new(20));
        let second = a.items(from, to)[1].clone();
        a.move_item(&second, 7);
        let days: Vec<i64> = a
            .items(from, to)
            .iter()
            .map(|i| (i.first_day() - from).num_days())
            .collect();
        assert_eq!(days, [0, 2, 8]);
    }

    #[test]
    fn reminder_fires_once_and_skips_old() {
        let mut a = app();
        let now = Local::now().naive_local();
        let ev = |title: &str, at: NaiveDateTime, m| Event {
            title: title.into(),
            start: at,
            end: at + Duration::hours(1),
            remind_min: Some(m),
            ..Default::default()
        };
        a.data.events = vec![
            ev("快到了", now + Duration::minutes(10), 10),
            ev("還沒", now + Duration::hours(3), 10),
            ev("太舊", now - Duration::hours(40), 0),
        ];
        a.last_check = Some(now - Duration::days(3));
        a.check_reminders(now + Duration::seconds(1));
        assert_eq!(
            a.reminders
                .iter()
                .map(|r| r.title.as_str())
                .collect::<Vec<_>>(),
            ["快到了"]
        );
        a.check_reminders(now + Duration::seconds(30));
        assert_eq!(a.reminders.len(), 1);
    }

    #[test]
    fn failed_sync_keeps_previous_events() {
        let mut a = app();
        a.data.events.push(Event {
            title: "公司活動".into(),
            source: Some(HOLIDAY_ID.into()),
            ..Default::default()
        });
        let days = a.data.sources[0].days.len();
        a.apply_sync(Done {
            source_id: HOLIDAY_ID.into(),
            result: Err("斷線".into()),
        });
        assert_eq!(
            (a.data.events.len(), a.data.sources[0].days.len()),
            (1, days)
        );
        assert!(
            a.data.sources[0]
                .last_error
                .as_ref()
                .unwrap()
                .contains("斷線")
        );
        assert!(a.data.sources[0].last_sync.is_none());
    }

    #[test]
    fn ui_create_edit_delete() {
        let mut h = harness(app());
        h.get_by_label("新增").click();
        h.run();
        no_id_clash(&h);
        h.event(egui::Event::Text("部門聚餐".into()));
        h.run();
        h.get_by_label("儲存").click();
        h.run();
        assert_eq!(h.state().data.events[0].title, "部門聚餐");

        h.get_by_label("部門聚餐").click();
        h.run();
        h.get_by_label("刪除").click();
        h.run();
        assert!(h.state().data.events.is_empty());
        h.get_by_label("復原").click();
        h.run();
        assert_eq!(h.state().data.events.len(), 1);
    }

    #[test]
    fn ui_tag_filter_hides_items() {
        let mut a = app();
        let day = a.today;
        let tag = a.data.tags[0].clone();
        a.data.events.push(Event {
            title: "專案會議".into(),
            all_day: true,
            start: midnight(day),
            end: midnight(next_day(day)),
            tags: vec![tag.id.clone()],
            ..Default::default()
        });
        let mut h = harness(a);
        assert!(h.query_by_label("專案會議").is_some());
        h.get_by_label(&tag.name).click();
        h.run();
        assert!(h.state().data.tags[0].hidden);
        assert!(h.query_by_label("專案會議").is_none());
        // 右鍵是「只看這個標籤」，不會跳出視窗的選單。
        h.get_by_label(&tag.name).click_secondary();
        h.run();
        assert!(
            h.state()
                .data
                .tags
                .iter()
                .all(|t| t.hidden == (t.id != tag.id))
                && !h.state().menu
        );
    }

    fn event(title: &str, start: NaiveDateTime, minutes: i64) -> Event {
        Event {
            title: title.into(),
            start,
            end: start + Duration::minutes(minutes),
            ..Default::default()
        }
    }

    fn at(s: &str) -> NaiveDateTime {
        s.parse().unwrap()
    }

    #[test]
    fn day_lines_drop_finished_first_then_count_the_rest() {
        let mut a = app();
        for h in [8, 9, 14, 16, 18] {
            a.data.events.push(event(
                &format!("{h}"),
                at("2026-12-24T00:00:00") + Duration::hours(h),
                60,
            ));
        }
        let items = a.items("2026-12-24".parse().unwrap(), "2026-12-25".parse().unwrap());
        let show = |now: &str, slots| {
            let (l, more) = day_lines(&items, at(now), slots);
            (
                l.iter()
                    .map(|i| i.title.clone())
                    .collect::<Vec<_>>()
                    .join(","),
                more,
            )
        };
        assert_eq!(show("2026-12-24T12:00:00", 5), ("8,9,14,16,18".into(), 0));
        assert_eq!(show("2026-12-24T12:00:00", 3), ("14,16,18".into(), 0));
        assert_eq!(show("2026-12-24T12:00:00", 2), ("14".into(), 2));
        // 剛好結束的那一刻就算結束；進行中的仍要列出。
        assert_eq!(show("2026-12-24T10:00:00", 4), ("14,16,18".into(), 0));
        assert_eq!(show("2026-12-24T09:59:00", 4), ("9,14,16,18".into(), 0));
        assert_eq!(show("2026-12-24T23:00:00", 2), (String::new(), 0));
        assert_eq!(show("2026-12-24T07:00:00", 0), (String::new(), 5));
    }

    #[test]
    fn day_time_counts_down_and_marks_overnight() {
        let mut a = app();
        a.data
            .events
            .push(event("值班", at("2026-12-23T20:00:00"), 12 * 60));
        a.data
            .events
            .push(event("會議", at("2026-12-24T09:00:00"), 60));
        let items = a.items("2026-12-24".parse().unwrap(), "2026-12-25".parse().unwrap());
        let time = |title: &str, now: &str| {
            day_time(items.iter().find(|i| i.title == title).unwrap(), at(now))
        };
        assert_eq!(
            time("值班", "2026-12-24T07:00:00"),
            ("至 08:00".into(), false)
        );
        assert_eq!(time("會議", "2026-12-24T08:49:59"), ("09:00".into(), false));
        assert_eq!(
            time("會議", "2026-12-24T08:50:00"),
            ("10 分後".into(), true)
        );
        assert_eq!(time("會議", "2026-12-24T08:59:30"), ("1 分後".into(), true));
        assert_eq!(time("會議", "2026-12-24T09:00:00"), ("09:00".into(), false));
    }

    #[test]
    fn page_rings_ten_minutes_before_and_at_start() {
        let mut a = app();
        let noon = a.today.and_time(time(12, 0));
        a.data.events.push(event("會議", noon, 60));
        assert!(!a.check_soon(noon - Duration::minutes(20)));
        assert!(a.check_soon(noon - Duration::minutes(10)));
        assert!(!a.check_soon(noon - Duration::minutes(9)));
        assert!(a.check_soon(noon));
        assert!(!a.check_soon(noon + Duration::seconds(20)));
    }

    #[test]
    fn ui_day_view_opens_event_and_asks_to_grow() {
        let mut a = app();
        let start = midnight(a.today);
        a.data.events.push(event("整天值班", start, 24 * 60 - 1));
        let mut h = harness_sized(a, vec2(248.0, 132.0));
        h.get_by_label_contains("點一下展開月曆").click();
        h.run();
        assert_eq!(h.state_mut().want.take(), Some(View::Month));
        h.get_by_label("完整大小").click();
        h.run();
        assert_eq!(h.state_mut().want.take(), Some(View::Full));
        h.get_by_label_contains("整天值班").click();
        h.run();
        assert!(h.state().modal_open());
    }

    fn todo(title: &str, day: NaiveDate) -> Event {
        let (start, end) = (midnight(day), midnight(next_day(day)));
        Event {
            title: title.into(),
            todo: true,
            all_day: true,
            start,
            end,
            ..Default::default()
        }
    }

    fn titles(a: &mut CalApp, d: NaiveDate) -> String {
        a.agenda(d)
            .iter()
            .map(|i| i.title.clone())
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn quick_todo_reminds_on_time_and_event_does_not() {
        let mut a = app();
        a.data.settings.quick_todo = true;
        a.selected = a.today + Days::new(3);
        a.quick = "14:30 交報告 #重要".into();
        a.quick_add();
        assert!(a.toast.as_ref().unwrap().text.contains("14:30 提醒你"));
        a.quick = "整理櫃子".into();
        a.quick_add();
        let [x, y] = [0, 1].map(|k| &a.data.events[k]);
        assert_eq!(
            (x.todo, x.start, x.end, x.remind_min),
            (true, a.selected.and_time(time(14, 30)), x.start, Some(0))
        );
        assert_eq!((y.todo, y.all_day, y.remind_min), (true, true, None));
        a.data.settings.quick_todo = false;
        a.quick = "14:30 週會".into();
        a.quick_add();
        assert_eq!(
            (a.data.events[2].todo, a.data.events[2].remind_min),
            (false, None)
        );
    }

    #[test]
    fn unfinished_todos_carry_over_to_today_only() {
        let mut a = app();
        let day = a.today;
        let (old, tomorrow) = (day - Days::new(3), next_day(day));
        a.data.events = vec![todo("舊的", old), todo("今天", day), todo("明天", tomorrow)];
        let daily = Event {
            rrule: Some("FREQ=DAILY".into()),
            ..todo("每天", old)
        };
        a.data.events.push(daily);
        a.data.events.push(event("舊會議", midnight(old), 60));
        assert_eq!(
            titles(&mut a, day),
            "今天,每天,舊的",
            "重複的待辦只列今天這一次，行程不往後帶"
        );
        assert_eq!(titles(&mut a, tomorrow), "明天,每天");
        assert_eq!(titles(&mut a, old), "每天,舊的,舊會議");
        let late = a.agenda(day)[2].clone();
        assert!(
            late.late(day) && late.when(day).ends_with("逾期 3 天"),
            "{}",
            late.when(day)
        );

        a.act(Act::Toggle(late));
        assert_eq!(titles(&mut a, day), "今天,每天");
        assert_eq!(titles(&mut a, old), "每天,舊會議,舊的", "做完的排最後");
        // 只勾今天這一次，明天的還在。
        let once = a.agenda(day)[1].clone();
        a.act(Act::Toggle(once));
        assert!(a.agenda(day).iter().any(|i| i.title == "每天" && i.done));
        assert!(a.agenda(tomorrow).iter().all(|i| !i.done));
    }

    #[test]
    fn finished_todo_does_not_remind() {
        let mut a = app();
        let now = Local::now().naive_local();
        let at = now + Duration::minutes(5);
        let one = |t: &str| Event {
            todo: true,
            remind_min: Some(5),
            ..event(t, at, 0)
        };
        a.data.events = vec![one("沒做"), one("做了")];
        a.data.events[1].set_done(at, true);
        a.last_check = Some(now - Duration::minutes(1));
        a.check_reminders(now + Duration::seconds(1));
        assert_eq!(
            a.reminders
                .iter()
                .map(|r| r.title.as_str())
                .collect::<Vec<_>>(),
            ["沒做"]
        );
        let (id, key) = a.reminders[0].todo.clone().unwrap();
        a.set_done(&id, key, true);
        assert!(a.reminders.is_empty() && a.data.events[0].is_done(at));
    }

    #[test]
    fn day_time_for_todos() {
        let mut a = app();
        a.today = "2026-12-24".parse().unwrap();
        a.data.events = vec![
            todo("逾期", "2026-12-20".parse().unwrap()),
            todo("整天", a.today),
            Event {
                todo: true,
                ..event("定時", at("2026-12-24T10:00:00"), 0)
            },
        ];
        let items = a.agenda(a.today);
        let time = |title: &str, now: &str| {
            day_time(items.iter().find(|i| i.title == title).unwrap(), at(now))
        };
        assert_eq!(time("逾期", "2026-12-24T09:00:00"), ("12/20".into(), true));
        assert_eq!(time("整天", "2026-12-24T09:00:00"), (String::new(), false));
        assert_eq!(time("定時", "2026-12-24T09:00:00"), ("10:00".into(), false));
        assert_eq!(time("定時", "2026-12-24T09:55:00"), ("5 分後".into(), true));
        assert_eq!(
            time("定時", "2026-12-24T10:00:00"),
            ("10:00".into(), true),
            "時間過了還沒勾要標紅"
        );
        // 時間過了但沒做完，不能從清單消失。
        assert_eq!(day_lines(&items, at("2026-12-24T23:00:00"), 2).1, 2);
    }

    #[test]
    fn moving_finished_todo_keeps_it_finished() {
        let mut a = app();
        let day = a.today;
        a.data.events = vec![Event {
            rrule: Some("FREQ=DAILY;COUNT=2".into()),
            ..todo("備份", day)
        }];
        let i = a.items(day, next_day(day))[0].clone();
        a.act(Act::Toggle(i));
        let i = a.items(day, next_day(day))[0].clone();
        a.move_item(&i, 5);
        let one = a.data.events.iter().find(|e| e.rrule.is_none()).unwrap();
        assert!(one.is_done(one.start) && one.done == [midnight(day + Days::new(5))]);
    }

    #[test]
    fn imported_almanac_overrides_only_filled_columns() {
        let mut a = app();
        let d: NaiveDate = "2026-12-24".parse().unwrap();
        let built_in = a.lunar(d).unwrap();
        assert!(!built_in.good.is_empty() && !built_in.bad.is_empty());
        let csv = "日期,宜,忌,節日\n2026/12/24,\"嫁娶、出行\",,平安夜\n";
        let p = crate::import::parse(csv.as_bytes()).unwrap();
        a.data.import_days("農民曆", p.days, p.almanac);
        a.touch();
        let l = a.lunar(d).unwrap();
        assert_eq!(
            (l.good.as_str(), l.festival.as_deref()),
            ("嫁娶 出行", Some("平安夜"))
        );
        assert_eq!((&l.bad, l.date()), (&built_in.bad, built_in.date()));
    }

    #[test]
    fn synced_source_brings_todos_days_and_almanac() {
        let mut a = app();
        let f = std::env::temp_dir().join(format!("deskcal-{}.csv", new_id()));
        std::fs::write(&f, "待辦,到期日,完成\n盤點,2027/1/5,\n").unwrap();
        a.data.sources.push(crate::model::Source {
            id: "s".into(),
            kind: SourceKind::Url,
            url: f.to_string_lossy().into(),
            ..a.data.sources[0].clone()
        });
        let run = |a: &mut CalApp| {
            let p = sync::fetch_calendar(&f.to_string_lossy()).unwrap();
            a.apply_sync(Done {
                source_id: "s".into(),
                result: Ok(Payload::Calendar(p)),
            });
        };
        run(&mut a);
        let i = a.items("2027-01-05".parse().unwrap(), "2027-01-06".parse().unwrap())[0].clone();
        assert!(i.todo && i.read_only && !i.done);
        a.act(Act::Toggle(i));
        // 對方更新檔案：新增一筆，原本勾過的仍是完成。
        std::fs::write(&f, "待辦,到期日,完成\n盤點,2027/1/5,\n覆核,2027/1/5,\n").unwrap();
        run(&mut a);
        let day = a.agenda("2027-01-05".parse().unwrap());
        assert_eq!(
            day.iter()
                .map(|i| (i.title.as_str(), i.done))
                .collect::<Vec<_>>(),
            [("覆核", false), ("盤點", true)]
        );
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn ui_day_view_adds_and_ticks_a_todo() {
        let mut a = app();
        a.data.settings.quick_todo = true;
        let mut h = harness_sized(a, vec2(280.0, 152.0));
        h.get_by_label("新增").click();
        h.run();
        h.event(egui::Event::Text("交報告".into()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        no_id_clash(&h);
        assert!(
            h.state().data.events[0].todo && h.state().day_input,
            "輸入框留著，可以接著打下一筆"
        );
        h.get_by_label("取消新增").click();
        h.run();
        assert!(!h.state().day_input);
        h.get_by_label("完成 交報告").click();
        h.run();
        assert!(h.state().data.events[0].is_done(midnight(h.state().today)));
        assert!(!h.state().modal_open(), "點勾選框不能順便開啟內容");
        h.get_by_label("完成 交報告").click();
        h.run();
        assert!(h.state().data.events[0].done.is_empty());
    }

    #[test]
    fn ui_month_view_adds_todo_on_another_day() {
        let mut a = app();
        a.data.settings.quick_todo = true;
        a.month = "2027-01-01".parse().unwrap();
        let mut h = harness_sized(a, vec2(304.0, 520.0));
        h.get_by_label("2027-01-20").click();
        h.run();
        h.get_by_label_contains("農曆十二月十三");
        h.get_by_label("快速新增").click();
        h.run();
        h.event(egui::Event::Text("09:00 繳費".into()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        no_id_clash(&h);
        let e = &h.state().data.events[0];
        assert_eq!(
            (e.todo, e.start, e.remind_min),
            (true, at("2027-01-20T09:00:00"), Some(0))
        );
        h.get_by_label("完成 繳費").click();
        h.run();
        assert!(h.state().data.events[0].is_done(at("2027-01-20T09:00:00")));
    }

    #[test]
    fn ui_editor_switches_between_todo_and_event() {
        let mut a = app();
        a.data.settings.quick_todo = true;
        let mut h = harness_sized(a, vec2(500.0, 560.0));
        h.key_press(Key::N);
        h.run();
        no_id_clash(&h);
        h.get_by_label("新增待辦");
        h.event(egui::Event::Text("繳費".into()));
        h.run();
        h.get_by_label("指定時間").click();
        h.run();
        no_id_clash(&h);
        h.get_by_label("儲存").click();
        h.run();
        let e = &h.state().data.events[0];
        assert_eq!(
            (e.todo, e.all_day, e.start == e.end, e.remind_min),
            (true, false, true, Some(0))
        );
    }

    /// 使用者舉的例子：工作設定檔有節氣，私人的沒有。
    #[test]
    fn ui_two_profiles_switch_solar_terms() {
        let mut a = app();
        a.today = "2026-12-22".parse().unwrap();
        a.selected = a.today;
        a.month = a.today;
        let tag = a.data.tags[0].id.clone();
        a.data.settings.default_tag = Some(tag.clone());
        a.data.profiles[0].name = "工作".into();
        a.quick = "寫週報 #急".into();
        a.quick_add();
        assert_eq!(
            a.data.events[0].tags.last(),
            Some(&tag),
            "自動加上這個設定檔的標籤"
        );

        let mut h = harness(a);
        h.get_by_label("設定").click();
        h.run();
        h.get_by_label("設定檔").click();
        h.run();
        h.get_by_label("新增設定檔").click();
        h.run();
        no_id_clash(&h);
        h.get_by_label("顯示項目").click();
        h.run();
        h.get_by_label("節氣").click();
        h.run();
        h.get_by_label("農曆日期").click();
        h.run();
        h.get_by_label("關閉").click();
        h.run();
        assert!(h.query_by_label_contains("冬至").is_none() && !h.state().data.settings.terms);
        h.key_press(Key::P);
        h.run();
        no_id_clash(&h);
        h.get_by_label_contains("冬至");
        assert_eq!(h.state().data.active_profile().unwrap().name, "工作");

        // 從標題列的名稱點開切換，選完就收起來。
        h.get_by_label("設定檔 工作").click();
        h.run();
        h.get_by_label("設定檔 2").click_accesskit();
        h.run();
        assert!(h.query_by_label("設定檔 2").is_none(), "選單已收起");
        assert!(h.query_by_label_contains("冬至").is_none());
    }

    /// 各種大小下，標題列的按鈕與設定檔名稱不能互相壓到。
    #[test]
    fn ui_header_controls_never_overlap() {
        for name in ["工作", "總務處專用設定檔"] {
            for (w, h) in [
                (200.0, 130.0),
                (240.0, 310.0),
                (280.0, 152.0),
                (304.0, 520.0),
                (479.0, 400.0),
                (480.0, 560.0),
                (640.0, 360.0),
                (840.0, 580.0),
            ] {
                let mut a = app();
                a.data.profiles[0].name = name.into();
                a.data.add_profile("私人");
                a.next_profile();
                // 測試框架四周各留 8 點邊界。
                let ui = harness_sized(a, vec2(w + 16.0, h + 16.0));
                let chip = format!("設定檔 {name}");
                let labels = [
                    chip.as_str(),
                    "上個月",
                    "下個月",
                    "今天",
                    "新增",
                    "搜尋",
                    "設定",
                    "展開月曆",
                    "縮小成當天",
                    "縮小到工作列",
                    "完整大小",
                ];
                let found: Vec<_> = labels
                    .iter()
                    .filter_map(|l| {
                        ui.query_all_by_label(l)
                            .next()
                            .map(|n| (*l, n.rect().shrink(1.0)))
                    })
                    .collect();
                assert!(found.len() >= 3, "{w}×{h}：{found:?}");
                for (k, (la, ra)) in found.iter().enumerate() {
                    assert!(
                        ra.left() >= 8.0 && ra.right() <= w + 8.0,
                        "{w}×{h}：{la} 超出視窗"
                    );
                    for (lb, rb) in &found[k + 1..] {
                        assert!(!ra.intersects(*rb), "{w}×{h}：{la} {ra} 壓到 {lb} {rb}");
                    }
                }
            }
        }
    }

    #[test]
    fn ui_profile_name_fits_small_views() {
        for size in [vec2(280.0, 152.0), vec2(304.0, 520.0)] {
            let mut a = app();
            // 假日時名稱會讓給假日，固定在平常日。
            a.today = "2026-12-23".parse().unwrap();
            a.data.profiles[0].name = "很長很長的設定檔名稱".into();
            a.data.add_profile("私人");
            a.next_profile();
            let mut h = harness_sized(a, size);
            h.get_by_label("完整大小");
            h.get_by_label_contains("設定檔 很長").click();
            h.run();
            no_id_clash(&h);
            h.get_by_label("私人").click();
            h.run();
            assert_eq!(h.state().data.active_profile().unwrap().name, "私人");
        }
    }

    #[test]
    fn ui_smallest_size_is_just_the_page() {
        let mut h = harness_sized(app(), MIN_SIZE);
        assert!(h.query_by_label("完整大小").is_none());
        h.get_by_label_contains("點一下展開月曆").click();
        h.run();
        assert_eq!(h.state_mut().want.take(), Some(View::Month));
    }

    #[test]
    fn ui_month_view_selects_day_and_folds() {
        let mut a = app();
        a.month = "2026-12-01".parse().unwrap();
        a.data
            .events
            .push(event("主管會報", at("2026-12-15T10:00:00"), 60));
        let mut h = harness_sized(a, vec2(300.0, 440.0));
        h.get_by_label("2026-12-15").click();
        h.run();
        no_id_clash(&h);
        h.get_by_label_contains("主管會報");
        h.get_by_label("縮小成當天").click();
        h.run();
        assert_eq!(h.state_mut().want.take(), Some(View::Day));
        h.key_press(Key::M);
        h.run();
        assert_eq!(h.state_mut().want.take(), Some(View::Day));
    }

    /// 動畫一定會停下來，否則會一直吃 CPU。
    #[test]
    fn ui_page_animation_comes_to_rest() {
        let mut a = app();
        a.animate = true;
        let mut h = harness_sized(a, vec2(248.0, 132.0));
        h.state_mut().page.nod();
        h.state_mut().page.tear("2026-12-23".parse().unwrap());
        let began = Instant::now();
        while h.try_run().is_err() {
            assert!(began.elapsed() < StdDuration::from_secs(5), "動畫沒有停止");
        }
    }

    #[test]
    fn ui_search_takes_typing_right_away() {
        let mut a = app();
        a.quick = "14:30 部門聚餐".into();
        a.quick_add();
        let mut h = harness(a);
        // 先讓別的輸入框持有焦點，再開搜尋。
        h.get_by_role(egui::Role::TextInput).click();
        h.run();
        h.get_by_label("搜尋").click();
        h.run();
        h.event(egui::Event::Text("聚餐".into()));
        h.run();
        assert_eq!(h.state().search.as_deref(), Some("聚餐"));
        assert_eq!(h.state_mut().find("聚餐").len(), 1);
    }

    #[test]
    fn strip_lists_what_is_left_today() {
        let mut a = app();
        let day = a.today;
        let mut done = todo("做完的", day);
        done.done.push(done.start);
        let mut trip = event("出差", midnight(day - Days::new(1)), 3 * 24 * 60);
        trip.all_day = true;
        a.data.events = vec![
            todo("交報表", day),
            done,
            todo("上週的", day - Days::new(6)),
            todo("明天的", next_day(day)),
            trip,
        ];
        let text = |a: &mut CalApp| {
            a.strip()
                .lines
                .iter()
                .map(|l| format!("{}={}", l.title, l.note))
                .collect::<Vec<_>>()
        };
        let trip = format!("出差=全天，到 {}", next_day(day).format("%-m/%-d"));
        assert_eq!(text(&mut a), [&trip, "交報表=今天", "上週的=逾期 6 天"]);
        assert_eq!(
            a.strip().lines.iter().map(|l| l.urgent).collect::<Vec<_>>(),
            [false, false, true]
        );
        // 只要待辦。
        a.data.settings.strip_events = false;
        assert_eq!(text(&mut a), ["交報表=今天", "上週的=逾期 6 天"]);
        // 隱藏標籤或來源的規則由 agenda 負責；這裡只看全部做完與沒有事項的說法。
        a.data.events.retain(|e| e.title == "做完的");
        a.touch();
        assert_eq!(
            (a.strip().lines.len(), a.strip().idle.title.as_str()),
            (0, "今天都完成了")
        );
        assert!(
            a.strip()
                .idle
                .note
                .starts_with(&day.format("%-m/%-d（").to_string())
        );
        a.data.events.clear();
        a.touch();
        assert_eq!(a.strip().idle.title, "今天沒有待辦");
        a.data.settings.strip = false;
        assert_eq!(a.strip(), Feed::default());
    }

    #[test]
    fn strip_notes_count_down_and_turn_red() {
        let now = at("2026-12-24T14:00:00");
        let say = |todo: bool, start: &str, minutes: i64| {
            let mut e = event("x", at(&format!("{}:00", start.replace(' ', "T"))), minutes);
            e.todo = todo;
            let a = app();
            let i = a
                .expand(&e, now - Duration::days(9), now + Duration::days(9))
                .next()
                .unwrap();
            note(&i, now)
        };
        assert_eq!(
            say(false, "2026-12-24 15:00", 90),
            ("15:00–16:30".into(), false)
        );
        assert_eq!(
            say(false, "2026-12-24 14:10", 60),
            ("10 分後開始".into(), true)
        );
        assert_eq!(
            say(false, "2026-12-24 14:00", 60),
            ("進行中，到 15:00".into(), false)
        );
        assert_eq!(
            say(false, "2026-12-24 13:00", 24 * 60),
            ("進行中，到 12/25 13:00".into(), false)
        );
        assert_eq!(
            say(true, "2026-12-24 14:11", 30),
            ("14:11 到期".into(), false)
        );
        assert_eq!(
            say(true, "2026-12-24 14:03", 30),
            ("3 分後到期".into(), true)
        );
        assert_eq!(
            say(true, "2026-12-24 09:00", 30),
            ("09:00 到期".into(), true)
        );
    }

    fn peek_harness(a: CalApp) -> Harness<'static, CalApp> {
        let mut ready = false;
        let mut h = Harness::builder()
            .with_size(vec2(PEEK_WIDTH, 300.0))
            .build_ui_state(
                move |ui, a: &mut CalApp| {
                    if !std::mem::replace(&mut ready, true) {
                        theme::install_fonts(ui.ctx());
                        theme::install_style(ui.ctx());
                        ui.ctx()
                            .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                        ui.ctx().request_repaint();
                        return;
                    }
                    let p = Pal::of(ui);
                    let rows = a.peek_rows(ui.ctx(), &p);
                    if let Some(x) = a.peek_ui(ui, &rows, &p) {
                        a.act(x);
                    }
                },
                a,
            );
        h.run();
        no_id_clash(&h);
        h
    }

    #[test]
    fn ui_peek_shows_whole_titles_ticks_and_opens() {
        let mut a = app();
        let day = a.today;
        let long = "請總務確認十二月份辦公室搬遷與網路佈線的最後時程並回覆給各單位主管";
        a.data.events = vec![
            todo(long, day),
            todo("短的", day),
            event("值班", midnight(day), 24 * 60),
        ];
        let mut h = peek_harness(a);
        let ctx = h.ctx.clone();
        let rows = h.state_mut().peek_rows(&ctx, &theme::LIGHT);
        let row = |t: &str| rows.iter().find(|r| r.item.title == t).unwrap();
        assert!(row(long).title.rows.len() > 1 && !row(long).title.elided);
        assert!(row(long).height > row("短的").height + 10.0);
        assert!(
            rows.iter()
                .all(|r| r.title.size().x <= PEEK_WIDTH - 2.0 * PEEK_PAD - 28.0)
        );
        h.get_by_label("完成 短的").click();
        h.run();
        let ev = |h: &Harness<'_, CalApp>| {
            h.state()
                .data
                .events
                .iter()
                .filter(|e| !e.done.is_empty())
                .count()
        };
        assert_eq!(ev(&h), 1);
        assert!(h.state().modal.is_none());
        h.get_by_label_contains("值班").click();
        h.run();
        assert!(h.state().modal.is_some());
        // 沒有事項時也要畫得出來。
        peek_harness(app());
    }

    /// 執行到畫面靜止，收集這段期間要求開啟的網址。
    fn opened(h: &mut Harness<'_, CalApp>) -> Vec<String> {
        let mut out = vec![];
        for _ in 0..8 {
            h.step();
            for c in &h.output().platform_output.commands {
                if let egui::OutputCommand::OpenUrl(u) = c {
                    out.push(u.url.clone());
                }
            }
        }
        out
    }

    #[test]
    fn ui_links_open_without_opening_the_item() {
        const MEET: &str = "https://teams.microsoft.com/meet/123?p=abc";
        let make = || {
            let mut a = app();
            let mut e = event("線上週會", midnight(a.today), 24 * 60);
            e.all_day = true;
            e.notes = format!("需要協助嗎<https://aka.ms/JoinTeamsMeeting>\n加入<{MEET}>");
            let mut t = todo("沒有網址", a.today);
            t.notes = "file:///C:/x.exe".into();
            a.data.events = vec![e, t];
            a
        };
        let join = "加入會議　teams.microsoft.com 線上週會";
        // 工作列的完整清單：每個網址一行。
        let mut h = peek_harness(make());
        assert!(h.query_by_label("開啟連結　aka.ms 線上週會").is_some());
        h.get_by_label(join).click();
        assert_eq!(opened(&mut h), [MEET]);
        assert!(h.state().modal.is_none());
        // 當天、小月曆與完整畫面的清單：右側一個按鈕，開會議那一個。
        for size in [vec2(300.0, 160.0), vec2(304.0, 520.0), vec2(900.0, 640.0)] {
            let mut h = harness_sized(make(), size);
            h.get_by_label(join).click();
            assert_eq!(opened(&mut h), [MEET], "{size}");
            assert!(h.state().modal.is_none(), "{size}");
        }
        // 太窄時不放按鈕，名稱比較重要。
        assert!(
            harness_sized(make(), vec2(210.0, 130.0))
                .query_by_label(join)
                .is_none()
        );
        // 修改視窗也列出來。
        let mut h = harness(make());
        let i = h
            .state_mut()
            .agenda(Local::now().date_naive())
            .iter()
            .find(|i| i.title == "線上週會")
            .unwrap()
            .clone();
        h.state_mut().open(&i);
        h.run();
        no_id_clash(&h);
        h.get_by_label("加入會議　teams.microsoft.com")
            .scroll_to_me();
        h.run();
        h.get_by_label("加入會議　teams.microsoft.com").click();
        assert_eq!(opened(&mut h), [MEET]);
    }

    const SECTIONS: [&str; 8] = [
        "視窗與懸浮",
        "工作列",
        "外觀",
        "標籤",
        "行事曆來源",
        "設定檔",
        "備份與更新",
        "顯示項目",
    ];

    #[test]
    fn ui_settings_opens_every_section() {
        // 視窗縮得很小、還沒放大之前也不能出錯。
        for size in [vec2(900.0, 640.0), vec2(600.0, 400.0), vec2(300.0, 300.0)] {
            let mut a = app();
            a.data.add_profile("私人");
            a.open_settings();
            let mut h = harness_sized(a, size);
            for t in SECTIONS {
                h.get_by_label(t).click();
                h.run();
                no_id_clash(&h);
                assert!(h.query_by_label("關閉").is_some(), "{t} {size}");
            }
            h.key_press(Key::Escape);
            h.run();
            assert!(h.state().modal.is_none());
        }
    }

    /// 卡片右側的控制項不能超出視窗，也不能互相壓到。
    #[test]
    fn ui_settings_controls_stay_inside() {
        for (w, height) in [(600.0, 1400.0), (800.0, 1400.0), (420.0, 1600.0)] {
            let mut a = app();
            a.data.add_profile("私人");
            a.open_settings();
            let mut h = harness_sized(a, vec2(w, height));
            for (section, controls) in [
                (
                    "視窗與懸浮",
                    &[
                        "立即縮小",
                        "當天懸浮窗：浮在所有視窗上",
                        "當天懸浮窗：一般視窗",
                        "月曆與完整畫面：只在桌面上",
                        "鎖定位置與大小",
                        "隨時快速新增",
                        "快捷鍵：Alt+Shift",
                        "快捷鍵的字母",
                    ][..],
                ),
                (
                    "工作列",
                    &[
                        "在工作列輪播今天的待辦",
                        "放在哪一側：通知區旁",
                        "也輪播今天的行程",
                    ],
                ),
                ("外觀", &["主題：深色", "動態效果", "每週第一天：星期一"]),
                ("行事曆來源", &["選擇檔案", "匯出", "更新"]),
                (
                    "備份與更新",
                    &["立即檢查", "自動檢查更新", "從檔案還原", "存成檔案"],
                ),
                (
                    "顯示項目",
                    &["節氣", "每日宜忌", "國定假日（行政機關辦公日曆）"],
                ),
            ] {
                h.get_by_label(section).click();
                h.run();
                let r: Vec<_> = controls
                    .iter()
                    .map(|c| (*c, h.get_by_label(c).rect()))
                    .collect();
                for (k, (name, a)) in r.iter().enumerate() {
                    assert!(a.right() <= w - 8.0 && a.left() > 40.0, "{w} {name} {a}");
                    assert!(
                        r[k + 1..]
                            .iter()
                            .all(|(_, b)| !a.shrink(1.0).intersects(*b)),
                        "{w} {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn ui_restore_a_day_from_settings() {
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        let mut a = CalApp::new(Data::default(), Some(Store::new(&dir).unwrap()), None);
        a.auto_sync = false;
        a.data.settings.animate = false;
        a.data.events = vec![todo("昨天寫的", a.today)];
        a.save();
        a.data.events[0].title = "今天改壞了".into();
        a.save();
        a.open_settings();
        // 測試沒有外層視窗替它跑每格的工作，自己跑。
        let mut h = harness(a);
        h.get_by_label("備份與更新").click();
        h.run();
        h.get_by_label("選一天還原").click();
        h.run();
        no_id_clash(&h);
        h.get_by_label_contains("待辦 1").click();
        h.run();
        let ctx = h.ctx.clone();
        h.state_mut().tick(&ctx);
        h.run();
        no_id_clash(&h);
        assert_eq!(h.state().data.events[0].title, "今天改壞了", "還沒按確認");
        h.get_by_label("還原").click();
        h.run();
        assert_eq!(h.state().data.events[0].title, "昨天寫的");
        assert!(h.state().modal.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ui_new_version_and_portable_settings() {
        use crate::update::Latest;
        let mut a = app();
        a.portable = true;
        a.data.update.latest = Some(Latest {
            version: "99.0.0".into(),
            page: "https://github.com/a/b".into(),
        });
        a.open_settings();
        let mut h = harness(a);
        h.get_by_label("備份與更新").click();
        h.run();
        assert!(h.query_by_label("開啟下載頁").is_some());
        h.get_by_label("自動檢查更新").click();
        h.run();
        assert!(!h.state().data.update.auto);
        h.get_by_label("視窗與懸浮").click();
        h.run();
        assert!(
            h.query_by_label("登入 Windows 時自動啟動").is_none(),
            "可攜版不寫登錄檔"
        );
        h.get_by_label("快捷鍵：Ctrl+Shift").click();
        h.run();
        assert_eq!(h.state().data.settings.hotkey.label(), "Ctrl+Shift+N");
        h.get_by_label("隨時快速新增").click();
        h.run();
        assert!(!h.state().data.settings.hotkey.on && h.query_by_label("快捷鍵的字母").is_none());
    }

    #[test]
    fn ui_settings_search_finds_across_sections() {
        let mut a = app();
        a.open_settings();
        let mut h = harness(a);
        h.get_by_label("搜尋設定").focus();
        h.run();
        h.get_by_label("搜尋設定").type_text("蓋住");
        h.run();
        no_id_clash(&h);
        assert!(
            h.query_by_label("月曆與完整畫面：一般視窗").is_some(),
            "說明文字也找得到"
        );
        assert!(h.query_by_label("節氣").is_none() && h.query_by_label("動態效果").is_none());
        // 第一次 Esc 清掉搜尋，第二次才關閉。
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("節氣").is_some());
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().modal.is_none());
    }

    #[test]
    fn ui_choose_where_to_float_and_minimize() {
        use crate::model::WindowMode;
        let mut a = app();
        a.open_settings();
        let mut h = harness(a);
        h.get_by_label("視窗與懸浮").click();
        h.run();
        h.get_by_label("當天懸浮窗：只在桌面上").click();
        h.run();
        h.get_by_label("月曆與完整畫面：浮在所有視窗上").click();
        h.run();
        let s = &h.state().data.settings;
        assert_eq!(
            (s.small_mode, s.mode),
            (WindowMode::Desktop, WindowMode::Top)
        );
        h.get_by_label("立即縮小").click();
        h.run();
        assert!(h.state().minimize && h.state().modal.is_none());
        // 三種大小都有縮小鈕；工作列沒有輪播時改叫通知區。
        for size in [vec2(300.0, 160.0), vec2(304.0, 520.0), vec2(900.0, 640.0)] {
            let mut h = harness_sized(app(), size);
            h.get_by_label("縮小到工作列").click();
            h.run();
            assert!(h.state().minimize, "{size}");
            h.state_mut().data.settings.strip = false;
            h.run();
            assert!(h.query_by_label("縮小到通知區").is_some(), "{size}");
        }
    }

    #[test]
    fn ui_right_click_asks_for_the_menu() {
        for size in [
            MIN_SIZE,
            vec2(300.0, 160.0),
            vec2(304.0, 520.0),
            vec2(900.0, 640.0),
        ] {
            let mut h = harness_sized(app(), size);
            let at = pos2(size.x / 2.0, size.y / 2.0);
            h.hover_at(at);
            h.run();
            for pressed in [true, false] {
                let button = egui::PointerButton::Secondary;
                h.event(egui::Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                h.run();
            }
            assert!(h.state().menu && h.state().modal.is_none(), "{size}");
        }
    }

    #[test]
    fn ui_strip_options_fold_when_off() {
        let mut a = app();
        a.open_settings();
        let mut h = harness(a);
        h.get_by_label("工作列").click();
        h.run();
        assert!(h.query_by_label("也輪播今天的行程").is_some());
        h.get_by_label("在工作列輪播今天的待辦").click();
        h.run();
        assert!(!h.state().data.settings.strip && h.query_by_label("也輪播今天的行程").is_none());
    }
}
