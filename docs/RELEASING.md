# Phát hành một phiên bản

Nội bộ người bảo trì. Gộp nhánh, CI ba mức, nhánh lô: skill `ship`. Ở đây chỉ bước phát hành.

- Chỉ phát hành khi chủ dự án giao (qua phiên điều phối); gom nhiều việc thành một bản. Không phát hành khi
  `[Unreleased]` của `CHANGELOG.md` trống sau khi gộp mảnh (bước 4).
- Chỉ phát hành trên GitHub (chủ dự án, 09/12/2026): trang Release, file đính kèm, image `ghcr.io`. Không đăng gói
  (xem "Đăng gói").
- Cần `gh` đã đăng nhập hay `GH_TOKEN` (fine-grained, chỉ repo này, Contents + Pull requests: Read and write). Thiếu
  quyền thì dừng, báo chủ dự án. Image đăng bằng `GITHUB_TOKEN` của workflow.

## Đánh số phiên bản

SemVer, một số cho cả workspace (`[workspace.package] version`).

- Bắt đầu lại từ `0.0.1` (chủ dự án, 09/12/2026); các bản `0.1.0`–`0.21.0` cũ đã gỡ, không có đường nâng cấp từ chúng.
- `0.x.y` tới khi chủ dự án tuyên bố API ổn định (`1.x`). Còn `0.x`: sửa lỗi tăng `y`; tính năng hay phá vỡ tăng `x`,
  ghi ở **Changed** / **Removed**; mọi hợp đồng đổi không báo trước ([COMPATIBILITY](COMPATIBILITY.md#versions-0x)).
- Từ `1.x` ([COMPATIBILITY](COMPATIBILITY.md)): patch chỉ sửa lỗi, minor chỉ thêm, phá vỡ hợp đồng (REST, mã lỗi,
  cấu hình, migration, tool MCP, event, CLI, đường Rust trong `xtask/stable-surface.txt`) chỉ ở major.
- Pre-release chỉ dạng `X.0.0-rc.N` (xem "Bản thử"); dạng khác workflow `Release` từ chối.

## Kiểm hợp đồng REST/MCP (`cargo xtask api-diff`)

`version` của workspace quyết, không sửa workflow: còn `0.x` thì chỉ in phá vỡ (log, tóm tắt job, `::warning`), gate
xanh; từ `1.x` gate chặn, phá vỡ cố ý cần dòng trong `xtask/api-breaking-allow.json` kèm quyết định. Bản tăng major chỉ
báo. Chưa có tag nào: `api-diff`, `semver` in "nothing to compare", `upgrade-test` in "skipped", đều xanh.

## Kiểm hợp đồng Rust (`cargo-semver-checks`)

`cargo xtask semver` chạy `cargo semver-checks` (phiên bản ghim ở `docs/STACK.md`) trên `autoxide-kernel`,
`autoxide-testkit`, `autoxide` (thư viện), `autoxide-files` và `autoxide-notifications` (`api`, `module`); phần ổn định do `xtask/stable-surface.txt` quyết. Baseline là tag git. Job
`semver` của `ci.yml`:

| PR | So gì |
| -- | ----- |
| PR phát hành (đổi `version`), hay sửa `xtask/src/semver.rs` | mọi crate hợp đồng với tag trước; tóm tắt job có mục `### Breaking (Rust)` cho bước 4 |
| PR chạm `crates/kernel/`, `crates/testkit/`, `crates/app/src/lib.rs`, `api`, `lib.rs`, `Cargo.toml` của `modules/files` hay `modules/notifications` | chỉ crate bị chạm, với gốc của PR |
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
gộp mảnh changelog vào `## [X.Y.Z+1]`, gate đầy đủ, đẩy tag `vX.Y.Z+1` tay (`Auto release` chỉ nhìn `main`). `Release`
không gắn `latest` cho bản thấp hơn bản cao nhất, vẫn cập nhật thẻ `X.Y`. Hết hạn thì xoá dòng khỏi `SECURITY.md`.

## Website tài liệu

`Auto release` gọi `release.yml` và `docs-site.yml` bằng `workflow_dispatch` (tag tạo bằng `GITHUB_TOKEN` không kích hoạt
`push: tags`); tag đẩy tay thì `docs-site.yml` tự chạy. Đăng lại: Actions → "Docs site" → Run workflow, ô `tag` (chỉ tag có
`docs-site.yml`). `latest` là bản chính thức cao nhất; rc và vá dòng cũ có thư mục riêng.

## Hằng ngày

Thay đổi người dùng thấy: mảnh `changelog.d/<tên>.<mục>.md`, không sửa `CHANGELOG.md` —
[`changelog.d/README.md`](../changelog.d/README.md). Mục `upgrade` là việc người vận hành phải làm khi nâng lên.

## Các bước phát hành

Merge PR phát hành là đủ: CI trên `main` của merge commit xanh thì `Auto release` gắn tag `vX.Y.Z` và gọi `Release`.
`Release` bỏ qua gate khi CI trên `main` của đúng SHA đã `success` (job `ci-result`), không thì chạy lại gate; rồi build
image `linux/amd64` + `linux/arm64` lên `ghcr.io/<owner>/autoxide:X.Y.Z` và `:X.Y`, binary, chứng thực, SBOM, trang Release
lấy ghi chú từ `CHANGELOG.md`.

1. `git fetch origin && git rebase origin/main`. Tag `vX.Y.Z` đã có (`git ls-remote --tags origin vX.Y.Z`) thì phiên khác
   vừa phát hành số đó: lấy số kế tiếp, làm lại từ bước 2.
2. Trong `Cargo.toml` gốc đổi `version` của `[workspace.package]` và mọi ghim `=X.Y.Z` của crate nội bộ
   (`sed -i 's/version = "=A.B.C"/version = "=X.Y.Z"/' Cargo.toml`; sót thì luật `publish-ready` đỏ), `cargo check` để
   cập nhật `Cargo.lock`. Đổi theo: `docs/openapi.json` `"version"`, `sdk/typescript/package.json` +
   `package-lock.json`, `sdk/python/pyproject.toml`, image mặc định của `compose.quickstart.yml` (`cargo xtask sdk --check`
   kiểm).
3. `cargo xtask migration-releases record X.Y.Z` → `crates/app/migration-releases.json` (cho `autoxide rollback --to`);
   commit cùng PR.
4. `cargo xtask changelog` (gộp và xoá mảnh). Trong `CHANGELOG.md`: `## [Unreleased]` → `## [X.Y.Z] - YYYY-MM-DD`, thêm
   `## [Unreleased]` trống ở trên, sửa hai dòng liên kết cuối file (workflow kiểm mục và tag khớp `version`). Chép mục
   `### Breaking (Rust)` từ tóm tắt job semver của PR (hay `cargo xtask semver --markdown`) vào mục mới; trống thì
   thôi. Từ `1.x`, phá vỡ ở bản không tăng major thì không phát hành.
5. Commit `release: vX.Y.Z`, `./gate.sh` (SQLite + Postgres). **Chờ job "crates.io packaging (publish-check)" của CI
   xanh rồi mới merge** (`auto-release.yml` không xem job này). PR không đổi `version` thì CI bỏ job này và `semver`:
   chạy tay `gh api -X POST repos/<owner>/<repo>/actions/workflows/ci.yml/dispatches -f ref=<nhánh>
   -F 'inputs[publish-check]=true' -f 'inputs[databases]=all'`, chờ xanh trên đúng SHA đầu PR. Rồi
   `cargo xtask upgrade-test` (cần Docker; bản trước ghi, bản này đọc, cả hai database; đỏ thì không phát hành).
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

8. Theo dõi `Auto release` rồi `Release` tới khi xanh, rồi kiểm như người dùng ([VERIFYING](VERIFYING.md)):

   ```bash
   gh attestation verify oci://ghcr.io/<owner>/autoxide:X.Y.Z --owner <owner>
   docker run --rm ghcr.io/<owner>/autoxide:X.Y.Z --version
   gh release download vX.Y.Z --dir /tmp/autoxide-vX.Y.Z
   gh attestation verify /tmp/autoxide-vX.Y.Z/autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --owner <owner>
   ```

   Trang Release phải có file `autoxide-X.Y.Z.intoto.jsonl` (provenance SLSA của mọi file tải về và `SHA256SUMS`; đây
   là bundle Sigstore của `actions/attest`, workflow chỉ đổi tên). OpenSSF Scorecard (check Signed-Releases) chỉ cho
   điểm tối đa khi mỗi bản có file `*.intoto.jsonl`. Kiểm bằng:

   ```bash
   gh release view vX.Y.Z --json assets --jq '.assets[].name' | grep '\.intoto\.jsonl$'
   gh attestation verify /tmp/autoxide-vX.Y.Z/autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --owner <owner> \
     --bundle /tmp/autoxide-vX.Y.Z/autoxide-X.Y.Z.intoto.jsonl
   ```

   `--bundle` kiểm offline bằng chính file đính kèm. Scorecard chỉ dò tên file, không kiểm chữ ký.

   Đỏ thì sửa nguyên nhân, chạy lại trên cùng tag (Actions → Release → Run workflow); không xoá tag. Lỗi ở code thì ra bản
   vá. Nền tảng native dựng hỏng thì bản vẫn ra, thiếu file đó. Thử workflow binary không cần tag: PR chạm
   `native-binaries.yml` tự chạy `native-dry-run.yml`.
9. `cargo clean` (mỗi lần đổi phiên bản `target/` phình hàng chục GB).

## Chỉ số của mỗi bản phát hành

Workflow `Release metrics` (`release.yml` gọi sau khi đăng; chạy tay được) dựng bảng bằng `scripts/release-metrics.py`, ghi
vào tóm tắt và ghi chú bản. Không đạt: "KHÔNG ĐẠT" + cảnh báo (không làm đỏ `Release`); chưa đo: "chưa đo", không bịa.
Bản major chỉ ra khi cả năm đã đo và đạt.

| Chỉ số | Ngưỡng | Nguồn |
| ------ | ------ | ----- |
| Tải về → request đầu tiên (phần máy) | < 5 phút | `scripts/release-time-to-first-request.sh` (Quickstart của README trên máy sạch) |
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
  nhận (có `-`): pre-release, ghi chú mở bằng cảnh báo, image chỉ thẻ `X.0.0-rc.N` (không `X.0`, không `latest`).
- `rc.1` so với `0.x` cuối: semver chỉ báo. Từ `rc.2`: chặn mọi phá vỡ Rust; phá vỡ bắt buộc thì dừng hỏi chủ dự án.
- **Giai đoạn 2–4 tuần**: `main` đóng băng tính năng (chỉ sửa lỗi, tài liệu, test, vá thư viện; mảnh changelog chỉ
  `fixed`, `security`, `changed`-sửa-lỗi). Phản hồi: Discussions "Release candidate" hay issue nhãn `rc-feedback`; ghi rõ
  ở trang Release và README khi ra `rc.1`.
- **Lỗi nghiêm trọng** (issue nhãn `release-blocker`): lỗ hổng mức cao trở lên; mất / hỏng dữ liệu; migration hay nâng
  cấp hỏng trên một database; không khởi động với cấu hình mặc định; phá hợp đồng của COMPATIBILITY.

**Tiêu chí lên bản chính thức** (đủ cả):

1. rc mới nhất ra ≥ 14 ngày, không lỗi nghiêm trọng mở (có thì ra `rc.N+1`, đếm lại).
2. `./gate.sh` và CI trên `main` của commit xanh (cả job `upgrade`); `cargo xtask upgrade-test --from <tag 0.x cuối>` xanh
   trên cả hai database.
3. `cargo xtask coverage-api --run` không còn endpoint / tool chưa phủ, trên cả hai database.
4. Báo cáo rà soát bảo mật đã đăng, không còn phát hiện mức cao trở lên.
5. `cargo xtask semver` không phá vỡ so với rc cuối; `cargo deny check` xanh; không cảnh báo Dependabot mức cao mở.
6. Chữ ký của rc cuối kiểm được bằng lệnh của [VERIFYING](VERIFYING.md).
7. Chủ dự án đồng ý.

Bản chính thức: bước 1–9 với `X.0.0`; mục `## [X.0.0]` mở bằng `Includes every change of X.0.0-rc.1 to X.0.0-rc.N, listed
below.`, giữ các mục rc bên dưới.

## Đăng gói (npm, PyPI, crates.io)

**Hiện không dùng** (chủ dự án, 09/12/2026): biến repository `PUBLISH_PACKAGES` để tắt, ba job `npm`, `pypi`, `crates-io`
của `release.yml` bị bỏ qua (không đỏ). Phần dưới chỉ áp dụng khi chủ dự án mở lại.

- Bật: Settings → Secrets and variables → Actions → Variables, `PUBLISH_PACKAGES` = `true`; sau đó mọi tag `v*` đăng.
- Job chạy sau `publish`, chỉ trên tag `v*`, song song; đăng bằng Trusted Publishing (OIDC, `id-token: write`); secret dự
  phòng `NPM_TOKEN` / `CARGO_REGISTRY_TOKEN` chỉ cho lần đầu (npm, crates.io chỉ gắn Trusted Publishing cho gói đã có),
  xoá ngay sau đó — còn secret thì job dùng token.
- Phiên bản đã có thì bỏ qua; job đỏ thì sửa rồi "Re-run failed jobs". Đăng không hoàn tác được (chỉ yank / deprecate).
- rc: npm dist-tag `next`; vá dòng cũ: `release-X.Y`. Lần đăng npm đầu nên là bản chính thức (không thì
  `npm dist-tag add @autoxide/sdk@X.Y.Z latest` sau).

| Job | Gói | Environment |
| --- | --- | ----------- |
| `npm` | `@autoxide/sdk` (tarball của Release) | `npm` |
| `pypi` | `autoxide-sdk` (wheel + sdist) | `pypi` |
| `crates-io` | mọi crate trừ `publish = false` (`xtask`, `notes`) | `crates-io` |

### Đăng lên crates.io

- `cargo publish --workspace --no-verify` tự xếp theo phụ thuộc và chờ index; `--no-verify` vì job CI "crates.io packaging
  (publish-check)" (`cargo xtask publish-check`: đóng gói rồi build từ gói với thư viện mới nhất) đã kiểm ở bước 5.
- Giới hạn crate **mới**: 5 liền rồi 1 mỗi 10 phút; gặp 429 thì job chờ 10 phút rồi tiếp, tới trần 6 giờ.
- Giữ sẵn sàng: luật `publish-ready` của `cargo xtask check` (metadata, ghim `=X.Y.Z`, `publish = false`); dev-dependency
  tạo vòng (kernel ↔ testkit) chỉ khai `path`.
- `autoxide-cli` không phụ thuộc core; tới khi lên crates.io người dùng cài bằng `cargo install --git … --tag vX.Y.Z
  autoxide-cli`. Kiểm riêng: `cargo publish -p autoxide-cli --dry-run --allow-dirty`. Khi core đã lên crates.io: thêm
  `CoreSource` theo phiên bản crates.io vào `crates/cli/src/scaffold.rs` làm mặc định của `cargo autoxide new`.

### Việc chủ dự án làm một lần

Không dán token vào trò chuyện hay repo. Giá trị chung: owner `thuongtamduy`, repo `autoxide`, workflow `release.yml`,
environment `pypi` / `npm` / `crates-io`.

1. GitHub → Settings → Environments: tạo ba environment, "Deployment branches and tags" chỉ **Tag** `v*` (job chạy trên tag).
2. PyPI (bật 2FA): "Add a new pending publisher", project `autoxide-sdk`. Không cần token.
3. npm (bật 2FA): tạo org `autoxide`; lần đầu Granular Access Token (scope `@autoxide`, Read and write, bypass 2FA, 7 ngày)
   làm secret `NPM_TOKEN`; sau bản đầu: Trusted Publisher trên trang gói, "Require two-factor authentication and disallow
   tokens", xoá secret, thu hồi token.
4. crates.io: xác nhận email; xin nâng giới hạn crate mới (help@crates.io) nếu cần; lần đầu token `publish-new` +
   `publish-update` 7 ngày làm secret `CARGO_REGISTRY_TOKEN`; sau bản đầu: Trusted Publishing cho **từng** crate, xoá
   secret, thu hồi token. Crate mới sau này lại cần token lần đầu.

Sau lần đăng đầu: đổi hướng dẫn cài (README, GETTING-STARTED, guides, README của SDK và `examples/external-module`) sang
`npm install` / `pip install` / `cargo install`, và `examples/external-module/Cargo.toml` sang phiên bản crates.io.

## Image cho một tag đã phát hành

Tag có mà thiếu image: Actions → "Release image (existing tag)" (`release-image.yml`) → Run trên `main`, nhập tag. Build
tag, đăng `X.Y.Z` và `X.Y`, không gate, không tạo Release. Lần đầu đăng, gói ghcr.io là riêng tư: chủ repo đổi Public một
lần (Packages → autoxide → Package settings).

## Nâng cấp thư viện

- Dependabot mỗi tuần: Rust minor/patch gom một PR; npm, Docker, action mỗi loại một PR; cooldown 7 ngày (trừ vá lỗ
  hổng). Major từng PR: đọc CHANGELOG thư viện (skill `check-library-api`) trước khi merge.
- `cargo deny check` đỏ thì nâng thư viện hay ghi ngoại lệ có lý do ở `deny.toml` và `docs/DECISIONS.md`.
- Trước mỗi bản phát hành: `cargo xtask deps` (thư viện chậm một major, crate trùng phiên bản, RUSTSEC đang bỏ qua);
  `cargo xtask deps --try <crate>` dựng thử major mới trong worktree tạm — ít lỗi thì nâng, nhiều thì báo điều phối.
