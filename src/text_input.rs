//! The text fields of clients, as text-input-v3 describes them.
//!
//! [`TextInputs`] knows which text field is typed into and what the client says about it, and
//! sends it text with [`TextInputs::edit`]. It does not care where the text comes from.
//! Programs that only know the older text-input-v1 are served in `crate::text_input_v1`, which
//! feeds the same [`TextInputs`].
//!
//! smithay has this protocol too, but only as a companion of its input-method-v2: it ignores
//! what clients say while no input method client runs, while here the UI types as well.

use std::time::{Duration, Instant};

use smithay::reexports::wayland_protocols::wp::text_input::zv1::server::zwp_text_input_v1::ZwpTextInputV1;
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2, zwp_input_method_v2::ZwpInputMethodV2,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Logical, Point};

use crate::input_method::{InputMethod, Typed};
use crate::state::State;
use crate::text_input_v1::{self, OldTextInputs};

/// The text field of a client that is typed into, see [`Event::TextInputChanged`].
///
/// [`Event::TextInputChanged`]: crate::Event::TextInputChanged
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextInput {
    /// The client with the keyboard focus has a text field that takes text. Without one,
    /// everything else here is what it is by default.
    pub enabled: bool,
    /// The toplevel the text field is in.
    pub toplevel: Option<u32>,
    /// Where the text cursor is, if the client tells.
    pub cursor: Option<TextCursor>,
    /// What the text field is for.
    pub purpose: TextInputPurpose,
    /// What else the client says about the text.
    pub hints: TextInputHints,
}

/// Where the text cursor is, in logical pixels relative to the top left corner of the
/// toplevel. It can be outside of the toplevel, when the text field is in a popup.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextCursor {
    /// Left edge of the area around the cursor.
    pub x: f32,
    /// Top edge of that area.
    pub y: f32,
    /// Width of that area, which can be zero.
    pub width: f32,
    /// Height of that area.
    pub height: f32,
}

/// What a text field is for, which decides about the keys that are of use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextInputPurpose {
    /// Any text.
    #[default]
    Normal,
    /// Letters only.
    Alpha,
    /// Digits only.
    Digits,
    /// A number, with sign and decimal separator.
    Number,
    /// A phone number.
    Phone,
    /// A URL.
    Url,
    /// An email address.
    Email,
    /// The name of a person.
    Name,
    /// A password.
    Password,
    /// A password made of digits.
    Pin,
    /// A date.
    Date,
    /// A time.
    Time,
    /// A date and a time.
    DateTime,
    /// What is typed into a terminal.
    Terminal,
}

impl TextInputPurpose {
    /// The name `WaylandCompositor.text-input-purpose` has for it, like `email`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Alpha => "alpha",
            Self::Digits => "digits",
            Self::Number => "number",
            Self::Phone => "phone",
            Self::Url => "url",
            Self::Email => "email",
            Self::Name => "name",
            Self::Password => "password",
            Self::Pin => "pin",
            Self::Date => "date",
            Self::Time => "time",
            Self::DateTime => "datetime",
            Self::Terminal => "terminal",
        }
    }
}

impl From<ContentPurpose> for TextInputPurpose {
    fn from(purpose: ContentPurpose) -> Self {
        match purpose {
            ContentPurpose::Alpha => Self::Alpha,
            ContentPurpose::Digits => Self::Digits,
            ContentPurpose::Number => Self::Number,
            ContentPurpose::Phone => Self::Phone,
            ContentPurpose::Url => Self::Url,
            ContentPurpose::Email => Self::Email,
            ContentPurpose::Name => Self::Name,
            ContentPurpose::Password => Self::Password,
            ContentPurpose::Pin => Self::Pin,
            ContentPurpose::Date => Self::Date,
            ContentPurpose::Time => Self::Time,
            ContentPurpose::Datetime => Self::DateTime,
            ContentPurpose::Terminal => Self::Terminal,
            _ => Self::Normal,
        }
    }
}

/// What a client says about the text in a text field, any combination of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextInputHints {
    /// Completing words is of use.
    pub completion: bool,
    /// Correcting words is of use.
    pub spellcheck: bool,
    /// Sentences start with an upper case letter.
    pub auto_capitalization: bool,
    /// Lower case letters are preferred.
    pub lowercase: bool,
    /// Upper case letters are preferred.
    pub uppercase: bool,
    /// The case of titles is preferred.
    pub titlecase: bool,
    /// The characters are not to be shown.
    pub hidden_text: bool,
    /// The text is not to be stored.
    pub sensitive_data: bool,
    /// Latin characters only.
    pub latin: bool,
    /// The text can have several lines.
    pub multiline: bool,
}

impl From<ContentHint> for TextInputHints {
    fn from(hint: ContentHint) -> Self {
        Self {
            completion: hint.contains(ContentHint::Completion),
            spellcheck: hint.contains(ContentHint::Spellcheck),
            auto_capitalization: hint.contains(ContentHint::AutoCapitalization),
            lowercase: hint.contains(ContentHint::Lowercase),
            uppercase: hint.contains(ContentHint::Uppercase),
            titlecase: hint.contains(ContentHint::Titlecase),
            hidden_text: hint.contains(ContentHint::HiddenText),
            sensitive_data: hint.contains(ContentHint::SensitiveData),
            latin: hint.contains(ContentHint::Latin),
            multiline: hint.contains(ContentHint::Multiline),
        }
    }
}

impl TextInput {
    /// The text is not for everybody to see or not to be stored. A client that asks for a
    /// password does not always say so with a hint as well.
    pub fn is_sensitive(&self) -> bool {
        self.hints.hidden_text
            || self.hints.sensitive_data
            || matches!(self.purpose, TextInputPurpose::Password | TextInputPurpose::Pin)
    }
}

/// The protocol limits strings to this many bytes, as messages have a maximum length.
pub const MAX_TEXT: usize = 4000;
/// How many text inputs of a client are served. Toolkits have one per seat or window; those
/// beyond never get the focus.
pub const MAX_TEXT_INPUTS: usize = 64;

/// The largest index up to `index` that does not cut a character in two.
pub fn char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Cuts a text into pieces that fit into a message.
pub fn pieces(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let (piece, rest) = text.split_at(char_boundary(text, MAX_TEXT));
        text = rest;
        (!piece.is_empty()).then_some(piece)
    })
}

/// The text around the cursor, without preedit text. Positions are in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurroundingText {
    text: String,
    pub cursor: usize,
    /// The other end of the selection, the same as the cursor if nothing is selected.
    anchor: usize,
}

impl SurroundingText {
    /// What a client sent, unless it makes no sense.
    pub fn new(text: String, cursor: i32, anchor: i32) -> Option<Self> {
        let position = |index: i32| usize::try_from(index).ok().filter(|index| text.is_char_boundary(*index));
        let (cursor, anchor) = (position(cursor)?, position(anchor)?);
        (text.len() <= MAX_TEXT).then_some(Self { text, cursor, anchor })
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    /// How many bytes that many characters before and after the cursor or selection take.
    fn bytes_around(&self, before: u32, after: u32) -> (usize, usize) {
        let (start, end) = self.selection();
        (
            self.text[..start].chars().rev().take(before as usize).map(char::len_utf8).sum(),
            self.text[end..].chars().take(after as usize).map(char::len_utf8).sum(),
        )
    }

    /// As much of a deletion, in bytes, as there is text for, without cutting a character in
    /// two.
    fn deletable(&self, before: usize, after: usize) -> (usize, usize) {
        let (start, end) = self.selection();
        let mut from = start.saturating_sub(before);
        while !self.text.is_char_boundary(from) {
            from += 1;
        }
        (start - from, char_boundary(&self.text, end.saturating_add(after)) - end)
    }

    /// The text with the positions of cursor and anchor in it, cut to what fits into a message.
    pub fn excerpt(&self) -> (&str, usize, usize) {
        if self.text.len() <= MAX_TEXT {
            return (&self.text, self.cursor, self.anchor);
        }
        // Clients cannot send that much. It is this long because of what was typed since,
        // which leaves nothing selected.
        let from = char_boundary(&self.text, self.cursor.saturating_sub(MAX_TEXT / 2));
        let to = char_boundary(&self.text, from + MAX_TEXT);
        (&self.text[from..to], self.cursor - from, self.anchor.clamp(from, to) - from)
    }

    /// Does what the client is about to do with `delete_surrounding_text`.
    fn delete(&mut self, before: usize, after: usize) {
        let (start, end) = self.selection();
        let from = char_boundary(&self.text, start.saturating_sub(before));
        let to = char_boundary(&self.text, end.saturating_add(after));
        self.text.replace_range(end..to, "");
        self.text.replace_range(from..start, "");
        self.cursor -= start - from;
        self.anchor -= start - from;
    }

    /// Does what the client is about to do with `commit_string`. What is too far from the
    /// cursor to matter is dropped, so that this does not grow with a client that never
    /// sends the text itself.
    fn insert(&mut self, text: &str) {
        let (start, end) = self.selection();
        self.text.replace_range(start..end, text);
        let cursor = start + text.len();
        self.text.truncate(char_boundary(&self.text, cursor.saturating_add(MAX_TEXT)));
        let from = char_boundary(&self.text, cursor.saturating_sub(MAX_TEXT));
        self.text.replace_range(..from, "");
        self.cursor = cursor - from;
        self.anchor = self.cursor;
    }
}

/// Position relative to the surface, width and height.
type Rectangle = (Point<i32, Logical>, i32, i32);

/// What a client has requested and not committed yet.
#[derive(Default)]
pub struct Pending {
    pub enable: Option<bool>,
    /// Text that makes no sense is no text, which replaces what was known.
    pub surrounding: Option<Option<SurroundingText>>,
    pub cause: Option<ChangeCause>,
    pub content_type: Option<(ContentHint, ContentPurpose)>,
    pub rectangle: Option<Rectangle>,
    /// The client said where the cursor is before it said what the text field is for.
    pub rectangle_first: bool,
}

impl Pending {
    /// Whether the client that enables a text field with this is a program of Qt, if that can be told.
    /// Version 3 of the protocol has nothing to tell by, but the requests of Qt come in an order nobody
    /// else was seen to use, and it never says who changed the text.
    fn is_of_qt(&self) -> Option<bool> {
        self.content_type.map(|_| self.rectangle_first && self.cause.is_none())
    }

    /// Whether Qt sends this with its `QInputMethod::commit()`, which says nothing new. A text can be left
    /// from before, as Qt does not commit one while the cursor stays where it is (all of it is selected).
    fn is_bare(&self) -> bool {
        self.rectangle.is_none() && self.content_type.is_none() && self.cause.is_none()
    }
}

/// A `zwp_text_input_v3` of a client.
struct Instance {
    object: ZwpTextInputV3,
    /// The number of commits, which is the serial of `done`.
    commits: u32,
    pending: Pending,
    /// The client is a program of Qt, as of the last text field it said the purpose of: Qt leaves that
    /// out while it stays the same. It says it with the first one after each `enter`.
    is_qt: bool,
}

/// The object of a client that stands for a text input, of either protocol.
#[derive(Clone, PartialEq)]
pub enum TextInputObject {
    V3(ZwpTextInputV3),
    V1(ZwpTextInputV1),
}

/// The text input that is enabled and what its client has committed.
pub struct ActiveTextInput {
    pub object: TextInputObject,
    /// Tells it from every other one, also of the same object.
    pub session: u64,
    /// `None` if the client does not tell.
    pub surrounding: Option<SurroundingText>,
    /// Who changed the surrounding text, as of the last commit.
    cause: ChangeCause,
    pub hint: ContentHint,
    pub purpose: ContentPurpose,
    /// Where the text cursor is.
    rectangle: Option<Rectangle>,
}

impl ActiveTextInput {
    fn set_rectangle(&mut self, rectangle: Rectangle) {
        // An empty area is what the protocol has for a client that does not know.
        self.rectangle = Some(rectangle).filter(|(_, width, height)| (*width, *height) != (0, 0));
    }

    /// The client is going to tell how the text looks now. Until it does, this is what the
    /// next change refers to: a key can be faster than the client.
    fn expect(&mut self, edit: &Edit) {
        if let Some(surrounding) = &mut self.surrounding {
            surrounding.delete(edit.delete_before, edit.delete_after);
            if edit.replaces_selection() {
                surrounding.insert(edit.commit);
            }
        }
    }
}

/// Preedit text: what is being composed and shown at the cursor, but not part of the text yet.
pub struct Preedit<'a> {
    pub text: &'a str,
    /// Begin and end of the cursor in bytes, or none to show.
    pub cursor: Option<(usize, usize)>,
}

/// A change to a text field, which the client applies as a whole: it drops the preedit text it
/// shows, deletes, inserts, and then shows the new preedit text. Lengths are in bytes.
#[derive(Default)]
pub struct Edit<'a> {
    pub delete_before: usize,
    pub delete_after: usize,
    pub commit: &'a str,
    pub preedit: Option<Preedit<'a>>,
}

impl Edit<'_> {
    /// Preedit text takes the place of the selection as well.
    pub fn replaces_selection(&self) -> bool {
        !self.commit.is_empty() || self.preedit.as_ref().is_some_and(|preedit| !preedit.text.is_empty())
    }
}

/// How often in a row clients are asked where the cursor is, see [`Doubt`].
const MAX_ASKED: u32 = 8;
/// What comes after a pause of this length is not in a row with what was before.
const ASK_PAUSE: Duration = Duration::from_secs(1);

/// Whether what a client says about the place of its cursor is to be believed.
///
/// Qt says where the cursor of a text field is before it knows where the field is: when another field
/// of a window gets the focus, the cursor is told as if that field were where the one before is. It
/// says so again only with the next letter, or when it is asked, for which there is only `leave` and
/// `enter`. Seen with Qt 6.4 and 6.12.
///
/// A client is therefore asked when the cursor of a new text field is in the row it was in before,
/// once for each text field.
///
/// With version 3, Qt (seen with 6.12) goes by whatever had the focus last in any window of the program,
/// text field or not, or by the top left corner of the window if there was nothing. That can be
/// anywhere, so it is asked for every text field, also the first one after it got the keyboard. Others
/// are not, except once after a press (see [`Tap`]), as an `enter` in the middle of a composition has GTK
/// drop its preedit text. One that is taken for Qt is asked more often than it has to be.
///
/// Qt 6.7 to 6.10 go from one text field of a window straight to another, without `disable` and `enable`
/// (seen with 6.7.3 and 6.8.2, 6.10 from its source). They tell by their commits: first comes one that says
/// nothing, by which the text field before is to end its composition, and in the same turn the one with
/// what is known about the next, which from 6.8 on comes even if that is nothing new. Nothing else was seen
/// to do that within a text field but Return, which ends a composition, too. It therefore takes two that
/// say nothing after Return, or an application that clears its text field with Return would be asked. A
/// place that Qt tells after that in the same turn, as for a click, is right.
///
/// A client that takes the `enter` for a reason to go on to yet another text field would be asked
/// forever, hence [`MAX_ASKED`].
#[derive(Default)]
pub struct Doubt {
    /// Top and height of the cursor when it was told last, on the same surface.
    row: Option<(i32, i32)>,
    /// The text field is another one since the end of the last turn.
    pub is_new: bool,
    /// The client places that text field wrongly, wherever it says it is.
    is_misplaced: bool,
    /// How many commits of Qt in a row have said nothing in this turn.
    bare_commits: u32,
    /// Qt has gone straight on to another text field in this turn and told no place since.
    went_on: bool,
    /// The client that was asked has not answered yet.
    asked: Option<Asked>,
    /// The text input that is asked, disabled by its client. That is the first half of the answer if
    /// it is enabled again by the end of the turn.
    disabled: Option<ActiveTextInput>,
    /// How many questions there were in a row, and when the last one was due.
    count: u32,
    last: Option<Instant>,
}

/// What was known about a text field when its client was asked where the cursor is.
pub struct Asked {
    object: TextInputObject,
    surrounding: Option<SurroundingText>,
    content_type: (ContentHint, ContentPurpose),
    /// It counts if the client does not name another place: Slint only tells of places that are new.
    rectangle: Option<Rectangle>,
    /// Preedit text was sent since.
    composing: bool,
    /// Anything was.
    typed: bool,
    /// It was brought into use by a press, see [`Tap`]: the cursor can be in another part of the text, of
    /// which clients tell the line or paragraph the cursor is in.
    of_press: bool,
}

impl Asked {
    /// Whether what a client says is about the text field it was asked about, as far as one can tell:
    /// yet another one looks the same if it has the same text and purpose. What the client leaves out
    /// is as it was, also with version 3: Qt 6.12 says only what is new to itself. What was typed
    /// since does not matter, as the client answers before it reads that.
    pub fn is_same_field(&self, said: Option<&Pending>) -> bool {
        const SECRET: ContentHint = ContentHint::HiddenText.union(ContentHint::SensitiveData);
        let Some(said) = said else { return true };
        let (hint, purpose) = self.content_type;
        (self.of_press || said.surrounding.as_ref().is_none_or(|surrounding| *surrounding == self.surrounding))
            && said.content_type.is_none_or(|(now, of)| of == purpose && now & SECRET == hint & SECRET)
    }
}

/// Whether the UI has to hear that the client has gone from one text field straight to another. It is
/// told that there is none for a moment, as both can look the same: a keyboard that the user has put
/// away would stay away.
///
/// A client that enables a text input it has not disabled before may be at the same text field, and
/// often is: GTK 4 and Firefox do so with a click into the one in use. The answer to a question, see
/// [`Doubt`], is not about another one either.
///
/// It is told once for each press in a window, as it is for the user who taps on a text field. Not again
/// after that, nor once something was typed, for which there is a keyboard: that is not to blink when a
/// text field that is full hands on to the next, nor for a client that starts anew all the time.
#[derive(Default)]
pub struct Between {
    /// The client has gone on to another text field since the end of the last turn.
    is_another: bool,
    /// Something was typed, or the UI was told, since the user pressed something in a window.
    is_settled: bool,
    /// Return was the last thing that was typed or pressed.
    after_return: bool,
    /// The UI is told that there is no text field, and whether the timer has ticked since. That it is
    /// told so by one tick only would not do: it may look only after the next one is due.
    ticked: Option<bool>,
}

impl Between {
    pub fn pressed(&mut self) {
        self.is_settled = false;
        self.after_return = false;
    }

    pub fn typed(&mut self) {
        self.is_settled = true;
        self.after_return = false;
    }

    /// A key was pressed, by the name Slint has for it.
    pub fn key(&mut self, text: &str) {
        self.typed();
        self.after_return = matches!(text, "\n" | "\r");
    }

    /// Whether the timer has to tick.
    pub fn is_waiting(&self) -> bool {
        self.ticked.is_some()
    }

    /// The timer ticks. With the second time the UI is told of the text field.
    pub fn tick(&mut self) {
        self.ticked = self.ticked.filter(|ticked| !ticked).map(|_| true);
    }
}

/// Whether a press has brought a text field into use whose client may have told the place the cursor had
/// before the press.
///
/// GTK 3 enables a text field when the press gives it the focus, which is before the press moves the
/// cursor, and says nothing when that has happened. It enables it once more when the button goes up, but
/// not if the cursor has moved by more than its height (`gtk_im_context_wayland_set_cursor_location()`
/// then resets the gesture that would), nor after a selection was dragged. Seen with GTK 3.24.41 and
/// 3.24.49. An `enter` has it tell where the cursor is now, so it is asked like in [`Doubt`], but only once
/// the button is up, as the cursor can move until then.
///
/// Nothing tells GTK 3 from others for certain, but it says that it was not an input method that changed
/// the text. So do GTK 4, which enables the text field again with the release and is not asked then, and
/// Firefox, which can name no place with a press and the right one when it is asked (seen with 162.0.2).
/// Whoever names another place by itself is not asked, and nobody once something was typed: an `enter` has
/// GTK drop its preedit text. Chromium and Slint give no cause and are right by themselves.
#[derive(Default)]
struct Tap {
    /// A button is down.
    is_down: bool,
    /// The last press has brought no text field into use yet, and nothing was typed since.
    counts: bool,
    /// The active text field was brought into use by it and its client is to be asked. The number is how
    /// often the timer has ticked since the button is up, by which GTK has moved the cursor and others
    /// have said what they say with the release.
    ticks: Option<u32>,
}

impl Tap {
    /// How often the timer has to tick before the client is asked. The first time may be right away.
    const TICKS: u32 = 2;

    /// A text field is enabled, whose place may be that from before the press.
    fn enabled(&mut self, may_be_old: bool) {
        self.ticks = (self.counts && may_be_old).then_some(0);
        self.counts = false;
    }

    /// Something was typed.
    fn typed(&mut self) {
        (self.counts, self.ticks) = (false, None);
    }

    /// Whether the client is to be asked now, which is so once.
    fn take_due(&mut self) -> bool {
        self.ticks.take_if(|ticks| !self.is_down && *ticks >= Self::TICKS).is_some()
    }
}

/// The text inputs of all clients, of which at most one is active.
pub struct TextInputs {
    /// The surface with the keyboard focus.
    pub focus: Option<WlSurface>,
    instances: Vec<Instance>,
    pub active: Option<ActiveTextInput>,
    /// Those of the older protocol.
    pub old: OldTextInputs,
    /// How many text inputs have been active so far.
    sessions: u64,
    /// Whether the client has to be asked where the cursor is.
    pub doubt: Doubt,
    /// Whether the UI hears of no text field on the way from one to the next.
    pub between: Between,
    /// Whether the client has to be asked once more when the button is up.
    tap: Tap,
    /// What the UI knows.
    told: TextInput,
    /// The client that types, next to the UI. Whatever changes `active` tells it.
    pub input_method: InputMethod,
}

impl TextInputs {
    pub fn new(display: &DisplayHandle) -> Self {
        // Version 2 has requests for the input panel and actions nobody here would act on.
        display.create_global::<State, ZwpTextInputManagerV3, _>(1, ());
        // After version 3: Qt 6.7 has both and would bind this one, too, if it came first.
        text_input_v1::create_global(display);
        display.create_global::<State, ZwpInputMethodManagerV2, _>(1, ());
        Self {
            focus: None,
            instances: Vec::new(),
            active: None,
            old: OldTextInputs::default(),
            sessions: 0,
            doubt: Doubt::default(),
            between: Between::default(),
            tap: Tap::default(),
            told: TextInput::default(),
            input_method: InputMethod::default(),
        }
    }

    /// A button goes down, or the last one goes up.
    pub fn pressed(&mut self, pressed: bool) {
        if pressed {
            self.between.pressed();
        }
        self.tap.is_down = pressed;
        self.tap.counts |= pressed;
        self.tap.ticks = self.tap.ticks.map(|_| 0);
    }

    /// A key was pressed, by the name Slint has for it.
    pub fn key(&mut self, text: &str) {
        self.between.key(text);
        self.tap.typed();
    }

    /// Whether the timer has to tick.
    pub fn is_waiting(&self) -> bool {
        self.between.is_waiting() || self.tap.ticks.is_some() && !self.tap.is_down
    }

    /// The timer ticks.
    pub fn tick(&mut self) {
        self.between.tick();
        if !self.tap.is_down {
            self.tap.ticks = self.tap.ticks.map(|ticks| ticks + 1);
        }
    }

    /// Follows the keyboard focus. The active text input is not active anymore after that.
    pub fn set_focus(&mut self, focus: Option<&WlSurface>) {
        if self.focus.as_ref() == focus {
            return;
        }
        self.deactivate();
        self.doubt = Doubt::default();
        // A surface that is gone cannot be named in an event.
        if let Some(old) = self.focus.take().filter(|surface| surface.is_alive()) {
            for instance in self.instances.iter().filter(|i| i.object.id().same_client_as(&old.id())) {
                instance.object.leave(&old);
            }
        }
        let Some(new) = focus.filter(|surface| surface.is_alive()) else { return };
        for instance in self.instances.iter_mut().filter(|i| i.object.id().same_client_as(&new.id())) {
            instance.pending = Pending::default();
            instance.object.enter(new);
        }
        self.focus = Some(new.clone());
        self.resume_old();
    }

    pub fn surface_destroyed(&mut self, surface: &WlSurface) {
        self.old.surface_destroyed(surface);
        if self.focus.as_ref() == Some(surface) {
            self.focus = None;
            if let Some(ActiveTextInput { object: TextInputObject::V1(object), .. }) = &self.active {
                self.old.leave_later(object);
            }
            self.end();
        }
    }

    /// Nothing is typed into anymore. A text input of the older protocol is told.
    pub fn deactivate(&mut self) {
        self.send_typed();
        if let Some(ActiveTextInput { object: TextInputObject::V1(object), .. }) = &self.active {
            object.leave();
        }
        self.end();
    }

    /// The same without a word to the client of the text input, whose objects may be about to go.
    pub fn end(&mut self) {
        self.note_row();
        self.tap.ticks = None;
        self.doubt.disabled = None;
        self.doubt.went_on = false;
        self.active = None;
        self.old.forget_pending();
        self.old.forget_typed();
        self.input_method.update(None, false);
    }

    /// Keeps where the cursor is, to compare it with that of the text field that comes next.
    fn note_row(&mut self) {
        if let Some((position, _, height)) = self.active.as_ref().and_then(|active| active.rectangle) {
            self.doubt.row = Some((position.y, height));
        }
    }

    /// Does what is left to be done about [`Doubt`] at the end of a turn. Not before, as most clients
    /// say by themselves where the cursor really is when the text field was pressed.
    fn settle_doubt(&mut self) {
        // It was no answer, the text field is gone.
        if self.doubt.disabled.take().is_some() {
            self.input_method.update(self.active.as_ref(), false);
        }
        let is_misplaced = std::mem::take(&mut self.doubt.is_misplaced);
        self.doubt.bare_commits = 0;
        let went_on = std::mem::take(&mut self.doubt.went_on);
        // Before the button is up, the answer may be the old place.
        let is_new = std::mem::take(&mut self.doubt.is_new) && self.tap.ticks.is_none();
        if is_new && (is_misplaced || self.is_in_doubt()) || went_on {
            self.ask_for_cursor(false);
        } else if self.tap.take_due() {
            self.ask_for_cursor(true);
        }
        self.note_row();
    }

    /// Qt commits a text field only if it has something new to say about it. Told right about the text
    /// field before, it takes the place of the next one, which is the same at first, for no news: what
    /// it says then ends with `enable`. That is taken for a text field at the end of the turn, about
    /// which Qt is asked like about any other. Returns whether there was one.
    fn enable_uncommitted(&mut self) -> bool {
        let (None, Some(focus)) = (&self.active, &self.focus) else { return false };
        let waits =
            |i: &&mut Instance| i.is_qt && i.pending.enable == Some(true) && i.object.id().same_client_as(&focus.id());
        let Some(instance) = self.instances.iter_mut().find(waits) else { return false };
        let (object, pending) = (instance.object.clone(), std::mem::take(&mut instance.pending));
        self.enable(TextInputObject::V3(object), pending, true);
        true
    }

    /// Whether the cursor is in the row it was in with the text field before.
    fn is_in_doubt(&self) -> bool {
        let now = self.active.as_ref().and_then(|active| active.rectangle);
        now.zip(self.doubt.row).is_some_and(|((position, _, height), (top, height_before))| {
            position.y < top.saturating_add(height_before) && top < position.y.saturating_add(height)
        })
    }

    /// Has the client of the active text input say again where the cursor is. The text input stays the
    /// active one: what is typed meanwhile comes after the `enter`, by which clients take text again.
    fn ask_for_cursor(&mut self, of_press: bool) {
        let Some(focus) = self.focus.as_ref().filter(|focus| focus.is_alive()) else { return };
        let Some(active) = &mut self.active else { return };
        let (composing, typed) = match self.doubt.asked.take() {
            // It has not answered yet. When it does, that will be about the text field it has now.
            Some(asked) => (asked.composing, asked.typed),
            None => {
                let now = Instant::now();
                if self.doubt.last.replace(now).is_none_or(|last| now.duration_since(last) > ASK_PAUSE) {
                    self.doubt.count = 0;
                }
                if self.doubt.count >= MAX_ASKED {
                    return;
                }
                self.doubt.count += 1;
                match &active.object {
                    TextInputObject::V3(object) => {
                        object.leave(focus);
                        object.enter(focus);
                    }
                    TextInputObject::V1(object) => {
                        object.leave();
                        object.enter(focus);
                    }
                }
                (false, false)
            }
        };
        self.doubt.asked = Some(Asked {
            object: active.object.clone(),
            surrounding: active.surrounding.clone(),
            content_type: (active.hint, active.purpose),
            // The UI is told no place that is in doubt, or the cursor would seem to move twice.
            rectangle: active.rectangle.take(),
            composing,
            typed,
            of_press,
        });
    }

    /// The question that a text input answers by starting anew, if it was asked.
    pub fn take_question(&mut self, object: &TextInputObject) -> Option<Asked> {
        self.doubt.asked.take().filter(|asked| asked.object == *object)
    }

    /// Takes the answer of a text field that is still the same. An input method hears nothing of it,
    /// as each `done` would void what it is about to commit. Hints that are new, which Qt 6.12 may
    /// leave out before it is asked, it learns with the next change.
    pub fn take_answer(&mut self, asked: Asked, said: Pending) {
        let Some(active) = &mut self.active else { return };
        if let Some((hint, _)) = said.content_type {
            active.hint = hint;
        }
        match said.rectangle {
            Some(rectangle) => active.set_rectangle(rectangle),
            None => active.rectangle = active.rectangle.or(asked.rectangle),
        }
        // The cursor has moved after all. If something was typed since, the client tells its text again as
        // soon as it has read that.
        if let Some(surrounding) = said.surrounding.filter(|_| asked.of_press && !asked.typed) {
            if active.surrounding != surrounding {
                active.surrounding = surrounding;
                self.input_method.update(self.active.as_ref(), true);
            }
        }
    }

    /// The client that was asked has another text field, or changed the text itself. An input method
    /// starts anew there, so nobody would take back the preedit text it has sent since.
    pub fn end_preedit(&mut self, asked: &Asked) {
        if asked.composing {
            self.edit(Edit::default());
        }
    }

    /// A text input of version 3 is enabled, for the first time or because it was asked.
    fn enable(&mut self, object: TextInputObject, pending: Pending, is_qt: bool) {
        self.note_row();
        // The commits before were for that.
        self.doubt.bare_commits = 0;
        self.doubt.went_on = false;
        let asked = self.take_question(&object);
        let disabled = self.doubt.disabled.take();
        let was_disabled = self.active.is_none();
        if self.active.is_none() && asked.is_some() {
            self.active = disabled;
        }
        match asked {
            Some(asked) if self.active.is_some() && asked.is_same_field(Some(&pending)) => {
                self.take_answer(asked, pending);
            }
            Some(asked) => {
                self.between.is_another |= was_disabled;
                let known = self.active.as_ref().and_then(|active| active.rectangle).or(asked.rectangle);
                self.start(object);
                self.update(Pending { rectangle: pending.rectangle.or(known), ..pending });
                self.end_preedit(&asked);
            }
            None => {
                self.between.is_another |= was_disabled;
                self.start(object);
                self.doubt.is_new = true;
                self.doubt.is_misplaced = is_qt;
                let names_old = pending.cause == Some(ChangeCause::Other) && pending.rectangle.is_some();
                self.update(pending);
                self.tap.enabled(was_disabled && names_old);
            }
        }
    }

    /// Looks at a commit of Qt that enables nothing for whether it goes on to another text field with it,
    /// see [`Doubt`].
    fn follow_qt(&mut self, pending: &Pending) {
        // The purpose is another one only with another text field.
        let of_return = u32::from(self.between.after_return && pending.content_type.is_none());
        if self.doubt.bare_commits > of_return {
            self.doubt.went_on = true;
            self.between.is_another = true;
            self.doubt.bare_commits = 0;
        } else if pending.is_bare() {
            self.doubt.bare_commits += 1;
        } else {
            self.doubt.bare_commits = 0;
            self.doubt.went_on &= pending.rectangle.is_none();
        }
    }

    /// Makes a text input the active one, about which nothing is known yet.
    pub fn start(&mut self, object: TextInputObject) {
        self.sessions += 1;
        self.tap.ticks = None;
        self.active = Some(ActiveTextInput {
            object,
            session: self.sessions,
            surrounding: None,
            cause: ChangeCause::InputMethod,
            hint: ContentHint::empty(),
            purpose: ContentPurpose::Normal,
            rectangle: None,
        });
    }

    /// The text field starts anew with what is known about it: what was being typed is void.
    pub fn restart(&mut self) {
        if let Some(active) = &mut self.active {
            self.sessions += 1;
            active.session = self.sessions;
            self.input_method.update(self.active.as_ref(), true);
        }
    }

    /// A client offers to type, and learns about the text input that is active.
    pub fn add_input_method(&mut self, object: ZwpInputMethodV2) {
        self.input_method.add(object, self.active.as_ref());
    }

    /// The text input that takes text, and the surface it is on.
    pub fn active(&self) -> Option<(&WlSurface, &ActiveTextInput)> {
        Some((self.focus.as_ref()?, self.active.as_ref()?))
    }

    /// What the UI was told last.
    pub fn told(&self) -> TextInput {
        self.told
    }

    /// What the UI has to be told, if that changed since the last call. `place` is the
    /// toplevel the active text input is in and the position of its surface relative to it.
    pub fn changes(&mut self, place: Option<(u32, Point<i32, Logical>)>) -> Option<TextInput> {
        self.settle_old();
        let is_late = self.enable_uncommitted();
        self.settle_doubt();
        let is_another = std::mem::take(&mut self.between.is_another);
        if self.active.is_none() {
            self.between.ticked = None;
        } else if is_another && self.told.enabled && !self.between.is_settled {
            self.between.is_settled = true;
            self.between.ticked = Some(false);
        }
        // Nobody has looked for the place of that one yet. The UI keeps what it knows until the answer,
        // or it would put its keyboard away while somebody types.
        if is_late && place.is_none() && !self.between.is_waiting() {
            return None;
        }
        let now = match (&self.active, place) {
            _ if self.between.is_waiting() => TextInput::default(),
            (Some(active), Some((toplevel, origin))) => TextInput {
                enabled: true,
                toplevel: Some(toplevel),
                // Nor is the UI told one before the client is asked.
                cursor: active.rectangle.filter(|_| self.tap.ticks.is_none()).map(|(position, width, height)| {
                    TextCursor {
                        x: position.x.saturating_add(origin.x) as f32,
                        y: position.y.saturating_add(origin.y) as f32,
                        width: width as f32,
                        height: height as f32,
                    }
                }),
                purpose: active.purpose.into(),
                hints: active.hint.into(),
            },
            _ => TextInput::default(),
        };
        if now == self.told {
            return None;
        }
        self.told = now;
        Some(now)
    }

    /// Changes the text of the active text input. Without one, this does nothing.
    pub fn edit(&mut self, edit: Edit) {
        let Some(active) = &mut self.active else { return };
        self.between.typed();
        self.tap.typed();
        if let Some(asked) = &mut self.doubt.asked {
            asked.typed = true;
            asked.composing = edit.preedit.as_ref().is_some_and(|preedit| !preedit.text.is_empty());
        }
        let object = match &active.object {
            TextInputObject::V3(object) => object,
            TextInputObject::V1(object) => {
                let edit = text_input_v1::send(object, edit, active.surrounding.as_ref());
                return active.expect(&edit);
            }
        };
        let Some(instance) = self.instances.iter().find(|i| i.object == *object) else { return };
        let done = || object.done(instance.commits);

        if (edit.delete_before, edit.delete_after) != (0, 0) {
            let length = |bytes: usize| u32::try_from(bytes).unwrap_or(u32::MAX);
            object.delete_surrounding_text(length(edit.delete_before), length(edit.delete_after));
        }
        // A string replaces the one before it until the client is told to apply it.
        let mut pieces = pieces(edit.commit).peekable();
        while let Some(piece) = pieces.next() {
            object.commit_string(Some(piece.into()));
            if pieces.peek().is_some() {
                done();
            }
        }
        if let Some(Preedit { text, cursor }) = &edit.preedit {
            let text = &text[..char_boundary(text, MAX_TEXT)];
            let (begin, end) = match cursor {
                Some((begin, end)) => (char_boundary(text, *begin) as i32, char_boundary(text, *end) as i32),
                None => (-1, -1),
            };
            object.preedit_string(Some(text.into()), begin, end);
        }
        done();
        active.expect(&edit);
    }

    /// Does what an input method has committed, for a client of the older protocol by the end of
    /// the turn.
    pub fn apply_typed(&mut self, typed: Typed) {
        match self.active.as_ref().map(|active| &active.object) {
            Some(TextInputObject::V1(_)) => self.keep_typed(typed),
            _ => self.apply_typed_now(typed),
        }
    }

    /// An input method counts in bytes as the client does, but may delete no more than what the
    /// client told is there.
    pub fn apply_typed_now(&mut self, typed: Typed) {
        let surrounding = self.active.as_ref().and_then(|active| active.surrounding.as_ref());
        let (delete_before, delete_after) = surrounding.map_or((0, 0), |surrounding| {
            surrounding.deletable(typed.delete_before as usize, typed.delete_after as usize)
        });
        let preedit = typed.preedit.as_ref().map(|(text, begin, end)| Preedit {
            text,
            // Negative numbers are for no cursor.
            cursor: usize::try_from(*begin).ok().zip(usize::try_from(*end).ok()),
        });
        self.edit(Edit { delete_before, delete_after, commit: &typed.commit, preedit });
    }

    /// Inserts text at the cursor.
    pub fn commit_text(&mut self, text: &str) {
        let text = without_nul(text);
        if !text.is_empty() {
            self.edit(Edit { commit: &text, ..Edit::default() });
        }
    }

    /// Shows text at the cursor that is not final. The cursor in it is counted in characters.
    pub fn set_preedit_text(&mut self, text: &str, cursor: Option<usize>) {
        let cursor = cursor.map(|cursor| {
            let bytes = text.chars().take(cursor).filter(|c| *c != '\0').map(char::len_utf8).sum();
            (bytes, bytes)
        });
        self.edit(Edit { preedit: Some(Preedit { text: &without_nul(text), cursor }), ..Edit::default() });
    }

    /// Deletes characters around the cursor, which takes a client that tells what is there.
    pub fn delete_surrounding_text(&mut self, before: u32, after: u32) {
        let Some(surrounding) = self.active.as_ref().and_then(|active| active.surrounding.as_ref()) else { return };
        let (delete_before, delete_after) = surrounding.bytes_around(before, after);
        if (delete_before, delete_after) != (0, 0) {
            self.edit(Edit { delete_before, delete_after, ..Edit::default() });
        }
    }

    fn create(&mut self, object: ZwpTextInputV3) {
        let of_client = self.instances.iter().filter(|i| i.object.id().same_client_as(&object.id())).count();
        if of_client >= MAX_TEXT_INPUTS {
            return;
        }
        if let Some(focus) = self.focus.as_ref().filter(|focus| focus.id().same_client_as(&object.id())) {
            object.enter(focus);
        }
        self.instances.push(Instance { object, commits: 0, pending: Pending::default(), is_qt: false });
    }

    fn destroyed(&mut self, object: &ZwpTextInputV3) {
        self.instances.retain(|instance| instance.object != *object);
        if self.active.as_ref().is_some_and(|active| active.object == TextInputObject::V3(object.clone())) {
            self.deactivate();
        }
    }

    fn request(&mut self, object: &ZwpTextInputV3, request: zwp_text_input_v3::Request) {
        use zwp_text_input_v3::Request;
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.object == *object) else { return };
        // Commits count no matter what comes of them.
        if matches!(request, Request::Commit) {
            instance.commits = instance.commits.wrapping_add(1);
        }
        // Without the focus there is nothing to be said.
        if !self.focus.as_ref().is_some_and(|focus| focus.id().same_client_as(&object.id())) {
            return;
        }
        let pending = &mut instance.pending;
        match request {
            // Both drop what was said about the text field before.
            Request::Enable => *pending = Pending { enable: Some(true), ..Pending::default() },
            Request::Disable => *pending = Pending { enable: Some(false), ..Pending::default() },
            Request::SetSurroundingText { text, cursor, anchor } => {
                pending.surrounding = Some(SurroundingText::new(text, cursor, anchor));
            }
            Request::SetTextChangeCause { cause } => {
                pending.cause = Some(cause.into_result().unwrap_or(ChangeCause::InputMethod));
            }
            Request::SetContentType { hint, purpose } => {
                // Clients are free to send any number. Of the hints, those that are known count.
                let hint = match hint {
                    WEnum::Value(hint) => hint,
                    WEnum::Unknown(bits) => ContentHint::from_bits_truncate(bits),
                };
                pending.rectangle_first |= pending.rectangle.is_some() && pending.content_type.is_none();
                pending.content_type = Some((hint, purpose.into_result().unwrap_or(ContentPurpose::Normal)));
            }
            Request::SetCursorRectangle { x, y, width, height } => {
                pending.rectangle = Some(((x, y).into(), width.max(0), height.max(0)));
            }
            Request::Commit => {
                let pending = std::mem::take(pending);
                if pending.enable == Some(true) {
                    instance.is_qt = pending.is_of_qt().unwrap_or(instance.is_qt);
                }
                let is_qt = instance.is_qt;
                self.apply(object, pending, is_qt);
            }
            _ => {}
        }
    }

    fn apply(&mut self, object: &ZwpTextInputV3, pending: Pending, is_qt: bool) {
        // As long as one text input is active, others are none of anybody's business.
        match self.active.as_ref().map(|active| &active.object) {
            Some(TextInputObject::V3(active)) if active != object => return,
            // Except for those of the older protocol, which make way.
            Some(TextInputObject::V1(_)) if pending.enable != Some(true) => return,
            Some(TextInputObject::V1(_)) => self.drop_old(),
            _ => {}
        }
        match pending.enable {
            Some(true) => self.enable(TextInputObject::V3(object.clone()), pending, is_qt),
            // An answer begins like that, too.
            Some(false) if self.doubt.asked.is_some() && self.active.is_some() => {
                self.note_row();
                self.doubt.disabled = self.active.take();
            }
            Some(false) => self.deactivate(),
            None => {
                if is_qt && self.active.is_some() {
                    self.follow_qt(&pending);
                }
                self.update(pending);
            }
        }
    }

    /// Takes what the client of the active text input says about it now.
    pub fn update(&mut self, pending: Pending) {
        let Some(active) = &mut self.active else { return };
        let before = active.rectangle;
        active.cause = pending.cause.unwrap_or(ChangeCause::InputMethod);
        if let Some(surrounding) = pending.surrounding {
            active.surrounding = surrounding;
        }
        if let Some((hint, purpose)) = pending.content_type {
            (active.hint, active.purpose) = (hint, purpose);
        }
        if let Some(rectangle) = pending.rectangle {
            active.set_rectangle(rectangle);
            // It tells by itself. GTK 3 says the old place twice.
            if before != active.rectangle {
                self.tap.ticks = None;
            }
        }
        let interrupted = active.cause != ChangeCause::InputMethod;
        self.input_method.update(self.active.as_ref(), interrupted);
    }
}

/// Strings end at the first NUL byte in Wayland, and creating a message with one panics.
fn without_nul(text: &str) -> String {
    text.replace('\0', "")
}

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwpTextInputManagerV3>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // There is one seat.
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let object = data_init.init(id, ());
            state.text_inputs.create(object);
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        object: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        state.text_inputs.request(object, request);
    }

    fn destroyed(state: &mut Self, _: ClientId, object: &ZwpTextInputV3, _: &()) {
        state.text_inputs.destroyed(object);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_does_not_cut_the_character_after_the_cursor() {
        let surrounding = SurroundingText::new("añ".into(), 1, 1).unwrap();
        assert_eq!(surrounding.deletable(0, 1), (0, 0));
        assert_eq!(surrounding.deletable(0, 2), (0, 2));
    }

    #[test]
    fn no_text_field_is_told_for_two_ticks() {
        let mut between = Between { ticked: Some(false), ..Between::default() };
        between.tick();
        // It may have been about to come when the UI was told.
        assert!(between.is_waiting());
        between.tick();
        assert!(!between.is_waiting());
        between.tick();
        assert!(!between.is_waiting());
    }

    #[test]
    fn what_is_inserted_does_not_pile_up() {
        let mut surrounding = SurroundingText::new(String::new(), 0, 0).unwrap();
        let piece = "a".repeat(MAX_TEXT);
        for _ in 0..10 {
            surrounding.insert(&piece);
        }
        assert!(surrounding.text.len() <= 2 * MAX_TEXT, "{} bytes are kept", surrounding.text.len());
    }
}
