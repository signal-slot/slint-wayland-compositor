//! What commits of subsurfaces cost: a window is measured only once after any number of them. Here it
//! is that whatever a client asks for in the same turn still goes by the size its window has by then.
//! How often it is measured is counted in `src/measure_tests.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::channel;

use slint_wayland_compositor::Event;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED, STATE_MAXIMIZED};

type Sizes = Rc<RefCell<Vec<(f32, f32)>>>;

/// A window of 60 by 50, with a desynchronized subsurface at its corner that is as large.
struct Scene {
    fixture: Fixture,
    client: Client,
    subsurface: WlSurface,
    window: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, window) = fixture.client_with_window("one", 60, 50, RED);
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            // It keeps its own size, whatever it is told.
            state.follow_size = false;
            let (surface, subsurface) = state.empty_subsurface(qh);
            subsurface.set_desync();
            state.paint_on(qh, &surface, (60, 50), |_, _| BLUE);
            state.commit();
            sender.send(surface).unwrap();
        });
        fixture.wait_for_toplevel("one", |toplevel| toplevel.views.len() == 2);
        Self { fixture, client, subsurface: receiver.recv().unwrap(), window }
    }

    /// The subsurface makes the window 200 by 150. The client asks for something right after that,
    /// without a commit of the window. Returns the sizes the UI is told from then on.
    fn grow_and(&self, request: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) -> Sizes {
        self.fixture.settle_for_ticks();
        let sizes = self.told();
        let subsurface = self.subsurface.clone();
        self.fixture.run_at_once(&self.client, move |state, qh| {
            state.paint_on(qh, &subsurface, (200, 150), |_, _| BLUE);
            request(state, qh);
        });
        self.fixture.wait("the window to change", || !sizes.borrow().is_empty());
        self.fixture.settle_for_ticks();
        sizes
    }

    /// The sizes the UI is told from now on.
    fn told(&self) -> Sizes {
        let sizes = Sizes::default();
        let (told, toplevels) = (sizes.clone(), self.fixture.toplevels.clone());
        self.fixture.compositor.set_event_handler(move |event| {
            if let Event::ToplevelChanged(toplevel) = event {
                told.borrow_mut().push((toplevel.width, toplevel.height));
                *toplevels.borrow_mut() = vec![toplevel];
            }
        });
        sizes
    }

    fn press(&self) {
        self.fixture.compositor.pointer_motion(self.window.id, 5.0, 5.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.settle();
    }

    fn asked_last(&self) -> (i32, i32, Vec<u32>) {
        self.client.log(|log| log.configures.last().cloned().unwrap())
    }
}

/// The size to come back to is that from right before the request, and a client whose request the UI
/// does not answer stays as large as it is.
pub fn size_as_a_window_is_maximized() {
    let scene = Scene::new();
    let sizes = scene.grow_and(|state, _| state.toplevel().set_maximized());
    assert!(scene.fixture.toplevel("one").unwrap().maximized);
    assert!(sizes.borrow().iter().all(|size| *size == (200.0, 150.0)), "{:?}", sizes.borrow());
    let (width, height, states) = scene.asked_last();
    assert_eq!((width, height), (200, 150));
    assert!(states.contains(&STATE_MAXIMIZED));
}

pub fn size_as_a_resize_begins() {
    let scene = Scene::new();
    scene.press();
    scene.grow_and(|state, _| state.start_resize(ResizeEdge::BottomRight));
    assert!(scene.fixture.toplevel("one").unwrap().resizing);
    scene.fixture.compositor.resize_drag(scene.window.id, 20.0, 30.0);
    scene.fixture.settle();
    let (width, height, _) = scene.asked_last();
    assert_eq!((width, height), (220, 180));
    scene.fixture.compositor.pointer_button(BTN_LEFT, false);
}

/// A subsurface that is destroyed leaves a smaller window, without a commit.
pub fn size_as_a_subsurface_goes() {
    let scene = Scene::new();
    scene.grow_and(|_, _| {});
    let sizes = scene.told();
    let subsurface = scene.subsurface.clone();
    scene.fixture.run_at_once(&scene.client, move |state, _| {
        subsurface.destroy();
        state.toplevel().set_maximized();
    });
    scene.fixture.wait_for_toplevel("one", |toplevel| toplevel.maximized);
    scene.fixture.settle_for_ticks();
    assert!(sizes.borrow().iter().all(|size| *size == (60.0, 50.0)), "{:?}", sizes.borrow());
}

/// A window is minimized that something is dragged over. The one behind it has just become large enough
/// to be below the drag, and is told without another motion.
pub fn size_of_what_is_behind_a_minimized_window() {
    let fixture = Fixture::new();
    let (client, back) = fixture.client_with_window("back", 10, 10, RED);
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        subsurface.set_desync();
        state.commit();
        sender.send(surface).unwrap();
        state.show(qh, "front", 100, 100, BLUE);
    });
    let front = fixture.wait_for_toplevel("front", |toplevel| !toplevel.views.is_empty());
    let subsurface = receiver.recv().unwrap();
    let compositor = &fixture.compositor;
    for (id, z) in [(back.id, 0), (front.id, 1)] {
        compositor.set_item_position(id, 0.0, 0.0);
        compositor.set_item_stacking(id, z);
    }
    compositor.activate(front.id);
    compositor.pointer_motion(front.id, 50.0, 50.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the press", || client.log(|log| log.pointer.contains(&PointerEvent::Button(BTN_LEFT, true))));
    client.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    compositor.pointer_motion(front.id, 30.0, 40.0);
    let told = || client.log(|log| log.drag.clone());
    fixture.wait("the drag over the window", || !told().is_empty());
    fixture.settle();
    client.log.lock().unwrap().drag.clear();

    fixture.run_at_once(&client, move |state, qh| {
        state.paint_on(qh, &subsurface, (200, 150), |_, _| RED);
        state.toplevel().set_minimized();
    });
    fixture.wait_for_toplevel("front", |toplevel| toplevel.minimized);
    fixture.settle();
    assert_eq!(told(), ["leave", "enter 30 40"]);
    compositor.pointer_button(BTN_LEFT, false);
}
