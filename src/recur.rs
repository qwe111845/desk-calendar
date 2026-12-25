//! 把行程展開成某段期間內的實際發生次數。

use crate::model::Event;
use chrono::{Duration, Local, NaiveDateTime, TimeZone, Utc};
use rrule::{RRule, RRuleSet, Tz, Unvalidated};

#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    pub event_id: String,
    /// 本機時間。
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    /// 行程原時區的開始時間，作為「只改這一次」的例外鍵。
    pub key: NaiveDateTime,
}

fn zone(ev: &Event) -> Tz {
    // 本機時間的行程用 UTC 當「沒有時差的牆上時間」來展開。
    ev.tz
        .as_deref()
        .and_then(|n| n.parse::<chrono_tz::Tz>().ok())
        .map_or(Tz::UTC, Tz::from)
}

/// 指定時區的牆上時間 → 本機牆上時間。
pub fn to_local(t: NaiveDateTime, tz: Option<&str>) -> NaiveDateTime {
    let Some(tz) = tz.and_then(|n| n.parse::<chrono_tz::Tz>().ok()) else {
        return t;
    };
    resolve(&tz, t).with_timezone(&Local).naive_local()
}

/// 把牆上時間對應到實際時刻；落在日光節約跳過的那一小時就往後推。
pub fn resolve<Z: TimeZone>(tz: &Z, t: NaiveDateTime) -> chrono::DateTime<Z> {
    tz.from_local_datetime(&t)
        .earliest()
        .or_else(|| tz.from_local_datetime(&(t + Duration::hours(1))).earliest())
        .unwrap_or_else(|| tz.from_utc_datetime(&t))
}

/// `rrule` 要求 UNTIL 是 UTC；iCalendar 允許日期或本地時間，這裡統一轉換。
fn normalize_until(rule: &str, tz: Tz) -> String {
    rule.split(';')
        .map(|part| {
            let Some((k, v)) = part.split_once('=') else {
                return part.to_owned();
            };
            if !k.eq_ignore_ascii_case("UNTIL") {
                return part.to_owned();
            }
            let bare = v.trim_end_matches(['Z', 'z']);
            let full = if bare.len() == 8 {
                format!("{bare}T235959")
            } else {
                bare.to_owned()
            };
            let Ok(t) = NaiveDateTime::parse_from_str(&full, "%Y%m%dT%H%M%S") else {
                return part.to_owned();
            };
            let already_utc = v.ends_with(['Z', 'z']);
            let utc = if already_utc {
                t
            } else {
                resolve(&tz, t).with_timezone(&Utc).naive_utc()
            };
            format!("UNTIL={}Z", utc.format("%Y%m%dT%H%M%S"))
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn rule_set(ev: &Event, rule: &str) -> Result<RRuleSet, rrule::RRuleError> {
    let tz = zone(ev);
    let rule: RRule<Unvalidated> = normalize_until(rule, tz).parse()?;
    rule.build(resolve(&tz, ev.start))
}

/// 檢查重複規則能不能用；不行時回傳原因。
pub fn validate(ev: &Event) -> Result<(), String> {
    match &ev.rrule {
        Some(r) => rule_set(ev, r).map(|_| ()).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// 與 `[from, to)` 有交集的所有發生次數。
pub fn expand(ev: &Event, from: NaiveDateTime, to: NaiveDateTime) -> Vec<Occurrence> {
    let dur = (ev.end - ev.start).max(Duration::zero());
    let make = |key: NaiveDateTime| {
        let start = to_local(key, ev.tz.as_deref());
        Occurrence {
            event_id: ev.id.clone(),
            start,
            end: start + dur,
            key,
        }
    };
    let hits = |o: &Occurrence| o.start < to && (o.end > from || o.start >= from);

    let set = ev.rrule.as_deref().and_then(|r| rule_set(ev, r).ok());
    let Some(set) = set else {
        // 沒有規則，或規則無法解析（匯入時已警告）：至少顯示第一次。
        return Some(make(ev.start)).into_iter().filter(hits).collect();
    };
    // 前後各多抓一天，吸收時區換算的位移，再用本機時間精確過濾。
    let tz = zone(ev);
    let pad = Duration::days(1);
    set.after(tz.from_utc_datetime(&(from - dur - pad)))
        .before(tz.from_utc_datetime(&(to + pad)))
        .all(5000)
        .dates
        .into_iter()
        .map(|t| t.naive_local())
        .filter(|k| !ev.exdates.contains(k))
        .map(make)
        .filter(hits)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }
    fn ev(start: &str, end: &str, rule: Option<&str>) -> Event {
        Event {
            start: t(start),
            end: t(end),
            rrule: rule.map(Into::into),
            ..Default::default()
        }
    }
    fn days(e: &Event, from: &str, to: &str) -> Vec<String> {
        expand(e, t(from), t(to))
            .iter()
            .map(|o| o.start.format("%m-%d").to_string())
            .collect()
    }

    #[test]
    fn single_event_overlap_boundaries() {
        let e = ev("2027-01-01 10:00", "2027-01-01 11:00", None);
        assert_eq!(
            expand(&e, t("2027-01-01 00:00"), t("2027-01-02 00:00")).len(),
            1
        );
        assert!(
            expand(&e, t("2027-01-01 11:00"), t("2027-01-02 00:00")).is_empty(),
            "結束時間不含"
        );
        assert!(expand(&e, t("2026-12-31 00:00"), t("2027-01-01 10:00")).is_empty());
        let zero = ev("2027-01-01 00:00", "2027-01-01 00:00", None);
        assert_eq!(
            expand(&zero, t("2027-01-01 00:00"), t("2027-01-02 00:00")).len(),
            1
        );
    }

    #[test]
    fn weekly_with_exception() {
        let mut e = ev("2027-01-04 09:00", "2027-01-04 10:00", Some("FREQ=WEEKLY"));
        e.exdates.push(t("2027-01-11 09:00"));
        assert_eq!(
            days(&e, "2027-01-01 00:00", "2027-02-01 00:00"),
            ["01-04", "01-18", "01-25"]
        );
    }

    #[test]
    fn weekday_rule_and_old_series() {
        let e = ev(
            "2015-01-01 08:00",
            "2015-01-01 08:30",
            Some("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"),
        );
        assert_eq!(
            days(&e, "2027-01-01 00:00", "2027-01-09 00:00"),
            ["01-01", "01-04", "01-05", "01-06", "01-07", "01-08"]
        );
    }

    #[test]
    fn until_forms_are_inclusive() {
        for until in ["20270103", "20270103T090000", "20270103T090000Z"] {
            let e = ev(
                "2027-01-01 09:00",
                "2027-01-01 10:00",
                Some(&format!("FREQ=DAILY;UNTIL={until}")),
            );
            assert_eq!(
                days(&e, "2027-01-01 00:00", "2027-02-01 00:00"),
                ["01-01", "01-02", "01-03"],
                "{until}"
            );
        }
    }

    #[test]
    fn monthly_31st_skips_short_months_and_leap_day_yearly() {
        let e = ev("2027-01-31 09:00", "2027-01-31 10:00", Some("FREQ=MONTHLY"));
        assert_eq!(
            days(&e, "2027-01-01 00:00", "2027-06-01 00:00"),
            ["01-31", "03-31", "05-31"]
        );
        let e = ev("2024-02-29 00:00", "2024-03-01 00:00", Some("FREQ=YEARLY"));
        assert_eq!(
            expand(&e, t("2025-01-01 00:00"), t("2029-01-01 00:00")).len(),
            1
        );
    }

    #[test]
    fn multi_day_series_visible_from_middle() {
        let e = ev("2027-01-01 00:00", "2027-01-04 00:00", Some("FREQ=MONTHLY"));
        assert_eq!(days(&e, "2027-02-03 00:00", "2027-02-04 00:00"), ["02-01"]);
        assert!(days(&e, "2027-02-04 00:00", "2027-02-05 00:00").is_empty());
    }

    #[test]
    fn foreign_zone_keeps_wall_time_across_dst() {
        let mut e = ev(
            "2027-03-08 09:00",
            "2027-03-08 10:00",
            Some("FREQ=WEEKLY;COUNT=2"),
        );
        e.tz = Some("America/New_York".into());
        let occ = expand(&e, t("2027-03-01 00:00"), t("2027-04-01 00:00"));
        // 3/14 進入日光節約：UTC 由 14:00 變 13:00，本機時間要提早一小時。
        assert_eq!(
            occ[1].start - occ[0].start,
            Duration::days(7) - Duration::hours(1)
        );
        let expect = Utc
            .with_ymd_and_hms(2027, 3, 8, 14, 0, 0)
            .unwrap()
            .with_timezone(&Local)
            .naive_local();
        assert_eq!(occ[0].start, expect);
    }

    #[test]
    fn bad_rule_reports_and_still_shows_once() {
        let e = ev("2027-01-01 09:00", "2027-01-01 10:00", Some("FREQ=NOPE"));
        assert!(validate(&e).is_err());
        assert_eq!(days(&e, "2027-01-01 00:00", "2027-02-01 00:00"), ["01-01"]);
    }
}
