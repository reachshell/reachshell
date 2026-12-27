//! Which connections count as coming from one client.

use std::net::{IpAddr, Ipv6Addr};

use tokio_tungstenite::tungstenite::http::header::HeaderMap;

/// The bits of an IPv6 address that name a client's network. One client
/// commonly holds a whole /64, so single addresses would not limit it.
const IPV6_PREFIX: u128 = u128::MAX << 64;

/// What connections from `address` are counted under.
pub(crate) fn address_key(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & IPV6_PREFIX)),
        v4 => v4,
    }
}

/// The right-most entry of `X-Forwarded-For`, the one the nearest proxy wrote.
/// Everything before it is the client's claim and is not even decoded.
pub(crate) fn forwarded_address(headers: &HeaderMap) -> Option<IpAddr> {
    // Repeated header lines form one list, in order.
    let line = headers.get_all("x-forwarded-for").iter().next_back()?;
    let last = line.as_bytes().rsplit(|byte| *byte == b',').next()?;
    std::str::from_utf8(last.trim_ascii()).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::http::header::HeaderValue;

    fn key(text: &str) -> IpAddr {
        address_key(text.parse().unwrap())
    }

    #[test]
    fn ipv4_counts_by_exact_address() {
        assert_eq!(key("1.2.3.4"), key("1.2.3.4"));
        assert_ne!(key("1.2.3.4"), key("1.2.3.5"));
    }

    #[test]
    fn a_mapped_address_is_its_ipv4_address() {
        assert_eq!(key("::ffff:1.2.3.4"), key("1.2.3.4"));
        assert_ne!(key("::ffff:1.2.3.4"), key("::ffff:1.2.3.5"));
    }

    #[test]
    fn ipv6_counts_by_its_64_prefix() {
        assert_eq!(
            key("2001:db8:1:2::1"),
            key("2001:db8:1:2:ffff:ffff:ffff:ffff")
        );
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
    }

    fn forwarded(lines: &[&[u8]]) -> Option<IpAddr> {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append("x-forwarded-for", HeaderValue::from_bytes(line).unwrap());
        }
        forwarded_address(&headers)
    }

    #[test]
    fn only_the_right_most_forwarded_entry_counts() {
        let last: IpAddr = "203.0.113.9".parse().unwrap();
        for lines in [
            &[&b"203.0.113.9"[..]][..],
            &[b"198.51.100.1, 203.0.113.9"],
            &[b"garbage,203.0.113.9 "],
            &[b"\xff, 203.0.113.9"],
            &[b"198.51.100.1", b"198.51.100.2, 203.0.113.9"],
        ] {
            assert_eq!(forwarded(lines), Some(last), "{lines:?}");
        }
        assert_eq!(forwarded(&[b"2001:db8::1"]), "2001:db8::1".parse().ok());
    }

    #[test]
    fn a_last_entry_that_is_not_an_address_is_not_replaced_by_an_earlier_one() {
        for lines in [
            &[][..],
            &[&b""[..]],
            &[b"203.0.113.9,"],
            &[b"203.0.113.9, unknown"],
            &[b"203.0.113.9:443"],
            &[b"[2001:db8::1]"],
            &[b"203.0.113.9 198.51.100.1"],
            &[b"203.0.113.9", b"unknown"],
        ] {
            assert_eq!(forwarded(lines), None, "{lines:?}");
        }
    }
}
