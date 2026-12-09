# Module: cái gì chạy, và chọn thế nào

[English](MODULES.md)

Binary của Autoxide chứa core và các module nền: tài khoản và đăng nhập, cây tổ chức, file, mail, thông
báo, webhook, audit, lệnh ghi idempotent và đơn vị hành chính Việt Nam. Binary không có module nghiệp vụ
nào: module của sản phẩm của bạn (đơn hàng, đặt lịch, bài viết…) do bạn viết, ở repo riêng
([viết module](guides/writing-a-module.vi.md)). Một bản cài chỉ chạy những module nó cần. Một biến cấu
hình chọn chúng: `AUTOXIDE_MODULES`.

## Ba hạng

- **core** — máy chủ không chạy được nếu thiếu (đăng nhập, lệnh ghi idempotent, và những thứ
  chúng cần). Luôn bật; không tắt được.
- **official** (chính thức) — bật sẵn. API không đổi kiểu phá vỡ trong cùng một dòng phiên bản:
  thay đổi làm hỏng client thì làm endpoint mới, endpoint cũ khai deprecated kèm ngày gỡ. Bản mới
  luôn đọc được dữ liệu của bản cũ (migration tự chạy). Lỗi bảo mật được vá cho mọi dòng phiên bản
  còn hỗ trợ dài hạn.
- **experimental** (thử nghiệm) — tắt sẵn; bật bằng cách nêu tên. Chạy được và được test trên
  SQLite lẫn PostgreSQL như phần còn lại, nhưng API **có thể đổi giữa các bản, kể cả kiểu phá
  vỡ**; mỗi lần đổi được ghi trong changelog. Hệ thống không bao giờ tự xoá dữ liệu của nó, nhưng
  chuyển dữ liệu sang bản mới có thể cần một bước làm tay, ghi trong ghi chú nâng cấp. Module thử
  nghiệm có thể bị gỡ nếu không ai dùng, hoặc lên chính thức. Hiện không module nào đi kèm core ở hạng
  thử nghiệm; hạng này dành cho module của bạn.

Một module thuộc trọn một hạng; không chia hạng bên trong một module. Module chính thức không bao
giờ phụ thuộc module thử nghiệm.

**Điều kiện lên chính thức:** không còn mục dở trong lộ trình; đã có người dùng thật; API không
phải đổi qua vài bản liên tiếp; riêng bộ nối tới nhà cung cấp bên ngoài: đã chạy thử với tài khoản
thật.

## Các module

Cột `Cần có` liệt kê những module mà thiếu thì module không khởi động được; chúng được bật kèm.
Một module còn *dùng* module khác khi module đó đang bật (vd `organizations` kiểm địa chỉ của đơn vị
qua `address`), và chỉ làm được ít hơn khi module đó tắt.

<!-- modules:begin -->
| Module | Hạng | Cần có | Làm gì |
| --- | --- | --- | --- |
| `mail` | core | — | Gửi mail cho mọi module, có hàng đợi và retry, qua SMTP hoặc ghi ra file khi phát triển. |
| `auth` | core | `mail` | Tài khoản, đăng nhập bằng mật khẩu, passkey và TOTP, access và refresh token, API key, role và permission. |
| `idempotency` | core | — | Lưu kết quả theo `Idempotency-Key`, để lệnh ghi gọi lại chỉ chạy một lần. |
| `files` | official | — | Lưu file cho mọi module, trên đĩa hoặc kho tương thích S3. |
| `address` | official | — | Đơn vị hành chính Việt Nam (tỉnh và xã sau sáp nhập 2025) và kiểm địa chỉ, dùng chung cho mọi khách. |
| `organizations` | official | — | Cây tổ chức trong mỗi khách (trụ sở, vùng, cửa hàng, người bán…), loại đơn vị, vòng đời và cài đặt. |
| `audit` | official | — | Audit log chỉ ghi thêm: ai đổi gì, trên bản ghi nào, khi nào, trước và sau. |
| `webhooks` | official | — | Webhook có chữ ký (Standard Webhooks) gửi event của module tới hệ thống khác, có retry và lịch sử gửi. |
| `notifications` | official | — | Thông báo bảo mật và giao dịch tới người dùng qua email, SMS, Zalo ZNS, web push, push di động và hộp thư trong ứng dụng, có mẫu và tuỳ chọn nhận. |
<!-- modules:end -->

`GET /api/v1/kernel/modules` liệt kê các module đang chạy trên một máy chủ, kèm `stability` của
từng cái. Trong tài liệu OpenAPI, mọi operation của module thử nghiệm mang
`"x-stability": "experimental"` (operation không có dấu này thuộc module chính thức), và
`docs/mcp-tools.json` có `stability` cho từng tool; cả hai cũng ghi điều đó trong phần mô tả.

## Chọn: `AUTOXIDE_MODULES`

Danh sách cách nhau bằng dấu phẩy. Mỗi mục thêm vào tập; module core luôn có trong tập.

| Mục        | Nghĩa                                                       |
| ---------- | ----------------------------------------------------------- |
| `core`     | Chỉ module core.                                            |
| `official` | Mọi module core và chính thức. **Mặc định.**                |
| `all`      | Mọi module, kể cả thử nghiệm.                               |
| `tên`      | Module đó, cùng những module nó cần.                        |
| `-tên`     | Bỏ module đó khỏi tập mà các mục khác đã chọn.              |

Ví dụ:

```sh
# Mặc định, viết rõ ra.
AUTOXIDE_MODULES=official

# Máy chủ nhỏ nhất: đăng nhập, lệnh ghi idempotent, mail, thêm kho file.
AUTOXIDE_MODULES=core,files

# Mọi module chính thức trừ webhook và thông báo.
AUTOXIDE_MODULES=official,-webhooks,-notifications

# Module chính thức cộng một module thử nghiệm của binary của bạn.
AUTOXIDE_MODULES=official,bookmarks
```

Viết sai thì mọi lệnh báo ngay lúc khởi động, kèm cách viết đúng:

- tên không phải module: liệt kê các tên hợp lệ;
- `-tên` với một module mà module đang bật cần: nêu các module phải bỏ cùng (hoặc xoá `-tên`);
- `-auth` hay module core khác: bị từ chối.

`autoxide doctor` in module nào đang chạy và module nào tắt (dòng đầu của log `autoxide serve`
cũng nói vậy), và `autoxide config` cho thấy giá trị đang dùng.
`autoxide modules` liệt kê mọi module của chương trình — kể cả module mà binary của bạn thêm —
kèm hạng, đang bật hay tắt, phụ thuộc và, với module đang tắt, database còn dữ liệu của nó không;
`autoxide modules --json` in đúng những thứ đó cho chương trình và agent.

Cấu hình của module đang tắt không được đọc: dòng `AUTOXIDE_WEBHOOKS_…` còn sót trong `.env` bị
bỏ qua. Task trong `AUTOXIDE_STARTUP_TASKS` mà module của nó đang tắt thì được bỏ qua kèm một cảnh
báo trong log; tên task không tồn tại ở một module đang bật vẫn là lỗi.

## "Tắt" nghĩa là gì

Module đang tắt:

- không phục vụ route nào: đường dẫn của nó trả `404`;
- không có trong tài liệu OpenAPI phục vụ ở `/api/v1/openapi.json`, trong `/llms.txt` và trong
  `GET /api/v1/kernel/modules`;
- không có tool, resource hay prompt MCP;
- không chạy job, không chạy lịch định kỳ, không nhận event;
- không có migration nào được áp dụng: trên database mới, bảng của nó không bao giờ được tạo.

File `docs/openapi.json` và `docs/mcp-tools.json` trong repo, và SDK sinh từ chúng, luôn mô tả
**mọi** module. `autoxide openapi` và `autoxide mcp-manifest` in hợp đồng đầy đủ đó bất kể
`AUTOXIDE_MODULES` đang là gì. Client hỏi một máy chủ đang chạy module nào qua
`GET /api/v1/kernel/modules`.

### Dữ liệu của module đang tắt

Tắt một module **không bao giờ xoá gì**. Database đã có bảng của nó thì bảng còn đó, `autoxide migrate up`
vẫn áp migration mới của module cho các bảng đó, và bật lại module là dùng tiếp từ đó.

Trong lúc tắt, module vẫn tham gia dữ liệu cá nhân và vòng đời khách ("chế độ nghỉ") — không route,
không tool MCP, không job nào ngoài việc dọn theo thời hạn lưu, không nhận event khác, nhưng:

- bản xuất dữ liệu của một người (`GET /api/v1/auth/me/export`, yêu cầu truy cập của chủ thể) có phần
  của nó, và xoá tài khoản thì xoá / ẩn danh dữ liệu của người đó trong nó, như khi bật;
- xoá hẳn một khách thì xoá dòng của khách đó trong bảng của nó (trừ bảng luật buộc giữ), bản xuất dữ
  liệu của khách có các dòng đó, và dời / tách / gộp khách mang chúng theo (migration của chính module
  được áp cho bảng của nó ở cả hai database trước, và chỉ ở nơi nó đã có bảng);
- `files` tắt vẫn đọc cấu hình của nó và mở kho, nên xoá tài khoản xoá cả nội dung file; không mở được kho
  thì việc xoá được thử lại (không báo xong khi nội dung còn nằm lại);
- xoá hẳn một khách thì trước hết xoá thứ module giữ ngoài database và kho của khách (module khai việc này bằng
  `BeforeTenantErased`); không làm được thì việc xoá dừng trước khi xoá gì và khách vẫn ở trạng thái tạm khoá,
  để chạy lại sau;
- module có thể giữ việc dọn theo thời hạn lưu chạy cả khi tắt, theo lịch thường lệ và chỉ ở database có bảng của
  nó: `notifications` xoá địa chỉ người nhận và hộp thư quá hạn giữ, `mail` sổ thư bị dội, `webhooks` lịch sử gửi.
  Việc cần logic nghiệp vụ của module thì không chạy khi tắt.

Đây là nghĩa vụ của pháp luật bảo vệ dữ liệu cá nhân (Việt Nam: Luật 91/2025/QH15, Nghị định
356/2025/NĐ-CP), nên không phụ thuộc bạn còn dùng module hay không. Những việc vẫn chưa làm khi tắt:

- dọn dữ liệu của nó theo thời hạn lưu không chạy, trừ module giữ việc đó chạy (ở trên);
- khách tạo trong lúc đó không có dữ liệu khởi đầu của module;
- event module khác phát trong lúc đó không được giao bù về sau.

Để dữ liệu đó không mất vì sơ ý:

- Không bao giờ lặng lẽ tắt một module đang có dữ liệu. Khi database còn dòng của một module không
  được chọn, `autoxide serve` **từ chối khởi động** và `autoxide doctor` báo `modules_turned_off` là
  lỗi — kèm đúng dòng `AUTOXIDE_MODULES=…` để bật lại, và dòng để tắt có chủ ý. Chuyện này xảy ra,
  ví dụ, sau khi nâng cấp lên bản đổi module đó sang thử nghiệm. Tự viết `official` hay `core` không
  tính là tắt: nêu tên module kèm dấu trừ (`AUTOXIDE_MODULES=official,-webhooks`). Khi đó máy chủ khởi
  động, module tắt ở chế độ nghỉ (ở trên), log khởi động và `doctor` chỉ nhắc tới nó.
  Nếu `autoxide serve` không xem được (lỗi database, hay không kết nối được database của một
  placement) thì cũng không khởi động: nêu dấu trừ cho mọi module không chọn để khởi động mà không
  cần xem.
- `autoxide copy`, `autoxide backup` (và backup theo lịch) và `autoxide restore` mang theo bảng của module
  tắt ở mọi database nguồn có bảng đó, nên dữ liệu của nó không bị bỏ sót; restore áp migration của các module
  đó vào database mới trước.

Việc kiểm dữ liệu như vậy xem database chính và database của từng placement.

Muốn xoá hẳn dữ liệu của một module, chạy `autoxide migrate down <module> --steps 1000` — chạy được khi
module đang tắt (lệnh này xoá bảng của nó — backup trước). `autoxide migrate up` giữ bảng của module đang
tắt theo kịp bản mới ở nơi đã có bảng, và không bao giờ tạo bảng ở nơi khác. `migrate down` không có `--all`:
nó chỉ chạy trên database chính, nên bảng của module ở database của placement còn lại (và `migrate up --all` vẫn
cập nhật chúng) cho tới khi bạn chạy nó trên database đó.

## Nâng cấp từ bản còn module nghiệp vụ

Các bản tới tháng 12/2026 còn kèm module nghiệp vụ (catalog, orders, content, media, plans, compliance và
khoảng hai mươi module khác). Chúng đã được gỡ khỏi repo; trạng thái cuối của code còn trong lịch sử Git và ở
nhánh `claude/archive-modules-2026-12-09`.

1. Trước khi cập nhật, xem `GET /api/v1/kernel/modules` (hay `autoxide modules`): module nào đang chạy trên máy
   chủ của bạn mà không có trong bảng ở trên thì binary mới không còn chứa nó.
2. Binary mới không phục vụ route, tool MCP hay job nào của nó và không áp migration nào của nó. Binary không
   xoá bảng của nó. Trước khi cập nhật, backup database **bằng bản bạn đang chạy** (`autoxide backup` của bản đó)
   hay bằng công cụ của chính database: `autoxide backup` của binary mới, và bản backup `autoxide upgrade` làm
   trước khi nâng, chỉ chép bảng của module có trong binary. Giữ bản backup đó đủ lâu theo luật buộc giữ dữ liệu.
3. Muốn dùng tiếp module như vậy, ở lại bản bạn đang chạy, hoặc dựng nó thành module của chính bạn từ code đã
   lưu, ở repo riêng ([viết module](guides/writing-a-module.vi.md)).

Lựa chọn module đổi lại được bất cứ lúc nào; tắt một module không bao giờ xoá gì.

## Cho người viết module

Module khai hạng và thứ nó cần trong phần cài `Module`; cả ba đều có mặc định, nên module không
khai gì là chính thức, tắt được và không phụ thuộc ai:

```rust
fn stability(&self) -> Stability { Stability::Experimental }
fn essential(&self) -> bool { false }
fn depends_on(&self) -> Vec<&'static str> { vec!["mail", "files"] }
```

Ghi vào `depends_on` mọi module mà bạn lấy hợp đồng của nó bằng `context.require::<…>()?` trong
`start`. Hợp đồng lấy bằng `.ok()` là tuỳ chọn và không ghi vào đó. Một bài test trong binary khởi
động từng module chỉ với những module nó khai, nên thiếu một tên thì gate đỏ chứ không phải bản
cài của ai đó hỏng. Phần còn lại của hợp đồng xem [MODULE_GUIDE.vi.md](MODULE_GUIDE.vi.md).
