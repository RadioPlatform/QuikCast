import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { readFileSync } from "node:fs";
import { expect, test, vi } from "vitest";
import { setUpSignIn } from "../pages/signIn";
import { Status } from "../pages/Status";
import { Refusal, serve } from "./fixtures";

const status = {
  version: "1.2.3",
  state: "running",
  public_url: "https://radio.example",
  listen_port: 8000,
  tls: false,
  public_listener: true,
  mounts: [
    {
      mount: "/live.mp3",
      name: "Demo FM",
      title: "Demo Duo - Example Track",
      available: true,
      codec: "mp3",
      bitrate_kbps: 128,
      listeners: 1,
    },
    {
      mount: "/off.mp3",
      name: null,
      title: null,
      available: false,
      codec: null,
      bitrate_kbps: null,
      listeners: null,
    },
  ],
};

test("the status page lists streams with every way to listen", async () => {
  serve({ "/console/status": status });
  render(<Status />);
  expect(await screen.findByText("1 listener")).toBeTruthy();
  expect(screen.getByText("128 kbps")).toBeTruthy();
  expect(screen.getByText("1.2.3")).toBeTruthy();
  expect(screen.getByText("Offline")).toBeTruthy();
  // A named station leads with its name and title; an unnamed one with its mount.
  expect(screen.getByRole("heading", { name: "Demo FM" })).toBeTruthy();
  expect(screen.getByText("Demo Duo - Example Track")).toBeTruthy();
  expect(screen.getByRole("heading", { name: "/off.mp3" })).toBeTruthy();
  expect(
    screen.getAllByRole("link", { name: "PLS" })[0]!.getAttribute("href"),
  ).toBe("https://radio.example/live.mp3.pls");
  const github = screen.getByRole("link", { name: "Quikcast on GitHub" });
  expect(github.getAttribute("rel")).toBe("noopener noreferrer");
});

test("the player menu closes on Escape and on a press elsewhere", async () => {
  const user = userEvent.setup();
  serve({ "/console/status": status });
  render(<Status />);
  const summary = (await screen.findAllByText("Open in player"))[0]!;
  const menu = summary.closest("details")!;
  await user.click(summary);
  expect(menu.open).toBe(true);
  await user.keyboard("{Escape}");
  expect(menu.open).toBe(false);
  await user.click(summary);
  await user.click(screen.getByRole("heading", { name: "Streams" }));
  expect(menu.open).toBe(false);
});

test("the status page plays, and stops a stream that goes off air", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  const play = vi.spyOn(HTMLMediaElement.prototype, "play");
  const { table } = serve({ "/console/status": status });
  render(<Status />);
  await user.click(
    await screen.findByRole("button", { name: "Play /live.mp3" }),
  );
  const audio = play.mock.contexts[0] as HTMLAudioElement;
  expect(audio.src).toBe("https://radio.example/live.mp3");
  // An ordinary refresh must not interrupt it.
  await vi.advanceTimersByTimeAsync(3500);
  expect(audio.hasAttribute("src")).toBe(true);
  table["/console/status"] = {
    ...status,
    mounts: [{ ...status.mounts[0], available: false }],
  };
  await vi.advanceTimersByTimeAsync(3500);
  await waitFor(() => expect(audio.hasAttribute("src")).toBe(false));
});

test("the status page explains draining, emptiness and failure", async () => {
  serve({ "/console/status": { ...status, state: "draining", mounts: [] } });
  const { unmount } = render(<Status />);
  expect(await screen.findByText("Not accepting new listeners")).toBeTruthy();
  expect(screen.getByText("No public streams")).toBeTruthy();
  unmount();
  serve({ "/console/status": new Refusal(500, "Broken") });
  render(<Status />);
  expect((await screen.findByRole("alert")).textContent).toContain("Broken");
});

// jsdom offers a browser URL global, so read from the working directory.
const page = (name: string) => readFileSync(name, "utf8");

test("sign-in reports a refusal, clears the password and keeps the name", async () => {
  const user = userEvent.setup();
  document.body.innerHTML = /<main[^]*<\/main>/.exec(page("login.html"))![0];
  const { calls } = serve({
    "POST /console/login": new Refusal(401, "Invalid username or password"),
  });
  setUpSignIn(document.querySelector("form")!);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "wrong{Enter}");
  await waitFor(() =>
    expect(screen.getByRole("alert").textContent).toBe(
      "Invalid username or password",
    ),
  );
  expect((screen.getByLabelText("Password") as HTMLInputElement).value).toBe(
    "",
  );
  expect((screen.getByLabelText("Username") as HTMLInputElement).value).toBe(
    "admin",
  );
  expect((screen.getByRole("button") as HTMLButtonElement).disabled).toBe(
    false,
  );
  expect(calls[0]).toMatchObject({ method: "POST", url: "/console/login" });
  document.body.innerHTML = "";
});

test("pages work without a script: they say so, and a password never reaches an address", () => {
  for (const name of ["operator.html", "public.html"])
    expect(page(name)).toContain("<noscript>");
  expect(page("login.html")).toContain('<form method="post">');
});
