use core::panic;

use log::debug;
use rand::{rngs::StdRng, Rng};

use crate::{
    actions::{
        abilities::{AbilityMechanic, DeckSearchKind},
        apply_action_helpers::{apply_activate, handle_damage, handle_knockouts, Mutation},
        apply_trainer_action::{supporter_candidates_in_hand, try_copy_random_supporter_outcomes},
        effect_ability_mechanic_map::ability_mechanic_from_effect,
        energy_moves::{bounded_energy_move_candidates, EnergyMoveScope, UNBOUNDED_ENERGY_MOVES},
        outcomes::Outcomes,
        shared_mutations::{
            pokemon_search_outcomes, search_and_bench_by_name, tool_search_outcomes,
        },
        team_rockets_researcher::UnpricedForecast,
        Action, SimpleAction,
    },
    card_ids::CardId,
    database::get_card_by_enum,
    effects::{CardEffect, TurnEffect},
    hooks::is_ultra_beast,
    models::{Card, EnergyType, PlayedCard, StatusCondition},
    State,
};

// This is a reducer of all actions relating to abilities.
pub(crate) fn forecast_ability(state: &State, action: &Action, in_play_idx: usize) -> Outcomes {
    let pokemon = state.in_play_pokemon[action.actor][in_play_idx]
        .as_ref()
        .expect("Pokemon should be there if using ability");

    let mechanic = pokemon
        .card
        .get_ability()
        .and_then(|a| ability_mechanic_from_effect(&a.effect))
        .expect("Pokemon should have ability implemented");

    forecast_ability_by_mechanic(mechanic, state, action, in_play_idx)
}

fn forecast_ability_by_mechanic(
    mechanic: &AbilityMechanic,
    state: &State,
    action: &Action,
    in_play_idx: usize,
) -> Outcomes {
    match mechanic {
        AbilityMechanic::VictreebelFragranceTrap => Outcomes::single_fn(victreebel_ability),
        AbilityMechanic::VictoryStar => {
            panic!("VictoryStar is a passive attack-resolution ability")
        }
        AbilityMechanic::LuxuryCoin => {
            panic!("LuxuryCoin is a passive Trainer-resolution ability")
        }
        AbilityMechanic::HealAllYourPokemon {
            amount,
            energy_type,
        } => heal_all_your_pokemon(*amount, *energy_type),
        AbilityMechanic::HealOneYourPokemon { amount, .. } => heal_one_your_pokemon(*amount),
        AbilityMechanic::SuppressBasicAbilities => {
            panic!("SuppressBasicAbilities is a passive ability")
        }
        AbilityMechanic::PreventAllHealing => panic!("PreventAllHealing is a passive ability"),
        AbilityMechanic::HealOneYourPokemonExAndDiscardRandomEnergy { amount } => {
            heal_one_your_pokemon_ex_and_discard_random_energy(*amount)
        }
        AbilityMechanic::DamageOneOpponentPokemon { amount } => damage_one_opponent(*amount),
        AbilityMechanic::IncreaseDamageIfArceusInPlay { .. } => {
            panic!("IncreaseDamageIfArceusInPlay is a passive ability")
        }
        AbilityMechanic::DamageOpponentActiveIfArceusInPlay { amount } => {
            damage_opponent_active_if_arceus_in_play(*amount)
        }
        AbilityMechanic::SwitchDamagedOpponentBenchToActive => {
            Outcomes::single_fn(umbreon_dark_chase)
        }
        AbilityMechanic::CoinFlipSwitchInOpponentBenchToActive => {
            coin_flip_switch_in_opponent_bench_to_active()
        }
        AbilityMechanic::SwitchThisBenchWithActive => Outcomes::single(rising_road(in_play_idx)),
        AbilityMechanic::SwitchActiveTypedWithBench { .. } => {
            switch_active_typed_with_bench_outcome()
        }
        AbilityMechanic::SwitchActiveUltraBeastWithBench => {
            Outcomes::single_fn(celesteela_ultra_thrusters)
        }
        AbilityMechanic::RevealRandomOpponentHandCard => {
            reveal_random_opponent_hand_card(state, action.actor)
        }
        AbilityMechanic::MoveTypedEnergyFromBenchToActive { .. } => {
            Outcomes::single_fn(vaporeon_wash_out)
        }
        AbilityMechanic::MoveAllTypedEnergyFromBenchToActive { energy_type } => {
            let energy_type = *energy_type;
            Outcomes::single_fn(move |_rng, state, action| {
                move_all_typed_energy_from_bench_to_active(state, action, energy_type);
            })
        }
        AbilityMechanic::MoveAllTypedEnergyFromYourPokemonToSelf { energy_type } => {
            move_all_typed_energy_from_your_pokemon_to_self(in_play_idx, *energy_type)
        }
        AbilityMechanic::AttachEnergyFromZoneToActiveTypedPokemon { energy_type } => {
            attach_energy_from_zone_to_active_typed_outcome(*energy_type)
        }
        AbilityMechanic::AttachEnergyFromZoneToYourTypedPokemon { energy_type } => {
            attach_energy_from_zone_to_your_typed_outcome(*energy_type)
        }
        AbilityMechanic::AttachEnergyFromZoneToSelf {
            energy_type,
            amount,
        } => Outcomes::single(attach_energy_from_zone_to_self(
            in_play_idx,
            *energy_type,
            *amount,
        )),
        AbilityMechanic::AttachEnergyFromZoneToSelfAndEndTurn { energy_type } => Outcomes::single(
            attach_energy_from_zone_to_self_and_end_turn(in_play_idx, *energy_type),
        ),
        AbilityMechanic::AttachEnergyFromZoneToSelfAndDamage {
            energy_type,
            amount,
            self_damage,
        } => Outcomes::single(attach_energy_from_zone_to_self_and_damage(
            in_play_idx,
            *energy_type,
            *amount,
            *self_damage,
        )),
        AbilityMechanic::DamageOpponentActiveOnZoneAttachToSelf { .. } => {
            panic!("DamageOpponentActiveOnZoneAttachToSelf is a passive ability")
        }
        AbilityMechanic::AttachEnergyFromDiscardToSelfAndDamage {
            energy_type,
            self_damage,
        } => Outcomes::single_fn({
            let energy_type = *energy_type;
            let self_damage = *self_damage;
            move |_rng, state, action| {
                attach_energy_from_discard_to_self_and_damage(
                    state,
                    action,
                    energy_type,
                    self_damage,
                )
            }
        }),
        AbilityMechanic::ReduceDamageFromAttacks { .. } => {
            panic!("ReduceDamageFromAttacks is a passive ability")
        }
        AbilityMechanic::ReduceOpponentActiveDamage { .. } => {
            panic!("ReduceOpponentActiveDamage is a passive ability")
        }
        AbilityMechanic::ReduceDamageFromTypedAttackers { .. } => {
            panic!("ReduceDamageFromTypedAttackers is a passive ability")
        }
        AbilityMechanic::ReduceDamageIfArceusInPlay { .. } => {
            panic!("ReduceDamageIfArceusInPlay is a passive ability")
        }
        AbilityMechanic::ReduceDamageAtFullHp { .. } => {
            panic!("ReduceDamageAtFullHp is a passive ability")
        }
        AbilityMechanic::UnownGuard { .. } => {
            panic!("UnownGuard is a passive ability")
        }
        AbilityMechanic::ReduceDamageToYourTypeWhileInPlay { .. } => {
            panic!("ReduceDamageToYourTypeWhileInPlay is a passive ability")
        }
        AbilityMechanic::IncreaseDamageWhenRemainingHpAtMost { .. } => {
            panic!("IncreaseDamageWhenRemainingHpAtMost is a passive ability")
        }
        AbilityMechanic::IncreaseDamageForTypeInPlay { .. }
        | AbilityMechanic::IncreaseDamageForTwoTypesInPlay { .. } => {
            panic!("Type damage bonus mechanics are passive abilities")
        }
        AbilityMechanic::UnownPower { .. } => panic!("UnownPower is a passive ability"),
        AbilityMechanic::IncreaseDamageForEvolutionsFromBench { .. } => {
            panic!("IncreaseDamageForEvolutionsFromBench is a passive ability")
        }
        AbilityMechanic::FlipMoreCoinsForNamedAttack { .. } => {
            panic!("FlipMoreCoinsForNamedAttack is a passive ability")
        }
        AbilityMechanic::CoordinatedUnit { .. } => panic!("CoordinatedUnit is a passive ability"),
        AbilityMechanic::StartTurnRandomPokemonToHand { .. } => {
            panic!("StartTurnRandomPokemonToHand is a passive ability")
        }
        AbilityMechanic::SearchRandomCardFromDeck { card_kind } => {
            search_random_card_from_deck(action.actor, state, *card_kind)
        }
        AbilityMechanic::LookAtTopCardOfDeck { .. } => look_at_top_card_of_deck(),
        AbilityMechanic::MoveDamageFromOneYourPokemonToThisPokemon => {
            Outcomes::single(dusknoir_shadow_void(in_play_idx))
        }
        AbilityMechanic::DiscardOpponentActiveToolsAndDiscardSelf => dismantling_keys(in_play_idx),
        AbilityMechanic::ToolCapacity { .. } => panic!("ToolCapacity is a passive ability"),
        AbilityMechanic::PreventFirstAttack => {
            panic!("PreventFirstAttack is a passive ability")
        }
        AbilityMechanic::ElectromagneticWall => {
            panic!("ElectromagneticWall is a passive ability")
        }
        AbilityMechanic::InfiltratingInspection => {
            panic!("InfiltratingInspection is triggered when played to bench")
        }
        AbilityMechanic::DiscardTopCardOpponentDeck => discard_top_card_opponent_deck(),
        AbilityMechanic::CoinFlipToPreventDamage => {
            panic!("CoinFlipToPreventDamage is a passive ability")
        }
        AbilityMechanic::CoinFlipToReduceDamage { .. } => {
            panic!("CoinFlipToReduceDamage is a passive ability")
        }
        AbilityMechanic::CoinFlipToSurviveKnockOut => {
            panic!("CoinFlipToSurviveKnockOut is a passive ability")
        }
        AbilityMechanic::CoinFlipToDenyKnockoutPoints => {
            panic!("CoinFlipToDenyKnockoutPoints is a passive ability")
        }
        AbilityMechanic::CoinFlipToKnockOutAttackerOnKnockout => {
            panic!("CoinFlipToKnockOutAttackerOnKnockout is a passive ability")
        }
        AbilityMechanic::MoveAllTypedEnergyToBenchOnKnockout { .. } => {
            panic!("MoveAllTypedEnergyToBenchOnKnockout is a passive ability")
        }
        AbilityMechanic::DamageOnKnockoutInActive { .. } => {
            panic!("DamageOnKnockoutInActive is a passive ability")
        }
        AbilityMechanic::CheckupDamageToOpponentActive { .. } => {
            panic!("CheckupDamageToOpponentActive is a passive ability")
        }
        AbilityMechanic::CheckupDamageToAllOpponentPokemon { .. } => {
            panic!("CheckupDamageToAllOpponentPokemon is a passive ability")
        }
        AbilityMechanic::CheckupHealAllYourPokemon { .. } => {
            panic!("CheckupHealAllYourPokemon is a passive ability")
        }
        AbilityMechanic::BadDreamsEndOfTurn { .. } => {
            panic!("BadDreamsEndOfTurn is a passive ability")
        }
        AbilityMechanic::EndTurnDrawCardIfActive { .. } => {
            panic!("EndTurnDrawCardIfActive is triggered at end of turn")
        }
        AbilityMechanic::EndTurnHealSelfIfActive { .. } => {
            panic!("EndTurnHealSelfIfActive is triggered at end of turn")
        }
        AbilityMechanic::DiscardEnergyToIncreaseTypeDamage {
            discard_energy,
            attack_type,
            amount,
        } => discard_energy_to_increase_type_damage(*discard_energy, *attack_type, *amount),
        AbilityMechanic::PoisonOpponentActive => poison_opponent_active(),
        AbilityMechanic::ConfuseOpponentActive => confuse_opponent_active(),
        AbilityMechanic::BurnOpponentActive => burn_opponent_active(),
        AbilityMechanic::PutRentalCardInHand { card_id } => put_rental_card_in_hand(*card_id),
        AbilityMechanic::RandomStatusConditionToOpponentActive { options } => {
            random_status_condition_to_opponent_active(state, action.actor, options)
        }
        AbilityMechanic::RemoveRandomSpecialConditionFromActive => {
            remove_random_special_condition_from_active()
        }
        AbilityMechanic::HealActiveYourPokemon { amount } => heal_active_your_pokemon(*amount),
        AbilityMechanic::SwitchOutOpponentActiveToBench { .. } => {
            switch_out_opponent_active_to_bench()
        }
        AbilityMechanic::CoinFlipStatusOpponentActive { status } => {
            coin_flip_status_opponent_active(*status)
        }
        AbilityMechanic::DiscardFromHandToDrawCard => discard_from_hand_to_draw_card(),
        AbilityMechanic::ImmuneToStatusConditions { .. } => {
            panic!("ImmuneToStatusConditions is a passive ability")
        }
        AbilityMechanic::SoothingWind { .. } => {
            panic!("SoothingWind is a passive ability")
        }
        AbilityMechanic::NoOpponentSupportInActive => {
            panic!("NoOpponentSupportInActive is a passive ability")
        }
        AbilityMechanic::NoOpponentStadiumInActive => {
            panic!("NoOpponentStadiumInActive is a passive ability")
        }
        AbilityMechanic::DoubleGrassEnergy => panic!("DoubleGrassEnergy is a passive ability"),
        AbilityMechanic::PreventOpponentActiveEvolution => {
            panic!("PreventOpponentActiveEvolution is a passive ability")
        }
        AbilityMechanic::ReduceRetreatCostOfYourActiveBasicFromBench { .. } => {
            panic!("ReduceRetreatCostOfYourActiveBasicFromBench is a passive ability")
        }
        AbilityMechanic::ReduceRetreatCostOfYourActiveTypedFromBench { .. } => {
            panic!("ReduceRetreatCostOfYourActiveTypedFromBench is a passive ability")
        }
        AbilityMechanic::NoRetreatIfHasEnergy => {
            panic!("NoRetreatIfHasEnergy is a passive ability")
        }
        AbilityMechanic::NoRetreatCost { .. } => panic!("NoRetreatCost is a passive ability"),
        AbilityMechanic::PreventAllDamageFromEx => {
            panic!("PreventAllDamageFromEx is a passive ability")
        }
        AbilityMechanic::SleepOnZoneAttachToSelfWhileActive => {
            panic!("SleepOnZoneAttachToSelfWhileActive is a passive ability")
        }
        AbilityMechanic::IncreasePoisonDamage { .. } => {
            panic!("IncreasePoisonDamage is a passive ability")
        }
        AbilityMechanic::DrawCardsOnEvolve { .. } => {
            panic!("DrawCardsOnEvolve is triggered on evolve")
        }
        AbilityMechanic::HealTypedPokemonOnEvolve { .. } => {
            panic!("HealTypedPokemonOnEvolve is triggered on evolve")
        }
        AbilityMechanic::AttachEnergyFromZoneToActiveTypedOnEvolve { .. } => {
            panic!("AttachEnergyFromZoneToActiveTypedOnEvolve is triggered on evolve")
        }
        AbilityMechanic::DamageOpponentActiveOnEvolve { .. } => {
            panic!("DamageOpponentActiveOnEvolve is triggered on evolve")
        }
        AbilityMechanic::CoinFlipParalyzeOpponentActiveOnEvolve => {
            coin_flip_paralyze_opponent_active()
        }
        AbilityMechanic::DiscardRandomEnergyFromOpponentActiveOnEvolve => {
            panic!("DiscardRandomEnergyFromOpponentActiveOnEvolve is triggered on evolve")
        }
        AbilityMechanic::PoisonAndBurnOpponentActiveOnEvolve => poison_and_burn_opponent_active(),
        AbilityMechanic::MoveRandomEnergyFromOpponentActiveToSelfOnEvolve => {
            move_random_energy_from_opponent_active_to_self(state, action.actor, in_play_idx)
        }
        AbilityMechanic::OpponentShuffleHandAndDrawOnEvolve => {
            panic!("OpponentShuffleHandAndDrawOnEvolve is triggered on evolve")
        }
        AbilityMechanic::PutCardsFromDiscardToHandOnEvolve { .. } => {
            panic!("PutCardsFromDiscardToHandOnEvolve is triggered on evolve")
        }
        AbilityMechanic::PutRandomNamedFromDeckOnBenchOnEvolve { name } => {
            search_and_bench_by_name(state, name.to_string())
        }
        AbilityMechanic::CanEvolveIntoEeveeEvolution => {
            panic!("CanEvolveIntoEeveeEvolution is a passive ability")
        }
        AbilityMechanic::CanEvolveOnFirstTurnIfActive => {
            panic!("CanEvolveOnFirstTurnIfActive is a passive ability")
        }
        AbilityMechanic::CounterattackDamage { .. } => {
            panic!("CounterattackDamage is a passive ability")
        }
        AbilityMechanic::PoisonAttackerOnDamaged => {
            panic!("PoisonAttackerOnDamaged is a passive ability")
        }
        AbilityMechanic::AttachEnergyFromZoneToBenchOnDamaged { .. } => {
            panic!("AttachEnergyFromZoneToBenchOnDamaged is a passive ability")
        }
        AbilityMechanic::IncreaseAttackCostForOpponentActive { .. } => {
            panic!("IncreaseAttackCostForOpponentActive is a passive ability")
        }
        AbilityMechanic::IncreaseRetreatCostForOpponentActive { .. } => {
            panic!("IncreaseRetreatCostForOpponentActive is a passive ability")
        }
        AbilityMechanic::PreventDamageWhileBenched => {
            panic!("PreventDamageWhileBenched is a passive ability")
        }
        AbilityMechanic::IncreaseHpPerAttachedEnergy { .. } => {
            panic!("IncreaseHpPerAttachedEnergy is a passive ability")
        }
        AbilityMechanic::IncreaseHpForTypeInPlay { .. } => {
            panic!("IncreaseHpForTypeInPlay is a passive ability")
        }
        AbilityMechanic::HealSelfOnZoneAttach { .. } => {
            panic!("HealSelfOnZoneAttach is a passive ability")
        }
        AbilityMechanic::EndFirstTurnAttachEnergyToSelf { .. } => {
            panic!("EndFirstTurnAttachEnergyToSelf is triggered at end of first turn")
        }
        AbilityMechanic::ProtectSelfNextTurnAfterAttackKnockout => {
            panic!("ProtectSelfNextTurnAfterAttackKnockout is a passive ability")
        }
        AbilityMechanic::MoveFixedDamageFromActiveToThisBenched { amount } => {
            move_fixed_damage_from_active_to_this_benched(in_play_idx, *amount)
        }
        AbilityMechanic::LegendaryDrive => legendary_drive(in_play_idx),
        AbilityMechanic::AncientRoar => switch_out_opponent_active_to_bench(),
        AbilityMechanic::ReduceAttackCost { .. } => panic!("ReduceAttackCost is a passive ability"),
        AbilityMechanic::CannotAttackWithoutBenchedNames { .. } => {
            panic!("CannotAttackWithoutBenchedNames is a passive ability")
        }
        AbilityMechanic::DualType { .. } => panic!("DualType is a passive ability"),
        AbilityMechanic::PreventAttackEffects => {
            panic!("PreventAttackEffects is a passive ability")
        }

        // §47 — B4 completion, wave 3.
        AbilityMechanic::ReduceOwnRetreatCostIfAnotherSameNameInPlay { .. } => {
            panic!("ReduceOwnRetreatCostIfAnotherSameNameInPlay is a passive ability")
        }
        AbilityMechanic::HealActiveTypedOnBenchFromHand { amount, .. } => {
            // Bench-entry trigger. The [type] gate and the "is there anything to heal" gate are
            // both applied by move generation, so by the time the player accepts, the Active is a
            // legal target; `heal_pokemon` still honours Heal Block.
            let amount = *amount;
            Outcomes::single_fn(move |_rng, state, action| {
                state.heal_pokemon(action.actor, 0, amount);
            })
        }
        AbilityMechanic::AttachEnergyFromDiscardToActiveTypedFromBench { .. } => {
            // "An Energy" is a choice, so offer one branch per DISTINCT Energy type in the discard
            // pile rather than one per card. Bounded by the number of Energy types (see §43-D).
            Outcomes::single_fn(move |_rng, state, action| {
                let mut types: Vec<EnergyType> = state.discard_energies[action.actor]
                    .iter()
                    .copied()
                    .collect();
                types.sort_by_key(|e| format!("{e:?}"));
                types.dedup();
                let choices: Vec<SimpleAction> = types
                    .into_iter()
                    .map(|energy_type| SimpleAction::AttachTypedFromDiscard {
                        in_play_idx: 0,
                        energy_type,
                        count: 1,
                    })
                    .collect();
                if choices.is_empty() {
                    return;
                }
                state.move_generation_stack.push((action.actor, choices));
            })
        }
        AbilityMechanic::PreventAllDamageAndEffectsOnEvolve { duration } => {
            let duration = *duration;
            Outcomes::single_fn(move |_rng, state, action| {
                let SimpleAction::UseAbility { in_play_idx } = action.action else {
                    panic!("Ability should be triggered by UseAbility action");
                };
                if let Some(pokemon) = state.in_play_pokemon[action.actor][in_play_idx].as_mut() {
                    pokemon.add_effect(CardEffect::PreventAllDamageAndEffects, duration);
                }
            })
        }
        AbilityMechanic::LookAtTopCardsPutTrainerTypeToHandOnEvolve {
            count,
            trainer_type,
        } => {
            let count = *count;
            let trainer_type = trainer_type.clone();
            Outcomes::single_fn(move |_rng, state, action| {
                // "Look at the top N, take the matches, shuffle the rest back." Removing the
                // matches and leaving the rest in place is equivalent to shuffling them back: the
                // deck is already in random order and nothing has observed it.
                let deck = &mut state.decks[action.actor].cards;
                let window = count.min(deck.len());
                let mut taken = Vec::new();
                let mut kept = Vec::new();
                for card in deck.drain(..window) {
                    if matches!(&card, Card::Trainer(t) if t.trainer_card_type.is_printed_as(&trainer_type))
                    {
                        taken.push(card);
                    } else {
                        kept.push(card);
                    }
                }
                for card in kept.into_iter().rev() {
                    deck.insert(0, card);
                }
                debug!("Raticate-style deck peek: took {} card(s)", taken.len());
                state.hands[action.actor].extend(taken);
            })
        }
        AbilityMechanic::DrawCardsOncePerTurn { amount, .. } => draw_cards(*amount),
        AbilityMechanic::CopyRandomOpponentHandSupporter => {
            copy_random_opponent_hand_supporter(state, action.actor)
        }
        AbilityMechanic::TimeRecall => panic!("TimeRecall is a passive ability"),
        AbilityMechanic::RandomEvolutionFromDeck { .. } => {
            panic!("RandomEvolutionFromDeck is a passive ability")
        }
        AbilityMechanic::DamageEachDamagedOpponentPokemon { amount } => {
            damage_each_damaged_opponent(in_play_idx, *amount)
        }
        AbilityMechanic::IncreaseDamageForBasicInPlay { .. } => {
            panic!("IncreaseDamageForBasicInPlay is a passive ability")
        }
        AbilityMechanic::NoToolsFromHand => panic!("NoToolsFromHand is a passive ability"),
    }
}

/// Smeargle's Portrait: fold the effects of every Supporter the opponent is holding into one
/// weighted distribution, exactly as Penny does for the opponent's deck. The card is only looked
/// at, so nothing leaves the opponent's hand.
fn copy_random_opponent_hand_supporter(state: &State, acting_player: usize) -> Outcomes {
    try_copy_random_opponent_hand_supporter(state, acting_player)
        .unwrap_or_else(|error| panic!("exact Portrait forecast refused: {}", error.reason))
}

pub(crate) fn try_copy_random_opponent_hand_supporter(
    state: &State,
    acting_player: usize,
) -> Result<Outcomes, UnpricedForecast> {
    let opponent = (acting_player + 1) % 2;
    let candidates = supporter_candidates_in_hand(state, opponent);
    try_copy_random_supporter_outcomes(acting_player, state, &candidates)
}

fn discard_energy_to_increase_type_damage(
    discard_energy: EnergyType,
    attack_type: EnergyType,
    amount: u32,
) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let SimpleAction::UseAbility { in_play_idx } = action.action else {
            panic!("Ability should be triggered by UseAbility action");
        };
        state.discard_energy_from_in_play(action.actor, in_play_idx, &[discard_energy]);
        state.add_turn_effect(
            TurnEffect::IncreasedDamageForType {
                amount,
                energy_type: attack_type,
            },
            0,
        );
    })
}

/// "Heal `amount` damage from each of your [type] Pokémon." With `energy_type: None` every Pokémon
/// you have in play is healed; with `Some(t)` only Pokémon of that type are, and the rest keep
/// their damage.
/// "Put a random <kind> card from your deck into your hand." Both search helpers already handle
/// the empty-pool case by degrading to a plain shuffle, so nothing extra is needed here when the
/// deck happens to run dry between move generation and resolution.
fn search_random_card_from_deck(
    acting_player: usize,
    state: &State,
    card_kind: DeckSearchKind,
) -> Outcomes {
    match card_kind {
        DeckSearchKind::Pokemon => pokemon_search_outcomes(acting_player, state, false),
        DeckSearchKind::Tool => tool_search_outcomes(acting_player, state),
    }
}

/// Data Scan / CHECK: "look at the top card of <a> deck".
///
/// Deliberately empty. Looking at a card reveals information to a human player, and deckgym's
/// players already forecast over the full deck contents, so there is nothing to model: the ability
/// must not draw, reorder or shuffle anything. The only observable consequence is the
/// `ability_used` flag that `wrap_with_common_logic` sets for every `UseAbility`, which is what
/// enforces the printed "Once during your turn".
fn look_at_top_card_of_deck() -> Outcomes {
    Outcomes::single_fn(|_rng, _state, _action| {})
}

fn reveal_random_opponent_hand_card(state: &State, acting_player: usize) -> Outcomes {
    let opponent = 1 - acting_player;
    let candidates = state.hands[opponent].clone();
    if candidates.is_empty() {
        return Outcomes::single_fn(|_, _, _| {});
    }
    let probability = 1.0 / candidates.len() as f64;
    let mutations: Vec<Mutation> = candidates
        .into_iter()
        .map(|card| {
            Box::new(move |_: &mut StdRng, state: &mut State, action: &Action| {
                state
                    .private_reveal_events
                    .push(crate::state::PrivateRevealEvent {
                        viewer: action.actor,
                        zone_owner: 1 - action.actor,
                        cause: "Spy Ops".into(),
                        kind: crate::state::PrivateRevealKind::RandomHandCard,
                        cards: vec![card.clone()],
                    });
            }) as Mutation
        })
        .collect();
    Outcomes::from_parts(vec![probability; mutations.len()], mutations)
}

fn heal_all_your_pokemon(amount: u32, energy_type: Option<EnergyType>) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let eligible: Vec<usize> = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(_, pokemon)| {
                energy_type.is_none_or(|required| state.pokemon_is_type(pokemon, required))
            })
            .map(|(in_play_idx, _)| in_play_idx)
            .collect();
        for in_play_idx in eligible {
            state.heal_pokemon(action.actor, in_play_idx, amount);
        }
    })
}

fn heal_one_your_pokemon(amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let choices = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(_, pokemon)| pokemon.is_damaged())
            .map(|(in_play_idx, _)| SimpleAction::Heal {
                in_play_idx,
                amount,
                cure_status: false,
            })
            .collect::<Vec<_>>();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn heal_one_your_pokemon_ex_and_discard_random_energy(amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let choices = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(_, pokemon)| pokemon.card.is_ex())
            .filter(|(_, pokemon)| pokemon.is_damaged())
            .filter(|(_, pokemon)| !pokemon.attached_energy.is_empty())
            .map(
                |(in_play_idx, pokemon)| SimpleAction::HealAndDiscardEnergy {
                    in_play_idx,
                    heal_amount: amount,
                    // Simplification: use last attached energy instead of true random to avoid
                    // adding extra hidden-random branches to the move tree.
                    discard_energies: vec![*pokemon
                        .attached_energy
                        .last()
                        .expect("attached energy is not empty by filter")],
                },
            )
            .collect::<Vec<_>>();
        state.move_generation_stack.push((action.actor, choices));
    })
}

fn damage_one_opponent(amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let SimpleAction::UseAbility {
            in_play_idx: attacking_idx,
        } = action.action
        else {
            panic!("Ability should be triggered by UseAbility action");
        };

        let opponent = (action.actor + 1) % 2;
        let possible_moves = state
            .enumerate_in_play_pokemon(opponent)
            .map(|(in_play_idx, _)| SimpleAction::ApplyDamage {
                attacking_ref: (action.actor, attacking_idx),
                targets: vec![(amount, opponent, in_play_idx)],
                is_from_active_attack: false,
            })
            .collect::<Vec<_>>();
        state
            .move_generation_stack
            .push((action.actor, possible_moves));
    })
}

fn switch_active_typed_with_bench_outcome() -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let acting_player = action.actor;
        let choices = state
            .enumerate_bench_pokemon(acting_player)
            .map(|(in_play_idx, _)| SimpleAction::Activate {
                player: acting_player,
                in_play_idx,
            })
            .collect::<Vec<_>>();
        state.move_generation_stack.push((acting_player, choices));
    })
}

fn attach_energy_from_zone_to_your_typed_outcome(energy_type: EnergyType) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let choices = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(_, pokemon)| state.pokemon_is_type(pokemon, energy_type))
            .map(|(in_play_idx, _)| SimpleAction::Attach {
                attachments: vec![(1, energy_type, in_play_idx)],
                is_turn_energy: false,
            })
            .collect::<Vec<_>>();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn attach_energy_from_zone_to_active_typed_outcome(energy_type: EnergyType) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        state.attach_energy_from_zone(action.actor, 0, energy_type, 1, false);
    })
}

fn attach_energy_from_zone_to_self(
    in_play_idx: usize,
    energy_type: EnergyType,
    amount: u32,
) -> Mutation {
    Box::new(move |_, state, action| {
        state.attach_energy_from_zone(action.actor, in_play_idx, energy_type, amount, false);
    })
}

fn attach_energy_from_zone_to_self_and_end_turn(
    in_play_idx: usize,
    energy_type: EnergyType,
) -> Mutation {
    Box::new(move |_, state, action| {
        let attached =
            state.attach_energy_from_zone(action.actor, in_play_idx, energy_type, 1, false);
        if let Some(pokemon) = &state.in_play_pokemon[action.actor][in_play_idx] {
            if attached && !pokemon.is_knocked_out() {
                state
                    .move_generation_stack
                    .push((action.actor, vec![SimpleAction::EndTurn]));
            }
        }
    })
}

fn attach_energy_from_zone_to_self_and_damage(
    in_play_idx: usize,
    energy_type: EnergyType,
    amount: u32,
    self_damage: u32,
) -> Mutation {
    Box::new(move |_, state, action| {
        let attached =
            state.attach_energy_from_zone(action.actor, in_play_idx, energy_type, amount, false);
        if let Some(pokemon) = &state.in_play_pokemon[action.actor][in_play_idx] {
            if attached && !pokemon.is_knocked_out() {
                handle_damage(
                    state,
                    (action.actor, in_play_idx),
                    &[(self_damage, action.actor, in_play_idx)],
                    false,
                    None,
                );
            }
        }
    })
}

fn attach_energy_from_discard_to_self_and_damage(
    state: &mut State,
    action: &Action,
    energy_type: EnergyType,
    self_damage: u32,
) {
    let SimpleAction::UseAbility { in_play_idx } = action.action else {
        panic!("Ability should be triggered by UseAbility action");
    };
    state.attach_energy_from_discard(action.actor, in_play_idx, &[energy_type]);
    handle_damage(
        state,
        (action.actor, in_play_idx),
        &[(self_damage, action.actor, in_play_idx)],
        false,
        None,
    );
}

fn damage_opponent_active_if_arceus_in_play(amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let SimpleAction::UseAbility { in_play_idx } = action.action else {
            panic!("Ability should be triggered by UseAbility action");
        };
        let opponent = (action.actor + 1) % 2;
        handle_damage(
            state,
            (action.actor, in_play_idx),
            &[(amount, opponent, 0)],
            false,
            None,
        );
    })
}

/// Venomoth's Stinging Scales: all the hits land together, so they settle in one Knock Out wave.
fn damage_each_damaged_opponent(in_play_idx: usize, amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        let targets: Vec<(u32, usize, usize)> = state
            .enumerate_in_play_pokemon(opponent)
            .filter(|(_, pokemon)| pokemon.is_damaged())
            .map(|(idx, _)| (amount, opponent, idx))
            .collect();
        handle_damage(state, (action.actor, in_play_idx), &targets, false, None);
    })
}

fn discard_top_card_opponent_deck() -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        if let Some(card) = state.decks[opponent].draw() {
            state.discard_piles[opponent].push(card);
        }
    })
}

fn poison_opponent_active() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_status_condition(opponent, 0, StatusCondition::Poisoned);
    })
}

fn confuse_opponent_active() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_status_condition(opponent, 0, StatusCondition::Confused);
    })
}

fn burn_opponent_active() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_status_condition(opponent, 0, StatusCondition::Burned);
    })
}

/// Ribombee - Honey Gather: a new copy of the rental card (`card_id`, C1 119 Sweet Honey) goes to
/// the hand; deck and discard pile are untouched. It is an ordinary C1 119 for every rule (name,
/// effect, playability), and once played it is discarded like any Item (`discard_card_from_hand`
/// in the Play's common prefix). Move generation doesn't offer the Ability at 10 cards in hand;
/// the push is skipped there too, as a draw is (`State::maybe_draw_card`).
fn put_rental_card_in_hand(card_id: CardId) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        if state.hands[action.actor].len() < 10 {
            state.hands[action.actor].push(get_card_by_enum(card_id));
        }
    })
}

/// Dustox's Variety Powder: one Special Condition is drawn uniformly at random from the options
/// that aren't already affecting the opponent's Active Pokémon. Each candidate gets its own branch
/// so the random draw is visible in the forecast.
fn random_status_condition_to_opponent_active(
    state: &State,
    actor: usize,
    options: &[StatusCondition],
) -> Outcomes {
    let opponent = (actor + 1) % 2;
    let candidates = selectable_status_conditions(state, opponent, options);
    if candidates.is_empty() {
        return Outcomes::single_fn(|_, _, _| {});
    }

    let probability = 1.0 / candidates.len() as f64;
    let probabilities = vec![probability; candidates.len()];
    let mutations = candidates
        .into_iter()
        .map(|condition| -> Mutation {
            Box::new(move |_, state, action| {
                let opponent = (action.actor + 1) % 2;
                state.apply_status_condition(opponent, 0, condition);
            })
        })
        .collect();
    Outcomes::from_parts(probabilities, mutations)
}

/// The subset of `options` that the given player's Active Pokémon isn't already affected by.
pub(crate) fn selectable_status_conditions(
    state: &State,
    player: usize,
    options: &[StatusCondition],
) -> Vec<StatusCondition> {
    let Some(active) = state.maybe_get_active(player) else {
        return vec![];
    };
    let applied = active_special_conditions(active);
    options
        .iter()
        .copied()
        .filter(|condition| !applied.contains(condition))
        .collect()
}

fn remove_random_special_condition_from_active() -> Outcomes {
    Outcomes::single_fn(|rng, state, action| {
        let active = state.get_active_mut(action.actor);
        let conditions = active_special_conditions(active);
        if conditions.is_empty() {
            return;
        }
        let condition = conditions[rng.gen_range(0..conditions.len())];
        active.clear_status_condition(condition);
    })
}

fn active_special_conditions(active: &PlayedCard) -> Vec<StatusCondition> {
    [
        active.is_poisoned().then_some(StatusCondition::Poisoned),
        active.is_paralyzed().then_some(StatusCondition::Paralyzed),
        active.is_asleep().then_some(StatusCondition::Asleep),
        active.is_burned().then_some(StatusCondition::Burned),
        active.is_confused().then_some(StatusCondition::Confused),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// "Flip a coin. If heads, your opponent's Active Pokémon is now <condition>."
///
/// Built with `Outcomes::binary_coin` rather than a single averaged mutation so the coin stays a
/// real 50/50 branch with coin metadata attached, which is what lets the search bots price the
/// gamble instead of seeing an expected value.
fn coin_flip_status_opponent_active(status: StatusCondition) -> Outcomes {
    Outcomes::binary_coin(
        Box::new(move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            state.apply_status_condition(opponent, 0, status);
        }),
        Box::new(|_, _, _| {}),
    )
}

fn coin_flip_paralyze_opponent_active() -> Outcomes {
    Outcomes::binary_coin(
        Box::new(|_, state, action| {
            let opponent = (action.actor + 1) % 2;
            state.apply_status_condition(opponent, 0, StatusCondition::Paralyzed);
        }),
        Box::new(|_, _, _| {}),
    )
}

fn poison_and_burn_opponent_active() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_status_condition(opponent, 0, StatusCondition::Poisoned);
        state.apply_status_condition(opponent, 0, StatusCondition::Burned);
    })
}

/// Build one branch per distinct Energy type, weighted by the number of copies attached. This is
/// equivalent to choosing uniformly from the physical Energy cards while keeping the random
/// result visible to search players and avoiding redundant identical branches.
fn move_random_energy_from_opponent_active_to_self(
    state: &State,
    acting_player: usize,
    to_in_play_idx: usize,
) -> Outcomes {
    let opponent = (acting_player + 1) % 2;
    let energies = &state.get_active(opponent).attached_energy;
    assert!(
        !energies.is_empty(),
        "Thieving Incisors requires an attached Energy"
    );

    let mut counts: std::collections::HashMap<EnergyType, usize> = std::collections::HashMap::new();
    for energy in energies {
        *counts.entry(*energy).or_default() += 1;
    }
    let total = energies.len() as f64;
    let mut entries: Vec<(EnergyType, usize)> = counts.into_iter().collect();
    entries.sort_by_key(|(energy, _)| format!("{energy:?}"));

    let probabilities = entries
        .iter()
        .map(|(_, count)| *count as f64 / total)
        .collect();
    let mutations = entries
        .into_iter()
        .map(|(energy, _)| {
            Box::new(
                move |_rng: &mut StdRng, state: &mut State, action: &Action| {
                    let opponent = (action.actor + 1) % 2;
                    let Some(position) = state
                        .get_active(opponent)
                        .attached_energy
                        .iter()
                        .position(|candidate| *candidate == energy)
                    else {
                        return;
                    };
                    let moved = state
                        .get_active_mut(opponent)
                        .attached_energy
                        .remove(position);
                    if let Some(target) =
                        state.in_play_pokemon[action.actor][to_in_play_idx].as_mut()
                    {
                        target.attached_energy.push(moved);
                        state.apply_soothing_wind_to_pokemon(action.actor, to_in_play_idx);
                    }
                },
            ) as Mutation
        })
        .collect();
    Outcomes::from_parts(probabilities, mutations)
}

fn heal_active_your_pokemon(amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        state.heal_pokemon(action.actor, 0, amount);
    })
}

fn move_fixed_damage_from_active_to_this_benched(self_idx: usize, amount: u32) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        // Accept Pain *moves* damage counters rather than healing, so it bypasses Heal Block.
        state.get_active_mut(action.actor).heal_raw(amount);
        let targets = vec![(amount, action.actor, self_idx)];
        handle_damage(state, (action.actor, 0), &targets, false, None);
    })
}

fn legendary_drive(bench_idx: usize) -> Outcomes {
    Outcomes::single(Box::new(move |_, state, action| {
        let player = action.actor;
        debug!(
            "Legendary Drive: switching bench index {bench_idx} to active and moving all energy"
        );
        apply_activate(player, state, bench_idx);
        let mut gathered: Vec<EnergyType> = Vec::new();
        for i in 1..state.in_play_pokemon[player].len() {
            if let Some(pokemon) = state.in_play_pokemon[player][i].as_mut() {
                gathered.append(&mut pokemon.attached_energy);
            }
        }
        if let Some(active) = state.in_play_pokemon[player][0].as_mut() {
            let moved_any = !gathered.is_empty();
            active.attached_energy.extend(gathered);
            if moved_any {
                state.apply_soothing_wind_to_pokemon(player, 0);
            }
        }
    }))
}

fn switch_out_opponent_active_to_bench() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        let mut choices = Vec::new();
        for (in_play_idx, _) in state.enumerate_bench_pokemon(opponent) {
            choices.push(SimpleAction::Activate {
                player: opponent,
                in_play_idx,
            });
        }
        if choices.is_empty() {
            return;
        }
        state.move_generation_stack.push((opponent, choices));
    })
}

fn rising_road(index: usize) -> Mutation {
    Box::new(move |_, state, action| {
        // Once during your turn, if this Pokémon is on your Bench, you may switch it with your Active Pokémon.
        debug!("Solgaleo's ability: Switching with active Pokemon");
        let choices = vec![SimpleAction::Activate {
            player: action.actor,
            in_play_idx: index,
        }];
        state.move_generation_stack.push((action.actor, choices));
    })
}

fn victreebel_ability(_: &mut StdRng, state: &mut State, action: &Action) {
    // Switch in 1 of your opponent's Benched Basic Pokémon to the Active Spot.
    debug!("Victreebel's ability: Switching opponent's benched basic Pokemon to active");
    push_opponent_bench_activate_choices(state, action.actor, |pokemon| pokemon.card.is_basic());
}

fn celesteela_ultra_thrusters(_: &mut StdRng, state: &mut State, action: &Action) {
    // Once during your turn, you may switch your Active Ultra Beast with 1 of your Benched Ultra Beasts.
    debug!("Celesteela's Ultra Thrusters: Switching to a benched Ultra Beast");
    let acting_player = action.actor;
    let choices = state
        .enumerate_bench_pokemon(acting_player)
        .filter(|(_, pokemon)| is_ultra_beast(&pokemon.get_name()))
        .map(|(in_play_idx, _)| SimpleAction::Activate {
            player: acting_player,
            in_play_idx,
        })
        .collect::<Vec<_>>();
    if choices.is_empty() {
        return;
    }
    state.move_generation_stack.push((acting_player, choices));
}

fn dusknoir_shadow_void(dusknoir_idx: usize) -> Mutation {
    Box::new(move |_, state, action| {
        let choices: Vec<SimpleAction> = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(i, p)| p.is_damaged() && *i != dusknoir_idx)
            .map(|(i, _)| SimpleAction::MoveAllDamage {
                from: i,
                to: dusknoir_idx,
            })
            .collect();

        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn dismantling_keys(klefki_idx: usize) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state
            .maybe_get_active(opponent)
            .is_none_or(|active| !active.has_tool_attached())
        {
            return;
        }

        state.discard_all_tools(opponent, 0);
        handle_knockouts(state, (action.actor, klefki_idx), false);

        if state.in_play_pokemon[action.actor][klefki_idx].is_some() {
            state.discard_from_play(action.actor, klefki_idx);
        }
    })
}

fn umbreon_dark_chase(_: &mut StdRng, state: &mut State, action: &Action) {
    // Once during your turn, if this Pokémon is in the Active Spot, you may switch in 1 of your opponent's Benched Pokémon that has damage on it to the Active Spot.
    debug!("Umbreon ex's Dark Chase: Switching in opponent's damaged benched Pokemon");
    push_opponent_bench_activate_choices(state, action.actor, |pokemon| pokemon.is_damaged());
}

/// Rillaboom's Captivating Rhythm: "flip a coin. If heads, switch in 1 of your opponent's Benched
/// Pokémon to the Active Spot."
///
/// `Outcomes::binary_coin` keeps the flip as two explicit branches carrying coin metadata, so the
/// search bots price the 50% chance rather than averaging it away.
fn coin_flip_switch_in_opponent_bench_to_active() -> Outcomes {
    Outcomes::binary_coin(
        Box::new(|_, state, action| {
            debug!("Captivating Rhythm: heads, switching in an opponent's benched Pokemon");
            push_opponent_bench_activate_choices(state, action.actor, |_| true);
        }),
        Box::new(|_, _, _| {}),
    )
}

/// Offers "switch in 1 of your opponent's Benched Pokémon to the Active Spot" as a choice.
///
/// The *acting* player chooses, so the choices are pushed for `actor` even though the `Activate`
/// actions target the opponent's board — this is what separates these abilities from
/// `SwitchOutOpponentActiveToBench`, where the opponent picks. Pushes nothing when no Benched
/// Pokémon passes `is_eligible`, so an ability that slips past move generation degrades to a no-op
/// instead of stalling on an empty choice list.
fn push_opponent_bench_activate_choices(
    state: &mut State,
    actor: usize,
    is_eligible: impl Fn(&PlayedCard) -> bool,
) {
    let opponent = (actor + 1) % 2;
    let possible_moves = state
        .enumerate_bench_pokemon(opponent)
        .filter(|(_, pokemon)| is_eligible(pokemon))
        .map(|(in_play_idx, _)| SimpleAction::Activate {
            player: opponent,
            in_play_idx,
        })
        .collect::<Vec<_>>();
    if possible_moves.is_empty() {
        return;
    }
    state.move_generation_stack.push((actor, possible_moves));
}

fn discard_from_hand_to_draw_card() -> Outcomes {
    Outcomes::single_fn(|_rng, state, action| {
        // Queue draw first (LIFO: will execute after the discard choice resolves)
        state.queue_draw_action(action.actor, 1);
        // Push discard choices (executed first since pushed last onto LIFO stack)
        let hand_cards: Vec<Card> = state.hands[action.actor].to_vec();
        let mut seen = std::collections::HashSet::new();
        let choices: Vec<SimpleAction> = hand_cards
            .into_iter()
            .filter(|card| seen.insert(card.clone()))
            .map(|card| SimpleAction::DiscardOwnCards { cards: vec![card] })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn draw_cards(amount: u8) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        state.queue_draw_action(action.actor, amount);
    })
}

/// Vaporeon's Wash Out: "As often as you like during your turn, you may move a [W] Energy from 1 of
/// your Benched [W] Pokémon to your Active [W] Pokémon."
///
/// ⚠ **The bounded path is the default.** Offering "move exactly one [W]" with no `ability_used`
/// gate is faithful to the text and is exactly what made this card a 5–13× cost outlier (§43-D) —
/// the ability re-enters the action list after every use, multiplying branching at every node.
/// [`bounded_energy_move_candidates`] instead offers complete, purposeful transfers as single
/// decisions. Set `DECKGYM_UNBOUNDED_ENERGY_MOVES=1` for the literal behaviour; see
/// `actions::energy_moves` for the full argument.
fn vaporeon_wash_out(_: &mut StdRng, state: &mut State, action: &Action) {
    debug!("Vaporeon's Wash Out: Moving Water Energy from benched Water Pokemon to active");
    let acting_player = action.actor;

    let possible_moves = if *UNBOUNDED_ENERGY_MOVES {
        state
            .enumerate_bench_pokemon(acting_player)
            .filter(|(_, pokemon)| {
                state.pokemon_is_type(pokemon, EnergyType::Water)
                    && pokemon.attached_energy.contains(&EnergyType::Water)
            })
            .map(|(in_play_idx, _)| SimpleAction::MoveEnergy {
                from_in_play_idx: in_play_idx,
                to_in_play_idx: 0, // Active spot
                energy_type: EnergyType::Water,
                amount: 1,
            })
            .collect::<Vec<_>>()
    } else {
        bounded_energy_move_candidates(
            state,
            acting_player,
            EnergyMoveScope::TypedBenchToActive(EnergyType::Water),
        )
    };

    if possible_moves.is_empty() {
        return; // No benched Water Pokémon with Water Energy
    }
    debug!("Wash Out: offering {} candidate(s)", possible_moves.len());
    state
        .move_generation_stack
        .push((acting_player, possible_moves));
}

/// Tyranitar's Energy Plunder: move all `energy_type` Energy from *every* one of the actor's
/// Pokémon onto the ability holder at `self_idx`.
///
/// There is nothing to choose, so this resolves in a single deterministic mutation rather than
/// pushing options onto the move-generation stack. The holder is skipped as a source — the card
/// says "each of your Pokémon", and moving Energy from the holder to itself is a no-op. The
/// holder's slot is checked up front so Energy is never drained into a Pokémon that has left play.
fn move_all_typed_energy_from_your_pokemon_to_self(
    self_idx: usize,
    energy_type: EnergyType,
) -> Outcomes {
    Outcomes::single_fn(move |_rng, state, action| {
        let player = action.actor;
        if state.in_play_pokemon[player][self_idx].is_none() {
            return;
        }

        let mut gathered = 0usize;
        for idx in 0..state.in_play_pokemon[player].len() {
            if idx == self_idx {
                continue;
            }
            let Some(pokemon) = state.in_play_pokemon[player][idx].as_mut() else {
                continue;
            };
            gathered += pokemon
                .attached_energy
                .iter()
                .filter(|energy| **energy == energy_type)
                .count();
            pokemon
                .attached_energy
                .retain(|energy| *energy != energy_type);
        }

        if gathered == 0 {
            return;
        }
        debug!("Energy Plunder: moving {gathered} {energy_type:?} Energy to slot {self_idx}");
        if let Some(target) = state.in_play_pokemon[player][self_idx].as_mut() {
            target.attached_energy.extend(vec![energy_type; gathered]);
            state.apply_soothing_wind_to_pokemon(player, self_idx);
        }
    })
}

/// Lunala ex's Psychic Connect: move all `energy_type` Energy from 1 chosen Benched `energy_type`
/// Pokémon to the Active Pokémon (any type). The player picks which benched Pokémon to drain.
fn move_all_typed_energy_from_bench_to_active(
    state: &mut State,
    action: &Action,
    energy_type: EnergyType,
) {
    let acting_player = action.actor;
    let possible_moves = state
        .enumerate_bench_pokemon(acting_player)
        .filter_map(|(in_play_idx, pokemon)| {
            if !state.pokemon_is_type(pokemon, energy_type) {
                return None;
            }
            let amount = pokemon
                .attached_energy
                .iter()
                .filter(|&&energy| energy == energy_type)
                .count() as u32;
            (amount > 0).then_some(SimpleAction::MoveEnergy {
                from_in_play_idx: in_play_idx,
                to_in_play_idx: 0, // Active spot
                energy_type,
                amount,
            })
        })
        .collect::<Vec<_>>();
    if possible_moves.is_empty() {
        return; // No benched Pokémon of this type with matching Energy
    }
    state
        .move_generation_stack
        .push((acting_player, possible_moves));
}

#[cfg(test)]
mod private_reveal_tests {
    use rand::{rngs::StdRng, SeedableRng};

    use super::*;
    use crate::{card_ids::CardId, database::get_card_by_enum};

    #[test]
    fn spy_ops_forecasts_one_equal_branch_per_physical_hand_card() {
        let potion = get_card_by_enum(CardId::PA001Potion);
        let ball = get_card_by_enum(CardId::PA005PokeBall);
        let mut state = State::default();
        state.hands[1] = vec![potion.clone(), potion.clone(), ball.clone()];
        let action = Action {
            actor: 0,
            action: SimpleAction::UseAbility { in_play_idx: 0 },
            is_stack: false,
        };
        let (probabilities, mutations) =
            reveal_random_opponent_hand_card(&state, 0).into_branches();
        assert_eq!(probabilities, vec![1.0 / 3.0; 3]);

        let mut potion_branches = 0;
        let mut ball_branches = 0;
        for (index, mutation) in mutations.into_iter().enumerate() {
            let mut branch = state.clone();
            mutation(
                &mut StdRng::seed_from_u64(index as u64),
                &mut branch,
                &action,
            );
            let event = branch.private_reveal_events.iter().next().unwrap();
            assert_eq!(event.viewer, 0);
            assert_eq!(event.zone_owner, 1);
            if event.cards == vec![potion.clone()] {
                potion_branches += 1;
            }
            if event.cards == vec![ball.clone()] {
                ball_branches += 1;
            }
        }
        assert_eq!(potion_branches, 2);
        assert_eq!(ball_branches, 1);
    }
}
