//! radixconnect-relay-rs: relay de Radix Connect compatible con las APIs v1 y v2 del original.
//!
//! Módulo 1 (base): configuración, logs, errores y los dos servidores HTTP con
//! apagado ordenado.
//! Módulo 2: almacenamiento (Redis standalone/cluster o memoria) y métricas.
//! Módulos 3-6: validación (equivalente zod), API v1, API v2 y router HTTP.


mod api;
mod config;
mod error;
mod http;
mod metrics;
mod store;

use std::net::SocketAddr;

use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::config::{Config, LogFormat};
use crate::metrics::metrics;
use crate::store::Store;

#[tokio::main]
async fn main() {
    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            // Todavía no hay logger: stderr directo y salida con error.
            eprintln!("error de configuración: {e}");
            std::process::exit(2);
        }
    };

    init_tracing(&config);
    tracing::info!(?config, "configuración cargada");

    if let Err(e) = run(config).await {
        tracing::error!(error = %e, "el servidor terminó con error");
        std::process::exit(1);
    }
}

fn init_tracing(config: &Config) {
    // LOG_LEVEL acepta "info", "debug", ... o directivas completas de EnvFilter.
    let filter = EnvFilter::try_new(&config.log_level).unwrap_or_else(|e| {
        eprintln!("LOG_LEVEL inválido ({e}); uso \"info\"");
        EnvFilter::new("info")
    });

    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false);

    match config.log_format {
        LogFormat::Json => builder.json().flatten_event(true).init(),
        LogFormat::Pretty => builder.init(),
    }
}

async fn run(config: Config) -> std::io::Result<()> {
    let public_listener = bind(config.public_addr, "API pública").await?;
    let internal_listener = bind(config.internal_addr, "servidor interno").await?;

    // Inicializa el registro de métricas antes de servir.
    let _ = metrics();
    let store = Store::from_config(&config);

    let public_app = http::public_router(&config, store);
    let internal_app = http::internal_router();

    // Señal de apagado compartida por los dos servidores.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("señal de apagado recibida, cerrando conexiones");
        let _ = shutdown_tx.send(());
    });

    let mut rx_public = shutdown_rx.clone();
    let public = axum::serve(public_listener, public_app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = rx_public.changed().await;
        });

    let mut rx_internal = shutdown_rx;
    let internal = axum::serve(internal_listener, internal_app)
        .with_graceful_shutdown(async move {
            let _ = rx_internal.changed().await;
        });

    // Si cualquiera de los dos falla, se para todo el proceso.
    tokio::try_join!(
        async { public.await },
        async { internal.await },
    )?;

    tracing::info!("apagado completado");
    Ok(())
}

async fn bind(addr: SocketAddr, name: &str) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(addr).await.map_err(|e| {
        std::io::Error::new(e.kind(), format!("no se pudo abrir {name} en {addr}: {e}"))
    })?;
    tracing::info!("{name} escuchando en http://{addr}");
    Ok(listener)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo instalar el manejador de SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
