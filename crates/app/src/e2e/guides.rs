//! Ví dụ trong `docs/guides/` chạy thật: tài liệu không lệch code.
//!
//! - Mỗi khối ```bash có dòng `<!-- example: <tên> -->` ngay trước là một bước. Khối là **một** lệnh
//!   `curl` dạng hẹp: `curl -sS [-X METHOD] "$API/<đường dẫn>" [-H 'Tên: giá trị']…
//!   [--json '<JSON>' | --data-binary @<tệp mẫu>]`, kèm dòng chú thích:
//!   - `# save: TÊN=.data.access_token` (giá trị trong thân JSON) hay `# save: TÊN=header:etag`;
//!   - `# expect: 201` (mặc định: mã 2xx);
//!   - `# expect-header: idempotent-replayed: true`.
//! - Biến (`$TÊN`) theo luật shell: thay trong chuỗi `"…"` và chữ trần, không thay trong `'…'`; `$(uuidgen)` thành
//!   một UUID mới (header `Idempotency-Key`); `$(oathtool --totp -b "$TÊN")` thành mã TOTP hiện tại của secret
//!   `$TÊN` (như lệnh `oathtool` thật). `$API` là gốc của máy chủ — ở đây là chuỗi rỗng.
//! - Mỗi hướng dẫn chạy trên một app mới (mọi module của binary, đăng nhập thật của `auth`) với tài
//!   khoản quản trị `admin@example.com` / `correct horse battery staple` đã bật TOTP (role `admin` đòi MFA); secret
//!   của nó là biến `$TOTP_SECRET`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "correct horse battery staple";

fn guides_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guides")
}

/// Hướng dẫn, theo tên.
fn guides() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(guides_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.ends_with(".md") && name != "README.md"
        })
        .collect();
    found.sort();
    found
}

/// Một bước: tên và nội dung khối `bash`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    name: String,
    script: String,
}

fn steps(text: &str) -> Vec<Step> {
    let mut found = Vec::new();
    let mut pending: Option<String> = None;
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some((_, script)) = &mut current {
            if line.trim_start().starts_with("```") {
                let (name, script) = current.take().unwrap();
                found.push(Step { name, script });
            } else {
                script.push_str(line);
                script.push('\n');
            }
            continue;
        }
        let trimmed = line.trim();
        if let Some(name) =
            trimmed.strip_prefix("<!-- example:").and_then(|rest| rest.strip_suffix("-->"))
        {
            pending = Some(name.trim().to_owned());
        } else if trimmed == "```bash" {
            if let Some(name) = pending.take() {
                current = Some((name, String::new()));
            }
        } else if !trimmed.is_empty() {
            pending = None;
        }
    }
    found
}

/// Bước thời gian (30 giây) của mã TOTP vừa dùng: máy chủ không nhận lại mã của bước đã dùng (hay cũ hơn), nên hai lần
/// đăng nhập trong cùng 30 giây lấy mã của bước kế tiếp — máy chủ nhận lệch một bước, như ứng dụng authenticator chậm
/// hơn đồng hồ máy chủ một nhịp.
#[derive(Debug, Default)]
struct TotpClock {
    last_step: std::cell::Cell<u64>,
}

impl TotpClock {
    /// Mã của `secret` cho lần dùng kế tiếp.
    fn code(&self, secret: &str) -> Result<String, String> {
        let now = super::usable::kit::unix_now() / 30;
        let step = now.max(self.last_step.get() + 1);
        if step > now + 1 {
            return Err(
                "more than two TOTP codes within 30 seconds; the server takes one per step"
                    .to_owned(),
            );
        }
        self.last_step.set(step);
        Ok(super::usable::kit::totp_code(secret, step * 30))
    }
}

/// Lệnh trong `$(…)` mà runner làm thay: `uuidgen`, `oathtool --totp -b <secret>`.
fn substitute(
    command: &str,
    vars: &HashMap<String, String>,
    clock: &TotpClock,
) -> Result<String, String> {
    if command == "uuidgen" {
        return Ok(uuid::Uuid::new_v4().to_string());
    }
    if let Some(secret) = command.strip_prefix("oathtool --totp -b ") {
        let name = secret.trim().trim_matches('"').trim_start_matches('$');
        let secret = vars
            .get(name)
            .ok_or_else(|| format!("variable `${name}` is used before it is saved"))?;
        return clock.code(secret);
    }
    Err(format!(
        "only `$(uuidgen)` and `$(oathtool --totp -b \"$VAR\")` may be substituted, not `$({command})`"
    ))
}

/// Tách một dòng lệnh thành các từ theo luật shell (nháy đơn, nháy kép, thay `$TÊN` và `$(…)` của [`substitute`]).
fn words(
    command: &str,
    vars: &HashMap<String, String>,
    clock: &TotpClock,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars().peekable();
    let expand = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, word: &mut String| {
        // `$(uuidgen)`: một UUID mới mỗi lần (key chống gọi trùng của mỗi request); `$(oathtool …)`: mã TOTP; lệnh khác
        // không chạy được.
        if chars.peek() == Some(&'(') {
            chars.next();
            let command: String = chars.by_ref().take_while(|c| *c != ')').collect();
            word.push_str(&substitute(&command, vars, clock)?);
            return Ok(());
        }
        let braced = chars.peek() == Some(&'{');
        if braced {
            chars.next();
        }
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if braced {
            chars.next();
        }
        match vars.get(&name) {
            Some(value) => {
                word.push_str(value);
                Ok(())
            }
            None => Err(format!("variable `${name}` is used before it is saved")),
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    word.push(c);
                }
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(next) = chars.next() {
                                word.push(next);
                            }
                        }
                        '$' => expand(&mut chars, &mut word)?,
                        _ => word.push(c),
                    }
                }
            }
            '$' => {
                in_word = true;
                expand(&mut chars, &mut word)?;
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            _ => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        out.push(word);
    }
    Ok(out)
}

/// Lệnh `curl` đã đọc.
#[derive(Debug, Default)]
struct Curl {
    method: Option<String>,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    json: bool,
}

fn curl(script: &str, vars: &HashMap<String, String>, clock: &TotpClock) -> Result<Curl, String> {
    let command: String = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| line.strip_suffix('\\').unwrap_or(line))
        .collect::<Vec<_>>()
        .join(" ");
    let words = words(&command, vars, clock)?;
    let mut words = words.iter();
    if words.next().map(String::as_str) != Some("curl") {
        return Err("the block must hold one `curl` command".to_owned());
    }
    let mut parsed = Curl::default();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-sS" | "-s" | "-S" | "-i" | "--fail-with-body" => {}
            "-X" => parsed.method = words.next().cloned(),
            "-H" => {
                let header = words.next().ok_or("-H needs a value")?;
                let (name, value) = header.split_once(':').ok_or("a header is `Name: value`")?;
                parsed.headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
            "--json" => {
                parsed.body =
                    Some(words.next().ok_or("--json needs a value")?.clone().into_bytes());
                parsed.json = true;
            }
            "--data-binary" => {
                let file = words.next().ok_or("--data-binary needs a value")?;
                let file = file.strip_prefix('@').ok_or("--data-binary takes @<file>")?;
                let path = guides_dir().join("files").join(file);
                parsed.body =
                    Some(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?);
            }
            url if parsed.url.is_empty() && url.starts_with('/') => parsed.url = url.to_owned(),
            other => return Err(format!("`{other}` is not part of the narrow curl form")),
        }
    }
    if parsed.url.is_empty() {
        return Err("no \"$API/…\" address".to_owned());
    }
    Ok(parsed)
}

/// Dòng `# key: value` của khối.
fn directives<'a>(script: &'a str, key: &str) -> Vec<&'a str> {
    script
        .lines()
        .filter_map(|line| line.trim().strip_prefix(&format!("# {key}:")).map(str::trim))
        .collect()
}

/// Giá trị theo đường `.data.items.0.id`.
fn pick<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.trim_start_matches('.').split('.').filter(|part| !part.is_empty()).try_fold(
        value,
        |current, part| match part.parse::<usize>() {
            Ok(index) => current.get(index),
            Err(_) => current.get(part),
        },
    )
}

/// Hướng dẫn cần nhiều khách (`AUTOXIDE_TENANCY_MODE=multi`, tenant `shop` với admin ở đó); các hướng dẫn
/// khác chạy một khách như trước.
const MULTI_TENANT_GUIDES: &[&str] = &["sandbox.md"];

/// Ứng dụng của một hướng dẫn: mọi module, tài khoản quản trị đã bật TOTP (ở `shop` khi `multi`); trả cả secret TOTP.
async fn app(test: &TestDatabase, multi: bool) -> (TestApp, String) {
    let dir = std::env::temp_dir().join(format!("autoxide-guides-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
    if multi {
        builder = builder.tenant("shop");
    }
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let tenant = if multi {
        app.tenant("shop").await.unwrap()
    } else {
        TenantContext::default_on(app.database().clone())
    };
    let account = NewAccount::new(ADMIN_EMAIL.to_owned(), "Admin".to_owned())
        .password(Some(ADMIN_PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
    let slug = tenant.slug().to_owned();
    let post = async |path: &str, token: Option<&str>, body: Value| {
        let mut request = app.post(path).header("autoxide-tenant", &slug).json(body);
        if let Some(token) = token {
            request = request.token(token);
        }
        let answer = request.send().await.unwrap();
        (answer.status_code().as_u16(), answer.json())
    };
    let secret = super::usable::kit::turn_on_totp(&post, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    (app, secret)
}

/// Worker và dispatcher của server chạy giữa các request (job sao cấu hình của sandbox, event làm nó `active`):
/// chạy tới khi hết việc, trước mỗi bước.
async fn settle(app: &TestApp) -> Result<(), String> {
    let worker = app.modules().worker(8).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let ran = worker.run_once().await.map_err(|error| error.to_string())?;
        let delivered = dispatcher.run_once().await.map_err(|error| error.to_string())?;
        if ran == 0 && delivered == 0 {
            break;
        }
    }
    Ok(())
}

async fn run_guide(test: &TestDatabase, path: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(path).unwrap();
    let guide = path.file_name().unwrap().to_string_lossy().into_owned();
    let (app, secret) = app(test, MULTI_TENANT_GUIDES.contains(&guide.as_str())).await;
    let mut vars =
        HashMap::from([("API".to_owned(), String::new()), ("TOTP_SECRET".to_owned(), secret)]);
    // Mã xác nhận lúc bật TOTP đã dùng bước trước bước hiện tại (`kit::turn_on_totp`).
    let clock = TotpClock::default();
    clock.last_step.set(super::usable::kit::unix_now() / 30 - 1);
    let steps = steps(&text);
    for step in &steps {
        let here = format!("{guide}, example `{}`", step.name);
        settle(&app).await.map_err(|error| format!("{here}: {error}"))?;
        let parsed =
            curl(&step.script, &vars, &clock).map_err(|error| format!("{here}: {error}"))?;
        let method = parsed.method.clone().unwrap_or_else(|| {
            if parsed.body.is_some() { "POST".to_owned() } else { "GET".to_owned() }
        });
        let expected: Option<u16> =
            directives(&step.script, "expect").first().map(|code| code.parse().unwrap());
        let mut request = app.request(Method::from_name(&method).unwrap(), &parsed.url);
        if parsed.json {
            request = request.header("content-type", "application/json");
        }
        for (name, value) in &parsed.headers {
            request = request.header(name, value);
        }
        if let Some(body) = parsed.body.clone() {
            request = request.bytes(body);
        }
        // 304 không khai trong tài liệu của từng endpoint (lớp HTTP của kernel trả cho mọi `GET`
        // có `ETag`): không kiểm theo hợp đồng.
        if expected == Some(304) {
            request = request.unchecked();
        }
        let answer = request.send().await.map_err(|error| format!("{here}: {error}"))?;
        let status = answer.status_code().as_u16();
        let ok = match expected {
            Some(code) => status == code,
            None => (200..300).contains(&status),
        };
        if !ok {
            return Err(format!(
                "{here}: answered {status}, expected {}: {}",
                expected.map_or_else(|| "2xx".to_owned(), |code| code.to_string()),
                answer.text()
            ));
        }
        for header in directives(&step.script, "expect-header") {
            let (name, value) = header.split_once(':').unwrap();
            let got = answer.header(name.trim());
            if got != value.trim() {
                return Err(format!(
                    "{here}: header `{}` is `{got}`, not `{}`",
                    name.trim(),
                    value.trim()
                ));
            }
        }
        let json = answer.json();
        for save in directives(&step.script, "save") {
            let (name, source) = save.split_once('=').unwrap();
            let value = match source.strip_prefix("header:") {
                Some(header) => answer.header(header).to_owned(),
                None => match pick(&json, source) {
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                    None => return Err(format!("{here}: the answer has no `{source}`: {json}")),
                },
            };
            vars.insert(name.trim().to_owned(), value);
        }
    }
    Ok(steps.len())
}

/// Mọi ví dụ `curl` của `docs/guides/*.md` chạy được, theo thứ tự, trên database gate đang chọn —
/// mỗi hướng dẫn một database trống.
#[tokio::test]
async fn moi_vi_du_curl_cua_huong_dan_chay_duoc() {
    let mut total = 0;
    for path in guides() {
        let ran = TestDatabase::run(async |test| run_guide(test, &path).await).await.unwrap();
        total += ran.unwrap();
    }
    assert!(total >= 20, "only {total} examples ran");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tach_tu_theo_luat_shell() {
        let vars =
            HashMap::from([("API".to_owned(), String::new()), ("T".to_owned(), "abc".to_owned())]);
        let line = r#"curl -sS "$API/x" -H "Authorization: Bearer $T" --json '{"t":"'"$T"'"}'"#;
        assert_eq!(
            words(line, &vars, &TotpClock::default()).unwrap(),
            ["curl", "-sS", "/x", "-H", "Authorization: Bearer abc", "--json", r#"{"t":"abc"}"#]
        );
        let clock = TotpClock::default();
        assert!(words("curl $NOPE", &vars, &clock).is_err());
        assert!(words("curl $(rm -rf x)", &vars, &clock).is_err());
        let parsed = curl(
            "curl -sS -X DELETE \"$API/a/$T\" \\\n  -H 'If-Match: *'\n# expect: 204\n",
            &vars,
            &clock,
        )
        .unwrap();
        assert_eq!((parsed.method.as_deref(), parsed.url.as_str()), (Some("DELETE"), "/a/abc"));
        assert_eq!(parsed.headers, [("If-Match".to_owned(), "*".to_owned())]);
    }

    #[test]
    fn doc_buoc_va_lay_gia_tri() {
        let text = "<!-- example: login -->\n```bash\ncurl -sS \"$API/x\"\n# save: T=.data.items.0.id\n```\n```bash\ncurl ignored\n```\n";
        let found = steps(text);
        assert_eq!(found.len(), 1);
        assert_eq!(directives(&found[0].script, "save"), ["T=.data.items.0.id"]);
        let value = serde_json::json!({"data": {"items": [{"id": "x"}]}});
        assert_eq!(pick(&value, ".data.items.0.id"), Some(&Value::String("x".to_owned())));
    }
}
