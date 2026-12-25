//! iCalendar（RFC 5545）讀寫。支援 Outlook／Google／Exchange 匯出的常見內容。

use crate::links;
use crate::model::{Event, Parsed, ParsedEvent, midnight, next_day};
use crate::recur;
use anyhow::{Result, bail};
use chrono::{Duration, Local, NaiveDate, NaiveDateTime, Utc};
use std::collections::HashMap;

struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// 解開折行。要在位元組層級做，因為折行可能切在一個中文字中間。
fn unfold(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let nl = if bytes[i..].starts_with(b"\r\n") {
            2
        } else {
            usize::from(bytes[i] == b'\n')
        };
        if nl > 0 && matches!(bytes.get(i + nl), Some(b' ' | b'\t')) {
            i += nl + 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn parse_line(line: &str) -> Option<Prop> {
    let (mut quoted, mut cuts, mut colon) = (false, vec![], None);
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => cuts.push(i),
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let name_end = cuts.first().copied().unwrap_or(colon);
    let params = cuts
        .iter()
        .enumerate()
        .filter_map(|(n, &s)| {
            let end = cuts.get(n + 1).copied().unwrap_or(colon);
            let (k, v) = line[s + 1..end].split_once('=')?;
            Some((k.to_ascii_uppercase(), v.trim_matches('"').to_owned()))
        })
        .collect();
    Some(Prop {
        name: line[..name_end].to_ascii_uppercase(),
        params,
        value: line[colon + 1..].to_owned(),
    })
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// 以未跳脫的逗號切開（CATEGORIES）。
fn split_list(s: &str) -> Vec<String> {
    let (mut parts, mut cur, mut esc) = (vec![], String::new(), false);
    for c in s.chars() {
        match c {
            ',' if !esc => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
        esc = c == '\\' && !esc;
    }
    parts.push(cur);
    parts
        .iter()
        .map(|p| unescape(p).trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Outlook／Exchange 使用 Windows 時區名稱，轉成 IANA 名稱。
fn windows_zone(name: &str) -> Option<&'static str> {
    Some(match name {
        "Taipei Standard Time" => "Asia/Taipei",
        "China Standard Time" => "Asia/Shanghai",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "Korea Standard Time" => "Asia/Seoul",
        "Singapore Standard Time" => "Asia/Singapore",
        "SE Asia Standard Time" => "Asia/Bangkok",
        "India Standard Time" => "Asia/Kolkata",
        "AUS Eastern Standard Time" => "Australia/Sydney",
        "GMT Standard Time" => "Europe/London",
        "W. Europe Standard Time" => "Europe/Berlin",
        "Romance Standard Time" => "Europe/Paris",
        "Central Europe Standard Time" => "Europe/Budapest",
        "Eastern Standard Time" => "America/New_York",
        "Central Standard Time" => "America/Chicago",
        "Mountain Standard Time" => "America/Denver",
        "Pacific Standard Time" => "America/Los_Angeles",
        "UTC" | "Coordinated Universal Time" | "Greenwich Standard Time" => "UTC",
        _ => return None,
    })
}

#[derive(Default)]
struct Zones {
    /// VTIMEZONE 宣告的標準時差（分鐘），供認不得的名稱退回使用。
    offsets: HashMap<String, i32>,
}

impl Zones {
    fn resolve(&self, id: &str, warnings: &mut Vec<String>) -> Option<String> {
        let id = id.trim();
        if id.parse::<chrono_tz::Tz>().is_ok() {
            return Some(id.into());
        }
        if let Some(z) = windows_zone(id) {
            return Some(z.into());
        }
        if let Some(m) = self.offsets.get(id)
            && m % 60 == 0
        {
            // Etc/GMT 的正負號與一般寫法相反。
            let z = format!("Etc/GMT{:+}", -m / 60);
            if z.parse::<chrono_tz::Tz>().is_ok() {
                return Some(z);
            }
        }
        let w = format!("不認得時區「{id}」，先當成本機時間");
        if !warnings.contains(&w) {
            warnings.push(w);
        }
        None
    }
}

struct Stamp {
    at: NaiveDateTime,
    is_date: bool,
    tz: Option<String>,
}

fn parse_stamp(p: &Prop, value: &str, zones: &Zones, warnings: &mut Vec<String>) -> Option<Stamp> {
    let v = value.trim();
    if v.len() == 8 {
        return Some(Stamp {
            at: midnight(NaiveDate::parse_from_str(v, "%Y%m%d").ok()?),
            is_date: true,
            tz: None,
        });
    }
    let utc = v.ends_with('Z');
    let at = NaiveDateTime::parse_from_str(v.trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()?;
    let tz = if utc {
        Some("UTC".into())
    } else {
        p.param("TZID").and_then(|z| zones.resolve(z, warnings))
    };
    Some(Stamp {
        at,
        is_date: false,
        tz,
    })
}

/// 換算到指定時區（`None` 為本機）的牆上時間。
fn convert(s: &Stamp, target: Option<&str>) -> NaiveDateTime {
    if s.is_date || s.tz.as_deref() == target {
        return s.at;
    }
    let instant = match s
        .tz
        .as_deref()
        .and_then(|z| z.parse::<chrono_tz::Tz>().ok())
    {
        Some(z) => recur::resolve(&z, s.at).with_timezone(&Utc),
        None => recur::resolve(&Local, s.at).with_timezone(&Utc),
    };
    match target.and_then(|z| z.parse::<chrono_tz::Tz>().ok()) {
        Some(z) => instant.with_timezone(&z).naive_local(),
        None => instant.with_timezone(&Local).naive_local(),
    }
}

/// ISO 8601 時間長度，例如 `-PT15M`、`P1DT2H`。
fn parse_duration(s: &str) -> Option<Duration> {
    let (neg, s) = match s.trim().strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.trim().trim_start_matches('+')),
    };
    let (mut total, mut num, mut any) = (0i64, String::new(), false);
    for c in s.strip_prefix('P')?.chars() {
        let unit = match c {
            '0'..='9' => {
                num.push(c);
                continue;
            }
            'T' => continue,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3_600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        total = total.checked_add(num.parse::<i64>().ok()?.checked_mul(unit)?)?;
        num.clear();
        any = true;
    }
    (any && num.is_empty()).then(|| Duration::seconds(if neg { -total } else { total }))
}

fn parse_offset(s: &str) -> Option<i32> {
    let n: i32 = s.get(1..5)?.parse().ok()?;
    let m = n / 100 * 60 + n % 100;
    Some(if s.starts_with('-') { -m } else { m })
}

pub fn parse(bytes: &[u8]) -> Result<Parsed> {
    let text = crate::csv_import::decode(&unfold(bytes));
    if !text
        .trim_start()
        .to_ascii_uppercase()
        .starts_with("BEGIN:VCALENDAR")
    {
        bail!("內容不是 iCalendar 格式（可能是登入頁面或網址錯誤）");
    }

    // 每筆的（是不是待辦, 屬性）。
    let (mut zones, mut raw): (Zones, Vec<(bool, Vec<Prop>)>) = Default::default();
    let is_item = |c: &str| matches!(c, "VEVENT" | "VTODO");
    let mut stack: Vec<String> = vec![];
    let mut tzid = String::new();
    for p in text.lines().filter_map(parse_line) {
        match p.name.as_str() {
            "BEGIN" => {
                let c = p.value.trim().to_ascii_uppercase();
                if is_item(&c) {
                    raw.push((c == "VTODO", vec![]));
                }
                stack.push(c);
            }
            "END" => {
                stack.pop();
            }
            _ => match stack.last().map(String::as_str) {
                Some(c) if is_item(c) => {
                    if let Some((_, r)) = raw.last_mut() {
                        r.push(p);
                    }
                }
                Some("VALARM") if p.name == "TRIGGER" && stack.iter().any(|s| is_item(s)) => {
                    if let Some((_, r)) = raw.last_mut() {
                        r.push(p);
                    }
                }
                Some("VTIMEZONE") if p.name == "TZID" => tzid = p.value.trim().into(),
                Some("STANDARD") if p.name == "TZOFFSETTO" => {
                    if let Some(m) = parse_offset(p.value.trim()) {
                        zones.offsets.insert(tzid.clone(), m);
                    }
                }
                _ => {}
            },
        }
    }
    if !stack.is_empty() {
        bail!("iCalendar 內容不完整（可能下載中斷）");
    }

    let mut out = Parsed::default();
    // 重複系列中被單獨改過的那幾次：（UID, 原本時間, 改後內容；取消則為 None）
    let mut overrides: Vec<(String, Stamp, Option<ParsedEvent>)> = vec![];
    for (todo, props) in &raw {
        let title = props
            .iter()
            .find(|p| p.name == "SUMMARY")
            .map_or_default(|p| unescape(&p.value));
        let title = if title.trim().is_empty() {
            "（未命名）".to_owned()
        } else {
            title.trim().to_owned()
        };
        let uid = props
            .iter()
            .find(|p| p.name == "UID")
            .map(|p| p.value.trim().to_owned());
        let cancelled = props
            .iter()
            .any(|p| p.name == "STATUS" && p.value.trim().eq_ignore_ascii_case("CANCELLED"));
        let recurrence_id = props
            .iter()
            .find(|p| p.name == "RECURRENCE-ID")
            .and_then(|p| parse_stamp(p, &p.value, &zones, &mut out.warnings));
        let parsed = build(props, *todo, &title, uid.clone(), &zones, &mut out.warnings);
        match (recurrence_id, uid) {
            (Some(rid), Some(uid)) => overrides.push((uid, rid, parsed.filter(|_| !cancelled))),
            _ if cancelled => {}
            _ => match parsed {
                Some(e) => out.events.push(e),
                None => out
                    .warnings
                    .push(format!("「{title}」沒有可用的開始時間，已略過")),
            },
        }
    }

    for (uid, rid, changed) in overrides {
        if let Some(master) = out
            .events
            .iter_mut()
            .find(|e| e.ev.uid.as_deref() == Some(&uid) && e.ev.rrule.is_some())
        {
            master
                .ev
                .exdates
                .push(convert(&rid, master.ev.tz.as_deref()));
        }
        if let Some(mut e) = changed {
            e.ev.uid = Some(format!("{uid}#{}", rid.at.format("%Y%m%dT%H%M%S")));
            e.ev.rrule = None;
            out.events.push(e);
        }
    }
    Ok(out)
}

fn build(
    props: &[Prop],
    todo: bool,
    title: &str,
    uid: Option<String>,
    zones: &Zones,
    warnings: &mut Vec<String>,
) -> Option<ParsedEvent> {
    let get = |n: &str| props.iter().find(|p| p.name == n);
    let text = |n: &str| get(n).map_or_default(|p| unescape(&p.value).trim().to_owned());

    let rrule = get("RRULE").map(|p| p.value.trim().to_owned());
    // 待辦看到期日；重複規則則是從 DTSTART 起算。
    let keys = match (todo, rrule.is_some()) {
        (true, true) => &["DTSTART", "DUE"][..],
        (true, false) => &["DUE", "DTSTART"],
        _ => &["DTSTART"],
    };
    let start = match keys.iter().find_map(|k| get(k)) {
        Some(p) => parse_stamp(p, &p.value, zones, warnings)?,
        None if todo => {
            warnings.push(format!("待辦「{title}」沒有日期，先放在今天"));
            Stamp {
                at: midnight(Local::now().date_naive()),
                is_date: true,
                tz: None,
            }
        }
        None => return None,
    };
    if get("RDATE").is_some() {
        warnings.push(format!(
            "「{title}」含額外指定日期（RDATE），那幾次不會顯示"
        ));
    }
    // 單次行程直接換成本機時間；重複行程保留原時區。
    let tz = if rrule.is_some() {
        start.tz.clone()
    } else {
        None
    };
    let from = convert(&start, tz.as_deref());
    let end = get("DTEND").and_then(|p| parse_stamp(p, &p.value, zones, warnings));
    let to = match (end, get("DURATION").and_then(|p| parse_duration(&p.value))) {
        _ if todo => from,
        (Some(e), _) => convert(&e, tz.as_deref()),
        (None, Some(d)) => from + d,
        (None, None) if start.is_date => midnight(next_day(from.date())),
        (None, None) => from,
    };
    // 有些系統把單日全天行程的結束寫成同一天。
    let to = if start.is_date && to <= from {
        midnight(next_day(from.date()))
    } else {
        to.max(from)
    };

    let exdates = props
        .iter()
        .filter(|p| p.name == "EXDATE")
        .flat_map(|p| p.value.split(',').map(move |v| (p, v)))
        .filter_map(|(p, v)| parse_stamp(p, v, zones, warnings))
        .map(|s| convert(&s, tz.as_deref()))
        .collect();
    let remind_min = props
        .iter()
        .filter(|p| p.name == "TRIGGER" && p.param("RELATED") != Some("END"))
        .filter_map(|p| parse_duration(&p.value))
        .find(|d| *d <= Duration::zero())
        .map(|d| -d.num_minutes());

    let complete = |p: &Prop| match p.name.as_str() {
        "COMPLETED" => true,
        "STATUS" => p.value.trim().eq_ignore_ascii_case("COMPLETED"),
        "PERCENT-COMPLETE" => p.value.trim() == "100",
        _ => false,
    };
    let done = if todo && props.iter().any(complete) {
        vec![from]
    } else {
        vec![]
    };

    let (location, mut notes) = (text("LOCATION"), text("DESCRIPTION"));
    // 會議連結常只寫在這些欄位，內文裡沒有。
    let extra = [
        "X-MICROSOFT-SKYPETEAMSMEETINGURL",
        "X-GOOGLE-CONFERENCE",
        "CONFERENCE",
        "URL",
    ];
    let urls = props
        .iter()
        .filter(|p| extra.contains(&p.name.as_str()))
        .map(|p| p.value.as_str());
    links::append(&mut notes, &location, urls);
    let ev = Event {
        todo,
        done,
        uid,
        title: title.into(),
        location,
        notes,
        all_day: start.is_date,
        start: from,
        end: to,
        tz,
        rrule,
        exdates,
        remind_min,
        ..Default::default()
    };
    if let Err(e) = recur::validate(&ev) {
        warnings.push(format!(
            "「{title}」的重複規則無法解析，只顯示第一次（{e}）"
        ));
    }
    let tag_names = props
        .iter()
        .filter(|p| p.name == "CATEGORIES")
        .flat_map(|p| split_list(&p.value))
        .collect();
    Some(ParsedEvent { ev, tag_names })
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// 每行最多 75 個位元組，不切斷 UTF-8 字元。
fn fold(line: &str, out: &mut String) {
    let mut used = 0;
    for c in line.chars() {
        if used + c.len_utf8() > 74 {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(c);
        used += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// 匯出行程；`tag_name` 用來把標籤 id 換成名稱寫入 CATEGORIES。
pub fn export<'a>(
    events: impl Iterator<Item = &'a Event>,
    tag_name: impl Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::new();
    let mut line = |s: String| fold(&s, &mut out);
    line("BEGIN:VCALENDAR".into());
    line("VERSION:2.0".into());
    line("PRODID:-//DeskCalendar//zh-TW".into());
    for e in events {
        let stamp = |name: &str, t: NaiveDateTime| match (e.all_day, e.tz.as_deref()) {
            (true, _) => format!("{name};VALUE=DATE:{}", t.format("%Y%m%d")),
            (_, None) => format!("{name}:{}", t.format("%Y%m%dT%H%M%S")),
            (_, Some("UTC")) => format!("{name}:{}Z", t.format("%Y%m%dT%H%M%S")),
            (_, Some(z)) => format!("{name};TZID={z}:{}", t.format("%Y%m%dT%H%M%S")),
        };
        let kind = if e.todo { "VTODO" } else { "VEVENT" };
        let uid = e.uid.as_deref().unwrap_or(&e.id);
        let now = Utc::now().format("%Y%m%dT%H%M%SZ");
        line(format!("BEGIN:{kind}"));
        line(format!("UID:{uid}"));
        line(format!("DTSTAMP:{now}"));
        if !e.todo || e.rrule.is_some() {
            line(stamp("DTSTART", e.start));
        }
        if e.todo {
            line(stamp("DUE", e.start));
            if e.rrule.is_none() {
                line(format!(
                    "STATUS:{}",
                    if e.is_done(e.start) {
                        "COMPLETED"
                    } else {
                        "NEEDS-ACTION"
                    }
                ));
            }
        } else {
            line(stamp("DTEND", e.end));
        }
        line(format!("SUMMARY:{}", escape(&e.title)));
        if !e.location.is_empty() {
            line(format!("LOCATION:{}", escape(&e.location)));
        }
        if !e.notes.is_empty() {
            line(format!("DESCRIPTION:{}", escape(&e.notes)));
        }
        if let Some(r) = &e.rrule {
            line(format!("RRULE:{r}"));
        }
        for x in &e.exdates {
            line(stamp("EXDATE", *x));
        }
        let cats: Vec<_> = e
            .tags
            .iter()
            .filter_map(|t| tag_name(t))
            .map(|n| escape(&n))
            .collect();
        if !cats.is_empty() {
            line(format!("CATEGORIES:{}", cats.join(",")));
        }
        if let Some(m) = e.remind_min {
            line("BEGIN:VALARM".into());
            line("ACTION:DISPLAY".into());
            line("DESCRIPTION:提醒".into());
            line(format!("TRIGGER:-PT{m}M"));
            line("END:VALARM".into());
        }
        line(format!("END:{kind}"));
        // 重複待辦中已完成的那幾次，依規格各自寫成一筆例外。
        for d in e.done.iter().filter(|_| e.rrule.is_some()) {
            line("BEGIN:VTODO".into());
            line(format!("UID:{uid}"));
            line(format!("DTSTAMP:{now}"));
            line(stamp("RECURRENCE-ID", *d));
            line(stamp("DUE", *d));
            line(format!("SUMMARY:{}", escape(&e.title)));
            line("STATUS:COMPLETED".into());
            line("END:VTODO".into());
        }
    }
    line("END:VCALENDAR".into());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn cal(body: &str) -> Parsed {
        parse(
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}\r\nEND:VCALENDAR\r\n",
                body.replace('\n', "\r\n")
            )
            .as_bytes(),
        )
        .unwrap()
    }
    fn t(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }
    fn utc_local(y: i32, m: u32, d: u32, h: u32) -> NaiveDateTime {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0)
            .unwrap()
            .with_timezone(&Local)
            .naive_local()
    }

    #[test]
    fn meeting_url_fields_are_kept_in_notes() {
        let e = |extra: &str| {
            let p = cal(&format!(
                "BEGIN:VEVENT\nUID:1\nDTSTART:20270104T010000Z\nSUMMARY:x\n{extra}\nEND:VEVENT"
            ));
            p.events[0].ev.notes.clone()
        };
        assert_eq!(
            e("DESCRIPTION:議程\nURL:https://a.com/1"),
            "議程\nhttps://a.com/1"
        );
        assert_eq!(
            e("X-MICROSOFT-SKYPETEAMSMEETINGURL:https://teams.microsoft.com/l/1"),
            "https://teams.microsoft.com/l/1"
        );
        // 內文或地點已經有、或不是網頁的，不重複也不加入。
        assert_eq!(
            e("DESCRIPTION:見 https://a.com/1 說明\nURL:https://a.com/1"),
            "見 https://a.com/1 說明"
        );
        assert_eq!(
            e(
                "LOCATION:https://meet.google.com/abc\nX-GOOGLE-CONFERENCE:https://meet.google.com/abc"
            ),
            ""
        );
        assert_eq!(e("URL;VALUE=URI:file:///C:/x.exe"), "");
    }

    #[test]
    fn basic_fields_escapes_alarm_and_categories() {
        let p = cal(
            "BEGIN:VEVENT\nUID:1\nDTSTART:20270104T010000Z\nDURATION:PT1H30M\nSUMMARY:週會\\, 第一次\nDESCRIPTION:甲\\n乙\nLOCATION:3F\\;大會議室\nCATEGORIES:會議,重\\,要\nBEGIN:VALARM\nTRIGGER:-PT15M\nDESCRIPTION:不可蓋掉內文\nEND:VALARM\nEND:VEVENT",
        );
        let e = &p.events[0];
        assert_eq!(
            (
                e.ev.title.as_str(),
                e.ev.notes.as_str(),
                e.ev.location.as_str()
            ),
            ("週會, 第一次", "甲\n乙", "3F;大會議室")
        );
        assert_eq!(e.ev.start, utc_local(2027, 1, 4, 1));
        assert_eq!(e.ev.end - e.ev.start, Duration::minutes(90));
        assert_eq!(
            (e.ev.remind_min, e.tag_names.clone()),
            (Some(15), vec!["會議".to_owned(), "重,要".to_owned()])
        );
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn folding_may_split_a_chinese_character() {
        let mut b =
            b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270101\r\nSUMMARY:".to_vec();
        let s = "年終會議".as_bytes();
        b.extend(&s[..4]);
        b.extend(b"\r\n ");
        b.extend(&s[4..]);
        b.extend(b"\r\nEND:VEVENT\r\nEND:VCALENDAR");
        let p = parse(&b).unwrap();
        assert_eq!(p.events[0].ev.title, "年終會議");
        assert_eq!(
            p.events[0].ev.end,
            t("2027-01-02 00:00"),
            "沒寫結束的全天行程是一天"
        );
    }

    #[test]
    fn outlook_zone_and_custom_vtimezone() {
        let p = cal(
            "BEGIN:VTIMEZONE\nTZID:公司時區\nBEGIN:STANDARD\nDTSTART:16010101T000000\nTZOFFSETFROM:+0900\nTZOFFSETTO:+0900\nEND:STANDARD\nEND:VTIMEZONE\nBEGIN:VEVENT\nDTSTART;TZID=\"Tokyo Standard Time\":20270104T090000\nSUMMARY:a\nEND:VEVENT\nBEGIN:VEVENT\nDTSTART;TZID=公司時區:20270104T090000\nSUMMARY:b\nEND:VEVENT\nBEGIN:VEVENT\nDTSTART;TZID=火星:20270104T090000\nSUMMARY:c\nEND:VEVENT",
        );
        let want = utc_local(2027, 1, 4, 0);
        assert_eq!((p.events[0].ev.start, p.events[1].ev.start), (want, want));
        assert_eq!(p.events[2].ev.start, t("2027-01-04 09:00"));
        assert_eq!(p.warnings.len(), 1);
        assert!(p.warnings[0].contains("火星"));
    }

    #[test]
    fn recurring_with_moved_cancelled_and_exdate() {
        let p = cal(
            "BEGIN:VEVENT\nUID:s\nDTSTART;TZID=Asia/Taipei:20270104T090000\nDTEND;TZID=Asia/Taipei:20270104T100000\nRRULE:FREQ=WEEKLY;COUNT=5\nEXDATE;TZID=Asia/Taipei:20270111T090000\nSUMMARY:週會\nEND:VEVENT\nBEGIN:VEVENT\nUID:s\nRECURRENCE-ID;TZID=Asia/Taipei:20270118T090000\nDTSTART;TZID=Asia/Taipei:20270119T140000\nDTEND;TZID=Asia/Taipei:20270119T150000\nSUMMARY:週會改期\nEND:VEVENT\nBEGIN:VEVENT\nUID:s\nRECURRENCE-ID:20270125T010000Z\nSTATUS:CANCELLED\nDTSTART;TZID=Asia/Taipei:20270125T090000\nSUMMARY:週會\nEND:VEVENT",
        );
        assert_eq!(p.events.len(), 2);
        let keys: Vec<_> = recur::expand(
            &p.events[0].ev,
            t("2027-01-01 00:00"),
            t("2027-03-01 00:00"),
        )
        .iter()
        .map(|o| o.key.format("%m-%d").to_string())
        .collect();
        assert_eq!(keys, ["01-04", "02-01"]);
        assert_eq!(p.events[1].ev.title, "週會改期");
        assert_ne!(p.events[0].ev.uid, p.events[1].ev.uid);
    }

    #[test]
    fn todos_due_status_alarm_and_missing_date() {
        let p = cal(
            "BEGIN:VTODO\nUID:1\nDTSTART;VALUE=DATE:20270101\nDUE;VALUE=DATE:20270105\nSUMMARY:繳交月報\nSTATUS:NEEDS-ACTION\nEND:VTODO\nBEGIN:VTODO\nUID:2\nDUE:20270104T010000Z\nSUMMARY:回覆廠商\nPERCENT-COMPLETE:100\nBEGIN:VALARM\nTRIGGER:-PT30M\nEND:VALARM\nEND:VTODO\nBEGIN:VTODO\nUID:3\nSUMMARY:沒日期\nEND:VTODO\nBEGIN:VTODO\nUID:4\nDUE;VALUE=DATE:20270105\nSTATUS:CANCELLED\nSUMMARY:取消\nEND:VTODO",
        );
        assert_eq!(p.events.len(), 3);
        let [a, b, c] = [0, 1, 2].map(|i| &p.events[i].ev);
        assert!(p.events.iter().all(|e| e.ev.todo));
        assert_eq!(
            (a.start, a.end, a.all_day),
            (t("2027-01-05 00:00"), t("2027-01-06 00:00"), true)
        );
        assert!(!a.is_done(a.start) && b.is_done(b.start));
        assert_eq!(
            (b.start, b.end, b.remind_min),
            (utc_local(2027, 1, 4, 1), utc_local(2027, 1, 4, 1), Some(30))
        );
        assert_eq!(
            (c.start.date(), p.warnings.len()),
            (Local::now().date_naive(), 1)
        );
    }

    #[test]
    fn todo_export_round_trip_keeps_finished_occurrences() {
        let mut one = Event {
            title: "繳費".into(),
            todo: true,
            start: t("2027-01-04 09:00"),
            end: t("2027-01-04 09:00"),
            remind_min: Some(0),
            ..Default::default()
        };
        one.set_done(one.start, true);
        let mut many = Event {
            title: "每日備份檢查".into(),
            todo: true,
            all_day: true,
            start: t("2027-01-04 00:00"),
            end: t("2027-01-05 00:00"),
            rrule: Some("FREQ=DAILY;COUNT=4".into()),
            ..Default::default()
        };
        many.set_done(t("2027-01-05 00:00"), true);
        let p = parse(export([&one, &many].into_iter(), |_| None).as_bytes()).unwrap();
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let e = &p.events[0].ev;
        assert_eq!(
            (e.start, e.end, e.remind_min, e.is_done(e.start)),
            (one.start, one.end, Some(0), true)
        );
        // 攤開來看：四天各一筆，只有 1/5 完成。
        let mut all: Vec<(String, bool)> = p.events[1..]
            .iter()
            .flat_map(|x| {
                recur::expand(&x.ev, t("2027-01-01 00:00"), t("2027-02-01 00:00"))
                    .into_iter()
                    .map(|o| (o, &x.ev))
            })
            .map(|(o, ev)| (o.start.format("%m-%d").to_string(), ev.is_done(o.key)))
            .collect();
        all.sort();
        let want = [
            ("01-04", false),
            ("01-05", true),
            ("01-06", false),
            ("01-07", false),
        ];
        assert_eq!(all, want.map(|(d, x)| (d.to_owned(), x)));
    }

    #[test]
    fn rejects_login_page_and_truncated_file() {
        assert!(parse(b"<!DOCTYPE html><html>login</html>").is_err());
        assert!(parse(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:x").is_err());
        assert!(parse(b"").is_err());
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("-PT15M"), Some(Duration::minutes(-15)));
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(parse_duration("P2W"), Some(Duration::weeks(2)));
        assert_eq!(parse_duration("PT0S"), Some(Duration::zero()));
        for bad in ["", "P", "15M", "P5", "PXD"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn export_round_trip() {
        let long = "很長的說明,含逗號;分號\\與\n換行".repeat(8);
        let a = Event {
            title: "例行檢查".into(),
            notes: long,
            start: t("2027-01-04 09:00"),
            end: t("2027-01-04 10:00"),
            rrule: Some("FREQ=WEEKLY;UNTIL=20270301".into()),
            exdates: vec![t("2027-01-11 09:00")],
            remind_min: Some(30),
            tags: vec!["x".into()],
            ..Default::default()
        };
        let b = Event {
            title: "連假".into(),
            all_day: true,
            start: t("2027-02-04 00:00"),
            end: t("2027-02-11 00:00"),
            ..Default::default()
        };
        let text = export([&a, &b].into_iter(), |_| Some("工,作".into()));
        assert!(text.lines().all(|l| l.len() <= 75));
        let p = parse(text.as_bytes()).unwrap();
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        for (src, got) in [&a, &b].iter().zip(&p.events) {
            let g = &got.ev;
            assert_eq!(
                (&g.title, &g.notes, g.start, g.end, g.all_day),
                (&src.title, &src.notes, src.start, src.end, src.all_day)
            );
            assert_eq!(
                (&g.rrule, &g.exdates, g.remind_min, g.uid.as_ref()),
                (&src.rrule, &src.exdates, src.remind_min, Some(&src.id))
            );
        }
        assert_eq!(p.events[0].tag_names, ["工,作"]);
    }
}
