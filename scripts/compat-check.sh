#!/usr/bin/env bash
# Batería de compatibilidad: lanza las mismas peticiones contra un relay y
# comprueba código HTTP, cabeceras CORS y cuerpo exactos del original.
#
#   ./scripts/compat-check.sh http://127.0.0.1:8787
#   ./scripts/compat-check.sh https://xxxx.trycloudflare.com
#
# Sirve igual contra el relay original (Bun) para comparar.
# Usa ids aleatorios, así que no interfiere con datos reales.

set -uo pipefail
BASE="${1:?uso: $0 <url-base>}"
BASE="${BASE%/}"

pass=0; fail=0
rnd() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n'; }

# check <nombre> <ruta> <método-http> <cuerpo> <status esperado> <cuerpo esperado|__ANY__> [cors=yes|no]
check() {
  local name="$1" path="$2" verb="$3" body="$4" want_status="$5" want_body="$6" want_cors="${7:-}"
  local hdr out status got_body
  hdr=$(mktemp)
  if [[ -n "$body" ]]; then
    got_body=$(curl -s -D "$hdr" -X "$verb" "$BASE$path" --data-binary "$body")
  else
    got_body=$(curl -s -D "$hdr" -X "$verb" "$BASE$path")
  fi
  status=$(awk 'NR==1{print $2}' "$hdr")
  local ok=1
  [[ "$status" == "$want_status" ]] || ok=0
  if [[ "$want_body" != "__ANY__" && "$got_body" != "$want_body" ]]; then ok=0; fi
  if [[ "$want_cors" == "yes" ]] && ! grep -qi '^access-control-allow-origin: \*' "$hdr"; then ok=0; fi
  if [[ "$want_cors" == "no" ]] && grep -qi '^access-control-allow-origin' "$hdr"; then ok=0; fi
  if (( ok )); then
    pass=$((pass+1)); printf '  ok   %s\n' "$name"
  else
    fail=$((fail+1))
    printf '  FAIL %s\n       esperado: %s %s\n       recibido: %s %s\n' "$name" "$want_status" "$want_body" "$status" "$got_body"
  fi
  rm -f "$hdr"
}

NF='{"error":"Not Found"}'
IR='{"error":"Invalid request"}'
S=$(rnd)
C1="$(rnd)"; C2="$(rnd)"

echo "== Rutas"
check "GET /api/v1 → 404"            /api/v1   GET    ""  404 "$NF" no
check "OPTIONS /api/v1 → 404"        /api/v1   OPTIONS "" 404 "$NF" no
check "POST /random → 404"           /random   POST   "{}" 404 "$NF" no
check "POST /api/v1// → 404"         /api/v1//  POST  "{}" 404 "$NF" no
# Extensión (el original daba 404): barra final aceptada como alias.
check "POST /api/v1/ (barra) válido"  /api/v1/  POST   "{\"method\":\"getRequests\",\"sessionId\":\"$S-b\"}" 200 "[]" yes
check "POST /api/v1?x=1 válido"      "/api/v1?x=1" POST "{\"method\":\"getRequests\",\"sessionId\":\"$S-q\"}" 200 "[]" yes

echo "== Validación"
check "cuerpo vacío → 400"           /api/v1 POST ""                 400 "$IR" no
check "JSON inválido → 400"          /api/v1 POST "{"                400 "$IR" no
check "método desconocido → 400"     /api/v1 POST '{"method":"random"}' 400 "$IR" no
check "array → 400"                  /api/v1 POST '[1]'              400 "$IR" no
check "sessionId número → 400"       /api/v1 POST '{"method":"getRequests","sessionId":1}' 400 "$IR" no
check "sendResponse sin pk ni error" /api/v1 POST "{\"method\":\"sendResponse\",\"sessionId\":\"$S\",\"data\":\"d\"}" 400 "$IR" no
check "getHandshake data:null → 400" /api/v1 POST "{\"method\":\"getHandshakeRequest\",\"sessionId\":\"$S\",\"data\":null}" 400 "$IR" no
check "v2 channelId corto → 400"     /api/v2 POST '{"method":"set","channelId":"abc","data":"x"}' 400 "$IR" no

echo "== v1 requests"
check "sendRequest a → 201"          /api/v1 POST "{\"method\":\"sendRequest\",\"sessionId\":\"$S\",\"data\":\"a\",\"extra\":true}" 201 "" yes
check "sendRequest a (dup) → 201"    /api/v1 POST "{\"method\":\"sendRequest\",\"sessionId\":\"$S\",\"data\":\"a\"}" 201 "" yes
check "getRequests → [\"a\"]"        /api/v1 POST "{\"method\":\"getRequests\",\"sessionId\":\"$S\"}" 200 '["a"]' yes
check "getRequests otra vez → []"    /api/v1 POST "{\"method\":\"getRequests\",\"sessionId\":\"$S\"}" 200 '[]' yes

echo "== v1 responses"
check "sendResponse éxito (+error)"  /api/v1 POST "{\"method\":\"sendResponse\",\"sessionId\":\"$S\",\"publicKey\":\"pk\",\"data\":\"d\",\"error\":\"e\"}" 201 "" yes
check "getResponses → objeto"        /api/v1 POST "{\"method\":\"getResponses\",\"sessionId\":\"$S\"}" 200 "[{\"sessionId\":\"$S\",\"data\":\"d\",\"publicKey\":\"pk\"}]" yes
check "sendResponse error (+data)"   /api/v1 POST "{\"method\":\"sendResponse\",\"sessionId\":\"$S\",\"data\":\"d\",\"error\":\"boom\"}" 201 "" yes
check "getResponses → error"         /api/v1 POST "{\"method\":\"getResponses\",\"sessionId\":\"$S\"}" 200 "[{\"sessionId\":\"$S\",\"error\":\"boom\"}]" yes

echo "== v1 handshake"
check "getHandshakeRequest vacío → {}"  /api/v1 POST "{\"method\":\"getHandshakeRequest\",\"sessionId\":\"$S\"}" 200 '{}' yes
check "sendHandshakeRequest → 201"      /api/v1 POST "{\"method\":\"sendHandshakeRequest\",\"sessionId\":\"$S\",\"data\":\"k1\"}" 201 "" yes
check "sendHandshakeRequest sobrescribe" /api/v1 POST "{\"method\":\"sendHandshakeRequest\",\"sessionId\":\"$S\",\"data\":\"k2\"}" 201 "" yes
check "getHandshakeRequest → k2"        /api/v1 POST "{\"method\":\"getHandshakeRequest\",\"sessionId\":\"$S\",\"data\":\"ignorado\"}" 200 '{"publicKey":"k2"}' yes
check "getHandshakeRequest otra vez"    /api/v1 POST "{\"method\":\"getHandshakeRequest\",\"sessionId\":\"$S\"}" 200 '{}' yes
check "sendHandshakeResponse → 201"     /api/v1 POST "{\"method\":\"sendHandshakeResponse\",\"sessionId\":\"$S\",\"data\":\"r1\"}" 201 "" yes
check "getHandshakeResponse → r1"       /api/v1 POST "{\"method\":\"getHandshakeResponse\",\"sessionId\":\"$S\"}" 200 '{"publicKey":"r1"}' yes
check "handshake string vacía → {}"     /api/v1 POST "{\"method\":\"sendHandshakeResponse\",\"sessionId\":\"$S-e\",\"data\":\"\"}" 201 "" yes
check "getHandshakeResponse vacía"      /api/v1 POST "{\"method\":\"getHandshakeResponse\",\"sessionId\":\"$S-e\"}" 200 '{}' yes

echo "== v2"
check "set C1 → 201"                 /api/v2 POST "{\"method\":\"set\",\"channelId\":\"$C1\",\"data\":\"x\"}" 201 "" yes
check "get [] → []"                  /api/v2 POST '{"method":"get","channelIds":[]}' 200 '[]' yes
check "get [C2,C1] omite vacío"      /api/v2 POST "{\"method\":\"get\",\"channelIds\":[\"$C2\",\"$C1\"]}" 200 "[{\"channelId\":\"$C1\",\"data\":[\"x\"]}]" yes
check "get C1 otra vez → []"         /api/v2 POST "{\"method\":\"get\",\"channelIds\":[\"$C1\"]}" 200 '[]' yes
check "set C1 de nuevo → 201"        /api/v2 POST "{\"method\":\"set\",\"channelId\":\"$C1\",\"data\":\"y\"}" 201 "" yes
check "get [C1,C1] duplicado"        /api/v2 POST "{\"method\":\"get\",\"channelIds\":[\"$C1\",\"$C1\"]}" 200 "[{\"channelId\":\"$C1\",\"data\":[\"y\"]},{\"channelId\":\"$C1\",\"data\":[\"y\"]}]" yes

echo
echo "Resultado: $pass ok, $fail fallos"
(( fail == 0 ))
