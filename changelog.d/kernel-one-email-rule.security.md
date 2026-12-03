- Kernel: email addresses with invisible or look-alike characters are refused everywhere (Unicode
  `Cf` and `Default_Ignorable_Code_Point` such as U+202E or U+200D, private-use characters, U+FFFD,
  look-alikes of `@` and `.`), so two addresses that look the same can no longer be stored as
  different ones.
