//! Seeds and the account version. The record's seed, layout and levels live
//! in `vega-compliance-reader`, which readers share.

pub use vega_compliance_reader::{CaseId, RESTRICTION_SEED, RESTRICTION_VERSION};

/// `["registry_config"]`: the one config account.
pub const REGISTRY_CONFIG_SEED: &[u8] = b"registry_config";

/// The config's layout version; instructions refuse any other value.
/// Restriction records use the reader's `RESTRICTION_VERSION`, which every
/// reading program checks too.
pub const ACCOUNT_VERSION: u8 = 1;
