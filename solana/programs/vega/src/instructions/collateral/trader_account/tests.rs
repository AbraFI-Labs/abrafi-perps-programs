//! The account index is written once, by `create_trader_account`: every seed
//! check re-derives a trader account's address from its stored index, so a
//! later write would move the account's identity away from its address.

/// No non-test source outside `collateral/trader_account.rs` assigns a
/// trader account's `account_index`.
#[test]
fn only_create_trader_account_writes_the_account_index() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![root];
    let (mut scanned, mut writers) = (0, Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    dirs.push(path);
                }
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
                scanned += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                let n = assignments(&text);
                if n > 0 {
                    writers.push((path.display().to_string(), n));
                }
            }
        }
    }
    assert!(scanned > 100, "scanned only {scanned} source files");
    assert_eq!(writers.len(), 1, "{writers:?}");
    assert!(
        writers[0]
            .0
            .ends_with("instructions/collateral/trader_account.rs")
            && writers[0].1 == 1,
        "{writers:?}"
    );
}

/// Counts `account_index =` / `account_index +=`-style writes (not `==`).
fn assignments(text: &str) -> usize {
    text.match_indices(".account_index")
        .filter(|(i, m)| {
            let rest = text[i + m.len()..].trim_start();
            (rest.starts_with('=') && !rest.starts_with("=="))
                || ["+=", "-=", "*=", "|=", "&=", "^=", "<<=", ">>="]
                    .iter()
                    .any(|op| rest.starts_with(op))
        })
        .count()
}
