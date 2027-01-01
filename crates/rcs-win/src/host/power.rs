//! Puts this computer to sleep or restarts it for a client.

use crate::log_store::LogStore;
use anyhow::{ensure, Context, Result};
use rcs_protocol::PowerAction;
use std::os::windows::process::CommandExt;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, CREATE_NO_WINDOW};

pub fn run(action: PowerAction, logs: LogStore) {
    std::thread::spawn(move || {
        // The client says goodbye first, so it does not try to reconnect.
        std::thread::sleep(Duration::from_millis(1500));
        let result = match action {
            PowerAction::Sleep => sleep(),
            PowerAction::Restart => restart(),
        };
        if let Err(err) = result {
            logs.warn(format!("无法执行电源操作: {err:#}"));
        }
    });
}

fn sleep() -> Result<()> {
    unsafe {
        allow_shutdown()?;
        ensure!(SetSuspendState(false, false, false).as_bool(), "睡眠失败: {:?}", GetLastError());
    }
    Ok(())
}

/// Not forced: a program with unsaved work may stop it, which is better than losing the work.
fn restart() -> Result<()> {
    let status = std::process::Command::new("shutdown.exe")
        .args(["/r", "/t", "0"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .context("shutdown.exe")?;
    ensure!(status.success(), "重启失败: {status}");
    Ok(())
}

/// Every user has this privilege, but it has to be switched on.
unsafe fn allow_shutdown() -> Result<()> {
    let mut token = HANDLE::default();
    OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
    let mut id = LUID::default();
    let adjusted = LookupPrivilegeValueW(PCWSTR::null(), w!("SeShutdownPrivilege"), &mut id).and_then(|()| {
        let wanted = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES { Luid: id, Attributes: SE_PRIVILEGE_ENABLED }],
        };
        AdjustTokenPrivileges(token, false, Some(&wanted), 0, None, None)
    });
    // It reports success even if it changed nothing.
    let error = GetLastError();
    let _ = CloseHandle(token);
    adjusted?;
    ensure!(error == ERROR_SUCCESS, "没有电源权限: {error:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn may_ask_for_sleep() {
        unsafe { super::allow_shutdown() }.unwrap();
    }
}
