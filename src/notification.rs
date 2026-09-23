/// Sends a best-effort desktop notification without blocking the TUI or making
/// request completion depend on the desktop notification service.
#[cfg(not(test))]
pub fn send(title: impl Into<String>, body: impl Into<String>) {
    let title = title.into();
    let body = body.into();
    let _ = std::thread::Builder::new()
        .name("reca-notification".into())
        .spawn(move || send_platform(&title, &body));
}

#[cfg(test)]
pub fn send(_title: impl Into<String>, _body: impl Into<String>) {}

#[cfg(all(not(test), target_os = "linux"))]
fn send_platform(title: &str, body: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["--app-name=RECA", title, body])
        .status();
}

#[cfg(all(not(test), target_os = "macos"))]
fn send_platform(title: &str, body: &str) {
    let script =
        "on run argv\n display notification (item 2 of argv) with title (item 1 of argv)\nend run";
    let _ = std::process::Command::new("osascript")
        .args(["-e", script, "--", title, body])
        .status();
}

#[cfg(all(not(test), target_os = "windows"))]
fn send_platform(title: &str, body: &str) {
    // PowerShell receives the strings as arguments, keeping chat titles and
    // model output out of the command source.
    let script = "param($title,$body); Add-Type -AssemblyName System.Windows.Forms; $n=New-Object System.Windows.Forms.NotifyIcon; $n.Icon=[System.Drawing.SystemIcons]::Information; $n.BalloonTipTitle=$title; $n.BalloonTipText=$body; $n.Visible=$true; $n.ShowBalloonTip(5000); Start-Sleep -Milliseconds 5500; $n.Dispose()";
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script, title, body])
        .status();
}

#[cfg(all(
    not(test),
    not(any(target_os = "linux", target_os = "macos", target_os = "windows"))
))]
fn send_platform(_title: &str, _body: &str) {}
