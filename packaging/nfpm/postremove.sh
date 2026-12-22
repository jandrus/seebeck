#!/bin/sh
# dpkg calls this as: postrm remove, purge or upgrade
set -eu

if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
if [ "${1:-}" = purge ] && [ -d /var/lib/seebeck ]; then
  echo "The monitor's history and settings are still in /var/lib/seebeck."
fi
