use async_trait::async_trait;
use bytes::Bytes;
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::{SoapFault, SoapHandler};
use std::sync::Arc;

use crate::error::OnvifError;
use crate::generated::ImagingSettings;
use crate::service::xml_util::extract_text_ns;
use crate::traits::ImagingService;

/// ONVIF namespaces accepted for imaging request elements.
const ONVIF_IMAGING_NS: &[u8] = b"http://www.onvif.org/ver20/imaging/wsdl";
const ONVIF_SCHEMA_NS: &[u8] = b"http://www.onvif.org/ver10/schema";

pub struct ImagingServiceHandler {
    pub(crate) svc: Arc<dyn ImagingService>,
}

impl ImagingServiceHandler {
    pub fn new(svc: Arc<dyn ImagingService>) -> Self {
        Self { svc }
    }
}

#[async_trait]
impl SoapHandler for ImagingServiceHandler {
    async fn handle(&self, body: Bytes) -> Result<Bytes, SoapFault> {
        let op = extract_local_name(&body)?;
        match op.as_str() {
            "GetServiceCapabilities" => self.handle_get_service_capabilities().await,
            "GetImagingSettings" => self.handle_get_imaging_settings(&body).await,
            "SetImagingSettings" => self.handle_set_imaging_settings(&body).await,
            "GetOptions" => self.handle_get_options(&body).await,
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
    extract_text_ns(body, element_name, &[ONVIF_IMAGING_NS, ONVIF_SCHEMA_NS])
}

fn extract_opt_float(body: &Bytes, element_name: &str) -> Result<Option<f32>, SoapFault> {
    match extract_text_element(body, element_name) {
        Ok(v) if !v.is_empty() => {
            let f: f32 = v.parse().map_err(|_| {
                OnvifError::InvalidArgument(format!("Invalid float for {element_name}: '{v}'"))
                    .into_soap_fault()
            })?;
            if !f.is_finite() {
                return Err(OnvifError::InvalidArgument(format!(
                    "Non-finite float for {element_name}"
                ))
                .into_soap_fault());
            }
            Ok(Some(f))
        }
        _ => Ok(None),
    }
}

impl ImagingServiceHandler {
    async fn handle_get_service_capabilities(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<timg:GetServiceCapabilitiesResponse xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl">
  <timg:Capabilities ImageStabilization="false" Presets="false"/>
</timg:GetServiceCapabilitiesResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_options(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let _token = extract_text_element(body, "VideoSourceToken")?;
        // Element order per onvif.xsd ImagingOptions20:
        // Brightness, ColorSaturation, Contrast, ..., Sharpness, ..., WhiteBalance
        let xml = r#"<timg:GetOptionsResponse xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <timg:ImagingOptions>
    <tt:Brightness><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:Brightness>
    <tt:ColorSaturation><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:ColorSaturation>
    <tt:Contrast><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:Contrast>
    <tt:Sharpness><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:Sharpness>
    <tt:WhiteBalance>
      <tt:Mode>AUTO</tt:Mode>
      <tt:Mode>MANUAL</tt:Mode>
      <tt:YrGain><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:YrGain>
      <tt:YbGain><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:YbGain>
    </tt:WhiteBalance>
  </timg:ImagingOptions>
</timg:GetOptionsResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_imaging_settings(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "VideoSourceToken")?;
        let settings = self
            .svc
            .get_imaging_settings(token)
            .await
            .map_err(|e| e.into_soap_fault())?;

        // Exact xs:sequence order per onvif.xsd ImagingSettings20:
        // Brightness -> ColorSaturation -> Contrast -> Sharpness -> WhiteBalance
        // All four numeric settings are xs:float (formatted as f32, not truncated to i32).
        let mut inner = String::new();
        if let Some(v) = settings.brightness {
            inner.push_str(&format!("<tt:Brightness>{v}</tt:Brightness>"));
        }
        if let Some(v) = settings.color_saturation {
            inner.push_str(&format!("<tt:ColorSaturation>{v}</tt:ColorSaturation>"));
        }
        if let Some(v) = settings.contrast {
            inner.push_str(&format!("<tt:Contrast>{v}</tt:Contrast>"));
        }
        if let Some(v) = settings.sharpness {
            inner.push_str(&format!("<tt:Sharpness>{v}</tt:Sharpness>"));
        }
        if settings.white_balance_cr_gain.is_some() || settings.white_balance_cb_gain.is_some() {
            let cr = settings
                .white_balance_cr_gain
                .map(|v| format!("<tt:CrGain>{v}</tt:CrGain>"))
                .unwrap_or_default();
            let cb = settings
                .white_balance_cb_gain
                .map(|v| format!("<tt:CbGain>{v}</tt:CbGain>"))
                .unwrap_or_default();
            inner.push_str(&format!(
                "<tt:WhiteBalance><tt:Mode>MANUAL</tt:Mode>{cr}{cb}</tt:WhiteBalance>"
            ));
        }

        let xml = format!(
            r#"<timg:GetImagingSettingsResponse xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><timg:ImagingSettings>{inner}</timg:ImagingSettings></timg:GetImagingSettingsResponse>"#,
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_set_imaging_settings(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let token = extract_text_element(body, "VideoSourceToken")?;
        let settings = ImagingSettings {
            brightness: extract_opt_float(body, "Brightness")?,
            color_saturation: extract_opt_float(body, "ColorSaturation")?,
            contrast: extract_opt_float(body, "Contrast")?,
            sharpness: extract_opt_float(body, "Sharpness")?,
            white_balance_cr_gain: extract_opt_float(body, "CrGain")?,
            white_balance_cb_gain: extract_opt_float(body, "CbGain")?,
        };
        self.svc
            .set_imaging_settings(token, settings)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<timg:SetImagingSettingsResponse xmlns:timg="http://www.onvif.org/ver20/imaging/wsdl"/>"#,
        ))
    }
}
