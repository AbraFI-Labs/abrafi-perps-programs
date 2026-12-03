//! Memoized crate lookups for IDL type generation.
//!
//! `gen_idl_type` needs the crate's type aliases and its struct and enum names
//! for every field whose type is a path. Parsing the whole crate for each such
//! field is quadratic in crate size, so keep what it reads as plain strings, one
//! entry per `lib.rs`, for the life of the proc-macro process. Token trees can't
//! be kept: their compiler handles end with each macro invocation.
//!
//! A long-lived proc-macro server (an IDE) may see the files change, so an entry
//! is rechecked against the sizes and modification times of the files it read
//! when it was last checked more than a second ago.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use quote::ToTokens;

use crate::parser::context::CrateContext;

pub struct CrateSummary {
    /// `type` items in `CrateContext::type_aliases` order, as source text.
    aliases: Vec<(String, String)>,
    /// Names of the crate's structs and enums.
    defined: HashSet<String>,
}

struct Entry {
    summary: Rc<CrateSummary>,
    files: Vec<(PathBuf, Option<(u64, SystemTime)>)>,
    checked: Instant,
}

thread_local! {
    static CACHE: RefCell<HashMap<PathBuf, Entry>> = RefCell::new(HashMap::new());
}

const RECHECK_AFTER: Duration = Duration::from_secs(1);

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl CrateSummary {
    /// The summary of the crate rooted at `lib`, or `None` if it does not parse.
    pub fn get(lib: &Path) -> Option<Rc<Self>> {
        let cached = CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            let entry = cache.get_mut(lib)?;
            if entry.checked.elapsed() > RECHECK_AFTER {
                if entry.files.iter().any(|(file, old)| stamp(file) != *old) {
                    return None;
                }
                entry.checked = Instant::now();
            }
            Some(entry.summary.clone())
        });
        if cached.is_some() {
            return cached;
        }

        let ctx = CrateContext::parse(lib).ok()?;
        let summary = Rc::new(CrateSummary {
            aliases: ctx
                .type_aliases()
                .map(|alias| (alias.ident.to_string(), alias.to_token_stream().to_string()))
                .collect(),
            defined: ctx
                .structs()
                .map(|s| s.ident.to_string())
                .chain(ctx.enums().map(|e| e.ident.to_string()))
                .collect(),
        });
        let mut files: Vec<PathBuf> = ctx.files().map(Path::to_path_buf).collect();
        files.sort();
        files.dedup();
        let files = files.into_iter().map(|file| { let s = stamp(&file); (file, s) }).collect();
        CACHE.with(|cache| {
            cache.borrow_mut().insert(
                lib.to_path_buf(),
                Entry { summary: summary.clone(), files, checked: Instant::now() },
            )
        });
        Some(summary)
    }

    /// The first type alias named `name`, as `CrateContext::type_aliases` would find it.
    pub fn type_alias(&self, name: &str) -> Option<syn::ItemType> {
        let (_, source) = self.aliases.iter().find(|(ident, _)| ident == name)?;
        syn::parse_str(source).ok()
    }

    /// Whether the crate defines a struct or enum named `name`.
    pub fn defines(&self, name: &str) -> bool {
        self.defined.contains(name)
    }
}
