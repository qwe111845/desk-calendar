//! CSV 匯入：行政機關辦公日曆表格式（含公司自訂放假日）、行程清單、待辦清單與農民曆。

use crate::links;
use crate::model::{AlmanacDay, DayMark, Event, Parsed, ParsedEvent, midnight, next_day};
use anyhow::{Result, bail};
use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};

/// 解碼文字：UTF-8（含 BOM）、UTF-16（有 BOM），其餘當 Big5。
pub fn decode(bytes: &[u8]) -> String {
    if let Some((enc, skip)) = encoding_rs::Encoding::for_bom(bytes) {
        return enc
            .decode_without_bom_handling(&bytes[skip..])
            .0
            .into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => encoding_rs::BIG5.decode(bytes).0.into_owned(),
    }
}

/// 隨程式附上的 115、116 年資料，沒有網路也能用。
/// 來源：行政院人事行政總處，政府資料開放平臺資料集 14718。
pub fn bundled_holidays() -> Vec<DayMark> {
    [
        &include_bytes!("../assets/holidays_2026.csv")[..],
        include_bytes!("../assets/holidays_2027.csv"),
    ]
    .into_iter()
    .flat_map(|b| parse(b).map_or_default(|p| p.days))
    .collect()
}

/// 接受 `2027/1/1`、`2027-01-01`、`20270101`，以及民國 `116/1/1`、`1160101`。
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    // 去掉後面的時間或星期，例如 `2027/1/1 00:00`、`2027/1/1(五)`。
    let s = s.trim().split([' ', '(', '（', 'T']).next()?;
    let digits = s.bytes().all(|b| b.is_ascii_digit());
    let (y, m, d) = match s.len() {
        8 if digits => (
            s[..4].parse().ok()?,
            s[4..6].parse().ok()?,
            s[6..].parse().ok()?,
        ),
        7 if digits => (
            s[..3].parse().ok()?,
            s[3..5].parse().ok()?,
            s[5..].parse().ok()?,
        ),
        _ => {
            let mut it = s
                .split(['/', '-', '.', '年', '月', '日'])
                .filter(|p| !p.is_empty());
            let v = (
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
            );
            if it.next().is_some() {
                return None;
            }
            v
        }
    };
    let y: i32 = y;
    // 兩位數年份無法判斷是民國還是西元，不猜。
    let y = match y {
        1900.. => y,
        100..=199 => y + 1911,
        _ => return None,
    };
    NaiveDate::from_ymd_opt(y, m, d)
}

/// 接受 `14:30`、`14:30:00`、`2:30 PM`、`下午 02:30`、`1430`。
pub fn parse_time(s: &str) -> Option<NaiveTime> {
    let up = s.trim().to_uppercase();
    let pm = up.contains("PM") || up.contains("下午") || up.contains("晚上");
    let am = up.contains("AM") || up.contains("上午") || up.contains("早上");
    let core: String = up
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, ':' | '：'))
        .collect();
    let core = core.replace('：', ":");
    let (h, m) = match core.split_once(':') {
        Some((h, rest)) => (
            h.parse::<u32>().ok()?,
            rest.split(':').next()?.parse::<u32>().ok()?,
        ),
        None if core.len() == 4 => (core[..2].parse().ok()?, core[2..].parse().ok()?),
        None => return None,
    };
    let h = match (am, pm, h) {
        (_, true, 1..=11) => h + 12,
        (true, _, 12) => 0,
        _ => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// 「完成」欄：勾選記號，或 Outlook 工作清單「狀態」欄的文字。
fn finished(s: &str) -> bool {
    truthy(s)
        || matches!(
            s.trim().to_uppercase().as_str(),
            "完成" | "已完成" | "COMPLETED" | "DONE" | "X" | "✓" | "✔" | "100%"
        )
}

fn truthy(s: &str) -> bool {
    matches!(
        s.trim().to_uppercase().as_str(),
        "TRUE" | "YES" | "Y" | "1" | "是" | "V"
    )
}

pub fn parse(bytes: &[u8]) -> Result<Parsed> {
    // csv 套件遇到 CRLF 時列號會少 1，先統一換行。
    let text = decode(bytes).replace("\r\n", "\n");
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    let delim = if first.contains('\t') && !first.contains(',') {
        b'\t'
    } else {
        b','
    };
    let rows: Vec<(u64, Vec<String>)> = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delim)
        .from_reader(text.as_bytes())
        .records()
        .map(|r| {
            let r = r?;
            Ok((
                r.position().map_or(0, csv::Position::line),
                r.iter().map(|c| c.trim().to_owned()).collect(),
            ))
        })
        .collect::<Result<_, csv::Error>>()?;

    // 標題列前面可能還有幾列說明文字。
    for (i, (_, row)) in rows.iter().enumerate().take(10) {
        let find = |names: &[&str]| {
            row.iter()
                .position(|c| names.iter().any(|n| c.eq_ignore_ascii_case(n)))
        };
        let date = find(&[
            "西元日期",
            "日期",
            "開始日期",
            "Start Date",
            "Date",
            "起始日期",
            "開始時間日期",
        ]);
        let off = find(&["是否放假", "放假", "isHoliday"]);
        let task = find(&["待辦", "待辦事項", "工作項目", "Task", "To-do", "Todo"]);
        let title = task.or_else(|| {
            find(&[
                "Subject", "主旨", "標題", "名稱", "行程", "活動", "事項", "Title", "Summary",
            ])
        });
        let due = find(&["到期日", "期限", "截止日", "截止日期", "Due Date", "Due"]);
        let done = find(&["完成", "是否完成", "已完成", "Completed", "Done"]);
        let (good, bad) = (find(&["宜"]), find(&["忌"]));
        if let Some(date) = date
            && (good.is_some() || bad.is_some())
        {
            return almanac(
                &rows[i + 1..],
                date,
                [good, bad, find(&["節日", "節氣", "備註", "說明"])],
            );
        }
        let todo = title.is_some() && (task.is_some() || due.is_some() || done.is_some());
        let found = if todo { due.or(date).or(title) } else { date };
        let Some(date) = found else { continue };
        if let Some(off) = off {
            let name = find(&["備註", "說明", "名稱", "holidayCategory", "description"]);
            return days(&rows[i + 1..], date, off, name);
        }
        if let Some(title) = title {
            let cols = Cols {
                todo: todo.then_some(Todo {
                    done: done.or_else(|| find(&["狀態", "Status"])),
                    done_on: find(&["完成日期", "Date Completed"]),
                    remind: find(&["提醒", "提前提醒", "Reminder"]),
                }),
                title,
                start_date: date,
                start_time: find(&["Start Time", "開始時間", "時間", "Time", "起始時間"]),
                end_date: find(&["End Date", "結束日期"]),
                end_time: find(&["End Time", "結束時間"]),
                all_day: find(&["All Day Event", "全天", "全天活動", "全天事件", "全日活動"]),
                notes: find(&["Description", "描述", "說明", "備註", "內容"]),
                location: find(&["Location", "地點", "位置"]),
                link: find(&["網址", "連結", "會議連結", "URL", "Link"]),
                tags: find(&["Categories", "類別", "標籤", "分類"]),
            };
            return Ok(events(&rows[i + 1..], &cols));
        }
    }
    bail!(
        "找不到可辨識的標題列。需要這幾種欄位組合之一：「待辦＋到期日」「標題＋開始日期」「日期＋是否放假」「日期＋宜＋忌」"
    )
}

fn almanac(rows: &[(u64, Vec<String>)], date: usize, cols: [Option<usize>; 3]) -> Result<Parsed> {
    let mut out = Parsed::default();
    for (line, row) in rows.iter().filter(|(_, r)| r.iter().any(|c| !c.is_empty())) {
        let cell = |i: Option<usize>| i.and_then(|i| row.get(i)).map_or("", String::as_str);
        // 各家用逗號、頓號或空白分隔，統一成空白。
        let list = |i| {
            cell(i)
                .split([' ', '　', ',', '，', '、', ';', '；', '.'])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        match parse_date(cell(Some(date))) {
            Some(d) => out.almanac.push(AlmanacDay {
                date: d,
                good: list(cols[0]),
                bad: list(cols[1]),
                note: cell(cols[2]).into(),
            }),
            None => out.warnings.push(format!(
                "第 {line} 列日期「{}」無法解析，已略過",
                cell(Some(date))
            )),
        }
    }
    if out.almanac.is_empty() {
        bail!("檔案裡沒有任何可用的日期");
    }
    Ok(out)
}

fn days(
    rows: &[(u64, Vec<String>)],
    date: usize,
    off: usize,
    name: Option<usize>,
) -> Result<Parsed> {
    let mut out = Parsed::default();
    for (line, row) in rows.iter().filter(|(_, r)| r.iter().any(|c| !c.is_empty())) {
        let cell = |i: usize| row.get(i).map_or("", String::as_str);
        let flag = match cell(off) {
            "2" | "是" | "Y" | "y" | "放假" | "休" => true,
            "0" | "否" | "N" | "n" | "上班" | "班" => false,
            other => {
                out.warnings.push(format!(
                    "第 {line} 列「是否放假」的值「{other}」無法判斷（放假填 2，上班填 0），已略過"
                ));
                continue;
            }
        };
        match parse_date(cell(date)) {
            Some(d) => out.days.push(DayMark {
                date: d,
                off: flag,
                name: name.map_or("", cell).into(),
            }),
            None => out.warnings.push(format!(
                "第 {line} 列日期「{}」無法解析，已略過",
                cell(date)
            )),
        }
    }
    if out.days.is_empty() {
        bail!("檔案裡沒有任何可用的日期");
    }
    Ok(out)
}

struct Todo {
    done: Option<usize>,
    done_on: Option<usize>,
    /// 提前幾分鐘。
    remind: Option<usize>,
}

struct Cols {
    /// 有值代表這份檔是待辦清單。
    todo: Option<Todo>,
    title: usize,
    start_date: usize,
    start_time: Option<usize>,
    end_date: Option<usize>,
    end_time: Option<usize>,
    all_day: Option<usize>,
    notes: Option<usize>,
    location: Option<usize>,
    link: Option<usize>,
    tags: Option<usize>,
}

fn events(rows: &[(u64, Vec<String>)], c: &Cols) -> Parsed {
    let mut out = Parsed::default();
    for (line, row) in rows {
        let cell = |i: Option<usize>| i.and_then(|i| row.get(i)).map_or("", String::as_str);
        let title = cell(Some(c.title));
        if title.is_empty() {
            if row.iter().any(|x| !x.is_empty()) {
                out.warnings.push(format!("第 {line} 列沒有標題，已略過"));
            }
            continue;
        }
        let raw_date = if c.start_date == c.title {
            ""
        } else {
            cell(Some(c.start_date))
        };
        let sd = match parse_date(raw_date) {
            Some(d) => d,
            // Outlook 沒設到期日時寫「無」。
            None if c.todo.is_some() && matches!(raw_date, "" | "無" | "None") => {
                out.warnings
                    .push(format!("第 {line} 列待辦「{title}」沒有日期，先放在今天"));
                Local::now().date_naive()
            }
            None => {
                out.warnings.push(format!(
                    "第 {line} 列「{title}」的日期「{raw_date}」無法解析，已略過"
                ));
                continue;
            }
        };
        let raw_end = cell(c.end_date);
        let ed = parse_date(raw_end).unwrap_or_else(|| {
            if !raw_end.is_empty() {
                out.warnings.push(format!(
                    "第 {line} 列「{title}」的結束日期「{raw_end}」無法解析，改用開始日期"
                ));
            }
            sd
        });
        let raw_time = cell(c.start_time);
        // 「時間」欄可能寫成 09:00-10:30。
        let (raw_from, raw_to) = raw_time
            .split_once(['-', '~', '～'])
            .unwrap_or((raw_time, cell(c.end_time)));
        let from = parse_time(raw_from);
        if from.is_none() && !raw_from.trim().is_empty() {
            out.warnings.push(format!(
                "第 {line} 列「{title}」的時間「{raw_time}」無法解析，改為全天"
            ));
        }
        let (all_day, start, end) = match from {
            Some(f) if !truthy(cell(c.all_day)) => {
                let s = sd.and_time(f);
                let e = parse_time(raw_to).map_or(s + Duration::hours(1), |t| ed.and_time(t));
                if e < s {
                    out.warnings
                        .push(format!("第 {line} 列「{title}」的結束早於開始，改為一小時"));
                }
                (false, s, if e < s { s + Duration::hours(1) } else { e })
            }
            _ => (true, midnight(sd), midnight(next_day(ed.max(sd)))),
        };
        let (mut done, mut remind_min, mut uid) = (vec![], None, csv_uid(title, start, end));
        let mut end = end;
        if let Some(t) = &c.todo {
            end = if all_day {
                midnight(next_day(sd))
            } else {
                start
            };
            uid = if parse_date(raw_date).is_some() {
                csv_uid(title, start, end)
            } else {
                format!("csv|{title}|無日期")
            };
            if finished(cell(t.done)) || parse_date(cell(t.done_on)).is_some() {
                done.push(start);
            }
            let raw = cell(t.remind)
                .trim_end_matches("分鐘前")
                .trim_end_matches("分鐘")
                .trim();
            remind_min = match raw.parse::<u32>() {
                Ok(m) => Some(m.into()),
                // 沒有「提醒」欄時，指定時間的待辦準時提醒，與快速新增一致。
                Err(_) if t.remind.is_none() => (!all_day).then_some(0),
                Err(_) => truthy(raw).then_some(0),
            };
        }
        let mut notes = cell(c.notes).to_owned();
        links::append(
            &mut notes,
            cell(c.location),
            cell(c.link).split_whitespace(),
        );
        out.events.push(ParsedEvent {
            ev: Event {
                uid: Some(uid),
                todo: c.todo.is_some(),
                done,
                remind_min,
                title: title.into(),
                location: cell(c.location).into(),
                notes,
                all_day,
                start,
                end,
                ..Default::default()
            },
            tag_names: cell(c.tags)
                .split([';', '；', '、', ','])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Into::into)
                .collect(),
        });
    }
    out
}

/// CSV 沒有 UID，用內容組一個，重複匯入同一份檔案才不會變成兩份。
fn csv_uid(title: &str, s: NaiveDateTime, e: NaiveDateTime) -> String {
    format!("csv|{title}|{s}|{e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn dates_and_times() {
        for s in [
            "2027/1/1",
            "2027-01-01",
            "20270101",
            "116/1/1",
            "1160101",
            "2027年1月1日",
            "2027/1/1 00:00",
            "2027/1/1(五)",
        ] {
            assert_eq!(parse_date(s), Some(d("2027-01-01")), "{s}");
        }
        for s in [
            "",
            "27/1/1",
            "2027/13/1",
            "2027/2/29",
            "abc",
            "2027/1",
            "１１６",
        ] {
            assert_eq!(parse_date(s), None, "{s}");
        }
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        for (s, want) in [
            ("14:30", t(14, 30)),
            ("下午 02:30:00", t(14, 30)),
            ("2:30 PM", t(14, 30)),
            ("1430", t(14, 30)),
            ("12:00 AM", t(0, 0)),
            ("中午12:00", t(12, 0)),
            ("下午 12:05", t(12, 5)),
            ("上午 9:05", t(9, 5)),
            ("25:00", None),
            ("", None),
            ("早上", None),
        ] {
            assert_eq!(parse_time(s), want, "{s}");
        }
    }

    /// 期望值取自人事行政總處公布內容：116 年全年放假 121 天、春節 2/4～2/10 連休 7 天。
    #[test]
    fn bundled_official_calendar() {
        let days = bundled_holidays();
        let year = |y| days.iter().filter(move |d| d.date.year() == y);
        assert_eq!((year(2026).count(), year(2027).count()), (365, 365));
        assert_eq!(year(2027).filter(|d| d.off).count(), 121);
        for n in 4..=10 {
            assert!(
                year(2027).any(|x| x.date == NaiveDate::from_ymd_opt(2027, 2, n).unwrap() && x.off)
            );
        }
        assert!(year(2027).any(|x| x.date == d("2027-02-11") && !x.off));
        assert!(year(2027).any(|x| x.date == d("2027-12-31") && x.off && x.name == "補假"));
    }

    #[test]
    fn big5_day_file_with_makeup_day() {
        let (b, _, _) = encoding_rs::BIG5
            .encode("西元日期,星期,是否放假,備註\r\n20270213,六,0,補行上班\r\n20270215,一,2,廠慶\r\n20270216,二,5,?\r\n");
        let p = parse(&b).unwrap();
        assert_eq!(p.days.len(), 2);
        assert_eq!(
            (p.days[0].off, p.days[0].name.as_str()),
            (false, "補行上班")
        );
        assert!(p.warnings[0].contains("第 4 列"), "{:?}", p.warnings);
    }

    #[test]
    fn google_format_with_blank_rows() {
        let p = parse("\u{feff}Subject,Start Date,Start Time,End Date,End Time,All Day Event,Description,Location\n,,,,,,,\n開國紀念日,2027/1/1,,2027/1/1,,TRUE,,\n春酒,2027/2/20,06:00 PM,2027/2/20,09:00 PM,FALSE,,\"台北, 101\"\n".as_bytes()).unwrap();
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let (a, b) = (&p.events[0].ev, &p.events[1].ev);
        assert!(a.all_day && a.end - a.start == Duration::days(1));
        assert_eq!(
            (b.start.to_string(), b.end - b.start, b.location.as_str()),
            (
                "2027-02-20 18:00:00".into(),
                Duration::hours(3),
                "台北, 101"
            )
        );
    }

    #[test]
    fn todo_list() {
        let p = parse("待辦,到期日,時間,完成,標籤,備註\n繳交月報,2027/1/5,17:00,,工作,給財務\n續約,2027/1/6,,V,,\n想到再做,,,,,\n壞的,13/40,,,,\n".as_bytes()).unwrap();
        assert_eq!((p.events.len(), p.warnings.len()), (3, 2));
        let [a, b, c] = [0, 1, 2].map(|i| &p.events[i].ev);
        assert!(p.events.iter().all(|e| e.ev.todo));
        assert_eq!(
            (a.start.to_string().as_str(), a.end, a.remind_min),
            ("2027-01-05 17:00:00", a.start, Some(0))
        );
        assert_eq!(
            (a.notes.as_str(), &p.events[0].tag_names[..]),
            ("給財務", &["工作".to_owned()][..])
        );
        assert!(!a.is_done(a.start) && b.is_done(b.start) && b.all_day);
        assert_eq!((b.end - b.start, b.remind_min), (Duration::days(1), None));
        assert_eq!(c.start.date(), Local::now().date_naive());
        assert!(
            c.uid.as_deref().unwrap().ends_with("無日期"),
            "隔天重新匯入時不會多一份"
        );
    }

    /// 欄名取自 Outlook「匯出工作」：到期日優先於開始日期，用狀態判斷完成。
    #[test]
    fn outlook_task_export() {
        let p = parse("主旨,開始日期,到期日,提醒,完成日期,狀態\n盤點,2027/1/1,2027/1/8,是,,進行中\n請款,2027/1/1,2027/1/9,否,2027/1/3,已完成\n".as_bytes()).unwrap();
        let [a, b] = [0, 1].map(|i| &p.events[i].ev);
        assert_eq!(
            (a.start.date(), a.remind_min, a.done.len()),
            (d("2027-01-08"), Some(0), 0)
        );
        assert_eq!(
            (b.start.date(), b.remind_min, b.done.len()),
            (d("2027-01-09"), None, 1)
        );
    }

    #[test]
    fn almanac_file() {
        let p = parse("日期,農曆,宜,忌,節日\n2027/1/1,廿四,\"嫁娶、祭祀,開市\",動土,\n2027/1/5,廿八,,諸事不宜,小寒\n".as_bytes())
            .unwrap();
        assert_eq!((p.almanac.len(), p.events.len(), p.days.len()), (2, 0, 0));
        assert_eq!(
            (p.almanac[0].good.as_str(), p.almanac[0].bad.as_str()),
            ("嫁娶 祭祀 開市", "動土")
        );
        assert_eq!(
            (p.almanac[1].good.as_str(), p.almanac[1].note.as_str()),
            ("", "小寒")
        );
    }

    #[test]
    fn chinese_headers_with_preamble_and_bad_rows() {
        let p = parse("116年度行事曆\n日期,時間,標題,地點,類別\n116/3/1,09:00-10:30,主管會議,A301,會議;重要\n116/3/2,,盤點,,\n壞日期,,x,,\n116/3/3,10:00-09:00,倒置,,\n".as_bytes()).unwrap();
        assert_eq!(p.events.len(), 3);
        assert_eq!(
            p.events[0].ev.end - p.events[0].ev.start,
            Duration::minutes(90)
        );
        assert_eq!(p.events[0].tag_names, ["會議", "重要"]);
        assert!(p.events[1].ev.all_day);
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
    }

    #[test]
    fn link_column_goes_to_notes() {
        let p =
            parse("待辦,到期日,備註,網址\n報名,2027/1/5,額滿為止,https://a.com/1\n繳費,2027/1/6,,\\\\srv\\a.exe\n".as_bytes())
                .unwrap();
        assert_eq!(p.events[0].ev.notes, "額滿為止\nhttps://a.com/1");
        assert_eq!(p.events[1].ev.notes, "");
    }

    #[test]
    fn unknown_format_is_an_error() {
        assert!(parse("a,b\n1,2\n".as_bytes()).is_err());
        assert!(parse(b"").is_err());
    }
}
