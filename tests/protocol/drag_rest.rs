//! What a drag reaches when the window below it goes or a popup hangs out of its window, whom a drag
//! without a source is told to, and what the source and the target know at the drop and after it.

use std::sync::mpsc::channel;

use wayland_client::protocol::wl_data_offer::WlDataOffer;
use wayland_client::QueueHandle;

use crate::client::{Client, PointerEvent, State};
use crate::{drag_with_icon, Fixture, Toplevel, BLUE, BTN_LEFT, RED};

/// What the UI reports for Escape.
const ESCAPE: &str = "\u{1b}";
/// Wider than anything that is shown, and high enough to be below the drag.
const TOO_WIDE: (i32, i32) = (20000, 100);

/// Two windows of 200x100, at 0,0 and 300,0. What is dragged comes from the first.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
    two: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        Self { fixture, source, one, target, two }
    }

    /// Another window of 200x100 at this position, below the second one.
    fn window_behind(&self, x: f32) -> Client {
        let (behind, three) = self.fixture.client_with_window("three", 200, 100, RED);
        self.fixture.compositor.set_item_position(three.id, x, 0.0);
        self.fixture.compositor.set_stacking_order(&[self.one.id, three.id, self.two.id]);
        behind
    }

    /// Like a UI, which reports the pointer to the window the button went down in.
    fn move_to(&self, x: f32, y: f32) {
        self.fixture.compositor.pointer_motion(self.one.id, x, y);
        self.fixture.settle();
    }

    fn drag_to(&self, x: f32, y: f32) {
        drag_with_icon(&self.fixture, &self.source, &self.one);
        self.move_to(x, y);
    }

    /// Presses the button in the first window, and drags what no other client is offered.
    fn drag_within(&self, start: fn(&mut State, &QueueHandle<State>)) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_motion(self.one.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        let pressed = Some(PointerEvent::Button(BTN_LEFT, true));
        self.fixture.wait("the button", || self.source.log(|log| log.pointer.last().cloned()) == pressed);
        self.source.run(start);
        self.fixture.wait("the drag", || self.fixture.drag.borrow().active);
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drag to end", || !self.fixture.drag.borrow().active);
        self.fixture.settle();
    }

    fn drag_ends(&self) -> Vec<&'static str> {
        self.source.log(|log| log.drag_ends.clone())
    }
}

/// What a client was told about the drag.
fn told(client: &Client) -> Vec<String> {
    client.log(|log| log.drag.clone())
}

/// The window the drag rests on goes. The one behind it is told without a motion, and gets the drop.
fn goes(go: impl FnOnce(&Scene)) {
    let scene = Scene::new();
    let behind = scene.window_behind(300.0);
    scene.drag_to(350.0, 60.0);
    assert_eq!(told(&scene.target), ["enter 50 60"]);
    assert_eq!(told(&behind), [""; 0]);
    go(&scene);
    scene.fixture.settle();
    assert_eq!(told(&scene.target), ["enter 50 60", "leave"]);
    assert_eq!(told(&behind), ["enter 50 60"]);
    scene.release();
    assert_eq!(told(&behind), ["enter 50 60", "drop", "leave"]);
    assert_eq!(behind.log(|log| log.dropped.clone()), ["dragged"]);
    assert_eq!(scene.drag_ends(), ["performed", "finished"]);
}

/// Has the client of the second window do something that takes the window away.
fn run_and_wait(scene: &Scene, command: fn(&mut State, &QueueHandle<State>)) {
    scene.target.run(command);
    scene.fixture.wait("the window to go", || scene.fixture.toplevel("two").is_none());
}

/// The window stays, without anything to show.
fn hide(state: &mut State) {
    state.surface().attach(None, 0, 0);
    state.commit();
}

pub fn window_behind_one_that_closes() {
    goes(|scene| run_and_wait(scene, |state, _| state.close()));
}

pub fn window_behind_one_that_is_minimized() {
    goes(|scene| scene.fixture.compositor.set_minimized(scene.two.id, true));
}

pub fn window_behind_one_that_hides_itself() {
    goes(|scene| run_and_wait(scene, |state, _| hide(state)));
}

pub fn window_behind_one_that_is_refused() {
    goes(|scene| run_and_wait(scene, |state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE)));
}

/// A window whose client cannot be told of drags covers what is behind it, until it goes.
fn goes_with_an_old_device(go: fn(&mut State, &QueueHandle<State>)) {
    let scene = Scene::new();
    let behind = scene.window_behind(300.0);
    scene.target.run(|state, qh| state.use_data_device_version(qh, 2));
    // The drag is another client's, so the compositor has to know the old device before it starts,
    // or the drag would enter the device from before.
    scene.fixture.settle();
    scene.drag_to(350.0, 60.0);
    assert_eq!(told(&behind), [""; 0]);
    run_and_wait(&scene, go);
    scene.fixture.settle();
    assert_eq!(told(&scene.target), [""; 0]);
    assert_eq!(told(&behind), ["enter 50 60"]);
}

pub fn window_behind_one_with_an_old_device_that_closes() {
    goes_with_an_old_device(|state, _| state.close());
}

pub fn window_behind_one_with_an_old_device_that_hides_itself() {
    goes_with_an_old_device(|state, _| hide(state));
}

pub fn window_behind_one_with_an_old_device_that_is_refused() {
    goes_with_an_old_device(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE));
}

/// The same for a popup of such a client.
pub fn window_behind_a_popup_with_an_old_device() {
    let scene = Scene::new();
    let behind = scene.window_behind(500.0);
    scene.target.run(|state, qh| {
        state.use_data_device_version(qh, 2);
        state.open_popup(qh, 150, 20, 120, 40, RED);
    });
    scene.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    scene.drag_to(540.0, 30.0);
    assert_eq!(told(&behind), [""; 0]);
    scene.target.run(|state, _| state.close_popup());
    scene.fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    scene.fixture.settle();
    assert_eq!(told(&scene.target), [""; 0]);
    assert_eq!(told(&behind), ["enter 40 30"]);
}

/// After Escape no client has the pointer until the button is up. Who gets it then is what is below
/// it by then, not nobody because the window that was there is gone.
fn goes_after_escape(go: fn(&mut State, &QueueHandle<State>)) {
    let scene = Scene::new();
    let behind = scene.window_behind(300.0);
    scene.drag_to(350.0, 60.0);
    scene.fixture.compositor.key(ESCAPE, true);
    scene.fixture.compositor.key(ESCAPE, false);
    scene.fixture.wait("the drag to end", || !scene.fixture.drag.borrow().active);
    // The user moves on before letting go.
    scene.move_to(351.0, 60.0);
    run_and_wait(&scene, go);
    scene.fixture.settle();
    assert_eq!(behind.log(|log| log.pointer.clone()), []);
    scene.fixture.compositor.pointer_button(BTN_LEFT, false);
    scene.fixture.settle();
    assert_eq!(behind.log(|log| log.pointer.clone()), [PointerEvent::Enter(51.0, 60.0)]);
}

pub fn pointer_after_the_window_below_an_escaped_drag_closes() {
    goes_after_escape(|state, _| state.close());
}

pub fn pointer_after_the_window_below_an_escaped_drag_hides_itself() {
    goes_after_escape(|state, _| hide(state));
}

pub fn pointer_after_the_window_below_an_escaped_drag_is_refused() {
    goes_after_escape(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE));
}

/// Like the pointer without a drag.
pub fn popup_that_reaches_out_of_its_window() {
    let scene = Scene::new();
    scene.target.run(|state, qh| state.open_popup(qh, 150, 20, 120, 40, RED));
    scene.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    scene.drag_to(540.0, 30.0);
    assert_eq!(told(&scene.target), ["enter 90 10"]);
    // Beside the popup there is nothing.
    scene.move_to(540.0, 70.0);
    assert_eq!(told(&scene.target), ["enter 90 10", "leave"]);
    scene.move_to(540.0, 30.0);
    scene.release();
    assert_eq!(told(&scene.target), ["enter 90 10", "leave", "enter 90 10", "drop", "leave"]);
    assert_eq!(scene.drag_ends(), ["performed", "finished"]);
}

/// The shadow of a window gets the drag, as it gets the pointer, if the client says nothing about
/// its input.
pub fn shadow_without_an_input_region() {
    let scene = Scene::new();
    let behind = scene.window_behind(100.0);
    // The shadow is what is left of the window now, from 280 to 300.
    move_content(&scene);
    scene.drag_to(290.0, 60.0);
    assert_eq!(told(&scene.target), ["enter 10 60"]);
    assert_eq!(told(&behind), [""; 0]);
}

/// What is behind the shadow of a window gets the drag, as it gets the pointer, if the client takes
/// no input there.
pub fn window_behind_a_shadow() {
    let scene = Scene::new();
    let behind = scene.window_behind(100.0);
    scene.target.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        region.add(20, 0, 180, 100);
        state.surface().set_input_region(Some(&region));
        region.destroy();
    });
    // The shadow is what is left of the window now, from 280 to 300.
    move_content(&scene);
    scene.drag_to(290.0, 60.0);
    assert_eq!(told(&scene.target), [""; 0]);
    assert_eq!(told(&behind), ["enter 190 60"]);
    scene.move_to(300.0, 60.0);
    assert_eq!(told(&scene.target), ["enter 20 60"]);
    assert_eq!(told(&behind), ["enter 190 60", "leave"]);
    scene.move_to(290.0, 60.0);
    scene.release();
    assert_eq!(told(&scene.target), ["enter 20 60", "leave"]);
    assert_eq!(told(&behind), ["enter 190 60", "leave", "enter 190 60", "drop", "leave"]);
}

/// The same for the shadow of a popup.
pub fn window_behind_the_shadow_of_a_popup() {
    let scene = Scene::new();
    let behind = scene.window_behind(500.0);
    scene.target.run(|state, qh| state.open_popup(qh, 150, 20, 120, 40, RED));
    scene.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    // The popup goes on being from 450 to 530, and its shadow to 570.
    scene.target.run(|state, _| state.set_popup_geometry(0, 0, 80, 40));
    scene.fixture.wait_for_toplevel("two", |t| t.input_width == 230.0);
    scene.drag_to(540.0, 30.0);
    assert_eq!(told(&scene.target), [""; 0]);
    assert_eq!(told(&behind), ["enter 40 30"]);
    scene.move_to(520.0, 30.0);
    assert_eq!(told(&scene.target), ["enter 70 10"]);
    assert_eq!(told(&behind), ["enter 40 30", "leave"]);
}

/// A border in the shadow that the client takes input in belongs to the window, like for the pointer.
pub fn border_in_a_shadow() {
    let scene = Scene::new();
    let behind = scene.window_behind(100.0);
    scene.target.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        region.add(10, 0, 190, 100);
        state.surface().set_input_region(Some(&region));
        region.destroy();
    });
    move_content(&scene);
    scene.drag_to(295.0, 60.0);
    assert_eq!(told(&scene.target), ["enter 15 60"]);
    assert_eq!(told(&behind), [""; 0]);
    scene.move_to(285.0, 60.0);
    assert_eq!(told(&scene.target), ["enter 15 60", "leave"]);
    assert_eq!(told(&behind), ["enter 185 60"]);
}

/// Other clients do not hear of it at all. The pointer comes to them once it is over.
pub fn without_a_source_is_no_business_of_others() {
    let scene = Scene::new();
    scene.drag_within(|state, _| state.start_drag_within());
    scene.move_to(20.0, 60.0);
    scene.move_to(350.0, 60.0);
    scene.release();
    assert_eq!(told(&scene.source), ["enter 20 60 without an offer", "leave"]);
    assert_eq!(told(&scene.target), [""; 0]);
    assert_eq!(scene.target.log(|log| log.pointer.clone()), [PointerEvent::Enter(50.0, 60.0)]);
}

/// Its client goes on being told when the popup the drag began in is gone.
pub fn without_a_source_from_a_popup_that_closes() {
    let scene = Scene::new();
    let Scene { fixture, source, one, .. } = &scene;
    source.run(|state, qh| state.open_popup(qh, 5, 5, 40, 40, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    scene.drag_within(|state, qh| {
        let device = state.another_data_device(qh);
        device.start_drag(None, state.popup_surface(), None, state.button_serial());
        device.release();
    });
    fixture.compositor.pointer_motion(one.id, 100.0, 60.0);
    fixture.settle();
    source.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    scene.move_to(101.0, 60.0);
    scene.move_to(250.0, 60.0);
    assert_eq!(told(source), ["enter 100 60 without an offer", "motion 101 60", "leave"]);
}

/// Has the target keep what is dropped on it without saying that it has finished.
fn drop_unfinished(scene: &Scene) -> WlDataOffer {
    scene.drag_to(350.0, 60.0);
    let offer = keep_offer(scene, &scene.target);
    scene.release();
    assert_eq!(told(&scene.target), ["enter 50 60", "drop", "leave"]);
    assert_eq!(scene.drag_ends(), ["performed"]);
    offer
}

/// Takes the offer from a client, which then does nothing about a drop.
fn keep_offer(scene: &Scene, client: &Client) -> WlDataOffer {
    let (send, offers) = channel();
    client.run(move |state, _| send.send(state.drag_offer.take().unwrap()).unwrap());
    scene.fixture.settle();
    offers.try_recv().expect("an offer")
}

/// The source would keep what it offers for good.
pub fn target_that_disconnects_after_the_drop() {
    let scene = Scene::new();
    drop_unfinished(&scene);
    let Scene { fixture, source, target, .. } = scene;
    fixture.disconnect(target);
    fixture.settle();
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["performed", "cancelled"]);
}

/// smithay tells the source itself then, which is not to hear it twice.
pub fn target_that_gives_up_the_offer_after_the_drop() {
    let scene = Scene::new();
    let offer = drop_unfinished(&scene);
    scene.target.run(move |_, _| offer.destroy());
    scene.fixture.settle();
    assert_eq!(scene.drag_ends(), ["performed", "cancelled"]);
    let Scene { fixture, source, target, .. } = scene;
    fixture.disconnect(target);
    fixture.settle();
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["performed", "cancelled"]);
}

/// Nothing follows once the target has finished.
pub fn target_that_disconnects_after_it_finished() {
    let scene = Scene::new();
    scene.drag_to(350.0, 60.0);
    scene.release();
    let Scene { fixture, source, target, .. } = scene;
    fixture.disconnect(target);
    fixture.settle();
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
}

/// A client that drops on itself and goes takes both ends along.
pub fn client_that_disconnects_after_a_drop_on_itself() {
    let scene = Scene::new();
    drag_with_icon(&scene.fixture, &scene.source, &scene.one);
    scene.move_to(100.0, 60.0);
    keep_offer(&scene, &scene.source);
    scene.release();
    assert_eq!(scene.drag_ends(), ["performed"]);
    let Scene { fixture, source, target, .. } = scene;
    fixture.disconnect(source);
    fixture.settle();
    assert!(target.is_connected());
}

/// It is told of the change with the next motion only, or else before the drop.
pub fn drop_on_a_target_that_moved_its_content() {
    let scene = Scene::new();
    scene.drag_to(350.0, 60.0);
    move_content(&scene);
    assert_eq!(told(&scene.target), ["enter 50 60"]);
    scene.release();
    assert_eq!(told(&scene.target), ["enter 50 60", "motion 70 60", "drop", "leave"]);
    assert_eq!(scene.drag_ends(), ["performed", "finished"]);
}

/// Also if it is behind in reading, and motion is held back.
pub fn drop_on_a_busy_target_whose_window_moved() {
    let scene = Scene::new();
    let Scene { fixture, one, target, two, .. } = &scene;
    scene.drag_to(350.0, 60.0);
    let (send, surfaces) = channel();
    target.run(move |state, _| send.send(state.surface().clone()).unwrap());
    fixture.settle();
    let surface = surfaces.try_recv().expect("the surface");
    let busy = fixture.keep_busy(target);
    for x in 0..10_000 {
        fixture.compositor.pointer_motion(one.id, 340.0 + (x % 2) as f32, 60.0);
    }
    fixture.compositor.set_item_position(two.id, 280.0, 0.0);
    // Has the compositor look at what is below the drag.
    surface.commit();
    target.connection.flush().expect("the target to be connected");
    fixture.settle();
    fixture.compositor.pointer_button(BTN_LEFT, false);
    drop(busy);
    fixture.wait("the drop", || told(target).last().is_some_and(|last| last == "leave"));
    let told = told(target);
    // The rest was held back.
    assert!(told.len() < 10_000, "{} events", told.len());
    assert_eq!(told[told.len() - 3..], ["motion 61 60", "drop", "leave"]);
}

fn move_content(scene: &Scene) {
    let (done, is_done) = channel();
    scene.target.run(move |state, _| {
        state.set_window_geometry(20, 0, 180, 100);
        done.send(()).unwrap();
    });
    scene.fixture.wait("the target", || is_done.try_recv().is_ok());
    scene.fixture.wait_for_toplevel("two", |t| t.width == 180.0);
    scene.fixture.settle();
}
