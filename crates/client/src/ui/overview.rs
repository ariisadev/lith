use super::controls::button;
use super::meter::{Fill, Light, Meter};
use super::{App, Message, Tab, style};
use crate::hotkey;
use crate::recorder::MicrophoneMuteStatus;
use iced::widget::{column, container, row, text};
use iced::{Alignment, Color, Element, Length, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Engine {
    Stopped,
    Starting,
    Recording,
    Failed,
}

impl App {
    pub(super) fn engine(&self) -> Engine {
        match self.shown.state.as_str() {
            "Stopped" => Engine::Stopped,
            "Recording" => Engine::Recording,
            "Recording failed" => Engine::Failed,
            _ => Engine::Starting,
        }
    }

    /// What is wrong with a recorder that is still running, in words for its user.
    pub(super) fn problem(&self) -> Option<String> {
        let shown = &self.shown;
        if self.engine() != Engine::Recording {
            return None;
        }
        if shown.warning && !shown.notice.is_empty() {
            return Some(shown.notice.clone());
        }
        shown.struggling.then(|| {
            "Your PC cannot keep up, so clips may stutter. Lower the frame rate or resolution under Recording.".into()
        })
    }

    pub(super) fn engine_color(&self) -> fn(&Theme) -> Color {
        match self.engine() {
            Engine::Stopped => style::muted,
            Engine::Failed => style::failure,
            _ if self.problem().is_some() => style::warning,
            Engine::Starting => style::accent,
            Engine::Recording => style::live,
        }
    }

    pub(super) fn overview(&self) -> Element<'_, Message> {
        let width = self.content_width();
        let mut heading = row![
            text("Latest clips")
                .size(24)
                .font(style::STRONG)
                .width(Length::Fill)
        ]
        .align_y(Alignment::Center);
        if !self.clips.is_empty() {
            heading = heading.push(
                style::action("Show all", style::secondary).on_press(Message::Navigate(Tab::Clips)),
            );
        }
        column![
            self.replay_panel(width),
            column![heading, self.latest(width)].spacing(style::GROUP),
        ]
        .spacing(26)
        .into()
    }

    /// The newest clip large, with the ones before it around it.
    fn latest(&self, width: f32) -> Element<'_, Message> {
        const GAP: f32 = super::clips::GAP;
        if self.clips.is_empty() {
            return container(
                row![
                    style::cairn(132.0),
                    column![
                        style::section(if self.loading {
                            "Looking for clips…"
                        } else {
                            "Your first clip goes here"
                        }),
                        style::note("Turn on replay, play, and press Save when something happens."),
                    ]
                    .spacing(6)
                ]
                .spacing(28)
                .align_y(Alignment::Center),
            )
            .center_x(Length::Fill)
            .padding(28)
            .style(style::surface)
            .into();
        }
        let cards = |from: usize, count: usize, width: f32| {
            row(self
                .clips
                .iter()
                .skip(from)
                .take(count)
                .map(|clip| self.clip_card(clip, width)))
            .spacing(GAP)
        };
        if self.clips.len() >= 5 && width >= 760.0 {
            // Two rows of small pictures are exactly as tall as the large one.
            let large = (width - GAP * 2.0 / 9.0) / 2.0;
            let small = (width - large - 2.0 * GAP) / 2.0;
            let mut gallery = column![
                row![
                    cards(0, 1, large),
                    column![cards(1, 2, small), cards(3, 2, small)].spacing(GAP)
                ]
                .spacing(GAP)
            ]
            .spacing(GAP);
            // One more row where the window has room for it: below the panel, heading and mosaic.
            let quarter = super::clips::card_width(width, 4);
            let taken = 340.0 + (large + quarter) * 9.0 / 16.0 + GAP;
            if self.clips.len() >= 9 && self.window.height > taken {
                gallery = gallery.push(cards(5, 4, quarter));
            }
            return gallery.into();
        }
        let columns = ((width / 300.0) as usize).clamp(2, 4);
        cards(0, columns, super::clips::card_width(width, columns)).into()
    }

    /// Headline and explanation for the current state.
    pub(super) fn replay_words(&self, capacity: u64) -> (&'static str, String) {
        let shown = &self.shown;
        let last = style::last(capacity);
        match self.engine() {
            Engine::Stopped if shown.warning && !shown.notice.is_empty() => {
                ("Instant replay is off", shown.notice.clone())
            }
            Engine::Stopped if shown.kept_until.is_some() => (
                "Instant replay is off",
                "You can still save what you just played, until the line runs out.".into(),
            ),
            Engine::Stopped => (
                "Instant replay is off",
                format!("Turn it on and keep playing. Lith always has the {last} ready."),
            ),
            Engine::Starting => (
                "Turning on instant replay",
                if shown.state.starts_with("Requesting screen") {
                    "Choose what to record if your desktop asks.".into()
                } else {
                    "Preparing to record. This takes a moment.".into()
                },
            ),
            Engine::Recording if shown.exporting => (
                "Saving your replay",
                "Recording continues meanwhile.".into(),
            ),
            Engine::Recording => (
                "Instant replay is on",
                self.problem().unwrap_or_else(|| {
                    match &shown.hotkeys[hotkey::SAVE].problem {
                        // Better to know now than after pressing it in a game.
                        // On Linux people can set a key for Lith themselves, which it cannot see.
                        Some(_) => format!(
                            "{} could not be set up for games. {} Settings, Shortcuts.",
                            self.prefs.settings.shortcut,
                            if cfg!(windows) {
                                "See"
                            } else {
                                "Unless you added a key in your desktop, see"
                            }
                        ),
                        None => format!("A full line is the {last}."),
                    }
                }),
            ),
            Engine::Failed if shown.available_seconds > 0.0 => (
                "Recording stopped",
                format!(
                    "{}. You can still save what was recorded.",
                    shown.notice.trim_end_matches('.')
                ),
            ),
            Engine::Failed => ("Recording stopped", shown.notice.clone()),
        }
    }

    fn replay_panel(&self, width: f32) -> Element<'_, Message> {
        let engine = self.engine();
        let shown = &self.shown;
        let wide = width >= 680.0;
        let ready = shown.available_seconds > 0.0;
        let capacity = if engine != Engine::Stopped && shown.capacity_seconds > 0 {
            shown.capacity_seconds
        } else {
            self.prefs.settings.duration
        };
        let seconds = shown.available_seconds as f32;
        let fill = match engine {
            Engine::Recording => Fill::Growing {
                seconds,
                at: shown.confirmed_at.unwrap_or_else(std::time::Instant::now),
            },
            Engine::Failed => Fill::Still { seconds },
            Engine::Starting if ready => Fill::Still { seconds },
            Engine::Stopped if shown.kept_until.is_some() => Fill::Leaving {
                until: shown.kept_until.unwrap_or_else(std::time::Instant::now),
                total: f32::from(self.prefs.behavior.keep_seconds),
            },
            _ => Fill::Empty,
        };
        let line = Meter {
            fill,
            capacity: capacity as f32,
        }
        .view();

        let trouble = engine == Engine::Failed
            || self.problem().is_some()
            || (engine == Engine::Stopped && shown.warning);
        let light = Light {
            color: match engine {
                Engine::Recording if !trouble => style::panel_live,
                Engine::Starting => style::panel_accent,
                _ => style::panel_warning,
            },
            lit: engine != Engine::Stopped || shown.warning,
        }
        .view(16.0);
        let (headline, detail) = self.replay_words(capacity.into());
        let words = column![
            row![
                light,
                text(headline)
                    .size(if wide { style::HEADLINE } else { 24.0 })
                    .font(style::STRONG)
                    .line_height(1.15),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
            text(detail)
                .size(style::BODY)
                .style(|theme| text::Style {
                    color: Some(style::on_container_muted(theme)),
                })
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(6)
        .width(Length::Fill);

        let hint = |index: usize, fallback: &str| {
            shown.hotkeys[index]
                .assigned
                .clone()
                .unwrap_or_else(|| fallback.to_owned())
        };
        let save = || {
            style::keyed_action(
                "Save replay",
                hint(hotkey::SAVE, "Ctrl+S"),
                style::panel_primary,
            )
            .ring(style::on_container)
            .on_press_maybe((ready && !shown.exporting).then_some(Message::Save))
        };
        let mut actions = row![].spacing(style::NEAR).align_y(Alignment::Center);
        match engine {
            Engine::Stopped => {
                if ready {
                    actions = actions.push(save());
                }
                let key = hint(hotkey::TOGGLE, "Ctrl+R");
                let look = if ready {
                    style::on_hero
                } else {
                    style::panel_primary
                };
                let label = if ready { "Continue" } else { "Turn on" };
                actions = actions.push(
                    style::keyed_action(label, key, look)
                        .ring(style::on_container)
                        .on_press(Message::Start),
                );
            }
            Engine::Starting => {
                actions = actions.push(
                    style::action("Cancel", style::on_hero)
                        .ring(style::on_container)
                        .on_press(Message::Stop),
                );
            }
            Engine::Recording => {
                let recording = shown.recording_seconds;
                actions = actions.push(style::tip(
                    match recording {
                        Some(seconds) => style::action(
                            format!("Stop recording {}", style::clock(seconds as f64)),
                            style::on_air,
                        ),
                        None => style::action("Record everything", style::on_hero),
                    }
                    .ring(style::on_container)
                    .on_press(Message::ContinuousRecording(recording.is_none())),
                    if recording.is_some() {
                        "Finish this recording and save it as a clip"
                    } else {
                        "Keep recording to one long clip until you stop it"
                    },
                    iced::widget::tooltip::Position::Bottom,
                ));
                actions = actions
                    .push(
                        style::action("Turn off", style::on_hero)
                            .ring(style::on_container)
                            .on_press(Message::Stop),
                    )
                    .push(save());
            }
            Engine::Failed => {
                actions = actions
                    .push(
                        style::action("Discard", style::on_hero)
                            .ring(style::on_container)
                            .on_press(Message::Stop),
                    )
                    .push(save());
            }
        }
        let top: Element<'_, Message> = if wide {
            row![words, actions]
                .spacing(24)
                .align_y(Alignment::Center)
                .into()
        } else {
            column![words, actions.wrap().vertical_spacing(style::NEAR)]
                .spacing(style::GROUP)
                .into()
        };
        let mut panel = column![top, line, self.inputs()].spacing(18);
        if shown.microphone_for_now {
            panel = panel.push(
                row![
                    text("The microphone is changed for now, until replay is turned off.")
                        .size(style::SMALL),
                    button(
                        text("Change it for good")
                            .size(style::SMALL)
                            .font(style::MEDIUM)
                    )
                    .padding([6, 12])
                    .style(style::on_hero)
                    .ring(style::on_container)
                    .on_press(Message::Navigate(Tab::Recording)),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .wrap(),
            );
        }
        container(panel)
            .padding(if wide { [22, 28] } else { [18, 20] })
            .width(Length::Fill)
            .style(style::hero)
            .into()
    }

    /// What is being recorded: picture, sound and microphone.
    fn inputs(&self) -> Element<'_, Message> {
        let settings = &self.prefs.settings;
        let shown = &self.shown;
        let stopped = self.engine() == Engine::Stopped;
        let size = if !stopped && !shown.source.is_empty() {
            // The pixel format after the size only matters in Diagnostics.
            shown.source.split(' ').next().unwrap_or_default().into()
        } else {
            settings
                .width
                .zip(settings.height)
                .map_or_else(|| "Full screen".into(), |(w, h)| format!("{w}×{h}"))
        };
        let fps = if stopped || shown.target_fps == 0 {
            settings.fps
        } else {
            shown.target_fps
        };
        #[cfg(target_os = "linux")]
        let some =
            settings.linux_audio_mode == crate::recorder::LinuxAudioMode::SelectedApplications;
        #[cfg(not(target_os = "linux"))]
        let some = false;
        let (sound_icon, sound) = match (settings.audio, some) {
            (true, false) => (style::SPEAKER, "Desktop sound"),
            (true, true) => (style::SPEAKER, "Chosen apps"),
            (false, _) => (style::SPEAKER_OFF, "No desktop sound"),
        };
        row![
            style::labelled_icon(
                style::SCREEN,
                format!("{size}, {fps} FPS"),
                style::on_container
            ),
            style::labelled_icon(sound_icon, sound, style::on_container),
            self.microphone_control(),
        ]
        .spacing(22)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(8)
        .into()
    }

    /// The microphone's real state, and a way to change it for now.
    fn microphone_control(&self) -> Element<'_, Message> {
        let recording = self.engine() == Engine::Recording;
        let (muted, label, ready) = if !recording {
            let label = if self.shown.microphone {
                "Microphone on"
            } else {
                "Microphone off"
            };
            (!self.shown.microphone, label, true)
        } else {
            match self.shown.microphone_mute {
                MicrophoneMuteStatus::Confirmed(true) => (true, "Microphone off", true),
                MicrophoneMuteStatus::Confirmed(false) => (false, "Microphone on", true),
                // Until the recorder confirms a change, the old state is still recorded.
                MicrophoneMuteStatus::Pending(true) => (false, "Turning microphone off…", false),
                MicrophoneMuteStatus::Pending(false) => (true, "Turning microphone on…", false),
                MicrophoneMuteStatus::Unavailable if !self.shown.microphone => {
                    (true, "Microphone off", true)
                }
                MicrophoneMuteStatus::Unavailable => (true, "Microphone unavailable", false),
            }
        };
        let content = style::labelled_icon(
            if muted {
                style::MICROPHONE_OFF
            } else {
                style::MICROPHONE
            },
            label,
            if muted {
                style::panel_live
            } else {
                style::on_container
            },
        );
        style::tip(
            button(content)
                .padding([8, 14])
                .style(style::on_hero)
                .ring(style::on_container)
                .on_press_maybe(ready.then_some(Message::MicrophoneNow(muted))),
            if muted {
                "Turn it on until replay is turned off"
            } else {
                "Turn it off until replay is turned off"
            },
            iced::widget::tooltip::Position::Bottom,
        )
    }
}
