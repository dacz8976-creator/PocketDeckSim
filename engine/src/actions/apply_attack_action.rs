use std::collections::{BTreeMap, HashSet};

use log::trace;
use rand::{rngs::StdRng, Rng};

use crate::{
    actions::{
        abilities::AbilityMechanic,
        apply_evolve,
        attack_helpers::{
            collect_in_play_indices_by_type, energy_any_way_choices, generate_distributions,
            wings_of_the_moone_choices,
        },
        attacks::{BenchDamageFilter, BenchSide, CopyAttackSource, HandCardKind, Mechanic},
        energy_discard_choices::attack_discard_choices,
        effect_ability_mechanic_map::{get_in_play_ability_mechanic, has_any_in_play_ability},
        effect_mechanic_map::EFFECT_MECHANIC_MAP,
        Action,
    },
    combinatorics::generate_combinations,
    effects::{CardEffect, TurnEffect},
    hooks::{
        attack_effect_ignores_opponent_active_effects, can_evolve_into, contains_energy,
        get_attack_cost, get_extra_random_spread_hits, get_stage, modify_damage,
        DamageModifierContext,
    },
    models::{Attack, Card, EnergyType, PlayedCard, StatusCondition, TrainerType, BASIC_STAGE},
    tools::is_tool_card,
    State,
};

use super::{
    attack_outcome::{AttackOutcome, AttackOutcomes, DamageTarget},
    mutations::{
        active_damage_doutcome, active_damage_effect_doutcome, active_damage_effect_outcome,
        active_damage_outcome, build_multi_status_effect, build_status_effect,
        damage_effect_doutcome,
    },
    outcomes::{CoinSeq, Outcomes},
    shared_mutations::{
        discard_search_outcomes_with_filter, pokemon_search_outcomes,
        pokemon_search_outcomes_by_type, search_and_bench_basic, search_and_bench_by_name,
        search_and_bench_by_names, search_to_hand_by_evolves_from, supporter_search_outcomes,
    },
    SimpleAction,
};

// This is a reducer of all actions relating to attacks.
//
// `is_sub_attack` is true when this attack is being resolved as a sub-action off the
// move-generation stack (e.g. the attack chosen by Mew ex's Genome Hacking). Such attacks must
// not re-roll confusion/block coin flips, since those were already resolved when the originating
// attack was used. Primary attacks (the active's own attacks, or attacks granted by Celebi's
// Time Recall) go through the common modifiers.
pub(crate) fn forecast_attack(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    is_sub_attack: bool,
) -> Outcomes {
    trace!("Forecasting attack: {attack:?} (is_sub_attack={is_sub_attack})");

    let base_outcomes = forecast_attack_effect(acting_player, state, attack);

    finish_attack_from_effect_outcomes(acting_player, state, attack, is_sub_attack, base_outcomes)
}

/// Forecast only the attack card's printed effect. Victory Star pauses this coin batch before
/// attacker gates or defender-owned coin modifiers are applied.
pub(crate) fn forecast_attack_effect(
    acting_player: usize,
    state: &State,
    attack: &Attack,
) -> AttackOutcomes {
    forecast_attack_inner(acting_player, state, attack)
}

/// Apply the remaining attack modifiers to an already-selected attack-effect result.
pub(crate) fn finish_attack_from_effect_outcomes(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    is_sub_attack: bool,
    base_outcomes: AttackOutcomes,
) -> Outcomes {
    if is_sub_attack {
        apply_copied_attack_modifiers(acting_player, state, attack, base_outcomes).into_outcomes()
    } else {
        apply_attack_common_modifiers(acting_player, state, attack, base_outcomes).into_outcomes()
    }
}

fn has_block_coin(active: &PlayedCard) -> bool {
    active
        .get_active_effects()
        .iter()
        .any(|effect| matches!(effect, CardEffect::CoinFlipToBlockAttack))
}

/// Victory Star with the attacker-side gate coins, Confusion and a block coin (Smokescreen and the
/// like): the gate coins are flipped first and never offered for a reroll. On a tails the attack
/// does nothing; when all of them are heads the attack's own coins are flipped and Victory Star is
/// offered on them, with no second gate coin. Confusion's order is seen in Pocket (rules/04 §9,
/// Sept 29); the block coin's is its text ("if the Defending Pokémon tries to use an attack, your
/// opponent flips a coin. If tails, that attack doesn't happen."), and Victory Star's own text
/// covers only "coins for an attack of 1 of your [R] Pokémon", not a coin flipped for the effect of
/// the opponent's attack (TEXT_AUDIT.md A1). A pending Will goes to the block coin when there is one
/// (`will_goes_to_the_block_coin`); otherwise it waits for the attack's own coins (its text names
/// coins flipped "for the effect of an attack"; Recording_QA 210403, T14), and the staging forces
/// their first coin and uses Will only under the gate coins' heads.
pub(crate) fn victory_star_waits_for_gate_heads(
    acting_player: usize,
    state: &State,
    is_sub_attack: bool,
) -> bool {
    if is_sub_attack {
        return false;
    }
    let active = state.get_active(acting_player);
    active.is_confused() || has_block_coin(active)
}

/// Will (A4 156) with a block coin: the attacking player flips that coin "for the effect of an
/// attack" (the opponent's), so it is the next coin Will covers, and it comes up heads
/// (TEXT_AUDIT.md A2). The attack's own coins are then fair.
pub(crate) fn will_goes_to_the_block_coin(
    acting_player: usize,
    state: &State,
    is_sub_attack: bool,
) -> bool {
    !is_sub_attack
        && has_block_coin(state.get_active(acting_player))
        && state.has_pending_will_first_heads()
        // G4 (Will) of rules switch 2's revert switches: off, the block coin is flipped fairly, as before.
        && crate::actions::will_on_gate_coins_on()
}

/// Whether Victory Star stages the gate coins first (`victory_star_waits_for_gate_heads`), under rules switch 2's
/// revert switches: with G5 (the block coin) off, a block coin keeps the legacy resolution, and with G4 (Will) off, so
/// does a pending Will. With both off this is the official engine's `victory_star_waits_for_confusion_heads`: a
/// Confused attacker's own attack, with no block coin and no pending Will.
pub(crate) fn victory_star_stages_gate_coins(
    acting_player: usize,
    state: &State,
    is_sub_attack: bool,
) -> bool {
    victory_star_waits_for_gate_heads(acting_player, state, is_sub_attack)
        && !(has_block_coin(state.get_active(acting_player))
            && !crate::actions::victory_star_after_block_coin_on())
        && !(state.has_pending_will_first_heads() && !crate::actions::will_on_gate_coins_on())
}

/// The chance that every gate coin of `victory_star_waits_for_gate_heads` comes up heads: 1/2 for
/// Confusion, 1/2 for a block coin unless Will makes it heads.
pub(crate) fn gate_heads_probability(acting_player: usize, state: &State) -> f64 {
    let active = state.get_active(acting_player);
    let confusion = if active.is_confused() { 0.5 } else { 1.0 };
    let block = if has_block_coin(active) && !state.has_pending_will_first_heads() {
        0.5
    } else {
        1.0
    };
    confusion * block
}

/// A gate coin's tails before a Victory Star pause: the attack does nothing. This is
/// `prepend_nullifying_coin_gate`'s tails branch, through the same defender modifiers.
pub(crate) fn gate_tails_outcomes(
    acting_player: usize,
    state: &State,
    attack: &Attack,
) -> Outcomes {
    apply_defender_attack_modifiers(
        acting_player,
        state,
        attack,
        AttackOutcomes::single(AttackOutcome::noop()),
    )
    .into_outcomes()
}

/// Finish an attack after its gate coins' heads and the Victory Star choice: only the defender's
/// modifiers remain (no second Confusion or block coin).
pub(crate) fn finish_attack_after_gate_heads(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    base_outcomes: AttackOutcomes,
) -> Outcomes {
    apply_defender_attack_modifiers(acting_player, state, attack, base_outcomes).into_outcomes()
}

fn apply_attack_common_modifiers(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    base_outcomes: AttackOutcomes,
) -> AttackOutcomes {
    let active = state.get_active(acting_player);
    let has_block_effect = has_block_coin(active);

    let mut outcomes = base_outcomes;

    // Will waits for the attack's own coins, which a Confused attacker flips only after its Confusion
    // heads (the Confusion coin is not "for the effect of an attack"). The forcing has to go on before
    // the Confusion gate drops their coin paths; `finish_forecast` then finds none and leaves it.
    // With a block coin as well, Will goes to the block coin instead (below).
    // G4 (Will) of rules switch 2's revert switches: off, no Will step here, as before.
    if active.is_confused()
        && !has_block_effect
        && state.has_pending_will_first_heads()
        && crate::actions::will_on_gate_coins_on()
    {
        outcomes = match outcomes.force_first_heads_using_will() {
            Ok(forced) => forced,
            Err(original) => original,
        };
    }

    // Handle confusion: 50% chance the attack fails (coin flip)
    if active.is_confused() {
        outcomes = apply_confusion_coin_flip(outcomes);
    }

    // Handle CoinFlipToBlockAttack: 50% chance attack is blocked, unless Will makes its coin heads
    if has_block_effect {
        outcomes = if will_goes_to_the_block_coin(acting_player, state, false) {
            outcomes.block_coin_heads_by_will()
        } else {
            apply_block_attack_coin_flip(outcomes)
        };
    }

    apply_defender_attack_modifiers(acting_player, state, attack, outcomes)
}

fn apply_copied_attack_modifiers(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    base_outcomes: AttackOutcomes,
) -> AttackOutcomes {
    apply_defender_attack_modifiers(acting_player, state, attack, base_outcomes)
}

/// Resolve damage selected from an already-started attack without re-running attacker gates.
/// Used by target-choice attacks so all selected targets stay in one atomic attack outcome.
pub(crate) fn finish_queued_attack_damage(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    targets: Vec<DamageTarget>,
) -> Outcomes {
    apply_defender_attack_modifiers(
        acting_player,
        state,
        attack,
        AttackOutcomes::single(AttackOutcome::damage(targets)),
    )
    .into_outcomes()
}

fn apply_defender_attack_modifiers(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    base_outcomes: AttackOutcomes,
) -> AttackOutcomes {
    let outcomes =
        apply_defender_damage_prevention_if_needed(acting_player, state, attack, base_outcomes);
    let outcomes = apply_defender_guts_if_needed(acting_player, state, attack, outcomes);
    // Point denial and Perish Body resolve after Guts: a Pokémon that survives on a Guts heads is
    // not knocked out at all, so it never reaches either coin.
    let outcomes = apply_defender_point_denial_if_needed(acting_player, state, attack, outcomes);
    apply_defender_perish_body_if_needed(acting_player, state, attack, outcomes)
}

fn apply_defender_damage_prevention_if_needed(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    outcomes: AttackOutcomes,
) -> AttackOutcomes {
    // Attacks like Sawk's Brick Break ignore any effect on the opponent's Active Pokémon, so the
    // Active never gets a Carefree-Steps prevention flip (it only ever damages the Active).
    let ignores_active_effects =
        attack_effect_ignores_opponent_active_effects(attack.effect.as_deref());

    // Collect every in-play Pokémon (Active and Benched) presenting the
    // CoinFlipToPreventIncomingDamage effect (e.g. Meowth's Carefree Steps) or the
    // CoinFlipToReduceIncomingDamage effect (e.g. Hisuian Goodra's Securely Sheltered), paired
    // with the heads-flip damage reduction (u32::MAX = full prevention). It applies independently
    // to each such Pokémon, and the split only adds a coin flip for the ones that actually take
    // damage. "If any damage is done to this Pokémon by attacks" has no "your opponent's", so the
    // attacker's own Pokémon hit by its own attack (Earthquake, Shaking Stomp) flip too
    // (TEXT_AUDIT.md A4).
    let opponent = (acting_player + 1) % 2;
    let reductions: Vec<(bool, usize, u32)> = state
        .enumerate_in_play_pokemon(opponent)
        .filter(|(idx, _)| !(ignores_active_effects && *idx == 0))
        .filter_map(|(idx, pokemon)| {
            coin_damage_prevention(state, pokemon).map(|reduction| (true, idx, reduction))
        })
        // G3 (the own side) of rules switch 2's revert switches: off, the opponent's Pokémon only, as before.
        .chain(state.enumerate_in_play_pokemon(acting_player).filter(|_| crate::actions::own_side_coin_on()).filter_map(|(idx, pokemon)| {
            coin_damage_prevention(state, pokemon).map(|reduction| (false, idx, reduction))
        }))
        .collect();

    if reductions.is_empty() {
        return outcomes;
    }
    outcomes.split_with_damage_prevention(&reductions)
}

/// The heads cut of `pokemon`'s coin-flip damage Ability, if it has one: `u32::MAX` for full
/// prevention (Carefree Steps, Celestial Blessing), else the amount (Guarded Grill, Securely
/// Sheltered).
pub(crate) fn coin_damage_prevention(state: &State, pokemon: &PlayedCard) -> Option<u32> {
    pokemon
        .get_effective_card_effects(state)
        .iter()
        .find_map(|e| match e {
            CardEffect::CoinFlipToPreventIncomingDamage => Some(u32::MAX),
            CardEffect::CoinFlipToReduceIncomingDamage { amount } => Some(*amount),
            _ => None,
        })
}

/// The queued choice for an attack's `damage` to the opponent's Pokémon at `target_idx`, chosen
/// after the attack (a snipe, or the Pokémon about to be switched in). `ApplyDamage` never flips
/// the defender's coin Abilities, so a target that has one (`coin_target`) is queued as
/// `ApplyQueuedAttackDamage`, which runs the defender's attack modifiers as the attack's own
/// damage does (rules/09, "Open engine bugs", repaired Sept 30). Every other target is queued
/// exactly as before.
fn queued_attack_damage_choice(
    actor: usize,
    attack: &Attack,
    damage: u32,
    target_idx: usize,
    coin_target: bool,
) -> SimpleAction {
    queued_attack_damage_targets_choice(actor, attack, &[(damage, target_idx)], coin_target)
}

/// As `queued_attack_damage_choice`, for one choice that hits several of the opponent's Pokémon
/// at once (`targets`: the damage and in-play index of each, in order), such as the Active's hit
/// and a Benched hit queued together.
fn queued_attack_damage_targets_choice(
    actor: usize,
    attack: &Attack,
    targets: &[(u32, usize)],
    coin_target: bool,
) -> SimpleAction {
    if coin_target {
        log::debug!(
            "Queued attack damage at a coin-flip damage Ability: {} to slot {}, through the attack's modifiers",
            attack.title,
            targets.iter().map(|(_, idx)| idx.to_string()).collect::<Vec<_>>().join(" and ")
        );
        SimpleAction::ApplyQueuedAttackDamage {
            attack: attack.clone(),
            targets: targets.iter().map(|&(damage, idx)| (damage, true, idx)).collect(),
        }
    } else {
        SimpleAction::ApplyDamage {
            attacking_ref: (actor, 0),
            targets: targets.iter().map(|&(damage, idx)| (damage, (actor + 1) % 2, idx)).collect(),
            is_from_active_attack: true,
        }
    }
}

/// Whether any of the opponent's Pokémon at `idxs` has a coin-flip damage Ability.
fn any_coin_target(state: &State, opponent: usize, idxs: impl IntoIterator<Item = usize>) -> bool {
    idxs.into_iter().any(|idx| {
        state.in_play_pokemon[opponent][idx]
            .as_ref()
            .is_some_and(|pokemon| coin_damage_prevention(state, pokemon).is_some())
    })
}

/// `coin_gated_choice` at the later round's sites (Tornado Shot, Wellspring Dance, Double Splash and Triple Bombardment,
/// Mischievous Ring): with G2 of rules switch 2's revert switches off, the choice as it is, as before.
fn site_coin_gated_choice(state: &State, attack: &Attack, choice: SimpleAction) -> SimpleAction {
    if crate::actions::queued_site_coin_on() {
        coin_gated_choice(state, attack, choice)
    } else {
        choice
    }
}

/// The later round's gate (Oct 1; the first round's README, "Recorded for a later round"), for a
/// queued choice of `attack` built as `ApplyDamage` from the Active: when every target is one of
/// the opponent's Pokémon and any of them has a coin-flip damage Ability, it is queued through
/// `queued_attack_damage_targets_choice` as the attack's own damage, so those coins flip. Every
/// other choice comes back exactly as it was, including one that also hits the attacker's own
/// Bench (that form stays open, as Dustin ruled for `also_choice_bench_damage`).
fn coin_gated_choice(state: &State, attack: &Attack, choice: SimpleAction) -> SimpleAction {
    let SimpleAction::ApplyDamage {
        attacking_ref: (actor, 0),
        targets,
        is_from_active_attack: true,
    } = &choice
    else {
        return choice;
    };
    let opponent = (actor + 1) % 2;
    if !targets.iter().all(|(_, player, _)| *player == opponent)
        || !any_coin_target(state, opponent, targets.iter().map(|(_, _, idx)| *idx))
    {
        return choice;
    }
    let targets: Vec<(u32, usize)> = targets.iter().map(|&(damage, _, idx)| (damage, idx)).collect();
    queued_attack_damage_targets_choice(*actor, attack, &targets, true)
}

/// The damage a `DiscardOwnBenchedThenDamage` choice queues at the opponent's Active once the
/// discard is done (`apply_action.rs`). When that Pokémon has a coin-flip damage Ability and the
/// attacker's Active has the attack that offered the discard among its printed attacks (Chase
/// Order or Gyarados's Wild Swing), it is queued as that attack's own damage, so the coin flips
/// (rules/09; Dustin, Sept 30: fix Chase Order now; Wild Swing in the later round, Oct 1).
/// Otherwise it is queued exactly as before.
pub(crate) fn discard_then_damage_choice(state: &State, actor: usize, damage: u32) -> SimpleAction {
    chosen_damage_choice(state, actor, damage, |mechanic| {
        matches!(mechanic, Mechanic::OptionalDiscardBenchedBasicForExtraDamage { .. })
            // G2 (the seven sites): off, Wild Swing's damage is queued exactly as before.
            || (crate::actions::queued_site_coin_on() && matches!(mechanic, Mechanic::DiscardOwnBenchedTypeForDamage { .. }))
    })
}

/// Slowking's Litter: the damage a `DiscardOwnCardsForAttackDamage` choice queues at the
/// opponent's Active once the Tools are discarded (`apply_action.rs`), gated as
/// `discard_then_damage_choice` (the later round, Oct 1).
pub(crate) fn discard_tools_then_damage_choice(state: &State, actor: usize, damage: u32) -> SimpleAction {
    chosen_damage_choice(state, actor, damage, |mechanic| {
        // G2 (the seven sites): off, Litter's damage is queued exactly as before.
        crate::actions::queued_site_coin_on() && matches!(mechanic, Mechanic::DiscardToolsFromHandForDamage { .. })
    })
}

fn chosen_damage_choice(
    state: &State,
    actor: usize,
    damage: u32,
    source: impl Fn(&Mechanic) -> bool,
) -> SimpleAction {
    let opponent = (actor + 1) % 2;
    let plain = SimpleAction::ApplyDamage {
        attacking_ref: (actor, 0),
        targets: vec![(damage, opponent, 0)],
        is_from_active_attack: true,
    };
    match printed_attack(state, actor, source) {
        Some(attack) => coin_gated_choice(state, &attack, plain),
        None => plain,
    }
}

/// The attacker's Active's first printed attack whose mechanic `source` accepts, if it has one.
/// A copied attack is not among them, so its queued damage keeps the old path.
fn printed_attack(state: &State, actor: usize, source: impl Fn(&Mechanic) -> bool) -> Option<Attack> {
    let Card::Pokemon(pokemon) = &state.in_play_pokemon[actor][0].as_ref()?.card else {
        return None;
    };
    pokemon
        .attacks
        .iter()
        .find(|attack| {
            attack
                .effect
                .as_deref()
                .and_then(|effect| EFFECT_MECHANIC_MAP.get(effect))
                .is_some_and(&source)
        })
        .cloned()
}

/// Apply the defender's Guts ability (e.g. Ursaluna): each opponent in-play Pokémon with the
/// ability flips a coin when this attack's damage would knock it out; on heads it survives
/// with its remaining HP set to 10.
fn apply_defender_guts_if_needed(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    outcomes: AttackOutcomes,
) -> AttackOutcomes {
    // The opponent's Guts Pokémon, and the attacker's own hit by its own attack (Earthquake and the
    // like): "If this Pokémon would be Knocked Out by damage from an attack" has no "your
    // opponent's" (the card-text follow-up, Oct 2; TEXT_AUDIT.md E1).
    let opponent = (acting_player + 1) % 2;
    let has_guts = |pokemon: &PlayedCard| {
        matches!(
            get_in_play_ability_mechanic(state, pokemon),
            Some(AbilityMechanic::CoinFlipToSurviveKnockOut)
        )
    };
    let guts_slots: Vec<(bool, usize)> = state
        .enumerate_in_play_pokemon(opponent)
        .filter(|(_, pokemon)| has_guts(pokemon))
        .map(|(idx, _)| (true, idx))
        // G7 (Guts) of rules switch 2's revert switches: off, the opponent's Pokémon only, as before.
        .chain(
            state
                .enumerate_in_play_pokemon(acting_player)
                .filter(|_| crate::actions::own_side_guts_on())
                .filter(|(_, pokemon)| has_guts(pokemon))
                .map(|(idx, _)| (false, idx)),
        )
        .collect();

    if guts_slots.is_empty() {
        return outcomes;
    }
    outcomes.split_with_guts_survival(
        state,
        acting_player,
        Some(&attack.title),
        attack.effect.as_deref(),
        &guts_slots,
    )
}

/// Dusknoir's Fade into Darkness / Glimmora's Shattering Crystal: any opponent Pokémon this
/// attack would knock out flips a coin to deny the point.
fn apply_defender_point_denial_if_needed(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    outcomes: AttackOutcomes,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let denial_indices: Vec<usize> = state
        .enumerate_in_play_pokemon(opponent)
        .filter(|(_, pokemon)| {
            matches!(
                get_in_play_ability_mechanic(state, pokemon),
                Some(AbilityMechanic::CoinFlipToDenyKnockoutPoints)
            )
        })
        .map(|(idx, _)| idx)
        .collect();

    if denial_indices.is_empty() {
        return outcomes;
    }
    outcomes.split_with_point_denial(
        state,
        acting_player,
        Some(&attack.title),
        attack.effect.as_deref(),
        &denial_indices,
    )
}

/// Galarian Cursola's Perish Body: if this attack would knock out the opponent's *Active* Pokémon
/// and it has the Ability, it flips a coin to take the Attacking Pokémon down with it.
fn apply_defender_perish_body_if_needed(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    outcomes: AttackOutcomes,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let has_perish_body = state.in_play_pokemon[opponent][0]
        .as_ref()
        .is_some_and(|pokemon| {
            matches!(
                get_in_play_ability_mechanic(state, pokemon),
                Some(AbilityMechanic::CoinFlipToKnockOutAttackerOnKnockout)
            )
        });

    if !has_perish_body {
        return outcomes;
    }
    outcomes.split_with_attacker_knockout(
        state,
        acting_player,
        Some(&attack.title),
        attack.effect.as_deref(),
    )
}

fn forecast_attack_inner(acting_player: usize, state: &State, attack: &Attack) -> AttackOutcomes {
    let Some(effect_text) = &attack.effect else {
        return active_damage_doutcome(attack.fixed_damage);
    };
    let mechanic = EFFECT_MECHANIC_MAP.get(&effect_text[..]);
    let Some(mechanic) = mechanic else {
        panic!(
            "No implementation found for attack effect: {:?} on attack {:?}",
            effect_text, attack
        );
    };
    forecast_effect_attack_by_mechanic(acting_player, state, attack, mechanic)
}

/// Applies confusion coin flip: 50% chance the attack fails (does nothing)
fn apply_confusion_coin_flip(base_outcomes: AttackOutcomes) -> AttackOutcomes {
    base_outcomes.prepend_nullifying_coin_gate()
}

/// Applies CoinFlipToBlockAttack effect: 50% chance the attack is blocked (tails)
fn apply_block_attack_coin_flip(base_outcomes: AttackOutcomes) -> AttackOutcomes {
    base_outcomes.prepend_nullifying_coin_gate()
}

// Handles attacks that have effects.
fn forecast_effect_attack_by_mechanic(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    mechanic: &Mechanic,
) -> AttackOutcomes {
    match mechanic {
        Mechanic::CelebiExPowerfulBloom => celebi_powerful_bloom(state),
        Mechanic::CoinFlipPerSpecificEnergyType {
            energy_type,
            include_fixed_damage,
            damage_per_heads,
        } => coin_flip_per_specific_energy_type(
            state,
            attack.fixed_damage,
            *energy_type,
            *include_fixed_damage,
            *damage_per_heads,
        ),
        Mechanic::SelfHeal { amount } => self_heal_attack(*amount, attack),
        Mechanic::SelfHealIfDefenderHasStatus { condition, amount } => {
            if state
                .get_active(1 - state.current_player)
                .has_status(*condition)
            {
                self_heal_attack(*amount, attack)
            } else {
                active_damage_doutcome(attack.fixed_damage)
            }
        }
        Mechanic::SelfHealAndCardEffect {
            heal_amount,
            opponent,
            effect,
            duration,
        } => self_heal_and_card_effect_attack(
            attack.fixed_damage,
            *heal_amount,
            *opponent,
            effect.clone(),
            *duration,
        ),
        Mechanic::HealOneYourPokemon { amount } => heal_one_your_pokemon_attack(*amount),
        Mechanic::HealOneYourBenchedPokemon { amount } => {
            heal_one_your_benched_pokemon_attack(*amount)
        }
        Mechanic::HealAllYourPokemon { amount } => {
            heal_all_your_pokemon_attack(attack.fixed_damage, *amount)
        }
        Mechanic::CoinFlipSelfHeal { amount } => {
            coin_flip_self_heal_attack(attack.fixed_damage, *amount)
        }
        Mechanic::SelfChargeActive { energies } => {
            self_charge_active_from_energies(attack.fixed_damage, energies.clone())
        }
        Mechanic::CoinFlipSelfChargeActive { energies } => {
            coin_flip_self_charge_active(attack.fixed_damage, energies.clone())
        }
        Mechanic::FlipCoinsSelfChargeActivePerHeads {
            num_coins,
            energy_type,
        } => flip_coins_self_charge_active_per_heads(*num_coins, *energy_type),
        Mechanic::ChargeYourTypeAnyWay { energy_type, count } => {
            charge_energy_any_way_to_type(attack.fixed_damage, *energy_type, *count)
        }
        Mechanic::AttachEnergyFromZoneToTwoBenched { energy_type } => {
            attach_energy_to_two_benched(*energy_type)
        }
        Mechanic::PalkiaExDimensionalStorm => palkia_dimensional_storm(state),
        Mechanic::MegaKangaskhanExDoublePunchingFamily => {
            mega_kangaskhan_ex_double_punching_family(attack)
        }
        Mechanic::MoltresExInfernoDance => moltres_inferno_dance(),
        Mechanic::CoinFlipsAttachEnergyToTypedBench {
            num_coins,
            energy_type,
        } => coin_flips_attach_energy_to_typed_bench(*num_coins, *energy_type),
        Mechanic::MagikarpWaterfallEvolution => waterfall_evolution(state),
        Mechanic::MoveAllEnergyTypeToBench { energy_type } => {
            move_all_energy_type_to_bench(state, attack, *energy_type)
        }
        Mechanic::MoveFixedEnergyTypeToBench {
            energy_type,
            amount,
        } => move_fixed_energy_type_to_bench(state, attack, *energy_type, *amount),
        Mechanic::MoveAllEnergyToBench => move_energies_to_bench(acting_player, state, attack, None),
        Mechanic::MoveRandomEnergyToBench { count } => {
            move_energies_to_bench(acting_player, state, attack, Some(*count))
        }
        Mechanic::ChargeBench {
            energies,
            target_benched_type,
        } => energy_bench_attack(energies.clone(), *target_benched_type, state, attack),
        Mechanic::AttachEnergiesAnyWayToBenchedBasic { energies } => {
            attach_energies_any_way_to_benched_basic(attack.fixed_damage, energies.clone())
        }
        Mechanic::VaporeonHyperWhirlpool => {
            vaporeon_hyper_whirlpool(acting_player, state, attack.fixed_damage)
        }
        Mechanic::SearchToHandByEnergy { energy_type } => AttackOutcomes::from_effect_outcomes(
            pokemon_search_outcomes_by_type(state, false, *energy_type),
        ),
        Mechanic::SearchRandomPokemonToHand => AttackOutcomes::from_effect_outcomes(
            pokemon_search_outcomes(state.current_player, state, false),
        ),
        Mechanic::SearchRandomTrainerTypeFromDiscardToHand { trainer_type } => {
            let trainer_type = trainer_type.clone();
            AttackOutcomes::from_effect_outcomes(discard_search_outcomes_with_filter(
                state.current_player,
                state,
                move |card| matches!(card, Card::Trainer(trainer) if trainer.trainer_card_type.is_printed_as(&trainer_type)),
            ))
        }
        Mechanic::SearchToHandByEvolvesFrom { name } => AttackOutcomes::from_effect_outcomes(
            search_to_hand_by_evolves_from(state, name.clone()),
        ),
        Mechanic::SearchToHandSupporterCard => AttackOutcomes::from_effect_outcomes(
            supporter_search_outcomes(state.current_player, state),
        ),
        Mechanic::SearchToBenchByName { name } => {
            AttackOutcomes::from_effect_outcomes(search_and_bench_by_name(state, name.clone()))
        }
        Mechanic::SearchToBenchBasic => {
            AttackOutcomes::from_effect_outcomes(search_and_bench_basic(state))
        }
        Mechanic::InflictStatusConditions {
            conditions,
            target_opponent,
        } => {
            if *target_opponent {
                damage_multiple_status_attack(conditions.clone(), attack)
            } else {
                damage_and_self_multiple_status_attack(attack.fixed_damage, conditions.clone())
            }
        }
        Mechanic::InflictStatusConditionsOnBothActive { conditions } => {
            damage_and_both_active_multiple_status_attack(attack.fixed_damage, conditions.clone())
        }
        Mechanic::ChanceStatusAttack {
            heads_conditions,
            tails_conditions,
        } => damage_chance_status_attack(
            attack.fixed_damage,
            heads_conditions.clone(),
            tails_conditions.clone(),
        ),
        Mechanic::CoinFlipNoDamageOrDamageAndStatus { conditions } => {
            coin_flip_no_damage_or_damage_and_status_attack(attack.fixed_damage, conditions.clone())
        }
        Mechanic::RandomStatusFromEligible { options } => {
            random_status_from_eligible_attack(state, attack.fixed_damage, options)
        }
        Mechanic::InflictStatusAndCardEffects {
            conditions,
            effects,
            duration,
        } => inflict_status_and_card_effects_attack(
            attack.fixed_damage,
            conditions.clone(),
            effects.clone(),
            *duration,
        ),
        Mechanic::InflictPoisonWithCustomCheckupDamage { checkup_damage } => {
            inflict_poison_with_custom_checkup_damage_attack(attack.fixed_damage, *checkup_damage)
        }
        Mechanic::InflictSleepWithCoins { num_coins } => {
            inflict_sleep_with_coins_attack(attack.fixed_damage, *num_coins)
        }
        Mechanic::DamagePerSpecificEnergy {
            energy_type,
            damage_per_energy,
        } => extra_damage_per_specific_energy(state, 0, *energy_type, *damage_per_energy),
        Mechanic::InflictStatusIfMovedFromBench { conditions } => {
            inflict_status_if_moved_from_bench_attack(state, attack, conditions.clone())
        }
        Mechanic::EachPlayerDraws { amount } => {
            each_player_draws_attack(attack.fixed_damage, *amount)
        }
        Mechanic::LookAtOpponentHandDamagePerTrainer { damage_per_trainer } => {
            look_at_opponent_hand_damage_per_trainer(
                acting_player,
                state,
                attack,
                *damage_per_trainer,
            )
        }
        Mechanic::CoinFlipRandomCardFromDiscardToHand => {
            coin_flip_random_card_from_discard_to_hand(acting_player, state, attack.fixed_damage)
        }
        Mechanic::ChooseStatusToInflict { options } => {
            damage_and_choose_status_attack(attack.fixed_damage, options.clone())
        }
        Mechanic::DamageAllOpponentPokemon { damage } => {
            damage_all_opponent_pokemon(state, *damage)
        }
        Mechanic::DiscardEnergyFromOpponentActive => {
            damage_and_discard_energy(acting_player, state, attack.fixed_damage, 1)
        }
        Mechanic::DiscardTypeEnergyFromOpponentActive { energy_type } => {
            discard_type_energy_from_opponent_active(attack.fixed_damage, *energy_type)
        }
        Mechanic::DiscardRandomEnergyFromBothActive => {
            discard_random_energy_from_both_active(acting_player, state, attack.fixed_damage)
        }
        Mechanic::DiscardOpponentActiveEnergyIfEvolvedThisTurn { count } => {
            discard_opponent_active_energy_if_evolved_this_turn(
                acting_player,
                state,
                attack.fixed_damage,
                *count,
            )
        }
        Mechanic::FlipCoinsDiscardOpponentEnergyPerHeads {
            num_coins,
            nothing_if_no_heads,
        } => flip_coins_discard_opponent_energy_per_heads(
            acting_player,
            state,
            attack.fixed_damage,
            *num_coins,
            *nothing_if_no_heads,
        ),
        Mechanic::CoinFlipDiscardEnergyFromOpponentActive => {
            coin_flip_discard_opponent_active_energy(
                acting_player,
                state,
                attack.fixed_damage,
            )
        }
        Mechanic::DiscardOpponentActiveToolsBeforeDamage => {
            discard_opponent_active_tools_before_damage(attack.fixed_damage)
        }
        Mechanic::ExtraDamageIfEx { extra_damage } => {
            extra_damage_if_opponent_is_ex(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfDefenderType {
            energy_types,
            extra_damage,
        } => extra_damage_if_defender_type(state, attack.fixed_damage, energy_types, *extra_damage),
        Mechanic::ExtraDamageIfDefenderStage {
            evolution,
            extra_damage,
        } => extra_damage_if_defender_stage(state, attack.fixed_damage, *evolution, *extra_damage),
        Mechanic::ExtraDamageIfDefenderNamed { name, extra_damage } => {
            extra_damage_if_defender_named(state, attack.fixed_damage, name, *extra_damage)
        }
        Mechanic::ExtraDamageIfDefenderNameContains {
            substring,
            extra_damage,
        } => extra_damage_if_defender_name_contains(
            state,
            attack.fixed_damage,
            substring,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfOpponentHasSpecialCondition { extra_damage } => unseen_claw_attack(
            state.current_player,
            state,
            *extra_damage,
            attack.fixed_damage,
        ),
        Mechanic::ExtraDamagePerOpponentSpecialCondition {
            damage_per_condition,
        } => extra_damage_per_opponent_special_condition(
            state,
            attack.fixed_damage,
            *damage_per_condition,
        ),
        Mechanic::ExtraDamageIfSupportPlayedThisTurn { extra_damage } => {
            brave_buddies_attack(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::SelfDamage { amount } => self_damage_attack(attack.fixed_damage, *amount),
        Mechanic::CoinFlipExtraDamage { extra_damage } => {
            coinflip_extra_damage_attack(attack.fixed_damage, *extra_damage)
        }
        Mechanic::CoinFlipExtraDamageOrSelfDamage {
            extra_damage,
            self_damage,
        } => extra_or_self_damage_attack(attack.fixed_damage, *extra_damage, *self_damage),
        Mechanic::CoinFlipSelfDamage { self_damage } => {
            coinflip_self_damage_attack(attack.fixed_damage, *self_damage)
        }
        Mechanic::ExtraDamageForEachHeads {
            include_fixed_damage,
            damage_per_head,
            num_coins,
        } => damage_for_each_heads_attack(
            acting_player,
            state,
            *include_fixed_damage,
            *damage_per_head,
            *num_coins,
            attack,
        ),
        Mechanic::DiscardSelfEnergyPerHeadsExtraDamage {
            num_coins,
            energy_type,
            damage_per_discarded_energy,
        } => discard_self_energy_per_heads_extra_damage_attack(
            state,
            attack.fixed_damage,
            *num_coins,
            *energy_type,
            *damage_per_discarded_energy,
        ),
        Mechanic::CoinFlipNoEffect { num_coins } => {
            coinflip_no_effect(attack.fixed_damage, *num_coins)
        }
        Mechanic::CoinFlipTailsCardEffect {
            opponent,
            effect,
            duration,
        } => coin_flip_tails_card_effect_attack(
            attack.fixed_damage,
            *opponent,
            effect.clone(),
            *duration,
        ),
        Mechanic::SelfDiscardEnergy { energies } => {
            self_energy_discard_attack(attack.fixed_damage, energies.clone())
        }
        Mechanic::SelfDiscardEnergyAndInflictStatus {
            energies,
            conditions,
        } => self_discard_energy_and_inflict_status(
            attack.fixed_damage,
            energies.clone(),
            conditions.clone(),
        ),
        Mechanic::SelfDiscardEnergyAndCardEffect {
            energies,
            effect,
            duration,
        } => self_discard_energy_and_card_effect(
            attack.fixed_damage,
            energies.clone(),
            effect.clone(),
            *duration,
        ),
        Mechanic::SelfDiscardChosenEnergyAndCardEffect {
            count,
            effect,
            duration,
        } => self_discard_chosen_energy_and_card_effect(
            acting_player,
            state,
            attack.fixed_damage,
            *count,
            effect.clone(),
            *duration,
        ),
        Mechanic::SelfDiscardEnergyAndChoiceBenchDamage {
            energies,
            bench_damage,
        } => self_discard_energy_and_choice_bench_damage(
            state,
            attack,
            attack.fixed_damage,
            energies.clone(),
            *bench_damage,
        ),
        Mechanic::SelfDiscardChosenEnergyAndBenchDamage {
            count,
            bench_damage,
        } => self_discard_chosen_energy_and_bench_damage(
            acting_player,
            state,
            attack.fixed_damage,
            *count,
            *bench_damage,
        ),
        Mechanic::SelfDiscardEnergyThenDamageAnyOpponentPokemon { energies, damage } => {
            self_discard_energy_then_damage_any_opponent_pokemon(attack, energies.clone(), *damage)
        }
        Mechanic::SelfDiscardEnergyAndDamageTwoOpponentPokemon { energies, damage } => {
            self_discard_energy_and_damage_two_opponent_pokemon(attack, energies.clone(), *damage)
        }
        Mechanic::ExtraDamageIfExtraEnergy {
            required_extra_energy,
            extra_damage,
        } => extra_energy_attack(state, attack, required_extra_energy.clone(), *extra_damage),
        Mechanic::ExtraDamageIfDifferentEnergyTypesAttached {
            minimum_types,
            extra_damage,
            all_in_play,
        } => extra_damage_if_different_energy_types_attack(
            state,
            attack.fixed_damage,
            *minimum_types,
            *extra_damage,
            *all_in_play,
        ),
        Mechanic::ExtraDamageIfTypeEnergyInPlay {
            energy_type,
            minimum_count,
            extra_damage,
        } => extra_damage_if_type_energy_in_play_attack(
            state,
            attack.fixed_damage,
            *energy_type,
            *minimum_count,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfStadiumInPlay { extra_damage } => {
            extra_damage_if_stadium_in_play(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfBothHeads { extra_damage } => {
            both_heads_bonus_damage_attack(attack.fixed_damage, *extra_damage)
        }
        Mechanic::DirectDamage { damage, bench_only } => direct_damage(attack, *damage, *bench_only),
        Mechanic::DirectDamageAndSelfCardEffect {
            damage,
            bench_only,
            effect,
            duration,
        } => direct_damage_and_self_card_effect(attack, *damage, *bench_only, effect.clone(), *duration),
        Mechanic::DamageAndTurnEffect { effect, duration } => {
            damage_and_turn_effect_attack(attack.fixed_damage, effect.clone(), *duration)
        }
        Mechanic::DamageAndCardEffect {
            opponent,
            effect,
            duration,
            coin_flip,
        } => damage_and_card_effect_attack(
            attack.fixed_damage,
            *opponent,
            effect.clone(),
            *duration,
            *coin_flip,
        ),
        Mechanic::CoinFlipNoDamageOrDamageAndCardEffect {
            opponent,
            effect,
            duration,
        } => coin_flip_no_damage_or_damage_and_card_effect_attack(
            attack.fixed_damage,
            *opponent,
            effect.clone(),
            *duration,
        ),
        Mechanic::DrawCard { amount } => draw_and_damage_outcome(attack.fixed_damage, *amount),
        Mechanic::SelfDiscardAllEnergy => damage_and_discard_all_energy(attack.fixed_damage),
        Mechanic::SelfDiscardAllEnergyAndInflictStatus { conditions } => {
            self_discard_all_energy_and_inflict_status(attack.fixed_damage, conditions.clone())
        }
        Mechanic::SelfDiscardAllEnergyKnockOutOpponentActive => {
            self_discard_all_energy_knock_out_opponent_active()
        }
        // The bench requirement is enforced at move generation; the attack itself is
        // damage plus a full self energy discard.
        Mechanic::RequiresBenchedNamesSelfDiscardAllEnergy { .. } => {
            damage_and_discard_all_energy(attack.fixed_damage)
        }
        // The alternative cost only affects move generation; the attack itself is plain damage.
        Mechanic::AlternativeCostIfDamaged { .. } | Mechanic::AlternativeCostIfDeckEmpty { .. } => {
            active_damage_doutcome(attack.fixed_damage)
        }
        Mechanic::SelfDiscardAllTypeEnergy { energy_type } => {
            discard_all_energy_of_type_attack(attack.fixed_damage, *energy_type)
        }
        Mechanic::SelfDiscardAllTypesEnergyDamagePerDiscarded {
            energy_types,
            damage_per_energy,
        } => discard_all_energy_of_types_damage_per_discarded_attack(
            state,
            energy_types.clone(),
            *damage_per_energy,
        ),
        Mechanic::SelfDiscardAllTypeEnergyAndDamageAnyOpponentPokemon {
            energy_type,
            damage,
        } => discard_all_energy_of_type_then_damage_any_opponent_pokemon(attack, *energy_type, *damage),
        Mechanic::SelfDiscardRandomEnergy { count } => {
            damage_and_discard_random_energy(acting_player, state, attack.fixed_damage, *count)
        }
        Mechanic::CoinFlipTailsSelfDiscardRandomEnergy { count } => {
            coin_flip_tails_self_discard_random_energy(
                acting_player,
                state,
                attack.fixed_damage,
                *count,
            )
        }
        Mechanic::AlsoBenchDamage {
            opponent,
            damage,
            must_have_energy,
        } => also_bench_damage(
            state,
            *opponent,
            attack.fixed_damage,
            *damage,
            *must_have_energy,
        ),
        Mechanic::AlsoChoiceBenchDamage { opponent, damage } => {
            also_choice_bench_damage(state, attack, *opponent, *damage, BenchDamageFilter::Any)
        }
        Mechanic::AlsoChoiceBenchDamageFiltered {
            opponent,
            damage,
            filter,
        } => also_choice_bench_damage(state, attack, *opponent, *damage, *filter),
        Mechanic::ExtraDamageIfHurt {
            extra_damage,
            opponent,
            benched,
        } => extra_damage_if_hurt(
            state,
            attack.fixed_damage,
            *extra_damage,
            *opponent,
            *benched,
        ),
        Mechanic::LessDamageIfSelfHurt { reduction } => {
            less_damage_if_self_hurt(state, attack.fixed_damage, *reduction)
        }
        Mechanic::ExtraDamageIfUndamaged { extra_damage } => {
            extra_damage_if_undamaged(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::OptionalDiscardBenchedBasicForExtraDamage {
            energy_type,
            extra_damage,
        } => optional_discard_benched_basic_for_extra_damage(
            state,
            attack,
            attack.fixed_damage,
            *energy_type,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfStage2OnBench { extra_damage } => {
            extra_damage_if_stage2_on_bench(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfPokemonOnBench {
            pokemon_name,
            extra_damage,
        } => extra_damage_if_pokemon_on_bench(
            state,
            attack.fixed_damage,
            pokemon_name,
            *extra_damage,
        ),
        Mechanic::DamageEqualToSelfDamage => damage_equal_to_self_damage(state),
        Mechanic::ExtraDamageEqualToSelfDamage => {
            extra_damage_equal_to_self_damage(state, attack.fixed_damage)
        }
        Mechanic::BenchCountDamage {
            include_fixed_damage,
            damage_per,
            energy_type,
            names,
            bench_side,
        } => bench_count_damage_attack(
            state,
            attack.fixed_damage,
            *include_fixed_damage,
            *damage_per,
            *energy_type,
            names,
            bench_side,
        ),
        Mechanic::EvolutionBenchCountDamage {
            include_fixed_damage,
            damage_per,
        } => evolution_bench_count_damage_attack(
            state,
            attack.fixed_damage,
            *include_fixed_damage,
            *damage_per,
        ),
        Mechanic::ExtraDamagePerEnergy {
            opponent,
            damage_per_energy,
            include_fixed_damage,
        } => extra_damage_per_energy(
            state,
            if *include_fixed_damage {
                attack.fixed_damage
            } else {
                0
            },
            *opponent,
            *damage_per_energy,
        ),
        Mechanic::ExtraDamagePerEnergyType { damage_per_type } => {
            extra_damage_per_energy_type(state, attack.fixed_damage, *damage_per_type)
        }
        Mechanic::ExtraDamagePerRetreatCost { damage_per_energy } => {
            extra_damage_per_retreat_cost(state, attack.fixed_damage, *damage_per_energy)
        }
        Mechanic::DamagePerEnergyAll {
            opponent,
            damage_per_energy,
            include_fixed_damage,
        } => damage_per_energy_all(
            state,
            if *include_fixed_damage {
                attack.fixed_damage
            } else {
                0
            },
            *opponent,
            *damage_per_energy,
        ),

        // §47 — B4 completion, wave 2.
        Mechanic::ExtraDamagePerOpponentPoint { damage_per_point } => {
            extra_damage_per_opponent_point_attack(state, attack.fixed_damage, *damage_per_point)
        }
        Mechanic::ExtraDamagePerOpponentPointDuringOwnLastTurn { damage_per_point } => {
            extra_damage_per_opponent_point_during_own_last_turn_attack(
                state,
                attack.fixed_damage,
                *damage_per_point,
            )
        }
        Mechanic::ExtraDamageIfOwnPointsExactly {
            points,
            extra_damage,
        } => extra_damage_if_own_points_exactly(state, attack.fixed_damage, *points, *extra_damage),
        Mechanic::ExtraDamageIfOpponentHpLessThanSelf { extra_damage } => {
            extra_damage_if_opponent_hp_less_than_self(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfEqualEnergyToDefender { extra_damage } => {
            extra_damage_if_equal_energy_to_defender(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfHandSizeEqualsOpponent { extra_damage } => {
            extra_damage_if_hand_size_equals_opponent(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamagePerCardInOwnHand {
            damage_per_card,
            include_fixed_damage,
        } => extra_damage_per_card_in_own_hand(
            state,
            attack.fixed_damage,
            *damage_per_card,
            *include_fixed_damage,
        ),
        Mechanic::DrawPerNamedPokemonInPlay { name } => {
            draw_per_named_pokemon_in_play(state, attack.fixed_damage, name)
        }
        Mechanic::DamageEqualToSelfRemainingHp => damage_equal_to_self_remaining_hp(state),
        Mechanic::DiscardTopSelfDeckExtraDamageIfTrainerType {
            trainer_type,
            extra_damage,
        } => discard_top_self_deck_extra_damage_if_trainer_type(
            state,
            attack.fixed_damage,
            trainer_type.clone(),
            *extra_damage,
        ),
        Mechanic::SelfDiscardTypedEnergyAndDamageAllOpponent {
            energy_type,
            count,
            damage,
        } => {
            self_discard_typed_energy_and_damage_all_opponent(state, *energy_type, *count, *damage)
        }
        Mechanic::CoinFlipStatusOpponentOrSelf { condition } => {
            coin_flip_status_opponent_or_self(attack.fixed_damage, *condition)
        }
        Mechanic::DamageToAnyOpponentPerTargetEnergy { damage_per_energy } => {
            damage_to_any_opponent_per_target_energy(attack, *damage_per_energy)
        }
        Mechanic::DiscardHandCards { count } => {
            discard_hand_cards_required_attack(state, attack.fixed_damage, *count)
        }
        Mechanic::ExtraDamagePerSpecificEnergy {
            energy_type,
            damage_per_energy,
        } => extra_damage_per_specific_energy(
            state,
            attack.fixed_damage,
            *energy_type,
            *damage_per_energy,
        ),
        Mechanic::ExtraDamagePerSpecificEnergyAllYours {
            energy_type,
            damage_per_energy,
        } => extra_damage_per_specific_energy_all_yours(
            state,
            attack.fixed_damage,
            *energy_type,
            *damage_per_energy,
        ),
        Mechanic::ExtraDamageIfToolAttached {
            extra_damage,
            opponent,
        } => extra_damage_if_tool_attached(state, attack.fixed_damage, *extra_damage, *opponent),
        Mechanic::DamagePerOwnToolAttached { damage_per } => {
            damage_per_own_tool_attached(state, *damage_per)
        }
        Mechanic::DiscardRandomOpponentHandCards {
            kind,
            count,
            coin_flip,
        } => discard_random_opponent_hand_cards_attack(
            attack.fixed_damage,
            *kind,
            *count,
            *coin_flip,
        ),
        Mechanic::RevealOpponentHand => active_damage_doutcome(attack.fixed_damage),
        Mechanic::DiscardTopDeck {
            own_count,
            opponent_count,
        } => discard_top_deck_attack(attack.fixed_damage, *own_count, *opponent_count),
        Mechanic::DiscardTopSelfDeckExtraDamageIfType {
            energy_type,
            extra_damage,
        } => discard_top_self_deck_extra_damage_if_type(
            state,
            attack.fixed_damage,
            *energy_type,
            *extra_damage,
        ),
        Mechanic::DiscardToolsFromHandForDamage {
            max_cards,
            damage_per_card,
        } => discard_tools_from_hand_for_damage(state, *max_cards, *damage_per_card),
        Mechanic::DrawUntilHandMatchesOpponent => {
            draw_until_hand_matches_opponent(state, attack.fixed_damage)
        }
        Mechanic::FlipUntilTailsDiscardOpponentDeck => {
            flip_until_tails_discard_opponent_deck(acting_player, state, attack.fixed_damage)
        }
        Mechanic::RevealTopDeckDamagePerHeavyPokemon {
            reveal_count,
            min_retreat_cost,
            damage_per,
        } => reveal_top_deck_damage_per_heavy_pokemon(
            state,
            *reveal_count,
            *min_retreat_cost,
            *damage_per,
        ),
        Mechanic::RevealTopDeckDamagePerPokemonName {
            reveal_count,
            name_fragment,
            damage_per,
        } => reveal_top_deck_damage_per_pokemon_name(
            acting_player,
            state,
            &attack.title,
            *reveal_count,
            name_fragment,
            *damage_per,
        ),
        Mechanic::ShuffleHandIntoDeckDrawEqualToOpponentHand => {
            shuffle_hand_into_deck_draw_equal_to_opponent_hand(state, attack.fixed_damage)
        }
        Mechanic::ShuffleRandomOpponentHandCardsIntoDeck {
            count,
            shuffle_self_into_deck,
        } => shuffle_random_opponent_hand_cards_into_deck_attack(
            attack.fixed_damage,
            *count,
            *shuffle_self_into_deck,
        ),
        Mechanic::ChooseOpponentHandCardToShuffleIntoDeck => {
            choose_opponent_hand_card_to_shuffle_into_deck(attack.fixed_damage)
        }
        Mechanic::DiscardRandomGlobalEnergy {
            count,
            own_side_only,
        } => discard_random_global_energy_attack(
            acting_player,
            state,
            attack.fixed_damage,
            *count,
            *own_side_only,
        ),
        Mechanic::RandomDamageToOpponentPokemonPerSelfEnergy {
            energy_type,
            damage_per_hit,
        } => {
            random_damage_to_opponent_pokemon_per_self_energy(state, *energy_type, *damage_per_hit)
        }
        Mechanic::RandomSpreadDamage {
            times,
            damage_per_hit,
            include_own_bench,
        } => random_spread_damage(
            state,
            *times + get_extra_random_spread_hits(state, &attack.title),
            *damage_per_hit,
            *include_own_bench,
        ),
        Mechanic::ExtraDamageIfKnockedOutLastTurn {
            extra_damage,
            energy_type,
            conditions,
        } => extra_damage_if_knocked_out_last_turn_attack(
            state,
            attack.fixed_damage,
            *extra_damage,
            *energy_type,
            conditions.clone(),
        ),
        Mechanic::ExtraDamageIfAttackUsedDuringOwnLastTurn {
            attack_name,
            extra_damage,
        } => extra_damage_if_attack_used_during_own_last_turn(
            state,
            attack.fixed_damage,
            attack_name,
            *extra_damage,
        ),
        Mechanic::DamagePerAttackUsedThisGame {
            attack_name,
            damage_per_use,
        } => damage_per_attack_used_this_game(state, attack_name, *damage_per_use),
        Mechanic::ExtraDamagePerOwnKnockoutThisGame { damage_per_ko } => {
            extra_damage_per_own_knockout_this_game(state, attack.fixed_damage, *damage_per_ko)
        }
        Mechanic::ExtraDamageIfMovedFromBench { extra_damage } => {
            extra_damage_if_moved_from_bench_attack(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfEvolvedThisTurn {
            extra_damage,
            evolved_from,
        } => extra_damage_if_evolved_this_turn_attack(
            state,
            attack.fixed_damage,
            *extra_damage,
            *evolved_from,
        ),
        Mechanic::RecoilIfKo { self_damage } => {
            recoil_if_ko_attack(attack.fixed_damage, *self_damage)
        }
        Mechanic::ShuffleOpponentActiveIntoDeck => shuffle_opponent_active_into_deck(),
        Mechanic::KnockBackOpponentActive => knock_back_attack(attack.fixed_damage),
        Mechanic::FlipUntilTailsDamage { damage_per_heads } => {
            flip_until_tails_attack(acting_player, state, attack, 0, *damage_per_heads)
        }
        Mechanic::FlipUntilTailsBonusDamage { damage_per_heads } => flip_until_tails_attack(
            acting_player,
            state,
            attack,
            attack.fixed_damage,
            *damage_per_heads,
        ),
        Mechanic::DirectDamageIfDamaged { damage } => direct_damage_if_damaged(attack, *damage),
        Mechanic::AttachEnergyToBenchedBasic { energy_type } => {
            attach_energy_to_benched_basic(state.current_player, *energy_type)
        }
        Mechanic::AttachRandomBasicEnergyFromZoneToBench => {
            attach_random_basic_energy_from_zone_to_bench(
                acting_player,
                state,
                attack.fixed_damage,
            )
        }
        Mechanic::AttachEnergyFromZoneToPokemonNamed { energy_type, names } => {
            attach_energy_from_zone_to_pokemon_named(
                attack.fixed_damage,
                *energy_type,
                names.clone(),
            )
        }
        Mechanic::ChangeRandomOpponentActiveEnergyType => {
            change_random_opponent_active_energy_type(acting_player, state, attack.fixed_damage)
        }
        Mechanic::ChangeOpponentNextGeneratedEnergyType => {
            change_opponent_next_generated_energy_type(attack.fixed_damage)
        }
        Mechanic::DamageAndDiscardOpponentDeck { discard_count } => {
            damage_and_discard_opponent_deck(attack.fixed_damage, *discard_count)
        }
        Mechanic::MegaAmpharosExLightningLancer => mega_ampharos_lightning_lancer(state),
        Mechanic::OminousClaw => ominous_claw_attack(state.current_player, attack.fixed_damage),
        Mechanic::DarknessClaw => darkness_claw_attack(state.current_player, attack.fixed_damage),
        Mechanic::BlockBasicAttack => block_basic_attack(attack.fixed_damage),
        Mechanic::SwitchSelfWithBench => switch_self_with_bench(state, attack.fixed_damage, false),
        Mechanic::MaySwitchSelfWithBench => {
            switch_self_with_bench(state, attack.fixed_damage, true)
        }
        Mechanic::SelfHealIfStadiumInPlay { amount } => {
            self_heal_if_stadium_in_play(state, attack.fixed_damage, *amount)
        }
        Mechanic::InflictStatusIfStadiumInPlay { status } => {
            inflict_status_if_stadium_in_play(state, attack.fixed_damage, *status)
        }
        Mechanic::ConditionalBenchDamage {
            required_extra_energy,
            bench_damage,
            num_bench_targets,
            opponent,
        } => conditional_bench_damage_attack(
            state,
            attack,
            required_extra_energy.clone(),
            *bench_damage,
            *num_bench_targets,
            *opponent,
        ),
        Mechanic::ExtraDamageForEachHeadsWithStatus {
            include_fixed_damage,
            damage_per_head,
            num_coins,
            status,
            min_heads_for_status,
            status_on_self,
        } => damage_for_each_heads_with_status_attack(
            *include_fixed_damage,
            *damage_per_head,
            *num_coins,
            attack,
            *status,
            *min_heads_for_status,
            *status_on_self,
        ),
        Mechanic::ExtraDamageForEachHeadsToolBoostedCoins {
            damage_per_head,
            num_coins,
            boosted_num_coins,
            tool_name,
        } => {
            let has_named_tool = state
                .get_active(state.current_player)
                .attached_tools
                .iter()
                .any(|tool| tool.get_name() == *tool_name);
            let coins = if has_named_tool {
                *boosted_num_coins
            } else {
                *num_coins
            };
            damage_for_each_heads_attack(
                acting_player,
                state,
                false,
                *damage_per_head,
                coins,
                attack,
            )
        }
        Mechanic::CoinFlipPerPokemonInPlay {
            damage_per_heads,
            name_filter,
        } => coin_flip_per_pokemon_in_play_attack(state, *damage_per_heads, name_filter),
        Mechanic::CoinFlipDamageOrHealOpponent { damage, heal } => {
            coin_flip_damage_or_heal_opponent_attack(*damage, *heal)
        }
        Mechanic::DamageAndMultipleCardEffects {
            opponent,
            effects,
            duration,
        } => damage_and_multiple_card_effects_attack(
            attack.fixed_damage,
            *opponent,
            effects.clone(),
            *duration,
        ),
        Mechanic::DamageReducedBySelfDamage => damage_reduced_by_self_damage_attack(state, attack),
        Mechanic::ExtraDamagePerTrainerInOpponentDeck { damage_per_trainer } => {
            extra_damage_per_trainer_in_opponent_deck_attack(
                state,
                attack.fixed_damage,
                *damage_per_trainer,
            )
        }
        Mechanic::ExtraDamagePerTrainerTypeInDiscard {
            trainer_type,
            damage_per_card,
        } => extra_damage_per_trainer_type_in_discard_attack(
            state,
            attack.fixed_damage,
            trainer_type.clone(),
            *damage_per_card,
        ),
        Mechanic::ExtraDamagePerPokemonTypeInDiscard {
            energy_type,
            damage_per_pokemon,
        } => extra_damage_per_pokemon_type_in_discard_attack(
            state,
            attack.fixed_damage,
            *energy_type,
            *damage_per_pokemon,
        ),
        Mechanic::ExtraDamagePerPokemonInDiscard { damage_per_pokemon } => {
            extra_damage_per_pokemon_in_discard_attack(
                state,
                attack.fixed_damage,
                *damage_per_pokemon,
            )
        }
        Mechanic::ExtraDamagePerOwnPoint { damage_per_point } => {
            extra_damage_per_own_point_attack(state, attack.fixed_damage, *damage_per_point)
        }
        Mechanic::ExtraDamageIfCardInDiscard {
            card_name,
            extra_damage,
        } => extra_damage_if_card_in_discard_attack(
            state,
            attack.fixed_damage,
            card_name.clone(),
            *extra_damage,
        ),
        Mechanic::DamageUnaffectedByWeakness => active_damage_doutcome(attack.fixed_damage),
        Mechanic::DamageUnaffectedByOpponentActiveEffects => {
            active_damage_doutcome(attack.fixed_damage)
        }
        Mechanic::ExtraDamageIfSelfHasTypeEnergy {
            energy_type,
            extra_damage,
        } => extra_damage_if_self_has_type_energy(
            state,
            attack.fixed_damage,
            *energy_type,
            *extra_damage,
        ),
        Mechanic::CoinFlipToBlockAttackNextTurn => {
            coin_flip_to_block_attack_next_turn(attack.fixed_damage)
        }
        Mechanic::DelayedSpotDamage { amount } => delayed_spot_damage(*amount),
        Mechanic::CopyAttack {
            source,
            require_attacker_energy_match,
            coin_flip,
        } => copy_attack(
            acting_player,
            state,
            attack.fixed_damage,
            source,
            *require_attacker_energy_match,
            *coin_flip,
        ),
        Mechanic::IncreasedDamageNextTurn {
            amount,
            energy_type,
        } => increased_damage_next_turn(attack.fixed_damage, *amount, *energy_type),
        Mechanic::DiscardStadiumInPlay => discard_stadium_in_play(attack.fixed_damage),
        Mechanic::DiscardOpponentStadiumInPlay => {
            discard_opponent_stadium_in_play(attack.fixed_damage)
        }
        Mechanic::DisableRandomOpponentActiveAttack { duration } => {
            disable_random_opponent_active_attack(
                acting_player,
                state,
                attack.fixed_damage,
                *duration,
            )
        }
        Mechanic::SelfAsleepAndHeal { amount } => {
            self_asleep_and_heal_attack(*amount, attack.fixed_damage)
        }
        Mechanic::SelfCureStatusConditions => {
            self_cure_status_conditions_attack(attack.fixed_damage)
        }
        Mechanic::FlipCoinsBenchDamagePerHead {
            num_coins,
            bench_damage_per_head,
        } => flip_coins_bench_damage_per_head(
            state,
            attack.fixed_damage,
            *num_coins,
            *bench_damage_per_head,
        ),
        Mechanic::ExtraDamageIfSelfHpAtMost {
            threshold,
            extra_damage,
        } => extra_damage_if_self_hp_at_most(state, attack.fixed_damage, *threshold, *extra_damage),
        Mechanic::ExtraDamageIfOpponentHpMoreThanSelf { extra_damage } => {
            extra_damage_if_opponent_hp_more_than_self(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfOpponentActiveHasAbility { extra_damage } => {
            extra_damage_if_opponent_active_has_ability(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamagePerOpponentPokemonWithAbility { damage_per } => {
            extra_damage_per_opponent_pokemon_with_ability(state, attack.fixed_damage, *damage_per)
        }
        Mechanic::ShuffleRandomOpponentHandCardsPerHeads { num_coins } => {
            shuffle_random_opponent_hand_cards_per_heads(attack.fixed_damage, *num_coins)
        }
        Mechanic::ExtraDamageIfCombinedActiveEnergyAtLeast {
            threshold,
            extra_damage,
        } => extra_damage_if_combined_active_energy_at_least(
            state,
            attack.fixed_damage,
            *threshold,
            *extra_damage,
        ),
        Mechanic::CoinFlipChargeBench {
            energies,
            target_benched_type,
        } => coin_flip_charge_bench(
            state,
            attack.fixed_damage,
            energies.clone(),
            *target_benched_type,
        ),
        Mechanic::CoinFlipAlsoChoiceBenchDamage { opponent, damage } => {
            coin_flip_also_choice_bench_damage(state, attack, *opponent, attack.fixed_damage, *damage)
        }
        Mechanic::ExtraDamageIfDefenderStatus {
            status,
            extra_damage,
        } => extra_damage_if_defender_status(state, attack.fixed_damage, *status, *extra_damage),
        Mechanic::DiscardTopSelfDeck => discard_top_self_deck(attack.fixed_damage),
        Mechanic::TieredCoinFlipDamage {
            num_coins,
            extra_damage_by_heads,
        } => tiered_coin_flip_damage(
            attack.fixed_damage,
            *num_coins,
            extra_damage_by_heads.clone(),
        ),
        Mechanic::FirstAttackBonusTurnEffect { effect, duration } => {
            first_attack_bonus_turn_effect(state, attack.fixed_damage, effect.clone(), *duration)
        }
        Mechanic::FirstAttackBonusDamageAndStatus {
            extra_damage,
            conditions,
        } => first_attack_bonus_damage_and_status(
            state,
            attack.fixed_damage,
            *extra_damage,
            conditions.clone(),
        ),
        Mechanic::DamagePerOwnPokemonWithAttackName {
            attack_name,
            damage_per,
        } => damage_per_own_pokemon_with_attack_name(state, attack_name, *damage_per),
        Mechanic::DamagePerNamedCardInHand {
            card_name,
            damage_per_card,
        } => damage_per_named_card_in_hand(acting_player, state, card_name, *damage_per_card),
        Mechanic::HalveOpponentActiveRemainingHp => halve_opponent_active_remaining_hp(),
        Mechanic::CoinFlipSetOpponentActiveRemainingHp { remaining_hp } => {
            coin_flip_set_opponent_active_remaining_hp(*remaining_hp)
        }
        Mechanic::FlipCoinsRemoveOpponentActive {
            num_coins,
            knocked_out,
        } => flip_coins_remove_opponent_active(attack.fixed_damage, *num_coins, *knocked_out),
        Mechanic::HealSelfEqualToDamageDealt => heal_self_equal_to_damage_dealt(attack),
        Mechanic::AlsoBenchDamageIfDamaged { damage } => {
            also_bench_damage_if_damaged(state, attack.fixed_damage, *damage)
        }
        Mechanic::AlsoBenchDamageIfPokemonOnBench {
            pokemon_name,
            damage,
        } => {
            also_bench_damage_if_pokemon_on_bench(state, attack.fixed_damage, pokemon_name, *damage)
        }
        Mechanic::AlsoRandomBenchDamage { damage } => {
            also_random_bench_damage(state, attack.fixed_damage, *damage)
        }
        Mechanic::AlsoChoiceOwnPokemonDamage { damage } => {
            also_choice_own_pokemon_damage(attack.fixed_damage, *damage)
        }
        Mechanic::SelfDamageAndAllBenchDamage {
            self_damage,
            bench_damage,
        } => self_damage_and_all_bench_damage(
            state,
            attack.fixed_damage,
            *self_damage,
            *bench_damage,
        ),
        Mechanic::DamageAllOpponentPokemonWithNextTurnBonus {
            damage,
            bonus,
            attack_name,
        } => damage_all_opponent_pokemon_with_next_turn_bonus(state, *damage, *bonus, attack_name),
        Mechanic::DiscardOwnBenchedTypeForDamage {
            energy_type,
            damage_per,
        } => discard_own_benched_type_for_damage(
            state,
            attack.fixed_damage,
            *energy_type,
            *damage_per,
        ),
        Mechanic::MayShuffleSelfIntoDeck => may_shuffle_self_into_deck(attack.fixed_damage),

        // §47 — B4 completion, wave 3.
        Mechanic::InflictStatusConditionsAndShuffleSelfIntoDeck { conditions } => {
            inflict_status_conditions_and_shuffle_self_into_deck(
                attack.fixed_damage,
                conditions.clone(),
            )
        }
        Mechanic::ShuffleOpponentToolsIntoDeckBeforeDamage => {
            shuffle_opponent_tools_into_deck_before_damage(attack)
        }
        Mechanic::SelfDiscardAllEnergyAndDelayedSpotKnockOut => {
            self_discard_all_energy_and_delayed_spot_knock_out()
        }
        Mechanic::OpponentCantGetPointsNextTurn => {
            opponent_cant_get_points_next_turn(attack.fixed_damage)
        }
        Mechanic::SelfDiscardAllEnergyAndDelayedKnockOut => {
            self_discard_all_energy_and_delayed_knock_out(attack.fixed_damage)
        }
        Mechanic::MoveEnergyFreelyAmongYourPokemon => {
            move_energy_freely_among_your_pokemon(attack.fixed_damage)
        }
        Mechanic::MoveAllEnergyToBenchAnyWay => {
            move_all_energy_to_bench_any_way(attack.fixed_damage)
        }

        Mechanic::SwitchSelfWithBenchOfType { energy_type } => {
            switch_self_with_bench_of_type(state, attack.fixed_damage, *energy_type)
        }
        Mechanic::CoinFlipReturnOpponentActiveToHand => coin_flip_return_opponent_active_to_hand(),
        Mechanic::SwitchInOpponentBenchedThenDamage { damage, coin_flip } => {
            switch_in_opponent_benched_then_damage(attack, attack.fixed_damage, *damage, *coin_flip)
        }
        Mechanic::HealEachYourPokemon {
            amount,
            benched_only,
            basic_only,
            energy_type,
        } => heal_each_your_pokemon_attack(
            attack.fixed_damage,
            *amount,
            *benched_only,
            *basic_only,
            *energy_type,
        ),
        Mechanic::SearchToBenchByNames { names, count } => AttackOutcomes::from_effect_outcomes(
            search_and_bench_by_names(state, names.clone(), *count),
        ),
        Mechanic::DevolveOpponentActive => devolve_opponent_active(attack.fixed_damage),
        Mechanic::ExtraDamageIfHandSizeIn {
            counts,
            opponent,
            extra_damage,
        } => extra_damage_if_hand_size_in(
            state,
            attack.fixed_damage,
            counts,
            *opponent,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfFewerPokemonInPlay { extra_damage } => {
            extra_damage_if_fewer_pokemon_in_play(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfOpponentPointsExactly {
            points,
            extra_damage,
        } => extra_damage_if_opponent_points_exactly(
            state,
            attack.fixed_damage,
            *points,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfMoreEnergyThanDefender { extra_damage } => {
            extra_damage_if_more_energy_than_defender(state, attack.fixed_damage, *extra_damage)
        }
        Mechanic::ExtraDamageIfSharedEnergyType {
            minimum_each,
            extra_damage,
        } => extra_damage_if_shared_energy_type(
            state,
            attack.fixed_damage,
            *minimum_each,
            *extra_damage,
        ),
        Mechanic::NoDamageIfSelfHpAtMost { threshold } => {
            no_damage_if_self_hp_at_most(state, attack.fixed_damage, *threshold)
        }
        Mechanic::NoDamageUnlessMovedFromBench => {
            no_damage_unless_moved_from_bench(state, attack.fixed_damage)
        }
        Mechanic::ExtraDamageIfOpponentHasTypeInPlay {
            energy_type,
            extra_damage,
        } => extra_damage_if_opponent_has_type_in_play(
            state,
            attack.fixed_damage,
            *energy_type,
            *extra_damage,
        ),
        Mechanic::ExtraDamageIfDamagedByAttackLastTurn { extra_damage } => {
            extra_damage_if_damaged_by_attack_last_turn(state, attack.fixed_damage, *extra_damage)
        }
    }
}

fn copy_attack(
    acting_player: usize,
    state: &State,
    damage: u32,
    source: &CopyAttackSource,
    require_attacker_energy_match: bool,
    coin_flip: bool,
) -> AttackOutcomes {
    if source.is_random() {
        // `copied_attack_choices_from_cards` keeps the established model: repeated physical
        // cards collapse to one entry per distinct attack, and those distinct attacks are
        // equiprobable. Each branch still queues exactly one copied attack for normal stack
        // resolution rather than executing the copied payload here.
        let choices = copied_attack_choices(
            state,
            acting_player,
            source,
            require_attacker_energy_match,
        );
        if choices.is_empty() {
            return if coin_flip {
                AttackOutcomes::binary_coin(
                    active_damage_outcome(damage),
                    active_damage_outcome(damage),
                )
            } else {
                active_damage_doutcome(damage)
            };
        }

        let probability = 1.0 / choices.len() as f64;
        let weighted = choices
            .into_iter()
            .map(|choice| {
                (
                    probability,
                    active_damage_effect_outcome(damage, move |_, state, _| {
                        state
                            .move_generation_stack
                            .push((acting_player, vec![choice.clone()]));
                    }),
                )
            })
            .collect::<Vec<_>>();
        return if coin_flip {
            AttackOutcomes::binary_coin_weighted(
                weighted,
                vec![(1.0, active_damage_outcome(damage))],
            )
            .expect("a finite copied-attack pool must form a valid conditional distribution")
        } else {
            let (probabilities, outcomes) = weighted.into_iter().unzip();
            AttackOutcomes::from_parts(probabilities, outcomes)
        };
    }

    let source = source.clone();
    let queue_copy = move |_: &mut StdRng, state: &mut State, _: &Action| {
        let choices =
            copied_attack_choices(state, acting_player, &source, require_attacker_energy_match);
        if choices.is_empty() {
            return;
        }
        state.move_generation_stack.push((acting_player, choices));
    };

    if coin_flip {
        AttackOutcomes::binary_coin(
            active_damage_effect_outcome(damage, queue_copy),
            active_damage_outcome(damage),
        )
    } else {
        active_damage_effect_doutcome(damage, queue_copy)
    }
}

/// Oricorio's / Meloetta's Inspiring Dance. The boost is bound to the attacking player so it does
/// not leak into the opponent's turn, which the effect has to survive in order to reach "your next
/// turn" (duration 2).
fn increased_damage_next_turn(
    damage: u32,
    amount: u32,
    energy_type: Option<EnergyType>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        state.add_turn_effect(
            TurnEffect::IncreasedDamageForPlayer {
                amount,
                player: action.actor,
                energy_type,
            },
            2,
        );
    })
}

/// Machop's Shatter (B2 079) and Conkeldurr's Bedrock Breaker (B4 089): "Discard a Stadium in
/// play." The discarded Stadium goes to the discard pile of the player who played it. The discard
/// comes after the attack's damage, and the HP bonuses are refreshed at once
/// (`refresh_hp_bonuses_after_attack_damage`).
fn discard_stadium_in_play(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        if let Some((stadium, owner)) = state.take_active_stadium() {
            state.discard_piles[owner.unwrap_or(action.actor)].push(stadium);
            refresh_hp_bonuses_after_attack_damage(state);
        }
    })
}

/// Palkia's Spacial Rend (C1 038 / C1 140): "If your opponent has a Stadium in play, discard it."
/// Only a Stadium the opponent put into play goes, to their discard pile; the attacker's own stays,
/// and so does one with no recorded owner (a legacy saved state's). As for Shatter, the discard
/// comes after the attack's damage and the HP bonuses are refreshed at once
/// (`refresh_hp_bonuses_after_attack_damage`): Starting Plains' +20 leaves every Basic in play, and
/// a Pokémon whose damage now reaches its HP is Knocked Out and scored by the attack's own Knock Out
/// check, not by the action's catch-all check, but not as an attack's Knock Out.
fn discard_opponent_stadium_in_play(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.active_stadium_owner != Some(opponent) {
            return;
        }
        if let Some((stadium, _)) = state.take_active_stadium() {
            state.discard_piles[opponent].push(stadium);
            refresh_hp_bonuses_after_attack_damage(state);
        }
    })
}

/// The HP bonus refresh inside the effect of an attack that discarded a Stadium (Shatter, Bedrock
/// Breaker, Spacial Rend). The discard comes after the attack's damage, so Starting Plains' +20 was
/// still in place for the damage:
/// Dustin's expected reading, Nov 3 (damage, then discard); to be confirmed in game (rules/02 §8,
/// R8-10e). A Pokémon the damage Knocked Out, at its HP with the +20, is Knocked Out before the
/// refresh and stays the attack's Knock Out. Every Pokémon in play, on either side, that the damage
/// left in play and that the lost +20 Knocks Out now is not: it gets
/// `CardEffect::KnockedOutByAbilityDamage`, so the attack's own Knock Out check still scores it (and
/// its owner promotes if it was Active), but nothing that reads "Knocked Out by damage from an
/// attack" fires for it (`handle_knockouts`).
fn refresh_hp_bonuses_after_attack_damage(state: &mut State) {
    let mut knocked_out_before = Vec::new();
    for player in 0..2 {
        for (idx, pokemon) in state.enumerate_in_play_pokemon(player) {
            if pokemon.is_knocked_out() {
                knocked_out_before.push((player, idx));
            }
        }
    }
    state.refresh_hp_bonuses_all();
    for player in 0..2 {
        for (idx, slot) in state.in_play_pokemon[player].iter_mut().enumerate() {
            if let Some(pokemon) = slot {
                if pokemon.is_knocked_out() && !knocked_out_before.contains(&(player, idx)) {
                    pokemon.add_effect(CardEffect::KnockedOutByAbilityDamage, 0);
                }
            }
        }
    }
}

/// Quagsire's Amnesia: expose one uniform forecast successor per Defending Pokémon attack.
/// Each mutation is deterministic; real play samples the explicit distribution in `apply_action`.
fn disable_random_opponent_active_attack(
    acting_player: usize,
    state: &State,
    damage: u32,
    duration: u8,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    if state.prevents_attack_effects(opponent, 0) {
        return active_damage_doutcome(damage);
    }
    let Some(defender) = state.in_play_pokemon[opponent][0].as_ref() else {
        return active_damage_doutcome(damage);
    };
    let attack_titles: Vec<String> = defender
        .get_attacks()
        .iter()
        .map(|attack| attack.title.clone())
        .collect();
    if attack_titles.is_empty() {
        return active_damage_doutcome(damage);
    }

    let branch_count = attack_titles.len();
    let probability = 1.0 / branch_count as f64;
    let outcomes = attack_titles
        .into_iter()
        .map(|picked| {
            active_damage_effect_outcome(damage, move |_, state, action| {
                let opponent = (action.actor + 1) % 2;
                if state.prevents_attack_effects(opponent, 0) {
                    return;
                }
                state
                    .get_active_mut(opponent)
                    .add_effect(CardEffect::CannotUseAttack(picked.clone()), duration);
            })
        })
        .collect();
    AttackOutcomes::from_parts(vec![probability; branch_count], outcomes)
}

fn copied_attack_choices(
    state: &State,
    acting_player: usize,
    source: &CopyAttackSource,
    require_attacker_energy_match: bool,
) -> Vec<SimpleAction> {
    let opponent = (acting_player + 1) % 2;
    match source {
        CopyAttackSource::OpponentActive => copied_attack_choices_from_slots(
            state,
            acting_player,
            opponent,
            std::iter::once(0),
            require_attacker_energy_match,
        ),
        CopyAttackSource::OpponentInPlay => copied_attack_choices_from_slots(
            state,
            acting_player,
            opponent,
            state
                .enumerate_in_play_pokemon(opponent)
                .map(|(idx, _)| idx),
            require_attacker_energy_match,
        ),
        CopyAttackSource::OwnBenchNonEx => copied_attack_choices_from_slots(
            state,
            acting_player,
            acting_player,
            state
                .enumerate_bench_pokemon(acting_player)
                .filter(|(_, pokemon)| !pokemon.card.is_ex())
                .map(|(idx, _)| idx),
            require_attacker_energy_match,
        ),
        CopyAttackSource::OpponentHandAndDeck => copied_attack_choices_from_cards(
            state,
            acting_player,
            state.hands[opponent]
                .iter()
                .chain(state.decks[opponent].cards.iter()),
            require_attacker_energy_match,
        ),
    }
}

/// Like [`copied_attack_choices_from_slots`], but sourced from cards that are not in play (Mew's
/// Miraculous Memory reads the opponent's hand and deck). `Card::get_attacks` is empty for
/// Trainers, so non-Pokémon simply contribute nothing.
fn copied_attack_choices_from_cards<'a, I>(
    state: &State,
    acting_player: usize,
    source_cards: I,
    require_attacker_energy_match: bool,
) -> Vec<SimpleAction>
where
    I: IntoIterator<Item = &'a Card>,
{
    let mut choices = Vec::new();
    for card in source_cards {
        for attack in card.get_attacks() {
            if is_copy_attack(&attack) {
                continue;
            }
            if require_attacker_energy_match {
                let active = state.get_active(acting_player);
                let modified_cost = get_attack_cost(&attack.energy_required, state, acting_player);
                if !contains_energy(active, &modified_cost, state, acting_player) {
                    continue;
                }
            }
            let choice = SimpleAction::Attack(attack);
            // The same printing can appear many times across a hand and deck; one entry each is
            // enough (and keeps the random pick uniform over *distinct* attacks).
            if !choices.contains(&choice) {
                choices.push(choice);
            }
        }
    }
    choices
}

fn copied_attack_choices_from_slots<I>(
    state: &State,
    acting_player: usize,
    source_player: usize,
    source_slots: I,
    require_attacker_energy_match: bool,
) -> Vec<SimpleAction>
where
    I: IntoIterator<Item = usize>,
{
    let mut choices = Vec::new();
    for source_in_play_idx in source_slots {
        let Some(source) = state.in_play_pokemon[source_player][source_in_play_idx].as_ref() else {
            continue;
        };
        for attack in source.card.get_attacks() {
            if is_copy_attack(&attack) {
                continue;
            }
            // When the attacker must be able to pay for the copied attack (e.g. attacks that do
            // nothing without the necessary Energy), only offer affordable copies. Otherwise the
            // copy is free (e.g. Mew ex's Genome Hacking).
            if require_attacker_energy_match {
                let active = state.get_active(acting_player);
                let modified_cost = get_attack_cost(&attack.energy_required, state, acting_player);
                if !contains_energy(active, &modified_cost, state, acting_player) {
                    continue;
                }
            }
            choices.push(SimpleAction::Attack(attack));
        }
    }
    choices
}

fn is_copy_attack(attack: &Attack) -> bool {
    attack
        .effect
        .as_deref()
        .and_then(|effect_text| EFFECT_MECHANIC_MAP.get(effect_text))
        .is_some_and(|mechanic| matches!(mechanic, Mechanic::CopyAttack { .. }))
}

fn recoil_if_ko_attack(damage: u32, self_damage: u32) -> AttackOutcomes {
    // Damage is applied (with counterattacks) before this post-effect runs; knockouts are then
    // resolved by the shared resolution path after the effect.
    AttackOutcomes::single(active_damage_effect_outcome(
        damage,
        move |_, state, action| {
            let opponent = (action.actor + 1) % 2;

            // Check knockout status before any discard/promotion resolution happens.
            let opponent_ko = state.in_play_pokemon[opponent][0]
                .as_ref()
                .is_some_and(|p| p.is_knocked_out());

            // If the attack knocked out the opponent, Head Smash deals recoil to the attacker.
            if opponent_ko {
                let attacker = state.in_play_pokemon[action.actor][0]
                    .as_mut()
                    .expect("Attacker should still be present before knockout resolution");
                attacker.apply_damage(self_damage);
            }
        },
    ))
}

/// Flip `num_coins` coins; if every one of them is tails, the attack does nothing. Any heads
/// deals the full printed damage (the damage does not scale with the number of heads).
fn coinflip_no_effect(fixed_damage: u32, num_coins: usize) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        active_damage_outcome(if heads == 0 { 0 } else { fixed_damage })
    })
}

/// Flip a coin; on tails add `effect` to the (own or opponent's) Active Pokémon for `duration`
/// turns. Damage is dealt on both branches (e.g. "If tails, during your next turn, this Pokémon
/// can't attack").
fn coin_flip_tails_card_effect_attack(
    damage: u32,
    opponent: bool,
    effect: CardEffect,
    effect_duration: u8,
) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_outcome(damage),
        active_damage_effect_outcome(damage, move |_, state, action| {
            let player = if opponent {
                (action.actor + 1) % 2
            } else {
                action.actor
            };
            state
                .get_active_mut(player)
                .add_effect(effect.clone(), effect_duration);
        }),
    )
}

fn coinflip_extra_damage_attack(base_damage: u32, extra_damage: u32) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_outcome(base_damage + extra_damage),
        active_damage_outcome(base_damage),
    )
}

/// Used for attacks that deal damage and damage themselves only on tails.
fn coinflip_self_damage_attack(base_damage: u32, self_damage: u32) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_outcome(base_damage),
        active_damage_effect_outcome(base_damage, move |_, state, action| {
            let active = state.get_active_mut(action.actor);
            active.apply_damage(self_damage);
        }),
    )
}

fn discard_self_energy_per_heads_extra_damage_attack(
    state: &State,
    base_damage: u32,
    num_coins: usize,
    energy_type: EnergyType,
    damage_per_discarded_energy: u32,
) -> AttackOutcomes {
    // The amount of energy actually discardable (and therefore the damage) is known at forecast
    // time, since the attacker's energy does not change between forecast and resolution.
    let available = state
        .get_active(state.current_player)
        .attached_energy
        .clone();
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        let requested = vec![energy_type; heads];
        let mut remaining = available.clone();
        let mut actual = Vec::new();
        for energy in &requested {
            if let Some(pos) = remaining.iter().position(|e| e == energy) {
                remaining.swap_remove(pos);
                actual.push(*energy);
            }
        }
        let damage = base_damage + (actual.len() as u32 * damage_per_discarded_energy);
        AttackOutcome::effect_then_damage(
            move |_, state, action| {
                if !actual.is_empty() {
                    state.discard_from_active(action.actor, &actual);
                }
            },
            vec![(damage, true, 0)],
        )
    })
}

fn both_heads_bonus_damage_attack(base_damage: u32, extra_damage: u32) -> AttackOutcomes {
    AttackOutcomes::from_coin_branches(vec![
        (
            0.25,
            active_damage_outcome(base_damage + extra_damage),
            vec![CoinSeq(vec![true, true])],
        ),
        (
            0.75,
            active_damage_outcome(base_damage),
            vec![
                CoinSeq(vec![true, false]),
                CoinSeq(vec![false, true]),
                CoinSeq(vec![false, false]),
            ],
        ),
    ])
}

fn celebi_powerful_bloom(state: &State) -> AttackOutcomes {
    let active_pokemon = state.get_active(state.current_player);
    let total_energy = active_pokemon.attached_energy.len();

    if total_energy == 0 {
        // No energy attached, no coins to flip
        return AttackOutcomes::single(active_damage_outcome(0));
    }

    AttackOutcomes::binomial_by_heads(total_energy, move |heads| {
        active_damage_outcome((heads as u32) * 50)
    })
}

fn coin_flip_per_specific_energy_type(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    include_fixed_damage: bool,
    damage_per_heads: u32,
) -> AttackOutcomes {
    let active_pokemon = state.get_active(state.current_player);
    let energy_count = active_pokemon
        .attached_energy
        .iter()
        .filter(|&&e| e == energy_type)
        .count();

    let base_damage = if include_fixed_damage { base_damage } else { 0 };

    AttackOutcomes::binomial_by_heads(energy_count, move |heads| {
        active_damage_outcome(base_damage + (heads as u32) * damage_per_heads)
    })
}

fn mega_kangaskhan_ex_double_punching_family(attack: &Attack) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        // The structured attack resolves retaliation and KOs after this effect. Keep the
        // second hit underneath any promotions that pass will add to the LIFO stack.
        let opponent = (action.actor + 1) % 2;
        // The second attack is an attack of its own, so a coin-flip damage Ability flips for it
        // (rules/09; the later round, Oct 1). It lands on whichever Pokémon is Active then, the one
        // hit now or the one promoted if this hit Knocks it Out, so the gate is any of the
        // opponent's Pokémon, and the coin is read on the Active when the damage resolves.
        // G2 (the seven sites): off, the second punch is a plain queued hit, as before.
        let coin_in_play = crate::actions::queued_site_coin_on()
            && any_coin_target(state, opponent, 0..state.in_play_pokemon[opponent].len());
        let second = queued_attack_damage_choice(action.actor, &attack, 40, 0, coin_in_play);

        // .insert(0 damage to purposely do after the K.O. promotions
        state.move_generation_stack.insert(0, (action.actor, vec![second]))
    })
}

/// For Magikarp's Waterfall Evolution: Put a random card from your deck that evolves from this Pokémon onto this Pokémon to evolve it.
fn waterfall_evolution(state: &State) -> AttackOutcomes {
    let active_pokemon = state.get_active(state.current_player);

    // Find all cards in deck that can evolve from the active Pokemon
    let evolution_cards: Vec<Card> = state.decks[state.current_player]
        .cards
        .iter()
        .filter(|card| can_evolve_into(state, card, active_pokemon))
        .cloned()
        .collect();
    if evolution_cards.is_empty() {
        // No evolution cards in deck, just shuffle
        return AttackOutcomes::single_effect(|rng, state, action| {
            state.decks[action.actor].shuffle(false, rng);
        });
    }

    // Generate outcomes for each possible evolution card
    let num_evolution_cards = evolution_cards.len();
    let probabilities = vec![1.0 / (num_evolution_cards as f64); num_evolution_cards];
    let mut outcomes: Vec<AttackOutcome> = vec![];
    for evolution_card in evolution_cards {
        outcomes.push(AttackOutcome::effect_only(move |rng, state, action| {
            // Evolve the active Pokemon (position 0) using the centralized logic
            apply_evolve(action.actor, state, &evolution_card, 0, true);

            // Shuffle the deck
            state.decks[action.actor].shuffle(false, rng);
        }));
    }

    AttackOutcomes::from_parts(probabilities, outcomes)
}

/// For Manaphy's Oceanic Gift / Carbink's Glittering Gift: Choose 2 benched Pokémon and attach
/// an Energy of the given type to each
fn attach_energy_to_two_benched(energy_type: EnergyType) -> AttackOutcomes {
    active_damage_effect_doutcome(0, move |_, state, action| {
        let benched_pokemon: Vec<usize> = state
            .enumerate_bench_pokemon(action.actor)
            .map(|(idx, _)| idx)
            .collect();

        let mut choices = Vec::new();
        if benched_pokemon.len() == 1 {
            // Only 1 benched Pokémon, can only choose that one
            choices.push(SimpleAction::Attach {
                attachments: vec![(1, energy_type, benched_pokemon[0])],
                is_turn_energy: false,
            });
        } else if benched_pokemon.len() >= 2 {
            // 2 or more benched Pokémon: must choose exactly 2
            // Generate all combinations of choosing 2 benched Pokémon
            for i in 0..benched_pokemon.len() {
                for j in (i + 1)..benched_pokemon.len() {
                    choices.push(SimpleAction::Attach {
                        attachments: vec![
                            (1, energy_type, benched_pokemon[i]),
                            (1, energy_type, benched_pokemon[j]),
                        ],
                        is_turn_energy: false,
                    });
                }
            }
        }
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn palkia_dimensional_storm(state: &State) -> AttackOutcomes {
    // This attack does 150 damage to Active, and 20 to every bench pokemon
    // it then also discards 3 energies. This is deterministic
    let targets: Vec<(u32, bool, usize)> = state
        .enumerate_bench_pokemon((state.current_player + 1) % 2)
        .map(|(idx, _)| (20, true, idx))
        .chain(std::iter::once((150, true, 0))) // Add active Pokémon directly
        .collect();
    damage_effect_doutcome(targets, |_, state, action| {
        discard_requested_energy_from_active_best_effort(
            state,
            action.actor,
            &[EnergyType::Water; 3],
        );
    })
}

fn moltres_inferno_dance() -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(3, move |heads| {
        active_damage_effect_outcome(0, move |_, state, action| {
            if heads == 0 {
                return;
            }

            // First collect all eligible fire pokemon in bench
            let mut fire_bench_idx = Vec::new();
            for (in_play_idx, pokemon) in state.enumerate_bench_pokemon(action.actor) {
                if state.pokemon_is_type(pokemon, EnergyType::Fire) {
                    fire_bench_idx.push(in_play_idx);
                }
            }

            if fire_bench_idx.is_empty() {
                return;
            }

            let all_choices = generate_energy_distributions(&fire_bench_idx, heads);
            if !all_choices.is_empty() {
                state
                    .move_generation_stack
                    .push((action.actor, all_choices));
            }
        })
    })
}

/// Mew ex's Secret Guidance (upstream #431's `CoinFlipsAttachEnergyToTypedBench`): flip `num_coins` coins, then
/// attach one `energy_type` Energy from the Energy Zone per heads to your Benched Pokémon of that type, split
/// any way you like. Upstream generalised Moltres ex's function into this one; here Moltres ex keeps
/// `moltres_inferno_dance` unchanged (coordinator-067) and this is a separate copy of its steps. The type is
/// read through the chokepoint `State::pokemon_is_type`, as Moltres ex's is. The choices come from
/// `energy_any_way_choices`, which for 1 or more heads and a non-empty Bench list gives the same Attach list,
/// in the same order, as `generate_energy_distributions` with `energy_type` in place of Fire.
fn coin_flips_attach_energy_to_typed_bench(
    num_coins: usize,
    energy_type: EnergyType,
) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        active_damage_effect_outcome(0, move |_, state, action| {
            if heads == 0 {
                return;
            }

            let mut bench_idx = Vec::new();
            for (in_play_idx, pokemon) in state.enumerate_bench_pokemon(action.actor) {
                if state.pokemon_is_type(pokemon, energy_type) {
                    bench_idx.push(in_play_idx);
                }
            }

            if bench_idx.is_empty() {
                return;
            }

            let all_choices = energy_any_way_choices(&bench_idx, energy_type, heads);
            if !all_choices.is_empty() {
                state
                    .move_generation_stack
                    .push((action.actor, all_choices));
            }
        })
    })
}

fn charge_energy_any_way_to_type(
    damage: u32,
    energy_type: EnergyType,
    count: usize,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let target_indices = collect_in_play_indices_by_type(state, action.actor, energy_type);
        let choices = energy_any_way_choices(&target_indices, energy_type, count);
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn move_all_energy_type_to_bench(
    state: &State,
    attack: &Attack,
    energy_type: EnergyType,
) -> AttackOutcomes {
    // Count how many of the specified energy type the active Pokemon has
    let active = state.get_active(state.current_player);
    let energy_count = active
        .attached_energy
        .iter()
        .filter(|&&e| e == energy_type)
        .count();

    if energy_count == 0 {
        // No energy of this type, just do damage
        return active_damage_doutcome(attack.fixed_damage);
    }

    // Generate move actions for each benched Pokemon
    let bench_pokemon: Vec<usize> = state
        .enumerate_bench_pokemon(state.current_player)
        .map(|(idx, _)| idx)
        .collect();

    if bench_pokemon.is_empty() {
        // No bench Pokemon, can't move energy, just do damage
        return active_damage_doutcome(attack.fixed_damage);
    }

    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        // Collect bench Pokemon
        let bench_pokemon: Vec<usize> = state
            .enumerate_bench_pokemon(action.actor)
            .map(|(idx, _)| idx)
            .collect();

        if bench_pokemon.is_empty() {
            return; // No bench Pokemon
        }

        // Count how many energies of this type are on the active Pokemon
        let active = &state.in_play_pokemon[action.actor][0]
            .as_ref()
            .expect("Active should be there");
        let energy_count = active
            .attached_energy
            .iter()
            .filter(|&&e| e == energy_type)
            .count() as u32;

        if energy_count > 0 {
            // Create one bulk MoveEnergy action per bench Pokemon
            let choices: Vec<SimpleAction> = bench_pokemon
                .iter()
                .map(|&to_idx| SimpleAction::MoveEnergy {
                    from_in_play_idx: 0,
                    to_in_play_idx: to_idx,
                    energy_type,
                    amount: energy_count,
                })
                .collect();
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn move_fixed_energy_type_to_bench(
    state: &State,
    attack: &Attack,
    energy_type: EnergyType,
    amount: u32,
) -> AttackOutcomes {
    let active = state.get_active(state.current_player);
    let energy_count = active
        .attached_energy
        .iter()
        .filter(|&&e| e == energy_type)
        .count() as u32;

    if energy_count < amount
        || state
            .enumerate_bench_pokemon(state.current_player)
            .next()
            .is_none()
    {
        return active_damage_doutcome(attack.fixed_damage);
    }

    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        let active = state.in_play_pokemon[action.actor][0]
            .as_ref()
            .expect("Active should be there");
        let energy_count = active
            .attached_energy
            .iter()
            .filter(|&&e| e == energy_type)
            .count() as u32;

        if energy_count < amount {
            return;
        }

        let choices: Vec<SimpleAction> = state
            .enumerate_bench_pokemon(action.actor)
            .map(|(to_idx, _)| SimpleAction::MoveEnergy {
                from_in_play_idx: 0,
                to_in_play_idx: to_idx,
                energy_type,
                amount,
            })
            .collect();

        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn generate_energy_distributions(fire_bench_idx: &[usize], heads: usize) -> Vec<SimpleAction> {
    let mut all_choices = Vec::new();

    // Generate all possible ways to distribute the energy
    let mut distributions = Vec::new();
    generate_distributions(
        fire_bench_idx,
        heads,
        0,
        &mut vec![0; fire_bench_idx.len()],
        &mut distributions,
    );

    // Convert each distribution into an Attach action
    for dist in distributions {
        let mut attachments = Vec::new();
        for (i, &pokemon_idx) in fire_bench_idx.iter().enumerate() {
            if dist[i] > 0 {
                attachments.push((dist[i] as u32, EnergyType::Fire, pokemon_idx));
            }
        }
        all_choices.push(SimpleAction::Attach {
            attachments,
            is_turn_energy: false,
        });
    }

    all_choices
}

/// Raboot's Jumping Coach (C1 023 / C1 137): "As long as this Pokémon is in play, flip 3 more coins
/// for the Rabbit Jumping attack used by your Pokémon." The extra coins that the Ability holders in
/// `acting_player`'s play add to `attack`, matched by its title. They add up: two Raboot add 3 + 3.
/// Each holder is read through `get_in_play_ability_mechanic`, so one whose Ability is switched off
/// adds none. 0 whenever no holder in play names this attack.
fn extra_coins_from_abilities(acting_player: usize, state: &State, attack: &Attack) -> usize {
    state
        .enumerate_in_play_pokemon(acting_player)
        .filter_map(|(_, pokemon)| match get_in_play_ability_mechanic(state, pokemon) {
            Some(AbilityMechanic::FlipMoreCoinsForNamedAttack {
                attack_title,
                extra_coins,
            }) if attack.title == *attack_title => Some(*extra_coins),
            _ => None,
        })
        .sum()
}

/// Flip `num_coins` coins, plus those that Abilities in play add to this attack
/// (`extra_coins_from_abilities`), for `damage_per_head` damage each heads.
fn damage_for_each_heads_attack(
    acting_player: usize,
    state: &State,
    include_fixed_damage: bool,
    damage_per_head: u32,
    num_coins: usize,
    attack: &Attack,
) -> AttackOutcomes {
    let num_coins = num_coins + extra_coins_from_abilities(acting_player, state, attack);
    let fixed_damage = if include_fixed_damage {
        attack.fixed_damage
    } else {
        0
    };
    AttackOutcomes::binomial_by_heads(num_coins, move |heads_count| {
        active_damage_outcome(fixed_damage + damage_per_head * heads_count as u32)
    })
}

/// Deal damage and attach energy to a pokemon of choice in the bench.
pub(crate) fn energy_bench_attack(
    energies: Vec<EnergyType>,
    target_benched_type: Option<EnergyType>,
    state: &State,
    attack: &Attack,
) -> AttackOutcomes {
    let choices = state
        .enumerate_bench_pokemon(state.current_player)
        .filter(|(_, played_card)| {
            target_benched_type.is_none_or(|t| state.pokemon_is_type(played_card, t))
        })
        .map(|(in_play_idx, _)| SimpleAction::Attach {
            attachments: energies
                .iter()
                .map(|&energy| (1, energy, in_play_idx))
                .collect(),
            is_turn_energy: false,
        })
        .collect::<Vec<_>>();
    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        if choices.is_empty() {
            return; // do nothing, since we use common_attack_mutation, turn should end, and no damage applied.
        }
        state
            .move_generation_stack
            .push((action.actor, choices.clone()));
    })
}

/// Ho-Oh ex's Phoenix Turbo: deal `damage`, then attach each Energy in `energies` to your Benched
/// Basic Pokémon "in any way you like". Each Energy is placed independently (all on one Pokémon is
/// allowed), fossils count as Basic (`get_stage == 0`), and if there is no Benched Basic Pokémon
/// the Energy fizzles — the damage is always dealt.
fn attach_energies_any_way_to_benched_basic(
    damage: u32,
    energies: Vec<EnergyType>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let basic_indices = state
            .enumerate_bench_pokemon(action.actor)
            .filter(|(_, pokemon)| get_stage(pokemon) == 0)
            .map(|(in_play_idx, _)| in_play_idx)
            .collect::<Vec<_>>();
        if basic_indices.is_empty() {
            return; // No Benched Basic Pokémon; the Energy fizzles (damage already applied).
        }
        let mut choices = Vec::new();
        distribute_energies_across_basics(&basic_indices, &energies, &mut Vec::new(), &mut choices);
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Recursively enumerate every way to attach `energies[assigned.len()..]` to `basic_indices`, one
/// Energy at a time, producing one `Attach` action per full distribution.
fn distribute_energies_across_basics(
    basic_indices: &[usize],
    energies: &[EnergyType],
    assigned: &mut Vec<(u32, EnergyType, usize)>,
    out: &mut Vec<SimpleAction>,
) {
    match energies.split_first() {
        None => out.push(SimpleAction::Attach {
            attachments: assigned.clone(),
            is_turn_energy: false,
        }),
        Some((&energy, rest)) => {
            for &in_play_idx in basic_indices {
                assigned.push((1, energy, in_play_idx));
                distribute_energies_across_basics(basic_indices, rest, assigned, out);
                assigned.pop();
            }
        }
    }
}

/// Used for attacks that on heads deal extra damage, on tails deal self damage.
fn extra_or_self_damage_attack(
    base_damage: u32,
    extra_damage: u32,
    self_damage: u32,
) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_outcome(base_damage + extra_damage),
        active_damage_effect_outcome(base_damage, move |_, state, action| {
            let active = state.get_active_mut(action.actor);
            active.apply_damage(self_damage);
        }),
    )
}

/// Deal damage, then let the player choose which Special Condition to inflict on the
/// opponent's Active Pokémon (e.g. Dustox's Select Powder).
fn damage_and_choose_status_attack(damage: u32, options: Vec<StatusCondition>) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let choices: Vec<SimpleAction> = options
            .iter()
            .map(|condition| SimpleAction::ApplyStatusToOpponentActive {
                condition: *condition,
            })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Flip a coin; heads applies `heads_conditions` to the opponent's Active, tails applies
/// `tails_conditions` (usually empty). The damage is dealt on either branch.
fn damage_chance_status_attack(
    damage: u32,
    heads_conditions: Vec<StatusCondition>,
    tails_conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, build_multi_status_effect(heads_conditions)),
        active_damage_effect_outcome(damage, build_multi_status_effect(tails_conditions)),
    )
}

/// Flip a coin; tails → the attack does nothing at all; heads → damage plus `conditions` on the
/// opponent's Active Pokémon (Drampa's Dragon Breath).
fn coin_flip_no_damage_or_damage_and_status_attack(
    damage: u32,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, build_multi_status_effect(conditions)),
        active_damage_outcome(0),
    )
}

/// Alolan Muk ex's Chemical Panic: one Special Condition from `options` is chosen uniformly at
/// random and applied to the opponent's Active Pokémon, excluding conditions it already has.
/// The choice is a weighted set of outcome branches so search bots price each condition.
fn random_status_from_eligible_attack(
    state: &State,
    damage: u32,
    options: &[StatusCondition],
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let defender = state.get_active(opponent);
    let eligible: Vec<StatusCondition> = options
        .iter()
        .copied()
        .filter(|status| !defender.has_status(*status))
        .collect();
    if eligible.is_empty() {
        return active_damage_doutcome(damage);
    }
    let probability = 1.0 / eligible.len() as f64;
    let probabilities = vec![probability; eligible.len()];
    let outcomes = eligible
        .into_iter()
        .map(|status| active_damage_effect_outcome(damage, build_status_effect(status)))
        .collect();
    AttackOutcomes::from_parts(probabilities, outcomes)
}

/// Apply `conditions` plus lingering `effects` to the opponent's Active Pokémon (Roserade's
/// Poison Ring: Poisoned + can't retreat during the opponent's next turn).
fn inflict_status_and_card_effects_attack(
    damage: u32,
    conditions: Vec<StatusCondition>,
    effects: Vec<CardEffect>,
    effect_duration: u8,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        for condition in &conditions {
            state.apply_attack_status_condition(opponent, 0, *condition);
        }
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        let target = state.get_active_mut(opponent);
        for effect in &effects {
            target.add_effect(effect.clone(), effect_duration);
        }
    })
}

/// Poison the opponent's Active Pokémon with a modified Pokémon Checkup damage ("Do N damage to
/// this Pokémon instead of the usual amount for this Special Condition").
fn inflict_poison_with_custom_checkup_damage_attack(
    damage: u32,
    checkup_damage: u32,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_attack_status_condition(opponent, 0, StatusCondition::Poisoned);
        if let Some(defender) = state.in_play_pokemon[opponent][0].as_mut() {
            // Only override when the poison actually stuck (immunities may have blocked it).
            if defender.is_poisoned() {
                defender.set_poison_checkup_damage(checkup_damage);
            }
        }
    })
}

/// Jigglypuff's Soothing Lullaby (C1 051, C1 184): the damage, then the opponent's Active Pokémon
/// is Asleep with `num_coins` Checkup coins, waking only on all heads. Through the attack-effect
/// chokepoint (Crystal Body, Clear Veil); the count is recorded only when this Sleep actually
/// lands. The attack flips no coin itself, so a pending Will is not spent on it.
fn inflict_sleep_with_coins_attack(damage: u32, num_coins: usize) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        state.apply_attack_sleep_with_coins(opponent, 0, num_coins);
    })
}

/// Flip a coin for each of the attacker's Pokémon in play (optionally only those named in
/// `name_filter`); the attack does `damage_per_heads` for each heads, replacing printed damage.
fn coin_flip_per_pokemon_in_play_attack(
    state: &State,
    damage_per_heads: u32,
    name_filter: &Option<Vec<String>>,
) -> AttackOutcomes {
    let coins = state
        .enumerate_in_play_pokemon(state.current_player)
        .filter(|(_, pokemon)| {
            name_filter
                .as_ref()
                .is_none_or(|names| names.iter().any(|name| *name == pokemon.get_name()))
        })
        .count();
    if coins == 0 {
        return active_damage_doutcome(0);
    }
    AttackOutcomes::binomial_by_heads(coins, move |heads| {
        active_damage_outcome(damage_per_heads * heads as u32)
    })
}

/// Delibird's Box of Surprises: heads → `damage` to the opponent's Active Pokémon; tails → heal
/// `heal` damage from the opponent's Active Pokémon instead.
fn coin_flip_damage_or_heal_opponent_attack(damage: u32, heal: u32) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_outcome(damage),
        AttackOutcome::effect_only(move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }
            state.heal_pokemon(opponent, 0, heal);
        }),
    )
}

/// For attacks that do damage based on benched Pokemon count (new Mechanic-based approach).
fn bench_count_damage_attack(
    state: &State,
    base_damage: u32,
    include_base_damage: bool,
    damage_per: u32,
    energy_type: Option<EnergyType>,
    names: &Option<Vec<String>>,
    bench_side: &BenchSide,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;

    let players = match bench_side {
        BenchSide::YourBench => vec![current_player],
        BenchSide::OpponentBench => vec![opponent],
        BenchSide::BothBenches => vec![current_player, opponent],
    };

    let bench_count = players
        .iter()
        .flat_map(|&player| state.enumerate_bench_pokemon(player))
        .filter(|(_, pokemon)| {
            energy_type.is_none_or(|energy| state.pokemon_is_type(pokemon, energy))
        })
        .filter(|(_, pokemon)| {
            names
                .as_ref()
                .is_none_or(|names| names.iter().any(|name| pokemon.get_name() == *name))
        })
        .count() as u32;

    let total_damage = if include_base_damage {
        base_damage + damage_per * bench_count
    } else {
        damage_per * bench_count
    };
    active_damage_doutcome(total_damage)
}

fn evolution_bench_count_damage_attack(
    state: &State,
    base_damage: u32,
    include_base_damage: bool,
    damage_per: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let evolution_count = state
        .enumerate_bench_pokemon(current_player)
        .filter(|(_, pokemon)| {
            if let Card::Pokemon(pokemon_card) = &pokemon.card {
                pokemon_card.stage > 0
            } else {
                false
            }
        })
        .count() as u32;

    let total_damage = if include_base_damage {
        base_damage + damage_per * evolution_count
    } else {
        damage_per * evolution_count
    };
    active_damage_doutcome(total_damage)
}

fn damage_per_own_pokemon_with_attack_name(
    state: &State,
    attack_name: &str,
    damage_per: u32,
) -> AttackOutcomes {
    let player = state.current_player;
    let has_attack = |card: &crate::models::Card| {
        if let crate::models::Card::Pokemon(p) = card {
            p.attacks.iter().any(|a| a.title == attack_name)
        } else {
            false
        }
    };
    let in_play_count = state
        .enumerate_in_play_pokemon(player)
        .filter(|(_, played)| has_attack(&played.card))
        .count() as u32;
    let in_hand_count = state.hands[player]
        .iter()
        .filter(|card| has_attack(card))
        .count() as u32;
    active_damage_doutcome(damage_per * (in_play_count + in_hand_count))
}

/// Vespiquen - Honey Rush: `damage_per_card` for each card named `card_name` in the attacker's
/// hand. By name, so both Sweet Honey printings and Ribombee's rental copies count. Replaces the
/// printed damage, as upstream #433 does: no card, no damage (and no Weakness). The cards stay in
/// hand, and the reveal is not recorded (see `Mechanic::DamagePerNamedCardInHand`).
fn damage_per_named_card_in_hand(
    acting_player: usize,
    state: &State,
    card_name: &str,
    damage_per_card: u32,
) -> AttackOutcomes {
    let revealed = state.hands[acting_player]
        .iter()
        .filter(|card| card.get_name() == card_name)
        .count() as u32;
    active_damage_doutcome(revealed.saturating_mul(damage_per_card))
}

fn also_choice_bench_damage(
    state: &State,
    attack: &Attack,
    opponent: bool,
    bench_damage: u32,
    filter: BenchDamageFilter,
) -> AttackOutcomes {
    let opponent_player = (state.current_player + 1) % 2;
    let bench_target = if opponent {
        opponent_player
    } else {
        state.current_player
    };
    let choices: Vec<_> = state
        .enumerate_bench_pokemon(bench_target)
        .filter(|(_, pokemon)| match filter {
            BenchDamageFilter::Any => true,
            BenchDamageFilter::Damaged => pokemon.is_damaged(),
        })
        .map(|(in_play_idx, _)| {
            if opponent {
                SimpleAction::ApplyQueuedAttackDamage {
                    attack: attack.clone(),
                    targets: vec![
                        (attack.fixed_damage, true, 0),
                        (bench_damage, true, in_play_idx),
                    ],
                }
            } else {
                // Preserve the established self-bench path: its generic forecast also handles a
                // Guts coin on the attacker's own chosen Pokémon. Defender-only transforms are
                // appropriate only for opponent targets.
                SimpleAction::ApplyDamage {
                    attacking_ref: (state.current_player, 0),
                    targets: vec![
                        (attack.fixed_damage, opponent_player, 0),
                        (bench_damage, bench_target, in_play_idx),
                    ],
                    is_from_active_attack: true,
                }
            }
        })
        .collect();
    if choices.is_empty() {
        return active_damage_doutcome(attack.fixed_damage);
    }
    AttackOutcomes::single_effect(move |_, state, action| {
        state
            .move_generation_stack
            .push((action.actor, choices.clone()));
    })
}

fn self_charge_active_from_energies(damage: u32, energies: Vec<EnergyType>) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        for energy in &energies {
            if state.in_play_pokemon[action.actor][0].is_none() {
                continue; // probably K.O.d from Jolteon Ex in first loop
            }

            state.attach_energy_from_zone(action.actor, 0, *energy, 1, false);
        }
    })
}

fn coin_flip_self_charge_active(damage: u32, energies: Vec<EnergyType>) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, move |_, state, action| {
            for energy in &energies {
                if state.in_play_pokemon[action.actor][0].is_none() {
                    continue;
                }

                state.attach_energy_from_zone(action.actor, 0, *energy, 1, false);
            }
        }),
        active_damage_outcome(damage),
    )
}

fn flip_coins_self_charge_active_per_heads(
    num_coins: usize,
    energy_type: EnergyType,
) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        AttackOutcome::effect_only(move |_, state, action| {
            for _ in 0..heads {
                if state.in_play_pokemon[action.actor][0].is_none() {
                    break;
                }
                state.attach_energy_from_zone(action.actor, 0, energy_type, 1, false);
            }
        })
    })
}

/// Used for attacks that can go directly to bench.
/// It will queue (via move_generation_stack) for the user to choose a pokemon to damage.
fn direct_damage(attack: &Attack, damage: u32, bench_only: bool) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        push_direct_damage_choices(state, action, &attack, damage, bench_only);
    })
}

/// Gigalith ex - Megaton Cannon: direct damage to a chosen opponent Pokémon, plus a card effect
/// left on the attacking Pokémon (e.g. "During your next turn, this Pokémon can't attack.").
fn direct_damage_and_self_card_effect(
    attack: &Attack,
    damage: u32,
    bench_only: bool,
    effect: CardEffect,
    duration: u8,
) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        state
            .get_active_mut(action.actor)
            .add_effect(effect.clone(), duration);
        push_direct_damage_choices(state, action, &attack, damage, bench_only);
    })
}

/// Queue the "pick which of your opponent's Pokémon takes the damage" decision.
fn push_direct_damage_choices(
    state: &mut State,
    action: &Action,
    attack: &Attack,
    damage: u32,
    bench_only: bool,
) {
    let opponent = (action.actor + 1) % 2;
    let view: &State = state;
    let choices: Vec<SimpleAction> = view
        .enumerate_in_play_pokemon(opponent)
        .filter(|(in_play_idx, _)| !bench_only || *in_play_idx != 0)
        .map(|(in_play_idx, pokemon)| {
            let coin_target = coin_damage_prevention(view, pokemon).is_some();
            queued_attack_damage_choice(action.actor, attack, damage, in_play_idx, coin_target)
        })
        .collect();
    if choices.is_empty() {
        return; // do nothing, since we use common_attack_mutation, turn should end, and no damage applied.
    }
    state.move_generation_stack.push((action.actor, choices));
}

fn delayed_spot_damage(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(0, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        let mut choices = Vec::new();
        for (in_play_idx, _) in state.enumerate_in_play_pokemon(opponent) {
            choices.push(SimpleAction::ScheduleDelayedSpotDamage {
                target_player: opponent,
                target_in_play_idx: in_play_idx,
                amount: damage,
                knock_out: false,
            });
        }
        if choices.is_empty() {
            return;
        }
        state.move_generation_stack.push((action.actor, choices));
    })
}

/// For attacks that can target opponent's Pokémon that have damage on them.
/// e.g. Decidueye ex's Pierce the Pain
fn direct_damage_if_damaged(attack: &Attack, damage: u32) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        let mut choices = Vec::new();
        for (in_play_idx, pokemon) in state.enumerate_in_play_pokemon(opponent) {
            // Only add as a target if the Pokémon has damage (remaining_hp < total_hp)
            if pokemon.is_damaged() {
                let coin_target = coin_damage_prevention(state, pokemon).is_some();
                choices.push(queued_attack_damage_choice(
                    action.actor,
                    &attack,
                    damage,
                    in_play_idx,
                    coin_target,
                ));
            }
        }
        if choices.is_empty() {
            return; // No valid targets - no damage applied
        }
        state.move_generation_stack.push((action.actor, choices));
    })
}

fn discard_all_energy_of_type_then_damage_any_opponent_pokemon(
    attack: &Attack,
    energy_type: EnergyType,
    damage: u32,
) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        // Count and discard all matching energy from the attacking Pokémon.
        let active = state.get_active(action.actor);
        let matching_count = active
            .attached_energy
            .iter()
            .filter(|e| **e == energy_type)
            .count();
        let to_discard = vec![energy_type; matching_count];
        state.discard_from_active(action.actor, &to_discard);

        // Create choices for which opponent's Pokémon to damage
        let opponent = (action.actor + 1) % 2;
        let mut choices = Vec::new();
        for (in_play_idx, pokemon) in state.enumerate_in_play_pokemon(opponent) {
            let coin_target = coin_damage_prevention(state, pokemon).is_some();
            choices.push(queued_attack_damage_choice(
                action.actor,
                &attack,
                damage,
                in_play_idx,
                coin_target,
            ));
        }
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

fn available_requested_energy_to_discard(
    active: &crate::models::PlayedCard,
    requested: &[EnergyType],
) -> Vec<EnergyType> {
    let mut remaining = active.attached_energy.clone();
    let mut actual = Vec::new();
    for energy in requested {
        if let Some(pos) = remaining.iter().position(|e| *e == *energy) {
            remaining.swap_remove(pos);
            actual.push(*energy);
        }
    }
    actual
}

fn discard_requested_energy_from_active_best_effort(
    state: &mut State,
    actor: usize,
    requested: &[EnergyType],
) {
    let actual = {
        let active = state.get_active(actor);
        available_requested_energy_to_discard(active, requested)
    };
    if !actual.is_empty() {
        state.discard_from_active(actor, &actual);
    }
}

/// Discard energy from the active (attacking) Pokémon.
fn self_energy_discard_attack(fixed_damage: u32, to_discard: Vec<EnergyType>) -> AttackOutcomes {
    active_damage_effect_doutcome(fixed_damage, move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);
    })
}

fn self_discard_energy_and_inflict_status(
    fixed_damage: u32,
    to_discard: Vec<EnergyType>,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(fixed_damage, move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);

        let opponent = (action.actor + 1) % 2;
        for condition in &conditions {
            state.apply_attack_status_condition(opponent, 0, *condition);
        }
    })
}

fn self_discard_energy_and_card_effect(
    fixed_damage: u32,
    to_discard: Vec<EnergyType>,
    effect: CardEffect,
    duration: u8,
) -> AttackOutcomes {
    active_damage_effect_doutcome(fixed_damage, move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);
        state
            .get_active_mut(action.actor)
            .add_effect(effect.clone(), duration);
    })
}

/// For attacks that deal damage and discard random energy from opponent's active Pokémon
fn damage_and_discard_energy(
    acting_player: usize,
    state: &State,
    damage: u32,
    discard_count: usize,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    if state.prevents_attack_effects(opponent, 0) {
        return active_damage_doutcome(damage);
    }
    weighted_attack_outcomes(random_discard_active_outcomes(
        state,
        opponent,
        damage,
        discard_count,
    ))
}

fn discard_opponent_active_tools_before_damage(damage: u32) -> AttackOutcomes {
    // The tool is discarded before damage is applied so that damage modifiers (e.g. weakness,
    // HP-based effects) see the post-discard board.
    AttackOutcomes::single(AttackOutcome::effect_then_damage(
        move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }
            if state.in_play_pokemon[opponent][0]
                .as_ref()
                .is_some_and(|pokemon| !pokemon.attached_tools.is_empty())
            {
                state.discard_all_tools(opponent, 0);
            }
        },
        vec![(damage, true, 0)],
    ))
}

fn discard_top_self_deck(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, |_, state, action| {
        if let Some(card) = state.decks[action.actor].draw() {
            state.discard_piles[action.actor].push(card);
        }
    })
}

fn tiered_coin_flip_damage(
    fixed_damage: u32,
    num_coins: usize,
    extra_damage_by_heads: Vec<u32>,
) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        let extra = extra_damage_by_heads.get(heads).copied().unwrap_or(0);
        active_damage_outcome(fixed_damage + extra)
    })
}

/// For attacks that deal damage and discard cards from the top of opponent's deck
fn damage_and_discard_opponent_deck(damage: u32, discard_count: usize) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;

        for _ in 0..discard_count {
            if let Some(card) = state.decks[opponent].draw() {
                state.discard_piles[opponent].push(card);
            } else {
                break; // No more cards to discard
            }
        }
    })
}

fn choose_as_f64(n: usize, k: usize) -> f64 {
    let k = k.min(n.saturating_sub(k));
    (1..=k).fold(1.0, |value, step| {
        value * (n - k + step) as f64 / step as f64
    })
}

/// Unique Energy-type multisets for choosing `count` physical attachments without replacement.
/// Equal-type physical copies collapse into one successor with its hypergeometric weight. The
/// returned Energy types use the engine's canonical type order; this models effect probabilities
/// and remaining type multiplicities, not a visible sequential discard order.
fn random_energy_multisets(energies: &[EnergyType], count: usize) -> Vec<(f64, Vec<EnergyType>)> {
    let count = count.min(energies.len());
    let mut counts = BTreeMap::<EnergyType, usize>::new();
    for energy in energies {
        *counts.entry(*energy).or_default() += 1;
    }
    let types = counts.into_iter().collect::<Vec<_>>();
    let denominator = choose_as_f64(energies.len(), count);
    let mut weighted = Vec::new();

    fn enumerate(
        types: &[(EnergyType, usize)],
        index: usize,
        remaining: usize,
        ways: f64,
        picked: &mut Vec<EnergyType>,
        denominator: f64,
        output: &mut Vec<(f64, Vec<EnergyType>)>,
    ) {
        if index == types.len() {
            if remaining == 0 {
                output.push((ways / denominator, picked.clone()));
            }
            return;
        }
        let (energy, available) = types[index];
        for take in 0..=available.min(remaining) {
            picked.extend(std::iter::repeat_n(energy, take));
            enumerate(
                types,
                index + 1,
                remaining - take,
                ways * choose_as_f64(available, take),
                picked,
                denominator,
                output,
            );
            picked.truncate(picked.len() - take);
        }
    }

    enumerate(
        &types,
        0,
        count,
        1.0,
        &mut Vec::new(),
        denominator,
        &mut weighted,
    );
    weighted
}

fn random_active_energy_multisets(
    state: &State,
    player: usize,
    count: usize,
) -> Vec<(f64, Vec<EnergyType>)> {
    let energies = state
        .maybe_get_active(player)
        .map(|pokemon| pokemon.attached_energy.as_slice())
        .unwrap_or_default();
    random_energy_multisets(energies, count)
}

fn discard_active_energy_outcome(
    damage: u32,
    player: usize,
    to_discard: Vec<EnergyType>,
) -> AttackOutcome {
    active_damage_effect_outcome(damage, move |_, state, _| {
        if !to_discard.is_empty() {
            state.discard_energy_from_in_play(player, 0, &to_discard);
        }
    })
}

fn random_discard_active_outcomes(
    state: &State,
    player: usize,
    damage: u32,
    count: usize,
) -> Vec<(f64, AttackOutcome)> {
    random_active_energy_multisets(state, player, count)
        .into_iter()
        .map(|(probability, to_discard)| {
            (
                probability,
                discard_active_energy_outcome(damage, player, to_discard),
            )
        })
        .collect()
}

fn weighted_attack_outcomes(weighted: Vec<(f64, AttackOutcome)>) -> AttackOutcomes {
    let (probabilities, outcomes) = weighted.into_iter().unzip();
    AttackOutcomes::from_parts(probabilities, outcomes)
}

fn vaporeon_hyper_whirlpool(acting_player: usize, state: &State, damage: u32) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let energies = state
        .maybe_get_active(opponent)
        .map(|pokemon| pokemon.attached_energy.clone())
        .unwrap_or_default();
    // Preserve the printed coin batch for Will and Victory Star, but do not forecast or sample an
    // Energy identity when the defender already makes that secondary effect impossible.
    if state.prevents_attack_effects(opponent, 0) {
        return AttackOutcomes::geometric_until_tails_saturated(energies.len(), |_| {
            active_damage_outcome(damage)
        })
        .expect("attached Energy count must fit the geometric saturation boundary");
    }
    AttackOutcomes::geometric_until_tails_saturated_weighted(energies.len(), move |heads| {
        random_energy_multisets(&energies, heads)
            .into_iter()
            .map(|(probability, to_discard)| {
                (
                    probability,
                    active_damage_effect_outcome(damage, move |_, state, action| {
                        let opponent = (action.actor + 1) % 2;
                        if state.prevents_attack_effects(opponent, 0) {
                            return;
                        }
                        if !to_discard.is_empty() {
                            state.discard_from_active(opponent, &to_discard);
                        }
                    }),
                )
            })
            .collect()
    })
    .expect("attached Energy count must fit the geometric saturation boundary")
}

/// For attacks that deal damage to opponent and also damage themselves
fn self_damage_attack(damage: u32, self_damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let active = state.get_active_mut(action.actor);
        active.apply_damage(self_damage);
    })
}

/// For attacks that deal damage and apply multiple status effects to opponent (e.g. Mega Venusaur Critical Bloom)
fn damage_multiple_status_attack(
    statuses: Vec<StatusCondition>,
    attack: &Attack,
) -> AttackOutcomes {
    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        for status in &statuses {
            state.apply_attack_status_condition(opponent, 0, *status);
        }
    })
}

/// For attacks that deal damage to opponent and apply multiple status effects to the attacker (e.g. Snorlax Collapse)
fn damage_and_self_multiple_status_attack(
    damage: u32,
    statuses: Vec<StatusCondition>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        for status in &statuses {
            state.apply_status_condition(action.actor, 0, *status);
        }
    })
}

/// For attacks that deal damage to opponent and apply multiple status effects to both
/// Active Pokémon (attacker and defender), e.g. Psyduck's Confusion Wave.
fn damage_and_both_active_multiple_status_attack(
    damage: u32,
    statuses: Vec<StatusCondition>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        for status in &statuses {
            state.apply_status_condition(action.actor, 0, *status);
            state.apply_attack_status_condition(opponent, 0, *status);
        }
    })
}

/// Draw cards and deal damage in the same attack.
fn draw_and_damage_outcome(damage: u32, amount: u8) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        state
            .move_generation_stack
            .push((action.actor, vec![SimpleAction::DrawCard { amount }]));
    })
}

/// Sinistea - Dual Draw. Both draws are part of the attack, not queued `DrawCard` actions, so the
/// opponent has nothing to decide and a bot's search can go past the attack: an Unknown card drawn
/// from the opponent's hidden deck stays Unknown in their hand.
fn each_player_draws_attack(damage: u32, amount: usize) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        for player in [action.actor, 1 - action.actor] {
            for _ in 0..amount {
                state.maybe_draw_card(player);
            }
        }
    })
}

/// Polteageist - Poltergeist: `damage_per_trainer` for each Trainer card in the opponent's hand, a
/// Fossil included (rules/01: an Item card). The look comes before the damage, so a card the
/// opponent draws for the Knock Out is not among those the attacker saw.
fn look_at_opponent_hand_damage_per_trainer(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    damage_per_trainer: u32,
) -> AttackOutcomes {
    let trainers = state.hands[1 - acting_player]
        .iter()
        .filter(|card| matches!(card, Card::Trainer(_)))
        .count() as u32;
    let cause = attack.title.clone();
    AttackOutcomes::single(AttackOutcome::effect_then_damage(
        move |_, state, action| {
            let opponent = 1 - action.actor;
            let cards = state.hands[opponent].clone();
            state
                .private_reveal_events
                .push(crate::state::PrivateRevealEvent {
                    viewer: action.actor,
                    zone_owner: opponent,
                    cause: cause.clone(),
                    kind: crate::state::PrivateRevealKind::WholeHand,
                    cards,
                });
        },
        vec![(trainers * damage_per_trainer, true, 0)],
    ))
}

/// Lechonk - Follow the Scent. On heads, one branch for each different card in the discard pile,
/// weighted by its copies, so every physical card is equally likely and the forecast has at most one
/// branch for each card there plus tails.
fn coin_flip_random_card_from_discard_to_hand(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let discard_pile = &state.discard_piles[acting_player];
    let mut copies: Vec<(&Card, usize)> = vec![];
    for card in discard_pile {
        match copies.iter_mut().find(|(seen, _)| *seen == card) {
            Some((_, count)) => *count += 1,
            None => copies.push((card, 1)),
        }
    }
    let hand_is_full = state.hands[acting_player].len() >= 10;
    AttackOutcomes::binomial_by_heads_weighted(1, |heads| {
        if heads == 0 || hand_is_full || copies.is_empty() {
            return vec![(1.0, active_damage_outcome(damage))];
        }
        copies
            .iter()
            .map(|&(card, count)| {
                let card = card.clone();
                let outcome = active_damage_effect_outcome(damage, move |_, state, action| {
                    let pile = &mut state.discard_piles[action.actor];
                    if let Some(idx) = pile.iter().position(|c| *c == card) {
                        let returned = pile.remove(idx);
                        state.hands[action.actor].push(returned);
                    }
                });
                (count as f64 / discard_pile.len() as f64, outcome)
            })
            .collect()
    })
    .expect("the cards of a discard pile should form a valid distribution")
}

fn heal_one_your_pokemon_attack(amount: u32) -> AttackOutcomes {
    AttackOutcomes::single_effect(move |_rng, state, action| {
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

fn heal_one_your_benched_pokemon_attack(amount: u32) -> AttackOutcomes {
    AttackOutcomes::single_effect(move |_rng, state, action| {
        let choices = state
            .enumerate_bench_pokemon(action.actor)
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

fn heal_all_your_pokemon_attack(damage: u32, heal: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        heal_all_pokemon(state, action.actor, heal);
    })
}

fn heal_all_pokemon(state: &mut State, player: usize, amount: u32) {
    state.heal_each_pokemon(player, amount, |_| true);
}

fn coin_flip_self_heal_attack(damage: u32, heal: u32) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, move |_, state, action| {
            state.heal_pokemon(action.actor, 0, heal);
        }),
        active_damage_outcome(damage),
    )
}

/// Generic attack that deals bonus damage if the Pokémon has enough energy of a specific type attached.
/// Used by attacks like Hydro Pump, Hydro Bazooka, and Blazing Beatdown.
fn extra_energy_attack(
    state: &State,
    attack: &Attack,
    required_extra_energy: Vec<EnergyType>,
    extra_damage: u32,
) -> AttackOutcomes {
    let pokemon = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .expect("Active Pokemon should be there if attacking");

    // Use the contains_energy hook to consider
    let cost_with_extra_energy = attack
        .energy_required
        .iter()
        .cloned()
        .chain(required_extra_energy.iter().cloned())
        .collect::<Vec<EnergyType>>();
    if contains_energy(
        pokemon,
        &cost_with_extra_energy,
        state,
        state.current_player,
    ) {
        active_damage_doutcome(attack.fixed_damage + extra_damage)
    } else {
        active_damage_doutcome(attack.fixed_damage)
    }
}

fn extra_damage_if_different_energy_types_attack(
    state: &State,
    base_damage: u32,
    minimum_types: usize,
    extra_damage: u32,
    all_in_play: bool,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let pokemon_in_scope: Vec<&PlayedCard> = if all_in_play {
        state
            .enumerate_in_play_pokemon(current_player)
            .map(|(_, pokemon)| pokemon)
            .collect()
    } else {
        vec![state.in_play_pokemon[current_player][0]
            .as_ref()
            .expect("Active Pokemon should be there if attacking")]
    };

    let distinct_energy_types = pokemon_in_scope
        .iter()
        .flat_map(|pokemon| pokemon.get_effective_attached_energy(state, current_player))
        .collect::<HashSet<_>>()
        .len();

    if distinct_energy_types >= minimum_types {
        active_damage_doutcome(base_damage + extra_damage)
    } else {
        active_damage_doutcome(base_damage)
    }
}

/// Exact successor-state forecast for pure damage that flips until the first tails. Every branch
/// below `saturation_heads` is explicit. The final symbolic branch represents every longer
/// concrete sequence, all of which are guaranteed to deal lethal damage (or be prevented in the
/// same way) after every finite reduction in the current state.
fn flip_until_tails_attack(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    base_damage: u32,
    damage_per_heads: u32,
) -> AttackOutcomes {
    assert!(
        damage_per_heads > 0,
        "flip-until-tails damage per heads must be positive"
    );
    let required_raw = crate::hooks::active_attack_damage_saturation_requirement(
        state,
        acting_player,
        DamageModifierContext {
            attack_name: Some(&attack.title),
            attack_effect: attack.effect.as_deref(),
        },
    );
    let extra_required = required_raw.saturating_sub(u64::from(base_damage));
    let per_head = u64::from(damage_per_heads);
    let saturation_heads_u64 =
        extra_required / per_head + if extra_required % per_head == 0 { 0 } else { 1 };
    let saturation_heads = usize::try_from(saturation_heads_u64)
        .expect("flip-until-tails saturation boundary does not fit usize");

    AttackOutcomes::geometric_until_tails_saturated(saturation_heads, move |heads| {
        let heads = u32::try_from(heads)
            .expect("flip-until-tails heads count does not fit the damage representation");
        let damage = heads
            .checked_mul(damage_per_heads)
            .and_then(|extra| base_damage.checked_add(extra))
            .expect("flip-until-tails raw damage overflowed u32");
        if damage == 0 {
            AttackOutcome::noop()
        } else {
            active_damage_outcome(damage)
        }
    })
    .unwrap_or_else(|error| panic!("cannot represent flip-until-tails damage forecast: {error:?}"))
}

fn self_heal_attack(heal: u32, attack: &Attack) -> AttackOutcomes {
    active_damage_effect_doutcome(attack.fixed_damage, move |_, state, action| {
        state.heal_pokemon(action.actor, 0, heal);
    })
}

/// Cradily's Stick and Absorb: damage, then heal the attacker and leave a `CardEffect` on the
/// chosen Active Pokémon (`opponent: true` → the Defending Pokémon).
fn self_heal_and_card_effect_attack(
    damage: u32,
    heal: u32,
    opponent: bool,
    effect: CardEffect,
    effect_duration: u8,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        state.heal_pokemon(action.actor, 0, heal);
        let target = if opponent {
            (action.actor + 1) % 2
        } else {
            action.actor
        };
        if let Some(pokemon) = state.in_play_pokemon[target][0].as_mut() {
            pokemon.add_effect(effect.clone(), effect_duration);
        }
    })
}

fn self_heal_if_stadium_in_play(state: &State, damage: u32, heal: u32) -> AttackOutcomes {
    if state.active_stadium.is_some() {
        active_damage_effect_doutcome(damage, move |_, state, action| {
            state.heal_pokemon(action.actor, 0, heal);
        })
    } else {
        active_damage_doutcome(damage)
    }
}

fn inflict_status_if_stadium_in_play(
    state: &State,
    damage: u32,
    status: StatusCondition,
) -> AttackOutcomes {
    if state.active_stadium.is_some() {
        active_damage_effect_doutcome(damage, move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            state.apply_attack_status_condition(opponent, 0, status);
        })
    } else {
        active_damage_doutcome(damage)
    }
}

/// For attacks that put this Pokémon to sleep and heal it (e.g. Slowpoke's Rest).
fn self_asleep_and_heal_attack(heal: u32, damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        state.apply_status_condition(action.actor, 0, StatusCondition::Asleep);
        state.heal_pokemon(action.actor, 0, heal);
    })
}

/// Wailord ex - Wondrous Waves: the attacking Pokémon recovers from all Special Conditions.
fn self_cure_status_conditions_attack(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        if let Some(attacker) = state.in_play_pokemon[action.actor][0].as_mut() {
            attacker.cure_status_conditions();
        }
    })
}

/// For attacks that flip coins and deal damage per head to each of the opponent's Benched Pokémon.
/// (e.g. Mega Slowbro ex's Laundry-Go-Round)
fn flip_coins_bench_damage_per_head(
    state: &State,
    fixed_damage: u32,
    num_coins: usize,
    bench_damage_per_head: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let bench_indices: Vec<usize> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(idx, _)| idx)
        .collect();
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        let bench_dmg = heads as u32 * bench_damage_per_head;
        let mut targets = vec![(fixed_damage, true, 0usize)];
        if bench_dmg > 0 {
            for &idx in &bench_indices {
                targets.push((bench_dmg, true, idx));
            }
        }
        AttackOutcome::damage(targets)
    })
}

fn damage_and_turn_effect_attack(
    damage: u32,
    effect: TurnEffect,
    effect_duration: u8,
) -> AttackOutcomes {
    let effect_clone = effect.clone();
    active_damage_effect_doutcome(damage, move |_, state, _| {
        state.add_turn_effect(effect_clone.clone(), effect_duration);
    })
}

/// Machamp's Goal-Saving Chop: an effect on the player, not on a Pokémon, so nothing on the Defending
/// Pokémon prevents it.
fn opponent_cant_get_points_next_turn(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, |_, state, action| {
        let player = (action.actor + 1) % 2;
        state.add_turn_effect(TurnEffect::NoPoints { player }, 1);
    })
}

fn damage_and_card_effect_attack(
    damage: u32,
    opponent: bool,
    effect: CardEffect,
    effect_duration: u8,
    coin_flip: bool,
) -> AttackOutcomes {
    let effect_on_target = move |_: &mut StdRng, state: &mut State, action: &Action| {
        let player = if opponent {
            (action.actor + 1) % 2
        } else {
            action.actor
        };
        if opponent && state.prevents_attack_effects(player, 0) {
            return;
        }
        let capacity_may_shrink = effect == CardEffect::NoAbilities;
        state
            .get_active_mut(player)
            .add_effect(effect.clone(), effect_duration);
        if capacity_may_shrink {
            state.discard_excess_tools(player, 0);
        }
    };

    if coin_flip {
        AttackOutcomes::binary_coin(
            active_damage_effect_outcome(damage, effect_on_target),
            active_damage_outcome(damage),
        )
    } else {
        active_damage_effect_doutcome(damage, effect_on_target)
    }
}

fn coin_flip_no_damage_or_damage_and_card_effect_attack(
    damage: u32,
    opponent: bool,
    effect: CardEffect,
    effect_duration: u8,
) -> AttackOutcomes {
    let effect_on_target = move |_: &mut StdRng, state: &mut State, action: &Action| {
        let player = if opponent {
            (action.actor + 1) % 2
        } else {
            action.actor
        };
        state
            .get_active_mut(player)
            .add_effect(effect.clone(), effect_duration);
    };

    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, effect_on_target),
        active_damage_outcome(0),
    )
}

/// Discard all energy from this Pokemon, into the discard pile like any other discard (rules/09: clearing the
/// Energy without adding it to `discard_energies` left Volkner, Flame Patch, Dragon's Blessing and the rest short).
fn damage_and_discard_all_energy(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let energies = state.get_active(action.actor).attached_energy.clone();
        state.discard_from_active(action.actor, &energies);
    })
}

fn damage_and_discard_random_energy(
    acting_player: usize,
    state: &State,
    damage: u32,
    count: usize,
) -> AttackOutcomes {
    weighted_attack_outcomes(random_discard_active_outcomes(
        state,
        acting_player,
        damage,
        count,
    ))
}

/// Entei's Strong Flare: flip a coin; if tails, discard `count` random Energy from the attacker.
fn coin_flip_tails_self_discard_random_energy(
    acting_player: usize,
    state: &State,
    damage: u32,
    count: usize,
) -> AttackOutcomes {
    AttackOutcomes::binary_coin_weighted(
        vec![(1.0, active_damage_outcome(damage))],
        random_discard_active_outcomes(state, acting_player, damage, count),
    )
    .expect("a finite Active Energy multiset must form a valid conditional distribution")
}

/// Oricorio's Kindle / Yveltal's Evil Crash: discard a random Energy from both Active Pokémon.
fn discard_random_energy_from_both_active(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let own = random_active_energy_multisets(state, acting_player, 1);
    let opposing = if state.prevents_attack_effects(opponent, 0) {
        vec![(1.0, Vec::new())]
    } else {
        random_active_energy_multisets(state, opponent, 1)
    };
    let mut weighted = Vec::new();
    for (own_probability, own_discard) in own {
        for (opposing_probability, opposing_discard) in &opposing {
            let own_discard = own_discard.clone();
            let opposing_discard = opposing_discard.clone();
            weighted.push((
                own_probability * opposing_probability,
                active_damage_effect_outcome(damage, move |_, state, _| {
                    if !own_discard.is_empty() {
                        state.discard_energy_from_in_play(acting_player, 0, &own_discard);
                    }
                    if !opposing_discard.is_empty() {
                        state.discard_energy_from_in_play(opponent, 0, &opposing_discard);
                    }
                }),
            ));
        }
    }
    weighted_attack_outcomes(weighted)
}

/// Dedenne's Electric Nibbling / Surskit's Firefighting: discard one Energy of a specific type
/// from the opponent's Active Pokémon (if it has one).
fn discard_type_energy_from_opponent_active(
    damage: u32,
    energy_type: EnergyType,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        let has_energy = state
            .get_active(opponent)
            .attached_energy
            .contains(&energy_type);
        if has_energy {
            state.discard_from_active(opponent, &[energy_type]);
        }
    })
}

/// Dudunsparce's Sudden Drilling: only if this Pokémon evolved (was played) this turn, discard
/// `count` random Energy from the opponent's Active Pokémon.
fn discard_opponent_active_energy_if_evolved_this_turn(
    acting_player: usize,
    state: &State,
    damage: u32,
    count: usize,
) -> AttackOutcomes {
    let evolved = state.in_play_pokemon[acting_player][0]
        .as_ref()
        .map(|p| p.played_this_turn)
        .unwrap_or(false);
    if !evolved {
        return active_damage_doutcome(damage);
    }
    let opponent = (acting_player + 1) % 2;
    if state.prevents_attack_effects(opponent, 0) {
        return active_damage_doutcome(damage);
    }
    weighted_attack_outcomes(random_discard_active_outcomes(
        state,
        opponent,
        damage,
        count,
    ))
}

/// Maushold's Triple Gnawing / Pidgeot's Twister / Mega Pidgeot ex's Giant Twister: flip
/// `num_coins` coins and discard one random Energy from the opponent's Active Pokémon per
/// heads. With `nothing_if_no_heads`, the zero-heads branch does nothing at all.
fn flip_coins_discard_opponent_energy_per_heads(
    acting_player: usize,
    state: &State,
    damage: u32,
    num_coins: usize,
    nothing_if_no_heads: bool,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let prevented = state.prevents_attack_effects(opponent, 0);
    AttackOutcomes::binomial_by_heads_weighted(num_coins, move |heads| {
        if heads == 0 {
            if nothing_if_no_heads {
                return vec![(1.0, AttackOutcome::noop())];
            }
            return vec![(1.0, active_damage_outcome(damage))];
        }
        if prevented {
            return vec![(1.0, active_damage_outcome(damage))];
        }
        random_discard_active_outcomes(state, opponent, damage, heads)
    })
    .expect("coin classes and finite Active Energy refinements must form a valid distribution")
}

/// Galvantula's Electric Shock: discard all Energy from the attacker and inflict the listed
/// Special Conditions on the opponent's Active Pokémon.
fn self_discard_all_energy_and_inflict_status(
    damage: u32,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let to_discard = state.get_active(action.actor).attached_energy.clone();
        state.discard_from_active(action.actor, &to_discard);
        let opponent = (action.actor + 1) % 2;
        for condition in &conditions {
            state.apply_attack_status_condition(opponent, 0, *condition);
        }
    })
}

/// Raging Bolt's Baneful Boom: discard all Energy from the attacker, then Knock Out the
/// opponent's Active Pokémon outright. This is a Knock Out effect rather than damage, so no
/// damage modifiers (weakness, reductions, prevention) apply; the shared catch-all knockout
/// pass then resolves the knockout and awards points.
fn self_discard_all_energy_knock_out_opponent_active() -> AttackOutcomes {
    AttackOutcomes::single_effect(move |_, state, action| {
        let to_discard = state.get_active(action.actor).attached_energy.clone();
        state.discard_from_active(action.actor, &to_discard);
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        if let Some(defender) = state.in_play_pokemon[opponent][0].as_mut() {
            defender.set_remaining_hp(0);
        }
    })
}

/// Gouging Fire's Scorching Interruption: damage, then let its player choose which
/// physical Energy to discard before attack retaliation and knockouts resolve.
fn self_discard_chosen_energy_and_card_effect(
    acting_player: usize,
    state: &State,
    damage: u32,
    count: usize,
    effect: CardEffect,
    duration: u8,
) -> AttackOutcomes {
    let choices = attack_discard_choices(&state.get_active(acting_player).attached_energy, count);
    active_damage_effect_doutcome(damage, move |_, state, _| {
        state.move_generation_stack.push((acting_player, choices.iter().cloned().map(|energies| {
            SimpleAction::ChooseAttackEnergyDiscard {
                energies,
                defensive_effect: Some((effect.clone(), duration)),
            }
        }).collect()));
    })
}

/// Rapid Strike Urshifu's Tornado Shot: discard the listed Energy from the attacker, and the
/// attack also does `bench_damage` to 1 of the opponent's Benched Pokémon (chosen).
fn self_discard_energy_and_choice_bench_damage(
    state: &State,
    attack: &Attack,
    active_damage: u32,
    to_discard: Vec<EnergyType>,
    bench_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let choices: Vec<_> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(in_play_idx, _)| {
            let targets = vec![
                (active_damage, opponent, 0),
                (bench_damage, opponent, in_play_idx),
            ];
            site_coin_gated_choice(
                state,
                attack,
                SimpleAction::ApplyDamage {
                    attacking_ref: (state.current_player, 0),
                    targets,
                    is_from_active_attack: true,
                },
            )
        })
        .collect();
    if choices.is_empty() {
        // No benched target: just deal the active damage and discard.
        return active_damage_effect_doutcome(active_damage, move |_, state, action| {
            discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);
        });
    }
    AttackOutcomes::single_effect(move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);
        state
            .move_generation_stack
            .push((action.actor, choices.clone()));
    })
}

/// Walking Wake's Sweeping Billow: deal all damage, then let its player choose
/// which physical Energy to discard before attack retaliation and knockouts resolve.
fn self_discard_chosen_energy_and_bench_damage(
    acting_player: usize,
    state: &State,
    active_damage: u32,
    count: usize,
    bench_damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let mut targets: Vec<(u32, bool, usize)> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(idx, _)| (bench_damage, true, idx))
        .collect();
    targets.push((active_damage, true, 0));
    let choices = attack_discard_choices(&state.get_active(acting_player).attached_energy, count);
    AttackOutcomes::single(AttackOutcome::damage_then_effect(targets, move |_, state, _| {
        state.move_generation_stack.push((acting_player, choices.iter().cloned().map(|energies| {
            SimpleAction::ChooseAttackEnergyDiscard { energies, defensive_effect: None }
        }).collect()));
    }))
}

/// Volcarona's Volcanic Ash: discard the listed Energy from the attacker, then deal `damage`
/// to 1 of the opponent's Pokémon (chosen, Active or Benched).
fn self_discard_energy_then_damage_any_opponent_pokemon(
    attack: &Attack,
    to_discard: Vec<EnergyType>,
    damage: u32,
) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);

        let opponent = (action.actor + 1) % 2;
        let mut choices = Vec::new();
        for (in_play_idx, pokemon) in state.enumerate_in_play_pokemon(opponent) {
            let coin_target = coin_damage_prevention(state, pokemon).is_some();
            choices.push(queued_attack_damage_choice(
                action.actor,
                &attack,
                damage,
                in_play_idx,
                coin_target,
            ));
        }
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Dewgong's Dual Blizzard: discard the listed Energy from the attacker, then deal `damage` to
/// each of 2 of the opponent's Pokémon (chosen, Active or Benched). With fewer than 2 in play the
/// one choice hits each of them (rules/04: an effect does as much as it can, as Oceanic Gift does
/// with one Benched Pokémon). Each choice is queued as Volcanic Ash's is, so a pair that includes
/// a Pokémon with a coin-flip damage Ability is the attack's own damage and that coin flips.
fn self_discard_energy_and_damage_two_opponent_pokemon(
    attack: &Attack,
    to_discard: Vec<EnergyType>,
    damage: u32,
) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        discard_requested_energy_from_active_best_effort(state, action.actor, &to_discard);

        let opponent = (action.actor + 1) % 2;
        let in_play: Vec<usize> = state
            .enumerate_in_play_pokemon(opponent)
            .map(|(in_play_idx, _)| in_play_idx)
            .collect();
        let mut picks: Vec<Vec<usize>> = Vec::new();
        if in_play.len() <= 2 {
            picks.push(in_play);
        } else {
            for i in 0..in_play.len() {
                for j in (i + 1)..in_play.len() {
                    picks.push(vec![in_play[i], in_play[j]]);
                }
            }
        }
        let mut choices = Vec::new();
        for pick in picks.into_iter().filter(|pick| !pick.is_empty()) {
            let targets: Vec<(u32, usize)> = pick.iter().map(|&idx| (damage, idx)).collect();
            let coin_target = any_coin_target(state, opponent, pick.iter().copied());
            choices.push(queued_attack_damage_targets_choice(
                action.actor,
                &attack,
                &targets,
                coin_target,
            ));
        }
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// All 8 basic Energy types ("[G], [R], [W], [L], [P], [F], [D], or [M]"), used by attacks that
/// pick one of them at random.
const BASIC_ENERGY_TYPES: [EnergyType; 8] = [
    EnergyType::Grass,
    EnergyType::Fire,
    EnergyType::Water,
    EnergyType::Lightning,
    EnergyType::Psychic,
    EnergyType::Fighting,
    EnergyType::Darkness,
    EnergyType::Metal,
];

/// Sableye's Jeweled Gift: expose the printed random Energy type as eight uniform forecast
/// successors, then leave the Benched Pokémon target as the existing explicit player choice.
fn attach_random_basic_energy_from_zone_to_bench(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    if state.enumerate_bench_pokemon(acting_player).next().is_none() {
        return active_damage_doutcome(damage);
    }

    let outcomes: Vec<AttackOutcome> = BASIC_ENERGY_TYPES.into_iter()
        .map(|energy_type| {
            active_damage_effect_outcome(damage, move |_, state, action| {
                let choices: Vec<SimpleAction> = state
                    .enumerate_bench_pokemon(action.actor)
                    .map(|(in_play_idx, _)| SimpleAction::Attach {
                        attachments: vec![(1, energy_type, in_play_idx)],
                        is_turn_energy: false,
                    })
                    .collect();
                if !choices.is_empty() {
                    state.move_generation_stack.push((action.actor, choices));
                }
            })
        })
        .collect();
    AttackOutcomes::from_parts(vec![1.0 / outcomes.len() as f64; outcomes.len()], outcomes)
}

/// Uxie's Mind Boost: take an Energy of `energy_type` from your Energy Zone and attach it to
/// 1 of your in-play Pokémon with one of the listed names (chosen).
fn attach_energy_from_zone_to_pokemon_named(
    damage: u32,
    energy_type: EnergyType,
    names: Vec<String>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let choices: Vec<SimpleAction> = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(_, pokemon)| names.contains(&pokemon.get_name()))
            .map(|(in_play_idx, _)| SimpleAction::Attach {
                attachments: vec![(1, energy_type, in_play_idx)],
                is_turn_energy: false,
            })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Smeargle's Splatter Coating: expose the independent attached-Energy and replacement-type
/// choices as `8 * attached_energy_count` uniform forecast successors.
fn change_random_opponent_active_energy_type(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    if state.prevents_attack_effects(opponent, 0) {
        return active_damage_doutcome(damage);
    }
    let Some(defender) = state.in_play_pokemon[opponent][0].as_ref() else {
        return active_damage_doutcome(damage);
    };
    let energy_count = defender.attached_energy.len();
    if energy_count == 0 {
        return active_damage_doutcome(damage);
    }

    let outcomes: Vec<AttackOutcome> = (0..energy_count)
        .flat_map(|energy_idx| {
            BASIC_ENERGY_TYPES.into_iter()
                .map(move |new_type| {
                    active_damage_effect_outcome(damage, move |_, state, action| {
                        let opponent = (action.actor + 1) % 2;
                        if state.prevents_attack_effects(opponent, 0) {
                            return;
                        }
                        let Some(defender) = state.in_play_pokemon[opponent][0].as_mut() else {
                            return;
                        };
                        // Damage resolution retains the defender and its Energy until post-damage
                        // effects run; `get_mut` also keeps the captured branch safe if reused on a
                        // state whose attached-Energy vector is unexpectedly shorter.
                        if let Some(energy) = defender.attached_energy.get_mut(energy_idx) {
                            *energy = new_type;
                        }
                    })
                })
        })
        .collect();
    AttackOutcomes::from_parts(vec![1.0 / outcomes.len() as f64; outcomes.len()], outcomes)
}

/// Porygon-Z's Buggy Beam: expose one uniform deterministic forecast successor for each printed
/// basic Energy type.
fn change_opponent_next_generated_energy_type(damage: u32) -> AttackOutcomes {
    let outcomes: Vec<AttackOutcome> = BASIC_ENERGY_TYPES.into_iter()
        .map(|new_type| {
            active_damage_effect_outcome(damage, move |_, state, action| {
                let opponent = (action.actor + 1) % 2;
                state.energy_zone[opponent].next = Some(new_type);
            })
        })
        .collect();
    AttackOutcomes::from_parts(vec![1.0 / outcomes.len() as f64; outcomes.len()], outcomes)
}

/// Swanna's Feathery Cyclone (`count: None` = all Energy) / Regice's Reflect Energy
/// (`count: Some(n)` = `n` randomly chosen Energy): move Energy from the attacker to 1 of your
/// Benched Pokémon (chosen). The moved set may mix types, so this uses `MoveEnergies`.
fn move_energies_to_bench(
    acting_player: usize,
    state: &State,
    attack: &Attack,
    count: Option<usize>,
) -> AttackOutcomes {
    let active = state.get_active(acting_player);
    if active.attached_energy.is_empty()
        || state
            .enumerate_bench_pokemon(acting_player)
            .next()
            .is_none()
    {
        return active_damage_doutcome(attack.fixed_damage);
    }

    let weighted_moves = match count {
        None => vec![(1.0, active.attached_energy.clone())],
        Some(count) => random_active_energy_multisets(state, acting_player, count),
    };
    let weighted = weighted_moves
        .into_iter()
        .map(|(probability, to_move)| {
            (
                probability,
                active_damage_effect_outcome(attack.fixed_damage, move |_, state, _| {
                    if to_move.is_empty() {
                        return;
                    }
                    let choices: Vec<SimpleAction> = state
                        .enumerate_bench_pokemon(acting_player)
                        .map(|(to_idx, _)| SimpleAction::MoveEnergies {
                            from_in_play_idx: 0,
                            to_in_play_idx: to_idx,
                            energies: to_move.clone(),
                        })
                        .collect();
                    if !choices.is_empty() {
                        state.move_generation_stack.push((acting_player, choices));
                    }
                }),
            )
        })
        .collect();
    weighted_attack_outcomes(weighted)
}

/// For attacks that discard all energy of a specific type after dealing damage.
fn discard_all_energy_of_type_attack(damage: u32, energy_type: EnergyType) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        // Collect all energy of the specified type from the active Pokémon
        let to_discard: Vec<EnergyType> = state
            .get_active(action.actor)
            .attached_energy
            .iter()
            .filter(|&&e| e == energy_type)
            .copied()
            .collect();

        // Use the state method to properly discard energies
        state.discard_from_active(action.actor, &to_discard);
    })
}

/// Mega Rayquaza ex - Mega Burst: discard every Energy of `energy_types` from the attacking
/// Pokémon and deal `damage_per_energy` for each Energy discarded in this way.
fn discard_all_energy_of_types_damage_per_discarded_attack(
    state: &State,
    energy_types: Vec<EnergyType>,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let matching_count = state
        .get_active(state.current_player)
        .attached_energy
        .iter()
        .filter(|e| energy_types.contains(e))
        .count() as u32;

    active_damage_effect_doutcome(
        matching_count * damage_per_energy,
        move |_, state, action| {
            let to_discard: Vec<EnergyType> = state
                .get_active(action.actor)
                .attached_energy
                .iter()
                .filter(|e| energy_types.contains(e))
                .copied()
                .collect();
            state.discard_from_active(action.actor, &to_discard);
        },
    )
}

fn discard_random_global_energy_attack(
    acting_player: usize,
    state: &State,
    fixed_damage: u32,
    count: usize,
    own_side_only: bool,
) -> AttackOutcomes {
    // Damage and its immediate hooks do not move Energy before this post-damage effect runs:
    // Bouncy Body and Dark Pendant only queue later choices. Therefore the forecast-time pool is
    // also the pool seen by the effect, while the returned mutations still preserve the engine's
    // damage -> effect -> knockout ordering.
    let players: &[usize] = if own_side_only {
        std::slice::from_ref(&acting_player)
    } else {
        &[0, 1]
    };
    let mut grouped = BTreeMap::<(usize, usize, EnergyType), usize>::new();
    for &player in players {
        for (in_play_idx, pokemon) in state.enumerate_in_play_pokemon(player) {
            for &energy in &pokemon.attached_energy {
                *grouped.entry((player, in_play_idx, energy)).or_default() += 1;
            }
        }
    }
    let groups = grouped.into_iter().collect::<Vec<_>>();
    let total_energy = groups.iter().map(|(_, available)| *available).sum::<usize>();
    let discard_count = count.min(total_energy);
    let denominator = choose_as_f64(total_energy, discard_count);
    let mut selections = Vec::<(f64, Vec<((usize, usize, EnergyType), usize)>)>::new();

    fn enumerate_global_energy_discards(
        groups: &[((usize, usize, EnergyType), usize)],
        index: usize,
        remaining: usize,
        ways: f64,
        selected: &mut Vec<((usize, usize, EnergyType), usize)>,
        denominator: f64,
        output: &mut Vec<(f64, Vec<((usize, usize, EnergyType), usize)>)>,
    ) {
        if index == groups.len() {
            if remaining == 0 {
                output.push((ways / denominator, selected.clone()));
            }
            return;
        }
        let (key, available) = groups[index];
        for take in 0..=available.min(remaining) {
            if take > 0 {
                selected.push((key, take));
            }
            enumerate_global_energy_discards(
                groups,
                index + 1,
                remaining - take,
                ways * choose_as_f64(available, take),
                selected,
                denominator,
                output,
            );
            if take > 0 {
                selected.pop();
            }
        }
    }

    enumerate_global_energy_discards(
        &groups,
        0,
        discard_count,
        1.0,
        &mut Vec::new(),
        denominator,
        &mut selections,
    );

    let (probabilities, outcomes): (Vec<_>, Vec<_>) = selections
        .into_iter()
        .map(|(probability, selected)| {
            let outcome = active_damage_effect_outcome(
                fixed_damage,
                move |_, state, action| {
                    for ((player, in_play_idx, energy), amount) in &selected {
                        // Prevention does not change which physical Energy the random effect
                        // selected; it only stops an opponent's attack effect from removing the
                        // selected Energy from this protected Pokémon.
                        if *player != action.actor
                            && state.prevents_attack_effects(*player, *in_play_idx)
                        {
                            continue;
                        }
                        let to_discard = vec![*energy; *amount];
                        state.discard_energy_from_in_play(*player, *in_play_idx, &to_discard);
                    }
                },
            );
            (probability, outcome)
        })
        .unzip();
    AttackOutcomes::from_parts(probabilities, outcomes)
}

fn also_bench_damage(
    state: &State,
    opponent: bool,
    active_damage: u32,
    bench_damage: u32,
    must_have_energy: bool,
) -> AttackOutcomes {
    let player = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let mut targets: Vec<(u32, bool, usize)> = state
        .enumerate_bench_pokemon(player)
        .filter(|(_, pokemon)| {
            if must_have_energy {
                !pokemon.attached_energy.is_empty()
            } else {
                true
            }
        })
        .map(|(idx, _)| (bench_damage, opponent, idx))
        .collect();
    targets.push((active_damage, true, 0)); // Opponent's Active Pokémon is always index 0
    damage_effect_doutcome(targets, |_, _, _| {})
}

/// Deals the same damage to all of opponent's Pokémon (active and bench) - like Spiritomb/Clawitzer
fn damage_all_opponent_pokemon(state: &State, damage: u32) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    // Collect all opponent's Pokémon (active at index 0, plus bench)
    let targets: Vec<(u32, bool, usize)> = state
        .enumerate_in_play_pokemon(opponent)
        .map(|(idx, _)| (damage, true, idx))
        .collect();
    damage_effect_doutcome(targets, |_, _, _| {})
}

fn extra_damage_if_self_hp_at_most(
    state: &State,
    base: u32,
    threshold: u32,
    extra: u32,
) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    if attacker.get_remaining_hp() <= threshold {
        active_damage_doutcome(base + extra)
    } else {
        active_damage_doutcome(base)
    }
}

fn extra_damage_if_opponent_hp_more_than_self(
    state: &State,
    base: u32,
    extra: u32,
) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    let opponent = state.get_active((state.current_player + 1) % 2);
    if opponent.get_remaining_hp() > attacker.get_remaining_hp() {
        active_damage_doutcome(base + extra)
    } else {
        active_damage_doutcome(base)
    }
}

fn extra_damage_if_opponent_active_has_ability(
    state: &State,
    base: u32,
    extra: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let opponent_active = state.get_active(opponent);
    let has_ability = has_any_in_play_ability(state, opponent_active);
    active_damage_doutcome(if has_ability { base + extra } else { base })
}

fn extra_damage_per_opponent_pokemon_with_ability(
    state: &State,
    base: u32,
    damage_per: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let ability_count = state
        .enumerate_in_play_pokemon(opponent)
        .filter(|(_, pokemon)| has_any_in_play_ability(state, pokemon))
        .count() as u32;
    active_damage_doutcome(base + damage_per * ability_count)
}

fn extra_damage_if_hurt(
    state: &State,
    base: u32,
    extra: u32,
    opponent: bool,
    benched: bool,
) -> AttackOutcomes {
    let target = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let any_hurt = if benched {
        state
            .enumerate_bench_pokemon(target)
            .any(|(_, pokemon)| pokemon.is_damaged())
    } else {
        state.get_active(target).is_damaged()
    };
    if any_hurt {
        active_damage_doutcome(base + extra)
    } else {
        active_damage_doutcome(base)
    }
}

fn less_damage_if_self_hurt(state: &State, base: u32, reduction: u32) -> AttackOutcomes {
    let damage = if state.get_active(state.current_player).is_damaged() {
        base.saturating_sub(reduction)
    } else {
        base
    };
    active_damage_doutcome(damage)
}

fn extra_damage_if_undamaged(state: &State, base: u32, extra: u32) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    if attacker.is_damaged() {
        active_damage_doutcome(base)
    } else {
        active_damage_doutcome(base + extra)
    }
}

/// Vespiquen ex - Chase Order: the attacker may discard 1 of its Benched Basic Pokémon of the
/// given type to boost the damage. The choice is queued as a single action per option so that the
/// boosted damage is applied in one go (damage modifiers must not run twice).
fn optional_discard_benched_basic_for_extra_damage(
    state: &State,
    attack: &Attack,
    base_damage: u32,
    energy_type: EnergyType,
    extra_damage: u32,
) -> AttackOutcomes {
    if benched_basic_indices_of_type(state, state.current_player, energy_type).is_empty() {
        return active_damage_doutcome(base_damage);
    }

    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        // Without the discard: the damage is queued, and takes the coin-flipping path when the
        // opponent's Active has a coin-flip damage Ability. The discard choices queue theirs in
        // `apply_action.rs`, through `discard_then_damage_choice`.
        let coin_target = state.in_play_pokemon[opponent][0]
            .as_ref()
            .is_some_and(|pokemon| coin_damage_prevention(state, pokemon).is_some());
        let mut choices = vec![queued_attack_damage_choice(
            action.actor,
            &attack,
            base_damage,
            0,
            coin_target,
        )];
        choices.extend(
            benched_basic_indices_of_type(state, action.actor, energy_type)
                .into_iter()
                .map(|in_play_idx| SimpleAction::DiscardOwnBenchedThenDamage {
                    in_play_idxs: vec![in_play_idx],
                    damage: base_damage + extra_damage,
                }),
        );
        state.move_generation_stack.push((action.actor, choices));
    })
}

fn benched_basic_indices_of_type(
    state: &State,
    player: usize,
    energy_type: EnergyType,
) -> Vec<usize> {
    state
        .enumerate_bench_pokemon(player)
        .filter(|(_, pokemon)| {
            pokemon.card.is_basic() && state.pokemon_is_type(pokemon, energy_type)
        })
        .map(|(in_play_idx, _)| in_play_idx)
        .collect()
}

fn extra_damage_if_stage2_on_bench(state: &State, base: u32, extra: u32) -> AttackOutcomes {
    let has_stage2 = state
        .enumerate_bench_pokemon(state.current_player)
        .any(|(_, p)| get_stage(p) == 2);
    if has_stage2 {
        active_damage_doutcome(base + extra)
    } else {
        active_damage_doutcome(base)
    }
}

fn extra_damage_if_pokemon_on_bench(
    state: &State,
    base: u32,
    pokemon_name: &str,
    extra: u32,
) -> AttackOutcomes {
    let has_pokemon_on_bench = state
        .enumerate_bench_pokemon(state.current_player)
        .any(|(_, p)| p.get_name() == pokemon_name);
    if has_pokemon_on_bench {
        active_damage_doutcome(base + extra)
    } else {
        active_damage_doutcome(base)
    }
}

fn damage_equal_to_self_damage(state: &State) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    let damage = attacker.get_damage_counters();
    active_damage_doutcome(damage)
}

fn extra_damage_equal_to_self_damage(state: &State, base_damage: u32) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    let self_damage = attacker.get_damage_counters();
    active_damage_doutcome(base_damage + self_damage)
}

fn extra_damage_per_energy_type(
    state: &State,
    base_damage: u32,
    damage_per_type: u32,
) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    let energies = attacker.get_effective_attached_energy(state, state.current_player);
    let mut seen = std::collections::HashSet::new();
    for e in &energies {
        seen.insert(*e);
    }
    let damage = base_damage + (seen.len() as u32) * damage_per_type;
    active_damage_doutcome(damage)
}

fn extra_damage_per_energy(
    state: &State,
    base_damage: u32,
    opponent: bool,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let target = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let target_active = state.get_active(target);
    let damage = base_damage
        + (target_active
            .get_effective_attached_energy(state, target)
            .len() as u32)
            * damage_per_energy;
    active_damage_doutcome(damage)
}

fn extra_damage_per_retreat_cost(
    state: &State,
    base_damage: u32,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let opponent_active = state.get_active(opponent);
    let retreat_cost = crate::hooks::get_retreat_cost_for_player(state, opponent, opponent_active);
    let damage = base_damage + (retreat_cost.len() as u32) * damage_per_energy;
    active_damage_doutcome(damage)
}

fn damage_per_energy_all(
    state: &State,
    base_damage: u32,
    opponent: bool,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let target = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let total_energy: u32 = state.in_play_pokemon[target]
        .iter()
        .flatten()
        .map(|pokemon| pokemon.get_effective_attached_energy(state, target).len() as u32)
        .sum();
    let damage = base_damage + total_energy * damage_per_energy;
    active_damage_doutcome(damage)
}

/// Choose 1 of the opponent's Pokémon; deal damage_per_energy × (energy on that Pokémon).
fn damage_to_any_opponent_per_target_energy(attack: &Attack, damage_per_energy: u32) -> AttackOutcomes {
    let attack = attack.clone();
    active_damage_effect_doutcome(0, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        let choices: Vec<SimpleAction> = state
            .enumerate_in_play_pokemon(opponent)
            .map(|(in_play_idx, pokemon)| {
                let energy_count = pokemon.attached_energy.len() as u32;
                let damage = energy_count * damage_per_energy;
                let coin_target = coin_damage_prevention(state, pokemon).is_some();
                queued_attack_damage_choice(action.actor, &attack, damage, in_play_idx, coin_target)
            })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Damage per specific energy type attached to self (e.g., Genesect's Metal Blast)
fn extra_damage_per_specific_energy(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let active = state.get_active(state.current_player);
    let matching_energy_count = active
        .attached_energy
        .iter()
        .filter(|e| **e == energy_type)
        .count() as u32;
    let damage = base_damage + matching_energy_count * damage_per_energy;
    active_damage_doutcome(damage)
}

/// Extra damage per specific energy type across all your Pokémon (e.g., Mega Diancie ex's Brilliant Storm)
fn extra_damage_per_specific_energy_all_yours(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    damage_per_energy: u32,
) -> AttackOutcomes {
    let matching_energy_count: u32 = state.in_play_pokemon[state.current_player]
        .iter()
        .flatten()
        .flat_map(|pokemon| pokemon.attached_energy.iter())
        .filter(|e| **e == energy_type)
        .count() as u32;
    let damage = base_damage + matching_energy_count * damage_per_energy;
    active_damage_doutcome(damage)
}

/// Medicham's "Psykick" / Mega Medicham ex's "Chakra Fist": extra damage if the attacking active
/// Pokémon has any Energy of `energy_type` attached.
fn extra_damage_if_self_has_type_energy(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    extra_damage: u32,
) -> AttackOutcomes {
    let has_energy = state
        .get_active(state.current_player)
        .attached_energy
        .contains(&energy_type);
    if has_energy {
        active_damage_doutcome(base_damage + extra_damage)
    } else {
        active_damage_doutcome(base_damage)
    }
}

fn extra_damage_if_type_energy_in_play_attack(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    minimum_count: usize,
    extra_damage: u32,
) -> AttackOutcomes {
    let total_in_play_type_energy: usize = state
        .enumerate_in_play_pokemon(state.current_player)
        .map(|(_, pokemon)| {
            pokemon
                .attached_energy
                .iter()
                .filter(|energy| **energy == energy_type)
                .count()
        })
        .sum();

    if total_in_play_type_energy >= minimum_count {
        active_damage_doutcome(base_damage + extra_damage)
    } else {
        active_damage_doutcome(base_damage)
    }
}

fn extra_damage_if_stadium_in_play(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    if state.active_stadium.is_some() {
        active_damage_doutcome(base_damage + extra_damage)
    } else {
        active_damage_doutcome(base_damage)
    }
}

fn extra_damage_if_opponent_is_ex(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let opponent_active = state.get_active(opponent);
    let damage = if opponent_active.card.is_ex() {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn extra_damage_if_defender_type(
    state: &State,
    base_damage: u32,
    energy_types: &[EnergyType],
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let opponent_active = state.get_active(opponent);
    let matches = energy_types
        .iter()
        .any(|energy_type| state.pokemon_is_type(opponent_active, *energy_type));
    let damage = if matches {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Extra damage depending on the opponent's Active Pokémon's stage. `evolution: false` → Basic
/// (fossils count as Basic); `evolution: true` → Evolution Pokémon.
fn extra_damage_if_defender_stage(
    state: &State,
    base_damage: u32,
    evolution: bool,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let stage = get_stage(state.get_active(opponent));
    let matches = if evolution {
        stage > BASIC_STAGE
    } else {
        stage == BASIC_STAGE
    };
    let damage = if matches {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Seviper's Fateful Fang: extra damage if the opponent's Active Pokémon has this exact name.
fn extra_damage_if_defender_named(
    state: &State,
    base_damage: u32,
    name: &str,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let damage = if state.get_active(opponent).get_name() == name {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn extra_damage_if_defender_name_contains(
    state: &State,
    base_damage: u32,
    substring: &str,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let damage = if state.get_active(opponent).get_name().contains(substring) {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn extra_damage_per_opponent_special_condition(
    state: &State,
    base_damage: u32,
    damage_per_condition: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let defender = state.get_active(opponent);
    let condition_count = [
        StatusCondition::Asleep,
        StatusCondition::Burned,
        StatusCondition::Confused,
        StatusCondition::Paralyzed,
        StatusCondition::Poisoned,
    ]
    .into_iter()
    .filter(|condition| defender.has_status(*condition))
    .count() as u32;
    active_damage_doutcome(base_damage + damage_per_condition * condition_count)
}

fn extra_damage_if_tool_attached(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
    opponent: bool,
) -> AttackOutcomes {
    let target = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let damage = if state.get_active(target).has_tool_attached() {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn damage_per_own_tool_attached(state: &State, damage_per: u32) -> AttackOutcomes {
    let current_player = state.current_player;
    let tool_count = state
        .enumerate_in_play_pokemon(current_player)
        .map(|(_, pokemon)| pokemon.attached_tools.len() as u32)
        .sum::<u32>();
    active_damage_doutcome(damage_per * tool_count)
}

/// The vengeance family: "If any of your (\[type\]) Pokémon were Knocked Out by damage from an
/// attack during your opponent's last turn, ...". When the condition holds the attack deals
/// `extra_damage` more and inflicts `conditions` on the opponent's Active Pokémon.
fn extra_damage_if_knocked_out_last_turn_attack(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
    energy_type: Option<EnergyType>,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    let triggered = match energy_type {
        None => state.knocked_out_by_opponent_attack_last_turn,
        Some(energy_type) => state
            .knocked_out_types_by_opponent_attack_last_turn
            .contains(&energy_type),
    };
    if !triggered {
        return active_damage_doutcome(base_damage);
    }
    if conditions.is_empty() {
        return active_damage_doutcome(base_damage + extra_damage);
    }
    active_damage_effect_doutcome(base_damage + extra_damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        for condition in &conditions {
            state.apply_attack_status_condition(opponent, 0, *condition);
        }
    })
}

fn extra_damage_if_attack_used_during_own_last_turn(
    state: &State,
    base_damage: u32,
    attack_name: &str,
    extra_damage: u32,
) -> AttackOutcomes {
    let damage = if state.used_attack_during_own_last_turn(state.current_player, attack_name) {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn damage_per_attack_used_this_game(
    state: &State,
    attack_name: &str,
    damage_per_use: u32,
) -> AttackOutcomes {
    let uses = state.count_attack_used_this_game(state.current_player, attack_name);
    active_damage_doutcome(damage_per_use * uses)
}

/// Kingambit's Overlord's Blade: base damage plus `damage_per_ko` for every own Pokémon lost so
/// far this game.
fn extra_damage_per_own_knockout_this_game(
    state: &State,
    base_damage: u32,
    damage_per_ko: u32,
) -> AttackOutcomes {
    let own_kos = state.count_own_knockouts_this_game(state.current_player);
    active_damage_doutcome(base_damage + damage_per_ko * own_kos)
}

/// Ludicolo / Luvdisc / Grumpig: extra damage if the chosen player's hand size is exactly one of
/// `counts`.
fn extra_damage_if_hand_size_in(
    state: &State,
    base_damage: u32,
    counts: &[u32],
    opponent: bool,
    extra_damage: u32,
) -> AttackOutcomes {
    let target = if opponent {
        (state.current_player + 1) % 2
    } else {
        state.current_player
    };
    let hand_size = state.hands[target].len() as u32;
    let damage = if counts.contains(&hand_size) {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Tyrantrum's Tyrannical Fang: extra damage if you have fewer Pokémon in play than your opponent.
fn extra_damage_if_fewer_pokemon_in_play(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;
    let own_count = state.enumerate_in_play_pokemon(current_player).count();
    let opponent_count = state.enumerate_in_play_pokemon(opponent).count();
    let damage = if own_count < opponent_count {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Buzzwole's Ground Beat: extra damage if the opponent has gotten exactly `points` points.
fn extra_damage_if_opponent_points_exactly(
    state: &State,
    base_damage: u32,
    points: u8,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let damage = if state.points[opponent] == points {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Scrafty's Crush the Weak: extra damage if this Pokémon has more Energy attached than the
/// opponent's Active Pokémon.
fn extra_damage_if_more_energy_than_defender(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;
    let own_energy = state
        .get_active(current_player)
        .get_effective_attached_energy(state, current_player)
        .len();
    let opponent_energy = state
        .get_active(opponent)
        .get_effective_attached_energy(state, opponent)
        .len();
    let damage = if own_energy > opponent_energy {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Enamorus's Smitten Strike: extra damage if this Pokémon and the opponent's Active Pokémon each
/// have at least `minimum_each` Energy of one common type attached.
fn extra_damage_if_shared_energy_type(
    state: &State,
    base_damage: u32,
    minimum_each: usize,
    extra_damage: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;
    let own_energy = state
        .get_active(current_player)
        .get_effective_attached_energy(state, current_player);
    let opponent_energy = state
        .get_active(opponent)
        .get_effective_attached_energy(state, opponent);
    let count_of = |energies: &[EnergyType], energy_type: EnergyType| {
        energies.iter().filter(|e| **e == energy_type).count()
    };
    let shared = own_energy
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .any(|energy_type| {
            count_of(&own_energy, energy_type) >= minimum_each
                && count_of(&opponent_energy, energy_type) >= minimum_each
        });
    let damage = if shared {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Ting-Lu's Arrogant Impact: "If this Pokémon's remaining HP is N or less, this attack does
/// nothing."
fn no_damage_if_self_hp_at_most(state: &State, base_damage: u32, threshold: u32) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    if attacker.get_remaining_hp() <= threshold {
        active_damage_doutcome(0)
    } else {
        active_damage_doutcome(base_damage)
    }
}

/// Flutter Mane's Hexing Flight: "If this Pokémon didn't move from the Bench to the Active Spot
/// this turn, this attack does nothing."
fn no_damage_unless_moved_from_bench(state: &State, base_damage: u32) -> AttackOutcomes {
    let moved = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .map(|p| p.moved_to_active_this_turn)
        .unwrap_or(false);
    if moved {
        active_damage_doutcome(base_damage)
    } else {
        active_damage_doutcome(0)
    }
}

/// Bronzong's Psychic Resonance: extra damage if the opponent has any Pokémon of this type in
/// play (Active or Bench).
fn extra_damage_if_opponent_has_type_in_play(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let has_type = state
        .enumerate_in_play_pokemon(opponent)
        .any(|(_, pokemon)| state.pokemon_is_type(pokemon, energy_type));
    let damage = if has_type {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Wobbuffet's Reply Strongly: extra damage if this Pokémon was damaged by an attack during the
/// opponent's last turn while it was in the Active Spot.
fn extra_damage_if_damaged_by_attack_last_turn(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let damaged = state
        .get_active(state.current_player)
        .damaged_by_attack_while_active_last_turn;
    let damage = if damaged {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn extra_damage_if_moved_from_bench_attack(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let moved = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .map(|p| p.moved_to_active_this_turn)
        .unwrap_or(false);
    let damage = if moved {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Alolan Raichu - Zip-Zap Surfing: `damage_multiple_status_attack` if the attacker moved from the
/// Bench to the Active Spot this turn, else just the printed damage.
fn inflict_status_if_moved_from_bench_attack(
    state: &State,
    attack: &Attack,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    if state
        .get_active(state.current_player)
        .moved_to_active_this_turn
    {
        damage_multiple_status_attack(conditions, attack)
    } else {
        active_damage_doutcome(attack.fixed_damage)
    }
}

fn extra_damage_if_evolved_this_turn_attack(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
    evolved_from: Option<&str>,
) -> AttackOutcomes {
    let evolved = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .map(|p| {
            p.played_this_turn
                && evolved_from.is_none_or(|required_name| {
                    p.cards_behind
                        .last()
                        .is_some_and(|previous_stage| previous_stage.get_name() == required_name)
                })
        })
        .unwrap_or(false);
    let damage = if evolved {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn knock_back_attack(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        let mut choices = Vec::new();
        for (in_play_idx, _) in state.enumerate_bench_pokemon(opponent) {
            choices.push(SimpleAction::Activate {
                player: opponent,
                in_play_idx,
            });
        }
        if choices.is_empty() {
            return; // No benched pokemon to knock back
        }
        state.move_generation_stack.push((opponent, choices));
    })
}

/// Deal the attack's printed damage and, on heads, discard a random Energy from the opponent's
/// Active Pokémon. Shared by the several Crunch-like printings with different base damage.
fn coin_flip_discard_opponent_active_energy(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let prevented = state.prevents_attack_effects(opponent, 0);
    let heads = if prevented {
        vec![(1.0, active_damage_outcome(damage))]
    } else {
        random_discard_active_outcomes(state, opponent, damage, 1)
    };
    AttackOutcomes::binary_coin_weighted(
        heads,
        vec![(1.0, active_damage_outcome(damage))],
    )
    .expect("the coin and finite Active Energy refinements must form a valid distribution")
}

/// For baby pokémon attacks: Attach an energy from Energy Zone to a benched Basic pokémon
fn attach_energy_to_benched_basic(acting_player: usize, energy_type: EnergyType) -> AttackOutcomes {
    active_damage_effect_doutcome(0, move |_, state, _| {
        let possible_moves = state
            .enumerate_bench_pokemon(acting_player)
            .filter(|(_, pokemon)| get_stage(pokemon) == 0)
            .map(|(in_play_idx, _)| SimpleAction::Attach {
                attachments: vec![(1, energy_type, in_play_idx)],
                is_turn_energy: false,
            })
            .collect::<Vec<_>>();
        if !possible_moves.is_empty() {
            state
                .move_generation_stack
                .push((acting_player, possible_moves));
        }
    })
}

/// For Silvally's Brave Buddies attack: 50 damage, or 100 damage if a Supporter was played this turn
fn brave_buddies_attack(state: &State, fixed_damage: u32, extra_damage: u32) -> AttackOutcomes {
    if state.has_played_support {
        active_damage_doutcome(fixed_damage + extra_damage)
    } else {
        active_damage_doutcome(fixed_damage)
    }
}

/// For Absol's Unseen Claw (A3 112): Deals 20 damage, +60 if opponent's Active has a Special Condition
fn unseen_claw_attack(
    acting_player: usize,
    state: &State,
    extra_damage: u32,
    fixed_damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let opponent_active = state.get_active(opponent);
    let damage = if opponent_active.has_status_condition() {
        fixed_damage + extra_damage
    } else {
        fixed_damage
    };
    active_damage_doutcome(damage)
}

/// For Absol's Ominous Claw (B1 150): Deals 50 damage, flip coin, if heads discard a Supporter from opponent's hand
fn ominous_claw_attack(acting_player: usize, fixed_damage: u32) -> AttackOutcomes {
    // 50% chance for heads (discard supporter), 50% for tails (just damage)
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(fixed_damage, move |_, state, _action| {
            let opponent = (acting_player + 1) % 2;
            let possible_discards: Vec<SimpleAction> = state
                .iter_hand_supporters(opponent)
                .map(|card| SimpleAction::DiscardOpponentSupporter {
                    supporter_card: card.clone(),
                })
                .collect();

            if !possible_discards.is_empty() {
                state
                    .move_generation_stack
                    .push((acting_player, possible_discards));
            }
        }),
        // Tails: just damage
        active_damage_outcome(fixed_damage),
    )
}

/// For Mega Absol ex's Darkness Claw: Deals 80 damage and lets player discard a Supporter from opponent's hand
fn darkness_claw_attack(acting_player: usize, fixed_damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(fixed_damage, move |_, state, _action| {
        let opponent = (acting_player + 1) % 2;
        let possible_discards: Vec<SimpleAction> = state
            .iter_hand_supporters(opponent)
            .map(|card| SimpleAction::DiscardOpponentSupporter {
                supporter_card: card.clone(),
            })
            .collect();

        if !possible_discards.is_empty() {
            state
                .move_generation_stack
                .push((acting_player, possible_discards));
        }
    })
}

/// For Sableye's Dirty Throw (B1 101): Discard a card from hand to deal 70 damage. If can't discard, attack does nothing.
fn discard_hand_cards_required_attack(
    state: &State,
    fixed_damage: u32,
    count: usize,
) -> AttackOutcomes {
    let acting_player = state.current_player;
    if state.hands[acting_player].len() < count {
        return active_damage_doutcome(0);
    }

    active_damage_effect_doutcome(fixed_damage, move |_, state, action| {
        let hand_cards: Vec<Card> = state.hands[action.actor].to_vec();
        let choices: Vec<SimpleAction> = generate_combinations(&hand_cards, count)
            .into_iter()
            .map(|combo| SimpleAction::DiscardOwnCards { cards: combo })
            .collect();

        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// For Umbreon's Dark Binding: If the Defending Pokémon is a Basic Pokémon, it can't attack during your opponent's next turn.
fn block_basic_attack(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        let opponent_active = state.get_active_mut(opponent);

        // Check if the defending Pokemon is a Basic Pokemon (stage 0)
        if opponent_active.card.is_basic() {
            opponent_active.add_effect(CardEffect::CannotAttack, 1);
        }
    })
}

/// For Aerodactyl's Primal Wingbeat: Flip a coin. If heads, opponent shuffles their Active Pokémon into their deck.
fn shuffle_opponent_active_into_deck() -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        // Heads: shuffle opponent's active into deck
        active_damage_effect_outcome(0, move |rng, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }

            // Get the active Pokemon
            let active_pokemon = state.in_play_pokemon[opponent][0]
                .take()
                .expect("Active Pokemon should be there");

            // Put the card (and evolution chain) back into deck
            let mut cards_to_shuffle = active_pokemon.cards_behind.clone();
            cards_to_shuffle.push(active_pokemon.card.clone());

            // Add cards to deck
            state.decks[opponent].cards.extend(cards_to_shuffle);

            // The Tool goes to the discard pile, as on the engine's other shuffle-into-deck paths
            // (Professor Turo, `shuffle_own_active_into_deck`). Before this it went to no pile.
            state.discard_piles[opponent].extend(active_pokemon.attached_tools.iter().cloned());

            // Put energies back into discard pile
            state.discard_energies[opponent].extend(active_pokemon.attached_energy.iter().cloned());

            // Shuffle the deck
            state.decks[opponent].shuffle(false, rng);

            // Trigger promotion from bench (or declare winner if no bench)
            state.trigger_promotion_or_declare_winner(opponent);
        }),
        // Tails: just do nothing
        active_damage_outcome(0),
    )
}

/// "Flip N coins. For each heads, a card is chosen at random from your opponent's hand … and
/// shuffles it into their deck." (Krookodile's Poaching Fangs, and the single-coin printings —
/// Gastly/Murkrow's Astonish and Purrloin's Whiny Voice.)
fn shuffle_random_opponent_hand_cards_per_heads(damage: u32, num_coins: usize) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        active_damage_effect_outcome(damage, move |rng, state, action| {
            let opponent = (action.actor + 1) % 2;
            shuffle_random_hand_cards_into_deck(rng, state, opponent, heads);
        })
    })
}

/// Move up to `count` randomly chosen cards from `player`'s hand into their deck, then shuffle it.
/// Moves fewer cards (possibly none) when the hand runs out; the deck is only shuffled if at least
/// one card actually moved.
pub(crate) fn shuffle_random_hand_cards_into_deck(
    rng: &mut StdRng,
    state: &mut State,
    player: usize,
    count: usize,
) {
    let mut moved = false;
    for _ in 0..count {
        if state.hands[player].is_empty() {
            break;
        }
        let idx = rng.gen_range(0..state.hands[player].len());
        let card = state.hands[player].remove(idx);
        state.decks[player].cards.push(card);
        moved = true;
    }
    if moved {
        state.decks[player].shuffle(false, rng);
    }
}

/// "Your opponent reveals a random card from their hand and shuffles it into their deck",
/// optionally followed by "Shuffle this Pokémon into your deck" (Liepard's Snatch and Flee).
fn shuffle_random_opponent_hand_cards_into_deck_attack(
    damage: u32,
    count: usize,
    shuffle_self_into_deck: bool,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        shuffle_random_hand_cards_into_deck(rng, state, opponent, count);
        if shuffle_self_into_deck {
            shuffle_own_active_into_deck(rng, state, action.actor);
        }
    })
}

/// Put the attacker's own Active Pokémon (and its evolution chain) back into its deck. Energy and
/// any attached Tool go to the discard pile, mirroring `shuffle_opponent_active_into_deck`.
fn shuffle_own_active_into_deck(rng: &mut StdRng, state: &mut State, player: usize) {
    let Some(active) = state.in_play_pokemon[player][0].as_ref() else {
        return; // Already gone (e.g. knocked out by a counterattack).
    };
    if !active.attached_tools.is_empty() {
        state.discard_all_tools(player, 0);
    }
    let active = state.in_play_pokemon[player][0]
        .take()
        .expect("Active Pokemon was just checked to be there");

    let mut cards_to_shuffle = active.cards_behind.clone();
    cards_to_shuffle.push(active.card.clone());
    state.decks[player].cards.extend(cards_to_shuffle);
    state.discard_energies[player].extend(active.attached_energy.iter().cloned());
    state.decks[player].shuffle(false, rng);

    state.trigger_promotion_or_declare_winner(player);
}

/// Purugly's Interrupt: the opponent reveals their hand and the attacker picks any one card there
/// to shuffle into the opponent's deck.
fn choose_opponent_hand_card_to_shuffle_into_deck(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        let choices: Vec<SimpleAction> = state.hands[opponent]
            .iter()
            .map(|card| SimpleAction::ShuffleOpponentHandCard { card: card.clone() })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Whether `card` may be picked by a hand-disruption attack restricted to `kind`.
fn matches_hand_card_kind(card: &Card, kind: HandCardKind) -> bool {
    match kind {
        HandCardKind::Any => true,
        HandCardKind::Item => card.is_item(),
        HandCardKind::Tool => is_tool_card(card),
    }
}

/// "Discard a random [Item/Pokémon Tool] card from your opponent's hand", optionally gated behind
/// a coin flip. Discards nothing when the opponent holds no matching card.
fn discard_random_opponent_hand_cards_attack(
    damage: u32,
    kind: HandCardKind,
    count: usize,
    coin_flip: bool,
) -> AttackOutcomes {
    let discard = move |rng: &mut StdRng, state: &mut State, action: &Action| {
        let opponent = (action.actor + 1) % 2;
        discard_random_hand_cards(rng, state, opponent, kind, count);
    };
    if coin_flip {
        AttackOutcomes::binary_coin(
            active_damage_effect_outcome(damage, discard),
            active_damage_outcome(damage),
        )
    } else {
        active_damage_effect_doutcome(damage, discard)
    }
}

fn discard_random_hand_cards(
    rng: &mut StdRng,
    state: &mut State,
    player: usize,
    kind: HandCardKind,
    count: usize,
) {
    for _ in 0..count {
        let matching: Vec<usize> = state.hands[player]
            .iter()
            .enumerate()
            .filter(|(_, card)| matches_hand_card_kind(card, kind))
            .map(|(index, _)| index)
            .collect();
        if matching.is_empty() {
            return; // Nothing matching left to discard.
        }
        let index = matching[rng.gen_range(0..matching.len())];
        let card = state.hands[player].remove(index);
        state.discard_piles[player].push(card);
    }
}

/// "Discard the top N cards of your deck" / "of each player's deck".
fn discard_top_deck_attack(damage: u32, own_count: usize, opponent_count: usize) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        discard_top_deck_cards(state, action.actor, own_count);
        discard_top_deck_cards(state, opponent, opponent_count);
    })
}

fn discard_top_deck_cards(state: &mut State, player: usize, count: usize) {
    for _ in 0..count {
        let Some(card) = state.decks[player].draw() else {
            return; // Deck ran out.
        };
        state.discard_piles[player].push(card);
    }
}

/// Dugtrio's Cliff Crumbler: discard the top card of your deck; if it is a Pokémon of
/// `energy_type`, the attack does `extra_damage` more. The deck order is already concrete in the
/// state, so the bonus is resolved at forecast time instead of branching.
fn discard_top_self_deck_extra_damage_if_type(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    extra_damage: u32,
) -> AttackOutcomes {
    let top_matches = state.decks[state.current_player]
        .cards
        .first()
        .is_some_and(|card| card.is_type(energy_type));
    let damage = if top_matches {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_effect_doutcome(damage, move |_, state, action| {
        discard_top_deck_cards(state, action.actor, 1);
    })
}

/// Slowking's Litter: offer every "discard up to N Pokémon Tool cards" choice (including
/// discarding nothing). The damage is decided by the choice, so it is carried by the queued
/// `DiscardOwnCardsForAttackDamage` action rather than by this outcome.
fn discard_tools_from_hand_for_damage(
    state: &State,
    max_cards: usize,
    damage_per_card: u32,
) -> AttackOutcomes {
    let tools: Vec<Card> = state.hands[state.current_player]
        .iter()
        .filter(|card| is_tool_card(card))
        .cloned()
        .collect();
    let max_discardable = max_cards.min(tools.len());
    AttackOutcomes::single_effect(move |_, state, action| {
        let mut choices = vec![SimpleAction::DiscardOwnCardsForAttackDamage {
            cards: vec![],
            damage_per_card,
        }];
        for count in 1..=max_discardable {
            for cards in generate_combinations(&tools, count) {
                choices.push(SimpleAction::DiscardOwnCardsForAttackDamage {
                    cards,
                    damage_per_card,
                });
            }
        }
        state.move_generation_stack.push((action.actor, choices));
    })
}

/// Aipom's Imitate: draw until your hand is as big as your opponent's (never discards down).
fn draw_until_hand_matches_opponent(state: &State, damage: u32) -> AttackOutcomes {
    let acting_player = state.current_player;
    let opponent = (acting_player + 1) % 2;
    let amount = state.hands[opponent]
        .len()
        .saturating_sub(state.hands[acting_player].len())
        .min(u8::MAX as usize) as u8;
    if amount == 0 {
        return active_damage_doutcome(damage);
    }
    active_damage_effect_doutcome(damage, move |_, state, action| {
        state.queue_draw_action(action.actor, amount);
    })
}

/// Coalossal's Mountain Crush: flip until tails, milling the opponent's deck once per heads.
fn flip_until_tails_discard_opponent_deck(
    acting_player: usize,
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (acting_player + 1) % 2;
    let saturation = state.decks[opponent].cards.len();
    AttackOutcomes::geometric_until_tails_saturated(saturation, move |heads| {
        active_damage_effect_outcome(damage, move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            discard_top_deck_cards(state, opponent, heads);
        })
    })
    .expect("opponent deck size must fit the geometric saturation boundary")
}

/// Golurk's Heavy Rocket: the revealed cards are the concrete top of the deck, so the damage is
/// known at forecast time; the effect only shuffles them back.
fn reveal_top_deck_damage_per_heavy_pokemon(
    state: &State,
    reveal_count: usize,
    min_retreat_cost: usize,
    damage_per: u32,
) -> AttackOutcomes {
    let heavy_count = state.decks[state.current_player]
        .cards
        .iter()
        .take(reveal_count)
        .filter(|card| {
            card.get_retreat_cost()
                .is_some_and(|cost| cost.len() >= min_retreat_cost)
        })
        .count();
    active_damage_effect_doutcome(
        damage_per * heavy_count as u32,
        move |rng, state, action| {
            state.decks[action.actor].shuffle(false, rng);
        },
    )
}

/// Rocket Frenzy: reveal the concrete prefix publicly, deal replacement damage for qualifying
/// Pokémon, then erase its order by shuffling the deck. The revealed identities are captured at
/// forecast time, while the shuffle uses only the real resolution RNG.
fn reveal_top_deck_damage_per_pokemon_name(
    acting_player: usize,
    state: &State,
    cause: &str,
    reveal_count: usize,
    name_fragment: &str,
    damage_per: u32,
) -> AttackOutcomes {
    let revealed = state.decks[acting_player]
        .cards
        .iter()
        .take(reveal_count)
        .cloned()
        .collect::<Vec<_>>();
    let qualifying = revealed
        .iter()
        .filter(
            |card| matches!(card, Card::Pokemon(pokemon) if pokemon.name.contains(name_fragment)),
        )
        .count() as u32;
    let damage = damage_per * qualifying;
    let cause = cause.to_string();
    let reveal_for_event = revealed.clone();
    let reveal_for_assertion = revealed;
    let targets = (damage > 0)
        .then_some((damage, true, 0))
        .into_iter()
        .collect();

    AttackOutcomes::single(AttackOutcome::effect_then_damage_then_effect(
        move |_, state, action| {
            debug_assert_eq!(
                state.decks[action.actor]
                    .cards
                    .iter()
                    .take(reveal_for_event.len())
                    .collect::<Vec<_>>(),
                reveal_for_event.iter().collect::<Vec<_>>(),
                "revealed deck prefix changed between forecast and commit"
            );
            state
                .public_reveal_events
                .push(crate::state::PublicRevealEvent {
                    zone_owner: action.actor,
                    cause: cause.clone(),
                    kind: crate::state::PublicRevealKind::DeckPrefixThenShuffle,
                    cards: reveal_for_event.clone(),
                });
        },
        targets,
        move |rng, state, action| {
            debug_assert_eq!(
                state.decks[action.actor]
                    .cards
                    .iter()
                    .take(reveal_for_assertion.len())
                    .collect::<Vec<_>>(),
                reveal_for_assertion.iter().collect::<Vec<_>>(),
                "revealed deck prefix changed before shuffle"
            );
            state.decks[action.actor].shuffle(false, rng);
        },
    ))
}

/// Chatot's Mimic: shuffle your whole hand into your deck, then draw one card for each card in
/// your opponent's hand.
fn shuffle_hand_into_deck_draw_equal_to_opponent_hand(
    state: &State,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let draw_amount = state.hands[opponent].len().min(u8::MAX as usize) as u8;
    active_damage_effect_doutcome(damage, move |rng, state, action| {
        let hand = std::mem::take(&mut state.hands[action.actor]);
        state.decks[action.actor].cards.extend(hand);
        state.decks[action.actor].shuffle(false, rng);
        if draw_amount > 0 {
            state.queue_draw_action(action.actor, draw_amount);
        }
    })
}

/// Teal Mask Ogerpon ex – Energized Leaves:
/// If total energy on both Active Pokémon ≥ threshold, deal extra_damage more.
fn extra_damage_if_combined_active_energy_at_least(
    state: &State,
    base_damage: u32,
    threshold: usize,
    extra_damage: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;
    let combined = state.get_active(current_player).attached_energy.len()
        + state.get_active(opponent).attached_energy.len();
    let total = if combined >= threshold {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(total)
}

/// Hearthflame Mask Ogerpon – Hearthflame Dance:
/// Flip a coin. If heads, take `energies` from your Energy Zone and attach to 1 Benched Pokémon.
fn coin_flip_charge_bench(
    state: &State,
    base_damage: u32,
    energies: Vec<EnergyType>,
    target_benched_type: Option<EnergyType>,
) -> AttackOutcomes {
    let choices = state
        .enumerate_bench_pokemon(state.current_player)
        .filter(|(_, played_card)| {
            target_benched_type.is_none_or(|t| state.pokemon_is_type(played_card, t))
        })
        .map(|(in_play_idx, _)| SimpleAction::Attach {
            attachments: energies
                .iter()
                .map(|&energy| (1, energy, in_play_idx))
                .collect(),
            is_turn_energy: false,
        })
        .collect::<Vec<_>>();
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(base_damage, move |_, state, action| {
            if !choices.is_empty() {
                state
                    .move_generation_stack
                    .push((action.actor, choices.clone()));
            }
        }),
        active_damage_outcome(base_damage),
    )
}

/// Wellspring Mask Ogerpon – Wellspring Dance:
/// Flip a coin. If heads, this attack also does `bench_damage` to 1 of the chosen side's bench.
fn coin_flip_also_choice_bench_damage(
    state: &State,
    attack: &Attack,
    opponent: bool,
    active_damage: u32,
    bench_damage: u32,
) -> AttackOutcomes {
    let opponent_player = (state.current_player + 1) % 2;
    let bench_target = if opponent {
        opponent_player
    } else {
        state.current_player
    };
    // Build choices that bundle active + bench damage atomically (avoids stale slot issues).
    let choices: Vec<_> = state
        .enumerate_bench_pokemon(bench_target)
        .map(|(in_play_idx, _)| {
            site_coin_gated_choice(
                state,
                attack,
                SimpleAction::ApplyDamage {
                    attacking_ref: (state.current_player, 0),
                    targets: vec![
                        (active_damage, opponent_player, 0),
                        (bench_damage, bench_target, in_play_idx),
                    ],
                    is_from_active_attack: true,
                },
            )
        })
        .collect();

    if choices.is_empty() {
        // No bench targets: coin flip has no effect; always deal active damage.
        return active_damage_doutcome(active_damage);
    }

    // Heads: defer all damage via ApplyDamage choice (atomic KO resolution).
    // Tails: deal active damage directly (bench untouched).
    AttackOutcomes::binary_coin(
        AttackOutcome::effect_only(move |_, state, action| {
            state
                .move_generation_stack
                .push((action.actor, choices.clone()));
        }),
        active_damage_outcome(active_damage),
    )
}

/// Extra damage if the opponent's Active Pokémon is affected by the given Special Condition
/// (Venoshock's Poisoned, Hatterene's Confused, Breloom's Asleep, Heatmor's Burned).
fn extra_damage_if_defender_status(
    state: &State,
    base_damage: u32,
    status: StatusCondition,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let defender = state.get_active(opponent);
    let has_status = match status {
        StatusCondition::Poisoned => defender.is_poisoned(),
        StatusCondition::Paralyzed => defender.is_paralyzed(),
        StatusCondition::Asleep => defender.is_asleep(),
        StatusCondition::Burned => defender.is_burned(),
        StatusCondition::Confused => defender.is_confused(),
    };
    let damage = if has_status {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn mega_ampharos_lightning_lancer(state: &State) -> AttackOutcomes {
    // 100 to the opponent's Active, plus: 1 of the opponent's Benched Pokémon is chosen at random
    // 3 times, doing 20 to each chosen Pokémon. The random bench spread is enumerated into
    // explicit branches so the damage is carried as data.
    let actor = state.current_player;
    let opponent = (actor + 1) % 2;
    let bench_targets: Vec<(usize, usize)> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(idx, _)| (opponent, idx))
        .collect();

    let bench_outcomes = enumerate_random_damage_outcomes(&bench_targets, 3, 20);
    if bench_outcomes.is_empty() {
        // No benched Pokémon to spread to; just hit the active.
        return active_damage_doutcome(100);
    }

    let (probabilities, attack_outcomes): (Vec<f64>, Vec<AttackOutcome>) = bench_outcomes
        .into_iter()
        .map(|(prob, damage_dist)| {
            let mut targets: Vec<(u32, bool, usize)> = damage_dist
                .into_iter()
                .map(|(player, idx, damage)| (damage, player != actor, idx))
                .collect();
            targets.push((100, true, 0)); // Opponent's Active.
            (prob, AttackOutcome::damage(targets))
        })
        .unzip();
    AttackOutcomes::from_parts(probabilities, attack_outcomes)
}

fn random_damage_to_opponent_pokemon_per_self_energy(
    state: &State,
    energy_type: EnergyType,
    damage_per_hit: u32,
) -> AttackOutcomes {
    let energy_count = state
        .get_active(state.current_player)
        .attached_energy
        .iter()
        .filter(|&&e| e == energy_type)
        .count();

    if energy_count == 0 {
        return active_damage_doutcome(0);
    }

    let actor = state.current_player;
    let opponent = (actor + 1) % 2;
    let possible_targets: Vec<(usize, usize)> = state
        .enumerate_in_play_pokemon(opponent)
        .map(|(idx, _)| (opponent, idx))
        .collect();
    let outcomes =
        enumerate_random_damage_outcomes(&possible_targets, energy_count, damage_per_hit);
    random_damage_outcomes_to_outcomes(actor, outcomes)
}

/// Damage distribution: Vec of (player, in_play_idx, total_damage)
type DamageDistribution = Vec<(usize, usize, u32)>;
/// Enumerated outcome: (probability, damage_distribution)
type EnumeratedOutcome = (f64, DamageDistribution);

/// Generates forecastable outcomes for random multi-target damage attacks.
/// Given a list of possible targets, enumerates all possible targeting combinations
/// and groups them by damage distribution with correct probabilities.
///
/// Returns a Vec of (probability, damage_distribution) where damage_distribution
/// is a sorted Vec of (player, in_play_idx, total_damage).
pub(crate) fn enumerate_random_damage_outcomes(
    possible_targets: &[(usize, usize)],
    times: usize,
    damage_per_hit: u32,
) -> Vec<EnumeratedOutcome> {
    let n = possible_targets.len();
    if n == 0 {
        return vec![];
    }

    // Upstream #390: only how many hits each target takes matters, so enumerate those splits
    // (k_1 + ... + k_n = times) instead of all n^times hit sequences: a split occurs in
    // times! / (k_1! ... k_n!) of the equally likely sequences. The number of hits can grow
    // with the game state (one per attached Energy), so the sequence count was unbounded:
    // 4 targets and 12 hits are 16.8M sequences but only 455 splits. A BTreeMap also gives
    // the outcomes one fixed order (the HashMap order was not reproducible between runs).
    let mut ln_factorial = vec![0.0f64; times + 1];
    for k in 1..=times {
        ln_factorial[k] = ln_factorial[k - 1] + (k as f64).ln();
    }
    let mut outcome_groups: BTreeMap<DamageDistribution, f64> = BTreeMap::new();
    let mut hits = vec![0usize; n];
    enumerate_hit_splits(0, times, &mut hits, &mut |hits: &[usize]| {
        let ln_ways = ln_factorial[times] - hits.iter().map(|&k| ln_factorial[k]).sum::<f64>();
        let probability = (ln_ways - times as f64 * (n as f64).ln()).exp();
        let mut damage: BTreeMap<(usize, usize), u32> = BTreeMap::new();
        for (&target, &count) in possible_targets.iter().zip(hits) {
            if count > 0 {
                *damage.entry(target).or_insert(0) += damage_per_hit * count as u32;
            }
        }
        let key: DamageDistribution = damage.into_iter().map(|((p, i), d)| (p, i, d)).collect();
        *outcome_groups.entry(key).or_insert(0.0) += probability;
    });

    outcome_groups
        .into_iter()
        .map(|(dist, prob)| (prob, dist))
        .collect()
}

/// Calls `visit` with every way to split `left` hits over targets `target..` (earlier
/// targets' counts are already in `hits`).
fn enumerate_hit_splits(
    target: usize,
    left: usize,
    hits: &mut [usize],
    visit: &mut dyn FnMut(&[usize]),
) {
    if target == hits.len() - 1 {
        hits[target] = left;
        visit(hits);
        return;
    }
    for count in 0..=left {
        hits[target] = count;
        enumerate_hit_splits(target + 1, left - count, hits, visit);
    }
}

/// Converts enumerated damage outcomes (with absolute player indices) into structured
/// `AttackOutcomes`, expressing each target as `(damage, is_opponent, idx)` relative to the
/// acting player.
fn random_damage_outcomes_to_outcomes(
    acting_player: usize,
    outcomes: Vec<EnumeratedOutcome>,
) -> AttackOutcomes {
    if outcomes.is_empty() {
        return AttackOutcomes::single(AttackOutcome::noop());
    }

    let mut probabilities = Vec::with_capacity(outcomes.len());
    let mut attack_outcomes = Vec::with_capacity(outcomes.len());

    for (prob, damage_dist) in outcomes {
        probabilities.push(prob);
        let targets = damage_dist
            .into_iter()
            .map(|(player, idx, damage)| (damage, player != acting_player, idx))
            .collect();
        attack_outcomes.push(AttackOutcome::damage(targets));
    }

    AttackOutcomes::from_parts(probabilities, attack_outcomes)
}

/// Random spread damage attack (e.g., Draco Meteor, Spurt Fire).
/// Always targets all opponent Pokemon. Optionally includes own bench.
fn random_spread_damage(
    state: &State,
    times: usize,
    damage_per_hit: u32,
    include_own_bench: bool,
) -> AttackOutcomes {
    let actor = state.current_player;
    let opponent = (actor + 1) % 2;

    // Always include all opponent Pokemon
    let mut possible_targets: Vec<(usize, usize)> = state
        .enumerate_in_play_pokemon(opponent)
        .map(|(idx, _)| (opponent, idx))
        .collect();

    // Optionally add own bench (never own active - that's the attacker)
    if include_own_bench {
        for (idx, _) in state.enumerate_bench_pokemon(actor) {
            possible_targets.push((actor, idx));
        }
    }

    let outcomes = enumerate_random_damage_outcomes(&possible_targets, times, damage_per_hit);
    random_damage_outcomes_to_outcomes(actor, outcomes)
}

fn switch_self_with_bench(state: &State, damage: u32, optional: bool) -> AttackOutcomes {
    let mut choices: Vec<_> = state
        .enumerate_bench_pokemon(state.current_player)
        .map(|(in_play_idx, _)| SimpleAction::Activate {
            player: state.current_player,
            in_play_idx,
        })
        .collect();
    if optional && !choices.is_empty() {
        choices.push(SimpleAction::Noop);
    }

    AttackOutcomes::single(AttackOutcome::damage_then_effect(
        vec![(damage, true, 0)],
        move |_, state, action| {
            // Push choices for switching if there are benched Pokemon and the attacking Pokemon
            // is still alive (after possible counterdamage).
            let attacker_alive = state.in_play_pokemon[action.actor][0]
                .as_ref()
                .is_some_and(|p| !p.is_knocked_out());
            if !choices.is_empty() && attacker_alive {
                state
                    .move_generation_stack
                    .push((action.actor, choices.clone()));
            }
        },
    ))
}

/// Mega Steelix ex - Adamantine Rolling: Deals damage and applies multiple card effects
fn damage_and_multiple_card_effects_attack(
    damage: u32,
    opponent: bool,
    effects: Vec<CardEffect>,
    effect_duration: u8,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let player = if opponent {
            (action.actor + 1) % 2
        } else {
            action.actor
        };
        if opponent && state.prevents_attack_effects(player, 0) {
            return;
        }
        let target_pokemon = state.get_active_mut(player);
        for effect in effects.iter() {
            target_pokemon.add_effect(effect.clone(), effect_duration);
        }
    })
}

/// Coin-flip damage plus a status: flip `num_coins` coins for `damage_per_head` per heads, and
/// inflict `status` when at least `min_heads_for_status` heads came up (0 = always, e.g. Mega
/// Lopunny ex's Rapid Smashers; 1 = Alolan Marowak's Burning Bonemerang; 2 = Drapion's Cross
/// Poison). `status_on_self` targets the attacker instead (Bellossom's Petal Dance).
fn damage_for_each_heads_with_status_attack(
    include_fixed_damage: bool,
    damage_per_head: u32,
    num_coins: usize,
    attack: &Attack,
    status: StatusCondition,
    min_heads_for_status: usize,
    status_on_self: bool,
) -> AttackOutcomes {
    let fixed_damage = attack.fixed_damage;
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        let damage = if include_fixed_damage {
            fixed_damage + (heads as u32 * damage_per_head)
        } else {
            heads as u32 * damage_per_head
        };
        if heads < min_heads_for_status {
            return active_damage_outcome(damage);
        }
        if status_on_self {
            active_damage_effect_outcome(damage, move |_, state: &mut State, action: &Action| {
                state.apply_status_condition(action.actor, 0, status);
            })
        } else {
            active_damage_effect_outcome(damage, build_status_effect(status))
        }
    })
}

/// Mega Blastoise ex - Triple Bombardment: Conditional bench damage based on extra energy
/// ("If this Pokémon has at least 3 extra [W] Energy attached, this attack also does 50 damage to
/// 2 of your opponent's Benched Pokémon."). With exactly 1 Benched Pokémon it does its 50 to that
/// one (R8-10d; rules/04: an effect does as much as it can).
fn conditional_bench_damage_attack(
    state: &State,
    attack: &Attack,
    required_extra_energy: Vec<EnergyType>,
    bench_damage: u32,
    num_bench_targets: usize,
    opponent: bool,
) -> AttackOutcomes {
    let pokemon = state.get_active(state.current_player);
    let cost_with_extra_energy = attack
        .energy_required
        .iter()
        .cloned()
        .chain(required_extra_energy.iter().cloned())
        .collect::<Vec<EnergyType>>();

    let has_extra_energy = contains_energy(
        pokemon,
        &cost_with_extra_energy,
        state,
        state.current_player,
    );

    if has_extra_energy {
        let opponent_player = (state.current_player + 1) % 2;
        let bench_target = if opponent {
            opponent_player
        } else {
            state.current_player
        };
        let benched: Vec<usize> = state
            .enumerate_bench_pokemon(bench_target)
            .map(|(idx, _)| idx)
            .collect();

        // Only create choices with bench damage if there are enough bench targets
        // Otherwise, just apply active damage without creating choices
        // (R8-10d: 2 targets with exactly 1 Benched take the one-target choice instead).
        let lone_of_two = num_bench_targets == 2 && benched.len() == 1;
        if benched.len() >= num_bench_targets || lone_of_two {
            let choices: Vec<_> = if num_bench_targets == 1 || lone_of_two {
                benched
                    .iter()
                    .map(|&bench_idx| {
                        let targets = vec![
                            (attack.fixed_damage, opponent_player, 0),
                            (bench_damage, bench_target, bench_idx),
                        ];
                        SimpleAction::ApplyDamage {
                            attacking_ref: (state.current_player, 0),
                            targets,
                            is_from_active_attack: true,
                        }
                    })
                    .collect()
            } else if num_bench_targets == 2 {
                let mut choices = Vec::new();
                for i in 0..benched.len() {
                    for j in (i + 1)..benched.len() {
                        let targets = vec![
                            (attack.fixed_damage, opponent_player, 0),
                            (bench_damage, bench_target, benched[i]),
                            (bench_damage, bench_target, benched[j]),
                        ];
                        choices.push(SimpleAction::ApplyDamage {
                            attacking_ref: (state.current_player, 0),
                            targets,
                            is_from_active_attack: true,
                        });
                    }
                }
                choices
            } else {
                vec![]
            };

            let choices: Vec<_> = choices
                .into_iter()
                .map(|choice| site_coin_gated_choice(state, attack, choice))
                .collect();
            AttackOutcomes::single_effect(move |_, state, action| {
                if !choices.is_empty() {
                    state
                        .move_generation_stack
                        .push((action.actor, choices.clone()));
                }
            })
        } else {
            // Not enough bench targets, just apply damage to active without creating choices
            active_damage_doutcome(attack.fixed_damage)
        }
    } else {
        active_damage_doutcome(attack.fixed_damage)
    }
}

// =================================================================================================
// Bench / spread, switching and board-manipulation family.
// =================================================================================================

/// Bidoof - Super Fang: "Halve your opponent's Active Pokémon's remaining HP, rounded down."
///
/// Not damage: no weakness, no damage modifiers, no counterattacks — the same shape as Xatu's
/// "remaining HP is now 10". Every HP total and damage value in the game lives on a 10s grid, so
/// "rounded down" can only mean rounded down to the nearest 10 (90 HP left becomes 40, i.e. the
/// physical card's "half its remaining HP, rounded up to the nearest 10" damage). A Pokémon left
/// with 10 HP is therefore taken to 0 and knocked out by the catch-all knockout pass.
fn halve_opponent_active_remaining_hp() -> AttackOutcomes {
    AttackOutcomes::single_effect(|_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        if let Some(target) = state.in_play_pokemon[opponent][0].as_mut() {
            let halved = target.get_remaining_hp() / 2 / 10 * 10;
            target.set_remaining_hp(halved);
        }
    })
}

/// Xatu - Life Drain: "Flip a coin. If heads, your opponent's Active Pokémon's remaining HP is now
/// N." Clamped so it can only ever lower the remaining HP — it must not act as a backdoor heal for
/// a Pokémon already below the threshold.
fn coin_flip_set_opponent_active_remaining_hp(remaining_hp: u32) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        AttackOutcome::effect_only(move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }
            if let Some(target) = state.in_play_pokemon[opponent][0].as_mut() {
                let capped = target.get_remaining_hp().min(remaining_hp);
                target.set_remaining_hp(capped);
            }
        }),
        AttackOutcome::noop(),
    )
}

/// Bewear - Superpowered Hug / Guzzlord - Breakcore / Scream Tail - Shooing Shout: the effect fires
/// only when all `num_coins` coins come up heads.
///
/// `knocked_out` distinguishes the two very different wordings: "is Knocked Out" is a real knockout
/// (the attacker scores the points), while "discard your opponent's Active Pokémon" removes it from
/// play without scoring anything.
fn flip_coins_remove_opponent_active(
    damage: u32,
    num_coins: usize,
    knocked_out: bool,
) -> AttackOutcomes {
    AttackOutcomes::binomial_by_heads(num_coins, move |heads| {
        if heads < num_coins {
            return AttackOutcome::damage(vec![(damage, true, 0)]);
        }
        AttackOutcome::damage_then_effect(vec![(damage, true, 0)], move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.in_play_pokemon[opponent][0].is_none()
                || state.prevents_attack_effects(opponent, 0)
            {
                return;
            }
            if knocked_out {
                // Leave it at 0 HP; the shared knockout pass discards it and awards the point.
                state.get_active_mut(opponent).set_remaining_hp(0);
            } else {
                state.discard_from_play(opponent, 0);
                state.trigger_promotion_or_declare_winner(opponent);
            }
        })
    })
}

/// Kabutops - Leech Life: "Heal from this Pokémon the same amount of damage you did to your
/// opponent's Active Pokémon."
///
/// The heal matches the *modified* damage (weakness, Giovanni, damage reduction, …), recomputed
/// from the same board `handle_damage_only` used a moment earlier, rather than the difference in
/// the defender's HP — that difference silently caps when the defender is knocked out, which would
/// quietly shrink the heal on exactly the turns it matters most. Routed through
/// `State::heal_pokemon` so Claydol's Heal Block still stops it.
fn heal_self_equal_to_damage_dealt(attack: &Attack) -> AttackOutcomes {
    let damage = attack.fixed_damage;
    let attack_name = attack.title.clone();
    let attack_effect = attack.effect.clone();
    AttackOutcomes::single(AttackOutcome::damage_then_effect(
        vec![(damage, true, 0)],
        move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.in_play_pokemon[action.actor][0].is_none()
                || state.in_play_pokemon[opponent][0].is_none()
            {
                return;
            }
            let dealt = modify_damage(
                state,
                (action.actor, 0),
                (damage, opponent, 0),
                true,
                DamageModifierContext {
                    attack_name: Some(&attack_name),
                    attack_effect: attack_effect.as_deref(),
                },
            );
            state.heal_pokemon(action.actor, 0, dealt);
        },
    ))
}

/// Toxtricity ex - Damaging Spark: "This attack also does N damage to each of your opponent's
/// Benched Pokémon that has damage on it."
fn also_bench_damage_if_damaged(
    state: &State,
    active_damage: u32,
    bench_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let mut targets: Vec<DamageTarget> = state
        .enumerate_bench_pokemon(opponent)
        .filter(|(_, pokemon)| pokemon.is_damaged())
        .map(|(idx, _)| (bench_damage, true, idx))
        .collect();
    targets.push((active_damage, true, 0));
    damage_effect_doutcome(targets, |_, _, _| {})
}

/// Minun - Buddy Spark / Magmortar - Thundering Volcano: "If <name> is on your Bench, this attack
/// also does N damage to each of your opponent's Benched Pokémon."
fn also_bench_damage_if_pokemon_on_bench(
    state: &State,
    active_damage: u32,
    pokemon_name: &str,
    bench_damage: u32,
) -> AttackOutcomes {
    let actor = state.current_player;
    let has_buddy = state
        .enumerate_bench_pokemon(actor)
        .any(|(_, pokemon)| pokemon.get_name() == pokemon_name);
    if !has_buddy {
        return active_damage_doutcome(active_damage);
    }
    let opponent = (actor + 1) % 2;
    let mut targets: Vec<DamageTarget> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(idx, _)| (bench_damage, true, idx))
        .collect();
    targets.push((active_damage, true, 0));
    damage_effect_doutcome(targets, |_, _, _| {})
}

/// Ampharos - Zapping Bullet: "1 of your opponent's Benched Pokémon is chosen at random. This
/// attack also does N damage to it." One equally likely branch per benched Pokémon so the search
/// bots see the real spread instead of an averaged-out target.
fn also_random_bench_damage(
    state: &State,
    active_damage: u32,
    bench_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let bench_idxs: Vec<usize> = state
        .enumerate_bench_pokemon(opponent)
        .map(|(idx, _)| idx)
        .collect();
    if bench_idxs.is_empty() {
        return active_damage_doutcome(active_damage);
    }
    let probability = 1.0 / bench_idxs.len() as f64;
    let probabilities = vec![probability; bench_idxs.len()];
    let outcomes = bench_idxs
        .into_iter()
        .map(|idx| AttackOutcome::damage(vec![(active_damage, true, 0), (bench_damage, true, idx)]))
        .collect::<Vec<_>>();
    AttackOutcomes::from_parts(probabilities, outcomes)
}

/// Mimikyu - Shadow Hit: "This attack also does N damage to 1 of your Pokémon." The attacking
/// player chooses, and the Attacking Pokémon itself is a legal target.
fn also_choice_own_pokemon_damage(active_damage: u32, own_damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(active_damage, move |_, state, action| {
        let choices: Vec<SimpleAction> = state
            .enumerate_in_play_pokemon(action.actor)
            .map(|(in_play_idx, _)| SimpleAction::ApplyDamage {
                attacking_ref: (action.actor, 0),
                targets: vec![(own_damage, action.actor, in_play_idx)],
                is_from_active_attack: true,
            })
            .collect();
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}

/// Forretress - Enormous Explosion: "This Pokémon also does N damage to itself and M damage to all
/// Benched Pokémon (both yours and your opponent's)."
///
/// The self-damage is applied directly rather than as a damage target, matching `self_damage_attack`
/// — routing it through `modify_damage` would run the attacker's own board bonuses and weakness
/// against itself.
fn self_damage_and_all_bench_damage(
    state: &State,
    active_damage: u32,
    self_damage: u32,
    bench_damage: u32,
) -> AttackOutcomes {
    let actor = state.current_player;
    let opponent = (actor + 1) % 2;
    let mut targets: Vec<DamageTarget> = vec![(active_damage, true, 0)];
    for (idx, _) in state.enumerate_bench_pokemon(opponent) {
        targets.push((bench_damage, true, idx));
    }
    for (idx, _) in state.enumerate_bench_pokemon(actor) {
        targets.push((bench_damage, false, idx));
    }
    damage_effect_doutcome(targets, move |_, state, action| {
        if let Some(attacker) = state.in_play_pokemon[action.actor][0].as_mut() {
            attacker.apply_damage(self_damage);
        }
    })
}

/// Archeops - Wild Spin: "This attack does N damage to each of your opponent's Pokémon. During your
/// next turn, this Pokémon's Wild Spin attack does +M damage to each of your opponent's Pokémon."
///
/// `hooks::modify_damage` already grants `CardEffect::IncreasedDamageForAttack` to the
/// Active-to-Active portion and deliberately withholds it from bench targets, so the bonus is added
/// here for the benched targets only — adding it to the Active as well would double-count it.
fn damage_all_opponent_pokemon_with_next_turn_bonus(
    state: &State,
    damage: u32,
    bonus: u32,
    attack_name: &str,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let boosted = state
        .get_active(state.current_player)
        .get_active_effects()
        .iter()
        .any(|effect| {
            matches!(
                effect,
                CardEffect::IncreasedDamageForAttack { attack_name: name, .. } if name == attack_name
            )
        });
    let bench_damage = if boosted { damage + bonus } else { damage };
    let targets: Vec<DamageTarget> = state
        .enumerate_in_play_pokemon(opponent)
        .map(|(idx, _)| {
            if idx == 0 {
                (damage, true, idx)
            } else {
                (bench_damage, true, idx)
            }
        })
        .collect();
    let effect = CardEffect::IncreasedDamageForAttack {
        attack_name: attack_name.to_string(),
        amount: bonus,
    };
    damage_effect_doutcome(targets, move |_, state, action| {
        if let Some(attacker) = state.in_play_pokemon[action.actor][0].as_mut() {
            attacker.add_effect(effect.clone(), 2);
        }
    })
}

/// Gyarados - Wild Swing: "You may discard any number of your Benched [W] Pokémon. This attack does
/// N more damage for each Benched Pokémon you discarded in this way."
///
/// Offers one choice per subset of eligible Benched Pokémon (including the empty subset, which is
/// the plain printed damage). Each choice carries both halves because the damage is a function of
/// how many Pokémon were discarded.
fn discard_own_benched_type_for_damage(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    damage_per: u32,
) -> AttackOutcomes {
    let eligible = eligible_bench_discards(state, state.current_player, energy_type);
    if eligible.is_empty() {
        return active_damage_doutcome(base_damage);
    }
    AttackOutcomes::single_effect(move |_, state, action| {
        let eligible = eligible_bench_discards(state, action.actor, energy_type);
        let mut choices = vec![SimpleAction::DiscardOwnBenchedThenDamage {
            in_play_idxs: vec![],
            damage: base_damage,
        }];
        for size in 1..=eligible.len() {
            for combo in generate_combinations(&eligible, size) {
                choices.push(SimpleAction::DiscardOwnBenchedThenDamage {
                    damage: base_damage + damage_per * size as u32,
                    in_play_idxs: combo,
                });
            }
        }
        state.move_generation_stack.push((action.actor, choices));
    })
}

fn eligible_bench_discards(state: &State, player: usize, energy_type: EnergyType) -> Vec<usize> {
    state
        .enumerate_bench_pokemon(player)
        .filter(|(_, pokemon)| state.pokemon_is_type(pokemon, energy_type))
        .map(|(idx, _)| idx)
        .collect()
}

/// Eldegoss - Float Up / Dunsparce - Bop 'n' Burrow: "You may shuffle this Pokémon and all attached
/// cards into your deck." Only offered while the Attacking Pokémon is still on the board.
fn may_shuffle_self_into_deck(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let alive = state.in_play_pokemon[action.actor][0]
            .as_ref()
            .is_some_and(|pokemon| !pokemon.is_knocked_out());
        if !alive {
            return;
        }
        state.move_generation_stack.push((
            action.actor,
            vec![
                SimpleAction::ShuffleInPlayPokemonIntoDeck { in_play_idx: 0 },
                SimpleAction::Noop,
            ],
        ));
    })
}

/// Tapu Koko - Volt Switch: "Switch this Pokémon with 1 of your Benched [L] Pokémon." The typed
/// sibling of `switch_self_with_bench`.
fn switch_self_with_bench_of_type(
    state: &State,
    damage: u32,
    energy_type: EnergyType,
) -> AttackOutcomes {
    let has_target = state
        .enumerate_bench_pokemon(state.current_player)
        .any(|(_, pokemon)| state.pokemon_is_type(pokemon, energy_type));
    if !has_target {
        return active_damage_doutcome(damage);
    }
    AttackOutcomes::single(AttackOutcome::damage_then_effect(
        vec![(damage, true, 0)],
        move |_, state, action| {
            let attacker_alive = state.in_play_pokemon[action.actor][0]
                .as_ref()
                .is_some_and(|pokemon| !pokemon.is_knocked_out());
            if !attacker_alive {
                return;
            }
            let choices: Vec<SimpleAction> = state
                .enumerate_bench_pokemon(action.actor)
                .filter(|(_, pokemon)| state.pokemon_is_type(pokemon, energy_type))
                .map(|(in_play_idx, _)| SimpleAction::Activate {
                    player: action.actor,
                    in_play_idx,
                })
                .collect();
            if !choices.is_empty() {
                state.move_generation_stack.push((action.actor, choices));
            }
        },
    ))
}

/// Fan Rotom - Spin Storm: "Flip a coin. If heads, put your opponent's Active Pokémon into their
/// hand." The Pokémon and everything it evolved from go back to hand; attached Energy is lost and
/// any Tool is discarded, matching Koga.
fn coin_flip_return_opponent_active_to_hand() -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        AttackOutcome::effect_only(|_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }
            let Some(active) = state.in_play_pokemon[opponent][0].take() else {
                return;
            };
            let mut cards_to_collect = active.cards_behind.clone();
            cards_to_collect.push(active.card.clone());
            state.hands[opponent].extend(cards_to_collect);
            state.discard_piles[opponent].extend(active.attached_tools);
            state.discard_energies[opponent].extend(active.attached_energy.iter().cloned());
            state.trigger_promotion_or_declare_winner(opponent);
        }),
        AttackOutcome::noop(),
    )
}

/// Chinchou - Luring Glow (`coin_flip`) and Sandy Shocks - Pull In and Pound (`switch_damage`):
/// "Switch in 1 of your opponent's Benched Pokémon to the Active Spot."
///
/// The *attacking* player picks the replacement (unlike `knock_back_attack`, where the opponent
/// chooses who to promote). When `switch_damage` is non-zero it lands on the newly promoted Active
/// Pokémon, so it is queued *underneath* the switch choices — the move-generation stack is LIFO, so
/// the promotion resolves first and the damage then hits whoever ended up in the Active Spot.
fn switch_in_opponent_benched_then_damage(
    attack: &Attack,
    fixed_damage: u32,
    switch_damage: u32,
    coin_flip: bool,
) -> AttackOutcomes {
    let attack = attack.clone();
    let make_outcome = move || {
        let attack = attack.clone();
        AttackOutcome::damage_then_effect(vec![(fixed_damage, true, 0)], move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            if state.prevents_attack_effects(opponent, 0) {
                return;
            }
            let choices: Vec<SimpleAction> = state
                .enumerate_bench_pokemon(opponent)
                .map(|(in_play_idx, _)| SimpleAction::Activate {
                    player: opponent,
                    in_play_idx,
                })
                .collect();
            if choices.is_empty() {
                return; // "If you do" fails: nothing is switched, so no follow-up damage.
            }
            if switch_damage > 0 {
                // The Pokémon switched in is chosen below, so the damage takes the coin-flipping
                // path when any Benched candidate has a coin Ability; it is checked on the new
                // Active when it resolves.
                let coin_target = state
                    .enumerate_bench_pokemon(opponent)
                    .any(|(_, pokemon)| coin_damage_prevention(state, pokemon).is_some());
                state.move_generation_stack.push((
                    action.actor,
                    vec![queued_attack_damage_choice(
                        action.actor,
                        &attack,
                        switch_damage,
                        0,
                        coin_target,
                    )],
                ));
            }
            state.move_generation_stack.push((action.actor, choices));
        })
    };
    if coin_flip {
        AttackOutcomes::binary_coin(
            make_outcome(),
            AttackOutcome::damage(vec![(fixed_damage, true, 0)]),
        )
    } else {
        AttackOutcomes::single(make_outcome())
    }
}

/// Ho-Oh - Blessed Burn / Diancie - Diamond Storm: "Heal N damage from each of your <subset>
/// Pokémon." Goes through `State::heal_each_pokemon`, so Claydol's Heal Block still stops it.
fn heal_each_your_pokemon_attack(
    damage: u32,
    amount: u32,
    benched_only: bool,
    basic_only: bool,
    energy_type: Option<EnergyType>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let benched: Vec<usize> = state
            .enumerate_bench_pokemon(action.actor)
            .map(|(idx, _)| idx)
            .collect();
        let eligible: Vec<usize> = state
            .enumerate_in_play_pokemon(action.actor)
            .filter(|(idx, pokemon)| {
                (!benched_only || benched.contains(idx))
                    && (!basic_only || pokemon.card.is_basic())
                    && energy_type.is_none_or(|t| state.pokemon_is_type(pokemon, t))
            })
            .map(|(idx, _)| idx)
            .collect();
        for idx in eligible {
            state.heal_pokemon(action.actor, idx, amount);
        }
    })
}

/// Celebi - Temporal Leaves: "If your opponent's Active Pokémon is an evolved Pokémon, devolve it
/// by putting the highest Stage Evolution card on it into your opponent's hand."
///
/// The inverse of `apply_evolve`: damage counters, Energy and any attached Tool stay with the
/// Pokémon that is left behind, which can knock it out outright if it now has more damage than the
/// lower stage has HP. Skipped when the damage already knocked the defender out, so devolving never
/// changes *which* card is discarded for the knockout.
fn devolve_opponent_active(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        let Some(active) = state.in_play_pokemon[opponent][0].as_ref() else {
            return;
        };
        if active.is_knocked_out() || active.cards_behind.is_empty() {
            return;
        }
        let mut active = state.in_play_pokemon[opponent][0]
            .take()
            .expect("Active Pokemon should be there when devolving it");
        let top_card = active.card.clone();
        let previous = active
            .cards_behind
            .pop()
            .expect("cards_behind was checked to be non-empty");

        let mut devolved = PlayedCard::from_card(&previous);
        devolved.apply_damage(active.get_damage_counters());
        devolved.attached_energy = active.attached_energy.clone();
        devolved.attached_tools = active.attached_tools.clone();
        devolved.cards_behind = active.cards_behind.clone();
        // A Giant Bomb this attack's damage has set off stays attached and still answers, as a Rocky Helmet
        // does (`handle_attack_retaliation`).
        if active.remove_effect(&CardEffect::GiantBombSetOff) {
            devolved.add_effect(CardEffect::GiantBombSetOff, 0);
        }

        state.in_play_pokemon[opponent][0] = Some(devolved);
        state.hands[opponent].push(top_card);
        state.discard_excess_tools(opponent, 0);
        state.refresh_hp_bonuses_all();
    })
}

/// Xerneas - Geoburst: Damage reduced by self damage
fn damage_reduced_by_self_damage_attack(state: &State, attack: &Attack) -> AttackOutcomes {
    let active = state.get_active(state.current_player);
    let damage_taken = active.get_damage_counters();
    let actual_damage = attack.fixed_damage.saturating_sub(damage_taken);
    active_damage_doutcome(actual_damage)
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, SeedableRng};

    use crate::{
        actions::{Action, SimpleAction},
        card_ids::CardId,
        database::get_card_by_enum,
        models::{Card, EnergyType, PlayedCard},
        State,
    };

    use super::{extra_or_self_damage_attack, forecast_effect_attack_by_mechanic};

    #[test]
    fn scavenge_forecasts_one_equal_branch_per_physical_item_copy() {
        let potion = get_card_by_enum(CardId::PA001Potion);
        let poke_ball = get_card_by_enum(CardId::PA005PokeBall);
        let mut state = State::default();
        state.current_player = 0;
        state.discard_piles[0] = vec![potion.clone(), potion, poke_ball];
        let Card::Pokemon(slowpoke) = get_card_by_enum(CardId::B4a025TeamRocketsSlowpoke) else {
            panic!("Team Rocket's Slowpoke should be a Pokémon");
        };
        let attack = &slowpoke.attacks[0];
        let effect = attack.effect.as_deref().expect("Scavenge has effect text");
        let mechanic = crate::actions::effect_mechanic_map::EFFECT_MECHANIC_MAP
            .get(effect)
            .expect("Scavenge should be mapped");

        let (probabilities, mutations) =
            forecast_effect_attack_by_mechanic(0, &state, attack, mechanic).into_branches();
        assert_eq!(probabilities.len(), 3);
        assert!(probabilities
            .iter()
            .all(|probability| (*probability - 1.0 / 3.0).abs() < f64::EPSILON));

        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: false,
        };
        let mut potion_branches = 0;
        let mut poke_ball_branches = 0;
        for (branch_idx, mutation) in mutations.into_iter().enumerate() {
            let mut branch_state = state.clone();
            let mut rng = StdRng::seed_from_u64(branch_idx as u64);
            mutation(&mut rng, &mut branch_state, &action);
            assert_eq!(branch_state.hands[0].len(), 1);
            if branch_state.hands[0][0] == get_card_by_enum(CardId::PA001Potion) {
                potion_branches += 1;
            } else if branch_state.hands[0][0] == get_card_by_enum(CardId::PA005PokeBall) {
                poke_ball_branches += 1;
            } else {
                panic!("Scavenge recovered a non-Item candidate");
            }
        }
        assert_eq!(potion_branches, 2);
        assert_eq!(poke_ball_branches, 1);
    }

    #[test]
    fn switching_clears_both_pile_driving_hammer_cost_riders() {
        use crate::{
            actions::apply_action_helpers::apply_activate, effects::CardEffect,
            hooks::get_retreat_cost_for_player,
        };

        let mut state = State::default();
        state.current_player = 1;
        let mut defender = PlayedCard::from_id(CardId::A1001Bulbasaur);
        defender.add_effect(CardEffect::IncreasedAttackCost { amount: 2 }, 1);
        defender.add_effect(CardEffect::IncreasedRetreatCost { amount: 2 }, 1);
        state.in_play_pokemon[1][0] = Some(defender);
        state.in_play_pokemon[1][1] = Some(PlayedCard::from_id(CardId::A1033Charmander));

        apply_activate(1, &mut state, 1);
        apply_activate(1, &mut state, 1);

        let repromoted = state.get_active(1);
        assert!(repromoted.get_active_effects().is_empty());
        assert_eq!(
            get_retreat_cost_for_player(&state, 1, repromoted),
            vec![EnergyType::Colorless]
        );
        let Card::Pokemon(card) = &repromoted.card else {
            panic!("Bulbasaur should be a Pokémon");
        };
        assert_eq!(
            crate::hooks::get_attack_cost(&card.attacks[0].energy_required, &state, 1),
            card.attacks[0].energy_required
        );
    }

    #[test]
    fn test_extra_or_self_damage_attack_double_ko_promotes() {
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();

        state.current_player = 0;
        state.turn_count = 3;

        // Attacker (Electabuzz) at 20 HP, with bench for promotion
        state.in_play_pokemon[0][0] = Some(
            PlayedCard::from_id(CardId::A1101Electabuzz)
                .with_energy(vec![EnergyType::Lightning, EnergyType::Lightning])
                .with_remaining_hp(20),
        );
        state.in_play_pokemon[0][1] = Some(PlayedCard::from_id(CardId::A1001Bulbasaur));

        // Opponent active at 40 HP so base damage KOs, with bench for promotion
        state.in_play_pokemon[1][0] =
            Some(PlayedCard::from_id(CardId::A1001Bulbasaur).with_remaining_hp(40));
        state.in_play_pokemon[1][1] = Some(PlayedCard::from_id(CardId::A1001Bulbasaur));

        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        let (_probs, mut muts) = extra_or_self_damage_attack(40, 40, 20).into_branches();
        // Tails outcome: base damage + self damage
        let mutation = muts.remove(1);
        mutation(&mut rng, &mut state, &action);

        // Both actives should be knocked out
        assert!(state.in_play_pokemon[0][0].is_none());
        assert!(state.in_play_pokemon[1][0].is_none());

        let mut has_promo_0 = false;
        let mut has_promo_1 = false;
        for (player, actions) in state.move_generation_stack.iter() {
            if actions
                .iter()
                .any(|a| matches!(a, SimpleAction::Promote { .. }))
            {
                if *player == 0 {
                    has_promo_0 = true;
                } else if *player == 1 {
                    has_promo_1 = true;
                }
            }
        }

        assert!(has_promo_0, "Expected promotion for player 0");
        assert!(has_promo_1, "Expected promotion for player 1");
    }

    #[test]
    fn test_extra_or_self_damage_attack_self_ko_promotes_attacker() {
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();

        state.current_player = 0;
        state.turn_count = 3;

        // Attacker (Electabuzz) at 20 HP, with bench for promotion
        state.in_play_pokemon[0][0] = Some(
            PlayedCard::from_id(CardId::A1101Electabuzz)
                .with_energy(vec![EnergyType::Lightning, EnergyType::Lightning])
                .with_remaining_hp(20),
        );
        state.in_play_pokemon[0][1] = Some(PlayedCard::from_id(CardId::A1001Bulbasaur));

        // Opponent active survives base damage
        state.in_play_pokemon[1][0] = Some(PlayedCard::from_id(CardId::A1001Bulbasaur));

        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        let (_probs, mut muts) = extra_or_self_damage_attack(40, 40, 20).into_branches();
        // Tails outcome: base damage + self damage
        let mutation = muts.remove(1);
        mutation(&mut rng, &mut state, &action);

        // Attacker active should be knocked out, opponent active should remain
        assert!(state.in_play_pokemon[0][0].is_none());
        assert!(state.in_play_pokemon[1][0].is_some());

        let has_promo_0 = state.move_generation_stack.iter().any(|(player, actions)| {
            *player == 0
                && actions
                    .iter()
                    .any(|a| matches!(a, SimpleAction::Promote { .. }))
        });
        let has_promo_1 = state.move_generation_stack.iter().any(|(player, actions)| {
            *player == 1
                && actions
                    .iter()
                    .any(|a| matches!(a, SimpleAction::Promote { .. }))
        });

        assert!(has_promo_0, "Expected promotion for player 0");
        assert!(!has_promo_1, "Did not expect promotion for player 1");
    }
}

/// Porygon-Z - Cyberjack: Extra damage per trainer in opponent deck
fn extra_damage_per_trainer_in_opponent_deck_attack(
    state: &State,
    base_damage: u32,
    damage_per_trainer: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let trainer_count = state.decks[opponent]
        .cards
        .iter()
        .filter(|card| matches!(card, crate::models::Card::Trainer(_)))
        .count() as u32;
    let total_damage = base_damage + (trainer_count * damage_per_trainer);
    active_damage_doutcome(total_damage)
}

/// Chandelure - Past Friends: Extra damage per Supporter in your discard pile.
fn extra_damage_per_trainer_type_in_discard_attack(
    state: &State,
    base_damage: u32,
    trainer_type: TrainerType,
    damage_per_card: u32,
) -> AttackOutcomes {
    let card_count = state.discard_piles[state.current_player]
        .iter()
        .filter(|card| {
            matches!(
                card,
                Card::Trainer(trainer) if trainer.trainer_card_type.is_printed_as(&trainer_type)
            )
        })
        .count() as u32;
    let total_damage = base_damage + (card_count * damage_per_card);
    active_damage_doutcome(total_damage)
}

fn extra_damage_per_pokemon_type_in_discard_attack(
    state: &State,
    base_damage: u32,
    energy_type: EnergyType,
    damage_per_pokemon: u32,
) -> AttackOutcomes {
    let pokemon_count = state.discard_piles[state.current_player]
        .iter()
        .filter(|card| card.is_type(energy_type))
        .count() as u32;
    let total_damage = base_damage + (pokemon_count * damage_per_pokemon);
    active_damage_doutcome(total_damage)
}

// Hisuian Zoroark ex - Spiteful Illusion: Extra damage per Pokemon in own discard pile
fn extra_damage_per_pokemon_in_discard_attack(
    state: &State,
    base_damage: u32,
    damage_per_pokemon: u32,
) -> AttackOutcomes {
    let pokemon_count = state.discard_piles[state.current_player]
        .iter()
        .filter(|card| matches!(card, Card::Pokemon(_)))
        .count() as u32;
    let total_damage = base_damage + (pokemon_count * damage_per_pokemon);
    active_damage_doutcome(total_damage)
}

/// Mega Manectric ex - Lightning Accelerator: Extra damage per point you have gotten
fn extra_damage_per_own_point_attack(
    state: &State,
    base_damage: u32,
    damage_per_point: u32,
) -> AttackOutcomes {
    let points = state.points[state.current_player] as u32;
    let total_damage = base_damage + (points * damage_per_point);
    active_damage_doutcome(total_damage)
}

/// Extra damage if a card with the specified name is in the attacker's discard pile.
fn extra_damage_if_card_in_discard_attack(
    state: &State,
    base_damage: u32,
    card_name: String,
    extra_damage: u32,
) -> AttackOutcomes {
    let has_card_in_discard = state.discard_piles[state.current_player]
        .iter()
        .any(|card| card.get_name() == card_name);
    let total_damage = if has_card_in_discard {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(total_damage)
}

/// Magnezone - Mirror Shot: Coin flip to block opponent attack next turn
fn coin_flip_to_block_attack_next_turn(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        if state.prevents_attack_effects(opponent, 0) {
            return;
        }
        state
            .get_active_mut(opponent)
            .add_effect(CardEffect::CoinFlipToBlockAttack, 1);
    })
}

fn first_attack_bonus_turn_effect(
    state: &State,
    base_damage: u32,
    effect: TurnEffect,
    duration: u8,
) -> AttackOutcomes {
    let is_first = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .map(|p| !p.has_attacked_since_play)
        .unwrap_or(false);
    active_damage_effect_doutcome(base_damage, move |_, state, action| {
        if is_first {
            state.add_turn_effect(effect.clone(), duration);
        }
        if let Some(attacker) = state.in_play_pokemon[action.actor][0].as_mut() {
            attacker.has_attacked_since_play = true;
        }
    })
}

fn first_attack_bonus_damage_and_status(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    let is_first = state.in_play_pokemon[state.current_player][0]
        .as_ref()
        .map(|p| !p.has_attacked_since_play)
        .unwrap_or(false);
    let damage = if is_first {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_effect_doutcome(damage, move |_, state, action| {
        if is_first {
            let opponent = (action.actor + 1) % 2;
            for status in &conditions {
                state.apply_attack_status_condition(opponent, 0, *status);
            }
        }
        if let Some(attacker) = state.in_play_pokemon[action.actor][0].as_mut() {
            attacker.has_attacked_since_play = true;
        }
    })
}

#[cfg(test)]
mod test {
    use rand::{rngs::StdRng, RngCore, SeedableRng};

    use crate::{
        actions::{outcomes::CoinPaths, Action},
        card_ids::CardId,
        database::get_card_by_enum,
        hooks::to_playable_card,
    };

    use super::*;

    #[test]
    fn test_arceus_does_90_damage() {
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        let receiver = get_card_by_enum(CardId::A1003Venusaur); // 160 hp
        state.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
        let attacker = get_card_by_enum(CardId::A2a071ArceusEx);
        state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        let some_base_pokemon = get_card_by_enum(CardId::A1001Bulbasaur);
        state.in_play_pokemon[0][1] = Some(to_playable_card(&some_base_pokemon, false));

        let (_, mut lazy_mutations) =
            bench_count_damage_attack(&state, 70, true, 20, None, &None, &BenchSide::YourBench)
                .into_branches();
        lazy_mutations.remove(0)(&mut rng, &mut state, &action);

        assert_eq!(state.get_active(1).get_remaining_hp(), 70);
    }

    #[test]
    fn test_generate_energy_distributions() {
        // 1 pokemon, 1 head
        let fire_pokemon = vec![1];
        let choices = generate_energy_distributions(&fire_pokemon, 1);
        assert_eq!(choices.len(), 1);
        if let SimpleAction::Attach { attachments, .. } = &choices[0] {
            assert_eq!(attachments, &[(1, EnergyType::Fire, 1)]);
        } else {
            panic!("Expected SimpleAction::Attach");
        }

        // 1 pokemon, 2 heads
        let choices = generate_energy_distributions(&fire_pokemon, 2);
        assert_eq!(choices.len(), 1);
        if let SimpleAction::Attach { attachments, .. } = &choices[0] {
            assert_eq!(attachments, &[(2, EnergyType::Fire, 1)]);
        } else {
            panic!("Expected SimpleAction::Attach");
        }

        // 2 pokemon, 2 heads
        let fire_pokemon = vec![1, 2];
        let choices = generate_energy_distributions(&fire_pokemon, 2);
        assert_eq!(choices.len(), 3);
        let expected_distributions = [
            vec![(2, EnergyType::Fire, 2)],
            vec![(1, EnergyType::Fire, 1), (1, EnergyType::Fire, 2)],
            vec![(2, EnergyType::Fire, 1)],
        ];
        for (i, choice) in choices.iter().enumerate() {
            if let SimpleAction::Attach { attachments, .. } = choice {
                assert_eq!(attachments, &expected_distributions[i]);
            } else {
                panic!("Expected SimpleAction::Attach");
            }
        }

        // 2 pokemon, 3 heads
        let choices = generate_energy_distributions(&fire_pokemon, 3);
        assert_eq!(choices.len(), 4);
        let expected_distributions = [
            vec![(3, EnergyType::Fire, 2)],
            vec![(1, EnergyType::Fire, 1), (2, EnergyType::Fire, 2)],
            vec![(2, EnergyType::Fire, 1), (1, EnergyType::Fire, 2)],
            vec![(3, EnergyType::Fire, 1)],
        ];
        for (i, choice) in choices.iter().enumerate() {
            if let SimpleAction::Attach { attachments, .. } = choice {
                assert_eq!(attachments, &expected_distributions[i]);
            } else {
                panic!("Expected SimpleAction::Attach");
            }
        }

        // 3 pokemon, 2 heads
        let fire_pokemon = vec![1, 2, 3];
        let choices = generate_energy_distributions(&fire_pokemon, 2);
        assert_eq!(choices.len(), 6);
        let expected_distributions = [
            vec![(2, EnergyType::Fire, 3)],
            vec![(1, EnergyType::Fire, 2), (1, EnergyType::Fire, 3)],
            vec![(2, EnergyType::Fire, 2)],
            vec![(1, EnergyType::Fire, 1), (1, EnergyType::Fire, 3)],
            vec![(1, EnergyType::Fire, 1), (1, EnergyType::Fire, 2)],
            vec![(2, EnergyType::Fire, 1)],
        ];
        for (i, choice) in choices.iter().enumerate() {
            if let SimpleAction::Attach { attachments, .. } = choice {
                assert_eq!(attachments, &expected_distributions[i]);
            } else {
                panic!("Expected SimpleAction::Attach");
            }
        }
    }

    #[test]
    fn test_flip_until_tails_probabilities() {
        let mut state = State::default();
        let attacker = get_card_by_enum(CardId::B1211Wooloo);
        let receiver = get_card_by_enum(CardId::A1003Venusaur);
        state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        state.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
        let attack = state.get_active(0).get_attacks()[0].clone();
        let outcomes = flip_until_tails_attack(0, &state, &attack, 0, 20);
        let branches = outcomes.into_outcomes().into_branches_with_coin_paths();
        let probabilities = branches
            .iter()
            .map(|(probability, _, _)| *probability)
            .collect::<Vec<_>>();

        // Venusaur has 160 HP, so 8 heads is the proven lethal saturation boundary.
        assert_eq!(probabilities.len(), 9);

        // Check first few probabilities match geometric distribution
        // P(0 heads) = 0.5, P(1 heads) = 0.25, P(2 heads) = 0.125, etc.
        assert!((probabilities[0] - 0.5).abs() < 0.001);
        assert!((probabilities[1] - 0.25).abs() < 0.001);
        assert!((probabilities[2] - 0.125).abs() < 0.001);

        // Check probabilities sum to approximately 1
        let sum: f64 = probabilities.iter().sum();
        assert!((sum - 1.0).abs() < 0.001);
        assert_eq!(
            branches.last().unwrap().2,
            CoinPaths::UntilTailsAtLeast { min_heads: 8 }
        );
    }

    /// Forecast the given attacker's flip-until-tails attack through the real effect map, apply the
    /// `heads`-th outcome, and return the damage dealt to a 160-HP receiver (which survives every
    /// outcome tested here). Exercises the full card -> EFFECT_MECHANIC_MAP -> mechanic pipeline.
    fn flip_until_tails_map_damage(attacker_id: CardId, heads: usize) -> u32 {
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();
        let attacker = get_card_by_enum(attacker_id);
        let receiver = get_card_by_enum(CardId::A1003Venusaur); // 160 HP, no Fire weakness triggered
        state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        state.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
        let attack = state
            .get_active(0)
            .get_attacks()
            .iter()
            .find(|a| {
                a.effect
                    .as_deref()
                    .is_some_and(|e| e.contains("until you get tails"))
            })
            .cloned()
            .expect("attacker should have a flip-until-tails attack");
        let mechanic = EFFECT_MECHANIC_MAP
            .get(attack.effect.as_deref().unwrap())
            .expect("flip-until-tails effect should be mapped");
        let (_probabilities, mut mutations) =
            forecast_effect_attack_by_mechanic(0, &state, &attack, mechanic).into_branches();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: false,
        };
        mutations.remove(heads)(&mut rng, &mut state, &action);
        160 - state.get_active(1).get_remaining_hp()
    }

    #[test]
    fn test_flip_until_tails_family_effect_map_wiring() {
        // "N more damage for each heads" -> bonus mechanic (base from fixed_damage);
        // "N damage for each heads" -> base-less mechanic.
        assert!(matches!(
            EFFECT_MECHANIC_MAP.get(
                "Flip a coin until you get tails. This attack does 30 more damage for each heads."
            ),
            Some(Mechanic::FlipUntilTailsBonusDamage {
                damage_per_heads: 30
            })
        ));
        assert!(matches!(
            EFFECT_MECHANIC_MAP.get(
                "Flip a coin until you get tails. This attack does 40 more damage for each heads."
            ),
            Some(Mechanic::FlipUntilTailsBonusDamage {
                damage_per_heads: 40
            })
        ));
        assert!(matches!(
            EFFECT_MECHANIC_MAP
                .get("Flip a coin until you get tails. This attack does 40 damage for each heads."),
            Some(Mechanic::FlipUntilTailsDamage {
                damage_per_heads: 40
            })
        ));
        assert!(matches!(
            EFFECT_MECHANIC_MAP
                .get("Flip a coin until you get tails. This attack does 30 damage for each heads."),
            Some(Mechanic::FlipUntilTailsDamage {
                damage_per_heads: 30
            })
        ));
        assert!(matches!(
            EFFECT_MECHANIC_MAP
                .get("Flip a coin until you get tails. This attack does 70 damage for each heads."),
            Some(Mechanic::FlipUntilTailsDamage {
                damage_per_heads: 70
            })
        ));
    }

    #[test]
    fn test_flip_until_tails_bonus_attack_adds_base_and_scales() {
        // Base is dealt even on an immediate tails; each heads adds `damage_per_heads`.
        let attacker = get_card_by_enum(CardId::B3a051IronTreads);
        let receiver = get_card_by_enum(CardId::A1003Venusaur); // 160 HP
        for (heads, expected_damage) in [(0usize, 50u32), (1, 80), (2, 110)] {
            let mut rng = StdRng::seed_from_u64(0);
            let mut state = State::default();
            state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
            state.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
            let attack = state.get_active(0).get_attacks()[0].clone();
            let (_probabilities, mut mutations) =
                flip_until_tails_attack(0, &state, &attack, 50, 30).into_branches();
            let action = Action {
                actor: 0,
                action: SimpleAction::Attack(crate::models::Attack {
                    energy_required: vec![],
                    title: String::new(),
                    fixed_damage: 0,
                    effect: None,
                }),
                is_stack: false,
            };
            mutations.remove(heads)(&mut rng, &mut state, &action);
            assert_eq!(
                state.get_active(1).get_remaining_hp(),
                160 - expected_damage,
                "{heads} heads should deal 50 + {heads}*30"
            );
        }
    }

    #[test]
    fn test_flip_until_tails_bonus_base_comes_from_card_fixed_damage() {
        // Iron Treads (50 base) and Rayquaza (70 base) share the exact "30 more" effect text but
        // different `fixed_damage` -> the base must come from the card, not a constant in the map.
        assert_eq!(flip_until_tails_map_damage(CardId::B3a051IronTreads, 0), 50);
        assert_eq!(flip_until_tails_map_damage(CardId::B3a051IronTreads, 1), 80);
        assert_eq!(flip_until_tails_map_damage(CardId::PA063Rayquaza, 0), 70);
        assert_eq!(flip_until_tails_map_damage(CardId::PA063Rayquaza, 1), 100);
        // "40 more" cluster.
        assert_eq!(
            flip_until_tails_map_damage(CardId::A2125LickilickyEx, 0),
            100
        );
        assert_eq!(
            flip_until_tails_map_damage(CardId::A2125LickilickyEx, 1),
            140
        );

        // No-base ("N damage for each heads") cards deal nothing on an immediate tails.
        assert_eq!(flip_until_tails_map_damage(CardId::B1211Wooloo, 0), 0);
        assert_eq!(flip_until_tails_map_damage(CardId::B1211Wooloo, 1), 40);
        assert_eq!(flip_until_tails_map_damage(CardId::B4a064Furfrou, 0), 0);
        assert_eq!(flip_until_tails_map_damage(CardId::B4a064Furfrou, 1), 30);
        assert_eq!(
            flip_until_tails_map_damage(CardId::A3118AlolanDugtrio, 0),
            0
        );
        assert_eq!(
            flip_until_tails_map_damage(CardId::A3118AlolanDugtrio, 1),
            70
        );
    }

    fn furfrou_attack() -> Attack {
        match get_card_by_enum(CardId::B4a064Furfrou) {
            Card::Pokemon(card) => card.attacks[0].clone(),
            _ => panic!("Furfrou must be a Pokemon"),
        }
    }

    fn resolve_raw_active_damage(
        state: &State,
        acting_player: usize,
        attack: &Attack,
        raw_damage: u32,
    ) -> (Vec<f64>, Vec<State>) {
        let action = Action {
            actor: acting_player,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: false,
        };
        let (probabilities, mutations) = finish_attack_from_effect_outcomes(
            acting_player,
            state,
            attack,
            false,
            AttackOutcomes::single(active_damage_outcome(raw_damage)),
        )
        .into_branches();
        let states = mutations
            .into_iter()
            .map(|mutation| {
                let mut next = state.clone();
                let mut rng = StdRng::seed_from_u64(17);
                mutation(&mut rng, &mut next, &action);
                next
            })
            .collect();
        (probabilities, states)
    }

    #[test]
    fn geometric_saturation_includes_threshold_finite_and_defender_coin_reductions() {
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        let mut defender =
            to_playable_card(&get_card_by_enum(CardId::A1003Venusaur), false).with_remaining_hp(60);
        defender.add_effect(CardEffect::ReduceDamageFromAttacks { amount: 20 }, 1);
        defender.add_effect(CardEffect::CoinFlipToReduceIncomingDamage { amount: 80 }, 1);
        defender.add_effect(CardEffect::PreventDamageIfLessOrEqual { threshold: 100 }, 1);
        state.in_play_pokemon[1][0] = Some(defender);
        let attack = furfrou_attack();
        let required = crate::hooks::active_attack_damage_saturation_requirement(
            &state,
            0,
            DamageModifierContext {
                attack_name: Some(&attack.title),
                attack_effect: attack.effect.as_deref(),
            },
        );
        assert_eq!(required, 201, "60 HP, -20, coin -80, and >100 threshold");

        let at_boundary = resolve_raw_active_damage(&state, 0, &attack, 210);
        let above_boundary = resolve_raw_active_damage(&state, 0, &attack, 240);
        assert_eq!(at_boundary.0, above_boundary.0);
        assert_eq!(at_boundary.1, above_boundary.1);
        assert_eq!(
            at_boundary.1.len(),
            2,
            "defender coin stays independently priced"
        );

        let mut prevented_state = State::default();
        prevented_state.in_play_pokemon[0][0] = state.in_play_pokemon[0][0].clone();
        let mut prevented = to_playable_card(&get_card_by_enum(CardId::A1003Venusaur), false);
        prevented.add_effect(CardEffect::PreventAllDamageAndEffects, 1);
        prevented_state.in_play_pokemon[1][0] = Some(prevented);
        let prevented_at_boundary = resolve_raw_active_damage(&prevented_state, 0, &attack, 180);
        let prevented_above_boundary = resolve_raw_active_damage(&prevented_state, 0, &attack, 210);
        assert_eq!(
            prevented_at_boundary, prevented_above_boundary,
            "full prevention stays identical above the conservative HP boundary"
        );
        assert_eq!(
            prevented_at_boundary.1[0].get_active(1).get_remaining_hp(),
            160
        );
    }

    /// R8-06b. Eviolite (C1 123, "The Basic Pokémon this card is attached to takes -20 damage from
    /// attacks from your opponent's Pokémon") is one of the finite reductions the bound adds: on a
    /// Basic Bulbasaur at 60 HP it is 60 + 20, and every larger hit is the same knockout. 70 is not
    /// (50 after Eviolite).
    #[test]
    fn geometric_saturation_includes_eviolite() {
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        let defender = to_playable_card(&get_card_by_enum(CardId::A1001Bulbasaur), false)
            .with_remaining_hp(60)
            .with_tool(get_card_by_enum(CardId::C1123Eviolite));
        state.in_play_pokemon[1][0] = Some(defender);
        let attack = furfrou_attack();
        let required = crate::hooks::active_attack_damage_saturation_requirement(
            &state,
            0,
            DamageModifierContext {
                attack_name: Some(&attack.title),
                attack_effect: attack.effect.as_deref(),
            },
        );
        assert_eq!(required, 80, "60 HP and Eviolite's -20");

        let at_boundary = resolve_raw_active_damage(&state, 0, &attack, 80);
        let above_boundary = resolve_raw_active_damage(&state, 0, &attack, 110);
        assert_eq!(at_boundary, above_boundary);
        let below_boundary = resolve_raw_active_damage(&state, 0, &attack, 70);
        assert_eq!(
            below_boundary.1[0].get_active(1).get_remaining_hp(),
            10,
            "70 - 20 = 50 on 60 HP"
        );
    }

    #[test]
    fn saturation_and_next_head_are_equivalent_through_guts_and_hala() {
        let attack = furfrou_attack();

        let mut guts_state = State::default();
        guts_state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        guts_state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A3096Conkeldurr),
            false,
        ));
        let at_boundary = resolve_raw_active_damage(&guts_state, 0, &attack, 150);
        let above_boundary = resolve_raw_active_damage(&guts_state, 0, &attack, 180);
        assert_eq!(at_boundary.0, vec![0.5, 0.5]);
        assert_eq!(at_boundary, above_boundary);

        let mut hala_state = State::default();
        hala_state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        hala_state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A3091Hariyama),
            false,
        ));
        hala_state.add_turn_effect(
            TurnEffect::SurviveKnockoutForSpecificPokemon {
                remaining_hp: 10,
                pokemon_names: vec!["Hariyama".to_string()],
                player: 1,
            },
            0,
        );
        let boundary = crate::hooks::active_attack_damage_saturation_requirement(
            &hala_state,
            0,
            DamageModifierContext {
                attack_name: Some(&attack.title),
                attack_effect: attack.effect.as_deref(),
            },
        ) as u32;
        assert_eq!(
            resolve_raw_active_damage(&hala_state, 0, &attack, boundary),
            resolve_raw_active_damage(&hala_state, 0, &attack, boundary + 30)
        );
    }

    #[test]
    fn immediate_tails_is_a_noop_and_does_not_consume_disguise() {
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B2073MimikyuEx),
            false,
        ));
        let attack = furfrou_attack();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: false,
        };
        let (_, mut mutations) = forecast_attack(0, &state, &attack, false).into_branches();
        let mut rng = StdRng::seed_from_u64(1);
        mutations.remove(0)(&mut rng, &mut state, &action);
        assert_eq!(state.get_active(1).get_remaining_hp(), 120);
        assert!(!state.get_active(1).prevent_first_attack_damage_used);
    }

    #[test]
    fn will_forces_furfrou_coin_before_defender_reduction_coin() {
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B3b050HisuianGoodra),
            false,
        ));
        state.set_pending_will_first_heads();
        let attack = furfrou_attack();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack),
            is_stack: false,
        };
        let branches =
            crate::actions::forecast_action(&state, &action).into_branches_with_coin_paths();
        assert_eq!(
            branches.len(),
            16,
            "eight forced attack-head classes each retain two defender-coin branches"
        );
        for (_, mutation, coin_paths) in branches {
            match coin_paths {
                CoinPaths::Exact(paths) => assert!(paths.iter().all(|path| {
                    path.0.first() == Some(&true) && path.0.last() == Some(&false)
                })),
                CoinPaths::UntilTailsAtLeast { min_heads } => assert!(min_heads >= 1),
                CoinPaths::None => panic!("defender split must retain attacker coin metadata"),
            }
            let mut next = state.clone();
            let mut rng = StdRng::seed_from_u64(5);
            mutation(&mut rng, &mut next, &action);
            assert!(!next.has_pending_will_first_heads());
        }
    }

    #[test]
    fn copied_geometric_attack_uses_explicit_actor_and_targets_their_opponent() {
        let mut state = State::default();
        state.current_player = 0;
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A1003Venusaur),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        let attack = furfrou_attack();
        let action = Action {
            actor: 1,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: true,
        };
        let (_, mut mutations) = forecast_attack(1, &state, &attack, true).into_branches();
        let mut rng = StdRng::seed_from_u64(2);
        mutations.remove(1)(&mut rng, &mut state, &action);
        assert_eq!(state.get_active(0).get_remaining_hp(), 130);
        assert_eq!(state.get_active(1).get_remaining_hp(), 70);
    }

    #[test]
    fn long_concrete_path_selects_the_saturated_furfrou_successor() {
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a064Furfrou),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A1003Venusaur),
            false,
        ));
        let attack = furfrou_attack();
        let base = forecast_attack_effect(0, &state, &attack);
        let branches = base.into_outcomes().into_branches_with_coin_paths();
        assert_eq!(
            branches.last().unwrap().2,
            CoinPaths::UntilTailsAtLeast { min_heads: 6 }
        );
        let mut long_path = vec![true; 12];
        long_path.push(false);
        let selected = forecast_attack_effect(0, &state, &attack)
            .select_coin_path(&long_path)
            .expect("a terminating path above K belongs to the symbolic tail");
        let outcomes = finish_attack_from_effect_outcomes(0, &state, &attack, false, selected);
        let (_, mut mutations) = outcomes.into_branches();
        assert_eq!(mutations.len(), 1);
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack),
            is_stack: false,
        };
        let mut rng = StdRng::seed_from_u64(3);
        mutations.remove(0)(&mut rng, &mut state, &action);
        assert!(state.in_play_pokemon[1][0].is_none());
    }

    #[test]
    fn test_fixed_coin_probabilistic_attack() {
        // Test Jolteon Pin Missile (4 coins, 40 damage each)
        let (probabilities, _mutations) = AttackOutcomes::binomial_by_heads(4, |heads| {
            active_damage_outcome((heads as u32) * 40)
        })
        .into_branches();

        // Check we have 5 outcomes (0 to 4 heads)
        assert_eq!(probabilities.len(), 5);

        // Check that probabilities match expected binomial distribution for 4 coins
        assert!((probabilities[0] - 0.0625).abs() < 0.001); // 0 heads
        assert!((probabilities[1] - 0.25).abs() < 0.001); // 1 heads
        assert!((probabilities[2] - 0.375).abs() < 0.001); // 2 heads
        assert!((probabilities[3] - 0.25).abs() < 0.001); // 3 heads
        assert!((probabilities[4] - 0.0625).abs() < 0.001); // 4 heads
    }

    #[test]
    fn test_celebi_powerful_bloom_probabilities() {
        // Test with 2 energy attached (2 coins)
        let mut state = State::default();

        // Set up a Pokemon in the active position
        let celebi = get_card_by_enum(CardId::A1a003CelebiEx);
        state.in_play_pokemon[0][0] = Some(to_playable_card(&celebi, false));

        state.attach_energy_from_zone(0, 0, EnergyType::Grass, 1, false);
        state.attach_energy_from_zone(0, 0, EnergyType::Fire, 1, false);

        let (probabilities, _mutations) = celebi_powerful_bloom(&state).into_branches();

        // Should have 3 outcomes (0, 1, 2 heads)
        assert_eq!(probabilities.len(), 3);

        // Check probabilities for 2 coins: 0.25, 0.5, 0.25
        assert!((probabilities[0] - 0.25).abs() < 0.001); // 0 heads: C(2,0) / 4 = 1/4
        assert!((probabilities[1] - 0.5).abs() < 0.001); // 1 heads: C(2,1) / 4 = 2/4
        assert!((probabilities[2] - 0.25).abs() < 0.001); // 2 heads: C(2,2) / 4 = 1/4

        // Test with no energy attached
        let mut state_no_energy = State::default();
        state_no_energy.in_play_pokemon[0][0] = Some(to_playable_card(&celebi, false));
        let (probabilities_no_energy, _) = celebi_powerful_bloom(&state_no_energy).into_branches();

        // Should have 1 outcome (0 damage)
        assert_eq!(probabilities_no_energy.len(), 1);
        assert!((probabilities_no_energy[0] - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_binomial_coefficient() {
        assert_eq!(Outcomes::binomial_coefficient(0, 0), 1);
        assert_eq!(Outcomes::binomial_coefficient(1, 0), 1);
        assert_eq!(Outcomes::binomial_coefficient(1, 1), 1);
        assert_eq!(Outcomes::binomial_coefficient(2, 0), 1);
        assert_eq!(Outcomes::binomial_coefficient(2, 1), 2);
        assert_eq!(Outcomes::binomial_coefficient(2, 2), 1);
        assert_eq!(Outcomes::binomial_coefficient(4, 2), 6);
        assert_eq!(Outcomes::binomial_coefficient(5, 3), 10);
        assert_eq!(Outcomes::binomial_coefficient(6, 2), 15);
    }

    #[test]
    fn test_single_coin_attacks() {
        // Test Ponyta Stomp (1 coin, 0 or 30 damage)
        let (probabilities, _mutations) =
            AttackOutcomes::binary_coin(active_damage_outcome(30), active_damage_outcome(0))
                .into_branches();
        assert_eq!(probabilities.len(), 2);
        assert!((probabilities[0] - 0.5).abs() < 0.001);
        assert!((probabilities[1] - 0.5).abs() < 0.001);

        // Test Rapidash Rising Lunge (1 coin, 0 or 60 damage)
        let (probabilities, _mutations) =
            AttackOutcomes::binary_coin(active_damage_outcome(60), active_damage_outcome(0))
                .into_branches();
        assert_eq!(probabilities.len(), 2);
        assert!((probabilities[0] - 0.5).abs() < 0.001);
        assert!((probabilities[1] - 0.5).abs() < 0.001);

        // Test Mankey Focus Fist (1 coin, 0 or 50 damage)
        let (probabilities, _mutations) =
            AttackOutcomes::binary_coin(active_damage_outcome(50), active_damage_outcome(0))
                .into_branches();
        assert_eq!(probabilities.len(), 2);
        assert!((probabilities[0] - 0.5).abs() < 0.001);
        assert!((probabilities[1] - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_guzzlord_grindcore_does_not_respect_oricorio_safeguard() {
        // Test that Guzzlord ex's Grindcore attack does damage to Oricorio
        // despite Oricorio's Safeguard ability (which should prevent damage from ex Pokemon)
        // The first mutation (0 heads, immediate tails) should still do 30 damage
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        // Set up Oricorio (with Safeguard ability) as the opponent's active
        let oricorio = get_card_by_enum(CardId::A3066Oricorio); // 70 HP, Safeguard ability
        state.in_play_pokemon[1][0] = Some(to_playable_card(&oricorio, false));

        // Set up Guzzlord ex as the attacker
        let guzzlord = get_card_by_enum(CardId::A3a043GuzzlordEx); // 170 HP ex Pokemon
        state.in_play_pokemon[0][0] = Some(to_playable_card(&guzzlord, false));

        let attack = state.get_active(0).get_attacks()[0].clone();
        let effect = attack
            .effect
            .as_ref()
            .expect("Guzzlord ex attack should have effect text");
        let mechanic = EFFECT_MECHANIC_MAP
            .get(effect.as_str())
            .expect("Guzzlord ex effect should be mapped");
        let (_probabilities, mut mutations) =
            forecast_effect_attack_by_mechanic(0, &state, &attack, mechanic).into_branches();

        // Apply the first outcome mutation and ensure Oricorio's Safeguard still blocks ex damage.
        mutations.remove(0)(&mut rng, &mut state, &action);

        // Verify Oricorio did NOT take damage
        assert_eq!(state.get_active(1).get_remaining_hp(), 70);
    }

    #[test]
    fn test_extra_damage_if_type_energy_in_play_attack() {
        let mut rng = StdRng::seed_from_u64(0);
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        let attacker = get_card_by_enum(CardId::B2a042BelliboltEx);
        let bench_lightning = get_card_by_enum(CardId::A2058Shinx);
        let receiver = get_card_by_enum(CardId::A1003Venusaur); // 160 HP

        let mut below_threshold = State::default();
        below_threshold.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        below_threshold.in_play_pokemon[0][1] = Some(to_playable_card(&bench_lightning, false));
        below_threshold.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
        below_threshold.attach_energy_from_zone(0, 0, EnergyType::Lightning, 2, false);
        below_threshold.attach_energy_from_zone(0, 1, EnergyType::Lightning, 1, false);

        let (_, mut below_mutations) = extra_damage_if_type_energy_in_play_attack(
            &below_threshold,
            70,
            EnergyType::Lightning,
            4,
            70,
        )
        .into_branches();
        below_mutations.remove(0)(&mut rng, &mut below_threshold, &action);
        assert_eq!(below_threshold.get_active(1).get_remaining_hp(), 90);

        let mut at_threshold = State::default();
        at_threshold.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        at_threshold.in_play_pokemon[0][1] = Some(to_playable_card(&bench_lightning, false));
        at_threshold.in_play_pokemon[1][0] = Some(to_playable_card(&receiver, false));
        at_threshold.attach_energy_from_zone(0, 0, EnergyType::Lightning, 2, false);
        at_threshold.attach_energy_from_zone(0, 1, EnergyType::Lightning, 2, false);

        let (_, mut threshold_mutations) = extra_damage_if_type_energy_in_play_attack(
            &at_threshold,
            70,
            EnergyType::Lightning,
            4,
            70,
        )
        .into_branches();
        threshold_mutations.remove(0)(&mut rng, &mut at_threshold, &action);
        assert_eq!(at_threshold.get_active(1).get_remaining_hp(), 20);
    }

    #[test]
    fn test_vaporeon_hyper_whirlpool_discards_without_duplicate_energy_panic() {
        let mut rng = StdRng::seed_from_u64(0);
        let mut state = State::default();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: String::new(),
                fixed_damage: 0,
                effect: None,
            }),
            is_stack: false,
        };

        let attacker = get_card_by_enum(CardId::A1080Vaporeon);
        state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));

        let defender = get_card_by_enum(CardId::A1001Bulbasaur);
        state.in_play_pokemon[1][0] = Some(
            to_playable_card(&defender, false)
                .with_energy(vec![EnergyType::Water, EnergyType::Lightning]),
        );

        let (_probs, mut mutations) = vaporeon_hyper_whirlpool(0, &state, 60)
            .select_coin_path(&[true, true, false])
            .expect("two heads should select the complete Energy-discard result")
            .into_branches();
        assert_eq!(mutations.len(), 1);
        mutations.remove(0)(&mut rng, &mut state, &action);

        assert_eq!(state.get_active(1).attached_energy.len(), 0);
    }

    #[test]
    fn protected_hyper_whirlpool_does_not_sample_irrelevant_energy_identity() {
        fn protected_state(energies: Vec<EnergyType>) -> State {
            let mut state = State::default();
            state.in_play_pokemon[0][0] = Some(to_playable_card(
                &get_card_by_enum(CardId::A3b016Vaporeon),
                false,
            ));
            state.in_play_pokemon[1][0] = Some(
                to_playable_card(&get_card_by_enum(CardId::PB024MegaLatiosEx), false)
                    .with_energy(energies)
                    .with_tool(get_card_by_enum(CardId::B4149ClearVeil)),
            );
            state
        }

        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: "Hyper Whirlpool".into(),
                fixed_damage: 70,
                effect: None,
            }),
            is_stack: false,
        };
        let mut mixed = protected_state(vec![
            EnergyType::Water,
            EnergyType::Water,
            EnergyType::Lightning,
        ]);
        let mut uniform = protected_state(vec![EnergyType::Water; 3]);
        let (_, mut mixed_mutations) = vaporeon_hyper_whirlpool(0, &mixed, 70)
            .select_coin_path(&[true, false])
            .unwrap()
            .into_branches();
        let (_, mut uniform_mutations) = vaporeon_hyper_whirlpool(0, &uniform, 70)
            .select_coin_path(&[true, false])
            .unwrap()
            .into_branches();
        assert_eq!(mixed_mutations.len(), 1);
        assert_eq!(uniform_mutations.len(), 1);

        let mut mixed_rng = StdRng::seed_from_u64(403);
        let mut uniform_rng = mixed_rng.clone();
        mixed_mutations.remove(0)(&mut mixed_rng, &mut mixed, &action);
        uniform_mutations.remove(0)(&mut uniform_rng, &mut uniform, &action);
        assert_eq!(mixed_rng.next_u64(), uniform_rng.next_u64());
        assert_eq!(
            mixed.get_active(1).attached_energy,
            vec![EnergyType::Water, EnergyType::Water, EnergyType::Lightning]
        );
        assert_eq!(uniform.get_active(1).attached_energy, vec![EnergyType::Water; 3]);
    }

    #[test]
    fn protected_hyper_whirlpool_keep_uses_only_ordinary_resolution_rng() {
        use crate::state::PendingAttackCoinChoice;

        fn pending_protected_state(energies: Vec<EnergyType>, attack: &Attack) -> State {
            let mut state = State::default();
            state.current_player = 0;
            state.turn_count = 3;
            // Construct the supported copied-attack shape: a Fire Victini is the attacker while
            // the pending attack retains Hyper Whirlpool's original mechanics and metadata.
            state.in_play_pokemon[0][0] = Some(PlayedCard::from_id(CardId::B3025Victini));
            state.in_play_pokemon[1][0] = Some(
                PlayedCard::from_id(CardId::PB024MegaLatiosEx)
                    .with_energy(energies)
                    .with_tool(get_card_by_enum(CardId::B4149ClearVeil)),
            );
            state.pending_attack_coin_choice = Some(PendingAttackCoinChoice {
                actor: 0,
                attack: attack.clone(),
                original_is_stack: false,
                flips: vec![true, false],
                victory_star_in_play_idx: 0,
            });
            state.move_generation_stack.push((
                0,
                vec![
                    SimpleAction::KeepAttackCoinResults,
                    SimpleAction::RerollAttackCoins {
                        victory_star_in_play_idx: 0,
                    },
                ],
            ));
            state
        }

        let Card::Pokemon(vaporeon) = get_card_by_enum(CardId::A3b016Vaporeon) else {
            panic!("Vaporeon should be a Pokémon");
        };
        let attack = &vaporeon.attacks[0];
        let mut mixed = pending_protected_state(
            vec![EnergyType::Water, EnergyType::Water, EnergyType::Lightning],
            attack,
        );
        let mut uniform = pending_protected_state(vec![EnergyType::Water; 3], attack);
        let keep = Action {
            actor: 0,
            action: SimpleAction::KeepAttackCoinResults,
            is_stack: true,
        };
        let mut mixed_rng = StdRng::seed_from_u64(404);
        let mut uniform_rng = mixed_rng.clone();
        crate::actions::apply_action(&mut mixed_rng, &mut mixed, &keep);
        crate::actions::apply_action(&mut uniform_rng, &mut uniform, &keep);

        assert!(mixed.pending_attack_coin_choice.is_none());
        assert!(uniform.pending_attack_coin_choice.is_none());
        assert_eq!(mixed_rng.next_u64(), uniform_rng.next_u64());
        assert_eq!(
            mixed.get_active(1).attached_energy,
            vec![EnergyType::Water, EnergyType::Water, EnergyType::Lightning]
        );
        assert_eq!(uniform.get_active(1).attached_energy, vec![EnergyType::Water; 3]);
    }

    #[test]
    fn hyper_whirlpool_mixed_energy_has_exact_hypergeometric_successors() {
        let energies = vec![EnergyType::Water, EnergyType::Water, EnergyType::Lightning];
        let mut one = random_energy_multisets(&energies, 1);
        one.sort_by_key(|(_, selected)| selected.clone());
        assert_eq!(one.len(), 2);
        assert_eq!(one[0].1, vec![EnergyType::Water]);
        assert!((one[0].0 - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(one[1].1, vec![EnergyType::Lightning]);
        assert!((one[1].0 - 1.0 / 3.0).abs() < 1e-12);

        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A3b016Vaporeon),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(
            to_playable_card(&get_card_by_enum(CardId::PB024MegaLatiosEx), false)
                .with_energy(energies),
        );
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: "Hyper Whirlpool".into(),
                fixed_damage: 70,
                effect: None,
            }),
            is_stack: false,
        };
        let (probabilities, mutations) = vaporeon_hyper_whirlpool(0, &state, 70).into_branches();
        assert_eq!(probabilities.len(), 6);

        let mut by_discard = BTreeMap::<Vec<EnergyType>, f64>::new();
        for (index, mutation) in mutations.into_iter().enumerate() {
            let mut next = state.clone();
            let mut rng = StdRng::seed_from_u64(index as u64);
            mutation(&mut rng, &mut next, &action);
            let mut discarded = next.discard_energies[1].clone();
            discarded.sort();
            *by_discard.entry(discarded).or_default() += probabilities[index];
        }
        assert!((by_discard[&vec![]] - 0.5).abs() < 1e-12);
        assert!((by_discard[&vec![EnergyType::Water]] - 1.0 / 6.0).abs() < 1e-12);
        assert!((by_discard[&vec![EnergyType::Lightning]] - 1.0 / 12.0).abs() < 1e-12);
        assert!(
            (by_discard[&vec![EnergyType::Water, EnergyType::Water]] - 1.0 / 24.0).abs() < 1e-12
        );
        assert!(
            (by_discard[&vec![EnergyType::Water, EnergyType::Lightning]] - 1.0 / 12.0).abs()
                < 1e-12
        );
        assert!(
            (by_discard[&vec![EnergyType::Water, EnergyType::Water, EnergyType::Lightning]]
                - 0.125)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn geometric_attacks_saturate_at_real_resources_above_legacy_caps() {
        use crate::actions::outcomes::CoinPaths;

        let mut vaporeon_state = State::default();
        vaporeon_state.in_play_pokemon[1][0] = Some(
            to_playable_card(&get_card_by_enum(CardId::PB024MegaLatiosEx), false)
                .with_energy(vec![EnergyType::Water; 7]),
        );
        let whirlpool = vaporeon_hyper_whirlpool(0, &vaporeon_state, 70)
            .into_outcomes()
            .into_branches_with_coin_paths();
        assert_eq!(whirlpool.len(), 8);
        assert_eq!(
            whirlpool.last().unwrap().2,
            CoinPaths::UntilTailsAtLeast { min_heads: 7 }
        );

        let mut coalossal_state = State::default();
        coalossal_state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B3094Coalossal),
            false,
        ));
        coalossal_state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::B4a034Gimmighoul),
            false,
        ));
        coalossal_state.decks[1].cards = vec![get_card_by_enum(CardId::PA001Potion); 12];
        let mut crush = flip_until_tails_discard_opponent_deck(0, &coalossal_state, 90)
            .into_outcomes()
            .into_branches_with_coin_paths();
        assert_eq!(crush.len(), 13);
        assert_eq!(
            crush.last().unwrap().2,
            CoinPaths::UntilTailsAtLeast { min_heads: 12 }
        );
        let (_, tail_mutation, _) = crush.pop().unwrap();
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(crate::models::Attack {
                energy_required: vec![],
                title: "Mountain Crush".into(),
                fixed_damage: 90,
                effect: None,
            }),
            is_stack: false,
        };
        let mut rng = StdRng::seed_from_u64(44);
        tail_mutation(&mut rng, &mut coalossal_state, &action);
        assert!(coalossal_state.decks[1].cards.is_empty());
        assert_eq!(
            coalossal_state.discard_piles[1]
                .iter()
                .filter(|card| *card == &get_card_by_enum(CardId::PA001Potion))
                .count(),
            12,
            "the saturated mill finishes before the lethal knockout is removed"
        );
        assert!(coalossal_state.in_play_pokemon[1][0].is_none());
        assert_eq!(coalossal_state.points[0], 1);
    }

    #[test]
    fn will_forces_hyper_whirlpools_first_head_and_preserves_symbolic_tail() {
        let Card::Pokemon(vaporeon) = get_card_by_enum(CardId::A3b016Vaporeon) else {
            panic!("Vaporeon should be a Pokémon");
        };
        let attack = vaporeon.attacks[0].clone();
        let mut state = State::default();
        state.current_player = 0;
        state.turn_count = 3;
        state.set_pending_will_first_heads();
        state.in_play_pokemon[0][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A3b016Vaporeon),
            false,
        ));
        state.in_play_pokemon[1][0] = Some(
            to_playable_card(&get_card_by_enum(CardId::PB024MegaLatiosEx), false)
                .with_energy(vec![EnergyType::Water; 7]),
        );
        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack),
            is_stack: false,
        };
        let branches =
            crate::actions::forecast_action(&state, &action).into_branches_with_coin_paths();
        assert!(branches.iter().all(|(_, _, paths)| match paths {
            CoinPaths::Exact(paths) => paths.iter().all(|path| path.0.first() == Some(&true)),
            CoinPaths::UntilTailsAtLeast { min_heads } => *min_heads == 7,
            CoinPaths::None => false,
        }));
        assert!(branches.iter().any(|(_, _, paths)| matches!(
            paths,
            CoinPaths::UntilTailsAtLeast { min_heads: 7 }
        )));
    }

    /// Palkia's Spacial Rend (C1 038) refreshes the HP bonuses inside its own effect, as Shatter
    /// does, not only in the action's common suffix (which this skips): applied alone, the attack's
    /// mutation takes Starting Plains' +20 off every Basic, and the attack's own Knock Out check
    /// scores the Active Bulbasaur and the Benched Squirtle (60 damage on 60 HP).
    /// Dustin's expected reading, Nov 3 (damage, then discard); to be confirmed in game: Bulbasaur
    /// survives Spacial Rend's 70 at 90 HP, then falls to the lost +20, so like the Benched Squirtle
    /// it is scored but is not the attack's Knock Out (R8-10e).
    #[test]
    fn spacial_rend_refreshes_the_hp_bonuses_before_the_attacks_knock_out_check() {
        let plains = get_card_by_enum(CardId::B2154StartingPlains);
        let Card::Pokemon(palkia) = get_card_by_enum(CardId::C1038Palkia) else {
            panic!("Palkia should be a Pokémon");
        };
        let attack = palkia.attacks[0].clone();
        let mut state = State::default();
        state.current_player = 0;
        state.turn_count = 3;
        state.in_play_pokemon[0][0] = Some(PlayedCard::from_id(CardId::C1038Palkia));
        state.in_play_pokemon[1][0] = Some(PlayedCard::from_id(CardId::A1001Bulbasaur));
        state.in_play_pokemon[1][1] =
            Some(PlayedCard::from_id(CardId::A1053Squirtle).with_damage(60));
        state.in_play_pokemon[1][2] = Some(PlayedCard::from_id(CardId::C1032Seel));
        assert!(state.set_active_stadium_for_player(1, plains.clone()).is_none());
        state.refresh_hp_bonuses_all();
        let seel_total_hp = |state: &State| {
            state.in_play_pokemon[1][2]
                .as_ref()
                .expect("Seel survives Spacial Rend")
                .get_effective_total_hp()
        };
        assert_eq!(seel_total_hp(&state), 90);

        let action = Action {
            actor: 0,
            action: SimpleAction::Attack(attack.clone()),
            is_stack: false,
        };
        let (probabilities, mut mutations) =
            forecast_attack(0, &state, &attack, false).into_branches();
        assert_eq!(probabilities.len(), 1);
        let mutation = mutations.remove(0);
        let mut rng = StdRng::seed_from_u64(0);
        mutation(&mut rng, &mut state, &action);

        assert!(state.active_stadium.is_none() && state.discard_piles[1].contains(&plains));
        assert_eq!(seel_total_hp(&state), 70, "Seel loses the +20 inside the mutation");
        assert!(
            state.in_play_pokemon[1][0].is_none() && state.in_play_pokemon[1][1].is_none(),
            "the attack's own Knock Out check takes Bulbasaur and the Benched Squirtle"
        );
        assert_eq!(state.points, [2, 0]);
    }

    mod random_damage_outcomes_tests {
        use super::super::enumerate_random_damage_outcomes;
        use std::collections::HashMap;

        /// Every hit sequence enumerated one by one: the definition the grouped
        /// enumeration must match (upstream #390).
        fn brute_force(
            targets: &[(usize, usize)],
            times: usize,
            damage: u32,
        ) -> Vec<(f64, Vec<(usize, usize, u32)>)> {
            let n = targets.len();
            let total = n.pow(times as u32);
            let mut groups: HashMap<Vec<(usize, usize, u32)>, f64> = HashMap::new();
            for sequence in 0..total {
                let mut damage_map: HashMap<(usize, usize), u32> = HashMap::new();
                let mut rest = sequence;
                for _ in 0..times {
                    *damage_map.entry(targets[rest % n]).or_insert(0) += damage;
                    rest /= n;
                }
                let mut key: Vec<_> = damage_map
                    .into_iter()
                    .map(|((p, i), d)| (p, i, d))
                    .collect();
                key.sort();
                *groups.entry(key).or_insert(0.0) += 1.0 / total as f64;
            }
            let mut outcomes: Vec<_> = groups.into_iter().map(|(d, p)| (p, d)).collect();
            outcomes.sort_by(|a, b| a.1.cmp(&b.1));
            outcomes
        }

        #[test]
        fn test_grouped_outcomes_match_every_hit_sequence() {
            for num_targets in 1..=4 {
                for times in 0..=7 {
                    let targets: Vec<(usize, usize)> = (0..num_targets).map(|i| (1, i)).collect();
                    let mut outcomes = enumerate_random_damage_outcomes(&targets, times, 40);
                    outcomes.sort_by(|a, b| a.1.cmp(&b.1));
                    let expected = brute_force(&targets, times, 40);
                    assert_eq!(
                        outcomes.len(),
                        expected.len(),
                        "{num_targets} targets, {times} hits"
                    );
                    for ((p, d), (q, e)) in outcomes.iter().zip(&expected) {
                        assert_eq!(d, e);
                        assert!(
                            (p - q).abs() < 1e-12,
                            "{num_targets} targets, {times} hits: {p} vs {q}"
                        );
                    }
                }
            }
        }

        #[test]
        fn test_many_hits_stay_fast() {
            // One hit per attached Energy (Spending Rush): 4 targets and 20 hits would be
            // 4^20 (about 1.1e12) sequences; the grouped splits are C(23, 3) = 1771.
            let targets = vec![(1, 0), (1, 1), (1, 2), (1, 3)];
            let started = std::time::Instant::now();
            let outcomes = enumerate_random_damage_outcomes(&targets, 20, 40);
            assert!(started.elapsed().as_secs_f64() < 1.0);
            assert_eq!(outcomes.len(), 1771);
            let total: f64 = outcomes.iter().map(|(p, _)| p).sum();
            assert!((total - 1.0).abs() < 1e-9);
            let all_on_active = outcomes
                .iter()
                .find(|(_, d)| d == &vec![(1, 0, 800)])
                .unwrap();
            assert!((all_on_active.0 - 0.25f64.powi(20)).abs() < 1e-20);
        }

        #[test]
        fn test_one_target_three_hits_single_outcome() {
            // With 1 target and 3 hits, there's only 1 possible outcome: all hits go to that target
            let targets = vec![(1, 0)]; // opponent's active
            let outcomes = enumerate_random_damage_outcomes(&targets, 3, 50);

            assert_eq!(outcomes.len(), 1);
            let (prob, damage_dist) = &outcomes[0];
            assert!((prob - 1.0).abs() < 1e-9);
            assert_eq!(damage_dist, &vec![(1, 0, 150)]); // 3 * 50 = 150 damage
        }

        #[test]
        fn test_two_targets_three_hits_outcomes() {
            // With 2 targets (A, B) and 3 hits, there are 4 unique damage distributions:
            // - All 3 to A: (150, 0) - 1 way (AAA)
            // - 2 to A, 1 to B: (100, 50) - 3 ways (AAB, ABA, BAA)
            // - 1 to A, 2 to B: (50, 100) - 3 ways (ABB, BAB, BBA)
            // - All 3 to B: (0, 150) - 1 way (BBB)
            // Total: 8 sequences (2^3)
            let targets = vec![(1, 0), (1, 1)]; // opponent's active and bench
            let outcomes = enumerate_random_damage_outcomes(&targets, 3, 50);

            assert_eq!(outcomes.len(), 4);

            // Sort outcomes by damage distribution for easier comparison
            let mut sorted_outcomes: Vec<_> =
                outcomes.iter().map(|(p, d)| (*p, d.clone())).collect();
            sorted_outcomes.sort_by(|a, b| a.1.cmp(&b.1));

            // Check probabilities: 1/8, 3/8, 3/8, 1/8
            let prob_sum: f64 = sorted_outcomes.iter().map(|(p, _)| p).sum();
            assert!((prob_sum - 1.0).abs() < 1e-9);

            // Verify the 4 distributions exist with correct probabilities
            // Distribution with all damage to first target
            let all_to_first = sorted_outcomes
                .iter()
                .find(|(_, d)| d == &vec![(1, 0, 150)]);
            assert!(all_to_first.is_some());
            assert!((all_to_first.unwrap().0 - 0.125).abs() < 1e-9); // 1/8

            // Distribution with 2 to first, 1 to second
            let two_one = sorted_outcomes
                .iter()
                .find(|(_, d)| d == &vec![(1, 0, 100), (1, 1, 50)]);
            assert!(two_one.is_some());
            assert!((two_one.unwrap().0 - 0.375).abs() < 1e-9); // 3/8
        }

        #[test]
        fn test_three_targets_single_hit() {
            // With 3 targets and 1 hit, there are 3 outcomes, each with probability 1/3
            let targets = vec![(0, 1), (1, 0), (1, 1)]; // own bench, opponent active, opponent bench
            let outcomes = enumerate_random_damage_outcomes(&targets, 1, 100);

            assert_eq!(outcomes.len(), 3);

            for (prob, damage_dist) in &outcomes {
                assert!((prob - 1.0 / 3.0).abs() < 1e-9);
                assert_eq!(damage_dist.len(), 1);
                assert_eq!(damage_dist[0].2, 100);
            }
        }

        #[test]
        fn test_empty_targets() {
            let targets: Vec<(usize, usize)> = vec![];
            let outcomes = enumerate_random_damage_outcomes(&targets, 3, 50);
            assert!(outcomes.is_empty());
        }

        #[test]
        fn test_probability_sum_always_one() {
            // Test various configurations to ensure probabilities always sum to 1
            for num_targets in 1..=5 {
                for times in 1..=4 {
                    let targets: Vec<(usize, usize)> = (0..num_targets).map(|i| (0, i)).collect();
                    let outcomes = enumerate_random_damage_outcomes(&targets, times, 10);

                    let prob_sum: f64 = outcomes.iter().map(|(p, _)| p).sum();
                    assert!(
                        (prob_sum - 1.0).abs() < 1e-9,
                        "Probability sum {} != 1.0 for {} targets, {} times",
                        prob_sum,
                        num_targets,
                        times
                    );
                }
            }
        }
    }
}

// ===========================================================================================
// §47 — B4 completion, wave 2. Mirror-image and one-field variants of existing mechanics.
// ===========================================================================================

/// Luxray's Revenge Blast: "+N damage for each point your OPPONENT has gotten."
fn extra_damage_per_opponent_point_attack(
    state: &State,
    base_damage: u32,
    damage_per_point: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let points = state.points[opponent] as u32;
    active_damage_doutcome(base_damage + points * damage_per_point)
}

/// Hisuian Basculegion's Soul Counter: "+N damage for each point your opponent got during their
/// last turn." The ledger excludes older points and points received during the attacker's turn.
fn extra_damage_per_opponent_point_during_own_last_turn_attack(
    state: &State,
    base_damage: u32,
    damage_per_point: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let points = state.points_gained_during_own_last_turn[opponent] as u32;
    active_damage_doutcome(base_damage + points * damage_per_point)
}

/// Pheromosa's Prelude: "If you haven't gotten any points, this attack does +N damage."
fn extra_damage_if_own_points_exactly(
    state: &State,
    base_damage: u32,
    points: u8,
    extra_damage: u32,
) -> AttackOutcomes {
    let damage = if state.points[state.current_player] == points {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Swalot's Swallow Up: extra damage if the opponent's Active has LESS remaining HP than this
/// Pokémon. Ties do not count — the card says "less", not "less than or equal".
fn extra_damage_if_opponent_hp_less_than_self(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let attacker = state.get_active(state.current_player);
    let defender = state.get_active((state.current_player + 1) % 2);
    let damage = if defender.get_remaining_hp() < attacker.get_remaining_hp() {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Mr. Mime's Synchro Dance: extra damage if both Actives have the same Energy count.
fn extra_damage_if_equal_energy_to_defender(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let current_player = state.current_player;
    let opponent = (current_player + 1) % 2;
    let own_energy = state
        .get_active(current_player)
        .get_effective_attached_energy(state, current_player)
        .len();
    let opponent_energy = state
        .get_active(opponent)
        .get_effective_attached_energy(state, opponent)
        .len();
    let damage = if own_energy == opponent_energy {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

/// Chimecho's Extrasensory: extra damage if both players hold the same number of cards.
fn extra_damage_if_hand_size_equals_opponent(
    state: &State,
    base_damage: u32,
    extra_damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let damage = if state.hands[state.current_player].len() == state.hands[opponent].len() {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_doutcome(damage)
}

fn extra_damage_per_card_in_own_hand(
    state: &State,
    base_damage: u32,
    damage_per_card: u32,
    include_fixed_damage: bool,
) -> AttackOutcomes {
    let hand_size = state.hands[state.current_player].len() as u32;
    let base_damage = if include_fixed_damage { base_damage } else { 0 };
    active_damage_doutcome(base_damage + hand_size * damage_per_card)
}

/// Poochyena's Team Hunt: "Draw a card for each <name> you have in play."
///
/// The count is resolved here, at forecast time, rather than inside the queued action, so that a
/// search bot prices the attack by how many cards it will ACTUALLY draw on this board.
fn draw_per_named_pokemon_in_play(state: &State, damage: u32, name: &str) -> AttackOutcomes {
    let count = state
        .enumerate_in_play_pokemon(state.current_player)
        .filter(|(_, pokemon)| pokemon.get_name() == name)
        .count() as u8;
    if count == 0 {
        return active_damage_doutcome(damage);
    }
    draw_and_damage_outcome(damage, count)
}

/// Teal Mask Ogerpon's Ogre's Whip: damage equal to the attacker's own remaining HP.
fn damage_equal_to_self_remaining_hp(state: &State) -> AttackOutcomes {
    let remaining = state.get_active(state.current_player).get_remaining_hp();
    active_damage_doutcome(remaining)
}

/// Pachirisu's Crackling Snap: discard the top card of your deck; if it was a Trainer of
/// `trainer_type`, the attack does `extra_damage` more.
fn discard_top_self_deck_extra_damage_if_trainer_type(
    state: &State,
    base_damage: u32,
    trainer_type: TrainerType,
    extra_damage: u32,
) -> AttackOutcomes {
    let top_matches = state.decks[state.current_player].cards.first().is_some_and(
        |card| matches!(card, Card::Trainer(t) if t.trainer_card_type.is_printed_as(&trainer_type)),
    );
    let damage = if top_matches {
        base_damage + extra_damage
    } else {
        base_damage
    };
    active_damage_effect_doutcome(damage, move |_, state, action| {
        discard_top_deck_cards(state, action.actor, 1);
    })
}

/// Kyogre's Tidal Blast: discard `count` `energy_type` Energy from this Pokémon, then deal
/// `damage` to EVERY one of the opponent's Pokémon.
///
/// The discard is the cost and is paid whether or not the damage kills anything; it is applied in
/// the mutation so that the damage targets are still computed against the pre-attack board.
fn self_discard_typed_energy_and_damage_all_opponent(
    state: &State,
    energy_type: EnergyType,
    count: usize,
    damage: u32,
) -> AttackOutcomes {
    let opponent = (state.current_player + 1) % 2;
    let mut targets: Vec<DamageTarget> = vec![(damage, true, 0)];
    for (idx, _) in state.enumerate_bench_pokemon(opponent) {
        targets.push((damage, true, idx));
    }
    damage_effect_doutcome(targets, move |_, state, action| {
        let to_discard: Vec<EnergyType> = state
            .get_active(action.actor)
            .attached_energy
            .iter()
            .filter(|&&e| e == energy_type)
            .take(count)
            .copied()
            .collect();
        state.discard_from_active(action.actor, &to_discard);
    })
}

/// Psyduck's Migraine: heads inflicts `condition` on the opponent's Active, tails inflicts it on
/// this Pokémon. Damage is dealt on both branches.
fn coin_flip_status_opponent_or_self(damage: u32, condition: StatusCondition) -> AttackOutcomes {
    AttackOutcomes::binary_coin(
        active_damage_effect_outcome(damage, move |_, state, action| {
            let opponent = (action.actor + 1) % 2;
            state.apply_attack_status_condition(opponent, 0, condition);
        }),
        active_damage_effect_outcome(damage, move |_, state, action| {
            state.apply_attack_status_condition(action.actor, 0, condition);
        }),
    )
}

// ===========================================================================================
// §47 — B4 completion, wave 3.
// ===========================================================================================

/// Accelgor's Deck and Cover (B4 014 / B4 159): inflict the conditions, then shuffle this Pokémon
/// and everything attached back into the deck.
///
/// The shuffle is mandatory (no "you may"), so it is applied inline rather than offered as a
/// choice. It is skipped when the attacker is already knocked out — there is nothing left to
/// shuffle, and `handle_knockouts` owns that Pokémon at that point.
fn inflict_status_conditions_and_shuffle_self_into_deck(
    damage: u32,
    conditions: Vec<StatusCondition>,
) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let opponent = (action.actor + 1) % 2;
        for condition in &conditions {
            state.apply_attack_status_condition(opponent, 0, *condition);
        }
        let alive = state.in_play_pokemon[action.actor][0]
            .as_ref()
            .is_some_and(|pokemon| !pokemon.is_knocked_out());
        if !alive {
            return;
        }
        state.move_generation_stack.push((
            action.actor,
            vec![SimpleAction::ShuffleInPlayPokemonIntoDeck { in_play_idx: 0 }],
        ));
    })
}

/// Hoopa's Mischievous Ring (B4 077): "Before doing damage, shuffle all Pokémon Tools from each of
/// your opponent's Pokémon into their deck."
///
/// ⚠ The "before doing damage" clause is load-bearing. Damage-reducing Tools (Heavy Helmet,
/// Protective Poncho, Metal Core Barrier) must already be gone when the damage is computed, and
/// `AttackOutcomes::single_effect` runs the mutation without pre-computing a damage target, so the
/// damage is queued afterwards and re-priced against the stripped board.
fn shuffle_opponent_tools_into_deck_before_damage(attack: &Attack) -> AttackOutcomes {
    let attack = attack.clone();
    let damage = attack.fixed_damage;
    AttackOutcomes::single_effect(move |rng, state, action| {
        let opponent = (action.actor + 1) % 2;
        let stripped: Vec<Card> = state.in_play_pokemon[opponent]
            .iter_mut()
            .flatten()
            .flat_map(|pokemon| std::mem::take(&mut pokemon.attached_tools))
            .collect();
        if !stripped.is_empty() {
            log::debug!(
                "Mischievous Ring: shuffling {} Tool(s) back",
                stripped.len()
            );
            state.decks[opponent].cards.extend(stripped);
            state.decks[opponent].shuffle(false, rng);
        }
        if state.in_play_pokemon[opponent][0].is_none() {
            return;
        }
        let queued = site_coin_gated_choice(
            state,
            &attack,
            SimpleAction::ApplyDamage {
                attacking_ref: (action.actor, 0),
                targets: vec![(damage, opponent, 0)],
                is_from_active_attack: true,
            },
        );
        state.move_generation_stack.push((action.actor, vec![queued]));
    })
}

/// Armaldo's Abyssal Drop (B4 082): "Discard all Energy from this Pokémon. Choose a spot from among
/// your opponent's Active Spot and Bench. At the end of your opponent's next turn, Knock Out the
/// Pokémon in the spot you chose."
///
/// The energy discard is the cost and is paid up front. The threat is stored against a BOARD
/// POSITION with `knock_out: true`, so whatever is standing there when the timer expires dies —
/// and switching the threatened Pokémon out of the spot is a legitimate answer.
fn self_discard_all_energy_and_delayed_spot_knock_out() -> AttackOutcomes {
    active_damage_effect_doutcome(0, move |_, state, action| {
        let all_energy: Vec<EnergyType> = state
            .get_active(action.actor)
            .attached_energy
            .iter()
            .copied()
            .collect();
        state.discard_from_active(action.actor, &all_energy);

        let opponent = (action.actor + 1) % 2;
        let choices: Vec<SimpleAction> = state
            .enumerate_in_play_pokemon(opponent)
            .map(|(in_play_idx, _)| SimpleAction::ScheduleDelayedSpotDamage {
                target_player: opponent,
                target_in_play_idx: in_play_idx,
                amount: 0,
                knock_out: true,
            })
            .collect();
        if choices.is_empty() {
            return;
        }
        state.move_generation_stack.push((action.actor, choices));
    })
}

/// Jirachi's Doom Desire: the discard, then the mark on the Defending Pokémon, which Crystal Body, Clear
/// Veil and the like prevent as any effect of an attack.
fn self_discard_all_energy_and_delayed_knock_out(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, |_, state, action| {
        let all_energy = state.get_active(action.actor).attached_energy.clone();
        state.discard_from_active(action.actor, &all_energy);

        let opponent = (action.actor + 1) % 2;
        if !state.prevents_attack_effects(opponent, 0) {
            state
                .get_active_mut(opponent)
                .add_effect(CardEffect::DelayedKnockOut, 1);
        }
    })
}

/// Delcatty's Energy Blender (B4 135): "You may move any amount of Energy from your Pokémon in play
/// to your other Pokémon in any way you like."
///
/// ⚠ Candidate generation is BOUNDED — see `actions::energy_moves`. The "you may" is honoured with
/// a `Noop` branch, so declining is always available; what is not available is an arbitrary
/// partial shuffle with no immediate payoff.
fn move_energy_freely_among_your_pokemon(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let mut choices = crate::actions::energy_moves::bounded_energy_move_candidates(
            state,
            action.actor,
            crate::actions::energy_moves::EnergyMoveScope::AnyToAny,
        );
        if choices.is_empty() {
            return;
        }
        log::debug!("Energy Blender: offering {} candidate(s)", choices.len());
        choices.push(SimpleAction::Noop);
        state.move_generation_stack.push((action.actor, choices));
    })
}

/// Lunala's Wings of the Moone (C1 066, C1 198, P-C 008): "Move all Energy from this Pokémon to your
/// Benched Pokémon in any way you like." After the damage, whole distributions through
/// `SimpleAction::DistributeActiveEnergyToBench` (`wings_of_the_moone_choices`): one choice of every
/// final board when there are at most 256 of them, otherwise one choice per Energy type, lowest
/// first, the shape decided here once. "This Pokémon" is the user, so a copied Wings of the Moone
/// moves the copier's Energy. Reactions (Rocky Helmet, Perish Body) and the attack's Knock Outs wait
/// in the `ResolveAttackRetaliation` frame below these choices, so every Energy reaches the Bench
/// first, even when a reaction then Knocks the attacker Out (upstream skips the move once the
/// attacker is Knocked Out). With no Energy or no Benched Pokémon nothing is offered and any Energy
/// stays.
fn move_all_energy_to_bench_any_way(damage: u32) -> AttackOutcomes {
    active_damage_effect_doutcome(damage, move |_, state, action| {
        let choices = wings_of_the_moone_choices(state, action.actor);
        if !choices.is_empty() {
            state.move_generation_stack.push((action.actor, choices));
        }
    })
}
