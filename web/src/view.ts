import type { Html } from "./dom";

export type Action = (el: HTMLElement) => void | Promise<void>;
export type Submit = (form: HTMLFormElement) => Promise<void>;

/** One page of the application. */
export interface View {
  title: string;
  /** Shows the fleet, so the account must be allowed to view the dashboard. */
  showsFleet?: boolean;
  /**
   * The part that is drawn once. Forms belong here, because a refresh of the data
   * never touches it. It marks places for live parts with `data-live="name"`.
   */
  frame(): Html;
  /** Parts drawn again on every refresh. They must not contain anything to type into. */
  live?: Record<string, () => Html>;
  /** Loads what only this view needs. */
  load?(): Promise<void>;
  /** Runs after the live parts were drawn. */
  drawn?(): void;
  /** Handlers for clicks on `data-action` and changes of `data-change`. */
  actions?: Record<string, Action>;
  /** Handlers for forms with `data-form`. Errors keep the form as it is. */
  forms?: Record<string, Submit>;
}
