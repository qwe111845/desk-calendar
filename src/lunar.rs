//! 農曆、二十四節氣、傳統節日與每日宜忌。
//!
//! 農曆與節氣由 `tyme4rs` 推算（東八區、定氣法），不連網也沒有年度資料要更新；
//! 測試拿香港天文台公布的對照表逐日核對。宜忌是民俗，沒有官方版本，
//! 內建的是 `tyme4rs` 依月支與日柱查的表，使用者匯入的農民曆優先。

use chrono::{Datelike, NaiveDate};
use std::ops::RangeInclusive;
use tyme4rs::tyme::Culture as _;
use tyme4rs::tyme::culture::Taboo;
use tyme4rs::tyme::solar::SolarDay;

/// 與香港天文台對照表逐日核對過的年份。73,049 天裡只有兩處不同，都是交節或朔的時刻貼近午夜：
/// 1979 年大寒（本程式 1/20，天文台 1/21），以及 2057 年農曆九月初一（本程式 9/29，天文台 9/28）。
pub const YEARS: RangeInclusive<i32> = 1901..=2100;

const MONTHS: [&str; 12] = [
    "正月",
    "二月",
    "三月",
    "四月",
    "五月",
    "六月",
    "七月",
    "八月",
    "九月",
    "十月",
    "十一月",
    "十二月",
];

const DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一", "十二",
    "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二", "廿三", "廿四",
    "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

/// 順序與 `tyme4rs` 的節氣編號相同，從冬至開始。
const TERMS: [&str; 24] = [
    "冬至", "小寒", "大寒", "立春", "雨水", "驚蟄", "春分", "清明", "穀雨", "立夏", "小滿", "芒種",
    "夏至", "小暑", "大暑", "立秋", "處暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪", "大雪",
];

const ANIMALS: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龍", "蛇", "馬", "羊", "猴", "雞", "狗", "豬",
];

/// 順序與 `tyme4rs` 的宜忌編號相同。
#[rustfmt::skip]
const TABOOS: [&str; 140] = [
    "祭祀", "祈福", "求嗣", "開光", "塑繪", "齋醮", "齋醮", "沐浴", "酬神", "造廟",
    "祀灶", "焚香", "謝土", "出火", "雕刻", "嫁娶", "訂婚", "納采", "問名", "納婿",
    "歸寧", "安床", "合帳", "冠笄", "訂盟", "進人口", "裁衣", "挽面", "開容", "修墳",
    "啟攢", "破土", "安葬", "立碑", "成服", "除服", "開生墳", "合壽木", "入殮", "移柩",
    "普渡", "入宅", "安香", "安門", "修造", "起基", "動土", "上樑", "豎柱", "開井開池",
    "作陂放水", "拆卸", "破屋", "壞垣", "補垣", "伐木做樑", "作灶", "解除", "開柱眼", "穿屏扇架",
    "蓋屋合脊", "開廁", "造倉", "塞穴", "平治道塗", "造橋", "作廁", "築堤", "開池", "伐木",
    "開渠", "掘井", "掃舍", "放水", "造屋", "合脊", "造畜稠", "修門", "定磉", "作樑",
    "修飾垣牆", "架馬", "開市", "掛匾", "納財", "求財", "開倉", "買車", "置產", "僱傭",
    "出貨財", "安機械", "造車器", "經絡", "醞釀", "作染", "鼓鑄", "造船", "割蜜", "栽種",
    "取漁", "結網", "牧養", "安碓磑", "習藝", "入學", "理髮", "探病", "見貴", "乘船",
    "渡水", "針灸", "出行", "移徙", "分居", "剃頭", "整手足甲", "納畜", "捕捉", "畋獵",
    "教牛馬", "會親友", "赴任", "求醫", "治病", "詞訟", "起基動土", "破屋壞垣", "蓋屋", "造倉庫",
    "交易", "立券", "安機", "會友", "求醫療病", "諸事不宜", "餘事勿取", "行喪", "斷蟻", "歸岫",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Lunar {
    /// 年干支，例如「丙午」；以正月初一換年。
    pub year: String,
    pub animal: &'static str,
    /// 1 到 12；閏月為負數。
    pub month: i32,
    pub day: usize,
    /// 日干支。
    pub pillar: String,
    pub term: Option<&'static str>,
    pub festival: Option<String>,
    pub good: String,
    pub bad: String,
}

impl Lunar {
    pub fn month_name(&self) -> String {
        let name = MONTHS[self.month.unsigned_abs() as usize - 1];
        if self.month < 0 {
            format!("閏{name}")
        } else {
            name.into()
        }
    }

    /// 例如「十一月十六」。
    pub fn date(&self) -> String {
        format!("{}{}", self.month_name(), DAYS[self.day - 1])
    }

    /// 月曆格子用的短字：初一顯示月份，其餘顯示日。
    pub fn plain(&self) -> String {
        if self.day == 1 {
            self.month_name()
        } else {
            DAYS[self.day - 1].into()
        }
    }
}

pub fn of(d: NaiveDate) -> Option<Lunar> {
    if !YEARS.contains(&d.year()) {
        return None;
    }
    let solar = SolarDay::from_ymd(d.year() as isize, d.month() as usize, d.day() as usize);
    let lunar = solar.get_lunar_day();
    let m = lunar.get_lunar_month();
    let (month, day) = (m.get_month_value() as i32, lunar.get_day());
    let year = m.get_lunar_year().get_sixty_cycle();
    let pillars = solar.get_sixty_cycle_day();
    let term = solar.get_term_day();
    let names = |v: Vec<Taboo>| {
        let mut out: Vec<&str> = v.iter().map(|t| TABOOS[t.get_index()]).collect();
        out.dedup();
        out.join(" ")
    };
    Some(Lunar {
        animal: ANIMALS[year.get_earth_branch().get_index()],
        year: year.get_name(),
        month,
        day,
        pillar: pillars.get_sixty_cycle().get_name(),
        term: (term.get_day_index() == 0).then(|| TERMS[term.get_solar_term().get_index()]),
        festival: festival(month, day, m.get_day_count()).map(Into::into),
        good: names(pillars.get_recommends()),
        bad: names(pillars.get_avoids()),
    })
}

/// 台灣日曆上常見的農曆節日；閏月不重複過節。
fn festival(month: i32, day: usize, days_in_month: usize) -> Option<&'static str> {
    Some(match (month, day) {
        (1, 1) => "春節",
        (1, 9) => "天公生",
        (1, 15) => "元宵節",
        (2, 2) => "頭牙",
        (3, 23) => "媽祖生",
        (5, 5) => "端午節",
        (7, 7) => "七夕",
        (7, 15) => "中元節",
        (8, 15) => "中秋節",
        (9, 9) => "重陽節",
        (12, 16) => "尾牙",
        (12, 24) => "送神",
        (12, d) if d == days_in_month => "除夕",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tyme4rs::tyme::culture::TABOO_NAMES;
    use tyme4rs::tyme::solar::SOLAR_TERM_NAMES;

    fn on(s: &str) -> Lunar {
        of(s.parse().unwrap()).unwrap()
    }

    fn special(x: &Lunar) -> Option<&str> {
        x.festival.as_deref().or(x.term)
    }

    /// 期望值抄自香港天文台 2025、2026、2028 年對照表。
    #[test]
    fn known_days() {
        let x = on("2026-12-24");
        assert_eq!(
            (x.date().as_str(), x.year.as_str(), x.animal),
            ("十一月十六", "丙午", "馬")
        );
        assert_eq!((x.pillar.as_str(), special(&x)), ("壬申", None));
        assert_eq!(on("2026-12-22").term, Some("冬至"));
        assert_eq!(on("2026-02-18").term, Some("雨水"));
        assert_eq!(
            (on("2026-02-16").date().as_str(), special(&on("2026-02-16"))),
            ("十二月廿九", Some("除夕"))
        );
        assert_eq!(
            (
                on("2026-02-17").plain().as_str(),
                special(&on("2026-02-17"))
            ),
            ("正月", Some("春節"))
        );
        assert_eq!(
            (on("2025-07-25").plain().as_str(), on("2025-07-25").month),
            ("閏六月", -6)
        );
        // 2028 年閏五月：端午只過一次。
        let twice = (0..366)
            .filter_map(|n| of("2028-01-01".parse::<NaiveDate>().unwrap() + chrono::Days::new(n)));
        assert_eq!(twice.filter(|x| special(x) == Some("端午節")).count(), 1);
    }

    #[test]
    fn out_of_range_is_none() {
        assert!(
            of("1900-12-31".parse().unwrap()).is_none()
                && of("2101-01-01".parse().unwrap()).is_none()
        );
        assert!(
            of("1901-01-01".parse().unwrap()).is_some()
                && of("2100-12-31".parse().unwrap()).is_some()
        );
    }

    /// 與人事行政總處公布的放假日名稱互相核對。
    #[test]
    fn festivals_match_official_holidays() {
        let mut hits = 0;
        for h in crate::csv_import::bundled_holidays() {
            let got = of(h.date).unwrap().festival;
            for name in ["除夕", "端午節", "中秋節"] {
                if h.name.contains(name) && !h.name.contains("補假") {
                    assert_eq!(got.as_deref(), Some(name), "{} {}", h.date, h.name);
                    hits += 1;
                }
            }
        }
        assert!(
            hits >= 6,
            "115、116 年各有除夕、端午、中秋，實際核對 {hits} 天"
        );
    }

    /// 本檔的正體名稱要和套件的編號一一對上；套件改版若調整順序，這裡會失敗。
    #[test]
    fn names_line_up_with_the_library() {
        let at = |name: &str| TABOO_NAMES.iter().position(|n| *n == name).unwrap();
        assert_eq!(
            (TABOO_NAMES.len(), SOLAR_TERM_NAMES.len()),
            (TABOOS.len(), TERMS.len())
        );
        for (cn, tw) in [
            ("嫁娶", "嫁娶"),
            ("开市", "開市"),
            ("诸事不宜", "諸事不宜"),
            ("归岫", "歸岫"),
            ("启钻", "啟攢"),
        ] {
            assert_eq!(TABOOS[at(cn)], tw);
        }
        // 兩邊字數相同，且兩岸同形的字位置一致。
        let shared = "祭祀祈福求嗣光沐浴神香土火刻嫁娶安床合人口裁衣破葬立服除木入宅起基上柱井池作放水灶穴平渠掘市置染船栽牧手足甲友任交易券不宜";
        for (cn, tw) in TABOO_NAMES.iter().zip(TABOOS) {
            assert_eq!(cn.chars().count(), tw.chars().count(), "{cn} {tw}");
            for (a, b) in cn.chars().zip(tw.chars()) {
                assert!(!shared.contains(a) || a == b, "{cn} {tw}");
            }
        }
        for (cn, tw) in SOLAR_TERM_NAMES.iter().zip(TERMS) {
            assert!(
                cn.chars().zip(tw.chars()).any(|(a, b)| a == b) || matches!(tw, "驚蟄" | "穀雨"),
                "{cn} {tw}"
            );
        }
    }

    /// 逐日比對香港天文台的公曆與農曆日期對照表。年份可用環境變數 `HKO_YEARS=1901-2100` 指定。
    #[test]
    #[ignore = "需要網路"]
    fn live_matches_hong_kong_observatory() {
        let span = std::env::var("HKO_YEARS").unwrap_or_else(|_| "2025-2030".into());
        let (a, b) = span.split_once('-').unwrap();
        let (mut days, mut bad) = (0, vec![]);
        for y in a.parse::<i32>().unwrap()..=b.parse().unwrap() {
            let url = format!("https://www.hko.gov.hk/tc/gts/time/calendar/text/files/T{y}c.txt");
            let text = crate::csv_import::decode(&crate::sync::download(&url).unwrap());
            for line in text.lines() {
                let mut col = line.split_whitespace();
                let Some(date) = col.next().and_then(crate::csv_import::parse_date) else {
                    continue;
                };
                let (want_day, want_term) = (col.next().unwrap(), col.nth(1));
                let got = of(date).unwrap();
                // 對照表用字：「閏六月」、「驚蟄」、「穀雨」等，與本檔相同。
                if got.plain() != want_day || got.term != want_term {
                    bad.push(format!("{line} ← {} {:?}", got.plain(), got.term));
                }
                days += 1;
            }
        }
        println!("核對 {days} 天，不符 {} 天", bad.len());
        assert!(days >= 365 && bad.is_empty(), "{bad:#?}");
    }
}
