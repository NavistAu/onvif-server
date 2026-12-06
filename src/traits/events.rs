use crate::error::{not_implemented, OnvifError};
use async_trait::async_trait;
use chrono::{DateTime, Utc};

/// An ONVIF event notification serialized into `<wsnt:NotificationMessage>` by `PullMessages`.
#[derive(Debug, Clone)]
pub struct OnvifEvent {
    /// Concrete ONVIF topic path (e.g. `"tns1:RuleEngine/CellMotionDetector/Motion"`).
    pub topic: String,
    /// Optional `PropertyOperation` attribute (`"Initialized"`, `"Changed"`, or `"Deleted"`).
    pub property_operation: Option<String>,
    /// `<tt:Source><tt:SimpleItem Name="..." Value="..."/></tt:Source>` entries.
    pub source: Vec<(String, String)>,
    /// `<tt:Data><tt:SimpleItem Name="..." Value="..."/></tt:Data>` entries.
    pub data: Vec<(String, String)>,
    /// Event timestamp in UTC.
    pub utc_time: DateTime<Utc>,
}

/// ONVIF Event Service (WS-BaseNotification pull-point pattern).
///
/// Object-safe: store as `Arc<dyn EventService>`.
#[async_trait]
pub trait EventService: Send + Sync + 'static {
    /// Returns all event topic namespaces supported by this device.
    async fn get_event_properties(&self) -> Result<(), OnvifError> {
        not_implemented()
    }

    /// Optional broadcast receiver for live event notifications.
    ///
    /// When this returns `Some(rx)`, `PullMessages` will deliver queued events as
    /// `<wsnt:NotificationMessage>` elements and long-poll up to the requested `Timeout`
    /// when no events are immediately pending. When `None` (default), `PullMessages`
    /// returns immediately with no messages.
    fn subscribe(&self) -> Option<tokio::sync::broadcast::Receiver<OnvifEvent>> {
        None
    }

    /// Optional property-state events enqueued when `SetSynchronizationPoint` is called
    /// (ONVIF Core Spec §9.5.3).
    async fn synchronization_events(&self) -> Vec<OnvifEvent> {
        Vec::new()
    }
}
