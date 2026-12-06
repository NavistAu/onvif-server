use crate::auth::OnvifUser;
use crate::error::{not_implemented, OnvifError};
use crate::generated::types::{
    DeviceInfo, HostnameInformation, NetworkInterface, Scope, ScopeDefinition,
};
use async_trait::async_trait;

/// ONVIF Device Management Service (Profile S core).
///
/// All methods default to sensible values or `not_implemented()` — implementors
/// override only the operations their device supports. Trait is object-safe:
/// store as `Arc<dyn DeviceService>`.
///
/// NOTE: GetCapabilities and GetServices are framework-level — the handler
/// constructs those internally from the bound xaddr. Do NOT add them to this trait.
#[async_trait]
pub trait DeviceService: Send + Sync + 'static {
    /// Returns the current UTC time. Defaults to `chrono::Utc::now()`.
    async fn get_system_date_and_time(&self) -> Result<chrono::DateTime<chrono::Utc>, OnvifError> {
        Ok(chrono::Utc::now())
    }

    /// Returns manufacturer, model, firmware version, serial number, hardware ID.
    async fn get_device_information(&self) -> Result<DeviceInfo, OnvifError> {
        not_implemented()
    }

    /// Returns the scopes used for WS-Discovery advertisement.
    async fn get_scopes(&self) -> Result<Vec<Scope>, OnvifError> {
        Ok(vec![
            Scope {
                scope_def: ScopeDefinition::Fixed,
                scope_item: "onvif://www.onvif.org/type/video_encoder".into(),
            },
            Scope {
                scope_def: ScopeDefinition::Fixed,
                scope_item: "onvif://www.onvif.org/Profile/Streaming".into(),
            },
        ])
    }

    /// Returns the hostname of the device.
    async fn get_hostname(&self) -> Result<HostnameInformation, OnvifError> {
        Ok(HostnameInformation {
            from_dhcp: false,
            name: Some("onvif-device".into()),
        })
    }

    /// Returns network interface configurations.
    async fn get_network_interfaces(&self) -> Result<Vec<NetworkInterface>, OnvifError> {
        not_implemented()
    }

    /// Sets the device hostname (`SetHostname`).
    async fn set_hostname(&self, _name: String) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Replaces all configurable discovery scopes (`SetScopes`).
    async fn set_scopes(&self, _scopes: Vec<String>) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Adds configurable discovery scopes (`AddScopes`).
    async fn add_scopes(&self, _scopes: Vec<String>) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Removes configurable discovery scopes, returning the removed items (`RemoveScopes`).
    async fn remove_scopes(&self, _scopes: Vec<String>) -> Result<Vec<String>, OnvifError> {
        not_implemented()
    }

    /// Sets the WS-Discovery mode (`SetDiscoveryMode`: true = Discoverable, false = NonDiscoverable).
    async fn set_discovery_mode(&self, _discoverable: bool) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Sets the system date/time configuration (`SetSystemDateAndTime`).
    async fn set_system_date_and_time(
        &self,
        _date_time_type: String,
        _daylight_savings: bool,
        _tz: Option<String>,
        _utc_datetime: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Reboots the device and returns a status message (`SystemReboot`).
    async fn system_reboot(&self) -> Result<String, OnvifError> {
        not_implemented()
    }

    /// Lists device users (passwords are never emitted in `GetUsersResponse`).
    async fn get_users(&self) -> Result<Vec<OnvifUser>, OnvifError> {
        not_implemented()
    }

    /// Creates one or more device user accounts (`CreateUsers`).
    async fn create_users(&self, _users: Vec<OnvifUser>) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Deletes one or more device user accounts by username (`DeleteUsers`).
    async fn delete_users(&self, _usernames: Vec<String>) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Updates one or more existing device user accounts (`SetUser`).
    async fn set_user(&self, _users: Vec<OnvifUser>) -> Result<(), OnvifError> {
        not_implemented()
    }
}
