mod shell;

use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::{ComponentHandle, Timer, TimerMode};
use wavelet_core::app::App;
use slint::platform::{Key, WindowEvent};
use wavelet_ui::{KeyboardEvents, MainWindow};

use shell::Shell;

fn main() -> Result<(), slint::PlatformError> {
    let apps: Vec<Box<dyn App>> = vec![
        // TODO (dot): Apple Music
        // TODO (dot): Deezer
        Box::new(wavelet_jellyfin::JellyfinApp::default()),
        Box::new(wavelet_navidrome::NavidromeApp::default()),
        Box::new(wavelet_radiobrowser::RadioBrowserApp::default()),
        // TODO (dot): Spotify
        // TODO (dot): Tidal
        Box::new(wavelet_youtube_music::YoutubeMusicApp::default()),
        Box::new(wavelet_settings::SettingsApp::default()),
    ];

    let ui = MainWindow::new()?;

    // Every app connects its own logic to its own screens.
    for app in &apps {
        app.attach(&ui);
    }

    let shell = Rc::new(RefCell::new(Shell::new(apps)));

    // Wraps a callback: run `f` on the shell, then push the new state to the UI.
    macro_rules! bind {
        ($register:ident, |$shell:ident $(, $arg:ident)*| $body:expr) => {{
            let ui_weak = ui.as_weak();
            let shell = shell.clone();
            ui.$register(move |$($arg),*| {
                let Some(ui) = ui_weak.upgrade() else { return };
                let mut $shell = shell.borrow_mut();
                if $body {
                    $shell.sync(&ui);
                }
            });
        }};
    }

    bind!(on_activity, |s| s.activity());
    bind!(on_go_to, |s, page| s.go_to_page(page as usize));
    bind!(on_open_app, |s, index| s.open_app(index as usize));
    bind!(on_back, |s| s.back());

    // The on-screen keyboard types into whatever text field has focus, by
    // sending it the same key events a physical keyboard would.
    {
        let keyboard = ui.global::<KeyboardEvents>();

        keyboard.on_press({
            let ui_weak = ui.as_weak();
            move |text| {
                if let Some(ui) = ui_weak.upgrade() {
                    send_key(&ui, text.as_str().into());
                }
            }
        });

        keyboard.on_action({
            let ui_weak = ui.as_weak();
            move || {
                if let Some(ui) = ui_weak.upgrade() {
                    send_key(&ui, Key::Return.into());
                }
            }
        });
    }

    // Once per second: refresh the clock and check for idleness.
    let timer = Timer::default();
    {
        let ui_weak = ui.as_weak();
        let shell = shell.clone();
        timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            Shell::sync_clock(&ui);

            let mut shell = shell.borrow_mut();
            if shell.tick() {
                shell.sync(&ui);
            }
        });
    }

    Shell::sync_clock(&ui);
    shell.borrow().sync(&ui);

    ui.run()
}

/// Delivers one key press (and release) to the focused item, as a keyboard would.
fn send_key(ui: &MainWindow, text: slint::SharedString) {
    let window = ui.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}
