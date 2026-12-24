- Module `notes`: the trash (list, restore, delete for good) follows the caller's scope only; a share no longer reaches a
  deleted note until it is restored.
- Module `notes`: deleting an account clears its id from `deleted_by` of other people's trashed notes.
