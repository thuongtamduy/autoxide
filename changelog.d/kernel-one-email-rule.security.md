- Kernel: the kernel's email rule (`email::is_valid`, `#[validate(email)]`) refuses addresses with
  invisible or look-alike characters (Unicode `Cf` and `Default_Ignorable_Code_Point` such as U+202E
  or U+200D, private-use characters and noncharacters, U+FFFD, look-alikes of `@` and `.`) and domains
  that are not in their canonical IDNA form (including `xn--` labels), so two addresses that look the
  same are no longer accepted as different ones.
