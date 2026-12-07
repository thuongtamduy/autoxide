- Module `bookings`: creating or changing a service only links staff, rooms and equipment of units where the
  caller holds `bookings.services.manage`; a resource of another unit is reported as `not_found` on its
  `performers[i]` / `required[i]` field.
  Resources already linked to the service (by someone with a wider scope) are kept when it is changed.
- Module `catalog`: a bundle's components must be variants the caller can read; a variant of a unit outside
  the caller's scope is `catalog.variant_not_found`.
