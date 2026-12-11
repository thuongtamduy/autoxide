# Instructions for Copilot

Autoxide is a Rust backend core (REST + OpenAPI, MCP, eleven foundation modules) on SQLite and PostgreSQL. The rules
and commands are in `AGENTS.md` at the repository root. The ones that decide most reviews:

- Everything that touches the database works on SQLite and PostgreSQL, with tests on both.
- Handlers parse input, call a service, return an envelope; logic lives in the service layer.
- A module owns its tables: no other module's tables, no cross-module foreign key.
- Check permissions (`principal.require(&PERMISSION)?`), not role names; tenant tables go through `.scoped(&tenant)`.
- No `unsafe`, no `unwrap()` / `expect()` / `panic!` outside tests; errors carry a stable `code`.
- Do not guess library APIs: the pinned versions are newer than your training data.
- A red gate is fixed in the code, never by loosening a lint or skipping a test.
