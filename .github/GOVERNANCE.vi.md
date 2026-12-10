# Quản trị dự án

[English](GOVERNANCE.md) · **Tiếng Việt**

Autoxide là dự án mã nguồn mở do một nhóm nhỏ người duy trì (maintainer) điều hành. Tài liệu này nói ai quyết định, quyết
định thế nào, và bạn thay đổi dự án bằng cách nào.

## Vai trò

- **Người dùng** dùng Autoxide và báo vấn đề. Không cần xin quyền.
- **Người đóng góp** gửi pull request, tài liệu, review hay ý tưởng module. Xem [`CONTRIBUTING.vi.md`](CONTRIBUTING.vi.md).
- **Người duy trì** review và merge, ra bản phát hành, chạy quy trình bảo mật và giữ dự án đi đúng lộ trình. Họ được liệt
  kê ở [`.github/CODEOWNERS`](CODEOWNERS). Chủ dự án (người duy trì đầu tiên) có tiếng nói cuối cùng về hướng đi và
  về các mục ghi "chủ dự án quyết".

Người đóng góp thành người duy trì sau một thời gian dài có thay đổi và review tốt, khi một người duy trì đang có đề cử và
không người duy trì nào phản đối trong bảy ngày. Người duy trì không hoạt động sáu tháng chuyển sang "danh dự" (emeritus)
và quay lại được khi xin. Danh sách người duy trì là file CODEOWNERS; người duy trì được nhận diện bằng
login GitHub, và login đó cũng là thứ miễn kiểm DCO cho pull request của họ.

## Quyết định được đưa ra thế nào

1. **Thay đổi hằng ngày** (sửa lỗi, tính năng nhỏ trong lộ trình hiện tại, tài liệu) cần một người duy trì duyệt và CI
   xanh. Tác giả không tự duyệt thay đổi của mình.
2. **Thay đổi hạng hợp đồng ổn định** (API công khai của kernel, testkit, `api` của module, hợp đồng REST/MCP, cài đặt,
   migration) hay mã bảo mật, tiền, thuế cần review độc lập của người thứ hai và theo
   [`docs/COMPATIBILITY.vi.md`](../docs/COMPATIBILITY.vi.md).
3. **Thay đổi lớn** (khả năng mới của core, đổi quy ước, đổi thư viện, thứ đắt để hoàn tác) đi qua quy trình RFC dưới đây
   trước khi viết code.
4. Quyết định theo **đồng thuận ngầm** (lazy consensus): đề xuất được thông qua khi không người duy trì nào phản đối trong
   thời hạn review (bảy ngày cho RFC). Nếu người duy trì bất đồng và không dàn xếp được, chủ dự án quyết và ghi lý do.
5. Quyết định lâu dài đang áp dụng ghi ở [`docs/DECISIONS.md`](../docs/DECISIONS.md), theo chủ đề. Đổi thì sửa thẳng mục đó
   trong một pull request có review; không bao giờ đảo ngầm.

## Đề xuất một thay đổi: quy trình RFC

RFC (request for comments) là một tài liệu thiết kế ngắn, được thảo luận trước khi xây.

1. Bàn ý tưởng trước trong một issue hay GitHub Discussion, để khỏi viết RFC cho thứ đã có kế hoạch.
2. Mở issue tiêu đề `rfc: <tên ngắn>`, viết bằng tiếng Anh, gồm: vấn đề, đề xuất, các cách khác đã cân nhắc, cách chạy
   trên cả SQLite và PostgreSQL, và điều nó làm vỡ với người đang dùng.
3. Người duy trì và cộng đồng bình luận trên issue. Tác giả cập nhật văn bản. Sau bảy ngày không còn phản đối chưa giải
   quyết, một người duy trì gắn nhãn `accepted`, hoặc đóng với lý do (`rejected`).
4. RFC đã chấp nhận được cài đặt ở các pull request sau, có liên kết tới issue RFC. RFC đổi một luật lâu dài thì cập nhật cả
   [`docs/DECISIONS.md`](../docs/DECISIONS.md).

Cần RFC cho: năng lực mới của core hay đổi hợp đồng công khai (kernel, testkit, `api` của module, REST/MCP, cấu hình);
đổi quy ước hay thay thư viện; thay đổi khó hoàn tác (mô hình dữ liệu, migration, định dạng truyền); hay đổi cách module
cắm vào. Sửa lỗi, tài liệu và module nằm trong hợp đồng hiện tại thì không cần. Không chắc thì mở issue hỏi.

## Nhãn issue và pull request

| Nhãn                        | Nghĩa                                                                        |
| --------------------------- | ---------------------------------------------------------------------------- |
| `good first issue`          | Nhỏ, mô tả rõ, có người duy trì giúp; đóng góp đầu tiên tốt                 |
| `help wanted`               | Chúng tôi muốn có đóng góp; mọi cỡ, không nhất thiết dễ                      |
| `bug`                       | Thứ gì đó không chạy như tài liệu                                            |
| `enhancement`               | Tính năng hay cải tiến mới                                                   |
| `documentation`             | Chỉ tài liệu                                                                 |
| `question`                  | Câu hỏi cách dùng (ưu tiên GitHub Discussions)                               |
| `needs-reproduction`        | Chưa tái hiện được; người báo được hỏi các bước                              |
| `needs-rfc`                 | Quá lớn cho một pull request; viết RFC trước                                 |
| `breaking-change`           | Đổi hạng hợp đồng ổn định; cần đường deprecated                              |
| `security`                  | Xử lý riêng trước; xem [`SECURITY.vi.md`](SECURITY.vi.md)                    |
| `module`, `module:<name>`   | Liên quan một module (và module nào)                                         |
| `db:sqlite`, `db:postgres`  | Chỉ tái hiện trên một database                                               |
| `wontfix`, `duplicate`      | Đóng kèm lý do                                                               |

Người duy trì hay chủ dự án tạo các nhãn này một lần trong cài đặt repo (file trong repo không tạo được nhãn).

## Quy tắc ứng xử và xung đột

Mọi người theo [quy tắc ứng xử](CODE_OF_CONDUCT.vi.md). Báo cáo về ứng xử gửi tới liên hệ trong tài liệu đó, không gửi vào
issue công khai. Bất đồng về hướng kỹ thuật theo các luật quyết định ở trên.

## Sửa tài liệu này

Sửa tài liệu này là một pull request cần chủ dự án duyệt. Các file quyết định ai được miễn kiểm hay cách phát hành (`.github/`,
`scripts/`) được liệt kê trong `.github/CODEOWNERS`; cài đặt repo phải bật **code owner review** cho `main` thì điều đó mới có hiệu
lực (việc của chủ dự án, xem `docs/OPENSSF.vi.md`).
