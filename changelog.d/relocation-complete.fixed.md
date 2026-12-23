- Splitting a tenant deleted at the source the stored files of rows that were only copied (an account with a role on both
  sides, for example). The source keeps them now, and a clean-up run again after a crash removes the files that left. Nothing is deleted at the source before every file is at the target, and the daily removal
  of orphaned content leaves alone a tenant being split, merged or moved.
