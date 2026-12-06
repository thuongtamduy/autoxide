//! `dyn Ledger` module `ledger` công bố.

use autoxide_kernel::time::Date;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::reference::Submitted;
use uuid::Uuid;

use crate::api::{
    AccountKey, Entry, ExchangeRate, FlowSettings, Hold, JournalLine, JournalQuery, Ledger,
    NewEntry, NewPayment, NewPayout, NewRefund, NewReversal, NewTransferPayment, OpenAccount,
    Payment, Payout, Refund, Settled, Settlement,
};
use crate::service::{LedgerService, describe_entry};

pub(crate) struct Provider(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl Ledger for Provider {
    async fn post(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry: NewEntry,
    ) -> Result<Submitted<Entry>, Error> {
        self.0.post(tenant, actor, entry).await
    }

    async fn reverse(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry: Uuid,
        reversal: NewReversal,
    ) -> Result<Submitted<Entry>, Error> {
        self.0.reverse(tenant, actor, entry, reversal).await
    }

    async fn ensure_account(&self, tenant: &TenantContext, key: AccountKey) -> Result<Uuid, Error> {
        Ok(self.0.open_account(tenant, &key, None, None, None, None).await?.0.id)
    }

    async fn open_account(
        &self,
        tenant: &TenantContext,
        account: OpenAccount,
    ) -> Result<Uuid, Error> {
        let found = self
            .0
            .open_account(
                tenant,
                &account.key,
                account.normal_side,
                account.floor_minor,
                account.name,
                None,
            )
            .await?;
        Ok(found.0.id)
    }

    async fn balance(
        &self,
        tenant: &TenantContext,
        key: AccountKey,
        as_of: Option<Date>,
    ) -> Result<Money, Error> {
        self.0.balance_of_key(tenant, &key, as_of).await
    }

    async fn entry(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Entry>, Error> {
        let read = tenant.db().read();
        let found = read
            .find::<crate::entity::Entry>()
            .filter(crate::entity::Entry::ID.eq(id))
            .one()
            .await?;
        match found {
            Some(row) => Ok(Some(describe_entry(&read, row).await?)),
            None => Ok(None),
        }
    }

    async fn create_payment(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        payment: NewPayment,
    ) -> Result<Submitted<Payment>, Error> {
        self.0.create_payment(tenant, actor, payment).await
    }

    async fn check_return_url(&self, tenant: &TenantContext, url: &str) -> Result<(), Error> {
        self.0.check_return_url(tenant, url).await
    }

    async fn refund(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        refund: NewRefund,
    ) -> Result<Submitted<Refund>, Error> {
        self.0.refund(tenant, actor, refund).await
    }

    async fn keep_late_payment(&self, tenant: &TenantContext, payment: Uuid) -> Result<(), Error> {
        self.0.keep_late_payment(tenant, payment).await
    }

    async fn refund_by_reference(
        &self,
        tenant: &TenantContext,
        payment: Uuid,
        reference: &str,
    ) -> Result<Option<Refund>, Error> {
        self.0.refund_by_reference(tenant, payment, reference).await
    }

    async fn report_unclaimed(
        &self,
        tenant: &TenantContext,
        payment: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        self.0.report_unclaimed(tenant, payment, reason).await
    }

    async fn cancel_payments(
        &self,
        tenant: &TenantContext,
        source_module: &str,
        source_id: &str,
        reason: &str,
    ) -> Result<(), Error> {
        self.0.cancel_payments(tenant, source_module, source_id, reason).await
    }

    async fn cancel_at_partner(&self, tenant: &TenantContext, payment: Uuid) -> Result<(), Error> {
        self.0.cancel_at_partner(tenant, payment).await
    }

    async fn payment(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Payment>, Error> {
        match LedgerService::find_payment(&tenant.db().read(), id).await? {
            Some(row) => Ok(Some(crate::payments::describe_payment(&row)?)),
            None => Ok(None),
        }
    }

    async fn balances(
        &self,
        tenant: &TenantContext,
        keys: &[AccountKey],
        as_of: Option<Date>,
    ) -> Result<Vec<Money>, Error> {
        self.0.balances_of_keys(tenant, keys, as_of).await
    }

    async fn flow_settings(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<FlowSettings, Error> {
        self.0.flow_settings(tenant, org).await
    }

    async fn settle(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        settlement: Settlement,
    ) -> Result<Submitted<Settled>, Error> {
        self.0.settle(tenant, actor, settlement).await
    }

    async fn hold_status(
        &self,
        tenant: &TenantContext,
        source_module: &str,
        source_id: &str,
    ) -> Result<Option<Hold>, Error> {
        self.0.hold_status(tenant, source_module, source_id).await
    }

    async fn create_payout(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        payout: NewPayout,
    ) -> Result<Submitted<Payout>, Error> {
        self.0.create_payout(tenant, actor, payout).await
    }

    async fn create_transfer_payment(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        payment: NewTransferPayment,
    ) -> Result<Submitted<Payment>, Error> {
        self.0.create_transfer_payment(tenant, actor, payment).await
    }

    async fn exchange_rate(
        &self,
        tenant: &TenantContext,
        base: autoxide_kernel::money::Currency,
        quote: autoxide_kernel::money::Currency,
        on: Date,
    ) -> Result<Option<ExchangeRate>, Error> {
        self.0
            .exchange_rate(tenant, base, quote, on)
            .await?
            .map(crate::fx::describe_rate)
            .transpose()
    }

    async fn book_currency(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<autoxide_kernel::money::Currency, Error> {
        self.0.book_currency(tenant, org).await
    }

    async fn journal(
        &self,
        tenant: &TenantContext,
        query: JournalQuery,
    ) -> Result<autoxide_kernel::pagination::Page<JournalLine>, Error> {
        self.0.journal(tenant, query).await
    }
}
