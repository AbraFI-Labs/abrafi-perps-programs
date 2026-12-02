//! vega-oracle: the price feeds Vega reads (index, mark, TWAP and each
//! closed hour's premium). Publishers write; Vega only reads. Entry points
//! only; logic lives in `instructions/`.

use anchor_lang::prelude::*;

pub mod constants;
pub mod errors;
pub mod events;
pub mod instructions;
pub mod math;
pub mod state;

use instructions::*;

include!(concat!(env!("OUT_DIR"), "/declare_id.rs"));

#[program]
pub mod vega_oracle {
    use super::*;

    /// Creates the config with its first admin. Signed by the program upgrade
    /// authority.
    pub fn init_oracle_config(ctx: Context<InitOracleConfig>, admin: Pubkey) -> Result<()> {
        init_oracle_config_handler(ctx, admin)
    }

    /// Admin proposes a new admin; the default key cancels.
    pub fn propose_oracle_admin(ctx: Context<ProposeOracleAdmin>, new_admin: Pubkey) -> Result<()> {
        propose_oracle_admin_handler(ctx, new_admin)
    }

    /// The proposed admin accepts.
    pub fn accept_oracle_admin(ctx: Context<AcceptOracleAdmin>) -> Result<()> {
        accept_oracle_admin_handler(ctx)
    }

    /// Admin creates a feed with its publisher, exponent, TWAP window and step
    /// bound (`max_step_bps = 0` disables it).
    #[allow(clippy::too_many_arguments)]
    pub fn init_feed(
        ctx: Context<InitFeed>,
        feed_id: [u8; 32],
        publisher: Pubkey,
        expo: i8,
        twap_window_s: u32,
        max_step_bps: u16,
        step_window_s: u32,
        stale_reset_s: u32,
    ) -> Result<()> {
        init_feed_handler(
            ctx,
            feed_id,
            publisher,
            expo,
            twap_window_s,
            max_step_bps,
            step_window_s,
            stale_reset_s,
        )
    }

    /// Two-step publisher rotation: the admin proposes, the nominee accepts.
    pub fn set_publisher(ctx: Context<SetPublisher>, action: PublisherAction) -> Result<()> {
        set_publisher_handler(ctx, action)
    }

    /// The publisher publishes the index price.
    pub fn publish_price(
        ctx: Context<PublishPrice>,
        price: u64,
        conf: u64,
        expo: i8,
        publish_ts: i64,
        source_count: u8,
    ) -> Result<()> {
        publish_price_handler(ctx, price, conf, expo, publish_ts, source_count)
    }

    /// The publisher publishes the mark and TWAP and, once per hour, the
    /// closed hour's premium.
    pub fn publish_mark_twap(
        ctx: Context<PublishMarkTwap>,
        mark: u64,
        twap: u64,
        publish_ts: i64,
        premium: Option<PremiumInput>,
    ) -> Result<()> {
        publish_mark_twap_handler(ctx, mark, twap, publish_ts, premium)
    }
}
