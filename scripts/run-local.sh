#!/usr/bin/env bash
# Arranca el relay en local con la configuración de .env.local.
#
#   ./scripts/run-local.sh            # build de desarrollo
#   ./scripts/run-local.sh --release  # build optimizado
#
# Comprueba antes que los puertos están libres y que Redis responde.

set -euo pipefail
cd "$(dirname "$0")/.."

if [[ ! -f .env.local ]]; then
  echo "Falta .env.local. Créalo con:  cp .env.local.example .env.local" >&2
  exit 1
fi

set -a
# shellcheck disable=SC1091
source .env.local
set +a

port_in_use() {
  if command -v ss >/dev/null 2>&1; then
    ss -ltn "( sport = :$1 )" | grep -q LISTEN
  elif command -v lsof >/dev/null 2>&1; then
    lsof -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1
  else
    return 1
  fi
}

for p in "$PORT" "$INTERNAL_PORT"; do
  if port_in_use "$p"; then
    echo "El puerto $p está ocupado. Para ver quién lo usa:" >&2
    echo "  sudo ss -ltnp | grep ':$p '   (o: sudo lsof -iTCP:$p -sTCP:LISTEN)" >&2
    echo "Cambia PORT / INTERNAL_PORT en .env.local." >&2
    exit 1
  fi
done

if [[ "${STORE_BACKEND:-redis}" == "redis" ]]; then
  if command -v redis-cli >/dev/null 2>&1; then
    redis-cli -h "$REDIS_HOST" -p "$REDIS_PORT" ${REDIS_PASSWORD:+-a "$REDIS_PASSWORD"} ping >/dev/null 2>&1 \
      || { echo "Redis no responde en $REDIS_HOST:$REDIS_PORT. Arráncalo con:" >&2
           echo "  docker compose -f docker-compose.dev.yml up -d" >&2; exit 1; }
  elif command -v docker >/dev/null 2>&1; then
    docker exec radixconnect-relay-redis redis-cli ping >/dev/null 2>&1 \
      || { echo "Redis no responde. Arráncalo con:  docker compose -f docker-compose.dev.yml up -d" >&2; exit 1; }
  fi
fi

echo "Relay en http://$BIND_ADDR:$PORT  (interno: http://$INTERNAL_BIND_ADDR:$INTERNAL_PORT)"
exec cargo run "$@"
