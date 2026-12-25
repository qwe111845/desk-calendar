//! Win32 整合：把視窗貼在桌面、單一執行個體、開機啟動。

use crate::layout::Bounds;
use crate::model::{Combo, Hotkey, WindowMode};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, POINT,
    RECT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BLACKNESS, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITORINFO, MonitorFromPoint, MonitorFromWindow, PatBlt, ReleaseDC,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::BOOL;

pub const TITLE: &str = "桌面行事曆";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "DeskCalendar";
/// 登入時自動啟動會帶的參數。
pub const STARTUP: &str = "--startup";
/// 第二個執行個體用來叫醒第一個的訊息。
const WM_WAKE: u32 = WM_APP + 0x51;
/// 安裝或解除安裝前，要求存檔並結束的訊息。
const WM_LEAVE: u32 = WM_APP + 0x52;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static MODE: AtomicU8 = AtomicU8::new(0);
/// 登入後自動啟動、只留工作列時，擋下框架在第一格之後自動顯示視窗。
static HOLD: AtomicBool = AtomicBool::new(false);
/// 使用者從托盤叫出視窗時暫時浮到最前面，失去焦點就沉回桌面。
static RAISED: AtomicBool = AtomicBool::new(false);
/// 正在把被擠下來的視窗補回最上層。
static LIFTING: AtomicBool = AtomicBool::new(false);
static WOKEN: AtomicBool = AtomicBool::new(false);
static LEAVING: AtomicBool = AtomicBool::new(false);
/// 目前登記的快捷鍵（修飾鍵在高 16 位元，0 是沒有），以及登記有沒有成功。
static HOTKEY: AtomicU32 = AtomicU32::new(0);
static HOTKEY_OK: AtomicBool = AtomicBool::new(true);
static CALLED: AtomicBool = AtomicBool::new(false);
/// 按快捷鍵之前正在用的視窗，用完要還給它。
static BEHIND: AtomicIsize = AtomicIsize::new(0);
/// 讓主迴圈醒來處理，視窗收起時也有效。
static NUDGE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn hwnd() -> HWND {
    WINDOW.load(Relaxed) as HWND
}

const KEEP: SET_WINDOW_POS_FLAGS = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;

/// 接管視窗訊息並套用模式。必須在視窗所屬的執行緒呼叫。
pub fn attach(window: isize, mode: WindowMode) {
    WINDOW.store(window, Relaxed);
    // SAFETY: `window` 是 winit 剛建立、屬於本執行緒的有效視窗。
    unsafe {
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Relaxed,
        );
        SetWindowSubclass(hwnd(), Some(subclass), 1, 0);
    }
    MODE.store(mode as u8, Relaxed);
    apply();
}

/// 讓 DX12 畫的視窗保持透明，要在建立視窗之前呼叫。
///
/// DX12 的畫面疊在視窗原本的底圖上，而底圖一開始是不透明的白色；`OpenGL` 會直接畫在底圖上，沒有這個問題。
/// 視窗由 eframe 建立，拿不到「不要底圖」的選項，所以在視窗出現或改變大小時把底圖清成透明。
pub fn clear_backing() {
    // SAFETY: 只掛在本執行緒，`backing` 在程式執行期間都有效；掛不上時只是沒有透明。
    unsafe {
        SetWindowsHookExW(
            WH_CALLWNDPROCRET,
            Some(backing),
            null_mut(),
            GetCurrentThreadId(),
        )
    };
}

unsafe extern "system" fn backing(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: `code` 不是負數時，lParam 保證指向 CWPRETSTRUCT。
        let m = unsafe { &*(l as *const CWPRETSTRUCT) };
        if matches!(m.message, WM_SIZE | WM_SHOWWINDOW) && class_of(m.hwnd) == "Window Class" {
            let mut r = RECT::default();
            // SAFETY: `m.hwnd` 剛處理完訊息，仍然有效；DC 用完就歸還。
            unsafe {
                GetClientRect(m.hwnd, &raw mut r);
                let dc = GetDC(m.hwnd);
                PatBlt(dc, 0, 0, r.right, r.bottom, BLACKNESS);
                ReleaseDC(m.hwnd, dc);
            }
        }
    }
    // SAFETY: 原樣轉交下一個掛勾。
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

/// 視窗類別的名稱；winit 建立的視窗都是 `Window Class`。
fn class_of(h: HWND) -> String {
    let mut name = [0u16; 32];
    // SAFETY: 緩衝區長度正確；視窗已消失時回傳 0。
    let n = unsafe { GetClassNameW(h, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..usize::try_from(n).unwrap_or(0)])
}

/// 視窗要浮在哪裡；和現在一樣就不動作，每格都可以呼叫。
pub fn set_mode(mode: WindowMode) {
    if MODE.swap(mode as u8, Relaxed) != mode as u8 {
        apply();
    }
}

pub fn hold(on: bool) {
    HOLD.store(on, Relaxed);
}

/// 視窗是不是整個看得到：取中心與四角，看最上面的是不是本程式的視窗。
pub fn uncovered() -> bool {
    let Some([l, t, r, b]) = window_bounds() else {
        return false;
    };
    let (dx, dy) = ((r - l) / 6, (b - t) / 6);
    let points = [
        (i32::midpoint(l, r), i32::midpoint(t, b)),
        (l + dx, t + dy),
        (r - dx, t + dy),
        (l + dx, b - dy),
        (r - dx, b - dy),
    ];
    points
        .iter()
        .filter(|(x, y)| on_any_monitor(*x, *y))
        .all(|&(x, y)| {
            let mut owner = 0;
            // SAFETY: 查不到視窗時為 null，`owner` 維持 0。
            unsafe { GetWindowThreadProcessId(WindowFromPoint(POINT { x, y }), &raw mut owner) };
            owner == std::process::id()
        })
}

fn apply() {
    let h = hwnd();
    if h.is_null() {
        return;
    }
    let mode = MODE.load(Relaxed);
    let on_desktop = mode == WindowMode::Desktop as u8;
    RAISED.store(false, Relaxed);
    // SAFETY: `h` 由 `attach` 設定；Progman 查不到時為 null，等同沒有擁有者。
    unsafe {
        // 擁有者設為桌面視窗後，「顯示桌面」(Win+D) 不會把行事曆一起收掉。
        let owner = if mode == WindowMode::Normal as u8 {
            null_mut()
        } else {
            FindWindowW(wide("Progman").as_ptr(), null())
        };
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner as isize);
        let top = mode == WindowMode::Top as u8;
        if !top {
            SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, KEEP);
        }
        let after = match (top, on_desktop) {
            (true, _) => HWND_TOPMOST,
            (_, true) => HWND_BOTTOM,
            _ => HWND_TOP,
        };
        // 不加 SWP_NOOWNERZORDER 會連桌面視窗一起排，置頂就不會生效。
        SetWindowPos(h, after, 0, 0, 0, 0, KEEP | SWP_NOOWNERZORDER);
    }
}

/// 視窗目前在螢幕上的範圍（實體像素）。
pub fn window_bounds() -> Option<Bounds> {
    let mut r = RECT::default();
    // SAFETY: `r` 可寫；視窗無效時回傳 0。
    let ok = unsafe { GetWindowRect(hwnd(), &raw mut r) } != 0;
    ok.then_some([r.left, r.top, r.right, r.bottom])
}

/// 視窗所在螢幕扣掉工作列的範圍。
pub fn work_area_here() -> Bounds {
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `cbSize` 已填；NEAREST 保證回傳有效的螢幕。
    let ok = unsafe {
        GetMonitorInfoW(
            MonitorFromWindow(hwnd(), MONITOR_DEFAULTTONEAREST),
            &raw mut m,
        )
    } != 0;
    if ok {
        [m.rcWork.left, m.rcWork.top, m.rcWork.right, m.rcWork.bottom]
    } else {
        work_area()
    }
}

/// 滑鼠所在螢幕扣掉工作列的範圍。
pub fn work_area_at_pointer() -> Bounds {
    let mut p = POINT::default();
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `p` 與 `m` 可寫且 `cbSize` 已填；NEAREST 保證回傳有效的螢幕。
    let ok = unsafe {
        GetCursorPos(&raw mut p);
        GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &raw mut m) != 0
    };
    if ok {
        [m.rcWork.left, m.rcWork.top, m.rcWork.right, m.rcWork.bottom]
    } else {
        work_area()
    }
}

pub fn move_to(b: Bounds) {
    // SAFETY: `hwnd()` 為本執行緒的視窗。
    unsafe {
        SetWindowPos(
            hwnd(),
            null_mut(),
            b[0],
            b[1],
            b[2] - b[0],
            b[3] - b[1],
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Windows「設定 → 協助工具 → 視覺效果 → 動畫效果」是否開啟。
pub fn animations_on() -> bool {
    let mut on: BOOL = 1;
    // SAFETY: 此參數會寫入一個 BOOL。
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&raw mut on).cast::<c_void>(),
            0,
        )
    };
    on != 0
}

/// 工作列是不是深色；和「應用程式」的深淺是分開的設定，沒有設定時是淺色。
pub fn taskbar_dark() -> bool {
    let (mut light, mut size) = (1u32, size_of::<u32>() as u32);
    // SAFETY: `size` 是 `light` 的位元組長度；讀不到時不會改寫。
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut light).cast(),
            &raw mut size,
        )
    };
    light == 0
}

/// 滑鼠是否在範圍內。
pub fn pointer_in(b: Bounds) -> bool {
    let mut p = POINT::default();
    // SAFETY: `p` 可寫；讀不到時（例如鎖定畫面）當作不在裡面。
    let ok = unsafe { GetCursorPos(&raw mut p) } != 0;
    ok && (b[0]..b[2]).contains(&p.x) && (b[1]..b[3]).contains(&p.y)
}

/// 暫時浮到所有視窗前面並取得焦點。
pub fn raise() {
    let h = hwnd();
    if h.is_null() {
        return;
    }
    RAISED.store(true, Relaxed);
    // SAFETY: 同 `set_mode`。
    unsafe {
        SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        SetForegroundWindow(h);
    }
}

/// 是否有第二個執行個體要求顯示視窗（讀取後清除）。
pub fn take_wake() -> bool {
    WOKEN.swap(false, Relaxed)
}

/// 是否有人要求結束程式。
pub fn leaving() -> bool {
    LEAVING.load(Relaxed)
}

pub fn on_nudge(nudge: impl Fn() + Send + Sync + 'static) {
    // 整個程式只有一個視窗，不會設定第二次。
    let _ = NUDGE.set(Box::new(nudge));
}

fn nudge() {
    if let Some(nudge) = NUDGE.get() {
        nudge();
    }
}

fn leave() {
    LEAVING.store(true, Relaxed);
    nudge();
}

/// 登記在任何程式都能用的快捷鍵；和現在一樣就不動作，每格都可以呼叫。
/// 回傳 `false` 表示這組已經被其他程式用了。
pub fn set_hotkey(k: Hotkey) -> bool {
    let mods = match k.combo {
        Combo::CtrlAlt => MOD_CONTROL | MOD_ALT,
        Combo::CtrlShift => MOD_CONTROL | MOD_SHIFT,
        Combo::AltShift => MOD_ALT | MOD_SHIFT,
    };
    let want = if k.on && k.key.is_ascii_uppercase() {
        mods << 16 | k.key as u32
    } else {
        0
    };
    if !hwnd().is_null() && HOTKEY.swap(want, Relaxed) != want {
        // SAFETY: `hwnd()` 為本執行緒的視窗；沒有登記過時取消會失敗，不影響。
        let ok = unsafe {
            UnregisterHotKey(hwnd(), 1);
            want == 0 || RegisterHotKey(hwnd(), 1, mods | MOD_NOREPEAT, want & 0xffff) != 0
        };
        HOTKEY_OK.store(ok, Relaxed);
    }
    HOTKEY_OK.load(Relaxed)
}

/// 是否按了快捷鍵（讀取後清除）。
pub fn take_hotkey() -> bool {
    CALLED.swap(false, Relaxed)
}

/// 把焦點還給按快捷鍵之前的視窗；它已經關掉時由系統決定。
pub fn give_back() {
    // SAFETY: 視窗代碼失效時兩個函式都只會回傳失敗。
    unsafe {
        let h = BEHIND.swap(0, Relaxed) as HWND;
        if IsWindow(h) != 0 {
            SetForegroundWindow(h);
        }
    }
}

/// 用系統預設的程式打開資料夾或網頁。
pub fn open(target: &str) -> bool {
    // SAFETY: 字串以 0 結尾，在呼叫期間有效；回傳值大於 32 代表成功。
    unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(target).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
            > 32
    }
}

/// 可攜版的資料夾：執行檔旁邊有 `portable.txt` 時，資料放在同一處的 `data`。
pub fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.with_file_name("portable.txt")
        .exists()
        .then(|| exe.with_file_name("data"))
}

fn is_topmost(h: HWND) -> bool {
    // SAFETY: 純查詢，視窗無效時回傳 0。
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

fn is_desktop() -> bool {
    MODE.load(Relaxed) == WindowMode::Desktop as u8
}

unsafe extern "system" fn subclass(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            // SAFETY: 此訊息的 lParam 保證指向可寫的 WINDOWPOS。
            let pos = unsafe { &mut *(l as *mut WINDOWPOS) };
            if HOLD.load(Relaxed) {
                pos.flags &= !SWP_SHOWWINDOW;
            }
            if is_desktop() && !RAISED.load(Relaxed) && pos.flags & SWP_NOZORDER == 0 {
                pos.hwndInsertAfter = HWND_BOTTOM;
            }
        }
        // 點選或叫到前面時，系統會連擁有者（桌面）一起排，置頂就掉了，要補回去。
        WM_WINDOWPOSCHANGED
            if MODE.load(Relaxed) == WindowMode::Top as u8
                && !is_topmost(h)
                && !LIFTING.swap(true, Relaxed) =>
        {
            // SAFETY: `h` 是目前正在處理訊息的視窗；`LIFTING` 擋住補的時候再進來。
            unsafe { SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, KEEP | SWP_NOOWNERZORDER) };
            LIFTING.store(false, Relaxed);
        }
        WM_ACTIVATE
            if w & 0xffff == WA_INACTIVE as usize
                && RAISED.swap(false, Relaxed)
                && is_desktop() =>
        {
            // SAFETY: `h` 是目前正在處理訊息的視窗。
            unsafe { SetWindowPos(h, HWND_BOTTOM, 0, 0, 0, 0, KEEP) };
        }
        WM_WAKE => {
            WOKEN.store(true, Relaxed);
            // SAFETY: 同上；要求重繪讓主迴圈醒來處理。
            unsafe { ShowWindow(h, SW_SHOWNOACTIVATE) };
            raise();
        }
        WM_LEAVE => leave(),
        WM_HOTKEY => {
            // SAFETY: 純查詢，沒有前景視窗時為 null。
            BEHIND.store(unsafe { GetForegroundWindow() } as isize, Relaxed);
            CALLED.store(true, Relaxed);
            nudge();
        }
        // 登出、關機，或安裝程式透過系統要求關閉。
        WM_ENDSESSION if w != 0 => leave(),
        // 檔案總管重啟後桌面視窗是新的，要重新掛上去。
        m if m != 0
            && m == TASKBAR_CREATED.load(Relaxed)
            && MODE.load(Relaxed) != WindowMode::Normal as u8 =>
        {
            apply();
        }
        _ => {}
    }
    // SAFETY: 原樣轉交下一層處理。
    unsafe { DefSubclassProc(h, msg, w, l) }
}

/// 確保只有一個執行個體；已有一個在跑時叫醒它並回傳 `false`。
/// `scope` 區分不同資料夾，測試資料夾可與正式版並存。
pub fn acquire_single_instance(scope: &str) -> bool {
    let name: String = scope
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    // SAFETY: 字串以 0 結尾；mutex 刻意不關閉，由系統在程式結束時釋放。
    unsafe {
        let m = CreateMutexW(null(), 0, wide(&format!("DeskCalendar-{name}")).as_ptr());
        if !m.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(null(), wide(TITLE).as_ptr());
            if !other.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(other, &raw mut pid);
                AllowSetForegroundWindow(pid);
                PostMessageW(other, WM_WAKE, 0, 0);
            }
            return false;
        }
    }
    true
}

/// 結束從這個執行檔啟動的行事曆，並等它存檔離開。回傳原本是否在執行。
pub fn quit_running() -> anyhow::Result<bool> {
    unsafe extern "system" fn collect(h: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` 是下方傳入、列舉期間有效的 Vec。
        unsafe { (*(list as *mut Vec<HWND>)).push(h) };
        1
    }
    let me = std::fs::canonicalize(std::env::current_exe()?)?;
    let mut windows: Vec<HWND> = vec![];
    // SAFETY: 列舉在呼叫期間同步完成。
    unsafe { EnumWindows(Some(collect), &raw mut windows as LPARAM) };
    let mut found = false;
    for h in windows {
        let mut text = [0u16; 32];
        // SAFETY: 緩衝區長度正確；視窗已消失時回傳 0。
        let n = unsafe { GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32) };
        if String::from_utf16_lossy(&text[..usize::try_from(n).unwrap_or(0)]) != TITLE {
            continue;
        }
        // SAFETY: `process` 在用完後關閉；路徑緩衝區長度由 `size` 告知。
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &raw mut pid);
            let process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if process.is_null() {
                continue;
            }
            let mut path = [0u16; 1024];
            let mut size = path.len() as u32;
            let known =
                QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &raw mut size) != 0;
            let same = known
                && std::fs::canonicalize(String::from_utf16_lossy(&path[..size as usize]))
                    .is_ok_and(|p| p == me);
            let gone = !same
                || (PostMessageW(h, WM_LEAVE, 0, 0) != 0
                    && WaitForSingleObject(process, 10_000) == WAIT_OBJECT_0);
            CloseHandle(process);
            anyhow::ensure!(gone, "行事曆沒有在時間內結束");
            found |= same;
        }
    }
    Ok(found)
}

pub fn error_box(text: &str) {
    // SAFETY: 兩個字串都以 0 結尾，在呼叫期間有效。
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide(TITLE).as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// 主螢幕扣掉工作列的範圍（實體像素：左、上、右、下）。
pub fn work_area() -> [i32; 4] {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    // SAFETY: SPI_GETWORKAREA 會寫入一個 RECT。
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut r).cast::<c_void>(), 0) };
    [r.left, r.top, r.right, r.bottom]
}

/// 該點是否落在任何一個螢幕上（外接螢幕拔掉後，舊位置可能不存在）。
pub fn on_any_monitor(x: i32, y: i32) -> bool {
    // SAFETY: 純查詢，沒有指標參數。
    unsafe { !MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL).is_null() }
}

fn autostart_command() -> Option<String> {
    Some(format!(
        "\"{}\" {STARTUP}",
        std::env::current_exe().ok()?.display()
    ))
}

/// 開機啟動是否已設定，而且指向目前這個執行檔。
pub fn autostart_enabled() -> bool {
    let exe = autostart_command().map(|c| c.trim_end_matches(STARTUP).trim_end().to_lowercase());
    autostart_value()
        .zip(exe)
        .is_some_and(|(v, exe)| v.to_lowercase().starts_with(&exe))
}

/// 1.2 以前寫入的指令沒有帶參數，分不出是登入時啟動的，補成現在的寫法。
pub fn refresh_autostart() {
    if autostart_enabled() && autostart_value() != autostart_command() {
        // 補不成只是少了「只留工作列」的功能，不影響使用。
        let _ = set_autostart(true);
    }
}

fn autostart_value() -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    // SAFETY: `size` 是 `buf` 的位元組長度，系統不會寫超過。
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_NAME).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
    (rc == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..len]))
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let (key, name) = (wide(RUN_KEY), wide(RUN_NAME));
    let rc = if on {
        let cmd = wide(&autostart_command().ok_or("找不到執行檔路徑")?);
        // SAFETY: 長度以位元組計，含結尾的 0。
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                cmd.as_ptr().cast(),
                (cmd.len() * 2) as u32,
            )
        }
    } else {
        // SAFETY: 兩個字串都以 0 結尾。
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) }
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("登錄檔寫入失敗（代碼 {rc}）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要真的桌面"]
    fn live_top_mode_floats_above_everything() {
        // SAFETY: 只操作這裡建立、從頭到尾都沒顯示的視窗，用完就關掉。
        unsafe {
            let h = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                50,
                50,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!h.is_null());
            attach(h as isize, WindowMode::Normal);
            let on_top = |mode: WindowMode| {
                MODE.store(mode as u8, Relaxed);
                apply();
                is_topmost(h)
            };
            assert!(on_top(WindowMode::Top), "掛在桌面底下也要能置頂");
            assert!(
                !GetWindow(h, GW_OWNER).is_null(),
                "要掛在桌面底下，按 Win+D 才不會被收掉"
            );
            assert!(!on_top(WindowMode::Desktop));
            assert!(on_top(WindowMode::Top), "從只在桌面上換回來");
            // 叫到前面、點選視窗時，系統會連桌面一起排而取消置頂。
            SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, KEEP);
            assert!(is_topmost(h), "被擠下來要自己補回去");
            assert!(!on_top(WindowMode::Normal));
            WINDOW.store(0, Relaxed);
            DestroyWindow(h);
        }
    }
}
