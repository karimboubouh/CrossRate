//! Command line entry point: run the service or manage device credentials.

use clap::{Parser, Subcommand};
use crossrate_server::db::Db;
use crossrate_server::monitor::LiveMarket;
use crossrate_server::providers;
use crossrate_server::push::Dispatcher;
use crossrate_server::state::AppState;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "crossrate-server",
    version,
    about = "Private CrossRate monitoring service",
    long_about = "Runs one independent market monitor per registered device and delivers alerts through APNs/FCM. Nothing is exposed without a device bearer token."
)]
struct Cli {
    /// Path to the SQLite database (env CROSSRATE_DB_PATH).
    #[arg(long, global = true, env = "CROSSRATE_DB_PATH", default_value = "crossrate.db")]
    db: String,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP service and every device monitor.
    Serve {
        /// Listen address (env CROSSRATE_BIND).
        #[arg(long, env = "CROSSRATE_BIND", default_value = "127.0.0.1:8080")]
        bind: String,
    },
    /// Manage device credentials (local administrative CLI only).
    Device {
        #[command(subcommand)]
        action: DeviceAction,
    },
}

#[derive(Subcommand)]
enum DeviceAction {
    /// Create a device and print its bearer token once.
    Create {
        #[arg(long, default_value = "unnamed")]
        label: String,
    },
    /// List devices without exposing tokens.
    List,
    /// Replace a device token and print the new one once.
    Rotate { id: String },
    /// Revoke a device, stop its monitor and fail queued push events.
    Revoke { id: String },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(cli))
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command.unwrap_or(Command::Serve {
        bind: "127.0.0.1:8080".to_string(),
    }) {
        Command::Serve { bind } => serve(&cli.db, &bind).await,
        Command::Device { action } => administer(&cli.db, action).await,
    }
}

async fn administer(db_path: &str, action: DeviceAction) -> anyhow::Result<()> {
    let db = Db::open(db_path).await?;
    match action {
        DeviceAction::Create { label } => {
            let (device, token) = db.create_device(&label).await?;
            println!("device: {}", device.id);
            println!("label:  {}", device.label);
            println!("token:  {token}");
            println!();
            println!("Store this token now. The server keeps only its SHA-256 hash.");
        }
        DeviceAction::List => {
            let devices = db.list_devices().await?;
            if devices.is_empty() {
                println!("no devices");
                return Ok(());
            }
            println!(
                "{:<20} {:<20} {:>10} {:>9} {:>8} {:>8} {:>8}",
                "ID", "LABEL", "REVISION", "REVOKED", "PLATFORM", "TOKEN", "SNAPSHOT"
            );
            for device in devices {
                println!(
                    "{:<20} {:<20} {:>10} {:>9} {:>8} {:>8} {:>8}",
                    device.id,
                    truncate(&device.label, 20),
                    device.settings_rev,
                    if device.revoked_at.is_some() { "yes" } else { "no" },
                    device.push_platform.as_deref().unwrap_or("-"),
                    if device.push_invalid {
                        "invalid"
                    } else if device.push_platform.is_some() {
                        "valid"
                    } else {
                        "-"
                    },
                    device
                        .snapshot_ts
                        .map(|ts| ts.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                );
            }
        }
        DeviceAction::Rotate { id } => match db.rotate_token(&id).await? {
            Some(token) => {
                println!("device: {id}");
                println!("token:  {token}");
                println!();
                println!("The previous token no longer works. Store this one now.");
            }
            None => anyhow::bail!("device {id} does not exist or is revoked"),
        },
        DeviceAction::Revoke { id } => {
            if db.revoke_device(&id).await? {
                println!("device {id} revoked; monitoring and queued alerts stopped");
            } else {
                anyhow::bail!("device {id} does not exist or was already revoked");
            }
        }
    }
    Ok(())
}

async fn serve(db_path: &str, bind: &str) -> anyhow::Result<()> {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if std::env::var("CROSSRATE_LOG_FORMAT")
        .map(|value| value.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    let db = Db::open(db_path).await?;
    let market = Arc::new(LiveMarket::new(crossrate_core::http::client()));
    let (push_sender, push_configured) = providers::sender_from_env();
    if !push_configured {
        tracing::warn!(
            "APNs/FCM credentials are not configured; alerts will be persisted but not delivered"
        );
    }
    let state = AppState::new(db, market, push_configured);

    let started = state.start_all_monitors().await?;
    tracing::info!(db = %db_path, monitors = started, "monitors started");

    let dispatcher = Dispatcher::new(
        state.db.clone(),
        push_sender,
        state.push_wake.clone(),
    );
    let dispatcher_task = tokio::spawn(dispatcher.run());

    let app = crossrate_server::api::router(state.clone());
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(
        bind = %bind,
        version = AppState::version(),
        "crossrate-server listening"
    );

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    state.monitors.stop_all().await;
    dispatcher_task.abort();
    result?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown requested");
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        value.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}
