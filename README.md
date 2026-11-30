# radixconnect-relay-rs

A Radix Connect Mobile relay written in Rust. It is a drop-in replacement for
[radixdlt/radix-connect-relay](https://github.com/radixdlt/radix-connect-relay):
same v1 and v2 APIs, same responses, same Redis keys and values (it can run
side by side with instances of the original) and the same Prometheus metrics.

Tested end to end on mainnet with the Android wallet (connect, login and a
transaction), with `scripts/compat-check.sh` (37/37) and with `scripts/e2e-sim.mjs`.

## Endpoints

| Server | Path | Purpose |
|---|---|---|
| Public (`PORT`, 3000) | `POST /api/v1` | `sendRequest`, `getRequests`, `sendResponse`, `getResponses`, `sendHandshakeRequest`, `getHandshakeRequest`, `sendHandshakeResponse`, `getHandshakeResponse` |
| Public | `POST /api/v2` | `set`, `get` (channels) |
| Internal (`INTERNAL_PORT`, 3001) | `GET /` | `OK` (liveness) |
| Internal | `GET /metrics` | Prometheus |

Any other path or method (including `OPTIONS`) returns `404 {"error":"Not Found"}`.
Invalid JSON or a failed validation returns `400 {"error":"Invalid request"}`.
Both match the original.

## Running

**With cargo** (Rust 1.88 or later):

```sh
cargo build --release
REDIS_HOST=127.0.0.1 ./target/release/radixconnect-relay-rs
```

**With Docker:**

```sh
docker build -t radixconnect-relay-rs .
docker run --rm -p 3000:3000 \
  -e REDIS_HOST=redis -e REDIS_PASSWORD=... -e REDIS_TTL=600 \
  radixconnect-relay-rs
```

The image is multi-stage, with a `distroless/cc` runtime and a non-root user (65532).
Do not expose port 3001 to the internet: it only serves metrics and probes.

**Locally, for testing** (Redis in Docker plus cloudflared): copy
`.env.local.example` to `.env.local`, run `docker compose -f docker-compose.dev.yml up -d`,
then run `scripts/run-local.sh`. The full guide is in `TESTING.md`.

**Without Redis** (development only): `STORE_BACKEND=memory`.

## Environment variables

Empty values count as unset. If a value is invalid, the process exits at startup
with code 2 and a clear message.

### From the original (same name and same default)

| Variable | Default | Description |
|---|---|---|
| `PORT` | `3000` | Public API port |
| `INTERNAL_PORT` | `3001` | Internal server port (`/`, `/metrics`) |
| `REDIS_HOST` | `127.0.0.1` | Redis host (in cluster mode, the seed node) |
| `REDIS_PORT` | `6379` | Redis port |
| `REDIS_CLUSTER_MODE` | (off) | `enabled` turns on cluster mode (exact match, as in the original) |
| `REDIS_PASSWORD` | (none) | Redis password. It is now also used in cluster mode |
| `REDIS_TTL` | `30` | TTL of each key in seconds (production uses 600). Must be greater than 0 |

### New (all optional; the defaults keep the original's behaviour)

| Variable | Default | Description |
|---|---|---|
| `BIND_ADDR` | `0.0.0.0` | IP the public API listens on |
| `INTERNAL_BIND_ADDR` | `0.0.0.0` | IP of the internal server. Set it to `127.0.0.1` if nothing outside the host needs it |
| `REDIS_CONNECT_TIMEOUT_MS` | `5000` | Timeout for connecting to Redis |
| `REDIS_COMMAND_TIMEOUT_MS` | `3000` | Timeout for each Redis operation (exceeding it returns 500) |
| `MAX_BODY_BYTES` | `102400` | Maximum body size (same as the production ingress). Exceeding it returns 413. `0` = no limit |
| `MAX_ITEMS_PER_KEY` | `1000` | Maximum number of distinct items per session or channel. Exceeding it returns 429. `0` = no limit |
| `MAX_SESSION_ID_LEN` | `1024` | Maximum length of a v1 `sessionId` (longer returns 400) |
| `RATE_LIMIT_PER_SEC` | `0` | Requests per second per IP. `0` = disabled. Recommended: 20 |
| `RATE_LIMIT_BURST` | `2 × RATE_LIMIT_PER_SEC` | Allowed burst (recommended: 40). Exceeding it returns 429 with `Retry-After: 1` |
| `TRUST_PROXY_HEADERS` | `false` | Takes the client IP from `CF-Connecting-IP` or `X-Forwarded-For`. Enable it only behind a trusted proxy (cloudflared, nginx); if the relay is reachable directly, these headers can be spoofed |
| `REQUEST_TIMEOUT_MS` | `15000` | Maximum time per request (exceeding it returns 408) |
| `MAX_CONCURRENT_REQUESTS` | `0` | Concurrent requests; any beyond it wait their turn. `0` = no limit |
| `ACCESS_LOG` | `false` | `true` logs one INFO line per request. Without it, only 4xx and 5xx responses are logged (WARN) |
| `LOG_LEVEL` | `info` | `error`, `warn`, `info`, `debug`, `trace`, or `tracing` directives (`EnvFilter`) |
| `LOG_FORMAT` | `json` | `json` (one JSON line, like pino) or `pretty` |
| `STORE_BACKEND` | `redis` | `redis` or `memory` (process memory, development only) |

## Differences from the original

Every valid response is identical. Only the following changes:

1. **Trailing slash.** `/api/v1/` and `/api/v2/` are also accepted. The Android
   wallet posts to the configured URL as-is, and with a trailing slash the original
   returned 404. `/api/v1//` and any other variant still return 404.
2. **Per-IP rate limit** (optional, off by default): 429 `{"error":"Too Many Requests"}`.
3. **Limits:** body size (413 `{"error":"Payload Too Large"}`), items per key (429),
   `sessionId` length (400) and time per request (408).
4. **Cluster password:** `REDIS_PASSWORD` also applies with `REDIS_CLUSTER_MODE=enabled`.
5. **Atomic reads:** `SMEMBERS` and `DEL` run in a single Lua script, so a message
   that arrives between the two is no longer lost. Writes check the cap and run
   `SADD` and `EXPIRE` in the same script. Redis keys and types are unchanged.
6. **Redis down:** the server still starts and retries the connection in the
   background. Meanwhile, and whenever an operation exceeds its timeout, it returns
   500 right away instead of piling requests up in memory.
7. **500 errors** have a generic body, `{"error":"Internal Server Error"}`. The
   details go only to the log.
8. **Logging:** configurable level (default `info`; the original was fixed at debug).
   4xx and 5xx responses are always logged as WARN, with the path, RPC method, IP,
   origin and user agent. With `ACCESS_LOG=true` everything is logged. The password
   never appears in the logs.
9. **Configuration is validated at startup** (for example, `REDIS_TTL=abc` or `0` is an error).
10. **Metrics:** same names, help strings and buckets. `request_size` measures the
    actual body bytes instead of re-serializing the JSON. Process metrics are
    `process_*` instead of `nodejs_*`.
11. **Configurable bind address** for both servers.
12. **In-memory backend** for development (`STORE_BACKEND=memory`).

## Weaknesses of the original and their status

| # | Weakness in the original | Status |
|---|---|---|
| 1 | No body size limit in the application (only in the ingress) | ✅ `MAX_BODY_BYTES` → 413 |
| 2 | Uncapped sets, uncapped `sessionId` and sliding TTL: Redis can be filled up | ✅ `MAX_ITEMS_PER_KEY` (atomic in Lua) and `MAX_SESSION_ID_LEN` |
| 3 | `SMEMBERS` and `DEL` run separately: messages get lost | ✅ Atomic Lua script |
| 4 | v2 `get` does up to 100 reads per request, with an unbounded response | ✅ Parallel reads; each repeated key is read only once; size is bounded by #2 |
| 5 | No rate limiting | ✅ Per-IP `RATE_LIMIT_PER_SEC` / `RATE_LIMIT_BURST` |
| 6 | Redis has no timeouts and an unbounded offline queue (OOM when Redis is down) | ✅ Connect and command timeouts; immediate 500 |
| 7 | Possible stack-trace leaks in 500 responses | ✅ Generic body; details only in the log |
| 8 | Internal server on `0.0.0.0` with metrics exposed | ⚠️ Partial: `INTERNAL_BIND_ADDR` is configurable, but defaults to `0.0.0.0` so Kubernetes probes keep working. Do not expose port 3001 |
| 9 | `REDIS_PASSWORD` ignored in cluster mode | ✅ Also sent in cluster mode (tested with 3 nodes and `requirepass`) |
| 10 | An invalid `REDIS_TTL` silently breaks every write | ✅ Validated at startup |
| 11 | No read timeouts (slowloris) | ⚠️ Partial: `REQUEST_TIMEOUT_MS` bounds the body and processing. Header reading has no timeout of its own; that is left to the proxy in front (cloudflared or nginx) |
| 12 | Log level fixed at debug, one line per request | ✅ `LOG_LEVEL` (default `info`) and optional `ACCESS_LOG` |
| 13 | 400 and 404 responses shared between requests | ✅ A new response per request |
| 14 | Re-serializes the body just to measure its size | ✅ Measures the received length |
| 15 | No authentication: anyone who knows a `sessionId` or `channelId` can read, consume or overwrite | ❌ By design. Changing it would break the API and existing clients. Protection comes from the protocol: ids are random and the content is end-to-end encrypted (X25519 + AES-256-GCM). The rate limit makes guessing ids harder |

## Development

```sh
cargo clippy --all-targets
cargo test
REDIS_TEST_HOST=127.0.0.1 cargo test -- --test-threads=1   # also against a real Redis
scripts/compat-check.sh http://127.0.0.1:8787             # exact compatibility with the original
node scripts/e2e-sim.mjs http://127.0.0.1:8787              # simulated dApp + wallet with real encryption
```

## License

Business Source License 1.1

Apache-2.0, on 5 years and totally free to radixdlt or radixdao entities.
