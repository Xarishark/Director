//! Up IPv4 adapters and their on-link prefixes, for choosing Wake-on-LAN paths.
use crate::tv::tv_network::Adapter;
use std::net::Ipv4Addr;
use windows::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR},
    NetworkManagement::{
        IpHelper::{
            GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{AF_INET, SOCKADDR_IN, SOCKET_ADDRESS},
};

const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
/// Wintun (WireGuard, Tailscale) and other virtual adapters.
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
const IF_TYPE_TUNNEL: u32 = 131;

pub fn list() -> Result<Vec<Adapter>, String> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    // Adapters can appear between the size query and the read, so retry a few times.
    for _ in 0..3 {
        // u64 storage keeps the buffer aligned for IP_ADAPTER_ADDRESSES_LH.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer is writable for `size` bytes and outlives every pointer read below.
        let status = unsafe {
            GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(first), &mut size)
        };
        if status == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if status != NO_ERROR.0 {
            return Err(format!(
                "Windows could not list network adapters (error {status})."
            ));
        }
        let mut result = vec![];
        let mut next = first.cast_const();
        // SAFETY: Windows filled the buffer with a linked list whose nodes all live inside it.
        while let Some(adapter) = unsafe { next.as_ref() } {
            next = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let tunnel = matches!(
                adapter.IfType,
                IF_TYPE_PPP | IF_TYPE_PROP_VIRTUAL | IF_TYPE_TUNNEL
            ) || adapter.TunnelType.0 != 0;
            // SAFETY: FriendlyName is a NUL-terminated string inside the buffer, or null.
            let name = unsafe { adapter.FriendlyName.to_string() }.unwrap_or_default();
            let mut unicast = adapter.FirstUnicastAddress.cast_const();
            // SAFETY: as above, every unicast node lives inside the buffer.
            while let Some(entry) = unsafe { unicast.as_ref() } {
                unicast = entry.Next;
                if let Some(address) = ipv4(&entry.Address) {
                    result.push(Adapter {
                        name: name.clone(),
                        address,
                        prefix: entry.OnLinkPrefixLength,
                        tunnel,
                        gateway: !adapter.FirstGatewayAddress.is_null(),
                    });
                }
            }
        }
        return Ok(result);
    }
    Err("Windows network adapters kept changing while they were being listed.".into())
}

fn ipv4(address: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    if address.lpSockaddr.is_null()
        || usize::try_from(address.iSockaddrLength).ok()? < size_of::<SOCKADDR_IN>()
    {
        return None;
    }
    // SAFETY: the pointer is non-null and long enough for a SOCKADDR_IN; the family is checked
    // before the address is read.
    let socket = unsafe { &*address.lpSockaddr.cast::<SOCKADDR_IN>() };
    (socket.sin_family == AF_INET)
        .then(|| Ipv4Addr::from(u32::from_be(unsafe { socket.sin_addr.S_un.S_addr })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_adapters_without_loopback() {
        let adapters = super::list().unwrap();
        assert!(adapters.iter().all(|a| !a.address.is_loopback()));
    }
}
