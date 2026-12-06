use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::{escape_attr, escape_text, SoapFault, SoapHandler};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::OnvifError;
use crate::service::xml_util::extract_text_ns;
use crate::traits::events::OnvifEvent;
use crate::traits::EventService;

/// ONVIF namespaces accepted for event request elements.
const ONVIF_EVENTS_NS: &[u8] = b"http://www.onvif.org/ver10/events/wsdl";
const ONVIF_SCHEMA_NS: &[u8] = b"http://www.onvif.org/ver10/schema";
/// WS-BaseNotification namespace (used for InitialTerminationTime, TerminationTime, Renew, Unsubscribe).
const WSNT_NS: &[u8] = b"http://docs.oasis-open.org/wsn/b-2";

/// Default subscription lifetime in seconds when no `InitialTerminationTime` is provided.
const DEFAULT_SUBSCRIPTION_SECS: i64 = 60;
/// Maximum concurrent PullPoint subscriptions (prevents unbounded memory growth).
const MAX_PULL_POINTS: usize = 64;

struct SubscriptionInfo {
    termination_time: DateTime<Utc>,
    lifetime: Duration,
    pending: Arc<tokio::sync::Mutex<VecDeque<OnvifEvent>>>,
    rx: Option<Arc<tokio::sync::Mutex<broadcast::Receiver<OnvifEvent>>>>,
}

pub struct EventServiceHandler {
    pub(crate) svc: Arc<dyn EventService>,
    pub(crate) xaddr: String,
    subscriptions: Arc<Mutex<HashMap<String, SubscriptionInfo>>>,
}

impl EventServiceHandler {
    pub fn new(svc: Arc<dyn EventService>, xaddr: impl Into<String>) -> Self {
        Self {
            svc,
            xaddr: xaddr.into(),
            subscriptions: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

#[async_trait]
impl SoapHandler for EventServiceHandler {
    async fn handle(&self, body: Bytes) -> Result<Bytes, SoapFault> {
        self.handle_with_headers(body, &[]).await
    }

    async fn handle_with_headers(
        &self,
        body: Bytes,
        headers: &[Bytes],
    ) -> Result<Bytes, SoapFault> {
        let op = extract_local_name(&body)?;
        match op.as_str() {
            "GetServiceCapabilities" => self.handle_get_service_capabilities().await,
            "GetEventProperties" => self.handle_get_event_properties().await,
            "CreatePullPointSubscription" => {
                self.handle_create_pull_point_subscription(&body).await
            }
            "PullMessages" => self.handle_pull_messages(&body, headers).await,
            "SetSynchronizationPoint" => {
                self.handle_set_synchronization_point(&body, headers).await
            }
            "Renew" => self.handle_renew(&body, headers).await,
            "Unsubscribe" => self.handle_unsubscribe(&body, headers).await,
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
        &[ONVIF_EVENTS_NS, ONVIF_SCHEMA_NS, WSNT_NS],
    )
}

fn resource_unknown_fault(now: DateTime<Utc>) -> SoapFault {
    let ts = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let detail = format!(
        r#"<wsrf-r:ResourceUnknownFault xmlns:wsrf-r="http://docs.oasis-open.org/wsrf/r-2" xmlns:wsrf-bf="http://docs.oasis-open.org/wsrf/bf-2"><wsrf-bf:Timestamp>{ts}</wsrf-bf:Timestamp></wsrf-r:ResourceUnknownFault>"#
    );
    SoapFault::sender("Subscription not found").with_detail_xml(detail)
}

fn unacceptable_termination_time_fault(now: DateTime<Utc>, is_initial: bool) -> SoapFault {
    let ts = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let tag = if is_initial {
        "UnacceptableInitialTerminationTimeFault"
    } else {
        "UnacceptableTerminationTimeFault"
    };
    let detail = format!(
        r#"<wsnt:{tag} xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:wsrf-bf="http://docs.oasis-open.org/wsrf/bf-2"><wsrf-bf:Timestamp>{ts}</wsrf-bf:Timestamp></wsnt:{tag}>"#
    );
    SoapFault::sender("Unacceptable termination time").with_detail_xml(detail)
}

fn pull_messages_fault(reason: &str) -> SoapFault {
    let detail = r#"<tev:PullMessagesFaultResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:MaxTimeout>PT60S</tev:MaxTimeout><tev:MaxMessageLimit>100</tev:MaxMessageLimit></tev:PullMessagesFaultResponse>"#;
    SoapFault::sender(reason).with_detail_xml(detail)
}

/// Resolve the SubscriptionId for PullMessages / Renew / Unsubscribe / SetSynchronizationPoint.
///
/// 1. WS-Addressing ReferenceParameters (`<tev:SubscriptionId>` echoed in `<env:Header>`)
/// 2. WS-Addressing `<wsa:To>` header containing `?sub=<id>`
/// 3. Body `<SubscriptionId>` fallback (backwards compat).
fn resolve_subscription_id(body: &Bytes, headers: &[Bytes]) -> Result<String, SoapFault> {
    const WSA5_NS: &[u8] = b"http://www.w3.org/2005/08/addressing";
    const WSA4_NS: &[u8] = b"http://schemas.xmlsoap.org/ws/2004/08/addressing";

    for header in headers {
        if let Ok(id) = extract_text_ns(
            header,
            "SubscriptionId",
            &[ONVIF_EVENTS_NS, ONVIF_SCHEMA_NS],
        ) {
            if !id.is_empty() {
                return Ok(id);
            }
        }
        if let Ok(to_url) = extract_text_ns(header, "To", &[WSA5_NS, WSA4_NS]) {
            if let Some((_, query)) = to_url.split_once('?') {
                for pair in query.split('&') {
                    if let Some(sub) = pair.strip_prefix("sub=") {
                        if !sub.is_empty() {
                            return Ok(sub.to_string());
                        }
                    }
                }
            }
        }
    }

    extract_text_element(body, "SubscriptionId")
}

/// Parse an `InitialTerminationTime` / `TerminationTime` value into a positive `Duration`.
fn parse_termination_time(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('P') {
        return parse_iso8601_duration(trimmed);
    }

    if let Ok(absolute) = trimmed.parse::<DateTime<Utc>>() {
        let delta = absolute.signed_duration_since(now);
        if delta > Duration::zero() {
            return Some(delta);
        }
        return None;
    }

    None
}

/// Strictly parse positive ISO 8601 durations: `P[nY][nM][nD][T[nH][nM][n[.f]S]]`.
/// Rejects `"P"`, `"PT"`, negative numbers, garbage prefixes, non-numeric fractions,
/// and arithmetic overflow.
fn parse_iso8601_duration(s: &str) -> Option<Duration> {
    let s = s.strip_prefix('P')?;
    if s.is_empty() {
        return None;
    }

    let (date_part, time_part) = if let Some(t) = s.split_once('T') {
        if t.1.is_empty() {
            return None; // "PT" or "P1DT" with nothing after 'T' is invalid xs:duration
        }
        (t.0, Some(t.1))
    } else {
        (s, None)
    };

    let mut total_secs: i64 = 0;
    let mut found_any = false;

    let mut rem_date = date_part;
    if let Some(y) = consume_duration_field(&mut rem_date, 'Y')? {
        found_any = true;
        total_secs = total_secs.checked_add(y.checked_mul(365 * 86400)?)?;
    }
    if let Some(m) = consume_duration_field(&mut rem_date, 'M')? {
        found_any = true;
        total_secs = total_secs.checked_add(m.checked_mul(30 * 86400)?)?;
    }
    if let Some(d) = consume_duration_field(&mut rem_date, 'D')? {
        found_any = true;
        total_secs = total_secs.checked_add(d.checked_mul(86400)?)?;
    }
    if !rem_date.is_empty() {
        return None;
    }

    if let Some(time) = time_part {
        let mut rem_time = time;
        if let Some(h) = consume_duration_field(&mut rem_time, 'H')? {
            found_any = true;
            total_secs = total_secs.checked_add(h.checked_mul(3600)?)?;
        }
        if let Some(m) = consume_duration_field(&mut rem_time, 'M')? {
            found_any = true;
            total_secs = total_secs.checked_add(m.checked_mul(60)?)?;
        }
        if let Some(sec) = consume_duration_seconds(&mut rem_time)? {
            found_any = true;
            total_secs = total_secs.checked_add(sec)?;
        }
        if !rem_time.is_empty() {
            return None;
        }
    }

    if !found_any || total_secs <= 0 {
        return None;
    }

    Some(Duration::seconds(total_secs))
}

/// Consume an optional `<non-negative-integer><designator>` from `*s`.
/// Returns `Ok(Some(n))` if found, `Ok(None)` if absent, `Err`/`None` outer on malformed digits.
fn consume_duration_field(s: &mut &str, designator: char) -> Option<Option<i64>> {
    if let Some(pos) = s.find(designator) {
        let num_str = &s[..pos];
        if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: i64 = num_str.parse().ok()?;
        *s = &s[pos + designator.len_utf8()..];
        Some(Some(n))
    } else {
        Some(None)
    }
}

/// Consume optional `<non-negative-int>[.<digits>]S` from `*s`.
fn consume_duration_seconds(s: &mut &str) -> Option<Option<i64>> {
    if let Some(pos) = s.find('S') {
        let num_str = &s[..pos];
        if num_str.is_empty() {
            return None;
        }
        let n: i64 = if let Some((int_part, frac_part)) = num_str.split_once('.') {
            if int_part.is_empty()
                || frac_part.is_empty()
                || !int_part.bytes().all(|b| b.is_ascii_digit())
                || !frac_part.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            int_part.parse().ok()?
        } else {
            if !num_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num_str.parse().ok()?
        };
        *s = &s[pos + 1..];
        Some(Some(n))
    } else {
        Some(None)
    }
}

impl EventServiceHandler {
    async fn handle_get_service_capabilities(&self) -> Result<Bytes, SoapFault> {
        let xml = format!(
            r#"<tev:GetServiceCapabilitiesResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl">
  <tev:Capabilities WSSubscriptionPolicySupport="false" WSPullPointSupport="true" WSPausableSubscriptionManagerInterfaceSupport="false" MaxNotificationProducers="1" MaxPullPoints="{MAX_PULL_POINTS}" PersistentNotificationStorage="false"/>
</tev:GetServiceCapabilitiesResponse>"#
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_get_event_properties(&self) -> Result<Bytes, SoapFault> {
        // Call trait method so custom implementations can override or inspect.
        let _ = self.svc.get_event_properties().await;
        // events.wsdl:254-265: a device that does not evaluate MessageContentFilter returns an empty element.
        let xml = r#"<tev:GetEventPropertiesResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:wstop="http://docs.oasis-open.org/wsn/t-1"><tev:TopicNamespaceLocation>http://www.onvif.org/onvif/ver10/topics/topicns.xml</tev:TopicNamespaceLocation><wsnt:FixedTopicSet>true</wsnt:FixedTopicSet><wstop:TopicSet/><wsnt:TopicExpressionDialect>http://docs.oasis-open.org/wsn/t-1/TopicExpression/Concrete</wsnt:TopicExpressionDialect><wsnt:TopicExpressionDialect>http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet</wsnt:TopicExpressionDialect><tev:MessageContentFilterDialect/><tev:MessageContentSchemaLocation>http://www.onvif.org/ver10/schema/onvif.xsd</tev:MessageContentSchemaLocation></tev:GetEventPropertiesResponse>"#;
        Ok(Bytes::from(xml))
    }

    async fn handle_create_pull_point_subscription(
        &self,
        body: &Bytes,
    ) -> Result<Bytes, SoapFault> {
        let sub_id = Uuid::new_v4().to_string();
        let now = Utc::now();

        let lifetime = match extract_text_ns(
            body,
            "InitialTerminationTime",
            &[ONVIF_EVENTS_NS, ONVIF_SCHEMA_NS, WSNT_NS],
        ) {
            Ok(v) if !v.is_empty() => match parse_termination_time(&v, now) {
                Some(d) => d,
                None => return Err(unacceptable_termination_time_fault(now, true)),
            },
            _ => Duration::seconds(DEFAULT_SUBSCRIPTION_SECS),
        };

        let termination = now + lifetime;

        let rx = self
            .svc
            .subscribe()
            .map(|r| Arc::new(tokio::sync::Mutex::new(r)));
        let pending = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        {
            let mut subs = self
                .subscriptions
                .lock()
                .map_err(|e| SoapFault::receiver(format!("lock poisoned: {e}")))?;
            // Evict expired subscriptions to prevent unbounded memory growth.
            subs.retain(|_, info| info.termination_time > now);
            if subs.len() >= MAX_PULL_POINTS {
                return Err(SoapFault::receiver(
                    "Maximum number of PullPoint subscriptions reached",
                ));
            }
            subs.insert(
                sub_id.clone(),
                SubscriptionInfo {
                    termination_time: termination,
                    lifetime,
                    pending,
                    rx,
                },
            );
        }

        // Embed ?sub=<id> in wsa5:Address as well as ReferenceParameters so clients that
        // do not echo ReferenceParameters can still address the subscription.
        let sub_addr = if self.xaddr.contains('?') {
            format!("{}&sub={sub_id}", self.xaddr)
        } else {
            format!("{}?sub={sub_id}", self.xaddr)
        };

        let xml = format!(
            r#"<tev:CreatePullPointSubscriptionResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl" xmlns:wsa5="http://www.w3.org/2005/08/addressing" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><tev:SubscriptionReference><wsa5:Address>{xaddr}</wsa5:Address><wsa5:ReferenceParameters><tev:SubscriptionId>{sub_id}</tev:SubscriptionId></wsa5:ReferenceParameters></tev:SubscriptionReference><wsnt:CurrentTime>{current}</wsnt:CurrentTime><wsnt:TerminationTime>{termination}</wsnt:TerminationTime></tev:CreatePullPointSubscriptionResponse>"#,
            xaddr = escape_text(&sub_addr),
            sub_id = escape_text(&sub_id),
            current = now.to_rfc3339_opts(SecondsFormat::Secs, true),
            termination = termination.to_rfc3339_opts(SecondsFormat::Secs, true),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_pull_messages(
        &self,
        body: &Bytes,
        headers: &[Bytes],
    ) -> Result<Bytes, SoapFault> {
        let sub_id = resolve_subscription_id(body, headers)?;

        // Validate optional/required Timeout and MessageLimit if provided.
        let mut message_limit: usize = 100;
        if let Ok(limit_str) = extract_text_element(body, "MessageLimit") {
            if !limit_str.is_empty() {
                let limit: i32 = limit_str
                    .parse()
                    .map_err(|_| pull_messages_fault("Invalid MessageLimit"))?;
                if limit <= 0 {
                    return Err(pull_messages_fault("MessageLimit must be positive"));
                }
                message_limit = (limit as usize).min(100);
            }
        }
        let mut wait_timeout = std::time::Duration::ZERO;
        if let Ok(timeout_str) = extract_text_element(body, "Timeout") {
            if !timeout_str.is_empty() && timeout_str != "PT0S" {
                let d = parse_iso8601_duration(&timeout_str)
                    .ok_or_else(|| pull_messages_fault("Invalid Timeout duration"))?;
                if d > Duration::seconds(60) {
                    return Err(pull_messages_fault("Timeout exceeds MaxTimeout (PT60S)"));
                }
                if let Ok(std_dur) = d.to_std() {
                    wait_timeout = std_dur;
                }
            }
        }

        let now = Utc::now();
        let (termination_time, pending_arc, rx_opt) = {
            let mut subs = self
                .subscriptions
                .lock()
                .map_err(|e| SoapFault::receiver(format!("lock poisoned: {e}")))?;
            subs.retain(|_, info| info.termination_time > now);
            match subs.get_mut(&sub_id) {
                Some(info) => {
                    // ONVIF Core §9.5: PullMessages resets/extends TerminationTime on active pull.
                    info.termination_time = now + info.lifetime;
                    (
                        info.termination_time,
                        Arc::clone(&info.pending),
                        info.rx.clone(),
                    )
                }
                None => {
                    eprintln!("[onvif-events] PullMessages: unknown or expired subscription");
                    return Err(resource_unknown_fault(now));
                }
            }
        };

        // Collect queued events from synchronization buffer and live broadcast channel.
        let mut collected: Vec<OnvifEvent> = Vec::new();
        {
            let mut pending = pending_arc.lock().await;
            while collected.len() < message_limit {
                if let Some(ev) = pending.pop_front() {
                    collected.push(ev);
                } else {
                    break;
                }
            }
        }

        if let Some(rx_arc) = rx_opt {
            let mut rx = rx_arc.lock().await;
            // First drain any immediately available broadcast events.
            while collected.len() < message_limit {
                match rx.try_recv() {
                    Ok(ev) => collected.push(ev),
                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }

            // If no events were ready and a positive Timeout was requested, long-poll.
            if collected.is_empty() && !wait_timeout.is_zero() {
                let deadline = tokio::time::Instant::now() + wait_timeout;
                loop {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(Ok(ev)) => {
                            collected.push(ev);
                            // Drain any additional already-queued events up to message_limit.
                            while collected.len() < message_limit {
                                match rx.try_recv() {
                                    Ok(more) => collected.push(more),
                                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                                    Err(_) => break,
                                }
                            }
                            break;
                        }
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                        Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
                    }
                }
            }
        }

        let mut notif_xml = String::new();
        for ev in &collected {
            notif_xml.push_str(&format_notification_message(ev));
        }

        let response_now = Utc::now();
        let xml = format!(
            r#"<tev:PullMessagesResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><tev:CurrentTime>{current}</tev:CurrentTime><tev:TerminationTime>{termination}</tev:TerminationTime>{notif_xml}</tev:PullMessagesResponse>"#,
            current = response_now.to_rfc3339_opts(SecondsFormat::Secs, true),
            termination = termination_time.to_rfc3339_opts(SecondsFormat::Secs, true),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_set_synchronization_point(
        &self,
        body: &Bytes,
        headers: &[Bytes],
    ) -> Result<Bytes, SoapFault> {
        let now = Utc::now();
        let pending_arc = if let Ok(sub_id) = resolve_subscription_id(body, headers) {
            let mut subs = self
                .subscriptions
                .lock()
                .map_err(|e| SoapFault::receiver(format!("lock poisoned: {e}")))?;
            subs.retain(|_, info| info.termination_time > now);
            match subs.get(&sub_id) {
                Some(info) => Some(Arc::clone(&info.pending)),
                None => return Err(resource_unknown_fault(now)),
            }
        } else {
            None
        };

        if let Some(pending_arc) = pending_arc {
            let sync_events = self.svc.synchronization_events().await;
            if !sync_events.is_empty() {
                let mut pending = pending_arc.lock().await;
                for ev in sync_events {
                    pending.push_back(ev);
                }
            }
        }

        Ok(Bytes::from_static(
            br#"<tev:SetSynchronizationPointResponse xmlns:tev="http://www.onvif.org/ver10/events/wsdl"/>"#,
        ))
    }

    async fn handle_renew(&self, body: &Bytes, headers: &[Bytes]) -> Result<Bytes, SoapFault> {
        let sub_id = resolve_subscription_id(body, headers)?;
        let now = Utc::now();

        let new_lifetime = match extract_text_ns(
            body,
            "TerminationTime",
            &[WSNT_NS, ONVIF_EVENTS_NS, ONVIF_SCHEMA_NS],
        ) {
            Ok(v) if !v.is_empty() => match parse_termination_time(&v, now) {
                Some(d) => d,
                None => return Err(unacceptable_termination_time_fault(now, false)),
            },
            _ => Duration::seconds(DEFAULT_SUBSCRIPTION_SECS),
        };

        let new_termination = now + new_lifetime;
        {
            let mut subs = self
                .subscriptions
                .lock()
                .map_err(|e| SoapFault::receiver(format!("lock poisoned: {e}")))?;
            subs.retain(|_, info| info.termination_time > now);
            match subs.get_mut(&sub_id) {
                Some(info) => {
                    info.lifetime = new_lifetime;
                    info.termination_time = new_termination;
                }
                None => return Err(resource_unknown_fault(now)),
            }
        }

        // events.wsdl:715-729: wsntw:RenewResponse is in WS-BaseNotification namespace (wsnt:).
        let xml = format!(
            r#"<wsnt:RenewResponse xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"><wsnt:TerminationTime>{term}</wsnt:TerminationTime><wsnt:CurrentTime>{cur}</wsnt:CurrentTime></wsnt:RenewResponse>"#,
            term = new_termination.to_rfc3339_opts(SecondsFormat::Secs, true),
            cur = now.to_rfc3339_opts(SecondsFormat::Secs, true),
        );
        Ok(Bytes::from(xml))
    }

    async fn handle_unsubscribe(
        &self,
        body: &Bytes,
        headers: &[Bytes],
    ) -> Result<Bytes, SoapFault> {
        let sub_id = resolve_subscription_id(body, headers)?;
        let now = Utc::now();

        {
            let mut subs = self
                .subscriptions
                .lock()
                .map_err(|e| SoapFault::receiver(format!("lock poisoned: {e}")))?;
            subs.retain(|_, info| info.termination_time > now);
            if subs.remove(&sub_id).is_none() {
                eprintln!("[onvif-events] Unsubscribe: unknown or expired subscription");
                return Err(resource_unknown_fault(now));
            }
        }

        // events.wsdl:562-570, 730-744: wsntw:UnsubscribeResponse is in wsnt: namespace!
        Ok(Bytes::from_static(
            br#"<wsnt:UnsubscribeResponse xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2"/>"#,
        ))
    }
}

fn format_notification_message(ev: &OnvifEvent) -> String {
    let utc = ev.utc_time.to_rfc3339_opts(SecondsFormat::Secs, true);
    let prop_attr = match &ev.property_operation {
        Some(op) => format!(r#" PropertyOperation="{}""#, escape_attr(op)),
        None => String::new(),
    };

    let mut source_xml = String::new();
    if !ev.source.is_empty() {
        source_xml.push_str("<tt:Source>");
        for (k, v) in &ev.source {
            source_xml.push_str(&format!(
                r#"<tt:SimpleItem Name="{}" Value="{}"/>"#,
                escape_attr(k),
                escape_attr(v),
            ));
        }
        source_xml.push_str("</tt:Source>");
    }

    let mut data_xml = String::new();
    if !ev.data.is_empty() {
        data_xml.push_str("<tt:Data>");
        for (k, v) in &ev.data {
            data_xml.push_str(&format!(
                r#"<tt:SimpleItem Name="{}" Value="{}"/>"#,
                escape_attr(k),
                escape_attr(v),
            ));
        }
        data_xml.push_str("</tt:Data>");
    }

    format!(
        r#"<wsnt:NotificationMessage><wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">{topic}</wsnt:Topic><wsnt:Message><tt:Message xmlns:tt="http://www.onvif.org/ver10/schema" UtcTime="{utc}"{prop_attr}>{source_xml}{data_xml}</tt:Message></wsnt:Message></wsnt:NotificationMessage>"#,
        topic = escape_text(&ev.topic),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── parse_iso8601_duration unit tests ─────────────────────────────────────

    #[test]
    fn parse_pt60s_returns_60_seconds() {
        let d = parse_iso8601_duration("PT60S").unwrap();
        assert_eq!(d.num_seconds(), 60);
    }

    #[test]
    fn parse_pt300s_returns_300_seconds() {
        let d = parse_iso8601_duration("PT300S").unwrap();
        assert_eq!(d.num_seconds(), 300);
    }

    #[test]
    fn parse_pt1h_returns_3600_seconds() {
        let d = parse_iso8601_duration("PT1H").unwrap();
        assert_eq!(d.num_seconds(), 3600);
    }

    #[test]
    fn parse_pt1h30m_returns_5400_seconds() {
        let d = parse_iso8601_duration("PT1H30M").unwrap();
        assert_eq!(d.num_seconds(), 5400);
    }

    #[test]
    fn parse_p1d_returns_86400_seconds() {
        let d = parse_iso8601_duration("P1D").unwrap();
        assert_eq!(d.num_seconds(), 86400);
    }

    #[test]
    fn parse_empty_string_returns_none() {
        assert!(parse_iso8601_duration("").is_none());
    }

    #[test]
    fn parse_garbage_returns_none() {
        assert!(parse_iso8601_duration("garbage").is_none());
        assert!(parse_iso8601_duration("60S").is_none()); // missing 'P'
    }

    // ── parse_termination_time absolute datetime tests ────────────────────────

    #[test]
    fn parse_future_absolute_datetime_returns_positive_duration() {
        let now = Utc::now();
        let future = now + Duration::seconds(120);
        let s = future.to_rfc3339();
        let d = parse_termination_time(&s, now).unwrap();
        // Should be approximately 120 seconds (allow ±2s for rounding).
        assert!(d.num_seconds() >= 118 && d.num_seconds() <= 122);
    }

    #[test]
    fn parse_past_absolute_datetime_returns_none() {
        let now = Utc::now();
        let past = now - Duration::seconds(10);
        let s = past.to_rfc3339();
        assert!(parse_termination_time(&s, now).is_none());
    }

    // ── resolve_subscription_id: header-first, body-fallback ─────────────────

    #[test]
    fn resolve_sub_id_from_header_takes_priority_over_body() {
        let body = Bytes::from(
            r#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:SubscriptionId>body-id</tev:SubscriptionId></tev:PullMessages>"#,
        );
        let header = Bytes::from(
            r#"<tev:SubscriptionId xmlns:tev="http://www.onvif.org/ver10/events/wsdl">header-id</tev:SubscriptionId>"#,
        );
        let id = resolve_subscription_id(&body, &[header]).unwrap();
        assert_eq!(id, "header-id");
    }

    #[test]
    fn resolve_sub_id_falls_back_to_body_when_no_header() {
        let body = Bytes::from(
            r#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:SubscriptionId>body-id</tev:SubscriptionId></tev:PullMessages>"#,
        );
        let id = resolve_subscription_id(&body, &[]).unwrap();
        assert_eq!(id, "body-id");
    }

    #[test]
    fn resolve_sub_id_unbound_namespace_in_header_accepted() {
        // Header element with no namespace binding — must be accepted.
        let body = Bytes::from(
            r#"<tev:PullMessages xmlns:tev="http://www.onvif.org/ver10/events/wsdl"><tev:SubscriptionId>body-id</tev:SubscriptionId></tev:PullMessages>"#,
        );
        let header = Bytes::from(r#"<SubscriptionId>bare-id</SubscriptionId>"#);
        let id = resolve_subscription_id(&body, &[header]).unwrap();
        assert_eq!(id, "bare-id");
    }
}
