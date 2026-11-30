# Khảo sát cụm 4–7 (bước 71 G2): kernel còn thiếu gì để chuyển 22 module còn lại

Tài liệu nội bộ cho phiên điều phối (khảo sát ngày 30/11/2026, trên `main` ở `a648c82ba`, sau #686 `organizations`).
Phạm vi: 18 module còn lại của cụm 4–7 trong D-20261128-library-layer-plan mục 7 (`ledger`, `invoices`, `reporting`,
`plans`, `content`, `menus`, `newsletter`, `catalog`, `inventory`, `promotions`, `support`, `shipping`, `ghn`, `orders`,
`customers`, `bookings`, `conversations`, `analytics`, `automations`) cộng `compliance`, `notifications` (cụm 3, chưa ai
làm) và `tax` (đang làm ở #692, đo để đối chiếu). Không sửa code, không quyết — phiên điều phối quyết dựa trên đây.

Quy ước: số liệu **đo** bằng lệnh ở phụ lục A; chỗ nào là **suy ra** thì ghi rõ "suy ra".

## 1. Kết luận ngắn

1. **Lớp kernel đã đủ cho phần lớn việc.** Mọi kiểu cột của 340 entity SeaORM trong 21 module đều có sẵn trong
   `db::DbValue` (đo: chỉ gặp `Uuid`, `String`, `Timestamp`, `Date`, `i16/i32/i64`, `bool`, `Vec<u8>` và `Option<…>` của
   chúng; không có cột JSON, enum của SeaORM hay quan hệ `Relation` nào trừ 3 chỗ ở `invoices`). Khoá dòng
   (`Find::for_update`/`for_share`, `Tx::lock_key`), trừ có cận (`Update::adjust`), upsert, snapshot, quét mọi khách
   (`JobContext::all_tenants`), chia trang (`Find::page*`), HTTP (`#[endpoint]`, `PublicCache` + ETag, `Download`,
   `StreamedDownload`, `Accepted`, `Headers`, `Webhook`) và thời gian (`time::Duration`, `TimeZone`…) đều đã có.
   `tax` (#692) chuyển xong mà không thêm gì vào kernel — bằng chứng thật.
2. **Chỗ thiếu tập trung ở truy vấn tổng hợp (`GROUP BY`)**: `Grouped` hiện chỉ có `group_by(cột)`, `order_asc/desc(cột)`,
   `all()`. Thiếu `limit`, `having`, sắp theo giá trị tổng hợp, đếm số nhóm, chia trang keyset theo giá trị tổng hợp
   ("xếp hạng"). Cần cho `analytics`, `orders`, `catalog`, `reporting`, `compliance`. Đây là PR kernel ưu tiên số 1.
3. **Vài biểu thức nhỏ thiếu**: `COALESCE` (`customers`, `reporting`), upsert cộng dồn (`ON CONFLICT … SET c = c + 1`,
   `compliance`), `LIKE` không hạ chữ thường (khớp đúng dấu / tiền tố đúng nguyên văn, `catalog`), múi giờ lệch cố định
   (`support`). Gom thành PR kernel số 2.
4. **Ba truy vấn khó** (self-join, `NOT EXISTS` tương quan, tổng hợp trên subquery tổng hợp) ở `catalog`, `content`,
   `analytics`: hoặc kernel thêm subquery tương quan / bí danh bảng (PR kernel số 3, khó), hoặc viết lại thành hai truy
   vấn, hoặc `db.sql` có đo + quyết định. Không chặn module khác.
5. **Thứ tự giữa module lỏng hơn D-20261128-library-layer-plan mục 7 giả định.** Đo: `api` của mọi module bên cung cấp
   không có kiểu SeaORM / transaction trong chữ ký (chỉ có `#[derive(ToSchema)]` của utoipa — `#[derive(Schema)]` của
   kernel cài cùng trait utoipa nên hai bên lẫn được — và một `&axum::http::HeaderMap` ở trait `Carrier` của `shipping`).
   Không có transaction nào đi xuyên module. Nên module bên dùng chuyển được trước bên cung cấp; ràng buộc thật chỉ còn
   `shipping` + `ghn` đi cùng nhau, và xung đột file với PR đang mở (#690 chạm `ledger`, `plans`, `invoices`,
   `bookings`). Muốn bỏ "từ cụm 3 theo thứ tự" thì phiên điều phối ghi quyết định mới (suy ra: an toàn, xem mục 5).
6. **Phải kiểm độc lập** (D-20261129-faster-pre-1-0 mục 2) khoảng 16/22 module: chạm tiền, thuế, chứng từ, bảo mật hay
   truy vấn quét mọi khách (bảng ở mục 4).

## 2. Lớp kernel hiện có (đối chiếu)

Đọc `crates/kernel/src/data/db/*.rs`, `data/rows.rs`, `data/pagination*`, `data/search*`, `http/mod.rs`, `http/output.rs`,
`http/upload.rs`, `response.rs`, `values/time/*`, `data/tenancy/relocate.rs`, và module mẫu `organizations` (#686),
`media` (#660), `audit`, `files`.

| Vùng | Có | Thiếu (liên quan cụm 4–7) |
| --- | --- | --- |
| Đọc | `find`, `filter`, `join` (INNER, cùng module), `filter_joined`, `order_asc/desc`, `limit`, `within`, `all/one/exists/count`, `select((…))` → `Grouped` (`group_by`, `order_*`, `all`), `sub` + `Col::in_sub`, `Cond::all/any/!`, `Col::{eq,ne,gt,…,is_in,is_null,contains,starts_with}`, `Expr::{value, case_when}`, `+ - * neg` cho `i32/i64`, `sum/count/count_distinct/max/min` (đã `CAST … BIGINT` + `COALESCE 0`) | `Grouped::{limit, having, order theo Agg, count nhóm, page xếp hạng}`; `Expr::coalesce`; `group_by` theo biểu thức; `distinct` (thay được bằng `group_by`); `LIKE` nguyên văn (không `LOWER`); `EXISTS` tương quan; self-join (bí danh); `FROM (subquery)` |
| Ghi | `Tx::{insert, insert_many, update, delete}`, `on_conflict_do_nothing`, `on_conflict_update` (= `excluded.x`), `Update::{set, set_expr, adjust, filter, exec, returning}` | upsert với biểu thức (`c = c + 1`, giá trị cố định) |
| Khoá / transaction | `Find<Tx>::for_update/for_share` → `Locked` (`filter`, `order_asc`, `limit`), `Tx::lock_key`, `TenantDb::{begin_write, begin_snapshot, write_with_retry}` | `Locked::order_desc` (không thấy cần, chỉ ghi lại) |
| Phạm vi | `TenantDb`/`TenantRead`/`TenantTx`, `ControlPlane` (bảng control-plane, cho `plans`), `AllTenants` qua `JobContext::all_tenants`, `ControlPlane::all_tenants_in`, `UpgradeContext::all_tenants`, `RelocateTable::copy_into/clean_from` trên handle | — |
| Chia trang | `Find::{page, page_keyed, page_by, page_by_keyed, page_tiers}`, `page_of` (bộ nhớ) | trang trên `Grouped` (xếp hạng theo tổng) |
| Hàm kernel nhận handle (`db::Executor`) | `Outbox::record`, `JobQueue::enqueue*`, `numbering::{next,current}`, `OrgTree::*`, `SearchIndex::enqueue`, `SyncLog`, `Principal::require_at`, `OneTimeTokens`, `custom_fields::write_index`, `DirectUploads`, `antispam` | đường cũ còn nhận SeaORM: `fetch_page*`, `rows::lock*`, `search::{contains, contains_exact, starts_with}`, `version::if_none_match(&HeaderMap)`, `transfer::{copy, delete}` — đã có bản thay, gỡ khi module cuối chuyển |
| HTTP | `#[endpoint]`, `routes!`, `Routes`, `#[derive(Schema/Params/Validate)]`, `Path/Query/State/Headers/ValidJson`, `Created`, `Saved`, `Accepted`, `NoContent`, `NoStore`, `PublicCache` (+ETag/304), `Download`, `StreamedDownload`, `Upload`, `Webhook`, `version::none_match` | không thấy thiếu (đo mục 3.3) |
| Kiểm đầu vào | `#[derive(Validate)]` năm luật; trait `http::Validate::check` | 5 chỗ `impl validator::Validate` viết tay (`promotions` 4, `content` 1) phải viết lại thành `fn check` — việc của module, không phải kernel |
| Thời gian | `Timestamp`, `Date`, `Duration`, `TimeZone` (IANA), `TimeOfDay`, `Weekday`, `DateTime`, `TimeUnit`, `Date::checked_add_days`… | múi giờ lệch cố định (`support/src/hours.rs` dùng `jiff::tz::Offset::from_seconds`) |

## 3. Số đo từng module

### 3.1 Kích thước và baseline

`dòng` = mọi `.rs` trong `src/`; `test` = file `tests/`, `tests.rs`, `*_tests.rs` (test `#[cfg(test)] mod` trong file
không tách được, tính vào phần code). `raw-db` = tổng số chỗ `raw-database` của module trong `xtask/library-baseline.txt`
(số file). `time-legacy` = tổng ở `xtask/time-legacy-baseline.txt`. `entity` = số `DeriveEntityModel`. `route` = số
`#[utoipa::path]`. `>800` = số file dài hơn 800 dòng (gate cảnh báo). `raw-sql` = 0 ở mọi module (đo).

| Module | dòng | test | entity | route | raw-db (file) | time-legacy | >800 | phụ thuộc module (`[dependencies]`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `tax` (đang làm) | 6 487 | 1 274 | 7 | 12 | 5 (1) | 3 | 1 | address, organizations |
| `ledger` | 20 199 | 3 563 | 21 | 47 | 101 (16) | 22 | 11 | organizations, tax |
| `invoices` | 8 391 | 35 | 7 | 34 | 55 (8) | 0 | 3 | ledger, tax |
| `reporting` | 3 756 | 831 | 5 | 5 | 20 (7) | 5 | 0 | ledger, organizations |
| `plans` | 15 094 | 3 523 | 19 | 50 | 1 (1) | 37 | 3 | address, auth, compliance, invoices, ledger, notifications |
| `compliance` | 27 251 | 4 310 | 28 | 100 | 148 (24) | 56 | 9 | address, auth |
| `notifications` | 10 065 | 1 395 | 11 | 33 | 56 (10) | 18 | 2 | auth, compliance |
| `content` | 50 775 | 11 986 | 30 | 117 | 222 (48) | 80 | 7 | compliance, media, organizations |
| `menus` | 5 264 | 1 588 | 2 | 7 | 14 (4) | 12 | 0 | content, media, organizations |
| `newsletter` | 13 260 | 3 051 | 6 | 35 | 71 (11) | 20 | 3 | compliance |
| `catalog` | 32 514 | 4 999 | 42 | 95 | 182 (37) | 41 | 6 | compliance, files, media, organizations, tax |
| `inventory` | 18 280 | 3 206 | 25 | 50 | 75 (17) | 27 | 4 | catalog, notifications, ledger, organizations |
| `promotions` | 19 400 | 3 115 | 26 | 39 | 65 (16) | 49 | 2 | catalog, compliance, notifications, organizations |
| `support` | 12 316 | 2 140 | 10 | 46 | 73 (16) | 32 | 0 | compliance, media, notifications, organizations |
| `shipping` | 15 356 | 2 028 | 17 | 49 | 89 (13) | 29 | 0 | address, catalog, ledger, organizations, support |
| `ghn` | 1 336 | 0 | 0 | 0 | 0 (0) | 1 | 0 | shipping |
| `orders` | 34 849 | 7 365 | 30 | 81 | 179 (28) | 84 | 7 | address, catalog, inventory, invoices, ledger, media, notifications, organizations, promotions, shipping, support, tax |
| `customers` | 16 314 | 2 913 | 26 | 52 | 124 (20) | 40 | 0 | catalog, compliance, inventory, ledger, notifications, orders, promotions |
| `bookings` | 8 926 | 1 546 | 9 | 30 | 40 (10) | 63 | 1 | ledger, notifications, organizations |
| `conversations` | 10 593 | 2 015 | 9 | 41 | 87 (13) | 37 | 1 | compliance, media, notifications, organizations, support |
| `analytics` | 4 629 | 1 159 | 5 | 10 | 20 (5) | 8 | 0 | compliance |
| `automations` | 8 666 | 2 003 | 5 | 16 | 35 (9) | 41 | 1 | notifications, organizations |
| **Tổng (21, trừ `tax`)** | **337 234** | | **333** | **937** | **1 657** | **702** | **60** | |

Mọi module trừ `ghn` (2) và `tax`/`invoices` (6) đang khai 7 thư viện bọc ở `[dependencies]` (dòng `wrapped-libraries`).
`xtask/security-baseline.txt` không có dòng nào của 22 module này.

### 3.2 Chỗ gọi thư viện theo loại (mã không phải test)

Đếm bằng `survey.py` (phụ lục A): mỗi cột là số lần khớp một regex trên file không phải test; là thước đo khối lượng,
không phải số câu truy vấn chính xác (vd `Expr::*` gồm cả `Expr::col`, `Expr::value`).

| Module | `.database()` | `find` | ghi `ActiveModel` | subquery | group/agg | `Expr::*` | `select_only`/`into_tuple` | khoá | `adjust` | upsert | transaction | `fetch_page*`/`page_of` | quét mọi khách | `#[utoipa::path]` | `axum::` | `validator` | time cũ | `jiff::` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `tax` | 5 | 11 | 19 | 0 | 5 | 0 | 0 | 1 | 0 | 3 | 2 | 28 | 0 | 12 | 3 | 2 | 3 | 0 |
| `ledger` | 94 | 131 | 73 | 9 | 16 | 12 | 29 | 19 | 5 | 30 | 48 | 50 | 4 | 47 | 22 | 6 | 14 | 6 |
| `invoices` | 55 | 62 | 37 | 1 | 8 | 5 | 14 | 7 | 0 | 6 | 23 | 31 | 1 | 34 | 18 | 4 | 0 | 0 |
| `reporting` | 18 | 10 | 27 | 1 | 49 | 15 | 12 | 0 | 0 | 13 | 5 | 14 | 1 | 5 | 3 | 2 | 3 | 3 |
| `plans` | 1 | 110 | 105 | 1 | 6 | 21 | 17 | 18 | 5 | 16 | 29 | 55 | 0 | 48 | 25 | 11 | 21 | 7 |
| `compliance` | 122 | 121 | 131 | 3 | 6 | 24 | 17 | 20 | 0 | 34 | 48 | 83 | 7 | 100 | 33 | 11 | 33 | 9 |
| `notifications` | 56 | 46 | 51 | 1 | 0 | 36 | 0 | 2 | 0 | 26 | 16 | 34 | 2 | 33 | 12 | 4 | 8 | 1 |
| `content` | 220 | 220 | 171 | 30 | 16 | 50 | 42 | 6 | 3 | 15 | 64 | 125 | 2 | 117 | 51 | 26 | 34 | 10 |
| `menus` | 14 | 11 | 13 | 0 | 2 | 2 | 4 | 0 | 0 | 0 | 3 | 7 | 0 | 7 | 5 | 2 | 2 | 2 |
| `newsletter` | 71 | 61 | 45 | 7 | 9 | 39 | 23 | 1 | 0 | 14 | 26 | 26 | 0 | 35 | 12 | 6 | 12 | 4 |
| `catalog` | 180 | 254 | 221 | 33 | 21 | 37 | 56 | 9 | 2 | 10 | 61 | 104 | 2 | 95 | 61 | 17 | 15 | 7 |
| `inventory` | 73 | 103 | 85 | 0 | 12 | 87 | 16 | 11 | 14 | 18 | 41 | 43 | 1 | 50 | 24 | 9 | 2 | 1 |
| `promotions` | 65 | 88 | 90 | 0 | 6 | 34 | 10 | 3 | 18 | 25 | 23 | 58 | 0 | 39 | 31 | 11 | 19 | 11 |
| `support` | 73 | 59 | 66 | 2 | 1 | 17 | 5 | 1 | 0 | 0 | 29 | 36 | 0 | 46 | 12 | 9 | 14 | 6 |
| `shipping` | 89 | 62 | 94 | 0 | 6 | 20 | 5 | 3 | 0 | 0 | 30 | 42 | 0 | 49 | 27 | 8 | 17 | 8 |
| `ghn` | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 1 | 0 |
| `orders` | 179 | 162 | 192 | 13 | 60 | 103 | 38 | 8 | 2 | 15 | 78 | 63 | 2 | 81 | 29 | 52 | 41 | 17 |
| `customers` | 124 | 118 | 112 | 6 | 0 | 69 | 41 | 7 | 11 | 44 | 38 | 54 | 1 | 52 | 11 | 10 | 20 | 8 |
| `bookings` | 40 | 33 | 49 | 0 | 0 | 19 | 6 | 3 | 0 | 0 | 20 | 26 | 1 | 30 | 20 | 6 | 39 | 13 |
| `conversations` | 87 | 56 | 59 | 5 | 0 | 85 | 12 | 5 | 0 | 14 | 26 | 30 | 4 | 41 | 14 | 5 | 17 | 7 |
| `analytics` | 20 | 11 | 24 | 4 | 25 | 32 | 21 | 0 | 0 | 3 | 1 | 21 | 5 | 10 | 4 | 3 | 6 | 2 |
| `automations` | 35 | 26 | 27 | 0 | 1 | 24 | 0 | 6 | 0 | 8 | 10 | 17 | 5 | 16 | 7 | 7 | 23 | 15 |

Không gặp ở module nào (đo): hàm cửa sổ (`OVER (…)`), `UNION`, stream kết quả, multipart, SSE/WebSocket, cột JSON, `f32/f64`
trong entity, `LEFT JOIN`/`find_also_related`. `JoinType` chỉ có 1 chỗ (`catalog/src/recommend.rs`, self-join). SQL tay
(`Statement::from_string`, `execute_unprepared`, `get_database_backend`) chỉ nằm trong **migration đã commit** của
`compliance`, `content`, `menus`, `newsletter`, `notifications`, `customers` — migration cũ không sửa và vẫn chạy qua
`migration::prelude` như `media` (#660) đang làm; còn `shipping/src/shipments.rs:668` rẽ nhánh theo database trong mã
chạy (xem `shipping` ở mục 4).

### 3.3 HTTP, kiểm đầu vào, thời gian

- **HTTP**: đo các `Response` thô — ETag/`Cache-Control` (`content`, `catalog`, `inventory`, `menus`, `promotions`,
  `bookings`, `conversations`, `invoices`), `Content-Disposition` + `text/csv` (`catalog`, `invoices`, `orders`,
  `promotions`), `application/xml`/`text/html` (`invoices`: hoá đơn điện tử, bản in), 202 (`analytics`, `automations`,
  `content`, `inventory`, `newsletter`, `notifications`, `orders`, `plans`, `shipping`), thân request thô `Bytes` cho
  webhook (`ledger`, `plans`, `compliance`, `newsletter`, `shipping`). Mọi thứ trên đã có kiểu của kernel
  (`PublicCache::with_etag`, `Download`, `Accepted`, `Webhook`, `Headers`). **Không thiếu.**
- **validator**: chỉ dùng `length` (51), `email` (2), `nested` (2) — trong năm luật của kernel. 5 `impl Validate` tay
  (`promotions` 4, `content` 1) đổi sang `fn check(&self) -> Result<(), Error>`. **Không thiếu.**
- **Thời gian** (`time-legacy` 702 chỗ ở 21 module): gần hết là `SignedDuration` → `time::Duration`; `time::zone`/`from_local`/
  `in_zone`/`.weekday()` → `TimeZone`/`to_local`/`day_of_week` (đã có). Thiếu một thứ: **múi giờ lệch cố định**
  (`support/src/hours.rs:51` `Offset::from_seconds`); `automations/.../trigger.rs:354` `jiff::Span::days` thay bằng
  `Date::checked_add_days` (đã có). `promotions` dùng `Offset::constant(7)` chỉ trong test (`engine/tests.rs`) — đổi sang
  `TimeZone::get("Asia/Ho_Chi_Minh")`.

## 4. Từng module: kernel thiếu gì, rủi ro, cách chia PR

Cột "kiểm độc lập": theo D-20261129-faster-pre-1-0 mục 2 (xác thực / phân quyền / bảo mật, tiền, thuế, chứng từ, cách ly
khách, migration xoá dữ liệu). "Chỗ chạy SeaORM trên handle" lấy từ `docs/ROADMAP.md` G2 (phải chuyển sang `Record` trong
PR của module trước khi gỡ cầu `ConnectionTrait`).

| Module | Kernel thiếu (cụ thể) | Rủi ro | Kiểm độc lập | Chia PR |
| --- | --- | --- | --- | --- |
| `tax` | không (#692 đang chuyển, không đụng kernel) | thuế | có | 1 (đang làm) |
| `ledger` | không — `periods.rs:50,56` `Expr::cust("CAST(SUM(CASE WHEN side…))")` viết lại được bằng `sum(Expr::case_when(…))` (đã có) | tiền; 19 khoá + 5 `adjust` (số dư); 4 quét mọi khách; SeaORM trên handle ở `reconcile.rs`, `payment_refunds.rs`, `simulate.rs` | **có** (tiền) | 2: (a) HTTP + time + validator; (b) `db` (21 entity). 20k dòng nhưng 11 file >800 — giữ ranh giới file |
| `invoices` | không — `vat.rs:150` `CAST(SUM(…))` → `sum(…)` | chứng từ, thuế; số hoá đơn (`numbering`) | **có** | 1 |
| `reporting` | **K1** (`group_by` theo biểu thức `COALESCE(amount_currency,'')` ở `rehome.rs:243-252`, `Expr::coalesce`) | tiền (tổng doanh thu); `rehome` chép số liệu giữa kho của khách khác nhau (cách ly) | **có** | 1 |
| `plans` | không — module control-plane: `ControlPlane` handle (`StartContext::control_plane`) đủ; 96 chỗ `self.control()` | tiền (thuê bao, gia hạn, dự trữ hạn mức `plans_reservation`), 18 khoá + 5 `adjust`; phụ thuộc `auth` | **có** | 2: (a) HTTP + time; (b) `db` |
| `compliance` | **K2** (`phone_lock.rs:44-48` upsert `failures = failures + 1`); **K1** (`documents.rs:589` đếm nhóm `COUNT(*) FROM (GROUP BY)`) | bảo mật (KYC, khoá số điện thoại, mã đăng nhập), dữ liệu cá nhân; 7 quét mọi khách; SeaORM trên handle ở `phone_locks.rs` | **có** | 3: (a) HTTP (100 route) + time; (b) `db` KYC / xác minh / mã đăng nhập; (c) `db` còn lại (privacy, cases, tracking, websites, legal) |
| `notifications` | không | 2 quét mọi khách; gửi tin theo đồng ý (luật chống spam) | có (cách ly: quét mọi khách) | 1 |
| `content` | **K3** (`publishing/reading.rs:215-236` `NOT EXISTS` tương quan trên chính bảng `content_published` với bí danh); 30 subquery dùng `in_sub` đã có | 2 quét mọi khách (`not_found.rs:256,267`); nội dung công khai (cache) | có (cách ly: quét mọi khách) — phần còn lại không | 4 (mục 5.3) |
| `menus` | không | thấp | không | 1 (gộp với `newsletter` được) |
| `newsletter` | không | đồng ý nhận tin (luật) | không (suy ra: không chạm tiền/bảo mật) | 1 |
| `catalog` | **K2** (`search::contains_exact`, `search::starts_with` nguyên văn — `Col::contains/starts_with` của kernel hạ `LOWER`); **K1** (`facets.rs:80-92,139` `ORDER BY count DESC LIMIT`; `recommend.rs:160` tổng có `COALESCE`); **K3** (`recommend.rs:190-224` self-join `sold_product` hai bí danh) | 2 quét mọi khách (`seller_pause.rs`, `transfers.rs`); giá (tiền) | **có** (giá, quét mọi khách) | 3 (mục 5.3) |
| `inventory` | không — `levels.rs:488,490`, `verify.rs:92,122` là `CAST(COALESCE(SUM(a*b)))` → `sum(Expr*Expr)` đã có | ghi đồng thời: 11 khoá + 14 `adjust` (tồn kho, giữ hàng); giá vốn (tiền) | **có** (tiền: giá vốn) | 2: (a) HTTP + time; (b) `db` |
| `promotions` | không (`programs/mod.rs:244` `LikeExpr` tay → `Col::contains`) | tiền (giảm giá, voucher, ngân sách), 18 `adjust` | **có** | 2: (a) HTTP + 4 `impl Validate` tay + time; (b) `db` |
| `support` | **K2** (`TimeZone` lệch cố định, `hours.rs:51`) | thấp | không | 1 |
| `shipping` | không — nhưng `shipments.rs:668` rẽ nhánh `DatabaseBackend::Postgres` trong mã chạy (xem lại khi chuyển: có thể là khoá dòng, thay bằng `for_update`) | tiền (phí, COD); webhook hãng vận chuyển | **có** (tiền) | 1, **cùng `ghn`** (trait `Carrier` nhận `&axum::http::HeaderMap` → `&http::Headers`) |
| `ghn` | không | webhook ký số | đi cùng `shipping` | gộp vào PR `shipping` |
| `orders` | **K1** (`reports.rs:84-88,172,294-319` xếp hạng theo tổng có `HAVING` + đếm nhóm; `review_stats.rs:52`) | tiền, chứng từ (hoá đơn, hoàn tiền), ghi đồng thời (giỏ, thanh toán); 2 quét mọi khách; SeaORM trên handle ở `payment_attempts.rs` | **có** | 4 (mục 5.3) |
| `customers` | **K2** (`facts.rs:160` `COALESCE(first_order_at, :x)` trong `UPDATE`) | tiền (thẻ quà tặng, điểm, số dư trả trước): 7 khoá + 11 `adjust`; dữ liệu cá nhân; 1 quét mọi khách | **có** | 2: (a) HTTP + time; (b) `db` |
| `bookings` | không (`actions.rs:133` quét theo `tenant_id` của lịch, không có `TenantContext` — xem lại khi chuyển) | đặt cọc (qua `ledger`); time-legacy nhiều nhất theo cỡ (63 / 7k dòng) | có (cách ly: `actions.rs:133`) | 1 |
| `conversations` | không | 4 quét mọi khách (job hạn lưu xoá dữ liệu); SeaORM trên handle ở `voice/recordings.rs`; ghi âm (dữ liệu cá nhân) | **có** (xoá dữ liệu quét mọi khách) | 1 |
| `analytics` | **K1** (`reports.rs:235-290` trang xếp hạng: `HAVING` keyset theo tổng + đếm nhóm qua subquery); **K3** (`rollup.rs:170-183` đếm trên subquery `GROUP BY … HAVING COUNT=1`) | 5 quét mọi khách | có (cách ly) | 1 (sau K1) |
| `automations` | không | 5 quét mọi khách; chạy hành động thay người dùng (phân quyền) | có (cách ly, phân quyền) | 1 |

## 5. Đề xuất

### 5.1 Việc kernel làm trước (3 PR, độc lập với nhau và với module đang chuyển)

Ba PR chỉ đụng `crates/kernel/src/data/db/` (+ `values/time/civil.rs` ở K2) và test của kernel; không đụng module nào.
Mỗi hàm mới cần test trong `crates/kernel` chạy qua `TestDatabase::run` (CI chạy cả Postgres) + một dòng trong
`docs/MODULE_GUIDE.md` (EN + VI) nếu hướng dẫn liệt kê API `db`.

**K1 — Tổng hợp đầy đủ cho `Grouped`** (ưu tiên 1; vừa; hưởng lợi: `analytics`, `orders`, `catalog`, `reporting`,
`compliance`).

- `Grouped::limit(u64)`.
- `Grouped::order_by_agg_asc/desc(Agg<R, T>)` (sắp theo `SUM`/`COUNT`; sea-query `order_by_expr`).
- `Agg::{eq, ne, gt, gte, lt, lte}(T) -> Having<R>` và `Grouped::having(Having<R>)`; `Having` ghép `all/any/!` như `Cond`.
- `Grouped::count_groups() -> Result<i64, Error>` (`SELECT COUNT(*) FROM (<câu GROUP BY>) AS g` — câu con vẫn mang bộ
  lọc khách của handle).
- `Grouped::page_ranked(rank: Agg<R, i64>, tie: Col<R, K: SortKey>, request: &PageRequest) -> Page<Out>` — keyset theo
  (tổng, khoá nhóm) qua `HAVING`, `limit + 1`, `total` = `count_groups` khi `wants_total`; mặc định nhiều trước. Đây đúng
  là mẫu chép tay ở `analytics/src/reports.rs:235-290` và `orders/src/reports.rs:280-319`.
- `Grouped::group_by_expr(Expr<R, T>)` (cho `COALESCE(currency, '')` của `reporting`).
- Test (cả hai database): `having` + `limit`; sắp theo tổng với dòng bằng nhau (khoá phụ ổn định); trang xếp hạng qua
  3 trang có hoà ở ranh giới trang, đảo chiều `order=asc`; `count_groups` khi rỗng = 0; tổng rỗng trả 0 không NULL;
  handle khách A không thấy nhóm của khách B (cách ly, cả câu con).

**K2 — Biểu thức và tiện ích nhỏ** (ưu tiên 2; dễ; hưởng lợi: `customers`, `reporting`, `compliance`, `catalog`,
`support`).

- `Expr::coalesce(a: impl Into<Expr<R, Option<T>>>, b: impl Into<Expr<R, T>>) -> Expr<R, T>` (cần cho
  `UPDATE … SET first_order_at = COALESCE(first_order_at, :x)` và K1 `group_by_expr`).
- Upsert với biểu thức: `Insert::on_conflict_set(target, [(Updated<R>, Expr<R, T>)])` (tên gợi ý), trong đó biểu thức được
  tham chiếu cột hiện có (`Failures + 1`) và giá trị; giữ điều kiện "dòng cũ thuộc khách này" như `on_conflict_update`.
- `Col<R, String>::{contains_verbatim, starts_with_verbatim}` (`LIKE … ESCAPE` không `LOWER`, dùng được index thường) thay
  `search::contains_exact`/`search::starts_with` (đường cũ nhận `ColumnTrait`). Tên chốt khi làm; doc nói rõ "cột đã lưu ở
  dạng `fold`/`exact_key`".
- `time::TimeZone::fixed(offset_seconds: i32) -> Option<TimeZone>` (|lệch| < 24h), `name()` trả `+07:00`.
- (tuỳ) `Find::distinct()` — đo: 33 chỗ `distinct()` (`catalog` 9, `customers` 5, `analytics` 7…) đều là `SELECT DISTINCT
  cột` thay được bằng `select(cột).group_by(cột)`; thêm nếu muốn mã module gọn.
- Test (cả hai database): `coalesce` trên `NULL`/không `NULL`; upsert cộng dồn hai lần → 2, và hai transaction đồng thời
  cộng dồn cùng khoá → 2 (thứ ghi đồng thời — luật "có test đồng thời"); upsert không ghi đè dòng của khách khác;
  `starts_with_verbatim("a_b")` không khớp `axb`; múi giờ lệch: `to_local`/`to_timestamp` quanh nửa đêm.

**K3 — Truy vấn lồng** (ưu tiên 3; khó; hưởng lợi: `content` 1 chỗ, `catalog` 1, `analytics` 1). Hai hướng, phiên điều
phối chọn:

- (a) Kernel thêm `Queries::sub_correlated` / `Cond::exists(Sub)`, `Cond::not_exists(Sub)` với điều kiện nối về bảng
  ngoài (`Col::eq_outer`), bí danh cho self-join (`Find::join_self`), và `Grouped::into_sub()` để tổng hợp trên câu
  `GROUP BY`. Khó vì bộ lọc khách phải gắn đúng từng bí danh và guard runtime (D-20261128-tenant-runtime-guard) phải đọc
  được; cần test cách ly riêng cho từng dạng.
- (b) Module viết lại: `catalog` co-purchase = `find::<SoldProduct>().filter(ORDER_ID.in_sub(sub(ORDER_ID).filter(PRODUCT_ID
  .eq(p))))` + `select((PRODUCT_ID, count_distinct(ORDER_ID))).group_by(PRODUCT_ID)` + K1 `order_by_agg_desc` + `limit`
  (suy ra: tương đương, cần đo); `analytics` bounce = K1 `having(count().eq(1))` trên (site, session) rồi đếm trong Rust
  (suy ra: số dòng = số phiên một trang trong một ngày); `content` "bản gần nhất theo dòng tổ tiên" = đọc ứng viên của mọi
  tổ tiên (đã có `is_in`) rồi chọn trong Rust. Nếu đo thấy chậm thì `db.sql` + quyết định (luật dữ liệu).

  Khuyến nghị (suy ra): **(b)** — ba chỗ, mỗi chỗ một module; không mở thêm bề mặt công khai khó giữ ổn định qua 1.0.

**Không cần PR kernel** cho: HTTP, validator, migration (migration cũ giữ nguyên), kiểu cột, khoá, snapshot, quét mọi khách,
`plans` (control-plane), chia trang thường.

### 5.2 Đồ thị phụ thuộc (đo từ `Cargo.toml`, `[dependencies]`, chỉ module trong phạm vi + nền)

```text
auth ─┬─> compliance ─┬─> notifications ─┬─> plans (cũng <- invoices, ledger, address)
      │               │                  ├─> inventory, promotions, support, bookings, automations, conversations
      │               ├─> content ──> menus
      │               ├─> newsletter, analytics, catalog, support, conversations, customers, promotions
organizations ─> tax ─> ledger ─┬─> invoices ─> plans, orders
                                ├─> reporting, inventory, shipping, bookings, customers, orders
catalog ─┬─> inventory, promotions, shipping, orders, customers
support ─┬─> shipping ─> ghn ; shipping ─> orders ; support ─> conversations, orders
inventory, promotions, shipping, invoices, tax ─> orders ─> customers
```

Ràng buộc thật khi chuyển (đo ở `modules/*/src/api.rs` + `api/`): không chữ ký nào trong `api` có kiểu SeaORM,
`DatabaseTransaction`, `ConnectionTrait`, `jiff` (trừ `catalog/src/api.rs:27,135` dùng `SignedDuration` trong thân hàm) hay
handle `db`; kiểu dùng chung derive `utoipa::ToSchema` (19 file `api.rs`) mà `#[derive(Schema)]` của kernel cũng cài trait
utoipa → hai bên trộn được. Ngoại lệ: trait `Carrier` của `shipping` (`api/carrier.rs:476`, `api/fake.rs:258`) nhận
`&axum::http::HeaderMap`, `ghn/src/carrier.rs:392` cài nó → `shipping` + `ghn` một PR. Helper test `api/testing.rs` của
`ledger`, `catalog` chạm database bên trong crate của chúng, chữ ký nhận `TenantContext` — không ràng buộc bên dùng.

### 5.3 Thứ tự và mức song song

Mỗi PR module chỉ sửa `modules/<m>/`, `Cargo.lock`, ba file baseline (`library-baseline.txt`, `time-legacy-baseline.txt`,
`module-contract-legacy.txt`), mảnh `changelog.d/`. Xung đột giữa các PR song song chỉ ở baseline (xoá dòng kề nhau) và
`Cargo.lock` — cơ học, phiên điều phối giải khi ghép lô (như file sinh tự động). Vì thế mức song song bị giới hạn bởi máy
(skill `split-work`) và sức kiểm độc lập, không bởi đồ thị. Đề xuất (suy ra từ mục 4):

- **Ngay (song song với `auth`, `tax`)** — không cần kernel mới: `ledger` → rồi `invoices` (cùng vùng tiền, nên tuần tự để
  một người kiểm độc lập liền mạch), `notifications`, `newsletter` + `menus`, `inventory`, `promotions`, `shipping` + `ghn`,
  `bookings`, `conversations`, `automations`. Chờ #690 (chạm `ledger`, `plans`, `invoices`, `bookings`) merge trước khi mở
  PR cho bốn module đó.
- **Song song: K1 và K2** (kernel, hai phiên). Sau K1: `analytics`, `reporting`, `orders`; sau K2: `customers`, `support`,
  `compliance`; sau K1+K2: `catalog`. `content` chỉ cần K3/(b) cho một chỗ — bắt đầu ngay được, để `reading.rs` lại PR cuối.
- **`plans`** sau `auth` merge (chỉ để tránh xung đột phiên `auth` đang sửa chung — suy ra; DB của `plans` không phụ thuộc
  `auth`).
- Mức song song an toàn đề xuất: **4–6 PR module cùng lúc** + 2 PR kernel (suy ra: giới hạn bởi số module cần kiểm độc lập
  — mỗi PR tiền/thuế/bảo mật cần một agent kiểm riêng; mỗi agent biên dịch một worktree).

Chia PR module lớn (một entity và mọi chỗ dùng nó phải đổi trong cùng PR — chưa có tiền lệ một struct mang cả
`DeriveEntityModel` lẫn `Record`; HTTP/time/validator đổi độc lập với `db` nên tách được):

- **`content`** (50,8k dòng, 30 entity, 117 route, 222 `raw-database`): (1) HTTP — `http/` 8 336 dòng, `#[utoipa::path]`
  → `#[endpoint]`, validator, time; (2) `db` nhóm bài viết: `entries`, `publishing` (trừ `reading.rs`), `types`,
  `taxonomy` (≈97 raw-db); (3) `db` nhóm trang & giao diện: `banners`, `theme`, `site`, `blocks`, `page_templates`,
  `templates`, `not_found`, `health`, `shared` (≈52); (4) `ai/` (40) + `publishing/reading.rs` (K3/(b)) + gỡ dòng baseline
  cuối. Ranh giới entity giữa (2) và (3) phải kiểm lại khi lập PR (suy ra từ tên thư mục).
- **`orders`** (34,8k, 30 entity, 179): (1) HTTP (`http/` 5 760) + validator (52 — nhiều nhất) + time (84); (2) `db` giỏ /
  thanh toán: `carts`, `checkout`, `pricing`, `payments`, `refunds`, `return_refund`, `payment_attempts` (cầu handle),
  `advance*`; (3) `db` sau bán: `returns*`, `fulfillments`, `pickups`, `preorders`, `warranty`, `guests`, `pos`, `risk`,
  `invoicing`; (4) `reviews.rs` + `reports.rs` (K1). (2) và (3) đều cần kiểm độc lập (tiền / chứng từ).
- **`catalog`** (32,5k, 42 entity, 182): (1) HTTP (`http/` 7 023) + time; (2) `db` sản phẩm: `products`, `variants`,
  `categories`, `attributes`, `collections`, `bulk`, `digital*`, `restrictions`, `floors`; (3) `db` bán hàng & tìm: `public`,
  `storefront`, `pricing`, `facets` (K1), `recommend` (K1 + K3/(b)), `similar`, `transfers`, `seller_pause`, `from_images`.
- **`compliance`** (27,3k): 3 PR như bảng mục 4.
- **`ledger`** (20,2k): 2 PR như bảng mục 4.
- Còn lại (< 20k): một PR mỗi module, trừ `plans`, `inventory`, `promotions`, `customers` tách đôi HTTP / `db` nếu muốn
  PR nhỏ cho người kiểm độc lập.

### 5.4 Danh sách kiểm độc lập (tóm tắt)

Bắt buộc: `tax`, `ledger`, `invoices`, `reporting`, `plans`, `compliance`, `catalog` (giá), `inventory` (giá vốn),
`promotions`, `shipping` (+`ghn`), `orders`, `customers`, `conversations` (xoá dữ liệu quét mọi khách). Có chỗ quét mọi
khách hay phạm vi — kiểm phần đó: `notifications`, `content` (`not_found.rs`), `bookings` (`actions.rs:133`), `analytics`,
`automations`. Không cần: `menus`, `newsletter`, `support`. K1, K2, K3 (kernel): K1 và K3 sinh câu có bộ lọc khách mới
(câu con `count_groups`, `HAVING`, bí danh) → **cần kiểm độc lập phần cách ly khách**; K2 phần upsert (giữ điều kiện
khách) cũng vậy.

## Phụ lục A — Lệnh đã dùng

```sh
# Dòng code, test (theo tên file), entity, route
for m in <module>; do
  all=$(find modules/$m/src -name '*.rs' | xargs cat | wc -l)
  t=$(find modules/$m/src -name '*.rs' | grep -E '/tests/|/tests\.rs$|_tests\.rs$' | xargs cat | wc -l)
  grep -rE "DeriveEntityModel" modules/$m/src --include=*.rs | wc -l
  grep -rE "#\[utoipa::path" modules/$m/src | wc -l
done
# Baseline theo module (tổng cột 2 của các dòng có đường dẫn modules/<m>/)
awk -v p="modules/$m/" '$1=="raw-database" && index($3,p)==1 {s+=$2} END{print s+0}' xtask/library-baseline.txt
awk -v p="modules/$m/" 'index($3,p)==1 {s+=$2} END{print s+0}' xtask/time-legacy-baseline.txt
# File > 800 dòng
find modules/$m/src -name '*.rs' -exec wc -l {} + | awk '$2!="total" && $1>800'
# Phụ thuộc giữa module
sed -n '/^\[dependencies\]/,/^\[/p' modules/$m/Cargo.toml | grep -oE '^autoxide-[a-z_-]+'
# Kiểu cột entity: python quét `DeriveEntityModel … pub struct Model { … }`, đếm kiểu trường (340 entity)
# Kiểu thư viện trong api công khai
grep -rEn "sea_orm|ConnectionTrait|DatabaseTransaction|jiff|SignedDuration|utoipa|ToSchema|axum" modules/<m>/src/api.rs modules/<m>/src/api/
# Từng chỗ đặc biệt
grep -rnE "Expr::cust|Func::cast_as|Statement::from|DatabaseBackend::|DbBackend::|execute_unprepared|coalesce|if_null|JoinType::|LikeExpr" modules/<m>/src
grep -rn -A6 "OnConflict::" modules/<m>/src | grep -E "\.value\(|update_columns?|do_nothing"
grep -rnE "having|order_by_expr|from_subquery|Expr::exists" modules/<m>/src
grep -rn "tenant-scope:" modules/<m>/src
grep -rhoE "#\[validate\(([a-z_]+)" modules/*/src | sort | uniq -c
# PR đang mở và module chúng chạm
gh api "repos/thuongtamduy/autoxide/pulls/<n>/files?per_page=100" --jq '.[].filename'
```

Bảng 3.2: script Python đọc mọi `.rs` trong `modules/<m>/src` trừ file test (đường dẫn có `/tests/`, tên `tests.rs`,
`*_tests.rs`, `bench*`), cắt phần sau `#[cfg(test)]\nmod tests` cuối file, đếm số lần khớp mỗi regex:

| Cột | Regex |
| --- | --- |
| `.database()` | `\.database\(\)` |
| `find` | `::find\(\)\|::find_by_id\(\|\.find\(\)` |
| ghi `ActiveModel` | `ActiveModel\b\|\.insert\(&\|\.update\(&\|\.delete\(&\|insert_many\|update_many\|delete_many\|delete_by_id` |
| subquery | `in_subquery\|SubQuery\|Query::select\|exists\(Query` |
| group/agg | `group_by\|Func::(sum\|count\|max\|min\|avg\|coalesce)\|\.sum\(\|column_as\|\bhaving\b` |
| `Expr::*` | `Expr::cust\|cust_with_values\|Expr::expr\|SimpleExpr\|Expr::col\|Expr::value\|Func::cust` |
| `select_only`/`into_tuple` | `select_only\|into_tuple\|into_model\|into_json\|distinct\(` |
| khoá | `rows::lock\|lock_one\|lock_shared\|lock_exclusive\|FOR UPDATE\|lock_key` |
| `adjust` | `rows::adjust\|\.adjust\(` |
| upsert | `on_conflict\|OnConflict` |
| transaction | `begin_write\(\|write_with_retry\|begin_snapshot` |
| `fetch_page*`/`page_of` | `fetch_page\|fetch_page_by\|page_of\(\|PageQuery\|NaturalOrderPageQuery\|SortChoicePageQuery\|paginate\(\|\.offset\(` |
| quét mọi khách | `tenant-scope:\|all_tenants\|AllTenants\|ControlPlane` |
| `#[utoipa::path]` | `#\[utoipa::path` |
| `axum::` | `axum::` |
| `validator` | `validator::\|#\[validate\(` |
| time cũ | `SignedDuration\|time::zone\|from_local\|parse_clock\|duration_since\|in_zone` |
| `jiff::` | `jiff::` |
| (không thấy) cửa sổ | `(?i)\bover\s*\(\|row_number\|WindowStatement\|partition by` |
