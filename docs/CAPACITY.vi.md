# Sức chứa và chạy nhiều máy chủ

[English](CAPACITY.md) · **Tiếng Việt**

Một máy chủ Autoxide chịu được bao nhiêu, khi nào chuyển từ SQLite sang PostgreSQL, một máy chủ chứa bao nhiêu khách,
và dự án test gì khi nhiều máy chủ dùng chung một database. Số liệu lấy từ các lần đo ở
[`docs/BENCHMARKS.vi.md`](BENCHMARKS.vi.md): bản build release trên máy 4 nhân dùng chung, database cùng máy, PostgreSQL 16
chưa tinh chỉnh. Hãy coi đó là cỡ độ lớn để lên kế hoạch, không phải lời hứa: phần cứng, dữ liệu và lượng truy cập của
bạn mới quyết định. Tự đo bằng `scripts/loadtest.sh` trước khi chạy thật.

## Một máy chủ

| Việc (4 nhân, 64 kết nối)                     | SQLite            | PostgreSQL        |
| -------------------------------------------- | ----------------- | ----------------- |
| Đọc bằng access token (`GET /auth/me`)       | ~4.500 request/s  | ~4.000 request/s  |
| Một trang 50 dòng (`GET /auth/users`)        | ~1.750 request/s  | ~3.000 request/s  |
| Một lệnh ghi kèm event, cùng một dòng         | ~1.500 request/s  | ~1.000 request/s  |
| Ghi dòng mới (`POST /files`, 4 KiB)          | ~860 request/s    | ~1.400 request/s  |
| Đăng nhập (Argon2id, chậm có chủ ý)          | ~150 request/s    | ~150 request/s    |

- Đo ngày 02/12/2026 (binary chính thức, có jemalloc). Thời gian CPU của chính máy chủ cho mỗi request khoảng
  0,5–0,8 ms với một lần đọc đã đăng nhập và 1–1,5 ms với một lệnh ghi; `scripts/loadtest.sh` in số này cho máy của bạn.
- Lúc rảnh máy chủ dùng khoảng 170 MB bộ nhớ thường trú, một nửa là chính chương trình.
- Quá ngưỡng thì máy chủ xếp hàng: thời gian chờ tăng theo số kết nối, request không hỏng (đã thử tới 1.024 kết nối
  cùng lúc, không lỗi).
- Đăng nhập chậm có chủ ý (hash mật khẩu để chống dò). Máy và AI agent nên dùng API key thay vì đăng nhập lại.

## SQLite hay PostgreSQL

**SQLite** là một file cạnh máy chủ: không phải chạy thêm gì, backup bằng một lệnh. SQLite cho phép **một tiến trình
máy chủ** và **một bên ghi tại một thời điểm** (lệnh ghi xếp hàng; lệnh đọc chạy song song). Hợp với:

- một máy, tối đa vài trăm lệnh ghi mỗi giây, database tới vài chục GB;
- dùng thử Autoxide, một cửa hàng hay một website, bản cài không có đội vận hành.

**Chuyển sang PostgreSQL** ([cách làm](DEPLOY.vi.md#chuyển-từ-sqlite-sang-postgresql)) khi có một trong các điều sau:

- cần **nhiều hơn một máy chủ**: cập nhật không gián đoạn, có máy thứ hai khi máy đầu hỏng, mở rộng API và việc nền
  riêng;
- lệnh ghi thường xuyên trên vài trăm mỗi giây, hay nhiều người ghi cùng lúc phải chờ nhau;
- cần khôi phục về một thời điểm (point-in-time recovery) hay read replica (`DATABASE_READ_URL`);
- database lớn tới mức chép toàn bộ để backup không còn thoải mái (vài chục GB).

## Số khách mỗi máy chủ

Ở chế độ `multi`, một tiến trình phục vụ nhiều khách. Đã đo: 100 khách trên database chung cộng 10 khách có database
SQLite riêng, trên một máy chủ — khách có database riêng chạy nhanh ngang khách ở database chung, không lỗi. Thứ giới
hạn số khách là **lượng truy cập và dữ liệu** của họ, không phải số lượng:

- **Database chung** (mặc định): chứa được hàng nghìn khách nhỏ; mọi truy vấn lọc theo khách và có index theo khách.
- **Database riêng** (placement) cho khách lớn, khách phải tách biệt, hay để chia tải ra nhiều máy chủ database
  ([dời khách](DEPLOY.vi.md#dời-khách-hàng-sang-database-khác)). Một máy chủ mở cùng lúc tối đa
  `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` (mặc định 32) database như vậy; mỗi cái đang mở giữ
  `AUTOXIDE_TENANCY_WRITE_CONNECTIONS` + `AUTOXIDE_TENANCY_READ_CONNECTIONS` kết nối (mặc định 2 + 4).
- Nhiều placement thì cho mỗi nhóm một nhóm tiến trình worker riêng bằng `AUTOXIDE_WORKER_PLACEMENTS`.

## Cấu hình đề xuất

| Cỡ     | Máy chủ                                                     | Database                                  | File, mail               |
| ------ | ----------------------------------------------------------- | ----------------------------------------- | ------------------------ |
| Nhỏ    | 1 máy chủ, 1–2 vCPU, 1–2 GB RAM                             | SQLite trên SSD của máy                   | đĩa của máy, SMTP        |
| Vừa    | 2 máy chủ (`AUTOXIDE_PROCESS_ROLE=all`) sau proxy, mỗi máy 2–4 vCPU | PostgreSQL 2–4 vCPU, dịch vụ quản lý hay có backup | S3, SMTP          |
| Lớn    | N máy chủ `api` + ít nhất 2 máy `worker`, mỗi máy 4+ vCPU    | PostgreSQL có connection pooler, read replica | S3, SMTP             |

Kết nối: mỗi máy chủ mở tối đa `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` + `AUTOXIDE_DATABASE_READ_CONNECTIONS` (mặc định
10 + 10) tới database chính. Giữ tổng của mọi máy chủ dưới `max_connections` của PostgreSQL (mặc định 100) trừ phần
dành cho backup và người quản trị, hoặc đặt PgBouncer (chế độ session) phía trước. Nhiều máy chủ thì đặt cùng một
`AUTOXIDE_AUTH_TOKEN_SECRET` ở mọi máy và, để rate limit theo API key tính chung, đặt
`AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` ([chi tiết](DEPLOY.vi.md#chạy-nhiều-máy-chủ)).

## Đã test gì với nhiều máy chủ

Mọi pull request chạy, trên SQLite và PostgreSQL, một bài test có **ba máy chủ** — mỗi cái một pool kết nối, một bộ
module, một worker chạy job và một bộ phát event riêng, như ba tiến trình — cùng khởi động trên database trống rồi làm
việc song song ([`crates/kernel/tests/integration/multi_server.rs`](../crates/kernel/tests/integration/multi_server.rs)):

- **Migration** chạy một lần: các máy chủ lần lượt giữ khoá migration; tổng số migration chúng đã chạy đúng bằng số
  migration của chương trình, không còn cái nào chờ. Chương trình thật với mọi module cũng vậy
  (`crates/app/src/e2e/startup.rs`: hai `serve` khởi động cùng lúc trên database trống).
- **Job** mỗi cái chạy một lần; job lỗi được thử lại một lần, có thể ở máy chủ khác; job theo lịch chỉ sinh một job mỗi
  chu kỳ dù bao nhiêu máy chủ cùng thấy tới hạn.
- **Event** giao theo từng bên nhận: bên nhận ổn định nhận mỗi event đúng một lần; bên lỗi lần đầu nhận đúng hai lần
  (lần lỗi và một lần thử lại), dù máy chủ nào thử lại; không gì vào dead-letter queue.
- **Mất khoá migration** (proxy hay failover cắt kết nối đang giữ khoá trên PostgreSQL) thì lượt migrate dừng, không để
  máy chủ thứ hai bắt đầu một lượt khác (`migration_lock.rs`).

SQLite qua cùng bài test, nhưng khi chạy thật vẫn chỉ cho một tiến trình máy chủ: khoá file xếp hàng các bên ghi, và hai
máy không dùng chung một file SQLite qua ổ mạng một cách an toàn được.

## Thử hỏng

Mọi pull request còn cố ý làm hỏng, trên SQLite và PostgreSQL, rồi kiểm hệ thống tự hồi phục — không khởi động lại,
không sửa tay — mà không mất hay nhân đôi job hay event đã xong, không để lại dữ liệu dở
([`crates/kernel/tests/integration/faults.rs`](../crates/kernel/tests/integration/faults.rs),
[`crates/app/src/e2e/faults.rs`](../crates/app/src/e2e/faults.rs)):

| Sự cố | Gây ra thế nào | Kiểm gì |
| ----- | -------------- | ------- |
| Mất kết nối giữa transaction | PostgreSQL: `pg_terminate_backend` đúng kết nối đang giữ transaction; SQLite: tiến trình chết trước `COMMIT` | không gì của transaction đó còn lại (không có event thiếu job); request sau nhận kết nối mới; việc sau đó chạy một lần |
| Database khởi động lại hay chuyển máy dự phòng | PostgreSQL: cắt mọi kết nối của máy chủ; SQLite: tiến trình mở lại file | job và event đang chờ lúc đó chạy hết, mỗi cái một lần; máy chủ nhận lệnh ghi lại mà không cần khởi động lại |
| Đầy ổ đĩa | PostgreSQL: **mô phỏng** — trigger do bài test thêm làm lệnh thêm dòng lỗi đúng mã PostgreSQL trả khi đầy đĩa (`53100 disk_full`); đĩa của máy CI không bị làm đầy thật. SQLite: file bị giới hạn (`max_page_count`, lỗi `SQLITE_FULL` thật) | mọi lệnh ghi bị từ chối bằng lỗi (không sập, không treo) và không để lại gì; giải phóng chỗ thì ghi lại được ngay |
| Tiến trình bị giết giữa lúc chạy job hay giao event | máy chủ dừng giữa chừng; hạn giữ việc của nó hết | máy chủ khác làm lại từ đầu; việc **xong đúng một lần**, không gì vào dead-letter queue |
| Tiến trình bị giết giữa lúc migrate | lượt chạy bị huỷ ở nhiều thời điểm | lần chạy sau làm xong; không migration nào chạy hai lần hay bị bỏ (migration lỗi không để lại gì: `migration.rs`) |
| Tiến trình bị giết giữa lúc sao lưu | `autoxide backup` bị huỷ trước khi chạy, và thư mục mà lần cắt ngay trước bước cuối để lại (`backup.json` ghi sau cùng, có kiểm) | thư mục dở không có `backup.json` nên `autoxide restore` từ chối; bản đã xong restore được; lần sao lưu sau vẫn chạy |

Nghĩa là gì với bạn:

- **Ít nhất một lần.** Việc bị cắt giữa chừng được bắt đầu lại, nên một job hay một bên nhận event có thể bắt đầu hai
  lần với cùng một việc; nó xong một lần. Code của module phải chịu được việc nhận lại cùng event hay job
  ([`docs/MODULE_GUIDE.vi.md`](MODULE_GUIDE.vi.md)). Lệnh gọi nhà cung cấp bên ngoài mang idempotency key cũng vì vậy.
- Database đầy đĩa từ chối lệnh ghi; giải phóng chỗ (hay nới ổ) là máy chủ chạy tiếp, không cần khởi động lại. Các
  luật cảnh báo ở `deploy/prometheus` giúp thấy trước.
- Lúc PostgreSQL khởi động lại, request đang dùng kết nối bị cắt có thể hỏng; gọi lại với cùng `Idempotency-Key`. Bài
  test kiểm việc sau đó chạy được, không kiểm từng request bị cắt trả về gì.
