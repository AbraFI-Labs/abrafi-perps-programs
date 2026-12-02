//! Fail-closed adaptation of anchor-syn 0.32.1's generated dispatch body.
//! Original tokens outside that body are forwarded, not regenerated.
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use quote::{format_ident, quote, ToTokens};

const GROUP_SIZE: usize = 16;
fn unexpected() -> syn::Error {
    syn::Error::new(
        proc_macro2::Span::call_site(),
        "unexpected pinned Anchor dispatcher shape",
    )
}

pub fn bounded(original: TokenStream, program: &anchor_syn::Program) -> syn::Result<TokenStream> {
    let file: syn::File = syn::parse2(original.clone())?;
    let functions: Vec<_> = file
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(f) if f.sig.ident == "dispatch" => Some(f),
            _ => None,
        })
        .collect();
    if functions.len() != 1 {
        return Err(unexpected());
    }
    let function = functions[0];
    let count = program.ixs.len();
    if function.block.stmts.len() != count + 3 {
        return Err(unexpected());
    }
    let mut branches = Vec::new();
    for (stmt, ix) in function.block.stmts.iter().zip(&program.ixs) {
        let branch = match stmt {
            syn::Stmt::Expr(syn::Expr::If(b)) => b,
            _ => return Err(unexpected()),
        };
        let condition = match &*branch.cond {
            syn::Expr::MethodCall(m) if m.method == "starts_with" && m.args.len() == 1 => m,
            _ => return Err(unexpected()),
        };
        let discriminator = &condition.args[0];
        let name = &ix.raw_method.sig.ident;
        let cfgs = &ix.cfgs;
        // Comparing the whole original branch binds cfg order, condition, direct
        // wrapper, arguments, slice length, return semantics and handler order.
        let expected = quote!(#(#cfgs)* if data.starts_with(#discriminator) {
            return __private::__global::#name(program_id, accounts, &data[#discriminator.len()..],)
        });
        if stmt.to_token_stream().to_string() != expected.to_string() {
            return Err(unexpected());
        }
        let path = match discriminator {
            syn::Expr::Path(p) => &p.path,
            _ => return Err(unexpected()),
        };
        if path.segments.len() != 3
            || path.segments[0].ident != "instruction"
            || path.segments[2].ident != "DISCRIMINATOR"
        {
            return Err(unexpected());
        }
        branches.push(quote!(#(#cfgs)* if data.starts_with(#discriminator) {
            return Some(__private::__global::#name(program_id, accounts, &data[#discriminator.len()..],))
        }));
    }
    let suffix = &function.block.stmts[count..];
    if !suffix[0]
        .to_token_stream()
        .to_string()
        .contains("anchor_lang :: idl :: IDL_IX_TAG_LE")
        || !suffix[1]
            .to_token_stream()
            .to_string()
            .contains("anchor_lang :: event :: EVENT_IX_TAG_LE")
    {
        return Err(unexpected());
    }
    let mut helpers = TokenStream::new();
    let mut calls = TokenStream::new();
    for (index, group) in branches.chunks(GROUP_SIZE).enumerate() {
        let name = format_ident!("__vega_dispatch_{}", index);
        let mut signature = function.sig.clone();
        signature.ident = name.clone();
        signature.output = syn::parse_quote!(-> Option<anchor_lang::Result<()>>);
        helpers.extend(quote!(#[inline(never)] #signature { #(#group)* None }));
        calls.extend(
            quote!(if let Some(result) = #name(program_id, accounts, data) { return result; }),
        );
    }
    let body = quote!(#calls #(#suffix)*);
    // Replace the single top-level body group in the ORIGINAL token stream.
    // Entry, wrappers, instructions, CPI, accounts, IDL printers and user code
    // therefore keep their exact tokens and spans, including feature gates.
    let tokens: Vec<_> = original.into_iter().collect();
    let mut output = TokenStream::new();
    let mut replaced = false;
    let mut saw_fn = false;
    let mut dispatch = false;
    for token in tokens {
        match &token {
            TokenTree::Ident(i) if i == "fn" => saw_fn = true,
            TokenTree::Ident(i) if saw_fn => {
                dispatch = i == "dispatch";
                saw_fn = false;
            }
            TokenTree::Group(g) if dispatch && g.delimiter() == Delimiter::Brace => {
                if replaced {
                    return Err(unexpected());
                }
                let mut new = Group::new(Delimiter::Brace, body.clone());
                new.set_span(g.span());
                output.extend([TokenTree::Group(new)]);
                replaced = true;
                dispatch = false;
                continue;
            }
            _ => {}
        }
        output.extend([token]);
    }
    if !replaced {
        return Err(unexpected());
    }
    output.extend(helpers);
    Ok(output)
}
