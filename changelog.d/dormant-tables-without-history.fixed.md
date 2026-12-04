- `autoxide copy` and `autoxide backup` stop with an error naming the tables when a turned-off module has rows but its
  migration history records nothing, instead of leaving those tables out without a word.
