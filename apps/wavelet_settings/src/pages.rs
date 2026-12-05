//! The settings pages: what rows each one has and what touching them does.

use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel, Weak};
use tracing::{Level, info, warn};
use wavelet_config::{settings, update};
use wavelet_ui::{LogLine, MainWindow, MusicState, SettingsRow, SettingsSection, SettingsState};

use crate::{network, ssh, system, updates};

const SCREENSAVER_CHOICES: [u32; 6] = [1, 2, 5, 10, 30, 0];
const REGIONS: [&str; 9] =
    ["Africa", "America", "Antarctica", "Asia", "Atlantic", "Australia", "Europe", "Indian", "Pacific"];
const LOG_LINES_SHOWN: usize = 200;

#[derive(Default)]
struct State {
    stack: Vec<String>,
    notice: String,
    /// What has been typed into the page's fields.
    typed: HashMap<String, String>,
    // Network facts, loaded in the background.
    wifi_on: bool,
    ssh: ssh::State,
    channel: updates::Channel,
    /// A newer version that was found.
    update: Option<String>,
    networks: Vec<network::Network>,
    /// The device of the page that is open.
    device: Option<network::Device>,
    profile: (bool, bool),
    /// The network a password is being asked for.
    joining: String,
    /// "wifi" or "ethernet": whose address the IPv4 page changes.
    ipv4_kind: &'static str,
    manual: bool,
    cpu: (u64, u64),
    log_level: i32,
    log_paused: bool,
    confirm: &'static str,
    refreshed: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static TIMER: Timer = Timer::default();
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

fn page() -> String {
    with(|s| s.stack.last().cloned().unwrap_or_else(|| "main".into()))
}

pub fn wire(ui: &MainWindow) {
    let state = ui.global::<SettingsState>();

    macro_rules! on {
        ($register:ident, |$window:ident $(, $arg:ident)*| $body:expr) => {{
            let ui = ui.as_weak();
            state.$register(move |$($arg),*| {
                if let Some($window) = ui.upgrade() {
                    $body
                }
            });
        }};
    }

    on!(on_home, |window| {
        with(|s| s.stack.clear());
        show(&window);
    });
    on!(on_open, |window, name| open(&window, &name));
    on!(on_back, |window| back(&window));
    on!(on_activate, |window, id| activate(&window, &id));
    on!(on_info, |window, _id| {
        with(|s| s.profile = (true, false));
        open(&window, "wifi-network");
    });
    on!(on_toggled, |window, id, value| toggled(&window, &id, value));
    on!(on_edited, |_window, id, text| {
        with(|s| s.typed.insert(id.into(), text.into()));
    });
    on!(on_submitted, |window, id| submitted(&window, &id));
    on!(on_confirmed, |window| confirmed(&window));
    on!(on_cancelled, |window| ask(&window, "", "", ""));
    on!(on_choose_log_level, |window, level| {
        with(|s| s.log_level = level);
        window.global::<SettingsState>().set_log_level(level);
        show_logs(&window);
    });
    on!(on_toggle_log_pause, |window| {
        let paused = with(|s| {
            s.log_paused = !s.log_paused;
            s.log_paused
        });
        window.global::<SettingsState>().set_log_paused(paused);
        show_logs(&window);
    });

    // Live pages refresh themselves.
    let ui = ui.as_weak();
    TIMER.with(|timer| {
        timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let Some(window) = ui.upgrade() else { return };
            if window.get_open_app_id() != "settings" {
                return;
            }
            let due = |seconds| with(|s| s.refreshed.is_none_or(|at| at.elapsed() >= Duration::from_secs(seconds)));
            match page().as_str() {
                "system" if due(2) => show(&window),
                "logs" if !with(|s| s.log_paused) => show_logs(&window),
                "wifi" if due(10) => load(&window),
                "ethernet" if due(5) => load(&window),
                _ => {}
            }
        });
    });
}

fn open(window: &MainWindow, name: &str) {
    with(|s| {
        s.stack.push(name.to_owned());
        s.notice.clear();
        s.typed.clear();
    });
    show(window);
    load(window);
}

fn back(window: &MainWindow) {
    with(|s| {
        s.stack.pop();
        s.notice.clear();
        s.typed.clear();
    });
    show(window);
    load(window);
}

fn notice(window: &MainWindow, text: impl Into<String>) {
    with(|s| s.notice = text.into());
    window.global::<SettingsState>().set_notice(with(|s| s.notice.clone()).into());
}

// --- background work ------------------------------------------------------------

/// Runs blocking work off the UI thread, then `done` back on it.
fn background<T: Send + 'static>(
    ui: Weak<MainWindow>,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&MainWindow, T) + Send + 'static,
) {
    wavelet_music::handle().spawn_blocking(move || {
        let result = work();
        let _ = ui.upgrade_in_event_loop(move |window| done(&window, result));
    });
}

/// Fetches what the open page needs from NetworkManager.
fn load(window: &MainWindow) {
    let page = page();
    if page == "remote" && ssh::available() {
        return ssh_change(window, ssh::state);
    }
    if matches!(page.as_str(), "software-update" | "update-channel") && updates::available() {
        return channel_change(window, updates::channel);
    }
    let kind = match page.as_str() {
        "wifi" | "wifi-network" => "wifi",
        "ethernet" => "ethernet",
        "ipv4" => with(|s| s.ipv4_kind),
        _ => return,
    };
    with(|s| s.refreshed = Some(Instant::now()));
    let wanted = page.clone();

    background(
        window.as_weak(),
        move || {
            let on = network::wifi_on()?;
            let networks = if wanted == "wifi" && on { network::networks()? } else { Vec::new() };
            let device = network::device(kind)?;
            let profile = match &device {
                Some(device) if !device.connection.is_empty() => network::profile(&device.connection)?,
                _ => (false, false),
            };
            Ok::<_, String>((on, networks, device, profile))
        },
        move |window, result| {
            if self::page() != page {
                return;
            }
            match result {
                Ok((on, networks, device, profile)) => {
                    // The IPv4 page is being edited: fill it in only once.
                    let first = with(|s| {
                        let first = s.device.is_none() || page != "ipv4";
                        (s.wifi_on, s.networks, s.device, s.profile) = (on, networks, device, profile);
                        if first {
                            s.manual = profile.1;
                        }
                        first
                    });
                    if first {
                        show(window);
                    }
                }
                Err(message) => notice(window, message),
            }
        },
    );
}

/// Runs a network change, then reloads the page (or goes back).
fn change(window: &MainWindow, progress: &str, then_back: bool, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
    notice(window, progress);
    let from = page();
    background(window.as_weak(), work, move |window, result| match result {
        Ok(()) => {
            info!("network settings changed");
            if page() == from {
                if then_back {
                    back(window);
                } else {
                    notice(window, "");
                    load(window);
                }
            }
        }
        Err(message) => {
            warn!("network: {message}");
            if page() == from {
                notice(window, message);
            }
        }
    });
}

/// Asks the SSH helper something and shows where that leaves SSH.
fn ssh_change(window: &MainWindow, work: impl FnOnce() -> Result<ssh::State, String> + Send + 'static) {
    background(window.as_weak(), work, |window, result| {
        match result {
            Ok(state) => with(|s| s.ssh = state),
            Err(message) => {
                warn!("ssh: {message}");
                notice(window, message);
            }
        }
        if matches!(page().as_str(), "remote" | "ssh-password") {
            show(window);
        }
    });
}

/// Reads or changes the update channel and shows it.
fn channel_change(window: &MainWindow, work: impl FnOnce() -> Result<updates::Channel, String> + Send + 'static) {
    background(window.as_weak(), work, |window, result| {
        match result {
            Ok(channel) => with(|s| s.channel = channel),
            Err(message) => notice(window, message),
        }
        if matches!(page().as_str(), "software-update" | "update-channel") {
            show(window);
        }
    });
}

fn check_for_update(window: &MainWindow) {
    notice(window, "Checking…");
    background(window.as_weak(), updates::check, |window, result| {
        let message = match result {
            Ok(found) => {
                let message = if found.is_some() { "" } else { "Wavelet is up to date." };
                with(|s| s.update = found);
                message.to_owned()
            }
            Err(message) => {
                warn!("update: {message}");
                message
            }
        };
        if page() == "software-update" {
            show(window);
            notice(window, message);
        }
    });
}

// --- rows -------------------------------------------------------------------------

fn row(id: &str, title: &str, kind: &str) -> SettingsRow {
    SettingsRow { id: id.into(), title: title.into(), kind: kind.into(), ..SettingsRow::default() }
}

fn valued(id: &str, title: &str, kind: &str, value: impl AsRef<str>) -> SettingsRow {
    SettingsRow { value: value.as_ref().into(), ..row(id, title, kind) }
}

fn switch(id: &str, title: &str, on: bool) -> SettingsRow {
    SettingsRow { on, ..row(id, title, "toggle") }
}

fn check(id: &str, title: &str, on: bool) -> SettingsRow {
    SettingsRow { on, ..row(id, title, "check") }
}

fn input(id: &str, title: &str, value: &str, secret: bool) -> SettingsRow {
    // Rows are rebuilt on some taps: keep what was typed.
    let value = with(|s| s.typed.get(id).cloned()).unwrap_or_else(|| value.to_owned());
    SettingsRow { secret, ..valued(id, title, "input", value) }
}

fn info_row(title: &str, value: impl AsRef<str>) -> SettingsRow {
    let value = value.as_ref();
    valued("", title, "info", if value.is_empty() { "—" } else { value })
}

fn minutes(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        1 => "1 Minute".into(),
        minutes => format!("{minutes} Minutes"),
    }
}

/// "America/Argentina/Buenos_Aires" -> "Argentina / Buenos Aires"
fn city(zone: &str) -> String {
    zone.split_once('/').map_or(zone, |(_, city)| city).replace('/', " / ").replace('_', " ")
}

fn zone_label() -> String {
    let chosen = settings().timezone;
    if !chosen.is_empty() {
        return city(&chosen);
    }
    TimeZone::system().iana_name().map_or_else(|| "System".into(), city)
}

fn ipv4_rows(device: &network::Device, manual: bool) -> Vec<SettingsRow> {
    vec![
        valued("ipv4", "Configure IPv4", "nav", if manual { "Manual" } else { "Automatic" }),
        info_row("IP address", &device.address),
        info_row("Subnet mask", &device.netmask),
        info_row("Router", &device.router),
        info_row("DNS", &device.dns),
    ]
}

/// (title, sections) of a page.
fn build(page: &str) -> (String, Vec<Vec<SettingsRow>>) {
    let settings = settings();
    let device = with(|s| s.device.clone()).unwrap_or_default();

    match page {
        "general" => (
            "General".into(),
            vec![
                vec![
                    valued("name", "Name", "nav", &settings.device_name),
                    valued("datetime", "Date & Time", "nav", ""),
                    valued("software-update", "Software Update", "nav", ""),
                    valued("about", "About", "nav", ""),
                ],
                vec![row("restart", "Restart", "action"), row("reset", "Reset", "danger")],
            ],
        ),
        "software-update" => {
            let (channel, found) = with(|s| (s.channel, s.update.clone()));
            let mut sections = vec![vec![info_row("Software Version", system::VERSION)]];
            if updates::available() {
                sections.push(vec![valued("update-channel", "Update Channel", "nav", channel.name())]);
                if channel == updates::Channel::Main {
                    sections.push(vec![match found {
                        Some(version) => row("install", &format!("Install {version}"), "action"),
                        None => row("check", "Check for Updates", "action"),
                    }]);
                }
            }
            ("Software Update".into(), sections)
        }
        "update-channel" => {
            let chosen = with(|s| s.channel);
            let choice = |id: &str, channel: updates::Channel| check(id, channel.name(), channel == chosen);
            (
                "Update Channel".into(),
                vec![vec![
                    choice("main", updates::Channel::Main),
                    choice("self", updates::Channel::SelfDeployed),
                ]],
            )
        }
        "name" => ("Name".into(), vec![vec![input("name", "Name", &settings.device_name, false)]]),
        "datetime" => (
            "Date & Time".into(),
            vec![
                vec![valued("timezone", "Time Zone", "nav", zone_label())],
                vec![switch("24h", "24-Hour Time", settings.clock_24h)],
            ],
        ),
        "timezone" => {
            let region = |name: &str| settings.timezone.starts_with(&format!("{name}/"));
            let mut rows: Vec<SettingsRow> = REGIONS
                .iter()
                .map(|name| valued(name, name, "nav", if region(name) { city(&settings.timezone) } else { String::new() }))
                .collect();
            rows.push(check("UTC", "UTC", settings.timezone == "UTC"));
            ("Time Zone".into(), vec![vec![check("system", "Use System Time Zone", settings.timezone.is_empty())], rows])
        }
        "screensaver" => (
            "Screensaver".into(),
            vec![SCREENSAVER_CHOICES.iter().map(|&m| check(&m.to_string(), &minutes(m), m == settings.screensaver_minutes)).collect()],
        ),
        "wifi" => {
            let (on, networks) = with(|s| (s.wifi_on, s.networks.clone()));
            let network_row = |n: &network::Network| SettingsRow {
                on: n.active,
                secret: n.secured,
                ..valued(&n.ssid, &n.ssid, "network", "Secured")
            };
            let mut sections = vec![vec![switch("wifi", "Wi-Fi", on)]];
            sections.push(networks.iter().filter(|n| n.active).map(network_row).collect());
            sections.push(networks.iter().filter(|n| !n.active).map(network_row).collect());
            ("Wi-Fi".into(), sections)
        }
        "wifi-password" => {
            let ssid = with(|s| s.joining.clone());
            (
                "Enter Password".into(),
                vec![
                    vec![info_row("Network", &ssid), input("password", "Password", "", true)],
                    vec![row("join", "Join", "action")],
                ],
            )
        }
        "wifi-network" => {
            let (auto, manual) = with(|s| s.profile);
            (
                device.connection.clone(),
                vec![
                    vec![switch("autojoin", "Auto-Join", auto)],
                    ipv4_rows(&device, manual),
                    vec![row("forget", "Forget This Network", "danger")],
                ],
            )
        }
        "ethernet" => {
            let manual = with(|s| s.profile.1);
            let status = if device.connected { "Connected" } else { "Not Connected" };
            let mut sections = vec![vec![
                info_row("Status", status),
                info_row("Link Speed", &device.speed),
                info_row("MAC Address", &device.mac),
            ]];
            if device.connected {
                sections.push(ipv4_rows(&device, manual));
            }
            ("Ethernet".into(), sections)
        }
        "ipv4" => {
            let manual = with(|s| s.manual);
            let mut sections = vec![vec![check("auto", "Automatic", !manual), check("manual", "Manual", manual)]];
            if manual {
                sections.push(vec![
                    input("address", "IP address", &device.address, false),
                    input("netmask", "Subnet", &device.netmask, false),
                    input("router", "Router", &device.router, false),
                    input("dns", "DNS", &device.dns, false),
                ]);
            }
            sections.push(vec![row("apply", "Apply", "action")]);
            ("Configure IPv4".into(), sections)
        }
        "remote" => {
            let mut sections = vec![vec![
                switch("remote", "Allow Remote Control", settings.remote_enabled),
                info_row("Address", format!("{}:{}", system::address(), wavelet_music::mpd::PORT)),
            ]];
            let mut security = vec![switch("require", "Require Password", settings.remote_password_required)];
            if settings.remote_password_required {
                let value = if settings.remote_password.is_empty() { "Not set" } else { "••••••••" };
                security.push(valued("remote-password", "Password", "nav", value));
            }
            sections.push(security);
            if ssh::available() {
                let state = with(|s| s.ssh);
                let password = if state == ssh::State::Unset { "Not set" } else { "••••••••" };
                let mut rows = vec![
                    switch("ssh", "SSH", state == ssh::State::On),
                    valued("ssh-password", "SSH Password", "nav", password),
                ];
                if state == ssh::State::On {
                    // The number, as ".local" names don't resolve on every network.
                    rows.push(info_row("Connect With", format!("ssh {}@{}", ssh::USER, system::ip_address())));
                }
                sections.push(rows);
            }
            ("Remote Control".into(), sections)
        }
        "remote-password" => (
            "Password".into(),
            vec![vec![input("remote-password", "Password", &settings.remote_password, true)]],
        ),
        "ssh-password" => ("SSH Password".into(), vec![vec![input("ssh-password", "Password", "", true)]]),
        "system" => (
            "System".into(),
            vec![vec![info_row("Uptime", system::uptime()), valued("logs", "Logs", "nav", "")]],
        ),
        "about" => (
            "About".into(),
            vec![vec![
                info_row("Name", &settings.device_name),
                info_row("Software Version", system::VERSION),
                info_row("Hostname", system::hostname()),
                info_row("Kernel", system::kernel()),
            ]],
        ),
        "sound" => ("Sound".into(), Vec::new()),
        "display" => ("Display".into(), Vec::new()),
        "logs" => ("Logs".into(), Vec::new()),
        region if REGIONS.contains(&region) => {
            let prefix = format!("{region}/");
            let mut zones: Vec<String> = jiff::tz::db()
                .available()
                .map(|name| name.as_str().to_owned())
                .filter(|name| name.starts_with(&prefix))
                .collect();
            zones.sort();
            let rows = zones.iter().map(|zone| check(zone, &city(zone), *zone == settings.timezone)).collect();
            (region.into(), vec![rows])
        }
        _ => (String::new(), Vec::new()),
    }
}

/// Puts the page on top of the stack on screen.
pub fn show(window: &MainWindow) {
    let state = window.global::<SettingsState>();
    let page = page();
    let (title, sections) = build(&page);

    let sections: Vec<SettingsSection> = sections
        .into_iter()
        .filter(|rows| !rows.is_empty())
        .map(|rows| SettingsSection { rows: ModelRc::new(VecModel::from(rows)) })
        .collect();

    if page == "system" {
        let stats = with(|s| {
            s.refreshed = Some(Instant::now());
            system::stats(&mut s.cpu)
        });
        state.set_stats(ModelRc::new(VecModel::from(stats)));
    }
    state.set_notice(with(|s| s.notice.clone()).into());
    // The main list has no title of its own; keep the old one while sliding.
    if page != "main" {
        state.set_title(title.into());
        state.set_sections(ModelRc::new(VecModel::from(sections)));
    }
    state.set_page(page.as_str().into());
    if page == "logs" {
        show_logs(window);
    }
}

fn show_logs(window: &MainWindow) {
    let level = with(|s| s.log_level);
    let state = window.global::<SettingsState>();
    let zone = match TimeZone::get(&settings().timezone) {
        Ok(zone) if !settings().timezone.is_empty() => zone,
        _ => ZonedDateTime::now().time_zone().clone(),
    };
    let mut lines: Vec<LogLine> = wavelet_core::logging::lines()
        .iter()
        .filter(|line| match level {
            1 => line.level == Level::WARN,
            2 => line.level == Level::ERROR,
            _ => true,
        })
        .rev()
        .take(LOG_LINES_SHOWN)
        .map(|line| LogLine {
            time: Timestamp::try_from(line.time)
                .map(|time| time.to_zoned_datetime(zone.clone()).strftime("%H:%M:%S").to_string())
                .unwrap_or_default()
                .into(),
            level: line.level.as_str().into(),
            source: line.source.as_str().into(),
            message: line.message.as_str().into(),
        })
        .collect();
    lines.reverse();

    // Rebuilding an unchanged list would fight a finger scrolling it.
    use slint::Model;
    let current = state.get_logs();
    if current.row_count() != lines.len() || current.iter().ne(lines.iter().cloned()) {
        state.set_logs(ModelRc::new(VecModel::from(lines)));
    }
}

// --- what touching does -------------------------------------------------------

fn activate(window: &MainWindow, id: &str) {
    let page = page();
    match (page.as_str(), id) {
        ("general", "name" | "datetime" | "software-update" | "about")
        | ("software-update", "update-channel")
        | ("datetime", "timezone")
        | ("system", "logs")
        | ("remote", "remote-password" | "ssh-password") => open(window, id),

        ("screensaver", _) => {
            if let Ok(value) = id.parse() {
                update(|s| s.screensaver_minutes = value);
                crate::show(window, &settings());
                show(window);
            }
        }
        ("timezone", "system" | "UTC") => {
            update(|s| s.timezone = if id == "UTC" { id.into() } else { String::new() });
            show(window);
        }
        ("timezone", region) => open(window, region),
        (region, zone) if REGIONS.contains(&region) => {
            update(|s| s.timezone = zone.into());
            info!("time zone set to {zone}");
            show(window);
        }

        ("wifi", ssid) => {
            let Some(network) = with(|s| s.networks.iter().find(|n| n.ssid == ssid).cloned()) else { return };
            if network.active {
                with(|s| s.profile = (true, false));
                return open(window, "wifi-network");
            }
            let (ssid, ui) = (network.ssid.clone(), window.as_weak());
            // A saved or open network joins at once; others ask for the password.
            background(
                ui,
                {
                    let ssid = ssid.clone();
                    move || !network.secured || network::known(&ssid)
                },
                move |window, direct| {
                    if self::page() != "wifi" {
                        return;
                    }
                    if direct {
                        change(window, "Joining…", false, move || network::join(&ssid, None));
                    } else {
                        with(|s| s.joining = ssid);
                        open(window, "wifi-password");
                    }
                },
            );
        }
        ("wifi-password", "join") => submitted(window, "password"),
        ("wifi-network", "ipv4") | ("ethernet", "ipv4") => {
            with(|s| {
                s.ipv4_kind = if page == "ethernet" { "ethernet" } else { "wifi" };
                s.manual = s.profile.1;
            });
            open(window, "ipv4");
        }
        ("wifi-network", "forget") => {
            ask(window, "forget", "Forget This Network?", "Wavelet will no longer join it by itself.");
        }
        ("ipv4", "auto" | "manual") => {
            with(|s| s.manual = id == "manual");
            show(window);
        }
        ("ipv4", "apply") => {
            let Some(device) = with(|s| s.device.clone()).filter(|d| !d.connection.is_empty()) else {
                return notice(window, "There's no active connection to change.");
            };
            let manual = with(|s| {
                s.manual.then(|| {
                    let field = |id: &str, now: &str| s.typed.get(id).cloned().unwrap_or_else(|| now.to_owned());
                    network::Manual {
                        address: field("address", &device.address),
                        netmask: field("netmask", &device.netmask),
                        router: field("router", &device.router),
                        dns: field("dns", &device.dns),
                    }
                })
            });
            change(window, "Applying…", true, move || network::set_ipv4(&device.connection, manual.as_ref()));
        }

        ("software-update", "check") => check_for_update(window),
        ("software-update", "install") => {
            ask(window, "install", "Install Update?", "Wavelet restarts, and playback stops.");
        }
        ("update-channel", "main") => channel_change(window, || updates::set_channel(updates::Channel::Main)),
        ("update-channel", "self") => ask(
            window,
            "self-deployed",
            "Self-Deployed?",
            "Anyone with your SSH password can then replace Wavelet. Updates from GitHub stop.",
        ),
        ("general", "restart") => ask(window, "restart", "Restart?", "The whole device restarts, and playback stops."),
        ("general", "reset") => ask(
            window,
            "reset",
            "Reset Wavelet?",
            "This erases your settings, sign-in and favorite stations. Wi-Fi networks are kept.",
        ),
        _ => {}
    }
}

fn toggled(window: &MainWindow, id: &str, value: bool) {
    match id {
        "24h" => {
            update(|s| s.clock_24h = value);
        }
        "remote" | "require" => {
            update(|s| {
                if id == "remote" {
                    s.remote_enabled = value;
                } else {
                    s.remote_password_required = value;
                }
            });
            wavelet_music::apply_remote_settings(window);
            // A required password that isn't set yet would lock everyone out.
            if id == "require" && value && settings().remote_password.is_empty() {
                return open(window, "remote-password");
            }
        }
        "wifi" => {
            with(|s| {
                s.wifi_on = value;
                s.networks.clear();
            });
            change(window, if value { "Turning on…" } else { "Turning off…" }, false, move || network::set_wifi(value));
        }
        "ssh" => {
            // It can't be turned on without a password: ask for one first.
            if value && with(|s| s.ssh) == ssh::State::Unset {
                return open(window, "ssh-password");
            }
            info!("SSH turned {}", if value { "on" } else { "off" });
            with(|s| s.ssh = if value { ssh::State::On } else { ssh::State::Off });
            ssh_change(window, move || ssh::set_on(value));
        }
        "autojoin" => {
            let Some(device) = with(|s| s.device.clone()) else { return };
            with(|s| s.profile.0 = value);
            change(window, "", false, move || network::set_autoconnect(&device.connection, value));
        }
        _ => {}
    }
    show(window);
}

/// The keyboard's Done key, or the page's action row.
fn submitted(window: &MainWindow, id: &str) {
    let typed = with(|s| s.typed.get(id).cloned());
    match (page().as_str(), id) {
        ("name", "name") => {
            if let Some(name) = typed.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
                update(|s| s.device_name = name);
            }
            back(window);
        }
        ("remote-password", _) => {
            if let Some(password) = typed {
                update(|s| s.remote_password = password);
                wavelet_music::apply_remote_settings(window);
            }
            back(window);
        }
        ("ssh-password", _) => {
            let Some(password) = typed.filter(|p| p.chars().count() >= 8) else {
                return notice(window, "SSH passwords have at least 8 characters.");
            };
            back(window);
            ssh_change(window, move || ssh::set_password(&password));
        }
        ("wifi-password", "password") => {
            let Some(password) = typed.filter(|p| p.len() >= 8) else {
                return notice(window, "Wi-Fi passwords have at least 8 characters.");
            };
            let ssid = with(|s| s.joining.clone());
            change(window, "Joining…", true, move || network::join(&ssid, Some(&password)));
        }
        _ => {}
    }
}

fn ask(window: &MainWindow, action: &'static str, title: &str, text: &str) {
    with(|s| s.confirm = action);
    let state = window.global::<SettingsState>();
    state.set_confirm_title(title.into());
    state.set_confirm_text(text.into());
}

fn confirmed(window: &MainWindow) {
    let action = with(|s| s.confirm);
    ask(window, "", "", "");
    match action {
        "forget" => {
            let Some(device) = with(|s| s.device.clone()) else { return };
            change(window, "Forgetting…", true, move || network::forget(&device.connection));
        }
        "self-deployed" => {
            info!("update channel: self-deployed");
            with(|s| s.update = None);
            channel_change(window, || updates::set_channel(updates::Channel::SelfDeployed));
        }
        "install" => {
            info!("installing an update");
            notice(window, "Downloading…");
            background(window.as_weak(), updates::install, |window, result| {
                let message = match result {
                    Ok(()) => "Installing. Wavelet restarts in a moment.".to_owned(),
                    Err(message) => {
                        warn!("update: {message}");
                        message
                    }
                };
                notice(window, message);
            });
        }
        "restart" => {
            info!("restarting");
            wavelet_config::flush();
            background(window.as_weak(), system::restart, |window, result| {
                if let Err(message) = result {
                    warn!("restart failed: {message}");
                    notice(window, message);
                }
            });
        }
        "reset" => {
            info!("resetting");
            if ssh::available()
                && let Err(message) = ssh::forget()
            {
                warn!("ssh: {message}");
            }
            window.global::<MusicState>().invoke_sign_out();
            wavelet_config::remove("radio_favorites.toml");
            wavelet_config::remove("radio_favorites.json");
            wavelet_config::reset();
            wavelet_config::flush();
            // Start over, so nothing keeps the old values in memory.
            use std::os::unix::process::CommandExt;
            let error = std::env::current_exe().map(|exe| std::process::Command::new(exe).exec());
            warn!("couldn't start again: {error:?}");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_places_and_times() {
        assert_eq!(city("America/Argentina/Buenos_Aires"), "Argentina / Buenos Aires");
        assert_eq!(city("UTC"), "UTC");
        assert_eq!((minutes(0), minutes(1), minutes(5)), ("Never".into(), "1 Minute".into(), "5 Minutes".into()));
    }
}
