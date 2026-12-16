//! Which resolved addresses a tunnel may dial: none in the denied networks, none of this host's
//! own addresses.
//!
//! An IPv6 address that carries an IPv4 address (IPv4-mapped `::ffff:0:0/96`, NAT64
//! `64:ff9b::/96`, 6to4 `2002::/16`) is checked as itself and as that IPv4 address. This host's
//! addresses are those of its non-loopback interfaces, listed again at every dial; loopback is
//! left to the denied networks (which hold `127.0.0.0/8` and `::1` by default).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::IpNet;
use nix::net::if_::InterfaceFlags;

/// Why an address may not be dialed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// It is in a denied network.
    DeniedNetwork,
    /// It is one of this host's own addresses.
    HostAddress,
}

/// Why `ip` may not be dialed, if it may not.
pub fn refusal(ip: IpAddr, deny_networks: &[IpNet], host_addresses: &[IpAddr]) -> Option<Refusal> {
    let embedded = match ip {
        IpAddr::V6(v6) => embedded_ipv4(v6).map(IpAddr::V4),
        IpAddr::V4(_) => None,
    };
    let candidates = || std::iter::once(ip).chain(embedded);
    if candidates().any(|ip| deny_networks.iter().any(|net| net.contains(&ip))) {
        return Some(Refusal::DeniedNetwork);
    }
    if candidates().any(|ip| host_addresses.contains(&ip)) {
        return Some(Refusal::HostAddress);
    }
    None
}

/// The IPv4 address an IPv6 address carries: IPv4-mapped, NAT64 (the well-known prefix) or
/// 6to4.
pub fn embedded_ipv4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    let s = v6.segments();
    let v4 = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    match s {
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(v4(hi, lo)),
        [0x2002, hi, lo, ..] => Some(v4(hi, lo)),
        _ => None,
    }
}

/// This host's addresses on its non-loopback interfaces.
pub fn host_addresses() -> io::Result<Vec<IpAddr>> {
    let addresses = nix::ifaddrs::getifaddrs().map_err(io::Error::from)?;
    Ok(addresses
        .filter(|interface| !interface.flags.contains(InterfaceFlags::IFF_LOOPBACK))
        .filter_map(|interface| {
            let address = interface.address?;
            if let Some(v4) = address.as_sockaddr_in() {
                Some(IpAddr::V4(v4.ip()))
            } else {
                address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip()))
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_denied_networks;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn embedded_ipv4_addresses_are_unwrapped() {
        let cases = [
            ("::ffff:127.0.0.1", Some("127.0.0.1")),
            ("64:ff9b::7f00:1", Some("127.0.0.1")),
            ("64:ff9b::c0a8:101", Some("192.168.1.1")),
            ("2002:0a00:0001::1", Some("10.0.0.1")),
            ("2002:c633:6401:1::5", Some("198.51.100.1")),
            ("2001:db8::1", None),
            ("64:ff9b:1::1", None),
        ];
        for (v6, v4) in cases {
            let v6: Ipv6Addr = v6.parse().unwrap();
            assert_eq!(embedded_ipv4(v6), v4.map(|v4| v4.parse().unwrap()), "{v6}");
        }
    }

    #[test]
    fn the_default_denied_networks_refuse_local_and_reserved_addresses() {
        let deny = default_denied_networks();
        let refused = [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::7f00:1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::a00:1",
            "2002:7f00:1::",
            "2002:c0a8:101::1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
        ];
        for address in refused {
            assert_eq!(
                refusal(ip(address), &deny, &[]),
                Some(Refusal::DeniedNetwork),
                "{address}"
            );
        }
        for address in [
            "93.184.215.14",
            "198.51.100.7",
            "2606:4700::1",
            "64:ff9b::5db8:d70e",
            "2002:5db8:d70e::1",
        ] {
            assert_eq!(refusal(ip(address), &deny, &[]), None, "{address}");
        }
    }

    #[test]
    fn this_hosts_addresses_are_refused_whatever_the_networks() {
        let host = [ip("198.51.100.7"), ip("2001:db8::7")];
        let refused = [
            "198.51.100.7",
            "::ffff:198.51.100.7",
            "64:ff9b::c633:6407",
            "2002:c633:6407::1",
            "2001:db8::7",
        ];
        for address in refused {
            assert_eq!(
                refusal(ip(address), &[], &host),
                Some(Refusal::HostAddress),
                "{address}"
            );
        }
        assert_eq!(refusal(ip("198.51.100.8"), &[], &host), None);
    }

    #[test]
    fn host_addresses_leave_out_loopback() {
        let addresses = host_addresses().unwrap();
        assert!(
            addresses.iter().all(|ip| !ip.is_loopback()),
            "{addresses:?}"
        );
    }
}
