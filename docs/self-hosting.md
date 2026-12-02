# Self-hosting Miackalvin

## Requirements
- A Linux host with Docker (or build from source with Rust ≥ 1.88).
- PostgreSQL 15+ (bundled in compose).
- A domain name and a TLS-terminating reverse proxy (a Caddy example is included).
- UDP port 3478 open for voice and video. Optionally a TURN server (coturn profile) for users behind strict NATs.

## Quick start (Docker Compose)
```sh
cp deploy/.env.example deploy/.env
docker run --rm miackalvin/server miackalvin-admin gen-secret   # → SECRET_KEY
$EDITOR deploy/.env
docker compose -f deploy/docker-compose.yml up -d --build
```
Open `https://your.domain` and register. **The first account becomes the instance administrator.** Registration is invite-only by default. To change that:
```sh
docker compose -f deploy/docker-compose.yml exec server miackalvin-admin set-registration open
docker compose -f deploy/docker-compose.yml exec server miackalvin-admin create-invite --max-uses 5 --days 7
```

## From source
```sh
scripts/dev-db.sh                      # or point MIACKALVIN_DATABASE__URL at your Postgres
cargo build --release -p miackalvin-server --bins
(cd apps/ui && trunk build --release)
MIACKALVIN_SERVER__WEB_ROOT=apps/ui/dist \
MIACKALVIN_SECURITY__SECRET_KEY=$(target/release/miackalvin-admin gen-secret) \
target/release/miackalvin-server --config deploy/config.example.toml
```

## Configuration
See `deploy/config.example.toml`. Any key can be set via `MIACKALVIN_<SECTION>__<KEY>`.

## Admin CLI
`miackalvin-admin create-user | set-admin | set-disabled | create-invite | set-registration | reset-password | stats | gen-secret`

## Backups
- Database: `pg_dump` the `miackalvin` database (e.g. nightly).
- Media: back up the `data` volume (`/data/media`).
- Keep the `SECRET_KEY` safe. Losing it invalidates stored TOTP seeds (users would need to re-enrol 2FA).

## Upgrades
Pull or rebuild the image and restart. Migrations run automatically at startup.

## Desktop app updates
The desktop apps update from the project's signed GitHub releases, not from your instance. Your server version and your users' desktop app versions are independent; the protocol is versioned (`PROTOCOL_VERSION`) so older clients get a clear error rather than misbehaving.

## Behind Cloudflare
The web app, API and gateway (WebSockets) all work through Cloudflare's proxy (orange cloud) or a Cloudflare Tunnel. Voice and video **don't**: they use UDP, which Cloudflare's proxy doesn't carry.

1. **Client IPs:** set `MIACKALVIN_SERVER__TRUST_PROXY=true` and `MIACKALVIN_SERVER__CLIENT_IP_HEADER=cf-connecting-ip`, so rate limits and lockouts see real visitors instead of Cloudflare's edge.
2. **Lock the origin:** only accept HTTP from Cloudflare. Either firewall port 8080/443 to [Cloudflare's IP ranges](https://www.cloudflare.com/ips/), or use a Cloudflare Tunnel (`cloudflared`) and expose no HTTP port at all. Otherwise anyone who finds the origin IP can bypass Cloudflare and forge the client-IP header.
3. **Voice/video:** open UDP 3478 on the origin and set `MIACKALVIN_VOICE__PUBLIC_IP` to the server's real public IP. Clients connect to it directly, which means the origin IP is visible to voice users. To keep it private, run a TURN server elsewhere (`turn_urls` / `turn_secret`) and only expose that.
4. **Cloudflare settings:** turn off *Rocket Loader*, *Email Address Obfuscation* and *Automatic HTML minification*. They inject or rewrite scripts, which Miackalvin's strict Content-Security-Policy blocks, and that breaks the app. Use SSL mode **Full (strict)**. WebSockets are on by default; the gateway's 30 s heartbeat keeps connections well inside Cloudflare's 100 s idle limit.
5. **Uploads:** Cloudflare's free and pro plans cap request bodies at 100 MB, so keep `max_upload_bytes` at or below that (the default is 50 MB).
6. **Caching:** `/media/*` responses are immutable and safe to cache, since keys are unguessable and E2EE files are ciphertext. Don't add cache rules for `/api/*` or `/gateway`.
7. **Passkeys:** the WebAuthn RP ID is your domain, which is unaffected by the proxy.
