use std::net::{Ipv4Addr, SocketAddrV4};

/// Shared by the proxy and CLI. Check the original spelling, before a URL
/// parser can normalize paths, credentials or alternate IPv4 spellings.
/// This never establishes trust on its own: both ends must explicitly opt in.
pub fn is_intranet_http_origin(raw: &str) -> bool {
    let Some(authority) = raw.strip_prefix("http://") else {
        return false;
    };
    let Ok(addr) = authority.parse::<SocketAddrV4>() else {
        return false;
    };
    (addr.ip().is_private() || *addr.ip() == Ipv4Addr::LOCALHOST)
        && addr.port() >= 1024
        && addr.to_string() == authority
}

#[cfg(test)]
mod tests {
    use super::is_intranet_http_origin;

    #[test]
    fn only_exact_private_ipv4_authorities_are_eligible() {
        for address in [
            "10.1.2.3:8787",
            "172.16.0.1:1024",
            "172.31.255.254:65535",
            "192.168.0.1:9000",
            "127.0.0.1:8787",
        ] {
            assert!(is_intranet_http_origin(&format!("http://{address}")));
        }
        for address in [
            "0.0.0.0:8787",
            "172.15.0.1:8787",
            "172.32.0.1:8787",
            "169.254.1.2:8787",
            "203.0.113.1:8787",
            "host.internal:8787",
            "user@10.1.2.3:8787",
            "10.1.2.3",
            "10.1.2.3:80",
            "10.1.2.3:08787",
            "10.1.2.3:65536",
            "10.1.2.3:8787/",
            "10.1.2.3:8787?x",
            "10.1.2.3:8787/path/..",
            "167838211:8787",
        ] {
            assert!(!is_intranet_http_origin(&format!("http://{address}")));
        }
        assert!(!is_intranet_http_origin("https://10.1.2.3:8787"));
    }
}
