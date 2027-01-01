//! The icon next to the clock. Closing the main window only hides it; this brings it back.

use super::UserEvent;
use std::cell::{Cell, RefCell};
use tao::event_loop::EventLoopProxy;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyMenu, FindWindowW, GetCursorPos, GetSystemMetrics,
    LoadImageW, PostMessageW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    TrackPopupMenu, ASFW_ANY, HICON, IMAGE_ICON, LR_SHARED, MF_SEPARATOR, MF_STRING, MSGFLT_ALLOW,
    SM_CXSMICON, SM_CYSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE,
    WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
};

const CLASS: PCWSTR = w!("RcsTrayWindow");
const WM_TRAY: u32 = WM_APP + 1;
const WM_REVEAL: u32 = WM_APP + 2;
const MENU_OPEN: usize = 1;
const MENU_QUIT: usize = 2;

thread_local! {
    static PROXY: RefCell<Option<EventLoopProxy<UserEvent>>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static SHOWN: Cell<bool> = const { Cell::new(false) };
    static HINT_GIVEN: Cell<bool> = const { Cell::new(false) };
}

/// Whether RCS already runs on this desktop. With `show`, its window is brought to the front.
pub fn already_running(show: bool) -> bool {
    unsafe {
        let Ok(hwnd) = FindWindowW(CLASS, None) else {
            return false;
        };
        if show {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = PostMessageW(hwnd, WM_REVEAL, WPARAM(0), LPARAM(0));
        }
        true
    }
}

pub struct Tray(HWND);

impl Tray {
    /// Must be called on the thread that runs the event loop.
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> windows::core::Result<Self> {
        unsafe {
            PROXY.set(Some(proxy));
            let instance = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance.into(),
                lpszClassName: CLASS,
                ..Default::default()
            });
            // Not a message-only window: those do not get "TaskbarCreated".
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0), CLASS, w!("RCS"), WS_POPUP, 0, 0, 0, 0, None, None, instance, None,
            )?;
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            TASKBAR_CREATED.set(created);
            // RCS may run as administrator, while the taskbar never does.
            for msg in [WM_TRAY, WM_REVEAL, created] {
                let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
            }
            add(hwnd);
            Ok(Self(hwnd))
        }
    }

    /// False if there is no icon to bring the window back with.
    pub fn is_shown(&self) -> bool {
        SHOWN.get() || add(self.0)
    }

    /// Says once where the window went.
    pub fn explain_hidden(&self) {
        if HINT_GIVEN.replace(true) {
            return;
        }
        let mut data = icon_data(self.0);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO;
        copy_text(&mut data.szInfoTitle, "RCS 仍在后台运行");
        copy_text(&mut data.szInfo, "点托盘图标可以重新打开，右键可以退出。");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    pub fn remove(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(self.0));
        }
        SHOWN.set(false);
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn copy_text(to: &mut [u16], text: &str) {
    let room = to.len() - 1;
    for (slot, unit) in to[..room].iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
}

fn add(hwnd: HWND) -> bool {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    copy_text(&mut data.szTip, "RCS 远程");
    let shown = unsafe {
        if let Ok(instance) = GetModuleHandleW(None) {
            data.hIcon = LoadImageW(
                instance,
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            )
            .map(|h| HICON(h.0))
            .unwrap_or_default();
        }
        Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    };
    SHOWN.set(shown);
    shown
}

fn send(event: UserEvent) {
    PROXY.with_borrow(|p| {
        if let Some(p) = p {
            let _ = p.send_event(event);
        }
    });
}

unsafe fn show_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("打开 RCS"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("退出（停止被控）"));
    let mut at = POINT::default();
    let _ = GetCursorPos(&mut at);
    // Without these two a click elsewhere would not close the menu.
    let _ = SetForegroundWindow(hwnd);
    let chosen = TrackPopupMenu(
        menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    match chosen.0 as usize {
        MENU_OPEN => send(UserEvent::ShowWindow),
        MENU_QUIT => send(UserEvent::Quit),
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp.0 as u32 {
            WM_LBUTTONUP => send(UserEvent::ShowWindow),
            WM_RBUTTONUP => show_menu(hwnd),
            _ => {}
        },
        WM_REVEAL => send(UserEvent::ShowWindow),
        // Explorer started, or started again, and forgot every icon.
        m if m != 0 && m == TASKBAR_CREATED.get() => {
            add(hwnd);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}
