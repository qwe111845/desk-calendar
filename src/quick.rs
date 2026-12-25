//! 一行文字就新增：解析「明天 14:30 交報告 #重要」，以及按快捷鍵跳出來的輸入框。

use crate::app::CalApp;
use crate::csv_import::parse_time;
use crate::editor::weekday_name;
use crate::layout::Bounds;
use crate::model::{Event, midnight, next_day};
use crate::platform;
use crate::theme::{self, Pal, small};
use chrono::{Datelike, Days, Duration, Local, NaiveDate, NaiveTime};
use egui::{
    Context, FontSelection, Key, Label, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};

#[derive(Debug, PartialEq)]
pub struct Quick {
    pub title: String,
    pub date: Option<NaiveDate>,
    pub time: Option<(NaiveTime, Option<NaiveTime>)>,
    pub tags: Vec<String>,
}

/// 解析「明天 14:30-15:30 週會 #會議」。日期與時間只認寫在最前面的；
/// 時間必須含冒號，「2027 計畫」才不會被當成 20:27。
pub fn parse(text: &str, today: NaiveDate) -> Quick {
    let mut q = Quick {
        title: String::new(),
        date: None,
        time: None,
        tags: vec![],
    };
    let mut words = vec![];
    for w in text.split_whitespace() {
        if let Some(t) = w.strip_prefix(['#', '＃']).filter(|t| !t.is_empty()) {
            q.tags.push(t.to_owned());
        } else if words.is_empty()
            && q.date.is_none()
            && let Some(d) = parse_date(w, today)
        {
            q.date = Some(d);
        } else if words.is_empty()
            && q.time.is_none()
            && let Some(t) = parse_span(w)
        {
            q.time = Some(t);
        } else {
            words.push(w);
        }
    }
    q.title = words.join(" ");
    q
}

fn parse_span(w: &str) -> Option<(NaiveTime, Option<NaiveTime>)> {
    let one = |s: &str| s.contains([':', '：']).then(|| parse_time(s)).flatten();
    match w.split_once(['-', '~', '～', '–']) {
        Some((a, b)) => Some((one(a)?, Some(one(b)?))),
        None => Some((one(w)?, None)),
    }
}

/// 「明天」「週五」「下週一」「12/28」「2027/1/5」。沒寫年份時取今天起最近的那一天。
fn parse_date(w: &str, today: NaiveDate) -> Option<NaiveDate> {
    if let Some(n) = ["今天", "明天", "後天", "大後天"]
        .iter()
        .position(|x| *x == w)
    {
        return today.checked_add_days(Days::new(n as u64));
    }
    let (next, rest) = w.strip_prefix('下').map_or((false, w), |r| (true, r));
    if let Some(day) = ["週", "周", "星期", "禮拜"]
        .iter()
        .find_map(|x| rest.strip_prefix(x))
    {
        let at = ["一", "二", "三", "四", "五", "六", "日"]
            .iter()
            .position(|x| *x == if day == "天" { "日" } else { day })? as u64;
        let now = u64::from(today.weekday().num_days_from_monday());
        return today.checked_add_days(Days::new(if next {
            7 - now + at
        } else {
            (at + 7 - now) % 7
        }));
    }
    let part: Vec<u32> = w
        .split('/')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    match part[..] {
        [m, d] => {
            let year = today.year();
            // 2/29 可能要等好幾年。
            (year..year + 9).find_map(|y| NaiveDate::from_ymd_opt(y, m, d).filter(|x| *x >= today))
        }
        // 民國年也可以。
        [y, m, d] => {
            let y = i32::try_from(y).ok()?;
            NaiveDate::from_ymd_opt(if y < 1000 { y + 1911 } else { y }, m, d)
        }
        _ => None,
    }
}

fn day_text(d: NaiveDate, today: NaiveDate) -> String {
    let date = d.format(if d.year() == today.year() {
        "%-m/%-d"
    } else {
        "%Y/%-m/%-d"
    });
    format!("{date}（{}）", weekday_name(d.weekday()))
}

/// 按快捷鍵跳出來的輸入框。
pub struct Jot {
    text: String,
    todo: bool,
    /// 開在這個範圍（使用者正在用的螢幕）。
    area: Bounds,
    /// 取得過焦點之後，才能用失去焦點判斷使用者點到別處。
    seen: bool,
}

const JOT: egui::Vec2 = vec2(500.0, 104.0);

impl CalApp {
    /// 照文字新增一筆；沒寫日期就用 `day`。沒有標題時不新增，回傳 `false`。
    pub fn add_quick(&mut self, text: &str, day: NaiveDate, todo: bool) -> bool {
        let q = parse(text, self.today);
        if q.title.is_empty() {
            return false;
        }
        let when = q
            .date
            .map_or(String::new(), |d| format!("到 {}", day_text(d, self.today)));
        let day = q.date.unwrap_or(day);
        let at = q
            .time
            .map(|(s, _)| day.and_time(s))
            .filter(|t| *t > Local::now().naive_local());
        let label = match (todo, at) {
            (true, Some(t)) => format!(
                "已新增待辦「{}」，{} 提醒你",
                q.title,
                t.format("%-m/%-d %H:%M")
            ),
            (true, None) => format!("已新增待辦「{}」{when}", q.title),
            _ => format!("已新增「{}」{when}", q.title),
        };
        self.mutate(label, |data| {
            let mut tags: Vec<String> = q.tags.iter().map(|t| data.ensure_tag(t)).collect();
            // 放在最後：自己打的標籤優先決定顏色。
            tags.extend(
                data.settings
                    .default_tag
                    .clone()
                    .filter(|t| !tags.contains(t)),
            );
            if todo {
                let (all_day, start, end) = match q.time {
                    Some((s, _)) => (false, day.and_time(s), day.and_time(s)),
                    None => (true, midnight(day), midnight(next_day(day))),
                };
                let remind_min = (!all_day).then_some(0);
                data.events.push(Event {
                    title: q.title,
                    todo,
                    all_day,
                    start,
                    end,
                    tags,
                    remind_min,
                    ..Default::default()
                });
                return;
            }
            let (all_day, start, end) = match q.time {
                Some((s, e)) => {
                    let start = day.and_time(s);
                    let end = e.map_or(start + Duration::hours(1), |e| day.and_time(e));
                    // 22:00-01:00 表示跨到隔天。
                    (
                        false,
                        start,
                        if end < start {
                            end + Duration::days(1)
                        } else {
                            end
                        },
                    )
                }
                None => (true, midnight(day), midnight(next_day(day))),
            };
            data.events.push(Event {
                title: q.title,
                all_day,
                start,
                end,
                tags,
                ..Default::default()
            });
        });
        true
    }

    /// 打開輸入框；已經開著就收起來。
    pub fn toggle_jot(&mut self) {
        self.jot = if self.jot.take().is_some() {
            platform::give_back();
            None
        } else {
            Some(Jot {
                text: String::new(),
                todo: self.data.settings.quick_todo,
                area: platform::work_area_at_pointer(),
                seen: false,
            })
        };
    }

    pub fn jot_window(&mut self, ctx: &Context) {
        let Some(mut j) = self.jot.take() else { return };
        let ppp = ctx.pixels_per_point();
        let [l, t, r, b] = j.area.map(|v| v as f32 / ppp);
        let builder = egui::ViewportBuilder::default()
            .with_title("快速新增")
            .with_inner_size(JOT)
            .with_position(pos2((l + r - JOT.x) / 2.0, t + (b - t) * 0.28))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(true)
            .with_always_on_top();
        let keep =
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("jot"), builder, |ui, _| {
                if ui.input(|i| i.viewport().close_requested()) {
                    return false;
                }
                let keep = self.jot_ui(ui, &mut j);
                if !keep {
                    platform::give_back();
                }
                match ui.input(|i| i.viewport().focused) {
                    Some(true) => j.seen = true,
                    // 點到別的程式：還沒打字就收起來，打到一半的留著。
                    Some(false) if j.seen && j.text.trim().is_empty() => return false,
                    _ => {}
                }
                keep
            });
        if keep {
            self.jot = Some(j);
        }
    }

    /// 輸入框的內容；回傳還要不要開著。
    pub fn jot_ui(&mut self, ui: &mut Ui, j: &mut Jot) -> bool {
        let p = Pal::of(ui);
        let window = ui.max_rect();
        ui.painter().rect(
            window.shrink(0.5),
            10.0,
            p.surface,
            Stroke::new(1.0, p.faint),
            StrokeKind::Inside,
        );
        let mut keep = !ui.input(|i| i.key_pressed(Key::Escape));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("jot")
                .max_rect(window.shrink2(vec2(16.0, 12.0))),
            |ui| {
                let edit = TextEdit::singleline(&mut j.text)
                    .font(FontSelection::FontId(theme::regular(17.0)))
                    .hint_text(if j.todo {
                        "明天 14:30 交報告 #重要"
                    } else {
                        "週五 14:30-15:30 部門週會 #會議"
                    })
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY);
                let field = theme::named(ui.add(edit), "快速新增");
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if enter && self.add_quick(&j.text, self.today, j.todo) {
                    keep = false;
                } else if !field.has_focus() {
                    field.request_focus();
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    theme::segmented(ui, &mut j.todo, "類型", &[(true, "待辦"), (false, "行程")]);
                    ui.add(Label::new(small(&p, self.jot_note(j))).truncate());
                });
            },
        );
        keep
    }

    /// 會存成什麼樣子，按 Enter 之前就看得到。
    fn jot_note(&self, j: &Jot) -> String {
        let q = parse(&j.text, self.today);
        if q.title.is_empty() {
            return "前面可以寫明天、週五、12/28，沒寫就是今天".into();
        }
        let day = q.date.unwrap_or(self.today);
        let time = match q.time {
            Some((s, _)) if j.todo => format!(" {} 提醒", s.format("%H:%M")),
            Some((s, e)) => {
                let end = e.unwrap_or_else(|| s.overflowing_add_signed(Duration::hours(1)).0);
                format!(" {}–{}", s.format("%H:%M"), end.format("%H:%M"))
            }
            None if j.todo => String::new(),
            None => " 全天".into(),
        };
        let tags: String = q.tags.iter().map(|t| format!("　#{t}")).collect();
        format!("{}{time}{tags}　按 Enter 新增", day_text(day, self.today))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Data;
    use egui_kittest::{Harness, kittest::Queryable as _};

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn time(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn text() {
        let parse = |s| parse(s, d("2026-12-24"));
        let q = parse("14:30-15:00 週會 討論 #會議 ＃重要");
        assert_eq!(
            (q.title.as_str(), q.time),
            ("週會 討論", Some((time(14, 30), Some(time(15, 0)))))
        );
        assert_eq!(q.tags, ["會議", "重要"]);
        assert_eq!(parse("2027 計畫").time, None);
        assert_eq!(parse("交報告 14:30").title, "交報告 14:30");
        assert_eq!(parse("  ").title, "");
    }

    #[test]
    fn dates_only_at_the_front() {
        // 2026-12-24 是星期四。
        let today = d("2026-12-24");
        for (word, want) in [
            ("今天", "2026-12-24"),
            ("明天", "2026-12-25"),
            ("大後天", "2026-12-27"),
            ("週四", "2026-12-24"),
            ("週五", "2026-12-25"),
            ("禮拜三", "2026-12-30"),
            ("星期天", "2026-12-27"),
            ("下週一", "2026-12-28"),
            ("下周日", "2027-01-03"),
            ("12/24", "2026-12-24"),
            ("12/28", "2026-12-28"),
            ("12/23", "2027-12-23"),
            ("1/5", "2027-01-05"),
            ("2/29", "2028-02-29"),
            ("2027/3/1", "2027-03-01"),
            ("116/3/1", "2027-03-01"),
        ] {
            let q = parse(&format!("{word} 14:30 交報告"), today);
            assert_eq!(
                (q.date, q.title.as_str()),
                (Some(d(want)), "交報告"),
                "{word}"
            );
            assert_eq!(q.time, Some((time(14, 30), None)), "{word}");
        }
        assert_eq!(
            parse("14:30 明天 交報告", today).date,
            Some(d("2026-12-25")),
            "先寫時間也可以"
        );
        for text in [
            "交報告 明天",
            "13/45 項",
            "週末 大掃除",
            "下午 開會",
            "1/2/3/4 x",
            "4294967295/1/1 x",
            "週會 準備",
        ] {
            assert_eq!(
                (parse(text, today).date, parse(text, today).title.as_str()),
                (None, text)
            );
        }
        assert_eq!(parse("明天", today).title, "", "只有日期不算一筆");
    }

    /// 狀態是（程式, 輸入框, 還要不要開著）。
    fn jot(todo: bool) -> Harness<'static, (CalApp, Jot, bool)> {
        let app = CalApp::new(Data::default(), None, None);
        let j = Jot {
            text: String::new(),
            todo,
            area: [0, 0, 1000, 800],
            seen: false,
        };
        let mut ready = false;
        let mut h = Harness::builder().with_size(JOT).build_ui_state(
            move |ui, (a, j, keep): &mut (CalApp, Jot, bool)| {
                if !std::mem::replace(&mut ready, true) {
                    theme::install_fonts(ui.ctx());
                    theme::install_style(ui.ctx());
                    ui.ctx()
                        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                    ui.ctx().request_repaint();
                    return;
                }
                *keep &= a.jot_ui(ui, j);
            },
            (app, j, true),
        );
        h.run();
        h
    }

    #[test]
    fn ui_jot_types_straight_away_and_closes_after_enter() {
        let mut h = jot(true);
        h.event(egui::Event::Text("明天 14:30 交報告 #重要".into()));
        h.run();
        let tomorrow = next_day(h.state().0.today);
        let note = h.state().0.jot_note(&h.state().1);
        assert!(
            note.contains("14:30 提醒")
                && note.contains("#重要")
                && note.contains(weekday_name(tomorrow.weekday())),
            "{note}"
        );
        h.key_press(Key::Enter);
        h.run();
        let (a, _, keep) = h.state();
        let e = &a.data.events[0];
        assert_eq!(
            (e.title.as_str(), e.todo, e.start),
            ("交報告", true, tomorrow.and_time(time(14, 30)))
        );
        assert!(!keep, "存好就收起來");
    }

    #[test]
    fn ui_jot_keeps_empty_input_and_switches_type() {
        let mut h = jot(true);
        h.key_press(Key::Enter);
        h.run();
        assert!(
            h.state().2 && h.state().0.data.events.is_empty(),
            "什麼都沒打，按 Enter 不會新增也不會關掉"
        );
        h.get_by_label("類型：行程").click();
        h.run();
        h.event(egui::Event::Text("9:00-10:30 週會".into()));
        h.run();
        assert_eq!(
            h.state().1.text,
            "9:00-10:30 週會",
            "切換之後可以直接接著打"
        );
        h.key_press(Key::Escape);
        h.run();
        assert!(
            !h.state().2 && h.state().0.data.events.is_empty(),
            "Esc 不新增"
        );
    }
}
