// Checked by `tsc --noEmit` in CI: the types of the SDK follow docs/openapi.json.
import { AutoxideError, createClient } from "@autoxide/sdk";

const api = createClient({ baseUrl: "https://api.example.com", token: "axk1_example", language: "vi" });

export async function example(): Promise<void> {
  // A read: query typed from the operation.
  const me = await api.get("/api/v1/auth/me", {});
  const email: string = me.email;

  // A write with a typed body and a safe retry.
  const created = await api.post("/api/v1/auth/roles", {
    body: { name: "editor", permissions: ["auth.roles.read"] },
    idempotencyKey: crypto.randomUUID(),
  });
  const id: string = created.id;

  // Every item of a list, page after page.
  for await (const role of api.paginate("/api/v1/auth/roles", { query: { limit: 50 } })) {
    const name: string = role.name;
    void name;
  }

  try {
    await api.delete("/api/v1/auth/roles/{id}", { path: { id } });
  } catch (error) {
    if (error instanceof AutoxideError && error.code === "auth.role_not_found") {
      return;
    }
    throw error;
  }
  void email;
}

// `requestWithHeaders` + `ifMatch`, and the `refresh` option: added without changing the calls above.
let access = "";
const refreshing = createClient({
  baseUrl: "https://api.example.com",
  token: () => access,
  refresh: async () => {
    access = "next";
  },
});

export async function readThenChange(id: string): Promise<void> {
  const { data, etag, status, headers } = await refreshing.requestWithHeaders("get", "/api/v1/auth/roles/{id}", { path: { id } });
  const key: string = data.name; // no `{ notModified: true }` here: no `ifNoneMatch` was passed
  const code: number = status;
  const requestId: string | null = headers.get("X-Request-Id");
  void [key, code, requestId];
  await refreshing.put("/api/v1/auth/roles/{id}", { path: { id }, ifMatch: etag, body: { name: "editor", permissions: [] } });

  const again = await refreshing.requestWithHeaders("get", "/api/v1/auth/roles/{id}", { path: { id }, ifNoneMatch: etag });
  if ("notModified" in again.data) return;
  const same: string = again.data.name;
  void same;
}
