//! Shortcuts that work while a game has the keyboard. They are active as long as Lith runs.
use crate::backend::Command;
use crate::status::Board;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

pub const SAVE: usize = 0;
pub const TOGGLE: usize = 1;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hotkey {
    /// What the desktop really assigned, which can differ from the setting.
    pub assigned: Option<String>,
    pub problem: Option<String>,
}

/// Ignores a key that repeats because it is held down.
#[derive(Default)]
struct Held(Option<Instant>);

impl Held {
    /// How long after a press another one is the same key still being held. Some desktops never
    /// report the release. Windows does not repeat held keys, but letting go of a modifier can.
    const PAUSE: Duration = Duration::from_millis(if cfg!(windows) { 150 } else { 900 });

    /// Whether this is a new press.
    fn press(&mut self, now: Instant) -> bool {
        let repeated = self
            .0
            .is_some_and(|last| now.duration_since(last) < Self::PAUSE);
        self.0 = Some(now);
        !repeated
    }

    #[cfg(any(unix, test))]
    fn release(&mut self) {
        self.0 = None;
    }
}

fn act(index: usize, sender: &mpsc::UnboundedSender<Command>) -> bool {
    let command = if index == SAVE {
        Command::Save(None)
    } else {
        Command::Toggle
    };
    sender.send(command).is_ok()
}

/// Modifiers and a Windows virtual key.
#[cfg(any(windows, test))]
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

/// A shortcut as the portal writes it: `Alt+f9` becomes `ALT+F9`.
#[cfg(any(unix, test))]
fn portal_trigger(trigger: &str) -> String {
    let mut parts: Vec<_> = trigger
        .split('+')
        .map(|part| part.trim().to_owned())
        .collect();
    let last = parts.len() - 1;
    for (index, part) in parts.iter_mut().enumerate() {
        let upper = part.to_ascii_uppercase();
        let function_key = upper
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok());
        if index < last || function_key {
            *part = match upper.as_str() {
                "WIN" | "META" | "SUPER" => "LOGO".into(),
                _ => upper,
            };
        } else if part.len() == 1 {
            // Keys are named as on X11, where letters are lower case.
            *part = part.to_ascii_lowercase();
        }
    }
    parts.join("+")
}

#[cfg(unix)]
const COMMANDS: [&str; 2] = ["lith-client save", "lith-client toggle"];

/// Keep both shortcuts registered until `stop`, also when the desktop's portal restarts.
#[cfg(unix)]
pub async fn run(
    sender: mpsc::UnboundedSender<Command>,
    triggers: [String; 2],
    mut configure: mpsc::UnboundedReceiver<()>,
    mut stop: oneshot::Receiver<()>,
    board: Arc<Board>,
) {
    loop {
        let result = tokio::select! {
            _ = &mut stop => return,
            result = portal(&sender, &triggers, &mut configure, &board) => result,
        };
        let cancelled = matches!(
            result,
            Err(ashpd::Error::Response(
                ashpd::desktop::ResponseError::Cancelled
            ))
        );
        if let Err(error) = result {
            eprintln!("Lith: global shortcuts unavailable: {error}");
        }
        {
            let mut status = board.lock();
            for (hotkey, command) in status.hotkeys.iter_mut().zip(COMMANDS) {
                *hotkey = Hotkey {
                    assigned: None,
                    problem: Some(if cancelled {
                        "You declined the shortcut. Open shortcut settings to be asked again."
                            .into()
                    } else {
                        format!(
                            "This desktop did not give Lith a global shortcut. Add one in its keyboard settings that runs: {command}"
                        )
                    }),
                };
            }
        }
        // Asking again by itself would bring a declined dialog back, also over a game.
        let after = (!cancelled).then_some(Duration::from_secs(20));
        if !wait_to_retry(after, &mut configure, &mut stop).await {
            return;
        }
    }
}

/// Wait until shortcuts should be asked for again: after a while, if at all by itself, or when
/// their settings are asked for. Returns false to give up.
#[cfg(unix)]
async fn wait_to_retry(
    after: Option<Duration>,
    configure: &mut mpsc::UnboundedReceiver<()>,
    stop: &mut oneshot::Receiver<()>,
) -> bool {
    let again = tokio::select! {
        _ = stop => false,
        Some(()) = configure.recv() => true,
        () = tokio::time::sleep(after.unwrap_or_default()), if after.is_some() => true,
    };
    // Clicks that piled up must not open an editor later.
    while configure.try_recv().is_ok() {}
    again
}

#[cfg(unix)]
async fn portal(
    sender: &mpsc::UnboundedSender<Command>,
    triggers: &[String; 2],
    configure: &mut mpsc::UnboundedReceiver<()>,
    board: &Board,
) -> Result<(), ashpd::Error> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
    use futures_util::StreamExt;
    const IDS: [&str; 2] = ["save_clip", "toggle_replay"];
    const NAMES: [&str; 2] = ["Save a replay", "Turn instant replay on or off"];
    let index = |id: &str| IDS.iter().position(|known| *known == id);
    let show = |shortcuts: &[Shortcut]| {
        let mut status = board.lock();
        for (hotkey, id) in status.hotkeys.iter_mut().zip(IDS) {
            let assigned = shortcuts
                .iter()
                .find(|shortcut| shortcut.id() == id)
                .map(|shortcut| shortcut.trigger_description().trim().to_owned())
                .filter(|trigger| !trigger.is_empty());
            *hotkey = Hotkey {
                problem: assigned.is_none().then(|| {
                    "No key is assigned. It may already be used by something else.".into()
                }),
                assigned,
            };
        }
    };

    let shortcuts = GlobalShortcuts::new().await?;
    let session = shortcuts.create_session().await?;
    let mut pressed = shortcuts.receive_activated().await?;
    let mut released = shortcuts.receive_deactivated().await?;
    let mut changed = shortcuts.receive_shortcuts_changed().await?;
    let wanted = triggers.each_ref().map(|trigger| portal_trigger(trigger));
    let new: Vec<_> = (0..2)
        .map(|index| {
            NewShortcut::new(IDS[index], NAMES[index]).preferred_trigger(wanted[index].as_str())
        })
        .collect();
    let bound = shortcuts
        .bind_shortcuts(&session, &new, None)
        .await?
        .response()?;
    show(bound.shortcuts());
    let mut held = [Held::default(), Held::default()];
    loop {
        tokio::select! {
            event = pressed.next() => {
                let Some(event) = event else { break };
                if let Some(index) = index(event.shortcut_id())
                    && held[index].press(Instant::now())
                    && !act(index, sender)
                {
                    break;
                }
            }
            event = released.next() => {
                let Some(event) = event else { break };
                if let Some(index) = index(event.shortcut_id()) {
                    held[index].release();
                }
            }
            event = changed.next() => {
                let Some(event) = event else { break };
                show(event.shortcuts());
            }
            Some(()) = configure.recv() => {
                // Only newer desktops can open their own editor for an app's shortcuts.
                let options = std::collections::HashMap::<&str, ashpd::zbus::zvariant::Value>::new();
                let opened = shortcuts
                    .call_method("ConfigureShortcuts", &(&session, "", options))
                    .await;
                if let Err(error) = opened {
                    eprintln!("Lith: the desktop has no shortcut editor for apps: {error}");
                    board.lock().note(
                        "Change this in your desktop's keyboard settings, under Lith.",
                    );
                }
            }
        }
    }
    let _ = session.close().await;
    Ok(())
}

#[cfg(windows)]
pub async fn run(
    sender: mpsc::UnboundedSender<Command>,
    triggers: [String; 2],
    _configure: mpsc::UnboundedReceiver<()>,
    mut stop: oneshot::Receiver<()>,
    board: Arc<Board>,
) {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

    struct Registration(i32);
    impl Drop for Registration {
        fn drop(&mut self) {
            unsafe { UnregisterHotKey(null_mut(), self.0) };
        }
    }
    let worker = tokio::task::spawn_blocking(move || {
        let mut message = MSG::default();
        // Associate the shortcuts with this worker's message queue.
        unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, 0) };
        let mut registrations = Vec::new();
        for (index, trigger) in triggers.iter().enumerate() {
            let result = parse(trigger).and_then(|(modifiers, key)| {
                let id = index as i32 + 1;
                if unsafe { RegisterHotKey(null_mut(), id, modifiers | MOD_NOREPEAT, key) } == 0 {
                    let error = std::io::Error::last_os_error();
                    return Err(format!(
                        "{trigger} is taken by another program. Choose a different one. ({error})"
                    ));
                }
                registrations.push(Registration(id));
                Ok(())
            });
            board.lock().hotkeys[index] = Hotkey {
                assigned: result.is_ok().then(|| trigger.clone()),
                problem: result.err(),
            };
        }
        let mut held = [Held::default(), Held::default()];
        while matches!(
            stop.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ) {
            if unsafe { PeekMessageW(&mut message, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }
                != 0
            {
                let index = message.wParam.wrapping_sub(1);
                // Windows does not repeat it, but letting go of a second modifier can.
                if index < 2 && held[index].press(Instant::now()) && !act(index, &sender) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let _ = worker.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_windows_hotkeys() {
        assert_eq!(parse("Ctrl + Shift + f9"), Ok((6, 0x78)));
        assert_eq!(parse("Alt+F9"), Ok((1, 0x78)));
        assert_eq!(parse("Alt+7"), Ok((1, u32::from(b'7'))));
        for trigger in ["Alt+", "F12", "F25", "Ctrl+Ctrl+F9", "7", "Ctrl+F9+F10"] {
            assert!(parse(trigger).is_err(), "{trigger}");
        }
    }

    #[test]
    fn writes_shortcuts_the_way_the_portal_reads_them() {
        for (typed, portal) in [
            ("F9", "F9"),
            ("Alt + f9", "ALT+F9"),
            ("ctrl+Win+S", "CTRL+LOGO+s"),
            ("Shift+Print", "SHIFT+Print"),
            ("", ""),
        ] {
            assert_eq!(portal_trigger(typed), portal);
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a_declined_shortcut_is_only_asked_for_again_on_request() {
        let (clicks, mut configure) = mpsc::unbounded_channel();
        let (_keep, mut stop) = oneshot::channel();
        let long = Duration::from_millis(100);
        let declined = wait_to_retry(None, &mut configure, &mut stop);
        assert!(tokio::time::timeout(long, declined).await.is_err());
        clicks.send(()).unwrap();
        clicks.send(()).unwrap();
        assert!(wait_to_retry(None, &mut configure, &mut stop).await);
        assert!(configure.try_recv().is_err(), "one question, not two");
        let soon = Some(Duration::from_millis(1));
        assert!(wait_to_retry(soon, &mut configure, &mut stop).await);
    }

    #[test]
    fn a_held_key_counts_once() {
        let mut held = Held::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(held.press(at(0)));
        if cfg!(windows) {
            assert!(!held.press(at(20)), "a second modifier was let go");
            assert!(held.press(at(400)), "pressed again quickly");
            return;
        }
        // The first repeat comes later than the ones after it.
        for ms in (600..5000).step_by(40) {
            assert!(!held.press(at(ms)));
        }
        held.release();
        assert!(held.press(at(5010)));
        assert!(held.press(at(6000)), "a release that was never reported");
    }
}
