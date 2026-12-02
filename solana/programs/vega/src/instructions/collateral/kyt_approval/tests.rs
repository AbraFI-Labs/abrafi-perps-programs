use super::*;
use crate::utils::ed25519::ED25519_PROGRAM_ID;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};

const NOW: i64 = 1_800_000_000;
const MISSING: u32 = 9713;
const LAYOUT: u32 = 9714;
const SIGNER: u32 = 9715;
const MISMATCH: u32 = 9716;
const EXPIRED: u32 = 9717;
const TOO_LONG: u32 = 9718;
const NOT_TOP_LEVEL: u32 = 9719;

fn attester() -> Pubkey {
    Pubkey::new_from_array([0xA7; 32])
}

fn request() -> ApprovalRequest {
    ApprovalRequest {
        action: KytAction::DepositQuote,
        owner: Pubkey::new_from_array([0x11; 32]),
        mint: Pubkey::new_from_array([0x22; 32]),
        amount: 1_000_000,
        token_account: Pubkey::new_from_array([0x33; 32]),
    }
}

/// The full message for `request`, with `action_id` and `expires_at`.
fn message(r: &ApprovalRequest, action_id: [u8; 32], expires_at: i64) -> Vec<u8> {
    let mut m = r.bound_bytes().to_vec();
    m.extend_from_slice(&action_id);
    m.extend_from_slice(&expires_at.to_le_bytes());
    m
}

/// The canonical Ed25519 instruction over `message` by `key`. The signature
/// bytes are not checked here: the precompile verifies them.
fn ed25519(key: Pubkey, message: &[u8]) -> Instruction {
    let mut data = vec![1u8, 0];
    for v in [
        48u16,
        u16::MAX,
        16,
        u16::MAX,
        112,
        message.len() as u16,
        u16::MAX,
    ] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(key.as_ref());
    data.extend_from_slice(&[0x5A; 64]);
    data.extend_from_slice(message);
    Instruction {
        program_id: ED25519_PROGRAM_ID,
        accounts: vec![],
        data,
    }
}

fn valid() -> Instruction {
    ed25519(attester(), &message(&request(), [0x99; 32], NOW + 300))
}

fn code<T: core::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn verify(ix: &Instruction, now: i64) -> Result<Approval> {
    verify_approval_instruction(ix, &attester(), &request(), now)
}

#[test]
fn message_layout_is_pinned() {
    assert_eq!(KYT_APPROVAL_DOMAIN, b"vega-kyt-approval\0");
    assert_eq!(KYT_APPROVAL_LEN, 18 + 32 + 1 + 32 + 32 + 8 + 32 + 32 + 8);
    assert_eq!(MAX_APPROVAL_SECS, 600);
    let m = message(&request(), [0x99; 32], 0x0102_0304_0506_0708);
    assert_eq!(m.len(), KYT_APPROVAL_LEN);
    assert_eq!(&m[0..18], b"vega-kyt-approval\0");
    assert_eq!(&m[18..50], crate::ID.as_ref());
    assert_eq!(m[50], 0);
    assert_eq!(&m[51..83], &[0x11; 32]);
    assert_eq!(&m[83..115], &[0x22; 32]);
    assert_eq!(&m[115..123], &1_000_000u64.to_le_bytes());
    assert_eq!(&m[123..155], &[0x33; 32]);
    assert_eq!(&m[155..187], &[0x99; 32]);
    assert_eq!(&m[187..195], &0x0102_0304_0506_0708i64.to_le_bytes());
    assert_eq!(valid().data.len(), 307);
    for (action, byte) in [
        (KytAction::DepositQuote, 0u8),
        (KytAction::WithdrawQuote, 1),
        (KytAction::DepositCollateral, 2),
        (KytAction::WithdrawCollateral, 3),
    ] {
        assert_eq!(
            ApprovalRequest {
                action,
                ..request()
            }
            .bound_bytes()[50],
            byte
        );
    }
}

#[test]
fn a_valid_approval_passes_with_its_trace() {
    let a = verify(&valid(), NOW).unwrap();
    assert_eq!(a.request, request());
    assert_eq!(a.action_id, [0x99; 32]);
    assert_eq!(a.expires_at, NOW + 300);
    assert_eq!(a.attester, attester());
    // The action id is not bound: any value passes and is carried.
    let other = ed25519(attester(), &message(&request(), [0; 32], NOW + 300));
    assert_eq!(verify(&other, NOW).unwrap().action_id, [0; 32]);
}

#[test]
fn another_program_is_missing() {
    let mut ix = valid();
    ix.program_id = Pubkey::new_unique();
    assert_eq!(code(verify(&ix, NOW)), MISSING);
    ix.program_id = crate::ID;
    assert_eq!(code(verify(&ix, NOW)), MISSING);
}

#[test]
fn any_other_layout_is_refused() {
    // An account attached.
    let mut ix = valid();
    ix.accounts
        .push(AccountMeta::new_readonly(Pubkey::new_unique(), false));
    assert_eq!(code(verify(&ix, NOW)), LAYOUT);
    // Trailing bytes.
    let mut ix = valid();
    ix.data.push(0);
    assert_eq!(code(verify(&ix, NOW)), LAYOUT);
    // Two signatures (the second entry's record and data appended).
    let mut ix = valid();
    ix.data[0] = 2;
    assert_eq!(code(verify(&ix, NOW)), LAYOUT);
    // A longer message (the design's earlier 197-byte layout).
    let longer = {
        let mut m = message(&request(), [0x99; 32], NOW + 300);
        m.extend_from_slice(&[0, 0]);
        ed25519(attester(), &m)
    };
    assert_eq!(code(verify(&longer, NOW)), LAYOUT);
    // The key read from another instruction.
    let mut ix = valid();
    ix.data[8..10].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(code(verify(&ix, NOW)), LAYOUT);
    // The message read from another place.
    let mut ix = valid();
    ix.data[10..12].copy_from_slice(&113u16.to_le_bytes());
    assert_eq!(code(verify(&ix, NOW)), LAYOUT);
}

#[test]
fn only_the_attester_signs() {
    let other = ed25519(
        Pubkey::new_unique(),
        &message(&request(), [0x99; 32], NOW + 300),
    );
    assert_eq!(code(verify(&other, NOW)), SIGNER);
    // No attester set: refused, even for an approval by the default key.
    let by_default = ed25519(
        Pubkey::default(),
        &message(&request(), [0x99; 32], NOW + 300),
    );
    for ix in [valid(), by_default] {
        assert_eq!(
            code(verify_approval_instruction(
                &ix,
                &Pubkey::default(),
                &request(),
                NOW
            )),
            SIGNER
        );
    }
}

/// Every bound byte (domain, program, action, owner, mint, amount, token
/// account) is compared: changing any one refuses the approval.
#[test]
fn every_bound_byte_is_compared() {
    let good = message(&request(), [0x99; 32], NOW + 300);
    for at in 0..155 {
        let mut m = good.clone();
        m[at] ^= 0x01;
        assert_eq!(
            code(verify(&ed25519(attester(), &m), NOW)),
            MISMATCH,
            "byte {at}"
        );
    }
}

/// The request side: an approval for another action, owner, mint, amount
/// (by one either way) or token account does not serve this instruction.
#[test]
fn another_request_is_a_mismatch() {
    let ix = valid();
    let r = request();
    for other in [
        ApprovalRequest {
            action: KytAction::WithdrawQuote,
            ..r
        },
        ApprovalRequest {
            action: KytAction::DepositCollateral,
            ..r
        },
        ApprovalRequest {
            owner: Pubkey::new_unique(),
            ..r
        },
        ApprovalRequest {
            mint: Pubkey::new_unique(),
            ..r
        },
        ApprovalRequest {
            amount: r.amount + 1,
            ..r
        },
        ApprovalRequest {
            amount: r.amount - 1,
            ..r
        },
        ApprovalRequest {
            token_account: Pubkey::new_unique(),
            ..r
        },
    ] {
        assert_eq!(
            code(verify_approval_instruction(&ix, &attester(), &other, NOW)),
            MISMATCH,
            "{other:?}"
        );
    }
}

#[test]
fn expiry_boundaries() {
    let at = |expires_at: i64| ed25519(attester(), &message(&request(), [0x99; 32], expires_at));
    // Valid up to and including `expires_at`.
    verify(&at(NOW), NOW).unwrap();
    assert_eq!(code(verify(&at(NOW - 1), NOW)), EXPIRED);
    assert_eq!(code(verify(&at(i64::MIN), NOW)), EXPIRED);
    // At most `MAX_APPROVAL_SECS` ahead.
    verify(&at(NOW + MAX_APPROVAL_SECS), NOW).unwrap();
    assert_eq!(
        code(verify(&at(NOW + MAX_APPROVAL_SECS + 1), NOW)),
        TOO_LONG
    );
    assert_eq!(code(verify(&at(i64::MAX), NOW)), TOO_LONG);
    // The mismatch is reported before the expiry.
    let mut m = message(&request(), [0x99; 32], NOW - 1);
    m[60] ^= 1;
    assert_eq!(code(verify(&ed25519(attester(), &m), NOW)), MISMATCH);
}

struct StackHeight(u64);
impl solana_sdk::program_stubs::SyscallStubs for StackHeight {
    fn sol_get_stack_height(&self) -> u64 {
        self.0
    }
}
struct RestoreStubs(Option<Box<dyn solana_sdk::program_stubs::SyscallStubs>>);
impl Drop for RestoreStubs {
    fn drop(&mut self) {
        if let Some(stubs) = self.0.take() {
            solana_sdk::program_stubs::set_syscall_stubs(stubs);
        }
    }
}

/// `require_approval` over a transaction of `ixs`, the current index
/// `current`, at stack height `height`, with the sysvar at `sysvar_key`.
fn run(ixs: &[Instruction], current: u16, height: u64, sysvar_key: Pubkey) -> Result<Approval> {
    use anchor_lang::solana_program::sysvar::instructions::{
        construct_instructions_data, BorrowedInstruction,
    };
    let _lock = crate::test_support::syscall_lock();
    let _restore = RestoreStubs(Some(solana_sdk::program_stubs::set_syscall_stubs(
        Box::new(StackHeight(height)),
    )));
    let borrowed: Vec<BorrowedInstruction> = ixs
        .iter()
        .map(|ix| BorrowedInstruction {
            program_id: &ix.program_id,
            accounts: vec![],
            data: &ix.data,
        })
        .collect();
    let mut data = construct_instructions_data(&borrowed);
    #[allow(deprecated)]
    solana_sdk::sysvar::instructions::store_current_index(&mut data, current);
    let owner = anchor_lang::solana_program::sysvar::ID;
    let mut lamports = 1;
    let info = AccountInfo::new(
        &sysvar_key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let zeros = vec![0u8; ProtocolConfig::LEN];
    let mut config = ProtocolConfig::try_deserialize_unchecked(&mut zeros.as_slice()).unwrap();
    config.compliance_attester = attester();
    require_approval(&info, &config, &request(), NOW)
}

fn vega() -> Instruction {
    Instruction {
        program_id: crate::ID,
        accounts: vec![],
        data: vec![],
    }
}

fn compute_budget() -> Instruction {
    Instruction {
        program_id: anchor_lang::pubkey!("ComputeBudget111111111111111111111111111111"),
        accounts: vec![],
        data: vec![2, 0, 0, 0, 0],
    }
}

const SYSVAR: Pubkey = instructions::ID;

#[test]
fn the_approval_must_be_right_before_a_top_level_call() {
    run(&[valid(), vega()], 1, 1, SYSVAR).expect("adjacent, top level");
    run(&[compute_budget(), valid(), vega()], 2, 1, SYSVAR).expect("budget first");
    // Vega first: nothing before it.
    assert_eq!(code(run(&[vega(), valid()], 0, 1, SYSVAR)), MISSING);
    // A ComputeBudget instruction in between.
    assert_eq!(
        code(run(&[valid(), compute_budget(), vega()], 2, 1, SYSVAR)),
        MISSING
    );
    // A second Vega instruction after the first one used the approval.
    assert_eq!(code(run(&[valid(), vega(), vega()], 2, 1, SYSVAR)), MISSING);
    // A valid approval elsewhere does not count.
    assert_eq!(
        code(run(
            &[valid(), compute_budget(), compute_budget(), vega()],
            3,
            1,
            SYSVAR
        )),
        MISSING
    );
}

#[test]
fn a_cpi_is_never_approved() {
    // Another program at the top level calling Vega.
    let outer = Instruction {
        program_id: Pubkey::new_unique(),
        accounts: vec![],
        data: vec![],
    };
    assert_eq!(
        code(run(&[valid(), outer.clone()], 1, 2, SYSVAR)),
        NOT_TOP_LEVEL
    );
    // The current top-level instruction is not Vega's (a defence that a
    // real top-level call never reaches: it is Vega's by definition).
    assert_eq!(
        code(run(&[valid(), outer.clone()], 1, 1, SYSVAR)),
        NOT_TOP_LEVEL
    );
    // Vega calling itself: only the stack height shows it.
    assert_eq!(code(run(&[valid(), vega()], 1, 2, SYSVAR)), NOT_TOP_LEVEL);
    assert_eq!(code(run(&[valid(), vega()], 1, 3, SYSVAR)), NOT_TOP_LEVEL);
    // The top-level check runs before the adjacency check.
    assert_eq!(code(run(&[vega()], 0, 2, SYSVAR)), NOT_TOP_LEVEL);
}

#[test]
fn a_fake_sysvar_is_refused() {
    // The checked loaders refuse any account but the instructions sysvar.
    match run(&[valid(), vega()], 1, 1, Pubkey::new_unique()) {
        Err(Error::ProgramError(e)) => {
            assert_eq!(e.program_error, ProgramError::UnsupportedSysvar)
        }
        other => panic!("expected UnsupportedSysvar, got {other:?}"),
    }
}
