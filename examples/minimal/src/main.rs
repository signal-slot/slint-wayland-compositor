//! A small desktop: every window of a client floats in the Slint window.
//!
//! Shell command lines given as arguments are started as clients, for example
//! `cargo run -p minimal -- weston-terminal`.
//!
//! `--input-method <command>` starts a shell command line as a client that may be the input
//! method, such as an on-screen keyboard that speaks input-method-v2:
//! `cargo run -p minimal -- --input-method my-keyboard weston-terminal`. Such a client learns
//! what is typed into text fields, passwords included. It gets its connection in
//! `WAYLAND_SOCKET`, which only programs that connect through libwayland or look at that
//! variable themselves use. The programs the command line starts inherit it until one of them
//! connects. While an input method is connected, the keyboard of this example stays away.

slint::include_modules!();

/// What an argument asks to be started.
enum Start {
    Client(String),
    InputMethod(String),
}

fn parse_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Vec<Start>, &'static str> {
    let mut starts = Vec::new();
    while let Some(argument) = arguments.next() {
        starts.push(if argument == "--input-method" {
            Start::InputMethod(arguments.next().ok_or("--input-method needs a command to start")?)
        } else {
            Start::Client(argument)
        });
    }
    Ok(starts)
}

/// Calls `start` once the window has a size, which clients are then told is that of their
/// screen. A program that connects earlier would choose its size for a screen of 1920x1080.
///
/// The window gets its size when it is created, soon after the event loop starts, whether or
/// not it is ever drawn. Should it have none after two seconds, `start` is called all the same.
/// Waiting ends when the returned timer is dropped.
fn when_window_is_sized<C: slint::ComponentHandle + 'static>(
    ui: &C,
    compositor: &slint_wayland_compositor::Compositor,
    start: impl FnOnce() + 'static,
) -> std::rc::Rc<slint::Timer> {
    let timer = std::rc::Rc::new(slint::Timer::default());
    let (ui, compositor) = (ui.as_weak(), compositor.clone());
    let (weak, mut start) = (std::rc::Rc::downgrade(&timer), Some(start));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(10), move || {
        let Some(ui) = ui.upgrade() else { return };
        let (size, scale) = (ui.window().size(), ui.window().scale_factor());
        if size.width > 0 && size.height > 0 {
            // `bind()` gets to this with the next frame or a little later only.
            let logical = size.to_logical(scale);
            compositor.set_output_size(logical.width.round() as u32, logical.height.round() as u32);
            compositor.set_output_scale(scale);
        } else if std::time::Instant::now() < deadline {
            return;
        }
        if let Some(timer) = weak.upgrade() {
            timer.stop();
        }
        if let Some(start) = start.take() {
            start();
        }
    });
    timer
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Before the window opens: a mistake on the command line ends the program right away.
    let starts = parse_arguments(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("minimal: {error}");
        std::process::exit(2);
    });

    let ui = MainWindow::new()?;
    let compositor = slint_wayland_compositor::Compositor::new()?;
    compositor.bind(&ui);

    println!("Listening on WAYLAND_DISPLAY={}", compositor.socket_name());
    let spawner = compositor.clone();
    let _starting = when_window_is_sized(&ui, &compositor, move || {
        for start in starts {
            // The user's own command line: this is what running it in a shell is for.
            let started = match start {
                Start::Client(command) => spawner.spawn_shell_command(&command),
                Start::InputMethod(command) => spawner.spawn_input_method("sh", ["-c", &command]),
            };
            if let Err(error) = started {
                eprintln!("minimal: cannot start a program: {error}");
            }
        }
    });

    let status = compositor.clone();
    slint::Timer::single_shot(std::time::Duration::from_secs(1), move || {
        match status.gpu_buffers_unavailable_reason() {
            None => println!("Clients can use GPU buffers"),
            Some(reason) => println!("Clients have to use shared memory: {reason}"),
        }
    });

    let result = ui.run();
    // When the display server went away, run() fails with the window still shown. Slint keeps a
    // window that is shown, and with it the compositor, whose socket would stay behind.
    let _ = ui.hide();
    Ok(result?)
}

#[cfg(test)]
mod tests;
