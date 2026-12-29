//! Drags and selections whose source is gone: destroyed by its client, which is how Qt cancels a
//! drag, or with it.

use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};

use super::*;

/// Drags with an icon from the first of two windows, which are next to each other.
struct DragOverTarget {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
}

impl DragOverTarget {
    /// The target has said by then that it takes what is dragged, so that the end is a drop unless
    /// something keeps it from being one.
    fn new() -> Self {
        Self::with_actions(DndAction::Copy)
    }

    /// The same with these actions to choose from.
    fn with_actions(actions: DndAction) -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let compositor = &fixture.compositor;
        compositor.set_item_position(one.id, 0.0, 0.0);
        compositor.set_item_position(two.id, 300.0, 0.0);
        source.run(move |state, _| state.drag_actions = actions);
        drag_with_icon(&fixture, &source, &one);
        compositor.pointer_motion(one.id, 350.0, 60.0);
        fixture.wait("the drag over the target", || target.log(|log| !log.drag.is_empty()));
        fixture.settle();
        Self { fixture, source, one, target }
    }

    /// Expects the drag to be over for the UI and the target, with the button still down.
    fn expect_end_without_drop(fixture: &Fixture, target: &Client) {
        fixture.wait("the drag to end", || !fixture.drag.borrow().active);
        assert!(fixture.drag.borrow().icon.is_none());
        fixture.wait("the drag to leave", || target.log(|log| log.drag.len() > 1));
        assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
        // Nobody gets the pointer before the button is up.
        fixture.settle();
        assert!(target.log(|log| log.pointer.is_empty()));

        fixture.compositor.pointer_button(BTN_LEFT, false);
        let entered = |event: &PointerEvent| matches!(event, PointerEvent::Enter(..));
        fixture.wait("the pointer", || target.log(|log| log.pointer.iter().any(entered)));
        fixture.settle();
        assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
        assert!(target.log(|log| log.dropped.is_empty()));
        assert!(!target.log(|log| log.pointer.iter().any(|event| matches!(event, PointerEvent::Button(..)))));
        assert!(target.is_connected());
    }
}

pub fn drag_ends_when_its_source_is_destroyed() {
    let drag = DragOverTarget::new();
    drag.source.run(|state, _| state.sources[0].destroy());
    DragOverTarget::expect_end_without_drop(&drag.fixture, &drag.target);

    // The next drag is one like any other.
    let DragOverTarget { fixture, source, one, target } = &drag;
    drag_with_icon(fixture, source, one);
    fixture.compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the next drag over the target", || target.log(|log| log.drag.len() == 3));
    fixture.settle();
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    assert_eq!(target.log(|log| log.dropped.clone()), ["dragged"]);
    assert!(source.is_connected());
}

pub fn drag_ends_when_its_client_disconnects() {
    let DragOverTarget { fixture, source, target, .. } = DragOverTarget::new();
    drop(source);
    DragOverTarget::expect_end_without_drop(&fixture, &target);
}

pub fn drag_ends_over_the_window_it_is_from() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    drag_with_icon(&fixture, &client, &one);
    fixture.compositor.pointer_motion(one.id, 30.0, 40.0);
    fixture.wait("the drag over the window", || client.log(|log| !log.drag.is_empty()));
    fixture.settle();

    client.run(|state, _| state.sources[0].destroy());
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(client.log(|log| log.drag.clone()), ["enter 30 40", "leave"]);
    assert!(client.log(|log| log.dropped.is_empty()));
    assert!(client.is_connected());
}

pub fn drag_ends_over_nothing() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    drag_with_icon(&fixture, &client, &one);
    fixture.compositor.pointer_motion(one.id, 500.0, 500.0);

    client.run(|state, _| state.sources[0].destroy());
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    assert!(fixture.drag.borrow().icon.is_none());
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert!(client.log(|log| log.drag.is_empty()));
    assert!(client.is_connected());
}

pub fn drag_goes_on_when_another_source_is_destroyed() {
    let DragOverTarget { fixture, source, target, .. } = DragOverTarget::new();
    // Of the same client, and of the target.
    for client in [&source, &target] {
        client.run(|state, qh| {
            state.copy(qh, "copied");
            state.sources.last().unwrap().destroy();
        });
    }
    fixture.settle();
    assert!(fixture.drag.borrow().active);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "drop", "leave"]);
}

pub fn drop_arrives_when_the_source_is_destroyed_after_it() {
    let DragOverTarget { fixture, source, target, .. } = DragOverTarget::new();
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    source.run(|state, _| state.sources[0].destroy());
    fixture.settle();
    assert_eq!(target.log(|log| log.dropped.clone()), ["dragged"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "drop", "leave"]);
    let drag = fixture.drag.borrow().clone();
    assert!(!drag.active && drag.icon.is_none());
    assert!(source.is_connected() && target.is_connected());
}

/// Has the target get a drop without finishing by itself, and then ask for something. Returns the
/// code of the protocol error that ends it, if any.
///
/// It has chosen to copy, and what is dragged can be moved as well.
fn after_drop(drag: &DragOverTarget, ask: fn(&WlDataOffer)) -> Option<u32> {
    let offer = keep_drag_offer(drag);
    drag.fixture.compositor.pointer_button(BTN_LEFT, false);
    drag.fixture.wait("the drop", || drag.target.log(|log| log.drag == ["enter 50 60", "drop", "leave"]));
    drag.fixture.wait("the source to know", || told_to_source(drag).last().unwrap() == "drop performed");
    error_of(drag, offer, ask)
}

/// Takes the offer from the target, which then does nothing about a drop.
fn keep_drag_offer(drag: &DragOverTarget) -> WlDataOffer {
    let (send, offers) = channel();
    drag.target.run(move |state, _| send.send(state.drag_offer.take().unwrap()).unwrap());
    drag.fixture.settle();
    offers.try_recv().expect("an offer")
}

fn error_of(drag: &DragOverTarget, offer: WlDataOffer, ask: fn(&WlDataOffer)) -> Option<u32> {
    let (send, errors) = channel();
    let connection = drag.target.connection.clone();
    drag.target.run(move |_, _| {
        ask(&offer);
        let _ = connection.roundtrip();
        send.send(connection.protocol_error().map(|error| error.code)).unwrap();
    });
    let error = RefCell::new(None);
    drag.fixture.wait("the answer", || errors.try_recv().map(|answer| *error.borrow_mut() = answer).is_ok());
    drag.fixture.settle();
    error.into_inner()
}

fn drag_that_can_be_moved() -> DragOverTarget {
    DragOverTarget::with_actions(DndAction::Copy | DndAction::Move)
}

fn told_to_source(drag: &DragOverTarget) -> Vec<String> {
    drag.source.log(|log| log.source.clone())
}

/// Lets go of the target as well, after which nothing more is to come, and compares what the source
/// was told all in all.
fn expect_told(drag: DragOverTarget, expected: &[&str]) {
    let DragOverTarget { fixture, source, target, .. } = drag;
    if target.is_connected() {
        fixture.disconnect(target);
    }
    fixture.settle();
    assert_eq!(source.log(|log| log.source.clone()), expected);
    assert!(source.is_connected());
}

const INVALID_FINISH: Option<u32> = Some(wl_data_offer::Error::InvalidFinish as u32);

/// Or the source would wait for good, and keep what it offers.
pub fn source_hears_of_a_target_that_finishes_without_a_type() {
    let drag = drag_that_can_be_moved();
    let error = after_drop(&drag, |offer| {
        offer.accept(0, None);
        offer.finish();
    });
    assert_eq!(error, INVALID_FINISH);
    expect_told(drag, &["action 1", "drop performed", "cancelled"]);
}

pub fn source_hears_of_a_target_that_finishes_without_an_action() {
    let drag = drag_that_can_be_moved();
    let error = after_drop(&drag, |offer| {
        offer.set_actions(DndAction::empty(), DndAction::empty());
        offer.finish();
    });
    assert_eq!(error, INVALID_FINISH);
    expect_told(drag, &["action 1", "drop performed", "action 0", "cancelled"]);
}

/// An error in another request ends the target just the same.
pub fn source_hears_of_a_target_that_prefers_two_actions() {
    let drag = drag_that_can_be_moved();
    let both = |offer: &WlDataOffer| offer.set_actions(DndAction::all(), DndAction::Copy | DndAction::Move);
    assert_eq!(after_drop(&drag, both), Some(wl_data_offer::Error::InvalidAction as u32));
    expect_told(drag, &["action 1", "drop performed", "cancelled"]);
}

pub fn source_hears_of_a_target_that_goes_without_finishing() {
    let drag = drag_that_can_be_moved();
    assert_eq!(after_drop(&drag, |_| ()), None);
    expect_told(drag, &["action 1", "drop performed", "cancelled"]);
}

/// The first time counts.
pub fn source_hears_nothing_more_of_a_target_that_finishes_twice() {
    let drag = drag_that_can_be_moved();
    let error = after_drop(&drag, |offer| {
        offer.finish();
        offer.finish();
    });
    assert_eq!(error, INVALID_FINISH);
    expect_told(drag, &["action 1", "drop performed", "finished"]);
}

/// The target may accept something else until it finishes, but nothing after it.
pub fn source_hears_nothing_more_of_a_target_that_goes_on_after_it_finished() {
    let drag = drag_that_can_be_moved();
    let error = after_drop(&drag, |offer| {
        offer.accept(0, None);
        offer.accept(0, Some("text/plain;charset=utf-8".into()));
        offer.finish();
        offer.set_actions(DndAction::Move, DndAction::Move);
        offer.accept(0, None);
        offer.destroy();
    });
    assert_eq!(error, None);
    expect_told(drag, &["action 1", "drop performed", "finished"]);
}

/// The drag goes on without that target, and ends over nothing.
pub fn source_hears_once_of_a_target_that_finishes_before_the_drop() {
    let drag = drag_that_can_be_moved();
    let offer = keep_drag_offer(&drag);
    assert_eq!(error_of(&drag, offer, |offer| offer.finish()), INVALID_FINISH);
    assert_eq!(told_to_source(&drag), ["action 1"]);
    drag.fixture.compositor.pointer_button(BTN_LEFT, false);
    drag.fixture.wait("the end", || told_to_source(&drag).len() > 1);
    expect_told(drag, &["action 1", "cancelled"]);
}

/// The two kinds of selection.
#[derive(Clone, Copy)]
enum Kind {
    Clipboard,
    Primary,
}

impl Kind {
    fn offer(self, client: &Client, text: &'static str) {
        client.run(move |state, qh| match self {
            Kind::Clipboard => state.copy(qh, text),
            Kind::Primary => state.select(qh, text),
        });
    }

    /// What the client has read of the others, and how often it was told that there is nothing.
    fn told(self, client: &Client) -> (Vec<String>, usize) {
        client.log(|log| match self {
            Kind::Clipboard => (log.clipboard.clone(), log.no_clipboard),
            Kind::Primary => (log.primary.clone(), log.no_primary),
        })
    }

    fn destroy_first_source(self, client: &Client) {
        client.run(move |state, _| match self {
            Kind::Clipboard => state.sources[0].destroy(),
            Kind::Primary => state.primary_sources[0].destroy(),
        });
    }
}

fn give_keyboard(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
}

/// Has the first of two clients offer these texts one after the other, and gives the keyboard to
/// the second, which reads the last of them.
fn offered_to_second(kind: Kind, texts: &[&'static str]) -> (Fixture, Client, Client) {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    give_keyboard(&fixture, &first, &one);
    texts.iter().for_each(|text| kind.offer(&first, text));
    fixture.settle();
    give_keyboard(&fixture, &second, &two);
    fixture.wait("the text to arrive", || !kind.told(&second).0.is_empty());
    assert_eq!(kind.told(&second).0, [*texts.last().unwrap()]);
    (fixture, first, second)
}

/// Expects the second client to be told once that there is nothing to paste, and nothing else.
fn expect_empty(kind: Kind, lose: impl FnOnce(Client) -> Option<Client>) {
    let (fixture, first, second) = offered_to_second(kind, &["offered"]);
    let before = kind.told(&second).1;
    let _first = lose(first);
    fixture.wait("the selection to be empty", || kind.told(&second).1 > before);
    fixture.settle();
    assert_eq!(kind.told(&second), (vec!["offered".to_string()], before + 1));
    assert!(second.is_connected());
}

fn source_destroyed(kind: Kind) {
    expect_empty(kind, |client| {
        kind.destroy_first_source(&client);
        Some(client)
    });
}

fn client_disconnected(kind: Kind) {
    expect_empty(kind, |client| {
        drop(client);
        None
    });
}

pub fn clipboard_is_empty_when_its_source_is_destroyed() {
    source_destroyed(Kind::Clipboard);
}

pub fn clipboard_is_empty_when_its_client_disconnects() {
    client_disconnected(Kind::Clipboard);
}

pub fn primary_selection_is_empty_when_its_source_is_destroyed() {
    source_destroyed(Kind::Primary);
}

pub fn primary_selection_is_empty_when_its_client_disconnects() {
    client_disconnected(Kind::Primary);
}

pub fn selection_stays_when_another_source_is_destroyed() {
    for kind in [Kind::Clipboard, Kind::Primary] {
        let (fixture, first, second) = offered_to_second(kind, &["replaced", "offered"]);
        let before = kind.told(&second);
        // The one that was replaced, as clients do when they are told so.
        kind.destroy_first_source(&first);
        fixture.settle();
        assert_eq!(kind.told(&second), before);
        assert!(first.is_connected());
    }
}

const BOTH: [Kind; 2] = [Kind::Clipboard, Kind::Primary];

/// The first client has the keyboard and owns both selections. Its window goes, so the second
/// client gets the keyboard and is offered both, while the sources of the first are still there.
fn owner_without_window() -> (Fixture, Client, Client, Toplevel) {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    give_keyboard(&fixture, &first, &one);
    BOTH.iter().for_each(|kind| kind.offer(&first, "offered"));
    fixture.settle();
    assert!(!second.log(|log| log.keyboard_focus));

    first.run(|state, _| state.close());
    // Nobody but the compositor hands it on.
    fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
    fixture.wait("both texts to arrive", || BOTH.iter().all(|kind| !kind.told(&second).0.is_empty()));
    fixture.settle();
    assert!(BOTH.iter().all(|kind| kind.told(&second).0 == ["offered"]));
    (fixture, first, second, two)
}

/// The first client destroys both sources and stays, or goes without doing that.
fn lose_both(fixture: &Fixture, first: Client, disconnect: bool) -> Option<Client> {
    if disconnect {
        // The caller may expect that nothing comes of it, which says nothing before it is noticed.
        fixture.disconnect(first);
        return None;
    }
    BOTH.iter().for_each(|kind| kind.destroy_first_source(&first));
    Some(first)
}

fn expect_both_empty(disconnect: bool) {
    let (fixture, first, second, _) = owner_without_window();
    let before = BOTH.map(|kind| kind.told(&second).1);
    let _first = lose_both(&fixture, first, disconnect);
    fixture.wait("both selections to be empty", || {
        BOTH.iter().zip(before).all(|(kind, before)| kind.told(&second).1 > before)
    });
    fixture.settle();
    for (kind, before) in BOTH.iter().zip(before) {
        assert_eq!(kind.told(&second), (vec!["offered".to_string()], before + 1));
    }
    assert!(second.log(|log| log.keyboard_focus));
    assert!(second.is_connected());
}

pub fn both_selections_are_empty_when_a_windowless_owner_destroys_its_sources() {
    expect_both_empty(false);
}

pub fn both_selections_are_empty_when_a_windowless_owner_disconnects() {
    expect_both_empty(true);
}

/// Has the second client, or a third one, set both selections before the sources of the first one
/// end, and expects them to stay.
fn expect_newer_kept(by_third: bool, disconnect: bool) {
    let (fixture, first, second, two) = owner_without_window();
    let third = by_third.then(|| {
        let (third, three) = fixture.client_with_window("three", 100, 100, RED);
        give_keyboard(&fixture, &third, &three);
        BOTH.iter().for_each(|kind| kind.offer(&third, "newer"));
        fixture.settle();
        give_keyboard(&fixture, &second, &two);
        third
    });
    if third.is_none() {
        BOTH.iter().for_each(|kind| kind.offer(&second, "newer"));
    }
    let has_newer =
        |client: &Client| BOTH.iter().all(|kind| kind.told(client).0.last().is_some_and(|text| text == "newer"));
    fixture.wait("the newer text", || has_newer(&second));
    fixture.settle();
    let before = BOTH.map(|kind| kind.told(&second));

    let _first = lose_both(&fixture, first, disconnect);
    fixture.settle();
    assert_eq!(BOTH.map(|kind| kind.told(&second)), before);
    // Whoever comes next is offered them, too.
    let (next, last) = fixture.client_with_window("next", 100, 100, RED);
    give_keyboard(&fixture, &next, &last);
    fixture.wait("the newer text for the next client", || has_newer(&next));
    assert!(second.is_connected());
}

pub fn newer_selections_of_the_next_client_stay_when_the_old_sources_are_destroyed() {
    expect_newer_kept(false, false);
}

pub fn newer_selections_of_the_next_client_stay_when_the_old_owner_disconnects() {
    expect_newer_kept(false, true);
}

pub fn newer_selections_of_a_third_client_stay_when_the_old_sources_are_destroyed() {
    expect_newer_kept(true, false);
}

pub fn newer_selections_of_a_third_client_stay_when_the_old_owner_disconnects() {
    expect_newer_kept(true, true);
}
