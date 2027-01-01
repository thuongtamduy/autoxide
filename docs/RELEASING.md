# Phát hành một phiên bản

Nội bộ người bảo trì. Gộp nhánh, CI ba mức, nhánh lô: skill `ship`. Ở đây chỉ bước phát hành.

- Chỉ phát hành khi chủ dự án giao (qua phiên điều phối); gom nhiều việc thành một bản. Không phát hành khi
  `[Unreleased]` của `CHANGELOG.md` trống sau khi gộp mảnh (bước 4).
- Một bản phát hành = tag `vX.Y.Z` trên `main` + trang GitHub Release chỉ có chữ lấy từ `CHANGELOG.md` (chủ dự án,
  25/12/2026). Không image, binary hay gói nào.
- Cần `gh` đã đăng nhập hay `GH_TOKEN` (fine-grained, chỉ repo này, Contents + Pull requests: Read and write). Thiếu
  quyền thì dừng, báo chủ dự án.

## Đánh số phiên bản

SemVer, một số cho cả workspace (`[workspace.package] version`).

- Bắt đầu lại từ `0.0.1` (chủ dự án, 09/12/2026); các bản `0.1.0`–`0.21.0` cũ đã gỡ, không có đường nâng cấp từ chúng.
- `0.x.y` tới khi chủ dự án tuyên bố API ổn định (`1.x`). Còn `0.x`: sửa lỗi tăng `y`; tính năng hay phá vỡ tăng `x`,
  ghi ở **Changed** / **Removed**; mọi hợp đồng đổi không báo trước ([COMPATIBILITY](COMPATIBILITY.md#versions-0x)).
- Từ `1.x` ([COMPATIBILITY](COMPATIBILITY.md)): patch chỉ sửa lỗi, minor chỉ thêm, phá vỡ hợp đồng (REST, mã lỗi,
  cấu hình, migration, tool MCP, event, CLI, đường Rust trong `xtask/stable-surface.txt`) chỉ ở major.
- Pre-release chỉ dạng `X.0.0-rc.N` (xem "Bản thử"); dạng khác `Auto release` từ chối.

## Kiểm hợp đồng REST/MCP (`cargo xtask api-diff`)

`version` của workspace quyết, không sửa workflow: còn `0.x` thì chỉ in phá vỡ (log, tóm tắt job, `::warning`), gate
xanh; từ `1.x` gate chặn, phá vỡ cố ý cần dòng trong `xtask/api-breaking-allow.json` kèm quyết định. Bản tăng major chỉ
báo. Chưa có tag nào: `api-diff`, `semver` in "nothing to compare", đều xanh; `upgrade-test` đỏ (không có gì để nâng từ đó).

## Kiểm hợp đồng Rust (`cargo-semver-checks`)

`cargo xtask semver` chạy `cargo semver-checks` (phiên bản ghim ở `docs/STACK.md`) trên `autoxide-kernel`,
`autoxide-testkit`, `autoxide` (thư viện), `autoxide-files`, `autoxide-notifications` và `autoxide-address` (`api`, `module`); phần ổn định do `xtask/stable-surface.txt` quyết. Baseline là tag git. Job
`semver` của `ci.yml`:

| PR | So gì |
| -- | ----- |
| PR phát hành (đổi `version`), hay sửa `xtask/src/semver.rs` | mọi crate hợp đồng với tag trước; tóm tắt job có mục `### Breaking (Rust)` cho bước 4 |
| PR chạm `crates/kernel/`, `crates/testkit/`, `crates/app/src/lib.rs`, `api`, `lib.rs`, `Cargo.toml` của `modules/files`, `modules/notifications` hay `modules/address` | chỉ crate bị chạm, với gốc của PR |
| Khác | bỏ qua |

- Chia 3 máy (`--shard k/3`); job gộp **"Rust API compatibility (cargo-semver-checks)"** là tên check ổn định.
- `0.x`: chỉ cảnh báo, so như patch. Từ `1`: phá vỡ thì đỏ, so như minor; PR tăng major chỉ báo.
- Lúc ra `1.x` đầu tiên, chủ dự án thêm check trên vào check bắt buộc của `main` (agent không có quyền); thiếu thì job
  đỏ không chặn merge.
- Chạy tay: `cargo xtask semver [--changed origin/main] [--deny] [--shard k/n] [--markdown]` — ~1 giờ, ~5 GB ở
  `target/semver-checks` (xoá sau); ưu tiên đọc tóm tắt job CI.

## Dòng hỗ trợ dài hạn

Bảng cho người ngoài: [`SECURITY.md`](../.github/SECURITY.md#supported-versions) (không SLA). Còn `0.x`: chỉ bản mới
nhất. Từ `1.x`: minor trước nhận vá bảo mật 3 tháng; minor cuối của major trước 6 tháng.

Vá dòng cũ: nhánh `release/X.Y` từ tag mới nhất của dòng, cherry-pick bản sửa đã vào `main`, `version` = `X.Y.Z+1`,
gộp mảnh changelog vào `## [X.Y.Z+1]`, gate trên máy như bước 5 và CI chạy tay (`inputs[databases]=all`) xanh ở đúng SHA
(không workflow nào tự kiểm commit của tag đẩy tay), đẩy tag `vX.Y.Z+1` tay. `Auto release` tạo trang ghi chú cho tag đó,
không gắn `latest` cho bản thấp hơn bản cao nhất. Hết hạn thì xoá dòng khỏi `SECURITY.md`.

## Website tài liệu

`Auto release` gọi `docs-site.yml` bằng `workflow_dispatch` (tag tạo bằng `GITHUB_TOKEN` không kích hoạt
`push: tags`); tag đẩy tay thì `docs-site.yml` tự chạy. Đăng lại: Actions → "Docs site" → Run workflow, ô `tag` (chỉ tag có
`docs-site.yml`). `latest` là bản chính thức cao nhất; rc và vá dòng cũ có thư mục riêng.

## Hằng ngày

Thay đổi người dùng thấy: mảnh `changelog.d/<tên>.<mục>.md`, không sửa `CHANGELOG.md` —
[`changelog.d/README.md`](../changelog.d/README.md). Mục `upgrade` là việc người vận hành phải làm khi nâng lên.

## Các bước phát hành

Merge PR phát hành là đủ: CI trên `main` của merge commit xanh thì `Auto release` gắn tag `vX.Y.Z`, tạo trang Release với
ghi chú từ `CHANGELOG.md` và gọi `Docs site`, trong vài giây.

1. `git fetch origin && git rebase origin/main`. Tag `vX.Y.Z` đã có (`git ls-remote --tags origin vX.Y.Z`) thì phiên khác
   vừa phát hành số đó: lấy số kế tiếp, làm lại từ bước 2.
2. Trong `Cargo.toml` gốc đổi `version` của `[workspace.package]`, `cargo update --workspace` để cập nhật `Cargo.lock`. Đổi theo:
   `docs/openapi.json` `"version"`, `sdk/typescript/package.json` + `package-lock.json`, `sdk/python/pyproject.toml`, các
   dòng `TAG=vX.Y.Z` của `README.md` và `README.vi.md` (`cargo xtask sdk --check` kiểm).
3. `cargo xtask migration-releases record X.Y.Z` → `crates/app/migration-releases.json` (cho `autoxide rollback --to`);
   commit cùng PR.
4. `cargo xtask changelog` (gộp và xoá mảnh). Trong `CHANGELOG.md`: `## [Unreleased]` → `## [X.Y.Z] - YYYY-MM-DD`, thêm
   `## [Unreleased]` trống ở trên, sửa hai dòng liên kết cuối file (workflow kiểm mục và tag khớp `version`). Chép mục
   `### Breaking (Rust)` từ tóm tắt job semver của PR (hay `cargo xtask semver --markdown`) vào mục mới; trống thì
   thôi. Từ `1.x`, phá vỡ ở bản không tăng major thì không phát hành.
5. Commit `release: vX.Y.Z`, rồi trên máy `./gate.sh --only lint` và `./gate.sh --only sqlite`. PostgreSQL và test nâng cấp
   (binary bản trước dựng từ tag của nó ghi, bản này đọc, cả hai database) do CI của PR vào `main` chạy: xem job `gate` và
   `upgrade` xanh ở đúng SHA đầu PR; đỏ, hay `upgrade` bị bỏ qua, thì không phát hành. PR không đổi `version` thì CI bỏ `semver`.
   Dockerfile đổi từ bản trước thì chạy tay CI đầy đủ (có dựng thử image, bình thường chỉ ở lượt đêm), chờ xanh trên đúng
   SHA đầu PR: `gh api -X POST repos/<owner>/<repo>/actions/workflows/ci.yml/dispatches -f ref=<nhánh>
   -f 'inputs[databases]=all'`. Lần chạy tay này xanh trước khi merge còn làm CI trên `main` (thứ quyết lúc gắn tag) ngắn
   đi: phần test và ví dụ module ngoài không chạy lại trên cùng cây mã (`scripts/ci-reuse.py`).
6. Đẩy nhánh, mở PR vào `main` — **không** auto-merge: merge là phát hành, chỉ merge khi chủ dự án đồng ý; merge commit.
   Xong thì fast-forward `develop` lên `main` để mảnh đã gộp không vào lại.
7. Tag tự gắn (bước "Merge PR phát hành là đủ" ở trên); tag đã có thì `Auto release` không làm gì. CI đỏ thì sửa, merge;
   tag gắn lên commit xanh mới. Đẩy tag tay khi cần (vd `Auto release` tắt) — lên commit phát hành, không phải commit mới
   nhất:

   ```bash
   release=$(git log origin/main --format=%H --grep='release: vX.Y.Z' -n 1)
   git log -1 --format='%h %s' "$release"   # phải là commit phát hành
   git tag -a vX.Y.Z -m "Autoxide vX.Y.Z" "$release" && git push origin vX.Y.Z
   ```

8. Theo dõi `Auto release` tới khi xanh, rồi kiểm như người dùng: tag trỏ đúng commit, trang Release có ghi chú và không có
   file đính kèm (ngoài hai file mã nguồn GitHub tự thêm), `cargo autoxide new` dựng được từ tag mới:

   ```bash
   git ls-remote --tags origin 'vX.Y.Z^{}'
   gh release view vX.Y.Z --json name,isPrerelease,assets
   cargo install --git https://github.com/<owner>/autoxide --tag vX.Y.Z autoxide-cli
   ```

   Đỏ sau khi đã gắn tag: "Re-run" lần chạy của đúng commit đó làm nốt trang còn thiếu; không xoá tag. Đỏ vì tag nằm ở
   commit khác mà chưa có trang: làm theo câu lỗi (tag đẩy nhầm thì đó là lúc duy nhất xoá tag). Trang có rồi mà `Docs site` chưa chạy: chạy tay
   (mục "Website tài liệu"). Lỗi ở code thì ra bản vá.
9. `cargo clean` (mỗi lần đổi phiên bản `target/` phình hàng chục GB).

## Chỉ số của mỗi bản phát hành

Workflow `Release metrics` (chạy tay với một tag) dựng bảng bằng `scripts/release-metrics.py`, ghi vào tóm tắt của lần chạy,
không ghi vào trang Release. Không đạt: "KHÔNG ĐẠT" + cảnh báo; chưa đo: "chưa đo", không bịa. Bản major chỉ ra khi cả bốn
đã đo và đạt.

| Chỉ số | Ngưỡng | Nguồn |
| ------ | ------ | ----- |
| Người mới xong module đầu tiên | < 30 phút | `docs/quality/first-module-timing.json`, đo tay (bên dưới) |
| Nâng cấp trong CI | 100% | job `upgrade` của `ci.yml` trên commit phát hành |
| Agent thật xong việc mẫu | > 90% | `docs/quality/agent-eval.json` (schema `agent-eval.schema.json`); chưa có thì "chưa có" |
| p95 đường nóng | ≤ gốc × 1.5 + 2 ms | lần chạy `load.yml` gần nhất trên `main`, gốc ở `docs/quality/load-baseline.json` |

### Đo "người mới xong module đầu tiên"

Hai loại số riêng, không gộp, thêm một dòng vào `runs` mỗi lần đo (`{"kind", "version", "date", "minutes", "notes"}`), không
sửa dòng cũ:

- **`human`**: người chưa từng đóng góp, theo hướng dẫn công khai, bấm giờ. Bắt đầu lúc mở README (máy có Docker, Rust,
  Git); dừng khi module mới (một bảng, một route `GET`, một test) chạy trong server của họ, có trong
  `GET /api/v1/kernel/modules`, test xanh. Không trừ thời gian chờ biên dịch. Ghi mốc và chỗ vướng.
- **`agent`**: agent mới chỉ có README và hướng dẫn công khai (không `CLAUDE.md`, không lịch sử), cùng điều kiện dừng; ghi
  phút và số lượt gọi công cụ. Là cận dưới, không thay số người thật.

## Bản thử trước bản major (release candidate)

Mở `rc.1` và lên bản chính thức do chủ dự án quyết; agent kiểm tiêu chí, báo khi đạt.

- **Phát hành `X.0.0-rc.N`**: các bước 1–9 với phiên bản đó ở mọi chỗ của bước 2 và mục `## [X.0.0-rc.N]`. Workflow tự
  nhận (có `-`): pre-release, ghi chú mở bằng cảnh báo, không bao giờ `latest`.
- `rc.1` so với `0.x` cuối: semver chỉ báo. Từ `rc.2`: chặn mọi phá vỡ Rust; phá vỡ bắt buộc thì dừng hỏi chủ dự án.
- **Giai đoạn 2–4 tuần**: `main` đóng băng tính năng (chỉ sửa lỗi, tài liệu, test, vá thư viện; mảnh changelog chỉ
  `fixed`, `security`, `changed`-sửa-lỗi). Phản hồi: Discussions "Release candidate" hay issue nhãn `rc-feedback`; ghi rõ
  ở trang Release và README khi ra `rc.1`.
- **Lỗi nghiêm trọng** (issue nhãn `release-blocker`): lỗ hổng mức cao trở lên; mất / hỏng dữ liệu; migration hay nâng
  cấp hỏng trên một database; không khởi động với cấu hình mặc định; phá hợp đồng của COMPATIBILITY.

**Tiêu chí lên bản chính thức** (đủ cả):

1. rc mới nhất ra ≥ 14 ngày, không lỗi nghiêm trọng mở (có thì ra `rc.N+1`, đếm lại).
2. Gate SQLite trên máy và CI trên `main` của commit xanh (cả job `upgrade`); `cargo xtask upgrade-test --from <tag 0.x cuối>` xanh
   trên cả hai database.
3. `cargo xtask coverage-api --run` không còn endpoint / tool chưa phủ, trên cả hai database.
4. Báo cáo rà soát bảo mật đã đăng, không còn phát hiện mức cao trở lên.
5. `cargo xtask semver` không phá vỡ so với rc cuối; `cargo deny check` xanh; không cảnh báo Dependabot mức cao mở.
6. Chủ dự án đồng ý.

Bản chính thức: bước 1–9 với `X.0.0`; mục `## [X.0.0]` mở bằng `Includes every change of X.0.0-rc.1 to X.0.0-rc.N, listed
below.`, giữ các mục rc bên dưới.

## Nâng cấp thư viện

- Dependabot mỗi tuần: Rust minor/patch gom một PR; npm, Docker, action mỗi loại một PR; cooldown 7 ngày (trừ vá lỗ
  hổng). Major từng PR: đọc CHANGELOG thư viện (skill `check-library-api`) trước khi merge.
- `cargo deny check` đỏ thì nâng thư viện hay ghi ngoại lệ có lý do ở `deny.toml` và `docs/DECISIONS.md`.
- Trước mỗi bản phát hành: `cargo xtask deps` (thư viện chậm một major, crate trùng phiên bản, RUSTSEC đang bỏ qua);
  `cargo xtask deps --try <crate>` dựng thử major mới trong worktree tạm — ít lỗi thì nâng, nhiều thì báo điều phối.
