//! The tray icon that keeps Lith reachable while its window is closed.
use crate::backend::Command;
use crate::status::{Board, Request, Status};
#[cfg(target_os = "linux")]
use ksni::menu::{MenuItem, StandardItem};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use tokio::sync::mpsc;

#[cfg(windows)]
pub mod windows;

/// The parts of the status that the tray shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    label: String,
    stopped: bool,
    failed: bool,
    live: bool,
    can_save: bool,
    recording: bool,
    problem: bool,
    microphone: bool,
    /// Quit was chosen and the last recordings are being finished.
    closing: bool,
    /// The window crashed and cannot be opened again.
    window_lost: bool,
}

impl From<&Status> for View {
    fn from(status: &Status) -> Self {
        let live = status.state == "Recording";
        let stopped = status.state == "Stopped";
        let failed = status.state == "Recording failed";
        let ready = status.available_seconds as u64;
        Self {
            label: if status.closing {
                "Closing, finishing your recordings".into()
            } else if live {
                format!(
                    "Instant replay is on, {}:{:02} ready",
                    ready / 60,
                    ready % 60
                )
            } else if stopped {
                "Instant replay is off".into()
            } else {
                status.state.clone()
            },
            stopped,
            failed,
            live,
            can_save: status.available_seconds > 0.0 && !status.exporting,
            recording: status.recording_seconds.is_some(),
            problem: failed || status.warning,
            microphone: status.microphone,
            closing: status.closing,
            window_lost: status.window_lost,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Open,
    Save,
    Start,
    Stop,
    Record(bool),
    Microphone(bool),
    Quit,
}

impl Action {
    fn run(self, board: &Board, sender: &mpsc::UnboundedSender<Command>) {
        let command = match self {
            Self::Open => return board.lock().requests.push(Request::Show),
            Self::Quit => {
                let mut status = board.lock();
                if !status.window_lost {
                    return status.requests.push(Request::Quit);
                }
                Command::Shutdown
            }
            Self::Save => Command::Save(None),
            Self::Start => Command::Start,
            Self::Stop => Command::Stop,
            Self::Record(on) => Command::SetRecording(on),
            Self::Microphone(on) => Command::SetMicrophone(on),
        };
        let _ = sender.send(command);
    }
}

struct Item {
    label: String,
    enabled: bool,
    action: Action,
}

/// What the menu offers below the line that says what Lith is doing, in groups.
fn menu(view: &View) -> [Vec<Item>; 2] {
    let item = |label: &str, enabled: bool, action| Item {
        label: label.into(),
        enabled: enabled && !view.closing,
        action,
    };
    [
        vec![
            if view.window_lost {
                item(
                    "The window crashed. Quit Lith, then open it again",
                    false,
                    Action::Open,
                )
            } else {
                item("Open Lith", true, Action::Open)
            },
            item("Save replay", view.can_save, Action::Save),
            if view.stopped {
                item("Turn on instant replay", true, Action::Start)
            } else if view.failed {
                item("Discard footage", true, Action::Stop)
            } else {
                item("Turn off instant replay", true, Action::Stop)
            },
            if view.recording {
                item("Stop recording", true, Action::Record(false))
            } else {
                item("Record everything", view.live, Action::Record(true))
            },
            // The settings stay as they are, so say that this is not for good.
            if view.microphone {
                item(
                    "Turn microphone off for now",
                    true,
                    Action::Microphone(false),
                )
            } else {
                item("Turn microphone on for now", true, Action::Microphone(true))
            },
        ],
        vec![item("Quit Lith", true, Action::Quit)],
    ]
}

#[cfg(target_os = "linux")]
pub struct Tray {
    pub view: View,
    pub board: Arc<Board>,
    pub sender: mpsc::UnboundedSender<Command>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "org.lith.Client".into()
    }

    fn title(&self) -> String {
        "Lith".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22, 44]
            .map(|size| ksni::Icon {
                width: size,
                height: size,
                data: icon(size, &self.view).into_flattened(),
            })
            .into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Lith".into(),
            description: self.view.label.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        Action::Open.run(&self.board, &self.sender);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![
            StandardItem {
                label: self.view.label.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        ];
        for group in menu(&self.view) {
            items.push(MenuItem::Separator);
            items.extend(group.into_iter().map(|item| {
                let action = item.action;
                StandardItem {
                    label: item.label,
                    enabled: item.enabled,
                    activate: Box::new(move |tray: &mut Self| {
                        action.run(&tray.board, &tray.sender);
                    }),
                    ..Default::default()
                }
                .into()
            }));
        }
        items
    }

    fn watcher_online(&self) {
        let mut status = self.board.lock();
        status.tray = true;
        status.tray_lost = None;
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        self.board.lock().tray_lost = Some(std::time::Instant::now());
        true
    }
}

/// A ring when stopped, a ring with a dot while running and a full disc for a problem.
/// Rows of pixels as alpha, red, green and blue.
fn icon(size: i32, view: &View) -> Vec<[u8; 4]> {
    let [red, green, blue] = if view.problem {
        [0xe5, 0x8a, 0x8a]
    } else if view.stopped {
        [0x92, 0x90, 0x98]
    } else {
        [0xc6, 0xb5, 0xed]
    };
    let scale = size as f32 / 22.0;
    let center = (size - 1) as f32 / 2.0;
    let mut pixels = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let radius = (x as f32 - center).hypot(y as f32 - center);
            let disc = |edge: f32| (edge * scale - radius + 0.5).clamp(0.0, 1.0);
            let alpha = if view.problem {
                disc(8.0)
            } else {
                let dot = if view.stopped { 0.0 } else { disc(4.0) };
                (disc(8.0) - disc(6.0)).max(dot)
            };
            pixels.push([(alpha * 255.0) as u8, red, green, blue]);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(status: Status) -> Vec<(String, bool)> {
        menu(&View::from(&status))
            .into_iter()
            .flatten()
            .map(|item| (item.label, item.enabled))
            .collect()
    }

    #[test]
    fn menu_offers_only_what_the_recorder_can_do() {
        let stopped = labels(Status {
            state: "Stopped".into(),
            ..Status::default()
        });
        assert!(stopped.contains(&("Turn on instant replay".into(), true)));
        assert!(stopped.contains(&("Save replay".into(), false)));
        assert!(stopped.contains(&("Record everything".into(), false)));

        let mut status = Status {
            state: "Recording".into(),
            available_seconds: 65.0,
            recording_seconds: Some(3),
            ..Status::default()
        };
        assert_eq!(
            View::from(&status).label,
            "Instant replay is on, 1:05 ready"
        );
        let live = labels(status.clone());
        assert!(live.contains(&("Turn off instant replay".into(), true)));
        assert!(live.contains(&("Save replay".into(), true)));
        assert!(live.contains(&("Stop recording".into(), true)));

        status.window_lost = true;
        let lost = labels(status.clone());
        let crashed = "The window crashed. Quit Lith, then open it again";
        assert!(lost.contains(&(crashed.into(), false)));
        assert!(!lost.iter().any(|(label, _)| label == "Open Lith"));
        assert!(lost.contains(&("Quit Lith".into(), true)));

        status.closing = true;
        assert!(labels(status).iter().all(|(_, enabled)| !enabled));
    }

    #[test]
    fn quit_asks_the_window_and_works_without_one() {
        let board = Board::default();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        Action::Quit.run(&board, &sender);
        assert_eq!(board.lock().requests, [Request::Quit]);
        assert!(receiver.try_recv().is_err());
        board.lock().window_lost = true;
        Action::Quit.run(&board, &sender);
        assert!(matches!(receiver.try_recv(), Ok(Command::Shutdown)));
    }
}
