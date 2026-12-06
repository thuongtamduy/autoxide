//! Máy trạng thái của đơn (đặc tả 45 mục "Máy trạng thái đơn"). Bảng chuyển hợp lệ là hằng
//! [`TRANSITIONS`]; MỌI lần đổi `status` đi qua [`apply`]: kiểm bảng, ghi `orders_status_history`,
//! ghi event (outbox) — cùng transaction với thay đổi của bên gọi. Không có chỗ nào khác gán cột
//! `status` của đơn (test `status_is_only_changed_by_lifecycle` đọc mã nguồn để kiểm).
//!
//! Bên gọi khoá dòng đơn trước ([`lock`]): huỷ và thanh toán cùng lúc thì bên sau thấy trạng thái
//! mới và làm nhánh đúng. Chuyển tới đúng trạng thái đang có là thành công, không làm gì (event giao
//! lại, nhận lại thanh toán).

use autoxide_kernel::db::{InTenant, Queries as _, TenantKey, TenantTx, Update};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{OrderStatus, hold_reference};
use crate::entity::line::Model as Line;
use crate::entity::order::Model as Order;
use crate::entity::status_history::Model as StatusHistory;
use crate::errors;
use crate::events::{
    OrderBefore, OrderCancelled, OrderChange, OrderCompleted, OrderConfirmed, OrderDelivered,
    OrderLineSnapshot, OrderPlaced, OrderSnapshot, OrderStatusChanged,
};

use OrderStatus::{
    Cancelled, Completed, Confirmed, Delivered, DeliveryFailed, PendingPayment, Preparing, Shipping,
};

/// Các chuyển hợp lệ (từ, sang).
pub(crate) const TRANSITIONS: [(OrderStatus, OrderStatus); 13] = [
    (PendingPayment, Confirmed),
    (PendingPayment, Cancelled),
    (Confirmed, Preparing),
    (Confirmed, Delivered),
    (Confirmed, Cancelled),
    (Preparing, Shipping),
    (Preparing, Cancelled),
    (Shipping, Delivered),
    (Shipping, DeliveryFailed),
    (DeliveryFailed, Shipping),
    (DeliveryFailed, Cancelled),
    (Delivered, Completed),
    // Event "đã giao" của hãng tới trước "đã lấy hàng" (đặc tả 45 "Nhận lại event").
    (Preparing, Delivered),
];

pub(crate) fn allowed(from: OrderStatus, to: OrderStatus) -> bool {
    TRANSITIONS.contains(&(from, to))
}

/// Ai / cái gì gây ra một chuyển.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    Buyer,
    Staff,
    System,
    Payment,
    Shipping,
}

impl Cause {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Cause::Buyer => "buyer",
            Cause::Staff => "staff",
            Cause::Shipping => "shipping",
            Cause::System => "system",
            Cause::Payment => "payment",
        }
    }
}

/// Một lần chuyển.
#[derive(Debug, Clone)]
pub(crate) struct Transition {
    pub to: OrderStatus,
    pub cause: Cause,
    pub actor: Actor,
    pub reason: Option<String>,
    /// Huỷ đơn đã thu: ghi lượt hoàn `pending` cho phần còn lại của mọi khoản đã thu CÙNG transaction huỷ, giữ lại
    /// số này của khoản trả trước (người mua huỷ sau mốc chốt). `None`: chuyển không hoàn gì.
    pub refund_keep: Option<i64>,
}

impl Transition {
    pub(crate) fn new(to: OrderStatus, cause: Cause, actor: Actor) -> Self {
        Transition { to, cause, actor, reason: None, refund_keep: None }
    }

    /// Huỷ và hoàn tiền đã thu, giữ lại `keep` của khoản trả trước (xem [`Transition::refund_keep`]).
    #[must_use]
    pub(crate) fn refund_paid(mut self, keep: i64) -> Self {
        self.refund_keep = Some(keep.max(0));
        self
    }

    #[must_use]
    pub(crate) fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Kết quả của [`apply`].
#[derive(Debug, Clone)]
pub(crate) enum Applied {
    /// Đã chuyển.
    Changed,
    /// Đơn đã ở trạng thái đích: không làm gì.
    Already(Box<Order>),
}

/// Câu `UPDATE` của một dòng đơn, cho `edit` của [`apply`] thêm cột.
pub(crate) type OrderUpdate<'t> = Update<'t, InTenant, Order>;

/// Đọc và khoá dòng đơn `id` tới hết `transaction` (transaction GHI của khách: handle lọc theo khách).
pub(crate) async fn lock(transaction: &TenantTx, id: Uuid) -> Result<Order, Error> {
    transaction
        .find::<Order>()
        .for_update()
        .filter(Order::ID.eq(id))
        .one()
        .await?
        .ok_or_else(errors::order_not_found)
}

/// Chuyển đơn `current` (đã khoá bằng [`lock`]) theo `transition`; `edit` thêm vào câu `UPDATE` các cột
/// khác của đơn đổi trong cùng lần ghi (tiền đã thu, lý do huỷ…). Câu chỉ ghi các cột được đặt (như
/// ActiveModel cũ), và `edit` không được đặt lại cột mà hàm này đã đặt (`status`, `version`, `updated_at`,
/// mốc thời gian của trạng thái).
pub(crate) async fn apply(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    current: Order,
    transition: &Transition,
    // `for<'t>`: closure nhận câu `UPDATE` mượn transaction với mọi lifetime (xem `carts::edit_cart`).
    edit: impl for<'t> FnOnce(OrderUpdate<'t>) -> OrderUpdate<'t>,
) -> Result<Applied, Error> {
    let from = OrderStatus::parse(&current.status)
        .ok_or_else(|| Error::internal(format!("unknown order status `{}`", current.status)))?;
    if from == transition.to {
        return Ok(Applied::Already(Box::new(current)));
    }
    if !allowed(from, transition.to) {
        return Err(errors::invalid_transition(from, transition.to));
    }
    let now = crate::service::now();
    // Chỗ DUY NHẤT gán cột `status` của đơn.
    let update = transaction
        .update::<Order>()
        .set(Order::STATUS, transition.to.as_str().to_owned())
        .set(Order::VERSION, current.version + 1)
        .set(Order::UPDATED_AT, now);
    let updated = edit(stamp(update, transition.to, now))
        .filter(Order::ID.eq(current.id))
        .returning()
        .await?
        .into_iter()
        .next()
        .ok_or_else(errors::order_not_found)?;
    record_history(transaction, tenant, updated.id, Some(from), transition, now).await?;
    emit(transaction, tenant, outbox, &updated, Some(from), transition).await?;
    // Lượt hoàn ghi cùng transaction huỷ: huỷ đã commit thì lượt hoàn chắc chắn có, kể cả khi gửi cổng sau đó lỗi
    // (gọi huỷ lại hay job `orders.resend_refunds` gửi lại).
    if transition.to == Cancelled
        && let Some(keep) = transition.refund_keep
    {
        crate::refunds::reserve_cancel_refunds(transaction, tenant, &updated, keep).await?;
    }
    Ok(Applied::Changed)
}

/// Tạo đơn mới ở trạng thái `transition.to` (`pending_payment` hay `confirmed`): chèn dòng đơn,
/// ghi lịch sử và event `orders.order_placed` (+ `orders.order_confirmed` khi tạo thẳng ở
/// `confirmed`). Dòng đơn (`orders_lines`) phải chèn TRƯỚC để event mang đủ dòng.
pub(crate) async fn create(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    mut row: Order,
    transition: &Transition,
) -> Result<Order, Error> {
    let now = crate::service::now();
    row.status = transition.to.as_str().to_owned();
    stamp_new(&mut row, transition.to, now);
    transaction.insert(row.clone()).exec().await?;
    let created = row;
    record_history(transaction, tenant, created.id, None, transition, now).await?;
    let after = payload(transaction, &created).await?;
    let subject = Some(format!("orders.order:{}", created.id));
    let change = OrderChange { before: None, after };
    outbox
        .record(
            transaction,
            tenant,
            transition.actor,
            subject.clone(),
            &OrderPlaced(change.clone()),
        )
        .await?;
    if transition.to == Confirmed {
        outbox
            .record(transaction, tenant, transition.actor, subject, &OrderConfirmed(change))
            .await?;
    }
    Ok(created)
}

/// Ghi mốc thời gian theo trạng thái đích (câu `UPDATE` của [`apply`]).
fn stamp(update: OrderUpdate<'_>, to: OrderStatus, now: Timestamp) -> OrderUpdate<'_> {
    match to {
        Confirmed => update.set(Order::CONFIRMED_AT, Some(now)),
        // Hàng đã tới tay người mua (kho ghi `sale` theo `orders.order_delivered`, UT-1).
        Delivered => update
            .set(Order::DELIVERED_AT, Some(now))
            .set(Order::FULFILLMENT_STATUS, "fulfilled".to_owned()),
        Completed => update.set(Order::COMPLETED_AT, Some(now)),
        Cancelled => update.set(Order::CANCELLED_AT, Some(now)),
        PendingPayment | Preparing | Shipping | DeliveryFailed => update,
    }
}

/// Cùng mốc thời gian như [`stamp`], trên dòng đơn mới của [`create`].
fn stamp_new(row: &mut Order, to: OrderStatus, now: Timestamp) {
    match to {
        Confirmed => row.confirmed_at = Some(now),
        Delivered => {
            row.delivered_at = Some(now);
            row.fulfillment_status = "fulfilled".to_owned();
        }
        Completed => row.completed_at = Some(now),
        Cancelled => row.cancelled_at = Some(now),
        PendingPayment | Preparing | Shipping | DeliveryFailed => {}
    }
}

/// Dòng lịch sử của một lần chuyển (`from` = `None`: đơn mới).
pub(crate) async fn record_history(
    transaction: &TenantTx,
    tenant: &TenantContext,
    order_id: Uuid,
    from: Option<OrderStatus>,
    transition: &Transition,
    at: Timestamp,
) -> Result<(), Error> {
    transaction
        .insert(StatusHistory {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            order_id,
            from_status: from.map(|status| status.as_str().to_owned()),
            to_status: transition.to.as_str().to_owned(),
            cause: transition.cause.as_str().to_owned(),
            actor_id: transition.actor.user_id,
            reason: transition.reason.clone(),
            at,
        })
        .exec()
        .await?;
    Ok(())
}

/// Thân event của đơn: định danh, trạng thái, tiền, dòng (biến thể, số lượng, kho).
pub(crate) async fn payload(transaction: &TenantTx, order: &Order) -> Result<OrderSnapshot, Error> {
    let lines = transaction
        .find::<Line>()
        .filter(Line::ORDER_ID.eq(order.id))
        .order_asc(Line::ID)
        .all()
        .await?;
    // Tiền người mua trả cho hàng hoá (sau giảm, gồm thuế, không phí giao) — cơ sở tính tổng chi và
    // điểm của `customers`.
    let goods: i64 = lines.iter().map(|line| line.total_minor).sum();
    // … không gồm phần trả bằng điểm / thẻ quà tặng (bước 47).
    let tendered = crate::tenders::tendered_minor(transaction, order.id).await?;
    let goods_paid = (goods - tendered).max(0);
    let money = |minor: i64| Money::from_columns(minor, &order.currency);
    let lines = lines
        .iter()
        .map(|line| {
            Ok(OrderLineSnapshot {
                line_id: line.id,
                line_key: line.line_key.clone(),
                variant_id: line.variant_id,
                product_id: line.product_id,
                seller_org_id: line.seller_org_id,
                quantity: line.quantity,
                warehouse_org_id: line.warehouse_org_id,
                net: money(line.total_minor)?,
                tax: money(line.tax_minor)?,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(OrderSnapshot {
        order_id: order.id,
        tenant_id: order.tenant_id.as_uuid(),
        org_id: order.org_id,
        channel: order.channel.clone(),
        number: order.number.clone(),
        status: order.status.clone(),
        payment_status: order.payment_status.clone(),
        payment_method: order.payment_method.clone(),
        funds_flow: order.funds_flow.clone(),
        buyer_user_id: order.buyer_user_id,
        // Khoá liên hệ của số người mua (HMAC theo khách, không phải số): `customers` nhận diện
        // khách quen không có tài khoản.
        buyer_key: order.buyer_key.clone(),
        placed_at: order.placed_at,
        hold_reference: hold_reference(order.id),
        total: money(order.total_minor)?,
        paid: money(order.paid_minor)?,
        goods_paid: money(goods_paid)?,
        lines,
        cause: None,
        delivered_lines: None,
    })
}

/// Event của một lần chuyển: `orders.order_status_changed` luôn, cộng event riêng của trạng thái đích.
pub(crate) async fn emit(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    order: &Order,
    from: Option<OrderStatus>,
    transition: &Transition,
) -> Result<(), Error> {
    let mut after = payload(transaction, order).await?;
    after.cause =
        Some(transition.reason.clone().unwrap_or_else(|| transition.cause.as_str().to_owned()));
    let before =
        from.map(|from| OrderBefore { order_id: order.id, status: from.as_str().to_owned() });
    let change = OrderChange { before, after };
    let subject = Some(format!("orders.order:{}", order.id));
    let actor = transition.actor;
    outbox
        .record(transaction, tenant, actor, subject.clone(), &OrderStatusChanged(change.clone()))
        .await?;
    match transition.to {
        Confirmed => {
            outbox.record(transaction, tenant, actor, subject, &OrderConfirmed(change)).await
        }
        Cancelled => {
            outbox.record(transaction, tenant, actor, subject, &OrderCancelled(change)).await
        }
        Delivered => {
            // Phần mỗi dòng chưa đi theo lần giao lẻ nào (kho xuất đúng phần này, kèm serial đã ghi).
            let mut change = change;
            change.after.delivered_lines =
                Some(crate::fulfillments::undelivered_lines(transaction, order.id).await?);
            outbox.record(transaction, tenant, actor, subject, &OrderDelivered(change)).await
        }
        Completed => {
            outbox.record(transaction, tenant, actor, subject, &OrderCompleted(change)).await
        }
        PendingPayment | Preparing | Shipping | DeliveryFailed => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transition_in_table_is_allowed_others_rejected() {
        for from in OrderStatus::ALL {
            for to in OrderStatus::ALL {
                let expected = TRANSITIONS.contains(&(from, to));
                assert_eq!(allowed(from, to), expected, "{from} -> {to}");
            }
        }
        // Đơn đã huỷ hay hoàn tất không đi đâu nữa.
        for to in OrderStatus::ALL {
            assert!(!allowed(Cancelled, to));
            assert!(!allowed(Completed, to));
        }
        assert!(allowed(PendingPayment, Confirmed));
        assert!(!allowed(PendingPayment, Shipping));
    }

    /// Tên mà file dùng cho record `entity::order::Model`: đường dẫn `order::Model`, và mọi tên đặt trong
    /// `use …entity::order::…` (`Model as Order`, `Model as OrderRow`, hay `Model` trần). `text` đã bỏ khoảng trắng.
    fn order_names(text: &str) -> Vec<String> {
        let mut names = vec!["order::Model".to_owned()];
        for (start, found) in text.match_indices("entity::order::") {
            let rest = &text[start + found.len()..];
            let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
            let items = statement.trim_start_matches('{').trim_end_matches('}');
            for item in items.split(',') {
                match item.strip_prefix("Modelas") {
                    Some(alias) => names.push(alias.to_owned()),
                    None if item == "Model" => names.push("Model".to_owned()),
                    None => {}
                }
            }
        }
        names
    }

    /// Có câu ghi cột `status` của đơn (UPDATE / upsert) qua một trong các tên `names` không.
    fn writes_status(text: &str, names: &[String]) -> bool {
        names.iter().any(|name| {
            [
                format!("set({name}::STATUS"),
                format!("set_expr({name}::STATUS"),
                format!("{name}::STATUS.updated()"),
                format!("{name}::STATUS.set_to("),
            ]
            .iter()
            .any(|write| text.contains(write.as_str()))
        })
    }

    /// Phần sau `{` mở tới `}` khớp với nó (không gồm hai dấu).
    fn braced(body: &str) -> &str {
        let mut depth = 1;
        let end = body
            .char_indices()
            .find(|(_, c)| {
                match c {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .map_or(body.len(), |(index, _)| index);
        &body[..end]
    }

    /// Các trường cấp ngoài cùng của một khối `{ … }` (tách ở dấu phẩy không nằm trong ngoặc).
    fn fields(body: &str) -> Vec<&str> {
        let (mut fields, mut depth, mut from) = (Vec::new(), 0, 0);
        for (index, c) in body.char_indices() {
            match c {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    fields.push(&body[from..index]);
                    from = index + 1;
                }
                _ => {}
            }
        }
        fields.push(&body[from..]);
        fields
    }

    /// Có khối dựng dòng đơn mới (`Order { … }` dưới một trong các tên `names`) nào đặt `status` khác chỗ trống
    /// mà [`create`] ghi đè không (kể cả viết tắt `status,`). `text` đã bỏ khoảng trắng.
    fn literal_sets_status(text: &str, names: &[String]) -> bool {
        names.iter().any(|name| {
            let open = format!("{name}{{");
            text.match_indices(open.as_str()).any(|(start, found)| {
                // Đúng tên này, không phải đuôi của tên khác (`SubOrder {`).
                let alone = text[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                alone
                    && fields(braced(&text[start + found.len()..])).iter().any(|field| {
                        (*field == "status" || field.starts_with("status:"))
                            && *field != UNPLACED_STATUS
                    })
            })
        })
    }

    /// Trường `status` của dòng đơn mới dựng ở chỗ khác (đã bỏ khoảng trắng): để trống, [`create`] ghi trạng
    /// thái đầu.
    const UNPLACED_STATUS: &str = "status:String::new()";

    /// Nguồn bỏ comment `//` và mọi khoảng trắng: một câu viết xuống dòng (`.set(\n Order::STATUS`), hay một
    /// trường đứng sau dòng comment, vẫn bị bắt. Comment là `//` ở đầu dòng hay sau khoảng trắng (không cắt
    /// `https://` trong chuỗi).
    fn compact(text: &str) -> String {
        text.lines()
            .map(|line| {
                let start =
                    if line.trim_start().starts_with("//") { Some(0) } else { line.find(" //") };
                start.map_or(line, |start| &line[..start])
            })
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    /// Một file nguồn có ghi `status` của đơn ngoài `lifecycle.rs` không. `in_tests`: file trong `tests/` — dòng
    /// đơn dựng trong bộ nhớ cho unit test (ở đó, hay sau `#[cfg(test)]`) không ghi database, nên chỉ xét câu
    /// UPDATE / upsert; dòng đơn dựng ở mã chạy thật thì xét cả literal.
    fn assigns_status(text: &str, in_tests: bool) -> bool {
        let text = compact(text);
        let names = order_names(&text);
        let code =
            if in_tests { "" } else { text.split("#[cfg(test)]").next().unwrap_or_default() };
        writes_status(&text, &names) || literal_sets_status(code, &names)
    }

    #[test]
    fn bai_kiem_trang_thai_bat_moi_cach_viet() {
        let cases = [
            ("use crate::entity::order::Model as Order;\nx.set(Order::STATUS, s)", true),
            ("use crate::entity::order::Model as Order;\nx.set(\n    Order::STATUS,\n s)", true),
            ("use crate::entity::order::Model as OrderRow;\nx.set_expr(OrderRow::STATUS, e)", true),
            ("use crate::entity::order::{self, Model as O};\nO::STATUS.updated()", true),
            ("x.set(order::Model::STATUS, s)", true),
            ("use crate::entity::order::Model as OrderRow;\nOrderRow { id, status: s, x }", true),
            ("use crate::entity::order::Model as Order;\nOrder {\n id,\n status,\n}", true),
            (
                "use crate::entity::order::Model as Order;\nOrder {\n id: 1,\n // x\n status: s,\n}",
                true,
            ),
            (
                "use crate::entity::order::Model as Order;\nOrder { url: \"https://a\", status: s }",
                true,
            ),
            (
                "use crate::entity::order::Model as Order;\nOrder { status: String::new(), x: f(a, b) }",
                false,
            ),
            ("use crate::entity::order::Model as OrderRow;\nOrderRow::STATUS.is_in(v)", false),
            ("use crate::entity::review::Model as Review;\nx.set(Review::STATUS, s)", false),
            ("use crate::entity::order::Model as Order;\nSubOrder { status: s }", false),
            ("use crate::entity::order::Model as Order;\n#[cfg(test)]\nOrder { status: s }", false),
        ];
        for (text, expected) in cases {
            assert_eq!(assigns_status(text, false), expected, "{text}");
        }
        // Trong `tests/`: chỉ câu ghi, không xét literal.
        assert!(!assigns_status(
            "use crate::entity::order::Model as Order;\nOrder { status: s }",
            true
        ));
        assert!(assigns_status(
            "use crate::entity::order::Model as Order;\nx.set(Order::STATUS, s)",
            true
        ));
    }

    #[test]
    fn status_is_only_changed_by_lifecycle() {
        // Đọc mã nguồn của crate: chỉ file này gán cột `status` của đơn (`.set(Order::STATUS, …)`).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && !path.ends_with("lifecycle.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let in_tests = path.components().any(|part| part.as_os_str() == "tests");
                    if assigns_status(&text, in_tests) {
                        offenders.push(path.display().to_string());
                    }
                }
            }
        }
        assert!(offenders.is_empty(), "order status assigned outside lifecycle.rs: {offenders:?}");
    }
}

/// Thử phá state machine của đơn. Bảng nhỏ nên kiểm vét cạn các tính chất
/// của đồ thị; dãy lệnh ngẫu nhiên (đúng như người mua, nhân viên, hãng và cổng thanh toán gửi lệch thứ tự)
/// thì sinh bằng proptest.
#[cfg(test)]
mod properties {
    use super::*;
    use crate::policy::Policy;
    use proptest::prelude::*;

    const TERMINAL: [OrderStatus; 2] = [Cancelled, Completed];

    /// Các trạng thái đi tới được từ `start` qua các chuyển hợp lệ.
    fn reachable(start: OrderStatus) -> Vec<OrderStatus> {
        let mut seen = vec![start];
        let mut index = 0;
        while let Some(&from) = seen.get(index) {
            for (source, to) in TRANSITIONS {
                if source == from && !seen.contains(&to) {
                    seen.push(to);
                }
            }
            index += 1;
        }
        seen
    }

    #[test]
    fn do_thi_trang_thai_dung_hinh() {
        for (from, to) in TRANSITIONS {
            assert_ne!(from, to, "vòng về chính nó: {from}");
            assert!(!TERMINAL.contains(&from), "đi ra từ trạng thái cuối: {from} -> {to}");
        }
        // Mọi trạng thái đi tới được từ lúc tạo đơn (chờ thanh toán hay đã xác nhận).
        let from_start = reachable(PendingPayment);
        for status in OrderStatus::ALL {
            assert!(from_start.contains(&status), "không tới được {status}");
            // Không đơn nào kẹt mãi: từ mọi trạng thái đều tới được một trạng thái cuối.
            assert!(
                reachable(status).iter().any(|status| TERMINAL.contains(status)),
                "{status} không tới được trạng thái cuối"
            );
        }
        // Đã giao thì không còn huỷ (đơn đã giao đi qua trả hàng, không qua huỷ).
        for status in [Delivered, Completed] {
            assert!(!reachable(status).contains(&Cancelled), "{status} -> cancelled");
        }
    }

    #[test]
    fn nguoi_mua_chi_huy_duoc_khi_chuyen_huy_hop_le() {
        for until in OrderStatus::ALL {
            let policy = Policy {
                buyer_cancel_until: until,
                acceptance_hours: 24,
                return_window_days: 7,
                cod_enabled: true,
                allowed_return_reasons: Vec::new(),
                return_photo_reasons: Vec::new(),
                pickup_cancel_on_expiry: false,
            };
            for status in OrderStatus::ALL {
                if policy.buyer_may_cancel(status) {
                    assert!(allowed(status, Cancelled), "{until}: {status}");
                    assert!(!matches!(status, Shipping | Delivered | DeliveryFailed | Completed));
                }
            }
        }
    }

    proptest! {
        #[test]
        fn day_lenh_bat_ky_khong_ra_khoi_trang_thai_cuoi(
            first in prop_oneof![Just(PendingPayment), Just(Confirmed)],
            commands in proptest::collection::vec(proptest::sample::select(OrderStatus::ALL.to_vec()), 0..40),
        ) {
            // Mô hình của `apply`: cùng trạng thái thì không làm gì; chuyển không hợp lệ bị từ chối.
            let mut status = first;
            let mut history = vec![status];
            for to in commands {
                if to != status && allowed(status, to) {
                    prop_assert!(!TERMINAL.contains(&status));
                    status = to;
                    history.push(status);
                }
            }
            // Đã thu tiền (rời `pending_payment`) thì không quay lại chờ thanh toán.
            let left = history.iter().position(|status| *status != PendingPayment);
            if let Some(left) = left {
                prop_assert!(!history[left..].contains(&PendingPayment));
            }
            // Mỗi bước kế tiếp đều nằm trong bảng.
            for pair in history.windows(2) {
                prop_assert!(TRANSITIONS.contains(&(pair[0], pair[1])));
            }
        }
    }
}
