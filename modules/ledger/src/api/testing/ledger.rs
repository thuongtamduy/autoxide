//! The [`Ledger`] contract of [`FakeLedger`] (split out of `testing.rs` by responsibility, code moved only).

use super::*;

#[autoxide_kernel::async_trait]
impl Ledger for FakeLedger {
    async fn post(
        &self,
        _: &TenantContext,
        _: Actor,
        entry: NewEntry,
    ) -> Result<Submitted<Entry>, Error> {
        let mut state = lock(&self.state);
        if state.fail_posts > 0 {
            state.fail_posts -= 1;
            return Err(Error::conflict("ledger.period_closed", "The period is closed.")
                .with_param("date", Timestamp::now().date_utc()));
        }
        let book = entry.book.as_uuid();
        if let Some(found) = state.entries.iter().find(|found| {
            found.source_module == entry.source_module && found.reference == entry.reference
        }) {
            return Ok(Submitted::Replayed(Self::entry_of(found, book, &entry)));
        }
        let debit: i64 =
            entry.lines.iter().filter(|l| l.side == Side::Debit).map(|l| l.amount.minor()).sum();
        let credit: i64 =
            entry.lines.iter().filter(|l| l.side == Side::Credit).map(|l| l.amount.minor()).sum();
        if debit != credit || entry.lines.is_empty() {
            return Err(Error::internal(format!(
                "FakeLedger: unbalanced entry `{}` (debit {debit}, credit {credit})",
                entry.reference
            )));
        }
        let mut lines = Vec::with_capacity(entry.lines.len());
        for line in &entry.lines {
            let account = match &line.account {
                LineAccount::Id(id) => *id,
                LineAccount::Key(key) => {
                    let id = Self::account_id(key);
                    let normal = normal_side_of(&key.purpose).unwrap_or(Side::Debit);
                    state.accounts.entry(id).or_insert(normal);
                    id
                }
            };
            lines.push(PostedLine { account, side: line.side, amount: line.amount.minor() });
        }
        let posted = PostedEntry {
            id: Uuid::now_v7(),
            source_module: entry.source_module.clone(),
            reference: entry.reference.clone(),
            lines,
        };
        let made = Self::entry_of(&posted, book, &entry);
        state.entries.push(posted);
        Ok(Submitted::Created(made))
    }

    async fn reverse(
        &self,
        _: &TenantContext,
        _: Actor,
        entry: Uuid,
        reversal: NewReversal,
    ) -> Result<Submitted<Entry>, Error> {
        let mut state = lock(&self.state);
        let Some(original) = state.entries.iter().find(|found| found.id == entry).cloned() else {
            return Err(Error::not_found("ledger.entry_not_found", "The entry does not exist."));
        };
        let new = NewEntry::new(
            OrgId::from_uuid(Uuid::nil()),
            reversal.source_module.clone(),
            "reversal",
            reversal.reference.clone(),
            "Reversal",
            Vec::new(),
        );
        if let Some(found) = state.entries.iter().find(|found| {
            found.source_module == reversal.source_module && found.reference == reversal.reference
        }) {
            return Ok(Submitted::Replayed(Self::entry_of(found, Uuid::nil(), &new)));
        }
        if state.reversed.contains(&entry) {
            return Err(Error::conflict(
                "ledger.already_reversed",
                "The entry has already been reversed.",
            ));
        }
        let flip = |side: Side| if side == Side::Debit { Side::Credit } else { Side::Debit };
        let posted = PostedEntry {
            id: Uuid::now_v7(),
            source_module: reversal.source_module,
            reference: reversal.reference,
            lines: original
                .lines
                .iter()
                .map(|line| PostedLine { side: flip(line.side), ..line.clone() })
                .collect(),
        };
        let mut made = Self::entry_of(&posted, Uuid::nil(), &new);
        made.reverses_entry_id = Some(entry);
        state.reversed.push(entry);
        state.entries.push(posted);
        Ok(Submitted::Created(made))
    }

    async fn ensure_account(&self, _: &TenantContext, key: AccountKey) -> Result<Uuid, Error> {
        let id = Self::account_id(&key);
        let normal = normal_side_of(&key.purpose).unwrap_or(Side::Debit);
        lock(&self.state).accounts.entry(id).or_insert(normal);
        Ok(id)
    }

    async fn open_account(&self, _: &TenantContext, account: OpenAccount) -> Result<Uuid, Error> {
        let id = Self::account_id(&account.key);
        let normal = account
            .normal_side
            .or_else(|| normal_side_of(&account.key.purpose))
            .unwrap_or(Side::Debit);
        lock(&self.state).accounts.entry(id).or_insert(normal);
        Ok(id)
    }

    async fn balance(
        &self,
        tenant: &TenantContext,
        key: AccountKey,
        as_of: Option<Date>,
    ) -> Result<Money, Error> {
        let mut balances = self.balances(tenant, std::slice::from_ref(&key), as_of).await?;
        Ok(balances.pop().unwrap_or_else(|| Money::zero(key.currency)))
    }

    async fn entry(&self, _: &TenantContext, _: Uuid) -> Result<Option<Entry>, Error> {
        missing("entry")
    }

    /// The fake accepts every address: tests of the check itself use the real module.
    async fn check_return_url(&self, _: &TenantContext, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn create_payment(
        &self,
        _: &TenantContext,
        _: Actor,
        payment: NewPayment,
    ) -> Result<Submitted<Payment>, Error> {
        {
            let mut state = lock(&self.state);
            if state.fail_payments > 0 {
                state.fail_payments -= 1;
                return Err(Error::new(
                    autoxide_kernel::error::ErrorKind::Validation,
                    "ledger.gateway_not_configured",
                    "The payment partner `{provider}` is not set up on this server.",
                )
                .with_param(
                    "provider",
                    payment.provider.as_deref().unwrap_or(FAKE_LEDGER_PROVIDER),
                ));
            }
            state.return_urls.push(payment.return_url.clone());
        }
        let org = payment.org;
        let request = PaymentRequest {
            provider: payment.provider,
            method: payment.method,
            amount: payment.amount,
            description: payment.description,
            source_module: payment.source_module,
            source_id: payment.source_id,
            reference: payment.reference,
            expires_by: payment.expires_by,
        };
        Ok(self.create_payment_of(org, request, false))
    }

    async fn keep_late_payment(&self, _: &TenantContext, payment: Uuid) -> Result<(), Error> {
        lock(&self.state).kept.push(payment);
        Ok(())
    }

    async fn report_unclaimed(
        &self,
        _: &TenantContext,
        payment: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        lock(&self.state).reported.push((payment, reason.to_owned()));
        Ok(())
    }

    async fn cancel_at_partner(&self, _: &TenantContext, payment: Uuid) -> Result<(), Error> {
        lock(&self.state).cancelled_at_partner.push(payment);
        Ok(())
    }

    async fn cancel_payments(
        &self,
        _: &TenantContext,
        source_module: &str,
        source_id: &str,
        reason: &str,
    ) -> Result<(), Error> {
        let mut state = lock(&self.state);
        for payment in state.payments.iter_mut().filter(|payment| {
            payment.status == "pending"
                && payment.source_module == source_module
                && payment.source_id.as_deref() == Some(source_id)
        }) {
            payment.status = "failed".to_owned();
            payment.updated_at = Timestamp::now();
        }
        state.cancelled.push((source_module.to_owned(), source_id.to_owned(), reason.to_owned()));
        Ok(())
    }

    async fn refund(
        &self,
        _: &TenantContext,
        _: Actor,
        refund: NewRefund,
    ) -> Result<Submitted<Refund>, Error> {
        let mut state = lock(&self.state);
        let busy = || {
            // Mã có sẵn của `ledger` (đã có bản dịch): lỗi tạm, gửi lại cùng mã sau.
            Error::conflict(
                "ledger.payment_state",
                "The payment is `{status}`; this cannot be done now.",
            )
            .with_param("status", "pending")
        };
        if let Some(index) = state.refunds.iter().position(|found| {
            found.payment_id == refund.payment && found.reference == refund.reference
        }) {
            // Như `ledger` thật: gửi lại cùng mã gửi lại lượt hoàn còn `pending` tới đối tác.
            if state.refunds[index].status == "pending" {
                if state.busy_refunds > 0 {
                    state.busy_refunds -= 1;
                    return Err(busy());
                }
                state.refunds[index].status = "succeeded".to_owned();
                state.refunds[index].updated_at = Timestamp::now();
            }
            return Ok(Submitted::Replayed(state.refunds[index].clone()));
        }
        if state.refuse_refunds > 0 {
            state.refuse_refunds -= 1;
            return Err(autoxide_kernel::unstable::payment::not_supported(FAKE_LEDGER_PROVIDER));
        }
        let now = Timestamp::now();
        if let Some(payment) = state.payments.iter_mut().find(|found| found.id == refund.payment) {
            payment.refunded = Money::new(
                payment.refunded.minor() + refund.amount.minor(),
                payment.amount.currency(),
            );
            payment.updated_at = now;
        }
        // Như `ledger` thật: giữ chỗ số hoàn (dòng `pending`) TRƯỚC khi gọi đối tác; đối tác lỗi tạm thì dòng ở lại
        // `pending` và lỗi trả về.
        let busy_now = state.busy_refunds > 0;
        if busy_now {
            state.busy_refunds -= 1;
        }
        let made = Refund {
            id: Uuid::now_v7(),
            payment_id: refund.payment,
            amount: refund.amount,
            status: if busy_now { "pending" } else { "succeeded" }.to_owned(),
            provider_ref: None,
            reason: refund.reason,
            reference: refund.reference,
            created_at: now,
            updated_at: now,
        };
        state.refunds.push(made.clone());
        if busy_now {
            return Err(busy());
        }
        Ok(Submitted::Created(made))
    }

    async fn refund_by_reference(
        &self,
        _: &TenantContext,
        payment: Uuid,
        reference: &str,
    ) -> Result<Option<Refund>, Error> {
        Ok(lock(&self.state)
            .refunds
            .iter()
            .find(|found| found.payment_id == payment && found.reference == reference)
            .cloned())
    }

    async fn payment(&self, _: &TenantContext, id: Uuid) -> Result<Option<Payment>, Error> {
        Ok(lock(&self.state).payments.iter().find(|found| found.id == id).cloned())
    }

    async fn balances(
        &self,
        _: &TenantContext,
        keys: &[AccountKey],
        _: Option<Date>,
    ) -> Result<Vec<Money>, Error> {
        let normals: Vec<Side> = {
            let state = lock(&self.state);
            keys.iter()
                .map(|key| {
                    state
                        .accounts
                        .get(&Self::account_id(key))
                        .copied()
                        .or_else(|| normal_side_of(&key.purpose))
                        .unwrap_or(Side::Debit)
                })
                .collect()
        };
        Ok(keys
            .iter()
            .zip(normals)
            .map(|(key, normal)| {
                let net = self.net_debit(key);
                Money::new(if normal == Side::Debit { net } else { -net }, key.currency)
            })
            .collect())
    }

    async fn flow_settings(&self, _: &TenantContext, org: OrgId) -> Result<FlowSettings, Error> {
        Ok(FlowSettings {
            org_id: org.as_uuid(),
            source_org_id: None,
            mode: FlowMode::SelfCollect,
            payment_provider: Some(FAKE_LEDGER_PROVIDER.to_owned()),
            payout_provider: None,
            hold_days: 0,
            cod_remittance: CodRemittance::PartnerCollection,
            inherited: true,
            updated_at: None,
        })
    }

    async fn settle(
        &self,
        _: &TenantContext,
        _: Actor,
        _: Settlement,
    ) -> Result<Submitted<Settled>, Error> {
        missing("settle")
    }

    async fn hold_status(
        &self,
        _: &TenantContext,
        _: &str,
        _: &str,
    ) -> Result<Option<Hold>, Error> {
        missing("hold_status")
    }

    async fn create_payout(
        &self,
        _: &TenantContext,
        _: Actor,
        _: NewPayout,
    ) -> Result<Submitted<Payout>, Error> {
        missing("create_payout")
    }

    async fn create_transfer_payment(
        &self,
        _: &TenantContext,
        _: Actor,
        payment: NewTransferPayment,
    ) -> Result<Submitted<Payment>, Error> {
        let org = payment.org;
        let request = PaymentRequest {
            provider: None,
            method: "bank_transfer".to_owned(),
            amount: payment.amount,
            description: payment.description,
            source_module: payment.source_module,
            source_id: payment.source_id,
            reference: payment.reference,
            expires_by: payment.expires_by,
        };
        Ok(self.create_payment_of(org, request, true))
    }

    async fn exchange_rate(
        &self,
        _: &TenantContext,
        _: Currency,
        _: Currency,
        _: Date,
    ) -> Result<Option<ExchangeRate>, Error> {
        Ok(None)
    }

    async fn book_currency(&self, _: &TenantContext, _: OrgId) -> Result<Currency, Error> {
        Ok(Currency::VND)
    }

    async fn journal(
        &self,
        _: &TenantContext,
        _: JournalQuery,
    ) -> Result<Page<JournalLine>, Error> {
        missing("journal")
    }
}
