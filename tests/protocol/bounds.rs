//! `xdg_toplevel.configure_bounds`: clients are told how large the output is, so that the size
//! they choose for a window fits into it.

use crate::{Fixture, RED};

pub fn are_told_with_the_first_configure() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1280, 800);
    let (client, _) = fixture.client_with_window("bounded", 64, 48, RED);
    // Before the first configure, and only once: further configures do not repeat them.
    assert_eq!(client.log(|log| log.bounds.clone()), [(0, 1280, 800)]);
}

pub fn follow_the_output_with_the_next_configure() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1280, 800);
    let (client, toplevel) = fixture.client_with_window("bounded", 64, 48, RED);
    fixture.settle();
    let configures = client.log(|log| log.configures.len());

    fixture.compositor.set_output_size(800, 600);
    // Something for the compositor to do, which is when it sends what is pending.
    client.run(|state, qh| state.paint(qh, 64, 48, RED));
    fixture.settle();
    assert_eq!(client.log(|log| log.configures.len()), configures, "a configure for the bounds alone");
    assert_eq!(client.log(|log| log.bounds.len()), 1);

    fixture.compositor.resize(toplevel.id, 320.0, 240.0);
    fixture.wait("a configure", || client.log(|log| log.configures.len()) > configures);
    assert_eq!(client.log(|log| log.bounds.clone()), [(0, 1280, 800), (configures, 800, 600)]);

    // An output cannot have no size, as that would say that the bounds are unknown.
    fixture.compositor.set_output_size(0, 0);
    fixture.compositor.resize(toplevel.id, 200.0, 100.0);
    fixture.wait("new bounds", || client.log(|log| log.bounds.len()) == 3);
    assert_eq!(client.log(|log| log.bounds.last().map(|&(_, width, height)| (width, height))), Some((1, 1)));
}
