#!/bin/bash
# Tests disk monitoring on real file systems, seen by the installed services.
#
# It FORMATS DISKS, so it runs only inside the throwaway machine that
# scripts/test-disks-qemu.sh starts. Run it there as root, with the two programs
# and the folder packaging/ next to each other:
#   test-disks-vm.sh prepare FOLDER    once: file systems of every kind, both services
#   test-disks-vm.sh check             every test, about three and a half minutes
set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || die "run this as root"
systemd-detect-virt -q --vm || die "this is not a virtual machine"
[ -e /etc/seebeck-throwaway-vm ] || die "this machine is not marked as throwaway (/etc/seebeck-throwaway-vm)"

T=/srv/test          # where the test disks are mounted
STICK=/run/media/tester/STICK
NQN=nqn.2026-12.test:disk

# The disk with this serial number, which only the throwaway machine has.
disk() {
  local found; found=$(lsblk -dnpo NAME,SERIAL | awk -v s="$1" '$2 == s { print $1 }')
  [ -b "$found" ] || die "there is no disk with the serial number $1"
  [ "$(lsblk -dnbo SIZE "$found")" = 2147483648 ] || die "$found is not one of the test disks"
  echo "$found"
}
place() { mkdir -p "$2"; mount "${@:3}" "$1" "$2"; }

prepare() {
  local from=$1 v1 v2 v3 v4 sata scsi usb nvme1 nvme2
  v1=$(disk VIRT1); v2=$(disk VIRT2); v3=$(disk VIRT3); v4=$(disk VIRT4)
  sata=$(disk SATA1); scsi=$(disk SCSI1); usb=$(disk USB1); nvme1=$(disk NVMEONE); nvme2=$(disk NVMETWO)
  mkdir -p "$T"

  # A disk of its own for /home, with what was there before.
  mkfs.ext4 -q "$v1"; place "$v1" /mnt; cp -a /home/. /mnt/; umount /mnt; mount "$v1" /home

  # Layers on two disks: RAID, Btrfs, LVM, and LVM inside LUKS.
  local d; for d in "$v2" "$v3"; do printf 'size=600M\nsize=600M\n,\n' | sfdisk -q --label gpt "$d"; done
  udevadm settle
  mdadm --create /dev/md/test --level=1 --raid-devices=2 --metadata=1.2 --run "${v2}1" "${v3}1" 2>&1 | grep -v '^mdadm: ' || true
  mkfs.ext4 -q /dev/md/test; place /dev/md/test $T/raid
  mkfs.btrfs -q -d raid1 -m raid1 "${v2}2" "${v3}2"; place "${v2}2" $T/btrfs
  btrfs -q subvolume create $T/btrfs/sub; place "${v3}2" $T/btrfs-sub -o subvol=sub
  vgcreate -q testlvm "${v2}3" >/dev/null; lvcreate -q -l 100%FREE -n data testlvm >/dev/null
  mkfs.xfs -q /dev/testlvm/data; place /dev/testlvm/data $T/lvm
  printf secret > /root/key; cryptsetup luksFormat -q --pbkdf pbkdf2 --pbkdf-force-iterations 1000 "${v3}3" /root/key
  cryptsetup open --key-file /root/key "${v3}3" testluks
  vgcreate -q testinluks /dev/mapper/testluks >/dev/null; lvcreate -q -l 100%FREE -n data testinluks >/dev/null
  mkfs.ext4 -q /dev/testinluks/data; place /dev/testinluks/data $T/luks

  # Small partitions for the special places.
  printf 'size=300M\nsize=300M\nsize=300M\nsize=300M\n,\n' | sfdisk -q --label gpt "$v4"; udevadm settle
  local p; for p in 1 2 3 4; do mkfs.ext4 -q -m 0 "${v4}$p"; done
  mkdir -p $T/acl $T/private $T/above; chmod 0700 $T/acl $T/private
  place "${v4}1" $T/acl/disk; place "${v4}2" $T/private/disk; place "${v4}3" $T/above/disk; place "${v4}4" $T/small
  mkntfs -q -Q "${v4}5" >/dev/null 2>&1; place "${v4}5" $T/ntfs -t ntfs3

  # One disk on each kind of connection.
  mkfs.ext4 -q "$sata"; place "$sata" $T/sata
  mkfs.f2fs -q "$scsi" >/dev/null; place "$scsi" $T/scsi
  mkfs.exfat -q "$usb" >/dev/null; place "$usb" $STICK
  mkfs.vfat --mbr=n "$nvme1" >/dev/null; place "$nvme1" $T/nvme1
  mkfs.ext4 -q "$nvme2"; place "$nvme2" $T/nvme2

  # What is not a local disk: an image, an NFS share and an NVMe drive over the network.
  truncate -s 200M /root/image /root/remote; mkfs.ext4 -q /root/image; place /root/image $T/image -o loop
  mkdir -p /root/export; echo "/root/export 127.0.0.1(rw,no_root_squash,fsid=7)" > /etc/exports
  systemctl start nfs-server; exportfs -ra; place 127.0.0.1:/root/export $T/nfs -t nfs
  modprobe -a nvmet nvmet-tcp nvme-tcp; local c=/sys/kernel/config/nvmet
  mkdir $c/subsystems/$NQN $c/subsystems/$NQN/namespaces/1 $c/ports/1; echo 1 > $c/subsystems/$NQN/attr_allow_any_host
  losetup -f --show /root/remote > $c/subsystems/$NQN/namespaces/1/device_path; echo 1 > $c/subsystems/$NQN/namespaces/1/enable
  echo tcp > $c/ports/1/addr_trtype; echo ipv4 > $c/ports/1/addr_adrfam; echo 127.0.0.1 > $c/ports/1/addr_traddr; echo 4420 > $c/ports/1/addr_trsvcid
  ln -s $c/subsystems/$NQN $c/ports/1/subsystems/
  echo "transport=tcp,traddr=127.0.0.1,trsvcid=4420,nqn=$NQN" > /dev/nvme-fabrics; sleep 1; udevadm settle
  local remote; remote=$(lsblk -dnpo NAME,SIZE | awk '/nvme/ && $2 == "200M" { print $1 }')
  mkfs.ext4 -q "$remote"; place "$remote" $T/nvme-tcp

  # The programs, with the files that the packages install.
  install -m 755 "$from"/{seebeck,seebeck-node} /usr/bin/
  install -m 644 "$from"/packaging/systemd/*.service /etc/systemd/system/
  install -m 644 "$from"/packaging/sysusers/*.conf /usr/lib/sysusers.d/; systemd-sysusers
  install -Dm 644 "$from"/packaging/config/node.toml /etc/seebeck/node.toml
  install -Dm 644 "$from"/packaging/config/monitor.toml /etc/seebeck/monitor.toml
  setfacl -m u:seebeck-node:x $T/acl
  SEEBECK_ADMIN_PASSWORD=only-for-this-test seebeck setup --non-interactive --admin-user admin \
    --allow-anonymous-view true --bind 127.0.0.1:8080 --node here=http://127.0.0.1:9110 >/dev/null
  systemctl daemon-reload; systemctl start seebeck-node seebeck-monitor
}

FAILED=0
ok() { # ok WHAT COMMAND...: the command must succeed
  if "${@:2}"; then echo "ok    $1"; else echo "FAIL  $1"; FAILED=1; fi
}
NOW=/run/seebeck-test.json
look() { curl -sf -m 5 127.0.0.1:9110/api/v1/telemetry > $NOW; }
says() { jq -e "$1" $NOW >/dev/null; }
# A new reading at once, instead of after 30 seconds.
fresh() {
  systemctl reset-failed seebeck-node 2>/dev/null || true   # systemd allows five starts in ten seconds
  timeout 20 systemctl restart seebeck-node || return 1
  for _ in $(seq 20); do sleep 0.5; look && says .filesystems.complete && return; done; return 1
}
at() { says ".filesystems.items | map(select(.path == \"$1\")) | length == 1 and (.[0] | $2)"; }
absent() { says ".filesystems.items | all(.path != \"$1\")"; }
same_as_kernel() { # the bytes that statfs gives, less than 1 MiB apart, because / is in use
  local size blocks free avail; read -r size blocks free avail < <(stat -f -c '%S %b %f %a' "$1")
  at "$1" "((.used_bytes - $(((blocks - free) * size))) | fabs) < 1048576 and ((.free_bytes - $((avail * size))) | fabs) < 1048576"
}
nothing_private() { # no UUID, no serial number, no name of a user
  local answer word; answer=$(cat $NOW; curl -sf 127.0.0.1:9110/metrics)
  for word in tester $(lsblk -no UUID; lsblk -dno SERIAL); do
    if grep -qF -- "$word" <<< "$answer"; then echo "      found: $word"; return 1; fi
  done
}
alerts() { seebeck alerts --json | jq -r '.data[].message'; }
alert() { grep -qF -- "$1" <<< "$(alerts)"; }
fill() {
  local size avail; read -r size avail < <(stat -f -c '%S %a' "$1")
  fallocate -l $((avail * size * 97 / 100)) "$1/filler"
}

check() {
  local usb nvme pci xhci p start
  usb=$(disk USB1); xhci=$(readlink -f "/sys/block/${usb##*/}" | grep -oE '[0-9a-f:]+\.[0-9]/usb'); xhci=${xhci%/usb}
  nvme=$(disk NVMETWO); pci=$(basename "$(readlink -f "/sys/block/${nvme##*/}/device/device")")

  echo "== What the installed service sees"
  ok "the service reads its disks" fresh
  for p in / /home $T/raid $T/btrfs $T/lvm $T/luks $T/ntfs $T/sata $T/scsi $T/nvme1 $T/nvme2 $T/small $T/above/disk; do
    ok "$p: the kernel's numbers, a lasting identity" eval "same_as_kernel $p && at $p '.temporary_id == false and .removable == false'"
  done
  ok "the USB stick is removable" at "/run/media/…/STICK" .removable
  ok "a folder that the service may not enter: listed without sizes" at $T/private/disk ".used_pct == null"
  for p in $T/btrfs-sub $T/nfs $T/image $T/nvme-tcp; do ok "$p is left out" absent "$p"; done
  ok "two NVMe drives, not the one over the network" says '(.nvme.items | length) == 2 and .nvme.complete and all(.nvme.items[]; .temp_c > 0)'
  ok "nothing private leaves the machine" nothing_private

  echo "== Special cases"
  umount $T/acl/disk; echo 3 > /proc/sys/vm/drop_caches; mount "$(disk VIRT4)1" $T/acl/disk; fresh
  ok "an access list that the kernel has not read yet: listed without sizes" at $T/acl/disk ".used_pct == null"
  sudo -u seebeck-node test -d $T/acl/disk; fresh
  ok "the same once somebody has gone through that folder" same_as_kernel $T/acl/disk
  umount $T/ntfs
  if mount -i -t ntfs "$(disk VIRT4)5" $T/ntfs; then
    fresh; ok "the newer NTFS driver, without its inode count" eval "same_as_kernel $T/ntfs && at $T/ntfs '.fs_type == \"ntfs\" and .inodes_used_pct == null'"
    umount $T/ntfs
  else echo "skip  this kernel has no newer NTFS driver"; fi
  mount -t ntfs3 "$(disk VIRT4)5" $T/ntfs
  mount -o remount,ro $T/sata; fresh; ok "a disk that has become read-only says so" at $T/sata .read_only
  mount -o remount,rw $T/sata; fresh

  echo "== Everything goes wrong at once"
  for _ in $(seq 40); do seebeck disks --json | jq -e '[.data[].filesystems.items[]?] | length > 10' >/dev/null && break; sleep 1; done
  ok "no alert before" test -z "$(alerts)"
  start=$SECONDS
  for p in / /home $T/small; do fill "$p"; done
  umount $T/sata
  mdadm --fail /dev/md/test "$(disk VIRT3)1" 2>/dev/null
  echo 1 > "/sys/bus/pci/devices/$pci/remove"           # its file system stays mounted
  echo "$xhci" > /sys/bus/pci/drivers/xhci_hcd/unbind    # pulls the stick
  mount -t nfs 127.0.0.1:/root/export $T/above           # a share over a folder with a disk
  nft 'add table inet dead; add chain inet dead in { type filter hook input priority 0; }; add rule inet dead in tcp dport 2049 drop; add rule inet dead in tcp sport 2049 drop'
  sleep 35; look
  ok "the node still answers, with new readings" says "(.collected_at | sub(\"\\\\..*\"; \"Z\") | fromdate) > (now - 15) and (.filesystems.taken_at | sub(\"\\\\..*\"; \"Z\") | fromdate) > (now - 40)"
  ok "both lists are complete, without errors" says '.filesystems.complete and .nvme.complete and .errors == null'
  ok "a disk below the dead share is not looked up" absent $T/above/disk
  ok "a RAID with one disk left is still read" at $T/raid ".used_pct != null"
  for _ in $(seq 140); do [ "$(alerts | wc -l)" -ge 7 ] && break; sleep 1; done
  echo "      $((SECONDS - start)) seconds later:"; alerts | sed 's/^/      /'
  ok "full: / and /home and a small disk" eval 'alert "Disk / on" && alert "Disk /home on" && alert "Disk /srv/test/small on"'
  ok "not mounted: the unmounted, the pulled and the covered disk" eval 'alert "/srv/test/sata on here is not mounted" && alert "/srv/test/nvme2 on here is not mounted" && alert "/srv/test/above/disk on here is not mounted"'
  ok "the pulled NVMe drive is missing" alert "(QEMU NVMe Ctrl) is missing"
  ok "nothing else, so nothing about the stick" test "$(alerts | wc -l)" = 7
  # systemd itself waits for the server if a local disk lies below the share, so not with that one.
  umount -l $T/above
  ok "the service starts while an NFS server is dead" fresh

  echo "== Everything comes back"
  nft delete table inet dead
  for p in "" /home $T/small; do truncate -s 0 "$p/filler"; done
  umount -l $T/nvme2 "$STICK"
  echo 1 > /sys/bus/pci/rescan; echo "$xhci" > /sys/bus/pci/drivers/xhci_hcd/bind
  mdadm /dev/md/test --remove "$(disk VIRT3)1" --add "$(disk VIRT3)1" 2>/dev/null
  sleep 3; udevadm settle
  mount "$(disk NVMETWO)" $T/nvme2; mount "$(disk SATA1)" $T/sata; mount "$(disk USB1)" "$STICK"
  for _ in $(seq 75); do [ -z "$(alerts)" ] && break; sleep 1; done
  ok "every alert has ended" test -z "$(alerts)"
  if [ $FAILED = 0 ]; then echo "All tests passed."; else die "at least one test failed"; fi
}

case ${1:-} in
  prepare) prepare "${2:?the folder with the programs}" ;;
  check) check ;;
  *) die "usage: $0 prepare FOLDER | check" ;;
esac
