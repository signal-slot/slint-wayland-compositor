// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! What a window is called in the launcher. Also part of `tests/windows.rs`.

/// The title of a window, or its app id without one, on a single line. Clients can put anything
/// into them, and Slint breaks a line wherever the text does.
pub fn window_name(title: &str, app_id: &str) -> String {
    let line = |text: &str| {
        let words = text.split(|c: char| c.is_whitespace() || c.is_control());
        words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
    };
    [title, app_id].map(line).into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| "Untitled".into())
}
