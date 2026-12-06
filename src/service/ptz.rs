use async_trait::async_trait;
use bytes::Bytes;
use chrono::{SecondsFormat, Utc};
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::{escape_attr, escape_text, SoapFault, SoapHandler};
use std::sync::Arc;

use crate::constants::{
    POSITION_GENERIC_SPACE, PTZ_CONFIG_TOKEN, PTZ_NODE_TOKEN, SPEED_GENERIC_SPACE,
    TRANSLATION_GENERIC_SPACE, TRANSLATION_SPACE_FOV, VELOCITY_GENERIC_SPACE,
    ZOOM_POSITION_GENERIC_SPACE, ZOOM_SPEED_GENERIC_SPACE, ZOOM_TRANSLATION_GENERIC_SPACE,
    ZOOM_VELOCITY_GENERIC_SPACE,
};
use crate::error::OnvifError;
use crate::generated::{PTZPreset, PTZStatusResult};
use crate::service::xml_util::extract_text_ns;
use crate::traits::PTZService;

/// ONVIF namespaces accepted for PTZ request elements. Both the ver20 (current)
/// and ver10 (legacy) PTZ WSDL namespaces are accepted, since real clients use
/// either; the common schema namespace covers shared element types.
const ONVIF_PTZ_NS_V20: &[u8] = b"http://www.onvif.org/ver20/ptz/wsdl";
const ONVIF_PTZ_NS_V10: &[u8] = b"http://www.onvif.org/ver10/ptz/wsdl";
const ONVIF_SCHEMA_NS: &[u8] = b"http://www.onvif.org/ver10/schema";

const SUPPORTED_PAN_TILT_SPACES: &[&str] = &[
    TRANSLATION_SPACE_FOV,
    TRANSLATION_GENERIC_SPACE,
    VELOCITY_GENERIC_SPACE,
    POSITION_GENERIC_SPACE,
    SPEED_GENERIC_SPACE,
];

const SUPPORTED_ZOOM_SPACES: &[&str] = &[
    ZOOM_TRANSLATION_GENERIC_SPACE,
    ZOOM_VELOCITY_GENERIC_SPACE,
    ZOOM_POSITION_GENERIC_SPACE,
    ZOOM_SPEED_GENERIC_SPACE,
];

/// Parse a finite PTZ coordinate attribute value as `f32`.
fn parse_ptz_coord(val: Option<String>, field: &str) -> Result<f32, SoapFault> {
    match val {
        None => Ok(0.0),
        Some(s) => {
            let v = s.parse::<f32>().map_err(|_| {
                OnvifError::InvalidArgument(format!("malformed PTZ coordinate: {field}=\"{s}\""))
                    .into_soap_fault()
            })?;
            if !v.is_finite() {
                return Err(OnvifError::InvalidArgument(format!(
                    "non-finite PTZ coordinate: {field}=\"{s}\""
                ))
                .into_soap_fault());
            }
            Ok(v)
        }
    }
}

pub struct PTZServiceHandler {
    pub(crate) svc: Arc<dyn PTZService>,
}

impl PTZServiceHandler {
    pub fn new(svc: Arc<dyn PTZService>) -> Self {
        Self { svc }
    }
}

#[async_trait]
impl SoapHandler for PTZServiceHandler {
    async fn handle(&self, body: Bytes) -> Result<Bytes, SoapFault> {
        let op = extract_local_name(&body)?;
        match op.as_str() {
            "GetNodes" => self.handle_get_nodes().await,
            "GetNode" => self.handle_get_node(&body).await,
            "GetConfigurations" => self.handle_get_configurations().await,
            "GetConfiguration" => self.handle_get_configuration(&body).await,
            "GetConfigurationOptions" => self.handle_get_configuration_options(&body).await,
            "GetServiceCapabilities" => self.handle_get_service_capabilities().await,
            "RelativeMove" => self.handle_relative_move(&body).await,
            "AbsoluteMove" => self.handle_absolute_move(&body).await,
            "ContinuousMove" => self.handle_continuous_move(&body).await,
            "Stop" => self.handle_stop(&body).await,
            "GetStatus" => self.handle_get_status(&body).await,
            "GetPresets" => self.handle_get_presets(&body).await,
            "GotoPreset" => self.handle_goto_preset(&body).await,
            "SetPreset" => self.handle_set_preset(&body).await,
            "RemovePreset" => self.handle_remove_preset(&body).await,
            _ => Err(OnvifError::ActionNotSupported.into_soap_fault()),
        }
    }
}

fn extract_local_name(body: &Bytes) -> Result<String, SoapFault> {
    let mut reader = NsReader::from_reader(body.as_ref());
    reader.config_mut().trim_text(true);
    loop {
        match reader
            .read_resolved_event()
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
        {
            (_, Event::Start(e)) | (_, Event::Empty(e)) => {
                let local = std::str::from_utf8(e.local_name().as_ref())
                    .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
                    .to_string();
                return Ok(local);
            }
            (_, Event::Eof) => {
                return Err(OnvifError::InvalidArgs("Empty body".to_string()).into_soap_fault())
            }
            _ => {}
        }
    }
}

fn extract_text_element(body: &Bytes, element_name: &str) -> Result<String, SoapFault> {
    extract_text_ns(
        body,
        element_name,
        &[ONVIF_PTZ_NS_V20, ONVIF_PTZ_NS_V10, ONVIF_SCHEMA_NS],
    )
}

/// Extract `(pan, tilt, zoom)` from a specific parent wrapper element (`Translation`, `Position`,
/// or `Velocity`) so sibling `<Speed>` elements are never confused with the movement vector.
/// Also validates any `@space` URI attributes on `PanTilt`/`Zoom`.
fn extract_ptz_vector(body: &Bytes, parent_name: &str) -> Result<(f32, f32, f32), SoapFault> {
    let mut reader = NsReader::from_reader(body.as_ref());
    let mut in_parent = false;
    let mut parent_depth: usize = 0;

    let mut pan_x: Option<String> = None;
    let mut pan_y: Option<String> = None;
    let mut zoom_x: Option<String> = None;

    loop {
        match reader
            .read_resolved_event()
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
        {
            (_, Event::Start(e)) => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref())
                    .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
                if !in_parent {
                    if local == parent_name {
                        in_parent = true;
                        parent_depth = 1;
                    }
                } else {
                    parent_depth += 1;
                    if parent_depth == 2 {
                        inspect_vector_element(&e, local, &mut pan_x, &mut pan_y, &mut zoom_x)?;
                    }
                }
            }
            (_, Event::Empty(e)) => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref())
                    .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
                if in_parent && parent_depth == 1 {
                    inspect_vector_element(&e, local, &mut pan_x, &mut pan_y, &mut zoom_x)?;
                }
            }
            (_, Event::End(_)) if in_parent => {
                parent_depth -= 1;
                if parent_depth == 0 {
                    break;
                }
            }
            (_, Event::Eof) => break,
            _ => {}
        }
    }

    let pan = parse_ptz_coord(pan_x, "PanTilt.x")?;
    let tilt = parse_ptz_coord(pan_y, "PanTilt.y")?;
    let zoom = parse_ptz_coord(zoom_x, "Zoom.x")?;
    Ok((pan, tilt, zoom))
}

fn inspect_vector_element(
    e: &quick_xml::events::BytesStart<'_>,
    local: &str,
    pan_x: &mut Option<String>,
    pan_y: &mut Option<String>,
    zoom_x: &mut Option<String>,
) -> Result<(), SoapFault> {
    if local != "PanTilt" && local != "Zoom" {
        return Ok(());
    }
    for attr in e.attributes() {
        let attr = attr.map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
        let key_bytes = attr.key.local_name();
        let key = std::str::from_utf8(key_bytes.as_ref())
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
        let val = attr
            .unescape_value()
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
            .into_owned();
        if local == "PanTilt" {
            match key {
                "x" => *pan_x = Some(val),
                "y" => *pan_y = Some(val),
                "space" if !SUPPORTED_PAN_TILT_SPACES.contains(&val.as_str()) => {
                    return Err(OnvifError::SpaceNotSupported(val).into_soap_fault());
                }
                _ => {}
            }
        } else if local == "Zoom" {
            match key {
                "x" => *zoom_x = Some(val),
                "space" if !SUPPORTED_ZOOM_SPACES.contains(&val.as_str()) => {
                    return Err(OnvifError::SpaceNotSupported(val).into_soap_fault());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Build the `tt:PTZSpaces` XML block in exact `onvif.xsd` sequence order:
/// AbsolutePanTiltPositionSpace, AbsoluteZoomPositionSpace, RelativePanTiltTranslationSpace,
/// RelativeZoomTranslationSpace, ContinuousPanTiltVelocitySpace (mandatory per onvif.xsd:4924),
/// ContinuousZoomVelocitySpace, PanTiltSpeedSpace, ZoomSpeedSpace.
fn ptz_spaces_xml() -> String {
    format!(
        r#"      <tt:AbsolutePanTiltPositionSpace>
        <tt:URI>{abs_pt}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
        <tt:YRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:YRange>
      </tt:AbsolutePanTiltPositionSpace>
      <tt:AbsoluteZoomPositionSpace>
        <tt:URI>{abs_z}</tt:URI>
        <tt:XRange><tt:Min>0</tt:Min><tt:Max>1</tt:Max></tt:XRange>
      </tt:AbsoluteZoomPositionSpace>
      <tt:RelativePanTiltTranslationSpace>
        <tt:URI>{fov_uri}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
        <tt:YRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:YRange>
      </tt:RelativePanTiltTranslationSpace>
      <tt:RelativePanTiltTranslationSpace>
        <tt:URI>{rel_pt}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
        <tt:YRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:YRange>
      </tt:RelativePanTiltTranslationSpace>
      <tt:RelativeZoomTranslationSpace>
        <tt:URI>{rel_z}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
      </tt:RelativeZoomTranslationSpace>
      <tt:ContinuousPanTiltVelocitySpace>
        <tt:URI>{cont_pt}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
        <tt:YRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:YRange>
      </tt:ContinuousPanTiltVelocitySpace>
      <tt:ContinuousZoomVelocitySpace>
        <tt:URI>{cont_z}</tt:URI>
        <tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange>
      </tt:ContinuousZoomVelocitySpace>
      <tt:PanTiltSpeedSpace>
        <tt:URI>{spd_pt}</tt:URI>
        <tt:XRange><tt:Min>0</tt:Min><tt:Max>1</tt:Max></tt:XRange>
      </tt:PanTiltSpeedSpace>
      <tt:ZoomSpeedSpace>
        <tt:URI>{spd_z}</tt:URI>
        <tt:XRange><tt:Min>0</tt:Min><tt:Max>1</tt:Max></tt:XRange>
      </tt:ZoomSpeedSpace>"#,
        abs_pt = POSITION_GENERIC_SPACE,
        abs_z = ZOOM_POSITION_GENERIC_SPACE,
        fov_uri = TRANSLATION_SPACE_FOV,
        rel_pt = TRANSLATION_GENERIC_SPACE,
        rel_z = ZOOM_TRANSLATION_GENERIC_SPACE,
        cont_pt = VELOCITY_GENERIC_SPACE,
        cont_z = ZOOM_VELOCITY_GENERIC_SPACE,
        spd_pt = SPEED_GENERIC_SPACE,
        spd_z = ZOOM_SPEED_GENERIC_SPACE,
    )
}

/// Build `tt:PTZConfiguration` body in exact `onvif.xsd:4570-4654` sequence order.
fn ptz_configuration_xml() -> String {
    format!(
        r#"  <tptz:PTZConfiguration token="{cfg_token}">
    <tt:Name>PTZConfig</tt:Name>
    <tt:UseCount>1</tt:UseCount>
    <tt:NodeToken>{node_token}</tt:NodeToken>
    <tt:DefaultAbsolutePantTiltPositionSpace>{abs_pt}</tt:DefaultAbsolutePantTiltPositionSpace>
    <tt:DefaultAbsoluteZoomPositionSpace>{abs_z}</tt:DefaultAbsoluteZoomPositionSpace>
    <tt:DefaultRelativePanTiltTranslationSpace>{fov_uri}</tt:DefaultRelativePanTiltTranslationSpace>
    <tt:DefaultRelativeZoomTranslationSpace>{rel_z}</tt:DefaultRelativeZoomTranslationSpace>
    <tt:DefaultContinuousPanTiltVelocitySpace>{cont_pt}</tt:DefaultContinuousPanTiltVelocitySpace>
    <tt:DefaultContinuousZoomVelocitySpace>{cont_z}</tt:DefaultContinuousZoomVelocitySpace>
    <tt:DefaultPTZSpeed>
      <tt:PanTilt x="1" y="1" space="{spd_pt}"/>
      <tt:Zoom x="1" space="{spd_z}"/>
    </tt:DefaultPTZSpeed>
    <tt:DefaultPTZTimeout>PT10S</tt:DefaultPTZTimeout>
  </tptz:PTZConfiguration>"#,
        cfg_token = PTZ_CONFIG_TOKEN,
        node_token = PTZ_NODE_TOKEN,
        abs_pt = POSITION_GENERIC_SPACE,
        abs_z = ZOOM_POSITION_GENERIC_SPACE,
        fov_uri = TRANSLATION_SPACE_FOV,
        rel_z = ZOOM_TRANSLATION_GENERIC_SPACE,
        cont_pt = VELOCITY_GENERIC_SPACE,
        cont_z = ZOOM_VELOCITY_GENERIC_SPACE,
        spd_pt = SPEED_GENERIC_SPACE,
        spd_z = ZOOM_SPEED_GENERIC_SPACE,
    )
}

impl PTZServiceHandler {
    // ── Discovery operations ───────────────────────────────────────────────────

    async fn handle_get_nodes(&self) -> Result<Bytes, SoapFault> {
        let spaces = ptz_spaces_xml();
        let xml = format!(
            r#"<tptz:GetNodesResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tptz:PTZNode token="{node_token}" FixedHomePosition="false">
    <tt:Name>PTZNode</tt:Name>
    <tt:SupportedPTZSpaces>
{spaces}
    </tt:SupportedPTZSpaces>
    <tt:MaximumNumberOfPresets>10</tt:MaximumNumberOfPresets>
    <tt:HomeSupported>false</tt:HomeSupported>
  </tptz:PTZNode>
</tptz:GetNodesResponse>"#,
            node_token = PTZ_NODE_TOKEN,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_node(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "NodeToken")?;
        if token != PTZ_NODE_TOKEN {
            return Err(OnvifError::NoEntity(token).into_soap_fault());
        }
        let spaces = ptz_spaces_xml();
        let xml = format!(
            r#"<tptz:GetNodeResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tptz:PTZNode token="{node_token}" FixedHomePosition="false">
    <tt:Name>PTZNode</tt:Name>
    <tt:SupportedPTZSpaces>
{spaces}
    </tt:SupportedPTZSpaces>
    <tt:MaximumNumberOfPresets>10</tt:MaximumNumberOfPresets>
    <tt:HomeSupported>false</tt:HomeSupported>
  </tptz:PTZNode>
</tptz:GetNodeResponse>"#,
            node_token = PTZ_NODE_TOKEN,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_configurations(&self) -> Result<Bytes, SoapFault> {
        let cfg = ptz_configuration_xml();
        let xml = format!(
            r#"<tptz:GetConfigurationsResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{cfg}
</tptz:GetConfigurationsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_configuration(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        // ptz.wsdl:133 specifies <tptz:PTZConfigurationToken> (not ConfigurationToken).
        let token = extract_text_element(body, "PTZConfigurationToken")?;
        if token != PTZ_CONFIG_TOKEN {
            return Err(OnvifError::NoConfig(token).into_soap_fault());
        }
        let cfg = ptz_configuration_xml();
        let xml = format!(
            r#"<tptz:GetConfigurationResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{cfg}
</tptz:GetConfigurationResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_configuration_options(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "ConfigurationToken")?;
        if token != PTZ_CONFIG_TOKEN {
            return Err(OnvifError::NoConfig(token).into_soap_fault());
        }
        let spaces = ptz_spaces_xml();
        let xml = format!(
            r#"<tptz:GetConfigurationOptionsResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tptz:PTZConfigurationOptions>
    <tt:Spaces>
{spaces}
    </tt:Spaces>
    <tt:PTZTimeout><tt:Min>PT0S</tt:Min><tt:Max>PT60S</tt:Max></tt:PTZTimeout>
  </tptz:PTZConfigurationOptions>
</tptz:GetConfigurationOptionsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_service_capabilities(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tptz:GetServiceCapabilitiesResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl">
  <tptz:Capabilities MoveStatus="true" StatusPosition="false"/>
</tptz:GetServiceCapabilitiesResponse>"#;
        Ok(Bytes::from(xml))
    }

    // ── Control operations (trait-delegated) ───────────────────────────────────

    async fn handle_get_status(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let status: PTZStatusResult = self
            .svc
            .get_status(&profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let pan_tilt = if status.pan_tilt_moving {
            "MOVING"
        } else {
            "IDLE"
        };
        let zoom = if status.zoom_moving { "MOVING" } else { "IDLE" };
        let utc_time = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let xml = format!(
            r#"<tptz:GetStatusResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tptz:PTZStatus>
    <tt:MoveStatus>
      <tt:PanTilt>{pan_tilt}</tt:PanTilt>
      <tt:Zoom>{zoom}</tt:Zoom>
    </tt:MoveStatus>
    <tt:UtcTime>{utc_time}</tt:UtcTime>
  </tptz:PTZStatus>
</tptz:GetStatusResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_relative_move(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let (pan, tilt, zoom) = extract_ptz_vector(body, "Translation")?;
        self.svc
            .relative_move(&profile_token, pan, tilt, zoom)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:RelativeMoveResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }

    async fn handle_absolute_move(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let (pan, tilt, zoom) = extract_ptz_vector(body, "Position")?;
        self.svc
            .absolute_move(&profile_token, pan, tilt, zoom)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:AbsoluteMoveResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }

    async fn handle_continuous_move(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let (pan, tilt, zoom) = extract_ptz_vector(body, "Velocity")?;
        self.svc
            .continuous_move(&profile_token, pan, tilt, zoom)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:ContinuousMoveResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }

    async fn handle_stop(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        // PanTilt and Zoom are optional xs:boolean — absent means true (stop both).
        let pan_tilt = match extract_text_element(body, "PanTilt") {
            Ok(v) => match v.as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid xs:boolean for PanTilt: '{other}'"
                    ))
                    .into_soap_fault());
                }
            },
            Err(_) => true,
        };
        let zoom = match extract_text_element(body, "Zoom") {
            Ok(v) => match v.as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid xs:boolean for Zoom: '{other}'"
                    ))
                    .into_soap_fault());
                }
            },
            Err(_) => true,
        };
        self.svc
            .stop(&profile_token, pan_tilt, zoom)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:StopResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }

    async fn handle_get_presets(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let presets: Vec<PTZPreset> = self
            .svc
            .get_presets(&profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let mut preset_xml = String::new();
        for p in &presets {
            preset_xml.push_str(&format!(
                r#"  <tptz:Preset token="{token}"><tt:Name>{name}</tt:Name></tptz:Preset>
"#,
                token = escape_attr(&p.token),
                name = escape_text(&p.name),
            ));
        }
        let xml = format!(
            r#"<tptz:GetPresetsResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{preset_xml}</tptz:GetPresetsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_goto_preset(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let preset_token = extract_text_element(body, "PresetToken")?;
        self.svc
            .goto_preset(&profile_token, &preset_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:GotoPresetResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }

    async fn handle_set_preset(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let preset_name = extract_text_element(body, "PresetName").ok();
        let preset_token = extract_text_element(body, "PresetToken").ok();
        let token = self
            .svc
            .set_preset(
                &profile_token,
                preset_name.as_deref(),
                preset_token.as_deref(),
            )
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<tptz:SetPresetResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl">
  <tptz:PresetToken>{token}</tptz:PresetToken>
</tptz:SetPresetResponse>"#,
            token = escape_text(&token),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_remove_preset(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let preset_token = extract_text_element(body, "PresetToken")?;
        self.svc
            .remove_preset(&profile_token, &preset_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tptz:RemovePresetResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl"/>"#,
        ))
    }
}
