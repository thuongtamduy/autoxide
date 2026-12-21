- Messages that tell the operator which command to run (errors and their Vietnamese translations, `doctor` hints,
  CLI output, logs) now use the program's own name: a server built with `autoxide::Autoxide::new().name("acme")`
  says `acme migrate up`, not `autoxide migrate up`. Error messages and translations write the command as
  `{program} …`; other text builds it with `autoxide_kernel::program::command("…")`. `cargo autoxide check` adds the
  rule `program-name`, which refuses a command written as `` `autoxide …` `` in module code or `locales/`.
