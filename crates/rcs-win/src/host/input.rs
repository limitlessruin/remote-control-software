use rcs_protocol::{hid_to_win_vk, InputEvent, MouseButton};
use std::mem::size_of;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    VIRTUAL_KEY,
};

pub fn inject_input(event: &InputEvent, screen: windows::Win32::Foundation::RECT) {
    match event {
        InputEvent::MouseMoveAbsolute { x, y } => {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            };
            let map = |v: f32, first: i32, end: i32, origin, size| unsafe {
                let pixel = first + (v.clamp(0.0, 1.0) * (end - first - 1) as f32).round() as i32;
                let offset = pixel - GetSystemMetrics(origin);
                ((offset as f64 + 0.5) * 65536.0 / GetSystemMetrics(size).max(1) as f64)
                    .clamp(0.0, 65535.0) as i32
            };
            let nx = map(*x, screen.left, screen.right, SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN);
            let ny = map(*y, screen.top, screen.bottom, SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN);
            send_mouse(
                nx,
                ny,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            );
        }
        InputEvent::MouseMoveRelative { dx, dy } => {
            send_mouse(*dx, *dy, 0, MOUSEEVENTF_MOVE);
        }
        InputEvent::MouseButton { button, pressed } => {
            let (flags, data) = match (button, *pressed) {
                (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, 1),
                (MouseButton::Back, false) => (MOUSEEVENTF_XUP, 1),
                (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, 2),
                (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, 2),
            };
            send_mouse(0, 0, data, flags);
        }
        InputEvent::MouseWheel { dx, dy } => {
            if *dy != 0 {
                send_mouse(0, 0, *dy as u32, MOUSEEVENTF_WHEEL);
            }
            if *dx != 0 {
                send_mouse(0, 0, *dx as u32, MOUSEEVENTF_HWHEEL);
            }
        }
        InputEvent::Key { hid_usage, pressed } => {
            if let Some(vk) = hid_to_win_vk(*hid_usage) {
                send_key(vk, *pressed);
            }
        }
        InputEvent::NextDisplay => {}
        InputEvent::Gamepad(_) => {
            // Phase 2: ViGEmBus virtual Xbox 360 / DualShock 4 controller injection
        }
    }
}

fn send_mouse(
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn send_key(vk: u16, pressed: bool) {
    unsafe {
        let scan = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16;
        let mut flags = KEYEVENTF_SCANCODE;
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        if is_extended_vk(vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: if scan == 0 { VIRTUAL_KEY(vk) } else { VIRTUAL_KEY(0) },
                    wScan: scan,
                    dwFlags: if scan == 0 {
                        if pressed { Default::default() } else { KEYEVENTF_KEYUP }
                    } else {
                        flags
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0xA3 | 0xA5 | 0x2C
    )
}
