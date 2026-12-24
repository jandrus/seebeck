# Installation

Seebeck is **not released yet**. There are no published packages, so today you [build it from the source](../README.md#try-it) and copy the programs to your machines.

- [Add another machine](#add-another-machine)
- [Start Seebeck with the system](#start-seebeck-with-the-system)
- [First administrator, users and groups](#first-administrator-users-and-groups)
- [Security](#security)
- [Know that the monitor itself is alive](#know-that-the-monitor-itself-is-alive)
- [Upgrade from v0.1.0](#upgrade-from-v010)
- [Packages and the installer](#packages-and-the-installer)
- [Settings files](#settings-files)
- [How long readings are kept](#how-long-readings-are-kept)
- [Check your build](#check-your-build)

## Add another machine

Each machine needs only the program `seebeck-node`. Copy `target/release/seebeck-node` to it. The machine needs the same processor type (x86-64 or ARM64) and a C library (glibc) at least as new as on the machine where you built it. Otherwise, build it there.

On the new machine, write a settings file that lets only your monitor read the node. Replace `10.0.1.5` with the address of your monitor:

```bash
./seebeck-node setup --config ./node.toml --non-interactive --allow-from 10.0.1.5
./seebeck-node serve --config ./node.toml
```

The node now listens on port 9110. If the machine has a firewall, let the monitor through to that TCP port. Then choose **Add host** on the dashboard, enter the address, such as `http://10.0.1.11:9110`, and choose **Test**, then **Add**. **Settings → Hosts** can do the same.

## Start Seebeck with the system

> [!NOTE]
> These are the steps of the packages, done by hand. They have not been tried from start to finish on a real system yet.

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

Upgrade the nodes and the monitor. The first start of the new monitor converts the database and keeps the old one next to it as `monitor.db.v1-backup`. If v0.1.0 left the database owned by root, run `sudo seebeck setup` once to repair that.

You can upgrade the monitor first and the nodes later. Until a node is upgraded, the page says that its disks are not reported. An older monitor cannot open the converted database.

## Packages and the installer

> [!IMPORTANT]
> This part describes what is prepared for the first release. The installer downloads packages that **do not exist yet**, so it cannot install anything today.

The files are in this source code:

| System | Files | Planned distribution |
|---|---|---|
| Arch Linux, CachyOS | [`packaging/aur/`](../packaging/aur): `seebeck`, `seebeck-node-bin`, `seebeck-monitor-bin` | AUR |
| Debian, Ubuntu | [`packaging/nfpm/`](../packaging/nfpm) | an APT repository signed with GPG (DEB822 format), published by the [release workflow](../.github/workflows/release.yml) |

**A package you build yourself** with `makepkg` uses the compiler settings of your system. On CachyOS these say `target-cpu=native`, so the package may run only on processors like yours. On another machine the programs then stop with `status=4/ILL`. For such a package, set `RUSTFLAGS=""` in `/etc/makepkg.conf.d/rust.conf` and replace `-march=native` with `-march=x86-64` in `/etc/makepkg.conf`.

After the release, [`scripts/install.sh`](../scripts/install.sh) will install the right package, ask a few questions and start the service:

```bash
# On each machine you want to watch
sudo ./scripts/install.sh node

# On the one machine that runs the monitor
sudo ./scripts/install.sh monitor

# Without questions, for automation and AI agents
sudo ./scripts/install.sh node --non-interactive --bind 0.0.0.0:9110 --allow-from 10.0.1.5
```

- For the monitor, `--admin-user` and `--admin-password-file` create the first administrator.
- If the UFW firewall is active, `--allow-from` also lets that address through there.
- `--dry-run` shows the steps without doing them. This works today, for example `./scripts/install.sh node --dry-run`.

`./scripts/install.sh --help` lists all options.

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
