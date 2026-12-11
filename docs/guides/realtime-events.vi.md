# Nhận event theo thời gian thực

English: [`realtime-events.md`](realtime-events.md). Ví dụ dùng `curl` với `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Chúng chạy như test ở mỗi bản dựng, nên khớp với máy chủ của phiên bản này.

`GET /api/v1/kernel/events/stream` giữ một kết nối mở và đẩy event tới bạn ngay khi xảy ra, theo chuẩn [Server-Sent Events](https://html.spec.whatwg.org/multipage/server-sent-events.html): màn hình quản trị làm mới khi một bản ghi đổi, hàng chờ việc khi có mục mới. Chỉ event mà module **khai là stream được** mới được gửi, với cùng permission như đọc bản ghi qua REST — stream không bao giờ đẩy thay đổi thô của bảng. Hệ thống không được bỏ sót gì khi ngừng hoạt động lâu hơn một tuần thì dùng webhook.

Máy chủ phải đặt `AUTOXIDE_EVENTS_STREAM=true`; nếu không, endpoint trả `404 kernel.stream_disabled`.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Event nào stream được

Sổ module ghi `stream_permission` của từng event; event không có trường này không được stream. Module làm một event stream được khi khai nó, bằng `EventInfo::new(…).streamable(<permission>)`. Event đánh dấu `stream_recipient` chỉ dành cho một người và không cần permission (xem [Ai thấy gì](#ai-thấy-gì)): module `notifications` phát `notifications.inbox_received`, `notifications.inbox_updated` và `notifications.inbox_all_read` để ứng dụng hiện ngay thông báo mới hay số chưa đọc. Ngoài các event đó, các module nền đi kèm core không khai event stream được nào: event khác bạn stream là event của module của chính bạn (ví dụ dưới đây dùng `notes.note_created`, một event của module mẫu `notes`).

<!-- example: streamable-events -->
```bash
curl -sS "$API/api/v1/kernel/modules/auth" -H "Authorization: Bearer $TOKEN"
```

## Mở stream

Nêu tên event trong `names`, cách nhau bằng dấu phẩy: `module.event`, hay `module.*` cho mọi event stream được của một module mà bạn được xem. Máy chủ ở đây không bật stream nên trả `404`; với `AUTOXIDE_EVENTS_STREAM=true` nó trả `200` và giữ kết nối mở (`curl -N` in từng event khi tới).

<!-- example: open-stream -->
```bash
curl -sS "$API/api/v1/kernel/events/stream?names=notes.note_created,notes.*" \
  -H "Authorization: Bearer $TOKEN"
# expect: 404
```

Mỗi event là một khung:

```text
id: 0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11
event: notes.note_created
data: {"id":"0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11","name":"notes.note_created","occurred_at":"2026-11-18T09:30:00Z","subject":"notes.note:0193…","actor_kind":"user","payload":{"after":{…}}}
```

Cứ 15 giây có một dòng chú thích `: ping` để proxy giữ kết nối.

## Ai thấy gì

- Chỉ event của khách của bạn.
- Với mỗi event, permission ghi ở `stream_permission`. Nêu đích danh một event bạn không được xem thì nhận `403 permission_denied`; với `module.*` những event đó bị bỏ ra.
- Với permission hẹp hơn cả khách (role ở một nút tổ chức), bạn chỉ nhận event do chính mình gây ra: stream không so nút của bạn với nút của event.
- Qua API key gắn một nút tổ chức, bạn chỉ nhận event về một nút trong nhánh đó (event module khai là về một nút, `EventInfo::about_unit()`); event về cả khách hay không nêu nút bị bỏ ra, dù ai gây ra. Event `stream_recipient` của chính bạn vẫn tới key.
- Event đánh dấu `stream_recipient` (module khai bằng `EventInfo::to_recipient()`) chỉ tới đúng người nhận, trong khách của người đó, không cần permission: bạn nhận tin của mình và không bao giờ nhận tin của người khác, dù bạn hay họ có quyền gì. Event chỉ mang ID và trạng thái, không mang nội dung: nhận `notifications.inbox_received` thì đọc thông báo bằng `GET /api/v1/notifications/me/inbox`. Event này không ghi vào audit log và không bao giờ đi webhook.

## Nối lại không mất event

Event được giao **ít nhất một lần**. Khi mất kết nối, nối lại với header `Last-Event-ID` là `id` cuối cùng bạn nhận — `EventSource` của trình duyệt tự làm việc này — hay với `last_event_id=` trong query khi không đặt được header. Bạn nhận phần đã lỡ, và có thể nhận lại vài event: bỏ qua `id` đã có.

Event được giữ 7 ngày. Khi `id` cuối cũ hơn, hay không phải một event đã xin mà bạn được xem, stream gửi `event: reset` trước: tải lại dữ liệu qua REST rồi nghe tiếp. Khi bạn lỡ hơn 10000 event (1000 khi client tụt lại trong lúc đang nối), stream gửi phần đã đọc tới đó rồi `event: reset`: tải lại cùng cách. Client không đọc gì trong 30 giây (`AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS`) khi có event đang chờ (tối đa 256 mỗi stream) bị ngắt: máy chủ bỏ phần đang chờ, gửi `event: closed` với `data: {"code":"kernel.stream_slow_client",…}` rồi đóng stream; nối lại với `id` cuối của bạn thì không mất gì. Cứ 10 giây (`AUTOXIDE_EVENTS_RECHECK_SECONDS`) máy chủ xét lại thông tin đăng nhập và permission của bạn: token bị thu hồi, tài khoản bị khoá, hay không còn được nhận event nào đã xin thì máy chủ đóng stream mà không gửi phần còn đang chờ (nối lại sẽ nhận 401 hay 403); permission hẹp đi thì máy chủ thôi gửi phần bạn không còn được xem, kể cả event đang chờ cho client chậm. Khi chính máy chủ không xét lại được (database trục trặc), nó giữ permission cũ qua tối đa hai lần xét lại lỗi liền nhau và đóng stream ở lần thứ ba. Máy chủ cũng đóng mỗi stream sau 30 phút và khi tắt; nối lại cùng cách. Nhiều máy chủ sau bộ cân bằng tải vẫn đúng: máy chủ nào cũng đọc event từ database, nên nối lại vào máy nào cũng được.

## Giới hạn

Mỗi máy chủ giữ tối đa `AUTOXIDE_EVENTS_STREAM_MAX_PER_USER` stream mỗi người (mặc định 5) cho các phiên đăng nhập của họ cộng lại, và thêm chừng ấy cho mọi API key của họ cộng lại; `AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT` stream của nhân sự mỗi khách (200) và `AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT` của người dùng cuối (100), đếm riêng để người dùng cuối không bao giờ chiếm chỗ nhân sự cần; và `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS` tổng cộng (1000), trong đó người dùng cuối được dùng tối đa `AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT` (60 %). Vượt thì nhận `429 kernel.stream_too_many`. Mỗi màn hình mở một stream với mọi tên event nó cần, không phải mỗi event một stream. Sau Nginx, response đã có `X-Accel-Buffering: no`; proxy khác không được đệm `text/event-stream`.

## Với SDK

`EventSource` không gửi được header `Authorization`, nên đọc stream bằng `fetch`:

```ts
const baseUrl = "https://api.example.com";
const token = "axk1_…"; // read it from your secret store
let lastId: string | undefined; // keep it across reconnects
const seen = new Set<string>(); // ids already handled
declare function handle(event: unknown): void; // your code

// Call it again when it returns: it resumes after lastId.
export async function listen(): Promise<void> {
  const response = await fetch(`${baseUrl}/api/v1/kernel/events/stream?names=notes.note_created`, {
    headers: { Authorization: `Bearer ${token}`, ...(lastId ? { "Last-Event-ID": lastId } : {}) },
  });
  const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break; // closed by the server: reconnect with lastId
    buffer += value;
    let end;
    while ((end = buffer.indexOf("\n\n")) >= 0) {
      const frame = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      const id = frame.match(/^id: (.*)$/m)?.[1];
      const data = frame.match(/^data: (.*)$/m)?.[1];
      if (frame.includes("event: reset")) { /* reload over REST */ }
      if (id && data && !seen.has(id)) { seen.add(id); lastId = id; handle(JSON.parse(data)); }
    }
  }
}
```
