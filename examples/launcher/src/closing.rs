// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! The question whether to end a program whose window stays although it was asked to close. A
//! module of its own for `tests/windows.rs`, which uses it as `main.rs` does.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model, SharedString};
use slint_wayland_compositor::ui::WaylandToplevel;

use crate::{EndQuestion, Launcher, LauncherWindow, WaylandCompositor};

/// How often the windows that were asked to close are looked for.
const LOOK: Duration = Duration::from_millis(200);
/// How many looks a window has to close: five seconds. They are counted, rather than the time, for
/// a launcher that stood still itself not to blame its clients.
const PATIENCE: u32 = 25;
/// How many looks there are at least between one question and the next, so that a tap meant for the
/// first does not answer the second.
const PAUSE: u32 = 5;

/// What is known about the programs that windows belong to.
pub trait Programs {
    /// What to call the program of this window, or `None` if it is not one to be ended.
    fn name(&self, toplevel: &WaylandToplevel) -> Option<SharedString>;
    fn end(&self, toplevel: &WaylandToplevel);
}

struct Asked {
    window: i32,
    looks_left: u32,
    /// The other windows of its process that were not asked to close, as of the last look.
    beside: Vec<i32>,
}

pub struct Closing<P> {
    programs: P,
    /// The windows that were asked to close and are still there. One of them may be in question.
    asked: RefCell<Vec<Asked>>,
    // Runs only while there is such a window, so that an idle launcher sleeps.
    timer: slint::Timer,
}

impl<P: Programs + 'static> Closing<P> {
    /// Takes over `WaylandCompositor.close()`, which every Close button calls. `close` is to do
    /// what that did.
    pub fn connect(ui: &LauncherWindow, programs: P, close: impl Fn(i32) + 'static) {
        let closing = Rc::new(Self { programs, asked: Default::default(), timer: Default::default() });
        let weak = ui.as_weak();
        let answered = closing.clone();
        ui.global::<Launcher>().on_answer(move |window, end| answered.answer(&weak.unwrap(), window, end));
        let weak = ui.as_weak();
        ui.global::<WaylandCompositor>().on_close(move |window| {
            close(window);
            closing.wait_for(&weak.unwrap(), window);
        });
    }

    fn wait_for(self: &Rc<Self>, ui: &LauncherWindow, window: i32) {
        let mut asked = self.asked.borrow_mut();
        // Asking again does not put the question off.
        if !asked.iter().any(|asked| asked.window == window) {
            asked.push(Asked { window, looks_left: PATIENCE, beside: Vec::new() });
        }
        if self.timer.running() {
            return;
        }
        let (closing, ui) = (Rc::downgrade(self), ui.as_weak());
        self.timer.start(slint::TimerMode::Repeated, LOOK, move || {
            if let (Some(closing), Some(ui)) = (closing.upgrade(), ui.upgrade()) {
                closing.look(&ui);
            }
        });
    }

    fn look(&self, ui: &LauncherWindow) {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let toplevel = |window| toplevels.iter().find(|toplevel| toplevel.id == window);
        let closing: Vec<i32> = self.asked.borrow().iter().map(|asked| asked.window).collect();
        self.asked.borrow_mut().retain_mut(|asked| {
            let Some(window) = toplevel(asked.window) else { return false };
            // A window that goes beside it is most likely the program's own question, whether to save:
            // it was answered, and the program does not hang.
            if asked.beside.iter().any(|&other| toplevel(other).is_none()) {
                return false;
            }
            let beside = toplevels.iter().filter(|other| other.pid == window.pid && !closing.contains(&other.id));
            asked.beside = beside.map(|other| other.id).collect();
            asked.looks_left = asked.looks_left.saturating_sub(1);
            true
        });

        let in_question = ui.global::<Launcher>().get_question().window;
        if in_question == 0 {
            let mut asked = self.asked.borrow_mut();
            while let Some(due) = asked.iter().position(|asked| asked.looks_left == 0) {
                let window = asked[due].window;
                if let Some(program) = toplevel(window).and_then(|toplevel| self.programs.name(&toplevel)) {
                    ui.global::<Launcher>().set_question(EndQuestion { window, program });
                    break;
                }
                asked.remove(due);
            }
        } else if !self.asked.borrow().iter().any(|asked| asked.window == in_question) {
            self.end_question(ui);
        }
        if self.asked.borrow().is_empty() {
            self.timer.stop();
        }
    }

    fn answer(&self, ui: &LauncherWindow, window: i32, end: bool) {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let toplevel = |window| toplevels.iter().find(|toplevel| toplevel.id == window);
        let name = |window| toplevel(window).and_then(|toplevel| self.programs.name(&toplevel));
        // The answer is for all windows of the program.
        let program = name(window);
        self.asked.borrow_mut().retain(|asked| asked.window != window && name(asked.window) != program);
        if let Some(toplevel) = toplevel(window).filter(|_| end) {
            self.programs.end(&toplevel);
        }
        self.end_question(ui);
    }

    fn end_question(&self, ui: &LauncherWindow) {
        ui.global::<Launcher>().set_question(EndQuestion::default());
        for asked in self.asked.borrow_mut().iter_mut() {
            asked.looks_left = asked.looks_left.max(PAUSE);
        }
    }
}
