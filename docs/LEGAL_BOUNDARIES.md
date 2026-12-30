# LEGAL BOUNDARIES — Enforceable Rules

Status: **Active and gating.** Applies to all research, code, copy,
packaging, and agent work on this project.

---

## 1. What this project is

An original, open-source, local-first desktop music player.

It is **not** a Spotify crack, mod, or DRM bypass system. The finished
application must remain valuable even if Spotify did not exist. Provider
support is limited to lawful sources: local files, self-hosted servers the
user controls, public-domain and Creative Commons catalogs, and future
**authorized** providers (charter §21).

## 2. Absolute prohibitions

Never, in any research note, issue, commit, or dependency:

1. **Extract DRM/decryption keys** or circumvent technological protection
   measures (TPM) — including "just to look", "just for research", or
   disguised as behavioral analysis.
2. **Steal or collect credentials, session tokens, cookies, or OAuth
   secrets** of any third-party service.
3. **Bypass subscriptions** or paid tiers of any service.
4. **Defeat access controls** of any system we do not own or operate.
5. **Remove server-enforced advertising** from any service.
6. **Obtain protected audio streams or protected content** without
   authorization from the rights holder or service.
7. **Reproduce proprietary source code** — no decompilation transcriptions,
   no copied proprietary assets, logos, or branding.
8. **Impersonate private or undocumented APIs** of third-party services
   (e.g. spoofing an official client to call internal endpoints).
9. **Scrape private authenticated information** without explicit
   authorization.
10. **Distribute or enable tooling** whose primary purpose is any of the
    above.

## 3. What is permitted

- Studying **observable product behavior** as an ordinary user: interaction
  design, information architecture, queue/playlist semantics visible in the
  UI, publicly documented functionality.
- Reading **public documentation** and public web pages, respecting robots
  policies, site terms, rate limits, and privacy (charter §6).
- Reading and learning from **open-source projects** with license
  compliance — attribution and license terms recorded in
  per-project license notes.
- **Independently implementing** ideas learned. Ideas and functionality are
  not copyrightable; their expression is. We implement from behavior specs,
  never from proprietary code.
- **Codec/library adoption caveat:** adopting FFmpeg — or any codec library —
  as a *shipped* dependency requires a license/patent review recorded in
  a recorded decision before merge. Dev-only tooling (e.g., test-corpus
  generation) is unaffected.

## 4. Clean-room protocol

Every behavioral investigation (charter §5/§30) follows, in order:

```
OBSERVE → COLLECT EVIDENCE → WRITE BEHAVIOR SPEC
→ REMOVE IMPLEMENTATION-SPECIFIC DETAILS
→ DESIGN OUR VERSION → IMPLEMENT ORIGINAL CODE
→ TEST AGAINST BEHAVIOR
```

- Evidence notes must include the
  **legal/safety boundary check** field (template in that directory's
  README).
- No decompilation of proprietary apps. No interception of protected
  traffic. No use of unofficial/private APIs.
- Uncertain inference is labeled as such (mandatory Confidence field) and
  never hardened into fact.

## 5. Dependencies, skills, and MCPs

Treated as executable dependencies (charter §12, §38). Before adding any:

repository identity → publisher → recent activity → license → SKILL.md /
install scripts → dependencies → requested permissions → network and
filesystem access → security scan where available → sandbox test → minimum
privilege granted.

No secrets inside prompts, repos, or logs. Ever.

## 6. Enforcement gates

- **Research gate:** notes that read third-party source (any license) must
  carry the legal/safety boundary-check field **or** the
  a license-record format — wherever the note lives.
  Behavioral notes without the boundary-check field are rejected in review.
- **Code gate:** any change touching provider/scraper/network code is
  reviewed against §2 (reviewer: a dedicated security-review pass; trigger:
  any PR touching that code).
- **Task gate:** any task that would require violating §2 is **out of
  scope** — stop, record the boundary that would be
  crossed, and escalate to the user. Do not attempt a workaround.
- **Doubt rule:** if it is unclear whether an action crosses a boundary,
  treat it as crossing until reviewed and cleared in writing.

## 7. Incident response

If forbidden material is ever introduced (pasted proprietary code, leaked
keys, scraped credentials): stop using it immediately, remove it, document
the incident in a recorded decision, and rotate any affected credentials. If a
user pastes a live secret into chat, tell them to rotate it.

## 8. Saved external links (YouTube) — ADR 002, amended by ADR 004

The Links collection stores references only. Enforceable rules for that
surface:

1. **Storage-only.** A saved link is the canonical watch URL, the parsed
   video id, and a user-typed title. The app never fetches metadata,
   audio, video, or artwork for a link.
2. **No extraction.** No downloading, ripping, stream extraction, or any
   interaction with technological protection measures — for YouTube or
   any provider, ever (§2 rules 1/6 restated for this surface). This did
   not change when in-app playback was approved, and it does not bend.
3. **Two ways to watch, both official.** "Open on YouTube" hands the
   canonical URL to the user's own browser. "Play here" shows the video
   in YouTube's official IFrame Player inside the app. The owner approved
   the official embedded player on 2026-12-12 (ADR 004); that replaces the
   earlier "browser only" decision. Nothing else may play a link.
4. **The official player is the only third-party content in the
   webview.** Its script comes from `https://www.youtube.com` and its
   frame from `https://www.youtube-nocookie.com`. Those are the only
   remote origins the CSP allows. No other iframes, embeds, remote
   scripts, or remote assets.
5. **The player is used as YouTube ships it.** It stays visible at a
   useful size whenever it plays — never hidden, overlaid, shrunk away,
   or played as audio only. Ads and branding are never removed or
   covered. No API key, no Data API. Titles may use the PUBLIC oEmbed
   endpoint Rust-side only (owner decision, 2026-12-13, V3): best-effort,
   timeout- and size-capped, no key, and the user-entered title stays
   authoritative — otherwise nothing is fetched for a link.
6. **Only a validated video id reaches the player.** The webview gets the
   id from Rust, which re-checks the stored row; nothing else is ever put
   into an embed URL.
7. **Never presented as local music.** Links are a separate collection;
   they never enter the library data model, the queue, or the local-audio
   engine. Local playback and the video pause each other, so the two are
   never audible at once.
8. **If the player cannot play it, say so.** The app shows why and offers
   "Open on YouTube". It never works around a refusal by YouTube.

> Historical process notes referenced by older revisions live outside this repository.
