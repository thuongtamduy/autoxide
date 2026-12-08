//! Permission của module `forms`. Bài gửi chứa dữ liệu cá nhân: đọc cần `forms.read`, xuất
//! và xoá theo email (quyền của chủ dữ liệu) tách riêng thành `forms.export`. Đổi địa chỉ nhận
//! mail báo (mail chứa câu trả lời) cần thêm `forms.read`. Gửi bài mà không qua lớp chống spam
//! cho người lạ cần `forms.submit` — chỉ đăng nhập thôi là chưa đủ.

// Theo nút (bước 34): đọc, quản lý, duyệt, xuất áp theo độ sâu — người của một cửa hàng chỉ
// thấy form của cửa hàng mình. Xuất / xoá theo email chạm mọi form nên cần độ sâu `tenant`.
use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const FORMS_READ: ScopedPermission = ScopedPermission::new(
    "forms.read",
    "Read forms and their submissions (answers and sender emails masked without \
         `forms.read_personal`).",
)
.with_risk(Risk::SensitiveData);
pub(crate) const FORMS_MANAGE: ScopedPermission = ScopedPermission::new(
    "forms.manage",
    "Create, change, open, close and delete forms. Setting `notify_emails` (the mails carry \
     the answers) also needs `forms.read`.",
);
pub(crate) const FORMS_REVIEW: ScopedPermission = ScopedPermission::new(
    "forms.review",
    "Mark submissions read, archived, spam or not spam, and delete single submissions.",
);
pub(crate) const FORMS_EXPORT: ScopedPermission = ScopedPermission::new(
    "forms.export",
    "Export submissions as CSV (also needs `forms.read_personal`), and export or delete every submission of an \
     email address.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const FORMS_SUBMIT: Permission = Permission::new(
    "forms.submit",
    "Send form submissions without the anti-spam checks for anonymous visitors — for a website \
     server's own API key; still limited per account.",
);

// Câu trả lời và email người gửi (bước 54 P8): câu trả lời tự do có thể chứa dữ liệu nhạy cảm (giấy tờ, sức khoẻ),
// nên xếp `sensitive` — thiếu quyền này (ở đơn vị của form) thì trả về đã che; có thì mỗi lần đọc ghi audit.
pub(crate) const FORMS_READ_PERSONAL: ScopedPermission = ScopedPermission::new(
    "forms.read_personal",
    "See submission answers and sender emails unmasked, for forms of the units it is granted at (every such read is \
     recorded in the audit log).",
)
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        FORMS_READ.permission(),
        FORMS_MANAGE.permission(),
        FORMS_REVIEW.permission(),
        FORMS_EXPORT.permission(),
        FORMS_SUBMIT,
        FORMS_READ_PERSONAL.permission(),
    ]
}
