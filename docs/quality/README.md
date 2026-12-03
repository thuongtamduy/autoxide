# Số đo chất lượng (71-G9)

Các file ở đây là hợp đồng giữa code và các workflow đo chất lượng. Số trong đó **chỉ được đổi theo hướng tốt hơn**, trừ khi
chủ dự án hay phiên điều phối chủ ý chấp nhận kém đi (ghi lý do ở PR).

| File | Dùng cho | Workflow |
| ---- | -------- | -------- |
| `invariants.md` | Bất biến tiền, thuế, quyền: cái nào đã có property test, cái nào còn thiếu | `property.yml` (hằng đêm) |
| `mutation.json` | Phạm vi, số shard và ngưỡng mutant sống của mutation testing | `mutants.yml` (thứ Bảy) |
| `load-baseline.json` | Số gốc p95 của các đường nóng, mỗi database một cột | `load.yml` (thứ Hai) |
| `first-module-timing.json` | Số đo "người mới xong module đầu tiên" (người thật và agent, hai số riêng) | `release-metrics.yml` |
| (không có file số; ngưỡng là 100%) | Độ phủ API: mọi endpoint trong `docs/openapi.json` và tool trong `docs/mcp-tools.json` có test gọi thành công | `ci.yml` → `gate.yml`, job `api coverage` (push `main`, tag, chạy tay) |
| `agent-eval.schema.json` | Định dạng file kết quả eval agent (`agent-eval.json`) | `release-metrics.yml` |
| `evals/agent/tasks/*.json` (gốc repo) | Việc mẫu của eval agent thật (G4), mỗi việc một file | `agent-eval.yml` (hằng đêm) |

## Độ phủ API (chặn)

`cargo xtask coverage-api --run --check` chạy mọi test trên SQLite với `TEST_API_COVERAGE`, rồi đỏ nếu còn endpoint hay
tool MCP nào không có test gọi thành công (status dưới 400, tool không `isError`); lỗi in `how to fix:`. Trên CI, shard
SQLite của lần chạy đủ (push `main`, tag, chạy tay) ghi kết quả, job `api coverage` của `gate.yml` gộp rồi chạy
`cargo xtask coverage-api --check` — không tốn thêm lần chạy test. Job chỉ chạy khi biến repo `API_COVERAGE_GATE` = `true`: bật khi số đo đạt 100% (lần đo 03/12/2026 trên SQLite thiếu 21 mục; 14 mục đã có test, còn 7 mục tải lên của `files` / `media` cần đo trên CI có S3, xem ROADMAP G9). Pull request thường chỉ chạy test của crate bị sửa nên
không đo được; endpoint mới không test bị chặn ở lần chạy đủ đầu tiên (PR lô gộp vào `main` thì ngay trước phát hành).
Trên máy: chạy `--run --check` khi thêm endpoint / tool (mất cỡ một lượt `cargo xtask test-all`). Gate nhanh không chạy.

## Đọc số mutation cho đúng

`cargo-mutants` sửa từng chỗ trong code rồi chạy test; **mutant sống** là chỗ sửa mà test không bắt được. Tỉ lệ sống hiện
cao (khoảng 30% số mutant biên dịch được ở nhiều nhóm) nhưng đừng hiểu đó là "70% code không được kiểm":

- Workflow chỉ chạy `--lib` (unit test) trên SQLite. Mutant mà chỉ **test tích hợp** (thư mục `tests/`) hay **đường riêng của
  PostgreSQL** mới bắt được sẽ hiện là sống dù có test thật. Chạy thêm hai thứ đó là việc để sau (ROADMAP, 71-G9).
- Một phần mutant sống là thay đổi không đổi hành vi (so sánh tương đương, thứ tự không quan trọng): cần người xem, không
  phải test nào cũng nên thêm.
- Mutant "quá giờ" được đếm riêng, không tính là sống.
- Ngưỡng là **số mutant sống tối đa** của từng nhóm, chỉ để ngăn tệ đi. Mỗi lần thêm test bắt được mutant, hạ ngưỡng
  xuống số mới đo.
- Một nhóm thiếu shard (runner mất, quá giờ) bị báo đỏ vì thiếu số đo, không phải vì code tệ đi.

## Eval bằng agent thật (G4)

Mỗi việc mẫu ở `evals/agent/tasks/<id>.json` là dữ liệu: lời giao việc (`instruction`), bề mặt (`mcp` hay `rest`),
permission của token agent, dữ liệu dựng sẵn (`setup`), phần **kiểm trạng thái máy chủ** (`check`: request REST bằng token
quản trị + điều kiện JSON, hay `answer_contains` cho câu hỏi) và `script` — chuỗi hành động đúng. Việc chỉ tính là xong
khi `check` đúng; agent nói "xong" không đủ.

Bộ khung ở `crates/app/src/e2e/agent_eval/`: mỗi việc chạy trên app mới (mọi module như `autoxide serve`, database
riêng), agent là một vòng lặp hỏi mô hình **qua trait `TextModel`** từng hành động (gọi tool MCP, gửi request REST, đọc
tài liệu một endpoint, kết thúc). File kết quả theo `agent-eval.schema.json`.

- **CI (mọi lần chạy test, SQLite và Postgres):** mô hình giả phát lại `script` của từng việc — kiểm bộ khung và kiểm
  rằng mỗi việc làm được bằng API hiện có. Test `viec_mau_hop_le…` kiểm file việc (mã không trùng, có `check`, tool có
  trong `docs/mcp-tools.json`, endpoint có trong `docs/openapi.json`). Đổi API làm hỏng một việc thì sửa việc đó.
- **Mô hình thật (chạy tay):**

  ```sh
  AUTOXIDE_AI_PROVIDER=anthropic AUTOXIDE_AI_API_KEY=… AUTOXIDE_AI_MODEL=… \
  AGENT_EVAL_USD_PER_MTOK_INPUT=… AGENT_EVAL_USD_PER_MTOK_OUTPUT=… \
    cargo test -p autoxide --lib -- --ignored --exact e2e::agent_eval::mo_hinh_that
  ```

  Kết quả ở `target/agent-eval/agent-eval.json` (đổi bằng `AGENT_EVAL_OUTPUT`); chỉ chạy vài việc:
  `AGENT_EVAL_TASKS=menus-create-mcp,forms-close-mcp`. Không có hai biến giá thì file không có `cost_usd`.
- **Hằng đêm:** `.github/workflows/agent-eval.yml` chạy chế độ mô hình thật, đính file kết quả làm artifact và đỏ khi tỉ lệ
  xong không trên 90%. Khi phát hành, chép file của lần chạy gần nhất vào `docs/quality/agent-eval.json`.

**Chủ dự án cần thêm secret `AGENT_EVAL_AI_API_KEY`** (khoá API của nhà cung cấp mô hình) trong Settings → Secrets and
variables → Actions của repo; và đặt biến repo (tab Variables) chọn mô hình cố định: `AGENT_EVAL_AI_MODEL` (tuỳ chọn
`AGENT_EVAL_AI_PROVIDER`, mặc định `anthropic`; `AGENT_EVAL_AI_BASE_URL`; giá `AGENT_EVAL_USD_PER_MTOK_INPUT` /
`AGENT_EVAL_USD_PER_MTOK_OUTPUT`). Chưa có secret thì workflow bỏ qua, không đỏ.
