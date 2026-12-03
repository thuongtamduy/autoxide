//! Tìm theo ý nghĩa: vector của từng đoạn (cột nhị phân — `BLOB` / `BYTEA`, như nhau trên
//! SQLite và Postgres; không dùng `pgvector` hay `sqlite-vec`), và số phiên bản theo (`scope`,
//! `locale`) để các máy chủ biết khi nào nạp lại.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_embeddings"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_embeddings")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("entry_id"))
                .column(schema::string_len("scope", 16))
                .column(schema::string_len("locale", 35))
                .column(schema::integer("chunk_index"))
                .column(schema::string_len("content_hash", 64))
                .column(schema::string_len("model", 200))
                .column(schema::integer("dimensions"))
                .column(schema::binary("vector"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("content_embeddings_chunk_unique")
                .on("content_embeddings", ["entry_id", "scope", "chunk_index"]),
        );
        plan.create_index(
            Index::new("content_embeddings_scope_idx")
                .on("content_embeddings", ["scope", "locale"]),
        );
        plan.create_table(
            Table::new("content_embedding_state")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("scope", 16))
                .column(schema::string_len("locale", 35))
                .column(schema::big_integer("version")),
        );
        plan.create_index(
            Index::unique("content_embedding_state_unique")
                .on("content_embedding_state", ["scope", "locale"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["content_embedding_state", "content_embeddings"] {
            plan.drop_table(table);
        }
    }
}
