- The daily cleanup of expired export files no longer stops at the first file it cannot delete (tenant gone, store
  unreachable): it logs and counts it, goes on with the others, and tries it again the next day. Files are taken
  oldest deadline first.
