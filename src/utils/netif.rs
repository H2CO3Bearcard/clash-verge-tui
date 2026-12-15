//! 本机网卡地址和 IP 网段。局域网设置用它列出可选的监听地址和来源网段。

use std::{
    ffi::CStr,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// 网卡上的一个地址。一块网卡有几个地址就有几项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub addr: IpAddr,
    /// 子网掩码的位数
    pub bits: u8,
}

impl Interface {
    /// 这个地址所在的网段。
    pub fn network(&self) -> Prefix {
        Prefix {
            addr: self.addr,
            bits: self.bits,
        }
        .network()
    }
}

/// CIDR 网段，如 `192.168.1.0/24`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefix {
    pub addr: IpAddr,
    pub bits: u8,
}

fn max_bits(addr: IpAddr) -> u8 {
    if addr.is_ipv4() { 32 } else { 128 }
}

fn to_bits(addr: IpAddr) -> u128 {
    match addr {
        IpAddr::V4(addr) => u128::from(u32::from(addr)),
        IpAddr::V6(addr) => u128::from(addr),
    }
}

impl Prefix {
    /// 只含一个地址的网段。
    pub fn host(addr: IpAddr) -> Self {
        Self {
            addr,
            bits: max_bits(addr),
        }
    }

    /// 解析 `地址/位数`。只写地址时当作单个主机。
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let Some((addr, bits)) = text.split_once('/') else {
            return text.parse().ok().map(Self::host);
        };
        let addr: IpAddr = addr.trim().parse().ok()?;
        let bits: u8 = bits.trim().parse().ok()?;
        (bits <= max_bits(addr)).then_some(Self { addr, bits })
    }

    fn mask(&self) -> u128 {
        let width = u32::from(max_bits(self.addr));
        let host_bits = width - u32::from(self.bits);
        let all = if width == 32 { u128::from(u32::MAX) } else { u128::MAX };
        all.checked_shr(host_bits).map_or(0, |ones| ones << host_bits)
    }

    /// 把主机位清零。
    pub fn network(&self) -> Self {
        let bits = to_bits(self.addr) & self.mask();
        let addr = match self.addr {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::from(bits as u32)),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from(bits)),
        };
        Self { addr, bits: self.bits }
    }

    pub fn contains(&self, addr: IpAddr) -> bool {
        self.addr.is_ipv4() == addr.is_ipv4() && to_bits(addr) & self.mask() == to_bits(self.addr) & self.mask()
    }

    /// 不限制任何地址的网段，即 `0.0.0.0/0` 或 `::/0`。
    pub fn is_any(&self) -> bool {
        self.bits == 0
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.bits)
    }
}

fn socket_ip(addr: *const libc::sockaddr) -> Option<IpAddr> {
    if addr.is_null() {
        return None;
    }
    // SAFETY: `addr` is non-null and points at a sockaddr owned by the getifaddrs list.
    let family = i32::from(unsafe { (*addr).sa_family });
    match family {
        libc::AF_INET => {
            // SAFETY: an AF_INET entry is a full `sockaddr_in`; the read does not assume alignment.
            let v4 = unsafe { std::ptr::read_unaligned(addr.cast::<libc::sockaddr_in>()) };
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr))))
        }
        libc::AF_INET6 => {
            // SAFETY: an AF_INET6 entry is a full `sockaddr_in6`; the read does not assume alignment.
            let v6 = unsafe { std::ptr::read_unaligned(addr.cast::<libc::sockaddr_in6>()) };
            Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.s6_addr)))
        }
        _ => None,
    }
}

fn is_link_local(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(addr) => addr.is_link_local(),
        IpAddr::V6(addr) => addr.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// 已启用的网卡上的地址。不含回环和链路本地地址，这两种不能给局域网里的设备用。
pub fn interfaces() -> Vec<Interface> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: on success `list` receives a linked list that stays valid until `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut cursor = list;
    while !cursor.is_null() {
        // SAFETY: `cursor` is a non-null node of the list returned above.
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        let up = entry.ifa_flags & libc::IFF_UP as libc::c_uint != 0;
        let loopback = entry.ifa_flags & libc::IFF_LOOPBACK as libc::c_uint != 0;
        if !up || loopback || entry.ifa_name.is_null() {
            continue;
        }
        let (Some(addr), Some(mask)) = (socket_ip(entry.ifa_addr), socket_ip(entry.ifa_netmask)) else {
            continue;
        };
        if is_link_local(addr) {
            continue;
        }
        // SAFETY: `ifa_name` is a NUL-terminated string owned by the list.
        let name = unsafe { CStr::from_ptr(entry.ifa_name) }.to_string_lossy().into_owned();
        found.push(Interface {
            name,
            addr,
            bits: to_bits(mask).count_ones() as u8,
        });
    }
    // SAFETY: `list` came from `getifaddrs` and is freed exactly once; no borrow of it remains.
    unsafe { libc::freeifaddrs(list) };
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(text: &str) -> Prefix {
        Prefix::parse(text).unwrap_or(Prefix::host(IpAddr::V4(Ipv4Addr::UNSPECIFIED)))
    }

    #[test]
    fn prefixes_are_parsed_and_reduced_to_their_network() {
        assert_eq!(prefix("192.168.1.37/24").network().to_string(), "192.168.1.0/24");
        assert_eq!(prefix("10.1.2.3").to_string(), "10.1.2.3/32");
        assert_eq!(prefix("fd00::1:2/64").network().to_string(), "fd00::/64");
        assert_eq!(prefix(" ::1 ").to_string(), "::1/128");
        assert_eq!(prefix("0.0.0.0/0").network().to_string(), "0.0.0.0/0");
        for bad in ["", "abc", "1.2.3.4/33", "::1/129", "1.2.3/24", "1.2.3.4/"] {
            assert_eq!(Prefix::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn containment_respects_the_mask_and_the_address_family() {
        let lan = prefix("192.168.1.0/24");
        assert!(lan.contains(IpAddr::from([192, 168, 1, 200])));
        assert!(!lan.contains(IpAddr::from([192, 168, 2, 1])));
        assert!(!lan.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(prefix("127.0.0.0/8").contains(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(prefix("0.0.0.0/0").contains(IpAddr::from([8, 8, 8, 8])));
        assert!(prefix("0.0.0.0/0").is_any());
        assert!(prefix("::1/128").contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    }

    #[test]
    fn listed_interfaces_exclude_loopback_and_link_local_addresses() {
        for interface in interfaces() {
            assert!(!interface.addr.is_loopback(), "{interface:?}");
            assert!(!is_link_local(interface.addr), "{interface:?}");
            assert!(interface.network().contains(interface.addr));
        }
    }
}
