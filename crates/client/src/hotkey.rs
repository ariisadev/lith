fn parse(trigger: &str) -> Result<(u32, u32), String> {
    let invalid = || "Use Ctrl, Alt, Shift or Win with A–Z, 0–9 or F1–F24 (except F12).".to_owned();
    let mut parts = trigger.split('+').map(str::trim).peekable();
    let mut modifiers = 0;
    while let Some(part) = parts.next() {
        let part = part.to_ascii_uppercase();
        if parts.peek().is_none() {
            let bytes = part.as_bytes();
            let key = if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
                if modifiers == 0 {
                    return Err("Add a modifier to a letter or number shortcut.".into());
                }
                u32::from(bytes[0])
            } else {
                let number = part
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|&n| (1..=24).contains(&n) && n != 12)
                    .ok_or_else(invalid)?;
                0x6f + number
            };
            return Ok((modifiers, key));
        }
        let modifier = match part.as_str() {
            "ALT" => 1,
            "CTRL" => 2,
            "SHIFT" => 4,
            "WIN" => 8,
            _ => return Err(invalid()),
        };
        if modifiers & modifier != 0 {
            return Err(invalid());
        }
        modifiers |= modifier;
    }
    Err(invalid())
}

#[cfg(windows)]
pub async fn shortcut_task(
    sender: tokio::sync::mpsc::UnboundedSender<crate::Command>,
    trigger: String,
    mut stop: tokio::sync::oneshot::Receiver<()>,
    status: std::sync::Arc<std::sync::Mutex<crate::Status>>,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

    tokio::task::spawn_blocking(move || {
        let (modifiers, key) = parse(&trigger)?;
        let mut message = MSG::default();
        // Associate the hotkey with this worker's message queue.
        unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, 0) };
        if unsafe { RegisterHotKey(null_mut(), 1, modifiers | MOD_NOREPEAT, key) } == 0 {
            return Err(format!(
                "Could not register {trigger}: {}. Choose another shortcut.",
                std::io::Error::last_os_error()
            ));
        }
        struct Registration;
        impl Drop for Registration {
            fn drop(&mut self) {
                unsafe { UnregisterHotKey(null_mut(), 1) };
            }
        }
        let _registration = Registration;
        {
            let mut status = status.lock().unwrap();
            status.shortcut = "Windows global shortcut active".into();
            status.shortcut_hint = trigger;
        }
        while matches!(
            stop.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ) {
            if unsafe { PeekMessageW(&mut message, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }
                != 0
                && message.wParam == 1
                && sender.send(crate::Command::Save(None)).is_err()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_windows_hotkeys() {
        assert_eq!(parse("Ctrl + Shift + f9"), Ok((6, 0x78)));
        assert_eq!(parse("Alt+7"), Ok((1, u32::from(b'7'))));
        for trigger in ["Alt+", "F12", "F25", "Ctrl+Ctrl+F9", "7", "Ctrl+F9+F10"] {
            assert!(parse(trigger).is_err(), "{trigger}");
        }
    }
}
