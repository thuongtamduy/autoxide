# Kiểm một bản phát hành

[English](VERIFYING.md) · **Tiếng Việt**

Mọi bản phát hành của Autoxide do workflow `Release` của repo này build và ký trên GitHub Actions. **Không có khoá ký
dài hạn nào**: [Sigstore](https://www.sigstore.dev/) cấp một chứng chỉ ngắn hạn gắn với danh tính của lần chạy
workflow (token OIDC của GitHub), và chữ ký được ghi vào log minh bạch công khai Rekor. Kiểm chữ ký cho bạn biết file
hay image do workflow phát hành của repo này build từ một tag phát hành, và chưa bị đổi từ đó. Nó không cho biết code
không có lỗi.

Thay `X.Y.Z` dưới đây bằng phiên bản bạn cài (vd `1.0.0` hay `1.0.0-rc.1`).

## Thứ được ký

| Thành phần của bản phát hành                                  | Chứng thực nguồn gốc build (SLSA) | Chữ ký cosign                  |
| ------------------------------------------------------------- | --------------------------------- | ------------------------------ |
| Image Docker `ghcr.io/thuongtamduy/autoxide:X.Y.Z`            | có, kèm chứng thực SBOM           | có, trên image                 |
| Binary Linux, macOS, Windows `autoxide-X.Y.Z-<target>.tar.gz` / `.zip` | có, cho từng file        | qua `SHA256SUMS`               |
| SDK TypeScript `autoxide-sdk-X.Y.Z.tgz`                       | có                                | qua `SHA256SUMS`               |
| SDK Python `autoxide_sdk-X.Y.Z-py3-none-any.whl`              | có                                | qua `SHA256SUMS`               |
| SBOM của image `sbom.spdx.json`                               | có                                | qua `SHA256SUMS`               |
| SBOM của các crate Rust `autoxide.cdx.json` (CycloneDX)       | có                                | qua `SHA256SUMS`               |
| Văn bản giấy phép crate bên thứ ba `THIRD-PARTY-LICENSES.html` | có                                | qua `SHA256SUMS`               |
| `SHA256SUMS` (mã băm của các file trên)                       | —                                 | `SHA256SUMS.sigstore.json` (bundle Sigstore) |

Binary Linux, macOS và Windows, `SHA256SUMS` và chữ ký cosign có ở mọi bản phát hành (xem bên dưới).

Bạn cần [GitHub CLI](https://cli.github.com/) (`gh` 2.49 trở lên) hoặc
[cosign](https://docs.sigstore.dev/cosign/system_config/installation/) (3.0 trở lên). Một trong hai là đủ.

## Image Docker

Bằng GitHub CLI:

```sh
gh attestation verify oci://ghcr.io/thuongtamduy/autoxide:X.Y.Z --repo thuongtamduy/autoxide
```

Bằng cosign:

```sh
cosign verify ghcr.io/thuongtamduy/autoxide:X.Y.Z \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/thuongtamduy/autoxide/\.github/workflows/release(-image)?\.yml@refs/(tags/v.+|heads/main)$'
```

Danh tính cho phép hai workflow: `release.yml` (phát hành), và `release-image.yml` (người bảo trì chạy từ `main` để
đăng lại image của một tag phát hành đã có).

Thẻ như `X.Y.Z` về nguyên tắc có thể bị dời; digest thì không. Kiểm xong thì triển khai theo digest:

```sh
docker buildx imagetools inspect ghcr.io/thuongtamduy/autoxide:X.Y.Z --format '{{json .Manifest}}' | jq -r .digest
# rồi dùng ghcr.io/thuongtamduy/autoxide@sha256:… trong compose.yml hay manifest của bạn
```

## File đính kèm

Tải các file bạn cần từ trang phát hành, cùng `SHA256SUMS` và `SHA256SUMS.sigstore.json`, vào một thư mục.

Bằng GitHub CLI, kiểm thẳng từng file:

```sh
gh attestation verify autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --repo thuongtamduy/autoxide
```

Bằng cosign, kiểm chữ ký của danh sách mã băm, rồi kiểm file theo danh sách đó:

```sh
cosign verify-blob SHA256SUMS \
  --bundle SHA256SUMS.sigstore.json \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/thuongtamduy/autoxide/\.github/workflows/release\.yml@refs/tags/v.+$'
sha256sum --check --ignore-missing SHA256SUMS
```

Cả hai lệnh phải thành công. `sha256sum` in `OK` cho từng file bạn đã tải.

### `gh attestation verify` thành công trông thế nào

Trong terminal tương tác, lệnh in `✓ Verification succeeded!` kèm attestation khớp. Khi đầu ra không phải terminal
(script, CI, pipe, một số terminal của trình soạn thảo), lệnh có thể **không in gì cả**: câu trả lời là exit code.
Thành công thoát với `0`; thất bại in lỗi ra stderr và thoát với mã khác 0. Để thấy kết quả trong mọi trường hợp:

```sh
gh attestation verify autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --repo thuongtamduy/autoxide \
  && echo "VERIFIED" || echo "FAILED: do not run this file"
# hoặc in attestation đã xác minh dạng JSON (rỗng khi thất bại):
gh attestation verify autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --repo thuongtamduy/autoxide --format json
```

## Binary Linux

`autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz` (Intel và AMD 64-bit) và
`autoxide-X.Y.Z-aarch64-unknown-linux-gnu.tar.gz` (ARM 64-bit) chứa đúng chương trình `autoxide` trong image Docker,
chép ra từ image, kèm file giấy phép. Nó build trên Debian 13 nên cần hệ Linux có thư viện C (glibc) mới ít nhất bằng
của Debian 13. `./autoxide --version` báo `GLIBC_2.… not found` thì dùng image Docker.

## Binary macOS và Windows

| File                                                | Dành cho                                 |
| --------------------------------------------------- | ---------------------------------------- |
| `autoxide-X.Y.Z-aarch64-apple-darwin.tar.gz`        | Mac chip Apple (M1 trở lên)              |
| `autoxide-X.Y.Z-x86_64-apple-darwin.tar.gz`         | Mac chip Intel                           |
| `autoxide-X.Y.Z-x86_64-pc-windows-msvc.zip`         | Windows 10 hoặc 11, Intel và AMD 64-bit  |

Chúng do cùng workflow dựng trên máy macOS và Windows của chính GitHub (không giả lập), bằng toolchain Rust đã ghim, và
có cùng mã băm, chứng thực nguồn gốc build và chữ ký `SHA256SUMS` như file Linux. Nền tảng nào dựng hỏng thì file đó
vắng khỏi bản phát hành và ghi chú bản phát hành nói rõ; các file còn lại vẫn được đăng.

Chúng **không ký bằng chứng chỉ của Apple hay Microsoft** (cần chứng chỉ nhà phát triển trả phí), nên hệ điều hành cảnh
báo ở lần chạy đầu: việc này tách khỏi các bước kiểm ở trên — các bước đó cho biết file đúng là file repo này dựng. Kiểm
trước, rồi làm theo [`GETTING-STARTED.vi.md`](GETTING-STARTED.vi.md#1-demo-khoảng-hai-phút) để cho hệ điều hành mở file.
Trên Windows, kiểm bằng `Get-FileHash autoxide-X.Y.Z-x86_64-pc-windows-msvc.zip -Algorithm SHA256` rồi so với dòng
trong `SHA256SUMS`; `gh attestation verify` và `cosign` chạy giống nhau trên mọi hệ điều hành.

## Bản thử (release candidate)

Phiên bản như `1.0.0-rc.1` là **bản thử**: bản thử nghiệm ra trước một bản major. Chúng được ký và kiểm y như bản
chính thức. GitHub đánh dấu chúng là pre-release, và image của chúng chỉ có thẻ `X.Y.Z-rc.N`: không bao giờ `latest`
hay `X.Y`, nên bạn chỉ nhận bản thử khi gọi đúng tên. Không chạy bản thử ở production.

## Khi kiểm thất bại

Không chạy file hay image đó. Tải lại từ trang phát hành; vẫn thất bại thì báo riêng theo
[`SECURITY.md`](../.github/SECURITY.vi.md).
