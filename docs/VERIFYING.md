# Verifying a release

The `Release` workflow signs every release keylessly with [Sigstore](https://www.sigstore.dev/): a short-lived
certificate tied to the workflow run's GitHub OIDC identity, recorded in the Rekor transparency log. A passing check
proves the item was built by this repository's release workflow from a release tag and is unchanged — not that it is
bug-free. Replace `X.Y.Z` with your version (e.g. `1.0.0`, `1.0.0-rc.1`).

Tools: [GitHub CLI](https://cli.github.com/) ≥ 2.49 **or** [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) ≥ 3.0.

## What is signed

| Item | SLSA provenance | cosign signature |
| --- | --- | --- |
| Image `ghcr.io/thuongtamduy/autoxide:X.Y.Z` | yes, plus SBOM attestation | on the image |
| Binaries `autoxide-X.Y.Z-<target>.tar.gz` / `.zip` (Linux, macOS, Windows) | yes | via `SHA256SUMS` |
| TypeScript SDK `autoxide-sdk-X.Y.Z.tgz`, Python SDK `autoxide_sdk-X.Y.Z-py3-none-any.whl` | yes | via `SHA256SUMS` |
| `sbom.spdx.json` (image), `autoxide.cdx.json` (Rust crates, CycloneDX), `THIRD-PARTY-LICENSES.html` | yes | via `SHA256SUMS` |
| `autoxide-X.Y.Z.intoto.jsonl` | itself the provenance (Sigstore bundle, see [below](#the-provenance-file)) | — |
| `SHA256SUMS` | — | `SHA256SUMS.sigstore.json` (bundle) |

## The Docker image

```sh
gh attestation verify oci://ghcr.io/thuongtamduy/autoxide:X.Y.Z --repo thuongtamduy/autoxide
```

```sh
cosign verify ghcr.io/thuongtamduy/autoxide:X.Y.Z \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/thuongtamduy/autoxide/\.github/workflows/release(-image)?\.yml@refs/(tags/v.+|heads/main)$'
```

`release-image.yml` (run from `main`) republishes the image of an existing tag, hence two identities. Read the SBOM:

```sh
gh attestation verify oci://ghcr.io/thuongtamduy/autoxide:X.Y.Z --repo thuongtamduy/autoxide \
  --predicate-type https://spdx.dev/Document/v2.3 --format json \
  | jq '.[0].verificationResult.statement.predicate.packages[].name'
```

Tags can move, digests cannot: after checking, deploy by digest.

```sh
docker buildx imagetools inspect ghcr.io/thuongtamduy/autoxide:X.Y.Z --format '{{json .Manifest}}' | jq -r .digest
# then use ghcr.io/thuongtamduy/autoxide@sha256:… in compose.yml or your manifests
```

## Release files

Download the files with `SHA256SUMS` and `SHA256SUMS.sigstore.json` into one folder. Either:

```sh
gh attestation verify autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --repo thuongtamduy/autoxide \
  && echo "VERIFIED" || echo "FAILED: do not run this file"
```

or (both commands must succeed; `sha256sum` prints `OK` per file):

```sh
cosign verify-blob SHA256SUMS \
  --bundle SHA256SUMS.sigstore.json \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/thuongtamduy/autoxide/\.github/workflows/release\.yml@refs/tags/v.+$'
sha256sum --check --ignore-missing SHA256SUMS
```

`gh attestation verify` prints `✓ Verification succeeded!` in a terminal but may print **nothing** when output is not a
terminal: trust the exit code (0 = success), or add `--format json` (empty on failure).

## The provenance file

`autoxide-X.Y.Z.intoto.jsonl` is one SLSA provenance statement covering every file on the release page and `SHA256SUMS`.
It lets you verify offline, without asking GitHub for the attestation:

```sh
gh attestation verify autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz --repo thuongtamduy/autoxide \
  --bundle autoxide-X.Y.Z.intoto.jsonl && echo "VERIFIED" || echo "FAILED: do not run this file"
```

Same exit-code rule as above. How the file is made: [`RELEASING.md`](RELEASING.md).

## The Linux binaries

`…-x86_64-unknown-linux-gnu.tar.gz` and `…-aarch64-unknown-linux-gnu.tar.gz` hold the image's `autoxide` binary plus
licence files. Built on Debian 13: needs glibc at least as new. `GLIBC_2.… not found` → use the image.

## The macOS and Windows binaries

| File | For |
| --- | --- |
| `autoxide-X.Y.Z-aarch64-apple-darwin.tar.gz` | Mac, Apple silicon |
| `autoxide-X.Y.Z-x86_64-apple-darwin.tar.gz` | Mac, Intel |
| `autoxide-X.Y.Z-x86_64-pc-windows-msvc.zip` | Windows 10/11, x86-64 |

Built natively on GitHub's macOS / Windows runners, same attestation and `SHA256SUMS` as Linux. A platform whose build
fails is left out and the release notes say so. **Not signed with an Apple or Microsoft certificate**: the OS warns on
first run; check first, then see [`GETTING-STARTED.md`](GETTING-STARTED.md#1-the-demo-about-two-minutes). Windows
checksum: `Get-FileHash <file> -Algorithm SHA256`, compare with `SHA256SUMS`.

## Release candidates

`X.Y.Z-rc.N`: signed and checked the same; GitHub pre-release; image tagged only `X.Y.Z-rc.N` (never `latest` or
`X.Y`). Not for production.

## If a check fails

Do not run it. Download again; still failing → report privately per [`SECURITY.md`](../.github/SECURITY.md).
