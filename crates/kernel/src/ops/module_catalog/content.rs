//! What a module lets a content scanner read, as the module registry shows it to the operator.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::contracts::content::{ContentDeclaration, ContentField, Reading};
use crate::i18n::{Language, Translations};

/// What a content scanner (a module that looks for banned goods, insults…) may read of the module. The server itself
/// scans nothing and calls no AI service. An input named nowhere here is never read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ModuleContent {
    /// Kinds of records whose fields may be read; empty when nothing of the module is.
    kinds: Vec<ModuleContentKind>,
    /// Inputs that are never read, and why.
    never_read: Vec<ModuleContentNeverRead>,
}

/// A kind of records whose content may be read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ModuleContentKind {
    #[schema(example = "notes.note")]
    key: String,
    #[schema(example = "note")]
    label: String,
    /// Only people who hold this permission at the unit of a record are shown what a scanner found in it.
    #[schema(example = "notes.read")]
    permission: String,
    /// They need this one too, unless the record is their own; `null`: the kind has no personal field.
    #[schema(example = "notes.read_personal")]
    personal_permission: Option<String>,
    fields: Vec<ModuleContentField>,
    /// Events after which a record is read again.
    changed_by: Vec<String>,
    /// Events after which a record is gone for good.
    removed_by: Vec<String>,
}

/// A field that may be read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ModuleContentField {
    #[schema(example = "body")]
    name: String,
    /// `outside`: read on this server, and sent to a service outside it once the tenant turned that on; `here`: read on
    /// this server only; `personal`: personal data, read on this server only.
    #[schema(example = "personal")]
    reading: String,
    /// Inputs that end in it, `<schema>.<property>` of the OpenAPI document.
    #[schema(example = json!(["CreateNoteRequest.body"]))]
    inputs: Vec<String>,
}

/// Inputs that are never read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ModuleContentNeverRead {
    reason: String,
    /// `<schema>.<property>` of the OpenAPI document; `*`: every input of the module not named elsewhere.
    #[schema(example = json!(["*"]))]
    inputs: Vec<String>,
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

impl From<&ContentDeclaration> for ModuleContent {
    fn from(declared: &ContentDeclaration) -> Self {
        let fields_of = |kind: &str| -> Vec<ModuleContentField> {
            let fields = declared.fields.iter().filter(|field| field.kind() == kind);
            let shown = fields.map(|field| ModuleContentField {
                name: field.name().to_owned(),
                reading: field.reading().as_str().to_owned(),
                inputs: owned(field.inputs()),
            });
            shown.collect()
        };
        let kinds = declared.kinds.iter().map(|kind| ModuleContentKind {
            key: kind.key().to_owned(),
            label: kind.label().to_owned(),
            permission: kind.read().name().to_owned(),
            personal_permission: kind.read_personal().map(|one| one.name().to_owned()),
            fields: fields_of(kind.key()),
            changed_by: owned(kind.changed()),
            removed_by: owned(kind.removed()),
        });
        let never = |field: &ContentField| match field.reading() {
            Reading::Never(reason) => Some(ModuleContentNeverRead {
                reason: reason.to_owned(),
                inputs: owned(field.inputs()),
            }),
            _ => None,
        };
        ModuleContent {
            kinds: kinds.collect(),
            never_read: declared.fields.iter().filter_map(never).collect(),
        }
    }
}

impl ModuleContent {
    pub(super) fn localize(&mut self, translations: &Translations, language: Language) {
        for kind in &mut self.kinds {
            kind.label = translations.describe(&kind.label, language);
        }
        for never in &mut self.never_read {
            never.reason = translations.describe(&never.reason, language);
        }
    }
}
