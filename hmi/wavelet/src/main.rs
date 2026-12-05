mod backlight;
mod shell;

use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::{ComponentHandle, Timer, TimerMode};
use wavelet_core::app::App;
use slint::platform::{Key, WindowEvent};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use wavelet_ui::{KeyboardEvents, MainWindow};

use shell::Shell;

fn main() -> Result<(), slint::PlatformError> {
    wavelet_core::logging::init();
    tracing::info!("wavelet {} starting", env!("CARGO_PKG_VERSION"));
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
    ui.set_kiosk(std::env::var_os("WAVELET_KIOSK").is_some());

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

    // Every touch and key press, wherever it lands, keeps the screen awake.
    // (Widgets keep the events they handle, so the UI cannot see them all.)
    {
        use winit::event::WindowEvent as Input;
        let ui_weak = ui.as_weak();
        let shell = shell.clone();
        ui.window().on_winit_window_event(move |_, event| {
            let press = match event {
                Input::MouseInput { state, .. } => state.is_pressed(),
                Input::Touch(touch) => touch.phase == winit::event::TouchPhase::Started,
                Input::KeyboardInput { event, .. } => event.state.is_pressed(),
                Input::CursorMoved { .. } | Input::MouseWheel { .. } => false,
                _ => return EventResult::Propagate,
            };
            let Some(ui) = ui_weak.upgrade() else { return EventResult::Propagate };
            let mut shell = shell.borrow_mut();
            let woke = shell.activity();
            if woke {
                shell.sync(&ui);
            }
            // The press that wakes the screen does nothing else.
            if woke && press { EventResult::PreventDefault } else { EventResult::Propagate }
        });
    }

    let mut panel = backlight::Backlight::find();

    // Brightness follows the slider as it moves.
    let fast = Timer::default();
    {
        let ui_weak = ui.as_weak();
        let shell = shell.clone();
        fast.start(TimerMode::Repeated, Duration::from_millis(100), move || {
            if let Some(ui) = ui_weak.upgrade() {
                shell.borrow().sync_backlight(&ui, &mut panel);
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
            wavelet_config::flush();

            let mut shell = shell.borrow_mut();
            if shell.tick() {
                shell.sync(&ui);
            }
        });
    }

    Shell::sync_clock(&ui);
    shell.borrow().sync(&ui);

    let result = ui.run();
    wavelet_config::flush();
    result
}

/// Delivers one key press (and release) to the focused item, as a keyboard would.
fn send_key(ui: &MainWindow, text: slint::SharedString) {
    let window = ui.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}
