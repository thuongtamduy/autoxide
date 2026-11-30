- Kernel data layer: `Col::contains` / `Col::starts_with` on SQLite again find text with accented capitals typed as
  stored (`Ưu` finds `Ưu đãi`); SQLite's `LOWER` folds only ASCII, so the lowercased pattern missed them. ASCII letters
  ignore case on both databases; other letters in another case match on PostgreSQL with a UTF-8 locale (`LC_CTYPE`),
  not on SQLite nor on PostgreSQL with the `C` locale, as documented on the functions.
