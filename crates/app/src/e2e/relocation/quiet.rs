//! Chờ hàng đợi của khách yên trước một lượt tách / gộp.

use super::*;

/// Lịch mỗi khách một job, rải giờ chạy (`Schedule::spread_over`): bảng job và loại job.
const SPREAD: [(&str, &str); 2] =
    [("audit_jobs", "audit.scheduled_check"), ("privacy_jobs", "privacy.forget_gone")];

/// Trước mọi lượt tách / gộp: chạy việc đến hạn và việc lịch đã xếp cho đêm nay, rồi các khách của lượt không được còn job
/// hẹn trong 10 phút tới. Job như vậy tới hạn giữa lúc lượt chờ hàng đợi mà test không có worker: lượt hết giờ, chỉ trên
/// máy chậm. Đỏ ngay ở đây và nêu tên job.
pub(super) async fn quiet(app: &TestApp, slugs: &[&str]) {
    settle(app).await;
    // Lịch theo khách rải giờ chạy theo ID khách (ngẫu nhiên), nên có lần rơi đúng vào 10 phút tới: chạy nốt ngay.
    for slug in slugs {
        let tenant = tenant(app, slug).await;
        for (jobs, kind) in SPREAD {
            let update = Query::update()
                .table(Alias::new(jobs))
                .value(Alias::new("run_at"), Timestamp::now())
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                .and_where(Expr::col(Alias::new("kind")).eq(kind))
                .and_where(Expr::col(Alias::new("completed_at")).is_null())
                .and_where(Expr::col(Alias::new("failed_at")).is_null())
                .to_owned();
            tenant.database().write().execute(&update).await.unwrap();
        }
    }
    settle(app).await;
    let soon = Timestamp::now() + autoxide_kernel::time::Duration::from_mins(10);
    for slug in slugs {
        let tenant = tenant(app, slug).await;
        let database = tenant.database();
        let snapshot =
            autoxide_testkit::schema_snapshot_where(database, |name| name.ends_with("_jobs"))
                .await
                .unwrap();
        for table in snapshot.tables {
            // Sổ của migration cũng có đuôi `_jobs` nhưng không phải hàng đợi.
            if !table.columns.iter().any(|column| column.name == "run_at") {
                continue;
            }
            let select = Query::select()
                .column(Alias::new("kind"))
                .from(Alias::new(table.name))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                .and_where(Expr::col(Alias::new("completed_at")).is_null())
                .and_where(Expr::col(Alias::new("failed_at")).is_null())
                .and_where(Expr::col(Alias::new("run_at")).lte(soon))
                .to_owned();
            let rows = database.write().query_all(&select).await.unwrap();
            let kinds: Vec<String> =
                rows.iter().map(|row| row.try_get("", "kind").unwrap()).collect();
            assert_eq!(
                kinds,
                Vec::<String>::new(),
                "jobs of `{slug}` due soon, before a split / merge"
            );
        }
    }
}

/// Bỏ job chạy tiếp lượt (cho lệnh bị đóng sau khi đóng băng): bài cho đồng hồ chạy giữa các bước tự chạy từng bước.
pub(super) async fn without_job(app: &TestApp) {
    let jobs = Query::delete()
        .from_table(Alias::new("kernel_jobs"))
        .and_where(Expr::col(Alias::new("kind")).eq("kernel.relocate"))
        .to_owned();
    app.database().write().execute(&jobs).await.unwrap();
}
