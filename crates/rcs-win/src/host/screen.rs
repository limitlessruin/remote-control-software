//! Changes the size of the Windows desktop while somebody is connected, and puts it back after.
//! Nothing is saved in Windows, so a restart also brings the old size back.

use super::nvidia::Nvidia;
use crate::screen_shape::{fitted, nearest, Size};
use anyhow::{bail, ensure, Context, Result};
use rcs_protocol::{DisplayInfo, Resolution};
use std::mem::size_of;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_FULLSCREEN, CDS_TEST, CDS_TYPE, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
    ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
};

pub struct Screen {
    device: String,
    /// The size and rate to go back to. None while nothing is changed.
    original: Option<(Size, u32)>,
    nvidia: Option<Nvidia>,
}

fn mode(device: &str, index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsW(&HSTRING::from(device), index, &mut mode) }.as_bool().then_some(mode)
}

fn listed(device: &str) -> impl Iterator<Item = DEVMODEW> + '_ {
    (0..).map_while(|i| mode(device, ENUM_DISPLAY_SETTINGS_MODE(i)))
        .filter(|m| m.dmBitsPerPel == 32 && m.dmPelsWidth >= 800 && m.dmPelsHeight >= 600)
}

fn reset(device: &str) -> Result<()> {
    let result = unsafe { ChangeDisplaySettingsExW(&HSTRING::from(device), None, None, CDS_TYPE(0), None) };
    ensure!(result == DISP_CHANGE_SUCCESSFUL, "无法恢复分辨率 ({})", result.0);
    Ok(())
}

/// Exists while the size is changed, for the case that RCS is killed.
fn marker() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("RCS").join("screen-changed"))
}

/// Undoes what an earlier RCS left behind when it was killed.
pub fn restore_leftover() {
    let Some(marker) = marker() else { return };
    let Ok(device) = std::fs::read_to_string(&marker) else { return };
    if let Ok(nvidia) = Nvidia::open(&device) {
        let _ = nvidia.revert();
    }
    if reset(&device).is_ok() {
        let _ = std::fs::remove_file(marker);
    }
}

impl Screen {
    pub fn new(device: &str) -> Self {
        Self { device: device.into(), original: None, nvidia: None }
    }

    pub fn is_changed(&self) -> bool {
        self.original.is_some()
    }

    pub fn current(&self) -> Result<(Size, u32)> {
        let now = mode(&self.device, ENUM_CURRENT_SETTINGS).context("无法读取当前分辨率")?;
        Ok(((now.dmPelsWidth, now.dmPelsHeight), now.dmDisplayFrequency))
    }

    fn sizes(&self) -> Vec<Size> {
        let mut sizes: Vec<Size> = listed(&self.device).map(|m| (m.dmPelsWidth, m.dmPelsHeight)).collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        sizes.dedup();
        sizes
    }

    pub fn info(&self, error: Option<String>) -> Result<DisplayInfo> {
        let current = self.current()?.0;
        Ok(DisplayInfo {
            current,
            original: self.original.map_or(current, |(size, _)| size),
            sizes: self.sizes(),
            error,
        })
    }

    /// Returns what was chosen instead when the client's exact shape was not possible.
    pub fn set(&mut self, wanted: Resolution) -> Result<Option<String>> {
        let (original, hz) = match self.original {
            Some(original) => original,
            None => self.current()?,
        };
        match wanted {
            Resolution::Original => self.restore().map(|()| None),
            Resolution::Listed(w, h) => self.set_listed((w, h), original, hz).map(|()| None),
            Resolution::Shape(w, h) => {
                let client = (w, h);
                let exact = fitted(original, client).context("这块屏幕的比例无法跟随")?;
                let sizes = self.sizes();
                if exact == original || sizes.contains(&exact) {
                    return self.set_listed(exact, original, hz).map(|()| None);
                }
                let Err(reason) = self.set_exact(exact, original, hz) else { return Ok(None) };
                let close = nearest(&sizes, client).context("没有可用的分辨率")?;
                self.set_listed(close, original, hz)?;
                Ok(Some(format!("{reason:#}")))
            }
        }
    }

    fn begin(&mut self, original: Size, hz: u32) {
        self.original = Some((original, hz));
        if let Some(path) = marker() {
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, &self.device);
        }
    }

    fn set_exact(&mut self, size: Size, original: Size, hz: u32) -> Result<()> {
        // The signal to keep is the one of the original size.
        self.restore()?;
        let nvidia = Nvidia::open(&self.device)?;
        self.begin(original, hz);
        let tried = nvidia.try_size(size, original, hz);
        self.nvidia = Some(nvidia);
        let since = Instant::now();
        while tried.is_ok() && since.elapsed() < Duration::from_secs(3) {
            if self.current().is_ok_and(|(now, _)| now == size) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.restore()?;
        tried?;
        bail!("显卡没有切换到 {}×{}", size.0, size.1)
    }

    fn set_listed(&mut self, size: Size, original: Size, hz: u32) -> Result<()> {
        if size == original {
            return self.restore();
        }
        if self.nvidia.is_some() {
            self.restore()?;
        }
        // The usual rate if this size has it, else the highest one.
        let mut best = listed(&self.device)
            .filter(|m| (m.dmPelsWidth, m.dmPelsHeight) == size)
            .max_by_key(|m| (m.dmDisplayFrequency == hz, m.dmDisplayFrequency))
            .with_context(|| format!("显示器不支持 {}×{}", size.0, size.1))?;
        best.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
        let device = HSTRING::from(self.device.as_str());
        let change = |flags| unsafe { ChangeDisplaySettingsExW(PCWSTR(device.as_ptr()), Some(&best), None, flags, None) };
        let tested = change(CDS_TEST);
        ensure!(tested == DISP_CHANGE_SUCCESSFUL, "显示器不接受 {}×{} ({})", size.0, size.1, tested.0);
        self.begin(original, hz);
        // Windows itself undoes a change made this way when the program ends.
        let changed = change(CDS_FULLSCREEN);
        if changed != DISP_CHANGE_SUCCESSFUL {
            self.restore()?;
            bail!("切换到 {}×{} 失败 ({})", size.0, size.1, changed.0);
        }
        Ok(())
    }

    pub fn restore(&mut self) -> Result<()> {
        if let Some(nvidia) = self.nvidia.take() {
            let _ = nvidia.revert();
        }
        if self.original.is_none() {
            return Ok(());
        }
        reset(&self.device)?;
        self.original = None;
        if let Some(path) = marker() {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads and tests only. Needs the signed-in desktop.
    #[test]
    #[ignore]
    fn lists_sizes_without_changing_anything() {
        let screen = Screen::new(r"\\.\DISPLAY1");
        let before = screen.current().unwrap();
        let info = screen.info(None).unwrap();
        println!("now {before:?}, {} sizes, for an iPad {:?} or {:?}", info.sizes.len(),
            fitted(before.0, (2360, 1640)), nearest(&info.sizes, (2360, 1640)));
        assert!(info.sizes.contains(&before.0));
        let close = nearest(&info.sizes, (2360, 1640)).unwrap();
        let wanted = listed(&screen.device).find(|m| (m.dmPelsWidth, m.dmPelsHeight) == close).unwrap();
        let tested = unsafe {
            ChangeDisplaySettingsExW(&HSTRING::from(r"\\.\DISPLAY1"), Some(&wanted), None, CDS_TEST, None)
        };
        assert_eq!(tested, DISP_CHANGE_SUCCESSFUL);
        assert_eq!(screen.current().unwrap(), before);
    }

    /// Blanks the monitor for a moment. Only with the consent of whoever sits in front of it.
    #[test]
    #[ignore]
    fn switches_and_comes_back() {
        let device = r"\\.\DISPLAY1";
        let mut capturer = crate::host::capture::DxgiCapturer::new(0).unwrap();
        let mut screen = Screen::new(device);
        let before = screen.current().unwrap();
        let close = nearest(&screen.sizes(), (2360, 1640)).unwrap();
        for wanted in [Resolution::Shape(2360, 1640), Resolution::Listed(close.0, close.1)] {
            let since = Instant::now();
            let result = screen.set(wanted);
            println!("{wanted:?}: {result:?} after {:?}, now {:?}", since.elapsed(), screen.current());
            let captured = crate::host::recapture(&mut capturer);
            println!("  capture {captured:?} {}x{}", capturer.width, capturer.height);
            std::thread::sleep(Duration::from_secs(8));
            screen.restore().unwrap();
            std::thread::sleep(Duration::from_secs(3));
            println!("  back to {:?}", screen.current());
            assert_eq!(screen.current().unwrap(), before);
        }
    }

    #[test]
    #[ignore]
    fn restores_what_was_left() {
        restore_leftover();
        println!("{:?}", Screen::new(r"\\.\DISPLAY1").current());
    }
}
