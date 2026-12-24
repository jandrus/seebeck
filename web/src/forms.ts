/** Whether a form holds something that was typed and not saved. */
export function isEdited(form: HTMLFormElement): boolean {
  return Array.from(form.elements).some((control) => {
    const input = control as HTMLInputElement;
    // What has no name is not saved.
    if (!input.name) return false;
    if (control.tagName === "SELECT") {
      const options = Array.from((control as HTMLSelectElement).options);
      const drawn = options.find((o) => o.defaultSelected) ?? options[0];
      return input.value !== drawn?.value;
    }
    return input.type === "checkbox" ? input.checked !== input.defaultChecked : input.value !== input.defaultValue;
  });
}
