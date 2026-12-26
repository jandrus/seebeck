#!/bin/sh
# dpkg calls this as: postinst configure <version that was installed before>
set -eu

# The service cannot start without its account, so a failure here must be seen.
systemd-sysusers seebeck-node.conf

if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  if [ -n "${2:-}" ]; then
    # An upgrade. Only a service that is running is restarted.
    systemctl try-restart seebeck-node.service || true
  fi
fi

if [ -z "${2:-}" ]; then
  echo "Seebeck node installed. Run 'sudo seebeck-node setup', then 'sudo systemctl enable --now seebeck-node.service'."

  # Not a dependency: a new kernel replaces the running one, needs a restart, and can stop
  # drivers from working. That is for the owner of the machine to decide.
  kernel="$(uname -r)"
  major="${kernel%%.*}"
  minor="${kernel#*.}"
  minor="${minor%%[!0-9]*}"
  if [ "$major" -lt 5 ] || { [ "$major" -eq 5 ] && [ "$minor" -lt 10 ]; }; then
    echo "Linux $kernel is too old for the disk readings. All other readings work."
    if grep -q '^VERSION_ID="20.04"' /etc/os-release; then
      echo "To get them as well: 'sudo apt install linux-generic-hwe-20.04', then restart."
    fi
  fi
fi
