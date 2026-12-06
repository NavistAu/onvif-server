//! ONVIF Access Classes and User Levels (ONVIF Core Spec §5.9).

use std::fmt;

/// ONVIF user access level (`tt:UserLevel`), ordered from least to most privileged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UserLevel {
    Anonymous = 0,
    User = 1,
    Operator = 2,
    Administrator = 3,
}

impl UserLevel {
    /// Return the ONVIF `tt:UserLevel` XML enumeration string.
    pub fn as_onvif_str(self) -> &'static str {
        match self {
            UserLevel::Anonymous => "Anonymous",
            UserLevel::User => "User",
            UserLevel::Operator => "Operator",
            UserLevel::Administrator => "Administrator",
        }
    }

    /// Parse an ONVIF `tt:UserLevel` XML enumeration string.
    pub fn from_onvif_str(s: &str) -> Option<Self> {
        match s.trim() {
            "Anonymous" => Some(UserLevel::Anonymous),
            "User" => Some(UserLevel::User),
            "Operator" => Some(UserLevel::Operator),
            "Administrator" => Some(UserLevel::Administrator),
            _ => None,
        }
    }
}

impl fmt::Display for UserLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_onvif_str())
    }
}

/// A configured ONVIF user account (username, plaintext password, and access level).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnvifUser {
    pub username: String,
    pub password: String,
    pub level: UserLevel,
}

/// Return the minimum ONVIF [`UserLevel`] required to invoke the named WSDL operation
/// per ONVIF Core Spec §5.9 (PRE_AUTH → Anonymous, READ_SYSTEM/READ_MEDIA → User,
/// ACTUATE/WRITE_MEDIA → Operator, WRITE_SYSTEM/READ_SYSTEM_SECRET → Administrator).
pub fn required_access_level(operation: &str) -> UserLevel {
    match operation {
        // PRE_AUTH
        "GetSystemDateAndTime"
        | "GetServices"
        | "GetCapabilities"
        | "GetServiceCapabilities"
        | "GetWsdlUrl" => UserLevel::Anonymous,

        // READ_SYSTEM / READ_MEDIA / READ_EVENTS
        "GetDeviceInformation"
        | "GetHostname"
        | "GetScopes"
        | "GetNetworkInterfaces"
        | "GetNetworkProtocols"
        | "GetDNS"
        | "GetNetworkDefaultGateway"
        | "GetDiscoveryMode"
        | "GetProfiles"
        | "GetProfile"
        | "GetVideoSources"
        | "GetVideoSourceConfigurations"
        | "GetVideoSourceConfiguration"
        | "GetVideoSourceConfigurationOptions"
        | "GetCompatibleVideoSourceConfigurations"
        | "GetVideoEncoderConfigurations"
        | "GetVideoEncoderConfiguration"
        | "GetVideoEncoderConfigurationOptions"
        | "GetCompatibleVideoEncoderConfigurations"
        | "GetStreamUri"
        | "GetSnapshotUri"
        | "GetNodes"
        | "GetNode"
        | "GetConfigurations"
        | "GetConfiguration"
        | "GetConfigurationOptions"
        | "GetStatus"
        | "GetPresets"
        | "GetImagingSettings"
        | "GetOptions"
        | "GetEventProperties"
        | "CreatePullPointSubscription"
        | "PullMessages"
        | "Renew"
        | "Unsubscribe"
        | "SetSynchronizationPoint" => UserLevel::User,

        // ACTUATE / WRITE_MEDIA
        "AbsoluteMove"
        | "RelativeMove"
        | "ContinuousMove"
        | "Stop"
        | "SetPreset"
        | "GotoPreset"
        | "RemovePreset"
        | "SetImagingSettings"
        | "CreateProfile"
        | "DeleteProfile"
        | "AddVideoSourceConfiguration"
        | "RemoveVideoSourceConfiguration"
        | "AddVideoEncoderConfiguration"
        | "RemoveVideoEncoderConfiguration"
        | "SetVideoEncoderConfiguration"
        | "SetVideoSourceConfiguration" => UserLevel::Operator,

        // WRITE_SYSTEM / READ_SYSTEM_SECRET (and default for unknown/admin ops)
        _ => UserLevel::Administrator,
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    fn proof_user_level_total_order_and_string_bijection() {
        let idx: u8 = kani::any();
        kani::assume(idx < 4);
        let level = match idx {
            0 => UserLevel::Anonymous,
            1 => UserLevel::User,
            2 => UserLevel::Operator,
            _ => UserLevel::Administrator,
        };
        assert_eq!(UserLevel::from_onvif_str(level.as_onvif_str()), Some(level));
        assert!(UserLevel::Anonymous < UserLevel::User);
        assert!(UserLevel::User < UserLevel::Operator);
        assert!(UserLevel::Operator < UserLevel::Administrator);
    }
}
