import { api } from "../api";
import { refresh } from "../app";
import { confirmDialog, field, openDialog } from "../dialog";
import { flag, html, toast, type Html } from "../dom";
import type { UserPermissions, UserRole, UserView } from "../protocol.gen";
import type { Column } from "../sort";
import { headOf, ordered, sortBar, tablePlace, type Table } from "../sort-views";
import { can, state } from "../state";
import type { View } from "../view";

const PERMISSIONS: [keyof UserPermissions, string][] = [
  ["view_dashboard", "View"],
  ["manage_silences", "Mute alerts"],
  ["manage_alarms", "Alert limits"],
  ["manage_telegram", "Telegram, email"],
  ["manage_nodes", "Hosts"],
  ["manage_users", "Users"],
];

export const MIN_PASSWORD = 8;

export const ROLES: Record<UserRole, string> = { admin: "Admin", viewer: "Viewer" };

let permissionChanges: Promise<unknown> = Promise.resolve();

/** The same rule as the monitor's: nobody manages an account that can do more. */
function mayManage(user: UserView): boolean {
  const me = state.auth?.user;
  if (!me) return false;
  if (me.role === "admin") return true;
  return user.role !== "admin" && PERMISSIONS.every(([p]) => !user.permissions[p] || me.permissions[p]);
}

function access(): Html {
  return html`<label class="check-label">
    <input type="checkbox" data-change="anonymous" data-key="anonymous"${flag("checked", state.settings.access?.allow_anonymous_view ?? false)} />
    Anyone on the network may view the dashboard without signing in
  </label>
  <p class="panel-sub">Visitors see readings, charts and alerts, but no addresses of hosts, limits or settings.</p>`;
}

const userList = (): Table<UserView> => ({
  id: "users",
  name: "Users",
  rows: state.users ?? [],
  keyOf: (u) => String(u.id),
  columns: [
    { id: "user", label: "User", by: "user name", kind: "text", value: (u) => u.username },
    { id: "role", label: "Role", by: "role", kind: "text", value: (u) => ROLES[u.role] },
    ...PERMISSIONS.map(([p, label]): Column<UserView> => ({
      id: p,
      label,
      by: `the permission “${label}”`,
      kind: "permission",
      value: (u) => Number(u.role === "admin" || u.permissions[p]),
    })),
  ],
});

function users(): Html {
  const me = state.auth?.user;
  if (!state.users) return html`<div class="empty-state">Loading…</div>`;
  const table = userList();
  const admins = state.users.filter((u) => u.role === "admin").length;
  return html`<table class="cards">
    <thead><tr>${table.columns.map((c) => c.id).map(headOf(table))}<th></th></tr></thead>
    <tbody data-table="${table.id}">
      ${ordered(table).map((u) => {
        const allowed = mayManage(u);
        const isAdmin = u.role === "admin";
        // The monitor refuses to be left without one.
        const last = isAdmin && admins === 1;
        const why = last && html` title="There must be at least one admin"`;
        const roles: UserRole[] = me?.role === "admin" || isAdmin ? ["viewer", "admin"] : ["viewer"];
        return html`<tr>
          <td class="lead"><strong>${u.username}</strong> ${u.id === me?.id && html`<span class="note">(you)</span>`}</td>
          <td class="head"><select class="ctrl" aria-label="Role of ${u.username}" data-change="role" data-id="${u.id}" data-key="role-${u.id}"${why}${flag("disabled", !allowed || last)}>
            ${roles.map((r) => html`<option value="${r}"${flag("selected", u.role === r)}>${ROLES[r]}</option>`)}
          </select></td>
          ${PERMISSIONS.map(
            ([p, label]) => html`<td><label class="check-label"><input type="checkbox" aria-label="${label} for ${u.username}" data-change="permission"
              data-id="${u.id}" data-permission="${p}" data-key="${p}-${u.id}"${flag("checked", isAdmin || u.permissions[p])}${flag("disabled", isAdmin || !allowed || !can(p))} /><span class="only-phone">${label}</span></label></td>`
          )}
          <td class="full"><div class="inline-row">
            <button class="btn small" data-action="resetPassword" data-id="${u.id}" data-key="reset-${u.id}"${flag("disabled", !allowed)}>Reset password</button>
            <button class="btn small danger" data-action="deleteUser" data-id="${u.id}" data-key="delete-${u.id}"${why}${flag("disabled", !allowed || last)}>Delete</button>
          </div></td>
        </tr>`;
      })}
    </tbody>
  </table>`;
}

function userOf(el: HTMLElement): UserView {
  const user = state.users?.find((u) => u.id === Number(el.dataset.id));
  if (!user) throw new Error("This user no longer exists");
  return user;
}

export const usersView: View = {
  title: "Users",
  frame: () => {
    if (!can("manage_users")) {
      return html`<div class="content"><div class="panel"><div class="empty-state">Sign in with an account that may manage users.</div></div></div>`;
    }
    return html`<div class="content">
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Who may view the dashboard</h2></div>
        <div class="form-section" data-live="access"></div>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Add a user</h2></div>
        <form class="form-section" data-form="createUser">
          <div class="inline-row">
            <div class="field"><label for="uName">User name</label><input type="text" id="uName" name="username" autocomplete="off" required /></div>
            <div class="field"><label for="uPass">Password (at least ${MIN_PASSWORD} characters)</label>
              <input type="password" id="uPass" name="password" autocomplete="new-password" minlength="${MIN_PASSWORD}" required /></div>
            <div class="field"><label for="uRole">Role</label>
              <select id="uRole" name="role"><option value="viewer">Viewer</option>
                ${state.auth?.user?.role === "admin" && html`<option value="admin">Admin</option>`}</select></div>
            <button class="btn primary bottom" type="submit">Add</button>
          </div>
        </form>
      </section>
      <section class="panel">
        <div class="panel-header"><h2 class="panel-title">Users</h2>
          <span class="panel-sub">Admins may do everything. For viewers, each permission can be given separately.</span></div>
        ${tablePlace("users")}
      </section>
    </div>`;
  },
  live: { access, users, usersSort: () => sortBar(userList()) },
  load: async () => {
    if (can("manage_users")) state.users = await api.users();
  },
  actions: {
    anonymous: async (el) => {
      const { checked } = el as HTMLInputElement;
      await api.saveAccess({ allow_anonymous_view: checked });
      toast(checked ? "The dashboard is open to the network" : "Viewing now needs an account");
      await refresh();
    },
    permission: async (el) => {
      const { id } = userOf(el);
      const permission = el.dataset.permission as keyof UserPermissions;
      const { checked } = el as HTMLInputElement;
      // All permissions are saved together, so each change starts from the result of
      // the one before, even if that is still on its way.
      const save = async () => {
        const user = (await api.users()).find((u) => u.id === id);
        if (!user) throw new Error("This user no longer exists");
        await api.updateUser(id, { permissions: { ...user.permissions, [permission]: checked } });
        toast(`Permissions of ${user.username} saved`);
      };
      const saved = permissionChanges.then(save);
      permissionChanges = saved.catch(() => undefined);
      await saved;
      await refresh();
    },
    role: async (el) => {
      const user = userOf(el);
      await api.updateUser(user.id, { role: (el as HTMLSelectElement).value as UserRole });
      toast(`Role of ${user.username} saved`);
      await refresh();
    },
    resetPassword: async (el) => {
      const user = userOf(el);
      const done = await openDialog({
        title: `Reset the password of ${user.username}`,
        intro: "This also signs them out everywhere.",
        submit: "Reset",
        body: html`<div class="field"><label for="rPass">New password (at least ${MIN_PASSWORD} characters)</label>
          <input type="password" id="rPass" name="password" autocomplete="new-password" minlength="${MIN_PASSWORD}" required /></div>`,
        onSubmit: async (form) => {
          await api.updateUser(user.id, { password: field(form, "password") });
        },
      });
      if (done) toast(`${user.username} has a new password`);
      await refresh();
    },
    deleteUser: async (el) => {
      const user = userOf(el);
      if (!(await confirmDialog(`Delete ${user.username}?`, "They are signed out at once.", "Delete"))) return;
      await api.deleteUser(user.id);
      toast(`${user.username} is deleted`);
      await refresh();
    },
  },
  forms: {
    createUser: async (form) => {
      const username = field(form, "username").trim();
      const role = field(form, "role") as UserRole;
      await api.createUser({ username, password: field(form, "password"), role });
      form.reset();
      toast(`${username} is added`);
      await refresh();
    },
  },
};
