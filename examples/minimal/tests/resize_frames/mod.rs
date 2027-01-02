//! Tests of what each frame shows of a window that is resized by its client, or whose commits take
//! turns (fifo-v1). They need a window
//! that renders as far as [`Compositor::bind`] can tell: [`Window::draw_contents`] of Slint, which
//! runs the `changed` callbacks first, and the rendering notifier in it, as Slint's renderers have
//! it. What a frame shows is read where they would draw it.
//!
//! [`Window::draw_contents`]: WindowInner::draw_contents

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use i_slint_core::api::{RenderingNotifier, SetRenderingNotifierError};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{ClippedImage, ImageItem};
use i_slint_core::platform::EventLoopProxy;
use i_slint_core::renderer::{Renderer, RendererSealed};
use i_slint_core::window::WindowInner;
use i_slint_core::{InternalToken, SlintContextWeak};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, GraphicsAPI, LogicalPosition, Model, PhysicalSize, PlatformError, RenderingState};
use slint_wayland_compositor::Compositor;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::{bound_window, move_to, run_event_loop_for, wait, Client, Grab, Shared, TestWindow};
use super::{WaylandCompositor, HEIGHT, ITEM, PATIENCE, WIDTH};

/// Where the button goes down in the window of the client.
const PLACE: (f32, f32) = (5.0, 5.0);

thread_local! {
    /// The next window is a [`RenderingWindow`], which goes here.
    static WANTED: Cell<bool> = const { Cell::new(false) };
    static MADE: RefCell<Option<Rc<RenderingWindow>>> = const { RefCell::new(None) };
}

/// Slint's testing backend, whose windows never call a rendering notifier, with windows that do for
/// the tests here.
pub struct Backend(TestingBackend);

impl Backend {
    pub fn new() -> Self {
        Self(TestingBackend::new(TestingBackendOptions { mock_time: false, threading: true }))
    }
}

impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        if !WANTED.take() {
            return self.0.create_window_adapter();
        }
        let window = Rc::new_cyclic(|weak: &Weak<RenderingWindow>| RenderingWindow {
            window: slint::Window::new(weak.clone()),
            this: weak.clone(),
            notifier: RefCell::new(None),
        });
        MADE.set(Some(window.clone()));
        Ok(window)
    }

    fn bind_context(&self, context: SlintContextWeak, token: InternalToken) {
        self.0.bind_context(context, token);
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        self.0.run_event_loop()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        self.0.new_event_loop_proxy()
    }

    fn duration_since_start(&self) -> Duration {
        self.0.duration_since_start()
    }
}

/// Like [`bound_window`], for a window that renders only when it is told to.
pub fn rendering_window(compositor: &Compositor) -> (TestWindow, Rc<RenderingWindow>) {
    WANTED.set(true);
    let ui = bound_window(compositor);
    (ui, MADE.take().expect("a window that renders"))
}

/// The same for any component, which is not bound to a compositor yet.
pub fn rendering<C: ComponentHandle>(make: impl FnOnce() -> Result<C, PlatformError>) -> (C, Rc<RenderingWindow>) {
    WANTED.set(true);
    let ui = make().unwrap();
    // Slint makes the window adapter when it is first asked for.
    ui.window();
    (ui, MADE.take().expect("a window that renders"))
}

/// Where the picture of the client is in the window.
#[derive(Debug, PartialEq)]
pub struct Shown {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

pub struct RenderingWindow {
    window: slint::Window,
    this: Weak<Self>,
    notifier: RefCell<Option<Box<dyn RenderingNotifier>>>,
}

impl RenderingWindow {
    /// Renders a frame, which draws nothing, and tells what it would have shown.
    fn frame(&self) -> Shown {
        self.render().expect("the picture of the client")
    }

    /// The same for a frame that may show nothing.
    pub fn render(&self) -> Option<Shown> {
        let window = WindowInner::from_pub(&self.window);
        let notify = |state| {
            let api = GraphicsAPI::NativeOpenGL { get_proc_address: &|_| std::ptr::null() };
            self.notifier.borrow_mut().as_mut().expect("a bound compositor").notify(state, &api);
        };
        let shown = window.draw_contents(|_, _| {
            notify(RenderingState::BeforeRendering);
            let shown = picture_in(&ItemRc::new_root(window.component()));
            notify(RenderingState::AfterRendering);
            shown
        });
        shown.flatten()
    }
}

/// The first picture among an item and what is in it.
fn picture_in(item: &ItemRc) -> Option<Shown> {
    if item.downcast::<ImageItem>().is_some() || item.downcast::<ClippedImage>().is_some() {
        let geometry = item.geometry();
        let origin = item.map_to_window(geometry.origin);
        let (right, bottom) = (origin.x + geometry.width(), origin.y + geometry.height());
        return Some(Shown { left: origin.x, top: origin.y, right, bottom });
    }
    std::iter::successors(item.first_child(), ItemRc::next_sibling).find_map(|child| picture_in(&child))
}

impl WindowAdapter for RenderingWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(1000, 600)
    }

    fn renderer(&self) -> &dyn Renderer {
        self
    }
}

impl RendererSealed for RenderingWindow {
    fn set_rendering_notifier(&self, notifier: Box<dyn RenderingNotifier>) -> Result<(), SetRenderingNotifierError> {
        self.notifier.replace(Some(notifier));
        Ok(())
    }

    fn set_window_adapter(&self, _: &Rc<dyn WindowAdapter>) {}

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.this.upgrade().map(|window| window as _)
    }

    fn supports_transformations(&self) -> bool {
        true
    }
}

/// A client whose window is being resized with the mouse.
struct Resized {
    client: std::sync::Arc<Shared>,
    ui: TestWindow,
    window: Rc<RenderingWindow>,
    _compositor: Compositor,
}

impl Resized {
    fn by(edge: ResizeEdge) -> Self {
        let compositor = Compositor::new().unwrap();
        let client = Client::start(&compositor);
        WANTED.set(true);
        let ui = bound_window(&compositor);
        let window = MADE.take().expect("a window that renders");
        *client.grab.lock().unwrap() = Some(Grab::Resize(edge));
        let resized = Self { client, ui, window, _compositor: compositor };
        resized.drag(0.0, 0.0);
        resized.button(true);
        wait("the resize", || resized.toplevel(|toplevel| toplevel.resizing));
        assert_eq!(resized.window.frame(), shown_with(ITEM.0, ITEM.1, WIDTH as f32, HEIGHT as f32));
        resized
    }

    fn toplevel(&self, is: impl Fn(&slint_wayland_compositor::ui::WaylandToplevel) -> bool) -> bool {
        self.ui.global::<WaylandCompositor>().get_toplevels().iter().any(|toplevel| is(&toplevel))
    }

    fn drag(&self, x: f32, y: f32) {
        move_to(&self.ui, (ITEM.0 + PLACE.0 + x, ITEM.1 + PLACE.1 + y));
    }

    fn button(&self, down: bool) {
        let position = LogicalPosition::new(ITEM.0 + PLACE.0, ITEM.1 + PLACE.1);
        let button = PointerEventButton::Left;
        self.ui.window().dispatch_event(if down {
            WindowEvent::PointerPressed { position, button }
        } else {
            WindowEvent::PointerReleased { position, button }
        });
    }

    /// Waits until the client has committed this size, without the event loop, in which the
    /// compositor would read it: the next frame begins before it does.
    fn wait_for_commit(&self, width: f32, height: f32) {
        let deadline = Instant::now() + PATIENCE;
        while *self.client.committed.lock().unwrap() != (width as i32, height as i32) {
            assert!(Instant::now() < deadline, "timed out waiting for the client to draw");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for_size(&self, width: f32, height: f32) {
        wait("the new size", || self.toplevel(|toplevel| (toplevel.width, toplevel.height) == (width, height)));
    }
}

fn shown_with(left: f32, top: f32, width: f32, height: f32) -> Shown {
    Shown { left, top, right: left + width, bottom: top + height }
}

/// A size that arrives after the `changed` callbacks of a frame have run must not be in that frame,
/// or the item is larger there and has not moved yet.
pub fn opposite_corner_stays_in_every_frame() {
    let resized = Resized::by(ResizeEdge::TopLeft);
    let (right, bottom) = (ITEM.0 + WIDTH as f32, ITEM.1 + HEIGHT as f32);
    let steps = [(-20.0, -10.0), (-50.0, -30.0), (-10.0, -40.0), (30.0, 20.0), (-14.0, -8.0)];
    for (step, (x, y)) in steps.into_iter().enumerate() {
        let (width, height) = (WIDTH as f32 - x, HEIGHT as f32 - y);
        resized.drag(x, y);
        if step == steps.len() - 1 {
            // The client draws in the last size when the button is up.
            resized.button(false);
        }
        resized.wait_for_commit(width, height);
        let shown = resized.window.frame();
        assert_eq!((shown.right, shown.bottom), (right, bottom), "in the frame after step {step}");
        resized.wait_for_size(width, height);
        assert_eq!(resized.window.frame(), shown_with(right - width, bottom - height, width, height));
    }
    wait("the end of the resize", || resized.toplevel(|toplevel| toplevel.resize_edges == 0));
    assert_eq!(resized.window.frame(), shown_with(ITEM.0 - 14.0, ITEM.1 - 8.0, 214.0, 108.0));
}

/// The same when only one of the two directions has an edge that moves the item.
pub fn opposite_edge_stays_in_every_frame() {
    let (right, bottom) = (ITEM.0 + WIDTH as f32, ITEM.1 + HEIGHT as f32);
    for edges in [ResizeEdge::Top, ResizeEdge::Left] {
        let resized = Resized::by(edges);
        for step in 1..=3 {
            let by = 10.0 * step as f32;
            let (x, y) = if edges == ResizeEdge::Top { (0.0, by) } else { (by, 0.0) };
            resized.drag(-x, -y);
            resized.wait_for_commit(WIDTH as f32 + x, HEIGHT as f32 + y);
            let shown = resized.window.frame();
            assert_eq!((shown.right, shown.bottom), (right, bottom), "{edges:?}, in the frame after step {step}");
            resized.wait_for_size(WIDTH as f32 + x, HEIGHT as f32 + y);
            assert_eq!(resized.window.frame(), shown_with(ITEM.0 - x, ITEM.1 - y, WIDTH as f32 + x, HEIGHT as f32 + y));
        }
    }
}

/// Nothing has to move for the other edges: what the client has drawn is in the frame that begins,
/// also if the event loop did not get to read it.
pub fn other_edges_show_the_size_at_once() {
    let resized = Resized::by(ResizeEdge::BottomRight);
    resized.drag(20.0, 10.0);
    resized.wait_for_commit(220.0, 110.0);
    assert_eq!(resized.window.frame(), shown_with(ITEM.0, ITEM.1, 220.0, 110.0));
}

/// An event handler that was set after `bind()` is also called while a frame is rendered. When it
/// binds the window again, the notifier that runs must not be replaced: FemtoVG has it borrowed,
/// as [`RenderingWindow`] has.
pub fn bound_again_while_a_frame_is_rendered() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    WANTED.set(true);
    let ui = bound_window(&compositor);
    let window = MADE.take().expect("a window that renders");
    let rendering = Rc::new(Cell::new(false));
    let bound = Rc::new(Cell::new(false));
    let (again, weak) = (compositor.clone(), ui.as_weak());
    let (is_rendering, is_bound) = (rendering.clone(), bound.clone());
    compositor.set_event_handler(move |_| {
        if is_rendering.get() && !is_bound.replace(true) {
            again.bind(&weak.unwrap());
        }
    });
    *client.size.lock().unwrap() = Some((300, 150));
    // The frame reads what the client has sent, not the event loop.
    let deadline = Instant::now() + PATIENCE;
    rendering.set(true);
    let mut shown = None;
    while !bound.get() {
        assert!(Instant::now() < deadline, "timed out waiting for an event in a frame");
        std::thread::sleep(Duration::from_millis(1));
        shown = window.render();
    }
    // The items of the new rows are made for the next frame.
    assert_eq!(shown, None);
    let widths = || ui.global::<WaylandCompositor>().get_toplevels().iter().map(|t| t.width).collect::<Vec<_>>();
    assert_eq!(widths(), [300.0]);
    // The window goes on to be followed: first by the notifier from before, then by the new one.
    for width in [310, 320] {
        *client.size.lock().unwrap() = Some((width, 150));
        while widths() != [width as f32] {
            assert!(Instant::now() < deadline, "timed out waiting for the width {width}");
            std::thread::sleep(Duration::from_millis(1));
            window.render();
        }
        run_event_loop_for(Duration::ZERO);
    }
    assert_eq!(window.frame(), shown_with(ITEM.0, ITEM.1, 320.0, 150.0));
}

/// The client asks to be resized after the last motion: the window gets the size all the same.
pub fn motion_before_the_request_counts() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    *client.grab.lock().unwrap() = Some(Grab::Resize(ResizeEdge::BottomRight));
    let at = |x: f32, y: f32| LogicalPosition::new(ITEM.0 + PLACE.0 + x, ITEM.1 + PLACE.1 + y);
    let button = PointerEventButton::Left;
    move_to(&ui, (ITEM.0 + PLACE.0, ITEM.1 + PLACE.1));
    // The compositor reads the request in the event loop, which has not run by the second motion.
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(0.0, 0.0), button });
    move_to(&ui, (ITEM.0 + PLACE.0 + 20.0, ITEM.1 + PLACE.1 + 10.0));
    let toplevels = || ui.global::<WaylandCompositor>().get_toplevels();
    let (width, height) = (WIDTH as f32 + 20.0, HEIGHT as f32 + 10.0);
    // With the button still down: Slint follows its release with one more motion.
    wait("the new size", || toplevels().iter().any(|toplevel| (toplevel.width, toplevel.height) == (width, height)));
    assert!(toplevels().iter().all(|toplevel| toplevel.resizing));
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(20.0, 10.0), button });
    wait("the end of the resize", || toplevels().iter().all(|toplevel| toplevel.resize_edges == 0));
    assert!(toplevels().iter().all(|toplevel| (toplevel.width, toplevel.height) == (width, height)));
}

/// Sizes that tell the commits of a client from each other.
fn sizes(count: i32) -> Vec<(i32, i32)> {
    (1..=count).map(|step| (WIDTH + step, HEIGHT)).collect()
}

/// A compositor in a window that renders, with a client that has one.
fn rendered() -> (Compositor, std::sync::Arc<Shared>, TestWindow, Rc<RenderingWindow>) {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    WANTED.set(true);
    let ui = bound_window(&compositor);
    let window = MADE.take().expect("a window that renders");
    // From now on frames are what the compositor goes by.
    window.frame();
    (compositor, client, ui, window)
}

/// Presenting a frame can take longer than the compositor waits for one, and Slint runs its timers
/// before it renders the next. The commit that is to be in that must not be replaced there.
pub fn queued_commits_survive_slow_frames() {
    let (_compositor, client, _ui, window) = rendered();
    let mut queued = sizes(10);
    *client.queue.lock().unwrap() = queued.clone();
    // What the first frame shows if the client is slower.
    queued.insert(0, (WIDTH, HEIGHT));
    let mut shown = vec![(WIDTH, HEIGHT)];
    let deadline = Instant::now() + PATIENCE;
    while shown.last() != queued.last() {
        assert!(Instant::now() < deadline, "only {shown:?} were shown");
        let frame = window.frame();
        let size = ((frame.right - frame.left) as i32, (frame.bottom - frame.top) as i32);
        if shown.last() != Some(&size) {
            shown.push(size);
        }
        // As long as it takes to present the frame, nothing else runs.
        std::thread::sleep(Duration::from_millis(120));
        // What is due by now does, once, as in Slint's event loops before they render. That of the
        // testing backend looks at the timers again before it quits: on a busy machine the time for
        // another tick can have passed by then, and the compositor rightly waits no longer.
        slint::platform::update_timers_and_animations();
    }
    assert_eq!(shown, queued);
}

/// The end of a resize takes ticks of the timer. They come late if every frame is slow, and must not
/// be left out for that.
pub fn resize_ends_during_slow_frames() {
    let resized = Resized::by(ResizeEdge::BottomRight);
    resized.drag(20.0, 10.0);
    resized.button(false);
    let mut frames = 0;
    while resized.toplevel(|toplevel| toplevel.resize_edges != 0) {
        assert!(frames < 40, "the resize goes on after {frames} frames");
        frames += 1;
        resized.window.frame();
        std::thread::sleep(Duration::from_millis(120));
        run_event_loop_for(Duration::ZERO);
    }
}

/// The compositor stops waiting for frames if there are none, also when the event loop is always
/// late.
pub fn queued_commits_go_on_without_frames() {
    let (_compositor, client, ui, _window) = rendered();
    *client.queue.lock().unwrap() = sizes(5);
    let started = Instant::now();
    wait("the last commit", || {
        std::thread::sleep(Duration::from_millis(120));
        ui.global::<WaylandCompositor>().get_toplevels().row_data(0).unwrap().width as i32 == WIDTH + 5
    });
    // Each takes two turns of about 125 ms at the most, and there is room for a slow machine.
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}
