- Module `audit`: `audit.read` is now granted per unit of the organization tree: a holder sees only the
  entries about records at the units where it is granted (at depth `own`, the changes they made); other
  entries are left out of the list and answer 404. Unmasked personal data in an entry also needs the
  module's personal-data permission at the entry's unit.
