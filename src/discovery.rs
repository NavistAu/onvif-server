//! WS-Discovery 1.0 (2005/04) support per ONVIF Core Specification §7.3 & Profile S §5.1.
//!
//! Pure XML probe/resolve parsing, matching (`d:Types` + `d:Scopes` / `MatchBy`), and
//! `ProbeMatches`/`ResolveMatches`/`Hello`/`Bye` builders are always compiled; the UDP
//! multicast/unicast listener (`run_discovery`) is compiled with the `discovery` feature.

use quick_xml::events::Event;
use quick_xml::NsReader;
use std::collections::HashMap;

const SOAP12_NS: &str = "http://www.w3.org/2003/05/soap-envelope";
const SOAP11_NS: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const WSA_NS: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing";
const WSD_NS: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";
const ONVIF_DN_NS: &str = "http://www.onvif.org/ver10/network/wsdl";
const ONVIF_TDS_NS: &str = "http://www.onvif.org/ver10/device/wsdl";

const MATCH_BY_RFC3986: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery/rfc3986";
const MATCH_BY_STRCMP0: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery/strcmp0";
const MATCH_BY_UUID: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery/uuid";
const MATCH_BY_NONE: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery/none";

/// Default ONVIF Profile S discovery scopes (ONVIF Core §7.3.2.2, Profile S §5.1).
pub const DEFAULT_DISCOVERY_SCOPES: &[&str] = &[
    "onvif://www.onvif.org/Profile/Streaming",
    "onvif://www.onvif.org/type/Network_Video_Transmitter",
    "onvif://www.onvif.org/type/video_encoder",
];

#[cfg(feature = "discovery")]
pub async fn run_discovery(xaddr: String) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_discovery_with_uuid(xaddr, uuid::Uuid::new_v4()).await
}

/// Inner implementation that accepts an explicit device UUID and optional scopes.
#[cfg(feature = "discovery")]
pub(crate) async fn run_discovery_with_uuid(
    xaddr: String,
    device_uuid: uuid::Uuid,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let default_scopes: Vec<String> = DEFAULT_DISCOVERY_SCOPES
        .iter()
        .map(|s| s.to_string())
        .collect();
    run_discovery_with_config(xaddr, device_uuid, default_scopes).await
}

#[cfg(feature = "discovery")]
pub(crate) async fn run_discovery_with_config(
    xaddr: String,
    device_uuid: uuid::Uuid,
    scopes: Vec<String>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    let multicast_addr: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
    let multicast_dest: SocketAddr = SocketAddr::from((multicast_addr, 3702u16));

    // Bind to 0.0.0.0:3702 on all platforms so both multicast and unicast Probe/Resolve work.
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 3702u16)).into())?;
    socket.join_multicast_v4(&multicast_addr, &Ipv4Addr::UNSPECIFIED)?;
    socket.set_nonblocking(true)?;

    let std_udp: std::net::UdpSocket = socket.into();
    let udp = Arc::new(tokio::net::UdpSocket::from_std(std_udp)?);

    let instance_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(1);
    let msg_counter = Arc::new(AtomicU32::new(1));

    // ONVIF Core §7.3.1: send multicast Hello on startup.
    let hello = build_hello(
        &xaddr,
        device_uuid,
        &scopes,
        instance_id,
        msg_counter.fetch_add(1, Ordering::Relaxed),
    );
    let _ = udp.send_to(hello.as_bytes(), multicast_dest).await;

    let mut buf = vec![0u8; 65535];
    loop {
        let (len, src) = udp.recv_from(&mut buf).await?;
        let msg = &buf[..len];

        if let Some(probe) = parse_probe_message(msg) {
            if !probe_matches_device(&probe, &scopes) {
                continue;
            }
            let Some(msg_id) = probe.message_id else {
                continue;
            };
            let msg_num = msg_counter.fetch_add(1, Ordering::Relaxed);
            let reply =
                build_probe_match_full(&msg_id, &xaddr, device_uuid, &scopes, instance_id, msg_num);

            // WS-Discovery 1.0 §3.1.3 / Appendix I: random backoff 0..APP_MAX_DELAY (500ms).
            let delay_ms = (uuid::Uuid::new_v4().as_u128() % 500) as u64;
            let udp_clone = udp.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                let _ = udp_clone.send_to(reply.as_bytes(), src).await;
            });
        } else if let Some(resolve) = parse_resolve_message(msg) {
            let expected_epr = format!("urn:uuid:{device_uuid}");
            if resolve.endpoint_address.eq_ignore_ascii_case(&expected_epr) {
                if let Some(msg_id) = resolve.message_id {
                    let msg_num = msg_counter.fetch_add(1, Ordering::Relaxed);
                    let reply = build_resolve_match(
                        &msg_id,
                        &xaddr,
                        device_uuid,
                        &scopes,
                        instance_id,
                        msg_num,
                    );
                    let delay_ms = (uuid::Uuid::new_v4().as_u128() % 500) as u64;
                    let udp_clone = udp.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        let _ = udp_clone.send_to(reply.as_bytes(), src).await;
                    });
                }
            }
        }
    }
}

/// Parsed WS-Discovery `Probe` message.
#[derive(Debug, Clone)]
pub struct ParsedProbe {
    pub message_id: Option<String>,
    /// Requested type QNames as `(namespace_uri, local_name)`. Empty means match all.
    pub types: Vec<(Option<String>, String)>,
    /// Requested scope URIs. Empty means match all.
    pub scopes: Vec<String>,
    /// `MatchBy` rule URI (defaults to `rfc3986` per WS-Discovery 1.0 §5.1).
    pub match_by: String,
}

/// Parsed WS-Discovery `Resolve` message.
#[derive(Debug, Clone)]
pub struct ParsedResolve {
    pub message_id: Option<String>,
    pub endpoint_address: String,
}

/// Returns `true` only when the UDP payload is a well-formed SOAP 1.2 message whose
/// direct `s:Body` child element is `d:Probe` in the WS-Discovery 1.0 namespace.
pub fn is_probe_message(msg: &[u8]) -> bool {
    parse_probe_message(msg).is_some()
}

/// Parse a WS-Discovery 1.0 `Probe` message, enforcing SOAP 1.2 namespaces and direct-child nesting.
pub fn parse_probe_message(msg: &[u8]) -> Option<ParsedProbe> {
    let text = std::str::from_utf8(msg).ok()?;
    let mut reader = NsReader::from_str(text);

    let mut in_header = false;
    let mut in_body = false;
    let mut body_depth: usize = 0;
    let mut found_probe = false;
    let mut in_probe = false;

    let mut in_msg_id = false;
    let mut in_types = false;
    let mut in_scopes = false;

    let mut message_id: Option<String> = None;
    let mut msg_id_buf = String::new();
    let mut types_text = String::new();
    let mut types_ns_map: HashMap<String, String> = HashMap::new();
    let mut scopes_text = String::new();
    let mut match_by = MATCH_BY_RFC3986.to_string();

    // Maintain a stack of xmlns bindings so QNames inside <d:Types> resolve accurately.
    let mut ns_stack: Vec<HashMap<String, String>> = Vec::new();

    loop {
        match reader.read_resolved_event() {
            Ok((ns, Event::Start(e))) => {
                let mut frame = ns_stack.last().cloned().unwrap_or_default();
                for attr in e.attributes().flatten() {
                    let key = std::str::from_utf8(attr.key.as_ref()).unwrap_or("");
                    if let Some(p) = key.strip_prefix("xmlns:") {
                        if let Ok(v) = attr.unescape_value() {
                            frame.insert(p.to_string(), v.into_owned());
                        }
                    } else if key == "xmlns" {
                        if let Ok(v) = attr.unescape_value() {
                            frame.insert(String::new(), v.into_owned());
                        }
                    }
                }
                ns_stack.push(frame);

                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref()).ok()?;
                let ns_str = match ns {
                    quick_xml::name::ResolveResult::Bound(n) => std::str::from_utf8(n.0).ok(),
                    _ => None,
                };

                let is_soap_ns = matches!(ns_str, Some(SOAP12_NS) | Some(SOAP11_NS));
                if is_soap_ns && local == "Header" {
                    in_header = true;
                } else if in_header && ns_str == Some(WSA_NS) && local == "MessageID" {
                    in_msg_id = true;
                    msg_id_buf.clear();
                } else if is_soap_ns && local == "Body" {
                    in_body = true;
                    body_depth = 0;
                } else if in_body {
                    body_depth += 1;
                    if body_depth == 1 {
                        if ns_str == Some(WSD_NS) && local == "Probe" {
                            found_probe = true;
                            in_probe = true;
                        } else {
                            return None;
                        }
                    } else if in_probe && body_depth == 2 && ns_str == Some(WSD_NS) {
                        if local == "Types" {
                            in_types = true;
                            types_text.clear();
                            types_ns_map = ns_stack.last().cloned().unwrap_or_default();
                        } else if local == "Scopes" {
                            in_scopes = true;
                            scopes_text.clear();
                            for attr in e.attributes().flatten() {
                                if attr.key.as_ref() == b"MatchBy" {
                                    if let Ok(v) = attr.unescape_value() {
                                        match_by = v.into_owned();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok((ns, Event::Empty(e))) => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref()).ok()?;
                let ns_str = match ns {
                    quick_xml::name::ResolveResult::Bound(n) => std::str::from_utf8(n.0).ok(),
                    _ => None,
                };
                if in_body && body_depth == 0 {
                    if ns_str == Some(WSD_NS) && local == "Probe" {
                        found_probe = true;
                    } else {
                        return None;
                    }
                }
            }
            Ok((_, Event::Text(t))) => {
                if let Ok(s) = t.decode() {
                    if in_msg_id {
                        msg_id_buf.push_str(&s);
                    } else if in_types {
                        types_text.push_str(&s);
                    } else if in_scopes {
                        scopes_text.push_str(&s);
                    }
                }
            }
            Ok((_, Event::End(e))) => {
                ns_stack.pop();
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref()).unwrap_or("");
                if in_msg_id && local == "MessageID" {
                    in_msg_id = false;
                    let trimmed = msg_id_buf.trim().to_string();
                    if !trimmed.is_empty() {
                        message_id = Some(trimmed);
                    }
                } else if in_types && local == "Types" {
                    in_types = false;
                } else if in_scopes && local == "Scopes" {
                    in_scopes = false;
                } else if in_header && local == "Header" {
                    in_header = false;
                } else if in_body {
                    if body_depth == 0 && local == "Body" {
                        in_body = false;
                    } else if body_depth > 0 {
                        if body_depth == 1 {
                            in_probe = false;
                        }
                        body_depth -= 1;
                    }
                }
            }
            Ok((_, Event::Eof)) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    if !found_probe {
        return None;
    }

    let types = types_text
        .split_whitespace()
        .map(|tok| match tok.split_once(':') {
            Some((prefix, local)) => (types_ns_map.get(prefix).cloned(), local.to_string()),
            None => (types_ns_map.get("").cloned(), tok.to_string()),
        })
        .collect();

    let scopes = scopes_text
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();

    Some(ParsedProbe {
        message_id,
        types,
        scopes,
        match_by,
    })
}

/// Evaluate whether a parsed WS-Discovery `Probe` matches this ONVIF device's types and scopes
/// per OASIS WS-Discovery 1.0 §5.1.
pub fn probe_matches_device(probe: &ParsedProbe, device_scopes: &[String]) -> bool {
    // 1. Every requested Type QName must match our advertised types.
    for (req_ns, req_local) in &probe.types {
        let matched = matches!(
            (req_ns.as_deref(), req_local.as_str()),
            (Some(ONVIF_DN_NS), "NetworkVideoTransmitter")
                | (Some(ONVIF_TDS_NS), "Device")
                | (None, "NetworkVideoTransmitter")
                | (None, "Device")
        );
        if !matched {
            return false;
        }
    }

    // 2. Every requested Scope URI must match at least one device scope under `MatchBy`.
    if probe.scopes.is_empty() {
        return true;
    }
    if probe.match_by == MATCH_BY_NONE {
        return false;
    }

    for req_scope in &probe.scopes {
        let matched = device_scopes
            .iter()
            .any(|dev_scope| scope_matches(req_scope, dev_scope, &probe.match_by));
        if !matched {
            return false;
        }
    }

    true
}

fn scope_matches(requested: &str, device_scope: &str, match_by: &str) -> bool {
    match match_by {
        MATCH_BY_STRCMP0 => requested == device_scope,
        MATCH_BY_UUID => requested.eq_ignore_ascii_case(device_scope),
        MATCH_BY_RFC3986 => {
            // WS-Discovery 1.0 §5.1 RFC 3986 matching: scheme & authority case-insensitive,
            // path prefix match on `/` segment boundaries.
            let req = requested.trim_end_matches('/');
            let dev = device_scope.trim_end_matches('/');
            if req.eq_ignore_ascii_case(dev) {
                return true;
            }
            if let (Some((req_prefix, req_path)), Some((dev_prefix, dev_path))) =
                (split_scheme_authority(req), split_scheme_authority(dev))
            {
                if !req_prefix.eq_ignore_ascii_case(dev_prefix) {
                    return false;
                }
                if req_path.is_empty() {
                    return true;
                }
                return dev_path == req_path
                    || (dev_path.starts_with(req_path)
                        && dev_path.as_bytes().get(req_path.len()) == Some(&b'/'));
            }
            false
        }
        _ => false,
    }
}

fn split_scheme_authority(uri: &str) -> Option<(&str, &str)> {
    let idx = uri.find("://")?;
    let after = &uri[idx + 3..];
    match after.find('/') {
        Some(slash) => Some((&uri[..idx + 3 + slash], &after[slash..])),
        None => Some((uri, "")),
    }
}

/// Parse a WS-Discovery 1.0 `Resolve` message.
pub fn parse_resolve_message(msg: &[u8]) -> Option<ParsedResolve> {
    let text = std::str::from_utf8(msg).ok()?;
    let mut reader = NsReader::from_str(text);

    let mut in_header = false;
    let mut in_body = false;
    let mut body_depth: usize = 0;
    let mut found_resolve = false;
    let mut in_msg_id = false;
    let mut in_address = false;
    let mut message_id: Option<String> = None;
    let mut msg_id_buf = String::new();
    let mut address_buf = String::new();

    loop {
        match reader.read_resolved_event() {
            Ok((ns, Event::Start(e))) => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref()).ok()?;
                let ns_str = match ns {
                    quick_xml::name::ResolveResult::Bound(n) => std::str::from_utf8(n.0).ok(),
                    _ => None,
                };
                let is_soap_ns = matches!(ns_str, Some(SOAP12_NS) | Some(SOAP11_NS));
                if is_soap_ns && local == "Header" {
                    in_header = true;
                } else if in_header && ns_str == Some(WSA_NS) && local == "MessageID" {
                    in_msg_id = true;
                    msg_id_buf.clear();
                } else if is_soap_ns && local == "Body" {
                    in_body = true;
                    body_depth = 0;
                } else if in_body {
                    body_depth += 1;
                    if body_depth == 1 {
                        if ns_str == Some(WSD_NS) && local == "Resolve" {
                            found_resolve = true;
                        } else {
                            return None;
                        }
                    } else if found_resolve && ns_str == Some(WSA_NS) && local == "Address" {
                        in_address = true;
                        address_buf.clear();
                    }
                }
            }
            Ok((_, Event::Text(t))) => {
                if let Ok(s) = t.decode() {
                    if in_msg_id {
                        msg_id_buf.push_str(&s);
                    } else if in_address {
                        address_buf.push_str(&s);
                    }
                }
            }
            Ok((_, Event::End(e))) => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref()).unwrap_or("");
                if in_msg_id && local == "MessageID" {
                    in_msg_id = false;
                    let trimmed = msg_id_buf.trim().to_string();
                    if !trimmed.is_empty() {
                        message_id = Some(trimmed);
                    }
                } else if in_address && local == "Address" {
                    in_address = false;
                } else if in_header && local == "Header" {
                    in_header = false;
                } else if in_body {
                    if body_depth == 0 && local == "Body" {
                        in_body = false;
                    } else {
                        body_depth = body_depth.saturating_sub(1);
                    }
                }
            }
            Ok((_, Event::Eof)) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    if !found_resolve || address_buf.trim().is_empty() {
        return None;
    }

    Some(ParsedResolve {
        message_id,
        endpoint_address: address_buf.trim().to_string(),
    })
}

/// Build a WS-Discovery 1.0 `ProbeMatches` response using the default Profile S scopes.
pub fn build_probe_match(relates_to: &str, xaddr: &str, device_uuid: uuid::Uuid) -> String {
    let default_scopes: Vec<String> = DEFAULT_DISCOVERY_SCOPES
        .iter()
        .map(|s| s.to_string())
        .collect();
    build_probe_match_full(relates_to, xaddr, device_uuid, &default_scopes, 1, 1)
}

/// Build a WS-Discovery 1.0 `ProbeMatches` response with explicit scopes and `AppSequence`.
pub fn build_probe_match_full(
    relates_to: &str,
    xaddr: &str,
    device_uuid: uuid::Uuid,
    scopes: &[String],
    instance_id: u32,
    message_number: u32,
) -> String {
    use soap_server::escape_text;
    let msg_id = uuid::Uuid::new_v4();
    let scopes_str = escape_text(&scopes.join(" "));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope
    xmlns:s="http://www.w3.org/2003/05/soap-envelope"
    xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
    xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
    xmlns:dn="http://www.onvif.org/ver10/network/wsdl"
    xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <s:Header>
    <a:MessageID>urn:uuid:{msg_id}</a:MessageID>
    <a:RelatesTo>{relates_to}</a:RelatesTo>
    <a:To>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:To>
    <a:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/ProbeMatches</a:Action>
    <d:AppSequence InstanceId="{instance_id}" MessageNumber="{message_number}"/>
  </s:Header>
  <s:Body>
    <d:ProbeMatches>
      <d:ProbeMatch>
        <a:EndpointReference><a:Address>urn:uuid:{device_uuid}</a:Address></a:EndpointReference>
        <d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types>
        <d:Scopes>{scopes_str}</d:Scopes>
        <d:XAddrs>{xaddr}</d:XAddrs>
        <d:MetadataVersion>1</d:MetadataVersion>
      </d:ProbeMatch>
    </d:ProbeMatches>
  </s:Body>
</s:Envelope>"#,
        msg_id = msg_id,
        relates_to = escape_text(relates_to),
        device_uuid = device_uuid,
        xaddr = escape_text(xaddr),
    )
}

/// Build a WS-Discovery 1.0 `ResolveMatches` response.
pub fn build_resolve_match(
    relates_to: &str,
    xaddr: &str,
    device_uuid: uuid::Uuid,
    scopes: &[String],
    instance_id: u32,
    message_number: u32,
) -> String {
    use soap_server::escape_text;
    let msg_id = uuid::Uuid::new_v4();
    let scopes_str = escape_text(&scopes.join(" "));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope
    xmlns:s="http://www.w3.org/2003/05/soap-envelope"
    xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
    xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
    xmlns:dn="http://www.onvif.org/ver10/network/wsdl"
    xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <s:Header>
    <a:MessageID>urn:uuid:{msg_id}</a:MessageID>
    <a:RelatesTo>{relates_to}</a:RelatesTo>
    <a:To>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:To>
    <a:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/ResolveMatches</a:Action>
    <d:AppSequence InstanceId="{instance_id}" MessageNumber="{message_number}"/>
  </s:Header>
  <s:Body>
    <d:ResolveMatches>
      <d:ResolveMatch>
        <a:EndpointReference><a:Address>urn:uuid:{device_uuid}</a:Address></a:EndpointReference>
        <d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types>
        <d:Scopes>{scopes_str}</d:Scopes>
        <d:XAddrs>{xaddr}</d:XAddrs>
        <d:MetadataVersion>1</d:MetadataVersion>
      </d:ResolveMatch>
    </d:ResolveMatches>
  </s:Body>
</s:Envelope>"#,
        msg_id = msg_id,
        relates_to = escape_text(relates_to),
        device_uuid = device_uuid,
        xaddr = escape_text(xaddr),
    )
}

/// Build a WS-Discovery 1.0 multicast `Hello` announcement (ONVIF Core §7.3.1).
pub fn build_hello(
    xaddr: &str,
    device_uuid: uuid::Uuid,
    scopes: &[String],
    instance_id: u32,
    message_number: u32,
) -> String {
    use soap_server::escape_text;
    let msg_id = uuid::Uuid::new_v4();
    let scopes_str = escape_text(&scopes.join(" "));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope
    xmlns:s="http://www.w3.org/2003/05/soap-envelope"
    xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
    xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
    xmlns:dn="http://www.onvif.org/ver10/network/wsdl"
    xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <s:Header>
    <a:MessageID>urn:uuid:{msg_id}</a:MessageID>
    <a:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To>
    <a:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Hello</a:Action>
    <d:AppSequence InstanceId="{instance_id}" MessageNumber="{message_number}"/>
  </s:Header>
  <s:Body>
    <d:Hello>
      <a:EndpointReference><a:Address>urn:uuid:{device_uuid}</a:Address></a:EndpointReference>
      <d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types>
      <d:Scopes>{scopes_str}</d:Scopes>
      <d:XAddrs>{xaddr}</d:XAddrs>
      <d:MetadataVersion>1</d:MetadataVersion>
    </d:Hello>
  </s:Body>
</s:Envelope>"#,
        msg_id = msg_id,
        device_uuid = device_uuid,
        xaddr = escape_text(xaddr),
    )
}

/// Build a WS-Discovery 1.0 multicast `Bye` announcement.
pub fn build_bye(device_uuid: uuid::Uuid, instance_id: u32, message_number: u32) -> String {
    let msg_id = uuid::Uuid::new_v4();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope
    xmlns:s="http://www.w3.org/2003/05/soap-envelope"
    xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
    xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery">
  <s:Header>
    <a:MessageID>urn:uuid:{msg_id}</a:MessageID>
    <a:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To>
    <a:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Bye</a:Action>
    <d:AppSequence InstanceId="{instance_id}" MessageNumber="{message_number}"/>
  </s:Header>
  <s:Body>
    <d:Bye>
      <a:EndpointReference><a:Address>urn:uuid:{device_uuid}</a:Address></a:EndpointReference>
    </d:Bye>
  </s:Body>
</s:Envelope>"#
    )
}
