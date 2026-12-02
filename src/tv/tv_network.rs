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
}
const NO_TARGETS: &str =
    "No wake address is saved. Edit the TV to read its network information or enter a MAC address.";
/// One way out for the magic packets: a socket bound to `source`, sending to `destination`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakePath {
    pub source: Ipv4Addr,
    pub destination: Ipv4Addr,
}
impl std::fmt::Display for WakePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} -> {}", self.source, self.destination)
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
        crate::diagnostics::event("tv.wake.path", "error", &format!("{path}: {error}"));
    }
    if packets == 0 {
        let reason = failed
            .first()
            .map(|(_, e)| e.to_string())
            .unwrap_or_else(|| "no network path was available".into());
        return Err(format!(
            "Windows could not send the wake request: {reason}."
        ));
    }
    Ok(WakeReport {
        targets: targets.len(),
        packets,
        paths: sent.iter().filter(|s| **s).count(),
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
/// Unbound, 255.255.255.255 leaves through the adapter with the lowest metric, which is
/// often a VPN. Bound to the address that reaches the TV, Windows sends it on the TV's
/// network instead. The unbound broadcast stays last, so a wake never does less than before.
fn plan(tv: Option<Ipv4Addr>, route: Option<Ipv4Addr>) -> Vec<WakePath> {
    let mut paths = vec![];
    let mut add = |source, destination| {
        let path = WakePath {
            source,
            destination,
        };
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    if let (Some(tv), Some(source)) = (tv, route) {
        add(source, Ipv4Addr::BROADCAST);
        add(source, tv);
    }
    add(Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST);
    if let Some(tv) = tv {
        add(Ipv4Addr::UNSPECIFIED, tv);
    }
    paths
}
/// Dispatch only: successful UDP transmission is not evidence that the panel woke.
pub fn wake(tv_address: &str, addresses: &NetworkAddresses) -> Result<WakeReport, String> {
    let targets = addresses.targets();
    if targets.is_empty() {
        return Err(NO_TARGETS.into());
    }
    let tv = tv_address.parse::<Ipv4Addr>().ok();
    let route = tv.and_then(route_source);
    let paths = plan(tv, route);
    crate::diagnostics::event(
        "tv.wake.paths",
        "planned",
        &paths
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    );
    send(&paths, 9, &targets)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn path(source: [u8; 4], destination: [u8; 4]) -> WakePath {
        WakePath {
            source: source.into(),
            destination: destination.into(),
        }
    }
    #[test]
    fn wake_binds_to_the_address_that_reaches_the_tv() {
        let tv = Some(Ipv4Addr::new(192, 168, 1, 20));
        let lan = Some(Ipv4Addr::new(192, 168, 1, 5));
        assert_eq!(
            plan(tv, lan),
            [
                path([192, 168, 1, 5], [255; 4]),
                path([192, 168, 1, 5], [192, 168, 1, 20]),
                path([0; 4], [255; 4]),
                path([0; 4], [192, 168, 1, 20]),
            ]
        );
        // Without a route the wake does exactly what it did before, plus unicast.
        assert_eq!(
            plan(tv, None),
            [path([0; 4], [255; 4]), path([0; 4], [192, 168, 1, 20])]
        );
        assert_eq!(plan(None, None), [path([0; 4], [255; 4])]);
        assert_eq!(
            route_source(Ipv4Addr::LOCALHOST),
            None,
            "loopback is never a wake source"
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
        };
        // No local adapter owns this documentation address, so its socket cannot open.
        let broken = WakePath {
            source: Ipv4Addr::new(203, 0, 113, 1),
            destination: Ipv4Addr::LOCALHOST,
        };
        let report = send(&[broken, good], port, &[mac]).unwrap();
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
