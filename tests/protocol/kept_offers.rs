//! Clients that keep the offers of selections they are made because they get the keyboard. The limits
//! are in `src/limits.rs`.

use std::sync::mpsc::channel;

use super::client::{Client, State};
use super::{Fixture, BLUE, BTN_LEFT, RED};

/// Offers a client can keep of those that are for something it did (`MAX_OFFERS`).
const MAX_OFFERS: usize = 4096;
/// Those it is made because it gets the keyboard (`MAX_GIVEN_OFFERS`).
const MAX_GIVEN_OFFERS: usize = 16384;
/// How many devices a client can have, of both kinds (`MAX_SELECTION_DEVICES`).
const MAX_DEVICES: usize = 256;

/// Asks a client for something. When it answers, it has handled what it had read by then.
fn ask<T: Send + 'static>(fixture: &Fixture, client: &Client, what: fn(&mut State) -> T) -> T {
    let (answer, answered) = channel();
    client.run(move |state, _| answer.send(what(state)).unwrap());
    let told = std::cell::RefCell::new(None);
    fixture.wait("the client to answer", || {
        *told.borrow_mut() = answered.try_recv().ok();
        told.borrow().is_some()
    });
    told.into_inner().unwrap()
}

/// However often a client was given the keyboard, it can copy something of its own.
pub fn given_with_the_keyboard() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 50, 50, RED);
    let (second, two) = fixture.client_with_window("two", 50, 50, BLUE);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| {
        state.copy(qh, "offered");
        state.select(qh, "offered");
    });
    fixture.wait("the own selections", || first.log(|log| !log.clipboard.is_empty() && !log.primary.is_empty()));
    // More of either kind than would count.
    for i in 1..=MAX_OFFERS + 1 {
        fixture.compositor.activate(two.id);
        fixture.compositor.activate(one.id);
        // Clients that fall behind are ended for other reasons.
        if i % 10 == 0 {
            fixture.wait("the offers", || second.log(|log| log.clipboard.len() == i && log.primary.len() == i));
            fixture.wait("the keyboard", || first.log(|log| log.keyboard_entered.len() == i + 1));
            [&first, &second].into_iter().for_each(|client| ask(&fixture, client, |_| ()));
        }
    }
    fixture.compositor.activate(two.id);
    fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
    let kept = ask(&fixture, &second, |state| (state.offers.len(), state.primary_offers.len()));
    assert_eq!(kept, (MAX_OFFERS + 2, MAX_OFFERS + 2));

    // The test client has one text for both.
    second.run(|state, qh| {
        state.copy(qh, "own");
        state.select(qh, "own");
    });
    let is_own = |texts: &[String]| texts.last().is_some_and(|text| text == "own");
    fixture.wait("the own copies", || second.log(|log| is_own(&log.clipboard) && is_own(&log.primary)));
    assert!(second.is_connected());
}

/// A client can take the keyboard from another one and give it back as often as it likes, with menus of
/// a window that was pressed but not activated. What the other one keeps of that has an end, but it
/// stays connected, and is told the selections again once it destroys what it has.
pub fn given_by_the_menus_of_another_client() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| {
        state.grab_popups = true;
        state.copy(qh, "offered");
        state.select(qh, "offered");
    });
    fixture.wait("the own selections", || first.log(|log| !log.clipboard.is_empty() && !log.primary.is_empty()));
    second.run(|state, qh| {
        // It has one of each.
        for _ in 0..MAX_DEVICES / 2 - 1 {
            state.another_data_device(qh);
            state.another_primary_device(qh);
        }
    });
    fixture.settle();
    fixture.compositor.activate(two.id);
    fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();

    let kept = |state: &mut State| state.offers.len() + state.primary_offers.len();
    let told_nothing = || second.log(|log| log.no_clipboard + log.no_primary);
    let before = told_nothing();
    let menu = || {
        let entered = second.log(|log| log.keyboard_entered.len());
        first.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
        fixture.wait("the menu to get the keyboard", || first.log(|log| log.keyboard_focus));
        first.run(|state, _| state.close_popup());
        fixture.wait("the keyboard to come back", || second.log(|log| log.keyboard_entered.len() > entered));
        fixture.settle();
    };
    for times in 2..=MAX_GIVEN_OFFERS / MAX_DEVICES {
        menu();
        assert_eq!(ask(&fixture, &second, kept), times * MAX_DEVICES);
    }
    assert_eq!(told_nothing(), before);
    menu();
    assert_eq!(ask(&fixture, &second, kept), MAX_GIVEN_OFFERS);
    assert_eq!(told_nothing(), before + MAX_DEVICES);

    // What it copies itself it is told all the same.
    second.run(|state, qh| state.copy(qh, "own copy"));
    fixture.wait("the own copy", || second.log(|log| log.clipboard.last().is_some_and(|text| text == "own copy")));

    second.run(|state, _| {
        state.offers.drain(..).for_each(|offer| offer.destroy());
        state.primary_offers.drain(..).for_each(|offer| offer.destroy());
    });
    fixture.settle();
    menu();
    assert_eq!(ask(&fixture, &second, kept), MAX_DEVICES);
    assert_eq!(told_nothing(), before + MAX_DEVICES);
    assert!(second.is_connected());
}
