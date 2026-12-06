/// Token for the single media profile exposed by this device.
/// Used in GetProfiles, GetStreamUri, and all PTZ operations.
pub const PROFILE_TOKEN: &str = "profile_0";

/// Token for the single video source.
/// Referenced in VideoSourceConfiguration elements.
pub const VIDEO_SOURCE_TOKEN: &str = "video_src_0";

/// Token for the PTZ node describing the physical PTZ capabilities.
/// Referenced in GetNodes and GetNode responses.
pub const PTZ_NODE_TOKEN: &str = "ptz_node_0";

/// Token for the PTZ configuration attached to the media profile.
/// Used in GetConfiguration and PTZ service move operations.
pub const PTZ_CONFIG_TOKEN: &str = "ptz_cfg_0";

/// ONVIF PTZ relative translation space URI for field-of-view relative moves.
pub const TRANSLATION_SPACE_FOV: &str =
    "http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationSpaceFov";

/// ONVIF PTZ generic relative Pan/Tilt translation space URI.
pub const TRANSLATION_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationGenericSpace";

/// ONVIF PTZ generic continuous Pan/Tilt velocity space URI (mandatory per `onvif.xsd`).
pub const VELOCITY_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/PanTiltSpaces/VelocityGenericSpace";

/// ONVIF PTZ generic absolute Pan/Tilt position space URI.
pub const POSITION_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace";

/// ONVIF PTZ generic Pan/Tilt speed space URI.
pub const SPEED_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/PanTiltSpaces/GenericSpeedSpace";

/// ONVIF PTZ generic continuous Zoom velocity space URI.
pub const ZOOM_VELOCITY_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/ZoomSpaces/VelocityGenericSpace";

/// ONVIF PTZ generic relative Zoom translation space URI.
pub const ZOOM_TRANSLATION_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/ZoomSpaces/TranslationGenericSpace";

/// ONVIF PTZ generic absolute Zoom position space URI.
pub const ZOOM_POSITION_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/ZoomSpaces/PositionGenericSpace";

/// ONVIF PTZ generic Zoom speed space URI.
pub const ZOOM_SPEED_GENERIC_SPACE: &str =
    "http://www.onvif.org/ver10/tptz/ZoomSpaces/ZoomGenericSpeedSpace";

/// Token for the single video encoder configuration.
pub const VIDEO_ENCODER_TOKEN: &str = "video_enc_0";
