//! Shared XML parsing helpers for ONVIF service handlers.
//!
//! All helpers are namespace-aware (reject same-local-name elements in the
//! wrong namespace) and decode XML entities so trait implementations receive
//! the actual character values rather than `&amp;`, `&lt;`, etc.

use crate::error::OnvifError;
use bytes::Bytes;
use quick_xml::events::Event;
use quick_xml::NsReader;
use soap_server::SoapFault;

/// Resolve a standard predefined XML entity name to its character.
fn resolve_predefined_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "apos" => Some('\''),
        "quot" => Some('"'),
        _ => None,
    }
}

/// Extract the decoded text content of the first element that has the given
/// `element_name` as its local name AND whose namespace matches one of the
/// supplied `accepted_namespaces` (or is unbound).
///
/// Preserves spaces around XML entities (`"A &amp; B"` → `"A & B"`), handles
/// self-closing empty elements (`<Tag/>` → `""`), and preserves `<![CDATA[...]]>`.
pub fn extract_text_ns(
    body: &Bytes,
    element_name: &str,
    accepted_namespaces: &[&[u8]],
) -> Result<String, SoapFault> {
    let all = extract_all_texts_ns(body, element_name, accepted_namespaces)?;
    all.into_iter().next().ok_or_else(|| {
        OnvifError::InvalidArgs(format!("Element {element_name} not found in body"))
            .into_soap_fault()
    })
}

/// Extract decoded text content for ALL elements matching `element_name` and `accepted_namespaces`.
pub fn extract_all_texts_ns(
    body: &Bytes,
    element_name: &str,
    accepted_namespaces: &[&[u8]],
) -> Result<Vec<String>, SoapFault> {
    let mut reader = NsReader::from_reader(body.as_ref());
    // Do NOT enable trim_text(true): quick-xml splits text around entity refs
    // (&amp;, &lt;, etc.) and per-chunk trimming corrupts "A &amp; B" into "A&B".
    let mut results = Vec::new();
    let mut target_depth: usize = 0;
    let mut accumulated = String::new();

    loop {
        match reader
            .read_resolved_event()
            .map_err(|e| OnvifError::InvalidArgs(format!("XML parse error: {e}")).into_soap_fault())?
        {
            (ns, Event::Start(e)) => {
                if target_depth > 0 {
                    target_depth += 1;
                    continue;
                }
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref())
                    .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
                if local == element_name {
                    let ns_matches = matches!(
                        ns,
                        quick_xml::name::ResolveResult::Bound(ref n)
                            if accepted_namespaces.iter().any(|&a| n.as_ref() == a)
                    ) || matches!(ns, quick_xml::name::ResolveResult::Unbound);
                    if ns_matches {
                        target_depth = 1;
                        accumulated.clear();
                    }
                }
            }
            (ns, Event::Empty(e)) if target_depth == 0 => {
                let local_name = e.local_name();
                let local = std::str::from_utf8(local_name.as_ref())
                    .map_err(|e| OnvifError::InvalidArgs(format!("{e}")).into_soap_fault())?;
                if local == element_name {
                    let ns_matches = matches!(
                        ns,
                        quick_xml::name::ResolveResult::Bound(ref n)
                            if accepted_namespaces.iter().any(|&a| n.as_ref() == a)
                    ) || matches!(ns, quick_xml::name::ResolveResult::Unbound);
                    if ns_matches {
                        results.push(String::new());
                    }
                }
            }
            (_, Event::End(_)) if target_depth > 0 => {
                target_depth -= 1;
                if target_depth == 0 {
                    results.push(accumulated.trim().to_string());
                    accumulated.clear();
                }
            }
            (_, Event::Text(t)) if target_depth == 1 => {
                let chunk = t.decode().map_err(|e| {
                    OnvifError::InvalidArgs(format!("text decode error: {e}")).into_soap_fault()
                })?;
                accumulated.push_str(&chunk);
            }
            (_, Event::CData(c)) if target_depth == 1 => {
                let chunk = std::str::from_utf8(c.as_ref()).map_err(|e| {
                    OnvifError::InvalidArgs(format!("CDATA UTF-8 error: {e}")).into_soap_fault()
                })?;
                accumulated.push_str(chunk);
            }
            (_, Event::GeneralRef(r)) if target_depth == 1 => {
                let ref_name = r.decode().map_err(|e| {
                    OnvifError::InvalidArgs(format!("ref decode error: {e}")).into_soap_fault()
                })?;
                if let Some(ch) = r.resolve_char_ref().map_err(|e| {
                    OnvifError::InvalidArgs(format!("char ref error: {e}")).into_soap_fault()
                })? {
                    accumulated.push(ch);
                } else if let Some(ch) = resolve_predefined_entity(&ref_name) {
                    accumulated.push(ch);
                } else {
                    accumulated.push('&');
                    accumulated.push_str(&ref_name);
                    accumulated.push(';');
                }
            }
            (_, Event::Eof) => break,
            _ => {}
        }
    }

    Ok(results)
}
