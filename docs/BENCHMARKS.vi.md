# Đo hiệu năng

[English](BENCHMARKS.md) · **Tiếng Việt**

Core nhanh tới đâu, đo bằng gì, và các lần đo tìm ra gì. Mọi số ở đây là bản build release trên **máy cloud 4 vCPU dùng
chung**, máy tạo tải chạy cùng máy, PostgreSQL 16 (chưa tinh chỉnh) cũng cùng máy. Số tuyệt đối phụ thuộc máy: dùng để
so **trước và sau** một thay đổi trên cùng máy, không so giữa các máy. Số đo cũ nằm trong lịch sử git của file này.

## Công cụ

| Công cụ | Đo gì | Lệnh |
| --- | --- | --- |
| Bộ đo core | Một request qua mọi lớp HTTP của kernel → handler → service → database, trong tiến trình, bằng module mẫu `notes` | `cargo bench -p autoxide-notes` (thêm `TEST_DATABASE_URL=postgres://…` cho PostgreSQL) |
| Đo tải | Máy chủ thật: binary release, `autoxide serve`, TCP thật, đăng nhập thật (access token, API key), việc nền đang chạy, `oha` tạo tải | `scripts/loadtest.sh` (SQLite) · `LOADTEST_DATABASE_URL=postgres://…/empty_db scripts/loadtest.sh` |
| Số câu SQL mỗi request | Số câu mỗi đường nóng chạy, lấy từ `pg_stat_statements`; danh sách đo ở 5 và 50 dòng để lộ N+1 | `LOADTEST_ONLY=queries LOADTEST_DATABASE_URL=postgres://…/empty_db scripts/loadtest.sh` |
| Đo tải hằng tuần trên CI | p95 của năm đường nóng so với `docs/quality/load-baseline.json` | `.github/workflows/load.yml` (`LOADTEST_ONLY=hot`) |
| Benchmark vi mô của kernel | Mã tiền tệ, kiểm permission, cursor, kiểm email, UUIDv7 (divan) | `cargo bench -p autoxide-kernel --bench hot_paths` |
| Giao event trên máy chủ thật | Số event 10 giây `PATCH /auth/users/{id}` sinh ra so với thời gian tới khi `audit` (bên nhận mọi event) ghi đủ | `LOADTEST_ONLY=events scripts/loadtest.sh` (thêm `LOADTEST_DATABASE_URL` cho PostgreSQL) |
| Bộ phát event, job queue | Vòng giao event và vòng chạy job của riêng kernel, bên nhận không làm gì (chạy tay, `#[ignore]`) | `cargo test --release -p autoxide-kernel --test integration do_toc_do_ -- --ignored --nocapture` |

`scripts/loadtest.sh` cần `oha` (`cargo install oha --locked`), `curl` và `python3`. Đường ghi cần `Idempotency-Key` đi qua
`scripts/load-write.py` (mỗi request một khoá, việc `oha` không làm được). Các chế độ khác: `LOADTEST_ONLY=hot` (bộ của CI),
`LOADTEST_SOAK=15m` (tải hỗn hợp, đo bộ nhớ / file mở / kết nối mỗi 30 giây, kết luận rò rỉ), `LOADTEST_TENANCY=multi` (100
khách chung + 10 khách riêng), `LOADTEST_ONLY=idempotency` (cùng lệnh ghi có và không có `Idempotency-Key`), `LOADTEST_ONLY=api_key` với `LOADTEST_RATE_LIMIT_STORE`, `LOADTEST_DATASET=small|full` (dữ
liệu cỡ thật từ `scripts/bench-seed.sh`), `LOADTEST_BINARY=<đường dẫn>` (đo một binary có sẵn), `LOADTEST_ONLY=events` (tốc độ giao event). `LOADTEST_ONLY=queries` cần
`shared_preload_libraries = 'pg_stat_statements'` trên máy chủ PostgreSQL; nó chạy lại máy chủ ở
`AUTOXIDE_PROCESS_ROLE=api` để việc nền không lẫn vào số đếm.

**So hai bản:** build cả hai, chép binary cũ ra ngoài, rồi chạy xen kẽ hai binary (mỗi bản ít nhất hai lượt, mỗi lượt một
database trống mới). Một lượt riêng lẻ trên máy dùng chung lệch tới ~15%.

**Khi nào đo lại:** trước và sau mọi thay đổi chạm đường nóng (lớp HTTP của kernel, xác thực, `Find::page`, outbox, job
queue, idempotency, cách mở kết nối hay transaction). Chậm hơn ~20% ở p50 hay thông lượng (qua vài lượt): tìm nguyên nhân
trước khi commit.

## Số hiện tại — 09/12/2026

### Đo tải, 64 kết nối, 10 giây mỗi bài

`scripts/loadtest.sh` với `LOADTEST_RAMP=64`, `develop` ở `6493c494`. Dữ liệu: 120 người dùng, 60 đơn vị tổ chức, 60 webhook,
60 thông báo trong hộp, cùng audit log chúng sinh ra. CPU ms/req là thời gian CPU (user + system) của máy chủ chia cho số
request — ít phụ thuộc máy tạo tải hơn số request/giây.

| Đường | SQLite req/s | p50 / p95 ms | CPU ms/req | PostgreSQL req/s | p50 / p95 ms | CPU ms/req |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `GET /health/ready` | 22 345 | 2,9 / 3,6 | 0,11 | 22 292 | 2,8 / 3,9 | 0,11 |
| `GET /auth/me` (access token) | 5 255 | 12,0 / 17,1 | 0,68 | 3 117 | 20,8 / 27,4 | 0,73 |
| `GET /auth/me` (API key) | 4 478 | 13,9 / 18,7 | 0,79 | 2 325 | 27,0 / 35,3 | 0,96 |
| `GET /auth/users?limit=50` | 1 842 | 34,8 / 39,8 | 1,89 | 2 197 | 29,0 / 37,3 | 1,06 |
| `GET /audit?limit=50` | 2 066 | 30,7 / 36,2 | 1,72 | 2 546 | 24,6 / 33,3 | 0,99 |
| `GET /organizations/units?limit=50` | 2 750 | 23,0 / 27,2 | 1,29 | 2 538 | 24,8 / 32,7 | 0,93 |
| `GET /webhooks?limit=50` | **481** | 119 / 204 | **6,80** | **980** | 64,1 / 80,6 | 1,63 |
| `GET /notifications/me/inbox?limit=50` | 4 996 | 12,6 / 16,7 | 0,71 | 3 402 | 18,5 / 25,1 | 0,70 |
| GraphQL `auth_list_users(first: 50)` | 1 653 | 38,1 / 46,4 | 2,18 | 1 276 | 50,0 / 60,5 | 1,93 |
| `GET /files/{id}/content` (16 KiB) | 6 518 | 9,7 / 14,5 | 0,54 | 3 203 | 19,6 / 25,6 | 0,74 |
| MCP `tools/call auth.whoami` | 5 038 | 12,5 / 17,2 | 0,72 | 2 694 | 23,6 / 31,1 | 0,85 |
| `PATCH /auth/users/{id}` (ghi + event) | 1 430 | 43,4 / 59,7 | 1,34 | 1 086 | 54,2 / 88,9 | 1,22 |
| `POST /organizations/units` (`Idempotency-Key`, ghi + event) | **489** | 130 / 153 | 2,48 | **355** | 178 / 250 | 2,28 |
| `POST /files` (4 KiB, `Idempotency-Key`) | 787 | 74,3 / 105 | 2,00 | 1 122 | 53,6 / 80,3 | 1,51 |
| `POST /auth/login` (Argon2id, 16 kết nối) | 119 | 144 / 187 | 30,1 | 131 | 164 / 229 | 22,3 |

Đăng nhập chậm có chủ ý (Argon2id); 16 kết nối bắn dồn vào một email thì login throttling trả 429 cho một phần request
(9% SQLite, 34% PostgreSQL) — bộ chặn đang làm việc, không phải lỗi. Không request nào khác hỏng, máy chủ vẫn sẵn sàng và
không ghi dòng `ERROR` nào.

### Số câu SQL mỗi request (PostgreSQL)

`LOADTEST_ONLY=queries`, 20 request tuần tự mỗi đường; không tính `BEGIN` / `COMMIT`. "Log" là dòng nhật ký request, ghi sau
theo lô. Mọi danh sách chạy cùng số câu ở 5 và 50 dòng: **không có N+1**.

| Đường | Câu | Log |
| --- | ---: | ---: |
| `POST /auth/login` | 15 | 0 |
| `POST /auth/refresh` | 5 | 0 |
| `GET /auth/me` (access token) | 3 | 1 |
| `GET /auth/me` (API key) | 4 (5 trước 10/12/2026) | 1 |
| `GET /auth/users`, `/organizations/units` (5 hay 50 dòng) | 3 | 1 |
| `GET /webhooks` (5 hay 50 dòng) | 4 | 1 |
| `GET /notifications/me/inbox`, `/audit` (5 hay 50 dòng) | 2 | 1 |
| `POST /organizations/units` có `Idempotency-Key` | 16 | 1 |
| như trên, gửi lại cùng khoá (phát lại) | 3 | 1 |
| `PATCH /auth/users/{id}` (ghi + event) | 8 | 1 |
| MCP `tools/call` (`auth.whoami`, `auth.list_users` 50 dòng) | 3 | 1 |
| GraphQL `auth_list_users` (5 hay 50 dòng) | 4 | 1 |

### Bộ đo core (`cargo bench -p autoxide-notes`), 2 000 lần mỗi việc

| Việc | SQLite việc/s | p50 / p95 ms | PostgreSQL việc/s | p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| ghi (tạo ghi chú + event) | 1 077 | 0,77 / 1,16 | 838 | 1,13 / 1,60 |
| đọc (ghi chú theo id) | 5 016 | 0,19 / 0,23 | 2 316 | 0,42 / 0,58 |
| list (trang 50) | 489 | 1,91 / 2,83 | 563 | 1,62 / 2,59 |
| ghi đồng thời (16 task) | 1 035 | 14,0 / 21,6 | 1 939 | 7,8 / 11,9 |

SQLite chỉ có một bên ghi nên ghi đồng thời xếp hàng (thông lượng không tăng theo số task); PostgreSQL ghi đồng thời nhanh
gấp đôi — lý do máy chủ production nhiều người ghi nên dùng PostgreSQL (`docs/STACK.md`). List chậm hơn các lần đo trước do chia
sẻ bản ghi; sau bản sửa nhanh khoảng gấp ba (xem "Bản sửa ngày 09/12/2026").

### Việc nền

| Gì | SQLite | PostgreSQL |
| --- | ---: | ---: |
| Riêng bộ phát event (hai bên nhận không làm gì) | 4 925 event/s | 2 037 event/s |
| Riêng job queue (bộ chạy không làm gì, 4 job cùng lúc) | 3 037 job/s | 1 946 job/s |
| Máy chủ thật: giao event sau 10 giây `PATCH /auth/users` | ~380 event/s | ~390 event/s |
| Máy chủ rảnh: câu SQL mỗi giây, CPU | 2 câu/s | 2 câu/s, ~0,15% một nhân |

Trong 10 giây ghi dồn (1 225 event/s trên SQLite, 826 trên PostgreSQL) gần như không event nào được giao; tồn đọng giao hết
sau đó 20–32 giây. Riêng bộ phát của kernel nhanh hơn 5–12 lần: thời gian nằm ở bên nhận —
`audit`, đã sửa ở "Bản sửa ngày 09/12/2026"; phần còn lại ở "Còn mở".

## Bản sửa ngày 09/12/2026 — trước / sau

Các mục 2–5 của "Còn mở" bên dưới, sửa trên nhánh `claude/sua-cho-cham` và đo bằng các công cụ trên: hai binary release
(`develop` ở `3e5c3764` và bản sửa) chạy xen kẽ, mỗi lượt một database trống mới, cùng một máy. Kết quả của mọi danh sách và
câu truy vấn không đổi (test trên cả hai database).

| Đổi gì | Đo | SQLite trước → sau | PostgreSQL trước → sau |
| --- | --- | ---: | ---: |
| `audit` ghi một event bớt một câu (chèn `ON CONFLICT DO NOTHING` thay cho câu "đã ghi chưa"); câu tra "tài khoản đã bị xoá chưa" là `SELECT 1 … LIMIT 1` (`exists()` của `db`) qua index mới `(tenant_id, subject, action)` | event giao mỗi giây, `LOADTEST_ONLY=events`, 2 lượt | 282–310 → **501–554** | 212–224 → 233–242 |
| `webhooks`: index `(tenant_id, endpoint_id, created_at)` cho lần gửi mới nhất của mỗi endpoint | `GET /webhooks?limit=50`, 64 kết nối: req/s · CPU ms/req | 341–411 → **609–743** · 9,5–8,0 → 4,8–5,6 | 1 423–1 501 → 1 591 · 1,03–1,09 → 1,07 |
| Một trang của danh sách chia sẻ được (`scope_on`) chạy "bản ghi của mình" theo index của nó và "được chia cho tôi" từ danh sách chia sẻ theo khoá chính, rồi gộp (`Cond::either`, `db/split.rs`) | `cargo bench -p autoxide-notes`, list (trang 50, ~2 000 ghi chú), 2 lượt: ops/s · p50 | 346–352 → **996–1 056** · 2,7 → 0,9 ms | 433–883 → **970–1 172** · 1,1–2,2 → 0,8–1,0 ms |
| `OrgTree::insert` khoá gốc và đọc nút cha trong một câu | `POST /organizations/units`: số câu (`LOADTEST_ONLY=queries`) | — | 16,1 → 15,1 (đọc `kernel_org_units` 5 → 4 lần) |
| (10/12/2026) Sau `OrgTree::lock`, module kiểm nút đích bằng `require_write_at_unlocked`: mọi lệnh đổi cây hay đổi cờ ghi được đều khoá gốc trước, nên đã phải chờ transaction này; khoá chia sẻ lại gốc chỉ thêm một câu | `POST /organizations/units` (quản trị cả khách): số câu, `modules/organizations/src/tests/statements.rs` | 11 → **10** (đọc `kernel_org_units` 4 → 3 lần) | 11 → **10** |
| (10/12/2026) API key và permission của nó đọc trong một câu (`LEFT JOIN`) | `GET /auth/me` bằng API key: số câu, `modules/auth/src/me_statements_tests.rs` | 5 → **4** (access token: 3) | 5 → **4** |

`GET /webhooks` "sau" trên PostgreSQL chỉ có một lượt: máy khởi động lại giữa lượt thứ hai, và máy chạy lại chậm khoảng một
nửa nên lượt đó không so được. Các đường khác của bài đo tải (`GET /audit`, `GET /organizations/units`, `PATCH /auth/users`,
`POST /organizations/units`) nằm trong độ nhiễu giữa các lượt. Kế hoạch truy vấn đã kiểm bằng `EXPLAIN` trên cả hai database:
câu tra lần xoá dùng `audit_entry_subject_action_idx`, câu lần gửi mới nhất chỉ đọc `webhooks_delivery_endpoint_created_idx`
(PostgreSQL: quét chỉ index thay cho quét tuần tự, 2,0 → 1,1 ms ở 4 000 lần gửi), trang ghi chú chia sẻ được không còn bước
nào đọc mọi ghi chú thấy được (`modules/notes/src/share_plan_tests.rs` kiểm trên SQLite).

## Còn mở

Đo ngày 09/12/2026, xếp theo mức ảnh hưởng. Mỗi mục nêu chỗ cần sửa.

1. **`Idempotency-Key` còn làm thông lượng ghi trên SQLite giảm khoảng một phần tư** (trước là gần một nửa). Mỗi lệnh
   có khoá giữ khoá và lưu kết quả bằng các transaction ghi riêng. Từ 09/12/2026 store của `idempotency` gom các lần ghi
   đó: các request đồng thời của một khách chung một transaction, tối đa 4 lô cùng lúc (group commit,
   `modules/idempotency/src/batch.rs`). `LOADTEST_ONLY=idempotency`, 64 kết nối, binary cũ và mới chạy xen kẽ trên cùng
   máy:

   | Đường | Trước (req/s, CPU ms/req) | Sau (req/s, CPU ms/req) |
   | --- | ---: | ---: |
   | SQLite `PATCH /auth/users/{id}` không khoá | 1 290–1 430, 1,27–1,40 | (như trước) |
   | SQLite `PATCH /auth/users/{id}` có khoá | 802–839, 1,76–1,86 | 1 007–1 099, 1,37–1,50 |
   | SQLite `POST /organizations/units` (khoá) | 452–473, 2,56–2,67 | 549–588, 2,01–2,14 |
   | PostgreSQL `PATCH /auth/users/{id}` không khoá | 1 120–1 210, 1,03–1,11 | (như trước) |
   | PostgreSQL `PATCH /auth/users/{id}` có khoá | 828–998, 1,28–1,52 | 982–1 121, 1,05–1,19 |
   | PostgreSQL `POST /organizations/units` (khoá) | 477–504, 1,79–2,14 | 442–605, 1,27–1,43 |

   Thông lượng PostgreSQL nhiễu trên máy dùng chung này; CPU máy chủ mỗi lệnh có khoá giảm khoảng một phần tư. Số câu SQL
   mỗi request không đổi, chỉ cặp `BEGIN` / `COMMIT` được dùng chung. Còn lại: hai câu thêm (giữ khoá, lưu) trên bên ghi
   duy nhất của SQLite. Hướng sửa tiếp: cho store ghi kết quả trong chính transaction của lệnh (cần một móc ở handle ghi
   của kernel).
2. **Giao event vẫn chậm hơn ghi trên PostgreSQL** (233–242 event/s so với 870–1 000 sinh ra; SQLite 501–554 so với
   ~1 100). Bên nhận `audit` không còn là chỗ tốn (đã sửa ở trên: mỗi event khoá đầu chuỗi, chỉ tra lần xoá tài khoản với event
   về tài khoản, chèn, dời đầu chuỗi — mỗi câu dưới 0,1 ms trên PostgreSQL). Trong lúc giao tồn đọng, 9,4 trong ~12 giây thời
   gian database thuộc câu "nhận việc" của bộ phát event trong kernel `UPDATE <module>_events SET claimed_until … WHERE id = …`
   (trung bình 1,2 ms, từng event một). Hướng sửa (bộ phát event của kernel): nhận một lô event cho mỗi bên nhận trong một câu;
   sau đó gom lô ở bên nhận.
3. **`GET /webhooks` vẫn đọc mục index của mọi lần gửi của các endpoint trong trang** (đã sửa ở trên phần đọc dòng: quét chỉ
   index, không đọc thân lần gửi). Chi phí vẫn tăng theo lịch sử gửi, giữ 30 ngày. Hướng sửa nếu cần: tra "mới nhất" riêng cho
   mỗi endpoint (`MAX(created_at)` của một endpoint là một lần dò index trên cả hai database) hay giữ `last_delivery_id` trên
   endpoint.
4. **Nhỏ hơn:** GraphQL tốn hơn
   cùng danh sách REST ~0,9 ms CPU trên PostgreSQL (lời gọi bên trong xác thực lại, theo thiết kế); đăng nhập chạy 15 câu, sáu
   câu cho hai bộ đếm throttle — không đáng kể so với Argon2id.

Đã kiểm, ổn: không N+1 ở danh sách nào; câu danh sách dùng index (bảng trong dữ liệu đo nhỏ nên PostgreSQL có lúc chọn quét
tuần tự — chỉ `webhooks_delivery` lớn, xem mục 3); máy chủ rảnh hỏi 2 câu mỗi giây; bộ phát event và job queue của kernel
không phải chỗ nghẽn.

## Phát hiện cũ vẫn còn đúng

- **`TCP_NODELAY`** (11/11/2026): thiếu nó thì response tách hai mảnh chờ ~40 ms vì Nagle + delayed ACK; tải file 1 419 →
  5 455 req/s.
- **Một câu lấy permission của người gọi** (11/11, 16/11/2026): `GET /auth/me` từ 7 xuống 3 câu.
- **jemalloc** trong binary `autoxide` (02/12/2026): `auth/me` 2 175 → 4 519 req/s trên SQLite, 1 983 → 3 698 trên
  PostgreSQL; bộ cấp phát glibc tranh lock giữa các thread của tokio. Với `background_threads`, RSS lúc rảnh 246 → 171 MB.
- **Chỉ ping kết nối trong pool sau 30 giây rảnh** (02/12/2026): +23% ở một danh sách PostgreSQL.
- **Nhật ký request lấy mẫu** (`AUTOXIDE_REQUEST_LOG_READS=auto`, 02/12/2026): không ghi lần đọc trên SQLite, nơi mọi dòng chờ
  bên ghi duy nhất — `auth/me` 4 298 → 4 798 req/s.
- **Soak** (12/11/2026, 15 phút tải hỗn hợp): không rò bộ nhớ, file hay kết nối trên cả hai database, thành công 100%.
- **Nơi đếm rate limit** (18/11/2026): `memory` không đo được chi phí; `database` tốn 1–11% req/s và tới +22% p95 khi một key
  bắn dồn, nên `memory` vẫn là mặc định.
- **Nén response** (19/11/2026): mức 1 làm JSON nhỏ đi 4–5 lần, không đo được chi phí; `openapi.json` (3 MB) nén mỗi request
  (9–11 ms), chấp nhận được nhờ `Cache-Control: max-age=300`.
- **Cấu hình bản release** (20/11/2026): `strip` + `lto = "thin"` + `codegen-units = 1`: binary 377 → 198 MB, nhanh hơn cấu
  hình mặc định 1–16%.
- **sccache** cho bước build test của CI (21/11/2026): nhanh hơn 37% khi cache ấm; chậm hơn ở clippy nên không dùng ở đó.

## Tìm toàn văn trong danh sách (`search::TextSearch`) — 09/12/2026

Câu hỏi: ô tìm `q` của danh sách module (người dùng, nút tổ chức, nhóm) chuyển từ `LIKE '%…%'` quét bảng sang chỉ mục
"chứa" của kernel trên cột `search_text` (dạng `search::word_key`: bỏ dấu, tách từ) có nhanh hơn trên bảng lớn không, và
chia trang theo tầng khớp có làm chậm chữ phổ biến không.

Bài đo `crates/kernel/tests/integration/text_search.rs::do_tim_toan_van_50k` (`cargo test --release -p autoxide-kernel
--test integration do_tim_toan_van_50k -- --ignored --nocapture`, thêm `TEST_DATABASE_URL` cho Postgres): 50 000 dòng
một khách dạng `userN@example.com Họ Đệm Tên` (12 họ × 12 tên), một dòng hiếm `xylanh`, sau `ANALYZE` (Postgres `VACUUM
ANALYZE`), trang 20 mới trước, khởi động 6 lần, trung vị 5 lần. Bản release, máy cloud 4 vCPU, PostgreSQL 16 cùng máy.
"So sánh" là cùng điều kiện "có từ" bằng `contains_verbatim` + `page` (không xếp tầng): trên SQLite là quét; trên
Postgres điều kiện nằm trên cột có GIN nên chính nó cũng đi chỉ mục.

| Chữ tìm | SQLite `TextSearch` | SQLite so sánh (quét) | Postgres `TextSearch` | Postgres so sánh |
| --- | ---: | ---: | ---: | ---: |
| `xylanh` (1 kết quả) | 1,1 ms | 12,9 ms | 0,36 ms | 0,16 ms |
| `user33333` (không có) | 1,4 ms | 12,5 ms | 1,7 ms | 0,86 ms |
| `zzzqqq` (không khớp gì) | 0,7 ms | 12,2 ms | 0,22 ms | 0,11 ms |
| `nguyen an` (phổ biến, 2 từ) | 1,5 ms | 0,66 ms | 0,75 ms | 1,5 ms |
| `linh` (phổ biến, 1 từ) | 0,51 ms | 0,24 ms | 0,14 ms | 0,14 ms |

Kết luận:

- SQLite: chữ hiếm / không có nhanh hơn ~10 lần (đi bảng FTS5 thay vì quét cả khách); chữ phổ biến chậm hơn chút vì câu
  lấy mẫu chọn đường (~0,5 ms) và tầng xếp hạng, vẫn dưới 2 ms.
- Postgres: để bộ lập kế hoạch tự chọn trên cột khoá từ ngắn. `EXPLAIN ANALYZE` trên 50k dòng: `search_text LIKE '%
  xylanh%'` → `Bitmap Index Scan on kernel_t_words_search_text_text` (0,1 ms); `LIKE '% linh %'` (phổ biến) → `Index Scan
  Backward` theo khoá chính, dừng sau 131 dòng (0,06 ms). Hai cách viết đã bỏ vì làm hỏng ước lượng: dạng `(cột || '')`
  của toàn văn kernel (mất thống kê cột → quét cả bảng rồi sắp, 8–15 ms) và AND thêm điều kiện từng từ vào tầng cụm
  (nhân độ chọn lọc → ước vài dòng, 7 ms).
