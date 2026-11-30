//! Métricas Prometheus con los MISMOS nombres, textos de ayuda y buckets que el original
//! (`src/metrics/metrics.ts`), para que dashboards y alertas sigan funcionando.
//!
//! Diferencias inevitables:
//! - No existen las métricas `nodejs_*` (eran del runtime de Bun/Node).
//!   Las `process_*` (CPU, memoria, fds) sí se exponen en Linux.
//! - `radix_connect_relay_request_size_bytes` mide los bytes reales del cuerpo
//!   (el original medía la longitud del JSON re-serializado).

use std::sync::OnceLock;

use prometheus::{Encoder, Histogram, HistogramOpts, IntCounter, Registry, TextEncoder};

pub struct Metrics {
    registry: Registry,

    // Contadores v1
    pub add_request: IntCounter,
    pub add_response: IntCounter,
    pub get_responses: IntCounter,
    pub get_requests: IntCounter,
    pub add_handshake_request: IntCounter,
    pub get_handshake_request: IntCounter,
    pub add_handshake_response: IntCounter,
    pub get_handshake_response: IntCounter,

    // Contadores v2
    pub get_data: IntCounter,
    pub set_data: IntCounter,

    // Tiempos de Redis en milisegundos
    pub redis_get_time: Histogram,
    pub redis_set_time: Histogram,
    pub redis_delete_time: Histogram,

    // Tamaños
    pub request_size: Histogram,
    pub response_size: Histogram,
}

static METRICS: OnceLock<Metrics> = OnceLock::new();

/// Acceso global a las métricas (se crean la primera vez que se usan).
pub fn metrics() -> &'static Metrics {
    METRICS.get_or_init(Metrics::new)
}

impl Metrics {
    fn new() -> Self {
        let registry = Registry::new();

        let counter = |name: &str, help: &str| {
            let c = IntCounter::new(name, help).expect("nombre de métrica válido");
            registry
                .register(Box::new(c.clone()))
                .expect("métrica registrada una sola vez");
            c
        };

        let histogram = |name: &str, help: &str, buckets: Vec<f64>| {
            let h = Histogram::with_opts(HistogramOpts::new(name, help).buckets(buckets))
                .expect("histograma válido");
            registry
                .register(Box::new(h.clone()))
                .expect("métrica registrada una sola vez");
            h
        };

        // client.linearBuckets(1, 0.5, 20) y client.linearBuckets(20000, 20000, 50)
        let time_buckets = || prometheus::linear_buckets(1.0, 0.5, 20).expect("buckets válidos");
        let size_buckets =
            || prometheus::linear_buckets(20_000.0, 20_000.0, 50).expect("buckets válidos");

        let m = Metrics {
            add_request: counter(
                "radix_connect_relay_add_request_count",
                "The number of added requests",
            ),
            add_response: counter(
                "radix_connect_relay_add_response_count",
                "The number of added responses",
            ),
            get_responses: counter(
                "radix_connect_relay_get_responses_count",
                "The number of requests to get relay responses",
            ),
            get_data: counter(
                "radix_connect_relay_get_data_count",
                "The number of HTTP requests to get data",
            ),
            set_data: counter(
                "radix_connect_relay_set_data_count",
                "The number of HTTP requests to set data",
            ),
            get_requests: counter(
                "radix_connect_relay_get_requests_count",
                "The number of requests to get relay requests",
            ),
            add_handshake_request: counter(
                "radix_connect_relay_add_handshake_request_count",
                "The number of added handshake requests",
            ),
            get_handshake_request: counter(
                "radix_connect_relay_get_handshake_request_count",
                "The number of requests to get relay request",
            ),
            add_handshake_response: counter(
                "radix_connect_relay_add_handshake_response_count",
                "The number of added handshake responses",
            ),
            get_handshake_response: counter(
                "radix_connect_relay_get_handshake_response_count",
                "The number of responses to get relay response",
            ),
            redis_get_time: histogram(
                "radix_connect_relay_redis_get_time",
                "The time it takes in milliseconds for redis to get value",
                time_buckets(),
            ),
            redis_set_time: histogram(
                "radix_connect_relay_redis_set_time",
                "The time it takes in milliseconds for redis to set value",
                time_buckets(),
            ),
            redis_delete_time: histogram(
                "radix_connect_relay_redis_delete_time",
                "The time it takes in milliseconds for redis to delete value",
                time_buckets(),
            ),
            request_size: histogram(
                "radix_connect_relay_request_size_bytes",
                "The size of the requests in bytes",
                size_buckets(),
            ),
            response_size: histogram(
                "radix_connect_relay_response_size_bytes",
                "The size of the response in bytes",
                size_buckets(),
            ),
            registry,
        };

        // Equivalente parcial de collectDefaultMetrics(): métricas process_* (solo Linux).
        #[cfg(target_os = "linux")]
        {
            let pc = prometheus::process_collector::ProcessCollector::for_self();
            if let Err(e) = m.registry.register(Box::new(pc)) {
                tracing::warn!(error = %e, "no se pudo registrar el colector de proceso");
            }
        }

        m
    }

    /// Exposición en formato texto de Prometheus.
    pub fn render(&self) -> String {
        let mut buf = Vec::with_capacity(16 * 1024);
        if let Err(e) = TextEncoder::new().encode(&self.registry.gather(), &mut buf) {
            tracing::error!(error = %e, "error codificando métricas");
        }
        String::from_utf8(buf).unwrap_or_default()
    }
}

/// Milisegundos transcurridos desde `start`, como `performance.now()` en el original.
pub fn elapsed_ms(start: std::time::Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}
