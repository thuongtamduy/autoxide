//! Bảng của module `newsletter` (lớp `db` của kernel, D-20261126-kernel-data-layer). Chỉ dùng trong module này.

mod campaign;
mod delivery;
mod list;
mod subscriber;
mod subscription;
mod suppression;

pub(crate) use campaign::CampaignRow;
pub(crate) use delivery::DeliveryRow;
pub(crate) use list::ListRow;
pub(crate) use subscriber::SubscriberRow;
pub(crate) use subscription::SubscriptionRow;
pub(crate) use suppression::SuppressionRow;
