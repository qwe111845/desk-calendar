//! 月曆排版計算（不含繪圖）。

use chrono::{Datelike, Days, NaiveDate, Weekday};

/// 視窗大小決定的三種樣子。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// 只有今天。
    Day,
    /// 小月曆加當日清單。
    Month,
    Full,
}

/// 依視窗大小（egui 點）決定樣子，拖曳邊框時會即時切換。
/// 完整模式的清單在右邊或下面，兩種擺法各要有足夠的寬或高，否則改用小月曆。
pub fn view_of(w: f32, h: f32) -> View {
    if (w >= 640.0 && h >= 360.0) || (w >= 480.0 && h >= 560.0) {
        View::Full
    } else if w >= 236.0 && h >= 300.0 {
        View::Month
    } else {
        View::Day
    }
}

/// 螢幕上的範圍（實體像素：左、上、右、下）。
pub type Bounds = [i32; 4];

/// 從 `home` 變成 `size` 時該放哪裡：靠近螢幕哪個角，那個角就不動，並保持在工作區內。
/// 第二個回傳值表示是否固定在右側、下側。
pub fn place(home: Bounds, size: [i32; 2], work: Bounds) -> (Bounds, [bool; 2]) {
    let far = [0, 1].map(|k| home[k] + home[k + 2] > work[k] + work[k + 2]);
    if [home[2] - home[0], home[3] - home[1]] == size {
        // 縮回原本大小就回原位，即使使用者把它放在工作區外緣。
        return (home, far);
    }
    let min = [0, 1].map(|k| {
        let v = if far[k] {
            home[k + 2] - size[k]
        } else {
            home[k]
        };
        v.min(work[k + 2] - size[k]).max(work[k])
    });
    ([min[0], min[1], min[0] + size[0], min[1] + size[1]], far)
}

pub fn union(a: Bounds, b: Bounds) -> Bounds {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// Windows 的「點到點」動畫曲線 cubic-bezier(0.55, 0.55, 0, 1)。
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let curve = |s: f32, a: f32, b: f32| {
        3.0 * (1.0 - s).powi(2) * s * a + 3.0 * (1.0 - s) * s * s * b + s.powi(3)
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..20 {
        let mid = f32::midpoint(lo, hi);
        if curve(mid, 0.55, 0.0) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    curve(f32::midpoint(lo, hi), 0.55, 1.0)
}

/// 某月份要顯示的第一天與週數；`week_start` 是一週的第一天。
pub fn month_range(month: NaiveDate, week_start: Weekday) -> (NaiveDate, usize) {
    let first = month.with_day(1).unwrap_or(month);
    let lead = first.weekday().days_since(week_start);
    let start = first
        .checked_sub_days(Days::new(lead.into()))
        .unwrap_or(first);
    let days = (add_months(first, 1) - first).num_days() as usize + lead as usize;
    (start, days.div_ceil(7))
}

pub fn add_months(d: NaiveDate, n: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month0() as i32 + n;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    // 1/31 往後一個月取 2 月最後一天。
    (0..4)
        .find_map(|back| NaiveDate::from_ymd_opt(y, m, d.day() - back.min(d.day() - 1)))
        .unwrap_or(d)
}

/// 一週內的行程排成不重疊的列。`spans` 是每個行程佔用的欄（含頭尾）。
/// 回傳每個行程的列號（`None` 為放不下），以及每一天被收起的數量。
pub fn pack_week(spans: &[(usize, usize)], rows: usize) -> (Vec<Option<usize>>, [usize; 7]) {
    let mut lanes: Vec<[bool; 7]> = vec![];
    let placed: Vec<usize> = spans
        .iter()
        .map(|&(a, b)| {
            let row = lanes
                .iter()
                .position(|l| !l[a..=b].iter().any(|x| *x))
                .unwrap_or_else(|| {
                    lanes.push([false; 7]);
                    lanes.len() - 1
                });
            lanes[row][a..=b].fill(true);
            row
        })
        .collect();
    // 放不下時最後一列要留給「還有 N 項」，因此同一天的最後一列也得收起；
    // 收起跨日行程會牽動其他天，所以重複到穩定為止。
    let mut hidden: Vec<bool> = placed.iter().map(|r| *r >= rows).collect();
    loop {
        let mut counts = [0; 7];
        for (&(a, b), _) in spans.iter().zip(&hidden).filter(|(_, h)| **h) {
            counts[a..=b].iter_mut().for_each(|c| *c += 1);
        }
        let mut changed = false;
        for (i, &(a, b)) in spans.iter().enumerate() {
            if !hidden[i] && placed[i] + 1 == rows && counts[a..=b].iter().any(|c| *c > 0) {
                hidden[i] = true;
                changed = true;
            }
        }
        if !changed {
            return (
                placed
                    .iter()
                    .zip(&hidden)
                    .map(|(r, h)| (!h).then_some(*r))
                    .collect(),
                counts,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_thresholds() {
        assert_eq!(view_of(88.0, 88.0), View::Day);
        assert_eq!(view_of(248.0, 132.0), View::Day);
        assert_eq!(view_of(900.0, 200.0), View::Day);
        assert_eq!(view_of(300.0, 430.0), View::Month);
        assert_eq!(view_of(479.9, 600.0), View::Month);
        assert_eq!(
            [
                view_of(480.0, 360.0),
                view_of(480.0, 560.0),
                view_of(640.0, 360.0)
            ],
            [View::Month, View::Full, View::Full]
        );
    }

    #[test]
    fn growing_keeps_the_near_corner_and_returns_home() {
        let work = [0, 0, 1920, 1040];
        // 右上角：右緣與上緣不動。
        let home = [1640, 24, 1888, 156];
        let (big, far) = place(home, [300, 430], work);
        assert_eq!((big, far), ([1588, 24, 1888, 454], [true, false]));
        assert_eq!(place(home, [248, 132], work).0, home);
        // 左下角：左緣與下緣不動。
        assert_eq!(
            place([10, 900, 258, 1032], [300, 430], work).0,
            [10, 602, 310, 1032]
        );
        // 太靠邊時推回工作區；原尺寸則保留原位。
        let edge = [1800, 990, 2048, 1122];
        assert_eq!(place(edge, [840, 580], work).0, [1080, 460, 1920, 1040]);
        assert_eq!(place(edge, [248, 132], work).0, edge);
        // 副螢幕在左邊（負座標）。
        assert_eq!(
            place([-300, 20, -52, 152], [300, 430], [-1920, 0, 0, 1080]).0,
            [-352, 20, -52, 450]
        );
    }

    #[test]
    fn easing_is_monotonic_between_ends() {
        assert!(ease(0.0).abs() < 1e-3 && (ease(1.0) - 1.0).abs() < 1e-3);
        assert!((1..=50).all(|k| ease(k as f32 / 50.0) >= ease((k - 1) as f32 / 50.0)));
    }

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn month_ranges() {
        assert_eq!(
            month_range(d("2027-01-15"), Weekday::Sun),
            (d("2026-12-27"), 6)
        );
        assert_eq!(
            month_range(d("2027-01-15"), Weekday::Mon),
            (d("2026-12-28"), 5)
        );
        assert_eq!(
            month_range(d("2026-02-01"), Weekday::Sun),
            (d("2026-02-01"), 4)
        );
    }

    #[test]
    fn month_arithmetic() {
        assert_eq!(add_months(d("2027-01-31"), 1), d("2027-02-28"));
        assert_eq!(add_months(d("2027-01-31"), -2), d("2026-11-30"));
        assert_eq!(add_months(d("2027-12-01"), 1), d("2028-01-01"));
    }

    #[test]
    fn packing_without_overflow() {
        let (rows, more) = pack_week(&[(0, 2), (1, 1), (3, 4)], 3);
        assert_eq!(rows, [Some(0), Some(1), Some(0)]);
        assert_eq!(more, [0; 7]);
    }

    #[test]
    fn overflow_reserves_last_row_for_counter() {
        let (rows, more) = pack_week(&[(0, 0); 5], 3);
        assert_eq!(rows, [Some(0), Some(1), None, None, None]);
        assert_eq!(more[0], 3);
        let (rows, more) = pack_week(&[(0, 0); 3], 3);
        assert!(
            rows.iter().all(Option::is_some) && more[0] == 0,
            "剛好放滿不必收起"
        );
    }

    #[test]
    fn hiding_a_span_propagates() {
        // 第 0 天爆滿使跨 0～1 的行程被收起，第 1 天也要顯示計數。
        let (rows, more) = pack_week(&[(0, 0), (0, 1), (0, 0), (1, 1)], 2);
        assert_eq!(rows[1], None);
        assert_eq!(more[1], 1);
        assert_eq!(rows[3], Some(0));
    }

    #[test]
    fn zero_rows() {
        let (rows, more) = pack_week(&[(2, 3)], 0);
        assert_eq!((rows, more[2], more[3]), (vec![None], 1, 1));
    }
}
