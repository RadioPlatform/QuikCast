import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { setSignedOutHandler } from "./lib/api";
import { clear } from "./lib/query";
import { applyTheme, readTheme } from "./lib/theme";
import { Console } from "./pages/Console";
import { setUpSignIn } from "./pages/signIn";
import { Status } from "./pages/Status";
import "./style.css";

applyTheme(readTheme());

const { mode } = document.body.dataset;
if (mode === "login") {
  setUpSignIn(document.querySelector("form")!);
} else {
  const root = createRoot(document.querySelector("#root")!);
  root.render(
    <StrictMode>{mode === "public" ? <Status /> : <Console />}</StrictMode>,
  );
  if (mode === "private") {
    const forget = () => {
      root.unmount();
      clear();
    };
    setSignedOutHandler(forget);
    // The Back button must not bring private data back after signing out.
    window.addEventListener("pagehide", forget);
    window.addEventListener("pageshow", (event) => {
      if (event.persisted) location.reload();
    });
  }
}
