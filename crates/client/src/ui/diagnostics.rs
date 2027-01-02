use super::{App, Message, overview::Engine, style};
use crate::recorder::{BUFFER_BYTES, MicrophoneMuteStatus};
use iced::Element;
use iced::Length;
use iced::widget::{column, container, row, text};

type Section = (&'static str, Vec<(&'static str, String)>);

fn or_dash(value: &str) -> String {
    if value.is_empty() { "—" } else { value }.into()
}

/// Plain-text report without the user's home directory.
fn report(sections: &[Section], log: &[(u64, &str)], home: Option<&str>) -> String {
    let mut report = format!(
        "Lith {} · {} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    for (title, rows) in sections {
        report += &format!("\n{title}\n");
        for (label, value) in rows {
            report += &format!("  {label}: {value}\n");
        }
    }
    report += "\nRecent events (UTC)\n";
    for (time, message) in log {
        let day = time % 86400;
        report += &format!(
            "  {:02}:{:02}:{:02} {message}\n",
            day / 3600,
            day / 60 % 60,
            day % 60
        );
    }
    match home.filter(|home| home.len() > 1) {
        Some(home) => report.replace(home, "~"),
        None => report,
    }
}

impl App {
    fn diagnostic_sections(&self) -> [Section; 3] {
        let shown = &self.shown;
        let microphone = &self.prefs.settings.microphone;
        // Counters are meaningless until a capture has delivered something.
        let captured = shown.frames_written + shown.frames_dropped + shown.frames_skipped > 0;
        let hotkey = |index: usize| {
            let hotkey = &shown.hotkeys[index];
            hotkey
                .assigned
                .clone()
                .or(hotkey.problem.clone())
                .unwrap_or_else(|| "—".into())
        };
        let frames = |count: u64| {
            if captured {
                count.to_string()
            } else {
                "—".into()
            }
        };
        [
            (
                "Capture",
                vec![
                    ("State", or_dash(&shown.state)),
                    ("Source", or_dash(&shown.source)),
                    (
                        "Target frame rate",
                        if shown.target_fps == 0 {
                            "—".into()
                        } else {
                            format!("{} FPS", shown.target_fps)
                        },
                    ),
                    ("Graphics adapter vendors", or_dash(&self.adapter_vendors)),
                    (
                        "Available encoders",
                        self.able.as_ref().map_or_else(
                            || "Checking…".into(),
                            |able| {
                                let working = able
                                    .iter()
                                    .map(|(name, _)| *name)
                                    .filter(|name| *name != "Auto")
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                if working.is_empty() {
                                    "None verified".into()
                                } else {
                                    working
                                }
                            },
                        ),
                    ),
                    ("Selected encoder", or_dash(&shown.encoder)),
                    (
                        "Continuous recording",
                        shown
                            .recording_seconds
                            .map_or("Off".into(), |seconds| style::clock(seconds as f64)),
                    ),
                    ("Frames written", frames(shown.frames_written)),
                    ("Dropped, encoder busy", frames(shown.frames_dropped)),
                    ("Skipped, encoder stalled", frames(shown.frames_skipped)),
                ],
            ),
            (
                "Replay storage",
                vec![
                    (
                        "History",
                        if shown.target_seconds == 0 {
                            "—".into()
                        } else {
                            format!(
                                "{:.1} of {} seconds",
                                shown.available_seconds, shown.target_seconds
                            )
                        },
                    ),
                    (
                        "Buffer size",
                        format!(
                            "{} of {}",
                            style::size(shown.buffer_bytes),
                            style::size(BUFFER_BYTES)
                        ),
                    ),
                    (
                        "Last save took",
                        shown.save_ms.map_or("—".into(), |(total, export)| {
                            format!("{total} ms, {export} ms of it exporting")
                        }),
                    ),
                    (
                        "Free storage",
                        shown.storage_free.map_or("—".into(), style::size),
                    ),
                ],
            ),
            (
                "Inputs",
                vec![
                    ("Audio", or_dash(&shown.audio)),
                    (
                        "Short gaps in sound",
                        if captured {
                            format!("{} ({} ms)", shown.sound.gaps, shown.sound.silent_ms)
                        } else {
                            "—".into()
                        },
                    ),
                    ("Sound blocks lost", frames(shown.sound.lost)),
                    ("Interruptions by the device", frames(shown.sound.device)),
                    (
                        "Most blocks waiting",
                        if captured {
                            format!("{}, {} ms late", shown.sound.queue, shown.sound.late_ms)
                        } else {
                            "—".into()
                        },
                    ),
                    (
                        "Microphone",
                        match shown.microphone_mute {
                            _ if !microphone.enabled => "Off",
                            MicrophoneMuteStatus::Confirmed(true) => "Muted",
                            MicrophoneMuteStatus::Confirmed(false) => "Live",
                            MicrophoneMuteStatus::Pending(true) => "Muting…",
                            MicrophoneMuteStatus::Pending(false) => "Unmuting…",
                            MicrophoneMuteStatus::Unavailable
                                if self.engine() != Engine::Stopped =>
                            {
                                "Unavailable"
                            }
                            MicrophoneMuteStatus::Unavailable if microphone.muted => {
                                "Muted on next start"
                            }
                            MicrophoneMuteStatus::Unavailable => "Live on next start",
                        }
                        .into(),
                    ),
                    ("Save shortcut", hotkey(crate::hotkey::SAVE)),
                    ("On and off shortcut", hotkey(crate::hotkey::TOGGLE)),
                ],
            ),
        ]
    }

    pub(super) fn diagnostics_report(&self) -> String {
        let log: Vec<_> = self
            .shown
            .log
            .iter()
            .rev()
            .map(|(time, message)| (*time, message.as_str()))
            .collect();
        let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok();
        report(&self.diagnostic_sections(), &log, home.as_deref())
    }

    /// The one thing worth knowing first.
    fn health(&self) -> (fn(&iced::Theme) -> iced::Color, &'static [u8], String) {
        match (self.engine(), self.problem()) {
            (Engine::Failed, _) => (style::failure, style::WARNING, self.shown.notice.clone()),
            (_, Some(problem)) => (style::warning, style::WARNING, problem),
            (Engine::Stopped, _) if self.shown.warning => {
                (style::warning, style::WARNING, self.shown.notice.clone())
            }
            (Engine::Recording, _) => (
                style::success,
                style::CHECK,
                "Recording is running well.".into(),
            ),
            (Engine::Starting, _) => (style::muted, style::CHECK, "Getting ready.".into()),
            (Engine::Stopped, _) => (
                style::muted,
                style::CHECK,
                "No problems. Instant replay is off.".into(),
            ),
        }
    }

    pub(super) fn diagnostics_view(&self) -> Element<'_, Message> {
        let (color, icon, words) = self.health();
        let mut page = column![
            row![
                style::title("Diagnostics").width(Length::Fill),
                style::tip(
                    style::action("Copy report", style::secondary).on_press(Message::CopyReport),
                    "Leaves out your home folder's name",
                    iced::widget::tooltip::Position::Left,
                ),
            ]
            .align_y(iced::Alignment::Center),
            container(
                row![
                    style::icon(icon, style::ICON, color),
                    text(words)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::WordOrGlyph)
                ]
                .spacing(12)
                .align_y(iced::Alignment::Center)
            )
            .padding([18, 24])
            .style(style::surface),
        ]
        .spacing(28);
        let label_width = if self.wide() { 210 } else { 150 };
        // Capture and replay storage lie next to each other where both have room.
        let beside = self.content_width() >= 700.0;
        let entry = |label: String, value: &str, label_width: u32| -> Element<'_, Message> {
            row![
                style::note(label).width(label_width),
                text(value.to_owned())
                    .size(style::SMALL)
                    .width(Length::Fill)
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(style::GROUP)
            .into()
        };
        let mut log = column![].spacing(9);
        if self.shown.log.is_empty() {
            log = log.push(style::note("Nothing has happened since Lith opened."));
        }
        for (time, message) in self.shown.log.iter().rev() {
            log = log.push(entry(style::ago(*time), message, label_width));
        }
        page = page.push(column![style::section("Recent events"), log].spacing(12));
        let section = |(title, rows): Section, label_width: u32| {
            let rows = rows
                .into_iter()
                .map(|(label, value)| entry(label.into(), &value, label_width));
            column![style::section(title), column(rows).spacing(9)]
                .spacing(12)
                .width(Length::Fill)
        };
        let [capture, storage, inputs] = self.diagnostic_sections();
        page = if beside {
            page.push(
                row![section(capture, label_width), section(storage, 130)]
                    .spacing(style::SECTION_GAP),
            )
        } else {
            page.push(section(capture, label_width))
                .push(section(storage, label_width))
        };
        page.push(section(inputs, label_width)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_hides_the_home_directory() {
        let sections = [("Capture", vec![("State", "Stopped".into())])];
        let log = [(3_661, "Saved /home/someone/Videos/Lith/a.mp4")];
        let text = report(&sections, &log, Some("/home/someone"));
        assert!(text.contains("  State: Stopped\n"));
        assert!(text.contains("  01:01:01 Saved ~/Videos/Lith/a.mp4\n"));
        assert!(!text.contains("someone"));
        assert!(report(&sections, &log, Some("/")).contains("/home/someone/"));
    }
}
