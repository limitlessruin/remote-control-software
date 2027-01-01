use crate::client::decoder::DecodedFrame;
use crate::held::HeldInputs;
use anyhow::Result;
use rcs_protocol::{win_vk_to_hid, InputEvent, MouseButton};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex, Once, OnceLock};
use tokio::sync::mpsc::UnboundedSender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits, DT_CENTER, DT_NOPREFIX, HDC, TRANSPARENT,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetWindowTextW, ShowCursor, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, IDC_ARROW, MSG, SW_SHOW, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_INPUT,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

pub enum QuickAction {
    Limit(u32),
    MaxHeight(u32),
    Refresh,
    ToggleAudio,
    Power(rcs_protocol::PowerAction),
}

/// Drawn over the picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    None,
    /// Nothing arrives at the moment. Everything still works.
    Unstable,
    /// The connection is lost. The last picture stays, input goes nowhere, and Esc or a click on the
    /// notice closes the window.
    Reconnecting,
}

struct WindowState {
    can_switch: bool,
    can_scale: bool,
    can_power: bool,
    quick_tx: UnboundedSender<QuickAction>,
    latest_frame: Arc<Mutex<Option<DecodedFrame>>>,
    input_tx: UnboundedSender<InputEvent>,
    gaming_lock: bool,
    held: HeldInputs,
    notice: Notice,
}

const WM_NOTICE: u32 = WM_APP + 1;

static CLASS_REG: Once = Once::new();
static WINDOWS: OnceLock<Mutex<HashMap<isize, WindowState>>> = OnceLock::new();

fn windows_map() -> &'static Mutex<HashMap<isize, WindowState>> {
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
pub struct ClientWindowHandle {
    hwnd_raw: isize,
    latest_frame: Arc<Mutex<Option<DecodedFrame>>>,
}

impl ClientWindowHandle {
    pub fn present_frame(&self, frame: DecodedFrame) {
        if let Ok(mut guard) = self.latest_frame.lock() {
            *guard = Some(frame);
        }
        unsafe {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub fn set_title(&self, title: &str) {
        let wide = to_wide(title);
        unsafe {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    pub fn set_notice(&self, notice: Notice) {
        // The window's own thread does it, because the pointer lock belongs to that.
        unsafe {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            let _ = PostMessageW(hwnd, WM_NOTICE, WPARAM(notice as usize), LPARAM(0));
        }
    }

    pub fn request_close(&self) {
        unsafe {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs a dedicated native Win32 streaming window loop on the calling thread.
/// Supports unlimited open/close/reconnect cycles and multiple concurrent windows.
pub fn run_window_loop(
    title: &str,
    init_w: u32,
    init_h: u32,
    input_tx: UnboundedSender<InputEvent>,
    can_switch: bool,
    can_scale: bool,
    can_power: bool,
    quick_tx: UnboundedSender<QuickAction>,
    on_ready: impl FnOnce(ClientWindowHandle) + Send + 'static,
) -> Result<()> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = to_wide("RcsStreamWindowClass");
        let title_w = to_wide(title);

        CLASS_REG.call_once(|| {
            let icon = LoadIconW(hinstance, PCWSTR(1 as *const u16)).unwrap_or_default();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance.into(),
                hIcon: icon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });

        let latest_frame = Arc::new(Mutex::new(None));
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            init_w.clamp(640, 1600) as i32,
            init_h.clamp(360, 960) as i32,
            None,
            None,
            hinstance,
            None,
        )?;

        let hwnd_raw = hwnd.0 as isize;
        windows_map().lock().unwrap().insert(
            hwnd_raw,
            WindowState {
                latest_frame: latest_frame.clone(),
                input_tx,
                can_switch,
                can_scale,
                can_power,
                quick_tx,
                gaming_lock: false,
                held: HeldInputs::default(),
                notice: Notice::None,
            },
        );

        let rid = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        let _ = RegisterRawInputDevices(&[rid], size_of::<RAWINPUTDEVICE>() as u32);

        let _ = ShowWindow(hwnd, SW_SHOW);

        on_ready(ClientWindowHandle {
            hwnd_raw,
            latest_frame,
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        windows_map().lock().unwrap().remove(&hwnd_raw);
        Ok(())
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = hwnd.0 as isize;
    if is_reconnecting(key) {
        match msg {
            WM_KEYDOWN if wparam.0 == 0x1B => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            // Pointer lock would hide the cursor.
            WM_KEYDOWN if wparam.0 == 0x78 => return LRESULT(0),
            WM_LBUTTONUP => {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let notice = notice_rect(rect.right, rect.bottom);
                let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
                if (notice.left..notice.right).contains(&x) && (notice.top..notice.bottom).contains(&y) {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    match msg {
        WM_NOTICE => {
            let notice = match wparam.0 {
                n if n == Notice::Unstable as usize => Notice::Unstable,
                n if n == Notice::Reconnecting as usize => Notice::Reconnecting,
                _ => Notice::None,
            };
            if notice == Notice::Reconnecting {
                // Gives the mouse back for a click on the notice.
                if is_locked(key) {
                    toggle_gaming_lock(hwnd, key);
                }
                release(key, HeldInputs::release);
            }
            if let Some(state) = windows_map().lock().unwrap().get_mut(&key) {
                state.notice = notice;
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Ok(map) = windows_map().lock() {
                if let Some(state) = map.get(&key) {
                    if let Ok(frame_guard) = state.latest_frame.lock() {
                        if let Some(frame) = frame_guard.as_ref() {
                            let mut rect = RECT::default();
                            let _ = GetClientRect(hwnd, &mut rect);
                            let dst_w = (rect.right - rect.left).max(1);
                            let dst_h = (rect.bottom - rect.top).max(1);

                            let bmi = BITMAPINFO {
                                bmiHeader: BITMAPINFOHEADER {
                                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                    biWidth: frame.width as i32,
                                    biHeight: -(frame.height as i32),
                                    biPlanes: 1,
                                    biBitCount: 32,
                                    biCompression: BI_RGB.0,
                                    ..Default::default()
                                },
                                ..Default::default()
                            };
                            let _ = SetStretchBltMode(hdc, HALFTONE);
                            StretchDIBits(
                                hdc,
                                0,
                                0,
                                dst_w,
                                dst_h,
                                0,
                                0,
                                frame.width as i32,
                                frame.height as i32,
                                Some(frame.bgra.as_ptr() as *const _),
                                &bmi,
                                DIB_RGB_COLORS,
                                SRCCOPY,
                            );
                            match state.notice {
                                Notice::None => {}
                                Notice::Unstable => {
                                    let half = (dst_w / 2).min(150);
                                    let rect = RECT { left: dst_w / 2 - half, top: 10, right: dst_w / 2 + half, bottom: 38 };
                                    draw_notice(hdc, rect, 5, "网络不稳定，正在等待对方回应");
                                }
                                Notice::Reconnecting => draw_notice(
                                    hdc,
                                    notice_rect(dst_w, dst_h),
                                    14,
                                    "网络中断，正在重连…\r\n点击这里或按 Esc 断开连接",
                                ),
                            }
                        }
                    }
                }
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Ok(map) = windows_map().lock() {
                if let Some(state) = map.get(&key) {
                    if !state.gaming_lock {
                        let mut rect = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rect);
                        let w = (rect.right - rect.left).max(1) as f32;
                        let h = (rect.bottom - rect.top).max(1) as f32;
                        let x = ((lparam.0 & 0xFFFF) as i16 as f32 / w).clamp(0.0, 1.0);
                        let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / h).clamp(0.0, 1.0);
                        let _ = state.input_tx.send(InputEvent::MouseMoveAbsolute { x, y });
                    }
                }
            }
            return LRESULT(0);
        }
        WM_INPUT => {
            if let Ok(map) = windows_map().lock() {
                if let Some(state) = map.get(&key) {
                    if state.gaming_lock {
                        let mut size = 0u32;
                        let hraw = HRAWINPUT(lparam.0 as *mut _);
                        GetRawInputData(
                            hraw,
                            RID_INPUT,
                            None,
                            &mut size,
                            size_of::<RAWINPUTHEADER>() as u32,
                        );
                        if size as usize >= size_of::<RAWINPUTHEADER>() {
                            let mut buf = vec![0u8; size as usize];
                            let read = GetRawInputData(
                                hraw,
                                RID_INPUT,
                                Some(buf.as_mut_ptr() as *mut _),
                                &mut size,
                                size_of::<RAWINPUTHEADER>() as u32,
                            );
                            if read != u32::MAX {
                                let raw = &*(buf.as_ptr() as *const RAWINPUT);
                                if raw.header.dwType == RIM_TYPEMOUSE.0 {
                                    let dx = raw.data.mouse.lLastX;
                                    let dy = raw.data.mouse.lLastY;
                                    if dx != 0 || dy != 0 {
                                        let _ = state
                                            .input_tx
                                            .send(InputEvent::MouseMoveRelative { dx, dy });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => send_btn(hwnd, MouseButton::Left, true),
        WM_LBUTTONUP => send_btn(hwnd, MouseButton::Left, false),
        WM_RBUTTONDOWN => send_btn(hwnd, MouseButton::Right, true),
        WM_RBUTTONUP => send_btn(hwnd, MouseButton::Right, false),
        WM_MBUTTONDOWN => send_btn(hwnd, MouseButton::Middle, true),
        WM_MBUTTONUP => send_btn(hwnd, MouseButton::Middle, false),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let btn = if xbtn == 1 {
                MouseButton::Back
            } else {
                MouseButton::Forward
            };
            send_btn(hwnd, btn, msg == WM_XBUTTONDOWN);
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let dy = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            send_ev(key, InputEvent::MouseWheel { dx: 0, dy });
            return LRESULT(0);
        }
        WM_MOUSEHWHEEL => {
            let dx = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            send_ev(key, InputEvent::MouseWheel { dx, dy: 0 });
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if matches!(vk, 0x77 | 0x78) {
                if lparam.0 & (1 << 30) == 0 {
                    if vk == 0x77 {
                        show_controls(hwnd, key);
                    } else {
                        toggle_gaming_lock(hwnd, key);
                    }
                }
                return LRESULT(0);
            }
            if let Some(hid) = win_vk_to_hid(vk) {
                send_ev(
                    key,
                    InputEvent::Key {
                        hid_usage: hid,
                        pressed: true,
                    },
                );
            }
            return LRESULT(0);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if matches!(vk, 0x77 | 0x78) {
                return LRESULT(0);
            }
            if let Some(hid) = win_vk_to_hid(vk) {
                send_ev(
                    key,
                    InputEvent::Key {
                        hid_usage: hid,
                        pressed: false,
                    },
                );
            }
            return LRESULT(0);
        }
        // From here on, releases go to another window.
        WM_KILLFOCUS => {
            // Otherwise the mouse would go on moving the remote pointer.
            if is_locked(key) {
                toggle_gaming_lock(hwnd, key);
            }
            release(key, HeldInputs::release);
        }
        WM_CAPTURECHANGED if lparam.0 != key => release(key, HeldInputs::release_buttons),
        WM_CLOSE => {
            release(key, HeldInputs::release);
            let _ = ClipCursor(None);
            ShowCursor(true);
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// TrackPopupMenu runs a nested message loop. Never hold the window map lock here.
unsafe fn show_controls(hwnd: HWND, key: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, TrackPopupMenu, MF_SEPARATOR, MF_STRING,
        TPM_RETURNCMD, TPM_NONOTIFY,
    };
    let Ok(menu) = CreatePopupMenu() else { return };
    // The menu gets the keyboard and the mouse until it closes.
    release(key, HeldInputs::release);
    let locked = is_locked(key);
    if locked {
        toggle_gaming_lock(hwnd, key);
    }
    for (id, label) in [
        (1, "自动码率（主机上限）"),
        (2, "省流量 · 4 Mbps"),
        (3, "办公 · 8 Mbps"),
        (4, "均衡 · 12 Mbps"),
        (5, "高清 · 20 Mbps"),
        (0, ""),
        (20, "原画分辨率"),
        (21, "最高 1440p"),
        (22, "最高 1080p"),
        (23, "最高 720p"),
        (0, ""),
        (10, "切换到下一台显示器"),
        (6, "刷新画面"),
        (7, "切换静音"),
        (8, "切换指针锁定    F9"),
        (11, "让对方电脑睡眠…"),
        (12, "重启对方电脑…"),
        (9, "断开连接"),
    ] {
        if id == 10 && !windows_map().lock().unwrap().get(&key).is_some_and(|s| s.can_switch) { continue; }
        if (11..=12).contains(&id) && !windows_map().lock().unwrap().get(&key).is_some_and(|s| s.can_power) { continue; }
        if id >= 20 && !windows_map().lock().unwrap().get(&key).is_some_and(|s| s.can_scale) { continue; }
        let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING };
        let _ = AppendMenuW(menu, flags, id, PCWSTR(to_wide(label).as_ptr()));
    }
    let mut point = POINT { x: 16, y: 16 };
    let _ = ClientToScreen(hwnd, &mut point);
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, point.x, point.y, 0, hwnd, None).0;
    let _ = DestroyMenu(menu);
    if locked {
        toggle_gaming_lock(hwnd, key);
    }
    let action = match id {
        1..=5 => QuickAction::Limit([0, 4000, 8000, 12000, 20000][id as usize - 1]),
        20..=23 => QuickAction::MaxHeight([0, 1440, 1080, 720][id as usize - 20]),
        10 => return send_ev(key, InputEvent::NextDisplay),
        11 if confirmed(hwnd, "对方电脑会进入睡眠，连接随即断开。\n\n睡眠后无法远程唤醒，需要有人在电脑前按键盘或电源键。确定吗？") => {
            QuickAction::Power(rcs_protocol::PowerAction::Sleep)
        }
        12 if confirmed(hwnd, "对方电脑会重新启动，连接随即断开。请先保存文件；有未保存的内容时，重启可能停下来等人处理。\n\n重启后需要登录系统并运行 RCS，才能再次连接。确定吗？") => {
            QuickAction::Power(rcs_protocol::PowerAction::Restart)
        }
        6 => QuickAction::Refresh,
        7 => QuickAction::ToggleAudio,
        8 => return toggle_gaming_lock(hwnd, key),
        9 => {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            return;
        }
        _ => return,
    };
    if let Some(state) = windows_map().lock().unwrap().get(&key) {
        let _ = state.quick_tx.send(action);
    }
}

unsafe fn confirmed(hwnd: HWND, question: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO};
    let (text, title) = (to_wide(question), to_wide("RCS"));
    MessageBoxW(hwnd, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
}

fn is_reconnecting(key: isize) -> bool {
    windows_map().lock().unwrap().get(&key).is_some_and(|s| s.notice == Notice::Reconnecting)
}

/// Of [`Notice::Reconnecting`].
fn notice_rect(width: i32, height: i32) -> RECT {
    let (half, top) = ((width / 2 - 8).clamp(1, 190), (height / 2 - 34).max(0));
    RECT { left: width / 2 - half, top, right: width / 2 + half, bottom: top + 68 }
}

unsafe fn draw_notice(hdc: HDC, mut rect: RECT, padding: i32, text: &str) {
    let brush = CreateSolidBrush(COLORREF(0x30_24_20));
    FillRect(hdc, &rect, brush);
    let _ = DeleteObject(brush);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(0xFF_FF_FF));
    rect.top += padding;
    let mut text: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut text, &mut rect, DT_CENTER | DT_NOPREFIX);
}

fn is_locked(key: isize) -> bool {
    windows_map().lock().unwrap().get(&key).is_some_and(|s| s.gaming_lock)
}

unsafe fn toggle_gaming_lock(hwnd: HWND, key: isize) {
    release(key, HeldInputs::release);
    if let Ok(mut map) = windows_map().lock() {
        if let Some(state) = map.get_mut(&key) {
            state.gaming_lock = !state.gaming_lock;
            if state.gaming_lock {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let mut tl = POINT {
                    x: rect.left,
                    y: rect.top,
                };
                let mut br = POINT {
                    x: rect.right,
                    y: rect.bottom,
                };
                let _ = ClientToScreen(hwnd, &mut tl);
                let _ = ClientToScreen(hwnd, &mut br);
                let clip = RECT {
                    left: tl.x,
                    top: tl.y,
                    right: br.x,
                    bottom: br.y,
                };
                let _ = ClipCursor(Some(&clip));
                ShowCursor(false);
            } else {
                let _ = ClipCursor(None);
                ShowCursor(true);
            }
        }
    }
}

/// Captures the mouse while a button is held, so that its release arrives outside the window too.
unsafe fn send_btn(hwnd: HWND, button: MouseButton, pressed: bool) {
    let key = hwnd.0 as isize;
    let has_buttons = || windows_map().lock().unwrap().get(&key).is_some_and(|s| s.held.has_buttons());
    let before = has_buttons();
    send_ev(key, InputEvent::MouseButton { button, pressed });
    // Both calls may run `wnd_proc`, which locks the map.
    match (before, has_buttons()) {
        (false, true) => {
            SetCapture(hwnd);
        }
        (true, false) => {
            let _ = ReleaseCapture();
        }
        _ => {}
    }
}

fn send_ev(key: isize, event: InputEvent) {
    if let Ok(mut map) = windows_map().lock() {
        if let Some(state) = map.get_mut(&key) {
            if state.notice != Notice::Reconnecting && state.held.update(&event) {
                let _ = state.input_tx.send(event);
            }
        }
    }
}

/// Sends the releases that `take` returns.
fn release(key: isize, take: fn(&mut HeldInputs) -> Vec<InputEvent>) {
    if let Ok(mut map) = windows_map().lock() {
        if let Some(state) = map.get_mut(&key) {
            for event in take(&mut state.held) {
                let _ = state.input_tx.send(event);
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
