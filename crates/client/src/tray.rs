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

    /// The installed icon, which desktops can draw in the colour of their panel.
    fn icon_name(&self) -> String {
        let name = if self.view.problem {
            "org.lith.Client-problem-symbolic"
        } else if self.view.stopped {
            "org.lith.Client-symbolic"
        } else {
            "org.lith.Client-live-symbolic"
        };
        let program = std::env::current_exe().ok();
        let prefix = program
            .as_deref()
            .and_then(|program| program.parent()?.parent());
        let installed = prefix
            .map(|prefix| prefix.join("share"))
            .into_iter()
            .chain(crate::menu::place())
            .any(|share| {
                let icons = share.join("icons/hicolor/symbolic/apps");
                icons.join(format!("{name}.svg")).exists()
            });
        // Without one, desktops take the picture below.
        if installed {
            name.into()
        } else {
            String::new()
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22, 44]
            .map(|size| ksni::Icon {
                width: size,
                height: size,
                // A grey that can be seen on dark and light panels.
                data: icon(size, &self.view, [0x92, 0x90, 0x98]).into_flattened(),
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

/// Lith's symbol in 22 units without its tile, as `assets/brand/make.sh` places it. The band in the
/// middle is fainter than the two parts beside it.
const SYMBOL: [(&[(f32, f32)], f32); 3] = [
    (
        &[(36.0, 40.0), (66.0, 40.0), (105.0, 100.0), (75.0, 100.0)],
        0.55,
    ),
    (
        &[(72.0, 40.0), (102.0, 40.0), (124.0, 74.0), (94.0, 74.0)],
        1.0,
    ),
    (
        &[(33.5, 78.0), (57.5, 78.0), (72.5, 100.0), (33.5, 100.0)],
        1.0,
    ),
];

/// Whether a point lies in a shape whose corners go around clockwise.
fn inside(corners: &[(f32, f32)], (x, y): (f32, f32)) -> bool {
    corners.iter().enumerate().all(|(index, from)| {
        let to = corners[(index + 1) % corners.len()];
        (to.0 - from.0) * (y - from.1) >= (to.1 - from.1) * (x - from.0)
    })
}

/// Lith's symbol in one colour. A dot beside it while replay runs, a triangle for a problem.
/// Rows of pixels as alpha, red, green and blue.
fn icon(size: i32, view: &View, ink: [u8; 3]) -> Vec<[u8; 4]> {
    const FINE: i32 = 4;
    let badge = |(x, y): (f32, f32)| {
        // The badge itself, or the gap around it.
        if view.problem {
            let triangle = |top: f32, low: f32, half: f32| {
                inside(
                    &[(18.0, top), (18.0 + half, low), (18.0 - half, low)],
                    (x, y),
                )
            };
            (triangle(13.4, 21.0, 4.0), triangle(11.0, 22.4, 6.1))
        } else if view.stopped {
            (false, false)
        } else {
            let away = (x - 18.0).hypot(y - 17.9);
            (away <= 3.5, away <= 4.7)
        }
    };
    let color = if view.problem {
        [0xe5, 0x8a, 0x8a]
    } else {
        [0xc6, 0xb5, 0xed]
    };
    let mut pixels = Vec::with_capacity((size * size) as usize);
    for row in 0..size {
        for column in 0..size {
            let (mut symbol, mut mark) = (0.0, 0.0);
            for step in 0..FINE * FINE {
                let at = |pixel: i32, step: i32| {
                    (pixel as f32 + (step as f32 + 0.5) / FINE as f32) * 22.0 / size as f32
                };
                let point = (at(column, step % FINE), at(row, step / FINE));
                let (on, near) = badge(point);
                if on {
                    mark += 1.0;
                } else if !near {
                    let point = ((point.0 + 6.4) / 0.221, (point.1 + 4.47) / 0.221);
                    symbol += SYMBOL
                        .iter()
                        .find(|(corners, _)| inside(corners, point))
                        .map_or(0.0, |(_, strength)| *strength);
                }
            }
            let covered: f32 = symbol + mark;
            let mix = |index: usize| {
                let [ink, color] = [ink, color].map(|color| f32::from(color[index]));
                ((ink * symbol + color * mark) / covered.max(0.001)).round() as u8
            };
            let alpha = (covered / (FINE * FINE) as f32 * 255.0).round() as u8;
            pixels.push([alpha, mix(0), mix(1), mix(2)]);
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
    fn the_icon_is_the_symbol_of_the_logo_and_tells_the_states_apart() {
        let logo = include_str!("../assets/brand/lith-logo.svg");
        for part in [
            "M36 40 H66 L105 100 H75Z",
            "M72 40 H102 L124 74 H94Z",
            "translate(-2.5 0)\" d=\"M36 78 H60 L75 100 H36Z",
        ] {
            assert!(logo.contains(part), "{part}");
        }
        let draw = |stopped, problem| {
            let view = View {
                stopped,
                problem,
                ..View::default()
            };
            icon(22, &view, [1, 2, 3])
        };
        let (off, on, problem) = (draw(true, false), draw(false, false), draw(false, true));
        let at = |pixels: &[[u8; 4]], x: usize, y: usize| pixels[y * 22 + x];
        // The right part and the band, and nothing in the corner.
        assert_eq!(at(&off, 15, 7), [255, 1, 2, 3]);
        assert_eq!(at(&off, 10, 10), [140, 1, 2, 3]);
        assert_eq!(at(&off, 18, 18)[0], 0);
        assert_eq!(at(&on, 18, 18), [255, 0xc6, 0xb5, 0xed]);
        assert_eq!(at(&problem, 18, 19), [255, 0xe5, 0x8a, 0x8a]);
        // The badges also differ in shape.
        assert!(at(&on, 15, 17)[0] == 255 && at(&problem, 15, 17)[0] < 64);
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
