use crate::recorder::Settings;
use crate::{Command, Status};
use iced::widget::{button, checkbox, column, row, scrollable, text, text_input};
use iced::{Element, Subscription, Task};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub fn run(sender: mpsc::UnboundedSender<Command>, status: Arc<Mutex<Status>>) -> iced::Result {
    iced::application(
        move || (App::new(sender.clone(), status.clone()), Task::none()),
        App::update,
        App::view,
    )
    .subscription(App::subscription)
    .title("Lith")
    .run()
}

struct App {
    sender: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<Status>>,
    shown: Status,
    duration: String,
    fps: String,
    bitrate: String,
    resolution: String,
    output: String,
    encoder: String,
    shortcut: String,
    audio: bool,
    audio_source: String,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    Start,
    Stop,
    Save,
    Duration(String),
    Fps(String),
    Bitrate(String),
    Resolution(String),
    Output(String),
    Encoder(String),
    Shortcut(String),
    Audio(bool),
    AudioSource(String),
}

impl App {
    fn new(sender: mpsc::UnboundedSender<Command>, status: Arc<Mutex<Status>>) -> Self {
        let settings = Settings::default();
        Self {
            sender,
            status,
            shown: Status {
                state: "Stopped".into(),
                notice: String::new(),
            },
            duration: settings.duration.to_string(),
            fps: settings.fps.to_string(),
            bitrate: settings.bitrate.to_string(),
            resolution: "Source".into(),
            output: settings.output.display().to_string(),
            encoder: settings.encoder,
            shortcut: settings.shortcut,
            audio: settings.audio,
            audio_source: settings.audio_source,
        }
    }

    fn settings(&self) -> Result<Settings, String> {
        let (width, height) = if self.resolution.eq_ignore_ascii_case("source") {
            (None, None)
        } else {
            let (w, h) = self
                .resolution
                .split_once('x')
                .ok_or("Resolution must be Source or WIDTHxHEIGHT")?;
            (
                Some(w.parse().map_err(|_| "Invalid width")?),
                Some(h.parse().map_err(|_| "Invalid height")?),
            )
        };
        let settings = Settings {
            output: self.output.clone().into(),
            duration: self.duration.parse().map_err(|_| "Invalid duration")?,
            fps: self.fps.parse().map_err(|_| "Invalid FPS")?,
            bitrate: self.bitrate.parse().map_err(|_| "Invalid bitrate")?,
            width,
            height,
            encoder: self.encoder.clone(),
            shortcut: self.shortcut.clone(),
            audio: self.audio,
            audio_source: self.audio_source.clone(),
        };
        settings.validate().map_err(|e| e.to_string())?;
        Ok(settings)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => self.shown = self.status.lock().unwrap().clone(),
            Message::Start => match self.settings() {
                Ok(settings) => {
                    let _ = self.sender.send(Command::Start(settings));
                }
                Err(e) => {
                    self.shown.notice = e.clone();
                    self.status.lock().unwrap().notice = e;
                }
            },
            Message::Stop => {
                let _ = self.sender.send(Command::Stop);
            }
            Message::Save => {
                let _ = self.sender.send(Command::Save(None));
            }
            Message::Duration(v) => self.duration = v,
            Message::Fps(v) => self.fps = v,
            Message::Bitrate(v) => self.bitrate = v,
            Message::Resolution(v) => self.resolution = v,
            Message::Output(v) => self.output = v,
            Message::Encoder(v) => self.encoder = v,
            Message::Shortcut(v) => self.shortcut = v,
            Message::Audio(v) => self.audio = v,
            Message::AudioSource(v) => self.audio_source = v,
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(std::time::Duration::from_millis(250)).map(|_| Message::Tick)
    }

    fn view(&self) -> Element<'_, Message> {
        let failed = self.shown.state == "Recording failed";
        let stopped = self.shown.state == "Stopped";
        scrollable(
            column![
                text("Lith replay buffer").size(28),
                text(format!("Status: {}", self.shown.state)),
                row![
                    button("Start").on_press_maybe((stopped || failed).then_some(Message::Start)),
                    button("Stop").on_press_maybe((!stopped).then_some(Message::Stop)),
                    button("Save clip").on_press_maybe(
                        (self.shown.state == "Recording" || failed).then_some(Message::Save)
                    )
                ]
                .spacing(8),
                text("Replay duration (seconds)"),
                text_input("30", &self.duration).on_input(Message::Duration),
                text("FPS"),
                text_input("30", &self.fps).on_input(Message::Fps),
                text("Bitrate (kbps)"),
                text_input("6000", &self.bitrate).on_input(Message::Bitrate),
                text("Resolution (Source or WIDTHxHEIGHT)"),
                text_input("Source", &self.resolution).on_input(Message::Resolution),
                text("Encoder (Auto, Software, VAAPI, NVENC)"),
                text_input("Auto", &self.encoder).on_input(Message::Encoder),
                checkbox(self.audio)
                    .label("Record desktop audio")
                    .on_toggle(Message::Audio),
                text("PulseAudio monitor source"),
                text_input("@DEFAULT_MONITOR@", &self.audio_source).on_input(Message::AudioSource),
                text("Output directory"),
                text_input("Output directory", &self.output).on_input(Message::Output),
                text("Shortcut trigger"),
                text_input("F9", &self.shortcut).on_input(Message::Shortcut),
                text(&self.shown.notice),
            ]
            .padding(20)
            .spacing(8),
        )
        .into()
    }
}
