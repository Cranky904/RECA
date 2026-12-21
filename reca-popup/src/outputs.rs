//! Finds the Wayland output (by its connector name, e.g. "DP-4") the popup
//! should appear on. The daemon names the focused monitor; Rune targets
//! outputs by their registry-global name, so this asks the compositor which
//! global carries that connector name.

use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{wl_output, wl_registry},
};

#[derive(Default)]
struct Outputs {
    /// Registry-global name and connector name, once the output has told it.
    found: Vec<(u32, Option<String>)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Outputs {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        // Connector names arrived in wl_output version 4.
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "wl_output"
            && version >= 4
        {
            registry.bind::<wl_output::WlOutput, _, _>(name, 4, queue, name);
            state.found.push((name, None));
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for Outputs {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Name { name } => {
                if let Some(entry) = state.found.iter_mut().find(|(g, _)| g == global) {
                    entry.1 = Some(name);
                }
            }
            wl_output::Event::Done => output.release(),
            _ => {}
        }
    }
}

/// The registry-global name of the output called `connector`, if any.
pub fn global_for(connector: &str) -> Option<u32> {
    let connection = Connection::connect_to_env().ok()?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut outputs = Outputs::default();
    // The first roundtrip lists the globals, the second their names.
    queue.roundtrip(&mut outputs).ok()?;
    queue.roundtrip(&mut outputs).ok()?;
    outputs
        .found
        .into_iter()
        .find(|(_, name)| name.as_deref() == Some(connector))
        .map(|(global, _)| global)
}
