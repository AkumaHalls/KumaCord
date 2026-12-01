#!/bin/sh
# Read-only probe of the KumaCord hub on the production VPS.
# The address (and the key path) come from the environment, so no machine address
# is written down in the repository:
#   KUMA_HOST=... KUMA_KEY=/path/to/key ./tools/vps-probe.sh
# Prints: repo commit, tag, dirty files, container age, and whether the running
# hub answers /api/admin/structure (404 = old build, 405/400/401/200 = new build).
set -u
: "${KUMA_HOST:?set KUMA_HOST to the VPS address}"
KEY=${KUMA_KEY:-$HOME/.ssh/id_ed25519}
SSH="ssh -i $KEY -o StrictHostKeyChecking=no -o BatchMode=yes -o ConnectTimeout=15 -o LogLevel=ERROR ubuntu@$KUMA_HOST"

echo "=== repo ==="
$SSH 'cd /home/ubuntu/KumaCord && git log --oneline -1 && git describe --tags 2>/dev/null; git status --short | head -5'

echo "=== container ==="
$SSH 'docker ps --filter name=kumacord --format "{{.Names}} {{.Image}} {{.Status}} {{.CreatedAt}}"'

echo "=== imagem build ==="
$SSH 'docker inspect kumacord --format "{{.Created}}"'

echo "=== rota structure no hub em execucao ==="
$SSH 'curl -s -o /dev/null -w "POST /api/admin/structure -> %{http_code}\n" -X POST -H "Content-Type: application/json" -d "{}" --max-time 8 http://127.0.0.1:7890/api/admin/structure'

echo "=== versao do hub no log ==="
$SSH 'docker logs kumacord 2>&1 | grep -i -m3 -E "listening|version|1\.[0-9]" | tail -3'
