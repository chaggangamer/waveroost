# ADR-005 — Discover V2 catalog providers: Openverse, Wikimedia Commons, Jamendo

Status: PROPOSED (B2 sources slice). Companion to ADR-003. All claims marked
"live" were fetched 2026-12-27 from the official endpoints; unverified ones say
UNCONFIRMED.

## Per provider

**Openverse** — Terms: https://api.openverse.org/v1/ (docs
https://docs.openverse.org/api/index.html). Access: anonymous, no key. Limits
(live response headers `x-ratelimit-*`): burst 100/min, sustained 1000/day,
`anon_search` 10/day — NOT the assumed 20/min 200/day; we pace 1 req/s and stay
far under every header. Max results: 240 total (`result_count` cap, live:
result_count=240 page_count=12 at page_size=20). Audio results carry `license`,
`license_version`, `license_url`, `attribution` (prebuilt text), `url` (direct
file), `duration` (ms), `filesize` (bytes), `foreign_landing_url`. Files are
hosted on THIRD-PARTY hosts (live ambient query: `prod-1.storage.jamendo.com`,
`cdn.freesound.org`; Wikimedia files also appear in other queries — UNCONFIRMED
beyond these observations; allowlist is exactly the hosts recorded live and
re-verified per query). Licenses include NC/ND variants; strict-filter decision
stays with the owner (same posture as ADR-003).

**Wikimedia Commons** — Terms: https://foundation.wikimedia.org/wiki/Policy:User-Agent_policy
(live-checked: descriptive UA required) and https://www.mediawiki.org/wiki/API:Etiquette.
Access: anonymous, no key. `action=query&prop=imageinfo` (audio) / `videoinfo`
(video, params `viprop`/`viextmetadatafilter` — `iiprop` is REJECTED for
videoinfo, live error verified) returns `url` (upload.wikimedia.org), `sha1`
(40-hex), `size`, `mime`, `duration`, `extmetadata` `LicenseShortName` /
`LicenseUrl` / `Artist` (HTML) / `AttributionRequired`, and `derivatives[]`
(`src`, `transcodekey`, mime) for video transcodes. Live search returned CC0/
CC BY/BY-SA items. Rate limits: no published numeric cap — UNCONFIRMED; we keep
1 req/s. Search can return `cirrussearch-too-busy-error` transiently (live);
treated as a retryable empty page. Audio `application/ogg` covers oga/opus;
opus is NOT in SUPPORTED_EXTENSIONS, so opus-only items are skipped. OGV video
is skipped; WebM originals or VP9-WebM derivatives are preferred (MP4 `.mov`
derivative exists for some files — UNCONFIRMED how reliably).

**Jamendo** — Terms: https://devportal.jamendo.com/api_terms_of_use (live).
Access: `client_id` required on every call (live anonymous call fails with
`status:failed code:5 Invalid Client Id`); key arrives later via a Settings
field the lead wires. `/v3.0/tracks` returns `audiodownload_allowed` (since
2021, official docs live-checked) plus `audiodownload` (mp31/mp32/ogg/flac
per the official field docs), `license_ccurl`, `license_cc`, `shareurl`.
Rate limits: ~35k req/month for non-commercial apps — UNCONFIRMED against
official docs (ADR-003 note stands); we pace 1 req/s.

## Decision

Implement `CatalogProvider` (Wave-A trait, catalog.rs) for all three in
`src-tauri/src/providers.rs`, declared as `pub mod providers;` from catalog.rs
(the trait and result types have private fields; a sibling module cannot
construct `CatalogEntry`/`CatalogDetail`). Openverse is audio-only; Commons
audio+video (WebM); Jamendo honors `audiodownload_allowed` and prefers
mp32/ogg/flac under the size cap. Open licenses only (CC0/BY/BY-SA/PD;
Jamendo license + NC flag carried as data for the owner's filter). HTTPS only,
timeouts, size caps, 1 req/s pacing, allowlisted file hosts, no key in repo.
