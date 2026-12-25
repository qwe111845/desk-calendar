//! 縮小模式裡那張「掛著的日曆紙」：擺盪、翹角、撕頁。
//!
//! 所有動作共用一個彈簧，靜止後就不再要求重繪，平常不耗 CPU。

use crate::editor::weekday_name;
use crate::theme::{self, Pal};
use chrono::{Datelike, NaiveDate};
use egui::{
    Color32, Context, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2, emath::Rot2,
    epaint::TextShape, vec2,
};
use std::f32::consts::{FRAC_PI_2, PI};
use std::time::{Duration, Instant};

const STIFFNESS: f32 = 180.0;
const DAMPING: f32 = 5.0;
const MAX_ANGLE: f32 = 0.45;
const RING_GAP: Duration = Duration::from_millis(850);
const TEAR_TIME: f32 = 0.6;

/// 有阻尼的單擺：角度以弧度計，正值為順時針（紙的下緣往左）。
#[derive(Default)]
struct Swing {
    angle: f32,
    vel: f32,
}

impl Swing {
    /// 前進 `dt` 秒，回傳是否還在動。
    fn step(&mut self, dt: f32, target: f32) -> bool {
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            // 固定小步長，畫面卡頓時也不會發散。
            let h = left.min(1.0 / 240.0);
            self.vel += ((target - self.angle) * STIFFNESS - self.vel * DAMPING) * h;
            self.angle += self.vel * h;
            left -= h;
        }
        self.angle = self.angle.clamp(-MAX_ANGLE, MAX_ANGLE);
        let moving = (self.angle - target).abs() > 0.002 || self.vel.abs() > 0.02;
        if !moving {
            (self.angle, self.vel) = (target, 0.0);
        }
        moving
    }
}

#[derive(Default)]
pub struct Page {
    swing: Swing,
    /// 還要晃幾下，以及下一下的時間。
    rings: Option<(u8, Instant)>,
    /// 要撕掉的那一天；第一次畫出來時才開始計時。
    tear: Option<(NaiveDate, Option<Instant>)>,
    window_x: Option<f32>,
}

/// 紙上的內容。
pub struct Face {
    pub date: NaiveDate,
    pub off: bool,
    /// 農曆日期，或當天的節日、節氣。
    pub lunar: String,
    pub dots: Vec<Color32>,
    pub alert: bool,
}

impl Page {
    /// 行程快到了：晃三下。
    pub fn ring(&mut self) {
        self.rings = Some((3, Instant::now()));
    }

    /// 輕點一下頭，表示收到。
    pub fn nod(&mut self) {
        self.swing.vel = 1.6;
    }

    /// 今天的待辦全部做完：開心地盪一下。
    pub fn cheer(&mut self) {
        self.swing.vel = 5.0;
    }

    pub fn tear(&mut self, old: NaiveDate) {
        self.tear = Some((old, None));
    }

    /// 更新動作。`lean` 是游標相對紙張中心的位置（-1 到 1），沒有靠近時為 0。
    pub fn update(&mut self, ctx: &Context, on: bool, lean: f32) {
        let x = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min.x));
        let before = std::mem::replace(&mut self.window_x, x);
        if !on {
            (self.swing, self.rings, self.tear) = (Swing::default(), None, None);
            return;
        }
        let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
        let speed = before.zip(x).map_or(0.0, |(a, b)| (b - a) / dt);
        if let Some((n, at)) = self.rings {
            let late = at.elapsed();
            if late > Duration::from_secs(4) {
                // 畫面沒顯示的期間錯過了，不補演。
                self.rings = None;
            } else if Instant::now() >= at {
                self.swing.vel += if n % 2 == 0 { -3.0 } else { 3.0 };
                self.rings = (n > 1).then(|| (n - 1, Instant::now() + RING_GAP));
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // 往右拖時紙張落在後面，下緣偏左；游標靠近時則朝游標偏。
        let target = (speed * 0.0003).clamp(-0.4, 0.4) - lean.clamp(-1.0, 1.0) * 0.09;
        if self.swing.step(dt, target) || speed != 0.0 {
            ctx.request_repaint();
        }
    }

    /// `fold` 為右下角翹起的程度（0 到 1）。
    pub fn paint(&mut self, g: &Painter, r: Rect, fold: f32, face: &Face, p: &Pal) {
        sheet(g, r, self.swing.angle, fold, face, p);
        let Some((old, start)) = &mut self.tear else {
            return;
        };
        let t = start
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs_f32()
            / TEAR_TIME;
        if t >= 1.0 {
            self.tear = None;
            return;
        }
        let mut faded = g.clone();
        faded.multiply_opacity(1.0 - t * t);
        let fall = r.translate(vec2(26.0 * t, 80.0 * t * t));
        let face = Face {
            date: *old,
            off: false,
            lunar: String::new(),
            dots: vec![],
            alert: false,
        };
        sheet(&faded, fall, self.swing.angle + 0.55 * t, 0.0, &face, p);
        g.ctx().request_repaint();
    }
}

/// 畫一張以上緣中點為軸、旋轉 `angle` 的日曆紙。
fn sheet(g: &Painter, r: Rect, angle: f32, fold: f32, face: &Face, p: &Pal) {
    let (w, h) = (r.width(), r.height());
    let (half, radius, strip) = (w / 2.0, h * 0.09, h * 0.25);
    let rot = Rot2::from_angle(angle);
    let at = |x: f32, y: f32| r.center_top() + rot * vec2(x, y);
    let arc = |out: &mut Vec<Pos2>, cx: f32, cy: f32, from: f32| {
        out.extend((0..=5).map(|k| {
            let a = from + FRAC_PI_2 * k as f32 / 5.0;
            at(cx + radius * a.cos(), cy + radius * a.sin())
        }));
    };
    let mut top = vec![];
    arc(&mut top, -half + radius, radius, PI);
    arc(&mut top, half - radius, radius, PI + FRAC_PI_2);
    let cut = fold * h * 0.2;
    let mut paper = top.clone();
    if cut > 0.5 {
        paper.extend([at(half, h - cut), at(half - cut, h)]);
    } else {
        arc(&mut paper, half - radius, h - radius, 0.0);
    }
    arc(&mut paper, -half + radius, h - radius, FRAC_PI_2);
    top.extend([at(half, strip), at(-half, strip)]);

    let shadow = paper.iter().map(|q| *q + vec2(0.0, 2.0)).collect();
    g.add(Shape::convex_polygon(
        shadow,
        Color32::from_black_alpha(if p.dark { 90 } else { 26 }),
        Stroke::NONE,
    ));
    g.add(Shape::convex_polygon(
        paper,
        p.surface,
        Stroke::new(1.0, p.line),
    ));
    g.add(Shape::convex_polygon(
        top,
        if face.off { p.red } else { p.text },
        Stroke::NONE,
    ));
    if cut > 0.5 {
        let flap = vec![
            at(half - cut, h),
            at(half - cut, h - cut),
            at(half, h - cut),
        ];
        g.add(Shape::convex_polygon(
            flap,
            p.selected,
            Stroke::new(1.0, p.line),
        ));
    }

    let text = |s: String, y: f32, font: FontId, color: Color32| {
        let galley = g.layout_no_wrap(s, font, color);
        let c: Vec2 = galley.rect.center().to_vec2();
        g.add(TextShape::new(at(-c.x, y - c.y), galley, color).with_angle(angle));
    };
    let ink = if face.off { p.red } else { p.text };
    // 太小的時候兩行小字會擠在一起，只留星期。
    let lunar = !face.lunar.is_empty() && h >= 80.0;
    let (day_y, week_y, lunar_y) = match (lunar, face.dots.is_empty()) {
        (true, true) => (0.49, 0.74, 0.885),
        (true, false) => (0.455, 0.665, 0.785),
        (false, true) => (0.53, 0.83, 0.0),
        (false, false) => (0.51, 0.77, 0.0),
    };
    let small = theme::regular((h * if lunar { 0.125 } else { 0.145 }).max(9.0));
    let soft = if face.off { p.red } else { p.muted };
    text(
        format!("{}月", face.date.month()),
        strip / 2.0,
        theme::bold((h * 0.15).max(9.0)),
        p.bg,
    );
    text(
        face.date.day().to_string(),
        h * day_y,
        theme::bold(h * if lunar { 0.37 } else { 0.4 }),
        ink,
    );
    text(
        format!("週{}", weekday_name(face.date.weekday())),
        h * week_y,
        small.clone(),
        soft,
    );
    if lunar {
        text(face.lunar.clone(), h * lunar_y, small, soft);
    }
    let n = face.dots.len() as f32;
    for (k, c) in face.dots.iter().enumerate() {
        g.circle_filled(
            at((k as f32 - (n - 1.0) / 2.0) * h * 0.085, h * 0.925),
            h * 0.026,
            *c,
        );
    }
    if face.alert {
        g.circle(at(half - 1.0, 1.0), 4.5, p.red, Stroke::new(1.5, p.surface));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swing_settles_and_stays_bounded() {
        let mut s = Swing {
            angle: 0.0,
            vel: 6.0,
        };
        let mut peak = 0.0_f32;
        let steps = (0..600).take_while(|_| s.step(1.0 / 60.0, 0.0)).count();
        assert!(
            steps > 20 && steps < 240,
            "約 0.3 到 4 秒內停下，實際 {steps} 格"
        );
        assert_eq!((s.angle, s.vel), (0.0, 0.0));
        // 掉到每秒 10 格也不會發散。
        s.vel = 6.0;
        for _ in 0..100 {
            s.step(0.1, 0.0);
            peak = peak.max(s.angle.abs());
        }
        assert!(peak <= MAX_ANGLE && s.angle.abs() < 0.01);
    }

    #[test]
    fn swing_leans_to_target() {
        let mut s = Swing::default();
        while s.step(1.0 / 60.0, 0.09) {}
        assert_eq!(s.angle, 0.09);
    }
}
