- Sample module `notes` (the template of `cargo xtask new-module`): one migration creates every table and index in
  their final shape, so a generated module starts without a repair migration or hand-written SQL. New setting
  `AUTOXIDE_NOTES_BODY_MAX_CHARS` (1 to 10000, default 10000) lowers the longest text of a note.
  A development database that already ran the old three `notes` migrations must be recreated.
- Sample module `notes`: the title and text of a note are personal data (`x-data-class`). New permission `notes.read_personal`:
  without it, other people's notes reached through a scope wider than `own` are masked (`•••`); your own notes and notes
  shared with you are never masked. Without it, searching or sorting by title covers only your own notes when your `notes.read`
  reaches beyond `own`, and `GET /notes/{id}/stats` of someone else's note is refused.
