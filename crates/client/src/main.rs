mod recorder;
mod ui;

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::PersistMode;
use futures_util::StreamExt;
use recorder::{FfmpegRecorder, OUTPUT_DIR};
use std::time::{SystemTime, UNIX_EPOCH};
fn main() -> iced::Result {
    // Recorder runs on its own thread with its own tokio runtime
    std::thread::spawn(|| {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        if let Err(e) = rt.block_on(recorder_main()) {
            eprintln!("recorder error: {e}");
        }
    });

    // iced owns the main thread
    ui::run()
}

async fn recorder_main() -> Result<(), Box<dyn std::error::Error>> {
    ashpd::register_host_app("org.lith.Client".try_into()?).await?;
    println!("Starting Lith ring-buffer...");

    let screencast = Screencast::new().await?;
    let sc_session = screencast.create_session().await?;
    screencast
        .select_sources(
            &sc_session,
            CursorMode::Embedded,
            SourceType::Monitor.into(),
            false,
            None,
            PersistMode::ExplicitlyRevoked,
        )
        .await?;
    
    let response = screencast.start(&sc_session, None).await?.response()?;
    let pw_fd = screencast.open_pipe_wire_remote(&sc_session).await?;
    let node_id = response.streams()[0].pipe_wire_node_id();

    let (w, h) = response.streams()[0].size().unwrap_or((1920, 1200));
    let recorder = FfmpegRecorder::start(pw_fd, node_id, w as u32, h as u32)?;

    let shortcuts = GlobalShortcuts::new().await?;
    let session = shortcuts.create_session().await?;
    let save_shortcut =
        NewShortcut::new("save_clip", "Save Lith Replay Clip").preferred_trigger("F9");

    shortcuts
        .bind_shortcuts(&session, &[save_shortcut], None)
        .await?
        .response()?;
    let mut stream = shortcuts.receive_activated().await?;
    println!("Lith is live! Press F9 anytime to save a clip.");

    while let Some(event) = stream.next().await {
        if event.shortcut_id() == "save_clip" {
            let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let clip_path = format!("{OUTPUT_DIR}/clip_{timestamp}.mp4");
            println!("Saving clip to {clip_path}...");
            recorder.save_clip(&clip_path).await?;
            println!("Saved!");
        }
    }


    Ok(())
}
