#!/bin/sh
set -eu
if command -v systemd-sysusers >/dev/null 2>&1; then
  systemd-sysusers seebeck-monitor.conf || true
fi
if command -v systemd-tmpfiles >/dev/null 2>&1; then
  systemd-tmpfiles --create seebeck.conf || true
fi
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
echo "Seebeck Monitor installed. Run 'sudo seebeck setup' then 'sudo systemctl enable --now seebeck-monitor.service'."
