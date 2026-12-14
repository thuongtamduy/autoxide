# Administrative units data

One directory per official change, each a full snapshot (`manifest.json` + `units.csv`, `level,code,name,kind,parent_code`,
codes keep leading zeros), imported oldest first by `autoxide task address.import` (without `path`). Never edit a
directory once released: add a new one for the next change. The test `du_lieu_goc_du_34_tinh_3321_xa` checks the counts of
the latest.

| Directory | In force from | Content |
| --- | --- | --- |
| `vn-2025/` | 2025-07-01 | Decision 19/2025/QĐ-TTg: 34 provinces / cities, 3,321 communes (2,621 communes, 687 wards, 13 special zones). Taken from `https://provinces.open-api.vn/api/v2/?depth=2` on 2026-11-16 |
| `vn-2026-04-30/` | 2026-04-30 | Resolution 237/NQ-UBTVQH16 (10 communes of Đồng Nai become wards) and Resolution 30/2026/QH16 (Đồng Nai becomes a city) |
| `vn-2026-09-01/` | 2026-09-01 | Resolution 36/2026/QH16 (Quảng Ninh becomes a city) |
| `vn-2026-09-20/` | 2026-09-20 | Resolution 388/NQ-UBTVQH16 (12 communes of Bắc Ninh become wards) and Resolution 39/2026/QH16 (Bắc Ninh becomes a city) |

The three 2026 sets are derived from `vn-2025/` and checked, unit by unit, against the statistics office's web service
`https://danhmuchanhchinh.nso.gov.vn/DMDVHC.asmx` (`DanhMucTinh`, `DanhMucPhuongXa`) queried on 2026-12-14 for the day
each set takes effect (name, kind and province all equal). Codes are unchanged by these resolutions.
