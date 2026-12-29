//! A compositor whose stderr cannot be written, as when whoever read it is gone.
//!
//! Descriptor 2 belongs to the whole process, so the compositor runs in one of its own.

use slint::{ComponentHandle, Model, PhysicalSize};
use slint_wayland_compositor::ui;

use super::program_start::run_starter;
use super::{Fixture, BLUE, RED};

/// The case of `program_start::starter()` that ends up in [`run()`].
pub const CASE: &str = "broken-stderr";

pub fn does_not_end_the_compositor() {
    run_starter(CASE, |command| {
        let (reader, writer) = std::io::pipe().expect("a pipe");
        drop(reader);
        command.stderr(writer);
    });
}

pub fn run() {
    let fixture = Fixture::new();
    // What says that a buffer is refused is the handler that `bind()` sets.
    let component = ui::DragIcon::new().expect("a component");
    component.window().set_size(PhysicalSize::new(300, 200));
    fixture.compositor.bind(&component);
    fixture.compositor.set_shm_memory_limit(100);
    let refused = fixture.client();
    refused.run(|state, qh| state.show(qh, "refused", 64, 64, RED));

    // Its copy takes the 100 bytes there are.
    let served = fixture.client();
    served.run(|state, qh| state.show(qh, "served", 5, 5, BLUE));
    let toplevels = || component.global::<ui::WaylandCompositor>().get_toplevels();
    fixture.wait("the other window", || toplevels().iter().any(|toplevel| toplevel.title == "served"));
    assert_eq!(toplevels().row_count(), 1, "the large buffer was not refused");
}
