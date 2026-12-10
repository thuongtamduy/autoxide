// Checked by `tsc --noEmit` in CI: the `fetch` option from the README that adds `Autoxide-Tenant` to every call.
import { createClient } from "@autoxide/sdk";

export const api = createClient({
  baseUrl: "https://api.example.com",
  token: "axk1_example",
  fetch: (input, init) => {
    const headers = new Headers(init?.headers);
    headers.set("Autoxide-Tenant", "acme");
    return fetch(input, { ...init, headers });
  },
});
