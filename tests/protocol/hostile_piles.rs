//! Clients that have the compositor copy a lot with small requests, keep objects whose surface is
//! gone, or leave a lot behind when they go. The limits are in `src/limits.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_data_device::WlDataDevice, wl_data_device_manager::WlDataDeviceManager, wl_surface::WlSurface,
};
use wayland_client::{Connection, QueueHandle};

use super::client::State;
use super::hostile_devices::ALLOCATED;
use super::hostile_limits::{flush, wait_until_handled};
use super::hostile_requests::Scene;
use super::{run_event_loop_for, Fixture, BLUE, RED};

/// How many rectangles and positions can be copied (`MAX_KEPT`), and those of a region.
const MAX_KEPT: usize = 1 << 20;
const MAX_REGION_RECTANGLES: usize = 4096;
/// Those that are pending, those of the last commit, and those that `src/uncommitted.rs` keeps.
const COPIES_PER_SURFACE: usize = 3;
/// How many surfaces can have a region of the largest size.
const SURFACES: usize = MAX_KEPT / MAX_REGION_RECTANGLES / COPIES_PER_SURFACE;
/// Toplevels and popups. The window is one of them.
const MAX_ROLES: usize = 4096;
/// Offers of selections and drags that were not destroyed.
const MAX_OFFERS: usize = 4096;

/// Does something this often. The compositor answers some requests, so what it says is read now
/// and then, or the connection would be full.
fn repeat(connection: &Connection, times: usize, mut what: impl FnMut()) {
    for i in 0..times {
        what();
        if i % 50 == 49 {
            wait_until_handled(connection);
        }
    }
}

/// Commits surfaces with a region of the largest size. `is_gone` has only their roles stay.
fn commit_with_regions(scene: &Scene, surfaces: usize, is_gone: bool) {
    scene.send(move |state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        for _ in 0..surfaces {
            let (surface, _) = state.empty_subsurface(qh);
            surface.set_input_region(Some(&region));
            surface.commit();
            if is_gone {
                surface.destroy();
            }
        }
    });
}

fn regions(is_gone: bool) {
    let scene = Scene::new();
    commit_with_regions(&scene, SURFACES, is_gone);
    scene.expect_not_disturbed();

    let scene = Scene::new();
    commit_with_regions(&scene, SURFACES, is_gone);
    scene.send_too_much(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        let surface = state.compositor().create_surface(qh, ());
        surface.set_input_region(Some(&region));
        surface.commit();
    });
    scene.expect_no_memory("wl_surface");
}

pub fn copies_of_regions() {
    regions(false);
}

pub fn copies_of_regions_of_surfaces_that_are_gone() {
    regions(true);
}

/// Every commit that waits has the position of every subsurface.
pub fn copies_of_positions() {
    const CHILDREN: usize = 1000;
    /// Every commit copies that many positions, and reaching the limit takes a thousand commits:
    /// seconds in a debug build, and many times that where other processes want the processor too.
    /// So there is a limit for each so many of them, and of the children that are made.
    const PART: usize = 50;
    const CHILDREN_PART: usize = 250;
    /// The commit that applies all that wait is one step for the compositor.
    const APPLY_LIMIT: Duration = Duration::from_secs(120);
    /// A subsurface of the window with `CHILDREN` of its own.
    fn parent(scene: &Scene) -> WlSurface {
        let (send, made) = channel();
        scene.send(move |state, qh, _| send.send(state.empty_subsurface(qh).0).unwrap());
        let parent: WlSurface = made.try_recv().expect("the parent");
        for made in (0..CHILDREN).step_by(CHILDREN_PART) {
            let parent = parent.clone();
            scene.send(move |state, qh, _| {
                for _ in made..CHILDREN.min(made + CHILDREN_PART) {
                    state.make_subsurface(qh, &state.compositor().create_surface(qh, ()), &parent);
                }
            });
        }
        parent
    }
    /// Commits it as often as its copies may be kept.
    fn commit_to_the_limit(scene: &Scene, parent: &WlSurface) {
        let commits = MAX_KEPT / CHILDREN;
        for done in (0..commits).step_by(PART) {
            let parent = parent.clone();
            scene.send(move |_, _, connection| repeat(connection, PART.min(commits - done), || parent.commit()));
        }
    }
    let scene = Scene::new();
    let first = parent(&scene);
    // They are given back when they are applied.
    for _ in 0..2 {
        commit_to_the_limit(&scene, &first);
        scene.send_within(APPLY_LIMIT, |state, _, _| state.commit());
    }
    scene.expect_not_disturbed();

    let scene = Scene::new();
    let last = parent(&scene);
    commit_to_the_limit(&scene, &last);
    scene.send_too_much(move |_, _, connection| {
        assert!(connection.backend().last_error().is_none());
        last.commit();
    });
    scene.expect_no_memory("wl_surface");
}

/// Surfaces that are gone altogether, and regions that others took the place of.
pub fn copies_that_are_gone_do_not_count() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        // They only go at the end of the turn, so not all in one.
        repeat(connection, 3 * SURFACES, || {
            let surface = state.compositor().create_surface(qh, ());
            surface.set_input_region(Some(&region));
            surface.commit();
            surface.destroy();
        });
        let surface = state.compositor().create_surface(qh, ());
        for _ in 0..3 * SURFACES {
            surface.set_input_region(Some(&region));
            surface.commit();
        }
    });
    scene.expect_not_disturbed();
}

pub fn toplevels_on_one_surface() {
    let scene = Scene::new();
    let make = |state: &State, qh: &QueueHandle<State>, surface: &WlSurface| {
        drop(state.xdg_surface_of(qh, surface).get_toplevel(qh, ()));
    };
    scene.send_too_much(move |state, qh, connection| {
        let surface = state.compositor().create_surface(qh, ());
        repeat(connection, MAX_ROLES - 1, || make(state, qh, &surface));
        assert!(connection.backend().last_error().is_none());
        make(state, qh, &surface);
    });
    scene.expect_no_memory("xdg_surface");
}

pub fn popups_without_a_surface() {
    /// How many are made within one limit.
    const PART: usize = 512;
    /// A popup whose surface is destroyed, unless it is the last one.
    fn make(state: &State, qh: &QueueHandle<State>, is_last: bool) {
        let surface = state.compositor().create_surface(qh, ());
        state.make_popup(qh, &state.xdg_surface_of(qh, &surface), None);
        if !is_last {
            surface.destroy();
        }
    }
    let scene = Scene::new();
    let mut left = MAX_ROLES - 1;
    while left > PART {
        scene.send(|state, qh, connection| repeat(connection, PART, || make(state, qh, false)));
        left -= PART;
    }
    scene.send_too_much(move |state, qh, connection| {
        repeat(connection, left, || make(state, qh, false));
        assert!(connection.backend().last_error().is_none());
        make(state, qh, true);
    });
    scene.expect_no_memory("xdg_surface");
}

/// Toplevels and popups that were destroyed, with their surface or before it.
pub fn roles_that_are_gone_do_not_count() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let surface = state.compositor().create_surface(qh, ());
        repeat(connection, MAX_ROLES, || {
            let xdg_surface = state.xdg_surface_of(qh, &surface);
            xdg_surface.get_toplevel(qh, ()).destroy();
            xdg_surface.destroy();
        });
        repeat(connection, MAX_ROLES, || {
            let surface = state.compositor().create_surface(qh, ());
            let xdg_surface = state.xdg_surface_of(qh, &surface);
            let popup = state.make_popup(qh, &xdg_surface, None);
            surface.destroy();
            popup.destroy();
            xdg_surface.destroy();
        });
    });
    scene.expect_not_disturbed();
}

fn give_keyboard(scene: &Scene) {
    let id = scene.fixture.toplevel("hostile").unwrap().id;
    scene.fixture.compositor.activate(id);
    scene.fixture.wait("the keyboard focus", || scene.hostile.log(|log| log.keyboard_focus));
}

pub fn offers_that_are_kept() {
    type Select = fn(&mut State, &QueueHandle<State>);
    let select: [(&str, Select); 2] = [
        ("wl_data_device", |state, qh| state.copy(qh, "copied")),
        ("zwp_primary_selection_device_v1", |state, qh| state.select(qh, "selected")),
    ];
    for (interface, select) in select {
        let scene = Scene::new();
        give_keyboard(&scene);
        // What the client is offered it only handles after this.
        scene.send_too_much(move |state, qh, connection| {
            repeat(connection, MAX_OFFERS, || select(state, qh));
            assert!(connection.backend().last_error().is_none());
            // One request, as the types come after it.
            select(state, qh);
        });
        scene.expect_no_memory(interface);
        // It has thousands of pipes open, which the next client must not find missing.
        scene.fixture.disconnect(scene.hostile);
    }
}

/// Offers of both kinds, which the client destroys once another has taken their place.
pub fn offers_that_are_gone_do_not_count() {
    const AT_ONCE: usize = 500;
    let scene = Scene::new();
    give_keyboard(&scene);
    for i in 1..=MAX_OFFERS / AT_ONCE + 1 {
        scene.hostile.run(|state, qh| {
            for _ in 0..AT_ONCE / 2 {
                state.copy(qh, "copied");
                state.select(qh, "selected");
            }
        });
        let told = || scene.hostile.log(|log| log.selections_and_keyboard.len());
        scene.fixture.wait("the offers", || told() >= i * AT_ONCE);
        scene.hostile.run(|state, _| {
            state.offers.drain(..).for_each(|offer| offer.destroy());
            state.primary_offers.drain(..).for_each(|offer| offer.destroy());
        });
        scene.fixture.settle();
    }
    scene.expect_not_disturbed();
}

/// The processor time the thread that calls this has used, which leaves out the time in which other
/// processes had the processor.
fn thread_time() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is to a timespec that lives for the call.
    assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) }, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// How much processor time it takes at best to handle this in one go.
fn time_at_once(scene: &Scene, what: fn(&mut State, &QueueHandle<State>)) -> Duration {
    let time = || {
        static LAST: AtomicUsize = AtomicUsize::new(0);
        let title = format!("done {}", LAST.fetch_add(1, Ordering::Relaxed));
        let sent = title.clone();
        scene.fixture.settle();
        scene.fixture.run_at_once(&scene.hostile, move |state, qh| {
            what(state, qh);
            state.set_title(&sent);
        });
        let start = thread_time();
        // The event loop may not have noticed the requests yet. The title is the last of them.
        scene.fixture.wait("the requests to be handled", || scene.fixture.toplevel(&title).is_some());
        thread_time() - start
    };
    let best = (0..3).map(|_| time()).min().unwrap();
    // The scene knows the window by this.
    scene.hostile.run(|state, _| state.set_title("hostile"));
    scene.fixture.wait_for_toplevel("hostile", |_| true);
    best
}

/// A client that sets a selection is offered it. That must not take a search of all it has.
pub fn selections_with_many_objects() {
    const REGIONS: usize = 100_000;
    /// How many are made within one limit.
    const PART: usize = 10_000;
    let scene = Scene::new();
    give_keyboard(&scene);
    let select = |state: &mut State, qh: &QueueHandle<State>| (0..300).for_each(|_| state.copy(qh, "copied"));
    let with_few = time_at_once(&scene, select);
    for _ in 0..REGIONS / PART {
        scene.send(|state, qh, connection| {
            repeat(connection, PART, || drop(state.compositor().create_region(qh, ())));
        });
    }
    let with_many = time_at_once(&scene, select);
    scene.expect_not_disturbed();
    assert!(with_many < 5 * with_few + Duration::from_millis(30), "{with_many:?}, {with_few:?} with few objects");
}

/// Who has the keyboard is told each change of a selection of its own, with a device of version 1 as
/// well, and nobody is told what a client without the keyboard asks for.
pub fn own_selections_are_told_at_once() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    let (other, _) = fixture.client_with_window("other", 50, 50, BLUE);
    fixture.compositor.activate(one.id);
    let counts = || client.log(|log| (log.clipboard.len(), log.no_clipboard, log.primary.len(), log.no_primary));
    // With the keyboard it is told once that there is nothing. Having the keyboard is not enough to wait
    // for, as the primary selection is told after it.
    let before = (0, 1, 0, 1);
    fixture.wait("the keyboard focus and what is selected", || counts() == before);
    assert!(client.log(|log| log.keyboard_focus));
    client.run(|state, qh| {
        let manager: WlDataDeviceManager = state.bind_again(qh, 1);
        let device: WlDataDevice = manager.get_data_device(state.seat(), qh, ());
        assert_eq!(wayland_client::Proxy::version(&device), 1);
        state.copy(qh, "copied");
        state.select(qh, "copied");
    });
    // The new device is told that there is nothing, and then both of them the text.
    let told = (before.0 + 2, before.1 + 1, before.2 + 1, before.3);
    fixture.wait("the texts", || counts() == told);
    client.run(|state, _| {
        state.clear_selections();
    });
    fixture.wait("the empty selections", || counts() == (told.0, told.1 + 2, told.2, told.3 + 1));

    other.run(|state, qh| {
        state.copy(qh, "denied");
        state.select(qh, "denied");
    });
    fixture.settle();
    assert_eq!(counts(), (told.0, told.1 + 2, told.2, told.3 + 1));
    assert!(other.log(|log| log.clipboard.is_empty() && log.primary.is_empty()));
}

/// Makes objects of one kind, this often.
type Make = fn(&State, &QueueHandle<State>, &Connection, usize);

/// What is noted about the objects of a client does not take memory for good.
pub fn maps_after_a_client_that_left() {
    const OBJECTS: usize = 100_000;
    let kinds: [(&str, Make); 3] = [
        ("regions", |state, qh, connection, times| {
            repeat(connection, times, || state.compositor().create_region(qh, ()).add(0, 0, 1, 1));
        }),
        ("sources", |state, qh, connection, times| {
            let manager: WlDataDeviceManager = state.bind_again(qh, 3);
            repeat(connection, times, || manager.create_data_source(qh, ()).offer("text/plain".into()));
        }),
        ("buffers", |state, qh, connection, times| {
            let pool = state.pool(qh);
            repeat(connection, times, || drop(state.small_buffer(qh, &pool)));
        }),
    ];
    let fixture = Fixture::new();
    let (_other, _) = fixture.client_with_window("other", 50, 50, BLUE);
    let visit = |make: Make, times: usize| {
        let (visitor, _) = fixture.client_with_window("visitor", 50, 50, RED);
        let connection = visitor.connection.clone();
        visitor.run(move |state, qh| {
            make(state, qh, &connection, times);
            state.set_title("made");
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while fixture.toplevel("made").is_none() {
            assert!(Instant::now() < deadline);
            run_event_loop_for(Duration::from_millis(5));
        }
        drop(visitor);
        fixture.wait("the visitor to leave", || fixture.toplevel("made").is_none());
    };
    for (kind, make) in kinds {
        (0..3).for_each(|_| visit(make, 1));
        let before = ALLOCATED.load(Ordering::Relaxed);
        visit(make, OBJECTS);
        // Buffers that are gone are let go of when another client comes.
        visit(make, 1);
        // The thread of the visitor may still be about to end.
        let what = format!("the memory of the {kind} to be freed");
        fixture.wait(&what, || ALLOCATED.load(Ordering::Relaxed) < before + 10 * OBJECTS);
    }
}
