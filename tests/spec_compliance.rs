//! ONVIF Core, Profile S, and WS-Discovery 1.0 specification compliance regression tests.

use async_trait::async_trait;
use axum::http::StatusCode;
use axum_test::TestServer;
use bytes::Bytes;
use onvif_server::discovery::{
    build_bye, build_hello, build_probe_match, parse_probe_message, parse_resolve_message,
    probe_matches_device, DEFAULT_DISCOVERY_SCOPES,
};
use onvif_server::{
    DeviceInfo, DeviceService, EventService, ImagingService, ImagingSettings, MediaProfile,
    MediaService, OnvifError, OnvifServer, PTZService,
};
use soap_server::SoapHandler;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct TestCam {
    last_relative_move: Arc<Mutex<Option<(f32, f32, f32)>>>,
    last_imaging_set: Arc<Mutex<Option<ImagingSettings>>>,
}

#[async_trait]
impl DeviceService for TestCam {
    async fn get_device_information(&self) -> Result<DeviceInfo, OnvifError> {
        Ok(DeviceInfo {
            manufacturer: "Acme".into(),
            model: "SpecCam".into(),
            firmware_version: "1.0".into(),
            serial_number: "SN1".into(),
            hardware_id: "HW1".into(),
        })
    }
}

#[async_trait]
impl MediaService for TestCam {
    fn profiles(&self) -> Vec<MediaProfile> {
        vec![
            MediaProfile {
                token: "main".into(),
                name: "Main".into(),
                video_source_token: "vs0".into(),
                width: 1920,
                height: 1080,
                encoding: "H264".into(),
                framerate: 30,
                bitrate: 4096,
            },
            MediaProfile {
                token: "sub".into(),
                name: "Sub".into(),
                video_source_token: "vs0".into(),
                width: 640,
                height: 360,
                encoding: "JPEG".into(),
                framerate: 15,
                bitrate: 1024,
            },
        ]
    }
    async fn get_stream_uri(&self, profile: &str) -> Result<String, OnvifError> {
        Ok(format!("rtsp://127.0.0.1:554/{profile}"))
    }
    async fn get_snapshot_uri(&self, profile: &str) -> Result<String, OnvifError> {
        Ok(format!("http://127.0.0.1:8080/{profile}.jpg"))
    }
}

#[async_trait]
impl PTZService for TestCam {
    async fn relative_move(
        &self,
        _profile: &str,
        pan: f32,
        tilt: f32,
        zoom: f32,
    ) -> Result<(), OnvifError> {
        *self.last_relative_move.lock().unwrap() = Some((pan, tilt, zoom));
        Ok(())
    }
    async fn stop(&self, _profile: &str, _pan_tilt: bool, _zoom: bool) -> Result<(), OnvifError> {
        Ok(())
    }
}

#[async_trait]
impl ImagingService for TestCam {
    async fn get_imaging_settings(&self, _tok: String) -> Result<ImagingSettings, OnvifError> {
        Ok(ImagingSettings {
            brightness: Some(50.5),
            color_saturation: Some(40.25),
            contrast: Some(60.0),
            sharpness: Some(70.5),
            white_balance_cr_gain: None,
            white_balance_cb_gain: None,
        })
    }
    async fn set_imaging_settings(
        &self,
        _tok: String,
        settings: ImagingSettings,
    ) -> Result<(), OnvifError> {
        *self.last_imaging_set.lock().unwrap() = Some(settings);
        Ok(())
    }
}

#[async_trait]
impl EventService for TestCam {}

fn soap12(body: &str) -> Vec<u8> {
    format!(
        r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body>{body}</env:Body></env:Envelope>"#
    )
    .into_bytes()
}

#[tokio::test]
async fn soap11_rejected_on_onvif_endpoints_with_version_mismatch() {
    let cam = TestCam::default();
    let router = OnvifServer::builder()
        .advertised_host("192.168.1.50")
        .device_service(cam)
        .build()
        .unwrap()
        .into_router()
        .unwrap();
    let server = TestServer::new(router);

    let soap11 = br#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
    let resp = server
        .post("/onvif/device_service")
        .bytes(axum::body::Bytes::from_static(soap11))
        .content_type("text/xml; charset=utf-8")
        .await;
    resp.assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    let text = resp.text();
    assert!(text.contains("env:VersionMismatch"), "got: {text}");
}

#[tokio::test]
async fn pre_auth_operations_succeed_without_credentials() {
    let cam = TestCam::default();
    let router = OnvifServer::builder()
        .advertised_host("192.168.1.50")
        .device_service(cam.clone())
        .media_service(cam.clone())
        .ptz_service(cam.clone())
        .imaging_service(cam.clone())
        .event_service(cam)
        .auth("admin", "secret")
        .build()
        .unwrap()
        .into_router()
        .unwrap();
    let server = TestServer::new(router);

    for (path, body) in [
        (
            "/onvif/device_service",
            r#"<tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ),
        (
            "/onvif/device_service",
            r#"<tds:GetServices xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:IncludeCapability>true</tds:IncludeCapability></tds:GetServices>"#,
        ),
        (
            "/onvif/device_service",
            r#"<tds:GetCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Category>Media</tds:Category></tds:GetCapabilities>"#,
        ),
        (
            "/onvif/device_service",
            r#"<tds:GetServiceCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ),
        (
            "/onvif/device_service",
            r#"<tds:GetWsdlUrl xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ),
        (
            "/onvif/media_service",
            r#"<trt:GetServiceCapabilities xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ),
        (
            "/onvif/ptz_service",
            r#"<tptz:GetServiceCapabilities xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ),
        (
            "/onvif/imaging_service",
            r#"<timg:GetServiceCapabilities xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"/>"#,
        ),
        (
            "/onvif/events_service",
            r#"<tev:GetServiceCapabilities xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ),
    ] {
        let resp = server
            .post(path)
            .bytes(axum::body::Bytes::from(soap12(body)))
            .content_type("application/soap+xml; charset=utf-8")
            .await;
        resp.assert_status_ok();
    }
}

#[tokio::test]
async fn device_capabilities_filtering_and_posix_tz_and_services_include_capability() {
    let cam = TestCam::default();
    let router = OnvifServer::builder()
        .advertised_host("192.168.1.50")
        .device_service(cam.clone())
        .media_service(cam)
        .build()
        .unwrap()
        .into_router()
        .unwrap();
    let server = TestServer::new(router);

    // GetSystemDateAndTime: POSIX TZ must be UTC0
    let dt = server
        .post("/onvif/device_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    dt.assert_status_ok();
    assert!(dt.text().contains("<tt:TZ>UTC0</tt:TZ>"));

    // GetCapabilities(Media) returns only Media, not Device
    let caps = server
        .post("/onvif/device_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<tds:GetCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Category>Media</tds:Category></tds:GetCapabilities>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    caps.assert_status_ok();
    let caps_xml = caps.text();
    assert!(caps_xml.contains("<tt:Media>"), "got: {caps_xml}");
    assert!(!caps_xml.contains("<tt:Device>"), "got: {caps_xml}");
    assert!(caps_xml.contains("<tt:RTP_RTSP_TCP>true</tt:RTP_RTSP_TCP>"));

    // GetCapabilities(PTZ) when PTZ not registered -> 400 with ter:NoConfig subcode
    let ptz_caps = server
        .post("/onvif/device_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<tds:GetCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Category>PTZ</tds:Category></tds:GetCapabilities>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    ptz_caps.assert_status(StatusCode::BAD_REQUEST);
    let ptz_xml = ptz_caps.text();
    assert!(ptz_xml.contains("ter:NoConfig"), "got: {ptz_xml}");

    // GetServices(IncludeCapability=true) includes <tds:Capabilities>
    let svcs = server
        .post("/onvif/device_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<tds:GetServices xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:IncludeCapability>true</tds:IncludeCapability></tds:GetServices>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    svcs.assert_status_ok();
    assert!(svcs.text().contains("<tds:Capabilities>"));
}

#[tokio::test]
async fn media_profiles_conditional_ptz_and_h264_and_get_profile() {
    let cam = TestCam::default();
    let router = OnvifServer::builder()
        .advertised_host("192.168.1.50")
        .device_service(cam.clone())
        .media_service(cam)
        // Note: NO ptz_service registered!
        .build()
        .unwrap()
        .into_router()
        .unwrap();
    let server = TestServer::new(router);

    let resp = server
        .post("/onvif/media_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<trt:GetProfiles xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    resp.assert_status_ok();
    let xml = resp.text();
    assert!(
        !xml.contains("PTZConfiguration"),
        "PTZ must be omitted when no PTZ service registered: {xml}"
    );
    assert!(
        xml.contains("<tt:H264>"),
        "H264 config must be present: {xml}"
    );
    assert!(
        xml.contains("<tt:UseCount>2</tt:UseCount>"),
        "UseCount must reflect 2 profiles sharing vs0: {xml}"
    );

    // GetProfile(sub)
    let p_resp = server
        .post("/onvif/media_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<trt:GetProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>sub</trt:ProfileToken></trt:GetProfile>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    p_resp.assert_status_ok();
    assert!(p_resp.text().contains("token=\"sub\""));

    // GetProfile(missing) -> 400 with ter:NoProfile
    let miss = server
        .post("/onvif/media_service")
        .bytes(axum::body::Bytes::from(soap12(
            r#"<trt:GetProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>nope</trt:ProfileToken></trt:GetProfile>"#,
        )))
        .content_type("application/soap+xml")
        .await;
    miss.assert_status(StatusCode::BAD_REQUEST);
    assert!(miss.text().contains("ter:NoProfile"));
}

#[tokio::test]
async fn ptz_get_configuration_uses_ptz_configuration_token_and_ignores_speed_in_translation() {
    let cam = TestCam::default();
    let handler = onvif_server::PTZServiceHandler::new(Arc::new(cam.clone()));

    // GetConfiguration with spec-mandated PTZConfigurationToken
    let cfg_req = Bytes::from_static(
        br#"<tptz:GetConfiguration xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:PTZConfigurationToken>ptz_cfg_0</tptz:PTZConfigurationToken></tptz:GetConfiguration>"#,
    );
    let cfg_xml = String::from_utf8(handler.handle(cfg_req).await.unwrap().to_vec()).unwrap();
    assert!(cfg_xml.contains("VelocityGenericSpace"), "got: {cfg_xml}");
    assert!(
        cfg_xml.contains("DefaultRelativePanTiltTranslationSpace"),
        "got: {cfg_xml}"
    );

    // RelativeMove with zoom-only Translation + PanTilt in Speed must NOT move PanTilt!
    let rel_req = Bytes::from_static(
        br#"<tptz:RelativeMove xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
            <tptz:ProfileToken>profile_0</tptz:ProfileToken>
            <tptz:Translation><tt:Zoom x="0.5"/></tptz:Translation>
            <tptz:Speed><tt:PanTilt x="1.0" y="1.0"/></tptz:Speed>
        </tptz:RelativeMove>"#,
    );
    handler.handle(rel_req).await.unwrap();
    assert_eq!(
        *cam.last_relative_move.lock().unwrap(),
        Some((0.0, 0.0, 0.5))
    );
}

#[tokio::test]
async fn imaging_sequence_order_and_float_precision_and_options() {
    let cam = TestCam::default();
    let handler = onvif_server::ImagingServiceHandler::new(Arc::new(cam.clone()));

    let req = Bytes::from_static(
        br#"<timg:GetImagingSettings xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"><timg:VideoSourceToken>vs0</timg:VideoSourceToken></timg:GetImagingSettings>"#,
    );
    let xml = String::from_utf8(handler.handle(req).await.unwrap().to_vec()).unwrap();
    let idx_b = xml.find("tt:Brightness").unwrap();
    let idx_cs = xml.find("tt:ColorSaturation").unwrap();
    let idx_c = xml.find("tt:Contrast").unwrap();
    let idx_s = xml.find("tt:Sharpness").unwrap();
    assert!(
        idx_b < idx_cs && idx_cs < idx_c && idx_c < idx_s,
        "ImagingSettings20 sequence order violated: {xml}"
    );
    assert!(xml.contains("50.5"), "float precision lost: {xml}");
    assert!(xml.contains("40.25"), "float precision lost: {xml}");

    let opts_req = Bytes::from_static(
        br#"<timg:GetOptions xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"><timg:VideoSourceToken>vs0</timg:VideoSourceToken></timg:GetOptions>"#,
    );
    let opts_xml = String::from_utf8(handler.handle(opts_req).await.unwrap().to_vec()).unwrap();
    assert!(opts_xml.contains("GetOptionsResponse"));
}

#[tokio::test]
async fn events_renew_and_wsnt_unsubscribe_and_sync_point() {
    let cam = TestCam::default();
    let handler = onvif_server::EventServiceHandler::new(
        Arc::new(cam),
        "http://192.168.1.50:8080/onvif/events_service",
    );

    let create = handler
        .handle(Bytes::from_static(
            br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await
        .unwrap();
    let create_xml = String::from_utf8(create.to_vec()).unwrap();
    let start = create_xml.find("<tev:SubscriptionId>").unwrap() + "<tev:SubscriptionId>".len();
    let end = create_xml[start..].find('<').unwrap() + start;
    let sub_id = &create_xml[start..end];
    assert!(
        create_xml.contains(&format!("?sub={sub_id}")),
        "wsa5:Address should include ?sub=<id>: {create_xml}"
    );

    let wsa_hdr = Bytes::from(format!(
        r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{sub_id}</tev:SubscriptionId>"#
    ));

    // Renew -> wsnt:RenewResponse
    let renew = handler
        .handle_with_headers(
            Bytes::from_static(
                br#"<wsnt:Renew xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><wsnt:TerminationTime>PT120S</wsnt:TerminationTime></wsnt:Renew>"#,
            ),
            std::slice::from_ref(&wsa_hdr),
        )
        .await
        .unwrap();
    let renew_xml = String::from_utf8(renew.to_vec()).unwrap();
    assert!(renew_xml.contains("wsnt:RenewResponse"), "got: {renew_xml}");

    // SetSynchronizationPoint
    let sync = handler
        .handle_with_headers(
            Bytes::from_static(
                br#"<tev:SetSynchronizationPoint xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
            ),
            std::slice::from_ref(&wsa_hdr),
        )
        .await
        .unwrap();
    assert!(String::from_utf8(sync.to_vec())
        .unwrap()
        .contains("SetSynchronizationPointResponse"));

    // Unsubscribe -> wsnt:UnsubscribeResponse
    let unsub = handler
        .handle_with_headers(
            Bytes::from_static(
                br#"<wsnt:Unsubscribe xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"/>"#,
            ),
            &[wsa_hdr],
        )
        .await
        .unwrap();
    assert!(String::from_utf8(unsub.to_vec())
        .unwrap()
        .contains("wsnt:UnsubscribeResponse"));
}

#[test]
fn discovery_probe_filtering_and_profile_s_scope_and_app_sequence() {
    let dev_uuid = uuid::Uuid::new_v4();
    let scopes: Vec<String> = DEFAULT_DISCOVERY_SCOPES
        .iter()
        .map(|s| s.to_string())
        .collect();

    // ProbeMatches includes Profile/Streaming, Network_Video_Transmitter, and AppSequence
    let pm = build_probe_match(
        "urn:uuid:req-1",
        "http://10.0.0.5:8080/onvif/device_service",
        dev_uuid,
    );
    assert!(pm.contains("onvif://www.onvif.org/Profile/Streaming"));
    assert!(pm.contains("onvif://www.onvif.org/type/Network_Video_Transmitter"));
    assert!(pm.contains("<d:AppSequence"));

    // Non-ONVIF printer probe must NOT match
    let printer_probe = br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:wsdp="http://schemas.xmlsoap.org/ws/2006/02/devprof"><s:Header><a:MessageID>urn:uuid:1</a:MessageID></s:Header><s:Body><d:Probe><d:Types>wsdp:Device</d:Types></d:Probe></s:Body></s:Envelope>"#;
    let parsed = parse_probe_message(printer_probe).expect("valid probe");
    assert!(!probe_matches_device(&parsed, &scopes));

    // ONVIF NetworkVideoTransmitter probe with matching RFC 3986 prefix scope MUST match
    let onvif_probe = br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl"><s:Header><a:MessageID xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing">urn:uuid:2</a:MessageID></s:Header><s:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/Profile</d:Scopes></d:Probe></s:Body></s:Envelope>"#;
    let parsed2 = parse_probe_message(onvif_probe).expect("valid probe");
    assert_eq!(parsed2.message_id.as_deref(), Some("urn:uuid:2"));
    assert!(probe_matches_device(&parsed2, &scopes));

    // Hello / Bye / Resolve builders & parser
    let hello = build_hello(
        "http://10.0.0.5:8080/onvif/device_service",
        dev_uuid,
        &scopes,
        42,
        1,
    );
    assert!(hello.contains("<d:Hello>") && hello.contains("Profile/Streaming"));
    let bye = build_bye(dev_uuid, 42, 2);
    assert!(bye.contains("<d:Bye>") && bye.contains(&dev_uuid.to_string()));

    let resolve_xml = format!(
        r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><s:Header><a:MessageID>urn:uuid:res-1</a:MessageID></s:Header><s:Body><d:Resolve><a:EndpointReference><a:Address>urn:uuid:{dev_uuid}</a:Address></a:EndpointReference></d:Resolve></s:Body></s:Envelope>"#
    );
    let parsed_res = parse_resolve_message(resolve_xml.as_bytes()).expect("valid resolve");
    assert_eq!(parsed_res.endpoint_address, format!("urn:uuid:{dev_uuid}"));
}

#[tokio::test]
async fn http_digest_and_onvif_access_classes_enforced() {
    use onvif_server::UserLevel;

    let cam = TestCam::default();
    let router = OnvifServer::builder()
        .port(8080)
        .advertised_host("127.0.0.1")
        .device_service(cam.clone())
        .ptz_service(cam)
        .user("viewer", "viewpw", UserLevel::User)
        .user("op", "oppw", UserLevel::Operator)
        .build()
        .unwrap()
        .into_router()
        .unwrap();

    let server = TestServer::new(router);

    // 1. Unauthenticated GetDeviceInformation returns WWW-Authenticate: Digest realm="ONVIF"
    let info_req = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">
        <env:Body><tds:GetDeviceInformation xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/></env:Body>
    </env:Envelope>"#;
    let res1 = server
        .post("/onvif/device_service")
        .content_type("application/soap+xml; charset=utf-8")
        .bytes(Bytes::from(info_req))
        .await;
    assert_eq!(res1.status_code(), 400);
    let www_auth = res1
        .headers()
        .get("www-authenticate")
        .expect("WWW-Authenticate header present")
        .to_str()
        .unwrap()
        .to_string();
    let dev_nonce = www_auth
        .split("nonce=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();

    // 2. User-level account succeeds on READ_SYSTEM GetDeviceInformation via HTTP Digest
    let digest_info = soap_server::http_digest::compute_digest_response(
        "SHA-256",
        "viewer",
        "ONVIF",
        "viewpw",
        "POST",
        "/onvif/device_service",
        dev_nonce,
        Some("auth"),
        Some("00000001"),
        Some("cnonce1"),
    )
    .unwrap();
    let res2 = server
        .post("/onvif/device_service")
        .content_type("application/soap+xml; charset=utf-8")
        .add_header(
            "authorization",
            &format!(
                "Digest username=\"viewer\", realm=\"ONVIF\", nonce=\"{dev_nonce}\", uri=\"/onvif/device_service\", qop=auth, nc=00000001, cnonce=\"cnonce1\", response=\"{digest_info}\", algorithm=SHA-256"
            ),
        )
        .bytes(Bytes::from(info_req))
        .await;
    assert_eq!(res2.status_code(), 200, "{}", res2.text());

    // 3. Get PTZ service nonce
    let stop_req = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">
        <env:Body><tptz:Stop xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ProfileToken>profile_0</tptz:ProfileToken></tptz:Stop></env:Body>
    </env:Envelope>"#;
    let ptz_challenge = server
        .post("/onvif/ptz_service")
        .content_type("application/soap+xml; charset=utf-8")
        .bytes(Bytes::from(stop_req))
        .await;
    let ptz_www = ptz_challenge
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let ptz_nonce = ptz_www
        .split("nonce=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();

    // 4. User-level account rejected with ter:NotAuthorized on ACTUATE PTZ Stop
    let digest_viewer_stop = soap_server::http_digest::compute_digest_response(
        "MD5",
        "viewer",
        "ONVIF",
        "viewpw",
        "POST",
        "/onvif/ptz_service",
        ptz_nonce,
        Some("auth"),
        Some("00000001"),
        Some("cnonce2"),
    )
    .unwrap();
    let res_denied = server
        .post("/onvif/ptz_service")
        .content_type("application/soap+xml; charset=utf-8")
        .add_header(
            "authorization",
            &format!(
                "Digest username=\"viewer\", realm=\"ONVIF\", nonce=\"{ptz_nonce}\", uri=\"/onvif/ptz_service\", qop=auth, nc=00000001, cnonce=\"cnonce2\", response=\"{digest_viewer_stop}\", algorithm=MD5"
            ),
        )
        .bytes(Bytes::from(stop_req))
        .await;
    assert_eq!(res_denied.status_code(), 401);
    assert!(
        res_denied.text().contains("NotAuthorized"),
        "expected ter:NotAuthorized, got: {}",
        res_denied.text()
    );

    // 5. Operator-level account succeeds on ACTUATE PTZ Stop
    let digest_op_stop = soap_server::http_digest::compute_digest_response(
        "MD5",
        "op",
        "ONVIF",
        "oppw",
        "POST",
        "/onvif/ptz_service",
        ptz_nonce,
        Some("auth"),
        Some("00000002"),
        Some("cnonce3"),
    )
    .unwrap();
    let res_ok = server
        .post("/onvif/ptz_service")
        .content_type("application/soap+xml; charset=utf-8")
        .add_header(
            "authorization",
            &format!(
                "Digest username=\"op\", realm=\"ONVIF\", nonce=\"{ptz_nonce}\", uri=\"/onvif/ptz_service\", qop=auth, nc=00000002, cnonce=\"cnonce3\", response=\"{digest_op_stop}\", algorithm=MD5"
            ),
        )
        .bytes(Bytes::from(stop_req))
        .await;
    assert_eq!(res_ok.status_code(), 200, "{}", res_ok.text());
}

#[tokio::test]
async fn device_mutating_profile_s_operations() {
    use onvif_server::OnvifUser;

    #[derive(Clone, Default)]
    struct MutableDevice {
        hostname: Arc<Mutex<String>>,
        scopes: Arc<Mutex<Vec<String>>>,
        users: Arc<Mutex<Vec<OnvifUser>>>,
    }

    #[async_trait]
    impl DeviceService for MutableDevice {
        async fn set_hostname(&self, name: String) -> Result<(), OnvifError> {
            *self.hostname.lock().unwrap() = name;
            Ok(())
        }
        async fn set_scopes(&self, scopes: Vec<String>) -> Result<(), OnvifError> {
            *self.scopes.lock().unwrap() = scopes;
            Ok(())
        }
        async fn add_scopes(&self, scopes: Vec<String>) -> Result<(), OnvifError> {
            self.scopes.lock().unwrap().extend(scopes);
            Ok(())
        }
        async fn remove_scopes(&self, scopes: Vec<String>) -> Result<Vec<String>, OnvifError> {
            let mut cur = self.scopes.lock().unwrap();
            let mut removed = Vec::new();
            for s in scopes {
                if let Some(pos) = cur.iter().position(|x| x == &s) {
                    removed.push(cur.remove(pos));
                }
            }
            Ok(removed)
        }
        async fn set_discovery_mode(&self, _discoverable: bool) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn set_system_date_and_time(
            &self,
            _dt_type: String,
            _dst: bool,
            _tz: Option<String>,
            _utc: Option<chrono::DateTime<chrono::Utc>>,
        ) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn system_reboot(&self) -> Result<String, OnvifError> {
            Ok("Rebooting in 5 seconds".into())
        }
        async fn get_users(&self) -> Result<Vec<OnvifUser>, OnvifError> {
            Ok(self.users.lock().unwrap().clone())
        }
        async fn create_users(&self, users: Vec<OnvifUser>) -> Result<(), OnvifError> {
            self.users.lock().unwrap().extend(users);
            Ok(())
        }
        async fn set_user(&self, users: Vec<OnvifUser>) -> Result<(), OnvifError> {
            let mut cur = self.users.lock().unwrap();
            for u in users {
                if let Some(slot) = cur.iter_mut().find(|x| x.username == u.username) {
                    *slot = u;
                }
            }
            Ok(())
        }
        async fn delete_users(&self, usernames: Vec<String>) -> Result<(), OnvifError> {
            self.users
                .lock()
                .unwrap()
                .retain(|u| !usernames.contains(&u.username));
            Ok(())
        }
    }

    let dev = MutableDevice::default();
    let handler = onvif_server::DeviceServiceHandler::new(
        Arc::new(dev.clone()),
        "http://127.0.0.1:8080/onvif/device_service",
        "",
        "",
        "",
        "",
    );

    // SetHostname
    let r = handler
        .handle(Bytes::from_static(
            br#"<tds:SetHostname xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Name>cam-01</tds:Name></tds:SetHostname>"#,
        ))
        .await
        .unwrap();
    assert!(std::str::from_utf8(&r)
        .unwrap()
        .contains("SetHostnameResponse"));
    assert_eq!(*dev.hostname.lock().unwrap(), "cam-01");

    // SetScopes / AddScopes / RemoveScopes
    handler
        .handle(Bytes::from_static(
            br#"<tds:SetScopes xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Scopes>onvif://www.onvif.org/name/Cam1</tds:Scopes></tds:SetScopes>"#,
        ))
        .await
        .unwrap();
    handler
        .handle(Bytes::from_static(
            br#"<tds:AddScopes xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:ScopeItem>onvif://www.onvif.org/location/Lab</tds:ScopeItem></tds:AddScopes>"#,
        ))
        .await
        .unwrap();
    let rem = handler
        .handle(Bytes::from_static(
            br#"<tds:RemoveScopes xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:ScopeItem>onvif://www.onvif.org/location/Lab</tds:ScopeItem></tds:RemoveScopes>"#,
        ))
        .await
        .unwrap();
    assert!(std::str::from_utf8(&rem)
        .unwrap()
        .contains("onvif://www.onvif.org/location/Lab"));

    // CreateUsers / GetUsers (never leaks Password) / SetUser / DeleteUsers
    handler
        .handle(Bytes::from_static(
            br#"<tds:CreateUsers xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
                <tds:User><tt:Username>alice</tt:Username><tt:Password>supersecret</tt:Password><tt:UserLevel>Operator</tt:UserLevel></tds:User>
            </tds:CreateUsers>"#,
        ))
        .await
        .unwrap();
    let gu = handler
        .handle(Bytes::from_static(
            br#"<tds:GetUsers xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
        .await
        .unwrap();
    let gu_str = std::str::from_utf8(&gu).unwrap();
    assert!(
        gu_str.contains("<tt:Username>alice</tt:Username>"),
        "{gu_str}"
    );
    assert!(
        gu_str.contains("<tt:UserLevel>Operator</tt:UserLevel>"),
        "{gu_str}"
    );
    assert!(
        !gu_str.contains("supersecret"),
        "GetUsers must not leak passwords"
    );

    handler
        .handle(Bytes::from_static(
            br#"<tds:DeleteUsers xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Username>alice</tds:Username></tds:DeleteUsers>"#,
        ))
        .await
        .unwrap();
    assert!(dev.users.lock().unwrap().is_empty());

    // SystemReboot
    let reb = handler
        .handle(Bytes::from_static(
            br#"<tds:SystemReboot xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
        .await
        .unwrap();
    assert!(std::str::from_utf8(&reb)
        .unwrap()
        .contains("Rebooting in 5 seconds"));
}

#[tokio::test]
async fn media_mutating_profile_s_operations() {
    use onvif_server::{VideoEncoderConfiguration, VideoSourceConfiguration};

    #[derive(Clone, Default)]
    struct MutableMedia {
        last_encoder: Arc<Mutex<Option<(VideoEncoderConfiguration, bool)>>>,
        last_source: Arc<Mutex<Option<(VideoSourceConfiguration, bool)>>>,
        deleted_profile: Arc<Mutex<Option<String>>>,
    }

    #[async_trait]
    impl MediaService for MutableMedia {
        async fn create_profile(
            &self,
            name: String,
            token: Option<String>,
        ) -> Result<MediaProfile, OnvifError> {
            Ok(MediaProfile {
                token: token.unwrap_or_else(|| "dyn_1".into()),
                name,
                video_source_token: "vs0".into(),
                width: 1280,
                height: 720,
                encoding: "H264".into(),
                framerate: 25,
                bitrate: 2048,
            })
        }
        async fn delete_profile(&self, profile_token: String) -> Result<(), OnvifError> {
            *self.deleted_profile.lock().unwrap() = Some(profile_token);
            Ok(())
        }
        async fn add_video_source_configuration(
            &self,
            _profile_token: String,
            _config_token: String,
        ) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn remove_video_source_configuration(
            &self,
            _profile_token: String,
        ) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn add_video_encoder_configuration(
            &self,
            _profile_token: String,
            _config_token: String,
        ) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn remove_video_encoder_configuration(
            &self,
            _profile_token: String,
        ) -> Result<(), OnvifError> {
            Ok(())
        }
        async fn set_video_encoder_configuration(
            &self,
            config: VideoEncoderConfiguration,
            force_persistence: bool,
        ) -> Result<(), OnvifError> {
            *self.last_encoder.lock().unwrap() = Some((config, force_persistence));
            Ok(())
        }
        async fn set_video_source_configuration(
            &self,
            config: VideoSourceConfiguration,
            force_persistence: bool,
        ) -> Result<(), OnvifError> {
            *self.last_source.lock().unwrap() = Some((config, force_persistence));
            Ok(())
        }
    }

    let media = MutableMedia::default();
    let handler = onvif_server::MediaServiceHandler::new_with_ptz(
        Arc::new(media.clone()),
        "http://127.0.0.1:8080/onvif/media_service",
        false,
    );

    let created = handler
        .handle(Bytes::from_static(
            br#"<trt:CreateProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:Name>Recording</trt:Name><trt:Token>rec_1</trt:Token></trt:CreateProfile>"#,
        ))
        .await
        .unwrap();
    let created_s = std::str::from_utf8(&created).unwrap();
    assert!(created_s.contains(r#"token="rec_1""#), "{created_s}");
    assert!(
        created_s.contains("<tt:Name>Recording</tt:Name>"),
        "{created_s}"
    );

    handler
        .handle(Bytes::from_static(
            br#"<trt:AddVideoSourceConfiguration xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>rec_1</trt:ProfileToken><trt:ConfigurationToken>vsc_0</trt:ConfigurationToken></trt:AddVideoSourceConfiguration>"#,
        ))
        .await
        .unwrap();

    handler
        .handle(Bytes::from_static(
            br#"<trt:SetVideoEncoderConfiguration xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
                <trt:Configuration token="vec_0">
                    <tt:Name>Enc0</tt:Name>
                    <tt:UseCount>1</tt:UseCount>
                    <tt:Encoding>H264</tt:Encoding>
                    <tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution>
                    <tt:Quality>5</tt:Quality>
                    <tt:RateControl><tt:FrameRateLimit>25</tt:FrameRateLimit><tt:EncodingInterval>1</tt:EncodingInterval><tt:BitrateLimit>2048</tt:BitrateLimit></tt:RateControl>
                </trt:Configuration>
                <trt:ForcePersistence>true</trt:ForcePersistence>
            </trt:SetVideoEncoderConfiguration>"#,
        ))
        .await
        .unwrap();
    let (enc, persist) = media.last_encoder.lock().unwrap().clone().unwrap();
    assert_eq!(enc.token, "vec_0");
    assert_eq!(enc.width, 1280);
    assert_eq!(enc.bitrate, 2048);
    assert!(persist);

    handler
        .handle(Bytes::from_static(
            br#"<trt:SetVideoSourceConfiguration xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
                <trt:Configuration token="vsc_0">
                    <tt:Name>Src0</tt:Name>
                    <tt:UseCount>1</tt:UseCount>
                    <tt:SourceToken>vs0</tt:SourceToken>
                    <tt:Bounds x="0" y="0" width="1920" height="1080"/>
                </trt:Configuration>
                <trt:ForcePersistence>false</trt:ForcePersistence>
            </trt:SetVideoSourceConfiguration>"#,
        ))
        .await
        .unwrap();
    let (src, persist_s) = media.last_source.lock().unwrap().clone().unwrap();
    assert_eq!(src.token, "vsc_0");
    assert_eq!(src.bounds_width, 1920);
    assert!(!persist_s);

    handler
        .handle(Bytes::from_static(
            br#"<trt:DeleteProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>rec_1</trt:ProfileToken></trt:DeleteProfile>"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        media.deleted_profile.lock().unwrap().as_deref(),
        Some("rec_1")
    );
}

#[tokio::test]
async fn events_long_polling_and_synchronization_point_deliver_notifications() {
    use onvif_server::OnvifEvent;

    struct LiveEvents {
        tx: tokio::sync::broadcast::Sender<OnvifEvent>,
    }

    #[async_trait]
    impl EventService for LiveEvents {
        async fn get_event_properties(&self) -> Result<(), OnvifError> {
            Ok(())
        }
        fn subscribe(&self) -> Option<tokio::sync::broadcast::Receiver<OnvifEvent>> {
            Some(self.tx.subscribe())
        }
        async fn synchronization_events(&self) -> Vec<OnvifEvent> {
            vec![OnvifEvent {
                topic: "tns1:RuleEngine/CellMotionDetector/Motion".into(),
                property_operation: Some("Initialized".into()),
                source: vec![("VideoSourceConfigurationToken".into(), "vsc_0".into())],
                data: vec![("IsMotion".into(), "false".into())],
                utc_time: chrono::Utc::now(),
            }]
        }
    }

    let (tx, _rx) = tokio::sync::broadcast::channel(16);
    let handler = Arc::new(onvif_server::EventServiceHandler::new(
        Arc::new(LiveEvents { tx: tx.clone() }),
        "http://127.0.0.1:8080/onvif/events_service",
    ));

    // 1. CreatePullPointSubscription
    let sub_resp = handler
        .handle(Bytes::from_static(
            br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await
        .unwrap();
    let sub_xml = std::str::from_utf8(&sub_resp).unwrap();
    let sub_id = sub_xml
        .split("<tev:SubscriptionId>")
        .nth(1)
        .unwrap()
        .split("</tev:SubscriptionId>")
        .next()
        .unwrap()
        .to_string();
    let sub_hdr = Bytes::from(format!(
        r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">{sub_id}</tev:SubscriptionId>"#
    ));

    // 2. SetSynchronizationPoint enqueues Initialized event, delivered immediately by PullMessages
    handler
        .handle_with_headers(
            Bytes::from_static(
                br#"<tev:SetSynchronizationPoint xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();

    let pull1 = handler
        .handle_with_headers(
            Bytes::from_static(
                br#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:Timeout>PT1S</tev:Timeout><tev:MessageLimit>10</tev:MessageLimit></tev:PullMessages>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();
    let pull1_xml = std::str::from_utf8(&pull1).unwrap();
    assert!(
        pull1_xml.contains("<wsnt:NotificationMessage>"),
        "{pull1_xml}"
    );
    assert!(
        pull1_xml.contains(r#"PropertyOperation="Initialized""#),
        "{pull1_xml}"
    );
    assert!(
        pull1_xml.contains(r#"Name="IsMotion" Value="false""#),
        "{pull1_xml}"
    );

    // 3. Long-poll PullMessages wakes up immediately when a live event is published
    let h_clone = Arc::clone(&handler);
    let hdr_clone = sub_hdr.clone();
    let pull_task = tokio::spawn(async move {
        h_clone
            .handle_with_headers(
                Bytes::from_static(
                    br#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:Timeout>PT5S</tev:Timeout><tev:MessageLimit>10</tev:MessageLimit></tev:PullMessages>"#,
                ),
                &[hdr_clone],
            )
            .await
            .unwrap()
    });

    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let _ = tx.send(OnvifEvent {
        topic: "tns1:RuleEngine/CellMotionDetector/Motion".into(),
        property_operation: Some("Changed".into()),
        source: vec![("VideoSourceConfigurationToken".into(), "vsc_0".into())],
        data: vec![("IsMotion".into(), "true".into())],
        utc_time: chrono::Utc::now(),
    });

    let pull2 = pull_task.await.unwrap();
    let pull2_xml = std::str::from_utf8(&pull2).unwrap();
    assert!(
        pull2_xml.contains(r#"PropertyOperation="Changed""#),
        "{pull2_xml}"
    );
    assert!(
        pull2_xml.contains(r#"Name="IsMotion" Value="true""#),
        "{pull2_xml}"
    );
}
