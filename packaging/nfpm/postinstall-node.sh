#!/bin/sh
set -eu
if command -v systemd-sysusers >/dev/null 2>&1; then
  systemd-sysusers seebeck-node.conf || true
fi
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
echo "Seebeck Node installed. Run 'sudo seebeck-node setup' then 'sudo systemctl enable --now seebeck-node.service'."
