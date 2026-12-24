import type { Action } from "../components/Dialog";
import { encodePath } from "./api";
import type { Relay } from "./types";

export const reconnect = (relay: Relay): Action => ({
  method: "POST",
  path: `/console/api/relays${encodePath(relay.mount)}?revision=${relay.revision}`,
  title: "Reconnect relay?",
  warning:
    relay.state === "connected"
      ? `${relay.mount} drops its origin and connects again, which may interrupt audio.`
      : `${relay.mount} tries its origin again now.`,
  verb: "Reconnect",
});
