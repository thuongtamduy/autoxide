# SDK Python của Autoxide

Client có kiểu, không có dependency, cho HTTP API của Autoxide. Kiểu trong `src/autoxide_sdk/schema.py` và các
method có kiểu trong `src/autoxide_sdk/operations.py` sinh từ `docs/openapi.json` bằng `cargo xtask sdk`, nên luôn
khớp máy chủ cùng phiên bản. Chỉ dùng thư viện chuẩn của Python (`urllib`, `json`).

Tiếng Anh: [`README.md`](README.md).

## Lấy SDK

Python 3.11 trở lên. Khi dự án đăng gói, SDK có trên PyPI với tên `autoxide-sdk`:

```sh
pip install autoxide-sdk        # hoặc: uv add autoxide-sdk
```

Ghim đúng phiên bản của máy chủ (`pip install "autoxide-sdk==X.Y.Z"` cho máy chủ X.Y.Z). Phiên bản của bạn chưa có
trên PyPI thì chọn một trong hai:

- chép thư mục `sdk/python/src/autoxide_sdk` vào dự án, hoặc
- cài từ repo ở tag ứng với phiên bản máy chủ:
  `pip install "autoxide-sdk @ git+https://github.com/thuongtamduy/autoxide@vX.Y.Z#subdirectory=sdk/python"`.

Dùng SDK cùng phiên bản với máy chủ.

## Dùng

Mỗi operation của API là một method mang tên `operationId` của nó (cùng tên với tool MCP và tài liệu OpenAPI).
Tham số path là đối số vị trí; tham số query, header và thân request là đối số tên.

```python
import uuid

from autoxide_sdk import AutoxideError, Client

api = Client("https://api.example.com", token="axk1_…", language="vi")

# Tham số, thân request và kết quả có kiểu theo hợp đồng API (`TypedDict`: lúc chạy là dict thường).
unit = api.organizations_get_unit(unit_id)
print(unit["name"], unit["status"])

# Lệnh ghi gửi lại an toàn nhờ idempotency key.
api.organizations_create_unit(
    body={"parent_id": unit_id, "unit_type": "branch", "name": "Hanoi"},
    idempotency_key=str(uuid.uuid4()),
)

# Mọi phần tử của một danh sách, hết trang này sang trang khác.
for summary in api.paginate(api.organizations_list_units, limit=50):
    print(summary["name"])

try:
    api.organizations_delete_unit_group("…")
except AutoxideError as error:
    if error.code == "organizations.group_not_found":
        ...  # Rẽ nhánh theo `code`; hiện `detail`; `errors` liệt kê trường sai; `retry_after` cho 429 / 503.
```

- Câu trả lời `{"data": …}` cho ra `data`; một trang (`data` + `pagination`) giữ nguyên; `204` cho `None`.
- Câu trả lời dạng chữ (CSV, lịch) cho `str`; file cho `bytes`. Thân request `bytes` được gửi nguyên.
- `token` có thể là hàm, để đọc access token mới cho mỗi request.
- Một client dùng chung được giữa các thread. Client chạy đồng bộ; trong `asyncio` thì gọi bằng
  `await asyncio.to_thread(api.organizations_get_unit, unit_id)`.
- `transport=` thay cách gửi request (mặc định `urllib`, `timeout=30` giây): thêm retry hay proxy, hoặc trả lời
  bằng bản giả trong test.

### Header và `ETag`: `request` và `if_match`

`request` gọi bất kỳ operation nào theo method và đường dẫn, trả thêm status và header:

```python
answer = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id})
unit, etag = answer.data, answer.etag  # còn answer.status, answer.headers.get("X-Request-Id")

# Chỉ đổi khi chưa ai đổi từ lúc đọc: `If-Match`. Không thì 412 `precondition_failed`.
api.organizations_update_unit(unit_id, body={"name": "New name"}, if_match=etag)

# Chỉ đọc lại khi có đổi: `If-None-Match` trả `{"not_modified": True}` (status 304).
again = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id}, if_none_match=etag)
```

### Tự làm mới access token: `refresh`

```python
tokens = {"access": "", "refresh": ""}
auth = Client("https://api.example.com")  # đăng nhập, refresh, đăng xuất


def renew() -> None:
    pair = auth.auth_refresh(body={"refresh_token": tokens["refresh"]})
    tokens.update(access=pair["access_token"], refresh=pair["refresh_token"])


api = Client("https://api.example.com", token=lambda: tokens["access"], refresh=renew)
```

Request nhận `401 auth.token_expired` thì client gọi `refresh` rồi gửi lại request một lần với token mới. Các
request lỗi cùng lúc (nhiều thread) chờ **một** lần gọi: refresh token chỉ dùng được một lần, refresh hai lần bằng
nó thì phiên đăng nhập bị kết thúc (`auth.refresh_token_reused`). `refresh` báo lỗi thì các request đang chờ nó báo
đúng lỗi đó (cho người dùng đăng nhập lại). Mã `401` khác không refresh.

- `token` phải là hàm như trên: với chuỗi cố định, client sẽ gửi lại token cũ.
- Gọi `/refresh` qua client không có `refresh` (`auth` ở trên): client chờ chính lần refresh của nó sẽ không bao
  giờ xong.
- Lưu refresh token mới trước khi `refresh` trả về.

Hướng dẫn theo từng việc với ví dụ `curl` và TypeScript (method Python nhận cùng tham số):
[`docs/guides/`](../../docs/guides/).

## Cho người đóng góp

`schema.py` và `operations.py` là file sinh: đổi API, sinh lại `docs/openapi.json`, rồi chạy `cargo xtask sdk`
(ghi cả SDK TypeScript lẫn Python). Gate chạy `cargo xtask sdk --check`; máy có `uv` thì chạy thêm các bước kiểm
của CI, trong `sdk/python`:

```sh
uvx mypy==2.4.1 --strict                          # kiểu của SDK, ví dụ và test (Python 3.11)
PYTHONPATH=src python3 -m unittest discover -s tests   # hành vi của client, chỉ thư viện chuẩn
```

Đóng gói: `pyproject.toml` (build backend `uv_build`, không có dependency lúc chạy). CI dựng wheel và gói mã
nguồn bằng `uv build` để chắc chúng còn dựng được; workflow phát hành đăng cả hai lên PyPI khi bật đăng gói.
