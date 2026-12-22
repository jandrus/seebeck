#!/bin/sh
# dpkg calls this as: postinst configure <version that was installed before>
set -eu

# The service cannot start without its account, so a failure here must be seen.
systemd-sysusers seebeck-monitor.conf
systemd-tmpfiles --create seebeck.conf

if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  if [ -n "${2:-}" ]; then
    # An upgrade. Only a service that is running is restarted.
    systemctl try-restart seebeck-monitor.service || true
  fi
fi

if [ -z "${2:-}" ]; then
  echo "Seebeck monitor installed. Run 'sudo seebeck setup', then 'sudo systemctl enable --now seebeck-monitor.service'."
fi
