//! Starts RCS at sign-in with a scheduled task. The "Run" registry key cannot start a program as
//! administrator, which RCS needs to control other administrator programs.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TASK: &str = "RCS Autostart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> std::io::Result<Output> {
    // The full path, so that a file beside RCS.exe cannot take its place.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(PathBuf::from(root).join(r"System32\schtasks.exe"))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

pub fn is_enabled() -> bool {
    schtasks(&["/query", "/tn", TASK]).is_ok_and(|o| o.status.success())
}

pub fn set(enabled: bool) -> Result<(), &'static str> {
    const FAILED: &str = "没能修改开机启动，请以管理员身份打开 RCS 后再试";
    let output = if enabled {
        let exe = std::env::current_exe().map_err(|_| FAILED)?;
        let user = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").map_err(|_| FAILED)?,
            std::env::var("USERNAME").map_err(|_| FAILED)?
        );
        let file = std::env::temp_dir().join(format!("rcs-autostart-{}.xml", std::process::id()));
        let bytes: Vec<u8> = std::iter::once(0xFEFF)
            .chain(task_xml(&exe, &user).encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&file, bytes).map_err(|_| FAILED)?;
        let output = schtasks(&["/create", "/f", "/tn", TASK, "/xml", &file.to_string_lossy()]);
        let _ = std::fs::remove_file(&file);
        output
    } else {
        schtasks(&["/delete", "/f", "/tn", TASK])
    };
    match output {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err(FAILED),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Spelled out because a task made from plain arguments stops after three days and on battery.
fn task_xml(exe: &Path, user: &str) -> String {
    let dir = escape(&exe.parent().unwrap_or(Path::new("")).to_string_lossy());
    let exe = escape(&exe.to_string_lossy());
    let user = escape(user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--background</Arguments><WorkingDirectory>{dir}</WorkingDirectory></Exec></Actions>
</Task>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_keeps_running_and_escapes_the_path() {
        let xml = task_xml(Path::new(r"C:\A & B\RCS.exe"), r"PC\me");
        assert!(xml.contains(r"<Command>C:\A &amp; B\RCS.exe</Command>"));
        assert!(xml.contains(r"<WorkingDirectory>C:\A &amp; B</WorkingDirectory>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S<"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false<"));
    }
}
