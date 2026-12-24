//! A window that is resized by its top left corner keeps the opposite one where it is, up to the
//! last size. `ShellSurfaceItem` moves by what the size changes. It does so in `changed` callbacks,
//! which Slint runs after its timers: the compositor may get to do something in between.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;
use slint_wayland_compositor::{Event, Toplevel};

use super::client::Client;
use super::{Fixture, BLUE, BTN_LEFT, RED};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

// `ShellSurfaceItem` is not there for Rust code. This has its callbacks for the size.
slint::slint! {
    #[edition = "1.19"]
    export component Item inherits Window {
        in property <length> item-width;
        in property <length> item-height;
        in property <int> resize-edges;
        in property <bool> resizing;
        in-out property <length> last-width;
        in-out property <length> last-height;
        out property <length> moved-x;
        out property <length> moved-y;

        changed item-width => {
            if root.resize-edges == 4 || root.resize-edges == 5 || root.resize-edges == 6 {
                root.moved-x += root.last-width - root.item-width;
            }
            root.last-width = root.item-width;
        }
        changed item-height => {
            if root.resize-edges == 1 || root.resize-edges == 5 || root.resize-edges == 9 {
                root.moved-y += root.last-height - root.item-height;
            }
            root.last-height = root.item-height;
        }
    }
}

/// The item that shows the window of a client, 200 by 100 at first.
struct Shown {
    fixture: Fixture,
    client: Client,
    id: u32,
    item: Item,
    /// Called when the item has been told about the window, before its callbacks run.
    told: Told,
}

type Told = Rc<RefCell<Box<dyn Fn(&Toplevel)>>>;

impl Shown {
    /// With the button down, for the client to be resized by `edges`.
    fn resized_by(edges: ResizeEdge) -> Self {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        let item = Item::new().expect("an item");
        item.set_item_width(200.0);
        item.set_item_height(100.0);
        item.set_last_width(200.0);
        item.set_last_height(100.0);
        let told: Told = Rc::new(RefCell::new(Box::new(|_| ())));
        let (weak, tell) = (item.as_weak(), told.clone());
        fixture.compositor.set_event_handler(move |event| {
            let (Event::ToplevelChanged(toplevel), Some(item)) = (event, weak.upgrade()) else { return };
            item.set_item_width(toplevel.width);
            item.set_item_height(toplevel.height);
            item.set_resizing(toplevel.resizing);
            item.set_resize_edges(toplevel.resize_edges as i32);
            tell.borrow()(&toplevel);
        });

        fixture.compositor.pointer_motion(toplevel.id, 5.0, 5.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.settle();
        client.run(move |state, _| state.start_resize(edges));
        let shown = Self { fixture, client, id: toplevel.id, item, told };
        shown.fixture.wait("the resize", || shown.item.get_resizing());
        assert_eq!((shown.size(), shown.moved()), ((200.0, 100.0), (0.0, 0.0)));
        shown
    }

    fn size(&self) -> (f32, f32) {
        (self.item.get_item_width(), self.item.get_item_height())
    }

    /// How far the item has moved.
    fn moved(&self) -> (f32, f32) {
        (self.item.get_moved_x(), self.item.get_moved_y())
    }

    fn drag(&self, x: f32, y: f32) {
        self.fixture.compositor.resize_drag(self.id, x, y);
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
    }

    /// Does something when the item is told about a width, before its callbacks run.
    fn when_told(&self, width: f32, action: impl Fn() + 'static) {
        let done = Cell::new(false);
        *self.told.borrow_mut() = Box::new(move |toplevel| {
            if toplevel.width == width && !done.replace(true) {
                action();
            }
        });
    }

    fn wait_for_the_end(&self) {
        self.fixture.wait("the end of the resize", || self.item.get_resize_edges() == 0);
        self.fixture.settle();
    }
}

/// The client draws in the last size after the button went up, and the timer that looks for that
/// is due before the callbacks of the item.
pub fn last_size_after_the_release() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.when_told(220.0, || std::thread::sleep(Duration::from_millis(20)));
    shown.drag(-20.0, -10.0);
    shown.release();
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (-20.0, -10.0)));
}

/// The button goes up when the client has drawn in the last size, but the callbacks did not run.
pub fn release_right_after_the_last_size() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    let compositor = shown.fixture.compositor.clone();
    shown.when_told(220.0, move || compositor.pointer_button(BTN_LEFT, false));
    shown.drag(-20.0, -10.0);
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (-20.0, -10.0)));
    // It has a handle to the compositor.
    shown.when_told(0.0, || ());
}

/// The bottom right corner moves nothing, whenever the last size comes.
pub fn bottom_right_corner_moves_nothing() {
    let shown = Shown::resized_by(ResizeEdge::BottomRight);
    shown.when_told(220.0, || std::thread::sleep(Duration::from_millis(20)));
    shown.drag(20.0, 10.0);
    shown.release();
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (0.0, 0.0)));
}

/// What the client makes of its size once it has drawn in the last one is its own doing, also if
/// the compositor finds both at once.
pub fn own_size_right_after_moves_nothing() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.fixture.run_at_once(&shown.client, |state, _| state.follow_size = false);
    shown.drag(-20.0, -10.0);
    shown.release();
    shown.fixture.run_at_once(&shown.client, |state, qh| {
        state.paint(qh, 220, 110, BLUE);
        state.paint(qh, 300, 150, BLUE);
    });
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((300.0, 150.0), (-20.0, -10.0)));
}

/// The same with a frame in between, in which the item has moved.
pub fn own_size_after_the_item_moved_moves_nothing() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.drag(-20.0, -10.0);
    shown.release();
    shown.fixture.wait("the item to move", || shown.moved() == (-20.0, -10.0));
    shown.client.run(|state, qh| {
        state.follow_size = false;
        state.paint(qh, 300, 150, BLUE);
    });
    shown.fixture.wait("the size of the client", || shown.size() == (300.0, 150.0));
    shown.wait_for_the_end();
    assert_eq!(shown.moved(), (-20.0, -10.0));
}

/// The client is not waited for if it does not draw in the last size.
pub fn size_that_never_comes_moves_nothing() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.fixture.run_at_once(&shown.client, |state, _| state.follow_size = false);
    shown.drag(-20.0, -10.0);
    shown.release();
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((200.0, 100.0), (0.0, 0.0)));
    shown.client.run(|state, qh| state.paint(qh, 220, 110, BLUE));
    shown.fixture.wait("the late size", || shown.size() == (220.0, 110.0));
    shown.fixture.settle();
    assert_eq!(shown.moved(), (0.0, 0.0));
}
