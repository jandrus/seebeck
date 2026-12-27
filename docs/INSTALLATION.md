# Installation

Seebeck is two programs. The **node** runs on every machine you want to watch. The **monitor** runs on one machine, which can be one of them.

| System | How | Tested on |
|---|---|---|
| [Arch Linux, CachyOS](#arch-linux-and-cachyos) | AUR | Arch Linux |
| [Debian, Ubuntu](#debian-and-ubuntu) | APT repository | Debian 11 to 13, Ubuntu 20.04, 22.04, 24.04 and 26.04 |
| [NixOS](#nixos) | flake or module | NixOS 26.11 |
| [Any other Linux with systemd](#any-other-linux) | build it yourself | Ubuntu 24.04 |

- [Set up and start](#set-up-and-start)
- [The installer, for scripts and AI agents](#the-installer-for-scripts-and-ai-agents)
- [First administrator, users and groups](#first-administrator-users-and-groups)
- [Security](#security)
- [Know that the monitor itself is alive](#know-that-the-monitor-itself-is-alive)
- [Upgrade from v0.1.0](#upgrade-from-v010)
- [Settings files](#settings-files)
- [How long readings are kept](#how-long-readings-are-kept)
- [Check your build](#check-your-build)

## Arch Linux and CachyOS

Use an AUR helper such as `yay` or `paru`:

```bash
yay -S seebeck-node-bin      # on each machine you want to watch
yay -S seebeck-monitor-bin   # on the one machine that runs the monitor
```

Then [set up and start](#set-up-and-start) both.

`seebeck-node` and `seebeck-monitor`, without `-bin`, build the same programs from the source code. That takes a few minutes and needs Rust, Node.js and 4 GB of memory.

**Changing from one to the other:** pacman then puts your settings aside, and the node answers everyone again after its next start. Take them back right away, the same for `monitor`:

```bash
sudo mv /etc/seebeck/node.toml.pacsave /etc/seebeck/node.toml
sudo systemctl restart seebeck-node
```

**Copying a package you built to other machines:** `makepkg` uses the compiler settings of your system. On CachyOS these say `target-cpu=native`, so the package may run only on processors like yours. On another machine the programs then stop with `status=4/ILL`. Use the `-bin` packages there, or set `RUSTFLAGS=""` in `/etc/makepkg.conf.d/rust.conf` and replace `-march=native` with `-march=x86-64` in `/etc/makepkg.conf`.

## Debian and Ubuntu

One file tells APT where the packages are and which key signs them:

```bash
sudo curl -fsSL https://jandrus.github.io/seebeck/seebeck.sources -o /etc/apt/sources.list.d/seebeck.sources
sudo apt update
sudo apt install seebeck-node      # on each machine you want to watch
sudo apt install seebeck-monitor   # on the one machine that runs the monitor
```

Then [set up and start](#set-up-and-start) both. New versions come with `apt upgrade`. Without the repository, download the `.deb` files from the [releases](https://github.com/jandrus/seebeck/releases) and install them with `sudo apt install ./seebeck-node_*.deb`.

There are packages for x86-64 and ARM64. The ARM64 ones have not been tried on real hardware yet.

**Debian 11 and Ubuntu 20.04** have an older APT, which stops with `Invalid value set for option Signed-By … (not a fingerprint)`, because it cannot read a key inside that file. There, the key goes into a file of its own:

```bash
sudo rm -f /etc/apt/sources.list.d/seebeck.sources
sudo mkdir -p /etc/apt/keyrings
sudo curl -fsSL https://jandrus.github.io/seebeck/seebeck-archive-keyring.gpg -o /etc/apt/keyrings/seebeck.gpg
echo 'deb [signed-by=/etc/apt/keyrings/seebeck.gpg] https://jandrus.github.io/seebeck stable main' | sudo tee /etc/apt/sources.list.d/seebeck.list
sudo apt update
```

Ubuntu 20.04 also starts with Linux 5.4, which is too old for the disk readings. Everything else works. `sudo apt install linux-generic-hwe-20.04` and a restart bring Linux 5.15, and then the disks appear. The package does not do this by itself, because a new kernel needs a restart and can stop other drivers from working. On Debian 11 the disks work as it is.

## NixOS

With a flake, add Seebeck to the inputs and its module to each machine:

```nix
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
  inputs.seebeck.url = "github:jandrus/seebeck";

  outputs = { nixpkgs, seebeck, ... }: {
    nixosConfigurations.rig-01 = nixpkgs.lib.nixosSystem {
      modules = [
        ./configuration.nix
        seebeck.nixosModules.default
      ];
    };
  };
}
```

Without flakes, import the module in `configuration.nix`:

```nix
imports = [
  ./hardware-configuration.nix
  "${fetchTarball "https://github.com/jandrus/seebeck/archive/refs/tags/v0.2.4.tar.gz"}/nix/module.nix"
];
```

This stays at one release. To update, change the version in the address to [the newest one](https://github.com/jandrus/seebeck/releases).

Then turn on what the machine needs in `configuration.nix`:

```nix
# On each machine you want to watch. 10.0.1.5 is the address of your monitor.
services.seebeck-node = {
  enable = true;
  openFirewall = true;
  settings.allow_from = [ "10.0.1.5" ];
};

# On the one machine that runs the monitor
services.seebeck-monitor = {
  enable = true;
  openFirewall = true;
};
```

After `nixos-rebuild switch`, both services run. On the monitor's machine, `sudo seebeck setup-code` prints a code. Open `http://<the monitor>:8080` and enter it to create the first administrator. Then choose **Add host** for each machine.

- **Settings:** `settings` takes everything from [the settings files](#settings-files). `seebeck setup` cannot change these files on NixOS, but it can still create the administrator and add machines.
- **Command line without `sudo`:** add your user to the group `seebeck`.
- **Many machines:** Nix builds Seebeck from the source code, which needs 4 GB of memory for the monitor. To build it only once, build on one machine and send the result: `nixos-rebuild switch --flake .#rig-01 --target-host root@rig-01`.
- **Without NixOS:** `nix run github:jandrus/seebeck -- doctor` shows what the node finds in a machine, and installs nothing.

## Any other Linux

[Build both programs](../README.md#build-it-yourself) first. These are the steps of the packages, done by hand.

Run them in the folder with the source code, after the build. They need systemd.

**On each machine you want to watch:**

```bash
sudo install -Dm755 target/release/seebeck-node /usr/bin/seebeck-node
sudo install -Dm644 packaging/systemd/seebeck-node.service /usr/lib/systemd/system/seebeck-node.service
sudo install -Dm644 packaging/sysusers/seebeck-node.conf /usr/lib/sysusers.d/seebeck-node.conf
sudo systemd-sysusers seebeck-node.conf
sudo seebeck-node setup --allow-from 10.0.1.5   # the address of your monitor
sudo systemctl daemon-reload
sudo systemctl enable --now seebeck-node.service
```

**On the one machine that runs the monitor:**

```bash
sudo install -Dm755 target/release/seebeck /usr/bin/seebeck
sudo install -Dm644 packaging/systemd/seebeck-monitor.service /usr/lib/systemd/system/seebeck-monitor.service
sudo install -Dm644 packaging/sysusers/seebeck-monitor.conf /usr/lib/sysusers.d/seebeck-monitor.conf
sudo install -Dm644 packaging/tmpfiles/seebeck.conf /usr/lib/tmpfiles.d/seebeck.conf
sudo systemd-sysusers seebeck-monitor.conf
sudo systemd-tmpfiles --create seebeck.conf
sudo seebeck setup
sudo systemctl daemon-reload
sudo systemctl enable --now seebeck-monitor.service
```

Both setup commands ask questions. With `--non-interactive` they ask nothing and use what you give them as options.

## Set up and start

On NixOS you don't need this part.

**On each machine you want to watch**, allow only your monitor to read the node. Replace `10.0.1.5` with its address:

```bash
sudo seebeck-node setup --allow-from 10.0.1.5
sudo systemctl enable --now seebeck-node
```

**On the machine that runs the monitor**, create the administrator:

```bash
sudo seebeck setup
sudo systemctl enable --now seebeck-monitor
```

Open `http://<the monitor>:8080`, sign in, choose **Add host** on the dashboard and enter the address of a node, such as `http://10.0.1.11:9110`. Choose **Test**, then **Add**. **Settings → Hosts** can do the same.

If a machine gets another IP address, or you want another name for it, open its page and choose **Edit** next to **This machine**. It keeps its history, alerts and alert limits. Links with the old name, such as those in earlier alert messages, no longer open its page.

If a machine has a firewall, let the monitor through to TCP port 9110 of each node, and your browser through to port 8080 of the monitor.

## The installer, for scripts and AI agents

On Arch Linux, Debian and Ubuntu, [`scripts/install.sh`](../scripts/install.sh) does all of the above in one step. On Arch Linux it needs `yay` or `paru`.

```bash
curl -fsSLO https://raw.githubusercontent.com/jandrus/seebeck/main/scripts/install.sh

# On each machine you want to watch
sudo bash install.sh node --non-interactive --allow-from 10.0.1.5

# On the one machine that runs the monitor
sudo bash install.sh monitor --non-interactive --admin-user admin \
  --admin-password-file /root/seebeck-password --node rig-01=http://10.0.1.11:9110
```

- Without `--non-interactive`, it asks questions.
- `--dry-run` shows the steps without doing them, and `--help` lists all options.
- If the UFW firewall is active, `--allow-from` also lets that address through there.

## First administrator, users and groups

- **First administrator:** `sudo seebeck setup` asks for a name and a password. You can also run `sudo seebeck setup-code` and enter the code on the web page.
- **More users:** an administrator adds them on the **Users** page. An `admin` may do everything. A `viewer` may look, and each further permission can be given separately: muting alerts, alert limits, Telegram and email, hosts, users.
- **Command line and MCP without sudo:** run `sudo usermod -aG seebeck $USER`, then sign out and in again. Members of the `seebeck` group can read the state of all machines, but change nothing.

## Security

**Who can read a node.** `--allow-from` takes the monitor's address, or networks such as `10.0.2.0/24`. The node itself refuses everyone else. Without it, anyone who can reach the port can read the hardware data. `--allow-from any` removes an earlier limit. In every case a node answers only HTTP `GET` and `HEAD`, and refuses all other requests.

**What a node shows.** The hardware, its readings, and the paths where local disks are mounted. Names of users are cut out of these paths, so a home folder reads `/home/…`. Whoever may read the node can read this.

**What the node may read.** The system service sees `/home`, but only for reading, because `/home` is often a disk of its own. `/root` stays hidden. If you do not want that, run `sudo systemctl edit seebeck-node` and add `ProtectHome=true` under `[Service]`. A separate `/home` is then no longer watched. If the monitor already knew it, choose **Accept hardware** for that machine, or it is reported as not mounted.

Do not add `RestrictSUIDSGID=true`, which some hardening guides recommend. systemd implements it by blocking `openat2`, the only system call with which the node looks for disks, and then no disk is shown.

**Disks without sizes.** The service may not enter every folder. A disk that lies below a private folder is listed without its size and raises no alert about it. This is normal for USB sticks on a desktop, because only the person who is signed in may enter `/run/media/<user>`. To let the service through one folder, run `sudo setfacl -m u:seebeck-node:x /that/folder`. After a restart of the machine, such a disk can stay without sizes until another program has gone through the folder. `seebeck-node doctor` names these disks, best run as the service: `sudo -u seebeck-node seebeck-node doctor`.

**NFS.** A server that does not answer does not disturb a running node, and the service also starts without it. There is one exception: if a share is mounted over a folder that has a local disk mounted below it, systemd itself waits for the server before it starts the service.

**Who can see the dashboard.** At first, anyone who can reach the web page can look at it without an account. Only signed-in users with the right permission can change something. To require an account for looking too, open **Users** and switch off **Anyone on the network may view the dashboard without signing in**.

**Encryption.** The web page is plain HTTP, so on a network you do not trust, passwords can be read in transit. Bind the monitor to `127.0.0.1:8080` and put a reverse proxy with TLS in front of it, such as Caddy or nginx. Sign-in attempts are limited per client address, and behind a proxy all clients share one address, so someone guessing passwords can slow down sign-in for everybody.

**Stored secrets.** The Telegram token and the mailbox password are in the monitor's database, which only its service account can read. The API, command line and logs never show them.

## Know that the monitor itself is alive

A dead monitor cannot send an alert. As a system service, it is restarted by systemd if it crashes or its polling stops.

To notice a dead machine, ask from another system, such as Nagios or an uptime checker:

- request `GET /api/v1/health`, which answers 503 when Seebeck is not monitoring, or
- run `seebeck check` on the monitor's machine, for example over SSH. See the [exit codes](AUTOMATION.md#exit-codes).

## Upgrade from v0.1.0

Upgrade the nodes and the monitor, and restart both. The first start of the new monitor converts the database and keeps the old one next to it as `monitor.db.v1-backup`. If v0.1.0 left the database owned by root, run `sudo seebeck setup` once to repair that.

You can upgrade the monitor first and the nodes later. Until a node is upgraded, the page says that its disks are not reported. An older monitor cannot open the converted database.

**The copy of the old database.** Every version that changes the database makes such a copy, with the number of the old format in its name. It holds everything the old one did, also the Telegram token and the mailbox password, and only the monitor's service account can read it. You need it only to go back to the older version. Delete it once you are happy with the new one. If there is no room for a copy, the monitor converts the database without one and says so in its log.

## Settings files

Limits, alerts, machines and users are set on the web page and stored in the database. Only the basics are in files:

| | Node | Monitor |
|---|---|---|
| File | `/etc/seebeck/node.toml` | `/etc/seebeck/monitor.toml` |
| Listens on | `0.0.0.0:9110` | `0.0.0.0:8080` |
| Reads every | 5 seconds, disks every 30 seconds | 10 seconds |
| Stores | nothing | `/var/lib/seebeck/monitor.db` (SQLite in WAL mode) |
| Keeps readings for | | 30 days (`raw_retention_days`) |
| Keeps ended alerts for | | 365 days (`alert_retention_days`) |

The packaged files, with comments: [`node.toml`](../packaging/config/node.toml), [`monitor.toml`](../packaging/config/monitor.toml).

## How long readings are kept

30 days at first, and ended alerts for 365 days. To keep three months of readings, change one line in `/etc/seebeck/monitor.toml` and restart the monitor with `sudo systemctl restart seebeck-monitor`:

```toml
raw_retention_days = 90
```

Every value from 1 to 3650 is allowed. The web page offers the period you chose, but never more than 90 days at once. If you shorten the time, older readings are deleted.

For 30 days, the database needs about 25 MB for each machine, and 35 MB more for each GPU in it.

## Check your build

```bash
cargo test --workspace                          # all tests; build the web page first
./target/release/seebeck-node doctor --json     # what the node finds, as JSON
./target/release/seebeck-node snapshot --json   # one complete reading, as JSON
```
