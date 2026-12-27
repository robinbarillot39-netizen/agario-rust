use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::{interval, Duration};
use tracing::{debug, info, warn};

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const QTYPE_A: u16 = 1;
const QTYPE_AAAA: u16 = 28;
const QTYPE_NSEC: u16 = 47;
const QTYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const CLASS_CACHE_FLUSH: u16 = 0x8001;
const DEFAULT_TTL: u32 = 120;

/// Detect the primary local IPv4 address used for outbound LAN traffic.
pub fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    if let Ok(ip_str) = std::env::var("MDNS_IP") {
        if let Ok(ip) = ip_str.trim().parse::<Ipv4Addr>() {
            return Some(ip);
        }
    }
    let probe = StdUdpSocket::bind("0.0.0.0:0").ok()?;
    // Connect does not send packets; it asks the kernel routing table for the preferred interface.
    let _ = probe.connect("192.168.1.1:80").or_else(|_| probe.connect("1.1.1.1:80"));
    match probe.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Start an RFC 6762 mDNS responder advertising `<hostname>` -> host LAN IPv4.
/// Coexists with systemd-resolved on UDP 5353 via SO_REUSEADDR.
pub async fn run_mdns_responder(hostname: String, mut shutdown: watch::Receiver<bool>) {
    let fqdn = normalize_hostname(&hostname);
    let mut current_ip = match detect_lan_ipv4() {
        Some(ip) => ip,
        None => {
            warn!("mDNS: unable to detect LAN IPv4 address, responder disabled");
            return;
        }
    };

    let socket = match create_mdns_socket(current_ip) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            warn!("mDNS: failed to bind UDP 5353 for {fqdn}: {e}");
            return;
        }
    };

    info!("mDNS responder active: {fqdn} -> {current_ip}");
    let mcast_dest = SocketAddr::V4(SocketAddrV4::new(MDNS_ADDR, MDNS_PORT));

    // Initial RFC 6762 startup announcements
    let announce = build_a_response(0, &fqdn, current_ip, DEFAULT_TTL, None);
    let _ = socket.send_to(&announce, mcast_dest).await;
    {
        let sock = Arc::clone(&socket);
        let fqdn_clone = fqdn.clone();
        tokio::spawn(async move {
            for delay in [1u64, 2u64] {
                tokio::time::sleep(Duration::from_secs(delay)).await;
                if let Some(ip) = detect_lan_ipv4() {
                    let pkt = build_a_response(0, &fqdn_clone, ip, DEFAULT_TTL, None);
                    let _ = sock.send_to(&pkt, mcast_dest).await;
                }
            }
        });
    }

    let mut refresh = interval(Duration::from_secs(60));
    refresh.tick().await; // skip immediate first tick

    let mut buf = [0u8; 1500];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    // Send RFC 6762 goodbye packet (TTL = 0)
                    let goodbye = build_a_response(0, &fqdn, current_ip, 0, None);
                    let _ = socket.send_to(&goodbye, mcast_dest).await;
                    info!("mDNS responder stopped (goodbye sent for {fqdn})");
                    break;
                }
            }
            _ = refresh.tick() => {
                if let Some(ip) = detect_lan_ipv4() {
                    if ip != current_ip {
                        info!("mDNS: LAN IP changed {current_ip} -> {ip}");
                        current_ip = ip;
                    }
                }
                let pkt = build_a_response(0, &fqdn, current_ip, DEFAULT_TTL, None);
                let _ = socket.send_to(&pkt, mcast_dest).await;
            }
            res = socket.recv_from(&mut buf) => {
                let (len, src) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        debug!("mDNS recv error: {e}");
                        continue;
                    }
                };
                if let Some(query) = parse_matching_query(&buf[..len], &fqdn) {
                    let ip = detect_lan_ipv4().unwrap_or(current_ip);
                    current_ip = ip;
                    let legacy = src.port() != MDNS_PORT;

                    let response = if query.want_a {
                        build_a_response(
                            if legacy { query.tx_id } else { 0 },
                            &fqdn,
                            ip,
                            DEFAULT_TTL,
                            if legacy { Some(query.qtype) } else { None },
                        )
                    } else {
                        // AAAA query: reply with NSEC indicating only A record exists
                        build_nsec_a_only_response(
                            if legacy { query.tx_id } else { 0 },
                            &fqdn,
                            DEFAULT_TTL,
                            if legacy { Some(query.qtype) } else { None },
                        )
                    };

                    let dest = if legacy || query.unicast_requested {
                        src
                    } else {
                        mcast_dest
                    };
                    let _ = socket.send_to(&response, dest).await;
                }
            }
        }
    }
}

fn create_mdns_socket(lan_ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT).into())?;
    sock.set_multicast_ttl_v4(255)?;
    sock.set_multicast_loop_v4(true)?;
    let _ = sock.set_multicast_if_v4(&lan_ip);
    // Join on active LAN interface (fall back to UNSPECIFIED if needed)
    if sock.join_multicast_v4(&MDNS_ADDR, &lan_ip).is_err() {
        sock.join_multicast_v4(&MDNS_ADDR, &Ipv4Addr::UNSPECIFIED)?;
    }
    let std_sock: StdUdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

fn normalize_hostname(name: &str) -> String {
    let trimmed = name.trim().trim_end_matches('.').to_ascii_lowercase();
    if trimmed.ends_with(".local") {
        trimmed
    } else {
        format!("{trimmed}.local")
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MatchedQuery {
    tx_id: u16,
    qtype: u16,
    want_a: bool,
    unicast_requested: bool,
}

fn parse_matching_query(pkt: &[u8], target_fqdn: &str) -> Option<MatchedQuery> {
    if pkt.len() < 12 {
        return None;
    }
    let tx_id = u16::from_be_bytes([pkt[0], pkt[1]]);
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    // QR bit (0x8000) must be 0 for queries
    if (flags & 0x8000) != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    if qdcount == 0 {
        return None;
    }

    let mut offset = 12;
    let mut found_aaaa: Option<MatchedQuery> = None;

    for _ in 0..qdcount {
        let (name, next_offset) = decode_dns_name(pkt, offset)?;
        offset = next_offset;
        if offset + 4 > pkt.len() {
            return None;
        }
        let qtype = u16::from_be_bytes([pkt[offset], pkt[offset + 1]]);
        let qclass = u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]);
        offset += 4;

        let unicast_requested = (qclass & 0x8000) != 0;
        let class_only = qclass & 0x7fff;
        if class_only != CLASS_IN && class_only != QTYPE_ANY {
            continue;
        }
        if name.eq_ignore_ascii_case(target_fqdn) {
            if qtype == QTYPE_A || qtype == QTYPE_ANY {
                return Some(MatchedQuery {
                    tx_id,
                    qtype,
                    want_a: true,
                    unicast_requested,
                });
            }
            if qtype == QTYPE_AAAA {
                found_aaaa = Some(MatchedQuery {
                    tx_id,
                    qtype,
                    want_a: false,
                    unicast_requested,
                });
            }
        }
    }

    found_aaaa
}

fn decode_dns_name(pkt: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut idx = start;
    let mut end_offset = None;
    let mut jumps = 0;

    loop {
        if idx >= pkt.len() {
            return None;
        }
        let len = pkt[idx];
        if len == 0 {
            if end_offset.is_none() {
                end_offset = Some(idx + 1);
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if idx + 1 >= pkt.len() {
                return None;
            }
            if end_offset.is_none() {
                end_offset = Some(idx + 2);
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (pkt[idx + 1] as usize);
            if ptr >= pkt.len() {
                return None;
            }
            idx = ptr;
            jumps += 1;
            if jumps > 16 {
                return None;
            }
            continue;
        }
        let label_len = len as usize;
        idx += 1;
        if idx + label_len > pkt.len() {
            return None;
        }
        let label = std::str::from_utf8(&pkt[idx..idx + label_len]).ok()?;
        labels.push(label.to_ascii_lowercase());
        idx += label_len;
    }

    Some((labels.join("."), end_offset?))
}

fn encode_dns_name(buf: &mut Vec<u8>, fqdn: &str) {
    for label in fqdn.trim_end_matches('.').split('.') {
        let bytes = label.as_bytes();
        buf.push(bytes.len() as u8);
        buf.extend_from_slice(bytes);
    }
    buf.push(0);
}

fn build_a_response(
    tx_id: u16,
    fqdn: &str,
    ip: Ipv4Addr,
    ttl: u32,
    echo_qtype: Option<u16>,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(96);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x8400u16.to_be_bytes()); // QR=1, AA=1
    let qdcount: u16 = if echo_qtype.is_some() { 1 } else { 0 };
    pkt.extend_from_slice(&qdcount.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT = 1
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    if let Some(qtype) = echo_qtype {
        encode_dns_name(&mut pkt, fqdn);
        pkt.extend_from_slice(&qtype.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
    }

    encode_dns_name(&mut pkt, fqdn);
    pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
    let rr_class = if echo_qtype.is_some() {
        CLASS_IN
    } else {
        CLASS_CACHE_FLUSH
    };
    pkt.extend_from_slice(&rr_class.to_be_bytes());
    pkt.extend_from_slice(&ttl.to_be_bytes());
    pkt.extend_from_slice(&4u16.to_be_bytes());
    pkt.extend_from_slice(&ip.octets());
    pkt
}

fn build_nsec_a_only_response(
    tx_id: u16,
    fqdn: &str,
    ttl: u32,
    echo_qtype: Option<u16>,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(112);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x8400u16.to_be_bytes()); // QR=1, AA=1
    let qdcount: u16 = if echo_qtype.is_some() { 1 } else { 0 };
    pkt.extend_from_slice(&qdcount.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT = 1 (NSEC)
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());

    if let Some(qtype) = echo_qtype {
        encode_dns_name(&mut pkt, fqdn);
        pkt.extend_from_slice(&qtype.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
    }

    let mut rdata = Vec::new();
    encode_dns_name(&mut rdata, fqdn);
    // Type bit map: window 0, length 1, bit 1 set (A record = 0x40)
    rdata.push(0);
    rdata.push(1);
    rdata.push(0x40);

    encode_dns_name(&mut pkt, fqdn);
    pkt.extend_from_slice(&QTYPE_NSEC.to_be_bytes());
    let rr_class = if echo_qtype.is_some() {
        CLASS_IN
    } else {
        CLASS_CACHE_FLUSH
    };
    pkt.extend_from_slice(&rr_class.to_be_bytes());
    pkt.extend_from_slice(&ttl.to_be_bytes());
    pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    pkt.extend_from_slice(&rdata);
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agarob_a_query_and_builds_response() {
        let mut query = Vec::new();
        query.extend_from_slice(&0x1234u16.to_be_bytes());
        query.extend_from_slice(&0x0000u16.to_be_bytes()); // standard query
        query.extend_from_slice(&1u16.to_be_bytes());
        query.extend_from_slice(&0u16.to_be_bytes());
        query.extend_from_slice(&0u16.to_be_bytes());
        query.extend_from_slice(&0u16.to_be_bytes());
        encode_dns_name(&mut query, "Agarob.Local");
        query.extend_from_slice(&QTYPE_A.to_be_bytes());
        query.extend_from_slice(&CLASS_IN.to_be_bytes());

        let parsed = parse_matching_query(&query, "agarob.local").expect("should match");
        assert_eq!(parsed.tx_id, 0x1234);
        assert!(parsed.want_a);
        assert!(!parsed.unicast_requested);

        let resp = build_a_response(0, "agarob.local", Ipv4Addr::new(192, 168, 1, 39), 120, None);
        assert_eq!(&resp[resp.len() - 4..], &[192, 168, 1, 39]);
    }

    #[test]
    fn ignores_other_hostnames() {
        let mut query = Vec::new();
        query.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        encode_dns_name(&mut query, "otherhost.local");
        query.extend_from_slice(&QTYPE_A.to_be_bytes());
        query.extend_from_slice(&CLASS_IN.to_be_bytes());

        assert!(parse_matching_query(&query, "agarob.local").is_none());
    }
}
