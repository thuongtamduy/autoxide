# Administrative units data

One directory per official change, each a full snapshot (`manifest.json` + `units.csv`, `level,code,name,kind,parent_code`,
codes keep leading zeros), imported oldest first by `autoxide task address.import` (without `path`). Never edit a
directory once released: add a new one for the next change. The test `du_lieu_goc_du_34_tinh_3321_xa` checks the counts of
the latest.

| Directory | In force from | Content |
| --- | --- | --- |
| `vn-2025/` | 2025-07-01 | Decision 19/2025/QĐ-TTg: 34 provinces / cities, 3,321 communes (2,621 communes, 687 wards, 13 special zones). Taken from `https://provinces.open-api.vn/api/v2/?depth=2` on 2026-11-16; equal to the official web service for 2025-07-01 (below) |
| `vn-2026-04-30/` | 2026-04-30 | Resolution 237/NQ-UBTVQH16 (10 communes of Đồng Nai become wards) and Resolution 30/2026/QH16 (Đồng Nai becomes a city) |
| `vn-2026-09-01/` | 2026-09-01 | Resolution 36/2026/QH16 (Quảng Ninh becomes a city) |
| `vn-2026-09-20/` | 2026-09-20 | Resolution 388/NQ-UBTVQH16 (12 communes of Bắc Ninh become wards) and Resolution 39/2026/QH16 (Bắc Ninh becomes a city) |

Every set is checked, unit by unit, against the statistics office's web service
`https://danhmuchanhchinh.nso.gov.vn/DMDVHC.asmx` (`DanhMucTinh`, `DanhMucPhuongXa`, `DenNgay` = the day the set takes
effect): code, name, kind and province all equal, no unit missing or extra (the service pads 42 names of the 2025 list
with stray spaces or a line break; the sets keep single spaces). `vn-2025/` was taken from an unofficial copy (its
`manifest.json` names it and is not edited once released) and checked on 2026-12-17 for 2025-07-01: 34 provinces /
cities, 3,321 communes. The three 2026 sets are derived from `vn-2025/` and checked on 2026-12-14. Codes are unchanged
by the 2026 resolutions.

## Old-to-new conversion table

`vn-2025-mapping/` is not a list of units: `mappings.csv` holds one row per (old unit, new unit) pair for the
reorganisation of 2025-07-01 (`old_province_code,old_province_name,old_district_code,old_district_name,old_commune_code,
old_commune_name,new_province_code,new_commune_code,new_commune_name,portion,note`; 10,571 rows). It is converted, with
no value edited by hand, from the statistics office's official workbook, sheet `Tổng hợp_không merge`:

- source: `https://danhmuchanhchinh.nso.gov.vn/TAPTIN/BangChuyendo%C4%90VHCmoi_cu_final.xlsx`, downloaded 2026-12-15;
- SHA-256 of the workbook: `213966723785859dedd7c88965d6f12f8c3c508c91796e003804cf60a1054fc2`;
- conversion: whitespace collapsed; leading zeros restored on codes Excel stored as numbers; the code taken from the
  brackets in province and district names; `portion` is `partial` when the source note says "một phần" (part), else
  `whole`; a row with no old commune (an island district made a special zone, one area with no commune) keeps
  `old_commune_code` empty and the source's description goes after the note.

The same import command loads it (`autoxide task address.import`). Do not edit it once released: a new workbook
becomes a new directory.
