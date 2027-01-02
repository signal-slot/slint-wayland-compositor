//! What the model of the views of a window goes through when surfaces come and go. Slint may be
//! about to render then, and a row that is added has no element in that frame: every view that was
//! there and stays has to be in the model all along, and only a new one may get a new row.

use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc::channel;

use slint::private_unstable_api::re_exports::{ModelChangeListener, ModelChangeListenerContainer};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize};
use slint_wayland_compositor::ui;
use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;

use crate::client::{Client, State};
use crate::{Fixture, BLUE, RED};

type Subsurface = (WlSurface, WlSubsurface);

/// Views are told apart by how far from the left they are.
type Places = Vec<i32>;

fn places(views: &ModelRc<ui::WaylandView>) -> Places {
    views.iter().map(|view| view.x as i32).collect()
}

/// A window at 0 with subsurfaces at 10, 20 and 30, shown by a UI.
struct Scene {
    fixture: Fixture,
    client: Client,
    subsurfaces: Vec<Subsurface>,
    views: ModelRc<ui::WaylandView>,
    /// What was in the model after each change of it, the same only once in a row.
    steps: Rc<RefCell<Vec<Places>>>,
    _component: ui::DragIcon,
    _watching: Pin<Box<ModelChangeListenerContainer<Watching>>>,
}

/// Is told of every row that comes, goes or is set, right after that. Nothing that is public in Slint hears
/// of rows that go.
struct Watching {
    views: ModelRc<ui::WaylandView>,
    steps: Rc<RefCell<Vec<Places>>>,
}

impl Watching {
    fn note(&self) {
        let (mut steps, now) = (self.steps.borrow_mut(), places(&self.views));
        if steps.last() != Some(&now) {
            steps.push(now);
        }
    }
}

impl ModelChangeListener for Watching {
    fn row_changed(self: Pin<&Self>, _: usize) {
        self.note();
    }

    fn row_added(self: Pin<&Self>, _: usize, _: usize) {
        self.note();
    }

    fn row_removed(self: Pin<&Self>, _: usize, _: usize) {
        self.note();
    }

    fn reset(self: Pin<&Self>) {
        self.note();
    }
}

/// Shows a subsurface once the window commits.
fn add(state: &State, qh: &QueueHandle<State>, x: i32) -> Subsurface {
    let (surface, role) = state.subsurface_in(qh, state.surface(), (x, 0));
    state.draw_in(qh, &surface, (5, 5), None);
    (surface, role)
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            sender.send([10, 20, 30].map(|x| add(state, qh, x)).to_vec()).unwrap();
            state.commit();
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 4);

        let component = ui::DragIcon::new().expect("a component");
        component.window().set_size(PhysicalSize::new(800, 600));
        fixture.compositor.bind(&component);
        let views = component.global::<ui::WaylandCompositor>().get_toplevels().row_data(0).unwrap().views;
        let steps = Rc::new(RefCell::new(Vec::new()));
        let watching = Watching { views: views.clone(), steps: steps.clone() };
        let watching = Box::pin(ModelChangeListenerContainer::new(watching));
        views.model_tracker().attach_peer(watching.as_ref().model_peer());
        let subsurfaces = receiver.recv().unwrap();
        Self { fixture, client, subsurfaces, views, steps, _component: component, _watching: watching }
    }

    /// Has the client change something in one go, and tells what the model went through.
    fn steps_of(
        &self,
        expected: &[i32],
        change: impl FnOnce(&State, &QueueHandle<State>, Vec<Subsurface>) + Send + 'static,
    ) -> Vec<Places> {
        self.steps.replace(vec![places(&self.views)]);
        let subsurfaces = self.subsurfaces.clone();
        self.fixture.run_at_once(&self.client, move |state, qh| {
            change(state, qh, subsurfaces);
            state.commit();
        });
        self.fixture.wait(&format!("views at {expected:?}"), || places(&self.views) == expected);
        self.fixture.settle();
        assert_eq!(places(&self.views), expected);
        self.steps.borrow().clone()
    }
}

pub fn added_at_the_bottom() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[5, 0, 10, 20, 30], |state, qh, _| {
        add(state, qh, 5).1.place_below(state.surface());
    });
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![5, 0, 10, 20, 30]]);
}

pub fn added_in_the_middle() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 10, 15, 20, 30], |state, qh, subsurfaces| {
        add(state, qh, 15).1.place_above(&subsurfaces[0].0);
    });
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![0, 10, 15, 20, 30]]);
}

pub fn added_on_top() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 10, 20, 30, 40], |state, qh, _| {
        add(state, qh, 40);
    });
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![0, 10, 20, 30, 40]]);
}

/// A menu stays on top of a subsurface that shows up meanwhile.
pub fn added_below_a_popup() {
    let scene = Scene::new();
    scene.client.run(|state, qh| state.open_popup(qh, 50, 0, 5, 5, BLUE));
    scene.fixture.wait("the popup", || places(&scene.views) == [0, 10, 20, 30, 50]);
    let steps = scene.steps_of(&[0, 10, 20, 30, 40, 50], |state, qh, _| {
        add(state, qh, 40);
    });
    assert_eq!(steps, [vec![0, 10, 20, 30, 50], vec![0, 10, 20, 30, 40, 50]]);
}

pub fn two_added_at_once() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 10, 15, 20, 25, 30], |state, qh, subsurfaces| {
        add(state, qh, 15).1.place_above(&subsurfaces[0].0);
        add(state, qh, 25).1.place_above(&subsurfaces[1].0);
    });
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![0, 10, 15, 20, 30], vec![0, 10, 15, 20, 25, 30]]);
}

pub fn removed_in_the_middle() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 10, 30], |_, _, subsurfaces| subsurfaces[1].1.destroy());
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![0, 10, 30]]);
}

/// The new view takes over the row, whose element is there already.
pub fn replaced_by_another() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 10, 25, 30], |state, qh, subsurfaces| {
        add(state, qh, 25).1.place_above(&subsurfaces[1].0);
        subsurfaces[1].1.destroy();
    });
    assert_eq!(steps, [vec![0, 10, 20, 30], vec![0, 10, 25, 30]]);
}

/// No row comes or goes for that. All are changed before Slint gets to render.
pub fn in_a_new_order() {
    let scene = Scene::new();
    let steps = scene.steps_of(&[0, 30, 10, 20], |_, _, subsurfaces| {
        subsurfaces[2].1.place_below(&subsurfaces[0].0);
    });
    assert!(steps.iter().all(|step| step.len() == 4), "{steps:?}");
}
