//! What waits for the parent of a synchronized subsurface when that becomes desynchronized, which
//! ends the wait. smithay 0.7.0 leaves it waiting until the subsurface commits again. Nobody
//! commits anything after `set_desync` here, unless the test says so.

use std::sync::atomic::Ordering;

use wayland_client::QueueHandle;

use crate::client::State;
use crate::hostile_devices::ALLOCATED;
use crate::uncommitted::{Sub, Window};
use crate::*;

impl Window {
    /// Has the client do something, and returns the window once the compositor has handled that.
    #[track_caller]
    fn after(&self, change: impl FnOnce(&State, &QueueHandle<State>, &Sub, &Sub) + Send + 'static) -> Toplevel {
        let (outer, inner) = (self.outer.clone(), self.inner.clone());
        // A title counts without a commit, which `State::set_title()` would make.
        self.client.run(move |state, qh| {
            change(state, qh, &outer, &inner);
            state.toplevel().set_title("changed".into());
        });
        let toplevel = self.fixture.wait_for_toplevel("changed", |_| true);
        self.client.run(|state, _| state.toplevel().set_title("one".into()));
        self.fixture.wait_for_toplevel("one", |_| true);
        toplevel
    }
}

/// The widths of the outer and the inner subsurface.
fn widths(toplevel: &Toplevel) -> (f32, f32) {
    (toplevel.views[1].width, toplevel.views[2].width)
}

/// Checks the pixels of the outer subsurface, which are 40 by 30.
#[track_caller]
fn assert_outer_shows(toplevel: &Toplevel, number: u32) {
    let pixels = toplevel.views[1].image.to_rgba8_premultiplied().expect("an image with pixels");
    assert_eq!((pixels.width(), pixels.height()), (40, 30));
    let shown: Vec<u32> = pixels.as_slice().iter().map(|p| u32::from_be_bytes([p.a, p.r, p.g, p.b])).collect();
    let expected: Vec<u32> = (0..40 * 30).map(|i| drawing(number)(i % 40, i / 40)).collect();
    assert!(shown == expected, "not drawing {number}, begins with {:#x}", shown[0]);
}

pub fn content_that_waited_is_shown() {
    let window = Window::new();
    let toplevel = window.after(|state, qh, outer, _| {
        state.attach_pixels(qh, &outer.surface, (40, 30), drawing(2), (0, 0));
        outer.surface.commit();
    });
    assert_outer_shows(&toplevel, 1);
    assert_outer_shows(&window.after(|_, _, outer, _| outer.role.set_desync()), 2);

    // The last of several, and once more after it was synchronized again.
    let toplevel = window.after(|state, qh, outer, _| {
        outer.role.set_sync();
        for number in [3, 4] {
            state.attach_pixels(qh, &outer.surface, (40, 30), drawing(number), (0, 0));
            outer.surface.commit();
        }
        outer.role.set_desync();
    });
    assert_outer_shows(&toplevel, 4);
}

pub fn what_was_not_committed_is_kept() {
    let window = Window::new();
    let toplevel = window.after(|state, qh, outer, _| {
        state.attach_pixels(qh, &outer.surface, (40, 30), drawing(2), (0, 0));
        outer.set_width(50);
        outer.surface.commit();
        state.attach_pixels(qh, &outer.surface, (40, 30), drawing(3), (0, 0));
        outer.set_width(60);
        outer.role.set_position(20, 21);
        outer.role.set_desync();
    });
    assert_outer_shows(&toplevel, 2);
    assert_eq!(widths(&toplevel), (50.0, 40.0));
    // This is up to the parent, which has not committed.
    assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (5.0, 6.0));

    let toplevel = window.after(|state, _, _, _| state.commit());
    assert_outer_shows(&toplevel, 2);
    assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (20.0, 21.0));

    let toplevel = window.after(|_, _, outer, _| outer.surface.commit());
    assert_outer_shows(&toplevel, 3);
    assert_eq!(widths(&toplevel), (60.0, 40.0));
}

pub fn waits_for_a_synchronized_one_above_it() {
    let window = Window::new();
    let toplevel = window.after(|_, _, _, inner| {
        inner.set_width(50);
        inner.surface.commit();
        inner.set_width(60);
        inner.role.set_desync();
    });
    assert_eq!(widths(&toplevel), (40.0, 40.0));
    // Nothing waits in the outer one, whose state is not touched.
    let toplevel = window.after(|_, _, outer, _| {
        outer.set_width(70);
        outer.role.set_desync();
    });
    assert_eq!(widths(&toplevel), (40.0, 50.0));
    let toplevel = window.after(|_, _, outer, inner| {
        outer.surface.commit();
        inner.surface.commit();
    });
    assert_eq!(widths(&toplevel), (70.0, 60.0));
}

pub fn applies_what_waited_below() {
    let window = Window::new();
    let toplevel = window.after(|_, _, outer, inner| {
        inner.role.set_desync();
        // This goes along with the commit of the outer one.
        inner.set_width(50);
        inner.surface.commit();
        outer.set_width(60);
        outer.surface.commit();
        // This does not.
        inner.set_width(70);
        inner.surface.commit();
        inner.set_width(80);
    });
    assert_eq!(widths(&toplevel), (40.0, 40.0));
    assert_eq!(widths(&window.after(|_, _, outer, _| outer.role.set_desync())), (60.0, 70.0));
    assert_eq!(widths(&window.after(|_, _, _, inner| inner.surface.commit())), (60.0, 80.0));
}

pub fn synchronized_one_below_waits_for_its_parent() {
    let window = Window::new();
    let toplevel = window.after(|_, _, outer, inner| {
        inner.set_width(50);
        inner.surface.commit();
        outer.set_width(60);
        outer.surface.commit();
        // The outer one has not committed since.
        inner.set_width(70);
        inner.surface.commit();
        inner.set_width(80);
        outer.role.set_desync();
    });
    assert_eq!(widths(&toplevel), (60.0, 50.0));
    // It is still synchronized.
    let toplevel = window.after(|state, _, _, inner| {
        inner.surface.commit();
        state.commit();
    });
    assert_eq!(widths(&toplevel), (60.0, 50.0));
    assert_eq!(widths(&window.after(|_, _, outer, _| outer.surface.commit())), (60.0, 80.0));
}

pub fn position_of_one_below_goes_with_its_parent() {
    // Relative to the outer one, which stays at 5, 6.
    let place = |toplevel: &Toplevel| (toplevel.views[2].x - 5.0, toplevel.views[2].y - 6.0);
    for desynchronized in [false, true] {
        let window = Window::new();
        let toplevel = window.after(move |_, _, outer, inner| {
            if desynchronized {
                inner.role.set_desync();
            }
            inner.role.set_position(10, 11);
            outer.surface.commit();
            inner.role.set_position(20, 21);
            outer.role.set_desync();
        });
        assert_eq!(place(&toplevel), (10.0, 11.0), "desynchronized: {desynchronized}");
        // Its own commit says nothing about where it is.
        let toplevel = window.after(|_, _, _, inner| inner.surface.commit());
        assert_eq!(place(&toplevel), (10.0, 11.0), "desynchronized: {desynchronized}");
        let toplevel = window.after(|_, _, outer, _| outer.surface.commit());
        assert_eq!(place(&toplevel), (20.0, 21.0), "desynchronized: {desynchronized}");
    }
}

/// The outer one becomes desynchronized, but the inner one still waits for it, and with it where
/// that has a subsurface of its own.
pub fn position_in_one_that_still_waits_stays() {
    let window = Window::new();
    // Relative to the inner one, which stays at 10, 12 of the window.
    let place = |toplevel: &Toplevel| (toplevel.views[3].x - 10.0, toplevel.views[3].y - 12.0);
    let (sender, receiver) = channel();
    let toplevel = window.after(move |state, qh, outer, inner| {
        let innermost = Sub::new(state, qh, &inner.surface);
        innermost.surface.commit();
        inner.surface.commit();
        outer.surface.commit();
        state.commit();
        outer.surface.commit();
        // These wait for the next commit of the outer one.
        innermost.role.set_position(20, 21);
        inner.surface.commit();
        outer.role.set_desync();
        sender.send(innermost).unwrap();
    });
    assert_eq!(place(&toplevel), (5.0, 6.0));
    let innermost = receiver.recv().unwrap();
    let toplevel = window.after(move |_, _, _, _| innermost.role.set_desync());
    assert_eq!(place(&toplevel), (5.0, 6.0));
    let toplevel = window.after(|_, _, outer, _| outer.surface.commit());
    assert_eq!(place(&toplevel), (20.0, 21.0));
}

/// Its content is applied, but it is shown only once the window has committed that it is there.
pub fn new_one_is_shown_where_it_is_going_to_be() {
    let window = Window::new();
    let toplevel = window.after(|state, qh, _, _| {
        let new = Sub::new(state, qh, state.surface());
        new.role.set_position(20, 21);
        new.surface.commit();
        new.role.set_desync();
    });
    assert_eq!(toplevel.views.len(), 3, "before the window commits");
    let toplevel = window.after(|state, _, _, _| state.commit());
    let new = &toplevel.views[3];
    assert_eq!((new.x, new.y, new.width), (20.0, 21.0, 40.0));
}

pub fn frame_callback_is_answered_once() {
    let window = Window::new();
    // The window has asked for a callback of its own when it was drawn.
    window.fixture.settle();
    let frames = || window.client.log(|log| log.frames);
    let before = frames();
    window.after(|_, qh, outer, _| {
        outer.surface.frame(qh, ());
        outer.surface.commit();
        // Not committed.
        outer.surface.frame(qh, ());
    });
    window.fixture.settle();
    assert_eq!(frames(), before, "it waits for the parent");

    window.after(|_, _, outer, _| outer.role.set_desync());
    window.fixture.wait("the frame callback", || frames() > before);
    window.fixture.settle();
    assert_eq!(frames(), before + 1);
    window.after(|_, _, outer, _| outer.surface.commit());
    window.fixture.wait("the other frame callback", || frames() > before + 1);
    window.fixture.settle();
    assert_eq!(frames(), before + 2);
}

/// Nothing is rendered here, so feedback is only told when it is discarded: at once when another
/// commit takes the place of the one it is for, and otherwise after a second without a frame.
pub fn feedback_is_told_once() {
    let window = Window::new();
    let told = || window.client.log(|log| log.presentation.clone());
    window.after(|state, qh, outer, _| {
        state.ask_for_feedback_of(qh, &outer.surface, 1);
        outer.surface.commit();
        // Not committed.
        state.ask_for_feedback_of(qh, &outer.surface, 2);
    });
    // As long as it waits, no time runs out.
    run_event_loop_for(Duration::from_millis(1200));
    assert_eq!(told(), []);

    window.after(|_, _, outer, _| outer.role.set_desync());
    window.fixture.settle();
    assert_eq!(told(), [], "the commit is the last one and can still be shown");
    window.fixture.wait("feedback that no frame took", || !told().is_empty());
    assert_eq!(told(), [(1, false)]);

    window.after(|_, _, outer, _| {
        outer.surface.commit();
        outer.surface.commit();
    });
    window.fixture.wait("the other feedback", || told().len() > 1);
    window.fixture.settle();
    assert_eq!(told(), [(1, false), (2, false)]);
}

pub fn commits_that_waited_do_not_count_anymore() {
    // More than half of `MAX_WAITING_COMMITS` in `src/limits.rs`.
    const COMMITS: usize = 3000;
    let window = Window::new();
    for width in [50, 60, 70] {
        window.after(move |_, _, outer, _| {
            outer.role.set_sync();
            outer.set_width(width);
            (0..COMMITS).for_each(|_| outer.surface.commit());
        });
        let toplevel = window.after(|_, _, outer, _| outer.role.set_desync());
        assert_eq!(widths(&toplevel), (width as f32, 40.0));
    }
}

/// The role object of a subsurface can outlive its surface. smithay keeps every commit of a surface
/// that is gone, with a copy of its regions, and applies none.
pub fn surface_that_is_gone_commits_nothing() {
    /// `MAX_REGION_RECTANGLES` in `src/limits.rs`.
    const RECTANGLES: i32 = 4096;
    const TIMES: usize = 300;
    /// What a copy of the region takes at the very least: a rectangle has four numbers.
    const BYTES: usize = RECTANGLES as usize * 16;

    let window = Window::new();
    window.after(|state, qh, outer, _| {
        let region = state.compositor().create_region(qh, ());
        // Apart from each other, so that they stay as many as they are.
        (0..RECTANGLES).for_each(|i| region.add(2 * (i % 64), 2 * (i / 64), 1, 1));
        outer.surface.set_input_region(Some(&region));
        region.destroy();
        outer.surface.commit();
        outer.surface.destroy();
    });
    let toggle = |times: usize| {
        window.after(move |_, _, outer, _| {
            (0..times).for_each(|_| {
                outer.role.set_sync();
                outer.role.set_desync();
            });
        })
    };
    // Whatever is only allocated once is there after some.
    toggle(TIMES / 10);
    let before = ALLOCATED.load(Ordering::Relaxed);
    let toplevel = toggle(TIMES);
    let grown = ALLOCATED.load(Ordering::Relaxed).saturating_sub(before);
    assert!(grown < TIMES * BYTES / 10, "{grown} bytes more after {TIMES} times");
    assert_eq!(toplevel.views.len(), 1, "both subsurfaces went with the surface");

    window.fixture.client_with_window("two", 50, 50, BLUE);
}
