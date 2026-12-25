//! 工作列上的一小塊：把今天的事項一則一則輪播，滑鼠停上去通知主程式開完整清單。
//!
//! 視窗是工作列的子視窗，會跟著工作列一起自動隱藏、被全螢幕蓋住。這樣做會讓兩邊的輸入佇列相連，
//! 所以放在自己的執行緒，只做短時間的繪圖；量位置要跨行程詢問檔案總管，再分到另一條執行緒。

use crate::layout::{Bounds, ease};
use crate::platform::{self, wide};
use crate::theme;
use egui::Color32;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
    TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_ControlTypePropertyId,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_HOVER, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 96 DPI 時的寬度：想要多寬、最少多寬才放、離鄰居多遠。
const WIDTH: i32 = 184;
const LEAST: i32 = 112;
const GAP: i32 = 4;
/// 選的那一側要放得下這麼久才換回去，免得開關一個程式就跳來跳去。
const SETTLE: Duration = Duration::from_secs(10);
/// 多久量一次工作列的空位。
const MEASURE: Duration = Duration::from_secs(2);
const TURN: Duration = Duration::from_millis(250);
/// 停多久才算懸停；和 Windows 工作列的提示差不多。
const HOVER_MS: u32 = 250;

const CLASS: &str = "DeskCalendarStrip";
const WM_FEED: u32 = WM_APP + 1;
const WM_PLACE: u32 = WM_APP + 2;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_NEXT: usize = 1;
const TIMER_FRAME: usize = 2;

/// 輪播的一則。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub id: String,
    pub title: String,
    pub note: String,
    pub color: Option<Color32>,
    pub todo: bool,
    /// 快開始、已到期或逾期，用紅字。
    pub urgent: bool,
}

/// 主程式要工作列顯示的內容。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Feed {
    pub on: bool,
    /// 偏好放在開始按鈕那一側，否則放在通知區旁邊。
    pub left: bool,
    pub seconds: u8,
    pub animate: bool,
    pub lines: Vec<Line>,
    /// 沒有事項時顯示的。
    pub idle: Line,
}

/// 使用者在工作列上做的事。
#[derive(Clone, Copy, Debug)]
pub enum Signal {
    Open,
    Menu,
    /// 停在上面：這一塊在螢幕上的範圍。
    Peek(Bounds),
}

// ---- 位置 ----

/// 工作列上這一塊的位置（實體像素，相對於螢幕）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Slot {
    bar: isize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    left: bool,
}

/// `from..to` 扣掉被占用的區段後剩下的空位，由左到右。
fn gaps(from: i32, to: i32, taken: &mut [(i32, i32)]) -> Vec<(i32, i32)> {
    taken.sort_unstable();
    let mut out = vec![];
    let mut x = from;
    for &(a, b) in taken.iter() {
        if a.min(to) > x {
            out.push((x, a.min(to)));
        }
        x = x.max(b);
    }
    if to > x {
        out.push((x, to));
    }
    out
}

/// 選一個空位，回傳（x, 寬, 是否在左側）；兩側都太窄就不放。`tray` 是通知區的左緣。
fn choose(
    gaps: &[(i32, i32)],
    tray: i32,
    prefer_left: bool,
    px: impl Fn(i32) -> i32,
) -> Option<(i32, i32, bool)> {
    let room = |g: &(i32, i32)| g.1 - g.0 - 2 * px(GAP);
    let near = gaps.iter().find(|g| g.1 == tray);
    let far = gaps.iter().filter(|g| g.1 < tray).max_by_key(|g| room(g));
    let side = |left: bool| if left { far } else { near }.filter(|g| room(g) >= px(LEAST));
    let left = if side(prefer_left).is_some() {
        prefer_left
    } else {
        !prefer_left
    };
    let g = side(left)?;
    let w = room(g).min(px(WIDTH));
    // 左側貼著開始按鈕那一端，右側貼著通知區，都像是工作列原本的東西。
    Some((g.1 - px(GAP) - w, w, left))
}

/// 因為放不下而改放另一側。
#[derive(Clone, Copy)]
struct Away {
    /// 當時選的是左側。
    want: bool,
    /// 選的那一側從什麼時候起又放得下。
    fits: Option<Instant>,
}

/// 決定這次放在哪一側：改過設定就馬上換；被擠到另一側的，等選的那一側放得下一陣子才換回去。
fn settle<T>(
    away: &mut Option<Away>,
    want: bool,
    now: Instant,
    place: impl Fn(bool) -> Option<(T, bool)>,
) -> Option<T> {
    let (best, left) = place(want)?;
    if left != want {
        *away = Some(Away { want, fits: None });
        return Some(best);
    }
    if let Some(a) = away.as_mut().filter(|a| a.want == want) {
        let since = *a.fits.get_or_insert(now);
        let other = place(!want).filter(|(_, left)| *left != want);
        if let Some((other, _)) = other.filter(|_| now.duration_since(since) < SETTLE) {
            return Some(other);
        }
    }
    *away = None;
    Some(best)
}

struct Probe {
    uia: IUIAutomation,
    all: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}

impl Probe {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: 在本執行緒初始化 COM 之後才建立物件，物件不會離開本執行緒。
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let cache = uia.CreateCacheRequest()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            cache.AddProperty(UIA_ControlTypePropertyId)?;
            Ok(Self {
                all: uia.CreateTrueCondition()?,
                uia,
                cache,
            })
        }
    }

    /// 工作列上每個按鈕的範圍。Windows 11 的按鈕不是視窗，只能用輔助工具的介面問。
    fn buttons(&self, bar: HWND) -> windows::core::Result<Vec<RECT>> {
        let mut out = vec![];
        // SAFETY: 工作列消失時這些呼叫會回傳錯誤。
        unsafe {
            let root = self
                .uia
                .ElementFromHandle(windows::Win32::Foundation::HWND(bar))?;
            let list = root.FindAllBuildCache(TreeScope_Descendants, &self.all, &self.cache)?;
            for k in 0..list.Length()? {
                let e = list.GetElement(k)?;
                if e.CachedControlType()? == UIA_ButtonControlTypeId {
                    let r = e.CachedBoundingRectangle()?;
                    out.push(RECT {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    });
                }
            }
        }
        Ok(out)
    }
}

fn rect_of(h: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: `r` 可寫；視窗無效時維持 0。
    unsafe { GetWindowRect(h, &raw mut r) };
    r
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    // SAFETY: 緩衝區長度正確。
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..usize::try_from(n).unwrap_or(0)])
}

/// 主螢幕工作列目前的空位。
struct Room {
    bar: isize,
    rect: RECT,
    dpi: i32,
    gaps: Vec<(i32, i32)>,
    tray: i32,
}

impl Room {
    fn place(&self, prefer_left: bool) -> Option<Slot> {
        let (x, w, left) = choose(&self.gaps, self.tray, prefer_left, |v| v * self.dpi / 96)?;
        Some(Slot {
            bar: self.bar,
            x,
            y: self.rect.top,
            w,
            h: self.rect.bottom - self.rect.top,
            left,
        })
    }
}

fn measure(probe: &Probe) -> Option<Room> {
    // SAFETY: 純查詢，找不到時為 null。
    let bar = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) };
    if bar.is_null() {
        return None;
    }
    let b = rect_of(bar);
    // SAFETY: 同上。
    let dpi = unsafe { GetDpiForWindow(bar) } as i32;
    // 直立的工作列太窄，放不下文字。
    if b.right - b.left < b.bottom - b.top || dpi == 0 {
        return None;
    }
    let mut taken = vec![];
    let mut tray = b.right;
    let mut child = null_mut();
    loop {
        // SAFETY: 逐一走訪子視窗，找不到下一個時為 null。
        child = unsafe { FindWindowExW(bar, child, null(), null()) };
        if child.is_null() {
            break;
        }
        let (class, r) = (class_of(child), rect_of(child));
        // SAFETY: 純查詢。
        let shown = unsafe { IsWindowVisible(child) } != 0 && r.right > r.left && r.bottom > r.top;
        match class.as_str() {
            // 自己這一格和包住所有按鈕的外框不算占用；其他程式放上來的小工具要避開。
            CLASS | "ReBarWindow32" => {}
            "TrayNotifyWnd" => {
                tray = r.left;
                taken.push((r.left, b.right));
            }
            _ if shown && r.right - r.left < (b.right - b.left) / 2 => {
                taken.push((r.left, r.right));
            }
            _ => {}
        }
    }
    let buttons = probe.buttons(bar).ok().filter(|v| !v.is_empty())?;
    taken.extend(
        buttons
            .iter()
            .filter(|r| r.right > r.left)
            .map(|r| (r.left, r.right)),
    );
    Some(Room {
        bar: bar as isize,
        rect: b,
        dpi,
        gaps: gaps(b.left, b.right, &mut taken),
        tray,
    })
}

// ---- 輪播 ----

#[derive(Default)]
struct Reel {
    lines: Vec<Line>,
    at: usize,
}

impl Reel {
    fn now(&self) -> Option<&Line> {
        self.lines.get(self.at)
    }

    /// 換成新的內容；留在同一則，除非有事項剛變成緊急。
    fn set(&mut self, lines: Vec<Line>) {
        let was = |l: &Line| self.lines.iter().any(|o| o.id == l.id && o.urgent);
        let rush = if self.lines.is_empty() {
            None
        } else {
            lines.iter().position(|l| l.urgent && !was(l))
        };
        let same = self
            .now()
            .and_then(|n| lines.iter().position(|l| l.id == n.id));
        self.at = rush
            .or(same)
            .unwrap_or(if self.at < lines.len() { self.at } else { 0 });
        self.lines = lines;
    }

    fn turn(&mut self, by: isize) {
        if !self.lines.is_empty() {
            self.at = (self.at as isize + by).rem_euclid(self.lines.len() as isize) as usize;
        }
    }

    fn count(&self) -> String {
        if self.lines.len() < 2 {
            String::new()
        } else {
            format!("{}/{}", self.at + 1, self.lines.len())
        }
    }
}

// ---- 繪圖 ----

/// 可以用 GDI 寫字的 32 位元點陣圖，由上到下。
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    len: usize,
}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        // SAFETY: `info` 描述完整；失敗時釋放已建立的物件。
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let bitmap = CreateDIBSection(
                dc,
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Self {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                len: (w * h) as usize,
            })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: `bits` 指向 `len` 個像素，與 `self` 同生命週期；先等 GDI 畫完。
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.len)
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: 三個物件都由 `new` 建立，只釋放一次。
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// 已預乘透明度的畫面（紅、綠、藍、不透明度，0 到 1）。
#[derive(Clone)]
struct Canvas {
    w: i32,
    h: i32,
    px: Vec<[f32; 4]>,
}

type Ink = ([f32; 3], f32);
/// 文字放大幾倍寫再縮回來。
const FINE: i32 = 4;

fn ink(c: Color32, alpha: f32) -> Ink {
    ([c.r(), c.g(), c.b()].map(|v| f32::from(v) / 255.0), alpha)
}

/// 文字靠哪一邊。
#[derive(Clone, Copy)]
enum Flush {
    Left,
    Right,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self {
            w,
            h,
            px: vec![[0.0; 4]; (w * h).max(0) as usize],
        }
    }

    fn put(&mut self, x: i32, y: i32, (c, a): Ink, cover: f32) {
        let a = a * cover;
        if a <= 0.0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let p = &mut self.px[(y * self.w + x) as usize];
        for k in 0..3 {
            p[k] = c[k] * a + p[k] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    }

    /// 疊上另一張，往下移 `dy`，淡化成 `alpha`。
    fn lay(&mut self, top: &Canvas, dy: i32, alpha: f32) {
        for y in 0..self.h.min(top.h) {
            for x in 0..self.w.min(top.w) {
                let t = top.px[(y * top.w + x) as usize];
                if t[3] > 0.0 {
                    let c = [t[0], t[1], t[2]].map(|v| v / t[3]);
                    self.put(x, y + dy, (c, t[3]), alpha);
                }
            }
        }
    }

    /// 圓角方塊；`line` 有值時只畫這麼粗的框。範圍為左、上、右、下。
    fn block(&mut self, r: [f32; 4], radius: f32, line: Option<f32>, c: Ink) {
        let half = [(r[2] - r[0]) / 2.0, (r[3] - r[1]) / 2.0];
        for y in r[1].floor() as i32..=r[3].ceil() as i32 {
            for x in r[0].floor() as i32..=r[2].ceil() as i32 {
                let q = [
                    (x as f32 + 0.5 - r[0] - half[0]).abs() - half[0] + radius,
                    (y as f32 + 0.5 - r[1] - half[1]).abs() - half[1] + radius,
                ];
                let d = q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - radius;
                let d = line.map_or(d, |w| (d + w / 2.0).abs() - w / 2.0);
                self.put(x, y, c, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    /// 單行文字，垂直置中，太長以「…」截斷。回傳文字寬度。
    fn text(&mut self, s: &str, r: [i32; 4], size: i32, side: Flush, c: Ink) -> i32 {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        // 直接寫小字會被對齊到像素格，筆畫多的字會糊在一起；放大寫再縮回來就分得開。
        let (bw, bh) = (w * FINE, h * FINE);
        let Some(mut dib) = (w > 0 && h > 0 && !s.is_empty())
            .then(|| Dib::new(bw, bh))
            .flatten()
        else {
            return 0;
        };
        let mut chars: Vec<u16> = s.encode_utf16().collect();
        let mut area = RECT {
            left: 0,
            top: 0,
            right: bw,
            bottom: bh,
        };
        let mut need = RECT::default();
        // SAFETY: 字串長度明確傳入；沒有 DT_MODIFYSTRING，系統不會改寫。字型用完即釋放。
        unsafe {
            let font = CreateFontW(
                -size * FINE,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(ANTIALIASED_QUALITY),
                u32::from(DEFAULT_PITCH),
                wide("Microsoft JhengHei UI").as_ptr(),
            );
            let old = SelectObject(dib.dc, font);
            SetTextColor(dib.dc, 0x00FF_FFFF);
            SetBkMode(dib.dc, TRANSPARENT as i32);
            let n = chars.len() as i32;
            DrawTextW(
                dib.dc,
                chars.as_mut_ptr(),
                n,
                &raw mut need,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            let align = match side {
                Flush::Left => DT_LEFT,
                Flush::Right => DT_RIGHT,
            };
            let how = align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
            DrawTextW(dib.dc, chars.as_mut_ptr(), n, &raw mut area, how);
            SelectObject(dib.dc, old);
            DeleteObject(font);
        }
        // 黑底白字的亮度就是筆畫的覆蓋程度；縮小後筆畫會變淡，稍微加重。
        let mut sum = vec![0; (w * h) as usize];
        for (k, v) in dib.pixels().iter().enumerate() {
            let (x, y) = (k as i32 % bw / FINE, k as i32 / bw / FINE);
            sum[(y * w + x) as usize] += v >> 8 & 0xff;
        }
        for (k, v) in sum.iter().enumerate().filter(|(_, v)| **v > 0) {
            let cover = (*v as f32 / (255 * FINE * FINE) as f32).powf(0.75);
            self.put(r[0] + k as i32 % w, r[1] + k as i32 / w, c, cover);
        }
        (need.right + FINE - 1).min(bw) / FINE
    }

    /// 轉成 `UpdateLayeredWindow` 要的格式。全透明的地方收不到滑鼠，所以至少留一點點。
    fn write(&self, out: &mut [u32]) {
        for (o, p) in out.iter_mut().zip(&self.px) {
            let [r, g, b, a] = p.map(|v| (v * 255.0).round() as u32);
            *o = a.max(1) << 24 | r << 16 | g << 8 | b;
        }
    }
}

/// 畫一則；`dark` 是工作列的深淺，和程式本身的主題無關。
fn draw(l: &Line, count: &str, w: i32, h: i32, dpi: i32, dark: bool) -> Canvas {
    let px = |v: f32| v * dpi as f32 / 96.0;
    let at = |v: f32| px(v).round() as i32;
    let mut g = Canvas::new(w, h);
    let base = if dark { Color32::WHITE } else { Color32::BLACK };
    let (text, muted) = if dark {
        (ink(base, 0.96), ink(base, 0.72))
    } else {
        (ink(base, 0.9), ink(base, 0.62))
    };
    let red = ink(
        if dark {
            theme::DARK.red
        } else {
            theme::LIGHT.red
        },
        1.0,
    );
    // 和工作列的時鐘一樣兩行；矮的工作列只放得下一行。
    let two = h >= at(40.0);
    let (row, big, size) = (at(16.0), at(13.0), at(12.0));
    let top = if two { h / 2 - row } else { (h - row) / 2 };
    // 標籤色是配合淺底選的，在深色工作列上要亮一點才看得清楚。
    let mark = l.color.map_or(muted, |c| {
        ink(if dark { theme::mix(c, base, 0.4) } else { c }, 1.0)
    });
    if l.todo {
        let y = top as f32 + px(2.5);
        g.block(
            [px(8.0), y, px(19.0), y + px(11.0)],
            px(2.5),
            Some(px(1.4)),
            mark,
        );
    } else {
        let bottom = top + if two { 2 * row } else { row };
        g.block(
            [
                px(9.0),
                top as f32 + px(2.0),
                px(12.0),
                bottom as f32 - px(2.0),
            ],
            px(1.5),
            None,
            mark,
        );
    }
    let (x, end) = (at(if l.todo { 25.0 } else { 19.0 }), w - at(8.0));
    if two {
        g.text(&l.title, [x, top, end, top + row], big, Flush::Left, text);
        let used = g.text(
            count,
            [x, top + row, end, top + 2 * row],
            size,
            Flush::Right,
            muted,
        );
        let stop = if used > 0 { end - used - at(8.0) } else { end };
        g.text(
            &l.note,
            [x, top + row, stop, top + 2 * row],
            size,
            Flush::Left,
            if l.urgent { red } else { muted },
        );
    } else {
        g.text(
            &l.title,
            [x, top, end, top + row],
            big,
            Flush::Left,
            if l.urgent { red } else { text },
        );
    }
    g
}

// ---- 執行緒 ----

struct Shared {
    feed: Mutex<Feed>,
    slot: Mutex<Option<Slot>>,
    /// 收訊息用的隱藏視窗。
    host: AtomicIsize,
    crowded: AtomicBool,
    swapped: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // 內容都是整個換掉的，對方中途失敗也不會留下一半的資料。
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn post(&self, msg: u32) {
        let h = self.host.load(Relaxed);
        if h != 0 {
            // SAFETY: 視窗已不在時只會回傳失敗。
            unsafe { PostMessageW(h as HWND, msg, 0, 0) };
        }
    }
}

pub struct Taskbar {
    shared: Arc<Shared>,
    signal: Option<Box<dyn Fn(Signal) + Send>>,
    poke: Option<Sender<()>>,
}

impl Taskbar {
    pub fn new(signal: impl Fn(Signal) + Send + 'static) -> Self {
        let shared = Shared {
            feed: Mutex::default(),
            slot: Mutex::default(),
            host: AtomicIsize::new(0),
            crowded: AtomicBool::new(false),
            swapped: AtomicBool::new(false),
        };
        Self {
            shared: Arc::new(shared),
            signal: Some(Box::new(signal)),
            poke: None,
        }
    }

    /// 更新內容；第一次要顯示時才啟動執行緒。
    pub fn show(&mut self, feed: Feed) {
        let moved = {
            let mut now = lock(&self.shared.feed);
            if *now == feed {
                return;
            }
            let moved = (now.on, now.left) != (feed.on, feed.left);
            *now = feed;
            moved
        };
        if self.poke.is_none() && lock(&self.shared.feed).on {
            let (tx, rx) = channel();
            self.poke = Some(tx);
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || watch(&shared, &rx));
            if let Some(signal) = self.signal.take() {
                let shared = Arc::clone(&self.shared);
                std::thread::spawn(move || run(shared, signal));
            }
        }
        if let Some(p) = self.poke.as_ref().filter(|_| moved) {
            // 量測執行緒若因無法使用輔助介面而結束，就維持不顯示。
            let _ = p.send(());
        }
        self.shared.post(WM_FEED);
    }

    /// 工作列目前沒有足夠的空位。
    pub fn crowded(&self) -> bool {
        self.shared.crowded.load(Relaxed)
    }

    /// 選的那一側放不下，目前放在另一側。
    pub fn swapped(&self) -> bool {
        self.shared.swapped.load(Relaxed)
    }
}

/// 定時量空位。檔案總管沒有回應時只會卡住這條執行緒。
fn watch(shared: &Shared, poke: &Receiver<()>) {
    let Ok(probe) = Probe::new() else {
        shared.crowded.store(true, Relaxed);
        return;
    };
    let mut away = None;
    loop {
        let (on, left) = {
            let f = lock(&shared.feed);
            (f.on, f.left)
        };
        let slot = if on { measure(&probe) } else { None }.and_then(|room| {
            settle(&mut away, left, Instant::now(), |side| {
                room.place(side).map(|s| (s, s.left))
            })
        });
        shared.crowded.store(on && slot.is_none(), Relaxed);
        shared
            .swapped
            .store(slot.is_some_and(|s| s.left != left), Relaxed);
        *lock(&shared.slot) = slot;
        shared.post(WM_PLACE);
        let more = if on {
            poke.recv_timeout(MEASURE)
        } else {
            poke.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if more == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        // 點工作列上的這一塊不搶走目前視窗的焦點。
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        // SAFETY: 其餘照系統預設處理。
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

struct Strip {
    shared: Arc<Shared>,
    signal: Box<dyn Fn(Signal) + Send>,
    host: HWND,
    window: HWND,
    slot: Option<Slot>,
    dpi: i32,
    dark: bool,
    feed: Feed,
    reel: Reel,
    face: Option<Canvas>,
    /// 換下去的那一張、開始時間與方向。
    old: Option<(Canvas, Instant, i32)>,
    hot: bool,
}

/// 滑鼠與計時器的訊息都是「投遞」的，會在這個迴圈收到，不必在視窗程序裡共用狀態。
fn run(shared: Arc<Shared>, signal: Box<dyn Fn(Signal) + Send>) {
    let class = wide(CLASS);
    let info = WNDCLASSW {
        lpfnWndProc: Some(proc),
        lpszClassName: class.as_ptr(),
        // SAFETY: 系統內建的游標。
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        ..Default::default()
    };
    // SAFETY: 類別名稱在登記期間有效；隱藏視窗只用來收訊息。
    let host = unsafe {
        RegisterClassW(&raw const info);
        CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    if host.is_null() {
        return;
    }
    let mut s = Strip {
        shared,
        signal,
        host,
        window: null_mut(),
        slot: None,
        dpi: 96,
        dark: true,
        feed: Feed::default(),
        reel: Reel::default(),
        face: None,
        old: None,
        hot: false,
    };
    s.shared.host.store(host as isize, Relaxed);
    s.take_feed();
    s.place();
    let mut m = MSG::default();
    // SAFETY: 標準訊息迴圈。
    while unsafe { GetMessageW(&raw mut m, null_mut(), 0, 0) } > 0 {
        s.handle(&m);
        // SAFETY: `m` 剛由系統填好。
        unsafe { DispatchMessageW(&raw const m) };
    }
}

impl Strip {
    fn handle(&mut self, m: &MSG) {
        match m.message {
            WM_FEED => self.take_feed(),
            WM_PLACE => self.place(),
            WM_TIMER if m.wParam == TIMER_NEXT && !self.hot => self.turn(1),
            WM_TIMER if m.wParam == TIMER_FRAME => self.paint(),
            WM_MOUSEMOVE if m.hwnd == self.window && !self.hot => {
                self.hot = true;
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_HOVER,
                    hwndTrack: self.window,
                    dwHoverTime: HOVER_MS,
                };
                // SAFETY: `t` 已填好；視窗屬於本執行緒。
                unsafe { TrackMouseEvent(&raw mut t) };
                self.paint();
            }
            WM_MOUSEHOVER => {
                let r = rect_of(self.window);
                (self.signal)(Signal::Peek([r.left, r.top, r.right, r.bottom]));
            }
            WM_MOUSELEAVE => {
                self.hot = false;
                self.restart();
                self.paint();
            }
            WM_MOUSEWHEEL => self.turn(if (m.wParam >> 16) as u16 as i16 > 0 {
                -1
            } else {
                1
            }),
            WM_LBUTTONUP if m.hwnd == self.window => (self.signal)(Signal::Open),
            WM_RBUTTONUP if m.hwnd == self.window => (self.signal)(Signal::Menu),
            _ => {}
        }
    }

    fn take_feed(&mut self) {
        let feed = lock(&self.shared.feed).clone();
        let before = self.reel.now().map(|l| l.id.clone());
        self.reel.set(feed.lines.clone());
        let pace = feed.seconds != self.feed.seconds || feed.lines.len() != self.feed.lines.len();
        self.feed = feed;
        if pace {
            self.restart();
        }
        self.change(i32::from(before != self.reel.now().map(|l| l.id.clone())));
    }

    /// 重新計時，剛看完或剛換過的不會馬上又換掉。
    fn restart(&self) {
        // SAFETY: 計時器屬於本執行緒的隱藏視窗，同編號會直接取代。
        unsafe {
            if self.feed.lines.len() > 1 {
                SetTimer(
                    self.host,
                    TIMER_NEXT,
                    u32::from(self.feed.seconds.max(2)) * 1000,
                    None,
                );
            } else {
                KillTimer(self.host, TIMER_NEXT);
            }
        }
    }

    fn turn(&mut self, by: isize) {
        if self.reel.lines.len() > 1 {
            self.reel.turn(by);
            self.restart();
            self.change(by.signum() as i32);
        }
    }

    /// 重畫目前這一則；`way` 不為 0 時由下往上（1）或由上往下（-1）換過去。
    fn change(&mut self, way: i32) {
        let Some(s) = self.slot else { return };
        let line = self.reel.now().unwrap_or(&self.feed.idle);
        let next = draw(line, &self.reel.count(), s.w, s.h, self.dpi, self.dark);
        let title = wide(&format!("行事曆　{}　{}", line.title, line.note));
        // SAFETY: 給螢幕閱讀器用的名稱；字串以 0 結尾。
        unsafe { SetWindowTextW(self.window, title.as_ptr()) };
        let last = self.face.replace(next);
        if way == 0 {
            // 只是更新文字時不打斷正在播的換頁。
        } else if let Some(last) = last.filter(|_| self.feed.animate) {
            self.old = Some((last, Instant::now(), way));
            // SAFETY: 同 `restart`。
            unsafe { SetTimer(self.host, TIMER_FRAME, USER_TIMER_MINIMUM, None) };
        }
        self.paint();
    }

    fn place(&mut self) {
        let slot = *lock(&self.shared.slot);
        // SAFETY: 視窗屬於本執行緒；檔案總管重啟時子視窗會一起消失，重新建立即可。
        unsafe {
            let gone = self.window.is_null() || IsWindow(self.window) == 0;
            let moved = slot.is_some_and(|s| self.slot.is_none_or(|o| o.bar != s.bar));
            if !gone && (slot.is_none() || moved) {
                DestroyWindow(self.window);
            }
            if gone || slot.is_none() || moved {
                self.window = null_mut();
                self.hot = false;
            }
            let Some(s) = slot else {
                self.slot = None;
                self.old = None;
                return;
            };
            let bar = s.bar as HWND;
            if self.window.is_null() {
                let class = wide(CLASS);
                let style = WS_EX_LAYERED | WS_EX_NOACTIVATE;
                self.window = CreateWindowExW(
                    style,
                    class.as_ptr(),
                    null(),
                    WS_CHILD,
                    0,
                    0,
                    s.w,
                    s.h,
                    bar,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if self.window.is_null() {
                    self.slot = None;
                    return;
                }
                self.slot = None;
            }
            let look = (GetDpiForWindow(bar) as i32, platform::taskbar_dark());
            let same = self.slot == slot && look == (self.dpi, self.dark);
            self.slot = slot;
            (self.dpi, self.dark) = look;
            let r = rect_of(bar);
            // 每次都放回最上面：工作列的內容重建後會蓋住先放上去的視窗。
            SetWindowPos(
                self.window,
                HWND_TOP,
                s.x - r.left,
                s.y - r.top,
                s.w,
                s.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if !same {
                self.old = None;
                self.face = None;
                self.change(0);
            }
        }
    }

    fn paint(&mut self) {
        let (Some(s), Some(face)) = (self.slot, &self.face) else {
            return;
        };
        let mut g = Canvas::new(s.w, s.h);
        if self.hot {
            // 和工作列按鈕滑過時一樣的淡底。
            let pad = 4.0 * self.dpi as f32 / 96.0;
            let c = if self.dark {
                ink(Color32::WHITE, 0.08)
            } else {
                ink(Color32::WHITE, 0.7)
            };
            g.block([0.0, pad, s.w as f32, s.h as f32 - pad], pad, None, c);
        }
        let t = self.old.as_ref().map_or(1.0, |(_, at, _)| {
            (at.elapsed().as_secs_f32() / TURN.as_secs_f32()).min(1.0)
        });
        if t >= 1.0 {
            if self.old.take().is_some() {
                // SAFETY: 同 `restart`。
                unsafe { KillTimer(self.host, TIMER_FRAME) };
            }
            g.lay(face, 0, 1.0);
        } else if let Some((old, _, way)) = &self.old {
            let k = ease(t);
            let step = s.h as f32 / 3.0 * *way as f32;
            g.lay(old, (-step * k).round() as i32, 1.0 - k);
            g.lay(face, (step * (1.0 - k)).round() as i32, k);
        }
        let Some(mut dib) = Dib::new(s.w, s.h) else {
            return;
        };
        g.write(dib.pixels());
        let (size, from) = (SIZE { cx: s.w, cy: s.h }, POINT::default());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: 位置不變所以傳 null；點陣圖與 `size` 一樣大。
        unsafe {
            UpdateLayeredWindow(
                self.window,
                null_mut(),
                null(),
                &raw const size,
                dib.dc,
                &raw const from,
                0,
                &raw const blend,
                ULW_ALPHA,
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: i32) -> i32 {
        v
    }

    #[test]
    fn free_space_between_buttons() {
        let mut taken = [(430, 475), (6, 158), (477, 697), (690, 900), (1663, 1920)];
        assert_eq!(
            gaps(0, 1920, &mut taken),
            [(0, 6), (158, 430), (475, 477), (900, 1663)]
        );
        assert_eq!(gaps(0, 100, &mut [(-20, 40), (90, 300)]), [(40, 90)]);
        assert_eq!(gaps(0, 100, &mut []), [(0, 100)]);
    }

    #[test]
    fn picks_a_side_that_fits() {
        // 通知區旁有位置就靠著它；太寬時只用需要的寬度。
        assert_eq!(
            choose(&[(158, 430), (900, 1663)], 1663, false, px),
            Some((1475, 184, false))
        );
        assert_eq!(
            choose(&[(158, 430), (900, 1663)], 1663, true, px),
            Some((242, 184, true))
        );
        // 窄一點就縮小，再窄就換另一側，都不行就不放。
        assert_eq!(
            choose(&[(158, 430), (1491, 1663)], 1663, false, px),
            Some((1495, 164, false))
        );
        assert_eq!(
            choose(&[(158, 430), (1600, 1663)], 1663, false, px),
            Some((242, 184, true))
        );
        assert_eq!(choose(&[(158, 200), (1600, 1663)], 1663, false, px), None);
        assert_eq!(choose(&[], 1663, false, px), None);
    }

    /// 依序量每一次：第幾秒、選左側、左右兩側放不放得下；回傳每次放在哪一側。
    fn sides(steps: &[(u64, bool, bool, bool)]) -> Vec<Option<bool>> {
        let start = Instant::now();
        let mut away = None;
        let step = |&(at, want, left, right): &(u64, bool, bool, bool)| {
            let mut gaps = vec![];
            if left {
                gaps.push((158, 158 + LEAST + 2 * GAP));
            }
            if right {
                gaps.push((1663 - LEAST - 2 * GAP, 1663));
            }
            settle(&mut away, want, start + Duration::from_secs(at), |side| {
                choose(&gaps, 1663, side, px).map(|(_, _, l)| (l, l))
            })
        };
        steps.iter().map(step).collect()
    }

    #[test]
    fn changing_the_setting_moves_it_at_once() {
        // 兩側都剛好放得下，沒有多出來的空位。
        let steps = [
            (0, false, true, true),
            (0, true, true, true),
            (0, false, true, true),
            (0, true, true, true),
        ];
        assert_eq!(
            sides(&steps),
            [Some(false), Some(true), Some(false), Some(true)]
        );
        // 被擠到另一側時改了設定再改回來，也是馬上換。
        let steps = [
            (0, false, true, false),
            (2, true, true, true),
            (2, false, true, true),
        ];
        assert_eq!(sides(&steps), [Some(true), Some(true), Some(false)]);
    }

    #[test]
    fn returns_once_the_chosen_side_has_settled() {
        let steps = [
            (0, false, true, true),
            // 右邊放不下，換到左邊。
            (2, false, true, false),
            // 又放得下了，先不急著換；中間又被佔走就重新計時。
            (4, false, true, true),
            (8, false, true, false),
            (10, false, true, true),
            (18, false, true, true),
            (20, false, true, true),
            (22, false, true, true),
        ];
        let (l, r) = (Some(true), Some(false));
        assert_eq!(sides(&steps), [r, l, l, l, l, l, r, r]);
        // 等的時候連左邊也沒了，就直接回右邊；兩邊都沒有就不放。
        assert_eq!(
            sides(&[
                (0, false, true, false),
                (2, false, false, true),
                (4, false, false, false)
            ]),
            [l, r, None]
        );
    }
    fn line(id: &str, urgent: bool) -> Line {
        Line {
            id: id.into(),
            title: id.into(),
            urgent,
            ..Default::default()
        }
    }

    #[test]
    fn reel_keeps_its_place_and_jumps_to_urgent() {
        let mut r = Reel::default();
        r.turn(1);
        assert_eq!((r.now(), r.count().as_str()), (None, ""));
        r.set(vec![line("a", true), line("b", false), line("c", false)]);
        assert_eq!(r.count(), "1/3");
        r.turn(-1);
        assert_eq!(r.now().unwrap().id, "c");
        r.turn(1);
        r.turn(1);
        // 前面的做完了，仍停在同一則。
        r.set(vec![line("b", false), line("c", false)]);
        assert_eq!((r.now().unwrap().id.as_str(), r.at), ("b", 0));
        r.set(vec![line("b", false), line("c", true)]);
        assert_eq!(r.now().unwrap().id, "c");
        // 已經知道它緊急，不會一直跳回去。
        r.turn(1);
        r.set(vec![line("b", false), line("c", true)]);
        assert_eq!(r.now().unwrap().id, "b");
        r.set(vec![line("x", false)]);
        assert_eq!(
            (r.now().unwrap().id.as_str(), r.count().as_str()),
            ("x", "")
        );
    }

    #[test]
    #[ignore = "需要真的工作列"]
    fn live_taskbar_has_a_place() {
        let probe = Probe::new().unwrap();
        // SAFETY: 純查詢。
        let bar = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) };
        let at = Instant::now();
        let buttons = probe.buttons(bar).unwrap();
        println!("{} 個按鈕，{:?}", buttons.len(), at.elapsed());
        for left in [false, true] {
            let Some(s) = measure(&probe).and_then(|r| r.place(left)) else {
                continue;
            };
            println!("{s:?}");
            assert!(
                buttons
                    .iter()
                    .all(|r| r.right <= s.x || r.left >= s.x + s.w),
                "蓋到按鈕"
            );
        }
        let class = wide(CLASS);
        let info = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        // SAFETY: 建立後立刻關閉。
        unsafe {
            RegisterClassW(&raw const info);
            let ex = WS_EX_LAYERED | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(
                ex,
                class.as_ptr(),
                null(),
                WS_CHILD,
                0,
                0,
                9,
                9,
                bar,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(
                !h.is_null(),
                "資訊清單要宣告支援 Windows 10，否則放不進工作列"
            );
            DestroyWindow(h);
        }
    }

    #[test]
    fn drawing_stays_inside_and_truncates() {
        let long = Line {
            title: "很長的標題".repeat(20),
            note: "14:30–15:30　三樓會議室".repeat(5),
            todo: true,
            ..Default::default()
        };
        for (w, h, dpi, dark) in [
            (184, 48, 96, true),
            (112, 48, 96, false),
            (276, 72, 144, true),
            (184, 30, 96, true),
        ] {
            let g = draw(&long, "2/12", w, h, dpi, dark);
            let edge = 7 * dpi / 96;
            let inked = |x: i32, y: i32| g.px[(y * w + x) as usize][3] > 0.02;
            let any = |xs: std::ops::Range<i32>| {
                xs.flat_map(|x| (0..h).map(move |y| (x, y)))
                    .any(|(x, y)| inked(x, y))
            };
            assert!(any(w / 2..w - edge), "{w}x{h} 沒有畫出文字");
            assert!(!any(w - edge..w) && !any(0..edge), "{w}x{h} 畫到邊界外");
        }
        let mut out = vec![0; 184 * 48];
        draw(&line("a", false), "", 184, 48, 96, true).write(&mut out);
        // 預乘格式：任何顏色都不能大於不透明度，而且每一點都收得到滑鼠。
        assert!(
            out.iter()
                .all(|v| v >> 24 > 0 && [v >> 16, v >> 8, *v].iter().all(|c| c & 0xff <= v >> 24))
        );
    }
}
