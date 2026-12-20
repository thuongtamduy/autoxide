// Dọn chia sẻ khi bản ghi hay chủ thể biến mất (xoá bản ghi, xoá người dùng / role / nút / key, xoay key). Tách khỏi
// `shares.rs` theo trách nhiệm.
//
// Kết thúc (`ended_at`) thay vì xoá khi người được chia còn thiết bị cần biết để bỏ bản ghi (sync ngoại tuyến đọc dòng
// đã kết thúc, `SyncLog::changes`); worker dọn sau hạn giữ của sync. Dòng đã kết thúc không giữ người chia
// (`granted_by` = UUID rỗng): xoá tài khoản người chia không để lại id của họ. Chủ thể bị xoá thì xoá thẳng: người dùng /
// key không còn thiết bị đồng bộ được; thành viên cũ của role / nút không còn mang chủ thể đó nên không tìm lại được
// dòng (mất phạm vi — giới hạn ghi ở `docs/DECISIONS.md`).

use uuid::Uuid;

use super::Shares;
use crate::access::share::ShareRow;
use crate::access::{ShareKind, ShareSubject};
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

impl Shares {
    /// Deletes the shares (every tenant) of `database` that ended before `before` (the sync retention period).
    pub(crate) async fn purge_ended(
        database: &crate::database::Database,
        before: Timestamp,
    ) -> Result<u64, Error> {
        use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
        // tenant-scope: worker dọn dòng đã kết thúc của mọi khách trên database này.
        let old = Condition::all()
            .add(Expr::col(Alias::new("ended_at")).lt(sea_orm::Value::from(before)));
        crate::db::delete_in_batches(database.write(), crate::access::share::TABLE, &["id"], old)
            .await
    }

    /// Ends every share of record `id` of kind `kind` (call it in the transaction that deletes the record); the
    /// subjects' devices then drop the record on their next offline sync.
    pub async fn forget_object(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        kind: &ShareKind,
        id: Uuid,
    ) -> Result<(), Error> {
        let live = || {
            crate::db::Cond::all()
                .with(ShareRow::OBJECT_KIND.eq(kind.name().to_owned()))
                .with(ShareRow::OBJECT_ID.eq(id))
                .with(ShareRow::ENDED_AT.is_null())
        };
        end_live(transaction, live).await?;
        Ok(())
    }

    /// Shortens every share to subject `subject` so it ends at `until` at the latest (an API key replaced by a
    /// rotation: its records end with it).
    pub async fn expire_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
        until: Timestamp,
    ) -> Result<(), Error> {
        transaction
            .update::<ShareRow>()
            .set(ShareRow::EXPIRES_AT, Some(until))
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .filter(
                crate::db::Cond::any()
                    .with(ShareRow::EXPIRES_AT.is_null())
                    .with(ShareRow::EXPIRES_AT.gt(Some(until))),
            )
            .exec()
            .await?;
        Ok(())
    }

    /// Removes every share to subject `subject` (a deleted user, role, unit or API key), ended ones included.
    pub async fn forget_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
    ) -> Result<(), Error> {
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .exec()
            .await?;
        Ok(())
    }

    /// Withdraws every share `user` made through temporary access (an activated eligible role, see
    /// [`Principal::with_temporary_access`](crate::access::Principal::with_temporary_access)): call it in the
    /// transaction that ends that access before its time (revoked, deactivated). Shares made then already end with the
    /// access, so only an early end needs this. All of them go, also those made while another temporary access of the
    /// same person still runs (which part of their access a share came from is not known: closed rather than open).
    /// Records `kernel.share_revoked` for each, with `actor` (who ended the access). Returns how many were withdrawn.
    pub async fn withdraw_temporary(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        actor: crate::event::Actor,
        user: Uuid,
    ) -> Result<u64, Error> {
        let live = || {
            crate::db::Cond::all()
                .with(ShareRow::GRANTED_BY.eq(user))
                .with(ShareRow::TEMPORARY_UNTIL.is_not_null())
                .with(ShareRow::ENDED_AT.is_null())
        };
        // Event ghi theo đúng các dòng câu UPDATE đã kết thúc (`returning`): dòng vừa được chia lại bằng quyền thường
        // trực giữa lúc đọc và lúc ghi không bị ghi nhầm là đã rút, dòng mới thêm cũng không thiếu event.
        let rows = end_live(transaction, live).await?;
        for row in &rows {
            self.outbox
                .record(
                    transaction,
                    tenant,
                    actor,
                    Some(format!("{}:{}", row.object_kind, row.object_id)),
                    &super::Revoked(super::changed(&super::Share::from(row.clone()))),
                )
                .await?;
        }
        Ok(rows.len() as u64)
    }
}

// Kết thúc các chia sẻ còn sống khớp `live()` trong `transaction`; trả các dòng đã kết thúc (sau khi ghi).
//
// Khoá các dòng trước theo thứ tự id (`ORDER BY id FOR UPDATE`) rồi mới UPDATE: hai lần kết thúc chồng nhau theo hai
// trục khác nhau (theo bản ghi khi purge, theo người chia khi rút quyền tạm) khoá cùng thứ tự nên không deadlock trên
// Postgres; UPDATE nhiều dòng trần khoá theo thứ tự quét index, mỗi bên một kiểu. SQLite khoá cả database, không lo.
async fn end_live(
    transaction: &crate::db::TenantTx,
    live: impl Fn() -> crate::db::Cond<ShareRow>,
) -> Result<Vec<ShareRow>, Error> {
    let locked =
        transaction.find::<ShareRow>().filter(live()).order_asc(ShareRow::ID).for_update().all().await?;
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    transaction
        .update::<ShareRow>()
        .set(ShareRow::ENDED_AT, Some(Timestamp::now()))
        .set(ShareRow::GRANTED_BY, Uuid::nil())
        .filter(live())
        .returning()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{Permission, ShareRelation};
    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;

    const MANAGE: Permission = Permission::new("probe.write", "Edit.");
    const KIND: ShareKind =
        ShareKind::new("probe.item", MANAGE, &[ShareRelation::new("viewer", &[])]);

    fn row(tenant: &TenantContext, object: Uuid, subject: ShareSubject) -> ShareRow {
        ShareRow {
            id: Uuid::now_v7(),
            tenant_id: crate::db::TenantKey::new(tenant.id()),
            object_kind: KIND.name().to_owned(),
            object_id: object,
            subject_kind: subject.kind().to_owned(),
            subject_id: subject.id(),
            relation: "viewer".to_owned(),
            expires_at: None,
            granted_by: Uuid::now_v7(),
            created_at: Timestamp::now(),
            temporary_until: None,
            ended_at: None,
        }
    }

    // Chủ thể bị xoá (người dùng, role): xoá thẳng. Xoá bản ghi: kết thúc, không giữ người chia. Worker dọn đúng dòng
    // đã kết thúc quá hạn giữ — cả SQLite và Postgres.
    // Database đã chạy migration của kernel, và khách mặc định trên đó.
    async fn kernel_database(url: &str) -> (Database, TenantContext) {
        let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let tenant = TenantContext::default_on(database.clone());
        (database, tenant)
    }

    #[tokio::test]
    async fn ket_thuc_chia_se_roi_don_sau_han_giu() {
        TestDatabase::run(async |test| {
            let (database, tenant) = kernel_database(test.url()).await;
            let (kept, gone) = (Uuid::now_v7(), Uuid::now_v7());
            let role = ShareSubject::Role(Uuid::now_v7());
            let user = ShareSubject::User(Uuid::now_v7());
            let write = tenant.db().begin_write().await.unwrap();
            for row in [
                row(&tenant, kept, role),
                row(&tenant, kept, user),
                row(&tenant, kept, ShareSubject::User(Uuid::now_v7())),
                row(&tenant, gone, ShareSubject::User(Uuid::now_v7())),
            ] {
                write.insert(row).exec().await.unwrap();
            }
            Shares::forget_subject(&write, &tenant, role).await.unwrap();
            Shares::forget_subject(&write, &tenant, user).await.unwrap();
            Shares::forget_object(&write, &tenant, &KIND, gone).await.unwrap();
            write.commit().await.unwrap();

            let rows = tenant.db().read_latest().find::<ShareRow>().all().await.unwrap();
            let ended = |object: Uuid| {
                rows.iter().filter(|row| row.object_id == object && row.ended_at.is_some()).count()
            };
            assert_eq!(rows.len(), 2, "the deleted user's and role's shares are gone: {rows:?}");
            assert_eq!((ended(kept), ended(gone)), (0, 1), "{rows:?}");
            // Dòng đã kết thúc không giữ người chia.
            assert!(
                rows.iter().filter(|row| row.ended_at.is_some()).all(|row| row.granted_by.is_nil())
            );

            // Còn trong hạn giữ: không dọn; quá hạn: dọn đúng hai dòng đã kết thúc.
            let hour = jiff::SignedDuration::from_hours(1);
            assert_eq!(Shares::purge_ended(&database, Timestamp::now() - hour).await.unwrap(), 0);
            assert_eq!(Shares::purge_ended(&database, Timestamp::now() + hour).await.unwrap(), 1);
            let left = tenant.db().read_latest().find::<ShareRow>().all().await.unwrap();
            assert_eq!(left.len(), 1);
            assert!(left[0].ended_at.is_none());
        })
        .await
        .unwrap();
    }

    // Chia lại dùng dòng đã kết thúc ĐỒNG THỜI với worker dọn dòng đó: lượt chia báo thành công thì chia sẻ còn hiệu
    // lực sau cả hai (worker không xoá dòng vừa được dùng lại); không thì lượt chia nhận `kernel.share_busy` (gửi lại
    // là xong) và dòng đã bị dọn — cả SQLite và Postgres.
    #[tokio::test]
    async fn chia_lai_dong_thoi_voi_don_dong_da_ket_thuc() {
        TestDatabase::run(async |test| {
            let (database, tenant) = kernel_database(test.url()).await;
            let hour = jiff::SignedDuration::from_hours(1);
            for _ in 0..20 {
                let (object, subject) = (Uuid::now_v7(), ShareSubject::User(Uuid::now_v7()));
                let mut ended = row(&tenant, object, subject);
                ended.ended_at = Some(Timestamp::now() - hour - hour);
                ended.granted_by = Uuid::nil();
                let write = tenant.db().begin_write().await.unwrap();
                write.insert(ended).exec().await.unwrap();
                write.commit().await.unwrap();

                let granting = super::super::Granting {
                    expires_at: None,
                    by: Uuid::now_v7(),
                    temporary_until: None,
                };
                let share = async {
                    let write = tenant.db().begin_write().await?;
                    let shared = super::super::upsert(
                        &write, &tenant, &KIND, object, subject, "viewer", granting,
                    )
                    .await?;
                    write.commit().await?;
                    Ok::<_, Error>(shared)
                };
                let purge = Shares::purge_ended(&database, Timestamp::now() - hour);
                let (shared, purged) = tokio::join!(share, purge);
                purged.unwrap();
                let live = tenant
                    .db()
                    .read_latest()
                    .find::<ShareRow>()
                    .filter(ShareRow::OBJECT_ID.eq(object))
                    .filter(ShareRow::ENDED_AT.is_null())
                    .count()
                    .await
                    .unwrap();
                match shared {
                    Ok(upserted) => {
                        assert!(upserted.created && live == 1, "reused row lost: {live}")
                    }
                    Err(error) => {
                        assert_eq!(error.code(), "kernel.share_busy", "{error:?}");
                        assert_eq!(live, 0);
                    }
                }
            }
        })
        .await
        .unwrap();
    }
}
