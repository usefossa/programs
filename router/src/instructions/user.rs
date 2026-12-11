use crate::{
    helpers::{add, require, sub},
    token::user_transfer,
};
use anchor_lang::prelude::{Clock, ProgramResult};
use anchor_lang::solana_program::sysvar::Sysvar;
use anchor_lang::{AnchorAccount, CpiContext, ToCpiHandle, ToCpiHandleMut};

#[inline(always)]
pub(crate) fn initialize(
    ctx: &mut anchor_lang::Context<crate::contexts::InitializeUser>,
) -> ProgramResult {
    crate::helpers::require(
        ctx.remaining_accounts()?.is_empty(),
        crate::RouterError::InvalidArgument,
    )?;
    let accounts = &mut ctx.accounts;
    let owner = accounts.owner.account();
    accounts.user.owner = *owner.address();
    accounts.user.market = *accounts.market.address();
    accounts.user.vault = *accounts.vault.address();
    accounts.user.free = accounts.vault.amount().into();
    accounts.user.bump = ctx.bumps.authority;
    Ok(())
}

const DAY_SECONDS: i64 = 86_400;

// a new booking cancels the observation. after a quiet claim window every unpaid
// reservation is refundable, including ones whose expiry instruction has not run.
pub(crate) fn sync_vault(
    ctx: &mut anchor_lang::Context<crate::contexts::SyncUserVault>,
) -> ProgramResult {
    require(
        ctx.remaining_accounts()?.is_empty(),
        crate::RouterError::InvalidArgument,
    )?;
    let a = &mut ctx.accounts;
    let now = Clock::get()?.unix_timestamp;
    let day =
        u16::try_from(now.div_euclid(DAY_SECONDS)).map_err(|_| crate::RouterError::Arithmetic)?;
    if a.user.vault_sync_ready_day.get() == 0 {
        let ready = now
            .checked_add(crate::MAX_CLAIM_SECONDS)
            .and_then(|end| end.div_euclid(DAY_SECONDS).checked_add(1))
            .and_then(|day| u16::try_from(day).ok())
            .ok_or(crate::RouterError::Arithmetic)?;
        a.user.vault_sync_ready_day = ready.into();
    } else {
        require(
            day >= a.user.vault_sync_ready_day.get(),
            crate::RouterError::Unavailable,
        )?;
        a.user.free = a.vault.amount().into();
        a.user.vault_synced_day = u32::from(day).into();
        a.user.vault_sync_ready_day = 0.into();
    }
    Ok(())
}

pub(crate) fn already_refunded(user: &crate::state_types::User, claim_end: i64) -> bool {
    let day = user.vault_synced_day.get();
    day != 0 && claim_end < i64::from(day) * DAY_SECONDS
}

#[inline(always)]
pub(crate) fn deposit(
    ctx: &mut anchor_lang::Context<crate::contexts::Deposit>,
    amount: u64,
) -> ProgramResult {
    require(
        ctx.remaining_accounts()?.is_empty(),
        crate::RouterError::InvalidArgument,
    )?;
    let accounts = &mut ctx.accounts;
    require(amount > 0, crate::RouterError::InvalidArgument)?;
    let balance = add(accounts.user.free.get(), amount)?;
    let authority = if accounts.user.address() == accounts.owner.address() {
        accounts.user.to_cpi_handle()
    } else {
        accounts.owner.to_cpi_handle()
    };
    anchor_spl::token::transfer_checked(
        CpiContext::new(
            &anchor_spl::token::ID,
            anchor_spl::token::TransferChecked {
                from: accounts.source.try_to_cpi_handle_mut()?,
                mint: accounts.mint.to_cpi_handle(),
                to: accounts.vault.try_to_cpi_handle_mut()?,
                authority,
            },
        ),
        amount,
        6,
    )?;
    accounts.user.free = balance.into();
    Ok(())
}

#[inline(always)]
pub(crate) fn withdraw(
    ctx: &mut anchor_lang::Context<crate::contexts::Withdraw>,
    amount: u64,
) -> ProgramResult {
    require(
        ctx.remaining_accounts()?.is_empty(),
        crate::RouterError::InvalidArgument,
    )?;
    let accounts = &mut ctx.accounts;
    require(amount > 0, crate::RouterError::InvalidArgument)?;
    let balance = sub(accounts.user.free.get(), amount)?;
    user_transfer(
        (
            accounts.vault.try_to_cpi_handle_mut()?,
            accounts.mint.to_cpi_handle(),
            accounts.destination.try_to_cpi_handle_mut()?,
            accounts.authority.to_cpi_handle(),
        ),
        accounts.user.address(),
        accounts.user.bump,
        ctx.program_id,
        amount,
    )?;
    accounts.user.free = balance.into();
    Ok(())
}
