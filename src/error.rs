use soap_server::fault::{SoapFault, SoapSubcode};

/// ONVIF error namespace URI (`ter:`).
pub const ONVIF_ERROR_NS: &str = "http://www.onvif.org/ver10/error";

/// ONVIF-specific error type that maps to SOAP 1.2 faults with standard ONVIF
/// `<env:Code><env:Subcode><env:Value xmlns:ter="http://www.onvif.org/ver10/error">ter:...</env:Value>`
/// hierarchy per ONVIF Core Specification §5.10.2 / §5.12.
#[derive(Debug, thiserror::Error)]
pub enum OnvifError {
    /// The requested action has not yet been implemented (`env:Receiver` / `ter:ActionNotSupported`).
    #[error("Action not implemented")]
    NotImplemented,
    /// The caller supplied an invalid argument value (`env:Sender` / `ter:InvalidArgVal`).
    #[error("Invalid argument: {0}")]
    InvalidArgument(String),
    /// The request arguments are malformed or missing (`env:Sender` / `ter:InvalidArgs`).
    #[error("Invalid arguments: {0}")]
    InvalidArgs(String),
    /// The device does not support the requested action (`env:Receiver` / `ter:ActionNotSupported`).
    #[error("Action not supported")]
    ActionNotSupported,
    /// Caller is not authorized for this operation (`env:Sender` / `ter:NotAuthorized`).
    #[error("Not authorized")]
    NotAuthorized,
    /// The requested media profile token does not exist (`env:Sender` / `ter:InvalidArgVal` → `ter:NoProfile`).
    #[error("No such profile: {0}")]
    NoProfile(String),
    /// The requested configuration or capability category does not exist (`env:Sender` / `ter:InvalidArgVal` → `ter:NoConfig`).
    #[error("No such configuration: {0}")]
    NoConfig(String),
    /// The requested video/audio source token does not exist (`env:Sender` / `ter:InvalidArgVal` → `ter:NoSource`).
    #[error("No such source: {0}")]
    NoSource(String),
    /// The requested entity (e.g. PTZ node/preset) does not exist (`env:Sender` / `ter:InvalidArgVal` → `ter:NoEntity`).
    #[error("No such entity: {0}")]
    NoEntity(String),
    /// The requested PTZ coordinate space URI is not supported (`env:Sender` / `ter:InvalidArgVal` → `ter:SpaceNotSupported`).
    #[error("Space not supported: {0}")]
    SpaceNotSupported(String),
    /// Maximum number of presets reached (`env:Receiver` / `ter:Action` → `ter:TooManyPresets`).
    #[error("Too many presets")]
    TooManyPresets,
}

fn ter(local: &str) -> SoapSubcode {
    SoapSubcode::new("ter", ONVIF_ERROR_NS, local)
}

impl OnvifError {
    /// Convert this error into a spec-compliant SOAP 1.2 `SoapFault` with standard
    /// ONVIF `<env:Subcode>` hierarchy (`ter:*`).
    pub fn into_soap_fault(self) -> SoapFault {
        match self {
            OnvifError::NotImplemented | OnvifError::ActionNotSupported => {
                SoapFault::receiver("Action not supported")
                    .with_subcode(ter("ActionNotSupported"))
            }
            OnvifError::InvalidArgument(msg) => {
                SoapFault::sender(msg).with_subcode(ter("InvalidArgVal"))
            }
            OnvifError::InvalidArgs(msg) => {
                SoapFault::sender(msg).with_subcode(ter("InvalidArgs"))
            }
            OnvifError::NotAuthorized => SoapFault::sender("Not authorized")
                .with_subcode(ter("NotAuthorized"))
                .with_http_status(401),
            OnvifError::NoProfile(tok) => SoapFault::sender(format!("Profile not found: {tok}"))
                .with_subcode(ter("InvalidArgVal").with_subcode(ter("NoProfile"))),
            OnvifError::NoConfig(cfg) => {
                SoapFault::sender(format!("Configuration not found: {cfg}"))
                    .with_subcode(ter("InvalidArgVal").with_subcode(ter("NoConfig")))
            }
            OnvifError::NoSource(src) => SoapFault::sender(format!("Source not found: {src}"))
                .with_subcode(ter("InvalidArgVal").with_subcode(ter("NoSource"))),
            OnvifError::NoEntity(ent) => SoapFault::sender(format!("Entity not found: {ent}"))
                .with_subcode(ter("InvalidArgVal").with_subcode(ter("NoEntity"))),
            OnvifError::SpaceNotSupported(space) => {
                SoapFault::sender(format!("Space not supported: {space}"))
                    .with_subcode(ter("InvalidArgVal").with_subcode(ter("SpaceNotSupported")))
            }
            OnvifError::TooManyPresets => SoapFault::receiver("Too many presets")
                .with_subcode(ter("Action").with_subcode(ter("TooManyPresets"))),
        }
    }
}

/// Convenience function returning `Err(OnvifError::NotImplemented)`.
///
/// Service trait implementations use this as a one-liner stub until the
/// real implementation is added.
pub fn not_implemented<T>() -> Result<T, OnvifError> {
    Err(OnvifError::NotImplemented)
}
