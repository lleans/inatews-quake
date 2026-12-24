#!/usr/bin/env bash
# Builds the Worker and runs it on http://127.0.0.1:8787, in the container and in local mode only.
# It keeps running after this script ends. Run it again after a change. Stop: docker stop quake-api
set -euo pipefail
source "$(dirname "$0")/container.sh"

docker exec $box sh -c 'pkill -f "[w]rangler dev"; pkill -f "[/]state"; pkill -9 -f "[e]ntry=0.0.0.0:8787"; true'
copy_to api
# opens /watchdog on this computer only
docker exec -w /work/api $box sh -c 'echo WATCHDOG_KEY=only-for-this-computer > .dev.vars'
docker exec -d -w /work/api $box sh -c \
  'exec npx wrangler dev --ip 0.0.0.0 --port 8787 --persist-to /state --show-interactive-dev-session=false > /state/dev.log 2>&1'
echo "building; the log is: docker exec $box tail -f /state/dev.log"
for _ in $(seq 300); do
  # asked inside the container: another program may hold the port on the host
  if docker exec $box curl -fsS -m 20 http://127.0.0.1:8787/v1/health 2>/dev/null; then
    echo
    curl -fsS -m 5 http://127.0.0.1:8787/openapi.yaml 2>/dev/null | cmp -s - "$api/static/openapi.yaml" \
      || echo "but not on this Mac: free the port (lsof -nP -iTCP:8787), then docker restart $box and run this again"
    exit 0
  fi
  sleep 2
done
docker exec $box tail -40 /state/dev.log
exit 1
