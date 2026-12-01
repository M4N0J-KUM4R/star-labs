#!/usr/bin/env bash
# The one switch: every pair back to Rails, enabled pairs included.
#
# This is the tested rollback for the staging front edge
# (infra/star-edge/nginx.conf): it empties the allowlist file and reloads
# the edge. It lives outside star-http and touches nothing star-http owns,
# so it works exactly when star-http cannot be restarted — which is what
# it is for. migration/tools/parity/star_edge_check.py drives this script
# as shipped, and docs/production-cutover.md documents it.
#
# Staging runs it as root with no environment (the paths below are the
# unit's paths). Elsewhere, point the variables at another prefix:
# STAR_EDGE_PREFIX  where enabled.map lives (and the conf, unless
#                   STAR_EDGE_CONF names it)
# STAR_EDGE_NGINX   the nginx binary
# STAR_EDGE_UNIT    the systemd unit to reload; set it empty when there is
#                   no systemd — the unit's ExecReload is the same nginx
#                   reload the script then runs directly.
set -euo pipefail

PREFIX="${STAR_EDGE_PREFIX:-/etc/star-edge}"
NGINX="${STAR_EDGE_NGINX:-/usr/sbin/nginx}"
CONF="${STAR_EDGE_CONF:-$PREFIX/nginx.conf}"
UNIT="${STAR_EDGE_UNIT-star-edge}"

if [[ ! -f "$PREFIX/enabled.map" ]]; then
  echo "star-edge rollback: $PREFIX/enabled.map does not exist" >&2
  exit 1
fi

# Empty the allowlist: Rails answers every pair again, enabled ones
# included. The file is the switch — an empty allowlist is the default
# posture, and emptying it touches nothing star-http owns.
: > "$PREFIX/enabled.map"

if [[ -n "$UNIT" ]]; then
  systemctl reload "$UNIT"
else
  "$NGINX" -c "$CONF" -p "$PREFIX" -s reload
fi
