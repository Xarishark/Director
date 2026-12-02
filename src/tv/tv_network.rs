//! TV-reported network identities and direct Wake-on-LAN packet dispatch.
use serde::{Deserialize, Serialize};
use std::{
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MacAddress([u8; 6]);
impl TryFrom<String> for MacAddress {
    type Error = String;
    fn try_from(value: String) -> Result<Self, String> {
        value.parse()
    }
}
impl std::str::FromStr for MacAddress {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        let value = value.trim();
        let compact = if value.contains(':') || value.contains('-') {
            let separator = if value.contains(':') { ':' } else { '-' };
            let parts = value.split(separator).collect::<Vec<_>>();
            if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
                return Err(
                    "Enter six pairs of hexadecimal digits, for example 00:11:22:33:44:55.".into(),
                );
            }
            parts.concat()
        } else {
            value.into()
        };
        if compact.len() != 12 || !compact.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Enter a valid MAC address, for example 00:11:22:33:44:55.".into());
        }
        let mut bytes = [0; 6];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&compact[i * 2..i * 2 + 2], 16)
                .map_err(|_| "Invalid MAC address.")?;
        }
        if bytes == [0; 6] || bytes[0] & 1 != 0 {
            return Err("Use the TV adapter’s individual MAC address, not a broadcast or multicast address.".into());
        }
        Ok(Self(bytes))
    }
}
impl std::fmt::Display for MacAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }
}
impl From<MacAddress> for String {
    fn from(value: MacAddress) -> Self {
        value.to_string()
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkAddresses {
    pub wired: Option<MacAddress>,
    pub wifi: Option<MacAddress>,
    pub manual: Option<MacAddress>,
}
impl NetworkAddresses {
    pub fn targets(&self) -> Vec<MacAddress> {
        let mut result = vec![];
        for mac in [self.wired, self.wifi, self.manual].into_iter().flatten() {
            if !result.contains(&mac) {
                result.push(mac);
            }
        }
        result
    }
    /// A missing/refused read must not erase previously learned wake addresses.
    pub fn merge_learned(&mut self, learned: &Self) {
        if learned.wired.is_some() {
            self.wired = learned.wired;
        }
        if learned.wifi.is_some() {
            self.wifi = learned.wifi;
        }
    }
    pub fn summary(&self) -> String {
        [
            self.wired.map(|m| format!("Ethernet: {m}")),
            self.wifi.map(|m| format!("Wi-Fi: {m}")),
            self.manual.map(|m| format!("Manual: {m}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
    }
}
pub fn magic_packet(mac: MacAddress) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for bytes in packet[6..].as_chunks_mut::<6>().0 {
        bytes.copy_from_slice(&mac.0);
    }
    packet
}
#[derive(Clone, Debug)]
pub struct WakeReport {
    pub targets: usize,
    pub packets: usize,
    /// Network paths (local address and destination) that sent at least one packet.
    pub paths: usize,
    /// Paths Windows refused outright, which is how a VPN blocking local traffic shows up.
    pub refused: usize,
}
const VPN_HINT: &str = "A VPN may be blocking local network access: turn on its LAN or local network option, or disconnect it.";
impl WakeReport {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} wake request(s) sent for {} target(s) over {} network path(s).",
            self.packets, self.targets, self.paths
        );
        if self.refused > 0 {
            text.push_str(&format!(
                " Windows refused {} path(s). If the TV doesn't wake: {VPN_HINT}",
                self.refused
            ));
        }
        text
    }
}
/// Errors a VPN's kill switch or "block LAN" filter produces.
fn refused(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        error.kind(),
        PermissionDenied | NetworkUnreachable | HostUnreachable
    )
}
const NO_TARGETS: &str =
    "No wake address is saved. Edit the TV to read its network information or enter a MAC address.";
/// One way out for the magic packets: a socket bound to `source`, sending to `destination`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakePath {
    pub source: Ipv4Addr,
    pub destination: Ipv4Addr,
    /// Adapter name and destination kind for logs, which never record addresses.
    pub label: String,
}
/// An up IPv4 address of a local adapter, as Windows reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub address: Ipv4Addr,
    /// On-link prefix length, e.g. 24 for 255.255.255.0.
    pub prefix: u8,
    /// A VPN or other tunnel, by interface or tunnel type. Some VPNs (OpenVPN TAP, AnyConnect)
    /// report as Ethernet, so the subnet check, not this flag, is what keeps them out.
    pub tunnel: bool,
    pub gateway: bool,
}
impl Adapter {
    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix.min(32)))
            .unwrap_or(0)
    }
    /// Whether `ip` is on this adapter's own network, reachable without a router.
    fn contains(&self, ip: Ipv4Addr) -> bool {
        (1..=31).contains(&self.prefix)
            && u32::from(ip) & self.mask() == u32::from(self.address) & self.mask()
    }
    fn broadcast(&self) -> Option<Ipv4Addr> {
        (1..=30)
            .contains(&self.prefix)
            .then(|| Ipv4Addr::from(u32::from(self.address) | !self.mask()))
    }
    fn usable(&self) -> bool {
        !self.address.is_loopback()
            && !self.address.is_link_local()
            && !self.address.is_unspecified()
    }
}
/// One socket per path: an ICMP reply to one destination can fail later sends on a shared socket.
fn open(source: Ipv4Addr) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind((source, 0))?;
    socket.set_broadcast(true)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(socket)
}
/// Sends every target on every path, three rounds. A failing path never stops the others:
/// one refused adapter (a VPN, a dropped Wi-Fi link) must not cancel the wake.
fn send(paths: &[WakePath], port: u16, targets: &[MacAddress]) -> Result<WakeReport, String> {
    if targets.is_empty() {
        return Err(NO_TARGETS.into());
    }
    let mut sockets = Vec::with_capacity(paths.len());
    let mut failures: Vec<Option<std::io::Error>> = Vec::with_capacity(paths.len());
    for path in paths {
        match open(path.source) {
            Ok(socket) => {
                sockets.push(Some(socket));
                failures.push(None);
            }
            Err(e) => {
                sockets.push(None);
                failures.push(Some(e));
            }
        }
    }
    let mut packets = 0;
    let mut sent = vec![false; paths.len()];
    for round in 0..3 {
        for (index, path) in paths.iter().enumerate() {
            let Some(socket) = &sockets[index] else {
                continue;
            };
            for mac in targets {
                let packet = magic_packet(*mac);
                match socket.send_to(&packet, SocketAddrV4::new(path.destination, port)) {
                    Ok(size) if size == packet.len() => {
                        packets += 1;
                        sent[index] = true;
                    }
                    Ok(_) => {
                        failures[index] = Some(std::io::Error::other("incomplete wake packet"));
                    }
                    Err(e) => failures[index] = Some(e),
                }
            }
        }
        if round < 2 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let failed: Vec<_> = paths
        .iter()
        .zip(&failures)
        .filter_map(|(path, e)| e.as_ref().map(|e| (path, e)))
        .collect();
    for (path, error) in &failed {
        crate::diagnostics::event("tv.wake.path", "error", &format!("{}: {error}", path.label));
    }
    let refused = failures
        .iter()
        .zip(&sent)
        .filter(|(e, sent)| !**sent && e.as_ref().is_some_and(refused))
        .count();
    if packets == 0 {
        let reason = failed
            .first()
            .map(|(_, e)| e.to_string())
            .unwrap_or_else(|| "no network path was available".into());
        let hint = if refused > 0 {
            format!(" {VPN_HINT}")
        } else {
            String::new()
        };
        return Err(format!(
            "Windows could not send the wake request: {reason}.{hint}"
        ));
    }
    Ok(WakeReport {
        targets: targets.len(),
        packets,
        paths: sent.iter().filter(|s| **s).count(),
        refused,
    })
}
/// The local address Windows uses to reach the TV. A UDP `connect` only picks a route;
/// nothing is sent.
fn route_source(tv: Ipv4Addr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((tv, 9)).ok()?;
    match socket.local_addr().ok()? {
        std::net::SocketAddr::V4(local)
            if !local.ip().is_unspecified() && !local.ip().is_loopback() =>
        {
            Some(*local.ip())
        }
        _ => None,
    }
}
#[derive(Default)]
struct Plan(Vec<WakePath>);
impl Plan {
    fn add(&mut self, source: Ipv4Addr, via: &str, destination: Ipv4Addr, kind: &str) {
        if !self
            .0
            .iter()
            .any(|p| p.source == source && p.destination == destination)
        {
            self.0.push(WakePath {
                source,
                destination,
                label: format!("{via}: {kind}"),
            });
        }
    }
    fn broadcasts(&mut self, adapter: &Adapter) {
        self.add(
            adapter.address,
            &adapter.name,
            Ipv4Addr::BROADCAST,
            "broadcast",
        );
        if let Some(subnet) = adapter.broadcast() {
            self.add(adapter.address, &adapter.name, subnet, "subnet broadcast");
        }
    }
}
/// Unbound, 255.255.255.255 leaves through the adapter with the lowest metric, which is
/// often a VPN. Bound to an address on the TV's own network, Windows sends it there instead.
/// That network is found by subnet, not by route: a VPN that claims the TV's subnet wins the
/// route lookup. The unbound broadcast stays last, so a wake never does less than before.
fn plan(tv: Option<Ipv4Addr>, route: Option<Ipv4Addr>, adapters: &[Adapter]) -> Vec<WakePath> {
    let mut plan = Plan::default();
    if let Some(tv) = tv {
        let on_link: Vec<_> = adapters
            .iter()
            .filter(|a| a.usable() && a.contains(tv))
            .collect();
        // A tunnel that claims the TV's subnet is used only when no real adapter does.
        let mut chosen: Vec<_> = on_link.iter().filter(|a| !a.tunnel).copied().collect();
        if chosen.is_empty() {
            chosen = on_link;
        }
        chosen.sort_by_key(|a| Some(a.address) != route);
        for adapter in &chosen {
            plan.broadcasts(adapter);
            plan.add(adapter.address, &adapter.name, tv, "TV");
        }
        if chosen.is_empty() {
            // The saved IP is on no local subnet: the PC or the network changed. Broadcast on
            // every real network adapter, skipping VPNs and host-only virtual switches
            // (no gateway), so the TV's MAC address isn't sent where it can't be.
            for adapter in adapters
                .iter()
                .filter(|a| a.usable() && !a.tunnel && a.gateway)
            {
                plan.broadcasts(adapter);
            }
        }
        if let (true, Some(source)) = (adapters.is_empty(), route) {
            // Adapters could not be listed: the route is the best guess.
            plan.add(source, "route to TV", Ipv4Addr::BROADCAST, "broadcast");
            plan.add(source, "route to TV", tv, "TV");
        }
    }
    plan.add(
        Ipv4Addr::UNSPECIFIED,
        "default",
        Ipv4Addr::BROADCAST,
        "broadcast",
    );
    if let Some(tv) = tv {
        plan.add(Ipv4Addr::UNSPECIFIED, "default", tv, "TV");
    }
    plan.0
}
fn adapters() -> Vec<Adapter> {
    #[cfg(windows)]
    match crate::tv::windows_adapters::list() {
        Ok(adapters) => adapters,
        Err(e) => {
            crate::diagnostics::event("tv.wake.adapters", "error", &e);
            vec![]
        }
    }
    #[cfg(not(windows))]
    vec![]
}
/// Dispatch only: successful UDP transmission is not evidence that the panel woke.
pub fn wake(tv_address: &str, addresses: &NetworkAddresses) -> Result<WakeReport, String> {
    let targets = addresses.targets();
    if targets.is_empty() {
        return Err(NO_TARGETS.into());
    }
    let tv = tv_address.parse::<Ipv4Addr>().ok();
    let route = tv.and_then(route_source);
    let paths = plan(tv, route, &adapters());
    crate::diagnostics::event(
        "tv.wake.paths",
        "planned",
        &paths
            .iter()
            .map(|p| p.label.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    );
    send(&paths, 9, &targets)
}
#[cfg(test)]
mod tests {
    use super::*;
    type Pair = ([u8; 4], [u8; 4]);
    fn pairs(paths: &[WakePath]) -> Vec<Pair> {
        paths
            .iter()
            .map(|p| (p.source.octets(), p.destination.octets()))
            .collect()
    }
    fn adapter(name: &str, address: [u8; 4], prefix: u8, tunnel: bool) -> Adapter {
        Adapter {
            name: name.into(),
            address: address.into(),
            prefix,
            tunnel,
            gateway: !tunnel,
        }
    }
    const TV: [u8; 4] = [192, 168, 1, 20];
    const LAN: [u8; 4] = [192, 168, 1, 5];
    const DEFAULT: [Pair; 2] = [([0; 4], [255; 4]), ([0; 4], TV)];
    fn on_link(source: [u8; 4]) -> [Pair; 3] {
        [
            (source, [255; 4]),
            (source, [192, 168, 1, 255]),
            (source, TV),
        ]
    }
    #[test]
    fn refused_paths_point_at_a_blocking_vpn() {
        use std::io::{Error, ErrorKind};
        assert!(refused(&Error::from(ErrorKind::PermissionDenied)));
        assert!(refused(&Error::from_raw_os_error(10013)), "WSAEACCES");
        assert!(refused(&Error::from_raw_os_error(10051)), "WSAENETUNREACH");
        assert!(
            !refused(&Error::from_raw_os_error(10049)),
            "WSAEADDRNOTAVAIL"
        );
        let mut report = WakeReport {
            targets: 1,
            packets: 6,
            paths: 2,
            refused: 0,
        };
        assert!(!report.summary().contains("VPN"));
        report.refused = 2;
        assert!(report.summary().contains("Windows refused 2 path(s)"));
        assert!(report.summary().contains("VPN may be blocking"));
    }
    #[test]
    fn adapter_subnets() {
        let a = adapter("Ethernet", LAN, 24, false);
        assert!(a.contains(TV.into()) && !a.contains([192, 168, 2, 20].into()));
        assert_eq!(a.broadcast(), Some([192, 168, 1, 255].into()));
        let wide = adapter("Ethernet", [10, 1, 2, 3], 8, false);
        assert_eq!(wide.broadcast(), Some([10, 255, 255, 255].into()));
        let host = adapter("WireGuard", [10, 0, 0, 2], 32, true);
        assert!(!host.contains([10, 0, 0, 2].into()) && host.broadcast().is_none());
        assert!(adapter("x", [10, 0, 0, 2], 31, false).broadcast().is_none());
        assert!(!adapter("x", [10, 0, 0, 2], 0, false).contains(TV.into()));
    }
    #[test]
    fn wake_without_adapter_list_uses_the_route_then_the_default() {
        let tv = Some(TV.into());
        assert_eq!(
            pairs(&plan(tv, Some(LAN.into()), &[])),
            [(LAN, [255; 4]), (LAN, TV), DEFAULT[0], DEFAULT[1]]
        );
        // Without a route the wake does what it did before, plus unicast.
        assert_eq!(pairs(&plan(tv, None, &[])), DEFAULT);
        assert_eq!(pairs(&plan(None, None, &[])), [DEFAULT[0]]);
        assert_eq!(route_source(Ipv4Addr::LOCALHOST), None);
    }
    #[test]
    fn wake_leaves_through_the_tvs_network_not_the_vpn() {
        let tv = Some(TV.into());
        let ethernet = adapter("Ethernet", LAN, 24, false);
        // A low-metric VPN: the route to the TV still goes through Ethernet.
        let wireguard = adapter("WireGuard", [10, 0, 0, 2], 32, true);
        let paths = plan(tv, Some(LAN.into()), &[wireguard.clone(), ethernet.clone()]);
        assert_eq!(pairs(&paths), [on_link(LAN).as_slice(), &DEFAULT].concat());
        assert!(
            paths.iter().all(|p| !p.label.contains("192.168")),
            "logs never record addresses"
        );
        assert_eq!(paths[1].label, "Ethernet: subnet broadcast");
        // A VPN that wins the route lookup (subnet routes) is still not used.
        let tailscale = adapter("Tailscale", [100, 64, 0, 2], 32, true);
        let paths = plan(
            tv,
            Some([100, 64, 0, 2].into()),
            &[tailscale, ethernet.clone()],
        );
        assert_eq!(pairs(&paths), [on_link(LAN).as_slice(), &DEFAULT].concat());
        // Neither is a tunnel claiming the TV's subnet next to a real adapter.
        let overlapping = adapter("Corporate VPN", [192, 168, 1, 200], 24, true);
        let paths = plan(
            tv,
            Some([192, 168, 1, 200].into()),
            &[overlapping.clone(), ethernet],
        );
        assert_eq!(pairs(&paths), [on_link(LAN).as_slice(), &DEFAULT].concat());
        // ...unless nothing else is on that subnet.
        let paths = plan(tv, None, &[overlapping]);
        assert_eq!(
            pairs(&paths),
            [on_link([192, 168, 1, 200]).as_slice(), &DEFAULT].concat()
        );
    }
    #[test]
    fn wake_uses_every_adapter_on_the_tvs_network_route_first() {
        let tv = Some(TV.into());
        let wifi = adapter("Wi-Fi", [192, 168, 1, 6], 24, false);
        let ethernet = adapter("Ethernet", LAN, 24, false);
        let link_local = adapter("Ethernet 2", [169, 254, 1, 20], 16, false);
        let paths = plan(tv, Some(LAN.into()), &[link_local, wifi, ethernet]);
        assert_eq!(
            pairs(&paths),
            [
                on_link(LAN).as_slice(),
                &on_link([192, 168, 1, 6]),
                &DEFAULT
            ]
            .concat()
        );
    }
    #[test]
    fn wake_falls_back_to_real_adapters_when_no_subnet_holds_the_tv() {
        // The saved IP is on 192.168.1.0/24, but the PC is now on 10.0.5.0/24.
        let tv = Some(TV.into());
        let ethernet = adapter("Ethernet", [10, 0, 5, 7], 24, false);
        let wireguard = adapter("WireGuard", [10, 0, 0, 2], 32, true);
        let mut host_only = adapter("vEthernet (WSL)", [172, 20, 0, 1], 20, false);
        host_only.gateway = false;
        let link_local = adapter("Ethernet 2", [169, 254, 1, 20], 16, false);
        let paths = plan(
            tv,
            Some([10, 0, 0, 2].into()),
            &[wireguard, host_only, link_local, ethernet],
        );
        assert_eq!(
            pairs(&paths),
            [
                ([10, 0, 5, 7], [255; 4]),
                ([10, 0, 5, 7], [10, 0, 5, 255]),
                DEFAULT[0],
                DEFAULT[1]
            ]
        );
    }
    #[test]
    fn validates_and_normalizes_network_addresses() {
        let mac: MacAddress = "00-11-22-aa-bb-cc".parse().unwrap();
        assert_eq!(mac.to_string(), "00:11:22:AA:BB:CC");
        for bad in [
            "00:00:00:00:00:00",
            "FF:FF:FF:FF:FF:FF",
            "01:11:22:33:44:55",
            "00:11:22:33:44:zz",
            "0:11:22:33:44:55",
            "garbage001122334455",
        ] {
            assert!(bad.parse::<MacAddress>().is_err());
        }
        let mut n = NetworkAddresses {
            wired: Some(mac),
            wifi: Some(mac),
            manual: None,
        };
        assert_eq!(n.targets().len(), 1);
        n.merge_learned(&NetworkAddresses::default());
        assert_eq!(n.wired, Some(mac));
    }
    #[test]
    fn wake_packet_is_exact_and_udp_dispatch_is_bounded() {
        let mac: MacAddress = "00:11:22:33:44:55".parse().unwrap();
        let packet = magic_packet(mac);
        assert!(wake("192.168.1.20", &NetworkAddresses::default()).is_err());
        assert_eq!(&packet[..6], &[255; 6]);
        for chunk in packet[6..].as_chunks::<6>().0 {
            assert_eq!(chunk, &[0, 17, 34, 51, 68, 85]);
        }
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = receiver.local_addr().unwrap().port();
        let good = WakePath {
            source: Ipv4Addr::LOCALHOST,
            destination: Ipv4Addr::LOCALHOST,
            label: "loopback".into(),
        };
        // No local adapter owns this documentation address, so its socket cannot open.
        let broken = WakePath {
            source: Ipv4Addr::new(203, 0, 113, 1),
            destination: Ipv4Addr::LOCALHOST,
            label: "missing".into(),
        };
        let report = send(&[broken.clone(), good.clone()], port, &[mac]).unwrap();
        assert_eq!((report.packets, report.paths, report.targets), (3, 1, 1));
        for _ in 0..3 {
            let mut data = [0; 103];
            let size = receiver.recv(&mut data).unwrap();
            assert_eq!(&data[..size], &packet);
        }
        assert!(send(&[good], port, &[]).is_err());
        assert!(send(&[broken], port, &[mac]).is_err());
        assert!(send(&[], port, &[mac]).is_err());
    }
}
