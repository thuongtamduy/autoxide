//! Quy đổi tiền của `/summary`: tổng theo ngày / tuần / tháng làm tròn MỘT lần cho mỗi (ngày, tiền), không cho mỗi
//! khách nguồn — hai khách cùng bán trong một ngày cho cùng số quy đổi như khi một khách bán cả hai.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_ledger::api::{
    AccountKey, Entry, ExchangeRate, FlowSettings, Hold, JournalLine, JournalQuery, Ledger,
    NewEntry, NewPayment, NewPayout, NewRefund, NewReversal, NewTransferPayment, OpenAccount,
    Payment, Payout, Refund, Settled, Settlement,
};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::config::ReportingConfig;
use crate::service::{GroupBy, Reporting, SummaryQuery};
use crate::test_support::{SALES_AMOUNT, Sales, settle, sources, tree};

/// Sổ cái giả chỉ có tỉ giá: 1 USD = 25 345.5 VND mọi ngày. Hàm khác không dùng tới.
struct Rates;

fn unused<T>() -> Result<T, Error> {
    Err(Error::internal("not used by the reporting tests"))
}

#[autoxide_kernel::async_trait]
impl Ledger for Rates {
    async fn post(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewEntry,
    ) -> Result<Submitted<Entry>, Error> {
        unused()
    }
    async fn reverse(
        &self,
        _: &TenantContext,
        _: Actor,
        _: Uuid,
        _: NewReversal,
    ) -> Result<Submitted<Entry>, Error> {
        unused()
    }
    async fn ensure_account(&self, _: &TenantContext, _: AccountKey) -> Result<Uuid, Error> {
        unused()
    }
    async fn check_return_url(&self, _: &TenantContext, _: &str) -> Result<(), Error> {
        unused()
    }
    async fn open_account(&self, _: &TenantContext, _: OpenAccount) -> Result<Uuid, Error> {
        unused()
    }
    async fn balance(
        &self,
        _: &TenantContext,
        _: AccountKey,
        _: Option<Date>,
    ) -> Result<Money, Error> {
        unused()
    }
    async fn entry(&self, _: &TenantContext, _: Uuid) -> Result<Option<Entry>, Error> {
        unused()
    }
    async fn create_payment(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewPayment,
    ) -> Result<Submitted<Payment>, Error> {
        unused()
    }
    async fn refund(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewRefund,
    ) -> Result<Submitted<Refund>, Error> {
        unused()
    }
    async fn payment(&self, _: &TenantContext, _: Uuid) -> Result<Option<Payment>, Error> {
        unused()
    }
    async fn balances(
        &self,
        _: &TenantContext,
        _: &[AccountKey],
        _: Option<Date>,
    ) -> Result<Vec<Money>, Error> {
        unused()
    }
    async fn flow_settings(&self, _: &TenantContext, _: OrgId) -> Result<FlowSettings, Error> {
        unused()
    }
    async fn settle(
        &self,
        _: &TenantContext,
        _: Actor,
        _: Settlement,
    ) -> Result<Submitted<Settled>, Error> {
        unused()
    }
    async fn hold_status(
        &self,
        _: &TenantContext,
        _: &str,
        _: &str,
    ) -> Result<Option<Hold>, Error> {
        unused()
    }
    async fn create_payout(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewPayout,
    ) -> Result<Submitted<Payout>, Error> {
        unused()
    }
    async fn create_transfer_payment(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewTransferPayment,
    ) -> Result<Submitted<Payment>, Error> {
        unused()
    }
    async fn exchange_rate(
        &self,
        _: &TenantContext,
        base: Currency,
        quote: Currency,
        on: Date,
    ) -> Result<Option<ExchangeRate>, Error> {
        // `ExchangeRate` có `#[non_exhaustive]`: dựng qua JSON như client đọc được.
        let rate = json!({
            "id": Uuid::now_v7(),
            "base": base.code(),
            "quote": quote.code(),
            "rate": "25345.5",
            "effective_date": on,
            "source": "manual",
            "created_at": "2026-01-01T00:00:00Z",
        });
        Ok(Some(serde_json::from_value(rate).map_err(Error::internal)?))
    }
    async fn book_currency(&self, _: &TenantContext, _: OrgId) -> Result<Currency, Error> {
        Ok(Currency::VND)
    }
    async fn journal(
        &self,
        _: &TenantContext,
        _: JournalQuery,
    ) -> Result<Page<JournalLine>, Error> {
        unused()
    }
}

/// Số quy đổi (VND) của `sales.amount` mà người đọc mọi khách thấy, nhóm theo `group_by`.
async fn converted(
    service: &Reporting,
    viewer: &TenantContext,
    group_by: GroupBy,
) -> Vec<(String, i64)> {
    let mut query = SummaryQuery::default();
    query.filter.kind = Some(SALES_AMOUNT.kind.to_owned());
    query.group_by = group_by;
    query.currency = Some(Currency::VND);
    let principal = Principal::new(Uuid::now_v7(), ["reporting.read".to_owned()]);
    let summary = service.summary(viewer, &principal, &query).await.unwrap();
    assert!(summary.missing_rates.is_empty());
    let mut groups: Vec<(String, i64)> = summary
        .groups
        .into_iter()
        .map(|group| (group.key, group.converted.map_or(0, |money| money.minor())))
        .collect();
    groups.push(("total".to_owned(), summary.totals.converted.map_or(0, |money| money.minor())));
    groups
}

#[tokio::test]
async fn quy_doi_lam_tron_mot_lan_moi_ngay_va_tien() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let shop_b = app.tenant("shop-b").await.unwrap();
        let reporting = Reporting::new(
            app.tenant_directory(&crate::test_support::manifest()),
            None,
            Some(Arc::new(Rates)),
            &[("sales", sources().remove(0))],
            ReportingConfig::default(),
        );
        // Hai khách nguồn, mỗi khách 1 cent trong cùng ngày: 0,01 USD = 253,455 VND mỗi khách.
        let cent = Money::new(1, Currency::USD);
        sales.sell(&parent, None, cent).await;
        sales.sell(&shop_b, None, cent).await;
        settle(&app, &reporting).await;
        // Theo ngày: một nhóm, 0,02 USD = 506,91 → 507 VND (làm tròn một lần), không 253 + 253 = 506.
        let by_day = converted(&reporting, &parent, GroupBy::Day).await;
        assert_eq!(by_day.len(), 2, "{by_day:?}");
        assert_eq!(by_day[0].1, 507, "{by_day:?}");
        assert_eq!(by_day[1], ("total".to_owned(), 507));
        // Theo tuần / tháng: cùng số.
        for group_by in [GroupBy::Week, GroupBy::Month] {
            let groups = converted(&reporting, &parent, group_by).await;
            assert_eq!(groups.last(), Some(&("total".to_owned(), 507)), "{groups:?}");
        }
        // Theo khách nguồn: mỗi khách làm tròn riêng (253), như trước.
        let by_tenant = converted(&reporting, &parent, GroupBy::Tenant).await;
        assert_eq!(by_tenant.len(), 3, "{by_tenant:?}");
        assert!(by_tenant[..2].iter().all(|(_, minor)| *minor == 253), "{by_tenant:?}");
    })
    .await
    .unwrap();
}
