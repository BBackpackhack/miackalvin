use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "miackalvin-server",
    version,
    about = "Miackalvin self-hosted chat server"
)]
struct Args {
    /// Path to config.toml
    #[arg(long, short, env = "MIACKALVIN_CONFIG")]
    config: Option<PathBuf>,
    /// Log as JSON (for log aggregation).
    #[arg(long, env = "MIACKALVIN_LOG_JSON")]
    log_json: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,miackalvin_server=info,tower_http=warn,sqlx=warn".into());
    if args.log_json {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
    let config = miackalvin_server::config::Config::load(args.config.as_deref())?;
    miackalvin_server::app::serve(config).await
}
