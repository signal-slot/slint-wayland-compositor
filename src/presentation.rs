//! Tells clients when their commits were shown (presentation-time).
//!
//! What a client asks for goes along with its next commit, through the state smithay keeps
//! per surface, and moves to [`Presentation`] once the commit is applied. There it waits
//! for a frame that shows the commit, for the next commit that takes its place, or for the
//! time it is worth waiting to be over.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{Kind, WpPresentationFeedback},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use smithay::utils::{Clock, ClockSource, Monotonic};
use smithay::wayland::compositor::{add_pre_commit_hook, with_states, Cacheable};
use smithay::wayland::presentation::{
    PresentationFeedbackCachedState, PresentationFeedbackState, PresentationState, Refresh,
};

use crate::limits::{count_feedback, end_client};
use crate::state::State;

/// How long a commit waits for a frame that shows it. Longer than any renderer takes for a
/// frame, and what bounds the wait of commits that no frame shows: of minimized toplevels, of
/// surfaces that are no part of one, and of all where Slint does not tell when it rendered.
const WITHOUT_FRAME: Duration = Duration::from_secs(1);

/// What was asked for with one commit. Dropping it discards what is left in it.
type Feedback = Mutex<PresentationFeedbackCachedState>;

/// The feedback asked for with a commit.
///
/// smithay's own state for it is not enough: merging a commit nobody wants feedback for keeps
/// the feedback of the commit before, which would then be told that it was shown when the
/// other one was. This one knows whether there was a commit. There may not have been any, as
/// smithay merges the state of synchronized subsurfaces whenever their parent commits.
#[derive(Default)]
struct CommitFeedback {
    committed: bool,
    /// None if nothing was asked for. The only strong reference, so that the feedback of a
    /// commit replaced before it was applied is discarded right away.
    feedback: Option<Arc<Feedback>>,
}

impl Cacheable for CommitFeedback {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        if self.committed {
            *into = self;
        }
    }
}

/// Has to be called for every new surface.
pub fn track_surface(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |state, _, surface| {
        // This is no commit of the client, and must not take the place of the last one.
        if state.applies_waiting {
            return;
        }
        with_states(surface, |states| {
            let asked = std::mem::take(states.cached_state.get::<PresentationFeedbackCachedState>().pending());
            let feedback = (!asked.callbacks.is_empty()).then(|| Arc::new(Mutex::new(asked)));
            if let Some(feedback) = &feedback {
                state.presentation.note_unapplied(surface, feedback);
            }
            *states.cached_state.get::<CommitFeedback>().pending() = CommitFeedback { committed: true, feedback };
        });
    });
}

/// The latest commit of a surface, if its client wants to know when it is shown.
struct Commit {
    since: Duration,
    feedback: Arc<Feedback>,
    /// The frame that is being rendered shows it.
    in_frame: bool,
}

pub struct Presentation {
    #[allow(dead_code)] // keeps the global alive
    state: PresentationState,
    clock: Clock<Monotonic>,
    /// At most one commit per surface.
    waiting: HashMap<ObjectId, Commit>,
    /// The feedback of commits that are not applied yet, as those of synchronized
    /// subsurfaces are not until the parent commits. smithay has them, does not let anybody
    /// see them, and does not drop them when the surface is destroyed.
    unapplied: HashMap<ObjectId, Vec<Weak<Feedback>>>,
    /// The UI was showing an image as the cursor, or as the icon of a drag, when Slint began
    /// to render. If not, the element for it may only be there in the frame after.
    pub cursor_in_frame: bool,
    pub drag_icon_in_frame: bool,
}

impl Presentation {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            state: PresentationState::new::<State>(display, Monotonic::ID as u32),
            clock: Clock::new(),
            waiting: HashMap::new(),
            unapplied: HashMap::new(),
            cursor_in_frame: false,
            drag_icon_in_frame: false,
        }
    }

    /// Whether commits wait to be shown.
    pub fn is_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// A surface is about to commit, which may not be applied right away.
    fn note_unapplied(&mut self, surface: &WlSurface, feedback: &Arc<Feedback>) {
        let unapplied = self.unapplied.entry(surface.id()).or_default();
        // Commits replaced by a later one are gone.
        unapplied.retain(|feedback| feedback.strong_count() > 0);
        unapplied.push(Arc::downgrade(feedback));
    }

    /// The state of a surface was applied. If there is a new commit in it, the one before is
    /// not going to be shown anymore.
    pub fn commit(&mut self, surface: &WlSurface) {
        let latest =
            with_states(surface, |states| std::mem::take(states.cached_state.get::<CommitFeedback>().current()));
        if !latest.committed {
            return;
        }
        // Dropping the commit before discards its feedback.
        self.waiting.remove(&surface.id());
        if let Some(feedback) = latest.feedback {
            // Further commits may be queued behind this one.
            if let Some(unapplied) = self.unapplied.get_mut(&surface.id()) {
                unapplied.retain(|other| other.strong_count() > 0 && other.as_ptr() != Arc::as_ptr(&feedback));
                if unapplied.is_empty() {
                    self.unapplied.remove(&surface.id());
                }
            }
            let since = self.clock.now().into();
            self.waiting.insert(surface.id(), Commit { since, feedback, in_frame: false });
        }
    }

    /// A surface is gone, and with it what was asked for but not committed or not applied.
    pub fn forget(&mut self, surface: &WlSurface) {
        self.waiting.remove(&surface.id());
        for feedback in self.unapplied.remove(&surface.id()).into_iter().flatten() {
            if let Some(feedback) = feedback.upgrade() {
                std::mem::take(&mut *feedback.lock().unwrap());
            }
        }
        with_states(surface, |states| {
            std::mem::take(states.cached_state.get::<PresentationFeedbackCachedState>().pending());
        });
    }

    /// Notes which surfaces the frame that is being rendered shows, and which of them not
    /// yet as of their latest commit.
    pub fn set_frame_content(&mut self, shown: &[ObjectId], not_yet: &[ObjectId]) {
        self.waiting.values_mut().for_each(|commit| commit.in_frame = false);
        for (surfaces, in_frame) in [(shown, true), (not_yet, false)] {
            for surface in surfaces {
                if let Some(commit) = self.waiting.get_mut(surface) {
                    commit.in_frame = in_frame;
                }
            }
        }
    }

    /// Slint has rendered the frame. Now is as near to when it is on the screen as Slint
    /// tells, so nothing is claimed about the display: no flags, no refresh rate, no counter.
    pub fn rendered(&mut self, output: &Output) {
        let now: Duration = self.clock.now().into();
        for (_, commit) in self.waiting.extract_if(|_, commit| commit.in_frame) {
            for callback in std::mem::take(&mut commit.feedback.lock().unwrap().callbacks) {
                callback.presented(output, now, Refresh::Unknown, 0, Kind::empty());
            }
        }
    }

    /// Discards the feedback of commits that no frame has shown for a while.
    pub fn discard_expired(&mut self) {
        let now: Duration = self.clock.now().into();
        self.waiting.retain(|_, commit| now.saturating_sub(commit.since) < WITHOUT_FRAME);
    }
}

// What follows is what `delegate_presentation!` stands for, with a limit on the requests.

impl Dispatch<WpPresentation, u32> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        presentation: &WpPresentation,
        request: wp_presentation::Request,
        data: &u32,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let surface = match &request {
            wp_presentation::Request::Feedback { surface, .. } => Some(surface.clone()),
            _ => None,
        };
        <PresentationState as Dispatch<_, _, Self>>::request(
            state,
            client,
            presentation,
            request,
            data,
            display,
            data_init,
        );
        // Not before, as smithay is what initializes the feedback.
        if let Some(Err(message)) = surface.as_ref().map(count_feedback) {
            end_client(display, presentation, message);
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, presentation: &WpPresentation, data: &u32) {
        <PresentationState as Dispatch<_, _, Self>>::destroyed(state, client, presentation, data);
    }
}

delegate_global_dispatch!(State: [WpPresentation: u32] => PresentationState);
delegate_dispatch!(State: [WpPresentationFeedback: ()] => PresentationFeedbackState);
