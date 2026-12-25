# Seebeck platform roadmap

**Owner decision · 2026-12-22 · [Review for trk #62](reviews/2026-12-22-end-to-end-review.md)**

**Windows, 2026-12-22:** the owner wants Windows to stay on this roadmap, because
most people use it. Work waits until a Windows machine is available for the first
trial below, since support cannot be claimed without one.

Keep both `seebeck-node` and the central `seebeck` monitor in Rust. Prepare the
collector for multiple operating systems during the Linux work. Stabilize Linux
before implementing Windows. The first Windows milestone is a node that can
report CPU and GPU temperatures to the Linux monitor after a reboot, before
anyone signs in.

## Platform priorities

| Operating system and architecture | Node | Central monitor | Current evidence |
|---|---|---|---|
| Linux x86-64 | Primary | Primary | The review's alerting and installation faults are fixed on the `linux-fixes` branch and tested on one NVIDIA machine. AMD, multi-GPU and mixed machines give plausible readings on real hardware since December 2026; a longer run is still open. Disk monitoring was tested with ext4 and FAT on one real NVMe drive, and in a virtual machine with the installed services: a separate `/home`, Btrfs, LVM, LUKS, RAID, SATA, USB, NVMe over TCP, a pulled NVMe drive and a dead NFS server (`scripts/test-disks-vm.sh`). The packages were installed in fresh virtual machines with Arch Linux, Debian, Ubuntu and NixOS. SAS, RAID cards, iSCSI and Fibre Channel have been tested only with prepared system files. |
| Linux ARM64 | Primary | Primary | Release target configured. The packages build, but installation and hardware readings still need verification. |
| Windows x86-64 | Next, after Linux stabilizes | Secondary, after the Windows node trial | Planned. No Windows build or hardware validation yet. There is no Windows machine to test on. |
| Windows ARM64 | Future consideration | Future consideration | No commitment. |
| macOS | Future consideration | Future consideration | No commitment. |

Build a separate native binary for each component and target from one Rust
workspace. The [Linux release workflow](../.github/workflows/release.yml)
targets glibc 2.31 for both architectures. Verify installation and actual sensor readings
on each target before advertising compatibility.

## Prepare during Linux stabilization

- Keep [`TelemetryCollector::collect()`](../crates/node/src/collector/mod.rs)
  as the entry point. Put Linux CPU, memory and sensor access through
  `procfs`, `hwmon` and AMD DRM behind platform-specific implementations.
  Reuse the NVIDIA NVML logic where possible and isolate library discovery
  and hardware detection by operating system.
- Keep one [`NodeSnapshot`](../crates/protocol/src/telemetry.rs) and one
  `GET /api/v1/telemetry` endpoint. The monitor should be able to poll Linux
  and Windows nodes together. Keep the node stateless and limited to GET and
  HEAD. Credentials, thresholds, alert state and notifications stay on the monitor.
- Distinguish a sensor that the hardware cannot supply from a failed read,
  a missing previously observed device or stale data. Show unsupported readings
  as unavailable. Report failures separately and never interpret missing data
  as recovery. Cover these cases with collector and alert tests (SB-02, SB-20,
  SB-21, SB-23 and SB-30).
- Stabilize Linux polling, alert delivery, installation and device identification.
  Retain the AMD and mixed-GPU Linux tests in trk #62.

## First Windows trial

Run the x86-64 node as a Windows service. Start with CPU use, RAM, uptime and
host identity through Windows APIs. Test the thermal readings on actual machines
before building the Windows installer or porting the central monitor.

| Reading | Candidate implementation and constraint |
|---|---|
| CPU temperature | Microsoft's [Win32_TemperatureProbe](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-temperatureprobe) leaves the live reading empty. Evaluate [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) first. Some sensors require elevated access. Keep privileged sensor access separate from the HTTP service. |
| NVIDIA GPU | Reuse NVML with Windows driver discovery. [NVIDIA documents limited support for some GPUs](https://docs.nvidia.com/deploy/nvml-api/620/nvml-api-reference.html). Record which metrics each tested card actually supplies. |
| AMD GPU | [AMD's ADLX service documentation](https://gpuopen.com/manuals/adlx/programming-with-adlx/adlx-programming-guide/advanced-configurations/using-adlx-in-a-windows-system-service-application/) requires a locally signed-in user. ADLX alone cannot establish unattended coverage. Evaluate another source or document the limitation for affected cards. |

Provider selection remains open.

### Evidence needed for unattended monitoring

1. Reboot with automatic sign-in disabled. From the Linux monitor, verify fresh
   CPU and GPU temperatures over several polls before anyone signs in.
2. Sign in, sign out and restart the service. Check that readings keep updating
   and stay attached to the same devices. Compare values with a trusted local
   sensor tool while signed in.
3. Exercise unavailable sensors and a lost reading. Verify that the monitor
   distinguishes them, preserves active incidents and reports recovery only
   after a fresh reading. Confirm that the node still rejects writes.
4. Record the Windows version, CPU, GPU, driver, provider, service account and
   results for each configuration. Limit support claims to the cases verified.

For distribution, plan an installer that registers the service, configures the
port, restricts inbound access to the monitor and runs diagnostics. The later
Windows monitor port will also need Windows config and database paths, file
permissions, service controls and installation tests.
