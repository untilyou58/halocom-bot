#!/usr/bin/env bash
# End-to-end test of the video worker against an isolated Postgres. Run from Git Bash:
#   video-worker/tests/e2e_worker.sh            # deterministic path (VIDEO_NO_AI=1), no Claude cost
#   E2E_AI=1 video-worker/tests/e2e_worker.sh   # real Claude calls (~0.5 USD); key read from ../.env (read-only mount)
# Options: KEEP=1 keeps containers/volume afterwards; E2E_OUT=<dir> copies the rendered mp4/jpg there.
set -euo pipefail
export MSYS_NO_PATHCONV=1

here="$(cd "$(dirname "$0")/.." && pwd)"
here_w="$(cd "$here" && (pwd -W 2>/dev/null || pwd))"
repo_w="$(cd "$here/.." && (pwd -W 2>/dev/null || pwd))"
IMG=halocom-video-worker:test
NET=videoworker-test-net
DB=videoworker-test-db
WK=videoworker-test-worker
VOL=videoworker-test-media
E2E_AI="${E2E_AI:-0}"
LOGDIR="${E2E_LOG_DIR:-$(mktemp -d)}"
DBURL="postgresql://postgres:test@$DB:5432/halocom"

cleanup() {
  docker logs "$WK" > "$LOGDIR/worker.log" 2>&1 || true
  echo "worker log: $LOGDIR/worker.log"
  if [ "${KEEP:-0}" != "1" ]; then
    docker rm -f "$WK" "$DB" >/dev/null 2>&1 || true
    docker network rm "$NET" >/dev/null 2>&1 || true
    docker volume rm "$VOL" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

docker rm -f "$WK" "$DB" >/dev/null 2>&1 || true
docker volume rm "$VOL" >/dev/null 2>&1 || true
docker network rm "$NET" >/dev/null 2>&1 || true

echo "== build image"
docker build -q -t "$IMG" "$here_w" >/dev/null

echo "== start isolated postgres ($DB, no host port)"
docker network create "$NET" >/dev/null
docker volume create "$VOL" >/dev/null
docker run -d --name "$DB" --network "$NET" -e POSTGRES_PASSWORD=test -e POSTGRES_DB=halocom pgvector/pgvector:pg17 >/dev/null
for i in $(seq 1 60); do
  docker exec "$DB" pg_isready -U postgres -d halocom >/dev/null 2>&1 && break
  sleep 1
done
sleep 2
for f in "$here"/../migrations/*.sql; do
  docker exec -i "$DB" psql -q -v ON_ERROR_STOP=1 -U postgres -d halocom < "$f" >/dev/null
done
echo "   migrations applied: $(ls "$here"/../migrations/*.sql | wc -l)"

echo "== fixtures (edge-tts voice, synthetic phone footage)"
docker run --rm --network "$NET" -v "$VOL:/media" -e DATABASE_URL="$DBURL" "$IMG" \
  sh -c "pip install -q --disable-pip-version-check edge-tts==7.4.2 && python /app/tests/e2e.py setup"

echo "== start worker (E2E_AI=$E2E_AI)"
models=(-v videoworker-test-models:/models -e WHISPER_CACHE=/models)
if docker volume inspect videolab_cache >/dev/null 2>&1; then
  models=(-v videolab_cache:/vlcache:ro -e WHISPER_CACHE=/vlcache/hf/fw)
fi
ai=(-e VIDEO_NO_AI=1)
if [ "$E2E_AI" = "1" ]; then
  ai=(-v "$repo_w/.env:/secrets/.env:ro" -e SECRETS_ENV_FILE=/secrets/.env -e VIDEO_NO_AI=0)
fi
docker run -d --name "$WK" --network "$NET" -v "$VOL:/media" "${models[@]}" "${ai[@]}" \
  -e DATABASE_URL="$DBURL" -e HF_HUB_OFFLINE="${HF_HUB_OFFLINE:-0}" "$IMG" >/dev/null

echo "== run tests"
set +e
docker run --rm --network "$NET" -v "$VOL:/media" -e DATABASE_URL="$DBURL" -e E2E_AI="$E2E_AI" "$IMG" \
  python /app/tests/e2e.py test 2>&1 | tee "$LOGDIR/test.log"
rc=${PIPESTATUS[0]}
set -e

if [ -n "${E2E_OUT:-}" ]; then
  mkdir -p "$E2E_OUT"
  out_w="$(cd "$E2E_OUT" && (pwd -W 2>/dev/null || pwd))"
  docker run --rm -v "$VOL:/media:ro" -v "$out_w:/out" "$IMG" \
    sh -c 'find /media -path "*/renders/*" -name "*.mp4" -o -path "*/renders/*" -name "*.jpg" | xargs -r -I{} cp {} /out/'
  echo "renders copied to $E2E_OUT"
fi
echo "logs: $LOGDIR"
exit $rc
