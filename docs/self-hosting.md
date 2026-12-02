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
