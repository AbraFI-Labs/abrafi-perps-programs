//! Events for indexing. Account state is authoritative.

use anchor_lang::prelude::*;

#[event]
pub struct OracleConfigInitialized {
    pub admin: Pubkey,
}

/// `new_admin == Pubkey::default()` cancels a pending proposal.
#[event]
pub struct OracleAdminProposed {
    pub new_admin: Pubkey,
}

#[event]
pub struct OracleAdminRotated {
    pub old_admin: Pubkey,
    pub new_admin: Pubkey,
}

#[event]
pub struct FeedInitialized {
    pub feed_id: [u8; 32],
    pub publisher: Pubkey,
}

/// `proposed == Pubkey::default()` cancels a pending proposal.
#[event]
pub struct PublisherProposed {
    pub feed_id: [u8; 32],
    pub current: Pubkey,
    pub proposed: Pubkey,
}

#[event]
pub struct PublisherRotated {
    pub feed_id: [u8; 32],
    pub old_publisher: Pubkey,
    pub new_publisher: Pubkey,
}

/// `ts` is the published `publish_ts`.
#[event]
pub struct PricePublished {
    pub feed_id: [u8; 32],
    pub price: u64,
    pub conf: u64,
    pub ts: i64,
}

/// `ts` is the published `publish_ts`.
#[event]
pub struct MarkPublished {
    pub feed_id: [u8; 32],
    pub mark: u64,
    pub twap: u64,
    pub ts: i64,
}

#[event]
pub struct PremiumPublished {
    pub feed_id: [u8; 32],
    pub hour_ts: i64,
    pub premium_avg: i64,
    pub samples: u16,
    pub skipped: bool,
}
