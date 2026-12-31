use super::*;
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::{Choice, ChoiceEnum, SpaTypes};
use shared::capture::{Format, FrameGate, FrameMessage, Pacer, packed_frame};

pub(super) fn capture(
    fd: OwnedFd,
    node_id: u32,
    sender: mpsc::SyncSender<FrameMessage>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    fps: u32,
    queued: Arc<FrameGate>,
) -> io::Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(pw_error)?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(pw_error)?;
    let core = context.connect_fd(fd, None).map_err(pw_error)?;
    let stream = pw::stream::StreamBox::new(&core, "lith-capture", pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen",
    }).map_err(pw_error)?;
    let mut pacer = Pacer::new(fps);
    let unsent = std::rc::Rc::new(std::cell::Cell::new(false));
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
            let unsent = unsent.clone();
            let gate = queued.clone();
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
                    VideoFormat::RGBx => "rgb0",
                    VideoFormat::RGBA => "rgba",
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
                // Full while the recorder is busy with earlier sizes of a window being resized.
                let format = FrameMessage::Format(gate.delivered(next));
                unsent.set(sender.try_send(format).is_err());
            }
        })
        .process(move |stream, format| {
            if let Some(mut buffer) = stream.dequeue_buffer() {
                let Some(format) = *format else {
                    return;
                };
                if unsent.get() {
                    let format = FrameMessage::Format(queued.delivered(format));
                    unsent.set(sender.try_send(format).is_err());
                    if unsent.get() {
                        return;
                    }
                }
                let now = Instant::now();
                if !pacer.accepts(now) {
                    return;
                }
                if !queued.claim(queued.delivered(format).size()) {
                    // A fast screen must not count one lost frame several times.
                    pacer.advance(now);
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
                        && let Some(frame) = packed_frame(
                            &queued,
                            bytes,
                            offset,
                            size,
                            stride,
                            format.width,
                            format.height,
                        )
                        && sender.try_send(FrameMessage::Frame(now, frame)).is_ok()
                    {
                        sent = true;
                        pacer.advance(now);
                    }
                }
                if !sent {
                    queued.release();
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
                            pw::spa::utils::Id(VideoFormat::RGBx.as_raw()),
                            pw::spa::utils::Id(VideoFormat::RGBA.as_raw()),
                        ],
                    },
                ))),
            },
            // Without a ceiling a compositor may copy every refresh of a fast display.
            Property {
                key: FormatProperties::VideoMaxFramerate.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Fraction(Choice(
                    pw::spa::utils::ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: pw::spa::utils::Fraction { num: fps, denom: 1 },
                        min: pw::spa::utils::Fraction { num: 1, denom: 1 },
                        max: pw::spa::utils::Fraction { num: fps, denom: 1 },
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

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::utils::{Direction, Fraction, Id, Rectangle};

    /// A compositor-like source: variable rate, 144 Hz ceiling, one RGB format.
    fn compositor(format: VideoFormat, node: mpsc::Sender<u32>, stop: Arc<AtomicBool>) {
        let mainloop = pw::main_loop::MainLoopBox::new(None).unwrap();
        let context = pw::context::ContextBox::new(mainloop.loop_(), None).unwrap();
        let core = context.connect(None).unwrap();
        let stream = pw::stream::StreamBox::new(
            &core,
            "lith-test-screen",
            pw::properties::properties! { *pw::keys::MEDIA_CLASS => "Video/Source" },
        )
        .unwrap();
        let _listener = stream
            .add_local_listener_with_user_data(())
            .process(|stream, ()| {
                if let Some(mut buffer) = stream.dequeue_buffer()
                    && let Some(data) = buffer.datas_mut().first_mut()
                {
                    if let Some(bytes) = data.data() {
                        bytes[..64 * 36 * 4].fill(200);
                    }
                    let chunk = data.chunk_mut();
                    *chunk.offset_mut() = 0;
                    *chunk.stride_mut() = 64 * 4;
                    *chunk.size_mut() = 64 * 36 * 4;
                }
            })
            .register()
            .unwrap();
        let property = |key: FormatProperties, value| Property {
            key: key.as_raw(),
            flags: PropertyFlags::empty(),
            value,
        };
        let serialize = |object| {
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
                .unwrap()
                .0
                .into_inner()
        };
        let offer = serialize(Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::EnumFormat.as_raw(),
            properties: vec![
                property(
                    FormatProperties::MediaType,
                    Value::Id(Id(MediaType::Video.as_raw())),
                ),
                property(
                    FormatProperties::MediaSubtype,
                    Value::Id(Id(MediaSubtype::Raw.as_raw())),
                ),
                property(
                    FormatProperties::VideoFormat,
                    Value::Id(Id(format.as_raw())),
                ),
                property(
                    FormatProperties::VideoSize,
                    Value::Rectangle(Rectangle {
                        width: 64,
                        height: 36,
                    }),
                ),
                property(
                    FormatProperties::VideoFramerate,
                    Value::Fraction(Fraction { num: 0, denom: 1 }),
                ),
                property(
                    FormatProperties::VideoMaxFramerate,
                    Value::Choice(ChoiceValue::Fraction(Choice(
                        pw::spa::utils::ChoiceFlags::empty(),
                        ChoiceEnum::Range {
                            default: Fraction { num: 144, denom: 1 },
                            min: Fraction { num: 1, denom: 1 },
                            max: Fraction { num: 144, denom: 1 },
                        },
                    ))),
                ),
            ],
        });
        // SPA_PARAM_BUFFERS_buffers, blocks, size and stride.
        let buffers = serialize(Object {
            type_: SpaTypes::ObjectParamBuffers.as_raw(),
            id: ParamType::Buffers.as_raw(),
            properties: [(1, 4), (2, 1), (3, 64 * 36 * 4), (4, 64 * 4)]
                .map(|(key, value)| Property {
                    key,
                    flags: PropertyFlags::empty(),
                    value: Value::Int(value),
                })
                .to_vec(),
        });
        stream
            .connect(
                Direction::Output,
                None,
                pw::stream::StreamFlags::DRIVER | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut [
                    Pod::from_bytes(&offer).unwrap(),
                    Pod::from_bytes(&buffers).unwrap(),
                ],
            )
            .unwrap();
        let mut announced = false;
        while !stop.load(Ordering::Relaxed) {
            mainloop
                .loop_()
                .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(7)));
            if !announced && stream.node_id() != u32::MAX {
                announced = node.send(stream.node_id()).is_ok();
            }
            if matches!(stream.state(), pw::stream::StreamState::Streaming) {
                unsafe { pw::sys::pw_stream_trigger_process(stream.as_raw_ptr()) };
            }
        }
    }

    #[test]
    #[ignore = "requires a private PipeWire graph"]
    fn isolated_capture_negotiates_compositor_formats() {
        assert_eq!(std::env::var("LITH_ISOLATED_PIPEWIRE").as_deref(), Ok("1"));
        pw::init();
        for (format, pixel) in [(VideoFormat::BGRx, "bgr0"), (VideoFormat::RGBA, "rgba")] {
            let stop = Arc::new(AtomicBool::new(false));
            let (node_sender, node) = mpsc::channel();
            let source_stop = stop.clone();
            let source = std::thread::spawn(move || compositor(format, node_sender, source_stop));
            let node = node.recv_timeout(Duration::from_secs(3)).unwrap();
            let socket = PathBuf::from(std::env::var_os("PIPEWIRE_RUNTIME_DIR").unwrap());
            let fd = std::os::unix::net::UnixStream::connect(socket.join("pipewire-0")).unwrap();
            let (sender, frames) = mpsc::sync_channel(8);
            let error = Arc::new(Mutex::new(None));
            let queued = Arc::new(FrameGate::new(30));
            let (capture_stop, capture_error, capture_queued) =
                (stop.clone(), error.clone(), queued.clone());
            let capture = std::thread::spawn(move || {
                capture(
                    fd.into(),
                    node,
                    sender,
                    capture_stop,
                    capture_error,
                    30,
                    capture_queued,
                )
            });
            let first = frames.recv_timeout(Duration::from_secs(5));
            assert_eq!(*error.lock().unwrap(), None);
            let Ok(FrameMessage::Format(negotiated)) = first else {
                panic!("no format for {pixel}");
            };
            assert_eq!(
                (negotiated.width, negotiated.height, negotiated.pixel),
                (64, 36, pixel)
            );
            let began = Instant::now();
            let mut count = 0;
            while began.elapsed() < Duration::from_secs(2) {
                if let Ok(FrameMessage::Frame(_, bytes)) =
                    frames.recv_timeout(Duration::from_millis(500))
                {
                    queued.release();
                    assert_eq!(bytes[..], vec![200; 64 * 36 * 4]);
                    count += 1;
                }
            }
            stop.store(true, Ordering::Relaxed);
            capture.join().unwrap().unwrap();
            source.join().unwrap();
            eprintln!("{pixel}: {count} frames in 2 s at a 30 FPS target");
            assert!((50..=66).contains(&count), "{count} frames");
        }
    }
}
