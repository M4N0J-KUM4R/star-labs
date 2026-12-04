#!/usr/bin/env bash
# Run a script inside the disposable Canvas, with the container's own key.
#
# The boot script generates the secret key and writes it to a file with
# mode 0600. The lane's `rails runner` calls go through this wrapper, so
# the key is never an argument of a command line and never appears in the
# workflow's log.
#
# Usage:
#   docker exec canvas-recovery /recovery/canvas_runner.sh /recovery/canvas_mutate.rb
set -uo pipefail

SECRET_FILE=/tmp/recovery/secret_key_base
if [ ! -r "$SECRET_FILE" ]; then
  echo "the container's secret key file is not readable" >&2
  exit 1
fi
SECRET_KEY_BASE="$(cat "$SECRET_FILE")"
export SECRET_KEY_BASE

cd /usr/src/app || exit 1
exec bundle exec rails runner "$@"
