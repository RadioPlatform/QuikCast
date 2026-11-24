#!/usr/bin/env bash
# Smoke-test a Quikcast image: it must accept its default config, start as non-root and
# answer its health endpoints. Usage: scripts/docker-smoke.sh IMAGE
set -euo pipefail

image=${1:?usage: docker-smoke.sh IMAGE}
name="quikcast-smoke-$$"
secrets=$(mktemp -d)
cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$secrets"
}
trap cleanup EXIT

# The container runs as non-root, so the secret must be world-readable.
printf '%s' "smoke-test-secret-not-for-production" > "$secrets/radio-source"
chmod 755 "$secrets"
chmod 644 "$secrets/radio-source"

echo "== config check"
docker run --rm -v "$secrets:/etc/quikcast/secrets:ro" "$image" --config /etc/quikcast/quikcast.toml --check

echo "== start"
docker run -d --name "$name" -v "$secrets:/etc/quikcast/secrets:ro" "$image" >/dev/null

uid=$(docker exec "$name" id -u)
if [ "$uid" = 0 ]; then
  echo "::error::container runs as root"
  exit 1
fi

for _ in $(seq 1 30); do
  if docker exec "$name" curl -fsS http://127.0.0.1:9090/health/live >/dev/null 2>&1; then
    live=1
    break
  fi
  sleep 1
done
if [ -z "${live:-}" ]; then
  echo "::error::/health/live did not answer within 30s"
  docker logs "$name"
  exit 1
fi
docker exec "$name" curl -fsS http://127.0.0.1:9090/health/ready >/dev/null
echo "== ok (uid $uid)"
