//! Anchor's pinned parser/generator, with only the common dispatcher bounded.
use quote::ToTokens;
mod dispatch;

#[proc_macro_attribute]
pub fn program(
    _args: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    let program = syn::parse_macro_input!(input as anchor_syn::Program);
    match dispatch::bounded(program.to_token_stream(), &program) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}
