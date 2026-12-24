//! Drags and selections whose source is gone: destroyed by its client, which is how Qt cancels a
//! drag, or with it.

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
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let compositor = &fixture.compositor;
        compositor.set_item_position(one.id, 0.0, 0.0);
        compositor.set_item_position(two.id, 300.0, 0.0);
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
