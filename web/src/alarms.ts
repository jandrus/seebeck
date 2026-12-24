/** Counts alarms. It needs no page itself, so it can be tested alone. */
import type { AnomalyItem } from "./protocol.gen";

export interface Tally {
  critical: number;
  warning: number;
  silenced: number;
}

export function tally(alarms: Pick<AnomalyItem, "severity" | "silenced">[]): Tally {
  const counts = { critical: 0, warning: 0, silenced: 0 };
  for (const { severity, silenced } of alarms) counts[silenced ? "silenced" : severity]++;
  return counts;
}

/** Such as "2 critical · 1 warning". Empty without any alarm. */
export function tallyText({ critical, warning, silenced }: Tally): string {
  return [
    critical > 0 && `${critical} critical`,
    warning > 0 && `${warning} ${warning === 1 ? "warning" : "warnings"}`,
    silenced > 0 && `${silenced} silenced`,
  ]
    .filter(Boolean)
    .join(" · ");
}
