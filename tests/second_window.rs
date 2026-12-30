//! Binding a compositor to windows that Slint renders with OpenGL ES on EGL, without a screen, and
//! what it then finds out about buffers on the GPU. Without an EGL for that this passes and says so,
//! or fails if `REQUIRE_GPU_PASS_TESTS` is set.
//!
//! A process has one Slint platform, so this is one test.

#[allow(dead_code)] // Some of it is for `rendered_frames.rs`.
mod headless;

use slint_wayland_compositor::Compositor;

use headless::{Context, Headless, Shown};

/// What Slint renders with is found out for each window that is bound, whether it has rendered before
/// or not.
#[test]
fn each_window_that_is_bound_is_looked_at() {
    if let Err(reason) = Context::new() {
        assert!(std::env::var_os("REQUIRE_GPU_PASS_TESTS").is_none(), "nothing can be drawn: {reason}");
        return eprintln!("SKIPPED, nothing was drawn: {reason}");
    }
    slint::platform::set_platform(Box::new(Headless)).unwrap();
    // The socket needs a runtime directory, which a machine without a session does not have.
    let runtime_dir = std::env::temp_dir().join(format!("second-window-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
    let compositor = Compositor::new().unwrap();
    // The socket exists by now, and is reached by nobody here.
    std::fs::remove_dir_all(&runtime_dir).unwrap();
    let render = |window: &Shown| {
        window.render();
        headless::run_timers();
    };
    let reason = || compositor.gpu_buffers_unavailable_reason();
    let bound = |window: &Shown| {
        compositor.bind(&window.component);
        render(window);
        reason()
    };
    let first = Shown::new();
    let before = reason();
    let of_first = bound(&first);
    // On a GPU there is none.
    assert_ne!(of_first, before, "Slint renders");

    let fresh = Shown::new();
    compositor.bind(&fresh.component);
    assert_eq!(reason(), before, "nothing is known yet of a window that was just bound");
    assert_eq!(bound(&fresh), of_first, "a window that has not rendered");
    let rendered = Shown::new();
    render(&rendered);
    assert_eq!(bound(&rendered), of_first, "a window that has rendered before");
    assert_eq!(bound(&first), of_first, "the first window again");
}
