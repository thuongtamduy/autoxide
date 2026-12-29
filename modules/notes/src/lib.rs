//! Module mẫu `notes`: ghi chú cá nhân.
//!
//! Đây là KHUÔN cho module về sau, dùng các phần của hợp đồng module mà một module ghi chú cần: migration,
//! cấu hình (`config.rs`), permission, service, REST + OpenAPI, event (vào audit log), tool MCP, bản dịch, và
//! trait công bố cho module khác. Phần khuôn không minh hoạ (`require`, quan hệ GraphQL) nằm ở mục
//! "What `notes` leaves out" của `docs/MODULE_GUIDE.md`. Không đăng ký sẵn trong binary — core trung lập với
//! nghiệp vụ. Cách tạo module mới từ khuôn này: `docs/MODULE_GUIDE.md`.

pub mod api;
mod config;
mod content;
mod entity;
mod events;
mod export;
mod figures;
mod find;
mod http;
mod import;
mod listing;
mod migration;
mod permissions;
mod personal;
mod service;
mod tools;

#[cfg(test)]
mod agent_tests;
#[cfg(test)]
mod branch_tests;
#[cfg(test)]
mod content_tests;
#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod figures_tests;
#[cfg(test)]
mod find_tests;
#[cfg(test)]
mod flag_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod list_cost_tests;
#[cfg(test)]
mod list_plan_tests;
#[cfg(test)]
mod list_tests;
#[cfg(test)]
mod personal_tests;
#[cfg(test)]
mod share_plan_tests;
#[cfg(test)]
mod share_sync_tests;
#[cfg(test)]
mod share_tests;
#[cfg(test)]
mod sync_cursor_tests;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tenancy_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trash_tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::trash::Trash;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::figures::FigureSource;
use autoxide_kernel::find::FinderSource;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy};
use autoxide_kernel::tenancy::CrossTenant;
// Nâng cao, hạng thử nghiệm (feature `unstable`): dời / tách dữ liệu khách theo đơn vị (docs/MODULE_GUIDE.md, "Experimental parts of the sample").
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::content::ContentSource;

use crate::service::NoteService;

/// Module `notes`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    NotesModule { body_max: config::BODY_CEILING }
}

struct NotesModule {
    /// Độ dài tối đa của nội dung: đọc ở `configure`, dùng ở `start`.
    body_max: usize,
}

/// Job dọn thùng rác (cũng là tên lịch, chạy hằng ngày): xoá vĩnh viễn ghi chú nằm trong thùng rác quá
/// `AUTOXIDE_TRASH_RETENTION_DAYS` ngày.
const PURGE_TRASH: &str = "notes.purge_trash";

/// Job dọn thùng rác quét ghi chú quá hạn của mọi khách trên một database, rồi xoá ở đúng khách của từng ghi chú.
const PURGE_TRASH_REASON: CrossTenant = CrossTenant::new(
    "notes.purge_trash",
    "The trash purge (one job per database) finds the notes of every tenant kept in the trash past the retention \
     period, then deletes each one for good in the tenant it belongs to.",
);

// Hợp đồng module: `manifest` khai mọi thứ biết được khi chưa khởi động, `start` dựng
// service rồi đăng ký những gì cần service (route, tool MCP, đăng ký nhận event, trait cho module khác).
impl Module for NotesModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "notes",
            "Sample module: personal notes, the template for new modules.",
        )
        // `migration::all` là con trỏ hàm: kernel tự gọi khi cần, manifest vẫn rẻ để dựng lại.
        .migrations(migration::all)
        .records([autoxide_kernel::db::RecordInfo::of::<entity::Note>()])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        // Ghi chú là dữ liệu cá nhân (nội dung người dùng tự viết): khai loại dữ liệu và thời hạn lưu để bản xuất dữ liệu
        // và danh mục lưu trữ của kernel nói đúng. Ghi chú giữ tới khi người dùng xoá hay tài khoản bị xoá (khi đó
        // `USER_DELETED` xoá hết); ghi chú trong thùng rác nằm thêm tới hạn của thùng rác rồi mới xoá hẳn.
        .retention([RetentionPolicy::new(
            "notes.notes",
            "Notes (title and text, written by the user): kept until the user deletes them or the account is \
             deleted. A deleted note stays in the trash, restorable, for `AUTOXIDE_TRASH_RETENTION_DAYS` days \
             (30 by default) before a daily job deletes it for good.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        )])
        .limits([service::NOTES_LIMIT])
        // Feature flag: tính năng thử nghiệm bật cho vài khách hay một phần người dùng trước (khác gói ở `limits`).
        .flags([service::NOTE_STATS])
        // Nhập hàng loạt từ CSV / Excel qua `/api/v1/kernel/imports`: khai cột ở đây, phần kiểm và ghi đăng ký ở `start`.
        .importers([import::NOTES_IMPORT])
        // Xuất ra CSV chạy nền qua `/api/v1/kernel/exports`: khai cột ở đây, phần đọc từng trang đăng ký ở `start`.
        .exporters([export::NOTES_EXPORT])
        // Thùng rác: job dọn hằng ngày (kernel cài sẵn), với lý do xuyên khách của nó.
        .schedules([Trash::schedule(PURGE_TRASH)])
        .cross_tenant([PURGE_TRASH_REASON])
        // Tách / gộp khách: mỗi bảng cấp khách của module khai cách nó đi theo khi một nhánh của cây tổ
        // chức tách thành khách riêng, hay một khách gộp vào khách khác. Thiếu khai một bảng mà kernel không chắc (không
        // có `org_id`) thì không khách nào tách / gộp được (`tenancy.relocation_table_undeclared`). Bảng con, bảng nối,
        // bảng một dòng mỗi khách: xem `docs/MODULE_GUIDE.md`, "Splitting and merging tenants".
        // - `notes_note`: ghi chú thuộc một nút (`org_id`): đi theo nhánh chứa nút đó; ghi chú ở nút ngoài nhánh ở lại.
        // - `notes_changes` (luồng thay đổi cho app ngoại tuyến): mỗi dòng mang `org_id` của ghi chú lúc đổi, nên đi
        //   cùng ghi chú, giữ nguyên ID. Khi tách, thiết bị của khách mới (chưa có con trỏ) đọc được lịch sử ghi chú
        //   của mình. Tách / gộp ghi một mốc vào luồng của khách nguồn và
        //   khách nhận: thiết bị có con trỏ cũ hơn mốc nhận 410 `sync_cursor_expired` và tải lại từ đầu.
        // - `notes_events` (outbox) không cần khai: kernel nhận ra hàng đợi qua cột, chờ nó giao hết trước khi chép.
        .relocation(Relocation::new().by_org(&["notes_note", "notes_changes"]))
        // Ghi chú đồng bộ được với app ngoại tuyến: luồng thay đổi ở `GET /api/v1/notes/changes`, ghi
        // qua lô `POST /api/v1/kernel/sync/batch`. Đồng bộ còn ở hạng thử nghiệm nên khai trong `unstable`.
        .unstable(|unstable| {
            unstable
                .sync_resources([service::NOTES_SYNC])
                // Trường nào bộ quét nội dung (module ở repo riêng) được đọc; phần nạp đăng ký ở `start`.
                .content(content::KINDS.iter().copied(), content::FIELDS.iter().copied())
        })
    }

    // `configure` chạy trước `start`: đọc biến cấu hình của module ở đây, lỗi thì khởi động báo nêu tên biến.
    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.body_max = config::read_body_max(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let trash: Trash = context.kernel()?;
        let service = Arc::new(
            NoteService::new(
                context.kernel()?,
                context.kernel()?,
                context.kernel()?,
                trash.clone(),
            )
            .with_flags(context.kernel()?)
            .with_body_max(self.body_max),
        );
        // Job dọn thùng rác của kernel: tìm ghi chú quá hạn rồi gọi `Purge` của service ở khách của từng ghi chú.
        context.job(trash.purge_job::<entity::Note>(
            PURGE_TRASH,
            PURGE_TRASH_REASON,
            service.clone(),
        ))?;
        context.usage_counter(&service::NOTES_LIMIT, Arc::new(service::NoteCounter))?;
        // `Arc<NoteService>` tự đổi thành `Arc<dyn Notes>` / `Arc<dyn PersonalData>`…: bên nhận chỉ thấy trait.
        // `contribute::<dyn …>`: một cách cắm vào mọi điểm mở rộng của kernel (dữ liệu cá nhân, seed cho khách mới,
        // hộp việc…); kernel nhận ra trait và gửi vào đúng chỗ.
        context.contribute::<dyn PersonalData>(service.clone())?;
        // Con số của module trên trang tổng quan (`GET /api/v1/kernel/figures`).
        context.contribute::<dyn FigureSource>(Arc::new(figures::NoteCount))?;
        // Tìm ghi chú từ ô tìm chung (`GET /api/v1/kernel/find`).
        context.contribute::<dyn FinderSource>(Arc::new(find::NoteFinder))?;
        // Nội dung ghi chú cho bộ quét, theo đúng phần khai trong `manifest`.
        context.contribute::<dyn ContentSource>(Arc::new(content::NoteContent))?;
        // Tài khoản bị xoá: xoá ghi chú của người đó.
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        // Ghi chú chia sẻ được: `POST /api/v1/kernel/shares` với `object_kind = notes.note`.
        context.shareable(permissions::NOTE_SHARES, service.clone())?;
        context.import_handler(
            &import::NOTES_IMPORT,
            Arc::new(import::NotesImport(service.clone())),
        )?;
        context.export_handler(
            &export::NOTES_EXPORT,
            Arc::new(export::NotesExport(service.clone())),
        )?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Notes>(service)
    }

    // Chế độ "nghỉ": module có trong chương trình nhưng đang tắt
    // vẫn xuất và xoá ghi chú của người dùng — mẫu cho module khác giữ dữ liệu cá nhân.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        let part = Arc::new(service::DormantNotes { sync: context.sync_log() });
        context.personal_data(part.clone())?;
        context.on_user_deleted(part)
    }
}
