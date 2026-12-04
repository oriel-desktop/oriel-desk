//! The network, as NetworkManager has it on the system bus: Wi-Fi on or
//! off, the Wi-Fi device and the wired one that is connected, the
//! networks there are, and which of them are saved; joining one (with a
//! password, or as saved), leaving, forgetting, what there is to know of
//! a connection, how it comes by its IPv4 addresses, and WireGuard VPN
//! tunnels (listing, toggling, details, and importing `.conf` files).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::bus::{self, Props, owned};

pub const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const WIREGUARD_DEVICE: &str = "org.freedesktop.NetworkManager.Device.WireGuard";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
const IP6: &str = "org.freedesktop.NetworkManager.IP6Config";

/// A connection's settings: groups of keys, as NetworkManager sends them.
type Settings = HashMap<String, HashMap<String, OwnedValue>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Wifi {
    pub ssid: String,
    pub signal: u32,
    pub secured: bool,
    /// How, in nmcli's words (`WPA2`, `WPA1 WPA2`, `WPA3`…).
    pub security: String,
    pub connected: bool,
    /// The saved connection of it, while there is one.
    pub saved: Option<String>,
    /// The access point it is heard by best.
    pub access_point: String,
}

impl Wifi {
    pub fn known(&self) -> bool {
        self.saved.is_some()
    }
}

/// A device, and the connection it is on while it is on one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub device: String,
    /// What the kernel calls it (`wlan0`).
    pub interface: String,
    /// The connection's name, and its saved settings.
    pub connection: String,
    pub settings: String,
}

/// A saved WireGuard VPN tunnel, and whether it is currently up.
#[derive(Clone, Debug, PartialEq)]
pub struct WireGuard {
    pub name: String,
    /// The saved connection object path in NetworkManager.
    pub settings: String,
    /// The kernel interface name (`wg0`).
    pub interface: String,
    /// The active connection object path while coming up or connected.
    pub active: Option<String>,
    pub connected: bool,
    pub connecting: bool,
    pub autoconnect: bool,
    /// The first peer's endpoint, when configured.
    pub endpoint: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    /// Whether NetworkManager answered.
    pub there: bool,
    pub wifi_on: bool,
    /// The Wi-Fi device, and the wired one that is connected.
    pub wifi: Option<Link>,
    pub wired: Option<Link>,
    /// The networks there are, the strongest first.
    pub networks: Vec<Wifi>,
    /// Saved WireGuard tunnels, connected ones first.
    pub wireguard: Vec<WireGuard>,
}

impl Net {
    pub fn connected(&self) -> Option<&Wifi> {
        self.networks.iter().find(|w| w.connected)
    }

    pub fn active_wireguard(&self) -> impl Iterator<Item = &WireGuard> {
        self.wireguard.iter().filter(|w| w.connected)
    }
}

fn path(p: &str) -> Result<ObjectPath<'_>, String> {
    ObjectPath::try_from(p).map_err(|e| e.to_string())
}

/// The device, with the connection it is on.
fn link(device: &str, d: &Props) -> Link {
    let mut l = Link {
        device: device.to_owned(),
        interface: d.string("Interface"),
        ..Link::default()
    };
    if let Some(active) = d.get::<OwnedObjectPath>("ActiveConnection")
        && active.as_str() != "/"
        && let Ok(a) = bus::properties(NM, active.as_str(), ACTIVE)
    {
        l.connection = a.string("Id");
        l.settings = a
            .get::<OwnedObjectPath>("Connection")
            .map(|p| p.to_string())
            .unwrap_or_default();
    }
    l
}

pub fn read() -> Net {
    let Ok(nm) = bus::properties(NM, NM_PATH, NM) else {
        return Net::default();
    };
    let mut n = Net {
        there: true,
        wifi_on: nm.flag("WirelessEnabled"),
        ..Net::default()
    };
    let devices: Vec<OwnedObjectPath> =
        bus::call(NM, NM_PATH, NM, "GetDevices", &()).unwrap_or_default();
    for p in &devices {
        let Ok(d) = bus::properties(NM, p.as_str(), DEVICE) else {
            continue;
        };
        match d.get::<u32>("DeviceType") {
            Some(2) if n.wifi.is_none() => n.wifi = Some(link(p.as_str(), &d)),
            // Ethernet, connected.
            Some(1) if n.wired.is_none() && d.get::<u32>("State") == Some(100) => {
                n.wired = Some(link(p.as_str(), &d))
            }
            _ => {}
        }
    }
    let active_wg = active_wireguard_map(&nm);
    let (saved_wifi, mut wireguard) = saved_connections(&active_wg);
    wireguard.sort_by(|a, b| {
        (!a.connected, !a.connecting, a.name.to_lowercase()).cmp(&(
            !b.connected,
            !b.connecting,
            b.name.to_lowercase(),
        ))
    });
    n.wireguard = wireguard;
    if n.wifi_on
        && let Some(wifi) = &n.wifi
    {
        n.networks = networks(&wifi.device, &saved_wifi);
    }
    n
}

/// Active WireGuard connections, keyed by their saved connection path,
/// giving `(active_connection_path, state)`.
fn active_wireguard_map(nm: &Props) -> HashMap<String, (String, u32)> {
    let mut map = HashMap::new();
    let active = nm
        .get::<Vec<OwnedObjectPath>>("ActiveConnections")
        .unwrap_or_default();
    for p in active {
        let Ok(a) = bus::properties(NM, p.as_str(), ACTIVE) else {
            continue;
        };
        if a.string("Type") != "wireguard" {
            continue;
        }
        let state = a.get::<u32>("State").unwrap_or(0);
        if matches!(state, 1 | 2)
            && let Some(conn) = a.get::<OwnedObjectPath>("Connection")
        {
            map.insert(conn.to_string(), (p.to_string(), state));
        }
    }
    map
}

/// The networks the Wi-Fi device last heard, one each, the strongest
/// first, with whether each is saved.
fn networks(device: &str, saved: &HashMap<String, String>) -> Vec<Wifi> {
    let active = bus::properties(NM, device, WIRELESS)
        .ok()
        .and_then(|w| w.get::<OwnedObjectPath>("ActiveAccessPoint"))
        .map(|p| p.to_string())
        .unwrap_or_default();
    let points: Vec<OwnedObjectPath> =
        bus::call(NM, device, WIRELESS, "GetAccessPoints", &()).unwrap_or_default();
    let mut all: Vec<Wifi> = points
        .iter()
        .filter_map(|p| {
            let a = bus::properties(NM, p.as_str(), ACCESS_POINT).ok()?;
            let ssid = String::from_utf8_lossy(&a.get::<Vec<u8>>("Ssid")?).into_owned();
            if ssid.is_empty() {
                return None;
            }
            let (flags, wpa, rsn) = (
                a.get::<u32>("Flags").unwrap_or(0),
                a.get::<u32>("WpaFlags").unwrap_or(0),
                a.get::<u32>("RsnFlags").unwrap_or(0),
            );
            Some(Wifi {
                saved: saved.get(&ssid).cloned(),
                ssid,
                signal: a.get::<u8>("Strength").unwrap_or(0).into(),
                secured: flags & 1 != 0 || wpa != 0 || rsn != 0,
                security: security(flags, wpa, rsn),
                connected: p.as_str() == active,
                access_point: p.to_string(),
            })
        })
        .collect();
    // One for each name: the one connected, else the strongest.
    all.sort_by_key(|w| (!w.connected, std::cmp::Reverse(w.signal)));
    let mut seen = HashSet::new();
    all.retain(|w| seen.insert(w.ssid.clone()));
    all.sort_by_key(|w| std::cmp::Reverse(w.signal));
    all
}

/// How a network is secured, in nmcli's words, from what its access point
/// says.
fn security(flags: u32, wpa: u32, rsn: u32) -> String {
    const PSK: u32 = 0x100;
    const EAP: u32 = 0x200;
    const SAE: u32 = 0x400;
    const OWE: u32 = 0x800;
    let mut words = Vec::new();
    if flags & 1 != 0 && wpa == 0 && rsn == 0 {
        words.push("WEP");
    }
    if wpa != 0 {
        words.push("WPA1");
    }
    if rsn & (PSK | EAP) != 0 {
        words.push("WPA2");
    }
    if rsn & SAE != 0 {
        words.push("WPA3");
    }
    if rsn & OWE != 0 {
        words.push("OWE");
    }
    if (wpa | rsn) & EAP != 0 {
        words.push("802.1X");
    }
    words.join(" ")
}

fn settings_of(connection: &str) -> Result<Settings, String> {
    bus::call(NM, connection, CONNECTION, "GetSettings", &())
}

/// The saved Wi-Fi connections (by SSID) and saved WireGuard tunnels.
fn saved_connections(
    active_wg: &HashMap<String, (String, u32)>,
) -> (HashMap<String, String>, Vec<WireGuard>) {
    let mut wifi_map = HashMap::new();
    let mut wg_list = Vec::new();
    let all: Vec<OwnedObjectPath> =
        bus::call(NM, SETTINGS_PATH, SETTINGS, "ListConnections", &()).unwrap_or_default();
    for p in all {
        let Ok(s) = settings_of(p.as_str()) else {
            continue;
        };
        if let Some(wifi) = s.get("802-11-wireless") {
            let wifi = Props(wifi.clone());
            if let Some(ssid) = wifi.get::<Vec<u8>>("ssid") {
                wifi_map.insert(String::from_utf8_lossy(&ssid).into_owned(), p.to_string());
            }
            continue;
        }
        let Some(conn) = s.get("connection") else {
            continue;
        };
        let conn = Props(conn.clone());
        if conn.string("type") != "wireguard" {
            continue;
        }
        let settings_path = p.to_string();
        let endpoint = s
            .get("wireguard")
            .and_then(|w| {
                Props(w.clone())
                    .get::<Vec<HashMap<String, OwnedValue>>>("peers")
                    .and_then(|peers| {
                        peers
                            .into_iter()
                            .map(|peer| Props(peer).string("endpoint"))
                            .find(|e| !e.is_empty())
                    })
            })
            .unwrap_or_default();
        let (active, connected, connecting) = match active_wg.get(&settings_path) {
            Some((path, 2)) => (Some(path.clone()), true, false),
            Some((path, 1)) => (Some(path.clone()), false, true),
            _ => (None, false, false),
        };
        wg_list.push(WireGuard {
            name: conn.string("id"),
            settings: settings_path,
            interface: conn.string("interface-name"),
            active,
            connected,
            connecting,
            autoconnect: conn.get::<bool>("autoconnect").unwrap_or(true),
            endpoint,
        });
    }
    (wifi_map, wg_list)
}

pub fn set_wifi(on: bool) -> Result<(), String> {
    bus::set(NM, NM_PATH, NM, "WirelessEnabled", on)
}

/// Asks the Wi-Fi device to listen for networks again.
pub fn rescan(device: &str) -> Result<(), String> {
    let options: HashMap<&str, Value> = HashMap::new();
    bus::tell(NM, device, WIRELESS, "RequestScan", &(options,))
}

/// Brings a saved connection up on a device, giving the connection that
/// is coming up.
fn activate(settings: &str, device: &str) -> Result<OwnedObjectPath, String> {
    bus::call(
        NM,
        NM_PATH,
        NM,
        "ActivateConnection",
        &(path(settings)?, path(device)?, path("/")?),
    )
}

/// Waits for a connection coming up to be up (true), or to have failed.
fn settle(active: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(90);
    while Instant::now() < until {
        // Gone, as it is soon after it fails.
        let Ok(a) = bus::properties(NM, active, ACTIVE) else {
            return false;
        };
        match a.get::<u32>("State") {
            Some(2) => return true,
            Some(3 | 4) => return false,
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
    false
}

/// Joins a network on the Wi-Fi device: as saved, or with a password
/// (saved with it), or an open one. Waits until it is joined, or has
/// failed; a connection made for it that failed is not kept.
pub fn join(device: &str, w: &Wifi, password: Option<&str>) -> Result<(), String> {
    let (active, made) = match (&w.saved, password) {
        (Some(saved), None) => (activate(saved, device)?, None),
        (Some(saved), Some(password)) => {
            let mut s = settings_of(saved)?;
            let security = s.entry("802-11-wireless-security".into()).or_default();
            security.insert("psk".into(), owned(password));
            // Kept with the connection, not asked of an agent.
            security.insert("psk-flags".into(), owned(0u32));
            bus::tell(NM, saved, CONNECTION, "Update", &(s,))?;
            (activate(saved, device)?, None)
        }
        (None, password) => {
            let mut s: HashMap<&str, HashMap<&str, Value>> = HashMap::new();
            s.insert(
                "802-11-wireless",
                HashMap::from([("ssid", Value::from(w.ssid.as_bytes().to_vec()))]),
            );
            // NetworkManager fills in the rest from the access point.
            if let Some(p) = password {
                let security = if w.security == "WEP" {
                    HashMap::from([
                        ("key-mgmt", Value::from("none")),
                        ("wep-key0", Value::from(p)),
                        ("wep-key-type", Value::from(2u32)),
                    ])
                } else {
                    HashMap::from([("psk", Value::from(p))])
                };
                s.insert("802-11-wireless-security", security);
            }
            let (saved, active): (OwnedObjectPath, OwnedObjectPath) = bus::call(
                NM,
                NM_PATH,
                NM,
                "AddAndActivateConnection",
                &(s, path(device)?, path(&w.access_point)?),
            )?;
            (active, Some(saved))
        }
    };
    if settle(active.as_str()) {
        return Ok(());
    }
    if let Some(saved) = made {
        let _ = forget(saved.as_str());
    }
    Err(format!("could not join {}", w.ssid))
}

/// Takes a device off the connection it is on.
pub fn disconnect(device: &str) -> Result<(), String> {
    bus::tell(NM, device, DEVICE, "Disconnect", &())
}

/// Forgets a saved connection.
pub fn forget(settings: &str) -> Result<(), String> {
    bus::tell(NM, settings, CONNECTION, "Delete", &())
}

/// What there is to know of a device and its connection: what the
/// network gave it, and what the connection itself says of its IPv4
/// addresses (written as they are typed).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub hardware: String,
    pub ipv4: String,
    pub gateway: String,
    pub dns: String,
    pub ipv6: String,
    /// `auto` or `manual`, and the addresses, gateway and DNS servers
    /// typed for it.
    pub method: String,
    pub own_addresses: String,
    pub own_gateway: String,
    pub own_dns: String,
}

/// The addresses of an `AddressData` (`address` and `prefix` each),
/// written as `192.168.1.20/24`.
fn addresses(p: &Props, key: &str) -> String {
    p.get::<Vec<HashMap<String, OwnedValue>>>(key)
        .unwrap_or_default()
        .into_iter()
        .map(Props)
        .map(|a| {
            format!(
                "{}/{}",
                a.string("address"),
                a.get::<u32>("prefix").unwrap_or(0)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn details(link: &Link) -> Details {
    let mut d = Details::default();
    if let Ok(dev) = bus::properties(NM, &link.device, DEVICE) {
        d.hardware = dev.string("HwAddress");
        let config = |key: &str, iface: &str| {
            dev.get::<OwnedObjectPath>(key)
                .filter(|p| p.as_str() != "/")
                .and_then(|p| bus::properties(NM, p.as_str(), iface).ok())
        };
        if let Some(ip4) = config("Ip4Config", IP4) {
            d.ipv4 = addresses(&ip4, "AddressData");
            d.gateway = ip4.string("Gateway");
            d.dns = ip4
                .get::<Vec<HashMap<String, OwnedValue>>>("NameserverData")
                .unwrap_or_default()
                .into_iter()
                .map(|n| Props(n).string("address"))
                .collect::<Vec<_>>()
                .join(", ");
        }
        if let Some(ip6) = config("Ip6Config", IP6) {
            d.ipv6 = addresses(&ip6, "AddressData");
        }
    }
    if let Some(ipv4) = settings_of(&link.settings)
        .ok()
        .and_then(|mut s| s.remove("ipv4"))
    {
        let ipv4 = Props(ipv4);
        d.method = ipv4.string("method");
        d.own_addresses = addresses(&ipv4, "address-data");
        d.own_gateway = ipv4.string("gateway");
        // Each in the order of its bytes in memory, as `in_addr` is.
        d.own_dns = ipv4
            .get::<Vec<u32>>("dns")
            .unwrap_or_default()
            .into_iter()
            .map(|a| Ipv4Addr::from(a.to_ne_bytes()).to_string())
            .collect::<Vec<_>>()
            .join(" ");
    }
    d
}

/// The words of a list typed with commas or spaces between.
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', ' ', ';']).filter(|w| !w.is_empty())
}

/// Sets how a connection comes by its IPv4 addresses: from the network
/// (`None`), or as typed (the addresses, the gateway and the DNS
/// servers), and brings it up again with that.
pub fn set_ipv4(link: &Link, manual: Option<(&str, &str, &str)>) -> Result<(), String> {
    let mut s = settings_of(&link.settings)?;
    let ipv4 = s.entry("ipv4".into()).or_default();
    for key in ["addresses", "address-data", "gateway", "dns", "dns-data"] {
        ipv4.remove(key);
    }
    match manual {
        None => {
            ipv4.insert("method".into(), owned("auto"));
        }
        Some((typed, gateway, dns)) => {
            let mut data = Vec::new();
            for a in words(typed) {
                let (address, prefix) = a.split_once('/').unwrap_or((a, "32"));
                let (Ok(address), Ok(prefix)) =
                    (address.parse::<Ipv4Addr>(), prefix.parse::<u32>())
                else {
                    return Err(format!("not an address: {a}"));
                };
                data.push(HashMap::from([
                    ("address", Value::from(address.to_string())),
                    ("prefix", Value::from(prefix.min(32))),
                ]));
            }
            ipv4.insert("method".into(), owned("manual"));
            ipv4.insert("address-data".into(), owned(data));
            let gateway = gateway.trim();
            if !gateway.is_empty() {
                gateway
                    .parse::<Ipv4Addr>()
                    .map_err(|_| format!("not an address: {gateway}"))?;
                ipv4.insert("gateway".into(), owned(gateway));
            }
            let mut servers = Vec::new();
            for w in words(dns) {
                let a = w
                    .parse::<Ipv4Addr>()
                    .map_err(|_| format!("not an address: {w}"))?;
                servers.push(u32::from_ne_bytes(a.octets()));
            }
            ipv4.insert("dns".into(), owned(servers));
        }
    }
    bus::tell(NM, &link.settings, CONNECTION, "Update", &(s,))?;
    activate(&link.settings, &link.device).map(drop)
}

// --- WireGuard VPN.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireGuardPeerInfo {
    pub public_key: String,
    pub endpoint: String,
    pub allowed_ips: String,
    pub keepalive: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireGuardDetails {
    pub interface: String,
    pub ipv4: String,
    pub ipv6: String,
    pub dns: String,
    pub listen_port: u32,
    pub mtu: u32,
    pub autoconnect: bool,
    pub peers: Vec<WireGuardPeerInfo>,
}

/// Brings a saved WireGuard connection up and waits until it settles.
pub fn wireguard_up(settings: &str) -> Result<(), String> {
    let active: OwnedObjectPath = bus::call(
        NM,
        NM_PATH,
        NM,
        "ActivateConnection",
        &(path(settings)?, path("/")?, path("/")?),
    )?;
    if settle(active.as_str()) {
        Ok(())
    } else {
        Err("could not connect WireGuard tunnel".into())
    }
}

/// Tears down an active WireGuard connection.
pub fn wireguard_down(active: &str) -> Result<(), String> {
    bus::tell(NM, NM_PATH, NM, "DeactivateConnection", &(path(active)?,))
}

/// Sets whether NetworkManager brings a WireGuard connection up on its own.
pub fn wireguard_autoconnect(settings: &str, on: bool) -> Result<(), String> {
    let mut s = settings_of(settings)?;
    s.entry("connection".into())
        .or_default()
        .insert("autoconnect".into(), owned(on));
    bus::tell(NM, settings, CONNECTION, "Update", &(s,))
}

/// Reads the saved configuration of a WireGuard tunnel, overlaid with its
/// live addresses and port while connected.
pub fn wireguard_details(wg: &WireGuard) -> WireGuardDetails {
    let mut d = WireGuardDetails {
        interface: wg.interface.clone(),
        autoconnect: wg.autoconnect,
        ..WireGuardDetails::default()
    };
    let mut dns_servers: Vec<String> = Vec::new();
    if let Ok(mut s) = settings_of(&wg.settings) {
        if let Some(conn) = s.remove("connection") {
            let conn = Props(conn);
            let iface = conn.string("interface-name");
            if !iface.is_empty() {
                d.interface = iface;
            }
            d.autoconnect = conn.get::<bool>("autoconnect").unwrap_or(true);
        }
        if let Some(w) = s.remove("wireguard") {
            let w = Props(w);
            d.listen_port = w.get::<u32>("listen-port").unwrap_or(0);
            d.mtu = w.get::<u32>("mtu").unwrap_or(0);
            for peer in w
                .get::<Vec<HashMap<String, OwnedValue>>>("peers")
                .unwrap_or_default()
            {
                let p = Props(peer);
                d.peers.push(WireGuardPeerInfo {
                    public_key: p.string("public-key"),
                    endpoint: p.string("endpoint"),
                    allowed_ips: p
                        .get::<Vec<String>>("allowed-ips")
                        .unwrap_or_default()
                        .join(", "),
                    keepalive: p.get::<u32>("persistent-keepalive").unwrap_or(0),
                });
            }
        }
        if let Some(ip4) = s.remove("ipv4") {
            let ip4 = Props(ip4);
            d.ipv4 = addresses(&ip4, "address-data");
            let data = ip4.get::<Vec<String>>("dns-data").unwrap_or_default();
            if !data.is_empty() {
                dns_servers.extend(data);
            } else {
                dns_servers.extend(
                    ip4.get::<Vec<u32>>("dns")
                        .unwrap_or_default()
                        .into_iter()
                        .map(|a| Ipv4Addr::from(a.to_ne_bytes()).to_string()),
                );
            }
        }
        if let Some(ip6) = s.remove("ipv6") {
            let ip6 = Props(ip6);
            d.ipv6 = addresses(&ip6, "address-data");
            let data = ip6.get::<Vec<String>>("dns-data").unwrap_or_default();
            if !data.is_empty() {
                dns_servers.extend(data);
            } else {
                dns_servers.extend(
                    ip6.get::<Vec<Vec<u8>>>("dns")
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|b| <[u8; 16]>::try_from(b).ok())
                        .map(|b| std::net::Ipv6Addr::from(b).to_string()),
                );
            }
        }
    }
    if let Some(active) = &wg.active
        && let Ok(a) = bus::properties(NM, active, ACTIVE)
    {
        let config = |key: &str, iface: &str| {
            a.get::<OwnedObjectPath>(key)
                .filter(|p| p.as_str() != "/")
                .and_then(|p| bus::properties(NM, p.as_str(), iface).ok())
        };
        let mut live_dns = Vec::new();
        if let Some(ip4) = config("Ip4Config", IP4) {
            let addrs = addresses(&ip4, "AddressData");
            if !addrs.is_empty() {
                d.ipv4 = addrs;
            }
            live_dns.extend(
                ip4.get::<Vec<HashMap<String, OwnedValue>>>("NameserverData")
                    .unwrap_or_default()
                    .into_iter()
                    .map(|n| Props(n).string("address"))
                    .filter(|s| !s.is_empty()),
            );
        }
        if let Some(ip6) = config("Ip6Config", IP6) {
            let addrs = addresses(&ip6, "AddressData");
            if !addrs.is_empty() {
                d.ipv6 = addrs;
            }
            live_dns.extend(
                ip6.get::<Vec<HashMap<String, OwnedValue>>>("NameserverData")
                    .unwrap_or_default()
                    .into_iter()
                    .map(|n| Props(n).string("address"))
                    .filter(|s| !s.is_empty()),
            );
        }
        if !live_dns.is_empty() {
            dns_servers = live_dns;
        }
        if let Some(dev_path) = a
            .get::<Vec<OwnedObjectPath>>("Devices")
            .and_then(|v| v.into_iter().next())
        {
            if let Ok(dev) = bus::properties(NM, dev_path.as_str(), DEVICE) {
                let iface = dev.string("Interface");
                if !iface.is_empty() {
                    d.interface = iface;
                }
            }
            if d.listen_port == 0
                && let Ok(wg_dev) = bus::properties(NM, dev_path.as_str(), WIREGUARD_DEVICE)
            {
                d.listen_port = wg_dev
                    .get::<u16>("ListenPort")
                    .map(u32::from)
                    .or_else(|| wg_dev.get::<u32>("ListenPort"))
                    .unwrap_or(0);
            }
        }
    }
    d.dns = dns_servers.join(", ");
    d
}

/// Parses a `wg-quick` `.conf` text and adds it as a saved WireGuard
/// connection in NetworkManager, returning the new connection's object path.
pub fn import_wireguard(name: &str, conf: &str) -> Result<String, String> {
    let mut settings = build_wireguard_settings(name, conf)?;
    let existing: HashSet<String> = read()
        .wireguard
        .into_iter()
        .map(|w| w.interface)
        .filter(|i| !i.is_empty())
        .collect();
    if let Some(conn) = settings.get_mut("connection") {
        let base = Props(conn.clone()).string("interface-name");
        let unique = unique_interface_name(&base, &existing);
        conn.insert("interface-name".into(), owned(unique));
    }
    let created: OwnedObjectPath = bus::call(
        NM,
        SETTINGS_PATH,
        SETTINGS,
        "AddConnection",
        &(settings,),
    )?;
    Ok(created.to_string())
}

fn unique_interface_name(base: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(base) {
        return base.to_owned();
    }
    let stem = base.trim_end_matches(|c: char| c.is_ascii_digit());
    let stem = if stem.is_empty() { "wg" } else { stem };
    for n in 1u32..1000 {
        let suffix = n.to_string();
        let max_stem = 15usize.saturating_sub(suffix.len());
        let candidate = format!("{}{}", &stem[..stem.len().min(max_stem)], suffix);
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    base.to_owned()
}

/// Turns a human name into a valid Linux interface name (at most 15 ASCII
/// bytes, no whitespace or slashes).
fn sanitize_interface_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = clean.trim_matches(|c| matches!(c, '-' | '.'));
    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > 15 {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() || out == "." || out == ".." {
        "wg0".into()
    } else {
        out
    }
}

/// Validates a 256-bit WireGuard key in standard base64 (44 chars ending in
/// `=`), optionally rejecting the all-zero key.
fn validate_wg_key(s: &str, allow_zero: bool) -> Result<(), String> {
    let bytes = s.as_bytes();
    if bytes.len() != 44 || bytes[43] != b'=' {
        return Err("expected a 44-character base64 WireGuard key".into());
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = [0u8; 32];
    let mut oi = 0;
    for chunk in bytes[..40].as_chunks::<4>().0 {
        let (a, b, c, d) = (
            val(chunk[0]).ok_or("invalid base64 in WireGuard key")?,
            val(chunk[1]).ok_or("invalid base64 in WireGuard key")?,
            val(chunk[2]).ok_or("invalid base64 in WireGuard key")?,
            val(chunk[3]).ok_or("invalid base64 in WireGuard key")?,
        );
        out[oi] = (a << 2) | (b >> 4);
        out[oi + 1] = (b << 4) | (c >> 2);
        out[oi + 2] = (c << 6) | d;
        oi += 3;
    }
    let a = val(bytes[40]).ok_or("invalid base64 in WireGuard key")?;
    let b = val(bytes[41]).ok_or("invalid base64 in WireGuard key")?;
    let c = val(bytes[42]).ok_or("invalid base64 in WireGuard key")?;
    if c & 0x03 != 0 {
        return Err("invalid base64 padding in WireGuard key".into());
    }
    out[30] = (a << 2) | (b >> 4);
    out[31] = (b << 4) | (c >> 2);
    if !allow_zero && out.iter().all(|&x| x == 0) {
        return Err("WireGuard key cannot be all zeros".into());
    }
    Ok(())
}

fn parse_fwmark(s: &str) -> Result<u32, String> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("off") {
        return Ok(0);
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid FwMark: {s}"))
    } else {
        s.parse::<u32>().map_err(|_| format!("invalid FwMark: {s}"))
    }
}

#[derive(Default)]
struct ParsedPeer {
    public_key: String,
    preshared_key: Option<String>,
    endpoint: Option<String>,
    allowed_ips: Vec<String>,
    persistent_keepalive: Option<u32>,
}

/// Parses a `wg-quick` `.conf` into NetworkManager's `Settings` dictionary.
fn build_wireguard_settings(name: &str, conf: &str) -> Result<Settings, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("connection name cannot be empty".into());
    }

    #[derive(PartialEq)]
    enum Section {
        None,
        Interface,
        Peer,
    }

    let mut section = Section::None;
    let mut private_key = String::new();
    let mut listen_port: Option<u32> = None;
    let mut mtu: Option<u32> = None;
    let mut fwmark: Option<u32> = None;
    let mut peer_routes: Option<bool> = None;
    let mut route_table: Option<u32> = None;
    let mut ip4_addrs: Vec<(String, u32)> = Vec::new();
    let mut ip6_addrs: Vec<(String, u32)> = Vec::new();
    let mut ip4_dns: Vec<String> = Vec::new();
    let mut ip6_dns: Vec<String> = Vec::new();
    let mut dns_search: Vec<String> = Vec::new();
    let mut peers: Vec<ParsedPeer> = Vec::new();

    for (idx, raw_line) in conf.lines().enumerate() {
        let line_no = idx + 1;
        // Strip `#` or `;` comments (WireGuard keys/endpoints do not use them).
        let without_hash = raw_line.split_once('#').map_or(raw_line, |(l, _)| l);
        let line = without_hash
            .split_once(';')
            .map_or(without_hash, |(l, _)| l)
            .trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            if header.eq_ignore_ascii_case("Interface") {
                section = Section::Interface;
            } else if header.eq_ignore_ascii_case("Peer") {
                section = Section::Peer;
                peers.push(ParsedPeer::default());
            } else {
                return Err(format!("line {line_no}: unknown section [{header}]"));
            }
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            return Err(format!("line {line_no}: expected Key = Value"));
        };
        let key = key.trim();
        let val = val.trim();
        match section {
            Section::None => {
                return Err(format!("line {line_no}: key outside [Interface] or [Peer]"));
            }
            Section::Interface => match key.to_ascii_lowercase().as_str() {
                "privatekey" => {
                    validate_wg_key(val, false)
                        .map_err(|e| format!("line {line_no}: PrivateKey: {e}"))?;
                    private_key = val.to_owned();
                }
                "address" => {
                    for entry in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        let (addr_str, prefix_opt) = match entry.split_once('/') {
                            Some((a, p)) => (a.trim(), Some(p.trim())),
                            None => (entry, None),
                        };
                        let ip: IpAddr = addr_str
                            .parse()
                            .map_err(|_| format!("line {line_no}: invalid Address: {entry}"))?;
                        match ip {
                            IpAddr::V4(v4) => {
                                let prefix = match prefix_opt {
                                    Some(p) => p.parse::<u32>().map_err(|_| {
                                        format!("line {line_no}: invalid prefix in {entry}")
                                    })?,
                                    None => 32,
                                };
                                if prefix > 32 {
                                    return Err(format!(
                                        "line {line_no}: IPv4 prefix out of range: {entry}"
                                    ));
                                }
                                ip4_addrs.push((v4.to_string(), prefix));
                            }
                            IpAddr::V6(v6) => {
                                let prefix = match prefix_opt {
                                    Some(p) => p.parse::<u32>().map_err(|_| {
                                        format!("line {line_no}: invalid prefix in {entry}")
                                    })?,
                                    None => 128,
                                };
                                if prefix > 128 {
                                    return Err(format!(
                                        "line {line_no}: IPv6 prefix out of range: {entry}"
                                    ));
                                }
                                ip6_addrs.push((v6.to_string(), prefix));
                            }
                        }
                    }
                }
                "dns" => {
                    for entry in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        match entry.parse::<IpAddr>() {
                            Ok(IpAddr::V4(v4)) => ip4_dns.push(v4.to_string()),
                            Ok(IpAddr::V6(v6)) => ip6_dns.push(v6.to_string()),
                            Err(_) => dns_search.push(entry.to_owned()),
                        }
                    }
                }
                "listenport" => {
                    let port: u16 = val
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid ListenPort: {val}"))?;
                    if port == 0 {
                        return Err(format!("line {line_no}: ListenPort must be 1..65535"));
                    }
                    listen_port = Some(u32::from(port));
                }
                "mtu" => {
                    let m: u32 = val
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid MTU: {val}"))?;
                    mtu = Some(m);
                }
                "fwmark" => {
                    fwmark = Some(
                        parse_fwmark(val).map_err(|e| format!("line {line_no}: {e}"))?,
                    );
                }
                "table" => {
                    if val.eq_ignore_ascii_case("off") {
                        peer_routes = Some(false);
                    } else if !val.eq_ignore_ascii_case("auto") {
                        let t: u32 = val
                            .parse()
                            .map_err(|_| format!("line {line_no}: invalid Table: {val}"))?;
                        route_table = Some(t);
                    }
                }
                // wg-quick lifecycle options not handled by NetworkManager natively.
                "saveconfig" | "preup" | "postup" | "predown" | "postdown" => {}
                other => {
                    return Err(format!("line {line_no}: unknown [Interface] key: {other}"));
                }
            },
            Section::Peer => {
                let peer = peers.last_mut().expect("peer pushed on header");
                match key.to_ascii_lowercase().as_str() {
                    "publickey" => {
                        validate_wg_key(val, false)
                            .map_err(|e| format!("line {line_no}: PublicKey: {e}"))?;
                        peer.public_key = val.to_owned();
                    }
                    "presharedkey" => {
                        validate_wg_key(val, true)
                            .map_err(|e| format!("line {line_no}: PresharedKey: {e}"))?;
                        peer.preshared_key = Some(val.to_owned());
                    }
                    "endpoint" => {
                        if val.is_empty() {
                            return Err(format!("line {line_no}: Endpoint cannot be empty"));
                        }
                        peer.endpoint = Some(val.to_owned());
                    }
                    "allowedips" => {
                        for entry in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            let (addr_str, prefix_opt) = match entry.split_once('/') {
                                Some((a, p)) => (a.trim(), Some(p.trim())),
                                None => (entry, None),
                            };
                            let ip: IpAddr = addr_str.parse().map_err(|_| {
                                format!("line {line_no}: invalid AllowedIPs entry: {entry}")
                            })?;
                            let normalized = match ip {
                                IpAddr::V4(v4) => {
                                    let prefix = match prefix_opt {
                                        Some(p) => p.parse::<u32>().map_err(|_| {
                                            format!("line {line_no}: invalid prefix in {entry}")
                                        })?,
                                        None => 32,
                                    };
                                    if prefix > 32 {
                                        return Err(format!(
                                            "line {line_no}: IPv4 prefix out of range: {entry}"
                                        ));
                                    }
                                    format!("{v4}/{prefix}")
                                }
                                IpAddr::V6(v6) => {
                                    let prefix = match prefix_opt {
                                        Some(p) => p.parse::<u32>().map_err(|_| {
                                            format!("line {line_no}: invalid prefix in {entry}")
                                        })?,
                                        None => 128,
                                    };
                                    if prefix > 128 {
                                        return Err(format!(
                                            "line {line_no}: IPv6 prefix out of range: {entry}"
                                        ));
                                    }
                                    format!("{v6}/{prefix}")
                                }
                            };
                            peer.allowed_ips.push(normalized);
                        }
                    }
                    "persistentkeepalive" => {
                        if val.eq_ignore_ascii_case("off") {
                            peer.persistent_keepalive = Some(0);
                        } else {
                            let secs: u16 = val.parse().map_err(|_| {
                                format!("line {line_no}: invalid PersistentKeepalive: {val}")
                            })?;
                            peer.persistent_keepalive = Some(u32::from(secs));
                        }
                    }
                    other => {
                        return Err(format!("line {line_no}: unknown [Peer] key: {other}"));
                    }
                }
            }
        }
    }

    if private_key.is_empty() {
        return Err("missing PrivateKey in [Interface]".into());
    }
    if peers.is_empty() {
        return Err("at least one [Peer] section is required".into());
    }
    for (i, peer) in peers.iter().enumerate() {
        if peer.public_key.is_empty() {
            return Err(format!("peer {} is missing PublicKey", i + 1));
        }
    }

    let mut settings: Settings = HashMap::new();

    // [connection]
    let mut conn: HashMap<String, OwnedValue> = HashMap::new();
    conn.insert("id".into(), owned(name));
    conn.insert("type".into(), owned("wireguard"));
    conn.insert(
        "interface-name".into(),
        owned(sanitize_interface_name(name)),
    );
    conn.insert("autoconnect".into(), owned(false));
    settings.insert("connection".into(), conn);

    // [wireguard]
    let mut wg: HashMap<String, OwnedValue> = HashMap::new();
    wg.insert("private-key".into(), owned(private_key));
    wg.insert("private-key-flags".into(), owned(0u32));
    if let Some(p) = listen_port {
        wg.insert("listen-port".into(), owned(p));
    }
    if let Some(m) = mtu
        && m > 0
    {
        wg.insert("mtu".into(), owned(m));
    }
    if let Some(f) = fwmark
        && f > 0
    {
        wg.insert("fwmark".into(), owned(f));
    }
    if let Some(pr) = peer_routes {
        wg.insert("peer-routes".into(), owned(pr));
    }
    let mut nm_peers: Vec<HashMap<String, Value>> = Vec::with_capacity(peers.len());
    for peer in peers {
        let mut p: HashMap<String, Value> = HashMap::new();
        p.insert("public-key".into(), Value::from(peer.public_key));
        if let Some(psk) = peer.preshared_key {
            p.insert("preshared-key".into(), Value::from(psk));
            p.insert("preshared-key-flags".into(), Value::from(0u32));
        }
        if let Some(ep) = peer.endpoint {
            p.insert("endpoint".into(), Value::from(ep));
        }
        if !peer.allowed_ips.is_empty() {
            p.insert("allowed-ips".into(), Value::from(peer.allowed_ips));
        }
        if let Some(ka) = peer.persistent_keepalive
            && ka > 0
        {
            p.insert("persistent-keepalive".into(), Value::from(ka));
        }
        nm_peers.push(p);
    }
    wg.insert("peers".into(), owned(nm_peers));
    settings.insert("wireguard".into(), wg);

    // [ipv4]
    let mut ipv4: HashMap<String, OwnedValue> = HashMap::new();
    if ip4_addrs.is_empty() {
        ipv4.insert("method".into(), owned("disabled"));
    } else {
        ipv4.insert("method".into(), owned("manual"));
        let data: Vec<HashMap<&str, Value>> = ip4_addrs
            .iter()
            .map(|(addr, prefix)| {
                HashMap::from([
                    ("address", Value::from(addr.as_str())),
                    ("prefix", Value::from(*prefix)),
                ])
            })
            .collect();
        ipv4.insert("address-data".into(), owned(data));
        if !ip4_dns.is_empty() {
            ipv4.insert("dns-data".into(), owned(ip4_dns.clone()));
            let search = if dns_search.is_empty() {
                vec!["~.".to_owned()]
            } else {
                dns_search.clone()
            };
            ipv4.insert("dns-search".into(), owned(search));
        }
        if let Some(t) = route_table {
            ipv4.insert("route-table".into(), owned(t));
        }
    }
    settings.insert("ipv4".into(), ipv4);

    // [ipv6]
    let mut ipv6: HashMap<String, OwnedValue> = HashMap::new();
    if ip6_addrs.is_empty() {
        ipv6.insert("method".into(), owned("disabled"));
    } else {
        ipv6.insert("method".into(), owned("manual"));
        let data: Vec<HashMap<&str, Value>> = ip6_addrs
            .iter()
            .map(|(addr, prefix)| {
                HashMap::from([
                    ("address", Value::from(addr.as_str())),
                    ("prefix", Value::from(*prefix)),
                ])
            })
            .collect();
        ipv6.insert("address-data".into(), owned(data));
        if !ip6_dns.is_empty() {
            ipv6.insert("dns-data".into(), owned(ip6_dns));
            let search = if dns_search.is_empty() {
                vec!["~.".to_owned()]
            } else {
                dns_search
            };
            ipv6.insert("dns-search".into(), owned(search));
        }
        if let Some(t) = route_table {
            ipv6.insert("route-table".into(), owned(t));
        }
    }
    settings.insert("ipv6".into(), ipv6);

    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIV: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    const PUB: &str = "AgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICE=";
    const PSK: &str = "AwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISI=";

    #[test]
    fn parses_dual_stack_wg_quick_conf() {
        let conf = format!(
            "# Office tunnel\n\
             [Interface]\n\
             PrivateKey = {PRIV}\n\
             Address = 10.0.0.2/24, fd00::2/64\n\
             DNS = 1.1.1.1, 2606:4700:4700::1111\n\
             MTU = 1420\n\
             ListenPort = 51820\n\
             SaveConfig = true\n\
             PostUp = echo hi\n\
             \n\
             [Peer]\n\
             PublicKey = {PUB}\n\
             PresharedKey = {PSK}\n\
             Endpoint = vpn.example.com:51820\n\
             AllowedIPs = 0.0.0.0/0, ::/0\n\
             PersistentKeepalive = 25\n"
        );
        let s = build_wireguard_settings("Office VPN", &conf).expect("valid conf");
        let conn = Props(s["connection"].clone());
        assert_eq!(conn.string("id"), "Office VPN");
        assert_eq!(conn.string("type"), "wireguard");
        assert_eq!(conn.string("interface-name"), "Office-VPN");
        assert_eq!(conn.get::<bool>("autoconnect"), Some(false));

        let wg = Props(s["wireguard"].clone());
        assert_eq!(wg.string("private-key"), PRIV);
        assert_eq!(wg.get::<u32>("listen-port"), Some(51820));
        assert_eq!(wg.get::<u32>("mtu"), Some(1420));
        let peers = wg
            .get::<Vec<HashMap<String, OwnedValue>>>("peers")
            .expect("peers");
        assert_eq!(peers.len(), 1);
        let p = Props(peers[0].clone());
        assert_eq!(p.string("public-key"), PUB);
        assert_eq!(p.string("preshared-key"), PSK);
        assert_eq!(p.string("endpoint"), "vpn.example.com:51820");
        assert_eq!(
            p.get::<Vec<String>>("allowed-ips").unwrap(),
            vec!["0.0.0.0/0", "::/0"]
        );
        assert_eq!(p.get::<u32>("persistent-keepalive"), Some(25));

        let ip4 = Props(s["ipv4"].clone());
        assert_eq!(ip4.string("method"), "manual");
        assert_eq!(ip4.get::<Vec<String>>("dns-data").unwrap(), vec!["1.1.1.1"]);
        assert_eq!(ip4.get::<Vec<String>>("dns-search").unwrap(), vec!["~."]);

        let ip6 = Props(s["ipv6"].clone());
        assert_eq!(ip6.string("method"), "manual");
        assert_eq!(
            ip6.get::<Vec<String>>("dns-data").unwrap(),
            vec!["2606:4700:4700::1111"]
        );
        assert_eq!(ip6.get::<Vec<String>>("dns-search").unwrap(), vec!["~."]);

        // Verify the settings map encodes cleanly as a D-Bus variant payload.
        let ctxt = zbus::zvariant::serialized::Context::new_dbus(
            zbus::zvariant::Endian::Little,
            0,
        );
        let encoded = zbus::zvariant::to_bytes(ctxt, &s).expect("dbus encode");
        assert!(!encoded.is_empty());
    }

    #[test]
    fn sanitizes_interface_names() {
        assert_eq!(sanitize_interface_name("wg0"), "wg0");
        assert_eq!(sanitize_interface_name("公司 VPN"), "VPN");
        assert_eq!(sanitize_interface_name("纯中文名"), "wg0");
        assert_eq!(
            sanitize_interface_name("very-long-wireguard-tunnel-name"),
            "very-long-wireg"
        );
    }

    #[test]
    fn rejects_invalid_configs() {
        assert!(build_wireguard_settings("", "[Interface]").is_err());
        assert!(build_wireguard_settings("wg0", "[Interface]\n").is_err());
        assert!(
            build_wireguard_settings("wg0", &format!("[Interface]\nPrivateKey = {PRIV}\n"))
                .is_err()
        );
        assert!(
            build_wireguard_settings(
                "wg0",
                "[Interface]\nPrivateKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n[Peer]\nPublicKey = AgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICE=\n"
            )
            .is_err()
        );
    }
}
