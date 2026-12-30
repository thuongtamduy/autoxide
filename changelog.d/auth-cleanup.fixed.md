- Module `auth`: the hourly clean-up of expired sign-in data deletes each row by tenant and id and checks its age again
  in the same statement, so a row used again meanwhile is kept and no table is scanned in full.
