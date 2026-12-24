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
    for start in starts {
        // The user's own command line: this is what running it in a shell is for.
        match start {
            Start::Client(command) => compositor.spawn_shell_command(&command)?,
            Start::InputMethod(command) => compositor.spawn_input_method("sh", ["-c", &command])?,
        };
    }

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
