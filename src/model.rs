//! 資料模型與存檔。
//!
//! 時間口徑：`Event::start`／`end` 是「牆上時間」。`tz` 為 `None` 代表本機時間；
//! 只有匯入的重複行程會保留原時區（跨日光節約時間才不會位移）。
//! `end` 一律不含（全天行程的 `end` 是最後一天的隔日 00:00）。

use crate::layout::View;
use crate::lunar::Lunar;
use crate::update::Update;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub id: String,
    /// 匯入來源的 UID，重複匯入時用來更新而不是新增。
    pub uid: Option<String>,
    /// 訂閱來源的 id；有值代表唯讀。
    pub source: Option<String>,
    /// 從哪一次檔案匯入來的（來源 id）；可以修改，但跟著那份匯入一起顯示或隱藏。
    pub batch: Option<String>,
    pub title: String,
    pub location: String,
    pub notes: String,
    pub all_day: bool,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub tz: Option<String>,
    pub rrule: Option<String>,
    pub exdates: Vec<NaiveDateTime>,
    /// 標籤 id；第一個決定顏色。
    pub tags: Vec<String>,
    /// 開始前幾分鐘提醒；全天行程以當天 09:00 起算。
    pub remind_min: Option<i64>,
    /// 待辦事項：`start` 是到期時間，指定時間的待辦 `end` 等於 `start`。
    pub todo: bool,
    /// 已完成的那幾次（原時區開始時間）；不重複的待辦最多一筆。
    pub done: Vec<NaiveDateTime>,
}

impl Event {
    /// `key` 是那一次的原時區開始時間。
    pub fn is_done(&self, key: NaiveDateTime) -> bool {
        self.todo
            && if self.rrule.is_some() {
                self.done.contains(&key)
            } else {
                !self.done.is_empty()
            }
    }

    pub fn set_done(&mut self, key: NaiveDateTime, on: bool) {
        if self.rrule.is_some() {
            self.done.retain(|d| *d != key);
        } else {
            self.done.clear();
        }
        if on {
            self.done.push(key);
        }
    }

    /// 重新匯入或同步時，保留在這裡勾選過的完成狀態。
    fn keep_done(&mut self, old: &[NaiveDateTime]) {
        if self.rrule.is_none() && !self.done.is_empty() {
            return;
        }
        for d in old {
            if !self.done.contains(d) {
                self.done.push(*d);
            }
        }
    }
}

impl Default for Event {
    fn default() -> Self {
        Self {
            id: new_id(),
            uid: None,
            source: None,
            batch: None,
            title: String::new(),
            location: String::new(),
            notes: String::new(),
            all_day: false,
            start: NaiveDateTime::default(),
            end: NaiveDateTime::default(),
            tz: None,
            rrule: None,
            exdates: Vec::new(),
            tags: Vec::new(),
            remind_min: None,
            todo: false,
            done: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: [u8; 3],
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayMark {
    pub date: NaiveDate,
    pub off: bool,
    pub name: String,
}

/// 匯入的農民曆；空白欄位沿用程式推算的內容。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlmanacDay {
    pub date: NaiveDate,
    #[serde(default)]
    pub good: String,
    #[serde(default)]
    pub bad: String,
    /// 節日或節氣名稱。
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    /// 內建的行政機關辦公日曆表。
    Holiday,
    /// 會自動更新的網址或共用資料夾檔案，ICS 或 CSV。
    Url,
    /// 從檔案匯入的一份資料：行程、待辦、放假日曆或農民曆。
    DaysFile,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub tag: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub last_sync: Option<DateTime<Local>>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub days: Vec<DayMark>,
    #[serde(default)]
    pub almanac: Vec<AlmanacDay>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowMode {
    /// 貼在桌面、永遠在其他視窗後面。
    Desktop,
    Normal,
    Top,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Combo {
    CtrlAlt,
    CtrlShift,
    AltShift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub on: bool,
    pub combo: Combo,
    /// A 到 Z。
    pub key: char,
}

impl Hotkey {
    pub fn label(self) -> String {
        let combo = match self.combo {
            Combo::CtrlAlt => "Ctrl+Alt",
            Combo::CtrlShift => "Ctrl+Shift",
            Combo::AltShift => "Alt+Shift",
        };
        format!("{combo}+{}", self.key)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: WindowMode,
    pub theme: ThemeChoice,
    /// 背景不透明度（百分比）。
    pub opacity: u8,
    pub scale: f32,
    pub locked: bool,
    pub monday_first: bool,
    /// 視窗位置與大小（邏輯點）。
    pub pos: Option<[f32; 2]>,
    pub size: [f32; 2],
    /// 三種樣子各自記住的大小（egui 點，不含介面縮放）。
    pub day_size: [f32; 2],
    pub month_size: [f32; 2],
    pub full_size: [f32; 2],
    /// 縮小成當天時改用的位置。1.2 以前存的是「是否浮在最上層」。
    #[serde(alias = "float_small", deserialize_with = "small_mode")]
    pub small_mode: WindowMode,
    /// 登入後自動啟動時不開主視窗，只留工作列。
    pub start_small: bool,
    /// 在任何程式都能用的快速新增快捷鍵。
    pub hotkey: Hotkey,
    /// 動態效果。
    pub animate: bool,
    /// 顯示農曆日期。
    pub lunar: bool,
    /// 顯示二十四節氣。
    pub terms: bool,
    /// 顯示傳統節日。
    pub festivals: bool,
    /// 顯示每日宜忌。
    pub almanac: bool,
    /// 新增的行程與待辦自動加上的標籤 id。
    pub default_tag: Option<String>,
    /// 快速新增與「＋」預設建立待辦，否則建立行程。
    pub quick_todo: bool,
    /// 在工作列輪播今天的事項。
    pub strip: bool,
    /// 放在開始按鈕旁，否則放在通知區旁。
    pub strip_left: bool,
    /// 除了待辦也輪播行程。
    pub strip_events: bool,
    /// 每一則停留幾秒。
    pub strip_seconds: u8,
    pub last_seen: Option<NaiveDate>,
    pub last_reminder_check: Option<NaiveDateTime>,
}

fn small_mode<'de, D: serde::Deserializer<'de>>(d: D) -> Result<WindowMode, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Mode(WindowMode),
        Float(bool),
    }
    Ok(match Saved::deserialize(d)? {
        Saved::Mode(m) => m,
        Saved::Float(true) => WindowMode::Top,
        Saved::Float(false) => WindowMode::Desktop,
    })
}

impl Settings {
    /// 換成另一個設定檔的內容；視窗位置、大小與執行紀錄是共用的。
    fn adopt(&mut self, other: &Settings) {
        *self = Settings {
            locked: self.locked,
            start_small: self.start_small,
            hotkey: self.hotkey,
            pos: self.pos,
            size: self.size,
            day_size: self.day_size,
            month_size: self.month_size,
            full_size: self.full_size,
            last_seen: self.last_seen,
            last_reminder_check: self.last_reminder_check,
            ..other.clone()
        };
    }

    /// 要寫出來的節日或節氣。
    pub fn special<'a>(&self, l: &'a Lunar) -> Option<&'a str> {
        l.festival
            .as_deref()
            .filter(|_| self.festivals)
            .or(l.term.filter(|_| self.terms))
    }

    /// 日期旁邊的小字：節日、節氣，都沒有就寫農曆日期。
    /// `date` 決定日期的寫法：`Lunar::date` 含月份，`Lunar::plain` 是短字。
    pub fn lunar_label(&self, l: &Lunar, date: fn(&Lunar) -> String) -> Option<String> {
        self.special(l)
            .map(Into::into)
            .or_else(|| self.lunar.then(|| date(l)))
    }

    /// 一週從星期幾開始。
    pub fn week_start(&self) -> Weekday {
        if self.monday_first {
            Weekday::Mon
        } else {
            Weekday::Sun
        }
    }

    pub fn size_slot(&mut self, v: View) -> &mut [f32; 2] {
        match v {
            View::Day => &mut self.day_size,
            View::Month => &mut self.month_size,
            View::Full => &mut self.full_size,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: WindowMode::Desktop,
            theme: ThemeChoice::System,
            opacity: 94,
            scale: 1.0,
            locked: false,
            monday_first: false,
            pos: None,
            size: [840.0, 580.0],
            day_size: [280.0, 152.0],
            month_size: [304.0, 520.0],
            full_size: [840.0, 580.0],
            small_mode: WindowMode::Top,
            start_small: false,
            hotkey: Hotkey {
                on: true,
                combo: Combo::CtrlAlt,
                key: 'N',
            },
            animate: true,
            lunar: true,
            terms: true,
            festivals: true,
            almanac: true,
            default_tag: None,
            quick_todo: true,
            strip: true,
            strip_left: false,
            strip_events: true,
            strip_seconds: 5,
            last_seen: None,
            last_reminder_check: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Data {
    pub version: u32,
    pub events: Vec<Event>,
    pub tags: Vec<Tag>,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// 使用中的設定檔 id。
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub update: Update,
}

/// 一組「要顯示什麼、長什麼樣子」。使用中的那一組以 `Data` 裡的現況為準，存檔時抄回這裡；
/// 行程、待辦、標籤與來源本身由所有設定檔共用。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub hidden_sources: Vec<String>,
    #[serde(default)]
    pub hidden_tags: Vec<String>,
}

pub const HOLIDAY_ID: &str = "holiday-tw";

impl Default for Data {
    fn default() -> Self {
        let tag = |name: &str, color| Tag {
            id: new_id(),
            name: name.into(),
            color,
            hidden: false,
        };
        let mut data = Self {
            version: 1,
            events: Vec::new(),
            tags: vec![
                tag("工作", [59, 111, 182]),
                tag("會議", [124, 92, 176]),
                tag("個人", [58, 140, 98]),
                tag("重要", [201, 84, 59]),
            ],
            sources: vec![Source {
                id: HOLIDAY_ID.into(),
                name: "國定假日（行政機關辦公日曆）".into(),
                kind: SourceKind::Holiday,
                url: String::new(),
                tag: None,
                enabled: true,
                last_sync: None,
                last_error: None,
                days: crate::csv_import::bundled_holidays(),
                almanac: Vec::new(),
            }],
            settings: Settings::default(),
            profiles: Vec::new(),
            profile: String::new(),
            update: Update::default(),
        };
        data.fix_profiles();
        data
    }
}

impl Data {
    /// 至少要有一個設定檔，且使用中的要存在。
    fn fix_profiles(&mut self) {
        if self.profiles.is_empty() {
            self.profiles.push(Profile {
                id: new_id(),
                name: "預設".into(),
                settings: Settings::default(),
                hidden_sources: Vec::new(),
                hidden_tags: Vec::new(),
            });
        }
        if !self.profiles.iter().any(|p| p.id == self.profile) {
            self.profile = self.profiles[0].id.clone();
        }
        self.stash();
    }

    /// 把畫面上的現況抄回使用中的設定檔。
    pub fn stash(&mut self) {
        let hidden_sources = self
            .sources
            .iter()
            .filter(|s| !s.enabled)
            .map(|s| s.id.clone())
            .collect();
        let hidden_tags = self
            .tags
            .iter()
            .filter(|t| t.hidden)
            .map(|t| t.id.clone())
            .collect();
        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == self.profile) {
            (p.settings, p.hidden_sources, p.hidden_tags) =
                (self.settings.clone(), hidden_sources, hidden_tags);
        }
    }

    /// 換成備份的內容；視窗位置、快捷鍵等屬於這台電腦的留著。
    pub fn take_over(&mut self, other: Data) {
        let mut settings = self.settings.clone();
        settings.adopt(&other.settings);
        *self = Data {
            settings,
            update: self.update.clone(),
            ..other
        };
        self.stash();
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == self.profile)
    }

    pub fn switch_profile(&mut self, id: &str) -> bool {
        let Some(p) = self
            .profiles
            .iter()
            .find(|p| p.id == id && p.id != self.profile)
            .cloned()
        else {
            return false;
        };
        self.stash();
        self.settings.adopt(&p.settings);
        for s in &mut self.sources {
            s.enabled = !p.hidden_sources.contains(&s.id);
        }
        for t in &mut self.tags {
            t.hidden = p.hidden_tags.contains(&t.id);
        }
        self.profile = p.id;
        true
    }

    /// 以現在的樣子為底新增一個，並切換過去。
    pub fn add_profile(&mut self, name: &str) {
        self.stash();
        if let Some(mut p) = self.active_profile().cloned() {
            (p.id, p.name) = (new_id(), name.into());
            self.profile = p.id.clone();
            self.profiles.push(p);
        }
    }

    /// 刪除設定檔；刪的是使用中的就先換到另一個，最後一個不能刪。
    pub fn remove_profile(&mut self, id: &str) {
        if let Some(next) = self
            .profiles
            .iter()
            .find(|p| p.id != id)
            .map(|p| p.id.clone())
        {
            if self.profile == id {
                self.switch_profile(&next);
            }
            self.profiles.retain(|p| p.id != id);
        }
    }

    /// 剛加入的來源只在使用中的設定檔顯示。
    pub fn hide_elsewhere(&mut self, source_id: &str) {
        for p in self.profiles.iter_mut().filter(|p| p.id != self.profile) {
            p.hidden_sources.push(source_id.into());
        }
    }
}

/// 匯入檔解析結果，尚未寫入資料。
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub events: Vec<ParsedEvent>,
    pub days: Vec<DayMark>,
    pub almanac: Vec<AlmanacDay>,
    pub warnings: Vec<String>,
}

impl Parsed {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.days.is_empty() && self.almanac.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct ParsedEvent {
    pub ev: Event,
    pub tag_names: Vec<String>,
}

pub const PALETTE: [[u8; 3]; 10] = [
    [59, 111, 182],
    [124, 92, 176],
    [58, 140, 98],
    [201, 84, 59],
    [196, 138, 32],
    [44, 141, 150],
    [190, 82, 128],
    [112, 128, 60],
    [139, 98, 70],
    [108, 117, 128],
];

impl Data {
    pub fn tag(&self, id: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.id == id)
    }

    /// 依名稱取得標籤，沒有就建立。
    pub fn ensure_tag(&mut self, name: &str) -> String {
        let name = name.trim();
        if let Some(t) = self.tags.iter().find(|t| t.name.eq_ignore_ascii_case(name)) {
            return t.id.clone();
        }
        let color = PALETTE
            .iter()
            .find(|c| !self.tags.iter().any(|t| t.color == **c))
            .copied()
            .unwrap_or(PALETTE[self.tags.len() % PALETTE.len()]);
        let id = new_id();
        self.tags.push(Tag {
            id: id.clone(),
            name: name.into(),
            color,
            hidden: false,
        });
        id
    }

    pub fn delete_tag(&mut self, id: &str) {
        self.tags.retain(|t| t.id != id);
        for e in &mut self.events {
            e.tags.retain(|t| t != id);
        }
        for s in &mut self.sources {
            if s.tag.as_deref() == Some(id) {
                s.tag = None;
            }
        }
        for s in self
            .profiles
            .iter_mut()
            .map(|p| &mut p.settings)
            .chain([&mut self.settings])
        {
            if s.default_tag.as_deref() == Some(id) {
                s.default_tag = None;
            }
        }
    }

    /// 行程是否顯示：來源要啟用；有標籤時至少一個標籤可見。
    pub fn is_visible(&self, ev: &Event) -> bool {
        if let Some(sid) = &ev.source
            && !self.sources.iter().any(|s| &s.id == sid && s.enabled)
        {
            return false;
        }
        // 那份匯入若已從來源清單移除，留下來的行程照常顯示。
        if let Some(b) = &ev.batch
            && self.sources.iter().any(|s| &s.id == b && !s.enabled)
        {
            return false;
        }
        let mut known = ev.tags.iter().filter_map(|t| self.tag(t)).peekable();
        known.peek().is_none() || known.any(|t| !t.hidden)
    }

    /// 併入匯入檔的行程與待辦。同 UID 的更新內容，保留 id、標籤、提醒與完成狀態。
    /// `batch` 是這份匯入的來源 id。回傳（新增數, 更新數）。
    pub fn import_events(
        &mut self,
        parsed: Vec<ParsedEvent>,
        tag: Option<&str>,
        batch: Option<&str>,
    ) -> (usize, usize) {
        let (mut added, mut updated) = (0, 0);
        let mut index: HashMap<String, usize> = self
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.source.is_none())
            .filter_map(|(i, e)| e.uid.clone().map(|u| (u, i)))
            .collect();
        for ParsedEvent { mut ev, tag_names } in parsed {
            if let Some(&i) = ev.uid.as_ref().and_then(|u| index.get(u)) {
                let old = &self.events[i];
                ev.id = old.id.clone();
                ev.tags = old.tags.clone();
                ev.remind_min = old.remind_min;
                ev.batch = old.batch.clone().or(batch.map(Into::into));
                ev.keep_done(&old.done);
                self.events[i] = ev;
                updated += 1;
                continue;
            }
            ev.batch = batch.map(Into::into);
            ev.tags.extend(tag.map(str::to_owned));
            for n in tag_names {
                let id = self.ensure_tag(&n);
                if !ev.tags.contains(&id) {
                    ev.tags.push(id);
                }
            }
            if let Some(u) = &ev.uid {
                index.insert(u.clone(), self.events.len());
            }
            self.events.push(ev);
            added += 1;
        }
        (added, updated)
    }

    /// 用同步結果整批取代某個訂閱的行程。
    pub fn replace_source_events(&mut self, source_id: &str, parsed: Vec<ParsedEvent>) {
        let Some(tag) = self
            .sources
            .iter()
            .find(|s| s.id == source_id)
            .map(|s| s.tag.clone())
        else {
            return; // 同步期間來源已被刪除
        };
        let mine = |e: &Event| e.source.as_deref() == Some(source_id);
        let done: HashMap<String, Vec<NaiveDateTime>> = self
            .events
            .iter()
            .filter(|e| mine(e) && !e.done.is_empty())
            .filter_map(|e| Some((e.uid.clone()?, e.done.clone())))
            .collect();
        self.events.retain(|e| !mine(e));
        for ParsedEvent { mut ev, .. } in parsed {
            if let Some(d) = ev.uid.as_ref().and_then(|u| done.get(u)) {
                ev.keep_done(d);
            }
            ev.source = Some(source_id.into());
            ev.tags = tag.iter().cloned().collect();
            self.events.push(ev);
        }
    }

    /// 以年度為單位合併放假日，新資料取代同年度舊資料。
    pub fn merge_days(&mut self, source_id: &str, days: Vec<DayMark>) {
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == source_id) {
            let years: Vec<i32> = days.iter().map(|d| d.date.year()).collect();
            s.days.retain(|d| !years.contains(&d.date.year()));
            s.days.extend(days);
            s.days.sort_by_key(|d| d.date);
        }
    }

    /// 登記一份檔案匯入並寫入放假日與農民曆；同名的來源合併更新。回傳來源 id。
    pub fn import_days(
        &mut self,
        name: &str,
        days: Vec<DayMark>,
        almanac: Vec<AlmanacDay>,
    ) -> String {
        let known = self
            .sources
            .iter()
            .find(|s| s.kind == SourceKind::DaysFile && s.name == name)
            .map(|s| s.id.clone());
        let id = known.unwrap_or_else(|| {
            let id = new_id();
            self.sources.push(Source {
                id: id.clone(),
                name: name.into(),
                kind: SourceKind::DaysFile,
                url: String::new(),
                tag: None,
                enabled: true,
                last_sync: Some(Local::now()),
                last_error: None,
                days: Vec::new(),
                almanac: Vec::new(),
            });
            id
        });
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == id) {
            s.last_sync = Some(Local::now());
            let fresh: HashSet<NaiveDate> = almanac.iter().map(|d| d.date).collect();
            s.almanac.retain(|d| !fresh.contains(&d.date));
            s.almanac.extend(almanac);
            s.almanac.sort_by_key(|d| d.date);
        }
        self.merge_days(&id, days);
        id
    }

    /// 移除來源，連同它帶來的行程與待辦。
    pub fn remove_source(&mut self, id: &str) {
        self.sources.retain(|x| x.id != id);
        self.events
            .retain(|e| e.source.as_deref() != Some(id) && e.batch.as_deref() != Some(id));
    }

    /// 復原匯入之後，拿掉已經沒有內容的檔案來源。
    pub fn drop_empty_files(&mut self) {
        let used: HashSet<&String> = self
            .events
            .iter()
            .filter_map(|e| e.batch.as_ref())
            .collect();
        self.sources.retain(|s| {
            s.kind != SourceKind::DaysFile
                || !s.days.is_empty()
                || !s.almanac.is_empty()
                || used.contains(&s.id)
        });
    }

    /// 來源裡有什麼，例如「待辦 3、放假日曆 365 天」。
    pub fn contents(&self, s: &Source) -> String {
        let mine = |e: &&Event| e.source.as_ref() == Some(&s.id) || e.batch.as_ref() == Some(&s.id);
        let (todos, events): (Vec<_>, Vec<_>) =
            self.events.iter().filter(mine).partition(|e| e.todo);
        [
            (events.len(), "行程", ""),
            (todos.len(), "待辦", ""),
            (s.days.len(), "放假日曆", " 天"),
            (s.almanac.len(), "農民曆", " 天"),
        ]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, name, unit)| format!("{name} {n}{unit}"))
        .collect::<Vec<_>>()
        .join("、")
    }

    /// 匯入的農民曆，後加入的來源優先。
    pub fn almanac_index(&self) -> HashMap<NaiveDate, AlmanacDay> {
        let on = self.sources.iter().filter(|s| s.enabled);
        on.flat_map(|s| s.almanac.iter())
            .map(|d| (d.date, d.clone()))
            .collect()
    }

    /// 日期 → 放假資訊。公司匯入的日曆優先於國定假日。
    pub fn day_index(&self) -> HashMap<NaiveDate, DayMark> {
        let mut map = HashMap::new();
        let (national, company): (Vec<_>, Vec<_>) = self
            .sources
            .iter()
            .filter(|s| s.enabled)
            .partition(|s| s.kind == SourceKind::Holiday);
        for s in national.into_iter().chain(company) {
            for d in &s.days {
                map.insert(d.date, d.clone());
            }
        }
        map
    }
}

pub fn is_weekend(d: NaiveDate) -> bool {
    matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
}

pub fn midnight(d: NaiveDate) -> NaiveDateTime {
    d.and_time(NaiveTime::MIN)
}

pub fn next_day(d: NaiveDate) -> NaiveDate {
    d.checked_add_days(Days::new(1)).unwrap_or(d)
}

/// 負責讀寫 `data.json`。每次寫入先寫暫存檔再換名，並保留上一版 `.bak`。
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("無法建立資料夾 {}", dir.display()))?;
        Ok(Self {
            path: dir.join("data.json"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    pub fn default_dir() -> PathBuf {
        std::env::var_os("APPDATA")
            .map_or_else(|| ".".into(), PathBuf::from)
            .join("DeskCalendar")
    }

    /// 讀檔。主檔損毀時改讀備份，並把壞檔留存；第二個值是要告訴使用者的訊息。
    pub fn load(&self) -> Result<(Data, Option<String>)> {
        let bak = self.path.with_extension("json.bak");
        if !self.path.exists() {
            if bak.exists() {
                return Ok((read(&bak)?, Some("主資料檔不見了，已從備份還原".into())));
            }
            return Ok((Data::default(), None));
        }
        match read(&self.path) {
            Ok(d) => Ok((d, None)),
            Err(e) => {
                let stamp = Local::now().format("%Y%m%d-%H%M%S");
                let keep = self
                    .path
                    .with_file_name(format!("data.corrupt-{stamp}.json"));
                fs::copy(&self.path, &keep).context("資料檔損毀，且無法另存壞檔")?;
                if bak.exists()
                    && let Ok(d) = read(&bak)
                {
                    return Ok((
                        d,
                        Some(format!(
                            "資料檔損毀，已改用上一版備份；壞檔留在 {}",
                            keep.display()
                        )),
                    ));
                }
                Err(e.context(format!(
                    "資料檔損毀且沒有可用備份，壞檔留在 {}",
                    keep.display()
                )))
            }
        }
    }

    pub fn save(&self, data: &Data) -> Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        let mut f =
            fs::File::create(&tmp).with_context(|| format!("無法寫入 {}", tmp.display()))?;
        f.write_all(&serde_json::to_vec_pretty(data)?)?;
        f.sync_all()?;
        drop(f);
        // 只有讀得回來的主檔才值得當備份，避免壞檔蓋掉好備份。
        if self.path.exists() && read(&self.path).is_ok() {
            fs::copy(&self.path, self.path.with_extension("json.bak")).context("無法更新備份")?;
        }
        fs::rename(&tmp, &self.path).context("無法更新資料檔")?;
        Ok(())
    }
}

pub fn read(p: &Path) -> Result<Data> {
    let bytes = fs::read(p).with_context(|| format!("無法讀取 {}", p.display()))?;
    let mut data: Data =
        serde_json::from_slice(&bytes).with_context(|| format!("{} 格式錯誤", p.display()))?;
    data.fix_profiles();
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn parsed(uid: &str, title: &str) -> ParsedEvent {
        ParsedEvent {
            ev: Event {
                uid: Some(uid.into()),
                title: title.into(),
                ..Default::default()
            },
            tag_names: vec![],
        }
    }

    #[test]
    fn reimport_updates_in_place_and_keeps_user_tags() {
        let mut data = Data::default();
        let work = data.tags[0].id.clone();
        assert_eq!(
            data.import_events(
                vec![parsed("a", "舊"), parsed("b", "乙")],
                Some(&work),
                None
            ),
            (2, 0)
        );
        let id = data.events[0].id.clone();
        data.events[0].remind_min = Some(10);
        assert_eq!(
            data.import_events(vec![parsed("a", "新")], None, None),
            (0, 1)
        );
        assert_eq!(data.events.len(), 2);
        assert_eq!(
            (data.events[0].title.as_str(), &data.events[0].id),
            ("新", &id)
        );
        assert_eq!(
            (data.events[0].tags.clone(), data.events[0].remind_min),
            (vec![work], Some(10))
        );
    }

    #[test]
    fn done_state_per_occurrence_and_kept_on_update() {
        let t = |s: &str| midnight(d(s));
        let mut one = Event {
            todo: true,
            start: t("2027-01-04"),
            ..Default::default()
        };
        one.set_done(one.start, true);
        // 改了日期仍是同一件事，狀態不變。
        one.start = t("2027-01-06");
        assert!(one.is_done(one.start));
        one.set_done(one.start, false);
        assert!(!one.is_done(t("2027-01-04")));

        let mut many = Event {
            rrule: Some("FREQ=DAILY".into()),
            ..one.clone()
        };
        many.set_done(t("2027-01-06"), true);
        many.set_done(t("2027-01-07"), true);
        many.set_done(t("2027-01-06"), false);
        assert!(!many.is_done(t("2027-01-06")) && many.is_done(t("2027-01-07")));

        let todo = |done: bool| {
            let mut p = parsed("x", "繳費");
            p.ev.todo = true;
            p.ev.set_done(p.ev.start, done);
            p
        };
        let mut data = Data::default();
        data.import_events(vec![todo(false)], None, None);
        data.import_events(vec![todo(true)], None, None);
        assert_eq!(data.events[0].done.len(), 1, "來源標完成就跟著完成");
        data.import_events(vec![todo(false)], None, None);
        assert_eq!(
            data.events[0].done.len(),
            1,
            "在這裡完成的不會被重新匯入蓋掉"
        );

        data.replace_source_events(HOLIDAY_ID, vec![todo(false)]);
        let sub = data.events.iter().position(|e| e.source.is_some()).unwrap();
        let key = data.events[sub].start;
        data.events[sub].set_done(key, true);
        data.replace_source_events(HOLIDAY_ID, vec![todo(false)]);
        assert!(
            data.events
                .iter()
                .find(|e| e.source.is_some())
                .unwrap()
                .is_done(key)
        );
    }

    #[test]
    fn profiles_remember_what_to_show() {
        let mut data = Data::default();
        let (work_tag, home_tag) = (data.tags[0].id.clone(), data.tags[2].id.clone());
        data.profiles[0].name = "工作".into();
        data.tags[2].hidden = true;
        data.settings.opacity = 70;
        let work = data.profile.clone();

        data.add_profile("私人");
        assert!(
            data.settings.opacity == 70 && data.tags[2].hidden,
            "新增的以現況為底"
        );
        (data.settings.terms, data.settings.opacity) = (false, 100);
        (data.tags[0].hidden, data.tags[2].hidden) = (true, false);
        data.sources[0].enabled = false;
        data.settings.month_size = [333.0, 500.0];

        assert!(data.switch_profile(&work));
        assert!(data.settings.terms && data.settings.opacity == 70 && data.sources[0].enabled);
        assert_eq!(data.settings.month_size, [333.0, 500.0], "視窗大小共用");
        let hidden = |d: &Data, id: &str| d.tag(id).unwrap().hidden;
        assert!(!hidden(&data, &work_tag) && hidden(&data, &home_tag));

        let home = data.profiles[1].id.clone();
        assert!(
            data.switch_profile(&home)
                && !data.switch_profile(&home)
                && !data.switch_profile("沒有")
        );
        assert!(!data.settings.terms && !data.sources[0].enabled && hidden(&data, &work_tag));

        data.remove_profile(&data.profile.clone());
        assert_eq!(
            (data.profiles.len(), &data.profile, data.settings.terms),
            (1, &work, true)
        );
        data.remove_profile(&data.profile.clone());
        assert_eq!(data.profiles.len(), 1, "最後一個不能刪");
    }

    /// 1.2 以前只記「縮小成當天時要不要浮在最上層」。
    #[test]
    fn old_float_setting_becomes_a_place() {
        let read = |s: &str| serde_json::from_str::<Settings>(s).unwrap().small_mode;
        assert_eq!(read(r#"{"float_small":true}"#), WindowMode::Top);
        assert_eq!(read(r#"{"float_small":false}"#), WindowMode::Desktop);
        assert_eq!(read(r#"{"small_mode":"Normal"}"#), WindowMode::Normal);
        assert_eq!(read("{}"), WindowMode::Top);
        let s = Settings {
            small_mode: WindowMode::Desktop,
            ..Default::default()
        };
        assert_eq!(
            read(&serde_json::to_string(&s).unwrap()),
            WindowMode::Desktop
        );
    }

    #[test]
    fn places_belong_to_a_profile_but_startup_is_shared() {
        let mut data = Data::default();
        let first = data.profile.clone();
        data.add_profile("私人");
        let second = data.profile.clone();
        data.settings.small_mode = WindowMode::Desktop;
        data.settings.start_small = true;
        data.switch_profile(&first);
        assert_eq!(
            (data.settings.small_mode, data.settings.start_small),
            (WindowMode::Top, true)
        );
        // 刪掉不是使用中的那個，不會換走目前的設定檔。
        data.remove_profile(&second);
        assert_eq!((data.profiles.len(), &data.profile), (1, &first));
    }

    #[test]
    fn each_import_is_shown_or_hidden_on_its_own() {
        let mut data = Data::default();
        let a = data.import_days("甲檔", vec![], vec![]);
        data.import_events(vec![parsed("a", "甲")], None, Some(&a));
        let b = data.import_days("乙檔", vec![], vec![]);
        data.import_events(vec![parsed("b", "乙"), parsed("a", "甲改")], None, Some(&b));
        assert_eq!(
            data.events[0].batch.as_ref(),
            Some(&a),
            "更新既有的一筆，仍屬於原本那份匯入"
        );
        let shown = |d: &Data| {
            d.events
                .iter()
                .filter(|e| d.is_visible(e))
                .map(|e| e.title.clone())
                .collect::<Vec<_>>()
        };
        data.sources.iter_mut().find(|s| s.id == a).unwrap().enabled = false;
        assert_eq!(shown(&data), ["乙"]);

        // 只在目前設定檔顯示的來源，換到別的設定檔就看不到。
        data.add_profile("私人");
        let first = data.profiles[0].id.clone();
        let c = data.import_days("丙檔", vec![], vec![]);
        data.import_events(vec![parsed("c", "丙")], None, Some(&c));
        data.hide_elsewhere(&c);
        assert_eq!(shown(&data), ["乙", "丙"]);
        data.switch_profile(&first);
        assert_eq!(shown(&data), ["乙"]);

        data.remove_source(&b);
        assert_eq!(
            data.events
                .iter()
                .map(|e| e.title.as_str())
                .collect::<Vec<_>>(),
            ["甲改", "丙"]
        );
        data.events.retain(|e| e.title != "丙");
        data.drop_empty_files();
        assert_eq!(
            data.sources
                .iter()
                .map(|s| s.name.as_str())
                .skip(1)
                .collect::<Vec<_>>(),
            ["甲檔"]
        );
    }

    #[test]
    fn labels_follow_switches() {
        let l = crate::lunar::of(d("2026-12-22")).unwrap();
        let mut s = Settings::default();
        assert_eq!(s.lunar_label(&l, Lunar::plain).as_deref(), Some("冬至"));
        s.terms = false;
        assert_eq!(
            (
                s.lunar_label(&l, Lunar::plain).as_deref(),
                s.lunar_label(&l, Lunar::date).as_deref()
            ),
            (Some("十四"), Some("十一月十四"))
        );
        s.lunar = false;
        assert_eq!(s.lunar_label(&l, Lunar::plain), None);
        let l = crate::lunar::of(d("2026-02-17")).unwrap();
        assert_eq!(s.special(&l), Some("春節"));
        s.festivals = false;
        assert_eq!(s.special(&l), None);
    }

    #[test]
    fn imported_almanac_merges_by_date_and_follows_switch() {
        let day = |date: &str, good: &str| AlmanacDay {
            date: d(date),
            good: good.into(),
            bad: String::new(),
            note: String::new(),
        };
        let mut data = Data::default();
        data.import_days(
            "農民曆",
            vec![],
            vec![day("2027-01-01", "舊"), day("2027-01-02", "祭祀")],
        );
        data.import_days("農民曆", vec![], vec![day("2027-01-01", "嫁娶")]);
        let got = data.almanac_index();
        assert_eq!(
            (
                got.len(),
                got[&d("2027-01-01")].good.as_str(),
                got[&d("2027-01-02")].good.as_str()
            ),
            (2, "嫁娶", "祭祀")
        );
        assert_eq!(data.sources.len(), 2);
        data.sources[1].enabled = false;
        assert!(data.almanac_index().is_empty());
    }

    /// 第一版存的檔沒有待辦、農曆等欄位，要能照樣讀進來。
    #[test]
    fn reads_files_from_the_first_version() {
        let old = r#"{"version":1,"events":[{"id":"a","title":"週會","all_day":false,"start":"2026-12-24T10:00:00","end":"2026-12-24T11:00:00","tags":[],"exdates":[]}],
            "tags":[],"sources":[{"id":"holiday-tw","name":"國定假日","kind":"Holiday","enabled":true}],"settings":{"opacity":80}}"#;
        let mut data: Data = serde_json::from_str(old).unwrap();
        assert!(!data.events[0].todo && data.sources[0].almanac.is_empty());
        assert!(data.settings.lunar && data.settings.quick_todo && data.settings.opacity == 80);
        data.fix_profiles();
        assert_eq!(
            (data.profiles.len(), data.profiles[0].settings.opacity),
            (1, 80)
        );
    }

    #[test]
    fn visibility_follows_tags_and_source() {
        let mut data = Data::default();
        let (a, b) = (data.tags[0].id.clone(), data.tags[1].id.clone());
        let mut e = Event {
            tags: vec![a, b],
            ..Default::default()
        };
        data.tags[0].hidden = true;
        assert!(data.is_visible(&e), "還有一個標籤可見");
        data.tags[1].hidden = true;
        assert!(!data.is_visible(&e));
        e.tags.clear();
        assert!(data.is_visible(&e), "沒有標籤的行程不受篩選影響");
        e.source = Some("不存在".into());
        assert!(!data.is_visible(&e));
    }

    #[test]
    fn deleting_tag_clears_references() {
        let mut data = Data::default();
        let id = data.tags[0].id.clone();
        data.events.push(Event {
            tags: vec![id.clone()],
            ..Default::default()
        });
        data.delete_tag(&id);
        assert!(data.events[0].tags.is_empty() && data.tag(&id).is_none());
    }

    #[test]
    fn company_days_override_national_and_merge_by_year() {
        let mut data = Data::default();
        let day = d("2027-01-01");
        assert!(data.day_index()[&day].off);
        data.import_days(
            "公司",
            vec![DayMark {
                date: day,
                off: false,
                name: "盤點上班".into(),
            }],
            vec![],
        );
        assert!(!data.day_index()[&day].off);
        assert!(
            data.day_index()[&d("2027-02-05")].off,
            "公司沒列的日子仍用國定假日"
        );
        data.import_days(
            "公司",
            vec![DayMark {
                date: d("2027-03-02"),
                off: true,
                name: "廠慶".into(),
            }],
            vec![],
        );
        assert_eq!(
            data.sources
                .iter()
                .filter(|s| s.kind == SourceKind::DaysFile)
                .count(),
            1
        );
        assert!(data.day_index()[&day].off, "同年度重匯入會取代舊內容");
    }

    #[test]
    fn save_load_backup_and_corruption() {
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        let store = Store::new(&dir).unwrap();
        let mut data = store.load().unwrap().0;
        data.events.push(Event {
            title: "第一版".into(),
            ..Default::default()
        });
        store.save(&data).unwrap();
        data.events[0].title = "第二版".into();
        store.save(&data).unwrap();
        let (got, msg) = store.load().unwrap();
        assert_eq!((got.events[0].title.as_str(), msg), ("第二版", None));

        fs::write(&store.path, b"{ broken").unwrap();
        let (got, msg) = store.load().unwrap();
        assert_eq!(got.events[0].title, "第一版");
        assert!(msg.unwrap().contains("備份"));
        store.save(&got).unwrap();
        assert_eq!(
            read(&dir.join("data.json.bak")).unwrap().events[0].title,
            "第一版",
            "壞檔不可蓋掉備份"
        );

        fs::write(&store.path, b"x").unwrap();
        fs::write(dir.join("data.json.bak"), b"x").unwrap();
        assert!(store.load().is_err(), "全壞時要報錯，不可默默清空");
        fs::remove_dir_all(dir).unwrap();
    }
}
