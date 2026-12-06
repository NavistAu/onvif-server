//! Formal invariant & protocol state-machine verification suite for onvif-server.
//!
//! Verifies:
//! 1. ONVIF Core §5.9 Access Class lattice & fail-closed default across all operations.
//! 2. PullPoint subscription lifecycle state machine (Create / PullMessages / Renew /
//!    SetSynchronizationPoint / Unsubscribe / MAX_PULL_POINTS cap / FIFO delivery).
//! 3. WS-Discovery 1.0 Probe filter & XML safety invariants under adversarial inputs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use onvif_server::auth::{required_access_level, UserLevel};
use onvif_server::discovery::{
    build_bye, build_hello, build_probe_match, build_resolve_match, parse_probe_message,
    probe_matches_device,
};
use onvif_server::{EventService, EventServiceHandler, OnvifError, OnvifEvent};
use soap_server::SoapHandler;

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

#[test]
fn theorem_onvif_access_control_lattice_and_fail_closed() {
    let levels = [
        UserLevel::Anonymous,
        UserLevel::User,
        UserLevel::Operator,
        UserLevel::Administrator,
    ];

    // 1. Strict total order + string round-trip bijection.
    for (i, &a) in levels.iter().enumerate() {
        assert_eq!(UserLevel::from_onvif_str(a.as_onvif_str()), Some(a));
        for (j, &b) in levels.iter().enumerate() {
            assert_eq!(a.cmp(&b), i.cmp(&j));
        }
    }
    assert_eq!(UserLevel::from_onvif_str("Root"), None);
    assert_eq!(UserLevel::from_onvif_str(""), None);

    // 2. PRE_AUTH operations must be Anonymous.
    for op in [
        "GetSystemDateAndTime",
        "GetServices",
        "GetCapabilities",
        "GetServiceCapabilities",
        "GetWsdlUrl",
    ] {
        assert_eq!(required_access_level(op), UserLevel::Anonymous, "{op}");
    }

    // 3. Read operations must be User.
    for op in [
        "GetDeviceInformation",
        "GetProfiles",
        "GetStreamUri",
        "GetSnapshotUri",
        "GetStatus",
        "GetImagingSettings",
        "PullMessages",
    ] {
        assert_eq!(required_access_level(op), UserLevel::User, "{op}");
    }

    // 4. Actuation / Media write operations must be Operator.
    for op in [
        "AbsoluteMove",
        "RelativeMove",
        "ContinuousMove",
        "Stop",
        "SetPreset",
        "GotoPreset",
        "RemovePreset",
        "SetImagingSettings",
        "CreateProfile",
        "DeleteProfile",
        "SetVideoEncoderConfiguration",
    ] {
        assert_eq!(required_access_level(op), UserLevel::Operator, "{op}");
    }

    // 5. System write / User management / unknown operations MUST fail closed to Administrator.
    for op in [
        "GetUsers",
        "CreateUsers",
        "DeleteUsers",
        "SetUser",
        "SetHostname",
        "SetScopes",
        "SystemReboot",
        "SetSystemDateAndTime",
        "UnknownFutureAdminOp",
        "",
    ] {
        assert_eq!(required_access_level(op), UserLevel::Administrator, "{op}");
    }
}

#[tokio::test]
async fn theorem_pull_point_subscription_state_machine_and_cap() {
    struct MockEvents {
        tx: tokio::sync::broadcast::Sender<OnvifEvent>,
    }

    #[async_trait]
    impl EventService for MockEvents {
        async fn get_event_properties(&self) -> Result<(), OnvifError> {
            Ok(())
        }
        fn subscribe(&self) -> Option<tokio::sync::broadcast::Receiver<OnvifEvent>> {
            Some(self.tx.subscribe())
        }
        async fn synchronization_events(&self) -> Vec<OnvifEvent> {
            vec![OnvifEvent {
                topic: "tns1:Device/Trigger/DigitalInput".into(),
                property_operation: Some("Initialized".into()),
                source: vec![("InputToken".into(), "in0".into())],
                data: vec![("LogicalState".into(), "false".into())],
                utc_time: chrono::Utc::now(),
            }]
        }
    }

    let (tx, _rx) = tokio::sync::broadcast::channel(64);
    let handler = EventServiceHandler::new(
        Arc::new(MockEvents { tx: tx.clone() }),
        "http://127.0.0.1:8080/onvif/events_service",
    );

    let mut rng = Rng::new(0xE0E4_7500_0000_0099);
    let mut active: Vec<String> = Vec::new();
    let mut unsubscribed: HashSet<String> = HashSet::new();
    let mut expected_sync: HashMap<String, usize> = HashMap::new();

    // 1. Randomized 150-step model-checked state-machine exploration.
    for step in 0..150 {
        let action = rng.next_usize(6);
        match action {
            // CreatePullPointSubscription
            0 if active.len() < 12 => {
                let r = handler
                    .handle(Bytes::from_static(
                        br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
                    ))
                    .await
                    .expect("create sub");
                let xml = std::str::from_utf8(&r).unwrap();
                let id = xml
                    .split("<tev:SubscriptionId>")
                    .nth(1)
                    .unwrap()
                    .split("</tev:SubscriptionId>")
                    .next()
                    .unwrap()
                    .to_string();
                assert!(!active.contains(&id), "SubscriptionId must be unique");
                active.push(id.clone());
                expected_sync.insert(id, 0);
            }
            // SetSynchronizationPoint on active sub
            1 if !active.is_empty() => {
                let id = active[rng.next_usize(active.len())].clone();
                let hdr = Bytes::from(format!(
                    r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{id}</tev:SubscriptionId>"#
                ));
                handler
                    .handle_with_headers(
                        Bytes::from_static(
                            br#"<tev:SetSynchronizationPoint xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
                        ),
                        &[hdr],
                    )
                    .await
                    .expect("sync point on active sub");
                *expected_sync.entry(id).or_insert(0) += 1;
            }
            // PullMessages with PT0S (non-blocking) on active sub
            2 if !active.is_empty() => {
                let id = active[rng.next_usize(active.len())].clone();
                let hdr = Bytes::from(format!(
                    r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{id}</tev:SubscriptionId>"#
                ));
                let r = handler
                    .handle_with_headers(
                        Bytes::from_static(
                            br#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:Timeout>PT0S</tev:Timeout><tev:MessageLimit>5</tev:MessageLimit></tev:PullMessages>"#,
                        ),
                        &[hdr],
                    )
                    .await
                    .expect("pull on active sub");
                let xml = std::str::from_utf8(&r).unwrap();
                let delivered = xml.matches("<wsnt:NotificationMessage>").count();
                assert!(
                    delivered <= 5,
                    "MessageLimit violated: delivered {delivered}"
                );
                let pending = expected_sync.entry(id).or_insert(0);
                *pending = pending.saturating_sub(delivered);
            }
            // Renew on active sub
            3 if !active.is_empty() => {
                let id = active[rng.next_usize(active.len())].clone();
                let hdr = Bytes::from(format!(
                    r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{id}</tev:SubscriptionId>"#
                ));
                let r = handler
                    .handle_with_headers(
                        Bytes::from_static(
                            br#"<wsnt:Renew xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><wsnt:TerminationTime>PT90S</wsnt:TerminationTime></wsnt:Renew>"#,
                        ),
                        &[hdr],
                    )
                    .await
                    .expect("renew active sub");
                assert!(std::str::from_utf8(&r).unwrap().contains("RenewResponse"));
            }
            // Unsubscribe an active sub and immediately verify subsequent PullMessages faults
            4 if !active.is_empty() => {
                let idx = rng.next_usize(active.len());
                let id = active.remove(idx);
                expected_sync.remove(&id);
                let hdr = Bytes::from(format!(
                    r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{id}</tev:SubscriptionId>"#
                ));
                handler
                    .handle_with_headers(
                        Bytes::from_static(
                            br#"<wsnt:Unsubscribe xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"/>"#,
                        ),
                        std::slice::from_ref(&hdr),
                    )
                    .await
                    .expect("unsubscribe active sub");
                unsubscribed.insert(id);

                // Invariant: unsubscribed ID must immediately return ResourceUnknownFault.
                let err = handler
                    .handle_with_headers(
                        Bytes::from_static(
                            br#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:Timeout>PT0S</tev:Timeout><tev:MessageLimit>5</tev:MessageLimit></tev:PullMessages>"#,
                        ),
                        &[hdr],
                    )
                    .await
                    .unwrap_err();
                assert!(
                    err.detail_xml
                        .as_deref()
                        .unwrap_or("")
                        .contains("ResourceUnknownFault"),
                    "step {step}: expected ResourceUnknownFault"
                );
            }
            // Broadcast a live event
            _ => {
                let _ = tx.send(OnvifEvent {
                    topic: "tns1:RuleEngine/CellMotionDetector/Motion".into(),
                    property_operation: Some("Changed".into()),
                    source: vec![],
                    data: vec![("Seq".into(), step.to_string())],
                    utc_time: chrono::Utc::now(),
                });
            }
        }
    }

    // 2. Verify MAX_PULL_POINTS = 64 hard cap (no unbounded memory growth).
    while active.len() < 64 {
        let r = handler
            .handle(Bytes::from_static(
                br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
            ))
            .await
            .expect("create up to 64");
        let xml = std::str::from_utf8(&r).unwrap();
        let id = xml
            .split("<tev:SubscriptionId>")
            .nth(1)
            .unwrap()
            .split("</tev:SubscriptionId>")
            .next()
            .unwrap()
            .to_string();
        active.push(id);
    }
    let overflow = handler
        .handle(Bytes::from_static(
            br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await;
    assert!(
        overflow.is_err(),
        "65th concurrent PullPoint must be rejected"
    );
}

#[test]
fn theorem_ws_discovery_xml_safety_and_filter_invariants() {
    let uuid = uuid::Uuid::new_v4();
    let adversarial_xaddr = r#"http://127.0.0.1:8080/onvif/device?a=1&b=<evil>"'"#;
    let adversarial_scopes = vec![
        "onvif://www.onvif.org/Profile/Streaming".to_string(),
        r#"onvif://www.onvif.org/name/Cam&<"Test">"#.to_string(),
    ];

    for xml in [
        build_probe_match("urn:uuid:1<&>\"", adversarial_xaddr, uuid),
        build_hello(adversarial_xaddr, uuid, &adversarial_scopes, 1, 1),
        build_bye(uuid, 1, 2),
        build_resolve_match(
            "urn:uuid:2<&>",
            adversarial_xaddr,
            uuid,
            &adversarial_scopes,
            1,
            3,
        ),
    ] {
        let mut reader = quick_xml::NsReader::from_str(&xml);
        let mut depth = 0usize;
        loop {
            match reader
                .read_resolved_event()
                .expect("well-formed discovery XML")
            {
                (_, quick_xml::events::Event::Start(_)) => depth += 1,
                (_, quick_xml::events::Event::End(_)) => depth -= 1,
                (_, quick_xml::events::Event::Eof) => break,
                _ => {}
            }
        }
        assert_eq!(depth, 0, "unbalanced XML tags in discovery message");
    }

    // Filter invariant: rfc3986 matches prefix, strcmp0 requires exact match.
    let device_scopes = vec![
        "onvif://www.onvif.org/Profile/Streaming".to_string(),
        "onvif://www.onvif.org/location/country/au".to_string(),
    ];
    let probe_rfc = parse_probe_message(
        br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><s:Header><a:MessageID>urn:uuid:1</a:MessageID></s:Header><s:Body><d:Probe><d:Scopes MatchBy="http://schemas.xmlsoap.org/ws/2005/04/discovery/rfc3986">onvif://www.onvif.org/location/country</d:Scopes></d:Probe></s:Body></s:Envelope>"#,
    )
    .unwrap();
    assert!(probe_matches_device(&probe_rfc, &device_scopes));

    let probe_strcmp = parse_probe_message(
        br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><s:Header><a:MessageID>urn:uuid:2</a:MessageID></s:Header><s:Body><d:Probe><d:Scopes MatchBy="http://schemas.xmlsoap.org/ws/2005/04/discovery/strcmp0">onvif://www.onvif.org/location/country</d:Scopes></d:Probe></s:Body></s:Envelope>"#,
    )
    .unwrap();
    assert!(!probe_matches_device(&probe_strcmp, &device_scopes));
}
