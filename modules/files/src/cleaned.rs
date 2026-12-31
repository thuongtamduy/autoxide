//! Bản sạch của ảnh: ảnh gốc bỏ mọi metadata (EXIF, XMP, IPTC, chú thích, dữ liệu nối sau ảnh), vì trong đó có nơi chụp. Mọi
//! đường mà người chưa đăng nhập mở được phát bản này; bản gốc giữ nguyên cho người có quyền tải (`downloads.rs`).
//!
//! - Không giải nén, không mã hoá lại điểm ảnh: chất lượng không đổi. Hướng xoay và hồ sơ màu ICC được giữ.
//! - Dựng lúc phát từ bản gốc ([`Plan`]: mảnh nào của bản gốc được giữ, byte nào thay), không lưu bản thứ hai: file công khai
//!   từ trước cũng được bảo vệ, không tốn hạn mức, không có gì phải dọn. Lần phát đầu của mỗi ảnh ở mỗi tiến trình đọc qua
//!   ảnh một lần, ở một task sống lâu hơn request ([`lasting`]); danh sách mảnh được nhớ lại ([`Plans`]).
//! - Đầu vào là file của người lạ: chỉ giữ phần biết là cần (danh sách cho phép, không phải danh sách cấm); file hỏng, vượt
//!   giới hạn, hay ảnh loại không hỗ trợ thì từ chối (`files.location_not_removable`), không bao giờ phát bản gốc thay.
//! - Mọi vòng lặp trên nội dung trừ vào một ngân sách công việc và nhường thread đều đặn ([`Reader::spend`]).
//! - Video, PDF, tài liệu văn phòng, bản vẽ (DWG, DXF, DjVu) đi nguyên: chúng cũng có thể mang vị trí, nhưng không thuộc việc
//!   này.

pub(crate) mod boxes;
pub(crate) mod bytes;
mod embedded;
pub(crate) mod exif;
mod film;
mod gif;
mod icon;
mod jpeg;
mod lasting;
mod plan;
mod png;
mod reader;
mod svg;
mod tiff;
mod webp;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use sha2::{Digest as _, Sha256};
use tokio::sync::Semaphore;
use uuid::Uuid;

use self::lasting::{Lasting, Leftover};
pub(crate) use self::plan::Plan;
pub(crate) use self::reader::{Reader, Step, Stop, refuse};
use crate::entity::FileRow;
use crate::service::FileService;

/// Công việc được làm cho một ảnh ngoài phần tỉ lệ với cỡ của nó ([`work_max`]), tính bằng byte đọc.
const READ_MAX: u64 = 512 * 1024 * 1024;
/// Ảnh tới cỡ này được đọc trọn vào bộ nhớ trước: một request tới S3, dù bộ đọc phải lùi bao nhiêu lần.
const WHOLE_MAX: u64 = 4 * 1024 * 1024;
/// Số ảnh được đọc trọn cùng lúc: chúng nằm trong bộ nhớ suốt lúc chờ nơi lưu. Hết chỗ thì ảnh được đọc dần như ảnh lớn.
static WHOLE: Semaphore = Semaphore::const_new(16);
/// Số byte đầu được xem để nhận ra một SVG không khai là SVG.
const SVG_HEAD: u64 = 64 * 1024;
/// Phiên bản của cách làm sạch, nằm trong `ETag`: đổi byte phát ra thì tăng số này, để cache lấy bản mới.
const VERSION: u32 = 3;
/// Số ảnh được nhớ, và tổng bộ nhớ các bản mô tả của chúng.
const REMEMBERED: usize = 16 * 1024;
const REMEMBERED_WEIGHT: usize = 64 * 1024 * 1024;

/// Cách xử lý một loại nội dung.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Treatment {
    AsIs,
    Image,
    Svg,
    /// Loại không cho biết nội dung (`application/octet-stream`, loại riêng, XML): xem có phải ảnh không.
    Look,
}

fn treatment(content_type: &str) -> Treatment {
    match content_type {
        "image/svg+xml" => Treatment::Svg,
        // Bản vẽ và tài liệu quét đứng dưới `image/`: là tài liệu như PDF, không trình duyệt nào hiện như ảnh.
        "image/vnd.dwg" | "image/vnd.dxf" | "image/vnd.djvu" => Treatment::AsIs,
        kind if kind.starts_with("image/") => Treatment::Image,
        "text/xml" | "application/xml" => Treatment::Look,
        kind if crate::sniff::is_text(kind)
            || kind.starts_with("audio/")
            || kind.starts_with("video/") =>
        {
            Treatment::AsIs
        }
        // Loại nhận bằng chữ ký thì lúc tải lên đã chắc nội dung đúng loại đó.
        "application/octet-stream" => Treatment::Look,
        kind if infer::is_mime_supported(kind) => Treatment::AsIs,
        _ => Treatment::Look,
    }
}

/// Nội dung loại `content_type` có thể mang nơi chụp: phát cho người chưa đăng nhập thì phải qua bản sạch.
pub(crate) fn may_hold_location(content_type: &str) -> bool {
    treatment(content_type) != Treatment::AsIs
}

/// `ETag` của bản sạch của `file`. Băm lại: người lạ không được biết SHA-256 của bản gốc.
pub(crate) fn etag(file: &FileRow) -> String {
    let version = Sha256::digest(format!("cleaned {VERSION} {}", file.sha256));
    format!("\"{}\"", crate::uploads::hex(&version))
}

/// Định dạng ảnh nhận ra từ các byte đầu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Jpeg,
    Png,
    Webp,
    Gif,
    Tiff,
    Heif,
    Jxl,
    /// Dòng mã JPEG XL trần: muốn biết ảnh hết ở đâu, có gì nối sau không, thì phải giải mã nó.
    BareJxl,
    Jp2,
    /// Dòng mã JPEG 2000 trần.
    BareJp2,
    Bitmap,
    Icon,
    /// Nhận ra là ảnh thô hay file của phần mềm vẽ, không làm sạch được.
    Raw,
}

/// `image`: đã khai là ảnh, nên chữ ký chỉ có vài byte cũng đủ tin.
pub(crate) fn format(head: &[u8], image: bool) -> Option<Format> {
    /// Nhãn của HEIC, HEIF, AVIF trong hộp `ftyp`.
    const BRANDS: [&[u8; 4]; 14] = [
        b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"mif2",
        b"msf1", b"miaf", b"avif", b"avis",
    ];
    let at = |start: usize, text: &[u8]| head.get(start..start + text.len()) == Some(text);
    Some(match head {
        _ if at(0, b"\xFF\xD8\xFF") => Format::Jpeg,
        _ if at(0, b"\x89PNG") => Format::Png,
        _ if at(0, b"GIF8") => Format::Gif,
        _ if at(8, b"WEBP") => Format::Webp,
        _ if at(0, b"II*\0") || at(0, b"MM\0*") || at(0, b"II+\0") || at(0, b"MM\0+") => {
            if at(8, b"CR") { Format::Raw } else { Format::Tiff }
        }
        // Ảnh thô của máy ảnh (Fujifilm, Olympus, Panasonic, Canon, Sigma, Minolta) và file GIMP: trình duyệt không biết loại
        // nên hay được khai là `application/octet-stream`.
        _ if at(0, b"FUJIFILMCCD-RAW")
            || at(0, b"IIRO")
            || at(0, b"IIRS")
            || at(0, b"MMOR")
            || at(0, b"IIU\0")
            || at(4, b"ftypcrx ")
            || at(6, b"HEAPCCDR")
            || at(0, b"FOVb")
            || at(0, b"\0MRM")
            || at(0, b"gimp xcf") =>
        {
            Format::Raw
        }
        _ if at(0, b"\0\0\0\x0CJXL ") => Format::Jxl,
        _ if at(0, b"\0\0\0\x0CjP  ") => Format::Jp2,
        _ if at(0, b"\xFF\x4F\xFF\x51") => Format::BareJp2,
        // Nhãn chính hay nhãn tương thích; đã khai là ảnh thì nhãn nào cũng vào đây.
        _ if at(4, b"ftyp")
            && (image
                || head.get(8..).is_some_and(|brands| {
                    brands.as_chunks::<4>().0.iter().any(|brand| BRANDS.contains(&brand))
                })) =>
        {
            Format::Heif
        }
        // Chữ ký ngắn: chỉ tin khi file đã khai là ảnh.
        _ if image && at(0, b"\xFF\x0A") => Format::BareJxl,
        _ if image && at(0, b"BM") => Format::Bitmap,
        _ if image && (at(0, b"\0\0\x01\0") || at(0, b"\0\0\x02\0")) => Format::Icon,
        _ => return None,
    })
}

/// Bản sạch của nội dung `reader` loại `content_type`; `None`: không phải ảnh, phát nguyên. `nested`: độ sâu ảnh nhúng trong
/// SVG.
async fn plan_of(reader: &mut Reader, content_type: &str, nested: usize) -> Step<Option<Plan>> {
    let treatment = treatment(content_type);
    match treatment {
        Treatment::AsIs => return Ok(None),
        Treatment::Svg => return svg::plan(reader, nested).await.map(Some),
        Treatment::Image | Treatment::Look => {}
    }
    reader.seek(0).await?;
    let head = reader.exact(reader.size().min(SVG_HEAD)).await?;
    reader.put_back(head.clone());
    if treatment == Treatment::Look {
        match svg::is_svg(&head) {
            Some(true) => return svg::plan(reader, nested).await.map(Some),
            None if reader.size() > SVG_HEAD => return refuse("its first element comes too late"),
            _ => {}
        }
    }
    let plan = match format(&head, treatment == Treatment::Image) {
        Some(Format::Jpeg) => jpeg::plan(reader).await?,
        Some(Format::Png) => png::plan(reader).await?,
        Some(Format::Webp) => webp::plan(reader).await?,
        Some(Format::Gif) => gif::plan(reader).await?,
        Some(Format::Tiff) => tiff::plan(reader).await?,
        Some(Format::Heif) => boxes::heif(reader).await?,
        Some(Format::Jxl) => boxes::jxl(reader).await?,
        Some(Format::Jp2) => boxes::jp2(reader).await?,
        Some(Format::BareJp2) => boxes::bare_jp2(reader).await?,
        Some(Format::Bitmap) => icon::bitmap(reader).await?,
        Some(Format::Icon) => icon::icon(reader).await?,
        Some(Format::BareJxl) => {
            return refuse(
                "a JPEG XL image has to be in the JPEG XL container, not a bare codestream",
            );
        }
        Some(Format::Raw) => return refuse("camera raw and editor files are not supported"),
        None if treatment == Treatment::Look => return Ok(None),
        None => return refuse("this image type is not supported"),
    };
    Ok(Some(plan))
}

/// Công việc tối đa để dựng bản sạch của một ảnh `size` byte. Theo cỡ: ảnh hợp lệ được đọc không quá hai lượt (tìm cấu trúc, rồi
/// xem trong từng khối ảnh) nên luôn đủ, còn file nhỏ dựng để bắt đọc đi đọc lại thì hết sớm.
fn work_max(size: u64) -> u64 {
    READ_MAX.saturating_add(size.saturating_mul(2))
}

/// Bản sạch của ảnh nằm ở nơi lưu.
async fn build(mut reader: Reader, content_type: &str) -> Step<Option<Plan>> {
    let size = reader.size();
    let room = if size <= WHOLE_MAX { WHOLE.try_acquire().ok() } else { None };
    if room.is_some() {
        reader = Reader::memory(reader.exact(size).await?);
    }
    plan_of(&mut reader.within(work_max(size)), content_type, 0).await
}

/// Kết quả nhớ được của một ảnh: bản sạch, `None` (không phải ảnh), hay lý do không làm được.
type Outcome = Result<Option<Arc<Plan>>, &'static str>;

/// Bản sạch của các ảnh phát ra gần đây, trong bộ nhớ của tiến trình này. Nội dung một file không bao giờ đổi nên không phải
/// xoá mục nào.
#[derive(Debug, Default, Clone)]
pub(crate) struct Plans {
    remembered: Arc<Mutex<Remembered>>,
    leftover: Leftover,
}

type Cell = Arc<Lasting<Outcome>>;
type Key = (TenantId, Uuid);

#[derive(Debug, Default)]
struct Remembered {
    cells: HashMap<Key, Entry>,
    /// Lần dùng cuối của mỗi mục, cũ nhất trước: bỏ mục cũ không phải quét cả bảng trong lúc giữ khoá.
    order: BTreeMap<u64, Key>,
    clock: u64,
    weight: usize,
}

#[derive(Debug, Default)]
struct Entry {
    /// Nhiều request cùng hỏi một ảnh thì ảnh chỉ được đọc một lần.
    cell: Cell,
    used: u64,
    weight: usize,
}

impl Remembered {
    /// Lấy ra các ảnh lâu không dùng nhất cho tới khi vừa chỗ. Ảnh đang được đọc hay chờ (có người khác cùng giữ ô của nó) ở lại:
    /// bỏ nó thì phần đang làm mất người nhận, và lần gọi sau làm lại từ đầu.
    fn trim(&mut self) -> Vec<Entry> {
        let mut gone = Vec::new();
        while self.weight > REMEMBERED_WEIGHT || self.cells.len() > REMEMBERED {
            let idle = |key: &Key| {
                self.cells.get(key).is_none_or(|entry| Arc::strong_count(&entry.cell) == 1)
            };
            let oldest = self.order.iter().find(|(_, key)| idle(key));
            let Some((used, key)) = oldest.map(|(used, key)| (*used, *key)) else { break };
            self.order.remove(&used);
            if let Some(entry) = self.cells.remove(&key) {
                self.weight -= entry.weight;
                gone.push(entry);
            }
        }
        gone
    }
}

impl Plans {
    fn held(&self) -> std::sync::MutexGuard<'_, Remembered> {
        // Khoá bị "nhiễm độc" (một thread panic khi giữ): dữ liệu bên trong vẫn đúng, chỉ là chỗ nhớ.
        self.remembered.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cell(&self, key: Key) -> Cell {
        let mut held = self.held();
        held.clock += 1;
        let clock = held.clock;
        let entry = held.cells.entry(key).or_default();
        let before = std::mem::replace(&mut entry.used, clock);
        let cell = entry.cell.clone();
        held.order.remove(&before);
        held.order.insert(clock, key);
        // Bộ nhớ của ảnh bị bỏ được giải phóng sau khi đã nhả khoá.
        let gone = held.trim();
        drop(held);
        drop(gone);
        cell
    }

    /// Ghi bộ nhớ mà ảnh `key` chiếm, bỏ ảnh cũ cho tới khi vừa.
    fn weigh(&self, key: Key, weight: usize) {
        let mut held = self.held();
        let Some(entry) = held.cells.get_mut(&key) else { return };
        let before = std::mem::replace(&mut entry.weight, weight);
        held.weight = held.weight - before + weight;
        let gone = held.trim();
        drop(held);
        drop(gone);
    }
}

impl FileService {
    /// Bản sạch của `file`; `None`: file không phải ảnh, phát nguyên. Ảnh không làm sạch được: `files.location_not_removable`.
    pub(crate) async fn cleaned(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
    ) -> Result<Option<Arc<Plan>>, Error> {
        if !may_hold_location(&file.content_type) {
            return Ok(None);
        }
        let key = (tenant.id(), file.id);
        let cell = self.plans.cell(key);
        let owner = (tenant.id(), file.owner_id);
        let outcome = cell.get(&self.plans.leftover, owner, || {
            // Chạy ở task riêng nên phải cầm bản của chính nó, không mượn được từ request.
            let (reader, plans) = (self.reader(tenant, file), self.plans.clone());
            let content_type = file.content_type.clone();
            async move {
                match build(reader?, &content_type).await {
                    Ok(plan) => {
                        plans.weigh(key, plan.as_ref().map_or(0, Plan::weight));
                        Ok(Ok(plan.map(Arc::new)))
                    }
                    Err(Stop::Refused(reason)) => Ok(Err(reason)),
                    // Lỗi nơi lưu không được nhớ: lần sau đọc lại.
                    Err(Stop::Failed(error)) => Err(error),
                }
            }
        });
        outcome.await?.map_err(|reason| not_removable(file, reason))
    }

    /// SHA-256 (hex) của bản sạch `plan` của `file`.
    pub(crate) async fn cleaned_sha256(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        plan: &Arc<Plan>,
    ) -> Result<String, Error> {
        if plan.is_whole(u64::try_from(file.size).map_err(Error::internal)?) {
            return Ok(file.sha256.clone());
        }
        let owner = (tenant.id(), file.owner_id);
        plan.sha256(self.reader(tenant, file)?, &self.plans.leftover, owner).await
    }

    pub(crate) fn reader(&self, tenant: &TenantContext, file: &FileRow) -> Result<Reader, Error> {
        let size = u64::try_from(file.size).map_err(Error::internal)?;
        Ok(Reader::stored(self.store(tenant), file.storage_key(), size))
    }
}

fn not_removable(file: &FileRow, reason: &'static str) -> Error {
    Error::conflict(
        "files.location_not_removable",
        "Image `{id}` ({type}) cannot be given to people who are not signed in: where it was taken may be recorded \
         in it, and that cannot be removed from this file ({reason}). Save it as JPEG, PNG, WebP or AVIF and upload \
         that.",
    )
    .with_param("id", file.id)
    .with_param("type", file.content_type.clone())
    .with_param("reason", reason)
}

#[cfg(test)]
mod boxes_tests;

#[cfg(test)]
mod door_tests;

#[cfg(test)]
mod embedded_tests;

#[cfg(test)]
mod limits_tests;

#[cfg(test)]
mod rare_tests;

#[cfg(test)]
pub(crate) mod tests;
