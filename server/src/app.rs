use crate::api::middleware;
use crate::config::{Config, Env};
use crate::content::cache::RingCache;
use crate::db::AsyncConnectionPool;
use crate::{admin, api, db, filesystem, web};
use axum::Router;
use blake3::KEY_LEN;
use reqwest::Client as HttpClient;
use std::error::Error;
use std::fmt::Display;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
#[cfg(unix)]
use tokio::signal::unix::SignalKind;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::normalize_path::NormalizePathLayer;
use tower_layer::Layer;
use tracing::{debug, error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use utoipa_swagger_ui::SwaggerUi;

#[derive(Clone)]
pub struct AppState {
    pub env: Arc<Env>,
    pub config: Arc<Config>,
    pub downloader: HttpClient,
    pub connection_pool: AsyncConnectionPool,
    pub content_cache: Arc<Mutex<RingCache>>,
    pub content_key: [u8; KEY_LEN],
}

impl AppState {
    pub fn new(
        downloader: HttpClient,
        connection_pool: AsyncConnectionPool,
        env: Arc<Env>,
        config: Arc<Config>,
    ) -> Self {
        /// Max number of elements in the content cache. Should be roughly as large
        /// as the number of files expected to be queued for upload at once.
        const CONTENT_CACHE_SIZE: usize = 100;

        let content_key = blake3::derive_key("Oxibooru content hash", config.content_secret.as_bytes());
        Self {
            env,
            config,
            downloader,
            connection_pool,
            content_cache: Arc::new(Mutex::new(RingCache::new(CONTENT_CACHE_SIZE))),
            content_key,
        }
    }

    pub fn full_url(&self, relative_url: &str) -> String {
        let domain = if let Some(domain) = self.config.domain.as_ref() {
            domain.as_str()
        } else if let Some(port) = self.env.domain_port {
            &format!("http://localhost:{port}")
        } else {
            ""
        };

        let domain = domain.trim_end_matches('/');
        let relative_url = relative_url.trim_start_matches('/');
        format!("{domain}/{relative_url}")
    }
}

/// Returns the number of threads that the global rayon thread pool will
/// be constructed with. The rayon thread pool is currently only used when
/// executing admin commands.
pub fn num_rayon_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |threads| std::cmp::max(threads.get() / 2, 1))
}

/// Initializes logging using [`tracing_subscriber`].
pub fn enable_tracing(config: &Config) {
    let initialize = |filter: EnvFilter| {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().without_time())
            .init();
    };
    match EnvFilter::try_new(&config.log_filter) {
        Ok(filter) => initialize(filter),
        Err(err) => {
            initialize(EnvFilter::new(&config.log_filter));
            warn!("Log filter is invalid. Some or all directives may be ignored. Details:\n{err}");
        }
    }
}

/// Runs database migrations, initializes snapshot counter, and spawns any long-running tasks.
pub fn initialize(state: &AppState) -> Result<(), Box<dyn Error + Send + Sync>> {
    if let Some(migration_range) = db::run_database_migrations(&state.connection_pool)? {
        db::run_server_migrations(state, migration_range)?;
    }

    if state.config.args.admin_mode {
        admin::command_line_mode(state);
        std::process::exit(0);
    }

    let mut conn = state.connection_pool.get_blocking()?;
    db::check_signature_version(&mut conn)?; // We do this after admin mode check so that users can update signatures
    middleware::initialize_snapshot_counter(&mut conn)?;
    filesystem::spawn_temporary_uploads_cleanup_task(Arc::clone(&state.env));
    Ok(())
}

pub async fn run(state: AppState) -> std::io::Result<()> {
    let server_port = state.env.server_port;
    let app = routes(state);

    let address = format!("0.0.0.0:{server_port}");
    let listener = TcpListener::bind(address).await?;
    info!("Oxibooru server running on {} threads", Handle::current().metrics().num_workers());
    debug!("listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

pub fn compression_layer() -> CompressionLayer {
    const LEVEL: CompressionLevel = CompressionLevel::Precise(3);
    CompressionLayer::new().quality(LEVEL)
}

/// Logs given `message` and `error` to console and terminates the process.
pub fn shutdown<E: Display>(message: &str, error: E) -> ! {
    error!("{message}. Details:\n{error}");
    std::process::exit(1)
}

fn routes(state: AppState) -> Router {
    let (api_router, open_api) = api::routes(state.clone()).split_for_parts();
    let api_router = NormalizePathLayer::trim_trailing_slash().layer(api_router);
    web::routes(state)
        .nest_service("/api", api_router)
        .merge(SwaggerUi::new("/docs").url("/apidoc/openapi.json", open_api))
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("Ctrl+C handler must be installable");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(SignalKind::terminate())
            .expect("Signal handler must be installable")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    info!("Stopping server...");
}
