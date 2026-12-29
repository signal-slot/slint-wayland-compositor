//! The order clients are told the globals in, which toolkits depend on.

use crate::Fixture;

/// Every global is told once, also those `State::new()` has smithay make several times, and a
/// client that comes later is told the same as the first.
pub fn each_is_told_once() {
    let fixture = Fixture::new();
    let told = |title| {
        let (client, _) = fixture.client_with_window(title, 64, 64, 0xff00_00ff);
        let globals = client.log(|log| log.globals.clone());
        (client, globals)
    };
    let (_first, globals) = told("first");
    for interface in ["wl_compositor", "wl_subcompositor"] {
        assert!(globals.iter().any(|global| global == interface), "{interface} is missing: {globals:?}");
    }
    let mut once = globals.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), globals.len(), "told more than once: {globals:?}");
    assert_eq!(told("second").1, globals);
}

/// Toolkits set up a seat when they are told about it: what makes something for a seat has
/// to be known by then, see `State::new()`.
pub fn seat_comes_last() {
    let fixture = Fixture::new();
    // A client with a window has been told all of them.
    let (client, _) = fixture.client_with_window("globals", 64, 64, 0xff00_00ff);
    let globals = client.log(|log| log.globals.clone());
    let position = |interface: &str| {
        let found = globals.iter().position(|global| global == interface);
        found.unwrap_or_else(|| panic!("{interface} is not announced"))
    };
    let seat = position("wl_seat");
    // The manager for input methods is for those alone, who see it here with the others.
    for manager in ["wl_data_device_manager", "zwp_primary_selection_device_manager_v1", "zwp_text_input_manager_v3"] {
        assert!(position(manager) < seat, "{manager} is announced after wl_seat: {globals:?}");
    }
}
