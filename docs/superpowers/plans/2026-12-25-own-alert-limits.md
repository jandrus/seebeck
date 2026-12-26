# Own alert limits for every machine and device

**Goal:** Every machine has its own alert limits, copied from the defaults when it is added and changed on its own page. A single GPU, file system or NVMe drive can differ from its machine.

**Status:** reviewed on 2026-12-25 by Neon and Astra, corrected, and approved by the owner the same day with the combined design (section 11). Built on branch `machine-limits`. Based on `main` at `c1882e6`. Comes before the first release (0.2.0).

**Decided by the owner**

1. A new machine gets a full copy of the defaults. Later changes to the defaults only affect machines added after that.
2. A machine has its limits, and a single GPU, disk or NVMe drive can differ from them.

**Rules for the work:** tests first; the project works after every task; people read *alert* and *mute*, the code keeps `alarm` and `silence`; everything in `AGENTS.md` applies.

## What exists already

A machine can differ from the fleet since version 1, but only under Settings → Alert limits → "Limits for". Table `node_overrides` holds the differences, and `core.rs` merges them with the one policy for all in every cycle. So a changed default reaches every machine at once. Decision 1 ends exactly that. Devices of one kind share the limits of their machine.

## 1. The model

- **Defaults:** one `AlarmPolicy` in `kv_settings`, key `alarms`, as today. Used only when a machine is added.
- **Machine:** a complete `AlarmPolicy` of its own.
- **Device:** a set of whole rules that replace those of its machine. A rule that is not in the set follows the machine, also when the machine changes later.

A device replaces a **whole rule** (on or off, warning, critical, duration), never a single number. So a rule of a device is valid by itself, and no change of its machine can put a warning above a critical limit.

| Can differ | GPU | File system | NVMe drive |
|---|---|---|---|
| | temperature, hotspot, VRAM use, use high, unexpectedly idle | space (percent and free GiB together), inodes, not mounted | temperature |

Everything else belongs to the machine: CPU, memory, offline, stale readings, clock, sensor errors (they carry a name, not the id of a device), missing hardware, recovery margins and reminders.

```rust
// crates/protocol/src/policy.rs

pub struct IdleRule { pub enabled: bool, pub below_pct: f64, pub for_sec: u64 }
pub struct DiskSpaceRule { pub used_pct: ThresholdPair, pub free_warn_gib: u64, pub free_crit_gib: u64 }

/// The rules in which one device differs from its machine. An absent rule follows the machine.
/// Every field: skip_serializing_if = "Option::is_none". The struct: default, deny_unknown_fields.
pub struct DeviceRules {
    pub gpu_temp: Option<ThresholdPair>,
    pub gpu_hotspot_temp: Option<ThresholdPair>,
    pub gpu_usage_high_pct: Option<ThresholdPair>,
    pub gpu_usage_idle: Option<IdleRule>,
    pub gpu_vram_pct: Option<ThresholdPair>,
    pub disk_space: Option<DiskSpaceRule>,
    pub disk_inodes_pct: Option<ThresholdPair>,
    pub disk_not_mounted_enabled: Option<bool>,
    pub nvme_temp: Option<ThresholdPair>,
}
impl DeviceRules {
    pub fn is_empty(&self) -> bool;
    /// The policy of a machine with these rules in place of its own.
    pub fn applied_to(&self, machine: &AlarmPolicy) -> AlarmPolicy;
    /// Same ranges as AlarmPolicy::validate, and only rules that fit this kind of device.
    pub fn validate(&self, kind: DeviceKind) -> Result<(), String>;
}
pub enum DeviceKind { Gpu, Filesystem, Nvme }   // snake_case

/// The defaults for new machines.
pub struct AlarmDefaults { pub revision: String, pub policy: AlarmPolicy }

/// The alert limits of one machine.
pub struct HostAlarms {
    pub node_id: i64,
    pub host: String,
    pub revision: String,
    pub policy: AlarmPolicy,
    /// Every device that can have rules of its own, also one that is missing now.
    pub devices: Vec<DeviceAlarms>,
}
pub struct DeviceAlarms {
    pub id: String,
    pub kind: DeviceKind,
    pub name: String,       // as alerts name it: "GPU 0 (NVIDIA RTX A5000)", "/data"
    pub own: DeviceRules,
}

/// What a client sends. A device that is not listed follows its machine.
pub struct HostAlarmsUpdate { pub revision: String, pub policy: AlarmPolicy, pub devices: Vec<DeviceUpdate> }
pub struct DeviceUpdate { pub id: String, pub own: DeviceRules }
```

A device that has a rule of its own keeps it even if the numbers happen to equal those of the machine. Only "follow the machine" removes it.

## 2. Storage and migration (schema 4 → 5)

```sql
ALTER TABLE nodes ADD COLUMN alarms_json TEXT NOT NULL DEFAULT '';
CREATE TABLE device_alarms (
    node_id INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    rules_json TEXT NOT NULL,
    PRIMARY KEY (node_id, device_id)
) WITHOUT ROWID;
-- For every machine, also disabled ones and those without a reading:
UPDATE nodes SET alarms_json = ?effective WHERE id = ?;
DROP TABLE node_overrides;
```

- **Why a column:** a machine can never be without limits, adding one stays a single insert, and deleting one needs nothing new. An empty text is not a policy, so an insert that forgets the column shows up as a problem instead of quietly using built-in limits.
- **The step** `upgrade_v5(tx)` runs inside the existing transaction, reads the policy for all with `load_policy(tx, &AlarmPolicy::default())` and applies the differences of each machine with `with_override()`: the same code that computed the limits until now. That code and its types move next to the migration and leave the public protocol.
- **Versions 1 to 3** go through the existing steps first and arrive as version 4. Nothing in those steps changes.
- **Unreadable differences:** version 4 ignores them, follows the policy for all and shows a problem. The copy is made from that same policy, with a warning in the log. The monitor starts: one that refuses to start sends no alerts at all.
- **Alerts, announcements, queued messages, muting and history are not touched.** Nothing is evaluated during the upgrade.
- **Backup:** the copy that is made today before upgrading version 1 is made for versions 1 to 4, as `monitor.db.v4-backup` and so on: private, and complete or not there. It is made anew for every upgrade, because one from an earlier attempt can be out of date. `privilege.rs` hands over the new names, too. The documentation says that the file holds everything, also passwords, and can be deleted later.
- **A full disk must not stop the monitor:** the backup needs as much space as the database, some hundred MB for six machines with 30 days of history. If there is not enough, or the copy fails, the unfinished file is removed, the log says so, and the upgrade goes on without a backup. It is one transaction and does not touch the history.
- **Never under a running monitor:** `setup`, `setup-code` and `users` also open the database, and would upgrade it while the older monitor still works with it. Its alerts would stop. If an upgrade is due, these commands must get the lock that the monitor holds (`serve.rs`). If they do not, they say: restart the monitor first, with the command for it.

## 3. When the copy is made

Only in `Storage::create_node`, which now reads the defaults and inserts the machine in one transaction. The dashboard, Settings, `POST /api/v1/nodes` and `seebeck setup --node` all end there.

| What happens | Limits |
|---|---|
| Rename, new address, disable, enable, `setup` again | stay |
| Delete | gone, with those of its devices |
| Delete and add again | a new copy of the defaults of that day |

## 4. Rules that a later version adds

A stored policy lacks their fields. `from_stored` fills them with the **built-in** values, never with the defaults of the owner, because those would then reach old machines after all. A new rule therefore starts as that version delivers it, on every machine, as disk monitoring did. The release notes name it.

## 5. Which device it is

Rules are stored under the id that alerts use already: `gpu_id()` for GPUs, `Filesystem.id`, `NvmeDrive.id`, always together with the machine.

| Case | What happens |
|---|---|
| Position or name changes (`nvme0` ↔ `nvme1`, another mount point) | rules stay with the device |
| GPU without UUID | known by its slot; another card in that slot takes over the rules (documented) |
| GPU with neither UUID nor PCI address (`index:0`) | cannot have rules of its own; the answer says why |
| Provisional GPU id is replaced by a real one | `extend_baseline` reports the change, and the rules move along in the same transaction, unless the new id has some already |
| Which can have rules | GPUs in `baseline_gpus`, disks with `remembered = 1`. So a USB stick cannot, but a disk that was remounted read-only after errors can, and so can one that is not mounted now |
| Missing, or "Accept hardware" after removing it | its rules stay in the database, and are not shown any more once it is accepted as gone. If the same device comes back, they count again |
| Formatted again | has a new id, so it follows the machine |
| Two drives with one serial number, or none | known by their slot, like a GPU without UUID (documented) |
| Drive moved to another machine | starts with the limits of that machine |

Rules are never deleted by themselves, only with their machine. That needs no code, and nothing can be lost because a driver or a scan failed at the wrong moment, or because somebody who may only manage machines accepts hardware.

## 6. Evaluation

```rust
// crates/monitor/src/rules.rs
/// The limits of a machine, and of those devices that differ.
pub struct HostLimits { machine: AlarmPolicy, devices: HashMap<String, AlarmPolicy> }
impl HostLimits {
    pub fn machine(&self) -> &AlarmPolicy;
    /// The limits for a device, which are those of the machine unless it has its own.
    pub fn of(&self, device_id: Option<&str>) -> &AlarmPolicy;
}
```

The rules keep working on an ordinary `AlarmPolicy`. `check_gpu`, `check_filesystems`, `check_space` and `check_drives` take `ctx.limits.of(Some(&id))` for each device, inside their loops, instead of the one policy. Both places that ask whether a rule is on, `evaluate` and `without_finding`, ask for the device of the finding or alert. Offline, freshness and reminders use `machine()`.

**When a limit changes,** the next fresh reading is compared with the new one. Three details need a change:

- **Raising a limit ends its alert.** Today an alert at 84 °C stays open after its limit is raised from 80 to 85 °C, because of the recovery margin, and then says "84 °C (limit 85 °C)". If a limit has risen, the margin does not count for that reading. (Corrected on 2026-12-26: at first it had to rise by more than the margin, so raising 90 to 93 % kept an alert at 92 %.)
- **A rule that is switched off forgets its waiting time.** A timer remembers its rule and device, and goes when the rule is off. Switching it on again starts from zero.
- **A very low limit can be left again.** The margin is at most half the limit, as disks have it already. Otherwise a warning at 2 % with a margin of 3 would never end. Nothing changes for limits above 6 %.

A rule that is switched off for one device ends the alert of that device alone, without a message.

If the limits of a machine cannot be read, only the unreadable fields fall back, first to the last good value in memory and then to the built-in one, and a problem names the machine. This is what happens for the one policy today (`last_valid`), now per machine. Unreadable rules of a device are left out, that device follows its machine, and a problem names it. Unreadable defaults stay a problem as well. No text of a problem contains stored values, because everybody may read it.

## 7. HTTP API

| Method and path | Body | Answer |
|---|---|---|
| `PUT /api/v1/settings/alarms` | `AlarmDefaults` | `AlarmDefaults` |
| `PUT /api/v1/nodes/{id}/alarms` | `HostAlarmsUpdate` | `HostAlarms` |

- **Gone:** `PUT` and `DELETE /api/v1/settings/hosts/{host}/alarms`, `HostAlarmOverride`, `AlarmPolicyOverride`, `ThresholdOverride`.
- **Two people at once:** `revision` is a short hash of the limits as they are stored, so it needs no column and is right after every kind of change. If it no longer fits, the monitor answers 409 and stores nothing. The page then reads again. If somebody changed one of the rules that were edited here, it says so and keeps what was typed. Otherwise it puts the edited rules on top of the new limits and sends them again. The unit is always a whole rule, so nobody gets a mixture that no one chose.
- **The machine is addressed by its id**, so a page that was left open cannot write to another machine that has the same name now. Device ids are in the body, because some contain a slash.
- **Reading:** `GET /api/v1/settings` has `alarms: AlarmDefaults` and `host_alarms: HostAlarms[]` instead of `host_overrides`. `GET /api/v1/hosts/{host}` has `alarms: HostAlarms` instead of `effective_policy`, and so has `seebeck host NAME --json`. The MCP section keeps its name `policy` and contains the same.
- `FleetGpuEntry` gets `gpu_id`. Without it the page cannot tell two cards of one model apart, and today it matches alerts by the displayed name.
- **Permission:** `manage_alarms` for reading and writing, as today. Such an account can lack `view_dashboard` and then cannot open the page of a machine, so Settings must still offer the limits of every machine. It sees the names of machines and devices, but no readings. The local socket and MCP only read, Telegram shows no limits.
- **Errors:** 400 for a value out of range, a warning not below its critical limit, a rule that does not fit the device, or a device that cannot have rules; 404 for an unknown machine or device; 409 as above.

## 8. What the web page needs

- `readings.ts`: the limit for a reading is the rule of the device, or else that of the machine. GPUs are matched by `gpu_id`, also in the "Hottest GPU" cards of both pages. Nothing falls back to the defaults.
- `history.ts`: GPU history is asked for by `gpu_id` instead of the position. A chart shows the limit line of a metric only if everything it shows of that metric has the same limit.
- `policy.ts`: one function each for turning a rule of a machine into one of a device and back, because disk space and idle GPUs have a different shape there. `editPolicy` and `editOverride` give way to one that puts whole edited rules on top of current limits.
- What somebody typed survives the refresh every ten seconds and a 409. The parts of the page that are drawn again must not contain the editor.
- Settings → Alert limits edits the defaults, says that they are for new machines, and leads to the limits of each machine.
- The page of a machine edits its limits and those of its devices. The design round decides how.

## 9. Order of work

| # | Task | Files | Tests that fail first |
|---|---|---|---|
| 1 | New types and checks next to the old ones, `gpu_id` | `protocol/src/{policy,summary,schema}.rs`, `fleet.rs`, `readings.ts`, `history.ts`, `api.ts`, `views/{dashboard,host}.ts` | a rule of a device replaces the whole rule; the others follow the machine; wrong ranges and rules of another kind are refused; two cards of one model get their own colour |
| 2 | Rules and engine per device | `rules.rs`, `alerts.rs`, `core.rs`, `fleet.rs` | at 83 °C only the card with the lower limit alerts; switching a rule off for one card ends only its alert, also while the machine is offline; own space limits for one disk, own limit for one drive; the message names the limit of the device; the three details in section 6 |
| 3 | Migration, copy, API for machines and defaults, the existing editor in Settings on the new API; the old types go | `storage/{schema,mod,nodes}.rs`, `privilege.rs`, `serve.rs`, `setup.rs`, `cli.rs`, `core.rs`, `http.rs`, `openapi.rs`, `mcp.rs`, `fixtures/v4.sql`, `api.ts`, `policy.ts`, `settings.ts` | limits before and after are equal, field by field, for a machine with differences, without, disabled, never read, and with unreadable ones; with a fixed clock the upgrade itself adds no message, and waiting ones go out once; versions 1 to 3 as well; backup is private, has version 4 and replaces an older one; no space for it does not stop the start; `setup` does not upgrade under a running monitor; a changed default reaches no existing machine; a new machine gets it; a late save is refused with 409 |
| 4 | Storage and API for devices | `storage/nodes.rs`, `core.rs`, `http.rs`, `openapi.rs` | every row of the table in section 5; unreadable rules of one device stop nothing |
| 5 | Web page, as designed | `views/{host,settings}.ts`, `policy.ts` | pure functions in `web/test`; the page in a browser, also on a phone |
| 6 | Demo, documentation, pictures, wiki | `scripts/demo/*`, `docs/ALERTS.md`, `docs/AUTOMATION.md`, `README.md` | `demo.py` and `record.mjs` change the defaults after adding the machines, which has no effect any more |

`Bench::policy()` in the tests changes the defaults and every machine of the bench, and says so. Tests about the copy use the real calls.

## 10. Risks, and what to try by hand

| Risk | Protection |
|---|---|
| A limit changes by upgrading | same code computes it; compared field by field in the tests; backup |
| The owner changes a default and expects it everywhere | the page says "for new machines"; see the question below |
| Another card in a slot takes over rules | only cards without UUID; documented |

By hand, on a copy of the real database with Telegram and email switched off in the copy: compare the limits of all machines before and after, watch a few cycles for new alerts, give one of two GPUs its own limit, accept hardware, and open the backup with the old program.

## 11. Decided after the reviews

**Changing several machines at once** is included. With own copies, a new limit for all machines would mean opening every page, and many NixOS machines will be added. The window for a rule can make **the same change** on other machines that are ticked. It puts the edited rule, always a whole one, on top of the limits of each machine, one request after the other. A machine that fails stops no other and can be tried again. No new endpoint, no groups.

**The design** combines the two proposals of the designers:

- From Claude: one window for a rule, with the machine and all its GPUs, disks or drives together. It saves directly and says what saving does to an alert. Undo was left out.
- From Astra: the cards at the top show "Warning" and "Critical" and open that window, and a blue button **Alert limits** beside the machine selector opens the table of all limits.
- Under Settings, the same table stands for the defaults and, for accounts without the dashboard, for every machine.

**What was built differently from the plan:** the new types came in one step; the problem codes are `defaults_unreadable` and `limits_unreadable`; the code for the old differences works on JSON and lives in `storage/differences.rs`; monitor and page share the cases in `levels.json`, so that the page predicts what the monitor does.

## 12. What the reviews changed, and what they did not

Changed: whole rules and `revision` instead of merging single numbers on the server; no upgrade under a running monitor; backup that cannot block the start; rules of devices are never deleted; empty default of the column; the three details about changed limits; Settings stays usable without the dashboard; order of the tasks.

Not taken over, because it exists today, is rare and has nothing to do with own limits: keeping an open alert when a GPU gets its real id only later; alerts without a device in databases of version 1. A lasting note about unreadable differences is left out as well: version 4 shows that problem already, and the limits in effect do not change.
