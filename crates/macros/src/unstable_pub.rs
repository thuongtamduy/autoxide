// `#[unstable_pub]` trên một hàm `pub` của kiểu ổn định mà chữ ký nhắc kiểu thử nghiệm (`unstable::…`): sinh HAI bản
// cùng thân — `pub` khi bật feature `unstable` của kernel, `pub(crate)` khi tắt — vì Rust không có `pub` theo điều
// kiện. Bản dựng mặc định (hợp đồng ổn định, `cargo xtask stable-signatures`) vì thế không thấy hàm; kernel vẫn gọi
// được ở mọi bản dựng. `cfg(feature = …)` được xét ở crate nơi macro nở ra, tức kernel.
//
// Làm ở mức token, không phân tích cú pháp hàm: chỉ cần thay chữ `pub` đứng sau các attribute.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::quote;

// `#[unstable_pub(feature = "testing")]`: cùng cách, theo feature khác của kernel — hàm chỉ testkit (feature `testing`)
// được gọi từ ngoài kernel, vd dựng hay sửa ngữ cảnh khách mà module không được tự làm.
pub(crate) fn expand(args: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let feature = feature(args)?;
    let tokens: Vec<TokenTree> = item.into_iter().collect();
    let mut index = 0;
    // Attribute đứng trước (`///` cũng là `#[doc = …]`): `#`, rồi một nhóm `[…]`.
    while let (Some(TokenTree::Punct(hash)), Some(TokenTree::Group(group))) =
        (tokens.get(index), tokens.get(index + 1))
    {
        if hash.as_char() != '#' || group.delimiter() != Delimiter::Bracket {
            break;
        }
        index += 2;
    }
    let attributes: TokenStream = tokens[..index].iter().cloned().collect();
    let visibility_is_plain_pub = matches!(tokens.get(index), Some(TokenTree::Ident(word)) if word == "pub")
        && !matches!(tokens.get(index + 1), Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis);
    if !visibility_is_plain_pub {
        let span = tokens.get(index).map_or_else(proc_macro2::Span::call_site, TokenTree::span);
        return Err(syn::Error::new(span, "`#[unstable_pub]` goes on a plain `pub` item"));
    }
    let rest: TokenStream = tokens[index + 1..].iter().cloned().collect();
    Ok(quote! {
        #attributes
        #[cfg(feature = #feature)]
        pub #rest

        #attributes
        #[cfg(not(feature = #feature))]
        #[allow(dead_code)]
        pub(crate) #rest
    })
}

/// Feature của kernel mở hàm: `unstable` khi không có tham số, hay `feature = "…"`.
fn feature(args: TokenStream) -> syn::Result<syn::LitStr> {
    if args.is_empty() {
        return Ok(syn::LitStr::new("unstable", proc_macro2::Span::call_site()));
    }
    let meta: syn::MetaNameValue = syn::parse2(args)?;
    if !meta.path.is_ident("feature") {
        return Err(syn::Error::new_spanned(
            &meta.path,
            "`#[unstable_pub]` takes only `feature = \"…\"`",
        ));
    }
    match meta.value {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(name), .. }) => Ok(name),
        other => Err(syn::Error::new_spanned(
            other,
            "the feature name is a string: `feature = \"testing\"`",
        )),
    }
}
