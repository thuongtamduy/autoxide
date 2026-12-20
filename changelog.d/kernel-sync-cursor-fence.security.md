- Kernel: change-feed cursors of a caller with a unit fence only ever point at entries returned to them or at the
  settle mark, never at a share the fence hides.
