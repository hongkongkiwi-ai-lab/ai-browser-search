use anyhow::{Context, Result};
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "macos")]
const LAUNCHD_LABEL: &str = "dev.qroute.agent";

#[cfg(target_os = "macos")]
fn plist_path() -> Result<PathBuf> {
    let home = dirs::home_dir().context("Could not determine home directory")?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
pub fn install(bind: &str, port: u16) -> Result<String> {
    let exe = std::env::current_exe().context("Could not resolve current binary path")?;
    let plist = plist_path()?;
    if let Some(parent) = plist.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log_dir = crate::config::default_data_dir().join("logs");
    std::fs::create_dir_all(&log_dir)?;
    let stdout_log = log_dir.join("qroute.out.log");
    let stderr_log = log_dir.join("qroute.err.log");

    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>serve</string>
    <string>--bind</string>
    <string>{}</string>
    <string>--port</string>
    <string>{port}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&exe.display().to_string()),
        xml_escape(bind),
        xml_escape(&stdout_log.display().to_string()),
        xml_escape(&stderr_log.display().to_string())
    );
    std::fs::write(&plist, content)?;
    let _ = Command::new("launchctl")
        .args(["unload", "-w"])
        .arg(&plist)
        .output();
    let status = Command::new("launchctl")
        .args(["load", "-w"])
        .arg(&plist)
        .status()
        .context("Failed to run launchctl load")?;
    if !status.success() {
        anyhow::bail!("launchctl load exited with status {status}");
    }
    Ok(format!(
        "Installed and started launchd agent at {}",
        plist.display()
    ))
}

#[cfg(target_os = "macos")]
pub fn uninstall() -> Result<String> {
    let plist = plist_path()?;
    if plist.exists() {
        let _ = Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist)
            .output();
        std::fs::remove_file(&plist)?;
        Ok(format!("Unloaded and removed {}", plist.display()))
    } else {
        Ok("No launchd agent found to uninstall.".to_string())
    }
}

#[cfg(target_os = "linux")]
pub fn install(bind: &str, port: u16) -> Result<String> {
    let exe = std::env::current_exe().context("Could not resolve current binary path")?;
    let unit = dirs::config_dir()
        .context("Could not determine config dir")?
        .join("systemd/user/qroute.service");
    if let Some(parent) = unit.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let escaped_exe = exe.display().to_string().replace('"', "\\\"");
    let content = format!(
        "[Unit]\nDescription=qroute local smart search router\nAfter=network.target\n\n\
         [Service]\nExecStart=\"{escaped_exe}\" serve --bind {bind} --port {port}\nRestart=always\nRestartSec=2\n\n\
         [Install]\nWantedBy=default.target\n"
    );
    std::fs::write(&unit, content)?;
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    let _ = Command::new("systemctl")
        .args(["--user", "enable", "--now", "qroute.service"])
        .status();
    Ok(format!(
        "Installed systemd user service at {}",
        unit.display()
    ))
}

#[cfg(target_os = "linux")]
pub fn uninstall() -> Result<String> {
    let _ = Command::new("systemctl")
        .args(["--user", "disable", "--now", "qroute.service"])
        .status();
    let unit = dirs::config_dir()
        .context("Could not determine config dir")?
        .join("systemd/user/qroute.service");
    if unit.exists() {
        std::fs::remove_file(&unit)?;
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        Ok(format!("Removed {}", unit.display()))
    } else {
        Ok("No systemd user service found.".to_string())
    }
}

#[cfg(target_os = "windows")]
pub fn install(bind: &str, port: u16) -> Result<String> {
    let exe = std::env::current_exe().context("Could not resolve current binary path")?;
    let tr = format!("\"{}\" serve --bind {bind} --port {port}", exe.display());
    let status = Command::new("schtasks")
        .args([
            "/Create", "/F", "/SC", "ONLOGON", "/TN", "qroute", "/TR", &tr,
        ])
        .status()
        .context("Failed to create Windows scheduled task")?;
    if !status.success() {
        anyhow::bail!("schtasks exited with {status}");
    }
    Ok("Created Windows ONLOGON task 'qroute'.".to_string())
}

#[cfg(target_os = "windows")]
pub fn uninstall() -> Result<String> {
    let _ = Command::new("schtasks")
        .args(["/Delete", "/F", "/TN", "qroute"])
        .status();
    Ok("Deleted Windows scheduled task 'qroute'.".to_string())
}
