- **Modules in your own repository**: check these when you move to the new tag.
  - `autoxide_kernel::unstable::version::{text, expected, require}` are now `autoxide_kernel::version::…`.
  - Remove `features = ["testing"]` from `autoxide-address`: its `api::testing` is always there.
  - `cargo autoxide check` now also compares your REST operations with your MCP tools (rule `mcp-parity`): add the missing tools,
    or write the reason in `mcp-parity-allow.txt` next to the module's `Cargo.toml`.
  - A subscriber of `privacy.consent_recorded` that reads the payload itself also reads `after.consent_remains`: while it is
    `true`, the withdrawal of one party leaves the consent in force. `autoxide_privacy::api::withdrawal(&event)` does it for you.
  - A subscriber of `auth.user_deleted` also gets the event in a tenant where the person had no account but left data (staff of
    a parent tenant). Delete by the id in the event, as before; do not look the account up first.
  - A module that keeps failing on `auth.user_deleted` now holds back the person's request to delete, and
    `privacy_deletions_held_total` counts it.
  - A module that provides accounts instead of `auth`, or a test with a stand-in for it, provides
    `autoxide_kernel::unstable::accounts::AccountPresence`; without it `privacy` asks nobody whether an account is still there. A
    `resource_type("auth.user")` is no longer enough.
  - In a test with both `auth` and `privacy`, a principal without an account (`TestApp::builder(…).user(…)`) counts as deleted:
    what it consented to and asked for is removed when the jobs run. Create the account with `autoxide_auth::api::Accounts`.
  - The CSV of an export puts `'` before a part of a cell after `;`, a tab or a line break that a spreadsheet would run.
