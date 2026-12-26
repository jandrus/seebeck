/** Saves alert limits without overwriting what somebody else has changed meanwhile. */
import { api, ApiError } from "./api";
import { machineIn, policyWith, same, storedIn, updateWith, type Edit } from "./limits";
import { limitsAt } from "./lookup";
import type { Values } from "./policy";
import { state } from "./state";

/** Somebody else has changed one of the same rules. Nothing was saved. */
export class Changed extends Error {
  constructor() {
    super("Somebody else has changed this rule meanwhile. Nothing was saved");
  }
}

/** An edit with what was stored when it was made. */
export type BasedEdit = Edit & { base: Values | null };

/** Replaces the edited rules of a machine, or of the defaults for null. */
export async function saveLimits(node: number | null, edits: BasedEdit[]): Promise<void> {
  for (let left = 3; ; left--) {
    const now = limitsAt(node);
    if (!now) throw new Error("These limits are gone. The machine was deleted, or you may no longer change them");
    if (edits.some((e) => !same(storedIn(now, e.rule, e.device), e.base))) throw new Changed();
    try {
      const machine = machineIn(now);
      if (machine) await api.saveHostAlarms(machine.node_id, updateWith(machine, edits));
      else await api.saveDefaultAlarms({ revision: now.revision, policy: policyWith(now.policy, edits) });
      return;
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 409) || left === 0) throw e;
      // Another rule was changed. This one still counts, on top of that.
      state.settings = await api.settings();
    }
  }
}
