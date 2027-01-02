//! xdg-output: the logical position and size clients are told. The client binds through a registry
//! of its own here, with a `wl_output` whose `done` it notes.

use std::sync::{Arc, Mutex, Weak};

use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use crate::client::{Client, State};
use crate::hostile_limits::wait_until_handled;
use crate::hostile_requests::Scene;
use crate::{Fixture, RED};

const MAX_LISTED_OBJECTS: usize = 4096;
/// What a client with a window has: its surface, the seat, a pointer, a keyboard and the output.
/// The `wl_output` bound here comes on top.
const OF_THE_WINDOW_AND_THE_PROBE: usize = 6;

/// What a client is told about the output, in the order it is told.
#[derive(Debug, Clone, PartialEq)]
enum Told {
    Geometry,
    Mode(i32, i32),
    Position(i32, i32),
    Size(i32, i32),
    Name(String),
    Description,
    XdgDone,
    Done,
}

#[derive(Default)]
struct Seen {
    told: Vec<Told>,
    /// The version the manager is offered in.
    version: Option<u32>,
    output: Option<WlOutput>,
    manager: Option<ZxdgOutputManagerV1>,
}

type Probe = Arc<Mutex<Seen>>;

impl Dispatch<WlRegistry, Probe> for State {
    fn event(
        _: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        probe: &Probe,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        let mut seen = probe.lock().unwrap();
        if interface == WlOutput::interface().name {
            seen.output = Some(registry.bind(name, version.min(4), qh, Arc::downgrade(probe)));
        } else if interface == ZxdgOutputManagerV1::interface().name {
            seen.version = Some(version);
            seen.manager = Some(registry.bind(name, version.min(3), qh, ()));
        }
    }
}

/// Weak, as `Seen` keeps the output: with the `Probe` itself, neither would ever be freed.
impl Dispatch<WlOutput, Weak<Mutex<Seen>>> for State {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        probe: &Weak<Mutex<Seen>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            wl_output::Event::Geometry { .. } => Told::Geometry,
            wl_output::Event::Mode { width, height, .. } => Told::Mode(width, height),
            wl_output::Event::Done => Told::Done,
            _ => return,
        };
        // A test that has let go of its `Probe` looks at nothing anymore.
        if let Some(probe) = probe.upgrade() {
            probe.lock().unwrap().told.push(told);
        }
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: <ZxdgOutputManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgOutputV1, Probe> for State {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        probe: &Probe,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => Told::Position(x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => Told::Size(width, height),
            zxdg_output_v1::Event::Name { name } => Told::Name(name),
            zxdg_output_v1::Event::Description { .. } => Told::Description,
            zxdg_output_v1::Event::Done => Told::XdgDone,
            _ => return,
        };
        probe.lock().unwrap().told.push(told);
    }
}

/// Has a client bind the `wl_output` and the manager, and waits until it knows the output.
fn bind(fixture: &Fixture, client: &Client) -> Probe {
    let probe = Probe::default();
    let connection = client.connection.clone();
    let bound = probe.clone();
    client.run(move |_, qh| {
        connection.display().get_registry(qh, bound);
    });
    fixture.wait("the output and the manager", || {
        let seen = probe.lock().unwrap();
        seen.manager.is_some() && seen.told.contains(&Told::Done)
    });
    probe
}

fn get_xdg_output(state_probe: &Probe, qh: &QueueHandle<State>) {
    let seen = state_probe.lock().unwrap();
    let output = seen.output.as_ref().expect("wl_output");
    seen.manager.as_ref().expect("the manager").get_xdg_output(output, qh, state_probe.clone());
}

/// Makes an xdg-output, and returns what the client is told in answer, up to `done`.
fn new_xdg_output(fixture: &Fixture, client: &Client, probe: &Probe) -> Vec<Told> {
    let requester = probe.clone();
    told_after(fixture, probe, || client.run(move |_, qh| get_xdg_output(&requester, qh)))
}

/// What the client is told once something is done, up to `done`.
fn told_after(fixture: &Fixture, probe: &Probe, what: impl FnOnce()) -> Vec<Told> {
    let before = probe.lock().unwrap().told.len();
    what();
    fixture.wait("done", || probe.lock().unwrap().told[before..].contains(&Told::Done));
    // And nothing comes after it.
    fixture.settle();
    probe.lock().unwrap().told[before..].to_vec()
}

fn on_bind(width: i32, height: i32) -> Vec<Told> {
    let name = Told::Name("slint-0".into());
    vec![Told::Position(0, 0), Told::Size(width, height), name, Told::Description, Told::Done]
}

pub fn global_is_offered() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let probe = bind(&fixture, &client);
    assert_eq!(probe.lock().unwrap().version, Some(3));
}

pub fn logical_position_and_size_follow_the_output() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1024, 768);
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let probe = bind(&fixture, &client);
    assert_eq!(new_xdg_output(&fixture, &client, &probe), on_bind(1024, 768));

    let told = |what: &dyn Fn()| told_after(&fixture, &probe, what);
    let whole =
        |width, height, mode: (i32, i32)| vec![Told::Size(width, height), Told::Mode(mode.0, mode.1), Told::Done];
    // At a fractional scale and with a new scale the size is told once more, after the mode.
    let again = |width, height, mode| {
        let mut told = whole(width, height, mode);
        told.extend([Told::Size(width, height), Told::Done]);
        told
    };
    let compositor = &fixture.compositor;
    assert_eq!(told(&|| compositor.set_output_size(800, 600)), whole(800, 600, (800, 600)));
    // The logical size stays, whatever the pixels are.
    assert_eq!(told(&|| compositor.set_output_scale(2.0)), again(800, 600, (1600, 1200)));
    // Only the size, at a whole scale.
    assert_eq!(told(&|| compositor.set_output_size(700, 500)), whole(700, 500, (1400, 1000)));
    assert_eq!(told(&|| compositor.set_output_size(800, 600)), whole(800, 600, (1600, 1200)));
    assert_eq!(told(&|| compositor.set_output_scale(1.5)), again(800, 600, (1200, 900)));
    // 961.5 by 721.5 pixels, which are rounded.
    assert_eq!(told(&|| compositor.set_output_size(641, 481)), again(641, 481, (962, 722)));
    assert_eq!(told(&|| compositor.set_output_scale(1.25)), again(641, 481, (801, 601)));
    // Below 1, pixels rounded back to logical ones would give 642.
    assert_eq!(told(&|| compositor.set_output_scale(0.5)), again(641, 481, (321, 241)));

    // Whoever comes now is told the same.
    let (later, _) = fixture.client_with_window("two", 200, 100, RED);
    let probe = bind(&fixture, &later);
    assert_eq!(new_xdg_output(&fixture, &later, &probe), on_bind(641, 481));
}

/// GTK 3 takes the mode divided by `wl_output.scale` for the size, which is another one at a
/// fractional scale, so the logical size has to come after the mode.
pub fn logical_size_comes_after_the_mode() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1280, 800);
    fixture.compositor.set_output_scale(1.5);
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let probe = bind(&fixture, &client);
    new_xdg_output(&fixture, &client, &probe);
    for (width, height) in [(1000_u16, 650_u16), (1280, 800)] {
        let told = told_after(&fixture, &probe, || fixture.compositor.set_output_size(width.into(), height.into()));
        let mode = told.iter().rposition(|told| matches!(told, Told::Mode(..))).expect("a mode");
        let done = told.iter().rposition(|told| *told == Told::Done).expect("done");
        assert!(mode < done && told[mode..done].contains(&Told::Size(width.into(), height.into())), "{told:?}");
    }
    let seen = probe.lock().unwrap();
    assert_eq!(seen.told.iter().filter(|told| **told == Told::Geometry).count(), 1, "{:?}", seen.told);
}

/// While the scale changes, GTK 3 divides the mode by the scale before, also if the new one is whole.
pub fn logical_size_comes_after_a_change_of_the_scale() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1280, 800);
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let probe = bind(&fixture, &client);
    new_xdg_output(&fixture, &client, &probe);
    // The changes 2 -> 1, 1.25 -> 1 and 1 -> 2 are looked at.
    for (scale, looked_at) in [(2.0, false), (1.0, true), (1.25, false), (1.0, true), (2.0, true)] {
        let told = told_after(&fixture, &probe, || fixture.compositor.set_output_scale(scale));
        if looked_at {
            let mode = told.iter().rposition(|told| matches!(told, Told::Mode(..))).expect("a mode");
            let done = told.iter().rposition(|told| *told == Told::Done).expect("done");
            assert!(mode < done && told[mode..done].contains(&Told::Size(1280, 800)), "to {scale}: {told:?}");
        }
    }
    let seen = probe.lock().unwrap();
    assert_eq!(seen.told.iter().filter(|told| **told == Told::Geometry).count(), 1, "{:?}", seen.told);
}

pub fn geometry_is_told_once() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let probe = bind(&fixture, &client);
    new_xdg_output(&fixture, &client, &probe);
    for (width, scale) in [(800, 1.0), (800, 2.0), (1280, 2.0), (1280, 1.25), (640, 1.5)] {
        told_after(&fixture, &probe, || {
            fixture.compositor.set_output_size(width, 600);
            fixture.compositor.set_output_scale(scale);
        });
    }
    new_xdg_output(&fixture, &client, &probe);
    let seen = probe.lock().unwrap();
    assert_eq!(seen.told.iter().filter(|told| **told == Told::Geometry).count(), 1, "{:?}", seen.told);
}

pub fn client_with_too_many_is_disconnected() {
    let scene = Scene::new();
    let probe = bind(&scene.fixture, &scene.hostile);
    let requester = probe.clone();
    scene.send(move |_, qh, connection| {
        for number in 0..MAX_LISTED_OBJECTS - OF_THE_WINDOW_AND_THE_PROBE {
            get_xdg_output(&requester, qh);
            // The compositor answers, so what it says is read now and then.
            if number % 50 == 49 {
                wait_until_handled(connection);
            }
        }
    });
    assert!(scene.hostile.connection.backend().last_error().is_none());
    scene.send_too_much(move |_, qh, _| get_xdg_output(&probe, qh));
    scene.expect_no_memory("zxdg_output_v1");

    // Another client is served.
    let (other, _) = scene.fixture.client_with_window("other", 200, 100, RED);
    let probe = bind(&scene.fixture, &other);
    assert_eq!(new_xdg_output(&scene.fixture, &other, &probe), on_bind(1920, 1080));
}
