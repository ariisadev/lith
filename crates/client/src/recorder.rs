use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{ SystemTime, UNIX_EPOCH};
use tokio::process::{Child, Command};
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::PersistMode;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use pipewire as pw;
use std::io::Write;
use std::os::fd::OwnedFd;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::VideoFormat;
use pw::spa::param::ParamType;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::{Choice, ChoiceEnum, SpaTypes};


const BUFFER_DIR: &str = "/dev/shm/lith_buffer";
pub const OUTPUT_DIR: &str = "/home/ari/Videos/Lith";


pub struct FfmpegRecorder {
    _child: Child, // Held so `kill_on_drop(true)` when ffmpeg done it dead
}

fn spawn_pipewire_thread(pw_fd: OwnedFd, node_id: u32, mut ffmpeg_stdin: std::process::ChildStdin) {
    std::thread::spawn(move || {
        pw::init();

        let mainloop = pw::main_loop::MainLoopBox::new(None).expect("PW MainLoop failed");
        let context = pw::context::ContextBox::new(mainloop.loop_(), None).expect("PW Context failed");
        let core = context.connect_fd(pw_fd, None).expect("PW connect_fd failed");

        let stream = pw::stream::StreamBox::new(
            &core,
            "lith-capture",
            pw::properties::properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )
        .expect("PW Stream failed");

        let _listener = stream
            .add_local_listener_with_user_data(())
            .process(move |stream, _| {
                if let Some(mut buffer) = stream.dequeue_buffer() {
                    if let Some(data) = buffer.datas_mut().first_mut() {
                        let size = data.chunk().size() as usize;
                        if let Some(slice) = data.data() {
                            if size > 0 && size <= slice.len() {
                                let _ = ffmpeg_stdin.write_all(&slice[..size]);
                            }
                        }
                    }
                }
            })
            .register()
            .expect("PW listener failed");
        let obj = Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::EnumFormat.as_raw(),
            properties: vec![
                Property {
                    key: FormatProperties::MediaType.as_raw(),
                    flags: PropertyFlags::empty(),
                    value: Value::Id(pw::spa::utils::Id(MediaType::Video.as_raw())),
                },
                Property {
                    key: FormatProperties::MediaSubtype.as_raw(),
                    flags: PropertyFlags::empty(),
                    value: Value::Id(pw::spa::utils::Id(MediaSubtype::Raw.as_raw())),
                },
                Property {
                    key: FormatProperties::VideoFormat.as_raw(),
                    flags: PropertyFlags::empty(),
                    
                    value: Value::Choice(ChoiceValue::Id(Choice(
                        pw::spa::utils::ChoiceFlags::empty(),
                        ChoiceEnum::Enum {
                            default: pw::spa::utils::Id(VideoFormat::BGRx.as_raw()),
                            alternatives: vec![
                                pw::spa::utils::Id(VideoFormat::BGRx.as_raw()),
                                pw::spa::utils::Id(VideoFormat::BGRA.as_raw()),
                            ],
                        },
                    ))),

                },
            ],
        };

        let pod_bytes = PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &Value::Object(obj),
        )
        .expect("Failed to serialize format pod")
        .0
        .into_inner();

        let pod = Pod::from_bytes(&pod_bytes).expect("Invalid pod bytes");

        stream
            .connect(
                pw::spa::utils::Direction::Input,
                Some(node_id),
                pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut [pod],
            )
            .expect("PW connect failed");

        mainloop.run();
    });
}

impl FfmpegRecorder {
    pub fn start(pw_fd: OwnedFd, node_id: u32, width: u32, height: u32) -> std::io::Result<Self> {
        let _ = fs::remove_dir_all(BUFFER_DIR);
        fs::create_dir_all(BUFFER_DIR)?;
        fs::create_dir_all(OUTPUT_DIR)?;

        let mut child = Command::new("ffmpeg")
            .args([
                "-use_wallclock_as_timestamps", "1",
                "-f", "rawvideo",
                "-pixel_format", "bgr0",
                "-video_size", &format!("{width}x{height}"),
                "-framerate", "60",
                "-i", "-",
                "-f", "pulse",
                "-i", "@DEFAULT_MONITOR@",
                "-vaapi_device", "/dev/dri/renderD128",
                "-vf", "format=nv12,hwupload",
                "-fps_mode", "cfr",
                "-r", "60",
                "-c:v", "h264_vaapi",
                "-c:a", "aac",
                "-f", "segment",
                "-segment_time", "2",
                "-segment_wrap", "15",
                "-reset_timestamps", "1",
                &format!("{BUFFER_DIR}/seg_%03d.ts"),
            ])
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;

        let tokio_stdin = child.stdin.take().expect("Failed to open ffmpeg stdin");
        let std_stdin: std::process::ChildStdin = tokio_stdin.into_owned_fd()?.into();

        spawn_pipewire_thread(pw_fd, node_id, std_stdin);

        Ok(Self { _child: child })
    }


    pub async fn save_clip(&self, out_file: &str) -> std::io::Result<()> {
        // I hate this already
        let mut chunks: Vec<(PathBuf, SystemTime)> = Vec::new();
        for entry in fs::read_dir(BUFFER_DIR)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("ts") {
                chunks.push((path, entry.metadata()?.modified()?));
            }
        }
        chunks.sort_by_key(|(_, modified)| *modified);
        chunks.pop();
        if chunks.is_empty() { 
            println!("Buffer warming up, wait 2 seconds!"); return Ok(());
                }

        // Some concat bullshit, i was half asleep making this i dont remember shit
        let concat_list: String = chunks
            .iter()
            .map(|(p, _)| format!("file '{}'\n", p.display()))
            .collect();
        let concat_path = format!("{BUFFER_DIR}/concat.txt");
        fs::write(&concat_path, concat_list)?;

        // Remux into final .mp4
        Command::new("ffmpeg")
            .args(["-y", "-f", "concat", "-safe", "0", "-i", &concat_path, "-c", "copy", out_file])
            .status()
            .await?;

        Ok(())
    }
}


