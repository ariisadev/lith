#[cfg(any(windows, test))]
mod hotkey;
#[cfg(windows)]
use hotkey::shortcut_task;
mod encoder;
mod platform;
mod recorder;
mod smart_export;
mod studio;
mod ui;

#[cfg(unix)]
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
#[cfg(unix)]
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
#[cfg(unix)]
use ashpd::desktop::{PersistMode, Session, SessionPortal};
#[cfg(unix)]
use futures_util::StreamExt;
use recorder::{FfmpegRecorder, Settings};
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

#[derive(Default, Clone)]
pub struct Status {
    pub state: String,
    pub notice: String,
    pub available_seconds: f64,
    pub buffer_bytes: u64,
    pub target_seconds: u32,
    pub encoder: String,
    pub audio: String,
    pub shortcut: String,
    pub shortcut_hint: String,
    pub exporting: bool,
    pub export_revision: u64,
    pub last_export: Option<PathBuf>,
}

pub enum Command {
    Start(Settings),
    Stop,
    Save(Option<oneshot::Sender<Result<PathBuf, String>>>),
    Shutdown,
}

fn main() -> iced::Result {
    #[cfg(unix)]
    if std::env::args().nth(1).is_some() {
        let result = match std::env::args().nth(1).as_deref() {
            Some("save") => cli_save(),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: lith-client [save]",
            )),
        };
        match result {
            Ok(message) => println!("{message}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some() {
        eprintln!("Windows replay is controlled from the Lith window");
        std::process::exit(1);
    }
    let (sender, receiver) = mpsc::unbounded_channel();
    let status = Arc::new(Mutex::new(Status {
        state: "Stopped".into(),
        shortcut: shortcut_status().into(),
        ..Status::default()
    }));
    let backend_status = status.clone();
    let backend_sender = sender.clone();
    let backend = std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("Tokio runtime");
        if let Err(e) = runtime.block_on(run_backend(
            receiver,
            backend_sender,
            backend_status.clone(),
        )) {
            backend_status.lock().unwrap().notice = e.to_string();
        }
    });
    let result = ui::run(sender.clone(), status);
    let _ = sender.send(Command::Shutdown);
    drop(sender);
    let _ = backend.join();
    result
}

#[cfg(unix)]
fn cli_save() -> io::Result<String> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let path = recorder::socket_path()?;
        if !path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Lith is not running",
            ));
        }
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream.write_all(b"save\n").await?;
        let mut response = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(70),
            stream.read_to_string(&mut response),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "clip request timed out"))??;
        if let Some(message) = response.strip_prefix("OK ") {
            Ok(message.trim().to_string())
        } else {
            Err(io::Error::other(response.trim().to_string()))
        }
    })
}

#[cfg(unix)]
async fn socket_server(
    sender: mpsc::UnboundedSender<Command>,
    mut stop: oneshot::Receiver<()>,
) -> io::Result<()> {
    let path = recorder::socket_path()?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("Cannot claim Lith command socket: {e}")))?;
    if path.exists() {
        match tokio::net::UnixStream::connect(&path).await {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "Lith is already running",
                ));
            }
            Err(e)
                if e.kind() == io::ErrorKind::ConnectionRefused
                    && std::fs::symlink_metadata(&path)?.file_type().is_socket() =>
            {
                std::fs::remove_file(&path)?;
            }
            Err(e) => return Err(e),
        }
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    struct SocketGuard(PathBuf);
    impl Drop for SocketGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = SocketGuard(path.clone());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    let mut clients = tokio::task::JoinSet::new();
    loop {
        let (mut stream, _) = tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => continue,
            connection = listener.accept(), if clients.len() < 8 => connection?,
        };
        let sender = sender.clone();
        clients.spawn(async move {
            let mut request = [0; 5];
            let response = match tokio::time::timeout(
                std::time::Duration::from_secs(2),
                stream.read_exact(&mut request),
            )
            .await
            {
                Ok(Ok(_)) if &request == b"save\n" => {
                    let (reply, result) = oneshot::channel();
                    if sender.send(Command::Save(Some(reply))).is_err() {
                        "ERR Lith is shutting down\n".to_string()
                    } else {
                        match result.await {
                            Ok(Ok(path)) => format!("OK {}\n", path.display()),
                            Ok(Err(e)) => format!("ERR {e}\n"),
                            Err(_) => "ERR export cancelled\n".into(),
                        }
                    }
                }
                _ => "ERR unknown command\n".into(),
            };
            let _ = stream.write_all(response.as_bytes()).await;
        });
    }
    while clients.join_next().await.is_some() {}
    Ok(())
}

#[cfg(unix)]
async fn close_session<T: SessionPortal>(session: Session<'_, T>) {
    let _ = tokio::time::timeout(Duration::from_secs(2), session.close()).await;
}

#[cfg(unix)]
async fn shortcut_task(
    sender: mpsc::UnboundedSender<Command>,
    trigger: String,
    mut stop: oneshot::Receiver<()>,
    status: Arc<Mutex<Status>>,
) -> Result<(), String> {
    let (shortcuts, session) = tokio::select! {
        _ = &mut stop => return Ok(()),
        result = async {
            let shortcuts = GlobalShortcuts::new().await?;
            let session = shortcuts.create_session().await?;
            Ok::<_, ashpd::Error>((shortcuts, session))
        } => result.map_err(|e| e.to_string())?,
    };
    let result = tokio::select! {
        _ = &mut stop => Ok(()),
        result = async {
            let mut stream = shortcuts.receive_activated().await.map_err(|e| e.to_string())?;
            let request = shortcuts.bind_shortcuts(
                &session,
                &[NewShortcut::new("save_clip", "Save Lith Replay Clip").preferred_trigger(trigger.as_str())],
                None,
            ).await.map_err(|e| e.to_string())?;
            let response = request.response().map_err(|e| e.to_string())?;
            let binding = response.shortcuts().iter().find(|shortcut| shortcut.id() == "save_clip")
                .ok_or("The desktop did not assign a shortcut")?;
            {
                let mut status = status.lock().unwrap();
                status.shortcut = "Portal shortcut assigned at start".into();
                status.shortcut_hint = binding.trigger_description().into();
            }
            while let Some(event) = stream.next().await {
                if event.shortcut_id() == "save_clip" {
                    let _ = sender.send(Command::Save(None));
                }
            }
            Err("portal stopped sending shortcut events".into())
        } => result,
    };
    close_session(session).await;
    result
}

#[cfg(windows)]
type CaptureSession = ((), FfmpegRecorder);
#[cfg(unix)]
type CaptureSession = (Session<'static, Screencast<'static>>, FfmpegRecorder);
type CaptureResult = Result<Option<CaptureSession>, String>;
type PortalTask = (oneshot::Sender<()>, tokio::task::JoinHandle<()>);

async fn stop_portal(task: Option<PortalTask>) {
    if let Some((cancel, task)) = task {
        drop(cancel);
        let _ = task.await;
    }
}

async fn cancel_start(cancel: oneshot::Sender<()>, task: tokio::task::JoinHandle<CaptureResult>) {
    let _ = cancel.send(());
    if let Ok(Ok(Some((_session, recorder)))) = task.await {
        #[cfg(unix)]
        close_session(_session).await;
        let _ = tokio::task::spawn_blocking(move || drop(recorder)).await;
    }
}

#[cfg(unix)]
async fn start_capture(settings: Settings, mut stop: oneshot::Receiver<()>) -> CaptureResult {
    settings.validate().map_err(|e| e.to_string())?;
    let (screencast, session) = tokio::select! {
        _ = &mut stop => return Ok(None),
        result = async {
            let screencast = Screencast::new().await?;
            let session = screencast.create_session().await?;
            Ok::<_, ashpd::Error>((screencast, session))
        } => result.map_err(|e| e.to_string())?,
    };
    let result = tokio::select! {
        _ = &mut stop => Ok(None),
        result = async {
            screencast.select_sources(&session, CursorMode::Embedded, SourceType::Monitor.into(), false, None, PersistMode::DoNot).await.map_err(|e| e.to_string())?.response().map_err(|e| e.to_string())?;
            let response = screencast.start(&session, None).await.map_err(|e| e.to_string())?.response().map_err(|e| format!("Screen capture denied or cancelled: {e}"))?;
            let node = response.streams().first().ok_or("No screen was selected")?.pipe_wire_node_id();
            let fd = screencast.open_pipe_wire_remote(&session).await.map_err(|e| e.to_string())?;
            FfmpegRecorder::start(fd, node, settings).map(Some).map_err(|e| e.to_string())
        } => result,
    };
    match result {
        Ok(Some(recorder)) => Ok(Some((session, recorder))),
        result => {
            close_session(session).await;
            result.map(|_| None)
        }
    }
}

#[cfg(windows)]
async fn start_capture(settings: Settings, mut stop: oneshot::Receiver<()>) -> CaptureResult {
    let recorder = tokio::task::spawn_blocking(move || FfmpegRecorder::start(settings))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    if stop.try_recv().is_ok() {
        let _ = tokio::task::spawn_blocking(move || drop(recorder)).await;
        return Ok(None);
    }
    Ok(Some(((), recorder)))
}

fn shortcut_status() -> &'static str {
    if cfg!(windows) {
        "Global binding checked when recording starts"
    } else {
        "Checked when recording starts"
    }
}

async fn run_backend(
    mut receiver: mpsc::UnboundedReceiver<Command>,
    sender: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<Status>>,
) -> io::Result<()> {
    #[cfg(unix)]
    let (socket_stop, socket_task) = {
        let socket_sender = sender.clone();
        let socket_status = status.clone();
        let (socket_stop, socket_cancel) = oneshot::channel();
        let socket_task = tokio::spawn(async move {
            if let Err(e) = socket_server(socket_sender, socket_cancel).await {
                socket_status.lock().unwrap().notice = format!("Clip command unavailable: {e}");
            }
        });
        (socket_stop, socket_task)
    };
    let mut recorder: Option<Arc<Mutex<FfmpegRecorder>>> = None;
    let mut failed = false;
    #[cfg(unix)]
    let mut screencast_session = None;
    let mut shortcut = None;
    let mut starting: Option<(
        oneshot::Sender<()>,
        tokio::task::JoinHandle<CaptureResult>,
        String,
    )> = None;
    let mut export: Option<tokio::task::JoinHandle<()>> = None;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    #[cfg(unix)]
    {
        match tokio::time::timeout(
            Duration::from_secs(2),
            ashpd::register_host_app("org.lith.Client".try_into().expect("valid app ID")),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("Lith: desktop portal app registration unavailable: {e}"),
            Err(_) => eprintln!("Lith: desktop portal app registration timed out"),
        }
        let portal_status = status.clone();
        tokio::spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(2), GlobalShortcuts::new()).await;
            let mut status = portal_status.lock().unwrap();
            if status.state == "Stopped" && status.shortcut == "Checked when recording starts" {
                status.shortcut = match result {
                    Ok(Ok(_)) => "Portal available · binds when recording starts".into(),
                    Ok(Err(_)) => "Portal unavailable · use the CLI fallback".into(),
                    Err(_) => "Portal check timed out · use the CLI fallback".into(),
                };
            }
        });
    }
    loop {
        tokio::select! {
                    command = receiver.recv() => match command {
                        Some(Command::Start(settings)) => {
                            if recorder.is_some() || starting.is_some() { continue; }
                            failed = false;
                            {
                                let mut status = status.lock().unwrap();
                                status.state = if cfg!(windows) { "Starting Windows capture…" } else { "Requesting screen capture permission…" }.into();
                                status.notice.clear();
                                status.available_seconds = 0.0;
                                status.buffer_bytes = 0;
                                status.target_seconds = settings.duration;
                                status.encoder.clear();
                                status.audio.clear();
                            }
                            let trigger = settings.shortcut.clone();
                            let (cancel, stop) = oneshot::channel();
                            starting = Some((cancel, tokio::spawn(start_capture(settings, stop)), trigger));
                        }
                        Some(Command::Stop) => {
                            if let Some((cancel, task, _)) = starting.take() {
                                cancel_start(cancel, task).await;
                            }
                                    stop_portal(shortcut.take()).await;
                            #[cfg(unix)]
        stop_portal(screencast_session.take()).await;
                            if let Some(rec) = recorder.take() { let _ = tokio::task::spawn_blocking(move || rec.lock().unwrap().stop()).await; }
                            failed = false;
                            let mut status = status.lock().unwrap();
                            status.state = "Stopped".into();
                            status.available_seconds = 0.0;
                            status.buffer_bytes = 0;
                            status.target_seconds = 0;
                            status.encoder.clear();
                            status.audio.clear();
                            status.shortcut = shortcut_status().into();
                            status.shortcut_hint.clear();
                        }
                        Some(Command::Save(reply)) => {
                            if export.as_ref().is_some_and(|job| !job.is_finished()) {
                                status.lock().unwrap().notice = "Export already in progress".into();
                                if let Some(reply) = reply { let _ = reply.send(Err("export already in progress".into())); }
                            } else if let Some(rec) = recorder.as_ref().cloned() {
                                let status = status.clone();
                                status.lock().unwrap().exporting = true;
                                let snapshot = tokio::task::spawn_blocking(move || rec.lock().unwrap().snapshot())
                                    .await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
                                export = Some(tokio::spawn(async move {
                                    let result = match snapshot {
                                        Ok(snapshot) => tokio::task::spawn_blocking(move || snapshot.save())
                                            .await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())),
                                        Err(e) => Err(e),
                                    };
                                    {
                                        let mut status = status.lock().unwrap();
                                        status.exporting = false;
                                        status.notice = match &result {
                                            Ok(path) => {
                                                status.last_export = Some(path.clone());
                                                status.export_revision = status.export_revision.wrapping_add(1);
                                                format!("Saved {}", path.display())
                                            }
                                            Err(e) => format!("Export failed: {e}"),
                                        };
                                    }
                                    if let Some(reply) = reply { let _ = reply.send(result); }
                                }));
                            } else {
                                status.lock().unwrap().notice = "Buffer is stopped".into();
                                if let Some(reply) = reply { let _ = reply.send(Err("buffer is stopped".into())); }
                            }
                        }
                        Some(Command::Shutdown) => break,
                        None => break,
                    },
                    result = async { (&mut starting.as_mut().unwrap().1).await }, if starting.is_some() => {
                        let (_, _, _trigger) = starting.take().unwrap();
                        match result.map_err(|e| e.to_string()).and_then(|result| result) {
                            Ok(Some((_session, rec))) => {
                                #[cfg(unix)]
                                {
                                let session = _session;
                                let error = rec.error.clone();
                                let (cancel, stop) = oneshot::channel();
                                let task = tokio::spawn(async move {
                                    tokio::select! {
                                        _ = stop => {}
                                        result = async {
                                            let closed = session.receive_closed().await?;
                                            futures_util::pin_mut!(closed);
                                            let _ = closed.next().await;
                                            Ok::<_, ashpd::Error>(())
                                        } => {
                                            let message = match result {
                                                Ok(()) => "Screen sharing ended".into(),
                                                Err(e) => format!("Could not monitor screen sharing: {e}"),
                                            };
                                            *error.lock().unwrap() = Some(message);
                                        }
                                    }
                                    close_session(session).await;
                                });
                                screencast_session = Some((cancel, task));
                                }
                                recorder = Some(Arc::new(Mutex::new(rec)));
                                {
                                    let mut status = status.lock().unwrap();
                                    status.state = "Starting encoder…".into();
                                    status.shortcut = "Registering save shortcut…".into();
                                }
                                {
                                let (cancel, stop) = oneshot::channel();
                                let shortcut_sender = sender.clone();
                                let shortcut_status = status.clone();
                                let task = tokio::spawn(async move {
                                    if let Err(e) = shortcut_task(shortcut_sender, _trigger, stop, shortcut_status.clone()).await {
                                        let mut status = shortcut_status.lock().unwrap();
                                        status.shortcut = format!("Global shortcut unavailable: {e}");
                                        status.shortcut_hint.clear();
                                    }
                                });
                                shortcut = Some((cancel, task));
                                }
                            }
                            Ok(None) => status.lock().unwrap().state = "Stopped".into(),
                            Err(e) => { let mut state = status.lock().unwrap(); state.state = "Stopped".into(); state.notice = e; }
                        }
                    }
                    _ = tick.tick() => {
                        let error = recorder.as_ref().and_then(|rec| rec.try_lock().ok()?.error.lock().unwrap().take());
                        if let Some(error) = error {
                                    stop_portal(shortcut.take()).await;
                            #[cfg(unix)]
        stop_portal(screencast_session.take()).await;
                            if let Some(rec) = recorder.as_ref().cloned() {
                                let _ = tokio::task::spawn_blocking(move || rec.lock().unwrap().halt()).await;
                            }
                            failed = true;
                            let mut state = status.lock().unwrap();
                            state.notice = error;
                            state.state = "Recording failed".into();
                            state.shortcut = "Inactive after recording failure".into();
                            state.shortcut_hint.clear();
                        } else if let Some(rec) = recorder.as_ref().and_then(|rec| rec.try_lock().ok()) {
                            let report = rec.report();
                            let mut state = status.lock().unwrap();
                            (state.encoder, state.audio) = (report.encoder, report.audio);
                            (state.available_seconds, state.buffer_bytes) = (report.available_seconds, report.bytes);
                            if let Some(warning) = rec.warning.lock().unwrap().take() {
                                state.notice = warning;
                            }
                            if !failed && rec.active.load(std::sync::atomic::Ordering::Relaxed) {
                                state.state = "Recording".into();
                            }
                        }
                    }
                }
    }
    if let Some((cancel, task, _)) = starting.take() {
        cancel_start(cancel, task).await;
    }
    stop_portal(shortcut).await;
    #[cfg(unix)]
    stop_portal(screencast_session).await;
    if let Some(rec) = recorder.take() {
        let _ = tokio::task::spawn_blocking(move || rec.lock().unwrap().stop()).await;
    }
    drop(receiver);
    if let Some(export) = export {
        let _ = export.await;
    }
    #[cfg(unix)]
    drop(socket_stop);
    #[cfg(unix)]
    let _ = socket_task.await;
    Ok(())
}
