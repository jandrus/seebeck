import { api } from "./api";
import { refresh } from "./app";
import { field, openDialog } from "./dialog";
import { html, toast } from "./dom";
import { state } from "./state";
import { MIN_PASSWORD } from "./views/users";

const username = (value = "") => html`<div class="field"><label for="aUser">User name</label>
  <input type="text" id="aUser" name="username" autocomplete="username" value="${value}" required /></div>`;

/** Asks for an account when the page cannot be used without one. */
export async function requireAccount(): Promise<void> {
  const { auth } = state;
  if (!auth || document.querySelector("dialog[open]")) return;
  if (!auth.has_users) await firstAdmin();
  else if (!auth.authenticated && !auth.allow_anonymous_view) await signIn(false);
  else return;
  await refresh();
}

function firstAdmin(): Promise<boolean> {
  return openDialog({
    title: "Create the administrator",
    intro:
      "Nobody has an account yet. The setup code is in the monitor's log. You can also run “sudo seebeck setup-code” on the monitor to get a new one.",
    submit: "Create",
    canCancel: false,
    body: html`
      <div class="field"><label for="aCode">Setup code</label>
        <input type="text" id="aCode" name="code" autocomplete="one-time-code" placeholder="XXXXX-XXXXX" required /></div>
      ${username("admin")}
      <div class="field"><label for="aPass">Password (at least ${MIN_PASSWORD} characters)</label>
        <input type="password" id="aPass" name="password" autocomplete="new-password" minlength="${MIN_PASSWORD}" required /></div>`,
    onSubmit: async (form) => {
      await api.bootstrap({
        setup_code: field(form, "code"),
        username: field(form, "username").trim(),
        password: field(form, "password"),
      });
    },
  });
}

export function signIn(canCancel = true): Promise<boolean> {
  return openDialog({
    title: "Sign in",
    submit: "Sign in",
    canCancel,
    body: html`${username()}
      <div class="field"><label for="aPass">Password</label>
        <input type="password" id="aPass" name="password" autocomplete="current-password" required /></div>`,
    onSubmit: async (form) => {
      await api.login({ username: field(form, "username").trim(), password: field(form, "password") });
    },
  });
}

export async function changePassword(): Promise<void> {
  const done = await openDialog({
    title: "Change your password",
    intro: "Your other sessions are signed out.",
    submit: "Change",
    body: html`
      <div class="field"><label for="cOld">Current password</label>
        <input type="password" id="cOld" name="current" autocomplete="current-password" required /></div>
      <div class="field"><label for="cNew">New password (at least ${MIN_PASSWORD} characters)</label>
        <input type="password" id="cNew" name="next" autocomplete="new-password" minlength="${MIN_PASSWORD}" required /></div>`,
    onSubmit: async (form) => {
      await api.changePassword({ current_password: field(form, "current"), new_password: field(form, "next") });
    },
  });
  if (done) toast("Password changed");
}
