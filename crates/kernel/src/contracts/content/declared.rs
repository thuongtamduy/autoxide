//! What a module declares: its kinds of records and how each input field is treated, checked when the server starts.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::access::{Permission, PermissionCatalog};
use crate::event::EventCatalog;

/// The input name of [`ContentField::never_the_rest`].
pub const EVERY_OTHER_INPUT: &str = "*";

/// A kind of records whose content may be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentKind {
    key: &'static str,
    label: &'static str,
    path: &'static str,
    read: Permission,
    read_personal: Option<Permission>,
    owned: bool,
    topics: &'static [&'static str],
    changed: &'static [&'static str],
    removed: &'static [&'static str],
}

impl ContentKind {
    /// - `key`: `<module>.<kind>`, the part before `:` in the subject of its events (`notes.note:<id>`);
    /// - `label`: what one is, in English, singular (`note`), translated by the key `text:<label>`;
    /// - `path`: where the API answers one, with `{id}` (`/api/v1/notes/{id}`);
    /// - `read`: the permission that shows a record in its own module. A scanner shows what it found only to people who
    ///   hold it at the record's unit ([`Contents::may_read`](super::Contents::may_read)).
    pub const fn new(
        key: &'static str,
        label: &'static str,
        path: &'static str,
        read: Permission,
    ) -> Self {
        ContentKind {
            key,
            label,
            path,
            read,
            read_personal: None,
            owned: false,
            topics: &[],
            changed: &[],
            removed: &[],
        }
    }

    /// Its records belong to a person ([`ContentRecord::owner_id`](super::ContentRecord::owner_id)): someone who holds
    /// the permission at depth `own` reaches only their own.
    #[must_use]
    pub const fn owned(self) -> Self {
        ContentKind { owned: true, ..self }
    }

    /// The permission that shows its personal fields unmasked in its own module (`<module>.read_personal`; the
    /// permission given to [`new`](Self::new) when that one already shows everything). Required for a kind with a
    /// [`ContentField::personal`]: whoever sees the field masked must not read it in what a scanner found. A person
    /// needs only `read` for a record of their own.
    #[must_use]
    pub const fn personal_with(self, permission: Permission) -> Self {
        ContentKind { read_personal: Some(permission), ..self }
    }

    /// The events of the module after which a record must be read again. Their subject is `<key>:<id>`. Moves to and from
    /// the trash count, and so does **every change of [`ContentRecord::public`](super::ContentRecord::public)**, also
    /// one that comes with time (a planned publication): content is sent outside only once it is public, so without that
    /// event nobody looks at it when it is published.
    #[must_use]
    pub const fn changed_by(self, events: &'static [&'static str]) -> Self {
        ContentKind { changed: events, ..self }
    }

    /// The events of the module after which a record is gone for good. Records deleted with the account of their owner may
    /// have none: a scanner drops what it kept about them on `USER_DELETED`.
    #[must_use]
    pub const fn removed_by(self, events: &'static [&'static str]) -> Self {
        ContentKind { removed: events, ..self }
    }

    /// A hint of what is worth looking for (`goods`, `conduct`…). The kernel gives these words no meaning; the scanner
    /// documents the ones it knows. None: the scanner decides.
    #[must_use]
    pub const fn topics(self, topics: &'static [&'static str]) -> Self {
        ContentKind { topics, ..self }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn label(&self) -> &'static str {
        self.label
    }

    pub const fn path(&self) -> &'static str {
        self.path
    }

    pub const fn read(&self) -> Permission {
        self.read
    }

    /// [`personal_with`](Self::personal_with).
    pub const fn read_personal(&self) -> Option<Permission> {
        self.read_personal
    }

    pub const fn is_owned(&self) -> bool {
        self.owned
    }

    pub const fn declared_topics(&self) -> &'static [&'static str] {
        self.topics
    }

    pub const fn changed(&self) -> &'static [&'static str] {
        self.changed
    }

    pub const fn removed(&self) -> &'static [&'static str] {
        self.removed
    }

    /// Where the API answers the record `id`.
    pub fn address(&self, id: Uuid) -> String {
        self.path.replace("{id}", &id.to_string())
    }
}

/// How a field may be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reading {
    /// Read on this server, and sent to a service outside it once the tenant turned that on.
    Outside,
    /// Read on this server only.
    Here,
    /// Personal data: read on this server only.
    Personal,
    /// Not read, for this reason.
    Never(&'static str),
}

impl Reading {
    /// The name in the API (`outside`, `here`, `personal`, `never`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Reading::Outside => "outside",
            Reading::Here => "here",
            Reading::Personal => "personal",
            Reading::Never(_) => "never",
        }
    }
}

/// How input fields of the module are treated. An input is named as in the OpenAPI document, `<schema>.<property>`
/// (`CreateNoteRequest.title`); a body that is not JSON is named by its operation, `POST /catalog/files`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentField {
    kind: &'static str,
    name: &'static str,
    reading: Reading,
    inputs: &'static [&'static str],
}

impl ContentField {
    /// What people type into `inputs` ends in the field `name` of the kind `kind` ([`ContentText::field`]), and may be
    /// sent to a service outside this server (an AI model) once the tenant turned that on. For what the public sees
    /// anyway; never for personal data.
    ///
    /// [`ContentText::field`]: super::ContentText::field
    pub const fn outside(
        kind: &'static str,
        name: &'static str,
        inputs: &'static [&'static str],
    ) -> Self {
        ContentField { kind, name, reading: Reading::Outside, inputs }
    }

    /// Like [`outside`](Self::outside), but read on this server only (looking for words).
    pub const fn here(
        kind: &'static str,
        name: &'static str,
        inputs: &'static [&'static str],
    ) -> Self {
        ContentField { kind, name, reading: Reading::Here, inputs }
    }

    /// Like [`here`](Self::here), for a field that holds personal data: it never leaves this server.
    pub const fn personal(
        kind: &'static str,
        name: &'static str,
        inputs: &'static [&'static str],
    ) -> Self {
        ContentField { kind, name, reading: Reading::Personal, inputs }
    }

    /// `inputs` are not read. `reason`: a sentence in English a person can judge (a secret, an identity paper, a request
    /// of a data subject, neither text nor a picture…).
    pub const fn never(reason: &'static str, inputs: &'static [&'static str]) -> Self {
        ContentField { kind: "", name: "", reading: Reading::Never(reason), inputs }
    }

    /// Every input of the module not named by another field is not read, for one reason that fits them all. New inputs
    /// then pass the test unseen: use it only where no input can ever qualify (accounts, legal records).
    pub const fn never_the_rest(reason: &'static str) -> Self {
        Self::never(reason, &[EVERY_OTHER_INPUT])
    }

    /// The kind the field belongs to; empty when it is never read.
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// Its name in the records; empty when it is never read.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn reading(&self) -> Reading {
        self.reading
    }

    pub const fn inputs(&self) -> &'static [&'static str] {
        self.inputs
    }

    const fn is_read(&self) -> bool {
        !matches!(self.reading, Reading::Never(_))
    }

    // Chỉ testkit gọi (`undeclared_content`): ẩn khỏi tài liệu nên không thuộc bề mặt ổn định.
    #[doc(hidden)]
    /// What is wrong with reading an input at `path`, the names of every part of the body around it included
    /// (`ItemRequest.payment.card.holder`). The server checks only the declared names when it starts; an input in a
    /// nested type is named after that type, so the test kit asks this for every path of the OpenAPI document that
    /// leads to it.
    pub fn path_problem(&self, path: &str) -> Option<String> {
        self.is_read().then(|| name_problem(path, self.reading)).flatten()
    }
}

/// The declaration of one module (`Manifest::content`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ContentDeclaration {
    pub kinds: Vec<ContentKind>,
    pub fields: Vec<ContentField>,
}

impl ContentDeclaration {
    /// How the field `name` of the kind `kind` may be read; `None`: it is not declared, so it is not read.
    pub(crate) fn reading(&self, kind: &str, name: &str) -> Option<Reading> {
        let mut fields = self.fields.iter().filter(|field| field.is_read());
        fields.find(|field| field.kind == kind && field.name == name).map(ContentField::reading)
    }

    /// What is wrong with the declaration of the module `module`, one sentence each; the server does not start with any.
    pub(crate) fn problems(
        &self,
        module: &str,
        events: &EventCatalog,
        permissions: &PermissionCatalog,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        let own = events.with_modules().filter(|(owner, _)| *owner == module);
        let own_events: BTreeSet<&str> = own.map(|(_, event)| event.name()).collect();
        let mut keys = BTreeSet::new();
        for kind in &self.kinds {
            let key = kind.key;
            problems.extend(crate::entitlement::key_problem(module, key, "content kind"));
            if !keys.insert(key) {
                problems.push(format!("content kind `{key}` is declared twice"));
            }
            if kind.label.trim().is_empty() {
                problems.push(format!("content kind `{key}` has no label"));
            }
            if !kind.path.contains("{id}") {
                problems.push(format!("content kind `{key}`: its path must contain `{{id}}`"));
            }
            for permission in [Some(kind.read), kind.read_personal].into_iter().flatten() {
                if !permission.name().starts_with(&format!("{module}.")) {
                    problems.push(format!(
                        "content kind `{key}` is read with `{}`, a permission of another module",
                        permission.name()
                    ));
                } else if !permissions.contains(permission.name()) {
                    problems.push(format!(
                        "content kind `{key}` is read with `{}`, which the module does not declare",
                        permission.name()
                    ));
                }
            }
            let mut fields = self.fields.iter().filter(|field| field.kind == key);
            if kind.read_personal.is_none()
                && fields.any(|field| field.reading == Reading::Personal)
            {
                problems.push(format!(
                    "content kind `{key}` has a personal field: name the permission that shows it unmasked with \
                     `ContentKind::personal_with`"
                ));
            }
            if kind.changed.is_empty() {
                problems.push(format!(
                    "content kind `{key}` names no event after which it is read again"
                ));
            }
            for event in kind.changed.iter().chain(kind.removed) {
                if !own_events.contains(event) {
                    problems.push(format!(
                        "content kind `{key}` names the event `{event}`, which the module does not declare"
                    ));
                }
            }
            if let Some(event) = kind.changed.iter().find(|event| kind.removed.contains(event)) {
                problems.push(format!(
                    "content kind `{key}`: the event `{event}` cannot both change and remove a record"
                ));
            }
            if !self.fields.iter().any(|field| field.kind == key) {
                problems.push(format!("content kind `{key}` has no field"));
            }
        }
        problems.extend(self.field_problems(&keys));
        problems.into_iter().map(|problem| format!("module `{module}`: {problem}")).collect()
    }

    fn field_problems(&self, kinds: &BTreeSet<&str>) -> Vec<String> {
        let mut problems = Vec::new();
        let mut names = BTreeSet::new();
        // Đầu vào → cách đọc đầu tiên khai cho nó: một đầu vào chỉ một cách đọc, dù nhiều loại bản ghi cùng dùng.
        let mut readings: BTreeMap<&str, &str> = BTreeMap::new();
        for field in &self.fields {
            let shown = field.inputs.join("`, `");
            if field.inputs.is_empty() {
                problems.push(format!("content field `{}` names no input", field.name));
            }
            for input in field.inputs {
                let reading = field.reading.as_str();
                if *readings.entry(input).or_insert(reading) != reading {
                    problems.push(format!("input `{input}` is declared to be read in two ways"));
                }
            }
            if let Reading::Never(reason) = field.reading {
                if reason.split_whitespace().count() < 3 {
                    problems.push(format!("`{shown}`: say why it is never read"));
                }
                continue;
            }
            if !kinds.contains(field.kind) {
                problems.push(format!(
                    "content field `{}` belongs to the unknown kind `{}`",
                    field.name, field.kind
                ));
            }
            if !names.insert((field.kind, field.name)) {
                problems.push(format!(
                    "content field `{}` of `{}` is declared twice: give all its inputs in one place",
                    field.name, field.kind
                ));
            }
            if field.inputs.contains(&EVERY_OTHER_INPUT) {
                problems.push(format!(
                    "content field `{}`: `*` is only for fields that are never read",
                    field.name
                ));
            }
            for name in field.inputs.iter().copied().chain([field.name]) {
                problems.extend(name_problem(name, field.reading));
            }
        }
        problems
    }
}

/// Words of a name (one, or several in a row) that mark what no field may be declared to read, whatever the module
/// says: passwords, one-time codes, secrets, payment cards, identity papers. Compared without a plural `s` (`cards`),
/// with digits as words of their own (`cvv2`, `2fa_code`), and also written as one word (`idcard`).
// Khác `mcp::sensitive_name` (che giá trị trong tóm tắt): ở đây trúng tên là module không khởi động được và không có cách
// khai khác, nên bỏ các từ hay có nghĩa thường (`cookie`, `seed`).
const NEVER_READ: [&str; 60] = [
    "password",
    "passwd",
    "pwd",
    "passcode",
    "passphrase",
    "otp",
    "totp",
    "mfa",
    "pin",
    "secret",
    "token",
    "credential",
    "key",
    "apikey",
    "recovery code",
    "verification code",
    "backup code",
    "security code",
    "cvv",
    "cvc",
    "card",
    "iban",
    "bank account",
    "account number",
    "cccd",
    "cmnd",
    "passport",
    "citizen",
    "identity",
    "national id",
    "personal id",
    "id number",
    "biometric",
    "fingerprint",
    "private key",
    "access key",
    "signing key",
    "card number",
    "id card",
    "id no",
    "account no",
    "otp code",
    "pin code",
    "2 fa",
    "two factor",
    "one time code",
    "one time password",
    "login code",
    "auth code",
    "authentication code",
    "reset code",
    "security answer",
    "ssn",
    "social security",
    "driver license",
    "driving license",
    "jwt",
    "bearer",
    "authorization",
    "mnemonic",
];

/// Parts of a word written without a separator that mark it all the same (`accesstoken`, `passwordhash`).
const NEVER_READ_INSIDE: [&str; 5] = ["password", "passwd", "passphrase", "passcode", "token"];

/// Like [`NEVER_READ`], for the data of a person: never for a service outside this server.
const NEVER_OUTSIDE: [&str; 24] = [
    "email",
    "e mail",
    "phone",
    "telephone",
    "phone number",
    "mobile number",
    "mobile phone",
    "cell phone",
    "birthday",
    "birthdate",
    "birth",
    "dob",
    "address",
    "email address",
    "contact",
    "recipient",
    "subscriber",
    "customer name",
    "full name",
    "first name",
    "last name",
    "surname",
    "tax code",
    "tax id",
];

/// The first of `marks` in the words of `name`: whole words, or all the words of the mark written as one.
fn marked<'a>(name: &str, marks: &[&'a str]) -> Option<&'a str> {
    let plain = |word: &String| {
        if let Some(stem) = word.strip_suffix("ies") {
            return format!("{stem}y");
        }
        // `address` không phải số nhiều của `addres`.
        let one = word.strip_suffix("es").filter(|one| one.ends_with("ss"));
        let one = one.or_else(|| word.strip_suffix('s').filter(|one| !one.ends_with('s')));
        one.unwrap_or(word.as_str()).to_owned()
    };
    let words: Vec<String> = words(name).iter().map(plain).collect();
    // Dấu cách hai đầu: so cả từ, không so một khúc của từ khác.
    let all = format!(" {} ", words.join(" "));
    marks.iter().copied().find(|mark| {
        all.contains(&format!(" {mark} ")) || all.contains(&format!(" {} ", mark.replace(' ', "")))
    })
}

// Chỉ xét được TÊN: trường mang tên khác thì người viết và người xem lại phải tự thấy.
fn name_problem(name: &str, reading: Reading) -> Option<String> {
    let inside = |mark: &&&str| words(name).iter().any(|word| word.contains(**mark));
    if let Some(mark) =
        marked(name, &NEVER_READ).or_else(|| NEVER_READ_INSIDE.iter().find(inside).copied())
    {
        return Some(format!(
            "`{name}`: a field with `{mark}` in its name (password, one-time code, secret, payment card, identity \
             paper) can never be read; declare it with `ContentField::never`"
        ));
    }
    let mark = marked(name, &NEVER_OUTSIDE)?;
    (reading == Reading::Outside).then(|| {
        format!(
            "`{name}`: a field with `{mark}` in its name is the data of a person and never leaves this server; declare \
             it with `ContentField::personal`"
        )
    })
}

/// The words of `ProductTextRequest.meta_title`: `product`, `text`, `request`, `meta`, `title`; of `CCCDRequest`:
/// `cccd`, `request`.
fn words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (at, character) in characters.iter().enumerate() {
        if !character.is_alphanumeric() {
            words.push(String::new());
            continue;
        }
        // Chữ hoa mở từ mới, trừ khi nằm giữa một dãy viết hoa liền (kể cả dãy có `s` số nhiều ở cuối: `OTPs`). Chỗ
        // chữ ↔ số cũng mở từ mới (`oauth2token`).
        let previous = at.checked_sub(1).and_then(|before| characters.get(before));
        let before = previous.is_some_and(|before| before.is_uppercase());
        let is_lower =
            |at: usize| characters.get(at).is_some_and(|character| character.is_lowercase());
        let plural = characters.get(at + 1) == Some(&'s') && !is_lower(at + 2);
        let digits =
            previous.is_some_and(|before| before.is_ascii_digit() != character.is_ascii_digit());
        if digits || character.is_uppercase() && (!before || is_lower(at + 1) && !plural) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.extend(character.to_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventInfo;

    const READ: Permission = Permission::new("shop.read", "Read the shop.");
    const PERSONAL: Permission = Permission::new("shop.read_personal", "See sellers.");
    const ITEM: ContentKind =
        ContentKind::new("shop.item", "item", "/api/v1/shop/items/{id}", READ)
            .personal_with(PERSONAL)
            .changed_by(&["shop.item_changed"])
            .removed_by(&["shop.item_deleted"]);

    fn problems(kinds: &[ContentKind], fields: &[ContentField]) -> String {
        let events = EventCatalog::new(vec![(
            "shop",
            vec![
                EventInfo::new("shop.item_changed", "An item changed."),
                EventInfo::new("shop.item_deleted", "An item was deleted."),
            ],
        )])
        .unwrap();
        let declared = ContentDeclaration { kinds: kinds.to_vec(), fields: fields.to_vec() };
        let permissions = PermissionCatalog::new(vec![("shop", vec![READ, PERSONAL])]).unwrap();
        declared.problems("shop", &events, &permissions).join("\n")
    }

    #[test]
    fn khai_dung_thi_khong_co_gi_de_bao() {
        const FIELDS: &[ContentField] = &[
            ContentField::outside("shop.item", "name", &["ItemRequest.name"]),
            ContentField::personal("shop.item", "contact", &["ItemRequest.seller_email"]),
            ContentField::never("A code people never write.", &["ItemRequest.code"]),
            ContentField::never_the_rest("Settings of the shop, not content."),
        ];
        assert_eq!(problems(&[ITEM], FIELDS), "");
        assert_eq!(problems(&[], &[ContentField::never_the_rest("Nothing is typed here.")]), "");
    }

    #[test]
    fn duong_dan_day_du_xet_ca_ten_cha() {
        let field = ContentField::outside("shop.item", "note", &["Holder.name"]);
        let of = |path| field.path_problem(path).unwrap_or_default();
        assert!(of("ItemRequest.card.name").contains("can never be read"));
        assert!(of("ItemRequest.bank.account").contains("bank account"));
        assert!(of("ItemRequest.shipping_address.line").contains("never leaves this server"));
        assert_eq!(of("ItemRequest.maker.name"), "");
        let here = ContentField::here("shop.item", "note", &["Holder.name"]);
        assert_eq!(here.path_problem("ItemRequest.shipping_address.line"), None);
        let never = ContentField::never("A code people never write.", &["Holder.name"]);
        assert_eq!(never.path_problem("ItemRequest.card.name"), None);
    }

    #[test]
    fn mat_khau_giay_to_khong_bao_gio_khai_doc_duoc() {
        for name in [
            "R.password",
            "R.newPassword",
            "R.otp_code",
            "R.id_card",
            "R.api_key",
            "R.passport_no",
            "CCCDRequest.value",
            "R.cardCVV",
            "ResetPasswordRequest.value",
            "R.pwd",
            "R.cvv2",
            "R.cards",
            "R.passports",
            "R.mfa_code",
            "R.recoveryCode",
            "R.national_id",
            "R.idNumber",
            "R.bank_account",
            "R.accesstoken",
            "R.passwordhash",
            "R.privatekey",
            "R.idcard",
            "R.cardnumber",
            "R.bankaccount",
            "R.otpcode",
            "R.recoverycodes",
            "R.oauth2token",
            "R.identities",
            "R.OTPs",
            "R.2fa_code",
            "R.two_factor_code",
            "R.one_time_code",
            "R.reset_code",
            "R.security_answer",
            "R.account_no",
            "R.ssn",
            "R.driver_license",
            "R.jwt",
        ] {
            for reading in [Reading::Outside, Reading::Here, Reading::Personal] {
                let found = name_problem(name, reading).unwrap_or_default();
                assert!(found.contains("can never be read"), "{name}: {found}");
            }
        }
        for name in [
            "R.keyboard",
            "R.pinned",
            "R.cardinal",
            "R.title",
            "R.discard",
            "R.code",
            "R.account",
            "R.one_time_price",
            "R.line2",
            "R.series",
            "R.HTMLTitle",
        ] {
            assert_eq!(name_problem(name, Reading::Outside), None, "{name}");
        }
        // Dữ liệu của một người: đọc trên máy chủ được, gửi ra ngoài thì không.
        for name in [
            "R.reply_email",
            "R.phones",
            "ShippingAddress.line",
            "R.addresses",
            "R.birth_date",
            "R.dateOfBirth",
            "R.mobile_number",
            "R.full_name",
            "R.tax_code",
            "R.fullname",
            "R.phonenumber",
            "R.emailaddress",
            "R.customer_name",
            "R.contacts",
        ] {
            assert!(name_problem(name, Reading::Outside).is_some(), "{name}");
            assert_eq!(name_problem(name, Reading::Personal), None, "{name}");
        }
    }

    #[test]
    fn khai_sai_thi_bao_het_mot_lan() {
        const KINDS: &[ContentKind] = &[
            ITEM,
            ITEM,
            ContentKind::new("blog.post", "", "/api/v1/x", Permission::new("blog.read", "")),
            ContentKind::new("shop.order", "order", "/api/v1/shop/orders/{id}", READ)
                .changed_by(&["blog.post_changed"]),
            ContentKind::new(
                "shop.sale",
                "sale",
                "/api/v1/shop/sales/{id}",
                Permission::new("shop.raed", ""),
            )
            .changed_by(&["shop.item_changed"])
            .removed_by(&["shop.item_changed"]),
        ];
        const FIELDS: &[ContentField] = &[
            ContentField::outside("shop.item", "name", &["R.name"]),
            // Khai lại cùng trường theo cách khác: nếu cho qua thì trường cá nhân có thể ra ngoài.
            ContentField::personal("shop.item", "name", &["R.name"]),
            ContentField::personal("shop.order", "buyer", &["R.buyer"]),
            ContentField::here("shop.nothing", "x", &[]),
            ContentField::here("shop.item", "all", &["*"]),
            ContentField::never("", &["R.code"]),
        ];
        let found = problems(KINDS, FIELDS);
        for expected in [
            "`shop.item` is declared twice",
            "`blog.post`",
            "`blog.post` has no label",
            "must contain `{id}`",
            "a permission of another module",
            "`blog.post` names no event",
            "names the event `blog.post_changed`, which the module does not declare",
            "`blog.post` has no field",
            "`shop.order` has a personal field",
            "`shop.raed`, which the module does not declare",
            "`shop.item_changed` cannot both change and remove",
            "input `R.name` is declared to be read in two ways",
            "`name` of `shop.item` is declared twice",
            "`x` names no input",
            "unknown kind `shop.nothing`",
            "`*` is only for",
            "say why it is never read",
        ] {
            assert!(found.contains(expected), "thiếu {expected}:\n{found}");
        }
    }
}
