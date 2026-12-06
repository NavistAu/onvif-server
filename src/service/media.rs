use async_trait::async_trait;
use bytes::Bytes;
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::{escape_attr, escape_text, SoapFault, SoapHandler};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::constants::{
    PTZ_CONFIG_TOKEN, PTZ_NODE_TOKEN, TRANSLATION_SPACE_FOV, VELOCITY_GENERIC_SPACE,
    VIDEO_ENCODER_TOKEN,
};
use crate::error::OnvifError;
use crate::generated::types::{MediaProfile, VideoEncoderConfiguration, VideoSourceConfiguration};
use crate::service::xml_util::extract_text_ns;
use crate::traits::MediaService;

/// ONVIF namespaces accepted for media/device request elements.
const ONVIF_MEDIA_NS: &[u8] = b"http://www.onvif.org/ver10/media/wsdl";
const ONVIF_SCHEMA_NS: &[u8] = b"http://www.onvif.org/ver10/schema";

#[allow(dead_code)]
pub struct MediaServiceHandler {
    pub(crate) svc: Arc<dyn MediaService>,
    pub(crate) xaddr: String,
    pub(crate) has_ptz: bool,
}

impl MediaServiceHandler {
    pub fn new(svc: Arc<dyn MediaService>, xaddr: impl Into<String>) -> Self {
        Self::new_with_ptz(svc, xaddr, true)
    }

    pub fn new_with_ptz(
        svc: Arc<dyn MediaService>,
        xaddr: impl Into<String>,
        has_ptz: bool,
    ) -> Self {
        Self {
            svc,
            xaddr: xaddr.into(),
            has_ptz,
        }
    }
}

#[async_trait]
impl SoapHandler for MediaServiceHandler {
    async fn handle(&self, body: Bytes) -> Result<Bytes, SoapFault> {
        let op = extract_local_name(&body)?;
        match op.as_str() {
            "GetProfiles" => self.handle_get_profiles().await,
            "GetProfile" => self.handle_get_profile(&body).await,
            "GetServiceCapabilities" => self.handle_get_service_capabilities().await,
            "GetStreamUri" => self.handle_get_stream_uri(&body).await,
            "GetSnapshotUri" => self.handle_get_snapshot_uri(&body).await,
            "GetVideoSources" => self.handle_get_video_sources().await,
            "GetVideoSourceConfigurations" => self.handle_get_video_source_configurations().await,
            "GetVideoSourceConfiguration" => {
                self.handle_get_video_source_configuration(&body).await
            }
            "GetVideoSourceConfigurationOptions" => {
                self.handle_get_video_source_configuration_options().await
            }
            "GetCompatibleVideoSourceConfigurations" => {
                self.handle_get_video_source_configurations().await
            }
            "GetVideoEncoderConfigurations" => self.handle_get_video_encoder_configurations().await,
            "GetVideoEncoderConfiguration" => {
                self.handle_get_video_encoder_configuration(&body).await
            }
            "GetVideoEncoderConfigurationOptions" => {
                self.handle_get_video_encoder_configuration_options().await
            }
            "GetCompatibleVideoEncoderConfigurations" => {
                self.handle_get_video_encoder_configurations().await
            }
            "SetSynchronizationPoint" => self.handle_set_synchronization_point(&body).await,
            "CreateProfile" => self.handle_create_profile(&body).await,
            "DeleteProfile" => self.handle_delete_profile(&body).await,
            "AddVideoSourceConfiguration" => {
                self.handle_add_video_source_configuration(&body).await
            }
            "RemoveVideoSourceConfiguration" => {
                self.handle_remove_video_source_configuration(&body).await
            }
            "AddVideoEncoderConfiguration" => {
                self.handle_add_video_encoder_configuration(&body).await
            }
            "RemoveVideoEncoderConfiguration" => {
                self.handle_remove_video_encoder_configuration(&body).await
            }
            "SetVideoEncoderConfiguration" => {
                self.handle_set_video_encoder_configuration(&body).await
            }
            "SetVideoSourceConfiguration" => {
                self.handle_set_video_source_configuration(&body).await
            }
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
    extract_text_ns(body, element_name, &[ONVIF_MEDIA_NS, ONVIF_SCHEMA_NS])
}

/// Normalize VideoEncoding to ONVIF Media1 (`tt:VideoEncoding`: JPEG | MPEG4 | H264).
fn normalized_media1_encoding(enc: &str) -> Result<&str, SoapFault> {
    match enc {
        "JPEG" | "MPEG4" | "H264" => Ok(enc),
        other => Err(OnvifError::InvalidArgument(format!(
            "Unsupported Media1 VideoEncoding '{other}' (must be JPEG, MPEG4, or H264)"
        ))
        .into_soap_fault()),
    }
}

fn encoder_token_for_profile(profiles: &[MediaProfile], idx: usize) -> String {
    if profiles.len() == 1 {
        VIDEO_ENCODER_TOKEN.to_string()
    } else {
        format!("{VIDEO_ENCODER_TOKEN}_{idx}")
    }
}

fn format_video_encoder_config_inner(
    p: &MediaProfile,
    enc_token: &str,
    use_count: usize,
) -> Result<String, SoapFault> {
    let encoding = normalized_media1_encoding(&p.encoding)?;
    let h264_block = if encoding == "H264" {
        "\n      <tt:H264>\n        <tt:GovLength>30</tt:GovLength>\n        <tt:H264Profile>Main</tt:H264Profile>\n      </tt:H264>"
    } else {
        ""
    };
    Ok(format!(
        r#"      <tt:Name>VideoEncoderConfig</tt:Name>
      <tt:UseCount>{use_count}</tt:UseCount>
      <tt:Encoding>{encoding}</tt:Encoding>
      <tt:Resolution><tt:Width>{width}</tt:Width><tt:Height>{height}</tt:Height></tt:Resolution>
      <tt:Quality>5</tt:Quality>
      <tt:RateControl>
        <tt:FrameRateLimit>{framerate}</tt:FrameRateLimit>
        <tt:EncodingInterval>1</tt:EncodingInterval>
        <tt:BitrateLimit>{bitrate}</tt:BitrateLimit>
      </tt:RateControl>{h264_block}
      <tt:Multicast>
        <tt:Address><tt:Type>IPv4</tt:Type><tt:IPv4Address>0.0.0.0</tt:IPv4Address></tt:Address>
        <tt:Port>0</tt:Port>
        <tt:TTL>0</tt:TTL>
        <tt:AutoStart>false</tt:AutoStart>
      </tt:Multicast>
      <tt:SessionTimeout>PT10S</tt:SessionTimeout>"#,
        use_count = use_count,
        encoding = escape_text(encoding),
        width = p.width,
        height = p.height,
        framerate = p.framerate,
        bitrate = p.bitrate,
        h264_block = h264_block,
    ))
    .map(|inner| format!("token=\"{}\">\n{}", escape_attr(enc_token), inner))
}

fn format_profile_element(
    tag: &str,
    profiles: &[MediaProfile],
    idx: usize,
    source_use_counts: &HashMap<&str, usize>,
    has_ptz: bool,
) -> Result<String, SoapFault> {
    let p = &profiles[idx];
    let vs_use_count = *source_use_counts
        .get(p.video_source_token.as_str())
        .unwrap_or(&1);
    let ve_token = encoder_token_for_profile(profiles, idx);
    let ve_body = format_video_encoder_config_inner(p, &ve_token, 1)?;
    let ptz_block = if has_ptz {
        format!(
            r#"
    <tt:PTZConfiguration token="{ptz_cfg_token}">
      <tt:Name>PTZConfig</tt:Name>
      <tt:UseCount>{ptz_use_count}</tt:UseCount>
      <tt:NodeToken>{ptz_node_token}</tt:NodeToken>
      <tt:DefaultRelativePanTiltTranslationSpace>{rel_space}</tt:DefaultRelativePanTiltTranslationSpace>
      <tt:DefaultContinuousPanTiltVelocitySpace>{cont_space}</tt:DefaultContinuousPanTiltVelocitySpace>
      <tt:DefaultPTZTimeout>PT10S</tt:DefaultPTZTimeout>
    </tt:PTZConfiguration>"#,
            ptz_cfg_token = PTZ_CONFIG_TOKEN,
            ptz_use_count = profiles.len().max(1),
            ptz_node_token = PTZ_NODE_TOKEN,
            rel_space = TRANSLATION_SPACE_FOV,
            cont_space = VELOCITY_GENERIC_SPACE,
        )
    } else {
        String::new()
    };

    Ok(format!(
        r#"  <{tag} token="{profile_token}" fixed="true">
    <tt:Name>{name}</tt:Name>
    <tt:VideoSourceConfiguration token="{vs_cfg_token}">
      <tt:Name>VideoSourceConfig</tt:Name>
      <tt:UseCount>{vs_use_count}</tt:UseCount>
      <tt:SourceToken>{vs_token}</tt:SourceToken>
      <tt:Bounds x="0" y="0" width="{width}" height="{height}"/>
    </tt:VideoSourceConfiguration>
    <tt:VideoEncoderConfiguration {ve_body}
    </tt:VideoEncoderConfiguration>{ptz_block}
  </{tag}>
"#,
        tag = tag,
        profile_token = escape_attr(&p.token),
        name = escape_text(&p.name),
        vs_cfg_token = escape_attr(&p.video_source_token),
        vs_use_count = vs_use_count,
        vs_token = escape_text(&p.video_source_token),
        width = p.width,
        height = p.height,
        ve_body = ve_body,
        ptz_block = ptz_block,
    ))
}

impl MediaServiceHandler {
    async fn handle_get_profiles(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let mut source_use_counts: HashMap<&str, usize> = HashMap::new();
        for p in &profiles {
            *source_use_counts
                .entry(p.video_source_token.as_str())
                .or_insert(0) += 1;
        }
        let mut profile_blocks = String::new();
        for idx in 0..profiles.len() {
            profile_blocks.push_str(&format_profile_element(
                "trt:Profiles",
                &profiles,
                idx,
                &source_use_counts,
                self.has_ptz,
            )?);
        }
        let xml = format!(
            r#"<trt:GetProfilesResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{profile_blocks}</trt:GetProfilesResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_profile(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let profiles = self.svc.profiles();
        let idx = profiles
            .iter()
            .position(|p| p.token == profile_token)
            .ok_or_else(|| OnvifError::NoProfile(profile_token).into_soap_fault())?;
        let mut source_use_counts: HashMap<&str, usize> = HashMap::new();
        for p in &profiles {
            *source_use_counts
                .entry(p.video_source_token.as_str())
                .or_insert(0) += 1;
        }
        let block = format_profile_element(
            "trt:Profile",
            &profiles,
            idx,
            &source_use_counts,
            self.has_ptz,
        )?;
        let xml = format!(
            r#"<trt:GetProfileResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{block}</trt:GetProfileResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_service_capabilities(&self) -> Result<Bytes, SoapFault> {
        let max_profiles = self.svc.profiles().len().max(1);
        let xml = format!(
            r#"<trt:GetServiceCapabilitiesResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl">
  <trt:Capabilities SnapshotUri="true" Rotation="false" VideoSourceMode="false" OSD="false">
    <trt:ProfileCapabilities MaximumNumberOfProfiles="{max_profiles}"/>
    <trt:StreamingCapabilities RTPMulticast="false" RTP_TCP="true" RTP_RTSP_TCP="true"/>
  </trt:Capabilities>
</trt:GetServiceCapabilitiesResponse>"#
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_stream_uri(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        // Validate StreamSetup when provided (StreamType + TransportProtocol per onvif.xsd).
        if let Ok(stream) = extract_text_element(body, "Stream") {
            match stream.as_str() {
                "RTP-Unicast" => {}
                "RTP-Multicast" => {
                    return Err(OnvifError::InvalidArgument(
                        "RTP-Multicast streaming is not supported".to_string(),
                    )
                    .into_soap_fault());
                }
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid StreamType: '{other}'"
                    ))
                    .into_soap_fault());
                }
            }
        }
        if let Ok(proto) = extract_text_element(body, "Protocol") {
            match proto.as_str() {
                "UDP" | "TCP" | "RTSP" | "HTTP" => {}
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid TransportProtocol: '{other}'"
                    ))
                    .into_soap_fault());
                }
            }
        }

        let profile_token = extract_text_element(body, "ProfileToken")?;
        let uri = self
            .svc
            .get_stream_uri(&profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<trt:GetStreamUriResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:MediaUri>
    <tt:Uri>{uri}</tt:Uri>
    <tt:InvalidAfterConnect>false</tt:InvalidAfterConnect>
    <tt:InvalidAfterReboot>false</tt:InvalidAfterReboot>
    <tt:Timeout>PT0S</tt:Timeout>
  </trt:MediaUri>
</trt:GetStreamUriResponse>"#,
            uri = escape_text(&uri)
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_snapshot_uri(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let uri = self
            .svc
            .get_snapshot_uri(&profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<trt:GetSnapshotUriResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:MediaUri>
    <tt:Uri>{uri}</tt:Uri>
    <tt:InvalidAfterConnect>false</tt:InvalidAfterConnect>
    <tt:InvalidAfterReboot>false</tt:InvalidAfterReboot>
    <tt:Timeout>PT0S</tt:Timeout>
  </trt:MediaUri>
</trt:GetSnapshotUriResponse>"#,
            uri = escape_text(&uri)
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_sources(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut items = String::new();
        for p in &profiles {
            if seen.insert(p.video_source_token.as_str()) {
                items.push_str(&format!(
                    r#"  <trt:VideoSources token="{vs_token}">
    <tt:Framerate>{fps}</tt:Framerate>
    <tt:Resolution><tt:Width>{w}</tt:Width><tt:Height>{h}</tt:Height></tt:Resolution>
  </trt:VideoSources>
"#,
                    vs_token = escape_attr(&p.video_source_token),
                    fps = p.framerate,
                    w = p.width,
                    h = p.height,
                ));
            }
        }
        let xml = format!(
            r#"<trt:GetVideoSourcesResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{items}</trt:GetVideoSourcesResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_source_configurations(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let mut use_counts: HashMap<&str, usize> = HashMap::new();
        for p in &profiles {
            *use_counts.entry(p.video_source_token.as_str()).or_insert(0) += 1;
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut items = String::new();
        for p in &profiles {
            if seen.insert(p.video_source_token.as_str()) {
                let uc = use_counts[p.video_source_token.as_str()];
                items.push_str(&format!(
                    r#"  <trt:Configurations token="{vs_token}">
    <tt:Name>VideoSourceConfig</tt:Name>
    <tt:UseCount>{uc}</tt:UseCount>
    <tt:SourceToken>{vs_text}</tt:SourceToken>
    <tt:Bounds x="0" y="0" width="{w}" height="{h}"/>
  </trt:Configurations>
"#,
                    vs_token = escape_attr(&p.video_source_token),
                    vs_text = escape_text(&p.video_source_token),
                    uc = uc,
                    w = p.width,
                    h = p.height,
                ));
            }
        }
        let xml = format!(
            r#"<trt:GetVideoSourceConfigurationsResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{items}</trt:GetVideoSourceConfigurationsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_source_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "ConfigurationToken")?;
        let profiles = self.svc.profiles();
        let matching: Vec<&MediaProfile> = profiles
            .iter()
            .filter(|p| p.video_source_token == token)
            .collect();
        let first = matching
            .first()
            .ok_or_else(|| OnvifError::NoConfig(token).into_soap_fault())?;
        let xml = format!(
            r#"<trt:GetVideoSourceConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:Configuration token="{vs_token}">
    <tt:Name>VideoSourceConfig</tt:Name>
    <tt:UseCount>{uc}</tt:UseCount>
    <tt:SourceToken>{vs_text}</tt:SourceToken>
    <tt:Bounds x="0" y="0" width="{w}" height="{h}"/>
  </trt:Configuration>
</trt:GetVideoSourceConfigurationResponse>"#,
            vs_token = escape_attr(&first.video_source_token),
            vs_text = escape_text(&first.video_source_token),
            uc = matching.len(),
            w = first.width,
            h = first.height,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_source_configuration_options(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let (w, h) = profiles
            .first()
            .map(|p| (p.width, p.height))
            .unwrap_or((1920, 1080));
        let mut tokens = String::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for p in &profiles {
            if seen.insert(p.video_source_token.as_str()) {
                tokens.push_str(&format!(
                    "    <tt:VideoSourceTokensAvailable>{}</tt:VideoSourceTokensAvailable>\n",
                    escape_text(&p.video_source_token)
                ));
            }
        }
        let xml = format!(
            r#"<trt:GetVideoSourceConfigurationOptionsResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:Options>
    <tt:BoundsRange>
      <tt:XRange><tt:Min>0</tt:Min><tt:Max>0</tt:Max></tt:XRange>
      <tt:YRange><tt:Min>0</tt:Min><tt:Max>0</tt:Max></tt:YRange>
      <tt:WidthRange><tt:Min>{w}</tt:Min><tt:Max>{w}</tt:Max></tt:WidthRange>
      <tt:HeightRange><tt:Min>{h}</tt:Min><tt:Max>{h}</tt:Max></tt:HeightRange>
    </tt:BoundsRange>
{tokens}  </trt:Options>
</trt:GetVideoSourceConfigurationOptionsResponse>"#
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_encoder_configurations(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let mut items = String::new();
        for (idx, p) in profiles.iter().enumerate() {
            let ve_token = encoder_token_for_profile(&profiles, idx);
            let inner = format_video_encoder_config_inner(p, &ve_token, 1)?;
            items.push_str(&format!(
                "  <trt:Configurations {inner}\n  </trt:Configurations>\n"
            ));
        }
        let xml = format!(
            r#"<trt:GetVideoEncoderConfigurationsResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
{items}</trt:GetVideoEncoderConfigurationsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_video_encoder_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "ConfigurationToken")?;
        let profiles = self.svc.profiles();
        for (idx, p) in profiles.iter().enumerate() {
            let ve_token = encoder_token_for_profile(&profiles, idx);
            if ve_token == token {
                let inner = format_video_encoder_config_inner(p, &ve_token, 1)?;
                let xml = format!(
                    r#"<trt:GetVideoEncoderConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:Configuration {inner}
  </trt:Configuration>
</trt:GetVideoEncoderConfigurationResponse>"#
                );
                return Ok(Bytes::from(xml));
            }
        }
        Err(OnvifError::NoConfig(token).into_soap_fault())
    }

    async fn handle_get_video_encoder_configuration_options(&self) -> Result<Bytes, SoapFault> {
        let profiles = self.svc.profiles();
        let (w, h, fps) = profiles
            .first()
            .map(|p| (p.width, p.height, p.framerate))
            .unwrap_or((1920, 1080, 30));
        let xml = format!(
            r#"<trt:GetVideoEncoderConfigurationOptionsResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:Options>
    <tt:QualityRange><tt:Min>1</tt:Min><tt:Max>10</tt:Max></tt:QualityRange>
    <tt:H264>
      <tt:ResolutionsAvailable><tt:Width>{w}</tt:Width><tt:Height>{h}</tt:Height></tt:ResolutionsAvailable>
      <tt:GovLengthRange><tt:Min>1</tt:Min><tt:Max>300</tt:Max></tt:GovLengthRange>
      <tt:FrameRateRange><tt:Min>1</tt:Min><tt:Max>{fps}</tt:Max></tt:FrameRateRange>
      <tt:EncodingIntervalRange><tt:Min>1</tt:Min><tt:Max>1</tt:Max></tt:EncodingIntervalRange>
      <tt:H264ProfilesSupported>Baseline</tt:H264ProfilesSupported>
      <tt:H264ProfilesSupported>Main</tt:H264ProfilesSupported>
    </tt:H264>
  </trt:Options>
</trt:GetVideoEncoderConfigurationOptionsResponse>"#
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_set_synchronization_point(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let _profile_token = extract_text_element(body, "ProfileToken")?;
        Ok(Bytes::from_static(
            br#"<trt:SetSynchronizationPointResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_create_profile(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let name = extract_text_element(body, "Name")?;
        if name.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing Name".into()).into_soap_fault());
        }
        let tok_raw = extract_text_element(body, "Token")?;
        let token = (!tok_raw.is_empty()).then_some(tok_raw);
        let profile = self
            .svc
            .create_profile(name, token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<trt:CreateProfileResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <trt:Profile token="{}" fixed="false">
    <tt:Name>{}</tt:Name>
  </trt:Profile>
</trt:CreateProfileResponse>"#,
            escape_attr(&profile.token),
            escape_text(&profile.name),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_delete_profile(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "ProfileToken")?;
        if token.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing ProfileToken".into()).into_soap_fault());
        }
        self.svc
            .delete_profile(token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:DeleteProfileResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_add_video_source_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let config_token = extract_text_element(body, "ConfigurationToken")?;
        if profile_token.is_empty() || config_token.is_empty() {
            return Err(OnvifError::InvalidArgs(
                "Missing ProfileToken or ConfigurationToken".into(),
            )
            .into_soap_fault());
        }
        self.svc
            .add_video_source_configuration(profile_token, config_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:AddVideoSourceConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_remove_video_source_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        if profile_token.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing ProfileToken".into()).into_soap_fault());
        }
        self.svc
            .remove_video_source_configuration(profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:RemoveVideoSourceConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_add_video_encoder_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        let config_token = extract_text_element(body, "ConfigurationToken")?;
        if profile_token.is_empty() || config_token.is_empty() {
            return Err(OnvifError::InvalidArgs(
                "Missing ProfileToken or ConfigurationToken".into(),
            )
            .into_soap_fault());
        }
        self.svc
            .add_video_encoder_configuration(profile_token, config_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:AddVideoEncoderConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_remove_video_encoder_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let profile_token = extract_text_element(body, "ProfileToken")?;
        if profile_token.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing ProfileToken".into()).into_soap_fault());
        }
        self.svc
            .remove_video_encoder_configuration(profile_token)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:RemoveVideoEncoderConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_set_video_encoder_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let token = extract_element_attr(body, "Configuration", "token")?.ok_or_else(|| {
            OnvifError::InvalidArgs("Missing Configuration/@token".into()).into_soap_fault()
        })?;
        let name = extract_text_element(body, "Name")?;
        let encoding = extract_text_element(body, "Encoding")?;
        if !matches!(encoding.as_str(), "JPEG" | "MPEG4" | "H264") {
            return Err(OnvifError::InvalidArgs(format!(
                "Unsupported Media1 VideoEncoding '{encoding}'"
            ))
            .into_soap_fault());
        }
        let width: i32 = extract_text_element(body, "Width")?
            .parse()
            .map_err(|_| OnvifError::InvalidArgs("Invalid Width".into()).into_soap_fault())?;
        let height: i32 = extract_text_element(body, "Height")?
            .parse()
            .map_err(|_| OnvifError::InvalidArgs("Invalid Height".into()).into_soap_fault())?;
        let framerate: i32 = extract_text_element(body, "FrameRateLimit")?
            .parse()
            .unwrap_or(30);
        let bitrate: i32 = extract_text_element(body, "BitrateLimit")?
            .parse()
            .unwrap_or(4096);
        let force_raw = extract_text_element(body, "ForcePersistence")?;
        let force_persistence = matches!(force_raw.as_str(), "true" | "1");

        let config = VideoEncoderConfiguration {
            token,
            name,
            encoding,
            width,
            height,
            framerate,
            bitrate,
        };
        self.svc
            .set_video_encoder_configuration(config, force_persistence)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:SetVideoEncoderConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }

    async fn handle_set_video_source_configuration(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let token = extract_element_attr(body, "Configuration", "token")?.ok_or_else(|| {
            OnvifError::InvalidArgs("Missing Configuration/@token".into()).into_soap_fault()
        })?;
        let name = extract_text_element(body, "Name")?;
        let source_token = extract_text_element(body, "SourceToken")?;
        let bounds_x: i32 = extract_element_attr(body, "Bounds", "x")?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let bounds_y: i32 = extract_element_attr(body, "Bounds", "y")?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let bounds_width: i32 = extract_element_attr(body, "Bounds", "width")?
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                OnvifError::InvalidArgs("Missing Bounds/@width".into()).into_soap_fault()
            })?;
        let bounds_height: i32 = extract_element_attr(body, "Bounds", "height")?
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                OnvifError::InvalidArgs("Missing Bounds/@height".into()).into_soap_fault()
            })?;
        let force_raw = extract_text_element(body, "ForcePersistence")?;
        let force_persistence = matches!(force_raw.as_str(), "true" | "1");

        let config = VideoSourceConfiguration {
            token,
            name,
            source_token,
            bounds_x,
            bounds_y,
            bounds_width,
            bounds_height,
        };
        self.svc
            .set_video_source_configuration(config, force_persistence)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<trt:SetVideoSourceConfigurationResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
        ))
    }
}

fn extract_element_attr(
    body: &Bytes,
    elem_local: &str,
    attr_local: &str,
) -> Result<Option<String>, SoapFault> {
    let mut reader = NsReader::from_reader(body.as_ref());
    loop {
        match reader
            .read_resolved_event()
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
        {
            (_, Event::Start(e)) | (_, Event::Empty(e)) => {
                let ln = e.local_name();
                if std::str::from_utf8(ln.as_ref()).ok() == Some(elem_local) {
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|e| {
                            OnvifError::InvalidArgs(format!("{e}")).into_soap_fault()
                        })?;
                        if std::str::from_utf8(attr.key.local_name().as_ref()).ok()
                            == Some(attr_local)
                        {
                            let val = attr
                                .unescape_value()
                                .map_err(|e| {
                                    OnvifError::InvalidArgs(format!("{e}")).into_soap_fault()
                                })?
                                .into_owned();
                            return Ok(Some(val));
                        }
                    }
                }
            }
            (_, Event::Eof) => break,
            _ => {}
        }
    }
    Ok(None)
}
