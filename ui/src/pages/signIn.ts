import { request } from "../lib/api";

/** The form is plain HTML, so it is there before any script runs. */
export function setUpSignIn(form: HTMLFormElement) {
  const button = form.querySelector("button")!;
  const error = form.querySelector<HTMLElement>("[role=alert]")!;
  const username = form.querySelector<HTMLInputElement>("[name=username]")!;
  const password = form.querySelector<HTMLInputElement>("[name=password]")!;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    button.disabled = true;
    error.textContent = "";
    try {
      await request("/console/login", {
        method: "POST",
        body: { username: username.value, password: password.value },
      });
      // The same address is the console now, still on the page named after "#".
      location.reload();
    } catch (reason) {
      error.textContent = (reason as Error).message;
      button.disabled = false;
      password.focus();
    }
    password.value = "";
  });
}
