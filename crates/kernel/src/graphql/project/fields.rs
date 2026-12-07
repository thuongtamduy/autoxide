// Field của schema dựng từ operation: field gốc chạy REST, kiểu connection Relay của trang, field quan hệ nạp theo
// lô. Tách khỏi `project.rs` (phần đọc schema JSON) theo trách nhiệm.

use std::collections::HashMap;
use std::sync::Arc;

use async_graphql::dynamic::{Field, FieldFuture, FieldValue, InputValue, Object, TypeRef};
use axum::http::Method;
use serde_json::Value as Json;

use super::super::execute::{self, Operation, Place, ResultKind};
use super::super::relation::Relation;
use super::super::shape::{
    PER_VALUE, Shape, borrowed, copied_bytes, entry_bytes, json_bytes, object_bytes,
};
use super::{INT64, PAGE_INFO, Projector};

impl Projector<'_> {
    // Kiểu connection và edge của phần tử `item` (một lần cho mỗi kiểu phần tử).
    pub(super) fn connection(&mut self, item: &Shape) {
        let base = item.name();
        if !self.connections.insert(base.clone()) {
            return;
        }
        let edge_name = format!("{base}Edge");
        let connection_name = format!("{base}Connection");
        self.taken.insert(edge_name.clone());
        self.taken.insert(connection_name.clone());
        let node = item.clone();
        let edge = Object::new(edge_name.clone())
            .description("One item of a page, with where to continue after it.")
            .field(Field::new("node", item.type_ref(false), move |ctx| {
                let edge = ctx.parent_value.downcast_ref::<execute::EdgeValue>();
                FieldFuture::Value(
                    edge.filter(|edge| within_budget(&ctx, copied_bytes(&edge.node, &node, selected(&ctx))))
                        .and_then(|edge| borrowed(&edge.node, &node)),
                )
            }))
            .field(
                Field::new("cursor", TypeRef::named(TypeRef::STRING), |ctx| {
                    let edge = ctx.parent_value.downcast_ref::<execute::EdgeValue>();
                    FieldFuture::from_value(
                        edge.and_then(|edge| edge.cursor.clone()).map(async_graphql::Value::from),
                    )
                })
                .description(
                    "Set on the last edge when there is a next page (the REST API gives one cursor per page); \
                     prefer `pageInfo.endCursor`.",
                ),
            );
        let nodes = item.clone();
        let connection = Object::new(connection_name.clone())
            .description("One page of a list, paged forward with `first` / `after` (keyset paging of the REST API).")
            .field(Field::new("edges", TypeRef::named_nn_list_nn(edge_name), |ctx| {
                let page = ctx.parent_value.downcast_ref::<execute::PageValue>();
                // Mỗi edge là một object dựng ra với các field được chọn (kể cả alias `__typename`).
                let page = page.filter(|page| {
                    let bytes = object_bytes(selected(&ctx))
                        .saturating_mul(page.edges.len())
                        .saturating_add(PER_VALUE);
                    within_budget(&ctx, bytes)
                });
                FieldFuture::Value(page.map(|page| {
                    FieldValue::list(page.edges.iter().map(|edge| FieldValue::borrowed_any(edge)))
                }))
            }))
            .field(Field::new("nodes", TypeRef::NonNull(Box::new(TypeRef::List(Box::new(item.type_ref(false))))), move |ctx| {
                let page = ctx.parent_value.downcast_ref::<execute::PageValue>();
                let nodes = nodes.clone();
                let page = page.filter(|page| {
                    let selected = selected(&ctx);
                    let bytes = page.edges.iter().map(|edge| copied_bytes(&edge.node, &nodes, selected)).fold(PER_VALUE, usize::saturating_add);
                    within_budget(&ctx, bytes)
                });
                FieldFuture::Value(page.map(|page| {
                    FieldValue::list(
                        page.edges.iter().map(|edge| borrowed(&edge.node, &nodes).unwrap_or(FieldValue::NULL)),
                    )
                }))
            }))
            .field(Field::new("pageInfo", TypeRef::named_nn(PAGE_INFO), |ctx| {
                let page = ctx.parent_value.downcast_ref::<execute::PageValue>();
                FieldFuture::Value(page.map(|page| FieldValue::borrowed_any(page)))
            }))
            .field(
                Field::new("totalCount", TypeRef::named(INT64), |ctx| {
                    let page = ctx.parent_value.downcast_ref::<execute::PageValue>();
                    FieldFuture::from_value(page.and_then(|page| page.total).map(async_graphql::Value::from))
                })
                .description("Items matching the filters over all pages: only on the first page with `count: true`."),
            );
        self.objects.insert(format!("{base}Edge"), edge);
        self.objects.insert(connection_name, connection);
    }

    // Field gốc chạy `operation` qua router REST.
    pub(super) fn root_field(&self, operation: Arc<Operation>) -> Field {
        let ty = match &operation.result {
            ResultKind::Data(shape) | ResultKind::Whole(shape) => shape.type_ref(false),
            ResultKind::Page(item) => TypeRef::named(format!("{}Connection", item.name())),
            ResultKind::Empty => TypeRef::named(TypeRef::BOOLEAN),
        };
        let mut field = Field::new(operation.id.clone(), ty, {
            let operation = operation.clone();
            move |ctx| {
                let operation = operation.clone();
                FieldFuture::new(async move {
                    let run = async {
                        let caller = ctx.data::<Arc<execute::Caller>>()?;
                        // Field gốc chạy lần lượt với mutation: ngân sách hết thì field sau không chạy, lỗi ở path
                        // của nó (không im lặng như field lồng bên trong).
                        if caller.spent() {
                            return Err(execute::budget_not_started());
                        }
                        // Khoá trả lời của field gốc (alias hay tên): đoạn cuối của path.
                        let key = match ctx.path_node.map(|node| node.segment) {
                            Some(async_graphql::QueryPathSegment::Name(key)) => key,
                            _ => operation.id.as_str(),
                        };
                        let args = caller.without_absent(key, ctx.args.as_index_map());
                        let args = args.as_ref().unwrap_or_else(|| ctx.args.as_index_map());
                        let (body, etag) = execute::call(caller, &operation, args).await?;
                        if let Some(etag) = etag {
                            caller.note_etag(key, etag);
                        }
                        // Giá trị lá / `JSON` của field gốc bị chép như mọi field: tính vào ngân sách đầu ra.
                        let bytes = execute::result_bytes(&body, &operation.result, selected(&ctx));
                        if operation.method != Method::GET {
                            // Lệnh ghi đã chạy: luôn báo ở path của nó rằng đã làm, chỉ bỏ kết quả.
                            if caller.charge(bytes).is_err() {
                                return Err(execute::result_omitted());
                            }
                        } else if !within_budget(&ctx, bytes) {
                            return Ok(None);
                        }
                        execute::field_value(body, &operation.result)
                    };
                    Ok(null_on_error(&ctx, run.await))
                })
            }
        })
        .description(operation.description.clone());
        for arg in &operation.args {
            let mut input = InputValue::new(arg.name.clone(), arg.shape.type_ref(arg.required));
            if let Some(description) = &arg.description {
                input = input.description(description.clone());
            }
            field = field.argument(input);
        }
        if operation.deprecated {
            field =
                field.deprecation(Some("The REST operation is deprecated; see its `Sunset` date."));
        }
        field
    }

    // Thêm field quan hệ vào kiểu `relation.on`.
    pub(super) fn relation(
        &mut self,
        relation: &Relation,
        operations: &HashMap<&str, Arc<Operation>>,
    ) -> Result<(), String> {
        let target = operations
            .get(relation.operation)
            .ok_or_else(|| format!("no operation `{}`", relation.operation))?
            .clone();
        if target.method != Method::GET {
            return Err(format!("operation `{}` is not a `GET`", relation.operation));
        }
        if !target
            .args
            .iter()
            .any(|arg| arg.place == Place::Query && arg.wire == relation.parameter)
        {
            return Err(format!(
                "operation `{}` has no query parameter `{}`",
                relation.operation, relation.parameter
            ));
        }
        let item = match &target.result {
            ResultKind::Page(item) => item.clone(),
            ResultKind::Data(Shape::List(item)) => (**item).clone(),
            _ => return Err(format!("operation `{}` does not return a list", relation.operation)),
        };
        let name = self
            .output_names
            .get(relation.on)
            .cloned()
            .filter(|name| self.objects.contains_key(name))
            .ok_or_else(|| format!("no GraphQL type `{}`", relation.on))?;
        let ty = if relation.many {
            TypeRef::NonNull(Box::new(TypeRef::List(Box::new(item.type_ref(false)))))
        } else {
            item.type_ref(false)
        };
        let relation = *relation;
        let field = Field::new(relation.field, ty, move |ctx| {
            let target = target.clone();
            let item = item.clone();
            FieldFuture::new(async move {
                let run = async {
                    let parent = ctx.parent_value.try_downcast_ref::<Json>()?;
                    let caller = ctx.data::<Arc<execute::Caller>>()?;
                    if caller.spent() {
                        return Ok(None);
                    }
                    let found = execute::related(caller, &target, &relation, parent).await?;
                    // Bản ghi liên quan được chép cho từng cha (và từng alias), và mỗi bản ghi thành một object với các
                    // field được chọn: tính vào ngân sách đầu ra.
                    let each = object_bytes(selected(&ctx));
                    let bytes = found
                        .iter()
                        .map(|record| json_bytes(record).saturating_add(each))
                        .fold(PER_VALUE, usize::saturating_add);
                    if !within_budget(&ctx, bytes) {
                        return Ok(None);
                    }
                    Ok(execute::related_value(found, &item, relation.many))
                };
                Ok(null_on_error(&ctx, run.await))
            })
        })
        .description(format!(
            "Loaded in batches through `{}` (filter `{}`), with your permissions.",
            relation.operation, relation.parameter
        ));
        let object = self
            .objects
            .remove(&name)
            .ok_or_else(|| format!("no GraphQL type `{}`", relation.on))?;
        self.objects.insert(name, object.field(field));
        Ok(())
    }
}

// Lỗi của field thành `null` cộng một mục trong `errors` có `path` (đặc tả GraphQL: field nullable lỗi thì
// `null`, các field anh em vẫn trả). API `dynamic` của `async-graphql` 7.2 khi resolver trả `Err` thì bỏ hẳn field
// khỏi `data` và không ghi `path`, nên ghi lỗi tại đây và trả `None`.
fn null_on_error<'a>(
    ctx: &async_graphql::dynamic::ResolverContext<'a>,
    result: Result<Option<FieldValue<'a>>, async_graphql::Error>,
) -> Option<FieldValue<'a>> {
    match result {
        Ok(value) => value,
        Err(error) => {
            ctx.add_error(ctx.set_error_path(error.into_server_error(ctx.item.pos)));
            None
        }
    }
}

// Kiểu `PageInfo` của Relay (chỉ đi tới: không có trang trước).
pub(super) fn page_info() -> Object {
    let page = |ctx: &async_graphql::dynamic::ResolverContext<'_>| {
        ctx.parent_value.downcast_ref::<execute::PageValue>().map(|page| page.next_cursor.clone())
    };
    Object::new(PAGE_INFO)
        .description(
            "Where a page ends. Lists page forward only: `hasPreviousPage` is always false.",
        )
        .field(Field::new("hasNextPage", TypeRef::named_nn(TypeRef::BOOLEAN), move |ctx| {
            FieldFuture::from_value(Some(async_graphql::Value::from(
                page(&ctx).flatten().is_some(),
            )))
        }))
        .field(Field::new("hasPreviousPage", TypeRef::named_nn(TypeRef::BOOLEAN), |_| {
            FieldFuture::from_value(Some(async_graphql::Value::from(false)))
        }))
        .field(Field::new("startCursor", TypeRef::named(TypeRef::STRING), |_| {
            FieldFuture::from_value(None)
        }))
        .field(
            Field::new("endCursor", TypeRef::named(TypeRef::STRING), move |ctx| {
                FieldFuture::from_value(page(&ctx).flatten().map(async_graphql::Value::from))
            })
            .description("Pass it as `after` to get the next page; `null` on the last page."),
        )
}

// Field đọc thuộc tính `property` của object cha (thân JSON của REST), mượn không chép.
pub(super) fn property_field(property: &str, shape: Shape) -> Field {
    let key = property.to_owned();
    Field::new(property, shape.type_ref(false), move |ctx| {
        let value = ctx.parent_value.downcast_ref::<Json>().and_then(|parent| parent.get(&key));
        let bytes = value.map_or(PER_VALUE, |value| copied_bytes(value, &shape, selected(&ctx)));
        let value = value.filter(|_| within_budget(&ctx, bytes));
        FieldFuture::Value(value.and_then(|value| borrowed(value, &shape)))
    })
}

// Tổng byte các mục của mỗi object dựng ra trên field đang chạy: mỗi field con được chọn (mở fragment; đếm cả alias
// và `__typename`) một mục, kèm độ dài tên trả về. Thư viện chạy riêng từng lần field xuất hiện (không gộp selection
// của các field cùng tên trả về), nên đếm theo chính field này là đủ.
fn selected(ctx: &async_graphql::dynamic::ResolverContext<'_>) -> usize {
    ctx.field()
        .selection_set()
        .map(|field| entry_bytes(field.alias().unwrap_or(field.name())))
        .fold(0, usize::saturating_add)
}

// Trừ `bytes` vào ngân sách đầu ra của request (`Caller::charge`); vượt thì field thành `null`, lần vượt đầu tiên kèm
// lỗi `graphql_response_too_large` (các lần sau im lặng).
fn within_budget(ctx: &async_graphql::dynamic::ResolverContext<'_>, bytes: usize) -> bool {
    if bytes == 0 {
        return true;
    }
    let Ok(caller) = ctx.data::<Arc<execute::Caller>>() else {
        return true;
    };
    match caller.charge(bytes) {
        Ok(()) => true,
        Err(first) => {
            if first {
                ctx.add_error(overrun_at(ctx, caller));
            }
            false
        }
    }
}

// Lỗi của lần vượt ngân sách đầu tiên. Trong mutation, field gốc đã chạy (lệnh đã commit) mà cây con bị cắt: báo
// `graphql_result_omitted` ở path của field gốc — client biết lệnh đã làm và các field con `null` sau đó là do bị bỏ,
// không gửi lại. Query: `graphql_response_too_large` ở đúng field bị cắt.
fn overrun_at(
    ctx: &async_graphql::dynamic::ResolverContext<'_>,
    caller: &execute::Caller,
) -> async_graphql::ServerError {
    if caller.is_mutation() {
        let mut node = ctx.path_node.as_ref();
        while let Some(parent) = node.and_then(|node| node.parent) {
            node = Some(parent);
        }
        if let Some(async_graphql::QueryPathSegment::Name(root)) = node.map(|node| node.segment) {
            let mut error = execute::result_omitted().into_server_error(ctx.item.pos);
            error.path = vec![async_graphql::PathSegment::Field((*root).to_owned())];
            return error;
        }
    }
    let error = execute::overrun_error().into_server_error(ctx.item.pos);
    ctx.set_error_path(error)
}
