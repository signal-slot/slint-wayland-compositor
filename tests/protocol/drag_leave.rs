//! The source of a drag is told that nothing is taken anymore when the drag leaves a client that
//! had accepted one of its types: smithay tells it nothing when the drag goes elsewhere.

use std::cell::Cell;
use std::sync::mpsc::channel;

use slint_wayland_compositor::Toplevel;
use wayland_client::protocol::wl_data_offer::WlDataOffer;

use crate::client::{Client, Log};
use crate::{drag_with_icon, Cursor, Fixture, Held, BLUE, BTN_LEFT, RED};

/// The type the clients of the tests offer.
const TEXT: &str = "text/plain;charset=utf-8";

/// How many events a client gets that it has not read (`MAX_REQUESTS` in `src/receive.rs`).
const MAX_UNREAD: usize = 256;

/// Where the second window is, seen from the first, and where nothing is.
const TARGET: f32 = 350.0;
const NOWHERE: f32 = 250.0;

/// Something is dragged from the first of two windows over the second, which takes it as text.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
    /// How often the drag has come to the second window.
    entered: Cell<usize>,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        drag_with_icon(&fixture, &source, &one);
        let scene = Self { fixture, source, one, target, entered: Cell::new(0) };
        scene.go_to_target();
        scene.fixture.settle();
        scene
    }

    /// Like a UI, which reports the pointer to the window the button went down in.
    fn move_to(&self, x: f32) {
        self.fixture.compositor.pointer_motion(self.one.id, x, 60.0);
    }

    /// Comes to the second window, and waits until the compositor has its answer.
    fn go_to_target(&self) {
        self.move_to(TARGET);
        let nth = self.entered.get() + 1;
        self.entered.set(nth);
        let entered = |log: &Log| log.drag.iter().filter(|event| event.starts_with("enter")).count() == nth;
        self.fixture.wait("the drag over the target", || self.target.log(entered));
        self.sync(&self.target);
    }

    /// Waits until the compositor has all a client has sent.
    fn sync(&self, client: &Client) {
        let (done, is_done) = channel();
        client.run(move |_, _| done.send(()).unwrap());
        self.fixture.wait("the client", || is_done.try_recv().is_ok());
        // The roundtrip that follows each command.
        let (done, is_done) = channel();
        client.run(move |_, _| done.send(()).unwrap());
        self.fixture.wait("the client", || is_done.try_recv().is_ok());
    }

    /// Releases the button and waits for the drag to end.
    fn drop(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drag to end", || !self.fixture.drag.borrow().active);
        self.fixture.settle();
    }

    fn targets(&self) -> Vec<Option<String>> {
        self.source.log(|log| log.targets.clone())
    }

    /// Keeps the source from reading until the result is dropped.
    fn keep_source_busy(&self) -> Held {
        self.fixture.keep_busy(&self.source)
    }

    /// Has the target change its answer until the busy source cannot be told any more. It is told
    /// `MAX_UNREAD` of them, the last of which is the second of the two.
    fn fill(&self, answers: [Option<&'static str>; 2]) {
        let connection = self.target.connection.clone();
        let (done, is_done) = channel();
        self.target.run(move |state, _| {
            for _ in 0..MAX_UNREAD / 50 + 1 {
                for _ in 0..50 {
                    answers.iter().for_each(|answer| state.accept_drag(*answer));
                }
                connection.roundtrip().expect("the target to be connected");
            }
            done.send(()).unwrap();
        });
        self.fixture.wait("the answers", || is_done.try_recv().is_ok());
    }

    /// Lets the source read, and waits for what it was told last.
    fn expect_last(&self, busy: Held, last: Option<&str>) {
        drop(busy);
        let last = last.map(String::from);
        self.fixture.wait("the source to read", || {
            self.targets().len() > MAX_UNREAD && self.targets().last() == Some(&last) || !self.source.is_connected()
        });
        self.fixture.settle();
        assert!(self.source.is_connected() && self.target.is_connected());
        assert_eq!(self.targets().last(), Some(&last));
    }
}

fn text() -> Option<String> {
    Some(TEXT.to_string())
}

pub fn for_another_client() {
    let scene = Scene::new();
    let (third, three) = scene.fixture.client_with_window("three", 200, 100, RED);
    scene.fixture.compositor.set_item_position(three.id, 600.0, 0.0);
    assert_eq!(scene.targets(), [text()]);
    // The next one takes it too, and says so after the source heard of the first.
    scene.move_to(650.0);
    scene.fixture.wait("the drag over the third", || third.log(|log| !log.drag.is_empty()));
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None, text()]);
}

/// A client that is told nothing of the drag never answers.
pub fn for_a_client_that_does_not_answer() {
    let scene = Scene::new();
    let (third, three) = scene.fixture.client_with_window("three", 200, 100, RED);
    scene.fixture.compositor.set_item_position(three.id, 600.0, 0.0);
    third.run(|state, qh| state.use_data_device_version(qh, 2));
    scene.fixture.settle();
    scene.move_to(650.0);
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
    scene.drop();
    assert_eq!(scene.targets(), [text(), None]);
    assert_eq!(scene.source.log(|log| log.drag_ends.clone()), ["cancelled"]);
}

pub fn for_no_client() {
    let scene = Scene::new();
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
    // Once.
    scene.move_to(NOWHERE + 10.0);
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
    scene.go_to_target();
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None, text()]);
    // Nothing follows a drop.
    scene.drop();
    assert_eq!(scene.targets(), [text(), None, text()]);
}

/// The source knows already that nothing is taken.
pub fn not_after_a_refusal() {
    let scene = Scene::new();
    scene.target.run(|state, _| state.accept_drag(None));
    scene.sync(&scene.target);
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
}

/// Each time over the border the source is sent events, which count like all the others.
pub fn often_with_a_busy_source() {
    const CROSSINGS: usize = 200;
    let scene = Scene::new();
    let busy = scene.keep_source_busy();
    for _ in 0..CROSSINGS {
        scene.move_to(NOWHERE);
        scene.go_to_target();
    }
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    drop(busy);
    let last_is_none = || scene.targets().last() == Some(&None);
    scene
        .fixture
        .wait("the source to read", || scene.targets().len() > 50 && last_is_none() || !scene.source.is_connected());
    scene.fixture.settle();
    assert!(scene.source.is_connected(), "the source of the drag is disconnected");
    assert!(last_is_none());
    let events = scene.targets().len() + scene.source.log(|log| log.source.len());
    // Those from before it was busy, and the last target and action, which it gets once it reads.
    assert!(events <= MAX_UNREAD + 4, "{events} events");
}

/// What a busy source could not be told of the leaving, it is told once it reads.
pub fn told_once_a_busy_source_reads() {
    let scene = Scene::new();
    let busy = scene.keep_source_busy();
    scene.fill([None, Some(TEXT)]);
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    scene.expect_last(busy, None);
}

/// And at the latest before the drop, which is none here.
pub fn told_before_the_drop_over_nothing() {
    let scene = Scene::new();
    let busy = scene.keep_source_busy();
    scene.fill([None, Some(TEXT)]);
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    scene.drop();
    scene.expect_last(busy, None);
    assert_eq!(scene.source.log(|log| log.drag_ends.clone()), ["cancelled"]);
}

/// The drag comes back before the source reads: it is told what is so at the drop, not that the
/// drag had left.
pub fn overtaken_before_the_drop() {
    let scene = Scene::new();
    scene.target.run(|state, _| state.accept_drag(None));
    scene.sync(&scene.target);
    scene.fixture.settle();
    let busy = scene.keep_source_busy();
    // The source was last told that nothing is taken.
    scene.fill([Some(TEXT), None]);
    scene.move_to(NOWHERE);
    scene.go_to_target();
    scene.fixture.settle();
    scene.drop();
    scene.expect_last(busy, Some(TEXT));
    assert_eq!(scene.source.log(|log| log.drag_ends.first().copied()), Some("performed"));
}

/// Takes the offer from the target, to answer it when the drag is elsewhere already.
fn keep_offer(scene: &Scene) -> WlDataOffer {
    let (send, offers) = channel();
    scene.target.run(move |state, _| send.send(state.drag_offer.take().unwrap()).unwrap());
    scene.sync(&scene.target);
    offers.try_recv().expect("an offer")
}

/// A client may not have read yet that the drag has left it. What it says then is about nothing.
pub fn late_refusal_over_another_client() {
    let scene = Scene::new();
    let (third, three) = scene.fixture.client_with_window("three", 200, 100, RED);
    scene.fixture.compositor.set_item_position(three.id, 600.0, 0.0);
    let offer = keep_offer(&scene);
    scene.move_to(650.0);
    scene.fixture.wait("the drag over the third", || third.log(|log| !log.drag.is_empty()));
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None, text()]);

    scene.target.run(move |_, _| offer.accept(0, None));
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None, text()]);
    // The pointer still shows that the third one takes it, which it does.
    let cursor = scene.fixture.cursor.borrow().clone();
    assert!(matches!(cursor, Some(Cursor::Named("copy"))), "{cursor:?}");
    scene.drop();
    assert_eq!(third.log(|log| log.dropped.clone()), ["dragged"]);
    assert_eq!(scene.source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
}

/// The same while the drag is over nothing.
pub fn late_acceptance_over_nothing() {
    let scene = Scene::new();
    let offer = keep_offer(&scene);
    scene.move_to(NOWHERE);
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
    scene.target.run(move |_, _| offer.accept(0, text()));
    scene.fixture.settle();
    assert_eq!(scene.targets(), [text(), None]);
    scene.drop();
    assert_eq!(scene.source.log(|log| log.drag_ends.clone()), ["cancelled"]);
}
