<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/banner-dark.svg">
    <img src="docs/media/banner-light.svg" width="100%" alt="Seebeck">
  </picture>
</h1>

<p align="center">
  <b>Temperatures, load and disk space of all your Linux machines, on one page.</b><br>
  You get a Telegram message or an email when a GPU is too hot, a disk is almost full or a machine stops answering.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#alerts">Alerts</a> ·
  <a href="#scripts-and-ai-agents">Scripts and AI agents</a> ·
  <a href="#what-has-been-tested">What has been tested</a> ·
  <a href="#documentation">Documentation</a>
</p>

<p><a href="docs/media/tour.mp4">
  <picture>
    <source media="(max-width: 640px) and (prefers-reduced-motion: reduce)" srcset="docs/media/phone.webp">
    <source media="(max-width: 640px)" srcset="docs/media/tour-phone.webp">
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/tour-still.webp">
    <img src="docs/media/tour.webp" width="100%" alt="Screen recording of the Seebeck dashboard with five machines, their ten GPUs and their disks. One GPU on the machine atlas heats up from 72 to 89 °C. Its reading turns amber, then red, and an alert appears. The page of the machine shows the limits of this GPU and the rise in its charts, and the alert ends after the GPU has cooled down.">
  </picture>
</a></p>

<p align="center"><sub>
  A real recording, cut shorter. <a href="docs/media/tour.mp4">Watch all of it</a> (75 seconds, MP4).<br>
  In all pictures here, the five machines are simulated and the history and past alerts are prepared data.<br>
  The wait before an alert was shortened for the recordings. Normally a GPU must be too hot for 120 seconds.
</sub></p>

## Is it for you?

**Yes**, if you look after a few Linux machines, at home, in a lab or in a small company, and want to know how warm and how busy their CPUs and GPUs are, and how full their disks. You run it yourself: two native programs written in Rust, no Docker, no cloud account.

**Not today**, if you need Windows or macOS, or want to watch network drives, network traffic or single processes. Seebeck reads CPU, memory, GPU and local disks, and nothing else.

## What you see

### Every GPU in one table

NVIDIA and AMD cards stand side by side, also when one machine has both. A reading turns amber at your warning limit and red at your critical limit.

<p>
  <picture>
    <source media="(max-width: 640px)" srcset="docs/media/gpus-phone.webp">
    <img src="docs/media/gpus.webp" width="100%" alt="Table of ten GPUs on four machines with temperature, use, memory, power and fan speed. GPU 1 on atlas, an NVIDIA GeForce RTX 4090, is at 89 °C while its fan stands still, and is marked red.">
  </picture>
</p>

You can show the cards of one vendor only. A second table shows each machine with its CPU temperature, CPU use and memory.

### Local disks and NVMe drives

You see how full each local disk is, and how warm each NVMe drive. Network drives such as NFS and SMB are left out.

<p>
  <picture>
    <source media="(max-width: 640px)" srcset="docs/media/disks-phone.webp">
    <img src="docs/media/disks.webp" width="100%" alt="Table of nine disks on five machines with their used and free space. The system disk of forge is 96 % full with 15.8 GiB free, and marked red. A disk of 18.1 TiB on nimbus is 93 % full and not marked, because 1.3 TiB are free.">
  </picture>
</p>

A large disk is not reported while much space is left on it: at first, the warning comes at 90 %, but only when no more than 50 GiB are free.

### A page for each machine

Click a machine to open its own page, with all its readings, their history and its past alerts. You can change its name and address there too. Choose a period from 15 minutes to 30 days. When you point at a chart, a line marks the same moment in all charts of the page. Readings are kept for 30 days, unless you [choose another time](docs/INSTALLATION.md#how-long-readings-are-kept).

<p>
  <picture>
    <source media="(max-width: 640px)" srcset="docs/media/machine-phone.webp">
    <img src="docs/media/machine.webp" width="100%" alt="Part of the page of the machine atlas: a table of its three GPUs, and charts of their temperature, use, memory and power over 15 minutes. GPU 1 is marked as too hot in the table and in the list below the chart. A line at the same time runs through all four charts, and a box gives the temperatures at that time.">
  </picture>
</p>

### On your phone

On a phone the menu lies at the bottom, and each row of a table becomes a card, so nothing is cut off.

<p align="center">
  <img src="docs/media/phone.webp" width="257" alt="The dashboard on a phone. The hottest GPU, at 89.5 °C, the fullest disk, at 96 %, and the two active alerts are marked red.">
  <img src="docs/media/phone-gpus.webp" width="257" alt="The GPUs on a phone, as cards with temperature, use, memory, power and fan speed. The card of the hot GPU is marked red.">
  <img src="docs/media/phone-machine.webp" width="257" alt="Charts of one machine on a phone: temperature and use of its GPUs over one hour, with the latest and highest values below.">
</p>

## How it works

<p>
<picture>
  <source media="(max-width: 640px) and (prefers-color-scheme: dark)" srcset="docs/media/how-it-works-phone-dark.svg">
  <source media="(max-width: 640px)" srcset="docs/media/how-it-works-phone-light.svg">
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/how-it-works-dark.svg">
  <img src="docs/media/how-it-works-light.svg" width="100%" alt="Diagram. The program seebeck-node runs on every machine and reads CPU, memory, GPU and local disks. The program seebeck runs on one machine, asks every node, stores the history, checks the limits, sends the alerts and serves the web page. You use it in a browser, through Telegram and email, or from the command line.">
</picture>
</p>

- **`seebeck-node`** runs on every machine you want to watch. It answers read requests and refuses all others. It stores no history, limits or passwords.
- **`seebeck`** runs on one machine, which can be one of those you watch. It asks each node every 10 seconds and keeps everything in one SQLite database. The web page is part of the program.

You set the limits, alerts, machines and users on the web page, not in files. A `viewer` account can look but not change anything, unless you give it more permissions.

<details>
<summary><b>Which values are read, and where they come from</b></summary>

| Part | Values | Source |
|---|---|---|
| CPU | use, temperature | `/proc`, and the kernel drivers `coretemp` (Intel), `k10temp` or `zenpower` (AMD) |
| Memory | used and total | `/proc` |
| NVIDIA GPU | temperature, use, memory, power | NVIDIA's `libnvidia-ml.so.1`, which comes with the driver and is loaded when the node runs |
| AMD GPU | temperature, hotspot, use, memory, power | the `amdgpu` driver of the Linux kernel (`sysfs` and `hwmon`) |
| Local disks | used and free space, inodes | the mount table in `/proc`, `/sys`, and `statvfs` |
| NVMe drives | temperature, and the critical temperature of the drive itself | the `nvme` driver of the Linux kernel (`hwmon`) |

- You do not need ROCm, CUDA or DCGM.
- One machine can have NVIDIA and AMD cards together.
- Disks are ext2 to ext4, XFS, Btrfs, F2FS, FAT, exFAT and NTFS (the kernel's own drivers, `ntfs` and `ntfs3`), also on LVM, LUKS and Linux RAID. Left out are network drives, also when they look like a disk (iSCSI, for example), and for now ZFS, bcachefs and NTFS through `ntfs-3g`. `seebeck-node doctor` names what it leaves out, and why.
- Disks need Linux 5.12 or newer.
- A sensor that fails is reported in a list of errors, `sensor_errors[]`. A value that the hardware does not have is reported separately and is not a fault.
- A node also answers on `/metrics` in the Prometheus text format.

</details>

## Alerts

<p align="center">
  <img src="docs/media/alert.webp" width="428" alt="An active alert: GPU 1 on atlas is at 89 °C, threshold 85 °C, level critical. One button changes this limit, another mutes all alerts of atlas for one hour.">
</p>

- **A short peak does not wake you.** A limit must be passed for a time that you choose before an alert is sent.
- **No answer is not good news.** When a machine stops answering, its open alerts stay open. An alert about a hot GPU ends only when a new reading shows that the GPU has cooled down.
- **You hear when it gets worse.** A warning that becomes critical sends a new message at once.
- **Telegram and email do not depend on each other.** If one of them fails, the other still delivers.
- **More than heat.** Seebeck also reports disks that are almost full, machines that are offline, sensors that fail, and a disk or GPU that was there before and is gone.

Useful limits are set from the start. Every machine has its own, and a single GPU or disk can differ from its machine. You change them right beside the readings, and see what will happen before you save. The same change can go to several machines at once. While you work on a machine, you can mute its alerts.

<p align="center">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/media/limits-phone.webp">
    <img src="docs/media/limits.webp" width="640" alt="Window with the limits for the GPU temperature on atlas: warning at 80 °C, critical at 85 °C, for 120 seconds. GPU 1 has limits of its own, 85 and 92 °C. Below each GPU is its reading now, and how far it is from the warning.">
  </picture>
</p>

### Ask from your phone

The Telegram bot that sends the alerts also answers questions. It answers only in the chat that gets the alerts, and it cannot change anything.

| Command | Answer |
|---|---|
| `/status` | how many machines are online, and whether anything is wrong |
| `/alerts` | the active alerts, and for how long |
| `/nodes` | all machines with their state and temperatures |
| `/host atlas` | temperatures, use and disks of one machine |

Telegram can suggest these commands when you type `/`. When you create the bot, send `/setcommands` to **@BotFather**, choose your bot, and paste this list:

```text
status - See if all machines are fine
alerts - List active alerts
nodes - All machines and their state
host - Readings of one machine
```

### Set up Telegram and email

Email goes through a mailbox that you already have. [Set up alerts](docs/ALERTS.md) explains Telegram, Fastmail, Gmail and company mail servers, and lists all limits.

## Install

Seebeck is two programs: the **node** on every machine you want to watch, and the **monitor** on one of them.

**Arch Linux, CachyOS** (AUR, with `yay` or `paru`):

```bash
yay -S seebeck-node-bin      # on each machine
yay -S seebeck-monitor-bin   # on one machine
```

**Debian, Ubuntu** (Debian 11 and Ubuntu 20.04 need [one more step](docs/INSTALLATION.md#debian-and-ubuntu)):

```bash
sudo curl -fsSL https://jandrus.github.io/seebeck/seebeck.sources -o /etc/apt/sources.list.d/seebeck.sources
sudo apt update
sudo apt install seebeck-node      # on each machine
sudo apt install seebeck-monitor   # on one machine
```

**NixOS** ([all steps](docs/INSTALLATION.md#nixos), also without flakes):

```nix
# In flake.nix
inputs.seebeck.url = "github:jandrus/seebeck";
# and there, for each machine
modules = [ ./configuration.nix seebeck.nixosModules.default ];

# In configuration.nix, on each machine. 10.0.1.5 is the address of your monitor, the only one that may ask.
services.seebeck-node = { enable = true; openFirewall = true; settings.allow_from = [ "10.0.1.5" ]; };
# On one machine
services.seebeck-monitor = { enable = true; openFirewall = true; };
```

**Any other Linux with systemd:** [build it](#build-it-yourself), then [install it by hand](docs/INSTALLATION.md#any-other-linux).

### Set up and start

On NixOS both already run, and [the guide](docs/INSTALLATION.md#nixos) shows how to create the administrator. On all other systems:

```bash
# On each machine. 10.0.1.5 is the address of your monitor, the only one that may ask.
sudo seebeck-node setup --allow-from 10.0.1.5
sudo systemctl enable --now seebeck-node

# On the one machine with the monitor. This creates the administrator.
sudo seebeck setup
sudo systemctl enable --now seebeck-monitor
```

Open `http://<the monitor>:8080`, sign in, and choose **Add host** for each machine, with an address such as `http://10.0.1.11:9110`.

> [!WARNING]
> The web page uses plain HTTP, and at first anyone who can reach it can look at the dashboard without an account. Before you open it to a network, read [Security](docs/INSTALLATION.md#security).

## Build it yourself

This also lets you try Seebeck without installing anything. You need Linux, [Rust](https://www.rust-lang.org/tools/install) 1.89 or newer, a C compiler, and [Node.js](https://nodejs.org/) 22 or newer with npm. Node.js is only needed for the build.

**1. Build both programs.** Run this in the folder with the source code:

```bash
cd web && npm ci && npm run build && cd ..   # first, because the monitor contains the web page
cargo build --release --workspace
```

**2. See what Seebeck finds in this machine.** This starts nothing and changes nothing:

```bash
./target/release/seebeck-node doctor
```

**3. Start the node, and the monitor in a second terminal.** Both can only be reached from this machine:

```bash
./target/release/seebeck-node serve --bind 127.0.0.1:9110
```

```bash
./target/release/seebeck serve --db ./seebeck.db --bind 127.0.0.1:8080
```

**4. Open <http://127.0.0.1:8080>.** The monitor has printed a one-time **setup code** in its terminal. Enter it to create your administrator account. Then choose **Add host** on the dashboard and enter `http://127.0.0.1:9110`.

To stop, press <kbd>Ctrl</kbd>+<kbd>C</kbd> in both terminals. To remove the trial, delete all files whose names start with `seebeck.db`.

**Next:** [install it by hand](docs/INSTALLATION.md#any-other-linux), so that it starts with the system.

## Scripts and AI agents

The `seebeck` command asks the running monitor. `seebeck check` answers with its exit code, so a script needs no text parsing:

<p>
  <picture>
    <source media="(max-width: 640px) and (prefers-reduced-motion: reduce)" srcset="docs/media/cli-phone-still.webp">
    <source media="(max-width: 640px)" srcset="docs/media/cli-phone.gif">
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/cli-still.webp">
    <img src="docs/media/cli.gif" width="100%" alt="Terminal recording. seebeck status lists five healthy machines and seebeck check ends with exit code 0. After a fan on atlas stops and a disk on forge fills up, seebeck check ends with exit code 11, seebeck alerts names the full disk and the hot GPU, and seebeck history shows the lowest, average and highest use of the disk.">
  </picture>
</p>

| Exit code of `seebeck check` | Meaning |
|---|---|
| `0` | healthy |
| `10` | warning |
| `11` | critical, or a machine is offline |
| `1` | error, or the state is not known |

In the trial above, write `./target/release/seebeck` instead of `seebeck`.

AI agents get the same data in the form that suits them:

- **MCP server** with six tools, all read-only. Add it to your agent:
  ```json
  { "mcpServers": { "seebeck": { "command": "seebeck", "args": ["mcp"] } } }
  ```
- **JSON** from every query with `--json`, and `seebeck schema` for its exact form.
- **Agent skill:** `seebeck skill install` teaches an agent how to look for a problem.

Then ask it, for example:

> Which GPU is the hottest now? How hot did it get in the last hour? Has any machine stopped answering?

An agent can look, but it cannot change limits, mute alerts or read passwords through these. [Scripts and AI agents](docs/AUTOMATION.md) has all commands, the Nagios option and the HTTP addresses.

## What has been tested

| Part | State |
|---|---|
| Linux x86-64 with one or several NVIDIA GPUs | **Tested** on real machines |
| AMD GPUs, also next to NVIDIA cards | Plausible readings on two real machines, with a Radeon RX 5000 card and with the graphics part of a Ryzen processor. Their alerts were tested only with simulated machines |
| Local disks | **Tested** with ext4 and FAT on one real NVMe drive, beside mounted NFS shares, which it left alone |
| Btrfs, XFS, F2FS, exFAT, NTFS, LVM, LUKS, RAID, SATA and USB disks, a pulled drive, a dead NFS server | **Tested** in a virtual machine with the installed services, not yet on real disks |
| RAID cards, SAS, SD cards, iSCSI, Fibre Channel | Built in, tested only with prepared system files |
| Several machines together | Tested with simulated machines. Four real ones have just started |
| ARM64 | Built in, **not yet tested on real hardware** |
| Email | **Tested** with a real mailbox at Fastmail: the test message arrives. Alerts themselves were tested only with a test mail server. Gmail has not been tried |
| Telegram | **Tested** with a real bot: the test message arrives, and it answers commands. Alerts themselves were tested only with a stand-in for Telegram |
| Packages for Arch Linux, Debian 11 to 13, Ubuntu 20.04, 22.04, 24.04 and 26.04, NixOS 26.11 | **Tested** on x86-64 in fresh virtual machines, with both services. Debian 11 and Ubuntu 20.04 need [one more step](docs/INSTALLATION.md#debian-and-ubuntu) |
| Windows x86-64 | Planned after Linux is stable |

If your hardware is in a row that says "not yet", `seebeck-node doctor` shows what Seebeck can read there. The [platform roadmap](docs/PLATFORM-ROADMAP.md) has the details and the plan for Windows.

## Documentation

| Page | What you find there |
|---|---|
| [Installation](docs/INSTALLATION.md) | Arch Linux, Debian, Ubuntu, NixOS, security, settings, upgrades |
| [Alerts](docs/ALERTS.md) | Telegram and its commands, email, all limits and their defaults |
| [Scripts and AI agents](docs/AUTOMATION.md) | command line, exit codes, MCP, HTTP |
| [Platform roadmap](docs/PLATFORM-ROADMAP.md) | supported systems, test status, Windows |
| [Publish a release](docs/RELEASING.md) | for the maintainer: GitHub, APT, AUR |
| [AGENTS.md](AGENTS.md) | how the code is organised, for people and agents who change it |

## The name

Where two different metals meet, a difference in temperature produces a small voltage. This is the **Seebeck effect**, and thermocouples use it to measure heat. The logo shows such a joint, in copper and petrol.

## Credits

[jandrus](https://github.com/jandrus) decides what Seebeck does and tests it on real machines. The code, texts and pictures were made with three AI models:

| Model | What it did |
|---|---|
| **Gemini** (Google) | wrote the first version, and helped design the disk monitoring, the Telegram messages and the web pages |
| **Codex** (OpenAI) | drew the logo, wrote the platform roadmap, found three serious errors in the first version, and helped design this page, the disk monitoring, the Telegram messages and the web pages |
| **Claude** (Anthropic) | reviewed the first version, and wrote most of the code and texts since then |

Each commit names the models whose work is in it.

## License

Seebeck is free software under the [GNU Affero General Public License, version 3](LICENSE). [NOTICE](NOTICE) adds permission to combine it with NVIDIA's management library. [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES) lists the components built into it, with their licenses.

You may use it for free, also at work. If you pass it on, or let others use a changed version over a network, you must offer them the source code under the same license. The **Source** link on the web page is there for that. In a changed version, set its address in `web/src/source.ts`, and `repository` in `Cargo.toml`, to your own.
