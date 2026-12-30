//! Input methods that run as clients (input-method-v2), like an on-screen keyboard that is a
//! program of its own.
//!
//! [`InputMethod`] tells the one that is connected about the text field that is typed into,
//! and collects what it types until that is committed. `TextInputs` owns it: it tells about
//! every change and applies what comes back, in the same way as what the UI types.
//!
//! smithay has this protocol too, but only together with its text-input-v3, which is not used
//! here (see `crate::text_input`).

use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose,
};
use smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::{self, ZwpInputMethodManagerV2},
    zwp_input_method_v2::{self, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource as _,
};
use smithay::wayland::compositor::give_role;

use crate::state::{ClientState, State};
use crate::text_input::{ActiveTextInput, SurroundingText};

const POPUP_ROLE: &str = "zwp_input_popup_surface_v2";

/// What an input method has requested and not committed yet. A request replaces the one of its
/// kind before it, so this holds no more than a message each.
#[derive(Debug, Default, PartialEq)]
pub struct Typed {
    /// Lengths in bytes, not checked against anything.
    pub delete_before: u32,
    pub delete_after: u32,
    pub commit: String,
    /// The text, and begin and end of the cursor in bytes as the client sent them.
    pub preedit: Option<(String, i32, i32)>,
}

/// What the input method knows about the text field that is typed into.
#[derive(PartialEq)]
struct Told {
    session: u64,
    surrounding: Option<SurroundingText>,
    hint: ContentHint,
    purpose: ContentPurpose,
}

/// The `zwp_input_method_v2` that serves the seat.
struct Instance {
    object: ZwpInputMethodV2,
    /// The number of `done` events, which is the serial a commit has to have.
    serial: u32,
    /// `None` while it is not active.
    told: Option<Told>,
    pending: Typed,
    /// The text field shows preedit text of this input method.
    composing: bool,
}

/// The input method that is connected, if there is one.
#[derive(Default)]
pub struct InputMethod {
    instance: Option<Instance>,
    /// What the UI was told last about whether there is one.
    told_connected: bool,
}

impl InputMethod {
    /// Whether there is one that is in use.
    pub fn connected(&self) -> bool {
        self.instance.is_some()
    }

    /// Returns whether there is one, if that is not what it was at the last call.
    pub fn connection_change(&mut self) -> Option<bool> {
        let connected = self.connected();
        (std::mem::replace(&mut self.told_connected, connected) != connected).then_some(connected)
    }

    /// Takes an input method, unless there is one already. The other one goes on as before,
    /// and this one never gets to do anything.
    pub fn add(&mut self, object: ZwpInputMethodV2, active: Option<&ActiveTextInput>) {
        if self.instance.is_some() {
            return object.unavailable();
        }
        self.instance = Some(Instance { object, serial: 0, told: None, pending: Typed::default(), composing: false });
        self.update(active, false);
    }

    /// Whether the input method that is gone was the one in use, and left preedit text behind.
    fn remove(&mut self, object: &ZwpInputMethodV2) -> bool {
        self.instance.take_if(|instance| instance.object == *object).is_some_and(|instance| instance.composing)
    }

    /// Tells the input method what is different about the text field since the last call.
    ///
    /// Every `done` makes what the input method is about to commit obsolete, so there is none
    /// without a reason. `interrupted` is one: something else than an input method changed the
    /// text or the cursor, even if both look the same as before.
    pub fn update(&mut self, active: Option<&ActiveTextInput>, interrupted: bool) {
        let Some(instance) = &mut self.instance else { return };
        let object = &instance.object;
        let now = active.map(|active| Told {
            session: active.session,
            surrounding: active.surrounding.clone(),
            hint: active.hint,
            purpose: active.purpose,
        });
        if now == instance.told && !(interrupted && now.is_some()) {
            return;
        }
        match &now {
            Some(now) => {
                if instance.told.as_ref().is_none_or(|told| told.session != now.session) {
                    // This also resets whatever was said about the text field before.
                    object.activate();
                    instance.pending = Typed::default();
                    instance.composing = false;
                }
                // What is not repeated before a `done` counts as not known anymore.
                if let Some((text, cursor, anchor)) = now.surrounding.as_ref().map(SurroundingText::excerpt) {
                    object.surrounding_text(text.into(), cursor as u32, anchor as u32);
                    object.text_change_cause(if interrupted { ChangeCause::Other } else { ChangeCause::InputMethod });
                }
                object.content_type(now.hint, now.purpose);
            }
            None => {
                object.deactivate();
                instance.composing = false;
            }
        }
        object.done();
        instance.serial = instance.serial.wrapping_add(1);
        instance.told = now;
    }

    /// The input method that is in use, if this is it. Requests of others are ignored.
    fn instance(&mut self, object: &ZwpInputMethodV2) -> Option<&mut Instance> {
        self.instance.as_mut().filter(|instance| instance.object == *object)
    }

    /// What an input method has typed, if it is for the text field there is now. With any
    /// other serial it was meant for the text as it was before, or for another text field.
    fn commit(&mut self, object: &ZwpInputMethodV2, serial: u32) -> Option<Typed> {
        let instance = self.instance(object)?;
        let typed = std::mem::take(&mut instance.pending);
        if instance.told.is_none() || serial != instance.serial {
            return None;
        }
        instance.composing = typed.preedit.as_ref().is_some_and(|(text, ..)| !text.is_empty());
        Some(typed)
    }
}

impl GlobalDispatch<ZwpInputMethodManagerV2, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwpInputMethodManagerV2>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }

    /// An input method reads what is typed, so this is only for the connections the application
    /// chose, and not for others of the same program.
    fn can_view(client: Client, _: &()) -> bool {
        ClientState::may_be_input_method(&client)
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpInputMethodManagerV2,
        request: zwp_input_method_manager_v2::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // There is one seat.
        if let zwp_input_method_manager_v2::Request::GetInputMethod { input_method, .. } = request {
            let object = data_init.init(input_method, ());
            state.text_inputs.add_input_method(object);
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        object: &ZwpInputMethodV2,
        request: zwp_input_method_v2::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwp_input_method_v2::Request;
        let input_method = &mut state.text_inputs.input_method;
        match request {
            Request::CommitString { text } => {
                if let Some(instance) = input_method.instance(object) {
                    instance.pending.commit = text;
                }
            }
            Request::SetPreeditString { text, cursor_begin, cursor_end } => {
                if let Some(instance) = input_method.instance(object) {
                    instance.pending.preedit = Some((text, cursor_begin, cursor_end));
                }
            }
            Request::DeleteSurroundingText { before_length, after_length } => {
                if let Some(instance) = input_method.instance(object) {
                    (instance.pending.delete_before, instance.pending.delete_after) = (before_length, after_length);
                }
            }
            Request::Commit { serial } => {
                if let Some(typed) = input_method.commit(object, serial) {
                    state.text_inputs.apply_typed(typed);
                }
            }
            // The popup is not shown, but its surface cannot be used for anything else.
            Request::GetInputPopupSurface { id, surface } => {
                // Even before an error: wayland-backend panics about objects without data.
                data_init.init(id, ());
                if input_method.instance(object).is_some() && give_role(&surface, POPUP_ROLE).is_err() {
                    // The protocol demands an error and defines none.
                    object.post_error(0u32, "the surface has another role already");
                }
            }
            // Keys go on to the client with the focus, so there is no keymap to tell. The rate
            // has to be told right away: nothing repeats.
            Request::GrabKeyboard { keyboard } => data_init.init(keyboard, ()).repeat_info(0, 0),
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, object: &ZwpInputMethodV2, _: &()) {
        if state.text_inputs.input_method.remove(object) {
            // Nobody else would take the text back that was never finished.
            state.text_inputs.apply_typed(Typed::default());
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpInputPopupSurfaceV2,
        _: zwp_input_popup_surface_v2::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // There is nothing but destroying it.
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpInputMethodKeyboardGrabV2,
        _: zwp_input_method_keyboard_grab_v2::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // There is nothing but releasing it.
    }
}
