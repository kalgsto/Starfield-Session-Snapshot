use std::path::Path;

pub fn set_autostart(enabled: bool) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to resolve executable path: {}", e))?;
    set_autostart_for_exe(&exe, enabled)
}

#[cfg(windows)]
fn set_autostart_for_exe(exe: &Path, enabled: bool) -> Result<String, String> {
    use winreg::enums::*;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (run_key, _) = hkcu
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map_err(|e| format!("Failed to open HKCU Run key: {}", e))?;

    const VALUE_NAME: &str = "StarfieldSessionSnapshot";
    if enabled {
        let cmd = format!("\"{}\" --minimized", exe.display());
        run_key
            .set_value(VALUE_NAME, &cmd)
            .map_err(|e| format!("Failed to set HKCU Run value: {}", e))?;
        Ok(format!("Enabled Windows login autostart (HKCU Run -> {})", cmd))
    } else {
        let _ = run_key.delete_value(VALUE_NAME);
        Ok("Disabled Windows login autostart.".to_string())
    }
}

#[cfg(target_os = "linux")]
fn set_autostart_for_exe(exe: &Path, enabled: bool) -> Result<String, String> {
    use std::path::PathBuf;
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| "Could not determine ~/.config directory".to_string())?;
    let autostart_dir = config_home.join("autostart");
    let desktop_file = autostart_dir.join("starfield-session-snapshot.desktop");

    if enabled {
        std::fs::create_dir_all(&autostart_dir)
            .map_err(|e| format!("Failed to create autostart dir: {}", e))?;
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Starfield Session Snapshot\nExec=\"{}\" --minimized\nX-GNOME-Autostart-enabled=true\nTerminal=false\n",
            exe.display()
        );
        std::fs::write(&desktop_file, content)
            .map_err(|e| format!("Failed to write desktop entry: {}", e))?;
        Ok(format!("Enabled Linux autostart ({})", desktop_file.display()))
    } else {
        if desktop_file.exists() {
            let _ = std::fs::remove_file(&desktop_file);
        }
        Ok("Disabled Linux autostart.".to_string())
    }
}

#[cfg(target_os = "macos")]
fn set_autostart_for_exe(exe: &Path, enabled: bool) -> Result<String, String> {
    use std::path::PathBuf;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "Could not determine HOME directory".to_string())?;
    let agents_dir = home.join("Library/LaunchAgents");
    let plist_path = agents_dir.join("com.kalgsto.starfield-session-snapshot.plist");

    if enabled {
        std::fs::create_dir_all(&agents_dir)
            .map_err(|e| format!("Failed to create LaunchAgents dir: {}", e))?;
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>com.kalgsto.starfield-session-snapshot</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>--minimized</string>
    </array>
    <key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
            exe.display()
        );
        std::fs::write(&plist_path, plist)
            .map_err(|e| format!("Failed to write LaunchAgent plist: {}", e))?;
        Ok(format!("Enabled macOS LaunchAgent ({})", plist_path.display()))
    } else {
        if plist_path.exists() {
            let _ = std::fs::remove_file(&plist_path);
        }
        Ok("Disabled macOS LaunchAgent.".to_string())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn set_autostart_for_exe(_exe: &Path, _enabled: bool) -> Result<String, String> {
    Err("Autostart is not supported on this OS.".to_string())
}
