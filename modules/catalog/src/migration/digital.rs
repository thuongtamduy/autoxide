//! m0019: hàng số — file của biến thể (`catalog_digital_assets`) và quyền tải theo dòng đơn
//! (`catalog_download_grants`). Token tải chỉ lưu bản băm SHA-256 (`token_hash`), không bao giờ lưu
//! dạng đọc được.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateDigital;

impl autoxide_kernel::migration::Migration for CreateDigital {
    fn name(&self) -> &'static str {
        "m0019_digital"
    }

    fn up(&self, plan: &mut Plan) {
        let mut assets = table("catalog_digital_assets");
        assets = assets
            .column(schema::uuid("product_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::string_len("file_name", 255))
            .column(schema::string_len("content_type", 255))
            .column(schema::big_integer("size"))
            .column(schema::string_len("sha256", 64))
            // `catalog/<id>/file` trong nơi lưu của khách: kernel chép theo `<id>` khi tách khách.
            .column(schema::string_len("storage_key", 200))
            .column(schema::big_integer("download_limit"))
            .column(schema::big_integer("grant_days"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(assets);
        let name = "catalog_digital_assets";
        index(
            plan,
            name,
            "catalog_digital_assets_variant_idx",
            &["tenant_id", "variant_id"],
            false,
        );
        index(
            plan,
            name,
            "catalog_digital_assets_product_idx",
            &["tenant_id", "product_id"],
            false,
        );
        let mut grants = table("catalog_download_grants");
        grants = grants
            .column(schema::uuid("order_id"))
            .column(schema::uuid("order_line_id"))
            .column(schema::uuid_null("buyer_id"))
            // Nút sở hữu sản phẩm: kiểm quyền xem / thu hồi theo cây tổ chức.
            .column(schema::uuid("org_id"))
            .column(schema::uuid("asset_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::string_len("token_hash", 64))
            .column(schema::big_integer("remaining"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone_null("revoked_at"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(grants);
        let name = "catalog_download_grants";
        index(
            plan,
            name,
            "catalog_download_grants_line_uq",
            &["tenant_id", "order_line_id", "asset_id"],
            true,
        );
        index(plan, name, "catalog_download_grants_token_uq", &["tenant_id", "token_hash"], true);
        index(plan, name, "catalog_download_grants_order_idx", &["tenant_id", "order_id"], false);
        index(
            plan,
            name,
            "catalog_download_grants_buyer_idx",
            &["tenant_id", "buyer_id", "id"],
            false,
        );
        index(plan, name, "catalog_download_grants_asset_idx", &["tenant_id", "asset_id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for name in ["catalog_download_grants", "catalog_digital_assets"] {
            plan.drop_table(name);
        }
    }
}
