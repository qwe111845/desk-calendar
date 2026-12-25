//! 新增／修改行程與待辦的對話框。

use crate::csv_import::{parse_date, parse_time};
use crate::layout::{add_months, month_range};
use crate::links;
use crate::model::{Data, Event, midnight, new_id, next_day};
use crate::recur::to_local;
use crate::theme::{self, Icon, Pal, small};
use chrono::{Datelike, Days, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use egui::{ComboBox, Id, Popup, PopupCloseBehavior, Sense, TextEdit, Ui, vec2};

/// 行程的哪一頭。
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Start,
    Finish,
}

pub enum Outcome {
    Keep,
    Close,
    Save,
    Delete,
    /// 把訂閱行程複製成可以修改的行程。
    Copy,
}

pub struct Editor {
    pub draft: Event,
    /// 修改既有行程時的原始內容；新增為 `None`。
    pub original: Option<Event>,
    /// 從哪一次重複點進來（原時區開始時間）。
    pub key: Option<NaiveDateTime>,
    pub only_this: bool,
    /// 待辦是否已完成（重複待辦指點進來的那一次）。
    done: bool,
    start_date: NaiveDate,
    end_date: NaiveDate,
    start_time: String,
    end_time: String,
    repeat: String,
    until: Option<NaiveDate>,
    focus_title: bool,
}

pub const REPEATS: [(&str, &str); 7] = [
    ("", "不重複"),
    ("FREQ=DAILY", "每天"),
    (
        "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
        "每個工作日（週一至週五）",
    ),
    ("FREQ=WEEKLY", "每週"),
    ("FREQ=WEEKLY;INTERVAL=2", "每兩週"),
    ("FREQ=MONTHLY", "每月"),
    ("FREQ=YEARLY", "每年"),
];

/// 把 RRULE 拆成規則本體與結束日期。
pub fn split_rule(rule: &str) -> (String, Option<NaiveDate>) {
    let mut until = None;
    let base: Vec<&str> = rule
        .split(';')
        .filter(|p| match p.strip_prefix("UNTIL=") {
            Some(v) => {
                until = v.get(..8).and_then(parse_date);
                until.is_none()
            }
            None => !p.is_empty(),
        })
        .collect();
    (base.join(";"), until)
}

pub fn join_rule(base: &str, until: Option<NaiveDate>, all_day: bool) -> Option<String> {
    if base.is_empty() {
        return None;
    }
    Some(match until {
        Some(d) if all_day => format!("{base};UNTIL={}", d.format("%Y%m%d")),
        Some(d) => format!("{base};UNTIL={}T235959", d.format("%Y%m%d")),
        None => base.to_owned(),
    })
}

pub fn weekday_name(d: Weekday) -> &'static str {
    ["一", "二", "三", "四", "五", "六", "日"][d.num_days_from_monday() as usize]
}

pub fn remind_label(min: Option<i64>, all_day: bool) -> String {
    match (min, all_day) {
        (None, _) => "不提醒".into(),
        (Some(0), true) => "當天 09:00".into(),
        (Some(m), true) if m % 1440 == 0 => format!("{} 天前 09:00", m / 1440),
        (Some(0), false) => "準時".into(),
        (Some(m), _) if m % 1440 == 0 => format!("{} 天前", m / 1440),
        (Some(m), _) if m % 60 == 0 => format!("{} 小時前", m / 60),
        (Some(m), _) => format!("{m} 分鐘前"),
    }
}

impl Editor {
    pub fn create(day: NaiveDate, now: NaiveDateTime, todo: bool) -> Self {
        // 預設下一個整點，一小時；待辦預設只有日期。
        let hour = if day == now.date() {
            (now.hour() + 1).min(23)
        } else {
            9
        };
        let start = midnight(day) + Duration::hours(hour.into());
        let mut e = Self::from_event(
            Event {
                start,
                end: start + Duration::hours(1),
                ..Default::default()
            },
            None,
            None,
        );
        (e.draft.todo, e.draft.all_day) = (todo, todo);
        e
    }

    /// `occurrence` 是點進來的那一次的（本機開始, 本機結束, 例外鍵）。
    pub fn edit(ev: &Event, occurrence: (NaiveDateTime, NaiveDateTime, NaiveDateTime)) -> Self {
        let mut local = ev.clone();
        if ev.tz.is_some() {
            // 編輯一律用本機時間；例外日期要跟著換算。
            let dur = ev.end - ev.start;
            local.start = to_local(ev.start, ev.tz.as_deref());
            local.end = local.start + dur;
            local.exdates = ev
                .exdates
                .iter()
                .map(|x| to_local(*x, ev.tz.as_deref()))
                .collect();
            local.done = ev
                .done
                .iter()
                .map(|x| to_local(*x, ev.tz.as_deref()))
                .collect();
            local.tz = None;
        }
        let mut e = Self::from_event(local.clone(), Some(local), Some(occurrence.2));
        e.done = ev.is_done(occurrence.2);
        if ev.rrule.is_some() && ev.source.is_none() {
            e.only_this = true;
            e.set_times(occurrence.0, occurrence.1);
        } else if ev.rrule.is_some() {
            e.set_times(occurrence.0, occurrence.1);
        }
        e
    }

    fn from_event(ev: Event, original: Option<Event>, key: Option<NaiveDateTime>) -> Self {
        let (repeat, until) = split_rule(ev.rrule.as_deref().unwrap_or_default());
        let mut e = Self {
            original,
            key,
            only_this: false,
            done: false,
            start_date: ev.start.date(),
            end_date: ev.start.date(),
            start_time: String::new(),
            end_time: String::new(),
            repeat,
            until,
            focus_title: true,
            draft: ev,
        };
        e.set_times(e.draft.start, e.draft.end);
        e
    }

    fn set_times(&mut self, start: NaiveDateTime, end: NaiveDateTime) {
        self.start_date = start.date();
        // 全天行程的結束日期對使用者顯示「最後一天」。
        self.end_date = if self.draft.all_day {
            (end - Duration::nanoseconds(1)).date().max(start.date())
        } else {
            end.date()
        };
        let (s, e) = if self.draft.all_day {
            (
                NaiveTime::from_hms_opt(9, 0, 0),
                NaiveTime::from_hms_opt(10, 0, 0),
            )
        } else {
            (Some(start.time()), Some(end.time()))
        };
        let show = |t: Option<NaiveTime>| t.unwrap_or_default().format("%H:%M").to_string();
        (self.start_time, self.end_time) = (show(s), show(e));
    }

    pub fn is_recurring(&self) -> bool {
        self.original.as_ref().is_some_and(|o| o.rrule.is_some())
    }

    fn read_only(&self) -> bool {
        self.draft.source.is_some()
    }

    fn times(&self) -> Result<(NaiveDateTime, NaiveDateTime), &'static str> {
        if self.draft.todo {
            let day = self.start_date;
            if self.draft.all_day {
                return Ok((midnight(day), midnight(next_day(day))));
            }
            let t = day.and_time(parse_time(&self.start_time).ok_or("時間請填 HH:MM")?);
            return Ok((t, t));
        }
        if self.draft.all_day {
            if self.end_date < self.start_date {
                return Err("結束日期早於開始日期");
            }
            return Ok((midnight(self.start_date), midnight(next_day(self.end_date))));
        }
        let s = self
            .start_date
            .and_time(parse_time(&self.start_time).ok_or("開始時間請填 HH:MM")?);
        let e = self
            .end_date
            .and_time(parse_time(&self.end_time).ok_or("結束時間請填 HH:MM")?);
        if e < s {
            Err("結束時間早於開始時間")
        } else {
            Ok((s, e))
        }
    }

    /// 檢查欄位並組成要存的行程。
    pub fn finish(&self) -> Result<Event, &'static str> {
        let (start, end) = self.times()?;
        if self.draft.title.trim().is_empty() {
            return Err("請填標題");
        }
        let mut ev = self.draft.clone();
        (ev.start, ev.end) = (start, end);
        ev.title = ev.title.trim().to_owned();
        if self.only_this {
            // 從系列獨立出來成為單次行程。
            ev.id = new_id();
            ev.uid = None;
            ev.rrule = None;
            ev.exdates.clear();
            ev.set_done(start, self.done && ev.todo);
            return Ok(ev);
        }
        if self
            .until
            .is_some_and(|u| !self.repeat.is_empty() && u < start.date())
        {
            return Err("重複的結束日期早於開始日期");
        }
        let before = self
            .original
            .as_ref()
            .and_then(|o| o.rrule.as_deref())
            .map(split_rule);
        if before != Some((self.repeat.clone(), self.until)) {
            ev.rrule = join_rule(&self.repeat, self.until, ev.all_day);
        }
        if let Some(o) = &self.original {
            // 系列改時間時，先前取消的那幾次要一起平移，否則會重新冒出來。
            let shift = start - o.start;
            ev.exdates = o.exdates.iter().map(|x| *x + shift).collect();
            ev.done = o.done.iter().map(|x| *x + shift).collect();
        }
        if !ev.todo {
            ev.done.clear();
        } else if !self.is_recurring() {
            ev.done.clear();
            ev.set_done(start, self.done);
        }
        Ok(ev)
    }

    pub fn ui(&mut self, ui: &mut Ui, data: &mut Data) -> Outcome {
        let p = Pal::of(ui);
        ui.set_width(400.0_f32.min(ui.ctx().content_rect().width() - 60.0));
        let mut out = Outcome::Keep;
        ui.horizontal(|ui| {
            let kind = if self.draft.todo { "待辦" } else { "行程" };
            let t = if self.read_only() {
                format!("{kind}內容")
            } else if self.original.is_some() {
                format!("修改{kind}")
            } else {
                format!("新增{kind}")
            };
            ui.label(egui::RichText::new(t).font(theme::bold(16.0)).color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, Icon::Close, "關閉").clicked() {
                    out = Outcome::Close;
                }
            });
        });
        if self.read_only() {
            return self.details(ui, data, &p, out);
        }
        let max_h = (ui.ctx().content_rect().height() - 170.0).max(160.0);
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .show(ui, |ui| {
                if self.is_recurring() {
                    self.scope_switch(ui);
                }
                self.fields(ui, data, &p);
            });
        ui.add_space(2.0);
        let ready = self.finish();
        if let (Err(e), false) = (&ready, self.draft.title.trim().is_empty()) {
            ui.colored_label(p.red, *e);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready.is_ok(), theme::primary(ui, "儲存"))
                .on_disabled_hover_text(ready.as_ref().err().copied().unwrap_or_default())
                .clicked()
                || (ready.is_ok()
                    && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)))
            {
                out = Outcome::Save;
            }
            if ui.button("取消").clicked() {
                out = Outcome::Close;
            }
            if self.original.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let t = match (self.is_recurring(), self.only_this) {
                        (true, true) => "刪除這一次",
                        (true, false) => "刪除整個系列",
                        _ => "刪除",
                    };
                    if ui.button(egui::RichText::new(t).color(p.red)).clicked() {
                        out = Outcome::Delete;
                    }
                });
            }
        });
        out
    }

    fn details(&self, ui: &mut Ui, data: &Data, p: &Pal, mut out: Outcome) -> Outcome {
        let source = data
            .sources
            .iter()
            .find(|s| Some(&s.id) == self.draft.source.as_ref())
            .map_or("訂閱", |s| s.name.as_str());
        ui.label(
            egui::RichText::new(&self.draft.title)
                .font(theme::bold(15.0))
                .color(p.text),
        );
        let day =
            |d: NaiveDate| format!("{}（{}）", d.format("%Y/%m/%d"), weekday_name(d.weekday()));
        let mut when = day(self.start_date);
        if self.draft.todo {
            when += " 到期";
        }
        if !self.draft.all_day {
            when += &format!(" {}", self.start_time);
        }
        if self.end_date != self.start_date {
            when += &format!(" 至 {}", day(self.end_date));
        }
        if !self.draft.all_day && !self.draft.todo {
            when += &format!("–{}", self.end_time);
        }
        ui.label(when);
        if !self.draft.location.is_empty() {
            ui.label(&self.draft.location);
        }
        if !self.draft.notes.is_empty() {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| ui.label(&self.draft.notes));
        }
        self.link_list(ui);
        ui.label(small(
            p,
            format!("來自「{source}」，內容由來源更新，不能直接修改。"),
        ));
        if ui
            .button(if self.draft.todo {
                "複製成我的待辦"
            } else {
                "複製成我的行程"
            })
            .clicked()
        {
            out = Outcome::Copy;
        }
        out
    }

    fn scope_switch(&mut self, ui: &mut Ui) {
        let before = self.only_this;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.only_this, true, "只改這一次");
            ui.selectable_value(&mut self.only_this, false, "整個系列");
        });
        if before != self.only_this
            && let (Some(o), Some(key)) = (self.original.clone(), self.key)
        {
            // 系列用第一次的日期，單次用點進來那一次的日期。
            let start = if self.only_this { key } else { o.start };
            self.draft.all_day = o.all_day;
            self.set_times(start, start + (o.end - o.start));
        }
    }

    /// 行程與待辦互換；另一種用不到的欄位先留著，切回來還在。
    fn kind_switch(&mut self, ui: &mut Ui) {
        let before = self.draft.todo;
        ui.horizontal(|ui| {
            kind_buttons(ui, &mut self.draft.todo);
            if self.draft.todo && (!self.is_recurring() || self.only_this) {
                ui.add_space(8.0);
                ui.checkbox(&mut self.done, "已完成");
            }
        });
        if before && !self.draft.todo && self.times().is_ok_and(|(s, e)| s == e) {
            // 指定時間的待辦沒有長度，改成行程時給一小時。
            if let Ok((s, _)) = self.times() {
                self.set_times(s, s + Duration::hours(1));
            }
        }
    }

    fn fields(&mut self, ui: &mut Ui, data: &mut Data, p: &Pal) {
        let title = ui.add(
            TextEdit::singleline(&mut self.draft.title)
                .hint_text("標題")
                .font(theme::regular(15.0))
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus_title) {
            title.request_focus();
        }
        self.kind_switch(ui);
        ui.label(small(p, "標籤（第一個決定顏色）"));
        ui.horizontal_wrapped(|ui| {
            for t in &data.tags {
                let on = self.draft.tags.contains(&t.id);
                if tag_chip(ui, p, &t.name, theme::color(t.color), on).clicked() {
                    if on {
                        self.draft.tags.retain(|x| *x != t.id);
                    } else {
                        self.draft.tags.push(t.id.clone());
                    }
                }
            }
        });
        let old_start = self.start_date;
        if self.draft.todo {
            self.due_field(ui, p);
        } else {
            ui.checkbox(&mut self.draft.all_day, "全天");
            ui.horizontal(|ui| {
                ui.label("開始");
                date_field(ui, "start", &mut self.start_date);
                if !self.draft.all_day {
                    self.time_field(ui, End::Start, p);
                }
            });
        }
        if self.start_date != old_start {
            // 移動開始日期時保持原本的長度。
            self.end_date += self.start_date - old_start;
        }
        if !self.draft.todo {
            ui.horizontal(|ui| {
                ui.label("結束");
                date_field(ui, "end", &mut self.end_date);
                if !self.draft.all_day {
                    self.time_field(ui, End::Finish, p);
                }
            });
        }
        if !self.only_this {
            ui.horizontal(|ui| {
                ui.label("重複");
                let known = REPEATS
                    .iter()
                    .find(|(r, _)| *r == self.repeat)
                    .map(|(_, n)| *n);
                theme::named(
                    ComboBox::from_id_salt("repeat")
                        .width(190.0)
                        .selected_text(known.unwrap_or("自訂（來自匯入）"))
                        .show_ui(ui, |ui| {
                            for (r, name) in REPEATS {
                                ui.selectable_value(&mut self.repeat, r.to_owned(), name);
                            }
                        })
                        .response,
                    "重複",
                );
            });
            if !self.repeat.is_empty() {
                ui.horizontal(|ui| {
                    let mut ends = self.until.is_some();
                    ui.checkbox(&mut ends, "重複到");
                    let mut until = self.until.unwrap_or_else(|| add_months(self.start_date, 3));
                    if ends {
                        date_field(ui, "until", &mut until);
                    }
                    self.until = ends.then_some(until);
                });
            }
        }
        ui.horizontal(|ui| {
            ui.label("提醒");
            let all_day = self.draft.all_day;
            let choices: &[i64] = if all_day {
                &[0, 1440, 2880, 10080]
            } else {
                &[0, 5, 10, 15, 30, 60, 1440]
            };
            theme::named(
                ComboBox::from_id_salt("remind")
                    .width(150.0)
                    .selected_text(remind_label(self.draft.remind_min, all_day))
                    .show_ui(ui, |ui| {
                        for m in std::iter::once(None).chain(choices.iter().copied().map(Some)) {
                            ui.selectable_value(
                                &mut self.draft.remind_min,
                                m,
                                remind_label(m, all_day),
                            );
                        }
                    })
                    .response,
                "提醒",
            );
        });
        if !self.draft.todo {
            ui.add(
                TextEdit::singleline(&mut self.draft.location)
                    .hint_text("地點")
                    .desired_width(f32::INFINITY),
            );
        }
        ui.add(
            TextEdit::multiline(&mut self.draft.notes)
                .hint_text("備註，可以貼網址")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        self.link_list(ui);
    }

    /// 內容裡的網址，點了用瀏覽器開；停在上面會顯示完整網址。
    fn link_list(&self, ui: &mut Ui) {
        for l in links::find(&[&self.draft.title, &self.draft.location, &self.draft.notes]) {
            ui.add(egui::Hyperlink::from_label_and_url(l.label(), l.url).open_in_new_tab(true));
        }
    }

    fn due_field(&mut self, ui: &mut Ui, p: &Pal) {
        ui.horizontal(|ui| {
            ui.label("日期");
            date_field(ui, "start", &mut self.start_date);
            let mut timed = !self.draft.all_day;
            if ui.checkbox(&mut timed, "指定時間").changed() {
                self.draft.all_day = !timed;
                // 會指定時間多半就是要被提醒；不要的話下面可以改。
                if timed && self.draft.remind_min.is_none() {
                    self.draft.remind_min = Some(0);
                }
            }
            if timed {
                self.time_field(ui, End::Start, p);
            }
        });
    }

    fn time_field(&mut self, ui: &mut Ui, end: End, p: &Pal) {
        let is_start = end == End::Start;
        let before = parse_time(&self.start_time);
        let text = if is_start {
            &mut self.start_time
        } else {
            &mut self.end_time
        };
        let ok = parse_time(text).is_some();
        let mut edit = TextEdit::singleline(text)
            .desired_width(62.0)
            .hint_text("HH:MM");
        if !ok {
            edit = edit.text_color(p.red);
        }
        let r = theme::named(
            ui.add(edit),
            if is_start {
                "開始時間"
            } else {
                "結束時間"
            },
        )
        .on_hover_text("可輸入 14:30、1430 或下午 2:30");
        if r.lost_focus()
            && let Some(t) = parse_time(text)
        {
            *text = t.format("%H:%M").to_string();
        }
        if !is_start || !r.changed() || self.draft.todo {
            return;
        }
        // 改開始時間時，結束時間跟著平移，保持原本的長度。
        if let (Some(a), Some(b), Some(e)) = (
            before,
            parse_time(&self.start_time),
            parse_time(&self.end_time),
        ) {
            let end = self.end_date.and_time(e) + (b - a);
            self.end_date = end.date();
            self.end_time = end.format("%H:%M").to_string();
        }
    }
}

/// 「待辦／行程」二選一。
pub fn kind_buttons(ui: &mut Ui, todo: &mut bool) -> bool {
    ui.spacing_mut().item_spacing.x = 2.0;
    let a = ui.selectable_value(todo, true, "待辦");
    let b = ui.selectable_value(todo, false, "行程");
    a.changed() || b.changed()
}

pub fn tag_chip(
    ui: &mut Ui,
    p: &Pal,
    name: &str,
    color: egui::Color32,
    on: bool,
) -> egui::Response {
    let g = ui.painter().layout_no_wrap(
        name.to_owned(),
        theme::regular(12.0),
        if on { p.ink(color) } else { p.muted },
    );
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 26.0, 23.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
    let painter = ui.painter();
    if on {
        painter.rect_filled(rect, 11.5, p.tint(color));
    } else {
        painter.rect_stroke(
            rect,
            11.5,
            egui::Stroke::new(1.0, if resp.hovered() { p.faint } else { p.line }),
            egui::StrokeKind::Inside,
        );
    }
    let dot = egui::pos2(rect.left() + 11.0, rect.center().y);
    if on {
        painter.circle_filled(dot, 3.5, color);
    } else {
        painter.circle_stroke(dot, 3.5, egui::Stroke::new(1.2, color));
    }
    painter.galley(
        egui::pos2(rect.left() + 19.0, rect.center().y - g.size().y / 2.0),
        g,
        p.text,
    );
    resp
}

/// 日期按鈕，按下展開小月曆。
pub fn date_field(ui: &mut Ui, salt: &str, date: &mut NaiveDate) {
    let text = format!(
        "{}（{}）",
        date.format("%Y/%m/%d"),
        weekday_name(date.weekday())
    );
    let resp = ui.button(text);
    let id: Id = ui.scope_id().with(("month", salt));
    if resp.clicked() {
        let d = *date;
        ui.data_mut(|m| m.insert_temp(id, d));
    }
    Popup::menu(&resp)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let p = Pal::of(ui);
            let mut month: NaiveDate = ui.data(|m| m.get_temp(id)).unwrap_or(*date);
            ui.horizontal(|ui| {
                if theme::icon_button(ui, Icon::Prev, "上個月").clicked() {
                    month = add_months(month, -1);
                }
                if theme::icon_button(ui, Icon::Next, "下個月").clicked() {
                    month = add_months(month, 1);
                }
                ui.label(
                    egui::RichText::new(format!("{}年{}月", month.year(), month.month()))
                        .font(theme::bold(13.5)),
                );
            });
            ui.data_mut(|m| m.insert_temp(id, month));
            let (first, weeks) = month_range(month, Weekday::Sun);
            egui::Grid::new(id.with("grid"))
                .spacing(vec2(2.0, 2.0))
                .show(ui, |ui| {
                    for d in ["日", "一", "二", "三", "四", "五", "六"] {
                        ui.vertical_centered(|ui| ui.label(small(&p, d)));
                    }
                    ui.end_row();
                    for i in 0..weeks * 7 {
                        let d = first.checked_add_days(Days::new(i as u64)).unwrap_or(first);
                        let c = if d.month() == month.month() {
                            p.text
                        } else {
                            p.faint
                        };
                        let b =
                            egui::Button::new(egui::RichText::new(d.day().to_string()).color(c))
                                .frame(d == *date)
                                .min_size(vec2(30.0, 26.0));
                        if ui.add(b).clicked() {
                            *date = d;
                            ui.close();
                        }
                        if i % 7 == 6 {
                            ui.end_row();
                        }
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recur::expand;

    fn t(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }
    fn weekly() -> Event {
        Event {
            title: "週會".into(),
            start: t("2027-01-04 09:00"),
            end: t("2027-01-04 10:00"),
            rrule: Some("FREQ=WEEKLY;UNTIL=20270131T235959".into()),
            exdates: vec![t("2027-01-11 09:00")],
            ..Default::default()
        }
    }

    #[test]
    fn rule_split_join() {
        let (b, u) = split_rule("FREQ=WEEKLY;UNTIL=20270131T235959Z;BYDAY=MO");
        assert_eq!(
            (b.as_str(), u),
            ("FREQ=WEEKLY;BYDAY=MO", parse_date("20270131"))
        );
        assert_eq!(
            join_rule(&b, u, true).unwrap(),
            "FREQ=WEEKLY;BYDAY=MO;UNTIL=20270131"
        );
        assert_eq!(join_rule("", u, true), None);
    }

    #[test]
    fn moving_series_keeps_cancelled_occurrences_cancelled() {
        let ev = weekly();
        let mut e = Editor::edit(&ev, (ev.start, ev.end, ev.start));
        e.only_this = false;
        e.start_time = "14:00".into();
        e.end_time = "15:00".into();
        let got = e.finish().unwrap();
        assert_eq!(got.rrule, ev.rrule);
        let days: Vec<_> = expand(&got, t("2027-01-01 00:00"), t("2027-02-01 00:00"))
            .iter()
            .map(|o| o.start.to_string())
            .collect();
        assert_eq!(
            days,
            [
                "2027-01-04 14:00:00",
                "2027-01-18 14:00:00",
                "2027-01-25 14:00:00"
            ]
        );
    }

    #[test]
    fn only_this_becomes_standalone_at_clicked_date() {
        let ev = weekly();
        let e = Editor::edit(
            &ev,
            (
                t("2027-01-18 09:00"),
                t("2027-01-18 10:00"),
                t("2027-01-18 09:00"),
            ),
        );
        let got = e.finish().unwrap();
        assert_eq!(
            (got.start, got.rrule.clone(), got.exdates.len()),
            (t("2027-01-18 09:00"), None, 0)
        );
        assert_ne!(got.id, ev.id);
    }

    #[test]
    fn todo_times_and_done_survive_editing() {
        let mut e = Editor::create(
            parse_date("2027-01-04").unwrap(),
            t("2027-01-01 08:00"),
            true,
        );
        e.draft.title = "繳費".into();
        let day = e.finish().unwrap();
        assert_eq!(
            (day.start, day.end, day.all_day),
            (t("2027-01-04 00:00"), t("2027-01-05 00:00"), true)
        );
        e.draft.all_day = false;
        e.start_time = "14:30".into();
        let mut timed = e.finish().unwrap();
        assert_eq!(
            (timed.start, timed.end),
            (t("2027-01-04 14:30"), t("2027-01-04 14:30"))
        );

        timed.set_done(timed.start, true);
        let mut e = Editor::edit(&timed, (timed.start, timed.end, timed.start));
        (e.start_date, e.end_date) = (
            parse_date("2027-01-09").unwrap(),
            parse_date("2027-01-09").unwrap(),
        );
        let moved = e.finish().unwrap();
        assert!(moved.is_done(moved.start) && moved.done == [t("2027-01-09 14:30")]);
        e.done = false;
        assert!(e.finish().unwrap().done.is_empty());
        e.draft.todo = false;
        e.done = true;
        assert!(
            e.finish().unwrap().done.is_empty(),
            "改成行程就沒有完成狀態"
        );
    }

    #[test]
    fn recurring_todo_moves_done_marks_with_the_series() {
        let mut ev = weekly();
        ev.todo = true;
        ev.end = ev.start;
        ev.set_done(t("2027-01-18 09:00"), true);
        let mut e = Editor::edit(
            &ev,
            (
                t("2027-01-18 09:00"),
                t("2027-01-18 09:00"),
                t("2027-01-18 09:00"),
            ),
        );
        let one = e.finish().unwrap();
        assert!(
            one.rrule.is_none() && one.is_done(one.start),
            "獨立出來的那一次保留完成狀態"
        );
        e.only_this = false;
        e.set_times(t("2027-01-04 08:00"), t("2027-01-04 08:00"));
        assert_eq!(e.finish().unwrap().done, [t("2027-01-18 08:00")]);
    }

    #[test]
    fn validation() {
        let mut e = Editor::create(
            parse_date("2027-01-04").unwrap(),
            t("2027-01-01 08:00"),
            false,
        );
        assert_eq!(e.finish().unwrap_err(), "請填標題");
        e.draft.title = "x".into();
        assert_eq!(e.finish().unwrap().end, t("2027-01-04 10:00"));
        e.end_time = "08:00".into();
        assert!(e.finish().is_err());
        e.end_time = "abc".into();
        assert!(e.finish().is_err());
        e.draft.all_day = true;
        let got = e.finish().unwrap();
        assert_eq!(
            (got.start, got.end),
            (t("2027-01-04 00:00"), t("2027-01-05 00:00"))
        );
    }

    #[test]
    fn late_night_default_stays_valid() {
        let e = Editor::create(
            parse_date("2027-01-04").unwrap(),
            t("2027-01-04 23:30"),
            false,
        );
        assert_eq!(
            e.times().unwrap(),
            (t("2027-01-04 23:00"), t("2027-01-05 00:00"))
        );
    }
}
