// Without this, Windows opens a console beside the window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod desktop;
#[cfg(target_os = "linux")]
mod drops;
mod encoder;
mod game_detection;
mod hotkey;
mod menu;
mod platform;
mod recorder;
mod smart_export;
mod status;
mod studio;
mod tray;
mod ui;
mod updates;

use backend::Command;
use status::{Board, Request, Status};
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
#[cfg(unix)]
use tokio::sync::oneshot;

fn main() -> iced::Result {
    #[cfg(windows)]
    platform::install_panic_log();
    let background = std::env::args().nth(1).as_deref() == Some("--background");
    if std::env::args().nth(1).as_deref() == Some("--check") {
        std::process::exit(check());
    }
    #[cfg(unix)]
    if !background && std::env::args().nth(1).is_some() {
        let result = match std::env::args().nth(1).as_deref() {
            Some("save") => ask_running(b"save\n"),
            Some("toggle") => ask_running(b"togl\n"),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: lith-client [save | toggle | --background | --check]",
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
    if !background && std::env::args_os().nth(1).is_some() {
        eprintln!("Windows replay is controlled from Lith's window and its tray icon");
        std::process::exit(1);
    }
    // One copy runs at a time; opening Lith again brings its window back.
    let Some(lock) = claim_instance() else {
        return Ok(());
    };
    menu::add();
    let (sender, receiver) = mpsc::unbounded_channel();
    let board = Arc::new(Board::new(Status {
        state: "Stopped".into(),
        ..Status::default()
    }));
    let (mut preferences, problem) = ui::preferences::load();
    // So that it can be opened and found before the first clip. A folder that somebody chose is not
    // made here: it may be on a disk that is not connected.
    if preferences.settings.output == recorder::Settings::default().output {
        let _ = std::fs::create_dir_all(&preferences.settings.output);
    }
    if let Some(problem) = problem {
        let mut status = board.lock();
        status.warn(problem);
        // Settings may have changed, so do not stay hidden.
        status.requests.push(Request::Reveal);
    }
    // The switch shows what will happen, which need not be what was last saved.
    #[cfg(any(target_os = "linux", windows))]
    if let Some(starts) = desktop::starts_at_login() {
        preferences.behavior.start_at_login = starts;
    }
    let backend = {
        let (sender, board, preferences) = (sender.clone(), board.clone(), preferences.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().expect("Tokio runtime");
            runtime.block_on(backend::run(
                receiver,
                sender,
                board,
                preferences,
                background,
            ));
            // Held until every recording is finished, so a new copy cannot start before that.
            drop(lock);
        })
    };
    // Recording must outlive a window that crashes or loses its connection to the desktop.
    let window = std::panic::AssertUnwindSafe(|| {
        ui::run(sender.clone(), board.clone(), preferences, background)
    });
    let result = std::panic::catch_unwind(window);
    if matches!(result, Ok(Ok(()))) || board.lock().closing {
        let _ = sender.send(Command::Shutdown);
    } else {
        lose_window(&board);
    }
    drop(sender);
    let _ = backend.join();
    result.unwrap_or(Ok(()))
}

/// Say which FFmpeg Lith uses and whether it can record with it. For support and for packaging.
fn check() -> i32 {
    let result = platform::check_tools().and_then(|found| {
        let encode = |mode| encoder::detect(mode).map(|(name, _)| name);
        let software = encode("Software").map_err(|error| error.to_string())?;
        let automatic = encode("Auto").map_err(|error| error.to_string())?;
        Ok(format!(
            "{found}Graphics adapter vendors: {}\nEncoders: {software} works, Automatic uses {automatic}\n  {}",
            encoder::adapters::vendors(),
            encoder::survey().join("\n  ")
        ))
    });
    match result {
        Ok(found) => {
            println!("{found}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// Say that the window is gone, and let the recorder run until its work is done.
fn lose_window(board: &Board) {
    let live = {
        let mut status = board.lock();
        status.window_lost = true;
        status.state != "Stopped" || status.kept_until.is_some()
    };
    if live && let Ok(runtime) = tokio::runtime::Runtime::new() {
        runtime.block_on(desktop::notify(
            "Lith's window crashed",
            "Instant replay still runs and your shortcuts work. Turn replay off to close Lith, then open it again.",
        ));
    }
}

/// Take the lock that only one copy of Lith holds, or show the copy that has it.
fn claim_instance() -> Option<Option<std::fs::File>> {
    // Without a folder for it there is no lock to share, but recording can still work.
    let Some(lock) = open_lock() else {
        return Some(None);
    };
    // The other copy may be starting, or finishing a recording after Quit.
    for attempt in 0..20 {
        match lock.try_lock() {
            Ok(()) => return Some(Some(lock)),
            Err(std::fs::TryLockError::Error(_)) if cfg!(windows) => return Some(None),
            Err(_) => {}
        }
        if show_running() {
            return None;
        }
        if attempt < 19 {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    say_busy();
    None
}

#[cfg(windows)]
fn open_lock() -> Option<std::fs::File> {
    let folder = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Lith");
    std::fs::create_dir_all(&folder).ok()?;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("instance.lock"))
        .ok()
}

#[cfg(unix)]
fn open_lock() -> Option<std::fs::File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(recorder::socket_path().ok()?.with_extension("lock"))
        .ok()
}

#[cfg(windows)]
use tray::windows::show_running;

#[cfg(unix)]
fn show_running() -> bool {
    ask_running(b"show\n").is_ok()
}

#[cfg(windows)]
fn say_busy() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MessageBoxW};
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            windows_sys::w!(
                "Lith cannot open its window yet. It is finishing a recording, or its window crashed. If this stays, choose Quit Lith in the tray and open it again."
            ),
            windows_sys::w!("Lith"),
            MB_ICONINFORMATION,
        );
    }
}

#[cfg(unix)]
fn say_busy() {
    // Either may be why, and the copy that runs does not say which.
    let why = "It is finishing a recording, or its window crashed. If this stays, choose Quit Lith in the tray and open it again.";
    eprintln!("Lith cannot open its window yet. {why}");
    if let Ok(runtime) = tokio::runtime::Runtime::new() {
        runtime.block_on(desktop::notify("Lith cannot open its window yet", why));
    }
}

#[cfg(unix)]
fn ask_running(request: &[u8; 5]) -> io::Result<String> {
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
        stream.write_all(request).await?;
        let mut response = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(if request == b"save\n" { 70 } else { 3 }),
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
pub async fn socket_server(
    sender: mpsc::UnboundedSender<Command>,
    mut stop: oneshot::Receiver<()>,
    board: Arc<Board>,
) -> io::Result<()> {
    let path = recorder::socket_path()?;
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
        let board = board.clone();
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
                Ok(Ok(_)) if &request == b"togl\n" => {
                    let _ = sender.send(Command::Toggle);
                    "OK toggled instant replay\n".into()
                }
                Ok(Ok(_)) if &request == b"show\n" => {
                    let mut status = board.lock();
                    if status.window_lost {
                        "ERR Lith's window crashed\n".into()
                    } else if status.closing {
                        "ERR Lith is closing\n".into()
                    } else {
                        status.requests.push(Request::Show);
                        "OK shown\n".into()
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
