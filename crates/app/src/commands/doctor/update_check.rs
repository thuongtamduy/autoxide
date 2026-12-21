//! Bước `update` của `autoxide doctor`: có bản phát hành mới hơn binary này không.
//!
//! Chỉ hỏi MỘT câu, không gửi gì về bản cài: `GET https://github.com/<repo>/releases/latest` (HTTPS, không cookie, không
//! tham số, `User-Agent` chỉ là `autoxide` — không kèm phiên bản, tên máy hay ID nào). GitHub trả chuyển hướng tới trang
//! của tag mới nhất; lệnh KHÔNG đi theo chuyển hướng mà chỉ đọc tên tag trong header `Location` (không đọc thân trả về),
//! nên không thể bị dẫn sang host khác. Trần 3 giây; hỏi không được thì chỉ báo `ok` kèm lời "không kiểm được" —
//! máy không ra Internet không bị cảnh báo mãi. Chỉ `doctor` gọi (không phải `serve`), chạy song song với các bước kiểm
//! khác; tắt bằng `AUTOXIDE_UPDATE_CHECK=false`.

use std::cmp::Ordering;
use std::time::Duration;

use autoxide_kernel::unstable::doctor::Finding;

/// Trang "bản mới nhất" của repo, lấy từ `repository` của `Cargo.toml` (bản fork hỏi repo của chính nó).
const LATEST: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");

/// Trần thời gian của cả lượt hỏi.
const TIMEOUT: Duration = Duration::from_secs(3);

/// Hỏi bản mới nhất rồi so với bản này.
pub(super) async fn probe() -> Finding {
    match latest_tag().await {
        Ok(latest) => judge(&latest, env!("CARGO_PKG_VERSION")),
        Err(error) => Finding::ok(format!("Could not check for a newer release ({error}).")).with_hint(
            "Normal without Internet access; set AUTOXIDE_UPDATE_CHECK=false to stop this check.",
        ),
    }
}

async fn latest_tag() -> Result<String, String> {
    // Client của kernel cho nhà cung cấp: có timeout, KHÔNG đi theo chuyển hướng. `User-Agent` mặc định của nó kèm phiên
    // bản; header nêu ở lời gọi thắng header mặc định, nên chỉ gửi `autoxide`.
    let client = autoxide_kernel::unstable::provider::http_client(
        TIMEOUT,
        autoxide_kernel::unstable::provider::Target::Fixed,
    )
    .map_err(|error| error.message())?;
    let response =
        client.get(LATEST).header("user-agent", "autoxide").send().await.map_err(|error| {
            if error.is_timeout() {
                "no answer within 3 seconds".to_owned()
            } else {
                error.to_string()
            }
        })?;
    if !response.status().is_redirection() {
        return Err(format!("unexpected answer {}", response.status().as_u16()));
    }
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| "the answer names no release".to_owned())?;
    tag_of(location).ok_or_else(|| "the answer names no release".to_owned())
}

/// Phiên bản trong `Location`: `…/releases/tag/v1.2.3` → `1.2.3`. Chỉ nhận số dạng SemVer (không nhận chữ lạ).
fn tag_of(location: &str) -> Option<String> {
    let tag = location.trim_end_matches('/').rsplit_once("/releases/tag/")?.1;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let parts: Vec<&str> = version.split('.').collect();
    let plain = parts.len() == 3
        && parts.iter().all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    plain.then(|| version.to_owned())
}

fn judge(latest: &str, current: &str) -> Finding {
    match crate::releases::compare(latest, current) {
        Ordering::Greater => Finding::warning(format!(
            "Autoxide {latest} is available; this server runs {current}."
        ))
        .with_hint(format!(
            "Read the upgrade notes of the releases after {current} ({}), then run `{program} upgrade` with the \
             new release (docs/OPERATIONS.md, \"Upgrading and rolling back\"). Set AUTOXIDE_UPDATE_CHECK=false to stop this check.",
            concat!(env!("CARGO_PKG_REPOSITORY"), "/releases"), program = autoxide_kernel::program::name()
        )),
        _ => Finding::ok(format!("This is the newest release ({current}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::doctor::Status;

    #[test]
    fn doc_ten_tag_tu_location() {
        let base = "https://github.com/example/autoxide/releases/tag/";
        assert_eq!(tag_of(&format!("{base}v0.22.0")).as_deref(), Some("0.22.0"));
        assert_eq!(tag_of(&format!("{base}1.0.3/")).as_deref(), Some("1.0.3"));
        for bad in [
            "https://github.com/example/autoxide/releases",
            &format!("{base}v1.0"),
            &format!("{base}v1.0.0-rc.1"),
            &format!("{base}v1.x.0"),
            base,
        ] {
            assert_eq!(tag_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn chi_canh_bao_khi_co_ban_moi_hon() {
        assert_eq!(judge("0.22.0", "0.21.0").status, Status::Warning);
        assert!(judge("0.22.0", "0.21.0").message.contains("0.22.0 is available"));
        // So theo SemVer, không so chuỗi.
        assert_eq!(judge("0.10.0", "0.9.0").status, Status::Warning);
        assert_eq!(judge("0.21.0", "0.21.0").status, Status::Ok);
        assert_eq!(judge("0.20.5", "0.21.0").status, Status::Ok);
    }

    #[test]
    fn hoi_trang_cua_chinh_repo() {
        assert!(LATEST.starts_with("https://"), "{LATEST}");
        assert!(LATEST.ends_with("/releases/latest"), "{LATEST}");
    }
}
