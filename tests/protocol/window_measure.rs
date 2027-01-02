//! The size of a window whose subsurfaces change near the limit on shared memory, and what becomes
//! of a press where a window takes no input.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use slint_wayland_compositor::Event;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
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

    /// With the first subsurface drawn and a limit that the second one, if it is `LARGE`, is only
    /// within by itself. The client was asked for 90 by 80 and has answered that in 100 by 100.
    fn nearly_full() -> Self {
        let scene = Self::new();
        scene.draw([Some(LARGE), None]);
        scene.ask_for((90, 80));
        scene.draw([None, None]);
        scene.fixture.compositor.set_shm_memory_limit(LIMIT);
        scene
    }

    /// Draws in the subsurfaces that are given a size, and commits the window, all at once.
    fn draw(&self, sizes: [Option<(i32, i32)>; 2]) -> Toplevel {
        self.draw_and(sizes, |_, _| {});
        self.fixture.settle();
        self.window()
    }

    /// The same with further requests, which the compositor reads in the same turn.
    fn draw_and(
        &self,
        sizes: [Option<(i32, i32)>; 2],
        requests: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static,
    ) {
        let subsurfaces = self.subsurfaces.clone();
        self.fixture.run_at_once(&self.client, move |state, qh| {
            // The second one first: it needs the memory the first one has.
            for (surface, size) in subsurfaces.get().unwrap().iter().zip(sizes).rev() {
                if let Some(size) = size {
                    state.paint_on(qh, surface, size, |_, _| BLUE);
                }
            }
            state.commit();
            requests(state, qh);
        });
    }

    /// The size in the last configure.
    fn asked_last(&self) -> (i32, i32) {
        self.client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)).unwrap())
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
            self.fixture.settle();
            self.asked_last()
        })
    }

    /// The UI asks for a size, which the client only acknowledges.
    fn ask_for(&self, (width, height): (i32, i32)) {
        let id = self.window().id;
        self.fixture.compositor.resize(id, width as f32, height as f32);
        self.fixture.wait("the configure", || self.asked_last() == (width, height));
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

/// The same for one that is refused only after the size was asked for and answered.
pub fn first_refusal_keeps_the_asked_size() {
    let scene = Scene::nearly_full();
    let after = scene.draw([None, Some(LARGE)]);
    assert_eq!((after.views.len(), size_of(&after)), (2, (100.0, 100.0)));
    assert_eq!(scene.asked(), [(90, 80); 2]);
}

/// A subsurface that made the window larger is not shown anymore, as there is no room for its new
/// buffer: the window is asked for the size it has without that.
pub fn refusal_of_a_shown_subsurface() {
    let scene = Scene::new();
    // At 10,15, so that the window is 105 by 105.
    let before = scene.draw([Some(LARGE), Some((95, 90))]);
    assert_eq!((before.views.len(), size_of(&before)), (3, (105.0, 105.0)));
    scene.ask_for((90, 80));
    scene.draw([None, None]);
    scene.fixture.compositor.set_shm_memory_limit(90_000);
    let after = scene.draw([None, Some(LARGE)]);
    assert_eq!((after.views.len(), size_of(&after)), (2, (100.0, 100.0)));
    assert_eq!(scene.asked(), [(100, 100); 2]);
}

/// A configure that goes out before the buffer is looked at is followed by one that is right.
pub fn refusal_after_a_configure() {
    let scene = Scene::nearly_full();
    scene.draw_and([None, Some(LARGE)], |state, qh| state.set_decoration(qh, Some(true)));
    scene.fixture.wait("the refusal", || !scene.fixture.refusals.borrow().is_empty());
    scene.fixture.settle_for_ticks();
    assert_eq!(scene.asked_last(), (90, 80));
    assert_eq!(scene.asked(), [(90, 80); 2]);
}

/// Commits that are replaced before anything is converted leave nothing behind either.
pub fn refusal_that_never_came() {
    let scene = Scene::nearly_full();
    let subsurfaces = scene.subsurfaces.clone();
    scene.draw_and([None, Some(LARGE)], move |state, qh| {
        state.paint_on(qh, &subsurfaces.get().unwrap()[1], SMALL, |_, _| BLUE);
        state.commit();
    });
    scene.fixture.settle();
    let after = scene.window();
    assert_eq!((after.views.len(), size_of(&after)), (3, (100.0, 100.0)));
    assert_eq!(scene.asked(), [(90, 80); 2]);
}

/// What a minimized window draws is looked at later, here when it is activated.
pub fn refusal_after_being_minimized() {
    let scene = Scene::nearly_full();
    scene.draw([None, Some(SMALL)]);
    scene.fixture.compositor.set_minimized(scene.window().id, true);
    scene.fixture.settle();
    // The first picture is converted at once, the next one is not.
    scene.draw([None, Some(SMALL)]);
    scene.draw([None, Some(LARGE)]);
    scene.fixture.compositor.activate(scene.window().id);
    scene.fixture.settle_for_ticks();
    let after = scene.window();
    assert_eq!((after.views.len(), size_of(&after)), (2, (100.0, 100.0)));
    assert_eq!(scene.asked(), [(90, 80); 2]);
}

/// What will not be shown does not count until it is looked at, which takes up to a second here.
pub fn too_large_subsurface_of_a_minimized_window() {
    let scene = Scene::new();
    scene.draw([None, Some(SMALL)]);
    scene.fixture.compositor.set_minimized(scene.window().id, true);
    scene.fixture.settle();
    // The first picture is converted at once, the next one is not.
    scene.draw([None, Some(SMALL)]);
    let before = scene.window();
    assert_eq!((before.views.len(), size_of(&before)), (2, (60.0, 50.0)));
    let held = scene.draw([None, Some((20000, 1))]);
    assert_eq!((held.views.len(), size_of(&held)), (2, (60.0, 50.0)));
    scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
}

/// A subsurface that was refused gets room in the commit that shrinks the other one.
pub fn refused_subsurface_gets_room() {
    let scene = Scene::nearly_full();
    scene.draw([None, Some(LARGE)]);
    let after = scene.draw([Some(SMALL), Some(LARGE)]);
    assert_eq!((after.views.len(), size_of(&after)), (3, (110.0, 115.0)));
    assert_eq!(scene.asked(), [(110, 115); 2]);
}

/// The size a window had before it was maximized is one it was seen in.
pub fn refusal_with_a_request_to_be_maximized() {
    let scene = Scene::nearly_full();
    let id = scene.window().id;
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let told = sizes.clone();
    scene.fixture.compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(toplevel) = event {
            if toplevel.id == id && toplevel.maximized {
                told.borrow_mut().push(size_of(&toplevel));
            }
        }
    });
    scene.draw_and([None, Some(LARGE)], |state, _| state.toplevel().set_maximized());
    scene.fixture.wait("the request", || !sizes.borrow().is_empty());
    scene.fixture.settle_for_ticks();
    assert!(sizes.borrow().iter().all(|size| *size == (100.0, 100.0)), "{:?}", sizes.borrow());
}

/// A resize begins with the size that is seen.
pub fn refusal_as_a_resize_begins() {
    let scene = Scene::nearly_full();
    let id = scene.window().id;
    scene.fixture.compositor.pointer_motion(id, 5.0, 5.0);
    scene.fixture.compositor.pointer_button(BTN_LEFT, true);
    scene.fixture.settle();
    scene.draw_and([None, Some(LARGE)], |state, _| state.start_resize(ResizeEdge::BottomRight));
    scene.fixture.wait_for_toplevel("one", |toplevel| toplevel.resizing);
    scene.fixture.compositor.resize_drag(id, 20.0, 30.0);
    scene.fixture.settle();
    assert_eq!(scene.asked_last(), (120, 130));
    scene.fixture.compositor.pointer_button(BTN_LEFT, false);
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
