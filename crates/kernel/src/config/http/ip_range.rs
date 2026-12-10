//! [`IpRange`]: an address range of trusted proxies (`AUTOXIDE_HTTP_TRUSTED_PROXIES`).

use std::net::IpAddr;

/// An address or address range (CIDR) of a trusted proxy: `10.0.0.0/8`, `2001:db8::/32`,
/// `192.0.2.7` (= `/32`). Hand-written in a few dozen lines instead of adding a CIDR library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpRange {
    network: IpAddr,
    prefix: u8,
}

impl IpRange {
    /// Whether `address` falls inside the range. An IPv4 address written in IPv6 form (`::ffff:a.b.c.d`)
    /// counts as IPv4 (a proxy listening on a dual-stack socket sees addresses in this form).
    pub fn contains(&self, address: IpAddr) -> bool {
        let address = match address {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
            v4 => v4,
        };
        match (self.network, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => same_prefix(
                u128::from(network.to_bits()),
                u128::from(address.to_bits()),
                32,
                self.prefix,
            ),
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                same_prefix(network.to_bits(), address.to_bits(), 128, self.prefix)
            }
            _ => false,
        }
    }

    /// Parses `10.0.0.0/8`, `2001:db8::/32` or a single address (= a range containing only it). The error
    /// is an English sentence stating how to write it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let network: IpAddr = address
            .parse()
            .map_err(|_| format!("`{text}` is not an IP address or a range like `10.0.0.0/8`"))?;
        let bits: u8 = if network.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => bits,
            Some(prefix) => prefix
                .parse::<u8>()
                .ok()
                .filter(|prefix| *prefix <= bits)
                .ok_or_else(|| format!("`{text}`: the prefix length must be 0 to {bits}"))?,
        };
        // Địa chỉ IPv4 viết dạng IPv6 (`::ffff:10.0.0.0/104` = `10.0.0.0/8`): lưu dạng IPv4, tiền tố trừ 96 bit đầu.
        // Tiền tố ngắn hơn 96 phủ cả địa chỉ IPv6 khác: giữ dạng IPv6.
        let (network, prefix) = match network {
            IpAddr::V6(v6) if prefix >= 96 => match v6.to_ipv4_mapped() {
                Some(v4) => (IpAddr::V4(v4), prefix - 96),
                None => (network, prefix),
            },
            other => (other, prefix),
        };
        Ok(IpRange { network, prefix })
    }
}

// Dạng chuẩn để lưu và trả về: luôn có độ dài tiền tố (`192.0.2.7/32`).
impl std::fmt::Display for IpRange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}/{}", self.network, self.prefix)
    }
}

/// Whether two `width`-bit numbers share the same first `prefix` bits.
fn same_prefix(network: u128, address: u128, width: u8, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let shift = u32::from(width - prefix);
    (network >> shift) == (address >> shift)
}

pub(super) fn parse_ranges(raw: &str) -> Result<Vec<IpRange>, String> {
    let ranges = raw
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(IpRange::parse)
        .collect::<Result<Vec<_>, _>>()?;
    if ranges.is_empty() {
        return Err("must list at least one IP address or range, like `10.0.0.0/8`".to_owned());
    }
    Ok(ranges)
}
