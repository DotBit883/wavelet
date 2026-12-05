//! Wi-Fi and Ethernet through NetworkManager's `nmcli`. Every call blocks, so
//! run them off the UI thread.

use std::{
    io::Write,
    net::Ipv4Addr,
    process::{Command, Stdio},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    pub secured: bool,
    pub active: bool,
    pub signal: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub connected: bool,
    /// NetworkManager's name for the connection in use.
    pub connection: String,
    pub mac: String,
    /// "1 Gbps"
    pub speed: String,
    pub address: String,
    pub netmask: String,
    pub router: String,
    pub dns: String,
}

/// A manual IPv4 setup.
#[derive(Clone, Debug, Default)]
pub struct Manual {
    pub address: String,
    pub netmask: String,
    pub router: String,
    pub dns: String,
}

fn nmcli(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new("nmcli")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "NetworkManager isn't available.".to_owned())?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = writeln!(stdin, "{input}");
    }
    let output = child.wait_with_output().map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(reason(&String::from_utf8_lossy(&output.stderr)))
}

/// What went wrong, out of what `nmcli` printed. A failed connection ends with a
/// "Hint:" about reading logs, so the last line alone would hide the reason.
fn reason(stderr: &str) -> String {
    let mut lines = stderr.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("Hint:"));
    let error = lines.clone().find(|line| line.starts_with("Error:"));
    let line = error.or_else(|| lines.next_back()).unwrap_or("nmcli failed");
    line.trim_start_matches("Error: ").to_owned()
}

/// Splits one line of `nmcli -t` output, where `:` and `\` are escaped.
fn fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => fields.last_mut().unwrap().extend(chars.next()),
            ':' => fields.push(String::new()),
            c => fields.last_mut().unwrap().push(c),
        }
    }
    fields
}

pub fn wifi_on() -> Result<bool, String> {
    Ok(nmcli(&["radio", "wifi"], None)?.trim() == "enabled")
}

pub fn set_wifi(on: bool) -> Result<(), String> {
    nmcli(&["radio", "wifi", if on { "on" } else { "off" }], None).map(drop)
}

pub fn networks() -> Result<Vec<Network>, String> {
    let text = nmcli(&["-t", "-f", "IN-USE,SSID,SECURITY,SIGNAL", "device", "wifi", "list"], None)?;
    Ok(parse_networks(&text))
}

fn parse_networks(text: &str) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for line in text.lines() {
        let [active, ssid, security, signal] = &fields(line)[..] else { continue };
        if ssid.is_empty() {
            continue;
        }
        let network = Network {
            ssid: ssid.clone(),
            secured: !security.is_empty() && security != "--",
            active: active == "*",
            signal: signal.parse().unwrap_or(0),
        };
        // One row per name, however many access points there are.
        match networks.iter_mut().find(|known| known.ssid == network.ssid) {
            Some(known) => {
                known.active |= network.active;
                known.signal = known.signal.max(network.signal);
            }
            None => networks.push(network),
        }
    }
    networks.sort_by_key(|network| (!network.active, u8::MAX - network.signal));
    networks
}

/// Whether there is a saved connection of this name.
pub fn known(name: &str) -> bool {
    nmcli(&["-t", "-f", "NAME", "connection", "show"], None)
        .is_ok_and(|text| text.lines().any(|line| fields(line)[0] == name))
}

/// Joins a network. The password goes through stdin, not the command line
/// (where other processes could read it).
pub fn join(ssid: &str, password: Option<&str>) -> Result<(), String> {
    match password {
        Some(password) => nmcli(&["--ask", "device", "wifi", "connect", ssid], Some(password)),
        None if known(ssid) => nmcli(&["connection", "up", "id", ssid], None),
        None => nmcli(&["device", "wifi", "connect", ssid], None),
    }
    .map(drop)
}

/// The first device of `kind` ("wifi" or "ethernet"), preferring a connected one.
pub fn device(kind: &str) -> Result<Option<Device>, String> {
    let list = nmcli(&["-t", "-f", "DEVICE,TYPE,STATE", "device"], None)?;
    let mut devices: Vec<(String, bool)> = list
        .lines()
        .map(fields)
        .filter(|f| f.len() >= 3 && f[1] == kind)
        .map(|f| (f[0].clone(), f[2].starts_with("connected")))
        .collect();
    devices.sort_by_key(|(_, connected)| !connected);
    let Some((name, connected)) = devices.into_iter().next() else { return Ok(None) };

    let show = nmcli(&["-t", "-f", "GENERAL.CONNECTION,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS", "device", "show", &name], None)?;
    let mut device = parse_device(&show);
    device.connected = connected;
    let sys = |file: &str| std::fs::read_to_string(format!("/sys/class/net/{name}/{file}")).unwrap_or_default();
    device.mac = sys("address").trim().to_uppercase();
    device.speed = match sys("speed").trim().parse::<i64>() {
        Ok(speed) if speed >= 1000 => format!("{} Gbps", speed as f32 / 1000.0),
        Ok(speed) if speed > 0 => format!("{speed} Mbps"),
        _ => String::new(),
    };
    Ok(Some(device))
}

fn parse_device(text: &str) -> Device {
    let mut device = Device::default();
    for line in text.lines() {
        // Values here (addresses) may contain ':' after the first one.
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.replace("\\:", ":");
        if key == "GENERAL.CONNECTION" {
            device.connection = value;
        } else if key.starts_with("IP4.ADDRESS") && device.address.is_empty() {
            let (address, prefix) = value.split_once('/').unwrap_or((&value, "24"));
            device.netmask = netmask(prefix.parse().unwrap_or(24));
            device.address = address.to_owned();
        } else if key == "IP4.GATEWAY" {
            device.router = value;
        } else if key.starts_with("IP4.DNS") && device.dns.is_empty() {
            device.dns = value;
        }
    }
    device
}

fn netmask(prefix: u32) -> String {
    let bits = u32::MAX.checked_shl(32 - prefix.min(32)).unwrap_or(0);
    Ipv4Addr::from(bits).to_string()
}

fn prefix(netmask: &str) -> Option<u32> {
    let bits = u32::from(netmask.parse::<Ipv4Addr>().ok()?);
    (bits.count_ones() == bits.leading_ones()).then(|| bits.count_ones())
}

/// (joins by itself, address is set by hand)
pub fn profile(connection: &str) -> Result<(bool, bool), String> {
    let text = nmcli(&["-g", "connection.autoconnect,ipv4.method", "connection", "show", "id", connection], None)?;
    let mut lines = text.lines();
    Ok((lines.next() == Some("yes"), lines.next() == Some("manual")))
}

pub fn set_autoconnect(connection: &str, on: bool) -> Result<(), String> {
    let value = if on { "yes" } else { "no" };
    nmcli(&["connection", "modify", "id", connection, "connection.autoconnect", value], None).map(drop)
}

pub fn forget(connection: &str) -> Result<(), String> {
    nmcli(&["connection", "delete", "id", connection], None).map(drop)
}

/// Switches to DHCP (`None`) or a manual address, and reconnects.
pub fn set_ipv4(connection: &str, manual: Option<&Manual>) -> Result<(), String> {
    let modify = ["connection", "modify", "id", connection];
    let args: Vec<String> = match manual {
        None => ["ipv4.method", "auto", "ipv4.addresses", "", "ipv4.gateway", "", "ipv4.dns", ""]
            .map(str::to_owned)
            .to_vec(),
        Some(manual) => {
            let (address, router, dns, bits) = check(manual)?;
            vec![
                "ipv4.method".into(),
                "manual".into(),
                "ipv4.addresses".into(),
                format!("{address}/{bits}"),
                "ipv4.gateway".into(),
                router,
                "ipv4.dns".into(),
                dns,
            ]
        }
    };
    let all: Vec<&str> = modify.into_iter().chain(args.iter().map(String::as_str)).collect();
    nmcli(&all, None)?;
    nmcli(&["connection", "up", "id", connection], None).map(drop)
}

/// Rejects typing mistakes before they cut the device off the network.
fn check(manual: &Manual) -> Result<(String, String, String, u32), String> {
    let address = |text: &str, what: &str| {
        text.trim().parse::<Ipv4Addr>().map(|a| a.to_string()).map_err(|_| format!("{what} isn't a valid address."))
    };
    Ok((
        address(&manual.address, "The IP address")?,
        address(&manual.router, "The router")?,
        address(&manual.dns, "The DNS server")?,
        prefix(manual.netmask.trim()).ok_or("The subnet mask isn't valid.")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_reason_for_a_failure() {
        let text = "Error: Connection activation failed: No secrets.\nHint: use 'journalctl -xe' to get more details.\n";
        assert_eq!(reason(text), "Connection activation failed: No secrets.");
        assert_eq!(reason(""), "nmcli failed");
    }

    #[test]
    fn reads_network_lists() {
        let text = "*:Home\\:5G:WPA2:70\n:Home\\:5G:WPA2:90\n:Cafe::40\n::WPA2:99\n";
        let networks = parse_networks(text);
        assert_eq!(networks.len(), 2);
        assert_eq!(networks[0], Network { ssid: "Home:5G".into(), secured: true, active: true, signal: 90 });
        assert!(!networks[1].secured);
    }

    #[test]
    fn reads_addresses_and_checks_manual_ones() {
        let device = parse_device("GENERAL.CONNECTION:Wired\nIP4.ADDRESS[1]:192.168.1.42/24\nIP4.GATEWAY:192.168.1.1\nIP4.DNS[1]:1.1.1.1\n");
        assert_eq!((device.address.as_str(), device.netmask.as_str()), ("192.168.1.42", "255.255.255.0"));
        assert_eq!(prefix("255.255.254.0"), Some(23));
        assert_eq!(prefix("255.0.255.0"), None);
        let mut manual = Manual {
            address: "10.0.0.2".into(),
            netmask: "255.255.255.0".into(),
            router: "10.0.0.1".into(),
            dns: "10.0.0.1".into(),
        };
        assert!(check(&manual).is_ok());
        manual.address = "10.0.0".into();
        assert!(check(&manual).is_err());
    }
}
