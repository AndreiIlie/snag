//! Reads the compositor's logical output layout, which the windowing library does not expose.

use snag_core::monitor::LogicalMonitor;
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry,
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

#[derive(Default)]
struct Output {
    id: u32,
    name: Option<String>,
    position: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
    scale: Option<i32>,
}

struct State(Vec<Output>);

/// None when the compositor lacks xdg-output or leaves an output's geometry unreported.
pub fn query_wayland_monitors() -> Option<Vec<LogicalMonitor>> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let manager: ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).ok()?;
    let mut state = State(Vec::new());
    globals.contents().with_list(|list| {
        for global in list.iter().filter(|g| g.interface == "wl_output") {
            let index = state.0.len();
            let output: WlOutput =
                globals
                    .registry()
                    .bind(global.name, global.version.min(4), &qh, index);
            manager.get_xdg_output(&output, &qh, index);
            state.0.push(Output {
                id: global.name,
                ..Output::default()
            });
        }
    });
    queue.roundtrip(&mut state).ok()?;
    state
        .0
        .into_iter()
        .map(|output| {
            let (x, y) = output.position?;
            let (width, height) = output.size?;
            Some(LogicalMonitor {
                id: output.id,
                name: output.name,
                x,
                y,
                width,
                height,
                scale: output.scale.unwrap_or(1).into(),
            })
        })
        .collect()
}

delegate_noop!(State: ignore ZxdgOutputManagerV1);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let output = &mut state.0[*index];
        match event {
            wl_output::Event::Scale { factor } => output.scale = Some(factor),
            wl_output::Event::Name { name } => output.name = Some(name),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let output = &mut state.0[*index];
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.size = Some((width, height));
            }
            zxdg_output_v1::Event::Name { name } => output.name = Some(name),
            _ => {}
        }
    }
}
