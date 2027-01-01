//! Desktop sizes that the monitor does not list, through NVIDIA's driver. The monitor keeps
//! getting its own signal and the graphics card scales the desktop, so its picture stays valid.
//! Layouts and numbers are those of NVIDIA's published `nvapi.h` and `nvapi_interface.h`.

use crate::screen_shape::Size;
use anyhow::{anyhow, ensure, Context, Result};
use std::ffi::{c_char, c_void, CString};
use std::mem::{size_of, transmute, zeroed};
use windows::core::{s, w};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

const INITIALIZE: u32 = 0x0150_e828;
const DISPLAY_ID: u32 = 0xae45_7190;
const GET_TIMING: u32 = 0x1751_67e9;
const TRY_CUSTOM: u32 = 0x1f7d_b630;
const REVERT_TRIAL: u32 = 0xcbbd_40f0;
const TIMING_CURRENT: u32 = 0;
const FORMAT_A8R8G8B8: u32 = 21;

#[repr(C)]
#[derive(Clone, Copy)]
struct TimingExtra {
    flag: u32,
    rr: u16,
    rrx1k: u32,
    aspect: u32,
    rep: u16,
    status: u32,
    name: [u8; 40],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timing {
    h_visible: u16,
    h_border: u16,
    h_front_porch: u16,
    h_sync_width: u16,
    h_total: u16,
    h_sync_pol: u8,
    v_visible: u16,
    v_border: u16,
    v_front_porch: u16,
    v_sync_width: u16,
    v_total: u16,
    v_sync_pol: u8,
    interlaced: u16,
    pclk: u32,
    extra: TimingExtra,
}

#[repr(C)]
struct TimingInput {
    version: u32,
    width: u32,
    height: u32,
    rr: f32,
    flag: [u32; 3],
    kind: u32,
}

#[repr(C)]
struct CustomDisplay {
    version: u32,
    width: u32,
    height: u32,
    depth: u32,
    color_format: u32,
    partition: [f32; 4],
    x_ratio: f32,
    y_ratio: f32,
    timing: Timing,
    hardware_only: u32,
}

const fn version<T>() -> u32 {
    size_of::<T>() as u32 | (1 << 16)
}

const _: () = assert!(size_of::<Timing>() == 96 && size_of::<CustomDisplay>() == 144);

pub struct Nvidia {
    query: unsafe extern "C" fn(u32) -> *const c_void,
    display: u32,
}

fn check(what: &str, status: i32) -> Result<()> {
    ensure!(status == 0, "{what}: NVAPI {status}");
    Ok(())
}

impl Nvidia {
    /// `device` is the Windows name, such as `\\.\DISPLAY1`.
    pub fn open(device: &str) -> Result<Self> {
        unsafe {
            let library = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .context("no NVIDIA driver")?;
            let query = GetProcAddress(library, s!("nvapi_QueryInterface")).context("nvapi_QueryInterface")?;
            let mut nvidia = Self { query: transmute::<_, unsafe extern "C" fn(u32) -> *const c_void>(query), display: 0 };
            let initialize: unsafe extern "C" fn() -> i32 = transmute(nvidia.function(INITIALIZE)?);
            check("initialize", initialize())?;
            let name = CString::new(device)?;
            let display_id: unsafe extern "C" fn(*const c_char, *mut u32) -> i32 =
                transmute(nvidia.function(DISPLAY_ID)?);
            check("display id", display_id(name.as_ptr(), &mut nvidia.display))?;
            Ok(nvidia)
        }
    }

    unsafe fn function(&self, id: u32) -> Result<*const c_void> {
        let found = (self.query)(id);
        if found.is_null() { Err(anyhow!("NVAPI function {id:#x} is missing")) } else { Ok(found) }
    }

    /// The signal the monitor gets now. Changes nothing.
    fn current_timing(&self, size: Size, hz: u32) -> Result<Timing> {
        unsafe {
            let get: unsafe extern "C" fn(u32, *mut TimingInput, *mut Timing) -> i32 =
                transmute(self.function(GET_TIMING)?);
            let mut input = TimingInput {
                version: version::<TimingInput>(),
                width: size.0,
                height: size.1,
                rr: hz as f32,
                flag: [0; 3],
                kind: TIMING_CURRENT,
            };
            let mut timing: Timing = zeroed();
            check("timing", get(self.display, &mut input, &mut timing))?;
            ensure!(
                (u32::from(timing.h_visible), u32::from(timing.v_visible)) == size && timing.pclk > 0,
                "unexpected timing {}x{}", timing.h_visible, timing.v_visible
            );
            Ok(timing)
        }
    }

    /// Shows a desktop of `size` until [`Self::revert`]. `native` is the mode in use now. The
    /// driver forgets it on its own when the computer restarts.
    pub fn try_size(&self, size: Size, native: Size, hz: u32) -> Result<()> {
        let timing = self.current_timing(native, hz)?;
        unsafe {
            let try_custom: unsafe extern "C" fn(*mut u32, u32, *mut CustomDisplay) -> i32 =
                transmute(self.function(TRY_CUSTOM)?);
            // Without a way back, do not start.
            self.function(REVERT_TRIAL)?;
            let mut custom = CustomDisplay {
                version: version::<CustomDisplay>(),
                width: size.0,
                height: size.1,
                depth: 32,
                color_format: FORMAT_A8R8G8B8,
                partition: [0.0, 0.0, 1.0, 1.0],
                x_ratio: 1.0,
                y_ratio: 1.0,
                timing,
                hardware_only: 0,
            };
            let mut display = self.display;
            check("custom size", try_custom(&mut display, 1, &mut custom))
        }
    }

    pub fn revert(&self) -> Result<()> {
        unsafe {
            let revert: unsafe extern "C" fn(*mut u32, u32) -> i32 = transmute(self.function(REVERT_TRIAL)?);
            let mut display = self.display;
            check("revert", revert(&mut display, 1))
        }
    }
}

#[cfg(test)]
mod tests {
    /// Reads only. Needs an NVIDIA card and the signed-in desktop.
    #[test]
    #[ignore]
    fn reads_the_current_signal() {
        let screen = crate::host::screen::Screen::new(r"\\.\DISPLAY1");
        let (size, hz) = screen.current().unwrap();
        let timing = super::Nvidia::open(r"\\.\DISPLAY1").unwrap().current_timing(size, hz).unwrap();
        println!("signal {}x{} total {}x{} clock {}0 kHz rate {}", timing.h_visible, timing.v_visible,
            timing.h_total, timing.v_total, timing.pclk, timing.extra.rrx1k);
    }
}
