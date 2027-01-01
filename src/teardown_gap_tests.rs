//! What no other test noticed when it was broken, of what happens as Slint stops to render and renders
//! again. The windows are those of `teardown_tests`.

use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::WpPresentation, wp_presentation_feedback::WpPresentationFeedback,
};

use super::*;

delegate_noop!(Picture: ignore WpPresentation);
delegate_noop!(Picture: ignore WpPresentationFeedback);

const STOPPED: &str = "Slint has stopped to render";

/// Slint begins to render, also where it did already.
fn set_up(state: &mut State) {
    // SAFETY: the context is current, and these are its functions.
    unsafe { state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
}

impl Window {
    /// The window shows shared memory, of 4x4 pixels, and a subsurface at 2,2 a buffer on the GPU, in this
    /// size.
    fn with_part_on_the_gpu(size: (i32, i32)) -> Option<(Self, Part, WlBuffer)> {
        let mut w = Self::new()?;
        let (main, shm) = (w.main.server.clone(), w.shared_memory());
        w.put(&main, &shm);
        let part = w.subsurface(&w.main.client.clone(), 2, 2);
        let buffer = w.f.buffer(1, false);
        w.f.commit_to(&part.server, |attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.dst = Some(size.into());
        });
        w.commit();
        assert_eq!(surfaces(&w.told()), [main.id(), part.server.id()]);
        Some((w, part, buffer))
    }
}

impl Desk {
    /// A subsurface of the active window at 2,2, which shows a buffer on the GPU. The window itself shows
    /// shared memory from now on.
    fn with_part_on_the_gpu() -> Option<Self> {
        let mut d = Self::new()?;
        let (window, shm) = (d.active.server.clone(), d.shared_memory());
        d.f.put_buffer(&window, &shm);
        let qh = d.queue.handle();
        let compositor: wl_compositor::WlCompositor = d.globals.bind(&qh, 1..=1, ()).unwrap();
        let subcompositor: wl_subcompositor::WlSubcompositor = d.globals.bind(&qh, 1..=1, ()).unwrap();
        let client = compositor.create_surface(&qh, ());
        subcompositor.get_subsurface(&client, &d.active.client, &qh, ()).set_position(2, 2);
        d.active.client.commit();
        d.settle();
        let handle = d.f.display.handle();
        let part: WlSurface =
            window.client().unwrap().object_from_protocol_id(&handle, client.id().protocol_id()).unwrap();
        let buffer = d.buffers[1].clone();
        d.f.put_buffer(&part, &buffer);
        d.f.commit_to(&window, |_, _| ());
        d.settle();
        Some(d)
    }

    fn entry(&self) -> &ToplevelEntry {
        self.f.state.entry(self.active.id).unwrap()
    }

    fn size(&self) -> (i32, i32) {
        let size = self.entry().window.geometry().size;
        (size.w, size.h)
    }

    /// The client begins to resize the active window by its bottom right corner.
    fn begin_resize(&mut self) {
        self.f.state.pointer_motion(self.active.id, 1.0, 1.0);
        self.f.state.pointer_button(BUTTON, true);
        self.active.toplevel.resize(&self.seat, self.serial(), xdg_toplevel::ResizeEdge::BottomRight);
        self.settle();
        assert!(self.f.state.resize.is_some());
    }

    /// The size the client is asked for once the pointer has gone this far.
    fn resized_by(&mut self, distance: i32) -> Option<(i32, i32)> {
        self.f.state.resize_drag(self.active.id, distance, distance);
        let size = self.entry().toplevel().with_pending_state(|state| state.size)?;
        Some((size.w, size.h))
    }
}

/// The UI would otherwise go on drawing what had a texture that is gone.
#[test]
fn the_ui_is_told_that_the_cursor_and_the_icon_of_a_drag_are_gone() {
    for is_cursor in [true, false] {
        let Some(mut f) = Fixture::new() else { return };
        f.state.has_handler = true;
        if is_cursor {
            f.state.cursor = CursorImageStatus::Surface(f.surface.clone());
        } else {
            f.state.dragging = true;
            f.state.drag_icon = Some((f.surface.clone(), Point::default()));
        }
        let buffer = f.buffer(1, false);
        f.attach(&buffer);
        f.frame();
        f.state.events.clear();
        f.state.rendering_teardown();
        f.state.refresh();
        let is_told = f.state.events.iter().any(|queued| match &queued.event {
            Event::CursorChanged(Cursor::Named("default")) => is_cursor,
            Event::DragChanged { active: true, icon: None } => !is_cursor,
            _ => false,
        });
        assert!(is_told, "is a cursor: {is_cursor}");
    }
}

#[test]
fn why_there_are_no_buffers_on_the_gpu_is_known_after_rendering() {
    let Some(mut w) = Window::new() else { return };
    let (main, shm) = (w.main.server.clone(), w.shared_memory());
    w.put(&main, &shm);
    w.told();
    w.f.state.gpu_unavailable = None;
    w.f.state.rendering_teardown();
    assert_eq!(w.f.state.gpu_unavailable.as_deref(), Some(STOPPED));
    w.told();

    // If there were none before either, the reason is still the one from then, and nothing has changed.
    w.f.state.gpu_unavailable = Some("the reason".into());
    w.f.state.rendering_teardown();
    w.f.state.refresh();
    assert_eq!(w.f.state.gpu_unavailable.as_deref(), Some("the reason"));
    assert!(w.f.state.events.is_empty(), "the UI is told of windows that are what they were");
}

#[test]
fn why_rendering_cannot_be_set_up_is_known() {
    let display = Display::<State>::new().unwrap();
    let mut state = State::new(display.handle());
    // SAFETY: this thread has no context, so nothing of one is called.
    unsafe { state.rendering_setup(&|_| std::ptr::null()) };
    assert!(state.importer.is_none());
    let reason = state.gpu_unavailable.expect("no reason");
    assert!(reason != State::NOT_TOLD_OF_RENDERING && reason != STOPPED, "{reason}");
}

/// Nothing tells of frames anymore, so there are none to wait for. Slint also tells of the end of a
/// context in which there were no buffers on the GPU.
#[test]
fn callbacks_do_not_wait_for_frames_that_do_not_come() {
    for has_importer in [true, false] {
        let Some(mut w) = Window::new() else { return };
        let (main, shm) = (w.main.server.clone(), w.shared_memory());
        w.put(&main, &shm);
        if !has_importer {
            w.f.state.rendering_teardown();
        }
        w.f.state.refresh();
        w.f.state.send_frames(Occasion::Rendered);
        w.main.client.frame(&w.queue.handle(), ());
        w.main.client.commit();
        w.dispatch();
        w.f.state.refresh();
        assert!(w.f.state.frames_waiting().is_some_and(|due| due > Duration::ZERO), "importer: {has_importer}");
        w.f.state.context_ends();
        assert_eq!(w.f.state.frames_waiting(), Some(Duration::ZERO), "importer: {has_importer}");
    }
}

/// It no longer waits for the texture it did not get, also if Slint goes on in a way that makes none.
#[test]
fn a_commit_is_presented_after_the_texture_before_it_never_came() {
    let Some(mut w) = Window::new() else { return };
    let (main, shm, waits) = (w.main.server.clone(), w.shared_memory(), w.f.buffer_without_texture());
    w.put(&main, &waits);
    w.f.state.refresh();
    assert_eq!(w.f.state.pending_imports, std::slice::from_ref(&main));
    w.f.state.rendering_teardown();
    w.f.state.refresh();

    w.put(&main, &shm);
    let qh = w.queue.handle();
    let presentation: WpPresentation = w.globals.bind(&qh, 1..=1, ()).unwrap();
    presentation.feedback(&w.main.client, &qh, ());
    w.main.client.commit();
    w.dispatch();
    w.f.state.refresh();
    assert!(w.has_image(&main) && w.f.state.presentation.is_waiting());
    w.f.state.begin_frame();
    w.f.state.before_rendering();
    w.f.state.note_shown_commits();
    w.f.state.send_frames(Occasion::Rendered);
    assert!(!w.f.state.presentation.is_waiting(), "the frame showed it");
}

/// The picture a window had while it waited for its texture is in shared memory.
#[test]
fn the_memory_of_old_pictures_goes_to_windows_that_had_no_room() {
    let Some(mut w) = Window::new() else { return };
    let (main, other) = (w.main.server.clone(), w.another_window());
    let (shm, waits) = (w.shared_memory(), w.f.buffer_without_texture());
    w.put(&main, &shm);
    w.f.state.refresh();
    let size = w.f.state.shm_memory.of(&main);
    // The surface that comes with the fixture has as much.
    w.f.state.set_shm_memory_limit(2 * size);
    w.put(&main, &waits);
    w.put(&other, &shm);
    w.f.state.refresh();
    assert!(w.f.state.refused.contains_key(&other.id()) && w.f.state.shm_memory.of(&main) == size);

    w.f.state.rendering_teardown();
    w.f.state.refresh();
    assert!(w.has_image(&other) && w.f.state.refused.is_empty());
}

/// Those that go are the oldest, and they go for good: each has a file descriptor.
#[test]
fn the_oldest_withdrawn_global_does_not_exist_anymore() {
    ANY_FILE_IS_A_DMABUF.set(true);
    let Some(mut f) = Fixture::new() else { return };
    f.offer();
    let first = f.connect();
    f.state.rendering_teardown();
    f.offer();
    let second = f.connect();
    for _ in 1..MAX_WITHDRAWN_GLOBALS {
        f.state.rendering_teardown();
        f.offer();
    }
    f.state.rendering_teardown();
    assert!(f.ask(first).is_none(), "the oldest is still there");
    assert!(f.ask(second).is_some(), "the one after it is gone");
}

/// Whether there is an answer to the client is a matter of each request.
#[test]
fn a_client_that_made_a_buffer_at_once_can_still_be_told_that_it_gets_none() {
    ANY_FILE_IS_A_DMABUF.set(true);
    let Some(mut f) = Fixture::new() else { return };
    f.offer();
    let (globals, mut queue) = f.connect();
    f.state.rendering_teardown();
    let client = std::thread::spawn(move || {
        let qh = queue.handle();
        let dmabuf: ZwpLinuxDmabufV1 = globals.bind(&qh, 3..=3, ()).unwrap();
        let (format, flags) = (Fourcc::Xrgb8888 as u32, zwp_linux_buffer_params_v1::Flags::empty());
        let plane = crate::gpu::memory_tests::memory(1 << 20);
        let params = [(); 2].map(|()| {
            let params = dmabuf.create_params(&qh, ());
            params.add(plane.as_fd(), 0, 0, 256, 0, 0);
            params
        });
        params[0].create_immed(64, 1, format, flags, &qh, ());
        params[1].create(64, 1, format, flags);
        let mut asker = Asker::default();
        queue.roundtrip(&mut asker).map(|_| asker)
    });
    let asker = serve(&mut f.display, &mut f.state, client).expect("it was disconnected");
    assert_eq!((asker.failed, asker.created), (1, 0));
}

/// Without a teardown in between, which would leave images of textures that are gone, and clients with
/// two globals.
#[test]
fn rendering_that_is_set_up_again_begins_anew() {
    let Some(mut w) = Window::new() else { return };
    let main = w.main.server.clone();
    let buffer = w.f.buffer(1, false);
    w.put(&main, &buffer);
    w.frame();
    w.f.offer();
    set_up(&mut w.f.state);
    assert!(!w.has_image(&main), "an image of a texture that is gone");
    assert_eq!(w.f.state.withdrawn_globals.len(), 1);
    assert_eq!(w.f.state.pending_imports, std::slice::from_ref(&main));
    w.f.make_texture(&buffer, 1, false);
    let views = w.frame();
    w.assert_shows(&views[0], &main, &buffer);
}

/// Its row has to be there before the frame also if the window stays as large as it is.
#[test]
fn a_subsurface_within_its_window_that_comes_back_has_a_row_before_its_texture() {
    let Some((mut w, part, buffer)) = Window::with_part_on_the_gpu((2, 2)) else { return };
    let main = w.main.server.clone();
    w.f.state.rendering_teardown();
    assert_eq!(surfaces(&w.told()), [main.id()]);
    set_up(&mut w.f.state);
    let waiting = w.told();
    assert_eq!(surfaces(&waiting), [main.id(), part.server.id()]);
    assert_waits(&waiting[1], &part.server);
    assert_eq!(w.size(), (4, 4));
    w.f.make_texture(&buffer, 1, false);
    let shown = w.frame();
    w.assert_shows(&shown[1], &part.server, &buffer);
}

/// The size is needed with the commit, before it is looked at what the surfaces show.
#[test]
fn what_a_subsurface_commits_counts_at_once_if_rendering_can_show_it() {
    let size = (WIDTH as i32, HEIGHT as i32);
    let Some((mut w, part, _buffer)) = Window::with_part_on_the_gpu(size) else { return };
    let whole = (2 + size.0, 2 + size.1);
    assert_eq!(w.size(), whole);
    let put_next = |w: &mut Window| {
        let next = w.f.buffer_without_texture();
        w.put(&part.server, &next);
        w.commit();
        w.size()
    };
    w.f.state.rendering_teardown();
    w.told();
    assert_eq!(put_next(&mut w), (4, 4), "nothing renders");
    w.f.state.refresh();
    set_up(&mut w.f.state);
    w.f.state.refresh();
    assert_eq!(w.size(), whole);
    assert!(w.f.state.lost.contains_key(&part.server.id()), "until it has its texture");
    assert_eq!(put_next(&mut w), whole, "Slint renders again");
}

/// The user has dragged the corner from where it was, whatever the window has lost or got back since.
#[test]
fn a_resize_goes_on_from_the_size_it_began_with() {
    let whole = (2 + WIDTH as i32, 2 + HEIGHT as i32);
    // Of a window that loses a part.
    let Some(mut d) = Desk::with_part_on_the_gpu() else { return };
    assert_eq!(d.size(), whole);
    d.begin_resize();
    d.tear_down();
    assert_eq!(d.size(), (4, 4));
    assert_eq!(d.resized_by(20), Some((whole.0 + 20, whole.1 + 20)));

    // Of one that gets it back.
    let Some(mut d) = Desk::with_part_on_the_gpu() else { return };
    d.tear_down();
    d.begin_resize();
    d.set_up();
    assert_eq!(d.size(), whole);
    assert_eq!(d.resized_by(20), Some((24, 24)));
}

/// The user need not move what is dragged for that.
#[test]
fn a_drag_over_a_window_that_is_gone_reaches_the_one_behind_it() {
    let Some(mut d) = Desk::new() else { return };
    let (shm, behind) = (d.shared_memory(), d.before.server.clone());
    d.f.put_buffer(&behind, &shm);
    let qh = d.queue.handle();
    let manager: wl_data_device_manager::WlDataDeviceManager = d.globals.bind(&qh, 3..=3, ()).unwrap();
    let (device, source) = (manager.get_data_device(&d.seat, &qh, ()), manager.create_data_source(&qh, ()));
    source.offer("text/plain".into());
    source.set_actions(wl_data_device_manager::DndAction::Copy);
    for (window, x) in [(&d.memory, 100.0), (&d.before, 0.0), (&d.active, 0.0)] {
        d.f.state.set_item_position(window.id, x, 0.0);
    }
    d.f.state.pointer_motion(d.memory.id, 1.0, 1.0);
    d.f.state.pointer_button(BUTTON, true);
    device.start_drag(Some(&source), &d.memory.client, None, d.serial());
    d.settle();
    // The UI reports to the window of the press.
    d.f.state.pointer_motion(d.memory.id, -99.0, 1.0);
    assert_eq!(d.f.state.drag_over, Some(d.active.server.clone()));

    assert_eq!(d.tear_down(), [d.active.id]);
    d.settle();
    assert!(d.f.state.dragging);
    assert_eq!(d.f.state.drag_over, Some(behind));
}

/// Nobody could tell what the submenu belongs to, and it would keep the keyboard.
#[test]
fn a_submenu_goes_with_the_menu_it_is_in() {
    let Some(mut d) = Desk::new() else { return };
    let (shm, window, buffer) = (d.shared_memory(), d.active.server.clone(), d.buffers[0].clone());
    d.f.put_buffer(&window, &shm);
    d.settle();
    let role = d.active.role.clone();
    let (menu, _) = d.open_popup(&role, &buffer);
    let (_, submenu) = d.open_popup(&menu, &shm);
    assert_eq!(d.tear_down(), [d.before.id]);
    assert!(d.f.state.images.contains_key(&submenu.id()), "it has not lost its own picture");
    assert!(d.f.state.open_menu().is_none());
    assert_eq!(d.keyboard(), Some(window));
}

/// The UI can be about to take the item away, and may never tell that the button is up.
#[test]
fn a_press_that_is_told_of_a_window_that_is_gone_ends_at_once() {
    let Some(mut d) = Desk::new() else { return };
    d.tear_down();
    d.f.state.pointer_motion(d.active.id, 2.0, 2.0);
    d.f.state.pointer_button(BUTTON, true);
    assert!(d.f.state.buttons_down.is_empty() && d.pointer().is_none());
    d.assert_memory_is_used();
}

/// A client goes on using the few buffers it has. EGL stands aside for this as in
/// `each_plane_is_an_image_of_its_own`, in a process of its own: OpenGL makes no texture of such an image,
/// but it is kept and counted all the same.
#[test]
fn a_buffer_that_is_imported_again_stays_until_its_client_destroys_it() {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CREATED: AtomicUsize = AtomicUsize::new(0);
    static DESTROYED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn create(
        _: *const c_void,
        _: *const c_void,
        _: u32,
        _: *mut c_void,
        _: *const i32,
    ) -> *const c_void {
        (CREATED.fetch_add(1, Ordering::Relaxed) + 1) as *const c_void
    }

    unsafe extern "system" fn destroy(_: *const c_void, _: *const c_void) -> u32 {
        DESTROYED.fetch_add(1, Ordering::Relaxed);
        egl::TRUE
    }

    const CHILD: &str = "IMPORTED_AGAIN_TEST";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    let Some(mut f) = Fixture::new() else { return };
    let shm = with_renderer_surface_state(&f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
    let size = (WIDTH as i32, HEIGHT as i32);
    let mut dmabuf = Dmabuf::builder(size, Fourcc::Argb8888, Modifier::Linear, DmabufFlags::empty());
    dmabuf.add_plane(crate::gpu::memory_tests::memory(4096).into(), 0, 0, WIDTH * 4);
    // Unlike the other buffers of the fixture, this one is not destroyed as soon as it is made.
    let (client, handle) = (f.surface.client().unwrap(), f.display.handle());
    let buffer = client.create_resource::<WlBuffer, Dmabuf, State>(&handle, 1, dmabuf.build().unwrap()).unwrap();
    f.state.rendering_teardown();
    f.attach(&buffer);
    set_up(&mut f.state);
    egl::CreateImageKHR::load_with(|_| create as *const c_void);
    egl::DestroyImageKHR::load_with(|_| destroy as *const c_void);
    let counts = || (CREATED.load(Ordering::Relaxed), DESTROYED.load(Ordering::Relaxed));
    f.frame();
    assert_eq!(counts(), (1, 0));

    f.attach(&shm);
    f.frame();
    assert_eq!((counts(), f.importer().counted()), ((1, 0), (0, PIXELS)), "its client may show it again");
    f.state.buffer_destroyed(&buffer);
    f.frame();
    assert_eq!((counts(), f.importer().counted()), ((1, 1), (0, 0)));
}
