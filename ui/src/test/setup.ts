import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { clear } from "../lib/query";

// jsdom has no modal dialogs or audio; these keep the parts the console relies on.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
  this.querySelector<HTMLElement>("[autofocus], button")?.focus();
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};
HTMLMediaElement.prototype.load = function () {};
HTMLMediaElement.prototype.play = () => Promise.resolve();

beforeEach(() => {
  vi.stubGlobal("scrollTo", () => {});
  location.hash = "";
  localStorage.clear();
});
afterEach(() => {
  cleanup();
  clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
