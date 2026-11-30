- Kernel data layer: `Col::contains` / `Col::starts_with` on SQLite again find text with accented capitals typed as
  stored (`Ưu` finds `Ưu đãi`); SQLite's `LOWER` folds only ASCII, so the lowercased pattern missed them. Postgres
  ignores case for every letter; SQLite for ASCII letters only, as documented on the functions.
