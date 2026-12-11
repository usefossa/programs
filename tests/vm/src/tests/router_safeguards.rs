use super::*;
use crate::tests::offer_filter_cu::store_slab;

#[test]
fn fresh_market_can_start_with_shared_limits() {
    let (mut svm, payer) = setup(inference_router_program::ID, "inference_router_program.so");
    let mint = create_mint(&mut svm, &payer, payer.pubkey(), 6);
    let market = Keypair::new();
    let initialize = instruction(
        inference_router_program::ID,
        accounts::InitializeMarket {
            council: payer.pubkey(),
            mint,
            market: market.pubkey(),
            system_program: solana_sdk_ids::system_program::ID,
        },
        ix::InitializeSharedMarket {},
    );
    send(&mut svm, &[initialize], &payer, &[&market]).unwrap();
    assert_eq!(
        account::<state_types::Market>(&svm, market.pubkey()).reserved,
        [2, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn council_can_replace_only_named_idle_slot_in_full_legacy_book() {
    use state_types::{Capacity, CapacityEntry, FilteredTerms, LegacyTermsEntry, MAX_ENTRIES};
    let mut f = FilterFixture::new();
    let stored = f.svm.get_account(&f.terms).unwrap();
    let start = Slab::<FilteredTerms, LegacyTermsEntry>::space_for(0);
    let original =
        anchor_lang::bytemuck::cast_slice::<_, LegacyTermsEntry>(&stored.data[start..])[0];
    let mut offers = vec![original; MAX_ENTRIES];
    for row in &mut offers[1..] {
        row.provider = Address::new_unique();
    }
    let mut capacity = vec![CapacityEntry::zeroed(); MAX_ENTRIES];
    let mut model: state_types::Model = account(&f.svm, f.model);
    let mut terms: FilteredTerms = account(&f.svm, f.terms);
    let mut cap: Capacity = account(&f.svm, f.capacity);
    let limit = MAX_ENTRIES as u32;
    model.limit = limit.into();
    terms.limit = limit.into();
    cap.limit = limit.into();
    store_account(&mut f.svm, f.model, &model);
    store_slab(&mut f.svm, f.terms, &terms, &offers, limit);
    capacity[0].active = 1.into();
    store_slab(&mut f.svm, f.capacity, &cap, &capacity, limit);
    let provider = &f.providers[1];
    let register = instruction(
        inference_router_program::ID,
        accounts::RegisterOffer {
            market: f.market,
            model: f.model,
            terms: f.terms,
            capacity: f.capacity,
            profile: pda(&[b"provider", f.market.as_ref(), provider.pubkey().as_ref()]),
            provider: provider.pubkey(),
            payout: f.payouts[1],
        },
        ix::RegisterOffer { offer: offer(0) },
    );
    let outgoing = solana_instruction::AccountMeta::new_readonly(original.provider, false);
    let mut approved = register.clone();
    approved.accounts.extend([
        solana_instruction::AccountMeta::new_readonly(f.payer.pubkey(), true),
        outgoing,
    ]);
    assert!(send(&mut f.svm, &[approved.clone()], &f.payer, &[provider]).is_err());
    capacity[0].active = 0.into();
    store_slab(&mut f.svm, f.capacity, &cap, &capacity, limit);
    assert!(send(&mut f.svm, &[register], &f.payer, &[provider]).is_err());
    let mut stale = approved.clone();
    stale.accounts.last_mut().unwrap().pubkey = offers[1].provider;
    assert!(send(&mut f.svm, &[stale], &f.payer, &[provider]).is_err());
    let budget = solana_compute_budget_interface::ComputeBudgetInstruction::set_compute_unit_limit(
        1_400_000,
    );
    send(&mut f.svm, &[budget, approved], &f.payer, &[provider]).unwrap();
    let stored = f.svm.get_account(&f.terms).unwrap();
    let rows = anchor_lang::bytemuck::cast_slice::<_, LegacyTermsEntry>(&stored.data[start..]);
    assert_eq!(rows[0].provider, provider.pubkey());
    assert_eq!(
        anchor_lang::bytemuck::cast_slice::<_, u8>(&rows[1..]),
        anchor_lang::bytemuck::cast_slice::<_, u8>(&offers[1..])
    );
}

#[test]
fn redemption_pays_the_rotated_program_owned_council() {
    let GroupFixture {
        mut f,
        market,
        group,
        mint,
        backing,
        council_tokens,
        ..
    } = setup_group(0, None);
    let council = Keypair::new();
    f.svm
        .set_account(
            council.pubkey(),
            solana_account::Account {
                owner: inference_router_program::ID,
                lamports: 1_000_000,
                data: vec![],
                executable: false,
                rent_epoch: 0,
            },
        )
        .unwrap();
    let rotate = instruction(
        inference_router_program::ID,
        accounts::RotateCouncil {
            market,
            current: f.payer.pubkey(),
            next: council.pubkey(),
        },
        ix::RotateCouncil {},
    );
    send(&mut f.svm, &[rotate], &f.payer, &[&council]).unwrap();
    mint_to(&mut f.svm, &f.payer, f.quote, backing, 1_000_000);
    let destination = create_token_account(&mut f.svm, &f.payer, f.quote, f.payer.pubkey());
    let redeem = instruction(
        inference_router_program::ID,
        accounts::RedeemReserve {
            market,
            group,
            mint,
            source: council_tokens,
            holder: f.payer.pubkey(),
            backing,
            destination,
            quote: f.quote,
            council: council.pubkey(),
            token: anchor_spl::token::ID,
            t22: anchor_spl::token_2022::ID,
            system_program: solana_sdk_ids::system_program::ID,
        },
        ix::RedeemReserve {
            redeem: args::Redeem {
                amount: fossa_dex::MODEL_TREASURY_ATOMS,
                minimum_output: 100_000,
            },
        },
    );
    let before = f.svm.get_balance(&council.pubkey()).unwrap();
    send(&mut f.svm, &[redeem], &f.payer, &[]).unwrap();
    assert_eq!(
        f.svm.get_balance(&council.pubkey()).unwrap() - before,
        25_000_000
    );
    assert_eq!(token_account(&f.svm, destination).amount, 100_000);
}

#[test]
fn sponsored_model_launch_preserves_council_ownership_and_fixed_allocations() {
    for owner in [
        inference_router_program::ID,
        solana_sdk_ids::system_program::ID,
    ] {
        let sponsor = Keypair::new();
        let GroupFixture { f, trade, .. } = setup_group(100, Some((&sponsor, owner)));
        let pool: fossa_dex::state_types::Pool = account(&f.svm, trade.pool);
        assert_eq!(pool.creator, f.payer.pubkey());
        assert_eq!(token_account(&f.svm, trade.user_b).owner, f.payer.pubkey());
    }
}
