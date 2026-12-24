import { createContext, useContext } from "react";
import type { Address } from "../lib/links";

/** Where listeners reach this server, from the session or the public status. */
export const AddressContext = createContext<Address>({
  public_url: null,
  listen_port: 0,
  tls: false,
  public_listener: true,
});
export const useAddress = () => useContext(AddressContext);
