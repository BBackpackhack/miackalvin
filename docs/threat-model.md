# Miackalvin threat model

## Assets
- Account credentials and sessions; second factors (TOTP seeds, passkeys).
- Message content, attachments, voice/video media.
- E2EE key material (device identity keys, MLS group state, cross-signing master key, backups).
- Metadata: who talks to whom, when, guild memberships, presence.
- Instance availability.

## Actors
| Actor | Capabilities | Goal |
|---|---|---|
| Network attacker | Observe/modify traffic | Read/alter content, steal sessions |
| Malicious user | Valid account, crafted inputs | Escalate privileges, XSS, SSRF, spam, harass |
| Malicious guild moderator | Elevated perms in one guild | Abuse beyond their guild/hierarchy |
| Compromised/curious operator | Full server + DB access | Read private messages |
| Supply-chain attacker | Malicious dependency/update | Code execution on server/clients |

## Controls

### Transport and sessions
- TLS required in production (reverse proxy or ACME). HSTS is set when `public_url` is https.
- Session tokens are 256-bit random values. Only their SHA-256 is stored, so a database dump does not yield usable tokens. Tokens have per-device expiry, users can revoke them, and a password change revokes all other sessions.
- Web client: the token lives in an HttpOnly, `SameSite=Strict` cookie, so page scripts never see it. State-changing requests need a double-submit CSRF header. A cookie-authenticated WebSocket upgrade must carry a same-origin `Origin`, which blocks cross-site WebSocket hijacking.
- Desktop: the token is kept in the OS keychain.

### Authentication
- Passwords are hashed with Argon2id (19 MiB, t=2 by default) off the async runtime.
- Unknown users still go through a dummy hash, so response timing doesn't reveal whether an account exists.
- After 10 failures (configurable) the account is locked for a period. Logins are also rate-limited per IP and per username.
- TOTP seeds are encrypted at rest with AES-256-GCM under a key derived from the instance secret. Recovery codes are stored as hashes and are single-use.
- Passkeys (WebAuthn) can be used as a second factor or for passwordless login.

### Authorization
- One permission algorithm in `miackalvin-proto` is shared by server and client and property-tested.
- Every handler checks access through `PermService`. Inaccessible resources return 404 so their existence isn't leaked.
- Role hierarchy limits moderation and role grants: you cannot grant permissions you don't hold.
- Members who haven't completed onboarding are read-only.
- Cache invalidation is mandatory on every permission-relevant change, and tests check that stale permissions don't linger.

### Input handling
- Strict validation: lengths, character classes, bidi/zero-width stripping in names.
- All SQL uses bound parameters.
- Markdown is parsed into an AST and rendered as DOM nodes, never as HTML strings. Links are restricted to http, https and mailto.
- Strict CSP: `script-src 'self' 'wasm-unsafe-eval'`, no inline script, `frame-ancestors 'none'`.
- Themes are token values that pass a whitelist. A theme cannot inject CSS rules or URLs.

### Uploads and media
- File type is detected from magic bytes, and each upload kind has an allowlist.
- Images are decoded with dimension limits and re-encoded to strip metadata.
- Media is served with `nosniff` and `CSP: sandbox`. Anything that isn't image, audio or video is sent with `Content-Disposition: attachment`.
- Storage keys are validated so they can't traverse paths. Users have quotas.

### Outbound requests (SSRF)
- All server-side fetches go through `safe_get`. It resolves DNS itself and rejects private, loopback, link-local, CGNAT, multicast and reserved ranges (including IPv4-mapped IPv6).
- The connection is pinned to the vetted IP, each redirect hop is re-validated, and response size and time are capped.
- External GIF and embed media is proxied, so clients never contact third parties and their IPs stay private.

### End-to-end encryption
- DMs, group DMs and channels marked encrypted use MLS (RFC 9420, X25519/AES-128-GCM/Ed25519) through openmls.
- The server stores and relays ciphertext only, and orders commits (one per epoch).
- Devices are cross-signed by a per-user master key. Safety numbers or QR codes give out-of-band verification, and the UI warns when keys change.
- Removing a member rotates group keys. MLS provides forward secrecy and post-compromise security.
- Attachments in E2EE channels are encrypted client-side with AES-256-GCM. The key travels inside the MLS message.
- Key backups are encrypted client-side with a high-entropy recovery key (or an Argon2id passphrase).
- Client key storage: the MLS snapshot, master key, plaintext history cache and recovery key are sealed with AES-256-GCM before they reach IndexedDB. In browsers the wrapping key is a non-extractable WebCrypto key. On desktop it is imported from a random secret in the OS keychain. Only one tab per account runs MLS (Web Locks).
- Trust: key packages are pinned to the registered device identity keys. Devices with an invalid cross-signature are never added. Unsigned devices are accepted on first use unless you verified their owner, in which case only devices cross-signed by the verified master key get your messages. A new or removed device, or a changed master key, shows a notice in the conversation. Senders, edit targets and device keys are checked on decryption.
- **Not protected from the operator:** metadata (membership, timing, sizes), non-E2EE channels, and voice/video (SFU-terminated SRTP; SFrame E2EE voice is planned after 1.0).

### Abuse and availability
- In-memory GCRA rate limits per user, IP and route class. The gateway caps frame size and rate and closes slow consumers. Request bodies are size-limited.
- Moderation tools: automod (keyword/regex with a ReDoS-bounded regex engine, link filter, flood), timeouts, bans, an audit log, reports and instance admin controls.

### Supply chain and builds
- `#![forbid(unsafe_code)]` across our crates.
- `cargo-deny` enforces advisories, licenses and sources in CI. Lockfile is committed.
- Desktop updates are signed (minisign) and verified against a key embedded in the app.

## Residual risks and roadmap
- Voice/video are not E2EE yet (planned: SFrame keyed from MLS).
- Without email verification configured, verification levels that depend on email can't be satisfied.
- The rate limiter is in-memory, so multi-node deployments need a shared store.
- An external crypto review and a penetration test are required before 1.0.
