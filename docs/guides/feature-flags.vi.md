# Feature flag: mở dần một tính năng mới

Feature flag bật một tính năng mới cho vài khách, hay cho một phần người dùng, trước khi mọi người cùng có. Khi
tính năng đã ổn, flag được gỡ và tính năng ở lại (hay tính năng bị bỏ cùng flag). Flag là **thử nghiệm**, vốn tạm
thời. Thứ khách **đã mua** là tính năng của gói ([gói](plans.vi.md)): flag không bao giờ mở được thứ gói không cho,
và gói không bao giờ đọc flag.

Tiếng Anh: [`feature-flags.md`](feature-flags.md).

## Flag được quyết thế nào

Mỗi flag do một module khai, có key (`<module>.<tên>`, vd `notes.stats`), mô tả và giá trị mặc định. Với một người
dùng, luật đầu tiên áp dụng được sẽ quyết:

1. **Ghi đè của khách.** Quản trị của khách đã bật (hay tắt) flag cho mọi người dùng của khách mình.
2. **Phần trăm rollout.** Nhân sự nền tảng đặt một tỉ lệ người dùng, từ 0 đến 100. Một phép băm ổn định của key
   flag và id người dùng xếp mỗi người vào một trong 100 nhóm: cùng người luôn cùng kết quả, và tăng phần trăm không
   bao giờ tắt flag của ai đang được bật. Lần hỏi cho một khách không có người dùng (job chạy nền) dùng id khách thay
   thế, nên tỉ lệ là tỉ lệ khách.
3. **Mặc định toàn hệ thống** do nhân sự nền tảng đặt, nếu không có thì **mặc định đã khai**.

Thay đổi có hiệu lực ngay trên máy chủ thực hiện nó, trên máy chủ khác trong `AUTOXIDE_TENANCY_CACHE_SECONDS`. Mỗi
thay đổi ghi một event (`kernel.feature_flag_changed`, `kernel.tenant_feature_flag_changed`) mà nhật ký audit giữ.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Ẩn hay hiện một tính năng trong app

Mọi người dùng đã đăng nhập đọc được flag của chính mình. Ẩn thứ đang tắt; máy chủ vẫn kiểm lại flag ở mỗi lần gọi,
nên ẩn chỉ là việc của giao diện.

<!-- example: my-flags -->
```bash
curl -sS "$API/api/v1/me/feature-flags" -H "Authorization: Bearer $TOKEN"
```

Mỗi mục có dạng `{"key": "notes.stats", "enabled": true}`; danh sách chia trang như mọi danh sách (`limit`,
`cursor`).

## Xem flag của khách mình

`kernel.flags.read` liệt kê mọi flag đã khai kèm mô tả, mặc định đã khai, trạng thái toàn hệ thống (`enabled`,
`rollout_percent`) và ghi đè của khách bạn (`tenant_override`, `null` khi không có):

<!-- example: list-flags -->
```bash
curl -sS "$API/api/v1/kernel/flags" -H "Authorization: Bearer $TOKEN"
```

## Bật hay tắt một flag cho khách mình

Có `kernel.flags.manage` ở nút gốc của khách, bật (hay tắt) một flag cho mọi người dùng của khách mình. Quyền chỉ
giữ ở một nhánh, hay dưới rào của nhánh, bị 403 `org_out_of_scope`: ghi đè đổi cả khách. Ghi đè thắng rollout toàn
hệ thống; xoá nó để theo rollout trở lại:

```bash
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats/tenant" \
  -H "Authorization: Bearer $TOKEN" --json '{"enabled":true}'
curl -sS -X DELETE "$API/api/v1/kernel/flags/notes.stats/tenant" -H "Authorization: Bearer $TOKEN"
```

Ghi đè chỉ đổi khách của chính bạn. Flag không module nào đang cài khai trả `404` `feature_flag_not_found`.

## Mở dần cho một phần người dùng (nhân sự nền tảng)

Tài khoản của khách nền tảng có `kernel.flags.rollout` đặt trạng thái toàn hệ thống. Bắt đầu nhỏ, rồi tăng phần
trăm; đặt `enabled` để đổi mặc định cho mọi người. Cả hai trường thay giá trị đang lưu, `null` thì xoá:

```bash
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats" \
  -H "Authorization: Bearer $TOKEN" --json '{"rollout_percent":10}'
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats" \
  -H "Authorization: Bearer $TOKEN" --json '{"enabled":true,"rollout_percent":null}'
```

Quản trị của khách khác nhận `403` `tenant_platform_only`, kể cả khi có permission.

Các thao tác trên cũng là tool MCP: `kernel.list_feature_flags`, `kernel.set_tenant_feature_flag`,
`kernel.remove_tenant_feature_flag`, `kernel.set_feature_flag_rollout` và `kernel.list_my_feature_flags`.

## Khai và kiểm flag trong module (cho người phát triển)

Khai flag trong manifest, lấy handle trong `start`, rồi hỏi ở service. Module mẫu `notes` làm đúng như vậy cho
endpoint thử nghiệm `GET /api/v1/notes/{id}/stats` (`modules/notes/src/service.rs`):

```rust
use autoxide_kernel::unstable::flags::{FeatureFlags, Flag};

pub(crate) const NOTE_STATS: Flag = Flag::new(
    "notes.stats",
    "Experimental: word and character counts of a note at `GET /api/v1/notes/{id}/stats`.",
);

// In `manifest`:  .flags([NOTE_STATS])
// In `start`:     let flags: FeatureFlags = context.kernel()?;

// In the service: on for this caller, or 404 `feature_flag_off` as if the endpoint did not exist.
flags.require(&NOTE_STATS, principal).await?;
// Or branch on it:
if flags.enabled(&NOTE_STATS, principal).await? { /* new behaviour */ }
```

- `Flag::new` tắt tới khi được bật; `.on_by_default()` bật tới khi bị tắt (khi gỡ dần một tính năng).
- Truyền `&Principal` để mở dần theo người dùng, hay `&TenantContext` (job, bên nhận event) để mở dần theo khách.
- Hỏi một flag không module nào khai là lỗi, nên gõ sai làm test đỏ thay vì âm thầm trả "tắt". Key không có dạng
  `<module>.<tên>` của module khai nó, hay khai hai lần, làm máy chủ dừng lúc khởi động.
- Câu trả lời lấy từ cache trong bộ nhớ: kiểm flag ở đường nóng không tốn query khi cache đã có.
- Gỡ flag khi thử nghiệm xong: xoá khai báo và các chỗ kiểm. Trạng thái đã lưu của flag không còn module nào khai thì
  bị bỏ qua.
