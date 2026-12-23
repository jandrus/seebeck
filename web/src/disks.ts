/** What the page knows about disks and does not need a page, so it can be tested alone. */
import type {
  AlertConditionKind,
  AlertSeverity,
  AnomalyItem,
  Filesystem,
  HostDisks,
  NvmeDrive,
} from "./protocol.gen";

/** A number of bytes, such as "41.2 GiB". */
export function size(bytes: number): string {
  const gib = bytes / 1024 ** 3;
  if (gib < 1) return `${(gib * 1024).toFixed(1)} MiB`;
  if (gib < 1024) return `${gib.toFixed(1)} GiB`;
  return `${(gib / 1024).toFixed(1)} TiB`;
}

/** How full a disk is. "100%" is kept for a disk that has nothing left. */
export function fullness(pct: number): string {
  if (pct >= 100 || pct < 99) return `${Math.round(pct)}%`;
  return `${(Math.floor(pct * 10) / 10).toFixed(1)}%`;
}

/** Cuts a long path in the middle, where it says least. */
export function shortened(text: string, longest = 36): string {
  const chars = [...text];
  if (chars.length <= longest) return text;
  const end = Math.floor((longest - 1) / 2);
  return `${chars.slice(0, longest - 1 - end).join("")}…${chars.slice(-end).join("")}`;
}

/**
 * The severity of a disk's open alert. The page does not judge disk space itself: a large
 * disk can be 96 % full with plenty of space left.
 */
export function diskAlert(
  alerts: AnomalyItem[],
  host: string,
  kind: AlertConditionKind,
  id: string
): AlertSeverity | null {
  return alerts.find((a) => a.host === host && a.kind === kind && a.device_id === id)?.severity ?? null;
}

/** The disk that needs attention most: one with an alert, and otherwise the fullest. */
export function fullest(
  hosts: HostDisks[],
  alerts: AnomalyItem[]
): { host: string; disk: Filesystem; level: AlertSeverity | null } | undefined {
  const rank = { critical: 2, warning: 1 };
  const urgency = (level: AlertSeverity | null) => (level ? rank[level] : 0);
  return hosts
    .flatMap(({ host, filesystems }) =>
      (filesystems?.items ?? [])
        .filter((disk) => !disk.removable && disk.used_pct != null)
        .map((disk) => ({ host, disk, level: diskAlert(alerts, host, "disk_space", disk.id) }))
    )
    .sort((a, b) => urgency(b.level) - urgency(a.level) || b.disk.used_pct! - a.disk.used_pct!)[0];
}

/** The lines of a chart. They keep their key, and so their colour, when a disk moves. */
export function diskSources(hosts: HostDisks[], metric: string) {
  return hosts.flatMap(({ host, filesystems, nvme }) => {
    const disks: [Filesystem | NvmeDrive, string][] =
      metric === "nvme_temp_c"
        ? (nvme?.items ?? []).map((d) => [d, d.name])
        : // A USB stick that comes and goes would change the colours of the others.
          (filesystems?.items ?? []).filter((f) => !f.removable).map((f) => [f, shortened(f.path)]);
    return disks.map(([{ id }, name]) => ({
      key: `${host}/${metric}/${id}`,
      label: `${host} ${name}`,
      host,
      metric,
      disk: id,
    }));
  });
}
