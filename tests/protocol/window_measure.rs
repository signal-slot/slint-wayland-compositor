//! The size of a window whose subsurfaces change near the limit on shared memory, and what becomes
//! of a press where a window takes no input.

use std::sync::{Arc, OnceLock};

use wayland_client::protocol::wl_surface::WlSurface;

use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const SMALL: (i32, i32) = (20, 20);
/// 40000 bytes. Two of them do not fit into `LIMIT`.
const LARGE: (i32, i32) = (100, 100);
/// The window itself takes 12000 bytes.
const LIMIT: usize = 60_000;

fn size_of(toplevel: &Toplevel) -> (f32, f32) {
    (toplevel.width, toplevel.height)
}

/// A window of 60 by 50 without a window geometry and with two subsurfaces, at 0,0 and at 10,15.
struct Scene {
    fixture: Fixture,
    client: Client,
    subsurfaces: Arc<OnceLock<[WlSurface; 2]>>,
    /// The window of another client.
    _other: Client,
    other: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        // As small as can be: it counts towards the limit, too.
        let (other_client, other) = fixture.client_with_window("two", 5, 5, BLUE);
        let (client, one) = fixture.client_with_window("one", 60, 50, RED);
        fixture.compositor.activate(one.id);
        let subsurfaces = Arc::new(OnceLock::new());
        let made = subsurfaces.clone();
        client.run(move |state, qh| {
            // It keeps its own size, whatever it is told.
            state.follow_size = false;
            let new = |position| state.subsurface_in(qh, state.surface(), position).0;
            assert!(made.set([new((0, 0)), new((10, 15))]).is_ok());
            state.commit();
        });
        Self { fixture, client, subsurfaces, _other: other_client, other }
    }

    /// Draws in the subsurfaces that are given a size, and commits the window, all at once.
    fn draw(&self, sizes: [Option<(i32, i32)>; 2]) -> Toplevel {
        let subsurfaces = self.subsurfaces.clone();
        self.fixture.run_at_once(&self.client, move |state, qh| {
            // The second one first: it needs the memory the first one has.
            for (surface, size) in subsurfaces.get().unwrap().iter().zip(sizes).rev() {
                if let Some(size) = size {
                    state.paint_on(qh, surface, size, |_, _| BLUE);
                }
            }
            state.commit();
        });
        self.fixture.settle();
        self.window()
    }

    fn window(&self) -> Toplevel {
        self.fixture.toplevel("one").expect("the window")
    }

    /// The size the client is asked for when its window is left and activated again.
    fn asked(&self) -> [(i32, i32); 2] {
        [self.other.id, self.window().id].map(|id| {
            let count = || self.client.log(|log| log.configures.len());
            let before = count();
            self.fixture.compositor.activate(id);
            self.fixture.wait("a configure", || count() > before);
            self.client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)).unwrap())
        })
    }

    /// The UI asks for a size, which the client only acknowledges.
    fn ask_for(&self, (width, height): (i32, i32)) {
        let id = self.window().id;
        self.fixture.compositor.resize(id, width as f32, height as f32);
        let asked = || self.client.log(|log| log.configures.last().is_some_and(|c| (c.0, c.1) == (width, height)));
        self.fixture.wait("the configure", asked);
    }
}

pub fn subsurfaces_swap_sizes() {
    let scene = Scene::new();
    let before = scene.draw([Some(LARGE), Some(SMALL)]);
    assert_eq!((before.views.len(), size_of(&before)), (3, (100.0, 100.0)));
    scene.fixture.compositor.set_shm_memory_limit(LIMIT);
    let after = scene.draw([Some(SMALL), Some(LARGE)]);
    assert_eq!((after.views.len(), size_of(&after)), (3, (110.0, 115.0)));
}

/// Every configure names the size the client has chosen last, once it was asked for one.
pub fn swapped_size_is_asked_for() {
    let scene = Scene::new();
    scene.draw([Some(LARGE), Some(SMALL)]);
    scene.ask_for((100, 100));
    scene.fixture.compositor.set_shm_memory_limit(LIMIT);
    // The answer to that size, which changes nothing.
    scene.draw([None, None]);
    assert_eq!(size_of(&scene.draw([Some(SMALL), Some(LARGE)])), (110.0, 115.0));
    assert_eq!(scene.asked(), [(110, 115); 2]);
}

/// The same with a subsurface that has shown nothing before.
pub fn size_with_new_content_is_asked_for() {
    let scene = Scene::new();
    scene.draw([Some(LARGE), None]);
    scene.ask_for((100, 100));
    scene.fixture.compositor.set_shm_memory_limit(LIMIT);
    scene.draw([None, None]);
    let after = scene.draw([Some(SMALL), Some(LARGE)]);
    assert_eq!((after.views.len(), size_of(&after)), (3, (110.0, 115.0)));
    assert_eq!(scene.asked(), [(110, 115); 2]);
}

/// A subsurface there is no room for next to the others, although it would fit by itself, is not
/// taken for a size the client has chosen, however often the client commits.
pub fn refused_subsurface_changes_nothing() {
    let scene = Scene::new();
    scene.fixture.compositor.set_shm_memory_limit(LIMIT);
    let refused = scene.draw([Some(LARGE), Some(LARGE)]);
    assert_eq!(refused.views.len(), 2);
    let size = size_of(&refused);
    let size = (size.0 as i32, size.1 as i32);
    scene.ask_for((90, 80));
    for _ in 0..3 {
        let drawn = size_of(&scene.draw([None, None]));
        assert_eq!((drawn.0 as i32, drawn.1 as i32), size);
    }
    assert_eq!(scene.asked(), [(90, 80); 2]);
}

/// The item of the window got the press, and goes with it: nobody tells of the release.
pub fn press_nobody_was_given_ends() {
    let fixture = Fixture::new();
    let (other, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        state.surface().set_input_region(Some(&region));
        state.commit();
    });
    fixture.settle();
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.clone()), []);
    client.run(|state, _| state.close());
    fixture.wait("the window to close", || fixture.toplevel("one").is_none());

    fixture.compositor.pointer_motion(two.id, 20.0, 20.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    let buttons = other.log(|log| {
        let is_button = |event: &&PointerEvent| matches!(event, PointerEvent::Button(..));
        log.pointer.iter().filter(is_button).cloned().collect::<Vec<_>>()
    });
    assert_eq!(buttons, [PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]);
}
