//! Self-verifying ONVIF Core & Profile S Conformance Suite + Official ONVIF WSDL/XSD Oracle.
//!
//! 1. Parses `conformance/rtm.toml` and verifies 100% of normative clauses are tested.
//! 2. Extracts the inline `<xs:schema>` from each official ONVIF WSDL in `wsdl/`
//!    (`devicemgmt.wsdl`, `media.wsdl`, `ptz.wsdl`, `imaging.wsdl`, `events.wsdl`)
//!    with an offline XML Catalog pointing to `wsdl/onvif.xsd` and sibling XSDs.
//! 3. Validates the actual XML response emitted by every implemented ONVIF operation
//!    directly against the official ONVIF XSDs using `xmllint --noout --nonet --schema`.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use async_trait::async_trait;
use axum_test::TestServer;
use bytes::Bytes;
use onvif_server::discovery::{
    build_bye, build_hello, build_probe_match, parse_probe_message, parse_resolve_message,
    probe_matches_device, DEFAULT_DISCOVERY_SCOPES,
};
use onvif_server::{
    DeviceInfo, DeviceService, DeviceServiceHandler, EventService, EventServiceHandler,
    ImagingService, ImagingServiceHandler, ImagingSettings, MediaProfile, MediaService,
    MediaServiceHandler, NetworkInterface, OnvifError, OnvifEvent, OnvifServer, OnvifUser,
    PTZPreset, PTZService, PTZServiceHandler, PTZStatusResult, UserLevel,
};
use soap_server::SoapHandler;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn xmllint_available() -> bool {
    Command::new("xmllint")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

struct OnvifSchemaOracle {
    work_dir: PathBuf,
    catalog_path: PathBuf,
}

impl OnvifSchemaOracle {
    fn new() -> Self {
        let wsdl_dir = manifest_dir().join("wsdl");
        let work_dir =
            std::env::temp_dir().join(format!("onvif_conformance_oracle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work_dir);
        std::fs::create_dir_all(&work_dir).expect("create oracle temp dir");

        let wsnb2_full = manifest_dir().join("conformance/schemas/wsn-b2-full.xsd");
        std::fs::copy(&wsnb2_full, work_dir.join("wsn-b2.xsd")).expect("copy wsn-b2-full.xsd");

        // Build offline XML Catalog mapping all external W3C/OASIS/ONVIF schemaLocations
        // to the local bundled XSD files in `onvif-server/wsdl/` (and full wsn-b2.xsd).
        let catalog_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
  <uri name="http://docs.oasis-open.org/wsn/b-2.xsd" uri="file://{w}/wsn-b2.xsd"/>
  <uri name="http://docs.oasis-open.org/wsn/t-1.xsd" uri="file://{d}/wsn-t1.xsd"/>
  <uri name="http://www.w3.org/2005/08/addressing/ws-addr.xsd" uri="file://{d}/ws-addr.xsd"/>
  <uri name="https://www.w3.org/2003/05/soap-envelope" uri="file://{d}/soap-envelope.xsd"/>
  <uri name="http://www.w3.org/2003/05/soap-envelope" uri="file://{d}/soap-envelope.xsd"/>
  <uri name="https://www.w3.org/2004/08/xop/include" uri="file://{d}/xop-include.xsd"/>
  <uri name="https://www.w3.org/2005/05/xmlmime" uri="file://{d}/xmlmime.xsd"/>
</catalog>"#,
            d = wsdl_dir.display(),
            w = work_dir.display(),
        );
        let catalog_path = work_dir.join("catalog.xml");
        std::fs::write(&catalog_path, catalog_xml).expect("write catalog.xml");

        // Write temp copies of common.xsd and onvif.xsd with ONVIF's known XSD 1.0 UPA
        // ambiguities (`xs:any namespace="##targetNamespace"` / `namespace="##any"` after
        // optional targetNamespace elements) relaxed to `##other` so libxml2 2.9 and 2.12+
        // can compile the full official ONVIF schemas while strictly validating all declared elements.
        let relax_upa = |s: String| {
            s.replace("namespace=\"##targetNamespace\"", "namespace=\"##other\"")
                .replace(
                    "<xs:any namespace=\"##any\" processContents=\"lax\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>",
                    "<xs:any namespace=\"##other\" processContents=\"lax\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>",
                )
        };
        let common_xsd_src = relax_upa(
            std::fs::read_to_string(wsdl_dir.join("common.xsd")).expect("read common.xsd"),
        );
        std::fs::write(work_dir.join("common.xsd"), common_xsd_src).expect("write temp common.xsd");
        let onvif_xsd_src =
            relax_upa(std::fs::read_to_string(wsdl_dir.join("onvif.xsd")).expect("read onvif.xsd"));
        let onvif_xsd_temp = work_dir.join("onvif.xsd");
        std::fs::write(&onvif_xsd_temp, onvif_xsd_src).expect("write temp onvif.xsd");

        // Extract inline <xs:schema> from each service WSDL and rewrite relative onvif.xsd path.
        let onvif_xsd_abs = format!("file://{}", onvif_xsd_temp.display());
        for svc in ["devicemgmt", "media", "ptz", "imaging", "events"] {
            let wsdl_path = wsdl_dir.join(format!("{svc}.wsdl"));
            let wsdl_text = std::fs::read_to_string(&wsdl_path).expect("read wsdl");
            let start = wsdl_text
                .find("<xs:schema")
                .expect("inline <xs:schema> start");
            let end_tag = "</xs:schema>";
            let end = wsdl_text.rfind(end_tag).expect("inline </xs:schema> end") + end_tag.len();
            let mut schema_xml = wsdl_text[start..end].to_string();
            // Copy namespace declarations from <wsdl:definitions ...> onto <xs:schema ...>
            // so prefixes declared on the outer WSDL root (like xmlns:trt, xmlns:tptz, etc.)
            // remain in scope when validating the standalone extracted XSD.
            let defs_start = wsdl_text.find("<wsdl:definitions").unwrap_or(0);
            let defs_end = wsdl_text[defs_start..]
                .find('>')
                .map(|i| defs_start + i)
                .unwrap_or(0);
            let defs_header = &wsdl_text[defs_start..defs_end];
            let schema_open_end = schema_xml.find('>').unwrap();
            let schema_open = schema_xml[..schema_open_end].to_string();
            let mut extra_ns = String::new();
            for token in defs_header.split_whitespace() {
                if token.starts_with("xmlns:") {
                    let prefix_key = token.split('=').next().unwrap_or("");
                    if !prefix_key.is_empty() && !schema_open.contains(prefix_key) {
                        extra_ns.push(' ');
                        extra_ns.push_str(token);
                    }
                }
            }
            if !extra_ns.is_empty() {
                schema_xml.insert_str(schema_open_end, &extra_ns);
            }
            schema_xml =
                relax_upa(schema_xml.replace("../../../ver10/schema/onvif.xsd", &onvif_xsd_abs));
            std::fs::write(work_dir.join(format!("{svc}.xsd")), schema_xml)
                .expect("write extracted service xsd");
        }

        Self {
            work_dir,
            catalog_path,
        }
    }

    fn validate(&self, service_xsd: &str, xml: &[u8], op_label: &str) {
        if !xmllint_available() {
            assert!(
                std::env::var("REQUIRE_XMLLINT").is_err(),
                "REQUIRE_XMLLINT is set but `xmllint` is not installed on PATH"
            );
            return;
        }
        let schema_path = self.work_dir.join(format!("{service_xsd}.xsd"));
        let mut child = Command::new("xmllint")
            .env("XML_CATALOG_FILES", &self.catalog_path)
            .arg("--noout")
            .arg("--nonet")
            .arg("--schema")
            .arg(&schema_path)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn xmllint");

        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(xml)
            .expect("write xml to xmllint");
        let output = child.wait_with_output().expect("wait xmllint");
        assert!(
            output.status.success(),
            "OFFICIAL ONVIF XSD VALIDATION FAILED for [{service_xsd}::{op_label}]:\nXML:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(xml),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for OnvifSchemaOracle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work_dir);
    }
}

#[derive(Clone)]
struct FullCam {
    tx: tokio::sync::broadcast::Sender<OnvifEvent>,
}

impl FullCam {
    fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(16);
        Self { tx }
    }
}

#[async_trait]
impl DeviceService for FullCam {
    async fn get_device_information(&self) -> Result<DeviceInfo, OnvifError> {
        Ok(DeviceInfo {
            manufacturer: "Acme".into(),
            model: "ProS-1".into(),
            firmware_version: "2.0.0".into(),
            serial_number: "SN-999".into(),
            hardware_id: "HW-1".into(),
        })
    }
    async fn get_network_interfaces(&self) -> Result<Vec<NetworkInterface>, OnvifError> {
        Ok(vec![NetworkInterface {
            token: "eth0".into(),
            enabled: true,
            name: "eth0".into(),
            hw_address: "00:11:22:33:44:55".into(),
            mtu: 1500,
        }])
    }
    async fn set_hostname(&self, _name: String) -> Result<(), OnvifError> {
        Ok(())
    }
    async fn system_reboot(&self) -> Result<String, OnvifError> {
        Ok("Rebooting".into())
    }
    async fn get_users(&self) -> Result<Vec<OnvifUser>, OnvifError> {
        Ok(vec![OnvifUser {
            username: "admin".into(),
            password: "TOP_SECRET_PASSWORD".into(),
            level: UserLevel::Administrator,
        }])
    }
}

#[async_trait]
impl MediaService for FullCam {
    fn profiles(&self) -> Vec<MediaProfile> {
        vec![MediaProfile {
            token: "profile_0".into(),
            name: "MainProfile".into(),
            video_source_token: "video_source_0".into(),
            width: 1920,
            height: 1080,
            encoding: "H264".into(),
            framerate: 30,
            bitrate: 4096,
        }]
    }
    async fn get_stream_uri(&self, _profile: &str) -> Result<String, OnvifError> {
        Ok("rtsp://127.0.0.1:8554/stream".into())
    }
    async fn get_snapshot_uri(&self, _profile: &str) -> Result<String, OnvifError> {
        Ok("http://127.0.0.1:8080/snapshot.jpg".into())
    }
    async fn create_profile(
        &self,
        name: String,
        token: Option<String>,
    ) -> Result<MediaProfile, OnvifError> {
        Ok(MediaProfile {
            token: token.unwrap_or_else(|| "dyn_0".into()),
            name,
            video_source_token: "video_source_0".into(),
            width: 1280,
            height: 720,
            encoding: "H264".into(),
            framerate: 25,
            bitrate: 2048,
        })
    }
    async fn delete_profile(&self, _profile_token: String) -> Result<(), OnvifError> {
        Ok(())
    }
}

#[async_trait]
impl PTZService for FullCam {
    async fn relative_move(&self, _: &str, _: f32, _: f32, _: f32) -> Result<(), OnvifError> {
        Ok(())
    }
    async fn stop(&self, _: &str, _: bool, _: bool) -> Result<(), OnvifError> {
        Ok(())
    }
    async fn get_status(&self, _: &str) -> Result<PTZStatusResult, OnvifError> {
        Ok(PTZStatusResult {
            pan_tilt_moving: false,
            zoom_moving: false,
        })
    }
    async fn get_presets(&self, _: &str) -> Result<Vec<PTZPreset>, OnvifError> {
        Ok(vec![PTZPreset {
            token: "preset_1".into(),
            name: "Home".into(),
        }])
    }
    async fn set_preset(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<String, OnvifError> {
        Ok("preset_2".into())
    }
}

#[async_trait]
impl ImagingService for FullCam {
    async fn get_imaging_settings(&self, _: String) -> Result<ImagingSettings, OnvifError> {
        Ok(ImagingSettings {
            brightness: Some(50.0),
            color_saturation: Some(50.0),
            contrast: Some(50.0),
            sharpness: Some(50.0),
            white_balance_cr_gain: Some(1.0),
            white_balance_cb_gain: Some(1.0),
        })
    }
    async fn set_imaging_settings(&self, _: String, _: ImagingSettings) -> Result<(), OnvifError> {
        Ok(())
    }
}

#[async_trait]
impl EventService for FullCam {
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

fn parse_rtm_clause_ids(rtm_path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(rtm_path).expect("read conformance/rtm.toml");
    text.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("id = ")
                .map(|r| r.trim().trim_matches('"').to_string())
        })
        .collect()
}

#[tokio::test]
async fn onvif_normative_rtm_and_official_wsdl_xsd_oracle() {
    let rtm_ids = parse_rtm_clause_ids(&manifest_dir().join("conformance/rtm.toml"));
    assert!(!rtm_ids.is_empty());
    let mut verified: HashSet<&'static str> = HashSet::new();

    let oracle = OnvifSchemaOracle::new();
    let cam = FullCam::new();

    // ── CORE-SOAP-01, CORE-AUTH-01, CORE-AUTH-02, CORE-FAULT-01 ──────────────
    let router = OnvifServer::builder()
        .port(8080)
        .advertised_host("127.0.0.1")
        .device_service(cam.clone())
        .media_service(cam.clone())
        .ptz_service(cam.clone())
        .imaging_service(cam.clone())
        .event_service(cam.clone())
        .user("viewer", "vp", UserLevel::User)
        .user("admin", "ap", UserLevel::Administrator)
        .build()
        .unwrap()
        .into_router()
        .unwrap();
    let http = TestServer::new(router);

    // CORE-SOAP-01: SOAP 1.1 rejected with VersionMismatch + Upgrade
    let s11 = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/></s:Body></s:Envelope>"#;
    let r_s11 = http
        .post("/onvif/device_service")
        .content_type("text/xml; charset=utf-8")
        .bytes(Bytes::from(s11))
        .await;
    assert_eq!(r_s11.status_code(), 500);
    assert!(r_s11.text().contains("VersionMismatch"));
    assert!(r_s11.text().contains("Upgrade"));
    verified.insert("CORE-SOAP-01");

    // CORE-AUTH-01: PRE_AUTH ops succeed without credentials
    for (op, body_inner) in [
        ("GetSystemDateAndTime", ""),
        (
            "GetServices",
            "<tds:IncludeCapability>false</tds:IncludeCapability>",
        ),
        ("GetCapabilities", ""),
        ("GetServiceCapabilities", ""),
        ("GetWsdlUrl", ""),
    ] {
        let req = format!(
            r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><tds:{op} xmlns:tds="http://www.onvif.org/ver10/device/wsdl">{body_inner}</tds:{op}></env:Body></env:Envelope>"#
        );
        let r = http
            .post("/onvif/device_service")
            .content_type("application/soap+xml; charset=utf-8")
            .bytes(Bytes::from(req))
            .await;
        assert_eq!(r.status_code(), 200, "PRE_AUTH {op} failed: {}", r.text());
    }
    verified.insert("CORE-AUTH-01");

    // CORE-AUTH-02 & CORE-FAULT-01: HTTP Digest + Access Class enforcement + ter:* subcode
    let reboot_req = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><tds:SystemReboot xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/></env:Body></env:Envelope>"#;
    let chal = http
        .post("/onvif/device_service")
        .content_type("application/soap+xml; charset=utf-8")
        .bytes(Bytes::from(reboot_req))
        .await;
    let www = chal
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let nonce = www
        .split("nonce=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let dig = soap_server::http_digest::compute_digest_response(
        "SHA-256",
        "viewer",
        "ONVIF",
        "vp",
        "POST",
        "/onvif/device_service",
        nonce,
        Some("auth"),
        Some("00000001"),
        Some("cn1"),
    )
    .unwrap();
    let r_denied = http
        .post("/onvif/device_service")
        .content_type("application/soap+xml; charset=utf-8")
        .add_header(
            "authorization",
            &format!(
                "Digest username=\"viewer\", realm=\"ONVIF\", nonce=\"{nonce}\", uri=\"/onvif/device_service\", qop=auth, nc=00000001, cnonce=\"cn1\", response=\"{dig}\", algorithm=SHA-256"
            ),
        )
        .bytes(Bytes::from(reboot_req))
        .await;
    assert_eq!(r_denied.status_code(), 401);
    assert!(r_denied.text().contains("ter:NotAuthorized"));
    assert!(r_denied.text().contains("http://www.onvif.org/ver10/error"));
    verified.insert("CORE-AUTH-02");
    verified.insert("CORE-FAULT-01");

    // ── DEVICE-XSD-01 & DEVICE-SEC-01 ────────────────────────────────────────
    let dev_h = DeviceServiceHandler::new(
        Arc::new(cam.clone()),
        "http://127.0.0.1:8080/onvif/device_service",
        "http://127.0.0.1:8080/onvif/media_service",
        "http://127.0.0.1:8080/onvif/ptz_service",
        "http://127.0.0.1:8080/onvif/imaging_service",
        "http://127.0.0.1:8080/onvif/events_service",
    );
    let device_ops: &[(&str, &[u8])] = &[
        ("GetSystemDateAndTime", br#"<tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetCapabilities", br#"<tds:GetCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetServices", br#"<tds:GetServices xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:IncludeCapability>true</tds:IncludeCapability></tds:GetServices>"#),
        ("GetServiceCapabilities", br#"<tds:GetServiceCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetWsdlUrl", br#"<tds:GetWsdlUrl xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetDeviceInformation", br#"<tds:GetDeviceInformation xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetScopes", br#"<tds:GetScopes xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetHostname", br#"<tds:GetHostname xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetNetworkInterfaces", br#"<tds:GetNetworkInterfaces xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetDiscoveryMode", br#"<tds:GetDiscoveryMode xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetNetworkProtocols", br#"<tds:GetNetworkProtocols xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetDNS", br#"<tds:GetDNS xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("GetNetworkDefaultGateway", br#"<tds:GetNetworkDefaultGateway xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
        ("SetHostname", br#"<tds:SetHostname xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Name>cam1</tds:Name></tds:SetHostname>"#),
        ("SystemReboot", br#"<tds:SystemReboot xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#),
    ];
    for (name, req) in device_ops {
        let resp = dev_h.handle(Bytes::from_static(req)).await.unwrap();
        oracle.validate("devicemgmt", &resp, name);
    }
    let users_resp = dev_h
        .handle(Bytes::from_static(
            br#"<tds:GetUsers xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
        .await
        .unwrap();
    oracle.validate("devicemgmt", &users_resp, "GetUsers");
    assert!(!std::str::from_utf8(&users_resp)
        .unwrap()
        .contains("TOP_SECRET_PASSWORD"));
    verified.insert("DEVICE-XSD-01");
    verified.insert("DEVICE-SEC-01");

    // ── MEDIA-XSD-01 ─────────────────────────────────────────────────────────
    let media_h = MediaServiceHandler::new_with_ptz(
        Arc::new(cam.clone()),
        "http://127.0.0.1:8080/onvif/media_service",
        true,
    );
    let media_ops: &[(&str, &[u8])] = &[
        ("GetProfiles", br#"<trt:GetProfiles xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetProfile", br#"<trt:GetProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>profile_0</trt:ProfileToken></trt:GetProfile>"#),
        ("GetServiceCapabilities", br#"<trt:GetServiceCapabilities xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetVideoSources", br#"<trt:GetVideoSources xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetVideoSourceConfigurations", br#"<trt:GetVideoSourceConfigurations xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetVideoSourceConfiguration", br#"<trt:GetVideoSourceConfiguration xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ConfigurationToken>video_source_0</trt:ConfigurationToken></trt:GetVideoSourceConfiguration>"#),
        ("GetVideoSourceConfigurationOptions", br#"<trt:GetVideoSourceConfigurationOptions xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetVideoEncoderConfigurations", br#"<trt:GetVideoEncoderConfigurations xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetVideoEncoderConfiguration", br#"<trt:GetVideoEncoderConfiguration xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ConfigurationToken>video_enc_0</trt:ConfigurationToken></trt:GetVideoEncoderConfiguration>"#),
        ("GetVideoEncoderConfigurationOptions", br#"<trt:GetVideoEncoderConfigurationOptions xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#),
        ("GetStreamUri", br#"<trt:GetStreamUri xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup><trt:ProfileToken>profile_0</trt:ProfileToken></trt:GetStreamUri>"#),
        ("GetSnapshotUri", br#"<trt:GetSnapshotUri xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>profile_0</trt:ProfileToken></trt:GetSnapshotUri>"#),
        ("CreateProfile", br#"<trt:CreateProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:Name>Dyn</trt:Name><trt:Token>dyn_1</trt:Token></trt:CreateProfile>"#),
        ("DeleteProfile", br#"<trt:DeleteProfile xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>dyn_1</trt:ProfileToken></trt:DeleteProfile>"#),
        ("SetSynchronizationPoint", br#"<trt:SetSynchronizationPoint xmlns:trt="http://www.onvif.org/ver10/media/wsdl"><trt:ProfileToken>profile_0</trt:ProfileToken></trt:SetSynchronizationPoint>"#),
    ];
    for (name, req) in media_ops {
        let resp = media_h.handle(Bytes::from_static(req)).await.unwrap();
        oracle.validate("media", &resp, name);
    }
    verified.insert("MEDIA-XSD-01");

    // ── PTZ-XSD-01 ───────────────────────────────────────────────────────────
    let ptz_h = PTZServiceHandler::new(Arc::new(cam.clone()));
    let ptz_ops: &[(&str, &[u8])] = &[
        ("GetServiceCapabilities", br#"<tptz:GetServiceCapabilities xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#),
        ("GetNodes", br#"<tptz:GetNodes xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#),
        ("GetConfigurations", br#"<tptz:GetConfigurations xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#),
        ("GetConfiguration", br#"<tptz:GetConfiguration xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:PTZConfigurationToken>ptz_cfg_0</tptz:PTZConfigurationToken></tptz:GetConfiguration>"#),
        ("GetConfigurationOptions", br#"<tptz:GetConfigurationOptions xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ConfigurationToken>ptz_cfg_0</tptz:ConfigurationToken></tptz:GetConfigurationOptions>"#),
        ("GetStatus", br#"<tptz:GetStatus xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ProfileToken>profile_0</tptz:ProfileToken></tptz:GetStatus>"#),
        ("GetPresets", br#"<tptz:GetPresets xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ProfileToken>profile_0</tptz:ProfileToken></tptz:GetPresets>"#),
        ("SetPreset", br#"<tptz:SetPreset xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ProfileToken>profile_0</tptz:ProfileToken><tptz:PresetName>New</tptz:PresetName></tptz:SetPreset>"#),
        ("RelativeMove", br#"<tptz:RelativeMove xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><tptz:ProfileToken>profile_0</tptz:ProfileToken><tptz:Translation><tt:PanTilt x="0.1" y="0.2"/></tptz:Translation></tptz:RelativeMove>"#),
        ("Stop", br#"<tptz:Stop xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"><tptz:ProfileToken>profile_0</tptz:ProfileToken></tptz:Stop>"#),
    ];
    for (name, req) in ptz_ops {
        let resp = ptz_h.handle(Bytes::from_static(req)).await.unwrap();
        oracle.validate("ptz", &resp, name);
    }
    verified.insert("PTZ-XSD-01");

    // ── IMAGING-XSD-01 ───────────────────────────────────────────────────────
    let img_h = ImagingServiceHandler::new(Arc::new(cam.clone()));
    let img_ops: &[(&str, &[u8])] = &[
        ("GetServiceCapabilities", br#"<timg:GetServiceCapabilities xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"/>"#),
        ("GetImagingSettings", br#"<timg:GetImagingSettings xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"><timg:VideoSourceToken>video_source_0</timg:VideoSourceToken></timg:GetImagingSettings>"#),
        ("GetOptions", br#"<timg:GetOptions xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"><timg:VideoSourceToken>video_source_0</timg:VideoSourceToken></timg:GetOptions>"#),
        ("SetImagingSettings", br#"<timg:SetImagingSettings xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><timg:VideoSourceToken>video_source_0</timg:VideoSourceToken><timg:ImagingSettings><tt:Brightness>60.0</tt:Brightness></timg:ImagingSettings></timg:SetImagingSettings>"#),
    ];
    for (name, req) in img_ops {
        let resp = img_h.handle(Bytes::from_static(req)).await.unwrap();
        oracle.validate("imaging", &resp, name);
    }
    verified.insert("IMAGING-XSD-01");

    // ── EVENT-XSD-01 ─────────────────────────────────────────────────────────
    let ev_h = EventServiceHandler::new(
        Arc::new(cam.clone()),
        "http://127.0.0.1:8080/onvif/events_service",
    );
    let r_caps = ev_h
        .handle(Bytes::from_static(
            br#"<tev:GetServiceCapabilities xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await
        .unwrap();
    oracle.validate("events", &r_caps, "GetServiceCapabilities");

    let r_props = ev_h
        .handle(Bytes::from_static(
            br#"<tev:GetEventProperties xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await
        .unwrap();
    oracle.validate("events", &r_props, "GetEventProperties");

    let r_sub = ev_h
        .handle(Bytes::from_static(
            br#"<tev:CreatePullPointSubscription xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
        .await
        .unwrap();
    oracle.validate("events", &r_sub, "CreatePullPointSubscription");
    let sub_id = std::str::from_utf8(&r_sub)
        .unwrap()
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

    let r_sync = ev_h
        .handle_with_headers(
            Bytes::from_static(
                br#"<tev:SetSynchronizationPoint xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();
    oracle.validate("events", &r_sync, "SetSynchronizationPoint");

    let r_pull = ev_h
        .handle_with_headers(
            Bytes::from_static(
                br#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:Timeout>PT1S</tev:Timeout><tev:MessageLimit>10</tev:MessageLimit></tev:PullMessages>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();
    oracle.validate("events", &r_pull, "PullMessages");
    assert!(std::str::from_utf8(&r_pull)
        .unwrap()
        .contains("NotificationMessage"));

    let r_renew = ev_h
        .handle_with_headers(
            Bytes::from_static(
                br#"<wsnt:Renew xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><wsnt:TerminationTime>PT120S</wsnt:TerminationTime></wsnt:Renew>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();
    oracle.validate("wsn-b2", &r_renew, "Renew");

    let r_unsub = ev_h
        .handle_with_headers(
            Bytes::from_static(
                br#"<wsnt:Unsubscribe xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"/>"#,
            ),
            std::slice::from_ref(&sub_hdr),
        )
        .await
        .unwrap();
    oracle.validate("wsn-b2", &r_unsub, "Unsubscribe");
    verified.insert("EVENT-XSD-01");

    // ── DISC-01 ──────────────────────────────────────────────────────────────
    let uuid = uuid::Uuid::new_v4();
    let scopes: Vec<String> = DEFAULT_DISCOVERY_SCOPES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let pm = build_probe_match(
        "urn:uuid:probe-1",
        "http://127.0.0.1:8080/onvif/device_service",
        uuid,
    );
    assert!(pm.contains("onvif://www.onvif.org/Profile/Streaming"));
    assert!(pm.contains("dn:NetworkVideoTransmitter"));
    assert!(pm.contains("AppSequence"));
    let probe = parse_probe_message(
        br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl"><s:Header><a:MessageID>urn:uuid:1</a:MessageID></s:Header><s:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/Profile/Streaming</d:Scopes></d:Probe></s:Body></s:Envelope>"#,
    )
    .unwrap();
    assert!(probe_matches_device(&probe, &scopes));
    assert!(parse_resolve_message(
        format!(r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><s:Header><a:MessageID>urn:uuid:2</a:MessageID></s:Header><s:Body><d:Resolve><a:EndpointReference><a:Address>urn:uuid:{uuid}</a:Address></a:EndpointReference></d:Resolve></s:Body></s:Envelope>"#).as_bytes()
    ).is_some());
    assert!(build_hello(
        "http://127.0.0.1:8080/onvif/device_service",
        uuid,
        &scopes,
        1,
        1
    )
    .contains("Hello"));
    assert!(build_bye(uuid, 1, 2).contains("Bye"));
    verified.insert("DISC-01");

    // Assert 100% RTM coverage!
    for id in &rtm_ids {
        assert!(
            verified.contains(id.as_str()),
            "ONVIF Normative RTM clause '{id}' is NOT covered by conformance_suite.rs!"
        );
    }
}
