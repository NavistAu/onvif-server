use async_trait::async_trait;
use bytes::Bytes;
use chrono::{Datelike, TimeZone, Timelike};
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::{escape_attr, escape_text, SoapFault, SoapHandler};
use std::sync::Arc;

use crate::auth::{OnvifUser, UserLevel};
use crate::error::OnvifError;
use crate::service::xml_util::{extract_all_texts_ns, extract_text_ns};
use crate::traits::DeviceService;

const ONVIF_DEVICE_NS: &[u8] = b"http://www.onvif.org/ver10/device/wsdl";
const ONVIF_SCHEMA_NS: &[u8] = b"http://www.onvif.org/ver10/schema";

pub struct DeviceServiceHandler {
    pub(crate) svc: Arc<dyn DeviceService>,
    pub(crate) xaddr: String,
    pub(crate) media_xaddr: String,
    pub(crate) ptz_xaddr: String,
    pub(crate) imaging_xaddr: String,
    pub(crate) events_xaddr: String,
}

impl DeviceServiceHandler {
    pub fn new(
        svc: Arc<dyn DeviceService>,
        xaddr: impl Into<String>,
        media_xaddr: impl Into<String>,
        ptz_xaddr: impl Into<String>,
        imaging_xaddr: impl Into<String>,
        events_xaddr: impl Into<String>,
    ) -> Self {
        Self {
            svc,
            xaddr: xaddr.into(),
            media_xaddr: media_xaddr.into(),
            ptz_xaddr: ptz_xaddr.into(),
            imaging_xaddr: imaging_xaddr.into(),
            events_xaddr: events_xaddr.into(),
        }
    }
}

#[async_trait]
impl SoapHandler for DeviceServiceHandler {
    async fn handle(&self, body: Bytes) -> Result<Bytes, SoapFault> {
        let op = extract_local_name(&body)?;
        match op.as_str() {
            "GetSystemDateAndTime" => self.handle_get_system_date_and_time().await,
            "GetCapabilities" => self.handle_get_capabilities(&body).await,
            "GetServices" => self.handle_get_services(&body).await,
            "GetServiceCapabilities" => self.handle_get_service_capabilities().await,
            "GetWsdlUrl" => self.handle_get_wsdl_url().await,
            "GetDeviceInformation" => self.handle_get_device_information().await,
            "GetScopes" => self.handle_get_scopes().await,
            "GetHostname" => self.handle_get_hostname().await,
            "GetNetworkInterfaces" => self.handle_get_network_interfaces().await,
            "GetDiscoveryMode" => self.handle_get_discovery_mode().await,
            "SetDiscoveryMode" => self.handle_set_discovery_mode(&body).await,
            "GetNetworkProtocols" => self.handle_get_network_protocols().await,
            "GetDNS" => self.handle_get_dns().await,
            "GetNetworkDefaultGateway" => self.handle_get_network_default_gateway().await,
            "SetHostname" => self.handle_set_hostname(&body).await,
            "SetScopes" => self.handle_set_scopes(&body).await,
            "AddScopes" => self.handle_add_scopes(&body).await,
            "RemoveScopes" => self.handle_remove_scopes(&body).await,
            "SetSystemDateAndTime" => self.handle_set_system_date_and_time(&body).await,
            "SystemReboot" => self.handle_system_reboot().await,
            "GetUsers" => self.handle_get_users().await,
            "CreateUsers" => self.handle_create_users(&body).await,
            "DeleteUsers" => self.handle_delete_users(&body).await,
            "SetUser" => self.handle_set_user(&body).await,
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

impl DeviceServiceHandler {
    async fn handle_get_system_date_and_time(&self) -> Result<Bytes, SoapFault> {
        let dt = self
            .svc
            .get_system_date_and_time()
            .await
            .map_err(|e| e.into_soap_fault())?;
        // ONVIF onvif.xsd: TimeZone/TZ must follow POSIX 1003.1 §8.3 ("UTC0", not "UTC").
        let xml = format!(
            r#"<tds:GetSystemDateAndTimeResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tds:SystemDateAndTime>
    <tt:DateTimeType>Manual</tt:DateTimeType>
    <tt:DaylightSavings>false</tt:DaylightSavings>
    <tt:TimeZone><tt:TZ>UTC0</tt:TZ></tt:TimeZone>
    <tt:UTCDateTime>
      <tt:Time><tt:Hour>{h}</tt:Hour><tt:Minute>{m}</tt:Minute><tt:Second>{s}</tt:Second></tt:Time>
      <tt:Date><tt:Year>{y}</tt:Year><tt:Month>{mo}</tt:Month><tt:Day>{d}</tt:Day></tt:Date>
    </tt:UTCDateTime>
    <tt:LocalDateTime>
      <tt:Time><tt:Hour>{h}</tt:Hour><tt:Minute>{m}</tt:Minute><tt:Second>{s}</tt:Second></tt:Time>
      <tt:Date><tt:Year>{y}</tt:Year><tt:Month>{mo}</tt:Month><tt:Day>{d}</tt:Day></tt:Date>
    </tt:LocalDateTime>
  </tds:SystemDateAndTime>
</tds:GetSystemDateAndTimeResponse>"#,
            h = dt.hour(),
            m = dt.minute(),
            s = dt.second(),
            y = dt.year(),
            mo = dt.month(),
            d = dt.day(),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_capabilities(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        // Parse optional repeated <tds:Category> elements (CapabilityCategory enum).
        let categories =
            extract_all_texts_ns(body, "Category", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        let mut include_all = categories.is_empty();
        let mut want_device = false;
        let mut want_events = false;
        let mut want_imaging = false;
        let mut want_media = false;
        let mut want_ptz = false;

        for cat in &categories {
            match cat.as_str() {
                "All" => include_all = true,
                "Device" => want_device = true,
                "Events" => {
                    if self.events_xaddr.is_empty() {
                        return Err(OnvifError::NoConfig("Events".to_string()).into_soap_fault());
                    }
                    want_events = true;
                }
                "Imaging" => {
                    if self.imaging_xaddr.is_empty() {
                        return Err(OnvifError::NoConfig("Imaging".to_string()).into_soap_fault());
                    }
                    want_imaging = true;
                }
                "Media" => {
                    if self.media_xaddr.is_empty() {
                        return Err(OnvifError::NoConfig("Media".to_string()).into_soap_fault());
                    }
                    want_media = true;
                }
                "PTZ" => {
                    if self.ptz_xaddr.is_empty() {
                        return Err(OnvifError::NoConfig("PTZ".to_string()).into_soap_fault());
                    }
                    want_ptz = true;
                }
                "Analytics" => {
                    return Err(OnvifError::NoConfig("Analytics".to_string()).into_soap_fault());
                }
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid CapabilityCategory: '{other}'"
                    ))
                    .into_soap_fault());
                }
            }
        }

        // tt:Capabilities is an ordered xs:sequence: Analytics?, Device?, Events?, Imaging?, Media?, PTZ?, Extension?
        let mut caps = String::new();
        if include_all || want_device {
            caps.push_str(&format!(
                "    <tt:Device>\n      <tt:XAddr>{}</tt:XAddr>\n      <tt:System>\n        <tt:DiscoveryResolve>true</tt:DiscoveryResolve>\n        <tt:DiscoveryBye>true</tt:DiscoveryBye>\n        <tt:RemoteDiscovery>false</tt:RemoteDiscovery>\n        <tt:SystemBackup>false</tt:SystemBackup>\n        <tt:SystemLogging>false</tt:SystemLogging>\n        <tt:FirmwareUpgrade>false</tt:FirmwareUpgrade>\n        <tt:SupportedVersions><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tt:SupportedVersions>\n      </tt:System>\n    </tt:Device>\n",
                escape_text(&self.xaddr)
            ));
        }
        if (include_all || want_events) && !self.events_xaddr.is_empty() {
            caps.push_str(&format!(
                "    <tt:Events>\n      <tt:XAddr>{}</tt:XAddr>\n      <tt:WSSubscriptionPolicySupport>false</tt:WSSubscriptionPolicySupport>\n      <tt:WSPullPointSupport>true</tt:WSPullPointSupport>\n      <tt:WSPausableSubscriptionManagerInterfaceSupport>false</tt:WSPausableSubscriptionManagerInterfaceSupport>\n    </tt:Events>\n",
                escape_text(&self.events_xaddr)
            ));
        }
        if (include_all || want_imaging) && !self.imaging_xaddr.is_empty() {
            caps.push_str(&format!(
                "    <tt:Imaging><tt:XAddr>{}</tt:XAddr></tt:Imaging>\n",
                escape_text(&self.imaging_xaddr)
            ));
        }
        if (include_all || want_media) && !self.media_xaddr.is_empty() {
            caps.push_str(&format!(
                "    <tt:Media>\n      <tt:XAddr>{}</tt:XAddr>\n      <tt:StreamingCapabilities>\n        <tt:RTPMulticast>false</tt:RTPMulticast>\n        <tt:RTP_TCP>true</tt:RTP_TCP>\n        <tt:RTP_RTSP_TCP>true</tt:RTP_RTSP_TCP>\n      </tt:StreamingCapabilities>\n    </tt:Media>\n",
                escape_text(&self.media_xaddr)
            ));
        }
        if (include_all || want_ptz) && !self.ptz_xaddr.is_empty() {
            caps.push_str(&format!(
                "    <tt:PTZ><tt:XAddr>{}</tt:XAddr></tt:PTZ>\n",
                escape_text(&self.ptz_xaddr)
            ));
        }
        let xml = format!(
            "<tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">\n  <tds:Capabilities>\n{caps}  </tds:Capabilities>\n</tds:GetCapabilitiesResponse>",
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_services(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let include_capability = match extract_text_ns(
            body,
            "IncludeCapability",
            &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS],
        ) {
            Ok(v) => match v.as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                other => {
                    return Err(OnvifError::InvalidArgument(format!(
                        "Invalid IncludeCapability boolean: '{other}'"
                    ))
                    .into_soap_fault());
                }
            },
            Err(_) => false,
        };

        let mut services = String::new();
        // Device service is always present.
        let dev_cap = if include_capability {
            "    <tds:Capabilities>\n      <tds:Capabilities>\n        <tds:Network IPFilter=\"false\" ZeroConfiguration=\"false\" IPVersion6=\"false\" DynDNS=\"false\"/>\n        <tds:Security TLS1.0=\"false\" TLS1.1=\"false\" TLS1.2=\"false\" OnboardKeyGeneration=\"false\" AccessPolicyConfig=\"false\" DefaultAccessPolicy=\"true\" Dot1X=\"false\" RemoteUserHandling=\"false\" X.509Token=\"false\" SAMLToken=\"false\" KerberosToken=\"false\" UsernameToken=\"true\" HttpDigest=\"false\" RELToken=\"false\"/>\n        <tds:System DiscoveryResolve=\"true\" DiscoveryBye=\"true\" RemoteDiscovery=\"false\" SystemBackup=\"false\" SystemLogging=\"false\" FirmwareUpgrade=\"false\" HttpFirmwareUpgrade=\"false\" HttpSystemBackup=\"false\" HttpSystemLogging=\"false\" HttpSupportInformation=\"false\"/>\n      </tds:Capabilities>\n    </tds:Capabilities>\n"
        } else {
            ""
        };
        services.push_str(&format!(
            "  <tds:Service>\n    <tds:Namespace>http://www.onvif.org/ver10/device/wsdl</tds:Namespace>\n    <tds:XAddr>{}</tds:XAddr>\n{dev_cap}    <tds:Version><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tds:Version>\n  </tds:Service>\n",
            escape_text(&self.xaddr)
        ));
        if !self.media_xaddr.is_empty() {
            let media_cap = if include_capability {
                "    <tds:Capabilities>\n      <trt:Capabilities xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" SnapshotUri=\"true\" Rotation=\"false\" VideoSourceMode=\"false\" OSD=\"false\">\n        <trt:ProfileCapabilities MaximumNumberOfProfiles=\"10\"/>\n        <trt:StreamingCapabilities RTPMulticast=\"false\" RTP_TCP=\"true\" RTP_RTSP_TCP=\"true\"/>\n      </trt:Capabilities>\n    </tds:Capabilities>\n"
            } else {
                ""
            };
            services.push_str(&format!(
                "  <tds:Service>\n    <tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace>\n    <tds:XAddr>{}</tds:XAddr>\n{media_cap}    <tds:Version><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tds:Version>\n  </tds:Service>\n",
                escape_text(&self.media_xaddr)
            ));
        }
        if !self.ptz_xaddr.is_empty() {
            let ptz_cap = if include_capability {
                "    <tds:Capabilities>\n      <tptz:Capabilities xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\" EFlip=\"false\" Reverse=\"false\" GetCompatibleConfigurations=\"false\" MoveStatus=\"true\" StatusPosition=\"false\"/>\n    </tds:Capabilities>\n"
            } else {
                ""
            };
            // ONVIF 2.x PTZ namespace is ver20/ptz/wsdl (matching bundled wsdl/ptz.wsdl).
            services.push_str(&format!(
                "  <tds:Service>\n    <tds:Namespace>http://www.onvif.org/ver20/ptz/wsdl</tds:Namespace>\n    <tds:XAddr>{}</tds:XAddr>\n{ptz_cap}    <tds:Version><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tds:Version>\n  </tds:Service>\n",
                escape_text(&self.ptz_xaddr)
            ));
        }
        if !self.imaging_xaddr.is_empty() {
            let img_cap = if include_capability {
                "    <tds:Capabilities>\n      <timg:Capabilities xmlns:timg=\"http://www.onvif.org/ver20/imaging/wsdl\" ImageStabilization=\"false\" Presets=\"false\"/>\n    </tds:Capabilities>\n"
            } else {
                ""
            };
            services.push_str(&format!(
                "  <tds:Service>\n    <tds:Namespace>http://www.onvif.org/ver20/imaging/wsdl</tds:Namespace>\n    <tds:XAddr>{}</tds:XAddr>\n{img_cap}    <tds:Version><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tds:Version>\n  </tds:Service>\n",
                escape_text(&self.imaging_xaddr)
            ));
        }
        if !self.events_xaddr.is_empty() {
            let evt_cap = if include_capability {
                "    <tds:Capabilities>\n      <tev:Capabilities xmlns:tev=\"http://www.onvif.org/ver10/events/wsdl\" WSSubscriptionPolicySupport=\"false\" WSPullPointSupport=\"true\" WSPausableSubscriptionManagerInterfaceSupport=\"false\" MaxNotificationProducers=\"1\" MaxPullPoints=\"16\" PersistentNotificationStorage=\"false\"/>\n    </tds:Capabilities>\n"
            } else {
                ""
            };
            services.push_str(&format!(
                "  <tds:Service>\n    <tds:Namespace>http://www.onvif.org/ver10/events/wsdl</tds:Namespace>\n    <tds:XAddr>{}</tds:XAddr>\n{evt_cap}    <tds:Version><tt:Major>2</tt:Major><tt:Minor>42</tt:Minor></tds:Version>\n  </tds:Service>\n",
                escape_text(&self.events_xaddr)
            ));
        }
        let xml = format!(
            "<tds:GetServicesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">\n{services}</tds:GetServicesResponse>",
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_service_capabilities(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tds:GetServiceCapabilitiesResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <tds:Capabilities>
    <tds:Network IPFilter="false" ZeroConfiguration="false" IPVersion6="false" DynDNS="false"/>
    <tds:Security TLS1.0="false" TLS1.1="false" TLS1.2="false" OnboardKeyGeneration="false" AccessPolicyConfig="false" DefaultAccessPolicy="true" Dot1X="false" RemoteUserHandling="false" X.509Token="false" SAMLToken="false" KerberosToken="false" UsernameToken="true" HttpDigest="false" RELToken="false"/>
    <tds:System DiscoveryResolve="true" DiscoveryBye="true" RemoteDiscovery="false" SystemBackup="false" SystemLogging="false" FirmwareUpgrade="false" HttpFirmwareUpgrade="false" HttpSystemBackup="false" HttpSystemLogging="false" HttpSupportInformation="false"/>
  </tds:Capabilities>
</tds:GetServiceCapabilitiesResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_wsdl_url(&self) -> Result<Bytes, SoapFault> {
        let xml = format!(
            r#"<tds:GetWsdlUrlResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <tds:WsdlUrl>{}?wsdl</tds:WsdlUrl>
</tds:GetWsdlUrlResponse>"#,
            escape_text(&self.xaddr)
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_discovery_mode(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tds:GetDiscoveryModeResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <tds:DiscoveryMode>Discoverable</tds:DiscoveryMode>
</tds:GetDiscoveryModeResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_network_protocols(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tds:GetNetworkProtocolsResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tds:NetworkProtocols>
    <tt:Name>HTTP</tt:Name>
    <tt:Enabled>true</tt:Enabled>
    <tt:Port>80</tt:Port>
  </tds:NetworkProtocols>
  <tds:NetworkProtocols>
    <tt:Name>RTSP</tt:Name>
    <tt:Enabled>true</tt:Enabled>
    <tt:Port>554</tt:Port>
  </tds:NetworkProtocols>
</tds:GetNetworkProtocolsResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_dns(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tds:GetDNSResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tds:DNSInformation>
    <tt:FromDHCP>true</tt:FromDHCP>
  </tds:DNSInformation>
</tds:GetDNSResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_network_default_gateway(&self) -> Result<Bytes, SoapFault> {
        let xml = r#"<tds:GetNetworkDefaultGatewayResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tds:NetworkGateway/>
</tds:GetNetworkDefaultGatewayResponse>"#;
        Ok(Bytes::from_static(xml.as_bytes()))
    }

    async fn handle_get_device_information(&self) -> Result<Bytes, SoapFault> {
        let info = self
            .svc
            .get_device_information()
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<tds:GetDeviceInformationResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <tds:Manufacturer>{}</tds:Manufacturer>
  <tds:Model>{}</tds:Model>
  <tds:FirmwareVersion>{}</tds:FirmwareVersion>
  <tds:SerialNumber>{}</tds:SerialNumber>
  <tds:HardwareId>{}</tds:HardwareId>
</tds:GetDeviceInformationResponse>"#,
            escape_text(&info.manufacturer),
            escape_text(&info.model),
            escape_text(&info.firmware_version),
            escape_text(&info.serial_number),
            escape_text(&info.hardware_id)
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_scopes(&self) -> Result<Bytes, SoapFault> {
        let mut scopes = self
            .svc
            .get_scopes()
            .await
            .map_err(|e| e.into_soap_fault())?;
        // devicemgmt.wsdl:696 requires minOccurs="1" on tds:Scopes.
        if scopes.is_empty() {
            scopes.push(crate::generated::types::Scope {
                scope_def: crate::generated::types::ScopeDefinition::Fixed,
                scope_item: "onvif://www.onvif.org/Profile/Streaming".into(),
            });
        }
        let mut items = String::new();
        for s in &scopes {
            let def = match s.scope_def {
                crate::generated::types::ScopeDefinition::Fixed => "Fixed",
                crate::generated::types::ScopeDefinition::Configurable => "Configurable",
            };
            items.push_str(&format!(
                "  <tds:Scopes>\n    <tt:ScopeDef>{}</tt:ScopeDef>\n    <tt:ScopeItem>{}</tt:ScopeItem>\n  </tds:Scopes>\n",
                def, escape_text(&s.scope_item)
            ));
        }
        let xml = format!(
            "<tds:GetScopesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">\n{}</tds:GetScopesResponse>",
            items
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_hostname(&self) -> Result<Bytes, SoapFault> {
        let info = self
            .svc
            .get_hostname()
            .await
            .map_err(|e| e.into_soap_fault())?;
        let name_el = match &info.name {
            Some(n) => format!("    <tt:Name>{}</tt:Name>\n", escape_text(n)),
            None => String::new(),
        };
        let xml = format!(
            r#"<tds:GetHostnameResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
  <tds:HostnameInformation>
    <tt:FromDHCP>{}</tt:FromDHCP>
{}  </tds:HostnameInformation>
</tds:GetHostnameResponse>"#,
            info.from_dhcp, name_el
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_network_interfaces(&self) -> Result<Bytes, SoapFault> {
        let ifaces = self
            .svc
            .get_network_interfaces()
            .await
            .map_err(|e| e.into_soap_fault())?;
        // devicemgmt.wsdl:1434 requires minOccurs="1" on tds:NetworkInterfaces.
        if ifaces.is_empty() {
            return Err(OnvifError::NoConfig("NetworkInterfaces".to_string()).into_soap_fault());
        }
        let mut iface_els = String::new();
        for iface in &ifaces {
            iface_els.push_str(&format!(
                r#"  <tds:NetworkInterfaces token="{token}">
    <tt:Enabled>{enabled}</tt:Enabled>
    <tt:Info>
      <tt:Name>{name}</tt:Name>
      <tt:HwAddress>{hw}</tt:HwAddress>
      <tt:MTU>{mtu}</tt:MTU>
    </tt:Info>
  </tds:NetworkInterfaces>
"#,
                token = escape_attr(&iface.token),
                enabled = iface.enabled,
                name = escape_text(&iface.name),
                hw = escape_text(&iface.hw_address),
                mtu = iface.mtu,
            ));
        }
        let xml = format!(
            "<tds:GetNetworkInterfacesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">\n{}</tds:GetNetworkInterfacesResponse>",
            iface_els
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_set_hostname(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let name = extract_text_ns(body, "Name", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if name.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing Name".into()).into_soap_fault());
        }
        self.svc
            .set_hostname(name)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:SetHostnameResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_set_scopes(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let scopes = extract_all_texts_ns(body, "Scopes", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        self.svc
            .set_scopes(scopes)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:SetScopesResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_add_scopes(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let scopes = extract_all_texts_ns(body, "ScopeItem", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if scopes.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing ScopeItem".into()).into_soap_fault());
        }
        self.svc
            .add_scopes(scopes)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:AddScopesResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_remove_scopes(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let scopes = extract_all_texts_ns(body, "ScopeItem", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if scopes.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing ScopeItem".into()).into_soap_fault());
        }
        let removed = self
            .svc
            .remove_scopes(scopes)
            .await
            .map_err(|e| e.into_soap_fault())?;
        let mut items = String::new();
        for s in &removed {
            items.push_str(&format!(
                "  <tds:ScopeItem>{}</tds:ScopeItem>\n",
                escape_text(s)
            ));
        }
        let xml = format!(
            "<tds:RemoveScopesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\">\n{items}</tds:RemoveScopesResponse>"
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_set_discovery_mode(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let mode = extract_text_ns(body, "DiscoveryMode", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if mode.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing DiscoveryMode".into()).into_soap_fault());
        }
        let discoverable = match mode.as_str() {
            "Discoverable" => true,
            "NonDiscoverable" => false,
            _ => {
                return Err(
                    OnvifError::InvalidArgs(format!("Invalid DiscoveryMode '{mode}'"))
                        .into_soap_fault(),
                );
            }
        };
        self.svc
            .set_discovery_mode(discoverable)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:SetDiscoveryModeResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_set_system_date_and_time(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let dt_type = extract_text_ns(body, "DateTimeType", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if dt_type != "Manual" && dt_type != "NTP" {
            return Err(
                OnvifError::InvalidArgs(format!("Invalid DateTimeType '{dt_type}'"))
                    .into_soap_fault(),
            );
        }
        let dst_raw =
            extract_text_ns(body, "DaylightSavings", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        let daylight_savings = match dst_raw.as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => {
                return Err(OnvifError::InvalidArgs(format!(
                    "Invalid DaylightSavings '{dst_raw}'"
                ))
                .into_soap_fault());
            }
        };
        let tz_raw = extract_text_ns(body, "TZ", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?;
        let tz = (!tz_raw.is_empty()).then_some(tz_raw);

        // Parse optional UTCDateTime components when provided.
        let year_str = extract_text_ns(body, "Year", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?;
        let utc_datetime = if !year_str.is_empty() {
            let y: i32 = year_str
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Year".into()).into_soap_fault())?;
            let mo: u32 = extract_text_ns(body, "Month", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Month".into()).into_soap_fault())?;
            let d: u32 = extract_text_ns(body, "Day", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Day".into()).into_soap_fault())?;
            let h: u32 = extract_text_ns(body, "Hour", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Hour".into()).into_soap_fault())?;
            let mi: u32 = extract_text_ns(body, "Minute", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Minute".into()).into_soap_fault())?;
            let s: u32 = extract_text_ns(body, "Second", &[ONVIF_SCHEMA_NS, ONVIF_DEVICE_NS])?
                .parse()
                .map_err(|_| OnvifError::InvalidArgs("Invalid Second".into()).into_soap_fault())?;
            let dt = chrono::Utc
                .with_ymd_and_hms(y, mo, d, h, mi, s)
                .single()
                .ok_or_else(|| {
                    OnvifError::InvalidArgs("Invalid UTCDateTime".into()).into_soap_fault()
                })?;
            Some(dt)
        } else {
            None
        };

        self.svc
            .set_system_date_and_time(dt_type, daylight_savings, tz, utc_datetime)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:SetSystemDateAndTimeResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_system_reboot(&self) -> Result<Bytes, SoapFault> {
        let msg = self
            .svc
            .system_reboot()
            .await
            .map_err(|e| e.into_soap_fault())?;
        let xml = format!(
            r#"<tds:SystemRebootResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
  <tds:Message>{}</tds:Message>
</tds:SystemRebootResponse>"#,
            escape_text(&msg)
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_users(&self) -> Result<Bytes, SoapFault> {
        let users = self
            .svc
            .get_users()
            .await
            .map_err(|e| e.into_soap_fault())?;
        // ONVIF Device Management §8.5.10: Password MUST NOT be returned in GetUsersResponse.
        let mut user_els = String::new();
        for u in &users {
            user_els.push_str(&format!(
                r#"  <tds:User>
    <tt:Username>{}</tt:Username>
    <tt:UserLevel>{}</tt:UserLevel>
  </tds:User>
"#,
                escape_text(&u.username),
                u.level.as_onvif_str(),
            ));
        }
        let xml = format!(
            "<tds:GetUsersResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">\n{user_els}</tds:GetUsersResponse>"
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_create_users(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let users = parse_users_from_body(body)?;
        if users.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing User".into()).into_soap_fault());
        }
        self.svc
            .create_users(users)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:CreateUsersResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_delete_users(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let usernames =
            extract_all_texts_ns(body, "Username", &[ONVIF_DEVICE_NS, ONVIF_SCHEMA_NS])?;
        if usernames.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing Username".into()).into_soap_fault());
        }
        self.svc
            .delete_users(usernames)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:DeleteUsersResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }

    async fn handle_set_user(&self, body: &Bytes) -> Result<Bytes, SoapFault> {
        let users = parse_users_from_body(body)?;
        if users.is_empty() {
            return Err(OnvifError::InvalidArgs("Missing User".into()).into_soap_fault());
        }
        self.svc
            .set_user(users)
            .await
            .map_err(|e| e.into_soap_fault())?;
        Ok(Bytes::from_static(
            br#"<tds:SetUserResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        ))
    }
}

/// Parse repeated `<tds:User>` elements (`<tt:Username>`, optional `<tt:Password>`, `<tt:UserLevel>`).
fn parse_users_from_body(body: &Bytes) -> Result<Vec<OnvifUser>, SoapFault> {
    let mut reader = NsReader::from_reader(body.as_ref());
    let mut users = Vec::new();
    let mut in_user = false;
    let mut cur_field: Option<&'static str> = None;
    let mut cur_buf = String::new();
    let mut username: Option<String> = None;
    let mut password: String = String::new();
    let mut level: Option<UserLevel> = None;

    loop {
        match reader
            .read_resolved_event()
            .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?
        {
            (_, Event::Start(e)) => {
                let ln = e.local_name();
                let local = std::str::from_utf8(ln.as_ref()).unwrap_or("");
                if !in_user && local == "User" {
                    in_user = true;
                    username = None;
                    password.clear();
                    level = None;
                } else if in_user {
                    cur_field = match local {
                        "Username" => Some("Username"),
                        "Password" => Some("Password"),
                        "UserLevel" => Some("UserLevel"),
                        _ => None,
                    };
                    cur_buf.clear();
                }
            }
            (_, Event::Text(e)) if cur_field.is_some() => {
                if let Ok(s) = std::str::from_utf8(e.as_ref()) {
                    cur_buf.push_str(s);
                }
            }
            (_, Event::GeneralRef(e)) if cur_field.is_some() => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    cur_buf.push(ch);
                } else if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(raw) {
                        cur_buf.push_str(resolved);
                    }
                }
            }
            (_, Event::End(e)) => {
                let ln = e.local_name();
                let local = std::str::from_utf8(ln.as_ref()).unwrap_or("");
                if in_user && local == "User" {
                    let u = username.take().ok_or_else(|| {
                        OnvifError::InvalidArgs("Missing Username in User".into()).into_soap_fault()
                    })?;
                    let lv = level.take().ok_or_else(|| {
                        OnvifError::InvalidArgs("Missing UserLevel in User".into())
                            .into_soap_fault()
                    })?;
                    users.push(OnvifUser {
                        username: u,
                        password: std::mem::take(&mut password),
                        level: lv,
                    });
                    in_user = false;
                } else if let Some(field) = cur_field.take() {
                    match field {
                        "Username" => username = Some(cur_buf.trim().to_string()),
                        "Password" => password = cur_buf.clone(),
                        "UserLevel" => {
                            level = Some(UserLevel::from_onvif_str(&cur_buf).ok_or_else(|| {
                                OnvifError::InvalidArgs(format!(
                                    "Invalid UserLevel '{}'",
                                    cur_buf.trim()
                                ))
                                .into_soap_fault()
                            })?);
                        }
                        _ => {}
                    }
                }
            }
            (_, Event::Eof) => break,
            _ => {}
        }
    }
    Ok(users)
}
