- Module `address`: conversion table from the administrative units before 2025-07-01 (province, district, commune) to the
  units in force from that day, from the statistics office's official file (10,571 old-to-new pairs, shipped with the
  server). `GET /api/v1/address/unit-mappings` (filters `old_province`, `old_district`, `old_commune`, `new_commune`),
  MCP tool `address.list_unit_mappings` and `AdministrativeUnits::replacements` for other modules; a commune split over
  several new ones or merged into one gives one item per pair. Run `autoxide task address.import` to load it.
