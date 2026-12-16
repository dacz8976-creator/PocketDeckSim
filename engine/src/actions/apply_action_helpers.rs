use std::cell::Cell;
use std::collections::HashMap;
use std::sync::LazyLock;

use log::debug;
use rand::rngs::StdRng;

use crate::{
    actions::{
        abilities::{AbilityMechanic, RandomEvolutionTrigger},
        effect_ability_mechanic_map::{
            basic_abilities_suppressed, get_in_play_ability_mechanic,
        },
        shared_mutations, SimpleAction,
    },
    card_ids::CardId,
    effects::{CardEffect, TurnEffect},
    hooks::{
        ability_counterattack_damage, attack_counterattack_damage, attack_hit_back_damage,
        get_counterattack_damage, giant_bomb_damage, maybe_attach_energy_on_damaged,
        maybe_shuffle_attacker_hand_card_on_damaged, modify_damage, on_attack_knockout,
        on_end_turn, on_knockout, should_poison_attacker, DamageModifierContext, GIANT_BOMB_THRESHOLD,
    },
    models::{Card, PlayedCard, StatusCondition, TrainerType},
    stadiums::is_sunken_temple_active,
    state::GameOutcome,
    tools::has_tool,
    State,
};

use super::Action;

pub(crate) type Probabilities = Vec<f64>;

// Mutations should be deterministic. They take StdRng because we simplify some states spaces
//  like "shuffling a deck" (which would otherwise yield a huge state space) to a single
//  mutation/state ("shuffled deck"). Bots should not use deck order information when forecasting.
pub(crate) type FnMutation = Box<dyn Fn(&mut StdRng, &mut State, &Action)>;
pub(crate) type Mutation = Box<dyn FnOnce(&mut StdRng, &mut State, &Action)>;
pub(crate) type Mutations = Vec<Mutation>;

#[derive(Clone)]
struct CheckupTargets {
    sleeps: Vec<(usize, usize)>,
    /// Coins each entry of `sleeps` flips: an Active Pokémon's `PlayedCard::sleep_checkup_coins`
    /// (1, or 2 for Soothing Lullaby's Sleep), and 1 on the Bench.
    sleep_coins: Vec<usize>,
    paralyzed: Vec<(usize, usize)>,
    poisoned: Vec<(usize, usize)>,
    burned: Vec<(usize, usize)>,
}

impl CheckupTargets {
    /// Total coins flipped for Asleep Pokémon.
    fn total_sleep_coins(&self) -> usize {
        self.sleep_coins.iter().sum()
    }
}

/// Advance state to the next turn (i.e. maintain current_player and turn_count)
pub(crate) fn forecast_end_turn(state: &State) -> (Probabilities, Mutations) {
    let in_setup_phase = state.turn_count == 0;
    if in_setup_phase {
        let both_players_initiated =
            state.in_play_pokemon[0][0].is_some() && state.in_play_pokemon[1][0].is_some();
        if !both_players_initiated {
            // Just advance the setup phase to the next player
            return (
                vec![1.0],
                vec![Box::new(|_, state, _| {
                    state.end_turn_pending = false;
                    state.current_player = (state.current_player + 1) % 2;
                })],
            );
        }

        let next_player = (state.current_player + 1) % 2;
        let (start_probs, start_mutations) = start_turn_ability_outcomes(state, next_player);

        let mut outcomes: Mutations = Vec::with_capacity(start_mutations.len());
        for start_mutation in start_mutations {
            outcomes.push(Box::new(move |rng, state, action| {
                state.end_turn_pending = false;
                state.current_player = (state.current_player + 1) % 2;

                // Actually start game (no energy generation)
                state.turn_count = 1;
                state.end_turn_maintenance();
                start_mutation(rng, state, action);
                state.queue_draw_action(state.current_player, 1);
            }));
        }

        (start_probs, outcomes)
    } else {
        forecast_pokemon_checkup(state)
    }
}

/// Handle Status Effects
fn forecast_pokemon_checkup(state: &State) -> (Probabilities, Mutations) {
    let mut preview = state.clone();
    on_end_turn(state.current_player, &mut preview);
    let next = 1 - state.current_player;
    let end_evolution = preview.maybe_get_active(next).is_some_and(|active|
        matches!(get_in_play_ability_mechanic(&preview, active),
            Some(AbilityMechanic::RandomEvolutionFromDeck {
                trigger: RandomEvolutionTrigger::EndOfOpponentTurnIfActive
            })));
    if pending_point_denial(&preview) || end_evolution {
        return (vec![1.0], vec![Box::new(move |_, state, action| {
            let stack_base = state.move_generation_stack.len();
            on_end_turn(action.actor, state);
            if state.is_game_over() { return; }
            state.move_generation_stack.insert(stack_base,
                (action.actor, vec![SimpleAction::ResolvePokemonCheckup]));
            if end_evolution {
                state.move_generation_stack.insert(stack_base + 1,
                    (next, vec![SimpleAction::ResolveEndTurnEvolution { player: next }]));
            }
        })]);
    }
    let (probabilities, phases) = checkup_phase_from(preview);
    let mutations = phases.into_iter().map(|phase| -> Mutation {
        Box::new(move |rng, state, action| {
            on_end_turn(action.actor, state);
            if !state.is_game_over() { phase(rng, state, action); }
        })
    }).collect();
    (probabilities, mutations)
}

pub(crate) fn forecast_checkup_phase(state: &State) -> (Probabilities, Mutations) {
    checkup_phase_from(state.clone())
}

fn checkup_phase_from(preview_state: State) -> (Probabilities, Mutations) {
    let next_player = 1 - preview_state.current_player;
    let checkup_targets = collect_checkup_targets(&preview_state);

    // Get all binary vectors representing the possible outcomes.
    // These are the "outcome_ids" for sleep and burn coin flips
    // (e.g. outcome [true, false] might represent waking up one pokemon and not healing another's burn).
    let total_coin_flips = checkup_targets.total_sleep_coins() + checkup_targets.burned.len();
    let outcome_ids = generate_boolean_vectors(total_coin_flips);
    let base_probability = 1.0 / outcome_ids.len() as f64;

    let mut probabilities = Vec::with_capacity(outcome_ids.len());
    let mut outcomes: Mutations = Vec::with_capacity(outcome_ids.len());
    // The last outcome (usually the only one: no coins) takes the preview itself.
    let outcome_count = outcome_ids.len();
    let mut preview_left = Some(preview_state);
    for (index, outcome) in outcome_ids.into_iter().enumerate() {
        let mut preview_after_checkup = if index + 1 == outcome_count {
            preview_left.take().expect("the last outcome takes the preview")
        } else {
            preview_left.clone().expect("the last outcome takes the preview")
        };
        if !preview_after_checkup.is_game_over() {
            apply_pokemon_checkup(&mut preview_after_checkup, &checkup_targets, &outcome);
        }
        let (start_probs, start_mutations) = if pending_point_denial(&preview_after_checkup)
            || lowest_promotion_frame(&preview_after_checkup).is_some()
        {
            (vec![1.0], vec![noop_mutation()])
        } else {
            start_turn_ability_outcomes(&preview_after_checkup, next_player)
        };
        for (start_prob, start_mutation) in start_probs.into_iter().zip(start_mutations) {
            let outcome = outcome.clone();
            probabilities.push(base_probability * start_prob);
            outcomes.push(Box::new(move |rng, state, action| {
                if state.is_game_over() {
                    return;
                }
                let stack_base = state.move_generation_stack.len();
                let live_checkup_targets = collect_checkup_targets(state);
                apply_pokemon_checkup(state, &live_checkup_targets, &outcome);
                if pending_point_denial(state) {
                    state.move_generation_stack.insert(stack_base,
                        (state.current_player, vec![SimpleAction::FinishPokemonCheckup]));
                    return;
                }
                // A Checkup result ends the game before another turn or its abilities.
                // In particular, advancing past turn 30 must not replace that result with Tie.
                if state.is_game_over() {
                    return;
                }
                // A player whose Active was Knocked Out at the end of the turn or in Checkup promotes before the
                // next turn begins: before its draw, its Energy and its start-of-turn Abilities (rules/09; footage
                // 07aafa3, 4 of 4 recorded knockouts). The turn finishes below the promotion frames.
                if let Some(floor) = lowest_promotion_frame(state) {
                    state.move_generation_stack.insert(floor,
                        (state.current_player, vec![SimpleAction::FinishPokemonCheckup]));
                    return;
                }
                finish_turn_after_checkup(state, rng);
                if !state.is_game_over() {
                    start_mutation(rng, state, action);
                }
            }));
        }
    }
    (probabilities, outcomes)
}

pub(crate) fn forecast_finish_checkup(state: &State) -> (Probabilities, Mutations) {
    let (probabilities, starts) = start_turn_ability_outcomes(state, 1 - state.current_player);
    let mutations = starts.into_iter().map(|start| -> Mutation {
        Box::new(move |rng, state, action| {
            if state.is_game_over() { return; }
            finish_turn_after_checkup(state, rng);
            if !state.is_game_over() { start(rng, state, action); }
        })
    }).collect();
    (probabilities, mutations)
}

/// The lowest frame on the stack that promotes a new Active Pokémon, if any.
fn lowest_promotion_frame(state: &State) -> Option<usize> {
    state.move_generation_stack.iter().position(|(_, choices)|
        choices.iter().any(|action| matches!(action, SimpleAction::Promote { .. })))
}

fn pending_point_denial(state: &State) -> bool {
    state.move_generation_stack.iter().any(|(_, choices)| choices.iter().any(|action|
        matches!(action, SimpleAction::ResolveKnockoutPoints { .. })))
}

fn start_turn_ability_outcomes(state: &State, player: usize) -> (Probabilities, Mutations) {
    if state.is_game_over() {
        return (vec![1.0], vec![noop_mutation()]);
    }
    let Some(active) = state.maybe_get_active(player) else {
        return (vec![1.0], vec![noop_mutation()]);
    };
    let Some(mechanic) = get_in_play_ability_mechanic(state, active) else {
        return (vec![1.0], vec![noop_mutation()]);
    };

    match mechanic {
        AbilityMechanic::StartTurnRandomPokemonToHand { energy_type } => {
            shared_mutations::pokemon_search_outcomes_by_type_for_player(
                player,
                state,
                false,
                *energy_type,
            )
            .into_branches()
        }
        _ => (vec![1.0], vec![noop_mutation()]),
    }
}

/// Calculate poison damage based on base damage (usually 10, but attacks like Toxicroak's Toxic
/// override it per-Pokémon) plus +10 for each opponent's Nihilego with More Poison ability.
/// Only applies the bonus if the poisoned Pokemon is in the active spot (index 0)
fn get_poison_damage(state: &State, player: usize, in_play_idx: usize) -> u32 {
    use crate::actions::{abilities::AbilityMechanic, get_in_play_ability_mechanic};

    let base_damage = state.in_play_pokemon[player][in_play_idx]
        .as_ref()
        .and_then(|pokemon| pokemon.poison_checkup_damage())
        .unwrap_or(10);

    // Nihilego's More Poison ability only affects the active Pokemon
    if in_play_idx != 0 {
        return base_damage;
    }

    let opponent = (player + 1) % 2;
    let nihilego_count = state
        .enumerate_in_play_pokemon(opponent)
        .filter(|(_, pokemon)| {
            matches!(
                get_in_play_ability_mechanic(state, pokemon),
                Some(AbilityMechanic::IncreasePoisonDamage { amount: 10 })
            )
        })
        .count();

    let total_damage = base_damage + (nihilego_count as u32 * 10);

    if nihilego_count > 0 {
        debug!(
            "Nihilego's More Poison: {} Nihilego in play, poison damage is {}",
            nihilego_count, total_damage
        );
    }

    total_damage
}

fn collect_checkup_targets(state: &State) -> CheckupTargets {
    let mut targets = CheckupTargets {
        sleeps: vec![],
        sleep_coins: vec![],
        paralyzed: vec![],
        poisoned: vec![],
        burned: vec![],
    };

    for player in [state.current_player, 1 - state.current_player] {
        for (i, pokemon) in state.enumerate_in_play_pokemon(player) {
            if pokemon.is_asleep() {
                targets.sleeps.push((player, i));
                // Only an Active Pokémon can be Asleep in play, and a count leaves the Active Spot
                // with it (`apply_activate`). A Benched sleeper comes only from hand-edited JSON, and
                // flips the usual 1 coin whatever count it carries, so `1 << n` stays small.
                targets.sleep_coins.push(if i == 0 { pokemon.sleep_checkup_coins() } else { 1 });
            }
            // `current_player` is still the player whose turn is ending until `advance_turn`.
            // Paralysis recovers after its owner's turn, not at every player's Checkup.
            if pokemon.is_paralyzed() && player == state.current_player {
                targets.paralyzed.push((player, i));
            }
            if pokemon.is_poisoned() {
                targets.poisoned.push((player, i));
                debug!("{player}'s Pokemon {i} is poisoned");
            }
            if pokemon.is_burned() {
                targets.burned.push((player, i));
                debug!("{player}'s Pokemon {i} is burned");
            }
        }
    }

    targets
}

fn apply_pokemon_checkup(
    mutated_state: &mut State,
    checkup_targets: &CheckupTargets,
    outcome: &[bool],
) {
    // Sleep coins come first, in `sleeps` order (each sleeper's `sleep_coins` in a row, so a prefix
    // sum finds its first coin), then one coin per Burn.
    let num_sleep_coins = checkup_targets.total_sleep_coins();
    debug_assert!(outcome.len() >= num_sleep_coins + checkup_targets.burned.len());
    mutated_state.end_no_points_before_checkup();

    for player in [mutated_state.current_player, 1 - mutated_state.current_player] {
        for &(_, idx) in checkup_targets.poisoned.iter().filter(|(p, _)| *p == player) {
            let damage = get_poison_damage(mutated_state, player, idx);
            handle_damage_only(mutated_state, (player, idx), &[(damage, player, idx)],
                false, DamageModifierContext::default());
        }
        for (i, &(_, idx)) in checkup_targets.burned.iter().enumerate().filter(|(_, (p, _))| *p == player) {
            handle_damage_only(mutated_state, (player, idx), &[(20, player, idx)],
                false, DamageModifierContext::default());
            if outcome[num_sleep_coins + i] {
                if let Some(pokemon) = mutated_state.in_play_pokemon[player][idx].as_mut() {
                    pokemon.clear_status_condition(StatusCondition::Burned);
                }
            }
        }
        for (i, &(_, idx)) in checkup_targets.sleeps.iter().enumerate().filter(|(_, (p, _))| *p == player) {
            // `i` indexes `sleeps` across both seats. Soothing Lullaby's Sleep flips 2 coins and
            // wakes only if both are heads.
            let first: usize = checkup_targets.sleep_coins[..i].iter().sum();
            if outcome[first..first + checkup_targets.sleep_coins[i]].iter().all(|heads| *heads) {
                if let Some(pokemon) = mutated_state.in_play_pokemon[player][idx].as_mut() {
                    pokemon.clear_status_condition(StatusCondition::Asleep);
                }
            }
        }
        for &(_, idx) in checkup_targets.paralyzed.iter().filter(|(p, _)| *p == player) {
            if let Some(pokemon) = mutated_state.in_play_pokemon[player][idx].as_mut() {
                pokemon.clear_status_condition(StatusCondition::Paralyzed);
            }
        }
    }

    apply_snowy_terrain_checkup_damage(mutated_state);
    apply_blessed_salt_checkup_healing(mutated_state);
    handle_knockouts(mutated_state, (mutated_state.current_player, 0), false);

    // Shift the per-turn KO flag. Turn advancement (including energy rotation) is performed
    // separately by `finish_turn_after_checkup` so it can consume the shared rng.
    mutated_state.knocked_out_by_opponent_attack_last_turn =
        mutated_state.knocked_out_by_opponent_attack_this_turn;
    mutated_state.knocked_out_by_opponent_attack_this_turn = false;
    mutated_state.knocked_out_types_by_opponent_attack_last_turn =
        std::mem::take(&mut mutated_state.knocked_out_types_by_opponent_attack_this_turn);
}

fn finish_turn_after_checkup(state: &mut State, rng: &mut StdRng) {
    state.advance_turn(rng);
}

/// Garganacl's Blessed Salt: "During Pokémon Checkup, heal 10 damage from each of your Pokémon."
///
/// Unlike the checkup *damage* abilities above, this one carries no Active Spot requirement, so
/// the whole board is scanned rather than just each player's Active. It runs after the checkup
/// damage, while every Pokémon remains in play. Knockouts are checked only after all
/// Checkup effects have finished. The relative damage/healing order remains source-qualified.
fn apply_blessed_salt_checkup_healing(state: &mut State) {
    for player in 0..2 {
        let total_heal: u32 = state
            .enumerate_in_play_pokemon(player)
            .filter_map(|(_, pokemon)| match get_in_play_ability_mechanic(state, pokemon) {
                Some(AbilityMechanic::CheckupHealAllYourPokemon { amount }) => Some(*amount),
                _ => None,
            })
            .sum();
        if total_heal == 0 {
            continue;
        }
        debug!("Blessed Salt: healing {total_heal} from each of player {player}'s Pokémon");
        // Routed through `heal_each_pokemon` so Claydol's Heal Block suppresses it.
        state.heal_each_pokemon(player, total_heal, |_| true);
    }
}

fn apply_snowy_terrain_checkup_damage(state: &mut State) {
    let mut active_only_damage: Vec<(usize, u32)> = vec![];
    let mut all_opponent_damage: Vec<(usize, u32)> = vec![];

    for player in [state.current_player, 1 - state.current_player] {
        let Some(active) = state.in_play_pokemon[player][0].as_ref() else {
            continue;
        };
        match get_in_play_ability_mechanic(state, active) {
            Some(AbilityMechanic::CheckupDamageToOpponentActive { amount }) => {
                active_only_damage.push((player, *amount));
            }
            Some(AbilityMechanic::CheckupDamageToAllOpponentPokemon { amount }) => {
                all_opponent_damage.push((player, *amount));
            }
            _ => {}
        }
    }

    for (source_player, checkup_damage) in active_only_damage {
        let target_player = (source_player + 1) % 2;
        if state.in_play_pokemon[target_player][0].is_some() {
            debug!(
                "Snowy Terrain: Player {} active Pokémon deals {} checkup damage to opponent active",
                source_player, checkup_damage
            );
            handle_damage_only(
                state,
                (source_player, 0),
                &[(checkup_damage, target_player, 0)],
                false,
                DamageModifierContext::default(),
            );
        }
    }

    for (source_player, checkup_damage) in all_opponent_damage {
        let target_player = (source_player + 1) % 2;
        let targets: Vec<(u32, usize, usize)> = state
            .enumerate_in_play_pokemon(target_player)
            .map(|(idx, _)| (checkup_damage, target_player, idx))
            .collect();
        if !targets.is_empty() {
            debug!(
                "Sand Slammer: Player {} active Pokémon deals {} checkup damage to all opponent Pokémon",
                source_player, checkup_damage
            );
            handle_damage_only(state, (source_player, 0), &targets, false, DamageModifierContext::default());
        }
    }
}

fn generate_boolean_vectors(n: usize) -> Vec<Vec<bool>> {
    // The total number of combinations is 2^n
    let total_combinations = 1 << n; // 2^n

    // Generate all combinations
    (0..total_combinations)
        .map(|i| {
            // Convert the number `i` to its binary representation as a vector of booleans
            (0..n).map(|bit| (i & (1 << bit)) != 0).collect()
        })
        .collect()
}

fn checkapply_prevent_first_attack(
    state: &mut State,
    target_player: usize,
    target_pokemon_idx: usize,
    is_from_active_attack: bool,
) -> bool {
    if !is_from_active_attack {
        return false;
    }

    // Resolved before the mutable borrow, since the suppression check reads the board.
    let prevents = state.in_play_pokemon[target_player][target_pokemon_idx]
        .as_ref()
        .is_some_and(|target_pokemon| {
            !target_pokemon.prevent_first_attack_damage_used
                && get_in_play_ability_mechanic(state, target_pokemon)
                    == Some(&AbilityMechanic::PreventFirstAttack)
        });
    if !prevents {
        return false;
    }
    if let Some(target_pokemon) = state.in_play_pokemon[target_player][target_pokemon_idx].as_mut()
    {
        debug!("PreventFirstAttackDamageAfterEnteringPlay: Preventing first attack damage");
        target_pokemon.prevent_first_attack_damage_used = true;
        return true;
    }
    false
}

/// True if the Pokémon at `target` has the Guts ability and `raw_damage` (after modifiers)
/// would knock it out — i.e. it should flip a Guts survival coin for this damage.
pub(crate) fn guts_would_flip(
    state: &State,
    attacking_ref: (usize, usize),
    raw_damage: u32,
    target: (usize, usize),
    is_from_active_attack: bool,
    context: DamageModifierContext<'_>,
) -> bool {
    if raw_damage == 0 {
        return false;
    }
    let Some(pokemon) = state.in_play_pokemon[target.0][target.1].as_ref() else {
        return false;
    };
    if !matches!(
        get_in_play_ability_mechanic(state, pokemon),
        Some(AbilityMechanic::CoinFlipToSurviveKnockOut)
    ) {
        return false;
    }
    let modified = modify_damage(
        state,
        attacking_ref,
        (raw_damage, target.0, target.1),
        is_from_active_attack,
        context,
    );
    let remaining = pokemon.get_remaining_hp();
    remaining > 0 && modified >= remaining
}

/// This function applies damage (with modifiers and counterattacks) and handles K.O.s
/// and promotions.
pub(crate) fn handle_damage(
    state: &mut State,
    attacking_ref: (usize, usize), // (attacking_player, attacking_pokemon_idx)
    targets: &[(u32, usize, usize)], // damage, target_player, in_play_idx
    is_from_active_attack: bool,
    attack_name: Option<&str>,
) {
    let damaged_actives = handle_damage_only(
        state,
        attacking_ref,
        targets,
        is_from_active_attack,
        DamageModifierContext {
            attack_name,
            attack_effect: None,
        },
    );
    handle_attack_retaliation(state, attacking_ref, &damaged_actives);
    handle_knockouts(state, attacking_ref, is_from_active_attack);
}

// This function handles Attack Modifiers and Attack Modifiers, but doesn't handle K.O.s or
// queues up promotion decisions. Use carefully, probably just in a few places
pub(crate) fn handle_damage_only(
    state: &mut State,
    attacking_ref: (usize, usize), // (attacking_player, attacking_pokemon_idx)
    targets: &[(u32, usize, usize)], // damage, target_player, in_play_idx
    is_from_active_attack: bool,
    context: DamageModifierContext<'_>,
) -> Vec<(usize, usize)> {
    let mut damaged_actives = Vec::new();
    let attacking_player = attacking_ref.0;

    // Reduce and sum damage for duplicate targets
    let mut damage_map: HashMap<(usize, usize), u32> = HashMap::new();
    for (damage, player, idx) in targets {
        *damage_map.entry((*player, *idx)).or_insert(0) += damage;
    }
    let targets: Vec<(u32, usize, usize)> = damage_map
        .into_iter()
        .map(|((player, idx), damage)| (damage, player, idx))
        .collect();

    // Modify to apply any multipliers (e.g. Oricorio, Giovanni, etc...)
    let modified_targets = targets
        .iter()
        .map(|target_ref| {
            let modified_damage = modify_damage(
                state,
                attacking_ref,
                *target_ref,
                is_from_active_attack,
                context,
            );
            (modified_damage, target_ref.1, target_ref.2)
        })
        .collect::<Vec<(u32, usize, usize)>>();

    // Handle each target individually
    for (damage, target_player, target_pokemon_idx) in modified_targets {
        // A hit that does no damage (Sing, or damage cut to 0) doesn't damage the Pokémon, so it can't use up
        // Disguise's "first damaged by an attack" (rules/09, laptop's Altaria card check).
        if damage == 0 {
            continue;
        }
        let applied = checkapply_prevent_first_attack(
            state,
            target_player,
            target_pokemon_idx,
            is_from_active_attack,
        );
        if applied {
            continue;
        }

        // Apply damage
        {
            let target_pokemon = state.in_play_pokemon[target_player][target_pokemon_idx]
                .as_mut()
                .expect("Pokemon should be there if taking damage");
            target_pokemon.apply_damage(damage); // Applies without surpassing 0 HP
            if is_from_active_attack && target_player != attacking_player && target_pokemon_idx == 0
            {
                // Wobbuffet's Reply Strongly: remember the Active Spot was damaged by an
                // opponent's attack this turn.
                target_pokemon.damaged_by_attack_while_active_this_turn = true;
                // Giant Bomb answers with the other reactions, after the attack's own effects
                // (`handle_attack_retaliation`).
                if damage >= GIANT_BOMB_THRESHOLD
                    && has_tool(target_pokemon, CardId::C2084GiantBomb)
                {
                    target_pokemon.add_effect(CardEffect::GiantBombSetOff, 0);
                }
            }
            debug!(
                "Dealt {} damage to opponent's {} Pokemon. Remaining HP: {}",
                damage,
                target_pokemon_idx,
                target_pokemon.get_remaining_hp()
            );
        }

        if is_from_active_attack && target_player != attacking_player && target_pokemon_idx == 0 {
            damaged_actives.push((target_player, target_pokemon_idx));
        }
    }
    damaged_actives
}

/// P2's off-switch (rules switch 2, PLAN (e)). On, return damage an attack left takes Weakness (`handle_attack_retaliation`),
/// and since the Oct 20 ruling it is that attack's damage in every situation: the Attacking Pokémon's own protection and
/// answers apply too (`attack_hit_back_damage`); off, it is flat again and nothing answers it: the engine before P2 in
/// behaviour, the same number in the same branch. On by default.
/// `DECKGYM_FLAT_RETURN_DAMAGE=1` (or `true`) turns it off for the whole process, read once; `with_return_weakness` sets it
/// for one call on this thread (a single decision of the revert check, or a test).
static FLAT_RETURN_DAMAGE: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("DECKGYM_FLAT_RETURN_DAMAGE").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
});

thread_local! {
    /// `with_return_weakness`'s setting on this thread, while it runs; `None` everywhere else.
    static RETURN_WEAKNESS: Cell<Option<bool>> = const { Cell::new(None) };
}

fn return_weakness_on() -> bool {
    RETURN_WEAKNESS.with(Cell::get).unwrap_or(!(*FLAT_RETURN_DAMAGE || *ROUND2_OFF))
}

/// Run `f` with P2's return-damage Weakness `on` or off on this thread, then restore what was there before (also on a
/// panic). An inner call overrides the outer one for its length. Other threads keep their own setting.
pub fn with_return_weakness<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RETURN_WEAKNESS.with(|setting| setting.set(self.0));
        }
    }
    let _restore = Restore(RETURN_WEAKNESS.with(|setting| setting.replace(Some(on))));
    f()
}

/// Rules switch 2's revert switches (PLAN (e); the cloud, Oct 9), one per gate of the round-2 package, made as P2's above. Each
/// gate is on by default (the current rule). Its environment variable (`=1` or `true`, read once) turns it off for the whole
/// process, and its `with_*` function sets it on this thread for one call (a decision of the revert check, or a test) and restores
/// it afterwards, also on a panic; an inner call overrides an outer one. Off is the official engine (main-8626a35) at that gate.
/// `DECKGYM_ROUND2_OFF` and `with_round2` turn every gate off together, P2 included. A process-wide variable is what
/// `deckgym simulate` needs: its games run on worker threads, which don't see this thread's setting.
fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

static ROUND2_OFF: LazyLock<bool> = LazyLock::new(|| env_flag("DECKGYM_ROUND2_OFF"));

type Setting = std::thread::LocalKey<Cell<Option<bool>>>;

/// Run `f` with every setting in `settings` at `on`, then put each back as it was (in reverse order), also on a panic.
fn scoped<R>(settings: &[&'static Setting], on: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(Vec<(&'static Setting, Option<bool>)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            for (setting, before) in self.0.iter().rev() {
                setting.with(|cell| cell.set(*before));
            }
        }
    }
    let _restore = Restore(settings.iter().map(|setting| (*setting, setting.with(|cell| cell.replace(Some(on))))).collect());
    f()
}

macro_rules! round2_switch {
    ($(#[$doc:meta])* $env:literal, $setting:ident, $off:ident, $on:ident, $with:ident) => {
        static $off: LazyLock<bool> = LazyLock::new(|| env_flag($env));
        thread_local! {
            static $setting: Cell<Option<bool>> = const { Cell::new(None) };
        }
        $(#[$doc])*
        pub(crate) fn $on() -> bool {
            $setting.with(Cell::get).unwrap_or(!(*$off || *ROUND2_OFF))
        }
        /// Run `f` with this gate `on` (the current rule) or off (the official engine's) on this thread, then restore it.
        pub fn $with<R>(on: bool, f: impl FnOnce() -> R) -> R {
            scoped(&[&$setting], on, f)
        }
    };
}

round2_switch!(
    /// G1, the plain-hit coin: an attack's plain queued hit (`forecast_apply_damage`) flips a target's coin-flip damage
    /// Ability. Off: no coin there (`DECKGYM_NO_PLAIN_HIT_COIN`).
    "DECKGYM_NO_PLAIN_HIT_COIN", PLAIN_HIT_COIN, NO_PLAIN_HIT_COIN, plain_hit_coin_on, with_plain_hit_coin
);
round2_switch!(
    /// G2, the seven sites: Wild Swing, Litter, Tornado Shot, Wellspring Dance, Double Splash and Triple Bombardment,
    /// Mischievous Ring and the second punch queue a coin target's hit as the attack's own damage, and the pending-hit check
    /// sees a queued hit. Off: a plain `ApplyDamage`, as before (`DECKGYM_PLAIN_QUEUED_SITES`). The old damage needs G1 off too.
    "DECKGYM_PLAIN_QUEUED_SITES", QUEUED_SITE_COIN, PLAIN_QUEUED_SITES, queued_site_coin_on, with_queued_site_coin
);
round2_switch!(
    /// G3, the own side: a coin-flip damage Ability on the attacker's own side flips for its own attack's damage. Off: only the
    /// opponent's (`DECKGYM_NO_OWN_SIDE_COIN`).
    "DECKGYM_NO_OWN_SIDE_COIN", OWN_SIDE_COIN, NO_OWN_SIDE_COIN, own_side_coin_on, with_own_side_coin
);
round2_switch!(
    /// G4, Will on the gate coins: a pending Will goes before Confusion's coin and onto a block coin. Off: neither
    /// (`DECKGYM_WILL_SKIPS_GATE_COINS`).
    "DECKGYM_WILL_SKIPS_GATE_COINS", WILL_ON_GATE_COINS, WILL_SKIPS_GATE_COINS, will_on_gate_coins_on, with_will_on_gate_coins
);
round2_switch!(
    /// G5, the Victory Star gate: Victory Star is staged after a block coin's heads, as after Confusion's. Off: no pause with a
    /// block coin (`DECKGYM_NO_VICTORY_STAR_AFTER_BLOCK_COIN`).
    "DECKGYM_NO_VICTORY_STAR_AFTER_BLOCK_COIN", VICTORY_STAR_AFTER_BLOCK_COIN, NO_VICTORY_STAR_AFTER_BLOCK_COIN,
    victory_star_after_block_coin_on, with_victory_star_after_block_coin
);
round2_switch!(
    /// G6, Trap Territory: each Ariados adds its 1 to the Retreat Cost. Off: one, however many (`DECKGYM_TRAP_TERRITORY_ONCE`).
    "DECKGYM_TRAP_TERRITORY_ONCE", TRAP_TERRITORY_EACH, TRAP_TERRITORY_ONCE, trap_territory_each_on, with_trap_territory_each
);
round2_switch!(
    /// G7, Guts on the own side: Guts flips when an attack's outcome would Knock Out the attacker's own Guts Pokemon. Off: only
    /// the opponent's (`DECKGYM_NO_OWN_SIDE_GUTS`).
    "DECKGYM_NO_OWN_SIDE_GUTS", OWN_SIDE_GUTS, NO_OWN_SIDE_GUTS, own_side_guts_on, with_own_side_guts
);
round2_switch!(
    /// G8, Perish Body on a queued hit: a plain queued hit at the defending Active flips its Perish Body. Off: no flip there
    /// (`DECKGYM_NO_PERISH_ON_QUEUED_HIT`).
    "DECKGYM_NO_PERISH_ON_QUEUED_HIT", PERISH_ON_QUEUED_HIT, NO_PERISH_ON_QUEUED_HIT, perish_on_queued_hit_on,
    with_perish_on_queued_hit
);
round2_switch!(
    /// G9, Luxury Coin only on the player's own Stadium. Off: on any Stadium (`DECKGYM_LUXURY_COIN_ANY_STADIUM`).
    "DECKGYM_LUXURY_COIN_ANY_STADIUM", LUXURY_COIN_OWN_STADIUM_ONLY, LUXURY_COIN_ANY_STADIUM, luxury_coin_own_stadium_only_on,
    with_luxury_coin_own_stadium_only
);
round2_switch!(
    /// G10, a Fossil under an Item lock: an Item lock stops a Fossil. Off: it can be placed (`DECKGYM_FOSSIL_UNDER_ITEM_LOCK`).
    "DECKGYM_FOSSIL_UNDER_ITEM_LOCK", FOSSIL_ITEM_LOCK, FOSSIL_UNDER_ITEM_LOCK, fossil_item_lock_on, with_fossil_item_lock
);
round2_switch!(
    /// G11, P3: a Fossil is an Item card wherever a card reads "Item card". Off: only the Item lock reads it so
    /// (`DECKGYM_FOSSIL_NOT_ITEM`).
    "DECKGYM_FOSSIL_NOT_ITEM", FOSSIL_AS_ITEM, FOSSIL_NOT_ITEM, fossil_as_item_on, with_fossil_as_item
);

/// Run `f` with every round-2 gate `on` or off on this thread, P2's return-damage Weakness included (off: the official engine,
/// main-8626a35, in behaviour), then restore each.
pub fn with_round2<R>(on: bool, f: impl FnOnce() -> R) -> R {
    scoped(
        &[
            &RETURN_WEAKNESS,
            &PLAIN_HIT_COIN,
            &QUEUED_SITE_COIN,
            &OWN_SIDE_COIN,
            &WILL_ON_GATE_COINS,
            &VICTORY_STAR_AFTER_BLOCK_COIN,
            &TRAP_TERRITORY_EACH,
            &OWN_SIDE_GUTS,
            &PERISH_ON_QUEUED_HIT,
            &LUXURY_COIN_OWN_STADIUM_ONLY,
            &FOSSIL_ITEM_LOCK,
            &FOSSIL_AS_ITEM,
        ],
        on,
        f,
    )
}

/// Resolve reactions only after the attack's own effects, using the current Ability state. Rocky Helmet's and an Ability's
/// return damage stay flat and set off nothing. The hit back an attack left is that attack's damage in every situation
/// (Dustin, Oct 20; `rules/02` section 4): Weakness while the Attacking Pokémon is Active (P2, unless its off-switch is off)
/// and the Attacking Pokémon's own protection (`attack_hit_back_damage`, then Disguise). When it still does damage to an
/// Active Attacking Pokémon, that Pokémon's own reactions to being damaged by an attack answer the holder: Rocky Helmet and
/// the 20-damage Abilities (Rough Skin and the like; upstream #367/#418), then Poison Barb and Poison Point. Never the
/// Attacking Pokémon's own new hit back (its text covers the opponent's next turn). Its Bouncy Body and Dark Pendant, the
/// coin-flip Abilities and Guts are not run for a hit back yet (rules/09); nor does a Benched receiver's Protective Poncho
/// stop the holder's Ability return damage (a gap from before). Giant Bomb is a Tool like Rocky Helmet: 80 flat, only for
/// a hit of 120 or more, on either side. P2's off-switch turns all of this off: flat, no answer.
pub(crate) fn handle_attack_retaliation(
    state: &mut State,
    attacking_ref: (usize, usize),
    damaged_actives: &[(usize, usize)],
) {
    let (attacking_player, attacking_idx) = attacking_ref;
    for &(target_player, target_idx) in damaged_actives {
        let bomb_set_off = state.in_play_pokemon[target_player][target_idx]
            .as_mut()
            .is_some_and(|target| target.remove_effect(&CardEffect::GiantBombSetOff));
        let Some(target) = state.in_play_pokemon[target_player][target_idx].as_ref() else { continue; };
        let attack_part = attack_counterattack_damage(target);
        let bomb_part = if bomb_set_off { giant_bomb_damage(target) } else { 0 };
        // Sunken Temple stops an Ability's answer (Rough Skin) to an attacker that its attack has moved to
        // the Bench, not a Tool's.
        let prevented_part = if attacking_idx != 0 && is_sunken_temple_active(state) {
            ability_counterattack_damage(state, target)
        } else {
            0
        };
        let flat_part = get_counterattack_damage(state, target) - attack_part - prevented_part + bomb_part;
        let should_poison = should_poison_attacker(state, target);
        let as_attack = return_weakness_on();
        let mut hit_back = if attack_part == 0 {
            0
        } else if as_attack {
            attack_hit_back_damage(state, (target_player, target_idx), attacking_ref, attack_part, true)
        } else {
            attack_part
        };
        if as_attack && hit_back > 0 && checkapply_prevent_first_attack(state, attacking_player, attacking_idx, true) {
            debug!("Disguise prevents the hit back an attack left");
            hit_back = 0;
        }
        if attack_part > 0 {
            debug!("The hit back an attack left: {attack_part} printed, {hit_back} done");
        }
        // The Attacking Pokémon's answer, read before the damage lands (as the holder's is): its Rocky Helmet and
        // 20-damage Ability, not its own Counterattack, and its Poison Barb or Poison Point.
        let (answer, answer_poisons) = if as_attack && hit_back > 0 && attacking_idx == 0 {
            state.in_play_pokemon[attacking_player][0].as_ref().map_or((0, false), |receiver| {
                let bomb_part =
                    if hit_back >= GIANT_BOMB_THRESHOLD { giant_bomb_damage(receiver) } else { 0 };
                (
                    get_counterattack_damage(state, receiver) - attack_counterattack_damage(receiver) + bomb_part,
                    should_poison_attacker(state, receiver),
                )
            })
        } else {
            (0, false)
        };
        if let Some(attacker) = state.in_play_pokemon[attacking_player][attacking_idx].as_mut() {
            attacker.apply_damage(flat_part + hit_back);
        }
        if should_poison && attacking_idx == 0 {
            state.apply_status_condition(attacking_player, attacking_idx, StatusCondition::Poisoned);
        }
        if answer > 0 {
            if let Some(holder) = state.in_play_pokemon[target_player][target_idx].as_mut() {
                debug!("The Attacking Pokémon's Rocky Helmet or Ability answers the hit back: {answer}");
                holder.apply_damage(answer);
            }
        }
        if answer_poisons {
            state.apply_status_condition(target_player, target_idx, StatusCondition::Poisoned);
        }
        maybe_attach_energy_on_damaged(state, target_player, target_idx);
        maybe_shuffle_attacker_hand_card_on_damaged(state, target_player, target_idx, attacking_player);
    }
}

/// Iris (B2b 067, B2b 081, B4b 212, B4b 378, B4b 421): "During this turn, if your opponent's Active
/// Pokémon is Knocked Out by damage from an attack used by your Haxorus, you get 1 more point."
///
/// "your Haxorus" is an Attacking Pokémon named exactly "Haxorus", which covers all 5 printings:
/// B2b 056, B2b 110 and P-B 045, and since R8-10c B4b 176 and B4b 348. The caller gives the point
/// only for the opponent's Active.
fn is_iris_bonus_active(
    state: &State,
    attacking_ref: (usize, usize),
    is_from_active_attack: bool,
) -> bool {
    if !is_from_active_attack {
        return false;
    }
    let has_iris_effect = state
        .current_turn_effects()
        .iter()
        .any(|e| matches!(e, TurnEffect::BonusPointForHaxorusActiveKO));
    if !has_iris_effect {
        return false;
    }
    state.in_play_pokemon[attacking_ref.0][attacking_ref.1]
        .as_ref()
        .is_some_and(|attacker| attacker.get_name() == "Haxorus")
}

pub(crate) fn handle_knockouts(
    state: &mut State,
    attacking_ref: (usize, usize), // (attacking_player, attacking_pokemon_idx)
    is_from_active_attack: bool,
) {
    handle_knockouts_with_prior(state, attacking_ref, is_from_active_attack, Vec::new());
}

pub(crate) fn handle_knockouts_with_prior(
    state: &mut State,
    attacking_ref: (usize, usize),
    is_from_active_attack: bool,
    mut knockouts: Vec<(usize, usize)>,
) {
    // An attack's target choices and reactions must settle before its KO wave.
    if state.move_generation_stack.iter().any(|(_, choices)| choices.iter().any(|a|
        matches!(a, SimpleAction::ResolveAttackRetaliation { .. }))) { return; }
    // Hala: rescue the named Pokémon at 10 HP *before* anything counts as a knockout, so no points
    // are awarded, nothing is discarded, and no promotion is queued for them.
    if is_from_active_attack {
        apply_survive_knockout_turn_effects(state);
    }

    let iris_bonus_active = is_iris_bonus_active(state, attacking_ref, is_from_active_attack);
    // Knock Outs this attack's wave settles that were not by the attack's damage (marked
    // `KnockedOutByAbilityDamage`: Flame Aura on the attack's own Energy attach, or Starting Plains'
    // lost +20 after the damage): each of them counts as a Knock Out outside an attack below.
    let mut ability_damage_knockouts: Vec<(usize, usize)> = Vec::new();

    // Handle knockouts: Discard cards and award points (to potentially short-circuit promotions).
    //
    // Resolved in waves rather than in a single pass because losing a Pokémon can shrink the
    // effective HP of the ones left behind — Lilligant's Toughness Aroma ("Each of your [G]
    // Pokémon gets +20 HP") is removed as soon as Lilligant leaves play — which can knock those
    // Pokémon out in turn. Each wave discards at least one Pokémon, so this always terminates.
    loop {
        let wave = get_knocked_out(state);
        if wave.is_empty() {
            break;
        }
        // Finish all required coins before discarding any member of this simultaneous wave.
        // This also preserves suppression while a suppressor is in the same KO wave.
        if pending_point_denial(state) { return; }
        for &(player, idx) in &wave {
            let pokemon = state.in_play_pokemon[player][idx].as_ref().unwrap();
            let coin_resolved = pokemon.get_active_effects().iter().any(|effect|
                matches!(effect, CardEffect::KnockoutPointsCoinResolved));
            if !coin_resolved && matches!(get_in_play_ability_mechanic(state, pokemon),
                Some(AbilityMechanic::CoinFlipToDenyKnockoutPoints)) {
                state.move_generation_stack.push((player, vec![SimpleAction::ResolveKnockoutPoints {
                    player, in_play_idx: idx, attacking_ref, is_from_active_attack,
                    prior_knockouts: knockouts.clone(),
                }]));
                return;
            }
        }
        // Run every knockout hook while the full simultaneous wave is still in play. An on-KO
        // Ability may target another member of the wave: Destiny Burst, for example, must still
        // find an attacker that Rocky Helmet has already reduced to 0 HP. Discarding the attacker
        // before the defender's hook runs made that legal double-KO sequence panic.
        for (ko_receiver, ko_pokemon_idx) in wave.iter().copied() {
            // Known limits of this per-Knock-Out flag (re-checked for R8-10e, Nov 3): (1) a later
            // wave's Knock Out set off by a marked Knock Out (an HP Ability lost when its holder
            // leaves: Toughness Aroma's +20 HP, or Jungle Totem's doubled [G] Energy under Regal
            // Bloom) has no mark, so it still takes the wave-wide `is_from_active_attack`, the
            // engine's older cascade reading; (2) a `ResolveKnockoutPoints` pause in a wave after a
            // marked Knock Out rebuilds `ability_damage_knockouts` empty on re-entry, so the
            // `knocked_out_by_opponent_attack_this_turn` loop below would count that Knock Out.
            // (1) can follow a Flame Aura (Charizard C1 018, C1 136, Stage 2) or Nightmare Aura
            // (Darkrai ex A2 110, A2 187, A2 202, A4b 245, A4b 378, P-A 042, Basic) Knock Out of
            // an Active Lilligant (Toughness Aroma: B1 018, B1 329, B4b 019, B4b 250, Stage 1) or
            // Serperior (Jungle Totem: A1a 006, A1a 070, A4b 036, A4b 037, Stage 2), but never the
            // lost +20: those holders are evolved, so they never have Starting Plains' +20. (2)
            // changes nothing today, though the lost +20 also marks Benched and own-side Pokémon:
            // the HP-drop waves of (1) lower only [G] Pokémon's HP; an on-knockout retaliation
            // wave (Innards Out, Final Scream) needs the opponent's Active Knocked Out by the
            // attack's damage, unmarked, in an earlier wave, which sets the flag anyway; and the
            // point-denial coin holders are Dusknoir (B1 105, [P], Stage 2) and Glimmora (B3a 045,
            // B3a 078, [D], Stage 1).
            let from_attack = is_from_active_attack
                && !state.in_play_pokemon[ko_receiver][ko_pokemon_idx]
                    .as_ref()
                    .is_some_and(knocked_out_by_ability_damage);
            if is_from_active_attack && !from_attack {
                ability_damage_knockouts.push((ko_receiver, ko_pokemon_idx));
            }
            on_knockout(
                state,
                ko_receiver,
                ko_pokemon_idx,
                attacking_ref,
                from_attack,
            );
            on_attack_knockout(state, attacking_ref, ko_receiver, from_attack);
        }

        for (ko_receiver, ko_pokemon_idx) in wave.iter().copied() {
            let from_attack = is_from_active_attack
                && !ability_damage_knockouts.contains(&(ko_receiver, ko_pokemon_idx));
            // Award points
            {
                let ko_initiator = (ko_receiver + 1) % 2;
                // Dusknoir "Fade into Darkness" / Glimmora "Shattering Crystal": the coin was already
                // flipped at forecast time, and a heads branch tagged this Pokémon with
                // DenyKnockoutPoints. The knockout itself still stands — only the score is denied.
                // Goal-Saving Chop denies every point of a player for a turn the same way.
                let points_blocked = state.cannot_get_points(ko_initiator);
                let (points_denied, points_won) = {
                    let ko_pokemon = state.in_play_pokemon[ko_receiver][ko_pokemon_idx]
                        .as_ref()
                        .expect("Pokemon should be there if knocked out");
                    let points_denied = points_blocked
                        || ko_pokemon
                            .get_effective_card_effects(state)
                            .iter()
                            .any(|effect| matches!(effect, CardEffect::DenyKnockoutPoints));
                    let points_won = if points_denied {
                        0
                    } else {
                        ko_pokemon.card.get_knockout_points()
                    };
                    (points_denied, points_won)
                };
                state.award_points(ko_initiator, points_won);
                let ko_pokemon = state.in_play_pokemon[ko_receiver][ko_pokemon_idx]
                    .as_ref()
                    .expect("Pokemon should still be present while logging its knockout");
                debug!(
                    "Pokemon {:?} fainted. Player {} won {} points for a total of {}{}",
                    ko_pokemon,
                    ko_initiator,
                    points_won,
                    state.points[ko_initiator],
                    if points_blocked {
                        " (Goal-Saving Chop: they can't get any points this turn)"
                    } else if points_denied {
                        " (point-denial coin flip came up heads)"
                    } else {
                        ""
                    }
                );
                // Iris bonus: 1 extra point if Haxorus KOs opponent's Active Pokemon
                if !points_denied
                    && iris_bonus_active
                    && from_attack
                    && ko_pokemon_idx == 0
                    && ko_receiver != attacking_ref.0
                {
                    state.award_points(ko_initiator, 1);
                    debug!(
                        "Iris: Player {} gets 1 bonus point for Haxorus KO",
                        ko_initiator
                    );
                }
            }

            // Game-long tally of each player's own losses (Kingambit's Overlord's Blade). Counted for
            // every knockout regardless of cause — self-damage and recoil KOs are still your Pokémon
            // being Knocked Out.
            state.own_knockouts_this_game[ko_receiver] += 1;

            // Type-filtered vengeance attacks (Zarude's Dark Vengeance): record the energy type
            // of each Pokémon Knocked Out by damage from an opponent's attack this turn. Must be
            // captured here, while the card is still in play. Fossils have no energy type and are
            // covered only by the untyped flag below.
            if from_attack && ko_receiver != attacking_ref.0 {
                let ko_types = state.in_play_pokemon[ko_receiver][ko_pokemon_idx]
                    .as_ref()
                    .map(|pokemon| state.pokemon_energy_types(pokemon))
                    .unwrap_or_default();
                for energy_type in ko_types {
                    state
                        .knocked_out_types_by_opponent_attack_this_turn
                        .push(energy_type);
                }
            }

            // Rescue Scarf (A4 155): if an opponent's attack knocked this Pokémon out, its card goes
            // back to its owner's hand instead of the discard pile. The knockout still stands and the
            // points are still awarded above — only the destination of the card changes.
            let rescued = from_attack
                && attacking_ref.0 != ko_receiver
                && state.in_play_pokemon[ko_receiver][ko_pokemon_idx]
                    .as_ref()
                    .is_some_and(|pokemon| has_tool(pokemon, CardId::A4155RescueScarf));
            if rescued {
                state.rescue_from_play(ko_receiver, ko_pokemon_idx);
            } else {
                state.discard_from_play(ko_receiver, ko_pokemon_idx);
            }
        }
        knockouts.extend(wave);
    }

    // Set knocked_out_by_opponent_attack_this_turn flag
    // Check if any of the current player's Pokémon were knocked out by an opponent's active attack
    if is_from_active_attack {
        // Only care about KOs from active attacks
        for (ko_receiver, ko_pokemon_idx) in knockouts.clone() {
            let ko_initiator_of_this_damage = attacking_ref.0; // The player who caused the damage
                                                               // If the receiver is NOT the initiator, it's an opponent KO
            if ko_receiver != ko_initiator_of_this_damage
                && !ability_damage_knockouts.contains(&(ko_receiver, ko_pokemon_idx))
            {
                state.knocked_out_by_opponent_attack_this_turn = true;
                break; // Only need to set once
            }
        }
    }

    // On-knockout retaliation abilities (Pyukumuku's Innards Out, Spiritomb's Final Scream) deal
    // their damage from the `on_knockout` hook above, which can leave Pokémon at 0 HP. The wave
    // loop above settles those Knock Outs: its next wave collects every Pokémon left at 0 HP, all
    // *before* the win checks below, so a mutual knockout banks both players' points and can end
    // in a tie. This nested pass runs only if a Pokémon is still Knocked Out after that loop, with
    // `is_from_active_attack: false`, which no on-knockout retaliation ability triggers on — so the
    // recursion is at most one level deep.
    if !get_knocked_out(state).is_empty() {
        handle_knockouts(state, attacking_ref, false);
        if state.winner.is_some() {
            return;
        }
    }

    // If game ends because of knockouts, set winner and return so as to short-circuit promotion logic.
    // T2: a last attacking Pokemon can take its third point while a same-attack
    // retaliation knocks it out. The point win and no-Pokemon loss cancel to a tie
    // when the opponent still has Pokemon and has not also reached three points.
    let p0_remaining = state.enumerate_in_play_pokemon(0).count();
    let p1_remaining = state.enumerate_in_play_pokemon(1).count();
    if ((state.points[0] >= 3 && state.points[1] < 3)
        && p0_remaining == 0 && p1_remaining > 0)
        || ((state.points[1] >= 3 && state.points[0] < 3)
            && p1_remaining == 0 && p0_remaining > 0)
    {
        debug!("Third point and last Pokemon knocked out in the same exchange, tie");
        state.winner = Some(GameOutcome::Tie);
        return;
    }

    // Note even the attacking player can lose by counterattack K.O.
    if state.points[0] >= 3 && state.points[1] >= 3 {
        debug!("Both players have 3 points, it's a tie");
        state.winner = Some(GameOutcome::Tie);
        return;
    } else if state.points[0] >= 3 {
        state.winner = Some(GameOutcome::Win(0));
        return;
    } else if state.points[1] >= 3 {
        state.winner = Some(GameOutcome::Win(1));
        return;
    }

    // If a player has no Pokemon left in play, they immediately lose (even if points < 3).
    if p0_remaining == 0 && p1_remaining == 0 {
        debug!("Both players have no Pokemon left in play, it's a tie");
        state.winner = Some(GameOutcome::Tie);
        return;
    } else if p0_remaining == 0 {
        state.winner = Some(GameOutcome::Win(1));
        return;
    } else if p1_remaining == 0 {
        state.winner = Some(GameOutcome::Win(0));
        return;
    }

    if !knockouts.is_empty() {
        prune_stale_bench_activate_choices(state);
    }

    // Promotion frames are inserted below earlier frames; enqueue the attacker first
    // so the attacker is offered the first replacement in either seat.
    if is_from_active_attack {
        knockouts.sort_by_key(|(player, _)| *player != attacking_ref.0);
    }
    // Checkup double-KO promotion order remains an open rule question.
    for (ko_receiver, ko_pokemon_idx) in knockouts {
        if ko_pokemon_idx != 0 {
            continue; // Only promote if K.O. was on Active
        }
        // If K.O. was Active, trigger promotion or declare winner
        state.trigger_promotion_or_declare_winner(ko_receiver);
    }
}

/// Hala (B1 222): "During your opponent's next turn, if your Hariyama or Crabominable would be
/// Knocked Out by damage from an attack, it is not Knocked Out and its remaining HP becomes 10."
///
/// Runs before knockouts are collected, so a rescued Pokémon never appears in a knockout wave: it
/// stays in play, awards no points, and does not trigger a promotion. Only invoked for damage from
/// an attack, matching the card's wording, so a Pokémon Knocked Out during the attack but not by
/// its damage (`knocked_out_by_ability_damage`) is not rescued. Hariyama and Crabominable are Stage
/// 1, so the lost Starting Plains +20 never marks them.
pub(crate) fn apply_survive_knockout_turn_effects(state: &mut State) {
    let rescues: Vec<(usize, Vec<String>, u32)> = state
        .get_current_turn_effects()
        .into_iter()
        .filter_map(|effect| match effect {
            TurnEffect::SurviveKnockoutForSpecificPokemon {
                remaining_hp,
                pokemon_names,
                player,
            } => Some((player, pokemon_names, remaining_hp)),
            _ => None,
        })
        .collect();

    for (player, pokemon_names, remaining_hp) in rescues {
        for pokemon in state.in_play_pokemon[player].iter_mut().flatten() {
            if pokemon.is_knocked_out()
                && !knocked_out_by_ability_damage(pokemon)
                && pokemon_names.contains(&pokemon.get_name())
            {
                debug!(
                    "Hala: {} survives with {remaining_hp} HP instead of being Knocked Out",
                    pokemon.get_name()
                );
                pokemon.set_remaining_hp(remaining_hp);
            }
        }
    }
}

/// A Knock Out inside an attack that is not by the attack's damage waits for the attack's wave,
/// which must not count it as "Knocked Out by damage from an attack": no Rally Back flag or Zarude
/// type, no Rescue Scarf or Hala, and none of the attack's on-knockout hooks (Lucky Egg, Innards
/// Out, Lucky Mittens and the rest). Its point still counts and its owner still promotes (both go by
/// the wave-wide `is_from_active_attack`). Two places mark it:
/// - `State::on_attach_energy`: Charizard's Flame Aura or Darkrai ex's Nightmare Aura Knocks Out the
///   opponent's Active on the attack's own Energy attach (such as Moltres ex's Inferno Dance);
/// - since R8-10e, `refresh_hp_bonuses_after_attack_damage`: an attack discards Starting Plains after
///   its damage (Shatter, Bedrock Breaker, Spacial Rend), and the lost +20 Knocks Out a Pokémon in
///   play, on either side, that the damage left in play.
///   Dustin's expected reading, Nov 3 (damage, then discard); to be confirmed in game.
///
/// The Iris bonus point is gated on the same per-Knock-Out flag for consistency only: no current card
/// can reach it, since Iris needs a Haxorus attacker and Haxorus's only attack, Frenzied Blade,
/// attaches no Energy and discards no Stadium.
fn knocked_out_by_ability_damage(pokemon: &PlayedCard) -> bool {
    pokemon
        .get_active_effects()
        .iter()
        .any(|effect| matches!(effect, CardEffect::KnockedOutByAbilityDamage))
}

fn get_knocked_out(state: &State) -> Vec<(usize, usize)> {
    let mut knockouts: Vec<(usize, usize)> = vec![];
    for (idx, card) in state.enumerate_in_play_pokemon(0) {
        if card.is_knocked_out() {
            knockouts.push((0, idx));
        }
    }
    for (idx, card) in state.enumerate_in_play_pokemon(1) {
        if card.is_knocked_out() {
            knockouts.push((1, idx));
        }
    }
    knockouts
}

/// Swap a bench pokemon into the active spot, clearing status/effects and setting turn flags.
/// This is the swap portion of retreat without energy payment.
pub(crate) fn apply_activate(player: usize, state: &mut State, bench_idx: usize) {
    // Attack reactions refer to the Pokémon which actually attacked/took damage, even
    // when that attack's effect moves either Pokémon before the reaction resolves.
    for (_, choices) in &mut state.move_generation_stack {
        for choice in choices {
            if let SimpleAction::ResolveAttackRetaliation { attacking_ref, damaged_refs, point_denial_flips, .. } = choice {
                let remap = |target: &mut (usize, usize)| {
                    if target.0 == player {
                        if target.1 == 0 { target.1 = bench_idx; }
                        else if target.1 == bench_idx { target.1 = 0; }
                    }
                };
                remap(attacking_ref);
                for target in damaged_refs { remap(target); }
                for (target, _) in point_denial_flips { remap(target); }
            }
        }
    }
    state.in_play_pokemon[player].swap(0, bench_idx);

    if let Some(pokemon) = state.in_play_pokemon[player][bench_idx].as_mut() {
        pokemon.clear_status_and_effects();
    }

    if let Some(pokemon) = state.in_play_pokemon[player][0].as_mut() {
        pokemon.moved_to_active_this_turn = true;
    }
}

/// Apply costs and one-time bookkeeping that belong to starting an action.  A paused coin effect
/// uses this before exposing its result so the played card and Supporter slot already match the
/// public game state while the player decides whether to replace the batch.
pub(crate) fn apply_common_action_prefix(state: &mut State, action: &Action) {
    if action.is_stack {
        state.move_generation_stack.pop();
    }
    if let SimpleAction::Play { trainer_card } = &action.action {
        let card = Card::Trainer(trainer_card.clone());
        if trainer_card.trainer_card_type == TrainerType::Stadium {
            state.has_played_stadium = true;
            // Replaced Stadium cards go to the discard pile of the player who played them.
            if let Some((old_stadium, old_owner)) =
                state.set_active_stadium_for_player(action.actor, card.clone())
            {
                state.discard_piles[old_owner.unwrap_or(action.actor)].push(old_stadium);
            }
            state.remove_card_from_hand(action.actor, &card);
            state.refresh_hp_bonuses_all();
            handle_knockouts(state, (action.actor, 0), false);
        } else if trainer_card.trainer_card_type == TrainerType::Tool {
            state.remove_card_from_hand(action.actor, &card);
        } else {
            state.discard_card_from_hand(action.actor, &card);
        }
        if card.is_support() {
            state.has_played_support = true;
        }
    }
    if let SimpleAction::UseAbility { in_play_idx } = &action.action {
        let pokemon = state.in_play_pokemon[action.actor][*in_play_idx]
            .as_mut()
            .expect("Pokemon should be there if using ability");
        pokemon.ability_used = true;
    }
    if let SimpleAction::Attack(attack) = &action.action {
        state.record_attack_used(action.actor, attack.title.clone());
    }
}

/// Remove only publicly impossible Bench choices from an ordinary switch frame after every
/// knockout wave has settled. The existing frame remains the eligibility upper bound: this does
/// not add targets or reconsider card-specific switch restrictions.
///
/// The same for an offered "when you play this Pokémon" Ability (Sudden Duplication, Swift Shot) whose
/// holder is gone: a Basic kept in play only by Starting Plains' +20 loses it when it evolves, so the
/// evolution can be Knocked Out at once, with the offer already on the stack (upstream #442).
fn prune_stale_bench_activate_choices(state: &mut State) {
    let in_play_pokemon = &state.in_play_pokemon;
    state.move_generation_stack.retain_mut(|(actor, choices)| {
        if choices.is_empty() {
            return true;
        }
        let offered = choices.len();
        choices.retain(|choice| match choice {
            SimpleAction::UseAbility { in_play_idx } => {
                in_play_pokemon[*actor][*in_play_idx].is_some()
            }
            _ => true,
        });
        if choices.len() < offered
            && choices.iter().all(|choice| matches!(choice, SimpleAction::Noop))
        {
            return false; // only "no" is left to an offer that is gone
        }

        let mut target_player = None;
        let mut has_activate = false;
        for choice in choices.iter() {
            match choice {
                SimpleAction::Noop => {}
                SimpleAction::Activate {
                    player,
                    in_play_idx,
                } => {
                    let Some(board) = in_play_pokemon.get(*player) else {
                        return true;
                    };
                    if *in_play_idx == 0 || *in_play_idx >= board.len() {
                        return true;
                    }
                    if target_player.is_some_and(|prior| prior != *player) {
                        return true;
                    }
                    target_player = Some(*player);
                    has_activate = true;
                }
                _ => return true,
            }
        }

        if !has_activate {
            return true;
        }
        let player = target_player.expect("an Activate choice supplied the target player");
        if in_play_pokemon[player][0].is_none() {
            return true;
        }

        choices.retain(|choice| match choice {
            SimpleAction::Noop => true,
            SimpleAction::Activate {
                player,
                in_play_idx,
            } => in_play_pokemon[*player][*in_play_idx].is_some(),
            _ => unreachable!("the frame was validated before pruning"),
        });
        !choices.is_empty()
    });
}

/// Apply the shared state repair that follows an action's effect.  This is separate from the
/// prefix so a paused Trainer coin effect can commit without paying its Play cost twice.
pub(crate) fn apply_common_action_suffix(state: &mut State, action: &Action) {
    // Energy movement can change per-Energy HP abilities (including effective Energy altered
    // by Jungle Totem), and board changes can change team-wide bonuses.
    state.refresh_hp_bonuses_all();

    // Catch-all knockout check: any action could have reduced a Pokemon's
    // effective HP below its damage taken (e.g. Field Blower discarding a
    // Giant Cape). This way individual mutations don't need to remember to
    // check for knockouts themselves. Damage-dealing mutations already call
    // handle_knockouts with the proper attacking context, so this is a no-op
    // for them.
    // Skipped during the initial setup phase, where players place their boards
    // one at a time and "0 Pokemon in play" doesn't mean a loss.
    if state.turn_count > 0 {
        handle_knockouts(state, (action.actor, 0), false);
    }

    if let SimpleAction::Attack(_) = &action.action {
        // We use a flag instead of .move_generation_stack to reduce
        // stack surgery to make sure things happen in order.
        // This ensures move_generation_stack (effects and promotions)
        // has priority over ending the turn.
        state.end_turn_pending = true;
    }
}

// Apply common logic in outcomes
pub(crate) fn wrap_with_common_logic(mutation: Mutation) -> Mutation {
    Box::new(move |rng, state, action| {
        let basic_abilities_were_suppressed = basic_abilities_suppressed(state);
        apply_common_action_prefix(state, action);
        mutation(rng, state, action); // in the case of attacks, have this be damage + effect.
                                      // Misty has a public target phase before its coins. Its one-time suffix belongs to the
                                      // eventual target/coin commit, not the initial Play/Ability that created the prompt.
        if state.pending_misty_target_choice.is_none() {
            apply_common_action_suffix(state, action);
            // Reconcile only after the suffix completes its catch-all knockout pass. This
            // prevents a 0-HP Comfey or Ogerpon from curing before the same wave removes it.
            if basic_abilities_were_suppressed && !basic_abilities_suppressed(state) {
                state.apply_effective_soothing_wind_for_all_players();
            }
        }
    })
}

fn noop_mutation() -> Mutation {
    Box::new(|_, _, _| {})
}

#[cfg(test)]
#[path = "bench_switch_target_tests.rs"]
mod bench_switch_target_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{card_ids::CardId, database::get_card_by_enum, hooks::to_playable_card};
    use rand::SeedableRng;

    #[test]
    fn test_poison_damage_no_nihilego() {
        let state = State::default();
        // Poison damage should be 10 with no Nihilego in play
        assert_eq!(get_poison_damage(&state, 0, 0), 10);
    }

    #[test]
    fn test_poison_damage_with_nihilego() {
        let mut state = State::default();

        // Add 2 Nihilego to opponent's field (player 1)
        let nihilego = get_card_by_enum(CardId::A3a042Nihilego);
        state.in_play_pokemon[1][0] = Some(to_playable_card(&nihilego, false));
        state.in_play_pokemon[1][1] = Some(to_playable_card(&nihilego, false));

        // Player 0's active pokemon should take 30 damage (10 base + 10 per Nihilego)
        assert_eq!(get_poison_damage(&state, 0, 0), 30);
    }

    #[test]
    fn test_mimikyu_ex_disguise_prevents_first_attack_only() {
        let mut state = State::default();

        let attacker = get_card_by_enum(CardId::A1001Bulbasaur);
        let mimikyu_ex = get_card_by_enum(CardId::B2073MimikyuEx);

        state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker, false));
        state.in_play_pokemon[1][0] = Some(to_playable_card(&mimikyu_ex, false));

        let starting_hp = state.get_active(1).get_remaining_hp();

        // First attack damage should be prevented
        handle_damage(&mut state, (0, 0), &[(30, 1, 0)], true, None);
        assert_eq!(state.get_active(1).get_remaining_hp(), starting_hp);

        // Second attack should deal damage normally
        handle_damage(&mut state, (0, 0), &[(30, 1, 0)], true, None);
        assert_eq!(state.get_active(1).get_remaining_hp(), starting_hp - 30);
    }

    // Soothing Lullaby (Jigglypuff C1 051 / C1 184): upstream #438's Checkup tests, with the count
    // recorded through the fork's attack-effect chokepoint (`apply_attack_sleep_with_coins`), and
    // every reset also read from the raw field.

    /// Player 0's Mankey is Asleep, with `num_coins` Checkup coins from Soothing Lullaby or an
    /// ordinary Sleep for `None`; a Bulbasaur waits on its Bench.
    fn mankey_asleep(num_coins: Option<usize>) -> State {
        let game = crate::test_support::get_test_game_with_board(
            vec![
                PlayedCard::from_id(CardId::PA017Mankey),
                PlayedCard::from_id(CardId::A1001Bulbasaur),
            ],
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        let mut state = game.get_state_clone();
        match num_coins {
            Some(num_coins) => state.apply_attack_sleep_with_coins(0, 0, num_coins),
            None => state.apply_status_condition(0, 0, StatusCondition::Asleep),
        }
        assert!(state.get_active(0).is_asleep());
        state
    }

    /// Fork: whether `pokemon` holds no Soothing Lullaby count at all, read from its JSON (the key
    /// is skipped only when the field is `None`).
    fn has_no_lullaby_count(pokemon: &PlayedCard) -> bool {
        serde_json::to_value(pokemon)
            .unwrap()
            .get("sleep_coins_override")
            .is_none()
    }

    /// The chance that player 0's Active is awake after the Checkup that ends player 0's turn.
    fn chance_to_wake_at_checkup(state: &State) -> f64 {
        let action = Action {
            actor: 0,
            action: SimpleAction::EndTurn,
            is_stack: false,
        };
        let (probabilities, mutations) = forecast_pokemon_checkup(state);
        let mut chance = 0.0;
        for (probability, mutation) in probabilities.into_iter().zip(mutations) {
            let mut after = state.clone();
            mutation(&mut StdRng::seed_from_u64(0), &mut after, &action);
            if !after.get_active(0).is_asleep() {
                chance += probability;
            }
        }
        chance
    }

    #[test]
    fn test_ordinary_sleep_wakes_on_one_head() {
        assert_eq!(chance_to_wake_at_checkup(&mankey_asleep(None)), 0.5);
    }

    #[test]
    fn test_soothing_lullaby_sleep_wakes_only_on_two_heads() {
        assert_eq!(chance_to_wake_at_checkup(&mankey_asleep(Some(2))), 0.25);
    }

    #[test]
    fn test_sleep_coins_are_flipped_separately_for_each_sleeper_and_burn() {
        // Soothing Lullaby's Mankey (2 coins), an ordinary Sleep on the other player's Bulbasaur
        // (1 coin), and that Bulbasaur's Burn (1 coin) need 4 coins; each is independent.
        let mut state = mankey_asleep(Some(2));
        state.apply_status_condition(1, 0, StatusCondition::Asleep);
        state.apply_status_condition(1, 0, StatusCondition::Burned);
        let targets = collect_checkup_targets(&state);
        assert_eq!(targets.total_sleep_coins(), 3);
        assert_eq!(chance_to_wake_at_checkup(&state), 0.25);
        let (probabilities, _) = forecast_pokemon_checkup(&state);
        assert_eq!(probabilities, vec![1.0 / 16.0; 16]);
    }

    #[test]
    fn test_soothing_lullaby_sleep_ends_when_the_pokemon_goes_to_the_bench() {
        let mut state = mankey_asleep(Some(2));
        apply_activate(0, &mut state, 1);
        let benched = state.in_play_pokemon[0][1].as_ref().unwrap();
        assert!(!benched.is_asleep());
        assert_eq!(benched.sleep_checkup_coins(), 1);
        assert!(has_no_lullaby_count(benched));

        // Back in the Active Spot, a later ordinary Sleep flips 1 coin.
        apply_activate(0, &mut state, 1);
        state.apply_status_condition(0, 0, StatusCondition::Asleep);
        assert_eq!(state.get_active(0).sleep_checkup_coins(), 1);
        assert!(has_no_lullaby_count(state.get_active(0)));
    }

    #[test]
    fn test_soothing_lullaby_sleep_ends_when_the_pokemon_evolves() {
        let mut state = mankey_asleep(Some(2));
        let primeape = get_card_by_enum(CardId::A1142Primeape);
        state.hands[0] = vec![primeape.clone()];
        crate::actions::apply_evolve(0, &mut state, &primeape, 0, false);
        assert!(!state.get_active(0).is_asleep());
        assert_eq!(state.get_active(0).sleep_checkup_coins(), 1);
        assert!(has_no_lullaby_count(state.get_active(0)));
    }

    #[test]
    fn test_soothing_lullaby_sleep_ends_when_the_pokemon_recovers() {
        // Full Heal and the like cure every Special Condition; a Checkup wake-up and a
        // Paralysis replacing the Sleep clear only the Sleep. Fork: so does a Confusion
        // replacing it (the fork's Asleep/Paralyzed/Confused exclusivity, rules/03 §2).
        let mut cured = mankey_asleep(Some(2));
        cured.in_play_pokemon[0][0]
            .as_mut()
            .unwrap()
            .cure_status_conditions();
        let mut paralyzed = mankey_asleep(Some(2));
        paralyzed.apply_status_condition(0, 0, StatusCondition::Paralyzed);
        let mut confused = mankey_asleep(Some(2));
        confused.apply_status_condition(0, 0, StatusCondition::Confused);
        let mut woke = mankey_asleep(Some(2));
        woke.in_play_pokemon[0][0]
            .as_mut()
            .unwrap()
            .clear_status_condition(StatusCondition::Asleep);

        for mut state in [cured, paralyzed, confused, woke] {
            assert!(!state.get_active(0).is_asleep());
            assert!(has_no_lullaby_count(state.get_active(0)));
            state.apply_status_condition(0, 0, StatusCondition::Asleep);
            assert_eq!(state.get_active(0).sleep_checkup_coins(), 1);
        }
    }

    #[test]
    fn test_an_ordinary_sleep_replaces_soothing_lullabys() {
        let mut state = mankey_asleep(Some(2));
        state.apply_status_condition(0, 0, StatusCondition::Asleep);
        assert_eq!(state.get_active(0).sleep_checkup_coins(), 1);
        assert!(has_no_lullaby_count(state.get_active(0)));
    }

    /// Fork: the coins of one Checkup, outcome by outcome. Player 0's Mankey carries Soothing
    /// Lullaby (coins 0 and 1, `sleeps` order), player 1's Bulbasaur an ordinary Sleep (coin 2, at
    /// the prefix sum 2, not at its `sleeps` index 1) and a Burn (coin 3, after every Sleep coin).
    #[test]
    fn test_checkup_reads_each_sleepers_coins_by_prefix_sum_then_the_burns() {
        let mut state = mankey_asleep(Some(2));
        state.apply_status_condition(1, 0, StatusCondition::Asleep);
        state.apply_status_condition(1, 0, StatusCondition::Burned);
        let targets = collect_checkup_targets(&state);
        assert_eq!(targets.sleeps, vec![(0, 0), (1, 0)]);
        assert_eq!(targets.sleep_coins, vec![2, 1]);
        assert_eq!(targets.burned, vec![(1, 0)]);
        // (outcome, Mankey awake, Bulbasaur awake, Bulbasaur's Burn cured)
        for (outcome, mankey_awake, bulbasaur_awake, burn_cured) in [
            ([true, true, false, true], true, false, true),
            ([true, false, true, false], false, true, false),
            ([false, true, true, true], false, true, true),
            ([true, true, true, false], true, true, false),
        ] {
            let mut after = state.clone();
            apply_pokemon_checkup(&mut after, &targets, &outcome);
            let (mankey, bulbasaur) = (after.get_active(0), after.get_active(1));
            assert_eq!(!mankey.is_asleep(), mankey_awake, "{outcome:?}");
            assert_eq!(!bulbasaur.is_asleep(), bulbasaur_awake, "{outcome:?}");
            assert_eq!(!bulbasaur.is_burned(), burn_cured, "{outcome:?}");
            assert_eq!(has_no_lullaby_count(mankey), mankey_awake, "{outcome:?}");
        }
    }

    /// Fork (design A.2.4, items 1-2): without Soothing Lullaby every sleeper flips 1 coin, so the
    /// Checkup has exactly as many coins as before: one per sleeper and one per Burn.
    #[test]
    fn test_without_soothing_lullaby_every_sleeper_flips_one_coin() {
        let mut state = mankey_asleep(None);
        state.apply_status_condition(1, 0, StatusCondition::Asleep);
        state.apply_status_condition(1, 0, StatusCondition::Burned);
        let targets = collect_checkup_targets(&state);
        assert_eq!(targets.sleep_coins, vec![1, 1]);
        assert_eq!(targets.total_sleep_coins(), targets.sleeps.len());
        let (probabilities, _) = forecast_pokemon_checkup(&state);
        assert_eq!(probabilities, vec![1.0 / 8.0; 8]);
    }
}
