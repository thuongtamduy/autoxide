- `PersonalData::people` (optional): a module lists the users it holds data about, one page at a time. The nightly job
  `privacy.forget_gone` now asks every module, so the data of a person whose account was deleted in another tenant is
  erased even when they left nothing in `privacy`. `notes`, `files`, `mail`, `notifications`, `privacy` and the kernel
  implement it. Test kit: `TestApp::people_with_data`.
- `autoxide_kernel::unstable::event::unfinished_about`: which subjects have an event some module still has to handle.
