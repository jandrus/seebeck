#!/bin/sh
# dpkg calls this as: prerm remove, or: prerm upgrade <new version>
set -eu

if [ "${1:-}" = remove ] && [ -d /run/systemd/system ]; then
  systemctl disable --now seebeck-monitor.service || true
fi
