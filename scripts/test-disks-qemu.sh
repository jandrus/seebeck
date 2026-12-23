#!/bin/bash
# The throwaway virtual machine for scripts/test-disks-vm.sh. Needs QEMU, cloud-localds
# and access to /dev/kvm, but no root. Everything it makes is in one new folder.
#   test-disks-qemu.sh new FOLDER IMAGE       make the machine from an Arch Linux cloud image
#   test-disks-qemu.sh test FOLDER PROGRAMS   run every test. PROGRAMS holds seebeck,
#                                             seebeck-node, packaging/ and scripts/
#   test-disks-qemu.sh start|stop FOLDER
# The image: https://geo.mirror.pkgbuild.com/images/latest/Arch-Linux-x86_64-cloudimg.qcow2
set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }
usage() { sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 2; }
[ $# -ge 2 ] || usage
PORT=${SEEBECK_VM_PORT:-2222}
EMPTY="v1 v2 v3 v4 sata scsi usb n1 n2"

new() {
  local dir=$1 image; image=$(realpath "$2"); [ -f "$image" ] || die "there is no image $2"
  mkdir "$dir" || die "$dir must be a new folder"
  cd "$dir"
  qemu-img create -q -f qcow2 -b "$image" -F qcow2 root.qcow2 20G
  local d; for d in $EMPTY; do qemu-img create -q -f qcow2 "$d.qcow2" 2G; done
  ssh-keygen -q -t ed25519 -N '' -C 'throwaway test machine' -f key
  # The first start installs the tools, then restarts with the kernel that fits them.
  cat > user-data <<EOF
#cloud-config
hostname: seebeck-test
ssh_pwauth: false
users:
  - name: tester
    shell: /bin/bash
    sudo: "ALL=(ALL) NOPASSWD:ALL"
    ssh_authorized_keys: ["$(cat key.pub)"]
package_update: true
package_upgrade: true
packages: [acl, btrfs-progs, cryptsetup, dosfstools, exfatprogs, f2fs-tools, jq, lvm2, mdadm, nfs-utils, nftables, ntfsprogs, xfsprogs]
write_files:
  - path: /etc/seebeck-throwaway-vm
    content: "Every disk of this machine may be formatted.\n"
runcmd: [cp /proc/sys/kernel/random/boot_id /etc/first-start]
power_state: { mode: reboot }
EOF
  cloud-localds seed.img user-data
  start
}

start() {
  local disks=() i
  for i in 1 2 3 4; do
    disks+=(-drive "if=none,id=v$i,file=v$i.qcow2" -device "virtio-blk-pci,drive=v$i,serial=VIRT$i")
  done
  for i in 1 2; do
    local serial=NVMEONE; [ $i = 1 ] || serial=NVMETWO
    disks+=(-device "pcie-root-port,id=port$i,chassis=$i,slot=$i" -drive "if=none,id=n$i,file=n$i.qcow2"
      -device "nvme,bus=port$i,drive=n$i,serial=$serial")
  done
  qemu-system-x86_64 -name seebeck-test -machine q35,accel=kvm -cpu host -smp 4 -m 4G \
    -display none -serial file:console.log -daemonize -pidfile pid \
    -netdev "user,id=net,hostfwd=tcp:127.0.0.1:$PORT-:22" -device virtio-net-pci,netdev=net \
    -drive if=none,id=root,file=root.qcow2 -device virtio-blk-pci,drive=root,bootindex=0,serial=ROOT \
    -drive if=virtio,format=raw,readonly=on,file=seed.img "${disks[@]}" \
    -drive if=none,id=sata,file=sata.qcow2 -device ide-hd,drive=sata,serial=SATA1 \
    -device virtio-scsi-pci,id=scsi -drive if=none,id=sd,file=scsi.qcow2 -device scsi-hd,bus=scsi.0,drive=sd,serial=SCSI1 \
    -device qemu-xhci,id=xhci -drive if=none,id=usb,file=usb.qcow2 -device usb-storage,bus=xhci.0,drive=usb,removable=on,serial=USB1
}

guest() {
  ssh -i key -p "$PORT" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR \
    -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=known_hosts tester@127.0.0.1 "$@"
}

run_tests() {
  local i second='test -s /etc/first-start && ! cmp -s /etc/first-start /proc/sys/kernel/random/boot_id'
  echo "Waiting for the machine. The first time it installs its tools."
  for i in $(seq 100); do
    guest "$second" >/dev/null 2>&1 && break
    [ "$i" -lt 100 ] || die "the machine does not answer. See console.log"
    sleep 3
  done
  tar -C "$1" -cf - seebeck seebeck-node packaging scripts/test-disks-vm.sh | guest 'mkdir -p /tmp/seebeck && tar -C /tmp/seebeck -xf -'
  guest 'cd /tmp/seebeck && { findmnt /srv/test/raid >/dev/null || sudo bash scripts/test-disks-vm.sh prepare . >/dev/null; } && sudo bash scripts/test-disks-vm.sh check'
}

case $1 in
  new) new "$2" "${3:?the image}" ;;
  start) cd "$2" && start ;;
  stop) cd "$2" && kill "$(cat pid)" ;;
  test) programs=$(realpath "${3:?the folder with the programs}"); cd "$2" && run_tests "$programs" ;;
  *) usage ;;
esac
