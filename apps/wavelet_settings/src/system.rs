//! What the System page shows, read from `/proc` and `/sys`.

use std::{fs, process::Command};

use wavelet_ui::SystemStat;

/// The release this was built from; the crate's version in a plain `cargo` build.
pub const VERSION: &str = match option_env!("WAVELET_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn stat(title: &str, value: String, detail: String, level: f32) -> SystemStat {
    SystemStat { title: title.into(), value: value.into(), detail: detail.into(), level }
}

fn percent(level: f32) -> String {
    format!("{:.0}%", level * 100.0)
}

/// (busy, total) processor time since boot.
fn cpu_times() -> (u64, u64) {
    let text = read("/proc/stat");
    let times: Vec<u64> = text.lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|n| n.parse().ok()).collect();
    let total: u64 = times.iter().take(8).sum();
    let idle: u64 = times.iter().skip(3).take(2).sum();
    (total - idle, total)
}

/// CPU, memory, temperature and storage. `last` carries the processor times
/// between calls, so the load is what happened since the previous one.
pub fn stats(last: &mut (u64, u64)) -> Vec<SystemStat> {
    let now = cpu_times();
    let cpu = now.0.saturating_sub(last.0) as f32 / now.1.saturating_sub(last.1).max(1) as f32;
    *last = now;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());

    let meminfo = read("/proc/meminfo");
    let kilobytes = |key: &str| {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix(key)?.split_whitespace().next()?.parse::<f32>().ok())
            .unwrap_or(0.0)
    };
    let (total, available) = (kilobytes("MemTotal:"), kilobytes("MemAvailable:"));
    let used = total - available;
    let gigabytes = |kb: f32| kb / 1024.0 / 1024.0;

    let temperature = read("/sys/class/thermal/thermal_zone0/temp").trim().parse::<f32>().ok().map(|t| t / 1000.0);

    // `df -kP /`: file system, size, used, available, ...
    let df = Command::new("df").args(["-kP", "/"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let disk: Vec<f32> = df.lines().nth(1).unwrap_or("").split_whitespace().skip(1).take(2).filter_map(|n| n.parse().ok()).collect();
    let (size, filled) = (disk.first().copied().unwrap_or(0.0), disk.get(1).copied().unwrap_or(0.0));

    vec![
        stat("CPU", percent(cpu), format!("{cores} cores"), cpu),
        stat(
            "Memory",
            percent(used / total.max(1.0)),
            format!("{:.1} / {:.1} GB", gigabytes(used), gigabytes(total)),
            used / total.max(1.0),
        ),
        match temperature {
            Some(t) => stat(
                "Temperature",
                format!("{t:.0}°C"),
                if t < 70.0 { "Normal" } else if t < 80.0 { "Warm" } else { "Hot" }.into(),
                t / 85.0,
            ),
            None => stat("Temperature", "—".into(), "No sensor".into(), 0.0),
        },
        stat(
            "Storage",
            percent(filled / size.max(1.0)),
            format!("{:.0} / {:.0} GB", gigabytes(filled), gigabytes(size)),
            filled / size.max(1.0),
        ),
    ]
}

/// "3 days, 4 hr"
pub fn uptime() -> String {
    let seconds = read("/proc/uptime").split_whitespace().next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) as u64;
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} hr, {minutes} min"),
        _ => format!("{days} {}, {hours} hr", if days == 1 { "day" } else { "days" }),
    }
}

pub fn hostname() -> String {
    read("/proc/sys/kernel/hostname").trim().to_owned()
}

pub fn kernel() -> String {
    read("/proc/sys/kernel/osrelease").trim().to_owned()
}

/// Where Home Assistant finds this device: its `.local` name when something
/// announces it, otherwise its address.
pub fn address() -> String {
    if std::path::Path::new("/run/avahi-daemon").exists() {
        return format!("{}.local", hostname());
    }
    ip_address()
}

/// The address on the local network, or the host name when there is none.
pub fn ip_address() -> String {
    // Connecting a UDP socket sends nothing; it only picks the local address.
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| hostname())
}

pub fn restart() -> Result<(), String> {
    match Command::new("systemctl").arg("reboot").output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
        Err(error) => Err(error.to_string()),
    }
}
