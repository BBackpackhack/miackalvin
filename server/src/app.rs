//! Application assembly: state construction, router + middleware, background
//! tasks and serving.

use crate::auth::SecretBox;
use crate::bus::EventBus;
use crate::config::Config;
use crate::gateway::registry::Registry;
use crate::media::FsStorage;
use crate::perms::PermService;
use crate::ratelimit::RateLimiter;
use crate::state::{AppState, Inner};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, Method, header};
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

#[derive(Default)]
pub struct BuildOptions {
    pub disable_rate_limits: bool,
}

pub async fn build_state(config: Config, opts: &BuildOptions) -> anyhow::Result<AppState> {
    let db = crate::db::connect(&config.database.url, config.database.max_connections).await?;
    let secret = match &config.security.secret_key {
        Some(s) => {
            use base64::Engine as _;
            let raw = base64::engine::general_purpose::STANDARD
                .decode(s.trim())
                .unwrap_or_else(|_| s.as_bytes().to_vec());
            anyhow::ensure!(
                raw.len() >= 32,
                "security.secret_key must be at least 32 bytes (base64)"
            );
            raw
        }
        None => {
            tracing::warn!(
                "security.secret_key not set — generating an ephemeral key. TOTP secrets will not survive restarts. Set MIACKALVIN_SECURITY__SECRET_KEY in production!"
            );
            crate::util::random_bytes(32)
        }
    };
    // Prime the timing-equalisation dummy hash so the first unknown-user login
    // costs the same as a real one (no enumeration oracle). See MK-02.
    crate::auth::password::warm_dummy_hash(
        config.security.argon2_memory_kib,
        config.security.argon2_iterations,
    );
    let storage: Arc<dyn crate::media::Storage> =
        Arc::new(FsStorage::new(config.storage.path.clone())?);
    seed_instance(&db, &config).await?;
    crate::seed::seed_builtin_content(&db, storage.as_ref(), &config).await?;
    let voice: Arc<dyn crate::voice::VoiceService> = if config.voice.enabled {
        Arc::new(crate::voice::sfu::SfuVoice::start(&config.voice)?)
    } else {
        Arc::new(crate::voice::basic::BasicVoice::new())
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    Ok(AppState::new(Inner {
        perms: PermService::new(db.clone()),
        db,
        secrets: SecretBox::from_secret(&secret),
        bus: EventBus::new(),
        registry: Registry::new(),
        storage,
        ratelimit: if opts.disable_rate_limits {
            RateLimiter::disabled()
        } else {
            RateLimiter::new()
        },
        voice,
        http,
        started_at: chrono::Utc::now(),
        config,
    }))
}

/// Apply config defaults to the instance row on first boot.
async fn seed_instance(db: &sqlx::PgPool, config: &Config) -> anyhow::Result<()> {
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(db)
        .await?;
    if users == 0 {
        sqlx::query("UPDATE instance_settings SET name = $1, registration = $2")
            .bind(&config.instance.name)
            .bind(crate::db::enum_str(&config.instance.registration))
            .execute(db)
            .await?;
    }
    Ok(())
}

pub fn router(state: AppState) -> Router {
    let cfg = &state.config.server;
    let mut origins: Vec<HeaderValue> = cfg
        .cors_origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect();
    if let Ok(u) = url::Url::parse(&cfg.public_url)
        && let Ok(v) = u.origin().ascii_serialization().parse()
    {
        origins.push(v);
    }
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static(crate::auth::CSRF_HEADER),
        ])
        .max_age(Duration::from_secs(3600));

    let api = Router::new()
        .nest(miackalvin_proto::routes::API_PREFIX, crate::api::router())
        .route(
            miackalvin_proto::routes::GATEWAY,
            axum::routing::get(crate::gateway::gateway_handler),
        )
        .merge(crate::api::root_router())
        .route("/healthz", axum::routing::get(|| async { "ok" }));

    let mut app = api.with_state(state.clone());

    if let Some(root) = &cfg.web_root {
        let index = root.join("index.html");
        let serve = tower_http::services::ServeDir::new(root)
            .fallback(tower_http::services::ServeFile::new(index));
        app = app.fallback_service(serve);
    }

    let https = cfg.public_url.starts_with("https://");
    let mut app = app
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(cors)
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
        .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("permissions-policy"),
            HeaderValue::from_static("camera=(self), microphone=(self), display-capture=(self), geolocation=()"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self' ws: wss:; font-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
            ),
        ))
        .layer(TraceLayer::new_for_http());
    if https {
        app = app.layer(SetResponseHeaderLayer::overriding(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=63072000; includeSubDomains"),
        ));
    }
    app
}

/// Periodic maintenance.
pub fn spawn_background(state: AppState) {
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        loop {
            tick.tick().await;
            for (gw_session, user, went_offline) in s.registry.sweep() {
                s.voice.session_closed(&s, &gw_session, user).await;
                if !went_offline {
                    continue;
                }
                let offline = miackalvin_proto::models::Presence {
                    user_id: user,
                    status: miackalvin_proto::models::Status::Offline,
                    custom_status: None,
                    activities: vec![],
                };
                let audience = crate::gateway::socket::presence_audience(&s, user).await;
                s.dispatch(
                    crate::bus::Target::Users(audience),
                    miackalvin_proto::gateway::Event::PresenceUpdate(offline),
                )
                .await;
            }
            s.ratelimit.sweep();
        }
    });
    let s = state;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(600));
        loop {
            tick.tick().await;
            let _ = sqlx::query("DELETE FROM auth_tickets WHERE expires_at < now()")
                .execute(&s.db)
                .await;
            let _ = sqlx::query("DELETE FROM sessions WHERE expires_at < now()")
                .execute(&s.db)
                .await;
        }
    });
}

/// Hooks for workstreams to start their own background workers (search
/// indexer, embed fetcher, poll expiry, event reminders…). Each is spawned once.
pub fn spawn_workers(state: &AppState) {
    crate::api::embeds::spawn(state.clone());
    crate::api::search::spawn(state.clone());
    crate::api::polls::spawn(state.clone());
    crate::api::events::spawn(state.clone());
    crate::api::uploads::spawn(state.clone());
    crate::api::e2ee::spawn(state.clone());
}

pub async fn serve(config: Config) -> anyhow::Result<()> {
    let bind = config.server.bind;
    let state = build_state(config, &BuildOptions::default()).await?;
    spawn_background(state.clone());
    spawn_workers(&state);
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(%bind, "Miackalvin listening");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
