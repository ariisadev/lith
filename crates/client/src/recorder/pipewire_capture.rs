use super::*;
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::{Choice, ChoiceEnum, SpaTypes};
use shared::capture::{Format, FrameMessage, packed_frame};

pub(super) fn capture(
    fd: OwnedFd,
    node_id: u32,
    sender: mpsc::SyncSender<FrameMessage>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    fps: u32,
    queued: Arc<AtomicBool>,
) -> io::Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(pw_error)?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(pw_error)?;
    let core = context.connect_fd(fd, None).map_err(pw_error)?;
    let stream = pw::stream::StreamBox::new(&core, "lith-capture", pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen",
    }).map_err(pw_error)?;
    let mut next_frame: Option<Instant> = None;
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let listener = stream
        .add_local_listener_with_user_data(None::<Format>)
        .state_changed({
            let error = error.clone();
            let stop = stop.clone();
            move |_, _, old, new| {
                let message = match new {
                    pw::stream::StreamState::Error(message) => Some(message),
                    pw::stream::StreamState::Unconnected
                        if old != pw::stream::StreamState::Unconnected =>
                    {
                        Some("PipeWire capture disconnected".into())
                    }
                    _ => None,
                };
                if let Some(message) = message {
                    *error.lock().unwrap() = Some(message);
                    stop.store(true, Ordering::Relaxed);
                }
            }
        })
        .param_changed({
            let sender = sender.clone();
            let error = error.clone();
            let stop = stop.clone();
            move |_, format, id, pod| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let Some(pod) = pod else {
                    return;
                };
                let mut info = VideoInfoRaw::new();
                if info.parse(pod).is_err() {
                    *error.lock().unwrap() = Some("unsupported PipeWire format".into());
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
                let pixel = match info.format() {
                    VideoFormat::BGRx => "bgr0",
                    VideoFormat::BGRA => "bgra",
                    _ => {
                        *error.lock().unwrap() = Some("unsupported PipeWire pixel format".into());
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                let size = info.size();
                if size.width < 2 || size.height < 2 || size.width > 7680 || size.height > 4320 {
                    *error.lock().unwrap() = Some("invalid capture size".into());
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
                let next = Format {
                    width: size.width,
                    height: size.height,
                    pixel,
                };
                if *format == Some(next) {
                    return;
                }
                *format = Some(next);
                if sender.try_send(FrameMessage::Format(next)).is_err() {
                    *error.lock().unwrap() = Some("capture format update was lost".into());
                    stop.store(true, Ordering::Relaxed);
                }
            }
        })
        .process(move |stream, format| {
            if let Some(mut buffer) = stream.dequeue_buffer() {
                let Some(format) = *format else {
                    return;
                };
                let now = Instant::now();
                if next_frame.is_some_and(|due| now < due) {
                    return;
                }
                if queued.swap(true, Ordering::Relaxed) {
                    return;
                }
                let mut sent = false;
                if let Some(data) = buffer.datas_mut().first_mut() {
                    let chunk = data.chunk();
                    let (offset, size, stride) = (
                        chunk.offset() as usize,
                        chunk.size() as usize,
                        chunk.stride(),
                    );
                    if let Some(bytes) = data.data()
                        && let Some(frame) =
                            packed_frame(bytes, offset, size, stride, format.width, format.height)
                        && sender.try_send(FrameMessage::Frame(now, frame)).is_ok()
                    {
                        sent = true;
                        let due = next_frame.unwrap_or(now);
                        next_frame = Some(if now.duration_since(due) >= interval {
                            now + interval
                        } else {
                            due + interval
                        });
                    }
                }
                if !sent {
                    queued.store(false, Ordering::Relaxed);
                }
            }
        })
        .register()
        .map_err(pw_error)?;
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
    let bytes = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
        .map_err(pw_error)?
        .0
        .into_inner();
    let pod = Pod::from_bytes(&bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid PipeWire format pod"))?;
    stream
        .connect(
            pw::spa::utils::Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [pod],
        )
        .map_err(pw_error)?;
    while !stop.load(Ordering::Relaxed) {
        mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)));
    }
    drop(listener);
    Ok(())
}

fn pw_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
