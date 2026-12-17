- Sample module `notes` (the template of `cargo xtask new-module`): one migration creates every table and index in
  their final shape, so a generated module starts without a repair migration or hand-written SQL. New setting
  `AUTOXIDE_NOTES_BODY_MAX_CHARS` (1 to 10000, default 10000) lowers the longest text of a note.
  A development database that already ran the old three `notes` migrations must be recreated.
