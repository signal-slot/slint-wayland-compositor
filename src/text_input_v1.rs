//! The text fields of clients that know text-input-v1 and nothing newer, like the programs of
//! Qt 6.4 to 6.6.
//!
//! This only translates: which text input is active and what is known about it is in
//! [`TextInputs`], next to those of text-input-v3, so that nobody else sees a difference.
//!
//! Version 2 is not offered, although Qt has that as well: Qt 6.7 and later prefer it to
//! version 3, and it would take the text fields of those programs away from there. Version 1
//! comes last for them (`QWaylandDisplay::checkTextInputProtocol()`).
//!
//! What is different from version 3:
//!
//! - A text input is activated for a surface, and stays that until its client says otherwise.
//!   It is told `enter` and `leave` when it is typed into and when not, instead of whenever the
//!   keyboard comes and goes.
//! - Not every client says when it is done with telling its state (Chromium never does): that
//!   counts from `commit_state` or `reset` on, and otherwise from the end of the turn.
//! - Every string is applied at once, there is no `done`.
//! - Clients may ignore a string whose serial is older than what they did since (weston-editor
//!   does after `reset` and `enter`). What an input method types therefore waits until the end of
//!   the turn, for a newer state that is there to be read already.
//! - Objects are never destroyed before their client disconnects. That is why only those that
//!   are activated are kept.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use smithay::reexports::wayland_protocols::wp::text_input::zv1::server::{
    zwp_text_input_manager_v1::{self, ZwpTextInputManagerV1},
    zwp_text_input_v1::{self, ContentPurpose as OldPurpose, PreeditStyle, ZwpTextInputV1},
};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

use crate::input_method::Typed;
use crate::state::State;
use crate::text_input::{
    char_boundary, pieces, ActiveTextInput, Edit, Pending, SurroundingText, TextInputObject, TextInputs, MAX_TEXT,
    MAX_TEXT_INPUTS,
};

/// What a `zwp_text_input_v1` keeps, activated or not.
#[derive(Default)]
pub struct OldData {
    /// The one its client gave its state last, which goes with every string.
    serial: AtomicU32,
    /// The client is Qt, see [`send()`].
    is_qt: AtomicBool,
}

/// The text inputs that are activated, whether or not their surface has the keyboard.
#[derive(Default)]
pub struct OldTextInputs {
    /// Oldest first. A surface has one at the most.
    activated: Vec<(ZwpTextInputV1, WlSurface)>,
    /// What the client of the active one said since its state was applied.
    pending: Option<Pending>,
    /// What an input method typed into the active one in this turn, oldest first.
    typed: Vec<Typed>,
    /// Its surface is gone, which it is still to be told.
    left: Option<ZwpTextInputV1>,
    /// The active one was told `enter` and has sent no `reset` since.
    entered: bool,
}

impl OldTextInputs {
    /// The surface of the active text input is gone. Its client may be about to go with all its
    /// objects, which is no time to tell it.
    pub fn leave_later(&mut self, object: &ZwpTextInputV1) {
        self.left = Some(object.clone());
    }

    pub fn forget_pending(&mut self) {
        self.pending = None;
    }

    pub fn forget_typed(&mut self) {
        self.typed.clear();
    }

    pub fn surface_destroyed(&mut self, surface: &WlSurface) {
        self.activated.retain(|(_, of)| of != surface);
    }

    fn tell_left(&mut self) {
        if let Some(object) = self.left.take().filter(|object| object.is_alive()) {
            object.leave();
        }
    }
}

/// Changes the text of a text input, and returns what of it was done.
pub fn send<'a>(object: &ZwpTextInputV1, mut edit: Edit<'a>, surrounding: Option<&SurroundingText>) -> Edit<'a> {
    let Some(data) = object.data::<OldData>() else { return edit };
    let serial = data.serial.load(Relaxed);
    let (start, end, cursor) = surrounding.map_or((0, 0, 0), |surrounding| {
        let (start, end) = surrounding.selection();
        (start, end, surrounding.cursor)
    });
    // One range is all that can be deleted, with what is selected in it. Rather nothing than
    // text that is to stay.
    if start != end && !edit.replaces_selection() {
        (edit.delete_before, edit.delete_after) = (0, 0);
    }
    let deletes = (edit.delete_before, edit.delete_after) != (0, 0);
    if deletes {
        // Within the surrounding text, so all of this is small.
        let (index, length) = if data.is_qt.load(Relaxed) {
            // Qt (6.4 to 6.7 at least) takes the two numbers for what is to go before and after
            // the selection, and would delete as much after it as before.
            (-(edit.delete_before as i64), edit.delete_after)
        } else {
            let from = start as i64 - edit.delete_before as i64;
            (from - cursor as i64, edit.delete_before + (end - start) + edit.delete_after)
        };
        object.delete_surrounding_text(index as i32, length as u32);
    }
    let mut pieces = pieces(edit.commit).peekable();
    if deletes && pieces.peek().is_none() {
        // Deleting is a part of this event.
        object.commit_string(serial, String::new());
    }
    for piece in pieces {
        object.commit_string(serial, piece.into());
    }
    let (text, cursor) = edit.preedit.as_ref().map_or(("", None), |preedit| (preedit.text, preedit.cursor));
    let text = &text[..char_boundary(text, MAX_TEXT)];
    if !text.is_empty() {
        object.preedit_styling(0, text.len() as u32, PreeditStyle::Underline);
        object.preedit_cursor(cursor.map_or(-1, |(_, end)| char_boundary(text, end) as i32));
    }
    // A string has taken away the preedit text before it. What would be left of this one when
    // the text field is left is nothing, as with version 3.
    if !text.is_empty() || (!deletes && edit.commit.is_empty()) {
        object.preedit_string(serial, text.into(), String::new());
    }
    edit
}

fn purpose(purpose: WEnum<OldPurpose>) -> ContentPurpose {
    // The numbers are not those of version 3, which has one more in between.
    match purpose {
        WEnum::Value(OldPurpose::Alpha) => ContentPurpose::Alpha,
        WEnum::Value(OldPurpose::Digits) => ContentPurpose::Digits,
        WEnum::Value(OldPurpose::Number) => ContentPurpose::Number,
        WEnum::Value(OldPurpose::Phone) => ContentPurpose::Phone,
        WEnum::Value(OldPurpose::Url) => ContentPurpose::Url,
        WEnum::Value(OldPurpose::Email) => ContentPurpose::Email,
        WEnum::Value(OldPurpose::Name) => ContentPurpose::Name,
        WEnum::Value(OldPurpose::Password) => ContentPurpose::Password,
        WEnum::Value(OldPurpose::Date) => ContentPurpose::Date,
        WEnum::Value(OldPurpose::Time) => ContentPurpose::Time,
        WEnum::Value(OldPurpose::Datetime) => ContentPurpose::Datetime,
        WEnum::Value(OldPurpose::Terminal) => ContentPurpose::Terminal,
        _ => ContentPurpose::Normal,
    }
}

impl TextInputs {
    fn is_active(&self, object: &ZwpTextInputV1) -> bool {
        self.active.as_ref().is_some_and(|active| active.object == TextInputObject::V1(object.clone()))
    }

    fn activate_old(&mut self, object: &ZwpTextInputV1, surface: WlSurface) {
        let has_focus = self.focus.as_ref() == Some(&surface);
        // A client with version 3 is served there.
        if has_focus && matches!(&self.active, Some(ActiveTextInput { object: TextInputObject::V3(_), .. })) {
            return;
        }
        // The last one counts. The one before is told, unless it is the same.
        if has_focus != self.is_active(object) {
            self.deactivate();
        }
        let activated = &mut self.old.activated;
        activated.retain(|(other, of)| other != object && *of != surface);
        let mut of_client = activated.iter().filter(|(other, _)| other.id().same_client_as(&object.id()));
        if of_client.clone().count() >= MAX_TEXT_INPUTS {
            let oldest = of_client.next().map(|(oldest, _)| oldest.clone());
            activated.retain(|(other, _)| Some(other) != oldest.as_ref());
            if oldest.is_some_and(|oldest| self.is_active(&oldest)) {
                self.deactivate();
            }
        }
        self.old.activated.push((object.clone(), surface.clone()));
        if has_focus {
            self.enter_old(object.clone(), &surface);
        }
    }

    /// The keyboard has come to a surface: if a text input of this protocol is activated for
    /// it, that is typed into. Qt does not ask again when the keyboard comes back at once.
    pub fn resume_old(&mut self) {
        let Some(focus) = self.focus.clone() else { return };
        let activated = self.old.activated.iter().find(|(_, surface)| *surface == focus);
        if let Some(object) = activated.map(|(object, _)| object.clone()) {
            self.enter_old(object, &focus);
        }
    }

    fn enter_old(&mut self, object: ZwpTextInputV1, surface: &WlSurface) {
        self.send_typed();
        self.old.tell_left();
        object.enter(surface);
        self.old.forget_pending();
        let object = TextInputObject::V1(object);
        // Qt answers this with its state and a `reset`, which is not for another text field, nor what
        // was asked for before.
        self.old.entered = true;
        self.take_question(&object);
        self.start(object);
        self.update(Pending {
            // What the protocol wants to be assumed as long as the client says nothing.
            content_type: Some((
                ContentHint::Completion | ContentHint::Spellcheck | ContentHint::AutoCapitalization,
                ContentPurpose::Normal,
            )),
            ..Pending::default()
        });
    }

    fn deactivate_old(&mut self, object: &ZwpTextInputV1) {
        self.old.activated.retain(|(other, _)| other != object);
        if self.is_active(object) {
            self.deactivate();
        }
    }

    /// Gives up the text input of this protocol that is active, for one of version 3.
    pub fn drop_old(&mut self) {
        if let Some(ActiveTextInput { object: TextInputObject::V1(object), .. }) = &self.active {
            let object = object.clone();
            self.deactivate_old(&object);
        }
    }

    /// Does what is left to be done at the end of a turn.
    pub fn settle_old(&mut self) {
        self.old.tell_left();
        self.apply_old();
        self.send_typed();
    }

    /// Keeps what an input method typed for `send_typed()`.
    pub fn keep_typed(&mut self, mut typed: Typed) {
        if self.active.as_ref().is_some_and(|active| active.surrounding.is_none()) {
            // Nobody knew what is there to be deleted, whatever the client says meanwhile.
            (typed.delete_before, typed.delete_after) = (0, 0);
        }
        self.old.typed.push(typed);
    }

    /// Sends what an input method typed, with the serial of the last state that was read.
    pub fn send_typed(&mut self) {
        for typed in std::mem::take(&mut self.old.typed) {
            self.apply_typed_now(typed);
        }
    }

    /// Whether the client says that there is another text than the one that was typed into.
    fn has_other_text(&self) -> bool {
        let known = self.active.as_ref().and_then(|active| active.surrounding.as_ref());
        let said = self.old.pending.as_ref().and_then(|pending| pending.surrounding.as_ref());
        known.is_some() && said.is_some_and(|said| said.as_ref() != known)
    }

    fn apply_old(&mut self) {
        if self.has_other_text() {
            self.send_typed();
        }
        let Some(mut pending) = self.old.pending.take() else { return };
        // The client does not say who changed its text. If it is what was typed, it is as
        // expected.
        if let (Some(now), Some(active)) = (&pending.surrounding, &self.active) {
            if active.surrounding.is_some() && active.surrounding != *now {
                pending.cause = Some(ChangeCause::Other);
            }
        }
        self.update(pending);
    }

    fn request_old(&mut self, object: &ZwpTextInputV1, data: &OldData, request: zwp_text_input_v1::Request) {
        use zwp_text_input_v1::Request;
        match request {
            // There is one seat.
            Request::Activate { surface, .. } => return self.activate_old(object, surface),
            Request::Deactivate { .. } => return self.deactivate_old(object),
            Request::CommitState { serial } => {
                // What was typed into another text goes with the serial of that one, by which the
                // client can tell.
                if self.is_active(object) && self.has_other_text() {
                    self.send_typed();
                }
                data.serial.store(serial, Relaxed);
            }
            // No other client sends this without being told to by its user.
            Request::SetPreferredLanguage { .. } => data.is_qt.store(true, Relaxed),
            _ => {}
        }
        if !self.is_active(object) {
            return;
        }
        let pending = self.old.pending.get_or_insert_default();
        match request {
            Request::SetSurroundingText { text, cursor, anchor } => {
                // Numbers that are too large are no position in the text.
                let [cursor, anchor] = [cursor, anchor].map(|index| i32::try_from(index).unwrap_or(-1));
                pending.surrounding = Some(SurroundingText::new(text, cursor, anchor));
            }
            Request::SetContentType { hint, purpose: old } => {
                // The bits are those of version 3. Those that are known count.
                let hint = ContentHint::from_bits_truncate(hint.into());
                pending.content_type = Some((hint, purpose(old)));
            }
            Request::SetCursorRectangle { x, y, width, height } => {
                pending.rectangle = Some(((x, y).into(), width.max(0), height.max(0)));
            }
            Request::CommitState { .. } => self.apply_old(),
            // Also between two text fields of one window, which Qt does not tell otherwise.
            Request::Reset => {
                let mut asked = self.take_question(&TextInputObject::V1(object.clone()));
                if let Some(asked) = asked.take_if(|asked| asked.is_same_field(self.old.pending.as_ref())) {
                    let said = self.old.pending.take().unwrap_or_default();
                    return self.take_answer(asked, said);
                }
                // It was typed into the text field as it was before.
                self.old.forget_typed();
                self.apply_old();
                self.restart();
                match asked {
                    Some(asked) => {
                        self.end_preedit(&asked);
                        self.take_answer(asked, Pending::default());
                    }
                    None => self.doubt.is_new = !std::mem::take(&mut self.old.entered) && data.is_qt.load(Relaxed),
                }
            }
            // Whether there is a keyboard to be seen is up to the UI, which goes by whether
            // there is a text field.
            _ => {}
        }
    }

    fn destroyed_old(&mut self, object: &ZwpTextInputV1) {
        self.old.left.take_if(|left| left == object);
        self.old.activated.retain(|(other, _)| other != object);
        if self.is_active(object) {
            self.end();
        }
    }
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpTextInputManagerV1, _>(1, ());
}

impl GlobalDispatch<ZwpTextInputManagerV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwpTextInputManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }
}

impl Dispatch<ZwpTextInputManagerV1, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV1,
        request: zwp_text_input_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_text_input_manager_v1::Request::CreateTextInput { id } = request {
            data_init.init(id, OldData::default());
        }
    }
}

impl Dispatch<ZwpTextInputV1, OldData> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        object: &ZwpTextInputV1,
        request: zwp_text_input_v1::Request,
        data: &OldData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        state.text_inputs.request_old(object, data, request);
    }

    fn destroyed(state: &mut Self, _: ClientId, object: &ZwpTextInputV1, _: &OldData) {
        state.text_inputs.destroyed_old(object);
    }
}
