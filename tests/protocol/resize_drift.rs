//! A window that is resized by its top left corner keeps the opposite one where it is, up to the
//! last size. `ShellSurfaceItem` moves by what the size changes. It does so in `changed` callbacks,
//! which Slint runs after its timers: the compositor may get to do something in between.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use slint_wayland_compositor::{Event, Toplevel};

use super::client::Client;
use super::{run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED};
use wayland_protocols::wp::fifo::v1::client::wp_fifo_manager_v1::WpFifoManagerV1;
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
    /// Before the release or the answer that put the end of the resize off last.
    put_off: Cell<Instant>,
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
        let shown = Self { fixture, client, id: toplevel.id, item, told, put_off: Cell::new(Instant::now()) };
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
        self.put_off.set(Instant::now());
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

/// The same with a client that has only read the configure of the drag by then, and not the one
/// after the release, which has the same size.
pub fn own_size_before_the_release_is_read_moves_nothing() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.fixture.run_at_once(&shown.client, |state, _| state.follow_size = false);
    shown.drag(-20.0, -10.0);
    shown.fixture.settle();
    shown.fixture.run_at_once(&shown.client, |state, _| state.ignore_configures = true);
    shown.release();
    shown.fixture.run_at_once(&shown.client, |state, qh| {
        state.paint(qh, 220, 110, BLUE);
        state.paint(qh, 300, 150, BLUE);
    });
    shown.wait_for_the_end();
    assert_eq!((shown.size(), shown.moved()), ((300.0, 150.0), (-20.0, -10.0)));
}

/// The same with a client that has read neither. No other size is left for it to draw in.
pub fn own_size_before_anything_is_read_moves_nothing() {
    let shown = late_after(&[220]);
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

/// Both: the client draws in the last size, the item moves, and the client takes a size of its own
/// without having read the configure after the release.
pub fn own_size_after_the_item_moved_before_the_release_is_read() {
    let shown = late_after(&[220]);
    shown.client.run(|state, qh| state.answer_next(qh));
    shown.fixture.wait("the item to move", || shown.moved() == (-20.0, -10.0));
    shown.client.run(|state, qh| state.paint(qh, 300, 150, BLUE));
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

/// Two subsurfaces wider than the window swap their widths in one commit, near the limit on shared
/// memory: the window is as wide as before, so neither its size nor its place changes.
pub fn subsurfaces_that_swap_sizes_move_nothing() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    let subsurfaces = Arc::new(OnceLock::new());
    let made = subsurfaces.clone();
    shown.fixture.run_at_once(&shown.client, move |state, qh| {
        state.follow_size = false;
        let new = |width| {
            let (surface, _) = state.subsurface_in(qh, state.surface(), (0, 0));
            state.paint_on(qh, &surface, (width, 10), |_, _| BLUE);
            surface
        };
        assert!(made.set([new(300), new(10)]).is_ok());
        state.commit();
    });
    shown.fixture.wait("the wide subsurface", || shown.size() == (300.0, 100.0));
    shown.fixture.settle();
    let moved = shown.moved();
    // 80000 bytes of the window, 12000 and 400.
    shown.fixture.compositor.set_shm_memory_limit(100_000);
    let widths = Rc::new(RefCell::new(Vec::new()));
    let tell = widths.clone();
    *shown.told.borrow_mut() = Box::new(move |toplevel| tell.borrow_mut().push(toplevel.width));
    shown.fixture.run_at_once(&shown.client, move |state, qh| {
        let [first, second] = subsurfaces.get().unwrap();
        state.paint_on(qh, first, (10, 10), |_, _| BLUE);
        state.paint_on(qh, second, (300, 10), |_, _| BLUE);
        state.commit();
    });
    shown.fixture.wait("the swap", || !widths.borrow().is_empty());
    shown.fixture.settle();
    assert!(shown.item.get_resizing());
    assert!(widths.borrow().iter().all(|width| *width == 300.0), "widths: {:?}", widths.borrow());
    assert_eq!((shown.size(), shown.moved()), ((300.0, 100.0), moved));
}

/// The window would have the last size with a subsurface there is no room for: it has not got there.
pub fn refused_subsurface_is_not_the_last_size() {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.client.run(|state, _| state.follow_size = false);
    shown.fixture.settle();
    // 80000 bytes of the window. The 12000 below fit by themselves.
    shown.fixture.compositor.set_shm_memory_limit(90_000);
    let widths = Rc::new(RefCell::new(Vec::new()));
    let tell = widths.clone();
    *shown.told.borrow_mut() = Box::new(move |toplevel| tell.borrow_mut().push(toplevel.width));
    shown.drag(-100.0, 0.0);
    shown.release();
    shown.fixture.settle();
    shown.fixture.run_at_once(&shown.client, |state, qh| {
        let (surface, _) = state.subsurface_in(qh, state.surface(), (0, 0));
        state.paint_on(qh, &surface, (300, 10), |_, _| BLUE);
        state.commit();
    });
    shown.wait_for_the_end();
    assert!(widths.borrow().iter().all(|width| *width == 200.0), "widths: {:?}", widths.borrow());
    assert_eq!((shown.size(), shown.moved()), ((200.0, 100.0), (0.0, 0.0)));
}

/// How long a client has for the last size, or for its next answer, in the compositor.
const SETTLE_TIME: Duration = Duration::from_millis(500);

/// The button is up after the window was dragged to these widths, half as high, by its top left
/// corner. The client has the configures, one more than widths, and has answered none.
fn late_after(widths: &[i32]) -> Shown {
    let shown = Shown::resized_by(ResizeEdge::TopLeft);
    shown.fixture.settle();
    shown.fixture.run_at_once(&shown.client, |state, _| state.ignore_configures = true);
    for width in widths {
        shown.drag((200 - width) as f32, (100 - width / 2) as f32);
    }
    shown.release();
    shown.fixture.settle();
    shown
}

impl Shown {
    /// The client draws in the size of the oldest configure it has not answered, which is this.
    /// Returns `false` if the machine stood still for so long that the compositor may have given
    /// up on the resize, and nothing can be told from what it does.
    fn answer(&self, width: i32) -> bool {
        let before = Instant::now();
        self.client.run(|state, qh| state.answer_next(qh));
        self.fixture.wait("the size of the answer", || self.size() == (width as f32, (width / 2) as f32));
        self.fixture.settle();
        self.in_time_since(before)
    }

    /// The same for an answer that draws nothing, with time for the compositor to end the resize.
    fn acknowledge(&self) -> bool {
        let before = Instant::now();
        self.client.run(|state, _| {
            state.acknowledge_next();
        });
        self.fixture.settle_for_ticks();
        self.in_time_since(before)
    }

    /// Notes when the client began to answer, and returns whether the time it had is not over yet.
    fn in_time_since(&self, answered: Instant) -> bool {
        self.put_off.replace(answered).elapsed() < SETTLE_TIME
    }

    /// Whether the time the client has since its last answer, or the release, is not over yet.
    fn in_time(&self) -> bool {
        self.put_off.get().elapsed() < SETTLE_TIME
    }

    /// Asserts that the item has moved by what its size differs from the first one.
    fn assert_corner_is_still(&self) {
        let (width, height) = self.size();
        assert_eq!(self.moved(), (200.0 - width, 100.0 - height), "moved at {width} by {height}");
    }

    fn is_over(&self) -> bool {
        self.item.get_resize_edges() == 0
    }
}

/// Runs a test of the time a client has until the machine has kept up all the way through it.
fn while_in_time(test: impl Fn() -> bool) {
    assert!((0..20).any(|_| test()), "the machine never kept up");
}

/// The client answers one configure after the other. It passes the last size early on, and goes on
/// for longer than it would have for a single answer.
pub fn late_client_with_the_last_size_twice() {
    while_in_time(|| {
        let widths = [220, 260, 300, 280, 260, 240, 220];
        let shown = late_after(&widths);
        let released = Instant::now();
        let (last, others) = widths.split_last().unwrap();
        for width in others {
            if !shown.answer(*width) {
                return false;
            }
            shown.assert_corner_is_still();
            assert!(!shown.is_over(), "over at {width} with other sizes left");
            run_event_loop_for(Duration::from_millis(100));
        }
        assert!(released.elapsed() > SETTLE_TIME);
        // The one after it has the same size and only says that the resize is over.
        if !shown.answer(*last) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (-20.0, -10.0)));
        true
    });
}

/// The same with a size that comes only once: each answer gives the client more time.
pub fn late_client_with_a_new_last_size() {
    while_in_time(|| {
        let widths = [220, 240, 260, 280, 300, 320, 340];
        let shown = late_after(&widths);
        let released = Instant::now();
        for width in widths {
            run_event_loop_for(Duration::from_millis(80));
            if !shown.answer(width) {
                return false;
            }
            shown.assert_corner_is_still();
        }
        assert!(released.elapsed() > SETTLE_TIME);
        if !shown.answer(340) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((340.0, 170.0), (-140.0, -70.0)));
        true
    });
}

/// A client that goes on answering but never gets to the last configure is not waited for forever.
pub fn late_client_that_never_gets_there() {
    while_in_time(|| {
        let widths: Vec<i32> = (0..100).map(|step| 220 + 2 * step).collect();
        let shown = late_after(&widths);
        let released = Instant::now();
        let mut answers = widths.iter();
        while !shown.is_over() {
            assert!(released.elapsed() < Duration::from_secs(10), "the resize is still not over");
            if !shown.answer(*answers.next().expect("more answers than time")) {
                return false;
            }
            // The client, which does not read during the drag, is sent only some 70 of the sizes
            // one by one, and must not get through them before the time is up.
            run_event_loop_for(Duration::from_millis(100));
        }
        // Over because of a pause, not because of the limit.
        if !shown.in_time() {
            return false;
        }
        let took = released.elapsed();
        assert!(took > Duration::from_millis(4500), "over after {took:?}");
        // From now on the size is the client's own doing.
        let moved = shown.moved();
        shown.answer(*answers.next().expect("more answers than time"));
        assert_eq!(shown.moved(), moved);
        true
    });
}

/// A client that answers nothing at all gets no more time than before.
pub fn late_client_that_answers_nothing() {
    let shown = late_after(&[220, 240]);
    let waiting = Instant::now();
    shown.fixture.wait("the end of the resize", || shown.is_over());
    // Some of the time went by in late_after(), however much that was.
    let (took, waited) = (shown.put_off.get().elapsed(), waiting.elapsed());
    assert!(took > SETTLE_TIME && waited < SETTLE_TIME * 4, "over after {took:?}");
    assert_eq!((shown.size(), shown.moved()), ((200.0, 100.0), (0.0, 0.0)));
    // Whether these are in time does not matter anymore.
    for width in [220, 240] {
        shown.answer(width);
    }
    assert_eq!(shown.moved(), (0.0, 0.0));
}

/// The client has the last size already and draws nothing new for the last configure.
pub fn late_client_that_only_acknowledges_the_last() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 220]);
        if !shown.answer(220) {
            return false;
        }
        if !shown.acknowledge() {
            return false;
        }
        assert!(!shown.is_over());
        if !shown.acknowledge() {
            return false;
        }
        assert!(shown.is_over());
        assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (-20.0, -10.0)));
        true
    });
}

/// The UI asks for another size while the client is behind. The item follows what is left of the
/// resize, but not that size.
pub fn late_client_that_is_asked_for_another_size() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        shown.fixture.compositor.resize(shown.id, 400.0, 200.0);
        for width in [220, 260, 240] {
            if !shown.answer(width) {
                return false;
            }
            shown.assert_corner_is_still();
        }
        if !shown.answer(240) {
            return false;
        }
        if !shown.answer(400) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((400.0, 200.0), (-40.0, -20.0)));
        true
    });
}

/// The same with a client that goes for that size at once, and never draws in the last one.
pub fn late_client_that_skips_to_another_size() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        shown.fixture.compositor.resize(shown.id, 400.0, 200.0);
        if !shown.answer(220) {
            return false;
        }
        shown.client.run(|state, qh| {
            while state.ignored.len() > 1 {
                state.ignored.pop_front();
            }
            state.answer_next(qh);
        });
        shown.fixture.wait("the other size", || shown.size() == (400.0, 200.0));
        if !shown.in_time() {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((400.0, 200.0), (-20.0, -10.0)));
        true
    });
}

/// The same when the UI leaves the size to the client.
pub fn late_client_that_may_choose_its_size() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        shown.fixture.compositor.resize(shown.id, 0.0, 0.0);
        if !shown.answer(220) {
            return false;
        }
        shown.client.run(|state, qh| {
            while !state.ignored.is_empty() {
                state.acknowledge_next();
            }
            state.paint(qh, 400, 200, BLUE);
        });
        shown.fixture.wait("the size of the client", || shown.size() == (400.0, 200.0));
        if !shown.in_time() {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((400.0, 200.0), (-20.0, -10.0)));
        true
    });
}

/// The client asks to be maximized while it still has sizes of the resize to draw in.
pub fn late_client_that_is_maximized() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        if !shown.answer(220) {
            return false;
        }
        let maximized = Rc::new(Cell::new(false));
        let tell = maximized.clone();
        *shown.told.borrow_mut() = Box::new(move |toplevel| tell.set(toplevel.maximized));
        shown.client.run(|state, _| state.toplevel().set_maximized());
        shown.fixture.wait("the request", || maximized.get());
        shown.fixture.compositor.resize(shown.id, 800.0, 400.0);
        for width in [260, 240, 240] {
            if !shown.answer(width) {
                return false;
            }
            shown.assert_corner_is_still();
        }
        if !shown.answer(800) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((800.0, 400.0), (-40.0, -20.0)));
        true
    });
}

/// It asks before the button is up, so what says that the resize is over goes out with the size
/// the UI answers with. The last size of the resize was sent before.
pub fn late_client_that_is_maximized_before_the_release() {
    while_in_time(|| {
        let shown = Shown::resized_by(ResizeEdge::TopLeft);
        shown.fixture.settle();
        shown.fixture.run_at_once(&shown.client, |state, _| state.ignore_configures = true);
        shown.drag(-20.0, -10.0);
        let maximized = Rc::new(Cell::new(false));
        let tell = maximized.clone();
        // The answer has to come before the next frame, which would send what waits for it.
        let compositor = shown.fixture.compositor.clone();
        let id = shown.id;
        *shown.told.borrow_mut() = Box::new(move |toplevel| {
            if toplevel.maximized && !tell.replace(true) {
                compositor.pointer_button(BTN_LEFT, false);
                compositor.resize(id, 800.0, 400.0);
            }
        });
        // The button goes up after this.
        shown.put_off.set(Instant::now());
        shown.client.run(|state, _| state.toplevel().set_maximized());
        shown.fixture.wait("the request", || maximized.get());
        shown.when_told(0.0, || ());
        shown.fixture.settle();
        if !shown.answer(220) {
            return false;
        }
        shown.assert_corner_is_still();
        if !shown.answer(800) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((800.0, 400.0), (-20.0, -10.0)));
        true
    });
}

/// The client hides the window. What it draws when it is back has nothing to do with the resize.
pub fn late_client_that_hides() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        if !shown.answer(220) {
            return false;
        }
        shown.client.run(|state, _| {
            state.surface().attach(None, 0, 0);
            state.commit();
        });
        shown.fixture.settle();
        // The edges it comes back with.
        let edges = Rc::new(Cell::new(None));
        let tell = edges.clone();
        *shown.told.borrow_mut() = Box::new(move |toplevel| tell.set(tell.get().or(Some(toplevel.resize_edges))));
        shown.client.run(|state, _| {
            state.ignored.clear();
            state.ignore_configures = false;
            state.commit();
        });
        shown.fixture.wait("the window to be back", || edges.get().is_some());
        if !shown.in_time() {
            return false;
        }
        assert_eq!(edges.get(), Some(0));
        shown.client.run(|state, qh| state.paint(qh, 300, 150, BLUE));
        shown.fixture.wait("the new size", || shown.size() == (300.0, 150.0));
        shown.fixture.settle();
        assert_eq!(shown.moved(), (-20.0, -10.0));
        true
    });
}

/// The next resize begins before the client is done with this one, whose time does not end it.
pub fn late_client_that_is_resized_again() {
    while_in_time(|| {
        let shown = late_after(&[220, 260, 240]);
        if !shown.answer(220) {
            return false;
        }
        shown.fixture.compositor.pointer_motion(shown.id, 5.0, 5.0);
        shown.fixture.compositor.pointer_button(BTN_LEFT, true);
        shown.fixture.settle();
        shown.client.run(|state, _| state.start_resize(ResizeEdge::TopLeft));
        shown.fixture.wait("the next resize", || shown.item.get_resizing());
        // The first one was still going on.
        if !shown.in_time() {
            return false;
        }
        // From the 220 it has now.
        shown.drag(-60.0, -30.0);
        run_event_loop_for(SETTLE_TIME + Duration::from_millis(100));
        assert!(!shown.is_over());
        shown.release();
        shown.fixture.settle();
        for width in [260, 240, 240] {
            if !shown.answer(width) {
                return false;
            }
            shown.assert_corner_is_still();
            assert!(!shown.is_over(), "over at {width} with other sizes left");
        }
        if !shown.answer(280) {
            return false;
        }
        shown.wait_for_the_end();
        assert_eq!((shown.size(), shown.moved()), ((280.0, 140.0), (-80.0, -40.0)));
        true
    });
}

/// The commits of the client wait for a frame each (fifo-v1), but it has acknowledged all of the
/// configures by the time the first one is applied.
pub fn late_client_whose_commits_wait() {
    let shown = late_after(&[220, 260, 240, 220]);
    let told = Rc::new(RefCell::new(Vec::new()));
    let tell = told.clone();
    *shown.told.borrow_mut() = Box::new(move |toplevel| {
        let new = (toplevel.width, toplevel.resize_edges != 0);
        if tell.borrow().last() != Some(&new) {
            tell.borrow_mut().push(new);
        }
    });
    shown.fixture.run_at_once(&shown.client, |state, qh| {
        let fifo = state.bind_again::<WpFifoManagerV1>(qh, 1).get_fifo(state.surface(), qh, ());
        while !state.ignored.is_empty() {
            fifo.wait_barrier();
            fifo.set_barrier();
            state.answer_next(qh);
        }
    });
    shown.wait_for_the_end();
    assert_eq!(*told.borrow(), [(220.0, true), (260.0, true), (240.0, true), (220.0, true), (220.0, false)]);
    assert_eq!((shown.size(), shown.moved()), ((220.0, 110.0), (-20.0, -10.0)));
}
