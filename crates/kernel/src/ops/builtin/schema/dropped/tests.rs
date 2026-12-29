// Nâng cấp từ sổ của bản 0.9: dừng khi còn việc chỉ bản 0.9 làm được, giữ lại điều các lượt đã xong còn nói về dữ liệu. Cả SQLite và Postgres.

use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::db::{GlobalTx, SqlQueries as _};
use crate::migration::{Migrator, ModuleMigrations};
use crate::time::{Duration, Timestamp};

use super::super::MAIN_PLACEMENT;

struct Old {
    database: Database,
    migrator: Migrator,
    other: Uuid,
}

impl Old {
    // Database của bản 0.9: mọi migration của kernel trước `m0014`, và một placement `other`.
    async fn new(test: &TestDatabase) -> Self {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        let migrations = crate::ops::builtin::migrations();
        let migrator = Migrator::new(vec![ModuleMigrations::new("kernel", migrations)]).unwrap();
        migrator.up(&database).await.unwrap();
        let old = Old { database, migrator, other: Uuid::now_v7() };
        old.back().await;
        let write = old.write().await;
        let sql = "INSERT INTO kernel_placements (id, name, kind, backend, schema_state, created_at, updated_at) \
                   VALUES (:id, 'other', 'dedicated', 'sqlite', 'ready', :now, :now)";
        let insert = write.sql(sql).bind("id", old.other).bind("now", Timestamp::now());
        insert.execute().await.unwrap();
        write.commit().await.unwrap();
        old
    }

    // Lùi tới trước `m0014` (mọi migration sau nó lùi theo).
    async fn back(&self) {
        let steps = crate::ops::builtin::migrations()
            .iter()
            .rev()
            .position(|migration| migration.name() == "m0014_flat_tenants")
            .unwrap()
            + 1;
        let steps = u32::try_from(steps).unwrap();
        self.migrator.down(&self.database, "kernel", steps).await.unwrap();
    }

    async fn write(&self) -> GlobalTx {
        crate::tenancy::admin::plane(&self.database).begin_write().await.unwrap()
    }

    async fn run(&self, sql: &str) {
        let write = self.write().await;
        write.sql(sql).execute().await.unwrap();
        write.commit().await.unwrap();
    }

    async fn tenant(&self, slug: &str, status: &str) -> Uuid {
        let id = Uuid::now_v7();
        let write = self.write().await;
        let sql = "INSERT INTO kernel_tenants (id, slug, name, status, placement_id, path, created_at, updated_at) \
                   VALUES (:id, :slug, :slug, :status, :place, :path, :now, :now)";
        let insert = write.sql(sql).bind("id", id).bind("slug", slug.to_owned());
        let insert = insert.bind("status", status.to_owned()).bind("now", Timestamp::now());
        let insert = insert.bind("place", MAIN_PLACEMENT);
        insert.bind("path", id.simple().to_string()).execute().await.unwrap();
        write.commit().await.unwrap();
        id
    }

    // Một lượt dời `tenant`, như bản 0.9 ghi.
    async fn moved(&self, tenant: Uuid, ends: (Uuid, Uuid), state: &str, left: (bool, bool)) {
        let write = self.write().await;
        let sql = "INSERT INTO kernel_tenant_moves (id, tenant_id, from_placement_id, to_placement_id, keep_source, \
                   state, tables, error, moving_since, created_at, updated_at, gave_up) \
                   VALUES (:id, :who, :from, :to, :keep, :state, '[]', :error, :now, :now, :now, :no)";
        let insert = write.sql(sql).bind("id", Uuid::now_v7()).bind("who", tenant);
        let insert = insert.bind("from", ends.0).bind("to", ends.1).bind("keep", left.0);
        let insert = insert.bind("state", state.to_owned()).bind("no", false);
        let insert = insert.bind("error", left.1.then(|| "unreachable".to_owned()));
        insert.bind("now", Timestamp::now()).execute().await.unwrap();
        write.commit().await.unwrap();
    }

    // Một lượt tách / gộp, như bản 0.9 ghi; trả về ID.
    async fn relocated(&self, kind: &str, state: &str, ends: (Uuid, Uuid), at: Timestamp) -> Uuid {
        let id = Uuid::now_v7();
        let write = self.write().await;
        let sql = "INSERT INTO kernel_relocations (id, kind, state, source_tenant_id, target_tenant_id, options, \
                   tables, created_at, updated_at, finished_at) \
                   VALUES (:id, :kind, :state, :source, :target, '{}', '[]', :at, :at, :end)";
        let insert = write.sql(sql).bind("id", id).bind("kind", kind.to_owned());
        let insert = insert.bind("source", ends.0).bind("target", ends.1).bind("at", at);
        let insert = insert.bind("end", (state == "done").then_some(at));
        insert.bind("state", state.to_owned()).execute().await.unwrap();
        write.commit().await.unwrap();
        id
    }

    // Lỗi của lần nâng cấp phải nói `todo`, và không được đổi gì: cột mới chưa có, sổ cũ còn nguyên.
    async fn refused(&self, todo: &str) {
        let error = self.migrator.up(&self.database).await.unwrap_err().to_string();
        assert!(error.contains(todo), "{todo}\n{error}");
        assert!(error.contains("go back to version 0.9"), "{error}");
        let pending = self.migrator.pending(&self.database).await.unwrap();
        assert_eq!(pending[0].name, "m0014_flat_tenants");
        let write = self.write().await;
        write.sql("SELECT id FROM kernel_relocations").all::<(Uuid,)>().await.unwrap();
        let column = write.sql("SELECT data_shared_until FROM kernel_tenants");
        assert!(column.all::<(Option<Timestamp>,)>().await.is_err());
    }
}

// Migration đầu tiên của bản mới: dừng ở nó thì bản 0.9 vẫn mở được database để làm nốt.
#[test]
fn dung_ngay_sau_migration_cuoi_cua_ban_0_9() {
    let names: Vec<&str> =
        crate::ops::builtin::migrations().iter().map(|migration| migration.name()).collect();
    let here = names.iter().position(|name| *name == "m0014_flat_tenants").unwrap();
    assert_eq!(names[here - 1], "m0013_inbound_deliveries");
}

#[tokio::test]
async fn luot_dang_do_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let (main, other) = (MAIN_PLACEMENT, old.other);
        let acme = old.tenant("acme", "moving").await;
        let half = old.tenant("half", "active").await;
        for state in ["copying", "copied"] {
            old.moved(acme, (main, other), state, (false, false)).await;
            let todo = "`tenant move acme --to other` (or give it up: `tenant move acme --abort`)";
            old.refused(todo).await;
            old.run("DELETE FROM kernel_tenant_moves").await;
        }
        old.moved(acme, (main, other), "switched", (false, false)).await;
        old.refused("`tenant move acme --to other`").await;
        let error = old.migrator.up(&old.database).await.unwrap_err().to_string();
        assert!(!error.contains("--abort"), "{error}");
        old.run("DELETE FROM kernel_tenant_moves").await;
        for kind in ["split", "merge"] {
            for state in ["planned", "frozen", "copied", "verified", "switched", "cleaned"] {
                let run = old.relocated(kind, state, (acme, half), Timestamp::now()).await;
                old.refused(&format!("`tenant {kind} --resume {run}`")).await;
                old.run("DELETE FROM kernel_relocations").await;
            }
        }
        // Không lượt nào giữ mà khách vẫn ở trạng thái của một lượt.
        old.refused("tenant `acme` is still `moving`").await;
        old.run("UPDATE kernel_tenants SET status = 'maintenance' WHERE slug = 'acme'").await;
        old.refused("tenant `acme` is still `maintenance`").await;
        old.run("UPDATE kernel_tenants SET status = 'active' WHERE slug = 'acme'").await;
        old.migrator.up(&old.database).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_sao_hay_khach_dung_do_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let (main, other) = (MAIN_PLACEMENT, old.other);
        let acme = old.tenant("acme", "active").await;
        let purge = "`tenant purge-copy acme --placement other`";
        // Dời từ `other` về, giữ bản cũ; dời sang `other` bị huỷ mà chưa dọn được đích.
        old.moved(acme, (other, main), "done", (true, false)).await;
        old.refused(purge).await;
        old.run("DELETE FROM kernel_tenant_moves").await;
        old.moved(acme, (main, other), "aborted", (false, true)).await;
        old.refused(purge).await;
        // Database của placement đã mất hẳn: câu SQL ở `docs/RUNBOOK.md` bỏ lời nhắc về bản sao đó, không đụng placement khác.
        let forget = |placement: &str| {
            format!(
                "UPDATE kernel_tenant_moves SET error = NULL, keep_source = FALSE \
                 WHERE state IN ('done', 'aborted') \
                 AND tenant_id = (SELECT id FROM kernel_tenants WHERE slug = 'acme') \
                 AND (SELECT id FROM kernel_placements WHERE name = '{placement}') \
                 IN (from_placement_id, to_placement_id)"
            )
        };
        old.run(&forget("elsewhere")).await;
        old.refused(purge).await;
        old.moved(acme, (other, main), "done", (true, false)).await;
        old.run(&forget("other")).await;
        old.migrator.up(&old.database).await.unwrap();
        old.back().await;
        // Không còn bản sao nào: đã dọn, là chỗ khách đang ở, khách đã xoá hẳn, hay placement đã gỡ khỏi sổ.
        let gone = old.tenant("gone", "deleted").await;
        old.moved(acme, (other, main), "done", (false, false)).await;
        old.moved(acme, (main, other), "aborted", (false, false)).await;
        old.moved(acme, (main, other), "done", (true, false)).await;
        old.moved(gone, (other, main), "done", (true, false)).await;
        old.moved(acme, (Uuid::now_v7(), main), "done", (true, false)).await;
        // Khách do một lượt tách hỏng để lại; khách đang dựng bình thường thì không sao.
        let made = old.tenant("half-made", "provisioning").await;
        old.tenant("new", "provisioning").await;
        old.relocated("split", "failed", (acme, made), Timestamp::now()).await;
        old.refused("tenant `half-made` was left half-made").await;
        let error = old.migrator.up(&old.database).await.unwrap_err().to_string();
        assert!(!error.contains("`new`") && !error.contains("purge-copy"), "{error}");
        old.run("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'half-made'").await;
        old.migrator.up(&old.database).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luot_da_xong_de_lai_gio_va_khach_da_gop_cho_xoa_han() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let ids = [
            old.tenant("parent", "active").await,
            old.tenant("spinoff", "active").await,
            old.tenant("merged", "merged").await,
            old.tenant("asked", "suspended").await,
        ];
        let [parent, spinoff, merged, asked] = ids;
        let now = Timestamp::now();
        let (first, last) = (now - Duration::from_hours(72), now - Duration::from_hours(24));
        old.relocated("split", "done", (parent, spinoff), first).await;
        old.relocated("merge", "done", (merged, parent), last).await;
        old.relocated("merge", "failed", (asked, parent), now).await;
        old.relocated("split", "requested", (asked, Uuid::now_v7()), now).await;
        let write = old.write().await;
        for kind in ["kernel.relocate", "kernel.move_tenant", "kernel.erase_tenant"] {
            let sql = "INSERT INTO kernel_jobs (id, kind, payload, tenant_id, attempts, max_attempts, run_at, created_at) \
                       VALUES (:id, :kind, '{}', :who, 0, 3, :now, :now)";
            let insert = write.sql(sql).bind("id", Uuid::now_v7()).bind("kind", kind.to_owned());
            insert.bind("who", parent).bind("now", now).execute().await.unwrap();
        }
        write.commit().await.unwrap();

        old.migrator.up(&old.database).await.unwrap();
        let write = old.write().await;
        let mut found = Vec::new();
        for id in ids {
            let sql = "SELECT status, data_shared_until FROM kernel_tenants WHERE id = :id";
            let rows = write.sql(sql).bind("id", id).all::<(String, Option<Timestamp>)>();
            found.extend(rows.await.unwrap());
        }
        let row = |status: &str, at: Option<Timestamp>| (status.to_owned(), at);
        let expect = [
            row("active", Some(last)),
            row("active", Some(first)),
            row("abandoned", Some(last)),
            row("suspended", None),
        ];
        assert_eq!(found, expect);
        let jobs = write.sql("SELECT kind FROM kernel_jobs").all::<(String,)>().await.unwrap();
        assert_eq!(jobs, [("kernel.erase_tenant".to_owned(),)]);
        write.commit().await.unwrap();
        for table in ["kernel_relocations", "kernel_tenant_moves", "kernel_relocation_merges"] {
            assert!(!crate::migration::has_table(old.database.write(), table).await.unwrap());
        }

        // Lùi về bản 0.9: các bảng trở lại, trống; khách đã gộp vẫn chỉ xoá hẳn được. Nâng lên lần nữa vẫn được.
        old.back().await;
        let write = old.write().await;
        for table in ["kernel_relocations", "kernel_tenant_moves"] {
            let rows = write.sql(&format!("SELECT id FROM {table}")).all::<(Uuid,)>().await;
            assert!(rows.unwrap().is_empty());
        }
        write.commit().await.unwrap();
        old.migrator.up(&old.database).await.unwrap();
    })
    .await
    .unwrap();
}

// Sandbox không gửi thư, webhook thật; bản này không còn chỗ giữ lại đó nên không để nó thành khách thường.
#[tokio::test]
async fn con_sandbox_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        old.tenant("acme", "active").await;
        let trial = old.tenant("trial", "active").await;
        old.run(
            "UPDATE kernel_tenants SET kind = 'sandbox', \
             sandbox_of = (SELECT id FROM kernel_tenants WHERE slug = 'acme') WHERE slug = 'trial'",
        )
        .await;
        for status in ["provisioning", "active", "suspended", "abandoned"] {
            old.run(&format!("UPDATE kernel_tenants SET status = '{status}' WHERE slug = 'trial'"))
                .await;
            old.refused("sandbox `trial` of tenant `acme` still exists").await;
            old.refused(&format!("`DELETE /api/v1/kernel/sandboxes/{trial}`")).await;
        }
        // Đã xoá hẳn: dòng còn lại chỉ là dấu vết. Cài đặt chỉ dùng trong sandbox đi theo.
        old.run("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'trial'").await;
        for name in ["kernel.sandbox.webhook_urls", "kernel.public_url"] {
            old.run(&format!(
                "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                 SELECT id, '{name}', 'https://a.example', read_only, created_at FROM kernel_tenants \
                 WHERE slug = 'acme'"
            ))
            .await;
        }
        old.migrator.up(&old.database).await.unwrap();
        let write = old.write().await;
        let left = write.sql("SELECT name FROM kernel_tenant_settings");
        let left: Vec<(String,)> = left.all().await.unwrap();
        assert_eq!(left, [("kernel.public_url".to_owned(),)]);
        let gone = write.sql("SELECT kind FROM kernel_tenants").all::<(String,)>().await;
        assert!(gone.is_err());
    })
    .await
    .unwrap();
}

// Khách con của bản 0.9 thành khách như mọi khách khác, dữ liệu giữ nguyên. Lùi về 0.9: khách nào cũng ở trên cùng.
#[tokio::test]
async fn khach_con_thanh_khach_doc_lap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let parent = old.tenant("parent", "active").await;
        let child = old.tenant("child", "suspended").await;
        let write = old.write().await;
        let sql = "UPDATE kernel_tenants SET parent_id = :parent, path = :path WHERE id = :id";
        let path = format!("{}{}", parent.simple(), child.simple());
        let update = write.sql(sql).bind("parent", parent).bind("path", path);
        update.bind("id", child).execute().await.unwrap();
        for id in [parent, child] {
            let sql = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                       VALUES (:id, 'kernel.public_url', :value, :no, :now)";
            let insert = write.sql(sql).bind("id", id).bind("value", format!("https://{id}.example"));
            let insert = insert.bind("no", false).bind("now", Timestamp::now());
            insert.execute().await.unwrap();
        }
        write.commit().await.unwrap();
        old.migrator.up(&old.database).await.unwrap();

        let write = old.write().await;
        let sql = "SELECT id, slug, status FROM kernel_tenants WHERE slug IN ('parent', 'child') ORDER BY slug";
        let left = write.sql(sql).all::<(Uuid, String, String)>().await.unwrap();
        let row = |id: Uuid, slug: &str, status: &str| (id, slug.to_owned(), status.to_owned());
        assert_eq!(left, [row(child, "child", "suspended"), row(parent, "parent", "active")]);
        let sql = "SELECT tenant_id, value FROM kernel_tenant_settings ORDER BY tenant_id";
        let settings = write.sql(sql).all::<(Uuid, String)>().await.unwrap();
        let own = |id: Uuid| (id, format!("https://{id}.example"));
        assert_eq!(settings, [own(parent), own(child)]);
        write.commit().await.unwrap();

        old.back().await;
        let write = old.write().await;
        let sql = "SELECT id, parent_id, path FROM kernel_tenants";
        for (id, above, path) in write.sql(sql).all::<(Uuid, Option<Uuid>, String)>().await.unwrap()
        {
            assert_eq!((above, path), (None, id.simple().to_string()));
        }
        write.commit().await.unwrap();
        old.migrator.up(&old.database).await.unwrap();
    })
    .await
    .unwrap();
}

// Dữ liệu của khách nằm ở database khác: bản này không còn biết tới database đó. Placement trống thì bỏ được.
#[tokio::test]
async fn khach_o_database_rieng_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let acme = old.tenant("acme", "active").await;
        old.run(
            "UPDATE kernel_tenants SET placement_id = \
             (SELECT id FROM kernel_placements WHERE name = 'other') WHERE slug = 'acme'",
        )
        .await;
        let erase = format!("(`POST /api/v1/kernel/tenants/{acme}/erase`)");
        let to_main = "`tenant move acme --to main`";
        for (status, way) in [
            ("active", to_main.to_owned()),
            ("suspended", format!("make it active again, {to_main}, then suspend it again; or delete it for good {erase}")),
            ("provisioning", format!("delete it for good {erase}")),
            ("abandoned", format!("delete it for good {erase}")),
            ("merged", format!("delete it for good {erase}")),
        ] {
            old.run(&format!("UPDATE kernel_tenants SET status = '{status}' WHERE slug = 'acme'"))
                .await;
            old.refused(&format!("tenant `acme` is in the database of placement `other`: {way}"))
                .await;
        }
        // Đã xoá hẳn: dữ liệu không còn, dòng còn lại chỉ là dấu vết.
        old.run("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'acme'").await;
        old.migrator.up(&old.database).await.unwrap();
        for table in ["kernel_placements", "kernel_migration_runs"] {
            assert!(!crate::migration::has_table(old.database.write(), table).await.unwrap());
        }

        // Lùi về bản 0.9: placement `main` trở lại với mọi khách ở đó.
        old.back().await;
        let write = old.write().await;
        let places = write.sql("SELECT id, name FROM kernel_placements");
        let places = places.all::<(Uuid, String)>().await.unwrap();
        assert_eq!(places, [(MAIN_PLACEMENT, "main".to_owned())]);
        let homes = write.sql("SELECT DISTINCT placement_id FROM kernel_tenants");
        assert_eq!(homes.all::<(Uuid,)>().await.unwrap(), [(MAIN_PLACEMENT,)]);
        write.commit().await.unwrap();
        old.migrator.up(&old.database).await.unwrap();
    })
    .await
    .unwrap();
}

// Tách chép role với nguyên ID: dời khách đã tách về database của khách kia thì bản 0.9 báo trùng khoá, nên không được chỉ
// người vận hành làm vậy. Hai khách tách từ cùng một khách cũng thế, kể cả khi khách đó không còn.
#[tokio::test]
async fn khach_da_tach_khong_duoc_bao_doi_ve_main() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let (acme, north) =
            (old.tenant("acme", "active").await, old.tenant("north", "active").await);
        let south = old.tenant("south", "active").await;
        old.relocated("split", "done", (acme, north), Timestamp::now()).await;
        old.relocated("split", "done", (acme, south), Timestamp::now()).await;
        old.run(
            "UPDATE kernel_tenants SET placement_id = \
             (SELECT id FROM kernel_placements WHERE name = 'other') WHERE slug = 'north'",
        )
        .await;
        let found = "tenant `north` is in the database of placement `other`: ";
        for others in ["`acme`, `south`", "`south`"] {
            old.refused(&format!("{found}a split made it share ids with {others}, so 0.9 cannot"))
                .await;
            old.refused("(`tenant merge north --into <tenant> --under-org <unit> --reason <text>`, both active)")
                .await;
            old.run("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'acme'").await;
        }
        // Khách đã tách gộp vào khách thứ ba: role sang đó với nguyên ID, nên khách thứ ba cũng trùng.
        let west = old.tenant("west", "active").await;
        old.relocated("merge", "done", (south, west), Timestamp::now()).await;
        old.run("UPDATE kernel_tenants SET status = 'merged' WHERE slug = 'south'").await;
        old.refused(&format!("{found}a split made it share ids with `west`, so 0.9 cannot")).await;
        old.run("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'west'").await;
        // Không còn khách nào chung ID: dời được.
        old.refused(&format!("{found}`tenant move north --to main`")).await;
    })
    .await
    .unwrap();
}

// Event ghi nợ cho khách ở database khác: bản này không còn ai chạy job đó, bỏ đi là mất event.
#[tokio::test]
async fn con_event_no_khach_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let acme = old.tenant("acme", "active").await;
        let write = old.write().await;
        for kind in ["kernel.record_tenant_event", "kernel.migrate_placements"] {
            let sql = "INSERT INTO kernel_jobs (id, kind, payload, tenant_id, attempts, max_attempts, run_at, created_at) \
                       VALUES (:id, :kind, '{}', :who, 0, 3, :now, :now)";
            let insert = write.sql(sql).bind("id", Uuid::now_v7()).bind("kind", kind.to_owned());
            insert.bind("who", acme).bind("now", Timestamp::now()).execute().await.unwrap();
        }
        write.commit().await.unwrap();
        old.refused("1 event(s) about tenants wait in the job queue").await;
        // Đã giao xong, hay đã hỏng hẳn (nằm ở danh sách job hỏng để người vận hành xem): không chặn, không bị xoá ngầm.
        old.run(
            "UPDATE kernel_jobs SET failed_at = created_at WHERE kind = 'kernel.record_tenant_event'",
        )
        .await;
        old.migrator.up(&old.database).await.unwrap();
        let write = old.write().await;
        let left = write.sql("SELECT kind FROM kernel_jobs").all::<(String,)>().await.unwrap();
        assert_eq!(left, [("kernel.record_tenant_event".to_owned(),)]);
    })
    .await
    .unwrap();
}

// Khách nào từng nằm dưới khách khác: chính nó, khách dưới nó, và mọi khách nhận gộp từ chúng (cả gộp nối tiếp) — cấu
// hình người ngoài dựng đi theo lượt gộp. Khách trên cùng, và lượt gộp không xong thì không.
#[tokio::test]
async fn nho_khach_tung_la_khach_con() {
    TestDatabase::run(async |test| {
        let old = Old::new(test).await;
        let top = old.tenant("top", "active").await;
        let child = old.tenant("child", "active").await;
        let below = old.tenant("below", "active").await;
        let gone = old.tenant("gone", "merged").await;
        let between = old.tenant("between", "merged").await;
        let took_in = old.tenant("took-in", "active").await;
        let failed = old.tenant("failed", "active").await;
        let split = old.tenant("split", "active").await;
        let write = old.write().await;
        for (id, parent) in [(child, top), (below, child), (gone, top)] {
            let update = write.sql("UPDATE kernel_tenants SET parent_id = :parent WHERE id = :id");
            update.bind("parent", parent).bind("id", id).execute().await.unwrap();
        }
        write.commit().await.unwrap();
        let now = Timestamp::now();
        // Lượt sau ghi trước: thứ tự trong sổ không quyết định.
        old.relocated("merge", "done", (between, took_in), now).await;
        old.relocated("merge", "done", (gone, between), now).await;
        old.relocated("merge", "failed", (child, failed), now).await;
        old.relocated("split", "done", (child, split), now).await;
        old.migrator.up(&old.database).await.unwrap();

        let write = old.write().await;
        let sql = "SELECT id FROM kernel_tenants WHERE child_until IS NOT NULL";
        let mut found: Vec<Uuid> =
            write.sql(sql).all::<(Uuid,)>().await.unwrap().into_iter().map(|(id,)| id).collect();
        write.commit().await.unwrap();
        found.sort_unstable();
        let mut expect = vec![child, below, gone, between, took_in];
        expect.sort_unstable();
        assert_eq!(found, expect);
    })
    .await
    .unwrap();
}
