use super::{App, Bar, Checked, Field, Message, style};
use crate::desktop::Behavior;
use crate::hotkey;
use crate::recorder::{AudioTrackMode, BUFFER_BYTES};
use crate::updates::{Channel, Found};
#[cfg(target_os = "linux")]
use iced::keyboard::key::Named;
use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Length};

const PRESETS: [(&str, &str); 3] = [("Compact", "3000"), ("Balanced", "6000"), ("High", "12000")];
/// Characters of release notes that are shown before the link to all of them.
const NOTES: usize = 1200;
const LENGTHS: &[&str] = &["15", "30", "60", "120", "300", "600"];
const RESOLUTIONS: &[&str] = &["Source", "2560x1440", "1920x1080", "1280x720"];

const ENCODERS: &[&str] = if cfg!(windows) {
    &["Auto", "NVENC", "AMF", "QSV", "Software"]
} else {
    &["Auto", "VAAPI", "NVENC", "Software"]
};
/// AV1 is listed to say why it is missing.
const CODECS: &[&str] = &["Auto", "H264", "HEVC", "AV1"];

fn encoder_words(name: &str) -> &str {
    match name {
        "VAAPI" => "AMD or Intel graphics (VAAPI)",
        "NVENC" => "NVIDIA graphics (NVENC)",
        "AMF" => "AMD graphics (experimental)",
        "QSV" => "Intel graphics (experimental)",
        "Software" => "Processor",
        _ => "Automatic",
    }
}

/// What can be recorded on Windows: the main screen, or the window of one program.
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub app: Option<String>,
    title: String,
}

#[cfg(windows)]
impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(app) = &self.app else {
            return f.write_str("Main display");
        };
        // The program comes first, because long titles are cut.
        match self.title.is_empty() {
            true => write!(f, "{app}, not open now"),
            false => write!(f, "{app} · {}", self.title),
        }
    }
}

#[cfg(windows)]
pub fn sources() -> Result<Vec<Source>, String> {
    let apps = shared::capture::windows::apps().map_err(|error| error.to_string())?;
    let screen = Source {
        app: None,
        title: String::new(),
    };
    let apps = apps.into_iter().map(|(app, title)| Source {
        app: Some(app),
        title,
    });
    Ok(std::iter::once(screen).chain(apps).collect())
}

/// Make sure that a program is in the list, even if it has no window now.
#[cfg(windows)]
pub fn keep_source(sources: &mut Vec<Source>, app: &str) {
    if !sources.iter().any(|source| source.is(Some(app))) {
        sources.push(Source {
            app: Some(app.to_owned()),
            title: String::new(),
        });
    }
}

#[cfg(windows)]
impl Source {
    fn is(&self, app: Option<&str>) -> bool {
        match (self.app.as_deref(), app) {
            (Some(own), Some(app)) => own.eq_ignore_ascii_case(app),
            (own, app) => own == app,
        }
    }
}

/// A stored value with the words shown for it.
#[derive(Debug, Clone, PartialEq)]
struct Choice {
    value: String,
    words: String,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words)
    }
}

/// Picker over common values that also shows a custom one.
fn choice<'a>(
    values: &[&str],
    current: &str,
    words: impl Fn(&str) -> String,
    field: Field,
) -> Element<'a, Message> {
    let mut options: Vec<_> = values.iter().map(|value| value.to_string()).collect();
    if !options
        .iter()
        .any(|value| value.eq_ignore_ascii_case(current))
    {
        options.insert(0, current.to_owned());
    }
    let options: Vec<_> = options
        .into_iter()
        .map(|value| Choice {
            words: words(&value),
            value,
        })
        .collect();
    let selected = options
        .iter()
        .find(|choice| choice.value.eq_ignore_ascii_case(current))
        .cloned();
    style::select(options, selected, move |choice: Choice| {
        Message::Field(field, choice.value)
    })
    .width(Length::Fill)
    .into()
}

/// Seconds of video that fit the buffer when the requested length does not.
fn history_limit(seconds: &str, kilobits: &str) -> Option<u64> {
    let seconds: u64 = seconds.parse().ok()?;
    let bytes_per_second = kilobits.parse::<u64>().ok().filter(|rate| *rate > 0)? * 125;
    let fits = BUFFER_BYTES / bytes_per_second;
    (fits < seconds).then_some(fits)
}

/// Picker over an asynchronously listed set of devices.
fn devices<'a, T>(
    list: &'a Option<Result<Vec<T>, String>>,
    is_selected: impl Fn(&T) -> bool,
    on_selected: impl Fn(T) -> Message + 'a,
    refresh: Message,
) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    let picker: Element<'a, Message> = match list {
        Some(Ok(devices)) => style::select(
            devices.as_slice(),
            devices.iter().find(|device| is_selected(device)),
            on_selected,
        )
        .placeholder("Choose a device")
        .width(Length::Fill)
        .into(),
        Some(Err(error)) => style::note(format!("Could not list devices: {error}"))
            .width(Length::Fill)
            .into(),
        None => style::note("Finding devices…").width(Length::Fill).into(),
    };
    row![
        picker,
        style::icon_button(style::REFRESH, "Look again", style::muted, Some(refresh))
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

impl App {
    fn field(&self, label: &str, value: &str, key: Field) -> Element<'_, Message> {
        style::input(label, value)
            .on_input(move |value| Message::Field(key, value))
            .into()
    }

    /// The clip folder, with the desktop's own windows to choose it and to look into it.
    fn folder_field(&self) -> Element<'_, Message> {
        let field = self.field("Folder path", &self.form.output, Field::Output);
        column![
            field,
            row![
                style::action("Choose…", style::secondary).on_press(Message::PickFolder),
                style::action("Open folder", style::secondary)
                    .on_press(Message::Open(self.prefs.settings.output.clone())),
            ]
            .spacing(style::NEAR),
        ]
        .spacing(style::NEAR)
        .into()
    }

    /// Shown while a page holds changes that are not saved yet, and shortly after they are.
    pub(super) fn unsaved_bar(&self) -> Element<'_, Message> {
        let says = |words: String, color: fn(&iced::Theme) -> iced::Color| {
            text(words)
                .size(style::SMALL)
                .font(style::MEDIUM)
                .style(move |theme| text::Style {
                    color: Some(color(theme)),
                })
        };
        if matches!(self.bar, Bar::Saved(_) | Bar::Leaving(_, true)) {
            return container(
                row![
                    style::icon(style::CHECK, style::ICON, style::on_container),
                    says("Saved".into(), style::on_container)
                ]
                .spacing(10)
                .height(style::CONTROL)
                .align_y(Alignment::Center),
            )
            .padding([8, 24])
            .style(style::floating)
            .into();
        }
        let form = self.form.preferences();
        let words = match &form {
            Err(problem) => says(problem.clone(), style::panel_live),
            Ok(prefs)
                if self.engine() != super::overview::Engine::Stopped
                    && prefs.settings.recording_changed(&self.prefs.settings) =>
            {
                says(
                    "This applies the next time you turn on instant replay.".into(),
                    style::on_container,
                )
            }
            Ok(_) => says("You have unsaved changes.".into(), style::on_container),
        };
        container(
            row![
                words.width(Length::Fill),
                style::action("Discard", style::on_hero)
                    .ring(style::on_container)
                    .on_press(Message::DiscardChanges),
                style::action("Save changes", style::panel_primary)
                    .ring(style::on_container)
                    .on_press_maybe((form.is_ok() && !self.saving).then_some(Message::Apply)),
            ]
            .spacing(style::NEAR)
            .align_y(Alignment::Center),
        )
        .padding(iced::Padding::from([8, 8]).left(22))
        .style(style::floating)
        .into()
    }

    /// What is recorded, with a way to pick something else.
    fn capture_source(&self) -> Element<'_, Message> {
        #[cfg(windows)]
        return devices(
            &self.sources,
            |source| source.is(self.form.app.as_deref()),
            Message::Source,
            Message::RefreshSources,
        );
        #[cfg(unix)]
        style::action("Choose something else", style::secondary)
            .on_press(Message::ForgetScreen)
            .into()
    }

    pub(super) fn recording_view(&self) -> Element<'_, Message> {
        let form = &self.form;
        let wide = self.wide();
        let replay = [
            style::setting(
                "Replay length",
                match history_limit(&form.duration, &form.bitrate) {
                    Some(fits) => format!(
                        "At this quality only about {} fit. Choose a lower quality to keep more.",
                        style::span(fits)
                    ),
                    None => "How far back a saved replay goes.".into(),
                },
                choice(
                    LENGTHS,
                    &form.duration,
                    |seconds| {
                        seconds.parse().map_or_else(
                            |_| seconds.to_owned(),
                            |seconds: u64| match seconds {
                                60 => "1 minute".into(),
                                seconds => style::span(seconds),
                            },
                        )
                    },
                    Field::Duration,
                ),
                wide,
            ),
            style::setting(
                "Quality",
                "Higher quality looks better in fast games and makes larger files.",
                style::segments(
                    PRESETS.map(|(name, bitrate)| (name, bitrate.to_owned())),
                    &form.bitrate,
                    |bitrate| Message::Field(Field::Bitrate, bitrate),
                ),
                wide,
            ),
            style::setting(
                "Frame rate",
                "60 looks smoother and 120 suits fast screens. 30 is easier on slower PCs.",
                style::segments(
                    [("30", "30"), ("60", "60"), ("120", "120")]
                        .map(|(name, fps)| (name, fps.to_owned())),
                    &form.fps,
                    |fps| Message::Field(Field::Fps, fps),
                ),
                wide,
            ),
            style::setting(
                "What to record",
                if cfg!(windows) {
                    "Your main display, or one app's window. When that app is closed, recording stops; Lith never records the display instead."
                } else {
                    "Your desktop asks once which screen or window to share, and Lith remembers it."
                },
                self.capture_source(),
                wide,
            ),
        ];

        #[cfg(windows)]
        let replay = replay.into_iter().chain([style::switch(
            "Hide the yellow border",
            "Windows draws it around what is being recorded, and may ask whether Lith may hide it. \
             The tray icon and this window still show when Lith records.",
            form.hide_border,
            Message::HideBorder,
        )]);

        let mut sound = vec![style::switch(
            "Record desktop sound",
            "Games, music and voices you hear.",
            form.audio,
            Message::Audio,
        )];
        if form.audio {
            sound.extend(self.sound_source(wide));
        }
        sound.push(style::switch(
            "Record my microphone",
            "",
            form.microphone.enabled,
            Message::Microphone,
        ));
        if form.microphone.enabled {
            sound.push(style::setting(
                "Microphone",
                "",
                self.microphone_picker(),
                wide,
            ));
            let volume = form.microphone_volume.parse::<u8>().unwrap_or(100).min(100);
            sound.push(style::setting(
                "Microphone volume",
                "Changes the recording only.",
                row![
                    style::slide(0.0..=100.0, f32::from(volume), |volume| {
                        Message::Field(Field::MicrophoneVolume, (volume as u8).to_string())
                    }),
                    style::note(format!("{volume}%")).width(38),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                wide,
            ));
            sound.push(style::switch(
                "Start with the microphone muted",
                "You can turn it on or off for now on Overview and in the tray menu.",
                form.microphone.muted,
                Message::MicrophoneMute,
            ));
        }
        if form.audio && form.microphone.enabled {
            sound.push(style::setting(
                "Sound tracks",
                "Separate tracks let you change each volume later in Studio.",
                style::select(
                    [
                        AudioTrackMode::Mixed,
                        AudioTrackMode::Separate,
                        AudioTrackMode::MixedAndSeparate,
                    ],
                    Some(form.audio_tracks),
                    Message::AudioTracks,
                )
                .width(Length::Fill),
                wide,
            ));
        }

        let mut page = column![
            style::title("Recording"),
            style::group("Replay", replay),
            style::group("Sound", sound),
        ]
        .spacing(28);
        page = page.push(
            super::controls::button(
                row![
                    style::section("Advanced").width(Length::Fill),
                    style::icon(
                        if self.advanced {
                            style::DOWN
                        } else {
                            style::RIGHT
                        },
                        style::ICON,
                        style::muted
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 0])
            .style(style::plain)
            .on_press(Message::Advanced(!self.advanced)),
        );
        if self.advanced {
            let can = |name: &str| {
                let able = self.able.as_deref()?;
                able.iter().find(|able| able.0 == name).map(|able| able.1)
            };
            let no_hevc = self.able.is_some() && can(&form.encoder) != Some(true);
            let codec_hint = if no_hevc {
                "Automatic uses H.264, which plays everywhere. HEVC needs a graphics card that can record it, and the encoder chosen above cannot. AV1 does not fit the way Lith keeps footage safe from a crash."
            } else {
                "Automatic uses H.264, which plays everywhere, and HEVC only for screens above 4096 pixels. HEVC looks better at the same size, but some players and browsers cannot open it. AV1 does not fit the way Lith keeps footage safe from a crash."
            };
            let codec_hint = if self.shown.encoder.is_empty() {
                codec_hint.to_owned()
            } else {
                format!("In use: {}. {codec_hint}", self.shown.encoder)
            };
            let video = [
                style::setting(
                    "Record with",
                    if cfg!(windows) {
                        "Automatic uses an NVIDIA card if there is one, and the processor otherwise. AMD and Intel cards are new here and little tested, so check a clip after choosing one."
                    } else {
                        "Automatic uses your graphics card when it can, which costs games the least."
                    },
                    choice(
                        ENCODERS,
                        &form.encoder,
                        |name| {
                            let words = encoder_words(name);
                            if self.able.is_some() && can(name).is_none() {
                                format!("{words} · not found here")
                            } else {
                                words.into()
                            }
                        },
                        Field::Encoder,
                    ),
                    wide,
                ),
                style::setting(
                    "Video format",
                    codec_hint,
                    choice(
                        CODECS,
                        &form.codec,
                        |codec| match codec {
                            "Auto" => "Automatic".into(),
                            "H264" => "H.264".into(),
                            "HEVC" if no_hevc => "HEVC (H.265) · not available".into(),
                            "HEVC" => "HEVC (H.265)".into(),
                            _ => format!("{codec} · not available"),
                        },
                        Field::Codec,
                    ),
                    wide,
                ),
                style::setting(
                    "Resolution",
                    "A smaller picture makes smaller files. Screens above 4096 pixels are recorded in HEVC. If that is not possible or not wanted, the picture is made smaller.",
                    choice(
                        RESOLUTIONS,
                        &form.resolution,
                        |size| {
                            if size.eq_ignore_ascii_case("source") {
                                "Same as the screen".into()
                            } else {
                                size.replace('x', " × ")
                            }
                        },
                        Field::Resolution,
                    ),
                    wide,
                ),
                style::setting(
                    "Custom resolution",
                    "Width and height, such as 1600x900, or Source.",
                    self.field("Source", &form.resolution, Field::Resolution),
                    wide,
                ),
                style::setting(
                    "Exact replay length",
                    "2 to 600 seconds.",
                    self.field("Seconds", &form.duration, Field::Duration),
                    wide,
                ),
                style::setting(
                    "Exact frame rate",
                    "1 to 120 frames per second.",
                    self.field("Frames per second", &form.fps, Field::Fps),
                    wide,
                ),
                style::setting(
                    "Bitrate",
                    "500 to 100000 kbps. The quality choices above set 3000, 6000 and 12000.",
                    self.field("kbps", &form.bitrate, Field::Bitrate),
                    wide,
                ),
            ];
            page = page.push(style::group("", video));
        }
        page.into()
    }

    #[cfg(windows)]
    fn microphone_picker(&self) -> Element<'_, Message> {
        devices(
            &self.microphone_devices,
            |device| device.id == self.form.microphone.source,
            |device| Message::Field(Field::MicrophoneSource, device.id),
            Message::RefreshMicrophones,
        )
    }

    #[cfg(unix)]
    fn microphone_picker(&self) -> Element<'_, Message> {
        let picker = devices(
            &self.pulse_microphones,
            |source| source.id == self.form.microphone.source,
            |source| Message::Field(Field::MicrophoneSource, source.id),
            Message::RefreshPulseMicrophones,
        );
        if matches!(self.pulse_microphones, Some(Err(_))) {
            // Listing can fail without pactl; a known source name still works.
            column![
                picker,
                self.field(
                    "PulseAudio microphone source",
                    &self.form.microphone.source,
                    Field::MicrophoneSource,
                )
            ]
            .spacing(8)
            .into()
        } else {
            picker
        }
    }

    /// Which sounds are recorded, once desktop sound is on.
    #[cfg(windows)]
    fn sound_source(&self, wide: bool) -> Vec<Element<'_, Message>> {
        vec![style::setting(
            "Speakers or headphones",
            "Lith records what this device plays.",
            devices(
                &self.audio_devices,
                |device| device.id == self.form.audio_source,
                |device| Message::Field(Field::AudioSource, device.id),
                Message::RefreshAudio,
            ),
            wide,
        )]
    }

    /// Which sounds are recorded, once desktop sound is on.
    #[cfg(unix)]
    fn sound_source(&self, wide: bool) -> Vec<Element<'_, Message>> {
        use crate::recorder::LinuxAudioMode;
        let form = &self.form;
        let selected_only = form.linux_audio_mode == LinuxAudioMode::SelectedApplications;
        let mode = style::setting(
            "Which sounds",
            "Choose apps to keep music or voice chat out of your clips.",
            style::segments(
                [("Everything", false), ("Chosen apps", true)],
                &selected_only,
                |selected| {
                    Message::LinuxAudioMode(
                        if selected {
                            "Selected applications"
                        } else {
                            "Monitor"
                        }
                        .into(),
                    )
                },
            ),
            wide,
        );
        if !selected_only {
            let mut items = vec![mode];
            if self.advanced {
                items.push(style::setting(
                    "Sound source",
                    "@DEFAULT_MONITOR@ follows your current speakers. PulseAudio source names work too.",
                    self.field("PulseAudio source", &form.audio_source, Field::AudioSource),
                    wide,
                ));
            }
            return items;
        }

        let mut list = column![].spacing(10);
        match &self.audio_applications {
            Some(Ok(applications)) => {
                if applications.is_empty() {
                    list = list.push(style::note(
                        "Start the app you want and let it play something, then look again.",
                    ));
                }
                for application in applications {
                    if application.stable {
                        let id = application.id.clone();
                        let chosen = form.selected_audio_applications.contains(&id);
                        let toggle = Some(Message::AudioApplication(id.clone(), !chosen));
                        list = list.push(super::controls::keys(
                            style::check(chosen, application.name.clone()).on_toggle(
                                move |included| Message::AudioApplication(id.clone(), included),
                            ),
                            [(Named::Space, toggle.clone()), (Named::Enter, toggle)],
                            6.0,
                        ));
                    } else {
                        list = list.push(style::note(format!(
                            "{} cannot be recognized again, so it cannot be chosen",
                            application.name
                        )));
                    }
                }
            }
            Some(Err(error)) => {
                list = list.push(style::note(format!("Could not list apps: {error}")));
            }
            None => list = list.push(style::note("Looking for apps that play sound…")),
        }
        for id in &form.selected_audio_applications {
            let label = match &self.audio_applications {
                Some(Ok(applications))
                    if applications
                        .iter()
                        .any(|application| application.stable && application.id == *id) =>
                {
                    continue;
                }
                _ => format!("{id}, not playing now"),
            };
            list = list.push(
                row![
                    style::note(label).width(Length::Fill),
                    style::text_link("Remove").on_press(Message::ClearAudioApplication(id.clone())),
                ]
                .spacing(8),
            );
        }
        list = list.push(
            style::action("Look again", style::secondary).on_press(Message::RefreshApplications),
        );
        vec![
            mode,
            style::setting(
                "Apps to record",
                if form.selected_audio_applications.is_empty() {
                    "Choose at least one app, or clips will have no desktop sound."
                } else {
                    "Only these apps are recorded."
                },
                container(list).width(Length::Fill),
                wide,
            ),
        ]
    }

    pub(super) fn settings_view(&self) -> Element<'_, Message> {
        let form = &self.form;
        let wide = self.wide();
        let clips = [
            style::setting(
                "Clip folder",
                "Replays and exports are saved here.",
                self.folder_field(),
                wide,
            ),
            style::setting(
                "File names start with",
                "Letters, digits, hyphens or underscores.",
                self.field("lith", &form.prefix, Field::Prefix),
                wide,
            ),
            style::setting(
                "Sizes for smaller copies",
                "In MB, separated by commas.",
                self.field("8, 10, 25", &form.export_presets, Field::ExportPresets),
                wide,
            ),
        ];

        let assigned = |index: usize, wanted: &str| {
            let hotkey = &self.shown.hotkeys[index];
            match (&hotkey.assigned, &hotkey.problem) {
                (_, Some(problem)) => problem.clone(),
                // Desktops write the same shortcut in their own way.
                (Some(key), _)
                    if key
                        .replace(' ', "")
                        .eq_ignore_ascii_case(&wanted.replace(' ', "")) =>
                {
                    "Works everywhere, also in games.".into()
                }
                (Some(key), _) => format!("Your desktop uses {key}. It decides, not Lith."),
                (None, None) => "Waiting for your desktop…".into(),
            }
        };
        let mut shortcuts = vec![
            style::setting(
                "Save a replay",
                assigned(hotkey::SAVE, &self.prefs.settings.shortcut),
                self.field("F9", &form.shortcut, Field::Shortcut),
                wide,
            ),
            style::setting(
                "Turn instant replay on or off",
                assigned(hotkey::TOGGLE, &self.prefs.settings.toggle_shortcut),
                self.field("Alt+F9", &form.toggle_shortcut, Field::ToggleShortcut),
                wide,
            ),
        ];
        #[cfg(unix)]
        shortcuts.push(style::setting(
            "Change them in your desktop",
            "Once your desktop has assigned a shortcut, only it can change it.",
            style::action("Open shortcut settings", style::secondary)
                .on_press(Message::ConfigureHotkeys),
            wide,
        ));
        shortcuts.push(style::fact(
            "Inside Lith",
            "Ctrl+1 to Ctrl+6 change pages and Tab reaches every button. Ctrl+R turns instant replay on or off on Overview. Ctrl+S saves a replay, or your changes on this page.",
        ));
        #[cfg(unix)]
        for (label, command) in [
            ("Command that saves a replay", "lith-client save"),
            ("Command that turns replay on or off", "lith-client toggle"),
        ] {
            shortcuts.push(style::setting(
                label,
                "For desktops that give apps no shortcuts, such as Sway.",
                row![
                    text(command).size(style::SMALL),
                    style::action("Copy", style::secondary).on_press(Message::CopyCommand(command)),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                wide,
            ));
        }

        let behavior = form.behavior;
        let with = move |change: fn(&mut Behavior, bool)| {
            move |on| {
                let mut behavior = behavior;
                change(&mut behavior, on);
                Message::Behavior(behavior)
            }
        };
        let mut startup = vec![
            style::switch(
                "Open Lith at login",
                "It starts in the tray, without a window.",
                behavior.start_at_login,
                with(|behavior, on| behavior.start_at_login = on),
            ),
            style::switch(
                "Turn on instant replay when Lith opens",
                "",
                behavior.start_buffer,
                with(|behavior, on| behavior.start_buffer = on),
            ),
            style::switch(
                "Play a sound when a replay is saved",
                "It can be heard in recordings of desktop sound.",
                behavior.sound,
                with(|behavior, on| behavior.sound = on),
            ),
            style::switch(
                "Show a notification when a replay is saved",
                "",
                behavior.notify,
                with(|behavior, on| behavior.notify = on),
            ),
        ];

        let keep = |seconds| {
            Message::Behavior(Behavior {
                keep_seconds: seconds,
                ..behavior
            })
        };
        startup.push(style::setting(
            "Keep footage after turning replay off",
            "In case it was a slip. You can still save it, or turn replay on again to continue it.",
            style::segments(
                [("No", 0), ("30 s", 30), ("1 min", 60), ("5 min", 300)],
                &behavior.keep_seconds,
                keep,
            ),
            wide,
        ));

        let editor = [style::switch(
            "Keep videos loaded",
            "Clips you opened before show at once, and playback is ready before you press play. \
             Uses more memory, and more processor power while you edit.",
            behavior.keep_loaded,
            with(|behavior, on| behavior.keep_loaded = on),
        )];

        let appearance = [
            style::setting(
                "Theme",
                "",
                style::segments(
                    ["System", "Dark", "Light"].map(|mode| (mode, mode.to_owned())),
                    &form.mode,
                    Message::Mode,
                ),
                wide,
            ),
            style::setting(
                "Accent color",
                "",
                style::segments(
                    ["Lavender", "Blue", "Teal"].map(|accent| (accent, accent.to_owned())),
                    &form.accent,
                    Message::Accent,
                ),
                wide,
            ),
            style::switch(
                "Reduce motion",
                "Nothing slides or blinks. Lith also does this if your system asked for less motion when it started.",
                form.reduce_motion,
                Message::ReduceMotion,
            ),
        ];
        column![
            style::title("Settings"),
            style::group("Clips", clips),
            style::group("Shortcuts", shortcuts),
            style::group("Startup and alerts", startup),
            style::group("Studio", editor),
            style::group("Appearance", appearance),
            style::group("About", self.about(wide)),
        ]
        .spacing(28)
        .into()
    }

    /// The version, and a search for newer ones.
    fn about(&self, wide: bool) -> Vec<Element<'_, Message>> {
        let updates = &self.updates;
        let words = match &updates.state {
            Checked::Not => "Asks GitHub for its list of releases when you press it.".into(),
            Checked::Asking => "Asking GitHub…".into(),
            Checked::Done(Ok(Found::Latest)) => "There is nothing newer.".into(),
            Checked::Done(Ok(Found::Newer(release))) => {
                format!("Lith {} is available.", release.version)
            }
            Checked::Done(Ok(Found::Elsewhere(version))) => {
                format!("Lith {version} is out, but has no download for this system.")
            }
            Checked::Done(Err(problem)) => problem.clone(),
        };
        let asking = matches!(updates.state, Checked::Asking);
        let mut about = vec![
            style::fact("Lith", concat!("Version ", env!("CARGO_PKG_VERSION"))),
            style::setting(
                "Kind of updates",
                "Alpha versions come sooner and are less tested.",
                style::segments(
                    [("Stable", Channel::Stable), ("Alpha", Channel::Alpha)],
                    &updates.channel,
                    Message::UpdateChannel,
                ),
                wide,
            ),
            style::setting(
                "Updates",
                words,
                style::action("Look for updates", style::secondary)
                    .on_press_maybe((!asking).then_some(Message::CheckUpdates)),
                wide,
            ),
        ];
        if let Checked::Done(Ok(Found::Newer(release))) = &updates.state {
            let mut news = column![].spacing(style::NEAR);
            let notes = release.notes.trim();
            if !notes.is_empty() {
                let mut start: String = notes.chars().take(NOTES).collect();
                if start.len() < notes.len() {
                    start.push('…');
                }
                news = news.push(style::note(start).width(Length::Fill));
            }
            about.push(
                container(
                    news.push(
                        row![
                            style::action("Download", style::primary)
                                .on_press(Message::Browse(release.download.clone())),
                            style::action("Read more on GitHub", style::secondary)
                                .on_press(Message::Browse(release.page.clone())),
                        ]
                        .spacing(style::NEAR),
                    ),
                )
                .padding([14, 0])
                .into(),
            );
        }
        about
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_closed_app_stays_chosen_and_never_becomes_the_display() {
        let display = Source {
            app: None,
            title: String::new(),
        };
        let mut sources = vec![display.clone()];
        keep_source(&mut sources, "game.exe");
        keep_source(&mut sources, "GAME.exe");
        let chosen: Vec<_> = sources
            .iter()
            .filter(|source| source.is(Some("Game.exe")))
            .collect();
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].to_string(), "game.exe, not open now");
        assert!(!display.is(Some("game.exe")) && display.is(None));
        assert_eq!(display.to_string(), "Main display");
    }

    #[test]
    fn history_is_limited_only_beyond_the_buffer_budget() {
        assert_eq!(history_limit("600", "6000"), None);
        // 512 MiB at 1.5 MB per second.
        assert_eq!(history_limit("600", "12000"), Some(357));
        assert_eq!(history_limit("357", "12000"), None);
        assert_eq!(history_limit("x", "12000"), None);
        assert_eq!(history_limit("30", "0"), None);
    }
}
