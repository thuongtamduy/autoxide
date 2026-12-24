- Module `notifications`: one notification about several units (`Recipient::HoldersAcross`, `HolderUnits`,
  `UnitShare`). Each person gets one message whose numbers add up exactly the units they reach, with the unit's own link
  when they reach only one. `FakeNotifier::content_for` shows what a person would get.
- Module `notifications` declares `Manifest::provides::<dyn Notifier>()`: a module can take it with
  `Manifest::optional::<dyn Notifier>()` and `context.optional::<dyn Notifier>()`.
- Kernel (`unstable`): `PermissionHolders::reach` lists the people who hold a permission at (or are members of) any of
  several units, with the units each one reaches. A provider of your own must implement it.
