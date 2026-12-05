- The tenant data export now writes `null` for every sealed value (`sealed:` marker), whatever the column is called;
  before, a sealed column whose name did not look secret (for example a push device `token`) was exported.
