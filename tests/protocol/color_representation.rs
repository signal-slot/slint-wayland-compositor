//! color-representation: what is offered, and what a client is disconnected for. That NV12 is converted
//! as its client says is tested in `src/nv12_representation_tests.rs` and
//! `src/nv12_shm_representation_tests.rs`, as nobody is offered NV12 here.

use std::sync::{Arc, Mutex};

use wayland_client::backend::protocol::{Argument, Message};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1::{self as manager, WpColorRepresentationManagerV1},
    wp_color_representation_surface_v1::{
        AlphaMode, ChromaLocation, Coefficients, Error, Range, WpColorRepresentationSurfaceV1,
    },
};

use crate::client::State;
use crate::hostile_requests::Scene;
use crate::{color_of, Fixture, BLUE, RED};

const SURFACE: &str = "wp_color_representation_surface_v1";

#[derive(Debug, Clone, PartialEq)]
enum Told {
    Global(u32),
    AlphaMode(AlphaMode),
    Pair(Coefficients, Range),
    Done,
}

/// What a client is told that binds the manager through a registry of its own.
type Probe = Arc<Mutex<Vec<Told>>>;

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
        if interface == WpColorRepresentationManagerV1::interface().name {
            probe.lock().unwrap().push(Told::Global(version));
            registry.bind::<WpColorRepresentationManagerV1, _, _>(name, 1, qh, probe.clone());
        }
    }
}

impl Dispatch<WpColorRepresentationManagerV1, Probe> for State {
    fn event(
        _: &mut Self,
        _: &WpColorRepresentationManagerV1,
        event: manager::Event,
        probe: &Probe,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        probe.lock().unwrap().push(match event {
            manager::Event::SupportedAlphaMode { alpha_mode } => Told::AlphaMode(alpha_mode.into_result().unwrap()),
            manager::Event::SupportedCoefficientsAndRanges { coefficients, range } => {
                Told::Pair(coefficients.into_result().unwrap(), range.into_result().unwrap())
            }
            manager::Event::Done => Told::Done,
            _ => unreachable!("no other event"),
        });
    }
}

delegate_noop!(State: ignore WpColorRepresentationManagerV1);
delegate_noop!(State: WpColorRepresentationSurfaceV1);

/// The object for the window of the client.
fn object_of_the_window(state: &State, qh: &QueueHandle<State>) -> WpColorRepresentationSurfaceV1 {
    state.bind_again::<WpColorRepresentationManagerV1>(qh, 1).get_surface(state.surface(), qh, ())
}

/// Identity with full range and the alpha mode surfaces have anyway are in there for GTK, see
/// `src/color_representation.rs`.
pub fn says_what_is_supported() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 64, 64, RED);
    let probe = Probe::default();
    let told = probe.clone();
    let connection = client.connection.clone();
    client.run(move |_, qh| {
        connection.display().get_registry(qh, told);
    });
    fixture.wait("the manager", || probe.lock().unwrap().contains(&Told::Done));
    let expected = [
        Told::Global(1),
        Told::AlphaMode(AlphaMode::PremultipliedElectrical),
        Told::Pair(Coefficients::Identity, Range::Full),
        Told::Pair(Coefficients::Bt709, Range::Limited),
        Told::Pair(Coefficients::Bt709, Range::Full),
        Told::Pair(Coefficients::Bt601, Range::Limited),
        Told::Pair(Coefficients::Bt601, Range::Full),
        Told::Done,
    ];
    assert_eq!(*probe.lock().unwrap(), expected);
}

pub fn second_object_ends_only_the_client() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        // Once it is destroyed there can be another.
        object_of_the_window(state, qh).destroy();
        object_of_the_window(state, qh);
        object_of_the_window(state, qh);
    });
    scene.expect_error("wp_color_representation_manager_v1", manager::Error::SurfaceExists as u32);
}

/// A request that is an error by itself, and its code.
type Wrong = (fn(&WpColorRepresentationSurfaceV1), Error);

pub fn unsupported_value_ends_only_the_client() {
    const WRONG: [Wrong; 5] = [
        (|object| object.set_alpha_mode(AlphaMode::Straight), Error::AlphaMode),
        (|object| object.set_alpha_mode(AlphaMode::PremultipliedOptical), Error::AlphaMode),
        (|object| object.set_coefficients_and_range(Coefficients::Bt2020, Range::Limited), Error::Coefficients),
        (|object| object.set_coefficients_and_range(Coefficients::Identity, Range::Limited), Error::Coefficients),
        (|object| object.set_coefficients_and_range(Coefficients::Fcc, Range::Full), Error::Coefficients),
    ];
    for (request, error) in WRONG {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| request(&object_of_the_window(state, qh)));
        scene.expect_error(SURFACE, error as u32);
    }
}

/// wayland-client has no way to name a location there is not, so the request is put together here.
pub fn unknown_chroma_location_ends_only_the_client() {
    for location in [0, 7, u32::MAX] {
        let scene = Scene::new();
        let connection = scene.hostile.connection.clone();
        scene.hostile.run(move |state, qh| {
            let sender_id = object_of_the_window(state, qh).id();
            let requests = WpColorRepresentationSurfaceV1::interface().requests;
            let opcode = requests.iter().position(|request| request.name == "set_chroma_location").unwrap() as u16;
            let args = [Argument::Uint(location)].into_iter().collect();
            connection.backend().send_request(Message { sender_id, opcode, args }, None, None).unwrap();
        });
        scene.expect_error(SURFACE, Error::ChromaLocation as u32);
    }
}

pub fn request_without_the_surface_ends_only_the_client() {
    const REQUESTS: [fn(&WpColorRepresentationSurfaceV1); 3] = [
        |object| object.set_alpha_mode(AlphaMode::PremultipliedElectrical),
        |object| object.set_coefficients_and_range(Coefficients::Bt709, Range::Limited),
        |object| object.set_chroma_location(ChromaLocation::Type0),
    ];
    for request in REQUESTS {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            let surface = state.compositor().create_surface(qh, ());
            let manager = state.bind_again::<WpColorRepresentationManagerV1>(qh, 1);
            let object = manager.get_surface(&surface, qh, ());
            surface.destroy();
            request(&object);
        });
        scene.expect_error(SURFACE, Error::Inert as u32);
    }
}

/// The window is in RGB. Whether the content comes before or after what is said makes no difference.
pub fn commit_of_rgb_as_video_ends_only_the_client() {
    const REQUESTS: [fn(&WpColorRepresentationSurfaceV1); 2] = [
        |object| object.set_coefficients_and_range(Coefficients::Bt709, Range::Limited),
        |object| object.set_chroma_location(ChromaLocation::Type0),
    ];
    for request in REQUESTS {
        for is_drawn_again in [false, true] {
            let scene = Scene::new();
            scene.hostile.run(move |state, qh| {
                request(&object_of_the_window(state, qh));
                match is_drawn_again {
                    true => state.paint(qh, 200, 100, BLUE),
                    false => state.surface().commit(),
                }
            });
            scene.expect_error(SURFACE, Error::PixelFormat as u32);
        }
    }
}

/// What goes with RGB changes nothing, and what does not can be taken back before the commit.
pub fn of_rgb_changes_nothing() {
    let scene = Scene::new();
    let before = scene.fixture.toplevel("hostile").unwrap().views[0].image.clone();
    scene.hostile.run(|state, qh| {
        let object = object_of_the_window(state, qh);
        object.set_coefficients_and_range(Coefficients::Bt601, Range::Full);
        object.set_chroma_location(ChromaLocation::Type2);
        object.destroy();
        let object = object_of_the_window(state, qh);
        object.set_alpha_mode(AlphaMode::PremultipliedElectrical);
        object.set_coefficients_and_range(Coefficients::Identity, Range::Full);
        state.surface().commit();
    });
    scene.fixture.settle();
    assert!(scene.fixture.toplevel("hostile").unwrap().views[0].image == before, "converted for nothing");
    scene.hostile.run(|state, qh| state.paint(qh, 210, 100, BLUE));
    let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.width == 210.0);
    assert_eq!(color_of(&toplevel), BLUE);
    scene.expect_bystander_is_served();
}
