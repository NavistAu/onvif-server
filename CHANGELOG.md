# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-06

Major ONVIF Core, Profile S, WS-Discovery 1.0, authentication, and formal conformance release.

### Added

- **HTTP Digest & ONVIF Access Classes (ONVIF Core §5.9)**: `UserLevel` (`Anonymous`, `User`, `Operator`, `Administrator`), `OnvifUser`, `.user(username, password, level)` on `OnvifServerBuilder`, automatic HTTP Digest (`realm="ONVIF"`, `MD5`/`SHA-256`) alongside WS-Security `UsernameToken`, and per-operation `ter:NotAuthorized` (HTTP `401`) enforcement.
- **Mutating Profile S Device operations**: `SetHostname`, `SetScopes`, `AddScopes`, `RemoveScopes`, `SetDiscoveryMode`, `SetSystemDateAndTime`, `SystemReboot`, `GetUsers` (omitting `tt:Password` per §8.5.10), `CreateUsers`, `SetUser`, and `DeleteUsers` on `DeviceService` / `DeviceServiceHandler`, plus read operations `GetServiceCapabilities`, `GetWsdlUrl`, `GetDiscoveryMode`, `GetNetworkProtocols`, `GetDNS`, and `GetNetworkDefaultGateway`.
- **Mutating Profile S Media operations**: `CreateProfile`, `DeleteProfile`, `AddVideoSourceConfiguration`, `RemoveVideoSourceConfiguration`, `AddVideoEncoderConfiguration`, `RemoveVideoEncoderConfiguration`, `SetVideoEncoderConfiguration`, and `SetVideoSourceConfiguration` on `MediaService` / `MediaServiceHandler`, plus `GetProfile`, `GetServiceCapabilities`, `GetVideoSourceConfiguration*`, `GetVideoEncoderConfiguration*`, and `SetSynchronizationPoint`.
- **Async Event Notifications & Long-Polling**: `OnvifEvent`, `EventService::subscribe()` broadcast channel, `EventService::synchronization_events()`, `PullMessages` `Timeout` long-polling + `<wsnt:NotificationMessage>` serialization, `GetServiceCapabilities`, `Renew` (`wsnt:RenewResponse`), and `SetSynchronizationPoint`.
- **Imaging operations**: `GetServiceCapabilities`, `GetOptions`, and `SetImagingSettings`.
- **Normative ONVIF Conformance & Formal Verification**: self-verifying Requirements Traceability Matrix (`conformance/rtm.toml`), official ONVIF WSDL + `onvif.xsd` `libxml2` (`xmllint`) oracle validating all 52 emitted operation responses across all 5 services (hard-gated in CI with `REQUIRE_XMLLINT=1`), Access Class lattice & PullPoint state-machine proofs (`tests/formal_invariants.rs`), and scheduled Kani bounded model checking (`.github/workflows/formal.yml`).

### Fixed

- **ONVIF SOAP 1.2 & Fault compliance**: enforce SOAP 1.2 exclusively (`VersionMismatch` + `Upgrade` on SOAP 1.1); emit standard SOAP 1.2 `<env:Code><env:Subcode>` (`ter:*`) fault hierarchies; align `PRE_AUTH` endpoints (`GetSystemDateAndTime`, `GetServices`, `GetCapabilities`, `GetServiceCapabilities`, `GetWsdlUrl`); register WS-Addressing understood headers.
- **WS-Discovery 1.0**: advertise `onvif://www.onvif.org/Profile/Streaming`, `Network_Video_Transmitter`, and `<d:AppSequence>`; implement `Probe` `d:Types` + `d:Scopes` `MatchBy` (`rfc3986`/`strcmp0`/`uuid`) filtering, `Resolve`/`ResolveMatches`, multicast `Hello`/`Bye`, and random `0..500ms` backoff.
- **Service XSD & wire fixes**: `GetServices` PTZ namespace (`ver20/ptz/wsdl`) & `IncludeCapability`, `GetCapabilities` category filtering (`ter:NoConfig`), POSIX `UTC0` TZ + `LocalDateTime`, conditional Media `<tt:PTZConfiguration>`, accurate multi-profile `UseCount`/`<tt:H264>`, PTZ `GetConfiguration` token parsing + mandatory `VelocityGenericSpace` + scoped move vector extraction, `ImagingSettings20` `<xs:sequence>` order & `f32` precision, `wsnt:UnsubscribeResponse` namespace, `?sub=<id>` routing via `wsa:To`, subscription expiration/eviction (`MAX_PULL_POINTS = 64`), and entity whitespace preservation in `extract_text_ns`.

## [0.1.1] - 2026-06-03

A documentation + release-tooling release; no runtime behavior changes.

### Documentation

- New **Operation Coverage** matrix classifying every routed operation
  (framework / trait / static / absent) with its default behaviour — the
  authoritative answer to "will my client work?"
- New **Capabilities & Limitations**, **Conformance**, and **Client Setup**
  (Frigate, Home Assistant, ONVIF Device Manager, python-onvif-zeep, VLC) pages.
- **Quick Start** replaced the empty-trait `MyCamera` with a minimal *usable*
  device (`examples/minimal_device.rs`) and a no-credentials `curl` smoke test.
- **Services** page rewritten as an implementable per-service guide; **WS-Security**
  page gained the clock-sync handshake plus UsernameToken and fault examples;
  **WS-Discovery** page gained deployment-hazard guidance.
- Renamed the stale pre-implementation `docs/DESIGN.md` to
  `docs/historical-design.md` with a warning banner (it described APIs the crate
  never shipped).

### Fixed

- Docs: install docs no longer hardcode versions — installation uses `cargo add`, and the
  crate version + MSRV are surfaced via auto-updating crates.io badges. The "User guide"
  link points at the live mdBook (<https://navistau.github.io/onvif-server/>).
- Corrected the WS-Discovery EndpointReference UUID documentation (both the
  `server.rs` rustdoc and the book): it claimed a stable UUID-v5 derived from the
  advertised host, but the code uses a random `Uuid::new_v4()` — fixed for the
  process lifetime, not across restarts unless set via `discovery_uuid`.

### Internal

- CI now denies rustdoc warnings (broken intra-doc links) and lints with `--all-features`;
  CONTRIBUTING aligned to the actual CI gates.
- First release published via crates.io Trusted Publishing (OIDC) — validates the automated
  `release/* → main` publish pipeline (0.1.0 was a manual bootstrap publish).

## [0.1.0] - 2026-06-03

### Added

- `OnvifServer` and `OnvifServerBuilder` — builder-pattern entry point for
  constructing and running the ONVIF server.
- **Device Management Service** (`DeviceService` trait) — handles
  `GetSystemDateAndTime`, `GetCapabilities`, `GetDeviceInformation`,
  `GetNetworkInterfaces`, `GetScopes`, `SetScopes`, `AddScopes`, `RemoveScopes`,
  `GetHostname`, and related Device Management operations. Required service.
- **Media Service** (`MediaService` trait) — handles media profiles, stream URIs,
  and snapshot URIs. Optional; mounted at `/onvif/media_service` when registered.
- **PTZ Service** (`PTZService` trait) — handles relative move, absolute move,
  continuous move, stop, status, and preset CRUD (get, set, goto, remove). Optional;
  mounted at `/onvif/ptz_service` when registered.
- **Imaging Service** (`ImagingService` trait) — handles imaging configuration
  including brightness, contrast, and sharpness. Optional; mounted at
  `/onvif/imaging_service` when registered.
- **Events Service** (`EventService` trait) — handles event subscriptions and
  notifications. Optional; mounted at `/onvif/events_service` when registered.
- All trait methods default to returning `OnvifError::NotImplemented`, which maps to
  a SOAP fault with `ter:ActionNotSupported` subcode. Clients receive a well-formed
  fault rather than a connection error.
- **WS-Security UsernameToken digest authentication** — enabled via `.auth(username,
  password)` on the builder. `GetSystemDateAndTime` is automatically exempt as
  required by the ONVIF specification.
- **WS-Discovery** (`discovery` feature, optional) — multicast UDP listener on
  `239.255.255.250:3702`. Responds to `Probe` messages with `ProbeMatches`
  including the device XAddr and a stable EndpointReference UUID. Requires the
  `socket2` crate.
- Low-level WS-Discovery helpers `discovery_is_probe` and
  `discovery_build_probe_match` always available (no feature gate).
- Embedded ONVIF WSDL/XSD documents (`EmbeddedWsdlLoader`) served at standard ONVIF
  WSDL paths.
- `virtual_ptz` example: a fully functional in-memory PTZ camera implementing all
  five service traits, demonstrating `Arc<Mutex<_>>` state sharing.

[Unreleased]: https://github.com/NavistAu/onvif-server/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/NavistAu/onvif-server/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/NavistAu/onvif-server/releases/tag/v0.1.0
