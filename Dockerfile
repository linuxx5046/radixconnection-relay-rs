# syntax=docker/dockerfile:1
# radixconnect-relay-rs: imagen mínima, multi-stage y sin root.
#   docker build -t radixconnect-relay-rs .
#   docker run --rm -p 3000:3000 -e REDIS_HOST=redis radixconnect-relay-rs

# ---- build ----
# redis 1.8 necesita Rust >= 1.88. Debian bookworm, igual que el runtime (misma glibc).
FROM rust:1.91-slim-bookworm AS build
WORKDIR /app

# 1) Solo dependencias, para que la caché de Docker no las recompile en cada cambio.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/deps/radixconnect_relay_rs* target/release/radixconnect-relay-rs*

# 2) Código real.
COPY src ./src
RUN cargo build --release --locked

# ---- runtime ----
# distroless/cc: solo glibc + libgcc, sin shell ni gestor de paquetes. Usuario 65532.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /app/target/release/radixconnect-relay-rs /usr/local/bin/radixconnect-relay-rs

# Valores por defecto del original. Todo lo demás se pasa con -e / env del orquestador.
ENV PORT=3000 \
    INTERNAL_PORT=3001 \
    LOG_LEVEL=info \
    LOG_FORMAT=json

# 3000 = API pública (/api/v1, /api/v2). 3001 = interno (/ y /metrics): no lo publiques.
EXPOSE 3000 3001
USER nonroot:nonroot
ENTRYPOINT ["/usr/local/bin/radixconnect-relay-rs"]
