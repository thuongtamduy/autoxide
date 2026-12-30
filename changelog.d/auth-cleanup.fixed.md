- Module `auth`: the hourly clean-up of expired sign-in data deletes each row by its primary key and checks its age again
  in the same statement, so a row used again meanwhile is kept.
