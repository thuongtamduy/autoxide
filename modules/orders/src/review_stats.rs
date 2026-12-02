//! Thống kê công khai của đánh giá một sản phẩm: sao, có ảnh, theo biến thể, bản tóm tắt AI đã duyệt
//! (website bán hàng hiện sẵn: tóm tắt AI chỉ hiện khi người duyệt).

use uuid::Uuid;

use autoxide_kernel::db::{Queries as _, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;

use crate::entity::review::Model as Review;
use crate::entity::review_stat::Model as ReviewStat;
use crate::entity::review_summary::Model as Summary;
use crate::reviews::PUBLISHED;
use crate::service::OrdersService;

/// Thống kê công khai của một sản phẩm.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stats {
    pub count: i64,
    pub rating_sum: i64,
    pub stars: [i64; 5],
    pub with_media: i64,
    /// Số đánh giá và tổng sao theo biến thể (biến thể, số, tổng sao).
    pub by_variant: Vec<(Uuid, i64, i64)>,
    pub summary: Option<Summary>,
}

impl OrdersService {
    /// Thống kê sao và bản tóm tắt AI đã duyệt của sản phẩm (`locale`).
    pub(crate) async fn review_stats(
        &self,
        tenant: &TenantContext,
        product_id: Uuid,
        locale: &str,
    ) -> Result<Stats, Error> {
        let read = tenant.db().read();
        let row =
            read.find::<ReviewStat>().filter(ReviewStat::PRODUCT_ID.eq(product_id)).one().await?;
        let summary = read
            .find::<Summary>()
            .filter(Summary::APPROVED_KEY.eq(Some(format!("{product_id}:{locale}"))))
            .one()
            .await?;
        // Theo biến thể: một câu `GROUP BY` trên index (tenant, product, status, …). Nhóm thêm theo số sao
        // (cột `INTEGER`, tối đa 5 nhóm mỗi biến thể) rồi cộng tổng sao ở đây: lớp `db` chỉ cộng cột `BIGINT`.
        let groups: Vec<(Uuid, i32, i64)> = read
            .find::<Review>()
            .filter(Review::PRODUCT_ID.eq(product_id))
            .filter(Review::STATUS.eq(PUBLISHED.to_owned()))
            .select((Review::VARIANT_ID, Review::RATING, count::<Review>()))
            .group_by(Review::VARIANT_ID)
            .group_by(Review::RATING)
            .order_asc(Review::VARIANT_ID)
            .all()
            .await?;
        let mut by_variant: Vec<(Uuid, i64, i64)> = Vec::new();
        for (variant, rating, count) in groups {
            let rating_sum = i64::from(rating) * count;
            match by_variant.last_mut() {
                Some(last) if last.0 == variant => {
                    last.1 += count;
                    last.2 += rating_sum;
                }
                _ => by_variant.push((variant, count, rating_sum)),
            }
        }
        Ok(match row {
            Some(row) => Stats {
                count: row.review_count,
                rating_sum: row.rating_sum,
                stars: [row.count_1, row.count_2, row.count_3, row.count_4, row.count_5],
                with_media: row.media_count,
                by_variant,
                summary,
            },
            None => Stats { summary, by_variant, ..Stats::default() },
        })
    }
}
