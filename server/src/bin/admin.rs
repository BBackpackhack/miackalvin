//! `miackalvin-admin`: instance administration from the command line.

use clap::{Parser, Subcommand};
use miackalvin_proto::models::UserFlags;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "miackalvin-admin",
    version,
    about = "Administer a Miackalvin instance"
)]
struct Args {
    #[arg(long, short, env = "MIACKALVIN_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a user (optionally as instance admin). Password is read from stdin if omitted.
    CreateUser {
        username: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        admin: bool,
    },
    /// Grant or revoke instance admin.
    SetAdmin {
        username: String,
        #[arg(long)]
        revoke: bool,
    },
    /// Disable / enable a user (disabling also revokes all sessions).
    SetDisabled {
        username: String,
        #[arg(long)]
        enable: bool,
    },
    /// Create an instance registration invite.
    CreateInvite {
        #[arg(long)]
        max_uses: Option<i32>,
        #[arg(long)]
        days: Option<i32>,
    },
    /// Set registration mode: open | invite_only | approval | closed
    SetRegistration { mode: String },
    /// Reset a user's password (and revoke their sessions).
    ResetPassword {
        username: String,
        #[arg(long)]
        password: Option<String>,
    },
    /// Print instance statistics.
    Stats,
    /// Generate a random secret key suitable for `security.secret_key`.
    GenSecret,
}

fn read_password(p: Option<String>) -> anyhow::Result<String> {
    if let Some(p) = p {
        return Ok(p);
    }
    eprint!("Password: ");
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim_end_matches(['\n', '\r']).to_string())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if let Cmd::GenSecret = args.cmd {
        use base64::Engine as _;
        println!(
            "{}",
            base64::engine::general_purpose::STANDARD
                .encode(miackalvin_server::util::random_bytes(32))
        );
        return Ok(());
    }
    let config = miackalvin_server::config::Config::load(args.config.as_deref())?;
    let db = miackalvin_server::db::connect(&config.database.url, 2).await?;
    let sec = &config.security;
    match args.cmd {
        Cmd::CreateUser {
            username,
            password,
            admin,
        } => {
            let username = username.to_lowercase();
            miackalvin_proto::validate::username(&username).map_err(|e| anyhow::anyhow!(e))?;
            let pw = read_password(password)?;
            miackalvin_proto::validate::password(&pw).map_err(|e| anyhow::anyhow!(e))?;
            let hash = miackalvin_server::auth::password::hash_async(
                sec.argon2_memory_kib,
                sec.argon2_iterations,
                pw,
            )
            .await?;
            let id = miackalvin_proto::UserId::new();
            let flags = if admin {
                UserFlags::INSTANCE_ADMIN.bits()
            } else {
                0
            } as i32;
            let mut tx = db.begin().await?;
            sqlx::query("INSERT INTO users (id, username, flags) VALUES ($1, $2, $3)")
                .bind(id.0)
                .bind(&username)
                .bind(flags)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
                .bind(id.0)
                .bind(hash)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            println!(
                "created user {username} ({id}){}",
                if admin { " [admin]" } else { "" }
            );
        }
        Cmd::SetAdmin { username, revoke } => {
            let q = if revoke {
                "UPDATE users SET flags = flags & ~$2 WHERE lower(username) = lower($1)"
            } else {
                "UPDATE users SET flags = flags | $2 WHERE lower(username) = lower($1)"
            };
            let n = sqlx::query(q)
                .bind(&username)
                .bind(UserFlags::INSTANCE_ADMIN.bits() as i32)
                .execute(&db)
                .await?
                .rows_affected();
            anyhow::ensure!(n == 1, "no such user");
            println!("ok");
        }
        Cmd::SetDisabled { username, enable } => {
            let n = sqlx::query("UPDATE users SET disabled = $2 WHERE lower(username) = lower($1)")
                .bind(&username)
                .bind(!enable)
                .execute(&db)
                .await?
                .rows_affected();
            anyhow::ensure!(n == 1, "no such user");
            if !enable {
                sqlx::query("DELETE FROM sessions WHERE user_id = (SELECT id FROM users WHERE lower(username) = lower($1))").bind(&username).execute(&db).await?;
            }
            println!("ok");
        }
        Cmd::CreateInvite { max_uses, days } => {
            let code = miackalvin_server::util::random_code(12);
            let admin: Option<uuid::Uuid> = sqlx::query_scalar(
                "SELECT id FROM users WHERE flags & $1 <> 0 ORDER BY created_at LIMIT 1",
            )
            .bind(UserFlags::INSTANCE_ADMIN.bits() as i32)
            .fetch_optional(&db)
            .await?;
            sqlx::query("INSERT INTO instance_invites (code, created_by, max_uses, expires_at) VALUES ($1, $2, $3, CASE WHEN $4::int IS NULL THEN NULL ELSE now() + make_interval(days => $4::int) END)")
                .bind(&code)
                .bind(admin.unwrap_or_default())
                .bind(max_uses)
                .bind(days)
                .execute(&db)
                .await?;
            println!("{code}");
        }
        Cmd::SetRegistration { mode } => {
            anyhow::ensure!(
                ["open", "invite_only", "approval", "closed"].contains(&mode.as_str()),
                "invalid mode"
            );
            sqlx::query("UPDATE instance_settings SET registration = $1")
                .bind(&mode)
                .execute(&db)
                .await?;
            println!("registration = {mode}");
        }
        Cmd::ResetPassword { username, password } => {
            let pw = read_password(password)?;
            miackalvin_proto::validate::password(&pw).map_err(|e| anyhow::anyhow!(e))?;
            let hash = miackalvin_server::auth::password::hash_async(
                sec.argon2_memory_kib,
                sec.argon2_iterations,
                pw,
            )
            .await?;
            let n = sqlx::query("UPDATE user_credentials SET password_hash = $2, failed_logins = 0, locked_until = NULL WHERE user_id = (SELECT id FROM users WHERE lower(username) = lower($1))")
                .bind(&username)
                .bind(hash)
                .execute(&db)
                .await?
                .rows_affected();
            anyhow::ensure!(n == 1, "no such user");
            sqlx::query("DELETE FROM sessions WHERE user_id = (SELECT id FROM users WHERE lower(username) = lower($1))").bind(&username).execute(&db).await?;
            println!("password reset; sessions revoked");
        }
        Cmd::Stats => {
            let (u, g, m): (i64, i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM guilds), (SELECT count(*) FROM messages)").fetch_one(&db).await?;
            println!("users: {u}\nguilds: {g}\nmessages: {m}");
        }
        Cmd::GenSecret => unreachable!(),
    }
    Ok(())
}
