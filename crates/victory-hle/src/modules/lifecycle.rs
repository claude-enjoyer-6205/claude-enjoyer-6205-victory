//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first constrains it (its
//! constrained-change routines run), then suspends it (its suspend routines
//! run, and it has a second to save) and then ends the process. Closing the
//! title's window does the same here; a new launch then starts `victory`
//! again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

/// A suspend routine (`quiesced`) or a constrained-change routine
/// (`constrained`): both take a flag and the title's context.
type Routine = extern "system" fn(flag: u8, context: *mut c_void);

/// Registration id, routine and context.
type Registration = (usize, Routine, usize);

/// Each suspend routine.
static ROUTINES: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// Each constrained-change routine.
static CONSTRAINED: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

fn routines() -> MutexGuard<'static, Vec<Registration>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

fn constrained() -> MutexGuard<'static, Vec<Registration>> {
    CONSTRAINED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

/// Adds `routine` to `list` and writes its registration id.
fn register(
    mut list: MutexGuard<'static, Vec<Registration>>,
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    list.push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(routines(), routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The host's own version never calls the routine (a desktop app is never
/// constrained), so a title waiting for it would never suspend.
pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(constrained(), routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    constrained().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("victory.wndproc");

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        top_level().push(hwnd as usize);
    }
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        top_level().push(hwnd as usize);
    }
    hwnd
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches). `VICTORY_WINDOW_MAX=WIDTHxHEIGHT` applies a smaller
/// limit without changing the title's render targets.
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let limit = window_limit();
    let fitted = fit_with_limit(&area, width, height, limit);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    tracing::info!(width, height, to = ?fitted, ?limit, "title window fitted to the screen");
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

fn parse_window_limit(value: &str) -> Option<(i32, i32)> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let (width, height) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn window_limit() -> Option<(i32, i32)> {
    static LIMIT: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let value = std::env::var_os("VICTORY_WINDOW_MAX")?;
        let parsed = value.to_str().and_then(parse_window_limit);
        if parsed.is_none() {
            tracing::warn!(
                ?value,
                "ignoring invalid VICTORY_WINDOW_MAX; expected positive WIDTHxHEIGHT"
            );
        }
        parsed
    })
}

fn fit_with_limit(
    area: &RECT,
    width: i32,
    height: i32,
    limit: Option<(i32, i32)>,
) -> (i32, i32) {
    let Some((max_width, max_height)) = limit else {
        return fit_into(area, width, height);
    };
    let bounded = RECT {
        left: 0,
        top: 0,
        right: (area.right - area.left).min(max_width),
        bottom: (area.bottom - area.top).min(max_height),
    };
    fit_into(&bounded, width, height)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        end_title("window closed", Box::new(|| {}));
        return 0;
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // Mouse look (`gameinput`: the mouse captured with mouse and keyboard
    // on, or F2 / `~`): no cursor over the client area while it is on, and the title's own (or
    // the arrow) back as soon as it is off. From the Belobug/VIctory-Belobug-AMD
    // fork (PR #295).
    if message == wm::WM_SETCURSOR && (lparam as u32 & 0xFFFF) == wm::HTCLIENT {
        static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);
        if super::gameinput::cursor_locked() {
            CURSOR_HIDDEN.store(true, Ordering::Relaxed);
            // SAFETY: on the window's own thread, for its client area.
            unsafe { wm::SetCursor(std::ptr::null_mut()) };
            return 1;
        }
        if CURSOR_HIDDEN.swap(false, Ordering::Relaxed) {
            // SAFETY: the procedure `hook` stored, called the way the system would.
            let res = unsafe {
                let title = wm::GetPropW(hwnd, TITLE_PROC);
                let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
                wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
            };
            // SAFETY: on the window's own thread: the arrow if the title's
            // procedure set no cursor.
            unsafe {
                if wm::GetCursor().is_null() {
                    wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW));
                }
            }
            return res;
        }
    }
    // Alt+Enter (bit 29 of the key's data: Alt held) or F11, not a repeat
    // (bit 30): the window fills its monitor without a frame, and back. The
    // picture is stretched to the window; the swap chain keeps its size.
    const VK_RETURN: usize = 0x0D;
    const VK_F11: usize = 0x7A;
    let fresh = lparam & (1 << 30) == 0;
    if fresh
        && ((message == wm::WM_SYSKEYDOWN && wparam == VK_RETURN && lparam & (1 << 29) != 0)
            || (message == wm::WM_KEYDOWN && wparam == VK_F11))
    {
        toggle_fullscreen(hwnd);
        return 0;
    }
    // The window's background black, not the class's white: the frame
    // before the title's first present (and after a resize or the switch to
    // fullscreen) flashed white, then black.
    if message == wm::WM_ERASEBKGND {
        use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, FillRect, GetStockObject, HBRUSH, HDC};
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        // SAFETY: the device context the system passes; our window's client area.
        unsafe {
            if wm::GetClientRect(hwnd, &mut rect) != 0 {
                FillRect(wparam as HDC, &rect, GetStockObject(BLACK_BRUSH) as HBRUSH);
            }
        }
        return 1;
    }
    // The beep of an Alt+Enter the window has no menu for.
    if message == wm::WM_SYSCHAR && wparam == VK_RETURN {
        return 0;
    }
    // The `display` setting, from `follow_settings`.
    if message == FOLLOW_DISPLAY {
        to_monitor(hwnd);
        return 0;
    }
    // The `fullscreen` setting, from `follow_settings`.
    if message == FOLLOW_FULLSCREEN {
        let filled = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if filled != (wparam != 0) {
            toggle_fullscreen(hwnd);
        }
        return 0;
    }
    // The settings menu is open (`gameinput` reads its keys and holds the
    // keyboard back from the title as an input device): no key reaches
    // the title as a message either.
    if victory_settings::menu::is_open() && matches!(message, wm::WM_KEYDOWN | wm::WM_CHAR) {
        return 0;
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            wm::RemovePropW(hwnd, TITLE_PROC);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// Asks a title window to fill its monitor (`wparam` 1) or not (0).
const FOLLOW_FULLSCREEN: u32 = wm::WM_APP + 0x7C51;
/// Asks a title window to move to the monitor of the `display` setting.
const FOLLOW_DISPLAY: u32 = wm::WM_APP + 0x7C52;

/// The monitor of the `display` setting (`VICTORY_DISPLAY`): 1, 2, ... in
/// the system's order; 0, or one past the last, is the one the window is
/// on.
fn chosen_monitor(hwnd: HWND) -> windows_sys::Win32::Graphics::Gdi::HMONITOR {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    static WANTED: victory_settings::Cached = victory_settings::Cached::new();
    let n = WANTED.get("VICTORY_DISPLAY", |v| v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)) as usize;
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> i32 {
        // SAFETY: the vector passed below.
        unsafe { (*(found as *mut Vec<HMONITOR>)).push(monitor) };
        1
    }
    let mut all: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback pushes into `all`, which outlives the call.
    unsafe {
        if n > 0 {
            EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &mut all as *mut _ as LPARAM);
        }
        match all.get(n.wrapping_sub(1)) {
            Some(&m) if n > 0 => m,
            _ => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        }
    }
}

/// Moves the title's window to the monitor of the `display` setting:
/// filling it if the window is fullscreen, else centred on it.
fn to_monitor(hwnd: HWND) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let filled = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    // SAFETY: the title's window, on the thread that owns it; plain data
    // filled in by the system.
    unsafe {
        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(chosen_monitor(hwnd), &mut monitor) == 0 {
            return;
        }
        let m = monitor.rcMonitor;
        if filled {
            wm::SetWindowPos(hwnd, wm::HWND_TOP, m.left, m.top, m.right - m.left, m.bottom - m.top, wm::SWP_NOOWNERZORDER | wm::SWP_FRAMECHANGED);
        } else {
            let mut r: RECT = std::mem::zeroed();
            if wm::GetWindowRect(hwnd, &mut r) == 0 {
                return;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let work = monitor.rcWork;
            let x = work.left + ((work.right - work.left) - w).max(0) / 2;
            let y = work.top + ((work.bottom - work.top) - h).max(0) / 2;
            wm::SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOOWNERZORDER);
        }
    }
    tracing::info!("the window is on the monitor of the display setting");
}

/// The top-level windows the title made.
static TOP_LEVEL: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn top_level() -> MutexGuard<'static, Vec<usize>> {
    TOP_LEVEL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has the title's window follow the `fullscreen` setting: once it is
/// shown, and whenever the setting changes after that (Alt+Enter and F11
/// in between are left alone). Called often; does nothing most times.
pub(crate) fn follow_settings() {
    follow_display();
    static WANTED: victory_settings::Cached = victory_settings::Cached::new();
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let wanted = WANTED.get("VICTORY_FULLSCREEN", |v| u64::from(v == Some("1"))) as usize;
    if ASKED.load(Ordering::Relaxed) == wanted {
        return;
    }
    // SAFETY: plain queries and a posted message; a window that is gone
    // fails both.
    unsafe {
        let shown = top_level().iter().copied().find(|w| wm::IsWindowVisible(*w as HWND) != 0);
        if let Some(window) = shown
            && wm::PostMessageW(window as HWND, FOLLOW_FULLSCREEN, wanted, 0) != 0
        {
            ASKED.store(wanted, Ordering::Relaxed);
        }
    }
}

/// [`follow_settings`] for the `display` setting: the window moves once it
/// is shown (when the setting is not 0) and whenever the setting changes.
fn follow_display() {
    static WANTED: victory_settings::Cached = victory_settings::Cached::new();
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let wanted = WANTED.get("VICTORY_DISPLAY", |v| v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)) as usize;
    // ASKED holds the value asked for, plus one (0: never asked).
    if ASKED.load(Ordering::Relaxed) == wanted + 1 || (wanted == 0 && ASKED.load(Ordering::Relaxed) == 0) {
        return;
    }
    // SAFETY: plain queries and a posted message; a window that is gone
    // fails both.
    unsafe {
        let shown = top_level().iter().copied().find(|w| wm::IsWindowVisible(*w as HWND) != 0);
        if let Some(window) = shown
            && wm::PostMessageW(window as HWND, FOLLOW_DISPLAY, wanted, 0) != 0
        {
            ASKED.store(wanted + 1, Ordering::Relaxed);
        }
    }
}

/// The window's placement before it filled its monitor (None: windowed).
static WINDOWED: Mutex<Option<(isize, wm::WINDOWPLACEMENT)>> = Mutex::new(None);

/// Borderless fullscreen on the window's monitor, or back to the window as
/// it was (style and placement).
fn toggle_fullscreen(hwnd: HWND) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut windowed = WINDOWED.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the title's window, on the thread that owns it; plain data
    // filled in by the system.
    unsafe {
        match windowed.take() {
            Some((style, placement)) => {
                wm::SetWindowLongPtrW(hwnd, wm::GWL_STYLE, style);
                wm::SetWindowPlacement(hwnd, &placement);
                wm::SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOOWNERZORDER | wm::SWP_FRAMECHANGED,
                );
                tracing::info!("windowed");
            }
            None => {
                let mut placement: wm::WINDOWPLACEMENT = std::mem::zeroed();
                placement.length = size_of::<wm::WINDOWPLACEMENT>() as u32;
                let mut monitor: MONITORINFO = std::mem::zeroed();
                monitor.cbSize = size_of::<MONITORINFO>() as u32;
                if wm::GetWindowPlacement(hwnd, &mut placement) == 0
                    || GetMonitorInfoW(chosen_monitor(hwnd), &mut monitor) == 0
                {
                    return;
                }
                let style = wm::GetWindowLongPtrW(hwnd, wm::GWL_STYLE);
                let r = monitor.rcMonitor;
                wm::SetWindowLongPtrW(hwnd, wm::GWL_STYLE, (wm::WS_POPUP | wm::WS_VISIBLE) as isize);
                wm::SetWindowPos(
                    hwnd,
                    wm::HWND_TOP,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    wm::SWP_NOOWNERZORDER | wm::SWP_FRAMECHANGED,
                );
                *windowed = Some((style, placement));
                tracing::info!(width = r.right - r.left, height = r.bottom - r.top, "fullscreen (borderless)");
            }
        }
    }
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    static ENDING: AtomicBool = AtomicBool::new(false);
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let constrain = constrained().clone();
    let suspend = routines().clone();
    tracing::info!(
        constrained = constrain.len(),
        routines = suspend.len(),
        "{why}: suspending the title"
    );
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("{how}; ending the title");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        constrain_then_suspend(&constrain, &suspend);
        finish("title suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("title did not finish suspending in time");
    });
}

/// Runs the constrained-change routines (constrained), then the suspend
/// routines (quiesced), as the console does when it suspends a title.
/// Grand Theft Auto VI's suspend routine waits for a state that only its
/// constrained routine brings about; called alone it never returns.
fn constrain_then_suspend(constrain: &[Registration], suspend: &[Registration]) {
    for &(_, routine, context) in constrain.iter().chain(suspend) {
        routine(1, context as *mut c_void);
    }
}

/// Set in the environment of a relaunched `victory`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "VICTORY_RELAUNCHED_FROM";

/// Starts `victory` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunched"),
        Err(e) => tracing::warn!(%e, "relaunch failed; the title just ends"),
    }
}

/// In a relaunched `victory`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

/// The exit code [`end`] ends the process with.
static EXIT_CODE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn end() {
    // Compiled host pipelines kept for the next run.
    #[cfg(windows)]
    victory_gpu::pipeline::save_pipeline_cache();
    let code = EXIT_CODE.load(Ordering::Acquire);
    tracing::info!(code, "process exit");
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
}

/// Has the settings menu restart the game when it closes with restart
/// settings changed and `auto_restart` on ([`victory_settings::menu`]).
pub fn install_auto_restart() {
    victory_settings::menu::on_restart(auto_restart);
}

/// Ends the title as a closed window does, leaving
/// [`victory_settings::RESTART_MARKER`] in the data folder and exit code
/// [`victory_settings::RESTART_EXIT_CODE`] for the launcher, which starts
/// the game again.
fn auto_restart() {
    let pending = victory_settings::pending_restart();
    match victory_settings::restart_marker() {
        Some(marker) => match std::fs::write(&marker, format!("{}\n", pending.join(", "))) {
            Ok(()) => tracing::info!(marker = %marker.display(), ?pending, "auto restart: marker written"),
            Err(e) => tracing::warn!(marker = %marker.display(), %e, "auto restart: marker not written"),
        },
        None => tracing::warn!("auto restart: no data folder for the marker"),
    }
    EXIT_CODE.store(victory_settings::RESTART_EXIT_CODE, Ordering::Release);
    end_title("auto restart", Box::new(|| {}));
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn noop(_: u8, _: *mut c_void) {}

    #[test]
    fn registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        UnregisterAppStateChangeNotification(a);
        let left: Vec<_> = routines().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    #[test]
    fn constrained_registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(None, std::ptr::null_mut(), &mut a),
            ERROR_INVALID_PARAMETER
        );
        UnregisterAppConstrainedChangeNotification(a);
        let left: Vec<_> = constrained().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    /// What `recording_routine` saw: (context, flag) per call, in order.
    static CALLS: Mutex<Vec<(usize, u8)>> = Mutex::new(Vec::new());

    extern "system" fn recording_routine(flag: u8, context: *mut c_void) {
        CALLS.lock().unwrap().push((context as usize, flag));
    }

    #[test]
    fn constrained_routines_run_before_suspend_routines() {
        let r: Routine = recording_routine;
        constrain_then_suspend(&[(1, r, 10), (2, r, 11)], &[(3, r, 20), (4, r, 21)]);
        assert_eq!(*CALLS.lock().unwrap(), [(10, 1), (11, 1), (20, 1), (21, 1)]);
    }

    #[test]
    fn oversized_windows_shrink_to_the_screen() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_into(&area, 3840, 2160), (1848, 1040));
        assert_eq!(fit_into(&area, 1280, 720), (1280, 720));
        assert_eq!(
            fit_into(&area, wm::CW_USEDEFAULT, 0),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    #[test]
    fn configured_window_limit_fits_4k_into_1080p() {
        let area = RECT {
            left: 100,
            top: 50,
            right: 2660,
            bottom: 1490,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((1920, 1080))), (1920, 1080));
        assert_eq!(fit_with_limit(&area, 640, 480, Some((1920, 1080))), (640, 480));
        assert_eq!(fit_with_limit(&area, 3840, 2160, None), (2560, 1440));
    }

    #[test]
    fn configured_window_limit_still_respects_the_work_area() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((2560, 1440))), (1848, 1040));
        assert_eq!(
            fit_with_limit(&area, wm::CW_USEDEFAULT, 0, Some((1920, 1080))),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    #[test]
    fn configured_window_limit_preserves_non_widescreen_proportions() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        assert_eq!(fit_with_limit(&area, 1600, 1200, Some((1920, 1080))), (1440, 1080));
    }

    #[test]
    fn window_limit_requires_two_positive_dimensions() {
        assert_eq!(parse_window_limit("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_window_limit(" 1920 X 1080 "), Some((1920, 1080)));
        for bad in [
            "",
            "1920",
            "0x1080",
            "1920x0",
            "-1x1080",
            "1920x-1",
            "1920x1080x2",
            "2147483648x1080",
        ] {
            assert_eq!(parse_window_limit(bad), None, "{bad}");
        }
    }

    #[test]
    fn hooked_windows_still_reach_the_title_procedure() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("before"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        let mut text = [0u16; 16];
        // SAFETY: our window; the buffer holds 16 characters.
        unsafe {
            wm::SetWindowTextW(hwnd, w!("after"));
            let n = wm::GetWindowTextW(hwnd, text.as_mut_ptr(), 16);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "after");
            assert!(!wm::GetPropW(hwnd, TITLE_PROC).is_null());
            wm::DestroyWindow(hwnd);
        }
    }

    thread_local! {
        /// The system commands `recording` received, low four bits cleared.
        static COMMANDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stands in for a title's procedure: notes system commands and acts
    /// on none of them (no menu loop, no minimising).
    extern "system" fn recording(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_SYSCOMMAND {
            COMMANDS.with(|c| c.borrow_mut().push(wparam & 0xFFF0));
            return 0;
        }
        // SAFETY: the system's default procedure, called as the system would.
        unsafe { wm::DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn the_keyboard_menu_never_reaches_the_title() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("menu"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        // SAFETY: our window, owned by this thread, so each message is
        // handled before SendMessageW returns. `recording` stands in for the
        // title's procedure and the original is put back before the window
        // is destroyed.
        unsafe {
            let title = wm::GetPropW(hwnd, TITLE_PROC);
            wm::SetPropW(hwnd, TITLE_PROC, recording as *const () as *mut c_void);
            let command = |c: u32, key: u8| {
                wm::SendMessageW(hwnd, wm::WM_SYSCOMMAND, c as usize, LPARAM::from(key))
            };
            command(wm::SC_KEYMENU, 0); // Alt or F10
            command(wm::SC_KEYMENU, b' '); // Alt+Space
            command(wm::SC_KEYMENU | 1, 0); // the low bits are the system's
            command(wm::SC_MINIMIZE, 0);
            wm::SetPropW(hwnd, TITLE_PROC, title);
            wm::DestroyWindow(hwnd);
        }
        let seen = COMMANDS.with(|c| c.borrow().clone());
        assert_eq!(seen, [wm::SC_MINIMIZE as usize]);
    }
}
