- Text search gives the same result on SQLite and Postgres for accented letters: the notes list `q` and the
  cross-module find over user names (callers without `auth.read_personal`) now ignore case and diacritics
  (`ưu`, `ƯU` and `uu` all find `Ưu đãi`). Before, SQLite lowercased only ASCII letters and Postgres followed its
  locale. Upgrading adds a folded column to `notes_note` and `auth_user` and fills it for existing rows.
