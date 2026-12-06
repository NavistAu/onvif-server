use crate::constants::{PROFILE_TOKEN, VIDEO_SOURCE_TOKEN};
use crate::error::{not_implemented, OnvifError};
use crate::generated::types::{
    MediaProfile, VideoEncoderConfiguration, VideoSourceConfiguration,
};
use async_trait::async_trait;

/// ONVIF Media Service (Profile S).
///
/// Implement [`profiles`][MediaService::profiles] to advertise the profiles your
/// device actually supports. The default returns a single 1920×1080 H264 profile
/// so existing implementations continue to work unchanged.
///
/// Implement [`get_stream_uri`][MediaService::get_stream_uri] and
/// [`get_snapshot_uri`][MediaService::get_snapshot_uri] to supply URIs for
/// specific profile tokens.
#[async_trait]
pub trait MediaService: Send + Sync + 'static {
    /// Returns the media profiles this device supports.
    ///
    /// Override to expose multiple profiles or non-default resolutions/encoders.
    /// The default returns the single 1920×1080 H264 profile used by the
    /// static implementation, preserving backward compatibility.
    fn profiles(&self) -> Vec<MediaProfile> {
        vec![MediaProfile {
            token: PROFILE_TOKEN.to_string(),
            name: "MainProfile".to_string(),
            video_source_token: VIDEO_SOURCE_TOKEN.to_string(),
            width: 1920,
            height: 1080,
            encoding: "H264".to_string(),
            framerate: 30,
            bitrate: 4096,
        }]
    }

    /// Returns the RTSP streaming URI for the given profile token.
    async fn get_stream_uri(&self, _profile_token: &str) -> Result<String, OnvifError> {
        not_implemented()
    }

    /// Returns the HTTP snapshot URI for the given profile token.
    async fn get_snapshot_uri(&self, _profile_token: &str) -> Result<String, OnvifError> {
        not_implemented()
    }

    /// Creates a new dynamic media profile (`CreateProfile`).
    async fn create_profile(
        &self,
        _name: String,
        _token: Option<String>,
    ) -> Result<MediaProfile, OnvifError> {
        not_implemented()
    }

    /// Deletes a dynamic media profile by token (`DeleteProfile`).
    async fn delete_profile(&self, _profile_token: String) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Associates a video source configuration with a profile (`AddVideoSourceConfiguration`).
    async fn add_video_source_configuration(
        &self,
        _profile_token: String,
        _config_token: String,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Removes the video source configuration from a profile (`RemoveVideoSourceConfiguration`).
    async fn remove_video_source_configuration(
        &self,
        _profile_token: String,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Associates a video encoder configuration with a profile (`AddVideoEncoderConfiguration`).
    async fn add_video_encoder_configuration(
        &self,
        _profile_token: String,
        _config_token: String,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Removes the video encoder configuration from a profile (`RemoveVideoEncoderConfiguration`).
    async fn remove_video_encoder_configuration(
        &self,
        _profile_token: String,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Updates a video encoder configuration (`SetVideoEncoderConfiguration`).
    async fn set_video_encoder_configuration(
        &self,
        _config: VideoEncoderConfiguration,
        _force_persistence: bool,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Updates a video source configuration (`SetVideoSourceConfiguration`).
    async fn set_video_source_configuration(
        &self,
        _config: VideoSourceConfiguration,
        _force_persistence: bool,
    ) -> Result<(), OnvifError> {
        not_implemented()
    }
}
