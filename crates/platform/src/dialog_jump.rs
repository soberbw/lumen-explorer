//! Zero-injection Windows Common File Dialog ("打开 / 另存为 / 选择文件夹") quick-jump helper.
//!
//! Never hooks or injects into external processes. Uses out-of-context WinEvent foreground tracking,
//! scoped `Ctrl+G` hotkey registration ONLY while a Windows `#32770` file dialog is foreground,
//! and a non-activating floating pill to jump the dialog straight to Lumen's open directory
//! without disturbing any pre-filled filename.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use parking_lot::RwLock;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DialogJumpSnapshot {
    pub enabled: bool,
    pub dark_mode: bool,
    pub primary: Option<PathBuf>,
    pub tabs: Vec<PathBuf>,
}

pub struct DialogJumpService {
    snapshot: Arc<RwLock<DialogJumpSnapshot>>,
    #[cfg(windows)]
    thread_id: Arc<std::sync::atomic::AtomicU32>,
    #[cfg(windows)]
    pill_hwnd: Arc<std::sync::atomic::AtomicIsize>,
    #[cfg(windows)]
    join: Option<JoinHandle<()>>,
}

impl DialogJumpService {
    pub fn start(initial: DialogJumpSnapshot) -> Self {
        let snapshot = Arc::new(RwLock::new(initial));
        #[cfg(windows)]
        {
            let snap_clone = snapshot.clone();
            let tid_arc = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let tid_clone = tid_arc.clone();
            let hwnd_arc = Arc::new(std::sync::atomic::AtomicIsize::new(0));
            let hwnd_clone = hwnd_arc.clone();
            let join = std::thread::Builder::new()
                .name("lumen-dialog-jump".to_owned())
                .spawn(move || {
                    win_impl::run_loop(snap_clone, tid_clone, hwnd_clone);
                })
                .ok();
            Self {
                snapshot,
                thread_id: tid_arc,
                pill_hwnd: hwnd_arc,
                join,
            }
        }
        #[cfg(not(windows))]
        {
            Self { snapshot }
        }
    }

    pub fn update_snapshot(&self, next: DialogJumpSnapshot) {
        {
            let mut guard = self.snapshot.write();
            if *guard == next {
                return;
            }
            *guard = next;
        }
        #[cfg(windows)]
        {
            use std::sync::atomic::Ordering;
            let raw_hwnd = self.pill_hwnd.load(Ordering::Acquire);
            if raw_hwnd != 0 {
                unsafe {
                    let hwnd = windows::Win32::Foundation::HWND(raw_hwnd as *mut core::ffi::c_void);
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(hwnd),
                        win_impl::WM_SYNC_SNAPSHOT,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        }
    }
}

impl Drop for DialogJumpService {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use std::sync::atomic::Ordering;
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                        tid,
                        windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }
}

/// Pure classifier used to verify a window is a genuine Windows Common File Dialog
/// and never a messagebox, font picker, print sheet, or Lumen's own window.
pub fn is_windows_file_dialog_by_flags(
    class_name: &str,
    own_pid: u32,
    dlg_pid: u32,
    has_shell_host: bool,
    has_addr_root: bool,
    has_filename_edit: bool,
) -> bool {
    if class_name != "#32770" || dlg_pid == 0 || dlg_pid == own_pid {
        return false;
    }
    has_addr_root || (has_shell_host && has_filename_edit)
}

/// Builds the ordered list of target directories for the quick-jump pill:
/// primary active path first, followed by up to 2 distinct open tab directories.
pub fn pick_targets_for_pill(snap: &DialogJumpSnapshot) -> Vec<PathBuf> {
    if !snap.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push_unique = |p: &Path| {
        let already = out.iter().any(|existing: &PathBuf| {
            existing
                .to_string_lossy()
                .eq_ignore_ascii_case(&p.to_string_lossy())
        });
        if !already && out.len() < 3 {
            out.push(p.to_path_buf());
        }
    };
    if let Some(ref primary) = snap.primary {
        push_unique(primary);
    }
    for t in &snap.tabs {
        push_unique(t);
    }
    out
}

/// Human-friendly short label for a target directory path inside the compact pill bar.
pub fn display_folder_label(path: &Path) -> String {
    let raw = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().trim_end_matches('\\').to_owned());
    let localized = match raw.as_str() {
        "Desktop" => "桌面".to_owned(),
        "Downloads" => "下载".to_owned(),
        "Documents" => "文档".to_owned(),
        "Pictures" => "图片".to_owned(),
        "Videos" => "视频".to_owned(),
        "Music" => "音乐".to_owned(),
        _ => raw,
    };
    let mut out = String::new();
    for (idx, ch) in localized.chars().enumerate() {
        if idx >= 14 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::Ordering;

    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontIndirectW, CreatePen,
        CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER,
        DeleteObject, DrawTextW, EndPaint, FF_SWISS, FillRect, GetMonitorInfoW,
        GetTextExtentPoint32W, HBRUSH, HFONT, InvalidateRect, LOGFONTW,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
        PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_CONTROL,
        RegisterHotKey, SendInput, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey,
        VK_CONTROL, VK_L, VK_RETURN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EnumChildWindows, GWLP_USERDATA,
        GetClassNameW, GetClientRect, GetDlgCtrlID, GetDlgItem, GetForegroundWindow, GetMessageW,
        GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IsWindow, IsWindowVisible,
        KillTimer, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW, RegisterClassExW, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SendMessageW, SetForegroundWindow,
        SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        WINEVENT_OUTOFCONTEXT, WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN,
        WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
        WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETTEXT, WM_TIMER, WM_USER, WNDCLASSEXW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    const WM_MOUSELEAVE: u32 = 0x02A3;
    use windows::core::PCWSTR;

    use crate::wide::wide;

    pub const WM_SYNC_SNAPSHOT: u32 = WM_USER + 41;
    const HOTKEY_JUMP_ID: i32 = 0x4C4D; // 'LM'
    const TIMER_RECHECK_ID: usize = 1;

    #[derive(Clone)]
    struct PillItem {
        path: PathBuf,
        label: String,
        rect: RECT,
        is_primary: bool,
    }

    struct PillState {
        snapshot: Arc<RwLock<DialogJumpSnapshot>>,
        pill_hwnd: HWND,
        tracked_dlg: Option<HWND>,
        dismissed_dlg: Option<HWND>,
        hotkey_active: bool,
        hover_idx: Option<isize>, // 0..n => item, -1 => close button
        tracking_mouse: bool,
        items: Vec<PillItem>,
        close_rect: RECT,
        font_norm: HFONT,
        font_bold: HFONT,
        font_dpi: u32,
        scale: f32,
    }

    thread_local! {
        static LOOP_HWND: RefCell<HWND> = RefCell::new(HWND::default());
    }

    impl Drop for PillState {
        fn drop(&mut self) {
            unsafe {
                if !self.font_norm.0.is_null() {
                    let _ = DeleteObject(self.font_norm.into());
                }
                if !self.font_bold.0.is_null() {
                    let _ = DeleteObject(self.font_bold.into());
                }
            }
        }
    }

    unsafe extern "system" fn win_event_cb(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        _id_child: i32,
        _id_event_thread: u32,
        _dwms_event_time: u32,
    ) {
        LOOP_HWND.with(|cell| {
            let pill = *cell.borrow();
            if pill.0.is_null() {
                return;
            }
            if event == EVENT_SYSTEM_FOREGROUND {
                let _ = unsafe { PostMessageW(Some(pill), WM_SYNC_SNAPSHOT, WPARAM(0), LPARAM(0)) };
            } else if event == EVENT_OBJECT_LOCATIONCHANGE && id_object == 0 && !hwnd.0.is_null() {
                let ptr = unsafe { GetWindowLongPtrW(pill, GWLP_USERDATA) } as *const PillState;
                if !ptr.is_null() {
                    let st = unsafe { &*ptr };
                    if st.tracked_dlg == Some(hwnd) {
                        let _ = unsafe {
                            PostMessageW(Some(pill), WM_SYNC_SNAPSHOT, WPARAM(1), LPARAM(0))
                        };
                    }
                }
            }
        });
    }

    pub fn run_loop(
        snapshot: Arc<RwLock<DialogJumpSnapshot>>,
        thread_id_out: Arc<std::sync::atomic::AtomicU32>,
        pill_hwnd_out: Arc<std::sync::atomic::AtomicIsize>,
    ) {
        unsafe {
            let tid = GetCurrentThreadId();
            thread_id_out.store(tid, Ordering::Release);

            let class_name = wide("LumenDialogJumpPill");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: HINSTANCE::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let boxed = Box::new(PillState {
                snapshot,
                pill_hwnd: HWND::default(),
                tracked_dlg: None,
                dismissed_dlg: None,
                hotkey_active: false,
                hover_idx: None,
                tracking_mouse: false,
                items: Vec::new(),
                close_rect: RECT::default(),
                font_norm: HFONT::default(),
                font_bold: HFONT::default(),
                font_dpi: 0,
                scale: 1.0,
            });
            let state_ptr = Box::into_raw(boxed);

            let hwnd = match CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                -32000,
                -32000,
                200,
                36,
                None,
                None,
                None,
                Some(state_ptr as *const core::ffi::c_void),
            ) {
                Ok(h) if !h.0.is_null() => h,
                _ => {
                    drop(Box::from_raw(state_ptr));
                    return;
                }
            };

            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&corner) as u32,
            );

            LOOP_HWND.with(|cell| *cell.borrow_mut() = hwnd);
            pill_hwnd_out.store(hwnd.0 as isize, Ordering::Release);

            let hook_fg = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_cb),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            let hook_loc = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(win_event_cb),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !hook_fg.0.is_null() {
                let _ = UnhookWinEvent(hook_fg);
            }
            if !hook_loc.0.is_null() {
                let _ = UnhookWinEvent(hook_loc);
            }
            pill_hwnd_out.store(0, Ordering::Release);
            LOOP_HWND.with(|cell| *cell.borrow_mut() = HWND::default());
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_CREATE {
                let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                let ptr = cs.lpCreateParams as *mut PillState;
                if !ptr.is_null() {
                    (*ptr).pill_hwnd = hwnd;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
                }
                return LRESULT(0);
            }

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PillState;
            if ptr.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let state = &mut *ptr;

            match msg {
                WM_ERASEBKGND => LRESULT(1),
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                WM_SYNC_SNAPSHOT | WM_TIMER => {
                    sync_foreground_and_pill(state, wparam.0 == 1);
                    LRESULT(0)
                }
                WM_HOTKEY => {
                    if wparam.0 as i32 == HOTKEY_JUMP_ID {
                        trigger_jump(state, 0);
                    }
                    LRESULT(0)
                }
                WM_MOUSEMOVE => {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    if !state.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        state.tracking_mouse = true;
                    }
                    let next_hover = hit_test(state, x, y);
                    if next_hover != state.hover_idx {
                        state.hover_idx = next_hover;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    LRESULT(0)
                }
                WM_MOUSELEAVE => {
                    state.tracking_mouse = false;
                    if state.hover_idx.take().is_some() {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    LRESULT(0)
                }
                WM_SETCURSOR => {
                    let cur = if state.hover_idx.is_some() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(h) = LoadCursorW(None, cur) {
                        windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(h));
                    }
                    LRESULT(1)
                }
                WM_LBUTTONDOWN => {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    match hit_test(state, x, y) {
                        Some(-1) => {
                            state.dismissed_dlg = state.tracked_dlg;
                            hide_pill(state, true);
                        }
                        Some(idx) if idx >= 0 => {
                            trigger_jump(state, idx as usize);
                        }
                        _ => {}
                    }
                    LRESULT(0)
                }
                WM_PAINT => {
                    paint_pill(state);
                    LRESULT(0)
                }
                WM_DESTROY => {
                    if state.hotkey_active {
                        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_JUMP_ID);
                        state.hotkey_active = false;
                    }
                    let _ = KillTimer(Some(hwnd), TIMER_RECHECK_ID);
                    LRESULT(0)
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    unsafe fn ensure_fonts(state: &mut PillState, dpi: u32) {
        let dpi = dpi.max(96);
        if state.font_dpi == dpi && !state.font_norm.0.is_null() {
            return;
        }
        unsafe {
            if !state.font_norm.0.is_null() {
                let _ = DeleteObject(state.font_norm.into());
            }
            if !state.font_bold.0.is_null() {
                let _ = DeleteObject(state.font_bold.into());
            }
            let h = -((12.5 * (dpi as f32 / 96.0)).round() as i32);
            let face = wide("HarmonyOS Sans SC");
            let mut face_buf = [0u16; 32];
            let copy_len = face.len().min(31);
            face_buf[..copy_len].copy_from_slice(&face[..copy_len]);
            let mut lf = LOGFONTW {
                lfHeight: h,
                lfWeight: 500,
                lfCharSet: DEFAULT_CHARSET,
                lfOutPrecision: OUT_DEFAULT_PRECIS,
                lfClipPrecision: CLIP_DEFAULT_PRECIS,
                lfQuality: CLEARTYPE_QUALITY,
                lfPitchAndFamily: FF_SWISS.0 as u8,
                lfFaceName: face_buf,
                ..Default::default()
            };
            state.font_norm = CreateFontIndirectW(&lf);
            lf.lfWeight = 600;
            state.font_bold = CreateFontIndirectW(&lf);
            state.font_dpi = dpi;
            state.scale = dpi as f32 / 96.0;
        }
    }

    unsafe fn hide_pill(state: &mut PillState, keep_hotkey: bool) {
        unsafe {
            if IsWindowVisible(state.pill_hwnd).as_bool() {
                let _ = ShowWindow(state.pill_hwnd, SW_HIDE);
            }
            if !keep_hotkey && state.hotkey_active {
                let _ = UnregisterHotKey(Some(state.pill_hwnd), HOTKEY_JUMP_ID);
                state.hotkey_active = false;
            }
            if !keep_hotkey {
                let _ = KillTimer(Some(state.pill_hwnd), TIMER_RECHECK_ID);
                state.tracked_dlg = None;
            }
        }
    }

    unsafe fn sync_foreground_and_pill(state: &mut PillState, location_only: bool) {
        unsafe {
            let snap = state.snapshot.read().clone();
            let targets = pick_targets_for_pill(&snap);
            if targets.is_empty() {
                state.dismissed_dlg = None;
                hide_pill(state, false);
                return;
            }

            let fg = GetForegroundWindow();
            let dlg = if fg == state.pill_hwnd {
                match state.tracked_dlg {
                    Some(h) if IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() => h,
                    _ => {
                        hide_pill(state, false);
                        return;
                    }
                }
            } else if is_windows_file_dialog(fg) {
                fg
            } else {
                hide_pill(state, false);
                return;
            };

            if state.tracked_dlg != Some(dlg) {
                state.tracked_dlg = Some(dlg);
                if state.dismissed_dlg != Some(dlg) {
                    state.dismissed_dlg = None;
                }
                let _ = SetTimer(Some(state.pill_hwnd), TIMER_RECHECK_ID, 250, None);
            }

            if !state.hotkey_active {
                state.hotkey_active =
                    RegisterHotKey(Some(state.pill_hwnd), HOTKEY_JUMP_ID, MOD_CONTROL, 'G' as u32)
                        .is_ok();
            }

            if state.dismissed_dlg == Some(dlg) {
                hide_pill(state, true);
                return;
            }

            let dpi = GetDpiForWindow(state.pill_hwnd).max(GetDpiForWindow(dlg)).max(96);
            ensure_fonts(state, dpi);

            if !location_only || state.items.len() != targets.len() {
                rebuild_layout(state, &targets);
            }

            let total_w = if let Some(last) = state.items.last() {
                (state.close_rect.right + (8.0 * state.scale).round() as i32)
                    .max(last.rect.right + (28.0 * state.scale).round() as i32)
            } else {
                220
            };
            let total_h = (36.0 * state.scale).round() as i32;

            let mut dlg_rc = RECT::default();
            if GetWindowRect(dlg, &mut dlg_rc).is_err() {
                hide_pill(state, true);
                return;
            }

            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let hmon = MonitorFromRect(&dlg_rc, MONITOR_DEFAULTTONEAREST);
            let mut work = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                work = mi.rcWork;
            }

            let pad = (6.0 * state.scale).round() as i32;
            let mut x = dlg_rc.left + (8.0 * state.scale).round() as i32;
            if x + total_w > work.right - pad {
                x = (work.right - total_w - pad).max(work.left + pad);
            }
            let mut y = dlg_rc.bottom + (4.0 * state.scale).round() as i32;
            if y + total_h > work.bottom - pad {
                let above = dlg_rc.top - total_h - (4.0 * state.scale).round() as i32;
                if above >= work.top + pad {
                    y = above;
                } else {
                    y = (work.bottom - total_h - pad).max(work.top + pad);
                }
            }

            let _ = SetWindowPos(
                state.pill_hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                total_w,
                total_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(state.pill_hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(state.pill_hwnd), None, false);
        }
    }

    unsafe fn rebuild_layout(state: &mut PillState, targets: &[PathBuf]) {
        unsafe {
            let s = state.scale;
            let hdc = windows::Win32::Graphics::Gdi::GetDC(Some(state.pill_hwnd));
            let measure = |text: &str, bold: bool| -> i32 {
                let font = if bold { state.font_bold } else { state.font_norm };
                let old = SelectObject(hdc, font.into());
                let wtxt = wide(text);
                let mut sz = SIZE::default();
                let len = wtxt.len().saturating_sub(1);
                if len > 0 {
                    let _ = GetTextExtentPoint32W(hdc, &wtxt[..len], &mut sz);
                }
                SelectObject(hdc, old);
                sz.cx
            };

            let h = (36.0 * s).round() as i32;
            let mut x = (12.0 * s).round() as i32;
            let prefix_w = measure("跳转到", false);
            x += prefix_w + (8.0 * s).round() as i32;

            state.items.clear();
            let chip_vpad = (5.0 * s).round() as i32;
            let chip_hpad = (10.0 * s).round() as i32;
            for (idx, path) in targets.iter().enumerate() {
                let is_primary = idx == 0;
                let base_name = display_folder_label(path);
                let label = if is_primary {
                    format!("{base_name}  Ctrl+G")
                } else {
                    base_name
                };
                let tw = measure(&label, is_primary);
                let cw = tw + chip_hpad * 2;
                let rect = RECT {
                    left: x,
                    top: chip_vpad,
                    right: x + cw,
                    bottom: h - chip_vpad,
                };
                state.items.push(PillItem {
                    path: path.clone(),
                    label,
                    rect,
                    is_primary,
                });
                x += cw + (6.0 * s).round() as i32;
            }

            let close_sz = (20.0 * s).round() as i32;
            let close_top = (h - close_sz) / 2;
            state.close_rect = RECT {
                left: x,
                top: close_top,
                right: x + close_sz,
                bottom: close_top + close_sz,
            };

            let _ = windows::Win32::Graphics::Gdi::ReleaseDC(Some(state.pill_hwnd), hdc);
        }
    }

    fn point_in(rc: &RECT, x: i32, y: i32) -> bool {
        x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
    }

    fn hit_test(state: &PillState, x: i32, y: i32) -> Option<isize> {
        if point_in(&state.close_rect, x, y) {
            return Some(-1);
        }
        for (i, item) in state.items.iter().enumerate() {
            if point_in(&item.rect, x, y) {
                return Some(i as isize);
            }
        }
        None
    }

    unsafe fn paint_pill(state: &PillState) {
        unsafe {
            let dark = state.snapshot.read().dark_mode;
            let (bg, border, fg, fg_muted, chip_p, chip_p_hv, chip_p_bd, chip_p_fg, chip_s, chip_s_hv, chip_s_bd) =
                if dark {
                    (
                        COLORREF(0x002B2420), // #20242B
                        COLORREF(0x00483B34), // #343B48
                        COLORREF(0x00F7EDE6), // #E6EDF7
                        COLORREF(0x00B8A89A), // #9AA8B8
                        COLORREF(0x004A301D), // #1D304A
                        COLORREF(0x00603E25), // #253E60
                        COLORREF(0x00CC7A38), // #387ACC
                        COLORREF(0x00FAD093), // #93D0FA
                        COLORREF(0x003B302A), // #2A303B
                        COLORREF(0x00483C34), // #343C48
                        COLORREF(0x0052443C), // #3C4452
                    )
                } else {
                    (
                        COLORREF(0x00FFFFFF), // #FFFFFF
                        COLORREF(0x00E6DCD5), // #D5DCE6
                        COLORREF(0x0037291F), // #1F2937
                        COLORREF(0x00807264), // #647280
                        COLORREF(0x00FFF2EA), // #EAF2FF
                        COLORREF(0x00FFE4D6), // #D6E4FF
                        COLORREF(0x00FAAD70), // #70ADFA
                        COLORREF(0x00BD6C0F), // #0F6CBD
                        COLORREF(0x00F8F5F3), // #F3F5F8
                        COLORREF(0x00EFECE8), // #E8ECEF
                        COLORREF(0x00E2DBD4), // #D4DBE2
                    )
                };

            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(state.pill_hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(state.pill_hwnd, &mut rc);
            let s = state.scale;

            let bg_brush = CreateSolidBrush(bg);
            FillRect(hdc, &rc, bg_brush);
            let _ = DeleteObject(bg_brush.into());

            let bd_pen = CreatePen(PS_SOLID, 1, border);
            let null_brush = CreateSolidBrush(bg);
            let old_pen = SelectObject(hdc, bd_pen.into());
            let old_br = SelectObject(hdc, null_brush.into());
            let r = (8.0 * s).round() as i32;
            let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);
            SelectObject(hdc, old_br);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(bd_pen.into());
            let _ = DeleteObject(null_brush.into());

            SetBkMode(hdc, TRANSPARENT);
            let old_font = SelectObject(hdc, state.font_norm.into());
            SetTextColor(hdc, fg_muted);
            let mut label_rc = RECT {
                left: (12.0 * s).round() as i32,
                top: rc.top,
                right: state.items.first().map(|x| x.rect.left - (4.0 * s).round() as i32).unwrap_or(rc.right),
                bottom: rc.bottom,
            };
            let mut prefix_w: Vec<u16> = "跳转到".encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut prefix_w,
                &mut label_rc,
                DT_VCENTER | DT_SINGLELINE,
            );

            let cr = (6.0 * s).round() as i32;
            for (idx, item) in state.items.iter().enumerate() {
                let hovered = state.hover_idx == Some(idx as isize);
                let (fill_c, bd_c, txt_c) = if item.is_primary {
                    (if hovered { chip_p_hv } else { chip_p }, chip_p_bd, chip_p_fg)
                } else {
                    (if hovered { chip_s_hv } else { chip_s }, chip_s_bd, fg)
                };
                let b = CreateSolidBrush(fill_c);
                let p = CreatePen(PS_SOLID, 1, bd_c);
                let op = SelectObject(hdc, p.into());
                let ob = SelectObject(hdc, b.into());
                let _ = RoundRect(
                    hdc,
                    item.rect.left,
                    item.rect.top,
                    item.rect.right,
                    item.rect.bottom,
                    cr,
                    cr,
                );
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(b.into());
                let _ = DeleteObject(p.into());

                SelectObject(
                    hdc,
                    if item.is_primary {
                        state.font_bold.into()
                    } else {
                        state.font_norm.into()
                    },
                );
                SetTextColor(hdc, txt_c);
                let mut text_rc = item.rect;
                let mut wtxt: Vec<u16> = item.label.encode_utf16().collect();
                let _ = DrawTextW(
                    hdc,
                    &mut wtxt,
                    &mut text_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }

            if state.hover_idx == Some(-1) {
                let hb: HBRUSH = CreateSolidBrush(chip_s_hv);
                let hp = CreatePen(PS_SOLID, 1, chip_s_bd);
                let op = SelectObject(hdc, hp.into());
                let ob = SelectObject(hdc, hb.into());
                let _ = RoundRect(
                    hdc,
                    state.close_rect.left,
                    state.close_rect.top,
                    state.close_rect.right,
                    state.close_rect.bottom,
                    cr,
                    cr,
                );
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(hb.into());
                let _ = DeleteObject(hp.into());
            }
            SelectObject(hdc, state.font_norm.into());
            SetTextColor(hdc, fg_muted);
            let mut close_rc = state.close_rect;
            let mut close_w: Vec<u16> = "×".encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut close_w,
                &mut close_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            SelectObject(hdc, old_font);
            let _ = EndPaint(state.pill_hwnd, &ps);
        }
    }

    unsafe fn trigger_jump(state: &mut PillState, idx: usize) {
        let Some(dlg) = state.tracked_dlg else {
            return;
        };
        let path = if let Some(item) = state.items.get(idx) {
            item.path.clone()
        } else if let Some(p) = state.snapshot.read().primary.clone() {
            p
        } else {
            return;
        };
        if navigate_file_dialog(dlg, &path) {
            unsafe {
                let _ = SetForegroundWindow(dlg);
                let _ = InvalidateRect(Some(state.pill_hwnd), None, false);
            }
        }
    }

    fn window_class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn window_text(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 2];
        let got = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize])
    }

    struct ChildHandles {
        has_shell_host: bool,
        addr_root: HWND,
        bc_toolbar: HWND,
        fn_edit: HWND,
    }

    fn collect_dialog_children(dlg: HWND) -> ChildHandles {
        struct Ctx {
            out: ChildHandles,
        }
        unsafe extern "system" fn enum_cb(ch: HWND, lparam: LPARAM) -> windows::core::BOOL {
            unsafe {
                let ctx = &mut *(lparam.0 as *mut Ctx);
                let cls = window_class_name(ch);
                let id = GetDlgCtrlID(ch);
                match cls.as_str() {
                    "SHELLDLL_DefView" | "DUIViewWndClassName" => {
                        ctx.out.has_shell_host = true;
                    }
                    "Address Band Root" => {
                        ctx.out.addr_root = ch;
                    }
                    "ToolbarWindow32" if id == 1001 => {
                        ctx.out.bc_toolbar = ch;
                    }
                    "Edit" if (id == 1001 || id == 1148) && ctx.out.fn_edit.0.is_null() => {
                        ctx.out.fn_edit = ch;
                    }
                    _ => {}
                }
                windows::core::BOOL(1)
            }
        }
        let mut ctx = Ctx {
            out: ChildHandles {
                has_shell_host: false,
                addr_root: HWND::default(),
                bc_toolbar: HWND::default(),
                fn_edit: HWND::default(),
            },
        };
        unsafe {
            let _ = EnumChildWindows(Some(dlg), Some(enum_cb), LPARAM(&mut ctx as *mut _ as isize));
        }
        ctx.out
    }

    pub fn is_windows_file_dialog(hwnd: HWND) -> bool {
        if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        let cls = window_class_name(hwnd);
        if cls != "#32770" {
            return false;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let own_pid = unsafe { GetCurrentProcessId() };
        if pid == 0 || pid == own_pid {
            return false;
        }
        let ch = collect_dialog_children(hwnd);
        is_windows_file_dialog_by_flags(
            &cls,
            own_pid,
            pid,
            ch.has_shell_host,
            !ch.addr_root.0.is_null(),
            !ch.fn_edit.0.is_null(),
        )
    }

    fn find_child_edit(parent: HWND) -> Option<HWND> {
        struct Ctx(HWND);
        unsafe extern "system" fn enum_cb(ch: HWND, lparam: LPARAM) -> windows::core::BOOL {
            unsafe {
                let ctx = &mut *(lparam.0 as *mut Ctx);
                if window_class_name(ch) == "Edit" && IsWindowVisible(ch).as_bool() {
                    ctx.0 = ch;
                    return windows::core::BOOL(0);
                }
                windows::core::BOOL(1)
            }
        }
        let mut ctx = Ctx(HWND::default());
        unsafe {
            let _ = EnumChildWindows(Some(parent), Some(enum_cb), LPARAM(&mut ctx as *mut _ as isize));
        }
        (!ctx.0.0.is_null()).then_some(ctx.0)
    }

    fn send_ctrl_l() {
        let mut inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_L,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_L,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
        ];
        unsafe {
            let _ = SendInput(&mut inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// Navigates a live `#32770` Windows Open/Save dialog to `target_dir` without touching
    /// any pre-filled Save-As filename on modern Vista+ dialogs.
    pub fn navigate_file_dialog(dlg: HWND, target_dir: &Path) -> bool {
        let trace = std::env::var_os("LUMEN_JUMP_TRACE").is_some();
        if unsafe { !IsWindow(Some(dlg)).as_bool() } {
            if trace { eprintln!("[dialog_jump] dlg invalid"); }
            return false;
        }
        let raw = target_dir.to_string_lossy();
        let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let ch = collect_dialog_children(dlg);
        if trace {
            eprintln!(
                "[dialog_jump] target={clean} addr_root={:?} bc_toolbar={:?} fn_edit={:?}",
                ch.addr_root.0, ch.bc_toolbar.0, ch.fn_edit.0
            );
        }

        // Modern Common File Dialog: edit the top Address Band without disturbing filename `Edit`.
        if !ch.addr_root.0.is_null() {
            let mut addr_edit = find_child_edit(ch.addr_root);
            if trace {
                eprintln!("[dialog_jump] initial addr_edit={:?}", addr_edit.map(|h| h.0));
            }
            if addr_edit.is_none() && !ch.bc_toolbar.0.is_null() {
                let mut rc = RECT::default();
                if unsafe { GetClientRect(ch.bc_toolbar, &mut rc) }.is_ok() {
                    let x = (rc.right - 6).max(4);
                    let y = (rc.bottom / 2).max(2);
                    let lp = LPARAM(((y & 0xFFFF) << 16 | (x & 0xFFFF)) as isize);
                    if trace {
                        eprintln!("[dialog_jump] click bc_toolbar rc=({},{}) -> ({x},{y})", rc.right, rc.bottom);
                    }
                    unsafe {
                        let _ = PostMessageW(Some(ch.bc_toolbar), WM_LBUTTONDOWN, WPARAM(1), lp);
                        let _ = PostMessageW(Some(ch.bc_toolbar), WM_LBUTTONUP, WPARAM(0), lp);
                    }
                    for _ in 0..15 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        addr_edit = find_child_edit(ch.addr_root);
                        if addr_edit.is_some() {
                            break;
                        }
                    }
                    if trace {
                        eprintln!("[dialog_jump] after click addr_edit={:?}", addr_edit.map(|h| h.0));
                    }
                }
            }
            if addr_edit.is_none() {
                // Ensure physical Ctrl from Ctrl+G isn't still held down when synthesizing Ctrl+L.
                for _ in 0..15 {
                    if unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 } == 0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                unsafe {
                    let _ = SetForegroundWindow(dlg);
                }
                send_ctrl_l();
                for _ in 0..15 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    addr_edit = find_child_edit(ch.addr_root);
                    if addr_edit.is_some() {
                        break;
                    }
                }
                if trace {
                    eprintln!("[dialog_jump] after Ctrl+L addr_edit={:?}", addr_edit.map(|h| h.0));
                }
            }
            if let Some(edit) = addr_edit {
                for _ in 0..15 {
                    if unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 } == 0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let wpath = wide(clean);
                unsafe {
                    let r_set = SendMessageW(
                        edit,
                        WM_SETTEXT,
                        Some(WPARAM(0)),
                        Some(LPARAM(wpath.as_ptr() as isize)),
                    );
                    let r_kd = PostMessageW(
                        Some(edit),
                        WM_KEYDOWN,
                        WPARAM(VK_RETURN.0 as usize),
                        LPARAM(0),
                    );
                    let r_ku = PostMessageW(
                        Some(edit),
                        WM_KEYUP,
                        WPARAM(VK_RETURN.0 as usize),
                        LPARAM(0),
                    );
                    if trace {
                        eprintln!("[dialog_jump] sent settext={:?} kd={r_kd:?} ku={r_ku:?}", r_set);
                    }
                }
                return true;
            }
        }

        // Fallback for legacy Win32 `GetOpenFileName` without an Address Band:
        // temporarily navigate via the filename edit, then restore any saved filename.
        if !ch.fn_edit.0.is_null() {
            let saved_name = window_text(ch.fn_edit);
            let dir_str = format!("{}\\", clean.trim_end_matches('\\'));
            let wdir = wide(&dir_str);
            unsafe {
                let _ = SendMessageW(
                    ch.fn_edit,
                    WM_SETTEXT,
                    Some(WPARAM(0)),
                    Some(LPARAM(wdir.as_ptr() as isize)),
                );
                if let Ok(ok_btn) = GetDlgItem(Some(dlg), 1) {
                    let _ = PostMessageW(
                        Some(ok_btn),
                        windows::Win32::UI::WindowsAndMessaging::BM_CLICK,
                        WPARAM(0),
                        LPARAM(0),
                    );
                } else {
                    let _ = PostMessageW(
                        Some(ch.fn_edit),
                        WM_KEYDOWN,
                        WPARAM(VK_RETURN.0 as usize),
                        LPARAM(0),
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
                if !saved_name.is_empty() && IsWindow(Some(ch.fn_edit)).as_bool() {
                    let wname = wide(&saved_name);
                    let _ = SendMessageW(
                        ch.fn_edit,
                        WM_SETTEXT,
                        Some(WPARAM(0)),
                        Some(LPARAM(wname.as_ptr() as isize)),
                    );
                }
            }
            return true;
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_dialog_classifier_rejects_plain_dialogs_and_own_pid() {
        assert!(!is_windows_file_dialog_by_flags(
            "Chrome_WidgetWin_1",
            100,
            200,
            true,
            true,
            true
        ));
        assert!(!is_windows_file_dialog_by_flags(
            "#32770", 100, 100, true, true, true
        ));
        assert!(!is_windows_file_dialog_by_flags(
            "#32770", 100, 200, false, false, false
        ));
        assert!(is_windows_file_dialog_by_flags(
            "#32770", 100, 200, true, true, true
        ));
        assert!(is_windows_file_dialog_by_flags(
            "#32770", 100, 200, true, false, true
        ));
    }

    #[test]
    fn pill_targets_deduplicate_and_cap_at_three() {
        let snap = DialogJumpSnapshot {
            enabled: true,
            dark_mode: false,
            primary: Some(PathBuf::from(r"C:\Users\sober\Desktop")),
            tabs: vec![
                PathBuf::from(r"c:\users\sober\desktop"),
                PathBuf::from(r"C:\Users\sober\Downloads"),
                PathBuf::from(r"C:\Projects\Lumen"),
                PathBuf::from(r"X:\Media"),
            ],
        };
        let picked = pick_targets_for_pill(&snap);
        assert_eq!(picked.len(), 3);
        assert_eq!(picked[0], PathBuf::from(r"C:\Users\sober\Desktop"));
        assert_eq!(picked[1], PathBuf::from(r"C:\Users\sober\Downloads"));
        assert_eq!(picked[2], PathBuf::from(r"C:\Projects\Lumen"));

        let disabled = DialogJumpSnapshot {
            enabled: false,
            ..snap
        };
        assert!(pick_targets_for_pill(&disabled).is_empty());
    }

    #[test]
    fn display_folder_label_localizes_known_names_and_truncates() {
        assert_eq!(display_folder_label(Path::new(r"C:\Users\sober\Desktop")), "桌面");
        assert_eq!(display_folder_label(Path::new(r"C:\")), "C:");
        assert_eq!(
            display_folder_label(Path::new(r"C:\VeryLongFolderNameHereForTesting")),
            "VeryLongFolder…"
        );
    }
}
