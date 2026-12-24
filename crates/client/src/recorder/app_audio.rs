use pipewire as pw;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Application {
    pub id: String,
    pub name: String,
    pub streams: Vec<u32>,
}

struct Stream {
    node: u32,
    id: String,
    name: String,
}

pub(crate) fn discover() -> Result<Vec<Application>, String> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(|e| e.to_string())?;
    let context =
        pw::context::ContextBox::new(mainloop.loop_(), None).map_err(|e| e.to_string())?;
    let core = context.connect(None).map_err(|e| e.to_string())?;
    let registry = core.get_registry().map_err(|e| e.to_string())?;
    let pending = core.sync(0).map_err(|e| e.to_string())?;
    let done = Rc::new(Cell::new(false));
    let streams = Rc::new(RefCell::new(Vec::new()));
    let finished = done.clone();
    let core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                finished.set(true);
            }
        })
        .register();
    let found = streams.clone();
    let registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Node {
                return;
            }
            let Some(props) = global.props.as_ref() else {
                return;
            };
            if props.get("media.class") != Some("Stream/Output/Audio") {
                return;
            }
            let name = props
                .get("application.name")
                .or_else(|| props.get("media.name"))
                .unwrap_or("Unknown application")
                .to_owned();
            let id = props
                .get("application.id")
                .or_else(|| props.get("application.process.binary"))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("pipewire-node-{}", global.id));
            found.borrow_mut().push(Stream {
                node: global.id,
                id,
                name,
            });
        })
        .register();
    while !done.get() {
        mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)));
    }
    drop((registry_listener, core_listener));
    Ok(group(streams.take()))
}

fn group(streams: Vec<Stream>) -> Vec<Application> {
    let mut groups = BTreeMap::<String, Application>::new();
    for stream in streams {
        let application = groups
            .entry(stream.id.clone())
            .or_insert_with(|| Application {
                id: stream.id,
                name: stream.name,
                streams: Vec::new(),
            });
        application.streams.push(stream.node);
    }
    groups.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_multiple_streams_by_stable_application_identity() {
        let apps = group(vec![
            Stream {
                node: 21,
                id: "firefox".into(),
                name: "Firefox video".into(),
            },
            Stream {
                node: 22,
                id: "firefox".into(),
                name: "Firefox music".into(),
            },
            Stream {
                node: 23,
                id: "discord".into(),
                name: "Discord".into(),
            },
        ]);
        assert_eq!(apps.len(), 2);
        let firefox = apps.iter().find(|app| app.id == "firefox").unwrap();
        assert_eq!(firefox.streams, [21, 22]);
        assert_eq!(firefox.name, "Firefox video");
    }

    #[test]
    #[ignore = "requires a live PipeWire session"]
    fn live_pipewire_registry_discovery_connects() {
        assert!(discover().is_ok());
    }
}
