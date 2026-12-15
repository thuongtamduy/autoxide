- Module `address`: the shipped Vietnamese list now follows the 2026 changes, as dated lists imported oldest first by
  `autoxide task address.import`: Đồng Nai becomes a city and 10 of its communes become wards (2026-04-30, NQ
  237/NQ-UBTVQH16 and 30/2026/QH16), Quảng Ninh becomes a city (2026-09-01, NQ 36/2026/QH16), Bắc Ninh becomes a city and
  12 of its communes become wards (2026-09-20, NQ 388/NQ-UBTVQH16 and 39/2026/QH16). Codes are unchanged; only names and
  `kind` change, and `as_of` returns the earlier names before each date. Run `autoxide task address.import` again to
  pick them up.
