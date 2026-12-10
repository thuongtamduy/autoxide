# Phát hành một phiên bản

Quy trình cho agent và chủ dự án. **Phát hành gom nhiều việc thành một bản lớn**
: xong một việc thì chỉ merge vào `main` (gate nhanh xanh, PR gộp bằng merge commit — repo chỉ bật kiểu
này), không phát hành. Gate đầy đủ (SQLite và Postgres) chỉ bắt buộc ở bước phát hành bên dưới
: đỏ thì sửa trên nhánh làm việc, merge bản sửa, rồi mới phát hành. Chỉ phát hành khi chủ dự án giao (qua phiên điều phối).
Chỉ phát hành trên GitHub (chủ dự án, 09/12/2026): trang Release, file đính kèm và image `ghcr.io`. Không phát hành giữa việc, không phát hành khi mục `[Unreleased]` của `CHANGELOG.md`
trống sau khi gộp mảnh (bước 4).

Cần quyền đẩy lên GitHub: `gh` đã đăng nhập, hoặc biến môi trường `GH_TOKEN` (token
fine-grained chỉ cho repo này, quyền Contents và Pull requests: Read and write). Thiếu quyền
thì dừng và báo chủ dự án, không tìm đường vòng. Image Docker không cần token cá nhân nào:
workflow `Release` đăng bằng `GITHUB_TOKEN` của chính nó.

## Đánh số phiên bản

Theo Semantic Versioning, một số cho cả workspace (`[workspace.package] version` trong
`Cargo.toml`, mọi crate dùng chung):

- **Đánh số bắt đầu lại từ `0.0.1`** (chủ dự án, 09/12/2026): bản đầu tiên là `0.0.1`. Các bản `0.1.0`–`0.21.0` trước
  đó (tag, Release, image, gh-pages) đã bị gỡ; không có đường nâng cấp được hỗ trợ từ chúng.
- `0.x.y` cho tới khi chủ dự án tuyên bố API ổn định (phiên bản chính ổn định đầu tiên, `1.x`).
- Bản thử trước một bản major: `X.0.0-rc.N` (N từ 1), xem "Bản thử trước bản major" bên dưới. Không dùng dạng
  pre-release khác (`-beta`, `-alpha.1`…): workflow `Release` từ chối.
- Sửa lỗi, không đổi hành vi: tăng `y` (`0.0.1` → `0.0.2`).
- Thêm tính năng, hoặc (khi còn `0.x`) thay đổi phá vỡ ở cấu hình, CLI hay hợp đồng
  module: tăng `x` (`0.0.2` → `0.1.0`) và ghi rõ ở mục **Changed** / **Removed**.
- Khi còn `0.x`, mọi hợp đồng (kể cả HTTP API) được đổi không báo trước: [`docs/COMPATIBILITY.md`](COMPATIBILITY.md#versions-0x).
- **Từ phiên bản chính ổn định đầu tiên (`1.x`)** theo [`docs/COMPATIBILITY.md`](COMPATIBILITY.md) (+ `.vi.md`):
  patch chỉ sửa lỗi; minor thêm, không phá vỡ; phá vỡ hợp đồng (REST, mã lỗi, cấu hình, migration, tool MCP,
  event, CLI, các đường Rust trong `xtask/stable-surface.txt` của kernel / testkit / `autoxide`) chỉ ở
  bản major. Bản minor chạm hợp đồng thì kiểm theo bảng của trang đó trước khi merge.

## Kiểm hợp đồng REST/MCP (`cargo xtask api-diff`)

Cùng công tắc với `cargo-semver-checks` bên dưới: còn `0.x` thì api-diff chỉ in danh sách
phá vỡ (log, tóm tắt job CI, dòng `::warning`) và gate vẫn xanh; `xtask/api-breaking-allow.json` không bắt buộc. **Từ
phiên bản chính `1` trở lên gate tự chặn**, không cần sửa gì: phá vỡ cố ý cần dòng trong file đó kèm quyết định. Bản tăng
major (kể cả bản `1.x` đầu tiên so với tag `v0.x`) chỉ báo.

**Chưa có tag phát hành nào** (trước bản `0.0.1`): `cargo xtask api-diff`, `cargo xtask semver` in "no release tag
found; nothing to compare" và xanh; `cargo xtask upgrade-test` (cả `--from previous` lẫn `--from oldest`) in
"nothing to upgrade from, skipped" và xanh. Workflow `Release` coi bản đầu là bản cao nhất (`latest`). Từ bản thứ hai
mọi công cụ so với tag trước như thường.

## Kiểm hợp đồng Rust (`cargo-semver-checks`)

`cargo xtask semver` chạy `cargo semver-checks` (phiên bản ghim ở `docs/STACK.md`) trên ba crate thuộc hợp đồng:
`autoxide-kernel`, `autoxide-testkit` và `autoxide` (thư viện); `api` Rust của crate module không còn là hợp đồng nên
không kiểm. Phần nào của ba crate thuộc hạng ổn định do `xtask/stable-surface.txt` quyết (`cargo xtask
stable-signatures` chặn mục `pub` mới ngoài danh sách). Baseline là tag git (chưa đăng crates.io). Job `semver` của CI (`.github/workflows/ci.yml`, job riêng, không làm chậm gate):

- **PR phát hành** (đổi `version` của workspace): mọi crate hợp đồng so với tag phát hành trước; mục `### Breaking
  (Rust)` nằm ở tóm tắt của job để chép vào `CHANGELOG.md` (bước 4).
- **PR khác** chạm phần công khai (`crates/kernel/`, `crates/testkit/`, `crates/app/src/lib.rs`): chỉ crate bị chạm, so với nhánh gốc
  của PR (`--base <sha> --changed <sha>`). PR sửa chính bộ kiểm (`xtask/src/semver.rs`) chạy như PR phát hành. PR
  không chạm thì job bỏ qua.
- Ba crate chia ra 3 máy (`semver 1/3` … `3/3`, `cargo xtask semver --shard k/3`); job **"Rust API compatibility
  (cargo-semver-checks)"** gộp kết quả thành một mục và là tên check ổn định. Mỗi máy dựng mọi crate của nó trong
  một target dir chung (`target/semver-checks`) thay vì mỗi crate một thư mục riêng như công cụ tự làm. Giới hạn mỗi phần 45 phút.

Chặn hay chỉ cảnh báo do `version` của workspace quyết, không cần sửa workflow:

- **Còn `0.x`**: chỉ cảnh báo (dòng `::warning` và tóm tắt của job), job vẫn xanh; so như bản patch để mọi phá vỡ đều hiện.
- **Từ phiên bản chính `1` trở lên**: có phá vỡ thì `cargo xtask semver` thoát 1, job đỏ; so như bản minor (thêm mới và
  `#[deprecated]` là hợp lệ). Ngoại lệ duy nhất: PR phát hành tăng major (`2.0.0` so với tag `v1.x`) chỉ báo cáo.
- Khi phát hành phiên bản chính ổn định đầu tiên, chủ dự án thêm check **"Rust API compatibility (cargo-semver-checks)"** vào danh sách
  check bắt buộc của nhánh `main` (Settings → Branches → branch protection; agent không có quyền đổi). Thiếu bước
  này thì job đỏ vẫn hiện trên PR nhưng không ngăn được merge.
- Chạy tay trên máy: `cargo xtask semver` (so với tag trước), `--changed origin/main` (chỉ crate bị chạm),
  `--deny` (chặn cả khi còn `0.x`), `--shard k/n` (chỉ phần thứ k trong n). Mọi crate trên máy 4 nhân: khoảng 1
  giờ và ~5 GB đĩa ở `target/semver-checks` (lệnh xoá thư mục này ở đầu mỗi lần chạy; `rm -rf` sau đó để lấy lại
  đĩa) — nên đọc mục ở tóm tắt của job CI thay vì chạy tay.

## Dòng hỗ trợ dài hạn

Ghi cho người ngoài ở [`SECURITY.md`](../.github/SECURITY.md#supported-versions) (+ `.vi.md`); dự án cộng đồng, không SLA.

- Khi còn `0.x`: chỉ bản mới nhất được vá.
- Từ `1.x`: bản minor mới nhất nhận mọi bản sửa; bản minor trước nhận vá bảo mật **3 tháng** sau khi minor mới
  ra; khi có major mới, bản minor cuối của major trước nhận vá bảo mật **6 tháng**.
- Vá cho dòng cũ: nhánh `release/X.Y` cắt từ tag `vX.Y.Z` mới nhất của dòng đó, cherry-pick bản sửa đã vào
  `main`, đổi `version` thành `X.Y.Z+1`, gom mảnh changelog của bản sửa vào mục `## [X.Y.Z+1]`, chạy gate đầy đủ,
  rồi đẩy tag `vX.Y.Z+1` tay lên commit của nhánh đó (workflow `Release` chạy theo push tag). `Auto release` chỉ
  nhìn `main`, không gắn tag cho nhánh `release/*`. Bản sửa trên `main` cũng ra trong bản phát hành kế tiếp của
  `main`. Job `verify` của `Release` thấy phiên bản thấp hơn bản chính thức cao nhất đã có nên không gắn image
  `latest` và không đánh dấu "Latest release" của GitHub; thẻ `X.Y` của dòng cũ vẫn được
  cập nhật.
- Hết hạn hỗ trợ của một dòng thì xoá nó khỏi bảng trong `.github/SECURITY.md`.

## Website tài liệu có phiên bản

Mỗi bản phát hành tự đăng bộ tài liệu của đúng tag lên GitHub Pages (nhánh `gh-pages`): `Auto
release` tạo tag bằng `GITHUB_TOKEN` (không kích hoạt workflow nào theo `push: tags`) nên gọi tường minh `release.yml` và
`docs-site.yml` bằng `workflow_dispatch` ở cùng chỗ. Tag đẩy tay thì `docs-site.yml` chạy theo `push: tags`.

- Đăng lại một tag: Actions → "Docs site" → Run workflow, chọn tag (ô `tag`). Chỉ làm được cho tag có `docs-site.yml` và
  `scripts/build-docs-site.py` — **tag cũ hơn thay đổi này không có chúng**, nên tài liệu của bản cũ không đăng bù được bằng cách này.
- Chưa bật GitHub Pages (Settings → Pages → nguồn: nhánh `gh-pages`) thì workflow vẫn đăng vào nhánh, chỉ chưa có trang.
- `latest` luôn là bản chính thức cao nhất; bản thử (`-rc.N`) và bản vá của dòng cũ có thư mục riêng nhưng không giành `latest`.

## Khi làm việc hằng ngày

Mỗi thay đổi hành vi mà người dùng thấy (API, cấu hình, CLI, migration, Docker) thêm một **file
mảnh** vào `changelog.d/`, **không sửa `CHANGELOG.md`**: tên
`<tên>.<mục>.md` — `<tên>` chữ thường, số, `-` (vd `step45-checkout`); `<mục>` là `added`, `changed`,
`deprecated`, `removed`, `fixed`, `security`, hay `upgrade` ("Upgrade notes", in đầu tiên: việc người vận hành phải làm
khi nâng lên bản này — bước tay của `autoxide upgrade --confirm`, migration thu hẹp không lùi được, biến cấu hình đổi tên
hay bị bỏ) — nội dung là các gạch đầu dòng tiếng Anh đúng như sẽ
nằm trong changelog. `cargo xtask check` (trong gate) kiểm tên và nội dung. Nhiều phiên song song
không còn xung đột ở `CHANGELOG.md`; xem `changelog.d/README.md`.

## Các bước phát hành

Agent chuẩn bị bản phát hành và merge PR phát hành; khi CI trên `main` của commit đó xanh, workflow `Auto release`
(`.github/workflows/auto-release.yml`) tự gắn tag `vX.Y.Z` và gọi workflow `Release`. Workflow `Release` (`.github/workflows/release.yml`) chạy lại gate (chia nhiều máy như CI, chung `gate.yml`) — **trừ khi** workflow CI trên `main` của đúng SHA của tag đã `success` (gate SQLite + Postgres 16 và 18, upgrade-test, quét secret): khi đó job `ci-result` cho bỏ qua gate; chưa có lần chạy, đang chạy hay đỏ thì gate chạy như cũ —, build và đăng image Docker (`linux/amd64` và `linux/arm64`) lên
`ghcr.io/<owner>/autoxide:X.Y.Z` và `:X.Y` bằng `GITHUB_TOKEN`, đính kèm chứng thực nguồn gốc build
và SBOM đã ký, rồi tạo bản phát hành GitHub với ghi chú từ `CHANGELOG.md`. `./gate.sh` trên máy vẫn là gate bắt buộc trước khi đẩy tag.

1. Đưa nhánh lên `main` mới nhất: `git fetch origin`, rồi `git rebase origin/main`. Phiên
   khác có thể đã merge trong lúc mình làm — xem "Khi hai phiên đụng nhau" bên dưới.
2. Đổi `version` trong `Cargo.toml` gốc — cả dòng `version` của `[workspace.package]` lẫn `version = "=X.Y.Z"`
   của từng crate nội bộ ở `[workspace.dependencies]` (một lệnh: `sed -i 's/version = "=A.B.C"/version = "=X.Y.Z"/'
   Cargo.toml`; quên thì luật `publish-ready` của `cargo xtask check` đỏ); chạy `cargo check` để cập nhật `Cargo.lock`. Đổi
   theo: `"version"` trong `docs/openapi.json`, `"version"` trong `sdk/typescript/package.json` và
   `sdk/typescript/package-lock.json`, `version` trong `sdk/python/pyproject.toml`, image mặc định trong `compose.quickstart.yml` — `cargo xtask sdk --check`
   của gate kiểm mấy chỗ này.
3. Chạy `cargo xtask migration-releases record X.Y.Z` (sau khi đổi `version`): ghi các migration lần đầu có ở bản này
   vào `crates/app/migration-releases.json` — `autoxide rollback --to X.Y.Z` của các bản sau dựa vào đó. Commit file cùng PR phát hành.
4. Chạy `cargo xtask changelog`: gộp mọi mảnh trong `changelog.d/` vào `## [Unreleased]` (mỗi mảnh vào
   cuối mục của nó) và xoá các mảnh. Rồi trong `CHANGELOG.md`: đổi `## [Unreleased]` thành `## [X.Y.Z] - YYYY-MM-DD`, thêm một
   mục `## [Unreleased]` trống ở trên, cập nhật hai dòng liên kết ở cuối file. Workflow kiểm
   có mục `## [X.Y.Z]` và tag khớp `version`, sai thì không phát hành.
   Rồi lấy mục `### Breaking (Rust)` từ tóm tắt của job "Rust API compatibility (cargo-semver-checks)" ở PR phát
   hành, hay chạy tay `cargo xtask semver --markdown` (cần `cargo-semver-checks`, phiên bản ghim ở `docs/STACK.md`;
   khoảng 1 giờ trên máy 4 nhân và ~5 GB đĩa — `rm -rf target/semver-checks` sau đó): nó in mục `### Breaking (Rust)`
   gồm thay đổi phá vỡ của mọi crate hợp đồng (xem "Kiểm hợp đồng Rust") so với tag trước — job `semver`
   của PR phát hành in sẵn mục này ở tóm tắt; chép vào mục `## [X.Y.Z]`. Không in gì thì không thêm mục. Còn
   `0.x` thì chỉ báo cáo, không chặn; từ `1.x` có phá vỡ ở bản không tăng major thì không
   phát hành.
5. Commit `release: vX.Y.Z`, chạy gate (`./gate.sh`, cả SQLite lẫn Postgres) trên bản này. `cargo xtask publish-check`
   (các crate vẫn đóng gói và build được như trên crates.io, xem "Đăng gói") không cần chạy tay: job
   "crates.io packaging (publish-check)" của CI chạy nó trên PR phát hành, song song với các job khác
   (~1,5 giờ). **Chờ job này xanh rồi mới merge PR phát hành**: auto-release.yml chỉ xem CI
   của push vào `main`, không xem job này. Đỏ thì sửa trước khi merge. Muốn thử trước trên một nhánh: Actions → CI → Run
   workflow, bật `publish-check`. **PR phát hành không đổi `version`** (phiên bản đã đúng từ trước, như bản
   `0.0.1`) thì CI của PR bỏ qua job này (và `semver`): chạy tay trên nhánh phát hành
   (`gh api -X POST repos/<owner>/<repo>/actions/workflows/ci.yml/dispatches -f ref=<nhánh> -F 'inputs[publish-check]=true'
   -f 'inputs[databases]=all'`), chờ lần chạy đó xanh trên đúng SHA đầu PR rồi mới merge. Rồi
   chạy test nâng cấp: `cargo xtask upgrade-test` — bản phát hành trước (image Docker của nó; tải
   không được thì build từ tag, lâu) ghi dữ liệu, bản này đọc lại trên cùng database, cả SQLite lẫn
   Postgres. Cần Docker; đỏ thì không phát hành. Job `upgrade` của CI chạy cùng lệnh. Bản đầu tiên (`0.0.1`) không có
   bản trước: lệnh báo bỏ qua và xanh.
6. Đẩy nhánh, mở PR vào `main` (không bật auto-merge: merge là phát hành, chỉ merge khi chủ dự án đồng ý), merge bằng
   merge commit (repo không bật kiểu rebase); tag sẽ gắn lên merge commit đó. Merge xong thì đưa `develop` lên
   `main` (fast-forward) để các mảnh `changelog.d/` đã gộp không vào lại bản sau:

   ```bash
   git push -u origin <nhánh>
   gh pr create --base main --title "…" --body "…"
   gh pr merge <số PR> --merge --delete-branch
   ```

7. **Tag tự gắn**: khi workflow CI của push vào `main` trên commit chứa bản phát hành
   (merge commit của PR, có `version = "X.Y.Z"` mới và mục `## [X.Y.Z]` trong `CHANGELOG.md`) kết thúc `success`,
   workflow `Auto release` tạo tag có chú thích `vX.Y.Z` trên **đúng commit đó** rồi gọi `Release` trên tag. Không
   đẩy tag tay, không nhờ chủ dự án bấm Publish. Tag `vX.Y.Z` đã có thì `Auto release` không làm gì, nên các lần
   push sau (cùng phiên bản) không phát hành lại. CI của commit đó đỏ thì không có tag: sửa, merge bản sửa — CI của
   commit mới xanh thì tag gắn lên commit mới (vẫn cùng `version`).

   Vẫn đẩy tag tay được khi cần (vd `Auto release` bị tắt): gắn lên đúng commit phát hành của `main` (commit merge của
   PR phát hành, hay commit `release: vX.Y.Z` nếu merge kiểu rebase), không phải commit mới nhất:

   ```bash
   git fetch origin && git switch main && git merge --ff-only origin/main
   release=$(git log origin/main --format=%H --grep='release: vX.Y.Z' -n 1)
   git log -1 --format='%h %s' "$release"        # phải là commit phát hành vX.Y.Z
   git tag -a vX.Y.Z -m "Autoxide vX.Y.Z" "$release"
   git push origin vX.Y.Z
   ```

   Workflow `Release` thấy trang Release đã có thì cập nhật ghi chú và đính kèm file chứ không báo lỗi. Ghi chú quá
   giới hạn của GitHub (125 000 ký tự) thì workflow thay bằng đoạn ngắn dẫn tới `CHANGELOG.md`.

8. Theo dõi workflow `Auto release` rồi `Release` của tag (Actions) tới khi xanh, rồi kiểm image và file đã đăng
   đúng như người dùng kiểm ([`docs/VERIFYING.md`](VERIFYING.md)):

   ```bash
   gh attestation verify oci://ghcr.io/<owner>/autoxide:X.Y.Z --owner <owner>
   docker run --rm ghcr.io/<owner>/autoxide:X.Y.Z --version
   gh release download vX.Y.Z --dir /tmp/autoxide-vX.Y.Z
   gh attestation verify /tmp/autoxide-vX.Y.Z/autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --owner <owner>
   ```

   Workflow ký không cần khoá nào: image có chứng thực nguồn gốc build, chứng thực SBOM và
   chữ ký cosign; binary Linux (amd64, arm64 — chép từ image), binary macOS (arm64, x86_64) và Windows (x86_64) dựng ở
   `native-binaries.yml`, gói SDK và SBOM có chứng thực cho từng file, cộng `SHA256SUMS` ký bằng cosign
   (`SHA256SUMS.sigstore.json`). Nền tảng native nào dựng hỏng thì bản phát hành vẫn ra, thiếu file đó và ghi chú nói rõ.
   Sửa workflow dựng binary thì không cần chờ tag để thử: PR chạm `native-binaries.yml` tự chạy `native-dry-run.yml`
   (cũng chạy tay được), dựng đủ ba nền tảng với tag giả `v0.0.0-dryrun`, không đăng gì.

   Workflow đỏ thì sửa nguyên nhân rồi chạy lại trên cùng tag (Actions → Release → Run workflow,
   chọn tag); không xoá tag đã đẩy. Lỗi nằm ở code thì phát hành bản vá `X.Y.Z+1`.
9. `cargo clean`: mỗi lần đổi phiên bản, cargo build lại cả workspace thành một bộ file mới
   mà không xoá bộ cũ, `target/` phình thêm hàng chục GB.

## Chỉ số của mỗi bản phát hành

Mỗi bản phát hành có một bảng năm chỉ số, do workflow `Release metrics` (`.github/workflows/release-metrics.yml`, `release.yml` gọi như một job sau khi đăng bản; chạy tay cho tag đã có bằng `workflow_dispatch`) dựng, ghi vào trang tóm tắt của lần chạy và vào ghi chú bản phát hành (`scripts/release-metrics.py`). Chỉ số
**đã đo mà không đạt** ghi "KHÔNG ĐẠT" trong bảng và báo cảnh báo (không làm đỏ workflow `Release`: bản đã đăng, đỏ cũng không rút lại được); **chưa đo** thì ghi "chưa đo" / "chờ …", không bịa số. Bản major chỉ phát hành khi
cả năm đều đã đo và đạt (chủ dự án duyệt lúc chốt).

| Chỉ số | Ngưỡng | Đo bằng gì | Tự động? |
| ------ | ---------- | ---------- | -------- |
| Tải về → request đầu tiên | dưới 5 phút | `scripts/release-time-to-first-request.sh`: máy sạch làm đúng Quickstart của README (tải `compose.quickstart.yml` của tag, tạo `.env`, `docker compose up`, đọc mật khẩu admin, đăng nhập, `GET /auth/me`), tính giây | Có. Chỉ là **phần máy** (tải image, khởi động, một request): thời gian người đọc tài liệu không nằm ở đây |
| Người mới xong module đầu tiên | dưới 30 phút | Hai số **riêng, không gộp** (bên dưới): người thật có bấm giờ; agent context sạch | Một phần: bảng đọc `docs/quality/first-module-timing.json`; việc đo thì làm tay mỗi bản |
| Nâng cấp trong CI | 100% thành công | Job `upgrade` của `ci.yml` trên đúng commit phát hành (ma trận nhiều khách, bản cũ nhất, rollback): báo cáo chỉ **đọc** kết quả, không dựng job riêng | Có |
| Agent thật xong việc mẫu | trên 90% | Bộ eval agent: báo cáo chỉ đọc file kết quả của một lần chạy (`docs/quality/agent-eval.json` tại commit phát hành, định dạng `docs/quality/agent-eval.schema.json`: model, ngày, số việc, số xong, chi phí, danh sách việc fail); chưa có thì "chưa có" | Có, khi có file kết quả |
| p95 đường nóng không tệ đi | không vượt số gốc × 1.5 + 2 ms | Lần chạy gần nhất của `load.yml` trên `main` (đo tải hằng tuần, số gốc ở `docs/quality/load-baseline.json`) | Có |

### Đo "người mới xong module đầu tiên" cho trung thực

Số này không thể tự động hoàn toàn: người thật đọc, hiểu, gõ, vướng. Hai cách, ghi thành hai loại số khác nhau
(`kind` = `human` hay `agent` trong `docs/quality/first-module-timing.json`):

1. **Người thật có bấm giờ (`human`).** Người chưa từng đóng góp cho repo (người ngoài hay thành viên mới; chủ dự án
   tính nếu chưa làm lần nào) làm theo hướng dẫn công khai (`docs/guides/`, module ngoài repo) và bấm giờ:
   - **Bắt đầu:** lúc mở README, máy chỉ có Docker, Rust, Git.
   - **Dừng:** khi module mới (một bảng, một route `GET`, một test) đã được đăng ký, chạy trong server của chính họ, và
     `GET /api/v1/kernel/modules` liệt kê nó, test của module xanh.
   - Ghi: số phút, các mốc (cài xong, build lần đầu xong, module chạy), chỗ vướng (mỗi chỗ vướng là một việc của core hay
     tài liệu). Dừng đồng hồ khi chờ biên dịch **không** được trừ: người dùng thật cũng chờ.
2. **Agent context sạch (`agent`).** Một agent mới, chỉ có README và các hướng dẫn công khai (không `CLAUDE.md` của repo,
   không lịch sử trò chuyện), làm cùng việc theo cùng điều kiện dừng. Ghi số phút đồng hồ và số lượt gọi công cụ. Đây là
   cận dưới của độ rõ của tài liệu cho máy, **không** thay cho số của người thật.

Thêm một dòng vào `runs` của `docs/quality/first-module-timing.json` mỗi lần đo: `{"kind": "human", "version": "…", "date": "…",
"minutes": N, "notes": "…"}`. Không sửa dòng cũ.

## Bản thử trước bản major (release candidate)

Bản major là cam kết dài hạn ([`docs/COMPATIBILITY.md`](COMPATIBILITY.md)), nên ra qua một hay nhiều bản thử
`X.0.0-rc.N` trước. Mở `rc.1` và lên bản chính thức đều do **chủ
dự án quyết** (bản major đầu tiên là lúc chủ dự án tuyên bố API ổn định); agent kiểm tiêu chí bên dưới và báo khi đạt.

**Thời gian và kênh phản hồi**: giai đoạn bản thử kéo dài **2–4 tuần** (tối thiểu 14
ngày kể từ bản thử cuối, tiêu chí 1 bên dưới; quá 4 tuần mà còn lỗi nghiêm trọng mở thì chủ dự án quyết kéo dài hay
lùi). Người ngoài báo phản hồi ở GitHub Discussions (mục "Release candidate") hay mở issue gắn nhãn `rc-feedback`; lỗi
nghiêm trọng gắn thêm `release-blocker`. Khi ra `rc.1`, ghi trong trang Release và README hai việc: bản thử dành cho ai
(người muốn thử nâng cấp, người viết module ngoài repo) và phản hồi gửi đi đâu. Agent đọc mọi phản hồi mới mỗi lần
kiểm tiêu chí; phản hồi không phải lỗi (đề xuất tính năng) ghi lại cho sau bản chính thức, không làm chậm bản chính thức.

**Phát hành một bản thử** — đúng các bước 1–9 ở trên, với phiên bản `X.0.0-rc.N`:

- `version` của workspace, ghim `=X.0.0-rc.N` của crate nội bộ, `docs/openapi.json`, `sdk/typescript/package.json`, `sdk/python/pyproject.toml`
  (+ lock), image của `compose.quickstart.yml`: đều `X.0.0-rc.N`.
- `CHANGELOG.md`: gộp mảnh như mọi lần, mục mang tên `## [X.0.0-rc.N] - YYYY-MM-DD`.
- Workflow tự nhận ra bản thử (có `-`): trang Release là **pre-release**, ghi chú mở đầu bằng dòng cảnh báo "Release
  candidate…"; image chỉ có thẻ `X.0.0-rc.N` — không `X.0`, không `latest` (người đang dùng `latest` hay `0.x` không bị
  kéo lên bản thử). `Auto release` gắn tag `vX.0.0-rc.N` như mọi bản.
- `rc.1` so với bản `0.x` cuối: job `semver` chỉ báo cáo (tăng major). Từ `rc.2`: so với bản thử trước và **chặn** mọi
  phá vỡ hợp đồng Rust — giữa các bản thử chỉ sửa lỗi. Phá vỡ là bắt buộc thì đó là lỗi nghiêm trọng của bản thử: dừng
  lại hỏi chủ dự án.

**Trong giai đoạn bản thử** (từ `rc.1` tới bản chính thức), `main` đóng băng tính năng: chỉ merge sửa lỗi, tài liệu,
test, và nâng thư viện bản vá. Mảnh changelog chỉ thuộc mục `fixed`, `security`, hay `changed` khi là sửa lỗi. Tính
năng mới nằm chờ ở nhánh của nó, merge sau khi bản chính thức ra.

**Lỗi nghiêm trọng** (chặn bản chính thức): lỗ hổng bảo mật mức cao hay nghiêm trọng; mất hay hỏng dữ liệu; migration
hay nâng cấp hỏng trên SQLite hoặc PostgreSQL; máy chủ không khởi động với cấu hình mặc định; phá vỡ một hợp đồng của
`docs/COMPATIBILITY.md`. Ghi chúng thành issue có nhãn `release-blocker`.

**Tiêu chí từ bản thử lên bản chính thức** — tất cả phải đạt:

1. Bản thử mới nhất đã ra ít nhất **14 ngày**, và trong 14 ngày đó không có lỗi nghiêm trọng nào mở. Có lỗi nghiêm
   trọng thì sửa, ra `rc.N+1`, đếm lại từ đầu.
2. Gate đầy đủ (`./gate.sh`, SQLite và PostgreSQL) xanh trên commit sẽ phát hành, và CI trên `main` của commit đó xanh
   — kể cả test nâng cấp từ bản thử trước (job `upgrade`). Đã chạy `cargo xtask upgrade-test --from <tag 0.x cuối>`
   trên cả hai database: người dùng `0.x` nâng thẳng lên bản chính thức được.
3. Độ phủ end-to-end đạt mục tiêu: mọi endpoint trong `docs/openapi.json` và mọi tool trong
   `docs/mcp-tools.json` được gọi thành công ít nhất một lần (`cargo xtask coverage-api --run` không còn mục chưa phủ),
   trên cả hai database.
4. Báo cáo rà soát bảo mật đã đăng, và không còn phát hiện mức cao hay nghiêm trọng nào chưa sửa.
5. `cargo xtask semver` không thấy phá vỡ nào so với bản thử cuối; `cargo deny check` xanh; không có cảnh báo
   Dependabot mức cao trở lên đang mở.
6. Chữ ký và chứng thực của bản thử cuối kiểm được bằng đúng các lệnh của [`docs/VERIFYING.md`](VERIFYING.md).
7. Chủ dự án đồng ý.

**Phát hành bản chính thức**: bước 1–9 với `X.0.0`. Mục `## [X.0.0]` của `CHANGELOG.md` gồm thay đổi sau bản thử cuối,
kèm dòng đầu `Includes every change of X.0.0-rc.1 to X.0.0-rc.N, listed below.`; các mục bản thử giữ nguyên bên dưới.
Khi ra bản major ổn định đầu tiên, chủ dự án thêm check **"Rust API compatibility (cargo-semver-checks)"** vào danh sách check bắt buộc
(mục "Kiểm hợp đồng Rust").

## Đăng gói (npm, PyPI, crates.io)

Workflow `Release` đăng gói sau job `publish` (trang Release đã có), chỉ khi chạy trên tag `vX.Y.Z` — tức chỉ khi phát
hành thật. Ba job độc lập, chạy song song:

**Hiện không dùng**: chủ dự án chốt chỉ phát hành trên GitHub (09/12/2026); giữ `PUBLISH_PACKAGES` tắt. Phần dưới
chỉ áp dụng nếu chủ dự án mở lại việc đăng gói.

**Công tắc `PUBLISH_PACKAGES`**: đăng gói là việc chủ dự án mở, nên cả ba job chỉ chạy khi biến repository
`PUBLISH_PACKAGES` bằng `true`. Mặc định **tắt** (chưa đặt): ba job bị bỏ qua (skipped, không đỏ), các bản 0.x và rc
phát hành bình thường nhưng không đăng gói. Bật trước khi đẩy tag đầu tiên muốn đăng: Settings → Secrets and variables → Actions →
Variables → New repository variable `PUBLISH_PACKAGES` = `true`. Sau đó mọi tag `v*` đều đăng.

| Job         | Gói                                                 | GitHub environment | Cách đăng nhập                                                    |
| ----------- | --------------------------------------------------- | ------------------ | ----------------------------------------------------------------- |
| `npm`       | `@autoxide/sdk` (đúng tarball đính kèm Release)     | `npm`              | Trusted Publishing; dự phòng secret `NPM_TOKEN`                   |
| `pypi`      | `autoxide-sdk` (wheel + sdist)                      | `pypi`             | Trusted Publishing (`pypa/gh-action-pypi-publish`)                |
| `crates-io` | 44 crate: mọi crate trừ `xtask` và module mẫu `notes` | `crates-io`        | Trusted Publishing (`rust-lang/crates-io-auth-action`); dự phòng secret `CARGO_REGISTRY_TOKEN` |

- **Trusted Publishing** (OIDC): nơi nhận gói tin danh tính của đúng repo + workflow + environment này và cấp token
  ngắn hạn cho một lần chạy — không có secret lâu dài nào. Mỗi job chỉ có `id-token: write` và `contents: read`.
- **Secret dự phòng** chỉ dùng khi đã đặt: secret cấp repo (Settings → Secrets and variables → Actions) hay cấp
  environment đều được; cùng tên thì bản của environment thắng. Đặt thì job dùng token thay OIDC — nên **xoá** nó sau
  khi đã gắn Trusted Publishing, không thì job vẫn dùng token. Cần cho lần đăng đầu ở npm và crates.io: hai nơi này
  chỉ gắn Trusted Publishing cho gói **đã có**. PyPI không cần: có "pending publisher" cho dự án chưa tồn tại.
  Cấp environment chặt hơn (chỉ job đi qua environment đọc được — chỉ tag `v*` nếu đã giới hạn; secret cấp repo thì
  mọi workflow của repo đọc được), nhưng token sống vài ngày cho lần đầu thì để cấp repo cũng chấp nhận được.
- **Chạy lại an toàn**: phiên bản đã có trên npm / PyPI / crates.io thì bỏ qua. Một job đỏ thì sửa rồi chạy lại riêng
  job đó (Actions → lần chạy Release của tag → Re-run failed jobs); không phát hành lại.
- **Bản thử** (`X.Y.Z-rc.N`): npm gắn dist-tag `next` (không thành `latest`); PyPI và crates.io tự coi là
  pre-release (`pip install` / `cargo add` không chọn nếu không xin). **Bản vá dòng cũ**: npm dist-tag `release-X.Y`.
  Lần đăng npm **đầu tiên** nên là bản chính thức: gói chưa có `latest` thì registry gắn `latest` cho bản đầu dù nó
  là bản thử; lỡ vậy thì sau bản chính thức chạy `npm dist-tag add @autoxide/sdk@X.Y.Z latest`.
- **crates.io**: `cargo publish --workspace --no-verify` tự xếp thứ tự theo phụ thuộc (`autoxide-macros` →
  `autoxide-kernel` → `autoxide-testkit` / `autoxide-host` → module → `autoxide`; `autoxide-cli` độc lập) và chờ từng
  crate lên index trước crate dùng nó. `--no-verify` vì build thử từ gói đã đóng là job "crates.io packaging
  (publish-check)" của CI trên PR phát hành (bước 5: chờ nó xanh rồi mới merge). crates.io giới hạn số crate **mới**
  mỗi tài khoản (một đợt vài crate rồi chậm lại): job gặp HTTP 429 thì chờ 10 phút rồi đăng tiếp phần còn lại, tới
  gần trần 6 giờ của GitHub. Giới hạn là 5 crate liền rồi 1 crate mỗi 10 phút: 44 crate mới ≈ 390 phút, quá trần,
  nên lần đầu **chắc chắn** phải chạy lại job một lần (không phải lỗi) nếu chưa xin nâng giới hạn (bên dưới). Đăng
  bằng token Trusted Publishing (từ lần thứ hai) không chịu giới hạn này.
- Đăng là việc **không hoàn tác được**: một phiên bản đã đăng chỉ "yank" (crates.io), "deprecate" (npm) hay "yank"
  (PyPI) được, không xoá được để đăng lại cùng số; tên gói giữ vĩnh viễn.

Giữ cho crate sẵn sàng (đã chạy mỗi lần gate và mỗi lần phát hành):

- `cargo xtask check` — luật `publish-ready`: metadata đủ, phụ thuộc nội bộ ghim `version = "=X.Y.Z"`, crate không
  đăng tự khai `publish = false`.
- `cargo xtask publish-check` — `cargo package` cho từng crate rồi build từ gói đã đóng, với phiên bản thư viện mới
  nhất hợp lệ: đúng thứ người dùng crates.io nhận. Đỏ thì sửa trước khi phát hành.
- Dependency dev chỉ dùng trong test mà tạo vòng (kernel ↔ testkit) khai chỉ `path`, không `version`: cargo bỏ nó khi
  đóng gói, nên đăng được theo thứ tự.

### Việc chủ dự án làm một lần (trước bản phát hành đầu tiên có đăng gói)

Không ai dán token vào trò chuyện hay commit vào repo. Giá trị phải điền **đúng từng chữ**:

| Ô                         | Giá trị       |
| ------------------------- | ------------- |
| Owner / Organization      | `thuongtamduy` |
| Repository                | `autoxide`    |
| Workflow                  | `release.yml` |
| Environment (PyPI)        | `pypi`        |
| Environment (npm)         | `npm`         |
| Environment (crates.io)   | `crates-io`   |

1. **GitHub — 3 environment**: repo → Settings → Environments → New environment, lần lượt `pypi`, `npm`,
   `crates-io` (thiếu environment nào thì GitHub tự tạo nó trống ở lần chạy đầu, không giới hạn gì). Job đăng chạy
   trên ref **tag `vX.Y.Z`** (workflow `Release` chạy trên tag, kể cả khi `Auto release` gọi nó), không trên `main`. Với mỗi cái, ở "Deployment branches and tags" chọn "Selected branches and tags" → Add rule → kiểu
   **Tag**, mẫu `v*` (chỉ tag phát hành mới đăng được gói). Tuỳ chọn: "Required reviewers" (chính mình) nếu muốn bấm
   duyệt mỗi lần đăng — khi đó job chờ tới khi bấm.
2. **PyPI — pending publisher** (https://pypi.org/manage/account/publishing/): bật 2FA cho tài khoản nếu chưa bật,
   rồi ở "Add a new pending publisher" chọn GitHub, điền PyPI Project Name `autoxide-sdk`, Owner `thuongtamduy`,
   Repository name `autoxide`, Workflow name `release.yml`, Environment name `pypi`. Không cần token PyPI.
3. **npm**:
   1. Tạo organization tên `autoxide` (gói `@autoxide/sdk` cần scope `@autoxide`): https://www.npmjs.com/org/create,
      gói miễn phí (Unlimited public packages). Bật 2FA cho tài khoản.
   2. Lần đầu (gói chưa có nên chưa gắn Trusted Publishing được): Avatar → Access Tokens → Generate New Token →
      **Granular Access Token**: Packages and scopes = Read and write, chọn scope `@autoxide`; Organizations: không
      cần; bật "Bypass two-factor authentication" (để workflow đăng không cần mã 2FA); thời hạn ngắn (7 ngày). Chép
      token vào GitHub thành secret tên `NPM_TOKEN` (cấp repo, hay cấp environment `npm` → Environment secrets).
   3. Sau khi bản đầu đã lên npm: trang gói `@autoxide/sdk` → Settings → Trusted Publisher → GitHub Actions, điền
      Organization or user `thuongtamduy`, Repository `autoxide`, Workflow filename `release.yml`, Environment name
      `npm`. Rồi ở "Publishing access" chọn "Require two-factor authentication and disallow tokens". Xoá secret
      `NPM_TOKEN` trên GitHub và thu hồi token trên npm.
4. **crates.io**:
   1. Xin nâng giới hạn crate mới trước lần đầu (44 crate mới): email help@crates.io, nêu tên tài khoản, repo và số
      crate. Không xin thì job vẫn chạy (chờ rồi thử lại) nhưng chắc chắn phải chạy lại job một lần.
   2. Đăng nhập crates.io bằng GitHub, vào https://crates.io/settings/profile **xác nhận email** (crates.io từ chối
      mọi lần đăng của tài khoản chưa xác nhận email).
   3. Lần đầu: https://crates.io/settings/tokens → New Token, scope `publish-new` và `publish-update`, thời hạn ngắn
      (7 ngày), crate pattern để trống hay `autoxide*`. Chép vào GitHub thành secret tên `CARGO_REGISTRY_TOKEN` (cấp
      repo, hay cấp environment `crates-io` → Environment secrets).
   4. Sau khi bản đầu đã lên: với **từng** crate trong 44 crate (trang crate → Settings → Trusted Publishing → Add):
      Repository owner `thuongtamduy`, Repository name `autoxide`, Workflow filename `release.yml`, Environment
      `crates-io`. Tuỳ chọn: bật "Require trusted publishing" (cấm đăng bằng token). Rồi xoá secret
      `CARGO_REGISTRY_TOKEN` trên GitHub và thu hồi token trên crates.io. Crate mới thêm sau này (module mới) lại cần
      token cho lần đầu của nó.

Sau bản đầu tiên đã đăng: sửa hướng dẫn cài (`README*`, `docs/GETTING-STARTED*`, `docs/guides/writing-a-module*`,
`upgrading-modules*`, README của `sdk/typescript` và `sdk/python`, README / AGENTS của `examples/external-module`) từ
URL file / git tag sang `npm install @autoxide/sdk`, `pip install autoxide-sdk`, `cargo install autoxide-cli`, và
`examples/external-module/Cargo.toml` phụ thuộc core bằng phiên bản crates.io.

### Lệnh `cargo autoxide` (`autoxide-cli`)

`autoxide-cli` (`crates/cli`) không phụ thuộc crate nào của core, nên đăng nhanh và độc lập trong cùng job `crates-io`.
Tới khi bản đầu lên crates.io, người dùng cài bằng git tag
(`cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli`): CLI và core cùng phiên
bản, repo nó sinh ra phụ thuộc core bằng tag `v<phiên bản của CLI>`, khuôn nhúng (`crates/cli/src/template.bundle`)
được `cargo xtask check` giữ khớp `examples/external-module`.

Kiểm đóng gói riêng nó (nhanh, không build lại core): `cargo publish -p autoxide-cli --dry-run --allow-dirty`.

Khi core đã lên crates.io: thêm vào `crates/cli/src/scaffold.rs` một `CoreSource` theo phiên bản crates.io
(`autoxide = "=X.Y.Z"`) và làm nó mặc định của `cargo autoxide new` thay git tag.

## Image cho một tag đã phát hành

Tag đã đẩy mà chưa có image trên ghcr.io (Release bị bỏ qua lúc repo riêng tư, hay chạy lại thì gate đỏ vì
thứ mới sau ngày phát hành): Actions → "Release image (existing tag)" → Run workflow trên `main`, nhập tag
(vd `v0.14.0`). Workflow build mã nguồn của tag và đăng `X.Y.Z`, `X.Y` như Release, không chạy gate, không
tạo bản phát hành. Job `upgrade` của CI kéo image này thay vì build lại bản cũ.

Lần đầu workflow đăng image, gói trên GitHub Container Registry mặc định là riêng tư: chủ repo
vào trang của gói (Packages → autoxide → Package settings → Change visibility) đổi thành Public
một lần để người lạ tải được (GitHub không cho đổi bằng `GITHUB_TOKEN`).

## Khi hai phiên đụng nhau

Nhiều phiên agent có thể làm song song trên các nhánh khác nhau. Lúc rebase ở bước 1:

- **Số quyết định trùng** (`D-NNN` của mình đã có trên `main` với nội dung khác): đổi số các
  mục của mình thành số kế tiếp sau mục cuối của `main`, sửa theo mọi chỗ nhắc tới số đó
  (code, tài liệu, thông điệp commit). Mục đã lên `main` thì không đổi số.
- **Thay đổi cho changelog**: viết bằng file mảnh trong `changelog.d/`, nên không có gì để gộp tay.
  Mảnh nào còn nằm ở `changelog.d/` sau khi phiên khác phát hành thì sẽ vào bản sau — đúng ý.
- **Tag đã có** (`git ls-remote --tags origin vX.Y.Z` trả về kết quả): phiên khác vừa phát
  hành số đó. Rebase lại lên `main`, lấy số kế tiếp, làm lại từ bước 2.

## Nâng cấp thư viện

Dependabot (`.github/dependabot.yml`) mở pull request mỗi tuần, gom bản minor/patch của
thư viện Rust thành một PR; npm của `sdk/typescript`, image Docker và action của GitHub mỗi loại một PR. Chỉ đề xuất
bản đã ra ít nhất 7 ngày (`cooldown`); bản vá lỗ hổng thì không chờ. CI chạy gate trên PR (khi repo công khai); người duyệt hoặc agent
vẫn chạy `./gate.sh` trên máy, xanh mới merge. Bản lớn (major) đến từng PR riêng: đọc
CHANGELOG của thư viện (skill `check-library-api`) trước khi merge. Lỗ hổng thư viện được
`cargo deny check` trong gate bắt; đỏ thì nâng thư viện hoặc ghi ngoại lệ có lý do trong
`deny.toml` và `docs/DECISIONS.md`.

Trước mỗi bản phát hành (và khi Dependabot mở PR bản lớn) chạy `cargo xtask deps`: liệt kê thư viện của
`[workspace.dependencies]` còn chậm một bản lớn, crate trùng phiên bản trong `Cargo.lock` (đánh dấu chỗ chính workspace
ghim bản cũ: nâng phía mình là bớt một bản; còn lại chờ thư viện tầng dưới) và cảnh báo RUSTSEC đang bỏ qua ở
`deny.toml`. `cargo xtask deps --try <crate>` dựng thử bản lớn mới trong một git worktree tạm và báo số lỗi theo file —
ít lỗi thì nâng trên một nhánh; nhiều thì báo phiên điều phối để thành một việc riêng.
