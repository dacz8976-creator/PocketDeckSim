use core::panic;
use std::sync::LazyLock;
use std::vec;

use log::debug;

use crate::{
    actions::{
        abilities::{
            AbilityMechanic, AttackCostReductionScope, DiscardSearchKind, DiscardSelection,
            KnockoutDamageTarget, ARCEUS_NAMES,
        },
        card_effect_from_ability_mechanic, get_ability_mechanic, get_entering_play_ability_mechanic,
        get_in_play_ability_mechanic, handle_damage_only, has_any_in_play_ability,
        has_in_play_ability_mechanic, SimpleAction,
    },
    card_ids::CardId,
    effects::{CardEffect, DamageReductionScope, TurnEffect},
    fast_hash::FastMap,
    hooks::retreat::{get_board_retreat_cost_at, get_current_retreat_cost_at},
    models::{Card, EnergyType, PlayedCard, TrainerCard, TrainerType, BASIC_STAGE},
    stadiums::{
        get_arena_of_antiquity_damage_bonus, get_training_area_damage_bonus,
        is_bounded_field_active, is_hiking_trail_active, is_soothing_shore_active,
        is_sunken_temple_active,
    },
    tools::{has_tool, tool_count},
    State,
};

fn is_fossil(trainer_card: &TrainerCard) -> bool {
    trainer_card.trainer_card_type == TrainerType::Fossil
}

const ANCIENT_POKEMON_NAMES: [&str; 11] = [
    "Brute Bonnet",
    "Slither Wing",
    "Scream Tail",
    "Flutter Mane ex",
    "Great Tusk",
    "Sandy Shocks",
    "Koraidon ex",
    "Roaring Moon",
    "Walking Wake",
    "Gouging Fire",
    "Raging Bolt",
];

pub fn is_ancient_pokemon(pokemon_name: &str) -> bool {
    ANCIENT_POKEMON_NAMES.contains(&pokemon_name)
}

const FUTURE_POKEMON_NAMES: [&str; 11] = [
    "Iron Moth",
    "Iron Bundle ex",
    "Iron Hands",
    "Iron Thorns",
    "Miraidon ex",
    "Iron Valiant",
    "Iron Leaves",
    "Iron Boulder",
    "Iron Crown",
    "Iron Jugulis",
    "Iron Treads",
];

pub fn is_future_pokemon(pokemon_name: &str) -> bool {
    FUTURE_POKEMON_NAMES.contains(&pokemon_name)
}

// Ultra Beasts
// TODO: Move this to a field in PokemonCard and database in the future
const ULTRA_BEAST_NAMES: [&str; 17] = [
    "Buzzwole ex",
    "Buzzwole",
    "Blacephalon",
    "Blacephalon ex",
    "Kartana",
    "Pheromosa",
    "Xurkitree",
    "Nihilego",
    "Guzzlord ex",
    "Guzzlord",
    "Poipole",
    "Naganadel",
    "Stakataka",
    "Celesteela",
    "Dawn Wings Necrozma",
    "Dusk Mane Necrozma",
    "Ultra Necrozma ex",
];

pub fn is_ultra_beast(pokemon_name: &str) -> bool {
    ULTRA_BEAST_NAMES.contains(&pokemon_name)
}

pub fn to_playable_card(card: &crate::models::Card, played_this_turn: bool) -> PlayedCard {
    let base_hp = match card {
        Card::Pokemon(pokemon_card) => pokemon_card.hp,
        Card::Trainer(trainer_card) => {
            if is_fossil(trainer_card) {
                40
            } else {
                panic!("Unplayable Trainer Card: {:?}", trainer_card);
            }
        }
        Card::Unknown => panic!("Unknown card cannot be played"),
    };
    PlayedCard::new(card.clone(), 0, base_hp, vec![], played_this_turn, vec![])
}

pub(crate) fn get_stage(played_card: &PlayedCard) -> u8 {
    match &played_card.card {
        Card::Pokemon(pokemon_card) => pokemon_card.stage,
        Card::Trainer(trainer_card) => {
            if is_fossil(trainer_card) {
                BASIC_STAGE // Fossils are considered basic for stage purposes
            } else {
                panic!("Trainer cards do not have a stage")
            }
        }
        Card::Unknown => panic!("Unknown card cannot be in play"),
    }
}

/// Whether `base_pokemon`, already in play, may be evolved into `evolution_card`.
///
/// On top of the printed rule (`Card::can_evolve_into`) this applies Eevee's Veevee 'volve
/// ("this Pokémon can evolve into any Pokémon that evolves from Eevee"), which is an *Ability* and
/// therefore needs the board: Power of Alchemy (Alolan Muk) switches off Basic Pokémon's
/// Abilities, and every printing of Veevee 'volve is on a Basic.
pub(crate) fn can_evolve_into(
    state: &State,
    evolution_card: &Card,
    base_pokemon: &PlayedCard,
) -> bool {
    if base_pokemon.card.can_evolve_into(evolution_card) {
        return true;
    }
    matches!(
        get_in_play_ability_mechanic(state, base_pokemon),
        Some(AbilityMechanic::CanEvolveIntoEeveeEvolution)
    ) && matches!(evolution_card, Card::Pokemon(p) if p.evolves_from.as_deref() == Some("Eevee"))
}

/// Called when a Pokémon evolves
pub(crate) fn on_evolve(
    actor: usize,
    state: &mut State,
    to_card: &Card,
    in_play_idx: usize,
    from_hand: bool,
) {
    if !from_hand {
        return;
    }

    // Raw lookup: `to_card` is an evolution card being played from hand, so it is never a Basic
    // and Power of Alchemy can never apply to it.
    match get_ability_mechanic(to_card) {
        Some(AbilityMechanic::DrawCardsOnEvolve { amount }) => {
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::DrawCard {
                        amount: *amount as u8,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        Some(AbilityMechanic::HealTypedPokemonOnEvolve {
            energy_type,
            amount,
        }) => {
            let possible_moves: Vec<SimpleAction> = state
                .enumerate_in_play_pokemon(actor)
                .filter(|(_, pokemon)| {
                    pokemon.is_damaged() && state.pokemon_is_type(pokemon, *energy_type)
                })
                .map(|(in_play_idx, _)| SimpleAction::Heal {
                    in_play_idx,
                    amount: *amount,
                    cure_status: false,
                })
                .chain(std::iter::once(SimpleAction::Noop))
                .collect();

            if possible_moves.len() > 1 {
                state.move_generation_stack.push((actor, possible_moves));
            }
        }
        Some(AbilityMechanic::AttachEnergyFromZoneToActiveTypedOnEvolve { energy_type }) => {
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::Attach {
                        attachments: vec![(1, *energy_type, 0)],
                        is_turn_energy: false,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        Some(AbilityMechanic::DamageOpponentActiveOnEvolve { amount }) => {
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::ApplyDamage {
                        attacking_ref: (actor, 0),
                        targets: vec![(*amount, (actor + 1) % 2, 0)],
                        is_from_active_attack: false,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        Some(AbilityMechanic::PutCardsFromDiscardToHandOnEvolve {
            card_kind,
            selection,
        }) => offer_put_cards_from_discard_to_hand(actor, state, *card_kind, *selection),
        Some(AbilityMechanic::OpponentShuffleHandAndDrawOnEvolve) => {
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::OpponentShuffleHandAndDrawRemainingPoints,
                    SimpleAction::Noop,
                ],
            ));
        }
        Some(AbilityMechanic::CoinFlipParalyzeOpponentActiveOnEvolve) => {
            offer_on_evolve_ability(actor, state, in_play_idx);
        }
        Some(AbilityMechanic::PoisonAndBurnOpponentActiveOnEvolve) => {
            if state.maybe_get_active((actor + 1) % 2).is_some() {
                offer_on_evolve_ability(actor, state, in_play_idx);
            }
        }
        Some(AbilityMechanic::MoveRandomEnergyFromOpponentActiveToSelfOnEvolve) => {
            let opponent = (actor + 1) % 2;
            if state
                .maybe_get_active(opponent)
                .is_some_and(|active| !active.attached_energy.is_empty())
            {
                offer_on_evolve_ability(actor, state, in_play_idx);
            }
        }
        // §47 — Samurott's shield is always worth offering; Raticate's peek is only worth
        // offering when there is a deck left to look at.
        Some(AbilityMechanic::PreventAllDamageAndEffectsOnEvolve { .. }) => {
            offer_on_evolve_ability(actor, state, in_play_idx);
        }
        Some(AbilityMechanic::LookAtTopCardsPutTrainerTypeToHandOnEvolve { .. }) => {
            if !state.decks[actor].cards.is_empty() {
                offer_on_evolve_ability(actor, state, in_play_idx);
            }
        }
        // Frogadier's Sudden Duplication: offered while the deck is not empty and a Bench slot is
        // free. What is left in the deck is hidden, so it doesn't block the offer, and a named
        // search may find nothing (rules/04 §6); a full Bench visibly does block it. A search that
        // finds no Frogadier still shuffles. Upstream offers it only while a Frogadier is in the deck.
        Some(AbilityMechanic::PutRandomNamedFromDeckOnBenchOnEvolve { .. }) => {
            let has_bench_space = state.in_play_pokemon[actor]
                .iter()
                .skip(1)
                .any(|slot| slot.is_none());
            if !state.decks[actor].cards.is_empty() && has_bench_space {
                offer_on_evolve_ability(actor, state, in_play_idx);
            }
        }
        Some(AbilityMechanic::DiscardRandomEnergyFromOpponentActiveOnEvolve) => {
            let opponent = (actor + 1) % 2;
            let has_energy = state
                .maybe_get_active(opponent)
                .is_some_and(|active| !active.attached_energy.is_empty());
            if has_energy {
                state.move_generation_stack.push((
                    actor,
                    vec![
                        SimpleAction::DiscardRandomOpponentActiveEnergy,
                        SimpleAction::Noop,
                    ],
                ));
            }
        }
        _ => {}
    }
}

/// "You may put <selection> `card_kind` card(s) from your discard pile into your hand" — Delcatty's
/// Search for Friends and Galarian Perrserker's Dig Up.
///
/// Both are a "may", so the offer always carries a `Noop`; the difference is who picks:
/// `PlayerChoosesOne` turns every distinct eligible card into its own option (duplicate copies of
/// the same card are the same decision, so they collapse), while `RandomCards` offers a single
/// action whose forecast branches over the possible draws. Nothing is pushed when the pile holds no
/// eligible card, so the evolve resolves without stopping to ask an empty question.
fn offer_put_cards_from_discard_to_hand(
    actor: usize,
    state: &mut State,
    card_kind: DiscardSearchKind,
    selection: DiscardSelection,
) {
    let mut seen = std::collections::HashSet::new();
    let eligible = || {
        state.discard_piles[actor]
            .iter()
            .filter(|card| card_kind.matches(card))
    };
    let mut choices: Vec<SimpleAction> = match selection {
        DiscardSelection::PlayerChoosesOne => eligible()
            .filter(|card| seen.insert((*card).clone()))
            .map(|card| SimpleAction::PutCardFromDiscardToHand { card: card.clone() })
            .collect(),
        DiscardSelection::RandomCards(amount) => eligible()
            .next()
            .map(|_| SimpleAction::PutRandomCardsFromDiscardToHand { card_kind, amount })
            .into_iter()
            .collect(),
    };
    if choices.is_empty() {
        return;
    }
    debug!(
        "On-evolve discard search: offering {} option(s)",
        choices.len()
    );
    choices.push(SimpleAction::Noop);
    state.move_generation_stack.push((actor, choices));
}

/// Offers an optional on-evolve ability as a `UseAbility` / `Noop` choice. The ability's own
/// logic (including any coin flip) then runs through the regular `forecast_ability` pathway.
fn offer_on_evolve_ability(actor: usize, state: &mut State, in_play_idx: usize) {
    state.move_generation_stack.push((
        actor,
        vec![SimpleAction::UseAbility { in_play_idx }, SimpleAction::Noop],
    ));
}

/// Called when a basic Pokémon is placed from hand onto the bench (index > 0).
pub(crate) fn on_bench_from_hand(actor: usize, state: &mut State, card: &Card, bench_idx: usize) {
    // Upstream #385: these Abilities read "Once during your turn, when you put this Pokémon from your
    // hand onto your Bench". Setup comes before any turn, and the player who is not on turn (Team
    // Rocket's Boss benching an opponent's Pokémon) never gets them.
    if state.turn_count == 0 || actor != state.current_player {
        return;
    }
    match get_entering_play_ability_mechanic(state, card) {
        Some(AbilityMechanic::LegendaryDrive) => {
            if state.maybe_get_active(actor).is_none() {
                return;
            }
            debug!("Legendary Drive: offering switch to active");
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::UseAbility {
                        in_play_idx: bench_idx,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        Some(AbilityMechanic::AncientRoar) => {
            let opponent = (actor + 1) % 2;
            if state.enumerate_bench_pokemon(opponent).next().is_none() {
                return;
            }
            debug!("Ancient Roar: offering force-switch of opponent's active");
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::UseAbility {
                        in_play_idx: bench_idx,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        // §47 — Poltchageist (B4 017): offer the heal only when there is a matching Active with
        // damage on it, so the bot is never asked to price a no-op.
        Some(AbilityMechanic::HealActiveTypedOnBenchFromHand { energy_type, .. }) => {
            let energy_type = *energy_type;
            let worth_offering = state
                .maybe_get_active(actor)
                .is_some_and(|active| active.is_damaged() && state.pokemon_is_type(active, energy_type));
            if !worth_offering || state.is_healing_blocked() {
                return;
            }
            debug!("Poltchageist-style bench heal: offering");
            state.move_generation_stack.push((
                actor,
                vec![
                    SimpleAction::UseAbility {
                        in_play_idx: bench_idx,
                    },
                    SimpleAction::Noop,
                ],
            ));
        }
        _ => {}
    }
}

/// Called when a basic Pokémon is played to the bench from hand
pub(crate) fn on_end_turn(player_ending_turn: usize, state: &mut State) {
    // Check if active Pokémon has an end-of-turn ability
    let active = state.get_active(player_ending_turn);
    if let Some(mechanic) = get_in_play_ability_mechanic(state, active) {
        // Legendary Pulse draws at once, before Hiking Trail tops the hand up below (rules/09, confirmed in-game
        // 2026-09-25: Suicune ex's player ends on 3 cards). It used to be queued, which resolved it under the next
        // player's turn draw, after Hiking Trail.
        if matches!(
            mechanic,
            AbilityMechanic::EndTurnDrawCardIfActive { amount: 1 }
        ) {
            debug!("Legendary Pulse: Drawing a card");
            state.maybe_draw_card(player_ending_turn);
        }
        if let AbilityMechanic::EndTurnHealSelfIfActive { amount } = mechanic {
            debug!("Full-Mouth Manner: Healing 20 damage from active");
            state.heal_pokemon(player_ending_turn, 0, *amount);
        }
    }

    // Leftovers (A3b 067): at the end of your turn, heal 10 from the holder if it is Active.
    // Checked outside the ability block above, since a Pokémon can have both an end-of-turn
    // ability and this tool.
    if has_tool(
        state.get_active(player_ending_turn),
        CardId::A3b067Leftovers,
    ) {
        debug!("Leftovers: healing 10 damage from active");
        let amount = 10 * tool_count(state.get_active(player_ending_turn), CardId::A3b067Leftovers);
        state.heal_pokemon(player_ending_turn, 0, amount);
    }

    // End-of-turn effects belonging to the player whose turn is ending resolve first. In
    // particular, their Bad Dreams must resolve before the opponent's Lum Berry can cure Sleep.
    apply_bad_dreams_damage_for_owner(player_ending_turn, state);
    apply_end_of_turn_berries_for_owner(player_ending_turn, state);

    // Process delayed damage effects on active Pokemon
    // Delayed damage triggers at the end of the opponent's turn (when their turn ends, the effect expires)
    let total_delayed_damage: u32 = state
        .get_active(player_ending_turn)
        .get_effects()
        .iter()
        .filter_map(|(effect, _)| {
            if let CardEffect::DelayedDamage { amount } = effect {
                Some(*amount)
            } else {
                None
            }
        })
        .sum();

    if total_delayed_damage > 0 {
        debug!(
            "Delayed damage: Applying {} damage to active Pokemon",
            total_delayed_damage
        );
        // The opponent is the source of the delayed damage (they used the attack that caused it)
        let opponent = (player_ending_turn + 1) % 2;
        crate::actions::handle_damage(
            state,
            (opponent, 0), // Opponent's active Pokemon as the source
            &[(total_delayed_damage, player_ending_turn, 0)], // Target is current player's active
            false,         // Not from an active attack (it's a delayed effect)
            None,          // No attack name
        );
    }

    // Process delayed spot damage effects from turn effects (e.g. Meowscarada ex's Flower Trick).
    // These target a board position, so they hit whichever Pokémon occupies the spot at trigger time.
    let triggered_spot_damages: Vec<(usize, usize, usize, u32, bool)> = state
        .get_current_turn_effects()
        .into_iter()
        .filter_map(|effect| match effect {
            TurnEffect::DelayedSpotDamage {
                source_player,
                target_player,
                target_in_play_idx,
                amount,
                knock_out,
            } if target_player == player_ending_turn => Some((
                source_player,
                target_player,
                target_in_play_idx,
                amount,
                knock_out,
            )),
            _ => None,
        })
        .collect();

    for (source_player, target_player, target_in_play_idx, amount, knock_out) in
        triggered_spot_damages
    {
        // The effect targets a SPOT, so a Pokémon that moved out of it is not hit and an empty
        // spot resolves to nothing.
        let Some(occupant) = state.in_play_pokemon[target_player][target_in_play_idx].as_mut()
        else {
            continue;
        };

        // Armaldo's Abyssal Drop Knocks the occupant Out rather than dealing a printed number. That is
        // no damage, so what prevents damage on the Bench (Protective Poncho) doesn't stop it.
        if knock_out {
            debug!("Delayed spot Knock Out: player {target_player} slot {target_in_play_idx}");
            occupant.set_remaining_hp(0);
            crate::actions::handle_knockouts(state, (source_player, 0), false);
            continue;
        }

        debug!(
            "Delayed spot damage: Applying {} damage to player {} slot {} (ko={})",
            amount, target_player, target_in_play_idx, knock_out
        );
        crate::actions::handle_damage(
            state,
            (source_player, 0),
            &[(amount, target_player, target_in_play_idx)],
            false,
            None,
        );
    }

    // Discard Metal Core Barrier and Giant Bomb from the opponent's Pokémon at the end of this player's turn.
    // ("discard it at the end of your opponent's turn" — the tool owner is the other player)
    let tool_owner = (player_ending_turn + 1) % 2;
    for (tool_id, name) in [
        (CardId::B2148MetalCoreBarrier, "Metal Core Barrier"),
        (CardId::C2084GiantBomb, "Giant Bomb"),
    ] {
        let holder_indices: Vec<usize> = state.in_play_pokemon[tool_owner]
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.as_ref().is_some_and(|p| has_tool(p, tool_id)))
            .map(|(i, _)| i)
            .collect();
        for idx in holder_indices {
            debug!("{name}: Discarding at end of opponent's turn");
            while state.discard_one_matching_tool(tool_owner, idx, tool_id) {}
        }
    }

    // Check for Zeraora's Thunderclap Flash ability (on first turn only)
    // Turn 1 is player 0's first turn, turn 2 is player 1's first turn
    if state.turn_count == 1 || state.turn_count == 2 {
        // Collect indices first to avoid borrow checker issues
        let zeraora_indices: Vec<usize> = state
            .enumerate_in_play_pokemon(player_ending_turn)
            .filter_map(|(in_play_idx, pokemon)| {
                if matches!(
                    get_in_play_ability_mechanic(state, pokemon),
                    Some(AbilityMechanic::EndFirstTurnAttachEnergyToSelf {
                        energy_type: EnergyType::Lightning
                    })
                ) {
                    return Some(in_play_idx);
                }
                None
            })
            .collect();

        // Now attach energy to all Zeraora pokemon
        for in_play_idx in zeraora_indices {
            // At the end of your first turn, take a Lightning Energy from your Energy Zone and attach it to this Pokémon.
            debug!("Zeraora's Thunderclap Flash: Attaching 1 Lightning Energy");
            state.attach_energy_from_zone(
                player_ending_turn,
                in_play_idx,
                EnergyType::Lightning,
                1,
                false,
            );
        }
    }

    // Hiking Trail: At the end of each player's turn, draw cards until they have 3 in hand.
    if is_hiking_trail_active(state) {
        let hand_size = state.hands[player_ending_turn].len();
        if hand_size < 3 {
            let amount = 3 - hand_size;
            debug!(
                "Hiking Trail: Player {} drawing {} card(s) to reach 3 in hand",
                player_ending_turn, amount
            );
            for _ in 0..amount {
                state.maybe_draw_card(player_ending_turn);
            }
        }
    }

    apply_soothing_shore_healing(player_ending_turn, state);

    apply_deceptive_needle_damage(player_ending_turn, state);

    let other_player = (player_ending_turn + 1) % 2;
    apply_end_of_turn_berries_for_owner(other_player, state);
    apply_bad_dreams_damage_for_owner(other_player, state);
    apply_delayed_knock_out(player_ending_turn, state);
}

/// Jirachi's Doom Desire: Knock Out the marked Active Pokémon of the player whose turn is ending. It is
/// the other player's effect, so it comes after the ending player's own (rules/03 section 5), and not
/// at all if those ended the game. It is no damage, so nothing cuts or prevents it, and the Pokémon
/// that used it need not be in play any more.
fn apply_delayed_knock_out(player_ending_turn: usize, state: &mut State) {
    if state.is_game_over() {
        return;
    }
    let Some(active) = state.in_play_pokemon[player_ending_turn][0].as_mut() else {
        return;
    };
    let marked = active
        .get_effects()
        .iter()
        .any(|(effect, _)| matches!(effect, CardEffect::DelayedKnockOut));
    if !marked || active.is_knocked_out() {
        return;
    }
    debug!("Doom Desire: Knocking Out {}", active.get_name());
    active.set_remaining_hp(0);
    let source = (player_ending_turn + 1) % 2;
    crate::actions::handle_knockouts(state, (source, 0), false);
}

/// Deceptive Needle: At the end of your turn, if the [D] Pokémon this card is attached to is in
/// the Active Spot, do 10 damage to your opponent's Active Pokémon.
fn apply_deceptive_needle_damage(player_ending_turn: usize, state: &mut State) {
    let Some(active) = state.maybe_get_active(player_ending_turn) else {
        return;
    };
    if active.is_knocked_out()
        || !has_tool(active, CardId::B4148DeceptiveNeedle)
        || !state.pokemon_is_type(active, EnergyType::Darkness)
    {
        return;
    }
    let opponent = (player_ending_turn + 1) % 2;
    if state.in_play_pokemon[opponent][0].is_none() {
        return;
    }
    let damage = 10 * tool_count(active, CardId::B4148DeceptiveNeedle);
    debug!("Deceptive Needle: Doing {damage} damage to opponent's Active Pokémon");
    crate::actions::handle_damage(
        state,
        (player_ending_turn, 0),
        &[(damage, opponent, 0)],
        false,
        None,
    );
}

/// Soothing Shore: At the end of each player's turn, that player heals 20 damage from each of
/// their Pokémon that has any [W] Energy attached.
fn apply_soothing_shore_healing(player_ending_turn: usize, state: &mut State) {
    if !is_soothing_shore_active(state) {
        return;
    }
    debug!("Soothing Shore: Healing 20 from each [W]-Energy Pokémon");
    state.heal_each_pokemon(player_ending_turn, 20, |pokemon| {
        !pokemon.is_knocked_out()
            && pokemon.attached_energy.contains(&EnergyType::Water)
    });
}

/// Apply Bad Dreams damage from one player's Darkrai, preserving end-of-turn owner order.
fn apply_bad_dreams_damage_for_owner(darkrai_owner: usize, state: &mut State) {
    let mut sources: Vec<(usize, usize, u32)> = vec![];
    for (idx, pokemon) in state.enumerate_in_play_pokemon(darkrai_owner) {
        if pokemon.is_knocked_out() {
            continue;
        }
        if let Some(AbilityMechanic::BadDreamsEndOfTurn { amount }) =
            get_in_play_ability_mechanic(state, pokemon)
        {
            sources.push((darkrai_owner, idx, *amount));
        }
    }

    for (darkrai_owner, darkrai_idx, amount) in sources {
        if state.in_play_pokemon[darkrai_owner][darkrai_idx].is_none() {
            continue;
        }
        let opponent = (darkrai_owner + 1) % 2;
        let Some(opponent_active) = state.in_play_pokemon[opponent][0].as_ref() else {
            continue;
        };
        if !opponent_active.is_asleep() {
            continue;
        }
        debug!(
            "Bad Dreams: Player {}'s Darkrai deals {} damage to opponent's Asleep active",
            darkrai_owner, amount
        );
        crate::actions::handle_damage(
            state,
            (darkrai_owner, darkrai_idx),
            &[(amount, opponent, 0)],
            false,
            None,
        );
    }
}

pub(crate) fn can_play_support(state: &State) -> bool {
    let has_modifiers = state
        .current_turn_effects()
        .iter()
        .any(|x| matches!(x, TurnEffect::NoSupportCards));

    // Check if opponent has Gengar ex with Shadowy Spellbind in active spot
    let opponent = (state.current_player + 1) % 2;
    let blocked_by_gengar =
        state.in_play_pokemon[opponent][0]
            .as_ref()
            .is_some_and(|opponent_active| {
                matches!(
                    get_in_play_ability_mechanic(state, opponent_active),
                    Some(AbilityMechanic::NoOpponentSupportInActive)
                )
            });

    !state.has_played_support && !has_modifiers && !blocked_by_gengar
}

pub(crate) fn can_play_item(state: &State) -> bool {
    let has_modifiers = state
        .current_turn_effects()
        .iter()
        .any(|x| matches!(x, TurnEffect::NoItemCards));

    !has_modifiers
}

fn get_heavy_helmet_reduction(
    state: &State,
    attacking_player: usize,
    (target_player, target_idx): (usize, usize),
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }
    let defending_pokemon = &state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Defending Pokemon should be there when checking Heavy Helmet");
    heavy_helmet_reduction(state, target_player, defending_pokemon, target_idx == 0)
}

/// Heavy Helmet on `defending_pokemon` (`owner`'s; `is_active` when it is in the Active Spot): -20 per Helmet
/// when its current Retreat Cost, where it sits, is 3 or more. The current cost, not the printed one (rules/09,
/// confirmed in-game 2026-09-25: under Peculiar Plaza a printed 3 is 1 and the Helmet cuts nothing).
fn heavy_helmet_reduction(state: &State, owner: usize, defending_pokemon: &PlayedCard, is_active: bool) -> u32 {
    if has_tool(defending_pokemon, CardId::B1219HeavyHelmet)
        && get_board_retreat_cost_at(state, owner, defending_pokemon, is_active).len() >= 3
    {
        debug!("Heavy Helmet: Reducing damage by 20");
        return 20 * tool_count(defending_pokemon, CardId::B1219HeavyHelmet);
    }
    0
}

fn get_metal_core_barrier_reduction(
    state: &State,
    attacking_player: usize,
    (target_player, target_idx): (usize, usize),
    is_from_active_attack: bool,
) -> u32 {
    // "...takes -50 damage from attacks from your opponent's Pokémon": nothing comes off the damage
    // its own side's attack does to it (for example Shaking Stomp, Earthquake or Hailstorm on the
    // Bench, or the own Pokémon picked for Raging Thunder, Flash Impact or Shadow Hit).
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }

    let defending_pokemon = &state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Defending Pokemon should be there when checking Metal Core Barrier");
    metal_core_barrier_reduction(state, defending_pokemon)
}

/// Metal Core Barrier on `defending_pokemon`: "The [M] Pokémon this card is attached to takes -50 damage..."
fn metal_core_barrier_reduction(state: &State, defending_pokemon: &PlayedCard) -> u32 {
    if has_tool(defending_pokemon, CardId::B2148MetalCoreBarrier)
        && state.pokemon_is_type(defending_pokemon, EnergyType::Metal)
    {
        debug!("Metal Core Barrier: Reducing damage by 50");
        return 50 * tool_count(defending_pokemon, CardId::B2148MetalCoreBarrier);
    }
    0
}

fn get_steel_apron_reduction(
    state: &State,
    attacking_player: usize,
    (target_player, target_idx): (usize, usize),
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }

    let defending_pokemon = &state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Defending Pokemon should be there when checking Steel Apron");
    steel_apron_reduction(state, defending_pokemon)
}

/// Steel Apron on `defending_pokemon`: "The [M] Pokémon this card is attached to takes -10 damage..."
fn steel_apron_reduction(state: &State, defending_pokemon: &PlayedCard) -> u32 {
    if has_tool(defending_pokemon, CardId::A4153SteelApron)
        && state.pokemon_is_type(defending_pokemon, EnergyType::Metal)
    {
        debug!("Steel Apron: Reducing damage by 10");
        return 10 * tool_count(defending_pokemon, CardId::A4153SteelApron);
    }
    0
}

fn get_eviolite_reduction(
    state: &State,
    attacking_player: usize,
    (target_player, target_idx): (usize, usize),
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }

    let defending_pokemon = &state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Defending Pokemon should be there when checking Eviolite");
    eviolite_reduction(defending_pokemon)
}

/// Eviolite (C1 123) on `defending_pokemon`: "The Basic Pokémon this card is attached to takes -20 damage from attacks
/// from your opponent's Pokémon." -20 per Eviolite, the per-Tool convention of Heavy Helmet. Basic is `get_stage`'s, so a
/// Fossil played as a Basic ("Play this card as if it were a 40-HP Basic [C] Pokémon") counts too (coordinator-088: the
/// card text, no rule row); upstream's `card.is_basic()` is false for a Fossil.
fn eviolite_reduction(defending_pokemon: &PlayedCard) -> u32 {
    if has_tool(defending_pokemon, CardId::C1123Eviolite) && get_stage(defending_pokemon) == BASIC_STAGE {
        debug!("Eviolite: Reducing damage by 20");
        return 20 * tool_count(defending_pokemon, CardId::C1123Eviolite);
    }
    0
}

fn get_intimidating_fang_reduction(
    state: &State,
    attacking_ref: (usize, usize),
    target_ref: (u32, usize, usize),
    is_from_active_attack: bool,
) -> u32 {
    let (attacking_player, attacking_idx) = attacking_ref;
    let (_, target_player, _) = target_ref;
    if attacking_player == target_player || attacking_idx != 0 || !is_from_active_attack {
        return 0;
    }

    // Local precondition: callers only ask for this reduction while the opposing Active target
    // is occupied. A compulsory Promote is inserted at the bottom of any pending effect frames,
    // so stack order alone does not guarantee that an empty Active has already been refilled.
    let defenders_active = state.in_play_pokemon[target_player][0]
        .as_ref()
        .expect("Defending Pokemon should be there when checking Intimidating Fang");
    // Reads the unified effect list: Intimidating Fang (a passive ability) presents as a
    // `ReduceOpponentActiveDamage` effect on the Active defender.
    defenders_active
        .get_effective_card_effects(state)
        .iter()
        .filter_map(|effect| match effect {
            CardEffect::ReduceOpponentActiveDamage { amount } => Some(*amount),
            _ => None,
        })
        .sum()
}

fn get_ability_damage_reduction(
    state: &State,
    receiving_pokemon: &crate::models::PlayedCard,
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack {
        return 0;
    }
    // Reads the unified effect list, so Cloyster's Shell Armor (a passive ability) is handled the
    // same way as any stored effect.
    receiving_pokemon
        .get_effective_card_effects(state)
        .iter()
        .filter_map(|effect| match effect {
            CardEffect::ReduceDamageFromAttacks { amount } => Some(*amount),
            _ => None,
        })
        .sum()
}

/// True if `player` has a Pokémon in play whose name is one of `names`. Used by the abilities
/// worded "if you have <Pokémon> in play" (Power Link, Speed Link, Fantastical Floating).
pub(crate) fn has_named_pokemon_in_play(state: &State, player: usize, names: &[&str]) -> bool {
    state
        .enumerate_in_play_pokemon(player)
        .any(|(_, pokemon)| names.contains(&pokemon.card.name_str()))
}

/// Whether `player` has Arceus or Arceus ex anywhere in play. Shared by the Arceus-conditional
/// ability mechanics: `IncreaseDamageIfArceusInPlay` (offense), `ReduceDamageIfArceusInPlay`
/// (Resilience Link, defense) and `NoRetreatCost` with `NamedPokemonInPlay(ARCEUS_NAMES)`.
fn has_arceus_in_play(state: &State, player: usize) -> bool {
    has_named_pokemon_in_play(state, player, ARCEUS_NAMES)
}

/// Unown's GUARD works only while its controller has *another* Unown in play whose printed Ability
/// is something other than GUARD (CHECK on A2a 034 / A2a 078, POWER on A4 085). Two GUARD Unown
/// never enable each other.
fn has_non_guard_unown_in_play(state: &State, player: usize) -> bool {
    state.enumerate_in_play_pokemon(player).any(|(_, pokemon)| {
        pokemon.card.name_str() == "Unown"
            && has_any_in_play_ability(state, pokemon)
            && pokemon
                .card
                .ability_ref()
                .is_some_and(|ability| ability.title != "GUARD")
    })
}

/// GUARD (Unown A4 084): "All of your Pokémon take -10 damage from attacks from your opponent's
/// Pokémon", gated on `has_non_guard_unown_in_play`. Board-wide rather than self-scoped, so it is
/// summed over every GUARD Unown the defending player controls instead of being read off the
/// target's own ability.
fn get_unown_guard_reduction(state: &State, target_player: usize) -> u32 {
    if !has_non_guard_unown_in_play(state, target_player) {
        return 0;
    }
    state
        .enumerate_in_play_pokemon(target_player)
        .filter_map(
            |(_, pokemon)| match get_in_play_ability_mechanic(state, pokemon) {
                Some(AbilityMechanic::UnownGuard { amount }) => Some(*amount),
                _ => None,
            },
        )
        .sum()
}

/// Metal Scrum (Melmetal C1 097 / C1 150): "As long as this Pokémon is in play, all of your [M]
/// Pokémon take -20 damage from attacks from your opponent's Pokémon. This effect doesn't stack."
/// Board-wide like GUARD, read off every holder the defending player controls (Active or Benched,
/// the receiver itself included), but it doesn't stack: the largest cut among the holders that
/// cover the receiver's type applies once, so two Melmetal still cut 20.
fn get_metal_scrum_reduction(state: &State, target_player: usize, receiving_pokemon: &PlayedCard) -> u32 {
    state
        .enumerate_in_play_pokemon(target_player)
        .filter_map(
            |(_, pokemon)| match get_in_play_ability_mechanic(state, pokemon) {
                Some(AbilityMechanic::ReduceDamageToYourTypeWhileInPlay {
                    amount,
                    energy_type,
                }) if state.pokemon_is_type(receiving_pokemon, *energy_type) => Some(*amount),
                _ => None,
            },
        )
        .max()
        .unwrap_or(0)
}

/// Damage reduction printed on the receiving Pokémon itself but conditioned on the attacker or on
/// the board, so it cannot be modelled as a context-free `CardEffect` the way
/// `ReduceDamageFromAttacks` is (see `card_effect_from_ability_mechanic`).
fn get_conditional_self_damage_reduction(
    state: &State,
    attacking_pokemon: &PlayedCard,
    target_player: usize,
    receiving_pokemon: &PlayedCard,
    from_opponent: bool,
) -> u32 {
    match get_in_play_ability_mechanic(state, receiving_pokemon) {
        // Thick Fat / Defensive Whirlwind: gated on the attacker's Energy type.
        Some(AbilityMechanic::ReduceDamageFromTypedAttackers {
            energy_types,
            amount,
        }) if state
            .pokemon_energy_types(attacking_pokemon)
            .iter()
            .any(|attacker_type| energy_types.contains(attacker_type)) =>
        {
            *amount
        }
        // Resilience Link: gated on the receiver's own controller having an Arceus in play.
        Some(AbilityMechanic::ReduceDamageIfArceusInPlay { amount })
            if has_arceus_in_play(state, target_player) =>
        {
            *amount
        }
        // Ice Face: only while undamaged, and only against the opponent's Pokémon.
        Some(AbilityMechanic::ReduceDamageAtFullHp { amount })
            if from_opponent
                && receiving_pokemon.get_remaining_hp()
                    == receiving_pokemon.get_effective_total_hp() =>
        {
            *amount
        }
        _ => 0,
    }
}

/// True if `player` has at least two Pokémon named `pokemon_name` in play — i.e. any one of them
/// has "another <name> in play" (Falinks' Coordinated Unit).
pub(crate) fn has_another_pokemon_named_in_play(state: &State, player: usize, pokemon_name: &str) -> bool {
    state
        .enumerate_in_play_pokemon(player)
        .filter(|(_, pokemon)| pokemon.card.name_str() == pokemon_name)
        .count()
        >= 2
}

/// Falinks' Coordinated Unit, defensive half: "this Pokémon takes -20 damage from attacks from
/// your opponent's Pokémon". Self-scoped but board-conditional, so unlike the reductions in
/// `get_ability_damage_reduction` it cannot be expressed as a context-free `CardEffect`. It
/// protects Falinks in the Active Spot and on the Bench alike, and only against the opponent.
fn get_coordinated_unit_reduction(
    state: &State,
    attacking_player: usize,
    target_player: usize,
    receiving_pokemon: &PlayedCard,
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }
    match get_in_play_ability_mechanic(state, receiving_pokemon) {
        Some(AbilityMechanic::CoordinatedUnit {
            pokemon_name,
            damage_reduction,
            ..
        }) if has_another_pokemon_named_in_play(state, target_player, pokemon_name) => {
            debug!("Coordinated Unit: Reducing damage by {damage_reduction}");
            *damage_reduction
        }
        _ => 0,
    }
}

/// All conditional ability-driven damage reduction protecting the target: the reductions printed on
/// the target itself plus board-wide ones (Unown's GUARD, Melmetal's Metal Scrum). Returned as a
/// flat amount that the caller folds into the other pre-Weakness reductions, matching how every
/// existing damage-reduction ability is ordered relative to the Weakness bonus.
fn get_conditional_ability_damage_reduction(
    state: &State,
    attacking_player: usize,
    attacking_pokemon: &PlayedCard,
    target_player: usize,
    receiving_pokemon: &PlayedCard,
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack {
        return 0;
    }
    let from_opponent = attacking_player != target_player;
    let self_reduction = get_conditional_self_damage_reduction(
        state,
        attacking_pokemon,
        target_player,
        receiving_pokemon,
        from_opponent,
    );
    // GUARD is board-wide ("All of your Pokémon"), and only against the opponent's Pokémon.
    let guard_reduction = if from_opponent {
        get_unown_guard_reduction(state, target_player)
    } else {
        0
    };
    // Metal Scrum is board-wide too ("all of your [M] Pokémon"), and only against the opponent's
    // Pokémon. It doesn't stack with itself, but it does with GUARD and the receiver's own cuts.
    let metal_scrum_reduction = if from_opponent {
        get_metal_scrum_reduction(state, target_player, receiving_pokemon)
    } else {
        0
    };

    let total = self_reduction + guard_reduction + metal_scrum_reduction;
    if total > 0 {
        debug!("Conditional ability damage reduction: -{total}");
    }
    total
}

fn get_ability_damage_increase(
    state: &State,
    attacking_player: usize,
    attacking_pokemon: &crate::models::PlayedCard,
    is_active_to_active: bool,
) -> u32 {
    if !is_active_to_active {
        return 0;
    }

    if let Some(AbilityMechanic::IncreaseDamageWhenRemainingHpAtMost {
        amount,
        hp_threshold,
    }) = get_in_play_ability_mechanic(state, attacking_pokemon)
    {
        if attacking_pokemon.get_remaining_hp() <= *hp_threshold {
            debug!(
                "IncreaseDamageWhenRemainingHpAtMost: Increasing damage by {}",
                amount
            );
            return *amount;
        }
    }

    if let Some(AbilityMechanic::IncreaseDamageIfArceusInPlay { amount }) =
        get_in_play_ability_mechanic(state, attacking_pokemon)
    {
        if has_arceus_in_play(state, attacking_player) {
            debug!(
                "IncreaseDamageIfArceusInPlay: Increasing damage by {}",
                amount
            );
            return *amount;
        }
    }

    // Coordinated Unit (Falinks), offensive half: "this Pokémon's attacks do +20 damage to your
    // opponent's Active Pokémon" while you have another Falinks in play.
    if let Some(AbilityMechanic::CoordinatedUnit {
        pokemon_name,
        damage_bonus,
        ..
    }) = get_in_play_ability_mechanic(state, attacking_pokemon)
    {
        if has_another_pokemon_named_in_play(state, attacking_player, pokemon_name) {
            debug!("Coordinated Unit: Increasing damage by {damage_bonus}");
            return *damage_bonus;
        }
    }

    0
}

fn get_increased_turn_effect_modifiers(
    state: &State,
    is_active_to_active: bool,
    attack_on_opponent: bool,
    target_is_ex: bool,
    attacker_is_eevee_evolution: bool,
    attacking_pokemon: &crate::models::PlayedCard,
    attacking_player: usize,
) -> u32 {
    let attacker_energy_types = state.pokemon_energy_types(attacking_pokemon);
    state
        .current_turn_effects()
        .iter()
        .map(|effect| match effect {
            TurnEffect::IncreasedDamage { amount } if is_active_to_active => *amount,
            // Inspiring Dance (Oricorio / Meloetta). Player-scoped because it lives across the
            // opponent's turn to reach "your next turn"; `energy_type: None` means every Pokémon.
            TurnEffect::IncreasedDamageForPlayer {
                amount,
                player,
                energy_type,
            } if *player == attacking_player
                && is_active_to_active
                && energy_type.is_none_or(|required| attacker_energy_types.contains(&required)) =>
            {
                *amount
            }
            TurnEffect::IncreasedDamageForType {
                amount,
                energy_type,
            } if is_active_to_active && attacker_energy_types.contains(energy_type) => *amount,
            TurnEffect::IncreasedDamageAgainstEx { amount }
                if is_active_to_active && target_is_ex =>
            {
                *amount
            }
            TurnEffect::IncreasedDamageForEeveeEvolutions { amount }
                if is_active_to_active && attacker_is_eevee_evolution =>
            {
                *amount
            }
            TurnEffect::IncreasedDamageForSpecificPokemon {
                amount,
                pokemon_names,
            } => {
                let attacker_name = attacking_pokemon.get_name();
                let is_backpack = *amount == 20
                    && pokemon_names.len() == 2
                    && pokemon_names.iter().any(|name| name == "Magneton")
                    && pokemon_names.iter().any(|name| name == "Heliolisk");
                // Clemont's Backpack: "attacks used by your Magneton or Heliolisk do +20 damage to your opponent's
                // Pokémon", Benched ones too, but only an attack's damage to the opponent's Pokémon (rules/09, the
                // laptop's Raticate/Manectric card check: Checkup damage to its own Heliolisk took +20).
                if (is_active_to_active || (is_backpack && attack_on_opponent))
                    && pokemon_names
                    .iter()
                    .any(|name| name.as_str() == attacker_name)
                {
                    *amount
                } else {
                    0
                }
            }
            // Lorelei: "+30 damage to your opponent's Pokémon" -- Benched ones too, but only an
            // attack's damage to the opponent (the same scope as Clemont's Backpack above).
            TurnEffect::IncreasedDamageForSpecificPokemonToAnyOpponentPokemon {
                amount,
                pokemon_names,
            } if (is_active_to_active || attack_on_opponent)
                && pokemon_names
                    .iter()
                    .any(|name| *name == attacking_pokemon.get_name()) =>
            {
                *amount
            }
            TurnEffect::IncreasedDamageForSpecificPokemonAgainstEx {
                amount,
                pokemon_names,
            } if is_active_to_active && target_is_ex => {
                let attacker_name = attacking_pokemon.get_name();
                if pokemon_names
                    .iter()
                    .any(|name| name.as_str() == attacker_name)
                {
                    *amount
                } else {
                    0
                }
            }
            TurnEffect::IncreasedDamageForTypeAgainstEx {
                amount,
                energy_type,
            } if is_active_to_active
                && target_is_ex
                && attacker_energy_types.contains(energy_type) =>
            {
                *amount
            }
            _ => 0,
        })
        .sum::<u32>()
}

fn get_increased_attack_specific_modifiers(
    attacking_pokemon: &crate::models::PlayedCard,
    is_active_to_active: bool,
    attack_name: Option<&str>,
) -> u32 {
    if !is_active_to_active {
        return 0;
    }
    attacking_pokemon
        .get_active_effects()
        .iter()
        .filter_map(|effect| match effect {
            CardEffect::IncreasedDamageForAttack {
                attack_name: effect_attack_name,
                amount,
            } => {
                if let Some(current_attack_name) = attack_name {
                    if current_attack_name == effect_attack_name {
                        Some(*amount)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        })
        .sum::<u32>()
}

fn get_reduced_card_effect_modifiers(
    state: &State,
    is_active_to_active: bool,
    target_player: usize,
    attacker_is_ex: bool,
) -> u32 {
    if !is_active_to_active {
        return 0;
    }
    state
        .get_active(target_player)
        .get_active_effects()
        .iter()
        .map(|effect| match effect {
            CardEffect::ReducedDamage { amount } => *amount,
            // Aegislash's Superb Shield: same reduction, but only against the opponent's ex.
            CardEffect::ReducedDamageFromEx { amount } if attacker_is_ex => *amount,
            _ => 0,
        })
        .sum::<u32>()
}

fn get_increased_vulnerability_modifiers(
    state: &State,
    is_active_to_active: bool,
    target_player: usize,
) -> u32 {
    if !is_active_to_active {
        return 0;
    }
    state
        .get_active(target_player)
        .get_active_effects()
        .iter()
        .filter(|effect| matches!(effect, CardEffect::IncreasedVulnerability { .. }))
        .map(|effect| match effect {
            CardEffect::IncreasedVulnerability { amount } => *amount,
            _ => 0,
        })
        .sum::<u32>()
}

/// The turn effects registered for `turn` that cut the damage `attacking_pokemon`'s attack does to `target_pokemon`.
/// `modify_damage` reads the current turn; kt's clock reads the threat's first attack turn
/// ([`temporary_defender_reduction`]).
fn get_turn_effect_damage_reduction(
    state: &State,
    turn: u8,
    target_player: usize,
    target_pokemon: &crate::models::PlayedCard,
    attacking_player: usize,
    attacking_pokemon: &PlayedCard,
    is_from_active_attack: bool,
) -> u32 {
    if !is_from_active_attack || attacking_player == target_player {
        return 0;
    }
    if state.turn_effects_by_turn().get(&turn).is_none_or(Vec::is_empty) {
        return 0;
    }
    let target_energy_types = state.pokemon_energy_types(target_pokemon);
    let attacker_is_ex = attacking_pokemon.card.is_ex();
    state
        .get_turn_effects(turn)
        .iter()
        .filter_map(|effect| match effect {
            TurnEffect::ReducedDamageForType {
                amount,
                energy_type,
                player,
            } if *player == target_player && target_energy_types.contains(energy_type) => {
                Some(*amount)
            }
            TurnEffect::ReducedDamageForTarget {
                amount,
                player,
                scope,
                only_from_ex,
            } if *player == target_player
                && (!*only_from_ex || attacker_is_ex)
                && damage_reduction_scope_covers(scope, target_pokemon) =>
            {
                Some(*amount)
            }
            _ => None,
        })
        .sum::<u32>()
}

/// Whether a `ReducedDamageForTarget` scope covers `pokemon` (see `DamageReductionScope`).
fn damage_reduction_scope_covers(scope: &DamageReductionScope, pokemon: &PlayedCard) -> bool {
    match scope {
        DamageReductionScope::AllPokemon => true,
        DamageReductionScope::NamedPokemon(names) => names.contains(&pokemon.get_name()),
        DamageReductionScope::UltraBeasts => is_ultra_beast(&pokemon.get_name()),
        DamageReductionScope::BasicPokemon => get_stage(pokemon) == BASIC_STAGE,
    }
}

enum WeaknessApplication {
    None,
    Flat(u32),
    Double,
}

const DAMAGE_UNAFFECTED_BY_WEAKNESS_EFFECT: &str =
    "This attack's damage isn't affected by Weakness.";

/// Ledian's Swift: one clause combining the Weakness bypass with Sawk's opponent-active-effects
/// bypass. Detected as its own exact string because it matches neither single-clause constant.
const DAMAGE_UNAFFECTED_BY_WEAKNESS_OR_OPPONENT_ACTIVE_EFFECTS_EFFECT: &str =
    "This attack's damage isn't affected by Weakness or by any effects on your opponent's Active Pokémon.";

/// Sawk's Brick Break (and any card sharing this clause): the attack's damage ignores every effect
/// on the opponent's Active Pokémon — ability-derived reductions/preventions, stored CardEffects,
/// and damage-reducing Tools alike. See `attack_ignores_opponent_active_effects`.
pub(crate) const DAMAGE_UNAFFECTED_BY_OPPONENT_ACTIVE_EFFECTS_EFFECT: &str =
    "This attack's damage isn't affected by any effects on your opponent's Active Pokémon.";

/// Whether an attack's effect text carries the "isn't affected by any effects on your opponent's
/// Active Pokémon" clause. This is a substring match (not equality) so attacks that combine it with
/// another clause — e.g. Mega Medicham ex's "Chakra Fist" (the [P]-Energy damage bonus plus this
/// clause) — share Sawk's bypass behavior.
pub(crate) fn attack_effect_ignores_opponent_active_effects(effect: Option<&str>) -> bool {
    fn scan(e: &str) -> bool {
        e.contains(DAMAGE_UNAFFECTED_BY_OPPONENT_ACTIVE_EFFECTS_EFFECT)
            || e.contains(DAMAGE_UNAFFECTED_BY_WEAKNESS_OR_OPPONENT_ACTIVE_EFFECTS_EFFECT)
    }
    // The evaluator asks this for every hit it prices, and two substring searches cost far more
    // than one hash, so every mapped text's answer is worked out once.
    static MAPPED_TEXTS: LazyLock<FastMap<&'static str, bool>> = LazyLock::new(|| {
        crate::actions::EFFECT_MECHANIC_MAP.keys().map(|e| (*e, scan(e))).collect()
    });
    effect.is_some_and(|e| MAPPED_TEXTS.get(e).copied().unwrap_or_else(|| scan(e)))
}

#[derive(Clone, Copy, Default)]
pub(crate) struct DamageModifierContext<'a> {
    pub(crate) attack_name: Option<&'a str>,
    pub(crate) attack_effect: Option<&'a str>,
}

#[derive(Clone, Copy, Default)]
struct FiniteDamageReductions {
    heavy_helmet: u32,
    metal_core_barrier: u32,
    steel_apron: u32,
    eviolite: u32,
    ability: u32,
    conditional_ability: u32,
    coordinated_unit: u32,
    card_effect: u32,
    turn_effect: u32,
}

impl FiniteDamageReductions {
    fn total_u64(self) -> u64 {
        [
            self.heavy_helmet,
            self.metal_core_barrier,
            self.steel_apron,
            self.eviolite,
            self.ability,
            self.conditional_ability,
            self.coordinated_unit,
            self.card_effect,
            self.turn_effect,
        ]
        .into_iter()
        .map(u64::from)
        .sum()
    }

    fn total_u32_saturating(self) -> u32 {
        u32::try_from(self.total_u64()).unwrap_or(u32::MAX)
    }
}

fn finite_damage_reductions(
    state: &State,
    attacking_ref: (usize, usize),
    target: (usize, usize),
    is_from_active_attack: bool,
    skip_target_effects: bool,
) -> FiniteDamageReductions {
    if skip_target_effects {
        return FiniteDamageReductions::default();
    }

    let (attacking_player, attacking_idx) = attacking_ref;
    let (target_player, target_idx) = target;
    let attacking_pokemon = state.in_play_pokemon[attacking_player][attacking_idx]
        .as_ref()
        .expect("Attacking Pokemon should be there when calculating damage reduction");
    let receiving_pokemon = state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Receiving Pokemon should be there when calculating damage reduction");
    let is_active_to_active = target_idx == 0 && attacking_idx == 0 && is_from_active_attack;

    FiniteDamageReductions {
        heavy_helmet: get_heavy_helmet_reduction(
            state,
            attacking_player,
            target,
            is_from_active_attack,
        ),
        metal_core_barrier: get_metal_core_barrier_reduction(
            state,
            attacking_player,
            target,
            is_from_active_attack,
        ),
        steel_apron: get_steel_apron_reduction(
            state,
            attacking_player,
            target,
            is_from_active_attack,
        ),
        eviolite: get_eviolite_reduction(
            state,
            attacking_player,
            target,
            is_from_active_attack,
        ),
        ability: get_ability_damage_reduction(state, receiving_pokemon, is_from_active_attack),
        conditional_ability: get_conditional_ability_damage_reduction(
            state,
            attacking_player,
            attacking_pokemon,
            target_player,
            receiving_pokemon,
            is_from_active_attack,
        ),
        coordinated_unit: get_coordinated_unit_reduction(
            state,
            attacking_player,
            target_player,
            receiving_pokemon,
            is_from_active_attack,
        ),
        card_effect: get_reduced_card_effect_modifiers(
            state,
            is_active_to_active,
            target_player,
            attacking_pokemon.card.is_ex(),
        ),
        turn_effect: get_turn_effect_damage_reduction(
            state,
            state.turn_count,
            target_player,
            receiving_pokemon,
            attacking_player,
            attacking_pokemon,
            is_from_active_attack,
        ),
    }
}

/// Conservative raw damage at which every larger active-to-active hit has the same lethal or
/// fully-prevented successor. Positive bonuses and Weakness are deliberately ignored; doing so can
/// only raise the boundary. A finite defender coin reduction is included: on heads it comes off in
/// `modify_damage`'s step 4 with the other reductions (rules/09, repaired Sept 30), so adding it to
/// them keeps the bound. A full-prevention coin branch is already identical at every damage.
pub(crate) fn active_attack_damage_saturation_requirement(
    state: &State,
    acting_player: usize,
    context: DamageModifierContext<'_>,
) -> u64 {
    let opponent = (acting_player + 1) % 2;
    let attacking_ref = (acting_player, 0);
    let target = (opponent, 0);
    let receiving = state.in_play_pokemon[opponent][0]
        .as_ref()
        .expect("Defending Active should exist when calculating damage saturation");
    let skip_target_effects = attack_ignores_opponent_active_effects(context);
    let target_effects = if skip_target_effects {
        Vec::new()
    } else {
        receiving.get_effective_card_effects(state)
    };
    let threshold_requirement = target_effects
        .iter()
        .filter_map(|effect| match effect {
            CardEffect::PreventDamageIfLessOrEqual { threshold } => {
                Some(u64::from(*threshold) + 1)
            }
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let finite_coin_reduction = target_effects
        .iter()
        .find_map(|effect| match effect {
            CardEffect::CoinFlipToReduceIncomingDamage { amount } => Some(*amount),
            CardEffect::CoinFlipToPreventIncomingDamage => Some(u32::MAX),
            _ => None,
        })
        .filter(|amount| *amount != u32::MAX)
        .map(u64::from)
        .unwrap_or(0);
    let remaining_hp = receiving.get_remaining_hp();
    assert!(
        remaining_hp > 0,
        "damage saturation requires a living Defending Active"
    );
    let post_reduction_requirement = u64::from(remaining_hp).max(threshold_requirement);
    let intimidating_fang_reduction = if skip_target_effects {
        0
    } else {
        get_intimidating_fang_reduction(state, attacking_ref, (0, opponent, 0), true)
    };
    finite_damage_reductions(state, attacking_ref, target, true, skip_target_effects)
        .total_u64()
        .checked_add(u64::from(intimidating_fang_reduction))
        .and_then(|value| value.checked_add(finite_coin_reduction))
        .and_then(|value| value.checked_add(post_reduction_requirement))
        .expect("active-attack damage saturation requirement overflowed u64")
}

fn attack_effect_ignores_weakness(context: DamageModifierContext<'_>) -> bool {
    // TODO: If more attack text needs to alter damage-modifier stages, replace this
    // effect-string check with a typed attack metadata/damage-modifier capability.
    matches!(
        context.attack_effect,
        Some(DAMAGE_UNAFFECTED_BY_WEAKNESS_EFFECT)
            | Some(DAMAGE_UNAFFECTED_BY_WEAKNESS_OR_OPPONENT_ACTIVE_EFFECTS_EFFECT)
    )
}

fn attack_ignores_opponent_active_effects(context: DamageModifierContext<'_>) -> bool {
    attack_effect_ignores_opponent_active_effects(context.attack_effect)
}

fn get_weakness_application(
    state: &State,
    is_active_to_active: bool,
    target_player: usize,
    attacking_pokemon: &crate::models::PlayedCard,
    context: DamageModifierContext<'_>,
) -> WeaknessApplication {
    if !is_active_to_active || attack_effect_ignores_weakness(context) {
        return WeaknessApplication::None;
    }
    weakness_application_against(state, state.get_active(target_player), attacking_pokemon)
}

/// Weakness of `receiving` to `attacking_pokemon`, both taken as Active: none under a `NoWeakness` effect,
/// else as [`printed_weakness_application`].
fn weakness_application_against(
    state: &State,
    receiving: &PlayedCard,
    attacking_pokemon: &crate::models::PlayedCard,
) -> WeaknessApplication {
    if receiving
        .get_active_effects()
        .iter()
        .any(|effect| matches!(effect, CardEffect::NoWeakness))
    {
        debug!("NoWeakness: Ignoring weakness damage");
        return WeaknessApplication::None;
    }
    printed_weakness_application(state, receiving, attacking_pokemon)
}

/// The printed Weakness rule: +20 when `receiving`'s Weakness is one of the attacker's types, or x2 of the total
/// under Bounded Field for an attacker that isn't a Mega ex.
// TODO(dual-type): a printed card keeps ONE Weakness (`PokemonCard::weakness`), a printed
// dual-type card included; the attacker side is already any-of over its types (below). Two
// printed Weaknesses on one card (if the Dual Fusion rules ever print one) are not supported.
fn printed_weakness_application(
    state: &State,
    receiving: &PlayedCard,
    attacking_pokemon: &crate::models::PlayedCard,
) -> WeaknessApplication {
    if let Card::Pokemon(pokemon_card) = &receiving.card {
        // Through the type chokepoint: Urshifu's Double Type makes the attacker count as two
        // types, and Weakness triggers if the defender is weak to either of them.
        let attacker_types = state.pokemon_energy_types(attacking_pokemon);
        if pokemon_card
            .weakness
            .is_some_and(|weakness| attacker_types.contains(&weakness))
        {
            debug!("Weakness! {pokemon_card:?} is weak to one of {attacker_types:?}");
            // Bounded Field: ×2 all damage (including other modifiers) for non-Mega-ex attackers
            if is_bounded_field_active(state)
                && !(attacking_pokemon.card.is_mega() && attacking_pokemon.card.is_ex())
            {
                debug!("Bounded Field: Applying weakness as ×2 of total damage");
                return WeaknessApplication::Double;
            }
            return WeaknessApplication::Flat(20);
        }
    }
    WeaknessApplication::None
}

/// The hit back an attack left (`CardEffect::Counterattack`: Cursed Jewel, Spike Armor, Bristling Spikes, Needle Lariat,
/// Shell Trap) is that attack's damage in every situation (Dustin, Oct 20: "The attack back is treated as an attack in every
/// situation (weakness, attack blocking, bounded field) not like an ability"; `rules/02` section 4). `amount` is the
/// attack's part of the return damage of `holder_ref`; `receiver_ref` is the Attacking Pokémon it hits; `weakness_on` is
/// P2's switch. The stages, in `modify_damage`'s order, read on what lasts on the board (as `persistent_defender_damage`):
/// - prevention: Safeguard (`PreventAllDamageFromEx`) against a holder that is a Pokémon ex; on the Bench (after a
///   self-switch attack) Protective Poncho, Shell Shield (`PreventDamageWhileBenched`) and Sunken Temple;
/// - before Weakness: Intimidating Fang (`ReduceOpponentActiveDamage`) of the receiving side's Active, the holder being the
///   opponent's Active; a hit back it takes to 0 does nothing, Weakness included (rules/05 #11);
/// - Weakness, only while the receiver is Active: the printed rule, +20 when its Weakness is one of the holder's types
///   (Double Type counts), or Bounded Field's x2 unless the holder is a Mega Evolution Pokémon ex
///   (`printed_weakness_application`; rules/02 section 2, P2). A stated choice: the receiver's `NoWeakness` isn't read
///   (only Metal Defender and Adamantine Rolling give it, to their own user, for the opponent's next turn);
/// - after Weakness, the receiver's lasting cuts: Heavy Helmet (on the Retreat Cost now: the hit back lands on the receiver's
///   own turn, so this turn's X Speed or Leaf counts), Steel Apron, Metal Core Barrier, Eviolite (on a Basic receiver),
///   `ReduceDamageFromAttacks` from its Ability, the conditional Abilities (Thick Fat, Resilience Link, Ice Face, Unown's
///   GUARD, Melmetal's Metal Scrum) and Coordinated Unit.
///
/// Left out: what is stored on the receiver and its side's turn effects (it is the receiver's own turn, so each was put there
/// this turn for the opponent's next turn: Steel Wing, Hide, Harden, Blue, Jasmine, ...); the coin-flip Abilities (Carefree
/// Steps, Guarded Grill, Securely Sheltered: no coin is flipped for a hit back yet); the holder's own bonuses (the ruling
/// names none). Disguise is the caller's, since it is used up. With nothing on the receiver this is `amount` plus P2's Weakness.
pub(crate) fn attack_hit_back_damage(
    state: &State,
    holder_ref: (usize, usize),
    receiver_ref: (usize, usize),
    amount: u32,
    weakness_on: bool,
) -> u32 {
    let (holder_player, holder_idx) = holder_ref;
    let (receiver_player, receiver_idx) = receiver_ref;
    let (Some(holder), Some(receiver)) = (
        state.in_play_pokemon[holder_player][holder_idx].as_ref(),
        state.in_play_pokemon[receiver_player][receiver_idx].as_ref(),
    ) else {
        return amount;
    };
    if amount == 0 {
        return 0;
    }
    let is_active = receiver_idx == 0;
    let ability_effect = get_in_play_ability_mechanic(state, receiver).and_then(card_effect_from_ability_mechanic);
    if matches!(ability_effect, Some(CardEffect::PreventAllDamageFromEx)) && holder.card.is_ex() {
        debug!("Safeguard: the hit back of a Pokémon ex is prevented");
        return 0;
    }
    if !is_active
        && (matches!(ability_effect, Some(CardEffect::PreventDamageWhileBenched))
            || has_tool(receiver, CardId::B2147ProtectivePoncho)
            || is_sunken_temple_active(state))
    {
        debug!("The Benched receiver is protected: the hit back is prevented");
        return 0;
    }
    // Intimidating Fang works from the receiving side's Active Spot, on attacks used by the opponent's Active.
    let fang_effect = if is_active {
        ability_effect.clone()
    } else {
        state
            .maybe_get_active(receiver_player)
            .and_then(|active| get_in_play_ability_mechanic(state, active))
            .and_then(card_effect_from_ability_mechanic)
    };
    let intimidating_fang = match fang_effect {
        Some(CardEffect::ReduceOpponentActiveDamage { amount: fang }) if holder_idx == 0 => fang,
        _ => 0,
    };
    let pre_weakness = amount.saturating_sub(intimidating_fang);
    if pre_weakness == 0 {
        debug!("Intimidating Fang took the hit back to 0: no damage, no Weakness");
        return 0;
    }
    let weakness = if weakness_on && is_active {
        printed_weakness_application(state, receiver, holder)
    } else {
        WeaknessApplication::None
    };
    let after_weakness = match weakness {
        WeaknessApplication::None => pre_weakness,
        WeaknessApplication::Flat(extra) => pre_weakness + extra,
        WeaknessApplication::Double => pre_weakness * 2,
    };
    let ability_cut = match ability_effect {
        Some(CardEffect::ReduceDamageFromAttacks { amount: cut }) => cut,
        _ => 0,
    };
    let heavy_helmet = if has_tool(receiver, CardId::B1219HeavyHelmet)
        && get_current_retreat_cost_at(state, receiver_player, receiver, is_active).len() >= 3
    {
        20 * tool_count(receiver, CardId::B1219HeavyHelmet)
    } else {
        0
    };
    let cuts: u64 = [
        heavy_helmet,
        steel_apron_reduction(state, receiver),
        metal_core_barrier_reduction(state, receiver),
        eviolite_reduction(receiver),
        ability_cut,
        get_conditional_ability_damage_reduction(state, holder_player, holder, receiver_player, receiver, true),
        get_coordinated_unit_reduction(state, holder_player, receiver_player, receiver, true),
    ]
    .into_iter()
    .map(u64::from)
    .sum();
    if cuts > 0 {
        debug!("The receiver's cuts take {cuts} off the hit back ({after_weakness} after Weakness)");
    }
    u32::try_from(u64::from(after_weakness).saturating_sub(cuts)).unwrap_or(u32::MAX)
}

fn get_future_booster_damage_bonus(attacking_pokemon: &PlayedCard) -> u32 {
    if has_tool(attacking_pokemon, CardId::B3a070FutureBoosterEnergyCapsule)
        && is_future_pokemon(attacking_pokemon.card.name_str())
    {
        debug!("Future Booster Energy Capsule: Increasing damage by 20");
        return 20 * tool_count(attacking_pokemon, CardId::B3a070FutureBoosterEnergyCapsule);
    }
    0
}

/// Light Ball (C1 124): "Attacks used by the Pikachu ex this card is attached to do +30 damage to
/// your opponent's Active Pokémon."
///
/// +30 per Light Ball (the per-Tool convention of the other attacker Tools), on a holder named
/// exactly "Pikachu ex", which covers every Pikachu ex printing. The caller gates it to
/// active-to-active damage and adds it before Weakness, as Future Booster and Beastite.
fn get_light_ball_damage_bonus(attacking_pokemon: &PlayedCard) -> u32 {
    if has_tool(attacking_pokemon, CardId::C1124LightBall)
        && attacking_pokemon.card.name_str() == "Pikachu ex"
    {
        debug!("Light Ball: Increasing damage by 30");
        return 30 * tool_count(attacking_pokemon, CardId::C1124LightBall);
    }
    0
}

/// Beastite (A3a 066): "Attacks used by the Ultra Beast this card is attached to do +10 damage to
/// your opponent's Active Pokémon for each point you have gotten."
///
/// Scales with points already banked, so it is worth nothing on an empty scoreboard and rises as
/// the holder closes out the game. The caller gates it to active-to-active damage, matching the
/// card's "to your opponent's Active Pokémon" wording.
fn get_beastite_damage_bonus(
    state: &State,
    attacking_player: usize,
    attacking_pokemon: &PlayedCard,
) -> u32 {
    if has_tool(attacking_pokemon, CardId::A3a066Beastite)
        && is_ultra_beast(attacking_pokemon.card.name_str())
    {
        let bonus = 10 * state.points[attacking_player] as u32 * tool_count(attacking_pokemon, CardId::A3a066Beastite);
        debug!("Beastite: Increasing damage by {bonus}");
        return bonus;
    }
    0
}

/// Extra times a random-spread attack (e.g. Draco Meteor) chooses a Pokémon this turn, granted
/// by cards like Drayden.
pub(crate) fn get_extra_random_spread_hits(state: &State, attack_name: &str) -> usize {
    state
        .current_turn_effects()
        .iter()
        .filter_map(|effect| match effect {
            TurnEffect::ExtraRandomSpreadHits {
                amount,
                attack_name: effect_attack_name,
            } if effect_attack_name == attack_name => Some(*amount),
            _ => None,
        })
        .sum()
}

/// How kd's clock counts a hit on a victim (see [`persistent_defender_damage`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefenderHit {
    /// An attack that can hit the Active, on the victim as the Active (the clock promotes each victim in turn).
    Active,
    /// An attack that can only damage the Bench, on a victim that is on the Bench: as the engine prices Bench
    /// damage (no Weakness; Protective Poncho and Shell Shield prevent it; Intimidating Fang comes from the
    /// defender's current Active).
    Benched,
}

/// The damage `attacker` does with `base_damage` to `defender` through the defender's persistent public modifiers,
/// the attacker taken as Active and `context` its attack's name and text, the hit counted as `hit` says. For the kd
/// value function's clock, which asks how fast a threat knocks each victim out in turn.
///
/// Returns `(first, later)`: the expected damage of the threat's first hit on this defender, and of every hit after
/// it. They differ for Disguise (`PreventFirstAttack`, while unused: the first hit does 0) and Ice Face
/// (`ReduceDamageAtFullHp`: only while undamaged, so the first hit only, or every hit if the first does 0).
/// Expected, because two Abilities flip a coin: `CoinFlipToPreventIncomingDamage` (heads: no damage) and
/// `CoinFlipToReduceIncomingDamage` (heads: its amount comes off the damage after Weakness and the other reductions,
/// `modify_damage`'s step 4, as rules/02 has it). As in the engine, the coin flips for the hits the engine routes
/// through the defender's attack modifiers: the damage an attack carries in its outcome, the direct-damage attacks
/// (`DirectDamage`, `DirectDamageAndSelfCardEffect`, `DirectDamageIfDamaged`), whose damage lands through a queued
/// choice that now runs those modifiers, and Chase Order's discard branch (`discard_then_damage_choice`). Both orders
/// were engine bugs until Sept 30 (rules/09, "Open engine bugs"). The engine now flips the coin at the other sites
/// that deliver an attack's damage through a queued choice too: the later coin round (Oct 1) took Wild Swing and the
/// rest of that rules/09 entry's list, and the card-text job (Oct 2; TEXT_AUDIT.md A4, A5) the own-Bench branch of
/// `also_choice_bench_damage` and a copied attack's discard branch. kd prices the coin at those sites, as the card
/// text says, so kd and the engine agree there now. Tests pin the repaired orders.
///
/// It runs `modify_damage`'s own stages, in its order, restricted to what stays on the board:
/// - `base_damage == 0` does nothing;
/// - the attack's text: "isn't affected by Weakness" drops Weakness, and "isn't affected by any effects on your
///   opponent's Active Pokemon" drops every defender stage below on the Active, as `skip_target_effects` does, and
///   the coin flip (Disguise still applies, as in `handle_damage_only`);
/// - prevention: `PreventAllDamageFromEx` (Safeguard) from the defender's Ability, against an attacker ex; and on
///   the Bench, Protective Poncho, `PreventDamageWhileBenched` (Shell Shield) and Sunken Temple;
/// - before Weakness: `ReduceOpponentActiveDamage` (Intimidating Fang) from the Ability of the defending side's
///   Active: the defender's own when it is the Active, the current Active's for a Benched hit; a hit it takes to 0
///   does nothing, Weakness included (rules/05 #11, Oct 19);
/// - Weakness: the printed rule, +20 or Bounded Field's x2 (`printed_weakness_application`), on the Active only;
/// - after Weakness, every finite reduction that isn't temporary: the Tools Heavy Helmet, Steel Apron and Eviolite
///   (on a Basic defender, a Fossil included); `ReduceDamageFromAttacks` from the defender's Ability (Solid Shell, Shell Armor, ...); the conditional
///   Abilities `ReduceDamageFromTypedAttackers`, `ReduceDamageIfArceusInPlay`, `ReduceDamageAtFullHp`,
///   `UnownGuard` (a teammate's Ability) and `ReduceDamageToYourTypeWhileInPlay` (Metal Scrum, a teammate's or the
///   defender's own, counted once); `CoordinatedUnit`; and, on a heads, `CoinFlipToReduceIncomingDamage`'s amount
///   (Guarded Grill, Securely Sheltered). Board conditions are read on today's board.
///
/// Left out, because they don't last or aren't the defender's: effects stored on the defender by attacks
/// (`ReducedDamage`, `ReducedDamageFromEx`, `NoWeakness`, `PreventDamageFromBasic`, `PreventAllDamageAndEffects`,
/// `PreventAllDamageFromAttacks`, `PreventDamageIfLessOrEqual`, a stored `ReduceDamageFromAttacks`); Metal Core Barrier (it discards itself at the
/// end of the opponent's turn); turn effects; vulnerability; the attacker's bonuses and carried reductions; and
/// Guts (`CoinFlipToSurviveKnockOut`, which saves a knockout rather than cutting damage). Abilities are read through
/// the engine's suppression-aware lookup.
#[allow(clippy::too_many_arguments)]
pub(crate) fn persistent_defender_damage(
    state: &State,
    attacking_player: usize,
    attacker: &PlayedCard,
    defending_player: usize,
    defender: &PlayedCard,
    base_damage: u32,
    context: DamageModifierContext<'_>,
    hit: DefenderHit,
) -> (f64, f64) {
    let skip_target_effects = hit == DefenderHit::Active && attack_ignores_opponent_active_effects(context);
    let heavy_helmet = heavy_helmet_reduction(state, defending_player, defender, hit == DefenderHit::Active);
    let own_ability = get_in_play_ability_mechanic(state, defender);
    let ability_effect = if skip_target_effects {
        None
    } else {
        own_ability.and_then(card_effect_from_ability_mechanic)
    };
    if hit == DefenderHit::Benched
        && (matches!(ability_effect, Some(CardEffect::PreventDamageWhileBenched))
            || (attacking_player != defending_player
                && (has_tool(defender, CardId::B2147ProtectivePoncho) || is_sunken_temple_active(state))))
    {
        return (0.0, 0.0);
    }
    // Intimidating Fang works from the defending side's Active Spot.
    let fang_holder_effect = if hit == DefenderHit::Benched {
        state
            .maybe_get_active(defending_player)
            .and_then(|active| get_in_play_ability_mechanic(state, active))
            .and_then(card_effect_from_ability_mechanic)
    } else {
        ability_effect.clone()
    };
    let weakness_applies = hit == DefenderHit::Active && !attack_effect_ignores_weakness(context);
    // One hit of `base` raw damage: (first, later) as above, before coins and Disguise.
    let hit = |base: u32| -> (u32, u32) {
        if base == 0 {
            return (0, 0);
        }
        if matches!(ability_effect, Some(CardEffect::PreventAllDamageFromEx)) && attacker.card.is_ex() {
            return (0, 0);
        }
        let intimidating_fang = match fang_holder_effect {
            Some(CardEffect::ReduceOpponentActiveDamage { amount }) => amount,
            _ => 0,
        };
        let pre_weakness = base.saturating_sub(intimidating_fang);
        // As in `modify_damage`: an attack the attacker-side stage takes to 0 does nothing (rules/05 #11, Oct 19).
        if pre_weakness == 0 {
            return (0, 0);
        }
        let weakness = if weakness_applies {
            printed_weakness_application(state, defender, attacker)
        } else {
            WeaknessApplication::None
        };
        let after_weakness = match weakness {
            WeaknessApplication::None => pre_weakness,
            WeaknessApplication::Flat(amount) => pre_weakness + amount,
            WeaknessApplication::Double => pre_weakness * 2,
        };
        if skip_target_effects {
            return (after_weakness, after_weakness);
        }
        let ability = match ability_effect {
            Some(CardEffect::ReduceDamageFromAttacks { amount }) => amount,
            _ => 0,
        };
        let reductions: u64 = [
            heavy_helmet,
            steel_apron_reduction(state, defender),
            eviolite_reduction(defender),
            ability,
            get_conditional_ability_damage_reduction(
                state,
                attacking_player,
                attacker,
                defending_player,
                defender,
                true,
            ),
            get_coordinated_unit_reduction(state, attacking_player, defending_player, defender, true),
        ]
        .into_iter()
        .map(u64::from)
        .sum();
        // Ice Face protects only while undamaged: the first hit, and every hit if that one does nothing.
        let full_hp_only = match own_ability {
            Some(AbilityMechanic::ReduceDamageAtFullHp { amount })
                if attacking_player != defending_player
                    && defender.get_remaining_hp() == defender.get_effective_total_hp() =>
            {
                u64::from(*amount)
            }
            _ => 0,
        };
        let after = |reductions: u64| {
            u32::try_from(u64::from(after_weakness).saturating_sub(reductions)).unwrap_or(u32::MAX)
        };
        let first = after(reductions);
        let later = if first == 0 { 0 } else { after(reductions.saturating_sub(full_hp_only)) };
        (first, later)
    };
    let (first, later) = match ability_effect {
        Some(CardEffect::CoinFlipToPreventIncomingDamage) => {
            let (first, later) = hit(base_damage);
            (0.5 * first as f64, 0.5 * later as f64)
        }
        Some(CardEffect::CoinFlipToReduceIncomingDamage { amount }) => {
            // Heads: the cut comes off the damage after Weakness and the other reductions (never below 0).
            let (first, later) = hit(base_damage);
            (
                0.5 * (first as f64 + first.saturating_sub(amount) as f64),
                0.5 * (later as f64 + later.saturating_sub(amount) as f64),
            )
        }
        _ => {
            let (first, later) = hit(base_damage);
            (first as f64, later as f64)
        }
    };
    // Disguise: the first attack that damages it after it comes into play is prevented, whatever the attack's text.
    if base_damage > 0
        && own_ability == Some(&AbilityMechanic::PreventFirstAttack)
        && !defender.prevent_first_attack_damage_used
    {
        return (0.0, later);
    }
    (first, later)
}

/// kt's switch 1 (`rl/results/kt_2026-09-26/README.md`): the defender's temporary damage cuts still live on `turn`,
/// for `attacker`'s attack (`context`) on `victim` (`victim_owner`'s). The attack is made from the Active Spot onto
/// the victim as the Active, as kp's clock counts every hit. It sums the stages of `modify_damage` that don't last:
/// - the turn effects registered for `turn` (Jasmine, Cheren, Blue: `ReducedDamageForTarget`,
///   `ReducedDamageForType`), with their scope and only-from-ex conditions (`get_turn_effect_damage_reduction`);
/// - the victim's own `ReducedDamage` and `ReducedDamageFromEx` card effects (Stiffen, Steel Wing) still live on
///   `turn`: an effect with `d` turns left is live through the current turn + `d` (`PlayedCard::end_turn_maintenance`);
/// - Metal Core Barrier, only when `turn` is the holder's opponent's next turn: the engine discards it at the end of
///   that turn whether or not it was hit (`on_end_turn`).
///
/// An attack whose text ignores effects on the opponent's Active gets none of them, as in `modify_damage`. For
/// `turn` the current turn, it is what `modify_damage` subtracts at those stages (pinned by a test). Weakness isn't
/// applied: the clock's damage is its unweakened estimate.
pub(crate) fn temporary_defender_reduction(
    state: &State,
    victim_owner: usize,
    victim: &PlayedCard,
    attacker: &PlayedCard,
    context: DamageModifierContext<'_>,
    turn: u32,
) -> u32 {
    if attack_ignores_opponent_active_effects(context) {
        return 0;
    }
    let now = state.turn_count as u32;
    let turn_effects = u8::try_from(turn).map_or(0, |turn| {
        get_turn_effect_damage_reduction(state, turn, victim_owner, victim, 1 - victim_owner, attacker, true)
    });
    let card_effects: u32 = victim
        .get_effects()
        .iter()
        .filter(|(_, turns_left)| turn <= now + *turns_left as u32)
        .map(|(effect, _)| match effect {
            CardEffect::ReducedDamage { amount } => *amount,
            CardEffect::ReducedDamageFromEx { amount } if attacker.card.is_ex() => *amount,
            _ => 0,
        })
        .sum();
    let barrier_turn = if state.current_player == victim_owner { now + 1 } else { now };
    let barrier = if turn == barrier_turn && victim.has_tool_attached() {
        metal_core_barrier_reduction(state, victim)
    } else {
        0
    };
    turn_effects + card_effects + barrier
}

/// kt's switch 1: the defender's lasting damage-cut Tools, Heavy Helmet, Steel Apron and Eviolite, as
/// `persistent_defender_damage` computes them for an opponent's attack (`context`) on `victim` (`victim_owner`'s) as
/// the Active; 0 for an attack whose text ignores effects on the opponent's Active.
pub(crate) fn permanent_tool_reduction(
    state: &State,
    victim_owner: usize,
    victim: &PlayedCard,
    context: DamageModifierContext<'_>,
) -> u32 {
    if !victim.has_tool_attached() || attack_ignores_opponent_active_effects(context) {
        return 0;
    }
    heavy_helmet_reduction(state, victim_owner, victim, true)
        + steel_apron_reduction(state, victim)
        + eviolite_reduction(victim)
}

// TODO: Confirm is_from_attack and goes to enemy active
pub(crate) fn modify_damage(
    state: &State,
    attacking_ref: (usize, usize),
    target_ref: (u32, usize, usize),
    is_from_active_attack: bool,
    context: DamageModifierContext<'_>,
) -> u32 {
    // If attack is 0, not even Giovanni takes it to 10.
    let (attacking_player, attacking_idx) = attacking_ref;
    let (base_damage, target_player, target_idx) = target_ref;
    if base_damage == 0 {
        debug!("Attack is 0, returning 0");
        return base_damage;
    }

    let attacking_pokemon = state.in_play_pokemon[attacking_player][attacking_idx]
        .as_ref()
        .expect("Attacking Pokemon should be there when modifying damage");
    let receiving_pokemon = state.in_play_pokemon[target_player][target_idx]
        .as_ref()
        .expect("Receiving Pokemon should be there when modifying damage");

    // "Effects on the opponent's Active Pokémon" (Sawk's Brick Break) — when this attack ignores
    // them, treat the receiver's effect list as empty for every defensive stage below, and also
    // bypass its damage-reducing Tools. Only the opponent's Active is targeted by such attacks.
    let skip_target_effects = attack_ignores_opponent_active_effects(context)
        && is_from_active_attack
        && target_idx == 0
        && attacking_player != target_player;

    // The unified "effects on this Pokémon" list: stored CardEffects plus any derived from the
    // receiver's passive ability (Cloyster's Shell Armor, Oricorio's Safeguard, Meowth's Carefree
    // Steps, ...). Damage code checks this single list instead of scanning the board for abilities.
    let target_effects: Vec<CardEffect> = if skip_target_effects {
        Vec::new()
    } else {
        receiving_pokemon.get_effective_card_effects(state)
    };

    // Safeguard (Oricorio): prevent all damage from the opponent's Pokémon ex.
    if target_effects
        .iter()
        .any(|e| matches!(e, CardEffect::PreventAllDamageFromEx))
        && is_from_active_attack
        && attacking_pokemon.card.is_ex()
    {
        debug!("Safeguard: Preventing all damage from opponent's Pokémon ex");
        return 0;
    }
    // Shell Shield (Wartortle): prevent all damage while benched.
    if target_effects
        .iter()
        .any(|e| matches!(e, CardEffect::PreventDamageWhileBenched))
        && is_from_active_attack
        && target_idx != 0
    {
        debug!("Shell Shield: Preventing all damage to benched Wartortle");
        return 0;
    }

    // Protective Poncho: prevent all damage to benched Pokémon with this tool attached
    if target_idx != 0
        && !skip_target_effects
        && attacking_player != target_player
        && has_tool(receiving_pokemon, CardId::B2147ProtectivePoncho)
    {
        debug!("Protective Poncho: Preventing all damage to benched Pokémon");
        return 0;
    }

    // Sunken Temple: the same for every Benched Pokémon. Damage reaches the opponent's Bench here only from
    // an attack or an Ability; a Tool's answer to an attack is dealt in `handle_attack_retaliation`.
    if target_idx != 0 && attacking_player != target_player && is_sunken_temple_active(state) {
        debug!("Sunken Temple: Preventing all damage to benched Pokémon");
        return 0;
    }

    // The four protections below cover damage "by attacks" only, as Safeguard and Shell Shield above do: an
    // Ability's damage (Bad Dreams) goes through them (rules/09, laptop's Altaria card check).
    // Check for PreventAllDamageAndEffects (Shinx's Hide)
    if is_from_active_attack
        && target_effects
            .iter()
            .any(|effect| matches!(effect, CardEffect::PreventAllDamageAndEffects))
    {
        debug!("PreventAllDamageAndEffects: Preventing all damage and effects");
        return 0;
    }

    // Check for PreventAllDamageFromAttacks (Chansey's Scrunch)
    if is_from_active_attack
        && target_effects
            .iter()
            .any(|effect| matches!(effect, CardEffect::PreventAllDamageFromAttacks))
    {
        debug!("PreventAllDamageFromAttacks: Preventing all damage");
        return 0;
    }

    // Check for PreventDamageFromBasic (Carracosta's Blocking Shell)
    if is_from_active_attack
        && attacking_pokemon.card.is_basic()
        && target_effects
            .iter()
            .any(|effect| matches!(effect, CardEffect::PreventDamageFromBasic))
    {
        debug!("PreventDamageFromBasic: Preventing all damage from a Basic Pokémon");
        return 0;
    }

    // Calculate all modifiers
    let is_active_to_active = target_idx == 0 && attacking_idx == 0 && is_from_active_attack;
    let target_is_ex = receiving_pokemon.card.is_ex();
    let attacker_is_eevee_evolution = attacking_pokemon.evolved_from("Eevee");

    // Intimidating Fang changes the damage done by the opponent's Active, so it belongs to the
    // attacker-modifier stage before Weakness. It is still bypassed by attacks that ignore effects
    // on the opponent's Active because the Ability is carried by that Active.
    let intimidating_fang_reduction = if skip_target_effects {
        0
    } else {
        get_intimidating_fang_reduction(
            state,
            attacking_ref,
            (base_damage, target_player, target_idx),
            is_from_active_attack,
        )
    };
    let reductions = finite_damage_reductions(
        state,
        attacking_ref,
        (target_player, target_idx),
        is_from_active_attack,
        skip_target_effects,
    );
    let ability_damage_increase = get_ability_damage_increase(
        state,
        attacking_player,
        attacking_pokemon,
        is_active_to_active,
    );
    let increased_turn_effect_modifiers = get_increased_turn_effect_modifiers(
        state,
        is_active_to_active,
        is_from_active_attack && attacking_player != target_player,
        target_is_ex,
        attacker_is_eevee_evolution,
        attacking_pokemon,
        attacking_player,
    );
    let increased_attack_specific_modifiers = get_increased_attack_specific_modifiers(
        attacking_pokemon,
        is_active_to_active,
        context.attack_name,
    );
    // Reductions and vulnerability are both "effects on the target"; ignore *any* of them (whether
    // they help or hurt the attacker) when the attack bypasses opponent-active effects.
    let increased_vulnerability_modifiers = if skip_target_effects {
        0
    } else {
        get_increased_vulnerability_modifiers(state, is_active_to_active, target_player)
    };
    let weakness_application = get_weakness_application(
        state,
        is_active_to_active,
        target_player,
        attacking_pokemon,
        context,
    );

    // Board-wide damage boost abilities (e.g., Lucario's Fighting Coach, Aegislash's Royal Command,
    // Unown's POWER, Politoed's Lordly Cheering). These check the attacker's board for
    // ability-holders and boost damage done to the opponent's Active Pokémon.
    // Only applies to active-to-active attacks (not damage moves like Dusknoir's Shadow Void)
    let board_ability_bonus = if is_active_to_active {
        get_board_ability_damage_bonus(state, attacking_player, attacking_pokemon)
    } else {
        0
    };

    let future_booster_damage_bonus = if is_active_to_active {
        get_future_booster_damage_bonus(attacking_pokemon)
    } else {
        0
    };

    let beastite_damage_bonus = if is_active_to_active {
        get_beastite_damage_bonus(state, attacking_player, attacking_pokemon)
    } else {
        0
    };

    let light_ball_damage_bonus = if is_active_to_active {
        get_light_ball_damage_bonus(attacking_pokemon)
    } else {
        0
    };

    // Stadium damage bonus (e.g., Training Area for Stage 1 Pokemon)
    // Only applies to attacks against the opponent's Active Pokemon
    let stadium_damage_bonus = if is_active_to_active {
        let training_area = get_training_area_damage_bonus(state, get_stage(attacking_pokemon));
        let arena_of_antiquity = state
            .pokemon_energy_types(attacking_pokemon)
            .into_iter()
            .map(|energy_type| {
                get_arena_of_antiquity_damage_bonus(state, energy_type, target_is_ex)
            })
            .max()
            .unwrap_or(0);
        training_area + arena_of_antiquity
    } else {
        0
    };

    debug!(
        "Attack: {:?}, IncreasedDamage: {}, IncreasedAttackSpecific: {}, IncreasedVulnerability: {}, ReducedDamage: {}, TurnEffectReduction: {}, HeavyHelmet: {}, MetalCoreBarrier: {}, SteelApron: {}, Eviolite: {}, IntimidatingFangAttackerReduction: {}, AbilityReduction: {}, ConditionalAbilityReduction: {}, CoordinatedUnit: {}, AbilityIncrease: {}, BoardAbilityBonus: {}, StadiumBonus: {}, FutureBooster: {}, LightBall: {}",
        base_damage,
        increased_turn_effect_modifiers,
        increased_attack_specific_modifiers,
        increased_vulnerability_modifiers,
        reductions.card_effect,
        reductions.turn_effect,
        reductions.heavy_helmet,
        reductions.metal_core_barrier,
        reductions.steel_apron,
        reductions.eviolite,
        intimidating_fang_reduction,
        reductions.ability,
        reductions.conditional_ability,
        reductions.coordinated_unit,
        ability_damage_increase,
        board_ability_bonus,
        stadium_damage_bonus,
        future_booster_damage_bonus,
        light_ball_damage_bonus
    );
    let pre_weakness = base_damage
        + ability_damage_increase
        + increased_turn_effect_modifiers
        + increased_attack_specific_modifiers
        + board_ability_bonus
        + stadium_damage_bonus
        + future_booster_damage_bonus
        + beastite_damage_bonus
        + light_ball_damage_bonus;
    // Growl, Moonblast and Teary Attack follow the Pokemon that was hit. Their reduction
    // affects each opposing target of that Pokemon's attack, including Bench damage,
    // even when the original user has switched out. Ability/status damage bypasses it.
    // Deoxys's Psycho Boost ("During your next turn, this Pokémon's Psycho Boost does -50 damage.")
    // is the same step-2 cut on its own user, for that one attack: keyed on the name of the attack
    // being used, as `IncreasedDamageForAttack`'s bonus is.
    let carried_attack_reduction: u32 = if is_from_active_attack && attacking_player != target_player {
        attacking_pokemon.get_active_effects().iter().filter_map(|effect| match effect {
            CardEffect::ReducedAttackDamage { amount } => Some(*amount),
            CardEffect::ReducedDamageForAttack { attack_name, amount }
                if context.attack_name == Some(attack_name.as_str()) => Some(*amount),
            _ => None,
        }).sum()
    } else {
        0
    };
    let pre_weakness = pre_weakness
        .saturating_sub(intimidating_fang_reduction)
        .saturating_sub(carried_attack_reduction);
    // An attack that the attacker-side stage takes to 0 does no damage at all: no Weakness and no Defending-Pokemon
    // stage, like an attack whose own damage is 0 (above). rules/05 #11, settled Oct 19 by the recording
    // Growl_weakness_test: under Growl's -20, Jump Blues (20) did 0 to the Grass-weak Active Cubone and 0 to the Benched
    // Hariyama (rules/02 sections 1 and 3). A defender-side "+X damage" is skipped here as well, as recorded on Oct 20:
    // Flittle's Flop (20) under Intimidating Fang did 0 to a Luxray carrying Lumina Crash's +50 (rules/05 #11).
    if pre_weakness == 0 {
        debug!("The attacker-side stage took the attack to 0: no damage, no Weakness");
        return 0;
    }
    let after_weakness = match weakness_application {
        WeaknessApplication::None => pre_weakness,
        WeaknessApplication::Flat(amount) => pre_weakness + amount,
        WeaknessApplication::Double => pre_weakness * 2,
    };
    // Guarded Grill's and Securely Sheltered's cut on heads (rules/02, step 4; rules/09, "Open engine bugs", repaired
    // Sept 30): an effect on the Defending Pokémon like the reductions below. Only an attack outcome whose coin came
    // up heads puts one in force (`with_heads_coin_cuts`); everywhere else it is 0. It applies to the attacker's own
    // Pokémon hit by its own attack as well ("If any damage is done to this Pokémon by attacks"; TEXT_AUDIT.md A4).
    // G3 (the own side) of rules switch 2's revert switches: off, the opponent's Pokémon only, as before.
    let heads_coin_cut = if is_from_active_attack
        && (attacking_player != target_player || crate::actions::own_side_coin_on())
    {
        crate::actions::attack_outcome::heads_coin_cut((target_player, target_idx))
    } else {
        0
    };
    if heads_coin_cut > 0 {
        debug!("Coin-flip damage cut on heads: -{heads_coin_cut}, after Weakness");
    }
    // Effects on the Defending Pokémon are step 4: after Weakness. This includes both
    // vulnerability (+damage) and reductions, with the final result floored at zero.
    let final_damage = after_weakness
        .saturating_add(increased_vulnerability_modifiers)
        .saturating_sub(reductions.total_u32_saturating())
        .saturating_sub(heads_coin_cut);

    // Threshold-based prevention (e.g. Cascoon's Harden): prevent all damage if it is low enough.
    let prevented_by_threshold = is_from_active_attack
        && target_effects
            .iter()
            .any(|effect| matches!(effect, CardEffect::PreventDamageIfLessOrEqual { threshold } if final_damage <= *threshold));
    if prevented_by_threshold {
        debug!("PreventDamageIfLessOrEqual: Preventing {final_damage} damage");
        return 0;
    }

    final_damage
}

/// Calculate type-specific damage boost from abilities like Lucario's Fighting Coach or Aegislash's Royal Command
/// Returns the bonus damage amount based on attacking Pokemon's energy type and abilities in play
/// POWER (Unown A4 085) works only while its controller has an Unown in play whose printed Ability
/// is something other than POWER (CHECK on A2a 034 / A2a 078, GUARD on A4 084). Two POWER Unown
/// never enable each other.
fn has_non_power_unown_in_play(state: &State, player: usize) -> bool {
    state.enumerate_in_play_pokemon(player).any(|(_, pokemon)| {
        pokemon.card.name_str() == "Unown"
            && has_any_in_play_ability(state, pokemon)
            && pokemon
                .card
                .ability_ref()
                .is_some_and(|ability| ability.title != "POWER")
    })
}

/// Every damage bonus the *attacker's board* grants to an active-to-active attack, summed over the
/// attacking player's in-play Pokémon: the type-boost abilities (Lucario's Fighting Coach,
/// Aegislash's Royal Command), Unown's POWER, Politoed's Lordly Cheering, and Togekiss's Cheering
/// Tailwind (an attacker whose stage in play is Basic). Each of these is
/// printed on a Pokémon other than (or as well as) the attacker, so none can be read off the
/// attacker's own ability the way `get_ability_damage_increase` does.
fn get_board_ability_damage_bonus(
    state: &State,
    attacking_player: usize,
    attacking_pokemon: &PlayedCard,
) -> u32 {
    let attacker_energy_types = state.pokemon_energy_types(attacking_pokemon);
    if attacker_energy_types.is_empty() {
        return 0;
    }
    let power_unown_enabled = has_non_power_unown_in_play(state, attacking_player);

    let mut bonus = 0;

    // Check each Pokemon in play for board-wide damage-boosting abilities
    for (idx, pokemon) in state.enumerate_in_play_pokemon(attacking_player) {
        if let Some(mechanic) = get_in_play_ability_mechanic(state, pokemon) {
            match mechanic {
                AbilityMechanic::IncreaseDamageForTypeInPlay {
                    energy_type,
                    amount,
                } if attacker_energy_types.contains(energy_type) => {
                    debug!("Type damage bonus: Increasing damage by {}", amount);
                    bonus += amount;
                }
                AbilityMechanic::IncreaseDamageForTwoTypesInPlay {
                    energy_type_a,
                    energy_type_b,
                    amount,
                } if attacker_energy_types.contains(energy_type_a)
                    || attacker_energy_types.contains(energy_type_b) =>
                {
                    debug!("Type damage bonus: Increasing damage by {}", amount);
                    bonus += amount;
                }
                AbilityMechanic::UnownPower { amount } if power_unown_enabled => {
                    debug!("Unown POWER: Increasing damage by {amount}");
                    bonus += amount;
                }
                AbilityMechanic::IncreaseDamageForBasicInPlay { amount }
                    if get_stage(attacking_pokemon) == BASIC_STAGE =>
                {
                    debug!("Cheering Tailwind: Increasing damage by {amount}");
                    bonus += amount;
                }
                // "As long as this Pokémon is on your Bench" — idx 0 is the Active Spot.
                AbilityMechanic::IncreaseDamageForEvolutionsFromBench {
                    evolves_from,
                    amount,
                } if idx != 0 && attacking_pokemon.evolved_from(evolves_from) => {
                    debug!("Lordly Cheering: Increasing damage by {amount}");
                    bonus += amount;
                }
                _ => {}
            }
        }
    }

    bonus
}

// Get the attack cost, considering abilities and active card effects that modify attack costs.
pub(crate) fn get_attack_cost(
    base_cost: &[EnergyType],
    state: &State,
    attacking_player: usize,
) -> Vec<EnergyType> {
    let mut modified_cost = base_cost.to_vec();

    // Check if opponent has Goomy with Sticky Membrane in the active spot
    let opponent = (attacking_player + 1) % 2;
    if let Some(opponent_active) = &state.in_play_pokemon[opponent][0] {
        if matches!(
            get_in_play_ability_mechanic(state, opponent_active),
            Some(AbilityMechanic::IncreaseAttackCostForOpponentActive { amount: 1 })
        ) {
            modified_cost.push(EnergyType::Colorless);
        }
    }

    // Check if attacking active has an effect that increases attack cost
    let extra_colorless = state.in_play_pokemon[attacking_player][0]
        .as_ref()
        .map(|active| {
            active
                .get_active_effects()
                .into_iter()
                .map(|effect| match effect {
                    CardEffect::IncreasedAttackCost { amount } => amount as usize,
                    _ => 0,
                })
                .sum::<usize>()
        })
        .unwrap_or_default();
    modified_cost.extend(vec![EnergyType::Colorless; extra_colorless]);

    // Check for Barry-style turn effects that reduce colorless cost for specific pokemon
    if let Some(active) = &state.in_play_pokemon[attacking_player][0] {
        let active_name = active.get_name();
        let reduction: usize = state
            .current_turn_effects()
            .iter()
            .filter_map(|e| {
                if let TurnEffect::ReducedAttackCostForSpecificPokemon {
                    amount,
                    pokemon_names,
                } = e
                {
                    if pokemon_names.contains(&active_name) {
                        return Some(*amount as usize);
                    }
                }
                None
            })
            .sum();
        for _ in 0..reduction {
            if let Some(pos) = modified_cost
                .iter()
                .position(|e| *e == EnergyType::Colorless)
            {
                modified_cost.remove(pos);
            }
        }
    }

    modified_cost = reduce_attack_cost_by_abilities(modified_cost, state, attacking_player);

    modified_cost
}

/// The "attacks used by <someone> cost N less [X] Energy" abilities: Future System, Vigor Link
/// (Abomasnow A2a 021) and En-fruits-iastic (Cherubi A4 023 / A4b 025 / A4b 026). All of them
/// discount the attack the *Active* Pokémon is about to use; `AttackCostReductionScope` says where
/// the granting Pokémon sits and what has to hold. Multiple holders stack, one discount each.
fn reduce_attack_cost_by_abilities(
    mut cost: Vec<EnergyType>,
    state: &State,
    player: usize,
) -> Vec<EnergyType> {
    let Some(active) = state.in_play_pokemon[player][0].as_ref() else {
        return cost;
    };
    for (idx, source) in state.enumerate_in_play_pokemon(player) {
        let Some(AbilityMechanic::ReduceAttackCost {
            energy_type,
            amount,
            scope,
        }) = get_in_play_ability_mechanic(state, source)
        else {
            continue;
        };
        if !attack_cost_reduction_applies(state, player, scope, idx, active) {
            continue;
        }
        for _ in 0..*amount {
            if let Some(pos) = cost.iter().position(|e| e == energy_type) {
                debug!("{scope:?}: Reducing attack cost by 1 {energy_type:?}");
                cost.remove(pos);
            }
        }
    }
    cost
}

/// Whether a `ReduceAttackCost` ability held at board slot `source_idx` currently discounts the
/// attack `active` is about to use. Slot 0 is the Active Spot, so `source_idx == 0` is also the
/// test for the self-scoped ("attacks used by this Pokémon") variants.
fn attack_cost_reduction_applies(
    state: &State,
    player: usize,
    scope: &AttackCostReductionScope,
    source_idx: usize,
    active: &PlayedCard,
) -> bool {
    match scope {
        AttackCostReductionScope::YourFuturePokemon => is_future_pokemon(&active.get_name()),
        AttackCostReductionScope::SelfIfArceusInPlay => {
            source_idx == 0 && has_arceus_in_play(state, player)
        }
        AttackCostReductionScope::SelfIfToolAttached => {
            source_idx == 0 && !active.attached_tools.is_empty()
        }
    }
}

// Check if attached satisfies cost (considering Colorless and Serperior's ability)
pub(crate) fn contains_energy(
    pokemon: &PlayedCard,
    cost: &[EnergyType],
    state: &State,
    player: usize,
) -> bool {
    energy_missing_count(pokemon, cost, state, player) == 0
}

/// `pokemon`'s attached Energy by type, as `PlayedCard::get_effective_attached_energy` would list
/// it, and how many that is.
#[inline]
fn attached_energy_by_type(pokemon: &PlayedCard, state: &State, player: usize) -> ([usize; 10], usize) {
    let double_grass = pokemon.attached_energy.contains(&EnergyType::Grass)
        && pokemon.has_double_grass(state, player);
    let mut attached = [0usize; 10];
    let mut total = 0;
    for energy in &pokemon.attached_energy {
        let copies = if double_grass && *energy == EnergyType::Grass { 2 } else { 1 };
        attached[*energy as usize] += copies;
        total += copies;
    }
    (attached, total)
}

/// [`energy_missing`]`.len()` without the list: the evaluator asks this for every attack it looks at.
pub(crate) fn energy_missing_count(
    pokemon: &PlayedCard,
    cost: &[EnergyType],
    state: &State,
    player: usize,
) -> usize {
    let (mut attached, mut left) = attached_energy_by_type(pokemon, state, player);
    let (mut missing, mut colorless_cost) = (0usize, 0usize);
    for energy in cost {
        if *energy == EnergyType::Colorless {
            colorless_cost += 1;
        } else if attached[*energy as usize] > 0 {
            attached[*energy as usize] -= 1;
            left -= 1;
        } else {
            missing += 1;
        }
    }
    missing + colorless_cost.saturating_sub(left)
}

pub(crate) fn energy_missing(
    pokemon: &PlayedCard,
    cost: &[EnergyType],
    state: &State,
    player: usize,
) -> Vec<EnergyType> {
    let (mut attached, mut left) = attached_energy_by_type(pokemon, state, player);

    // First try to match the non-colorless energy
    let mut energy_missing = Vec::new();
    let mut colorless_cost = 0usize;
    for energy in cost {
        if *energy == EnergyType::Colorless {
            colorless_cost += 1;
        } else if attached[*energy as usize] > 0 {
            attached[*energy as usize] -= 1;
            left -= 1;
        } else {
            energy_missing.push(*energy);
        }
    }
    // If all non-colorless energy is satisfied, check if there are enough colorless energy
    // with what is left
    for _ in 0..colorless_cost.saturating_sub(left) {
        energy_missing.push(EnergyType::Colorless);
    }
    energy_missing
}

/// Called when a Pokémon is knocked out
/// This is called before the Pokémon is discarded from play
pub(crate) fn on_knockout(
    state: &mut State,
    knocked_out_player: usize,
    knocked_out_idx: usize,
    attacking_ref: (usize, usize),
    is_from_active_attack: bool,
) {
    // A genuine opponent KO: an active attack that knocked out a Pokémon belonging to a
    // different player than the attacker (not a self/recoil KO).
    let is_opponent_attack = is_from_active_attack && attacking_ref.0 != knocked_out_player;
    apply_lucky_egg(
        state,
        knocked_out_player,
        knocked_out_idx,
        is_opponent_attack,
    );
    apply_electrical_cord(
        state,
        knocked_out_player,
        knocked_out_idx,
        is_from_active_attack,
    );
    apply_offload_pass(
        state,
        knocked_out_player,
        knocked_out_idx,
        is_opponent_attack,
    );
    apply_knockout_retaliation(
        state,
        knocked_out_player,
        knocked_out_idx,
        attacking_ref,
        is_opponent_attack,
    );
}

/// Pyukumuku's Innards Out ("do 50 damage to the Attacking Pokémon") and Spiritomb's Final Scream
/// ("do 10 damage to each of your opponent's Pokémon"): both fire only when the holder is Knocked
/// Out in the Active Spot by damage from an opponent's attack.
///
/// This runs while the Knocked Out Pokémon is still in play — `on_knockout` fires before the
/// discard — which is what lets `modify_damage` resolve the damage source. The damage is dealt
/// with `is_from_active_attack: false` because it comes from an Ability rather than an attack: no
/// Weakness, no counterattack in return, and no Rescue Scarf on whatever it Knocks Out. Any
/// Pokémon it does Knock Out is settled by the next wave of `handle_knockouts`'s wave loop.
fn apply_knockout_retaliation(
    state: &mut State,
    knocked_out_player: usize,
    knocked_out_idx: usize,
    attacking_ref: (usize, usize),
    is_opponent_attack: bool,
) {
    if !is_opponent_attack || knocked_out_idx != 0 {
        return;
    }

    let retaliation = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
        .as_ref()
        .and_then(
            |pokemon| match get_in_play_ability_mechanic(state, pokemon) {
                Some(AbilityMechanic::DamageOnKnockoutInActive { amount, target }) => {
                    Some((*amount, *target))
                }
                _ => None,
            },
        );
    let Some((amount, target)) = retaliation else {
        return;
    };

    let opponent = attacking_ref.0;
    let targets: Vec<(u32, usize, usize)> = match target {
        KnockoutDamageTarget::Attacker => vec![(amount, attacking_ref.0, attacking_ref.1)],
        KnockoutDamageTarget::EachOpponentPokemon => state
            .enumerate_in_play_pokemon(opponent)
            .map(|(idx, _)| (amount, opponent, idx))
            .collect(),
    };
    if targets.is_empty() {
        return;
    }

    debug!("On-knockout retaliation: dealing {amount} damage to {targets:?}");
    handle_damage_only(
        state,
        (knocked_out_player, knocked_out_idx),
        &targets,
        false,
        DamageModifierContext::default(),
    );
}

/// Lucky Egg: when the holder is Knocked Out by an opponent's attack, draw until hand has 5.
/// Position-agnostic — triggers whether the holder was KO'd in the Active Spot or on the Bench.
/// Lum Berry (A2 149) and Sitrus Berry (B1 218). Both trigger "at the end of each turn" — not
/// just their owner's — and both discard themselves only in the turn they actually do something,
/// so a berry attached with nothing to fix stays on for later.
///
/// One owner's whole board is scanned rather than just the Active. Indices are collected before
/// mutating, matching the Metal Core Barrier handling above.
fn apply_end_of_turn_berries_for_owner(player: usize, state: &mut State) {
    let lum_indices: Vec<usize> = state.in_play_pokemon[player]
        .iter()
        .enumerate()
        .filter(|(_, slot)| {
            slot.as_ref().is_some_and(|pokemon| {
                !pokemon.is_knocked_out()
                    && has_tool(pokemon, CardId::A2149LumBerry)
                    && pokemon.has_status_condition()
            })
        })
        .map(|(idx, _)| idx)
        .collect();
    for idx in lum_indices {
        debug!("Lum Berry: curing Special Conditions and discarding");
        if let Some(pokemon) = state.in_play_pokemon[player][idx].as_mut() {
            pokemon.cure_status_conditions();
        }
        state.discard_one_matching_tool(player, idx, CardId::A2149LumBerry);
    }

    for idx in 0..state.in_play_pokemon[player].len() {
        loop {
            let eligible = state.in_play_pokemon[player][idx]
                .as_ref()
                .is_some_and(|pokemon| {
                    !pokemon.is_knocked_out()
                        && has_tool(pokemon, CardId::B1218SitrusBerry)
                        // Recheck after every Berry: a successful heal can move the holder
                        // above half HP, leaving later copies attached.
                        && pokemon.get_remaining_hp() * 2 <= pokemon.get_effective_total_hp()
                });
            if !eligible {
                break;
            }

            debug!("Sitrus Berry: healing 30 and discarding");
            if state.heal_pokemon(player, idx, 30) == 0 {
                // Heal Block makes "If you do" false. Stop without consuming this or any
                // later copy; otherwise the unchanged board would also loop forever.
                break;
            }
            if !state.discard_one_matching_tool(player, idx, CardId::B1218SitrusBerry) {
                break;
            }
        }
    }
}

fn apply_lucky_egg(
    state: &mut State,
    knocked_out_player: usize,
    knocked_out_idx: usize,
    is_opponent_attack: bool,
) {
    let has_lucky_egg = {
        let knocked_out_pokemon = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
            .as_ref()
            .expect("Pokemon should be there if knocked out");
        has_tool(knocked_out_pokemon, CardId::B3148LuckyEgg)
    };
    if !has_lucky_egg || !is_opponent_attack {
        return;
    }

    debug!("Lucky Egg: Drawing cards until hand has 5");
    let draws_needed = 5usize.saturating_sub(state.hands[knocked_out_player].len());
    for _ in 0..draws_needed {
        if state.decks[knocked_out_player].cards.is_empty() {
            break;
        }
        state.maybe_draw_card(knocked_out_player);
    }
}

/// Electrical Cord: "If the [L] Pokémon this card is attached to is in the Active Spot and is
/// Knocked Out by damage from an attack..." move up to 2 of its Lightning Energy to Benched
/// Pokémon (1 each to the two lowest-index Benched Pokémon). Note this uses the raw
/// `is_from_active_attack` flag, so it fires even on a self-KO from one's own active attack.
///
/// The early returns below only exit this helper (not `on_knockout`), letting control fall
/// through to `apply_offload_pass`. That is behavior-preserving because every return path here
/// is gated on the holder being a Lightning Pokémon, and no Lightning Pokémon carries the
/// `MoveAllTypedEnergyToBenchOnKnockout` ability that Offload Pass requires — so Offload Pass
/// would be a no-op in these cases regardless.
fn apply_electrical_cord(
    state: &mut State,
    knocked_out_player: usize,
    knocked_out_idx: usize,
    is_from_active_attack: bool,
) {
    let has_electrical_cord = {
        let knocked_out_pokemon = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
            .as_ref()
            .expect("Pokemon should be there if knocked out");
        has_tool(knocked_out_pokemon, CardId::A3a065ElectricalCord)
            && state.pokemon_is_type(knocked_out_pokemon, EnergyType::Lightning)
    };
    if !has_electrical_cord {
        return;
    }
    // Only triggers if knocked out in active spot from an active attack
    if knocked_out_idx != 0 || !is_from_active_attack {
        return;
    }

    let copies = tool_count(
        state.in_play_pokemon[knocked_out_player][knocked_out_idx]
            .as_ref().expect("Knocked out Pokemon is still present"),
        CardId::A3a065ElectricalCord,
    );
    // Resolve the existing deterministic target policy, but remove Energy only when it has a
    // recipient. With fewer than two Benched Pokemon, the rest must remain for the KO discard.
    let bench_indices: Vec<_> = state.enumerate_bench_pokemon(knocked_out_player)
        .map(|(idx, _)| idx).take(2).collect();
    for _ in 0..copies {
        for &bench_idx in &bench_indices {
            let energy = {
                let holder = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
                    .as_mut().expect("Knocked out Pokemon is still present");
                holder.attached_energy.iter().position(|e| *e == EnergyType::Lightning)
                    .map(|pos| holder.attached_energy.swap_remove(pos))
            };
            let Some(energy) = energy else { return; };
            state.in_play_pokemon[knocked_out_player][bench_idx]
                .as_mut().expect("Collected Bench recipient is still present")
                .attached_energy.push(energy);
        }
    }
}

/// Passimian ex's Offload Pass: if this Pokémon is Knocked Out in the Active Spot by an
/// opponent's attack, move all of its typed Energy to 1 of your Benched Pokémon (your choice).
fn apply_offload_pass(
    state: &mut State,
    knocked_out_player: usize,
    knocked_out_idx: usize,
    is_opponent_attack: bool,
) {
    if !is_opponent_attack || knocked_out_idx != 0 {
        return;
    }

    let offload_energy = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
        .as_ref()
        .and_then(
            |pokemon| match get_in_play_ability_mechanic(state, pokemon) {
                Some(AbilityMechanic::MoveAllTypedEnergyToBenchOnKnockout { energy_type }) => {
                    Some(*energy_type)
                }
                _ => None,
            },
        );
    let Some(energy_type) = offload_energy else {
        return;
    };

    let bench_indices: Vec<usize> = state
        .enumerate_bench_pokemon(knocked_out_player)
        .map(|(idx, _)| idx)
        .collect();
    // With no Benched Pokémon there is nowhere to move the Energy (and the game is about to
    // end), so leave it to be discarded with this Pokémon.
    if bench_indices.is_empty() {
        return;
    }

    // Remove the Energy from the KO'd Pokémon first so it isn't sent to the discard
    // pile; the chosen Attach below re-attaches it to a Benched Pokémon.
    let moved = {
        let ko_pokemon = state.in_play_pokemon[knocked_out_player][knocked_out_idx]
            .as_mut()
            .expect("Pokemon should be there if knocked out");
        let before = ko_pokemon.attached_energy.len();
        ko_pokemon.attached_energy.retain(|&e| e != energy_type);
        (before - ko_pokemon.attached_energy.len()) as u32
    };
    if moved == 0 {
        return;
    }

    // One choice per Benched Pokémon; all of the Energy goes to the chosen one.
    // Pushed here (before promotion, which is inserted at the bottom of the stack)
    // so it resolves while the Bench is still intact.
    let choices = bench_indices
        .into_iter()
        .map(|idx| SimpleAction::Attach {
            attachments: vec![(moved, energy_type, idx)],
            is_turn_energy: false,
        })
        .collect::<Vec<_>>();
    state
        .move_generation_stack
        .push((knocked_out_player, choices));
}

pub(crate) fn on_attack_knockout(
    state: &mut State,
    attacking_ref: (usize, usize),
    knocked_out_player: usize,
    is_from_active_attack: bool,
) {
    if !is_from_active_attack || knocked_out_player == attacking_ref.0 {
        return;
    }

    // Resolved before taking the mutable borrow below, since the suppression check reads the board.
    let protects_self = state.in_play_pokemon[attacking_ref.0][attacking_ref.1]
        .as_ref()
        .is_some_and(|attacker| {
            has_in_play_ability_mechanic(
                state,
                attacker,
                &AbilityMechanic::ProtectSelfNextTurnAfterAttackKnockout,
            )
        });
    let Some(attacking_pokemon) = state.in_play_pokemon[attacking_ref.0][attacking_ref.1].as_mut()
    else {
        return;
    };
    if protects_self {
        attacking_pokemon.add_effect(CardEffect::PreventAllDamageAndEffects, 1);
    }

    // Lucky Mittens (B1 220): draw a card whenever the holder's attack knocks out one of the
    // opponent's Pokémon. The early return above already restricts this to genuine opponent
    // knockouts from an active attack.
    let mittens = tool_count(attacking_pokemon, CardId::B1220LuckyMittens);
    for _ in 0..mittens {
        debug!("Lucky Mittens: drawing a card for the attack knockout");
        state.maybe_draw_card(attacking_ref.0);
    }
}

// Test Colorless is wildcard when counting energy
#[cfg(test)]
mod tests {
    use crate::{card_ids::CardId, database::get_card_by_enum};

    use super::*;

    #[test]
    fn test_contains_energy() {
        let state = State::default();
        let fire_card = get_card_by_enum(CardId::A1033Charmander);
        let mut pokemon = to_playable_card(&fire_card, false);
        pokemon.attached_energy = vec![EnergyType::Fire, EnergyType::Fire, EnergyType::Fire];
        let cost = vec![EnergyType::Colorless, EnergyType::Fire];
        assert!(contains_energy(&pokemon, &cost, &state, 0));
    }

    #[test]
    fn test_get_attack_cost_with_increased_attack_cost_effect() {
        let mut state = State::default();
        let mut attacker = to_playable_card(&get_card_by_enum(CardId::A1001Bulbasaur), false);
        attacker.add_effect(CardEffect::IncreasedAttackCost { amount: 2 }, 1);
        state.in_play_pokemon[0][0] = Some(attacker);
        state.in_play_pokemon[1][0] = Some(to_playable_card(
            &get_card_by_enum(CardId::A1005Caterpie),
            false,
        ));

        let base_cost = vec![EnergyType::Grass];
        let modified = get_attack_cost(&base_cost, &state, 0);
        assert_eq!(
            modified,
            vec![
                EnergyType::Grass,
                EnergyType::Colorless,
                EnergyType::Colorless
            ]
        );
    }

    #[test]
    fn test_contains_energy_colorless() {
        let state = State::default();
        let fire_card = get_card_by_enum(CardId::A1033Charmander);
        let mut pokemon = to_playable_card(&fire_card, false);
        pokemon.attached_energy = vec![EnergyType::Fire, EnergyType::Fire, EnergyType::Water];
        let cost = vec![EnergyType::Colorless, EnergyType::Fire, EnergyType::Fire];
        assert!(contains_energy(&pokemon, &cost, &state, 0));
    }

    #[test]
    fn test_contains_energy_false_missing() {
        let state = State::default();
        let grass_card = get_card_by_enum(CardId::A1001Bulbasaur);
        let mut pokemon = to_playable_card(&grass_card, false);
        pokemon.attached_energy = vec![EnergyType::Grass, EnergyType::Grass, EnergyType::Fire];
        let cost = vec![EnergyType::Colorless, EnergyType::Fire, EnergyType::Water];
        assert!(!contains_energy(&pokemon, &cost, &state, 0));
    }

    #[test]
    fn test_contains_energy_double_colorless() {
        let state = State::default();
        let water_card = get_card_by_enum(CardId::A1053Squirtle);
        let mut pokemon = to_playable_card(&water_card, false);
        pokemon.attached_energy = vec![EnergyType::Water, EnergyType::Water, EnergyType::Fire];
        let cost = vec![EnergyType::Colorless, EnergyType::Colorless];
        assert!(contains_energy(&pokemon, &cost, &state, 0));
    }

    #[test]
    fn test_baby_pokemon_contain_energy() {
        let state = State::default();
        let baby_card = get_card_by_enum(CardId::A4032Magby);
        let mut pokemon = to_playable_card(&baby_card, false);
        pokemon.attached_energy = vec![];
        let cost = vec![];
        assert!(contains_energy(&pokemon, &cost, &state, 0));
    }

    #[test]
    fn test_can_play_support() {
        // Normal state should allow support cards
        let mut state = State::default();
        assert!(can_play_support(&state));

        // After playing a support, it should disallow
        state.has_played_support = true;
        assert!(!can_play_support(&state));

        // Reset state
        state.has_played_support = false;
        assert!(can_play_support(&state));

        // With Psyduck headache effect, it should disallow
        state.add_turn_effect(TurnEffect::NoSupportCards, 1);
        assert!(!can_play_support(&state));
    }

    #[test]
    fn test_giovanni_modifier() {
        // Create a basic state with attacking and defending Pokémon
        let mut state = State::default();

        // Set up attacker with a fixed damage attack
        let attacker = get_card_by_enum(CardId::A1001Bulbasaur);
        let played_attacker = to_playable_card(&attacker, false);
        state.in_play_pokemon[0][0] = Some(played_attacker);

        // Set up defender
        let defender = get_card_by_enum(CardId::A1033Charmander);
        let played_defender = to_playable_card(&defender, false);
        state.in_play_pokemon[1][0] = Some(played_defender);

        // Get base damage without Giovanni effect
        let attack = attacker.get_attacks()[0].clone();
        let base_damage = modify_damage(
            &state,
            (0, 0),
            (attack.fixed_damage, 1, 0),
            true,
            DamageModifierContext::default(),
        );

        // Add Giovanni effect
        state.add_turn_effect(TurnEffect::IncreasedDamage { amount: 10 }, 0);

        // Get damage with Giovanni effect
        let damage_with_giovanni = modify_damage(
            &state,
            (0, 0),
            (attack.fixed_damage, 1, 0),
            true,
            DamageModifierContext::default(),
        );

        // Verify Giovanni adds exactly 10 damage
        assert_eq!(
            damage_with_giovanni,
            base_damage + 10,
            "Giovanni should add exactly 10 damage to attacks"
        );
    }

    #[test]
    fn test_red_modifier_only_affects_ex() {
        let attacker_card = get_card_by_enum(CardId::A1001Bulbasaur);

        // Non-EX opponent should not receive extra damage
        let mut non_ex_state = State::default();
        non_ex_state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker_card, false));
        let non_ex_defender = get_card_by_enum(CardId::A1033Charmander);
        non_ex_state.in_play_pokemon[1][0] = Some(to_playable_card(&non_ex_defender, false));
        let base_damage_non_ex = modify_damage(
            &non_ex_state,
            (0, 0),
            (40, 1, 0),
            true,
            DamageModifierContext::default(),
        );
        non_ex_state.add_turn_effect(TurnEffect::IncreasedDamageAgainstEx { amount: 20 }, 0);
        let damage_with_red_vs_non_ex = modify_damage(
            &non_ex_state,
            (0, 0),
            (40, 1, 0),
            true,
            DamageModifierContext::default(),
        );
        assert_eq!(
            damage_with_red_vs_non_ex, base_damage_non_ex,
            "Red should not increase damage against non-EX Pokémon"
        );

        // EX opponent should receive the bonus damage
        let mut ex_state = State::default();
        ex_state.in_play_pokemon[0][0] = Some(to_playable_card(&attacker_card, false));
        let ex_defender = get_card_by_enum(CardId::A3122SolgaleoEx);
        ex_state.in_play_pokemon[1][0] = Some(to_playable_card(&ex_defender, false));
        let base_damage_ex = modify_damage(
            &ex_state,
            (0, 0),
            (40, 1, 0),
            true,
            DamageModifierContext::default(),
        );
        ex_state.add_turn_effect(TurnEffect::IncreasedDamageAgainstEx { amount: 20 }, 0);
        let damage_with_red_vs_ex = modify_damage(
            &ex_state,
            (0, 0),
            (40, 1, 0),
            true,
            DamageModifierContext::default(),
        );
        assert_eq!(
            damage_with_red_vs_ex,
            base_damage_ex + 20,
            "Red should add 20 damage against Pokémon ex"
        );
    }

    #[test]
    fn test_cosmoem_reduced_damage() {
        // Arrange
        let mut state = State::default();
        let attacker = get_card_by_enum(CardId::A3122SolgaleoEx);
        let played_attacker = to_playable_card(&attacker, false);
        state.in_play_pokemon[0][0] = Some(played_attacker);
        let defender = get_card_by_enum(CardId::A3086Cosmoem);
        let played_defender = to_playable_card(&defender, false);
        state.in_play_pokemon[1][0] = Some(played_defender);
        state.in_play_pokemon[1][0]
            .as_mut()
            .unwrap()
            .add_effect(crate::effects::CardEffect::ReducedDamage { amount: 50 }, 1);

        // Act
        let damage_with_stiffen = modify_damage(
            &state,
            (0, 0),
            (120, 1, 0),
            true,
            DamageModifierContext::default(),
        );

        // Assert
        assert_eq!(
            damage_with_stiffen, 70,
            "Cosmoem's Stiffen should reduce damage by exactly 50"
        );
    }

    #[test]
    fn test_normal_evolution_works() {
        // Ivysaur evolves from Bulbasaur
        let ivysaur = get_card_by_enum(CardId::A1002Ivysaur);
        let bulbasaur = to_playable_card(&get_card_by_enum(CardId::A1001Bulbasaur), false);

        assert!(
            can_evolve_into(&State::default(), &ivysaur, &bulbasaur),
            "Ivysaur should be able to evolve from Bulbasaur"
        );
    }

    #[test]
    fn test_normal_evolution_fails_wrong_pokemon() {
        // Charizard cannot evolve from Bulbasaur
        let charizard = get_card_by_enum(CardId::A1035Charizard);
        let bulbasaur = to_playable_card(&get_card_by_enum(CardId::A1001Bulbasaur), false);

        assert!(
            !can_evolve_into(&State::default(), &charizard, &bulbasaur),
            "Charizard should not be able to evolve from Bulbasaur"
        );
    }

    #[test]
    fn test_normal_eevee_can_evolve_into_vaporeon() {
        // Regular Eevee (not Eevee ex) should only evolve normally
        let vaporeon = get_card_by_enum(CardId::A1080Vaporeon);
        let normal_eevee = to_playable_card(&get_card_by_enum(CardId::A1206Eevee), false);

        // Normal Eevee CAN evolve into Vaporeon (normal evolution)
        assert!(
            can_evolve_into(&State::default(), &vaporeon, &normal_eevee),
            "Normal Eevee should be able to evolve into Vaporeon normally"
        );
    }

    #[test]
    fn test_eevee_ex_can_evolve_into_vaporeon() {
        // Eevee ex should be able to evolve into Vaporeon (which evolves from "Eevee")
        let vaporeon = get_card_by_enum(CardId::A1080Vaporeon);
        let eevee_ex = to_playable_card(&get_card_by_enum(CardId::A3b056EeveeEx), false);

        assert!(
            can_evolve_into(&State::default(), &vaporeon, &eevee_ex),
            "Eevee ex should be able to evolve into Vaporeon via Veevee 'volve ability"
        );
    }

    #[test]
    fn test_eevee_ex_cannot_evolve_into_charizard() {
        // Eevee ex should NOT be able to evolve into Charizard (doesn't evolve from "Eevee")
        let charizard = get_card_by_enum(CardId::A1035Charizard);
        let eevee_ex = to_playable_card(&get_card_by_enum(CardId::A3b056EeveeEx), false);

        assert!(
            !can_evolve_into(&State::default(), &charizard, &eevee_ex),
            "Eevee ex should not be able to evolve into Charizard"
        );
    }

    #[test]
    fn test_aerodactyl_can_evolve_from_old_amber() {
        // Aerodactyl (regular) should be able to evolve from Old Amber fossil
        let aerodactyl = get_card_by_enum(CardId::A1210Aerodactyl);
        let old_amber = to_playable_card(&get_card_by_enum(CardId::A1218OldAmber), false);

        assert!(
            can_evolve_into(&State::default(), &aerodactyl, &old_amber),
            "Aerodactyl should be able to evolve from Old Amber fossil"
        );
    }

    #[test]
    fn test_aerodactyl_ex_can_evolve_from_old_amber() {
        // Aerodactyl ex should be able to evolve from Old Amber fossil
        let aerodactyl_ex = get_card_by_enum(CardId::A1a046AerodactylEx);
        let old_amber = to_playable_card(&get_card_by_enum(CardId::A1218OldAmber), false);

        assert!(
            can_evolve_into(&State::default(), &aerodactyl_ex, &old_amber),
            "Aerodactyl ex should be able to evolve from Old Amber fossil"
        );
    }

    #[test]
    fn test_omanyte_can_evolve_from_helix_fossil() {
        // Omanyte should be able to evolve from Helix Fossil
        let omanyte = get_card_by_enum(CardId::A1081Omanyte);
        let helix_fossil = to_playable_card(&get_card_by_enum(CardId::A1216HelixFossil), false);

        assert!(
            can_evolve_into(&State::default(), &omanyte, &helix_fossil),
            "Omanyte should be able to evolve from Helix Fossil"
        );
    }

    #[test]
    fn test_kabuto_can_evolve_from_dome_fossil() {
        // Kabuto should be able to evolve from Dome Fossil
        let kabuto = get_card_by_enum(CardId::A1158Kabuto);
        let dome_fossil = to_playable_card(&get_card_by_enum(CardId::A1217DomeFossil), false);

        assert!(
            can_evolve_into(&State::default(), &kabuto, &dome_fossil),
            "Kabuto should be able to evolve from Dome Fossil"
        );
    }

    #[test]
    fn test_aerodactyl_cannot_evolve_from_wrong_fossil() {
        // Aerodactyl should NOT be able to evolve from Helix Fossil (only Old Amber)
        let aerodactyl = get_card_by_enum(CardId::A1210Aerodactyl);
        let helix_fossil = to_playable_card(&get_card_by_enum(CardId::A1216HelixFossil), false);

        assert!(
            !can_evolve_into(&State::default(), &aerodactyl, &helix_fossil),
            "Aerodactyl should not be able to evolve from Helix Fossil"
        );
    }
}

#[cfg(test)]
mod persistent_defender_damage_tests {
    //! kd's `persistent_defender_damage`, checked against `modify_damage` on the same board: equal wherever only
    //! persistent modifiers are in play, and different exactly where a temporary one is left out.
    use super::*;
    use crate::database::get_card_by_enum;
    use rand::{rngs::StdRng, SeedableRng};

    fn mon(id: CardId) -> PlayedCard {
        PlayedCard::from_id(id)
    }

    fn duel(defender: Vec<PlayedCard>, attacker: Vec<PlayedCard>) -> State {
        let mut state = State::default();
        state.set_board(defender, attacker);
        state
    }

    /// `persistent_defender_damage` of player 1's Active on player 0's Pokemon in `target` (the Active unless the
    /// attack only hits the Bench), and what `modify_damage` does to it on the same board, for an attack with
    /// `effect`.
    fn both_on(state: &State, base: u32, effect: Option<&str>, target: usize) -> ((f64, f64), f64) {
        let context = DamageModifierContext { attack_name: None, attack_effect: effect };
        let attacker = state.get_active(1);
        let defender = state.in_play_pokemon[0][target].as_ref().unwrap();
        (
            persistent_defender_damage(state, 1, attacker, 0, defender, base, context, hit(target)),
            modify_damage(state, (1, 0), (base, 0, target), true, context) as f64,
        )
    }

    /// An attack on the Active hits it as the Active; one on the Bench is Bench damage.
    fn hit(target: usize) -> DefenderHit {
        if target == 0 {
            DefenderHit::Active
        } else {
            DefenderHit::Benched
        }
    }

    fn both(defender: PlayedCard, attacker: PlayedCard, base: u32) -> ((f64, f64), f64) {
        both_on(&duel(vec![defender], vec![attacker]), base, None, 0)
    }

    #[test]
    fn weakness_adds_20_when_weak_and_nothing_when_not() {
        // Riolu is weak to Psychic: Mewtwo ex's 50 does 70.
        assert_eq!(both(mon(CardId::B3079Riolu), mon(CardId::A1129MewtwoEx), 50), ((70.0, 70.0), 70.0));
        // Treecko is weak to Fire, not Psychic.
        assert_eq!(both(mon(CardId::B3005Treecko), mon(CardId::A1129MewtwoEx), 50), ((50.0, 50.0), 50.0));
        // A Colorless attacker hits no Weakness.
        assert_eq!(both(mon(CardId::B3079Riolu), mon(CardId::B1180Pidgey), 30), ((30.0, 30.0), 30.0));
        // Bonsly has no Weakness.
        assert_eq!(both(mon(CardId::B3078Bonsly), mon(CardId::A1129MewtwoEx), 50), ((50.0, 50.0), 50.0));
        // 0 stays 0, Weakness or not.
        assert_eq!(both(mon(CardId::B3079Riolu), mon(CardId::A1129MewtwoEx), 0), ((0.0, 0.0), 0.0));
        // Double Type: Single Strike Urshifu is [F] and [D]; Espeon is weak to Darkness.
        assert_eq!(both(mon(CardId::B3a020Espeon), mon(CardId::B3113SingleStrikeUrshifu), 110), ((130.0, 130.0), 130.0));
    }

    #[test]
    fn bounded_field_doubles_except_for_a_mega_ex() {
        let bounded = |attacker: CardId| {
            let mut state = duel(vec![mon(CardId::B3079Riolu)], vec![mon(attacker)]);
            state.active_stadium = Some(get_card_by_enum(CardId::B3155BoundedField));
            both_on(&state, 50, None, 0)
        };
        assert_eq!(bounded(CardId::A1129MewtwoEx), ((100.0, 100.0), 100.0));
        // Mega Altaria ex is Psychic too, but a Mega ex: the usual +20.
        assert_eq!(bounded(CardId::B1102MegaAltariaEx), ((70.0, 70.0), 70.0));
    }

    #[test]
    fn solid_shell_takes_20_off_and_can_take_it_to_0() {
        let shuckle = || mon(CardId::A4021ShuckleEx);
        assert_eq!(both(shuckle(), mon(CardId::A1001Bulbasaur), 40), ((20.0, 20.0), 20.0));
        assert_eq!(both(shuckle(), mon(CardId::A1008Weedle), 20), ((0.0, 0.0), 0.0));
    }

    #[test]
    fn persistent_tools_count() {
        // Heavy Helmet on a Retreat Cost 3 Pokemon: -20.
        let snorlax = mon(CardId::B3b055Snorlax).with_tool(get_card_by_enum(CardId::B1219HeavyHelmet));
        assert_eq!(both(snorlax, mon(CardId::A1001Bulbasaur), 40), ((20.0, 20.0), 20.0));
        // Steel Apron on a Metal Pokemon: -10.
        let skarmory = mon(CardId::A2111Skarmory).with_tool(get_card_by_enum(CardId::A4153SteelApron));
        assert_eq!(both(skarmory, mon(CardId::A1001Bulbasaur), 40), ((30.0, 30.0), 30.0));
    }

    #[test]
    fn safeguard_prevents_damage_from_an_ex_only() {
        assert_eq!(both(mon(CardId::A3066Oricorio), mon(CardId::A1129MewtwoEx), 50), ((0.0, 0.0), 0.0));
        assert_eq!(both(mon(CardId::A3066Oricorio), mon(CardId::B1180Pidgey), 30), ((30.0, 30.0), 30.0));
        // A Mega evolution is an ex.
        assert_eq!(both(mon(CardId::A3066Oricorio), mon(CardId::B1102MegaAltariaEx), 40), ((0.0, 0.0), 0.0));
    }

    #[test]
    fn intimidating_fang_comes_off_before_weakness() {
        // Luxray is weak to Fighting: 30 - 20 = 10 before Weakness adds 20.
        assert_eq!(both(mon(CardId::A3a015Luxray), mon(CardId::B3079Riolu), 30), ((30.0, 30.0), 30.0));
        // 10 - 20 is cut to 0, and an attack cut to 0 takes no Weakness (rules/05 #11, Oct 19; this used to give 20).
        assert_eq!(both(mon(CardId::A3a015Luxray), mon(CardId::B3079Riolu), 10), ((0.0, 0.0), 0.0));
    }

    #[test]
    fn conditional_abilities_count_on_todays_board() {
        // Thick Fat-style typed reduction: Piloswine takes -20 from [R] or [W] attackers only.
        assert_eq!(both(mon(CardId::A2032Piloswine), mon(CardId::A1033Charmander), 40), ((20.0, 20.0), 20.0));
        assert_eq!(both(mon(CardId::A2032Piloswine), mon(CardId::A1001Bulbasaur), 40), ((40.0, 40.0), 40.0));
        // Resilience Link: Raichu takes -30 while its owner has Arceus in play.
        let raichu = |bench: Vec<PlayedCard>| {
            let mut mine = vec![mon(CardId::A2a026Raichu)];
            mine.extend(bench);
            both_on(&duel(mine, vec![mon(CardId::A1001Bulbasaur)]), 60, None, 0)
        };
        assert_eq!(raichu(vec![mon(CardId::A2a071ArceusEx)]), ((30.0, 30.0), 30.0));
        assert_eq!(raichu(vec![]), ((60.0, 60.0), 60.0));
        // Coordinated Unit: Falinks takes -20 with another Falinks in play.
        let falinks = |pair: bool| {
            let mine = if pair { vec![mon(CardId::B2092Falinks), mon(CardId::B2092Falinks)] } else { vec![mon(CardId::B2092Falinks)] };
            both_on(&duel(mine, vec![mon(CardId::A1001Bulbasaur)]), 40, None, 0)
        };
        assert_eq!(falinks(true), ((20.0, 20.0), 20.0));
        assert_eq!(falinks(false), ((40.0, 40.0), 40.0));
        // GUARD (a teammate's Ability): -10 for every Pokemon while a non-GUARD Unown is in play.
        let guarded = |check: bool| {
            let mut mine = vec![mon(CardId::B3005Treecko), mon(CardId::A4084Unown)];
            if check {
                mine.push(mon(CardId::A2a034Unown));
            }
            both_on(&duel(mine, vec![mon(CardId::A1001Bulbasaur)]), 40, None, 0)
        };
        assert_eq!(guarded(true), ((30.0, 30.0), 30.0));
        assert_eq!(guarded(false), ((40.0, 40.0), 40.0));
    }

    #[test]
    fn metal_scrum_counts_once_on_todays_board() {
        // Metal Scrum (Melmetal C1 097 / C1 150, a teammate's Ability or the defender's own): -20 for each [M] Pokemon
        // while a Melmetal is in play, once however many there are, and nothing while switched off.
        let scrum = |mine: Vec<PlayedCard>| both_on(&duel(mine, vec![mon(CardId::A1001Bulbasaur)]), 40, None, 0);
        let off = || {
            let mut melmetal = mon(CardId::C1097Melmetal);
            melmetal.add_effect(CardEffect::NoAbilities, 1);
            melmetal
        };
        assert_eq!(scrum(vec![mon(CardId::A2111Skarmory), mon(CardId::C1097Melmetal)]), ((20.0, 20.0), 20.0));
        assert_eq!(scrum(vec![mon(CardId::C1097Melmetal)]), ((20.0, 20.0), 20.0));
        assert_eq!(
            scrum(vec![mon(CardId::A2111Skarmory), mon(CardId::C1097Melmetal), mon(CardId::C1150Melmetal)]),
            ((20.0, 20.0), 20.0)
        );
        assert_eq!(scrum(vec![mon(CardId::B3005Treecko), mon(CardId::C1097Melmetal)]), ((40.0, 40.0), 40.0));
        assert_eq!(scrum(vec![mon(CardId::A2111Skarmory), off()]), ((40.0, 40.0), 40.0));
    }

    #[test]
    fn eviolite_counts_on_a_basic_or_a_fossil() {
        // Eviolite (C1 123): -20 on a Basic, a Fossil played as one included (get_stage), Active or Benched; nothing on a
        // Stage 1 or a Stage 2, or against an attack that ignores effects on the opponent's Active.
        let on = |id: CardId| mon(id).with_tool(get_card_by_enum(CardId::C1123Eviolite));
        // Squirtle and the Fossil aren't weak to Fire: 40 - 20. Bulbasaur is: 40 + 20 - 20, the cut after Weakness.
        assert_eq!(both(on(CardId::A1053Squirtle), mon(CardId::A1033Charmander), 40), ((20.0, 20.0), 20.0));
        assert_eq!(both(on(CardId::A1216HelixFossil), mon(CardId::A1033Charmander), 40), ((20.0, 20.0), 20.0));
        assert_eq!(both(on(CardId::A1001Bulbasaur), mon(CardId::A1033Charmander), 40), ((40.0, 40.0), 40.0));
        // Ivysaur (Stage 1) and Venusaur (Stage 2) aren't weak to Lightning: the full 40.
        assert_eq!(both(on(CardId::A1002Ivysaur), mon(CardId::A1094Pikachu), 40), ((40.0, 40.0), 40.0));
        assert_eq!(both(on(CardId::A1003Venusaur), mon(CardId::A1094Pikachu), 40), ((40.0, 40.0), 40.0));
        // Heatmor's Tongue Whip (30 to a Benched Pokemon) on a Benched Squirtle: 10.
        let state = duel(vec![mon(CardId::A1001Bulbasaur), on(CardId::A1053Squirtle)], vec![mon(CardId::B1044Heatmor)]);
        assert_eq!(both_on(&state, 30, None, 1), ((10.0, 10.0), 10.0));
        // Brick Break's text ignores effects on the opponent's Active: the full 30.
        let state = duel(vec![on(CardId::A1053Squirtle)], vec![mon(CardId::B3086Sawk)]);
        assert_eq!(both_on(&state, 30, Some(DAMAGE_UNAFFECTED_BY_OPPONENT_ACTIVE_EFFECTS_EFFECT), 0), ((30.0, 30.0), 30.0));
    }

    #[test]
    fn ice_face_counts_for_the_first_hit_only() {
        assert_eq!(both(mon(CardId::B1080Eiscue), mon(CardId::A1001Bulbasaur), 60), ((20.0, 60.0), 20.0));
        let damaged = mon(CardId::B1080Eiscue).with_remaining_hp(70);
        assert_eq!(both(damaged, mon(CardId::A1001Bulbasaur), 60), ((60.0, 60.0), 60.0));
        // A first hit that Ice Face absorbs leaves it at full HP, so every hit is absorbed.
        assert_eq!(both(mon(CardId::B1080Eiscue), mon(CardId::A1001Bulbasaur), 40), ((0.0, 0.0), 0.0));
    }

    #[test]
    fn disguise_prevents_the_first_hit_until_used() {
        assert_eq!(both(mon(CardId::B2073MimikyuEx), mon(CardId::A1001Bulbasaur), 40).0, (0.0, 40.0));
        let mut used = mon(CardId::B2073MimikyuEx);
        used.prevent_first_attack_damage_used = true;
        assert_eq!(both(used, mon(CardId::A1001Bulbasaur), 40), ((40.0, 40.0), 40.0));
        // The engine applies Disguise in handle_damage_only: two 40-damage attacks take 0, then 40.
        let mut state = duel(vec![mon(CardId::B2073MimikyuEx)], vec![mon(CardId::A1001Bulbasaur)]);
        let hp = |state: &State| state.get_active(0).get_remaining_hp();
        let full = hp(&state);
        handle_damage_only(&mut state, (1, 0), &[(40, 0, 0)], true, DamageModifierContext::default());
        assert_eq!(full - hp(&state), 0);
        handle_damage_only(&mut state, (1, 0), &[(40, 0, 0)], true, DamageModifierContext::default());
        assert_eq!(full - hp(&state), 40);
    }

    #[test]
    fn coin_flip_abilities_are_priced_in_expectation() {
        // Celestial Blessing: heads prevents the damage.
        assert_eq!(both(mon(CardId::A4080Togekiss), mon(CardId::A1001Bulbasaur), 40).0, (20.0, 20.0));
        // Guarded Grill: heads takes -100 from the damage after Weakness and the other modifiers (Bastiodon is weak to
        // Fire): 40 + 20 = 60, tails 60, heads 0, so 30 on average.
        assert_eq!(both(mon(CardId::A2114Bastiodon), mon(CardId::A1033Charmander), 40).0, (30.0, 30.0));
    }

    /// The engine's order (rules/02, step 4; rules/09, "Open engine bugs", repaired Sept 30): Guarded Grill's -100 on
    /// heads comes off the damage after Weakness and Bounded Field, as every defender-side effect does. kd prices the
    /// same: `persistent_defender_damage` takes the heads cut off the damage after the rest of the pipeline, not off
    /// `base_damage`, so the last line here is `(engine, engine)`.
    #[test]
    fn guarded_grill_under_bounded_field_comes_off_after_weakness() {
        // Charmeleon's Fire Claws (60) into Bastiodon (160 HP, weak to Fire) under Bounded Field. By the rules:
        // tails 60 x2 = 120, heads 120 - 100 = 20, so 70 on average. Before the repair: heads 60 - 100 = 0, so 60.
        let charmeleon = mon(CardId::A1034Charmeleon).with_energy(vec![EnergyType::Fire; 3]);
        let mut state = duel(vec![mon(CardId::A2114Bastiodon)], vec![charmeleon]);
        state.active_stadium = Some(get_card_by_enum(CardId::B3155BoundedField));
        state.current_player = 1;
        state.turn_count = 5;
        let fire_claws = state
            .generate_possible_actions()
            .1
            .into_iter()
            .find(|action| matches!(&action.action, SimpleAction::Attack(attack) if attack.title == "Fire Claws"))
            .expect("Fire Claws is playable");
        let (probabilities, mutations) = crate::actions::forecast_action(&state, &fire_claws).into_branches();
        let engine: f64 = probabilities
            .iter()
            .zip(mutations)
            .map(|(probability, mutate)| {
                let mut branch = state.clone();
                mutate(&mut StdRng::seed_from_u64(20_000_000_001), &mut branch, &fire_claws);
                probability * (160 - branch.get_active(0).get_remaining_hp()) as f64
            })
            .sum();
        assert_eq!(engine, 70.0, "Guarded Grill's cut must come off after Weakness (rules/02, step 4)");
        assert_eq!(both_on(&state, 60, None, 0).0, (engine, engine), "kd must price Guarded Grill's cut after Weakness, as the engine does");
    }

    /// The engine's behaviour (rules/09, "Open engine bugs", repaired Sept 30): a direct-damage attack's damage lands
    /// through a queued choice, and the defender's coin-flip Ability flips for it as for any damage done by an attack.
    /// kd prices the same: `persistent_defender_damage` has no direct-damage exception, so the last line here is
    /// `(engine, engine)`.
    #[test]
    fn a_direct_damage_snipe_on_togekiss_flips_celestial_blessing() {
        // Heatmor's Tongue Whip (30 to a Benched Pokemon) on a benched Togekiss (Celestial Blessing: heads prevents).
        let heatmor = mon(CardId::B1044Heatmor).with_energy(vec![EnergyType::Fire]);
        let mut state = duel(vec![mon(CardId::A1001Bulbasaur), mon(CardId::A4080Togekiss)], vec![heatmor]);
        state.current_player = 1;
        state.turn_count = 5;
        let tongue_whip = state
            .generate_possible_actions()
            .1
            .into_iter()
            .find(|action| matches!(&action.action, SimpleAction::Attack(attack) if attack.title == "Tongue Whip"))
            .expect("Tongue Whip is playable");
        let effect = match &tongue_whip.action {
            SimpleAction::Attack(attack) => attack.effect.clone(),
            _ => None,
        };
        let mut rng = StdRng::seed_from_u64(20_000_000_002);
        let (probabilities, mutations) = crate::actions::forecast_action(&state, &tongue_whip).into_branches();
        let mut engine = 0.0;
        for (probability, mutate) in probabilities.iter().zip(mutations) {
            let mut branch = state.clone();
            mutate(&mut rng, &mut branch, &tongue_whip);
            // The snipe at Togekiss (Bench slot 1), in either queued form.
            let snipe = branch
                .generate_possible_actions()
                .1
                .into_iter()
                .find(|action| match &action.action {
                    SimpleAction::ApplyDamage { targets, .. } => targets[0].2 == 1,
                    SimpleAction::ApplyQueuedAttackDamage { targets, .. } => targets[0].2 == 1,
                    _ => false,
                })
                .expect("the snipe at Togekiss is offered");
            let (snipe_probabilities, snipe_mutations) =
                crate::actions::forecast_action(&branch, &snipe).into_branches();
            for (snipe_probability, mutate) in snipe_probabilities.iter().zip(snipe_mutations) {
                let mut after = branch.clone();
                mutate(&mut rng, &mut after, &snipe);
                let togekiss = after.in_play_pokemon[0][1].as_ref().expect("Togekiss survives 30");
                engine += probability * snipe_probability * (140 - togekiss.get_remaining_hp()) as f64;
            }
        }
        assert_eq!(engine, 15.0, "Celestial Blessing must flip for direct damage from an attack (rules/09)");
        assert_eq!(both_on(&state, 30, effect.as_deref(), 1).0, (engine, engine), "kd must price the coin for direct damage, as the engine does");
    }

    #[test]
    fn the_attacks_own_text_is_honoured() {
        // Quick Straight isn't affected by Weakness: Luxray (weak to Fighting) takes 50 - 20 (Fang).
        let straight = "This attack's damage isn't affected by Weakness.";
        let state = duel(vec![mon(CardId::A3a015Luxray)], vec![mon(CardId::B1124HitmonchanEx)]);
        assert_eq!(both_on(&state, 50, Some(straight), 0), ((30.0, 30.0), 30.0));
        // Chakra Fist ignores effects on the opponent's Active: Safeguard is bypassed, Weakness isn't.
        let chakra = "If this Pokémon has any [P] Energy attached, this attack does 40 more damage. This attack's damage isn't affected by any effects on your opponent's Active Pokémon.";
        let state = duel(vec![mon(CardId::A3066Oricorio)], vec![mon(CardId::PB029MegaMedichamEx)]);
        assert_eq!(both_on(&state, 100, Some(chakra), 0), ((120.0, 120.0), 120.0));
        // Swift ignores both: Solid Shell and the coin flip are bypassed.
        let swift = "This attack's damage isn't affected by Weakness or by any effects on your opponent's Active Pokémon.";
        let state = duel(vec![mon(CardId::A4021ShuckleEx)], vec![mon(CardId::B4032Staryu)]);
        assert_eq!(both_on(&state, 20, Some(swift), 0), ((20.0, 20.0), 20.0));
        let state = duel(vec![mon(CardId::A4080Togekiss)], vec![mon(CardId::B4032Staryu)]);
        assert_eq!(both_on(&state, 20, Some(swift), 0).0, (20.0, 20.0));
    }

    #[test]
    fn bench_damage_is_priced_as_the_engine_prices_it() {
        let heatmor = || vec![mon(CardId::B1044Heatmor)];
        // Heatmor's Tongue Whip (30 to a Benched Pokemon) on a benched Vespiquen ex, weak to Fire: 30, not 50.
        let state = duel(vec![mon(CardId::A1001Bulbasaur), mon(CardId::B4011VespiquenEx)], heatmor());
        assert_eq!(both_on(&state, 30, None, 1), ((30.0, 30.0), 30.0));
        // Protective Poncho and Shell Shield prevent Bench damage.
        let poncho = mon(CardId::B4011VespiquenEx).with_tool(get_card_by_enum(CardId::B2147ProtectivePoncho));
        let state = duel(vec![mon(CardId::A1001Bulbasaur), poncho], heatmor());
        assert_eq!(both_on(&state, 30, None, 1), ((0.0, 0.0), 0.0));
        let state = duel(vec![mon(CardId::A1001Bulbasaur), mon(CardId::B1a018Wartortle)], heatmor());
        assert_eq!(both_on(&state, 30, None, 1), ((0.0, 0.0), 0.0));
        // So does Sunken Temple, for every Benched Pokemon; the Active still takes its damage.
        let mut state = duel(vec![mon(CardId::A1001Bulbasaur), mon(CardId::B4011VespiquenEx)], heatmor());
        state.active_stadium = Some(get_card_by_enum(CardId::C2088SunkenTemple));
        assert_eq!(both_on(&state, 30, None, 1), ((0.0, 0.0), 0.0));
        assert_eq!(both_on(&state, 10, None, 0), ((30.0, 30.0), 30.0));
        // Intimidating Fang works from the Active Spot: a benched Luxray's does nothing, an Active Luxray's cuts the
        // damage to a benched Pokemon.
        let state = duel(vec![mon(CardId::A1001Bulbasaur), mon(CardId::A3a015Luxray)], heatmor());
        assert_eq!(both_on(&state, 30, None, 1), ((30.0, 30.0), 30.0));
        let state = duel(vec![mon(CardId::A3a015Luxray), mon(CardId::B4011VespiquenEx)], heatmor());
        assert_eq!(both_on(&state, 30, None, 1), ((10.0, 10.0), 10.0));
    }

    #[test]
    fn temporary_effects_are_left_out() {
        // NoWeakness and ReducedDamage from an attack last one turn: modify_damage applies them, kd doesn't.
        let mut riolu = mon(CardId::B3079Riolu);
        riolu.add_effect(CardEffect::NoWeakness, 1);
        riolu.add_effect(CardEffect::ReducedDamage { amount: 20 }, 1);
        assert_eq!(both(riolu, mon(CardId::A1129MewtwoEx), 50), ((70.0, 70.0), 30.0));
        // A stored ReduceDamageFromAttacks (an attack's, not an Ability's) is left out too.
        let mut treecko = mon(CardId::B3005Treecko);
        treecko.add_effect(CardEffect::ReduceDamageFromAttacks { amount: 20 }, 1);
        assert_eq!(both(treecko, mon(CardId::A1129MewtwoEx), 50), ((50.0, 50.0), 30.0));
        // Metal Core Barrier discards itself at the end of the opponent's turn.
        let skarmory =
            mon(CardId::A2111Skarmory).with_tool(get_card_by_enum(CardId::B2148MetalCoreBarrier));
        assert_eq!(both(skarmory, mon(CardId::A1001Bulbasaur), 40), ((40.0, 40.0), 0.0));
    }
}

#[cfg(test)]
mod temporary_defender_reduction_tests {
    //! kt's switch 1 hooks. For the current turn, `temporary_defender_reduction` is what `modify_damage` subtracts
    //! at its temporary stages; for a later turn it keeps only what is still live then.
    use super::*;
    use crate::database::get_card_by_enum;

    fn mon(id: CardId) -> PlayedCard {
        PlayedCard::from_id(id)
    }

    /// Player 0 defends with `defender` as its Active; player 1 attacks with `attacker` and is to move.
    fn duel(defender: PlayedCard, attacker: PlayedCard) -> State {
        let mut state = State::default();
        state.set_board(vec![defender], vec![attacker]);
        state.turn_count = 5;
        state.current_player = 1;
        state
    }

    const PLAIN: DamageModifierContext<'static> = DamageModifierContext { attack_name: None, attack_effect: None };

    fn temporary_on(state: &State, turn: u32) -> u32 {
        temporary_defender_reduction(state, 0, state.get_active(0), state.get_active(1), PLAIN, turn)
    }

    /// The hook for the current turn, `modify_damage`'s own temporary stages, and what `modify_damage` takes off
    /// `base` in all (no Weakness and no other modifier on these boards).
    fn pinned(state: &State, base: u32) -> (u32, u32, u32) {
        let stages = finite_damage_reductions(state, (1, 0), (0, 0), true, false);
        (
            temporary_on(state, state.turn_count as u32),
            stages.card_effect + stages.turn_effect + stages.metal_core_barrier,
            base - modify_damage(state, (1, 0), (base, 0, 0), true, PLAIN),
        )
    }

    fn blue(state: &mut State, only_from_ex: bool, scope: DamageReductionScope) {
        state.add_turn_effect(
            TurnEffect::ReducedDamageForTarget { amount: 20, player: 0, scope, only_from_ex },
            1,
        );
    }

    #[test]
    fn for_the_current_turn_it_is_what_modify_damage_subtracts() {
        // Nothing temporary: 0.
        let state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        assert_eq!(pinned(&state, 30), (0, 0, 0));
        // A ReducedDamage card effect on the defender (Stiffen's kind).
        let mut bulbasaur = mon(CardId::A1001Bulbasaur);
        bulbasaur.add_effect(CardEffect::ReducedDamage { amount: 20 }, 1);
        assert_eq!(pinned(&duel(bulbasaur.clone(), mon(CardId::B1180Pidgey)), 30), (20, 20, 20));
        // ReducedDamageFromEx: against an ex only.
        let mut shielded = mon(CardId::A1001Bulbasaur);
        shielded.add_effect(CardEffect::ReducedDamageFromEx { amount: 30 }, 1);
        assert_eq!(pinned(&duel(shielded.clone(), mon(CardId::A1129MewtwoEx)), 50), (30, 30, 30));
        assert_eq!(pinned(&duel(shielded, mon(CardId::B1180Pidgey)), 30), (0, 0, 0));
        // A turn effect on all the defender's Pokemon (Blue), and one only against an ex.
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        blue(&mut state, false, DamageReductionScope::AllPokemon);
        assert_eq!(pinned(&state, 30), (20, 20, 20));
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        blue(&mut state, true, DamageReductionScope::AllPokemon);
        assert_eq!(pinned(&state, 30), (0, 0, 0));
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::A1129MewtwoEx));
        blue(&mut state, true, DamageReductionScope::AllPokemon);
        assert_eq!(pinned(&state, 50), (20, 20, 20));
        // A named scope (Jasmine's kind) covers only the names it lists.
        let skarmory_only = || DamageReductionScope::NamedPokemon(vec!["Skarmory".to_string()]);
        let mut state = duel(mon(CardId::A2111Skarmory), mon(CardId::B1180Pidgey));
        blue(&mut state, false, skarmory_only());
        assert_eq!(pinned(&state, 30), (20, 20, 20));
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        blue(&mut state, false, skarmory_only());
        assert_eq!(pinned(&state, 30), (0, 0, 0));
        // A turn effect for one type of the defender's.
        let metal = TurnEffect::ReducedDamageForType { amount: 10, energy_type: EnergyType::Metal, player: 0 };
        let mut state = duel(mon(CardId::A2111Skarmory), mon(CardId::B1180Pidgey));
        state.add_turn_effect(metal.clone(), 1);
        assert_eq!(pinned(&state, 30), (10, 10, 10));
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        state.add_turn_effect(metal, 1);
        assert_eq!(pinned(&state, 30), (0, 0, 0));
        // Metal Core Barrier, on a [M] holder only.
        let barrier = || get_card_by_enum(CardId::B2148MetalCoreBarrier);
        let state = duel(mon(CardId::A2111Skarmory).with_tool(barrier()), mon(CardId::B1180Pidgey));
        assert_eq!(pinned(&state, 60), (50, 50, 50));
        let state = duel(mon(CardId::A1001Bulbasaur).with_tool(barrier()), mon(CardId::B1180Pidgey));
        assert_eq!(pinned(&state, 30), (0, 0, 0));
        // Everything at once adds up, floored at 0 in modify_damage only.
        let mut skarmory = mon(CardId::A2111Skarmory).with_tool(barrier());
        skarmory.add_effect(CardEffect::ReducedDamage { amount: 20 }, 1);
        let mut state = duel(skarmory, mon(CardId::B1180Pidgey));
        blue(&mut state, false, DamageReductionScope::AllPokemon);
        assert_eq!(pinned(&state, 100), (90, 90, 90));
    }

    #[test]
    fn a_later_turn_keeps_only_what_is_still_live() {
        // A card effect with 1 turn left is live this turn and the next, not after.
        let mut bulbasaur = mon(CardId::A1001Bulbasaur);
        bulbasaur.add_effect(CardEffect::ReducedDamage { amount: 20 }, 1);
        let state = duel(bulbasaur, mon(CardId::B1180Pidgey));
        assert_eq!((temporary_on(&state, 5), temporary_on(&state, 6), temporary_on(&state, 7)), (20, 20, 0));
        // A turn effect registered for this turn and the next (Blue, Jasmine, Cheren).
        let mut state = duel(mon(CardId::A1001Bulbasaur), mon(CardId::B1180Pidgey));
        blue(&mut state, false, DamageReductionScope::AllPokemon);
        assert_eq!((temporary_on(&state, 5), temporary_on(&state, 6), temporary_on(&state, 7)), (20, 20, 0));
        // Metal Core Barrier: the holder's opponent's next turn only. The attacker to move: this turn.
        let barrier_state = |to_move: usize| {
            let mut state = duel(
                mon(CardId::A2111Skarmory).with_tool(get_card_by_enum(CardId::B2148MetalCoreBarrier)),
                mon(CardId::B1180Pidgey),
            );
            state.current_player = to_move;
            state
        };
        let state = barrier_state(1);
        assert_eq!((temporary_on(&state, 5), temporary_on(&state, 6), temporary_on(&state, 7)), (50, 0, 0));
        // The holder to move: the opponent's turn after this one.
        let state = barrier_state(0);
        assert_eq!((temporary_on(&state, 5), temporary_on(&state, 6), temporary_on(&state, 7)), (0, 50, 0));
        // A turn past the u8 turn counter reads no turn effect and no card effect.
        assert_eq!(temporary_on(&state, 400), 0);
    }

    #[test]
    fn an_attack_that_ignores_the_defenders_effects_gets_no_cut() {
        let ignores = DamageModifierContext {
            attack_name: None,
            attack_effect: Some(DAMAGE_UNAFFECTED_BY_OPPONENT_ACTIVE_EFFECTS_EFFECT),
        };
        let mut skarmory = mon(CardId::A2111Skarmory).with_tool(get_card_by_enum(CardId::B2148MetalCoreBarrier));
        skarmory.add_effect(CardEffect::ReducedDamage { amount: 20 }, 1);
        let mut state = duel(skarmory, mon(CardId::B1180Pidgey));
        blue(&mut state, false, DamageReductionScope::AllPokemon);
        assert_eq!(temporary_defender_reduction(&state, 0, state.get_active(0), state.get_active(1), ignores, 5), 0);
        assert_eq!(modify_damage(&state, (1, 0), (100, 0, 0), true, ignores), 100);
        let apron = mon(CardId::A2111Skarmory).with_tool(get_card_by_enum(CardId::A4153SteelApron));
        let state = duel(apron, mon(CardId::B1180Pidgey));
        assert_eq!(permanent_tool_reduction(&state, 0, state.get_active(0), ignores), 0);
        assert_eq!(permanent_tool_reduction(&state, 0, state.get_active(0), PLAIN), 10);
        let eviolite = mon(CardId::A1001Bulbasaur).with_tool(get_card_by_enum(CardId::C1123Eviolite));
        let state = duel(eviolite, mon(CardId::B1180Pidgey));
        assert_eq!(permanent_tool_reduction(&state, 0, state.get_active(0), ignores), 0);
        assert_eq!(permanent_tool_reduction(&state, 0, state.get_active(0), PLAIN), 20);
    }

    #[test]
    fn the_lasting_tools_are_what_persistent_defender_damage_takes_off() {
        let lasting = |defender: PlayedCard, base: u32| {
            let state = duel(defender, mon(CardId::A1001Bulbasaur));
            let (defender, attacker) = (state.get_active(0), state.get_active(1));
            let (first, _) = persistent_defender_damage(&state, 1, attacker, 0, defender, base, PLAIN, DefenderHit::Active);
            (permanent_tool_reduction(&state, 0, defender, PLAIN), base - first as u32)
        };
        // Heavy Helmet on a Retreat Cost 3 Pokemon: 20; on a Retreat Cost 1 Pokemon: 0.
        let helmet = || get_card_by_enum(CardId::B1219HeavyHelmet);
        assert_eq!(lasting(mon(CardId::B3b055Snorlax).with_tool(helmet()), 40), (20, 20));
        assert_eq!(lasting(mon(CardId::A2111Skarmory).with_tool(helmet()), 40), (0, 0));
        // Steel Apron on a Metal Pokemon: 10; on a Grass one: 0.
        let apron = || get_card_by_enum(CardId::A4153SteelApron);
        assert_eq!(lasting(mon(CardId::A2111Skarmory).with_tool(apron()), 40), (10, 10));
        assert_eq!(lasting(mon(CardId::B3b055Snorlax).with_tool(apron()), 40), (0, 0));
        // Eviolite on a Basic, a Fossil included: 20; on a Stage 1 or a Stage 2: 0. None of them is weak to Grass.
        let eviolite = || get_card_by_enum(CardId::C1123Eviolite);
        assert_eq!(lasting(mon(CardId::A1094Pikachu).with_tool(eviolite()), 40), (20, 20));
        assert_eq!(lasting(mon(CardId::A1216HelixFossil).with_tool(eviolite()), 30), (20, 20));
        assert_eq!(lasting(mon(CardId::A1095Raichu).with_tool(eviolite()), 40), (0, 0));
        assert_eq!(lasting(mon(CardId::A1003Venusaur).with_tool(eviolite()), 40), (0, 0));
        // Metal Core Barrier is temporary, not lasting; no Tool is 0.
        let barrier = get_card_by_enum(CardId::B2148MetalCoreBarrier);
        assert_eq!(lasting(mon(CardId::A2111Skarmory).with_tool(barrier), 40), (0, 0));
        assert_eq!(lasting(mon(CardId::A2111Skarmory), 40), (0, 0));
    }
}

#[cfg(test)]
mod attack_cut_to_zero_and_hit_back_tests {
    //! rules/05 #11, settled Oct 19 by two recorded rules tests (rules/02 sections 1-3):
    //! - Growl_weakness_test: under Growl's -20, Pheromosa's Jump Blues (20, plus 20 to a Benched Pokemon) did 0 to the
    //!   Grass-weak Active Cubone and 0 to the Benched Hariyama; a Flop (30) under the same -20 did 30 (30 - 20 + 20).
    //! - Boundedfield_hitback_test: with Bounded Field in play, Alolan Sandslash's Spike Armor hit back for "Weakness 80"
    //!   on the Water-weak Heatran (40 x 2), after Heatran's attack had knocked Sandslash out.
    use super::*;
    use crate::database::get_card_by_enum;

    fn mon(id: CardId) -> PlayedCard {
        PlayedCard::from_id(id)
    }

    const PLAIN: DamageModifierContext<'static> = DamageModifierContext { attack_name: None, attack_effect: None };

    /// Player 1's Grass Pheromosa attacks under Growl's -20; player 0 has the Grass-weak Cubone Active and Hariyama
    /// (weak to Psychic) on the Bench.
    fn growled() -> State {
        let mut pheromosa = mon(CardId::A3a007Pheromosa);
        pheromosa.add_effect(CardEffect::ReducedAttackDamage { amount: 20 }, 1);
        let mut state = State::default();
        state.set_board(vec![mon(CardId::A3089Cubone), mon(CardId::A3091Hariyama)], vec![pheromosa]);
        state
    }

    #[test]
    fn an_attack_cut_to_zero_does_no_damage_and_takes_no_weakness() {
        let state = growled();
        // Jump Blues 20 - 20 = 0 on the Active: 0, not the 20 that Weakness used to add.
        assert_eq!(modify_damage(&state, (1, 0), (20, 0, 0), true, PLAIN), 0);
        // A cut that leaves damage still takes Weakness: 30 - 20 + 20 = 30 (the recording's Flop).
        assert_eq!(modify_damage(&state, (1, 0), (30, 0, 0), true, PLAIN), 30);
    }

    #[test]
    fn growl_cuts_bench_damage_too() {
        let state = growled();
        // Jump Blues's 20 to the Benched Hariyama: 0 under Growl.
        assert_eq!(modify_damage(&state, (1, 0), (20, 0, 1), true, PLAIN), 0);
        // A bigger Bench hit only loses the 20 (no Weakness on the Bench): 30 - 20 = 10.
        assert_eq!(modify_damage(&state, (1, 0), (30, 0, 1), true, PLAIN), 10);
    }

    #[test]
    fn a_defender_side_plus_x_is_also_skipped_when_the_cut_reaches_zero() {
        // A defender-side "+X damage" is skipped too when the cut reaches 0 (recorded Oct 20, Shot List row
        // cut-to-zero-plus-x; the next test pins the recording itself). modify_damage returns 0 before that step.
        let mut state = growled();
        state.in_play_pokemon[0][0].as_mut().unwrap().add_effect(CardEffect::IncreasedVulnerability { amount: 20 }, 1);
        // 20 - 20 = 0: stays 0, with neither Weakness nor the +20.
        assert_eq!(modify_damage(&state, (1, 0), (20, 0, 0), true, PLAIN), 0);
        // 30 - 20 = 10, then Weakness +20 and the +20: 50.
        assert_eq!(modify_damage(&state, (1, 0), (30, 0, 0), true, PLAIN), 50);
    }

    #[test]
    fn a_defender_side_plus_x_lands_when_the_cut_leaves_damage_and_not_at_zero() {
        // Recorded Oct 20 (Recording_QA/LUXRAY_ESPATHRA_RETRY_2026-10-20, clip02 ScreenRecording_10-20-2026 17-54-38_1.mp4;
        // Codex review, independent PASS, lead acceptance): Luxray (Intimidating Fang) carried Espathra's Lumina Crash
        // (+50 from attacks). Flittle's Flop (20) previewed and did 0 (04:01.5, 04:09.5; Luxray stayed at 100). The
        // control: Slurpuff's Draining Kiss (50) did 80 (05:13.5): 50 - 20 + 50. Neither attacker hits Luxray's Weakness.
        let mut luxray = mon(CardId::A3a015Luxray);
        luxray.add_effect(CardEffect::IncreasedVulnerability { amount: 50 }, 1);
        let board = |attacker: CardId| {
            let mut state = State::default();
            state.set_board(vec![luxray.clone()], vec![mon(attacker)]);
            state
        };
        assert_eq!(modify_damage(&board(CardId::B2a050Flittle), (1, 0), (20, 0, 0), true, PLAIN), 0);
        assert_eq!(modify_damage(&board(CardId::B1118Slurpuff), (1, 0), (50, 0, 0), true, PLAIN), 80);
    }

    #[test]
    fn a_hit_back_fires_from_a_knocked_out_holder_and_is_doubled_under_bounded_field() {
        // Spike Armor's 40 is on Alolan Sandslash; the Fire Heatran (weak to Water) has just knocked it out (0 HP, not
        // yet removed: retaliation runs before the knockouts are handled) and takes the hit back.
        let hit_back = |bounded: bool| {
            let mut sandslash = mon(CardId::A3039AlolanSandslash);
            sandslash.add_effect(CardEffect::Counterattack { amount: 40 }, 1);
            let mut state = State::default();
            state.set_board(vec![sandslash], vec![mon(CardId::A2a013Heatran)]);
            state.in_play_pokemon[0][0].as_mut().unwrap().set_remaining_hp(0);
            if bounded {
                state.active_stadium = Some(get_card_by_enum(CardId::B3155BoundedField));
            }
            let before = state.get_active(1).get_remaining_hp();
            crate::actions::with_return_weakness(true, || {
                crate::actions::handle_attack_retaliation(&mut state, (1, 0), &[(0, 0)])
            });
            before - state.get_active(1).get_remaining_hp()
        };
        // Bounded Field: Weakness x2 on the hit back, 40 x 2 = 80 (the recording's "Weakness 80").
        assert_eq!(hit_back(true), 80);
        // Without it: 40 + 20 = 60 (the same recording's earlier hit back on the Water-weak Litten).
        assert_eq!(hit_back(false), 60);
    }

    /// Dustin, Oct 20: the hit back "is treated as an attack in every situation". Player 0's `holder` (its hit back armed
    /// with `amount`, none when 0) answers player 1's `receiver` at `receiver_idx` (on the Bench after a self-switch attack,
    /// behind a Snorlax) on player 1's turn: (the damage the receiver takes, the holder's HP after). P2's switch on.
    fn retaliate(holder: PlayedCard, amount: u32, receiver: PlayedCard, receiver_idx: usize, bounded: bool) -> (u32, u32) {
        retaliate_on(|_| {}, true, holder, amount, receiver, receiver_idx, bounded)
    }

    /// `retaliate` after `setup` on the board, with P2's switch at `p2`.
    fn retaliate_on(
        setup: impl FnOnce(&mut State),
        p2: bool,
        holder: PlayedCard,
        amount: u32,
        receiver: PlayedCard,
        receiver_idx: usize,
        bounded: bool,
    ) -> (u32, u32) {
        let mut holder = holder;
        if amount > 0 {
            holder.add_effect(CardEffect::Counterattack { amount }, 1);
        }
        let player_1 = if receiver_idx == 0 { vec![receiver] } else { vec![mon(CardId::A1211Snorlax), receiver] };
        let mut state = State::default();
        state.set_board(vec![holder], player_1);
        state.current_player = 1;
        if bounded {
            state.active_stadium = Some(get_card_by_enum(CardId::B3155BoundedField));
        }
        setup(&mut state);
        let hp = |state: &State| state.in_play_pokemon[1][receiver_idx].as_ref().unwrap().get_remaining_hp();
        let before = hp(&state);
        crate::actions::with_return_weakness(p2, || {
            crate::actions::handle_attack_retaliation(&mut state, (1, receiver_idx), &[(0, 0)])
        });
        (before - hp(&state), state.get_active(0).get_remaining_hp())
    }

    #[test]
    fn the_receivers_heavy_helmet_cuts_the_hit_back_after_weakness() {
        // Spike Armor's 40 on the Water-weak Heatran (Retreat Cost 3): +20, or x2 under Bounded Field, then -20.
        let heatran = |helmet: bool| {
            let heatran = mon(CardId::A2a013Heatran);
            if helmet { heatran.with_tool(get_card_by_enum(CardId::B1219HeavyHelmet)) } else { heatran }
        };
        let sandslash = || mon(CardId::A3039AlolanSandslash);
        assert_eq!(retaliate(sandslash(), 40, heatran(false), 0, false).0, 60);
        assert_eq!(retaliate(sandslash(), 40, heatran(true), 0, false).0, 40);
        assert_eq!(retaliate(sandslash(), 40, heatran(false), 0, true).0, 80);
        assert_eq!(retaliate(sandslash(), 40, heatran(true), 0, true).0, 60);
    }

    #[test]
    fn the_receivers_rocky_helmet_and_rough_skin_answer_the_hit_back_once() {
        let helmet = || get_card_by_enum(CardId::A2148RockyHelmet);
        let sandslash = || mon(CardId::A3039AlolanSandslash);
        // Heatran (Rocky Helmet) takes 40 + 20; Alolan Sandslash (100 HP) takes the Helmet's 20 back (upstream #367).
        assert_eq!(retaliate(sandslash(), 40, mon(CardId::A2a013Heatran).with_tool(helmet()), 0, false), (60, 80));
        // A Helmet on each side: the holder's 20 is flat and answers nothing; the receiver's answers the hit back once.
        assert_eq!(
            retaliate(sandslash().with_tool(helmet()), 40, mon(CardId::A2a013Heatran).with_tool(helmet()), 0, false),
            (80, 80)
        );
        // Druddigon's Rough Skin (an Ability with the same trigger) answers it too.
        assert_eq!(retaliate(sandslash(), 40, mon(CardId::A1a056Druddigon), 0, false), (40, 80));
    }

    #[test]
    fn rough_skins_answer_to_a_hit_back_ends_the_chain() {
        // Rough Skin answers the hit back with an Ability's damage, not an attack's: the holder's Rocky Helmet doesn't fire
        // on it, and nothing answers again. Druddigon takes the holder's Helmet 20 (for its own attack) and the hit back's
        // 40; the holder takes Rough Skin's 20 once.
        let sandslash = mon(CardId::A3039AlolanSandslash).with_tool(get_card_by_enum(CardId::A2148RockyHelmet));
        assert_eq!(retaliate(sandslash, 40, mon(CardId::A1a056Druddigon), 0, false), (60, 80));
    }

    #[test]
    fn a_tools_and_an_abilitys_return_damage_stay_flat_and_answer_nothing() {
        // Upstream #418: an Ability's return damage (Rough Skin) is not an attack's, and neither is Rocky Helmet's.
        let helmet = || get_card_by_enum(CardId::A2148RockyHelmet);
        for holder in [mon(CardId::A1001Bulbasaur).with_tool(helmet()), mon(CardId::A1a056Druddigon)] {
            let full = holder.get_remaining_hp();
            for tool in [CardId::B1219HeavyHelmet, CardId::A2148RockyHelmet] {
                let receiver = mon(CardId::A2a013Heatran).with_tool(get_card_by_enum(tool));
                assert_eq!(retaliate(holder.clone(), 0, receiver, 0, false), (20, full), "{tool:?}");
            }
        }
    }

    #[test]
    fn prevention_on_the_receiver_stops_the_hit_back_and_its_answer() {
        let helmet = || get_card_by_enum(CardId::A2148RockyHelmet);
        let sandslash = || mon(CardId::A3039AlolanSandslash);
        // Safeguard against a Pokémon ex: Oricorio takes nothing, so its Rocky Helmet does not fire either.
        assert_eq!(
            retaliate(mon(CardId::B3b041MegaSableyeEx), 40, mon(CardId::A3066Oricorio).with_tool(helmet()), 0, false),
            (0, 170)
        );
        // Against a Pokémon that isn't an ex: 40, and the Helmet's 20 back.
        assert_eq!(retaliate(sandslash(), 40, mon(CardId::A3066Oricorio).with_tool(helmet()), 0, false), (40, 80));
        // On the Bench: Protective Poncho prevents it. Without it the hit back lands flat (no Weakness on the Bench), and a
        // Benched Rocky Helmet doesn't answer.
        let poncho = get_card_by_enum(CardId::B2147ProtectivePoncho);
        assert_eq!(retaliate(sandslash(), 40, mon(CardId::A2a013Heatran).with_tool(poncho), 1, false), (0, 100));
        assert_eq!(retaliate(sandslash(), 40, mon(CardId::A2a013Heatran).with_tool(helmet()), 1, false), (40, 100));
    }

    #[test]
    fn the_receivers_intimidating_fang_cuts_the_hit_back_before_weakness() {
        // Luxray in the Active Spot: attacks used by the opponent's Active Pokémon do -20. Needle Lariat's 80: 60.
        assert_eq!(retaliate(mon(CardId::B2010Chesnaught), 80, mon(CardId::A3a015Luxray), 0, false).0, 60);
        // Shell Trap's 20 goes to 0: no damage, so Luxray's Rocky Helmet doesn't answer.
        let luxray = mon(CardId::A3a015Luxray).with_tool(get_card_by_enum(CardId::A2148RockyHelmet));
        assert_eq!(retaliate(mon(CardId::B1047Turtonator), 20, luxray, 0, false), (0, 110));
        // The order. No printed Luxray is weak to a holder's type, so the test gives it one. Weak to Fire: Shell Trap's 20
        // is cut to 0 before Weakness and does nothing (Weakness first would give 20 + 20 - 20 = 20). Weak to Water, under
        // Bounded Field: Spike Armor's 40 is cut to 20 and then doubled, 40 (Weakness first would give 80 - 20 = 60).
        let weak_to = |energy: EnergyType| {
            let mut luxray = mon(CardId::A3a015Luxray);
            if let Card::Pokemon(pokemon) = &mut luxray.card {
                pokemon.weakness = Some(energy);
            }
            luxray
        };
        assert_eq!(retaliate(mon(CardId::B1047Turtonator), 20, weak_to(EnergyType::Fire), 0, false), (0, 110));
        assert_eq!(retaliate(mon(CardId::A3039AlolanSandslash), 40, weak_to(EnergyType::Water), 0, true), (40, 100));
    }

    #[test]
    fn heavy_helmet_reads_the_receivers_retreat_cost_now() {
        // The hit back lands on the receiver's own turn: X Speed played this turn takes Heatran's Retreat Cost from 3 to
        // 2, so its Heavy Helmet cuts nothing (40 + 20); without it, 40 + 20 - 20.
        let heatran = || mon(CardId::A2a013Heatran).with_tool(get_card_by_enum(CardId::B1219HeavyHelmet));
        let sandslash = || mon(CardId::A3039AlolanSandslash);
        let x_speed = |state: &mut State| state.add_turn_effect(TurnEffect::ReducedRetreatCost { amount: 1 }, 0);
        assert_eq!(retaliate_on(x_speed, true, sandslash(), 40, heatran(), 0, false).0, 60);
        assert_eq!(retaliate(sandslash(), 40, heatran(), 0, false).0, 40);
    }

    #[test]
    fn with_p2_off_the_hit_back_is_flat_again_and_nothing_answers() {
        // P2's off-switch (`with_return_weakness(false, ..)`, `DECKGYM_FLAT_RETURN_DAMAGE`, `with_round2(false, ..)`): the
        // engine before P2, so no Weakness, no cut, no prevention and no answer.
        let off = |holder: PlayedCard, amount: u32, receiver: PlayedCard| retaliate_on(|_| {}, false, holder, amount, receiver, 0, false);
        let sandslash = || mon(CardId::A3039AlolanSandslash);
        let heatran = |tool: CardId| mon(CardId::A2a013Heatran).with_tool(get_card_by_enum(tool));
        assert_eq!(off(sandslash(), 40, heatran(CardId::B1219HeavyHelmet)), (40, 100));
        assert_eq!(off(sandslash(), 40, heatran(CardId::A2148RockyHelmet)), (40, 100));
        assert_eq!(off(mon(CardId::B3b041MegaSableyeEx), 40, mon(CardId::A3066Oricorio)), (40, 170));
        assert_eq!(off(mon(CardId::A3b048Togedemaru), 30, mon(CardId::B2073MimikyuEx)), (30, 80));
    }

    #[test]
    fn disguise_on_the_receiver_prevents_the_first_hit_back_and_is_used_up() {
        let mut togedemaru = mon(CardId::A3b048Togedemaru);
        togedemaru.add_effect(CardEffect::Counterattack { amount: 30 }, 1);
        let mut state = State::default();
        state.set_board(vec![togedemaru], vec![mon(CardId::B2073MimikyuEx)]);
        // P2's switch pinned on, so the numbers hold under DECKGYM_FLAT_RETURN_DAMAGE or DECKGYM_ROUND2_OFF too.
        let retaliate = |state: &mut State| {
            crate::actions::with_return_weakness(true, || {
                crate::actions::handle_attack_retaliation(state, (1, 0), &[(0, 0)])
            })
        };
        retaliate(&mut state);
        assert_eq!(state.get_active(1).get_remaining_hp(), 120);
        assert!(state.get_active(1).prevent_first_attack_damage_used);
        retaliate(&mut state);
        assert_eq!(state.get_active(1).get_remaining_hp(), 90);
    }
}

#[cfg(test)]
mod on_bench_from_hand_turn_guard_tests {
    //! Upstream #385's guard in on_bench_from_hand covers Poltchageist (B4 017) too: "Once during your turn, when you
    //! put this Pokemon from your hand onto your Bench, you may heal 20 damage from your Active [G] Pokemon."
    //! (Astra's Oct 20 review: no dedicated on-turn/off-turn test existed.)
    use super::*;
    use crate::database::get_card_by_enum;

    /// Both players have a damaged Grass Active (Bulbasaur, 40 of 70 HP left), so the heal is worth offering to either.
    fn board(turn: u8, current_player: usize, damaged: bool) -> State {
        let mut state = State::default();
        state.set_board(
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        if damaged {
            for p in 0..2 {
                state.in_play_pokemon[p][0].as_mut().unwrap().set_remaining_hp(40);
            }
        }
        state.turn_count = turn;
        state.current_player = current_player;
        state
    }

    fn bench_poltchageist(mut state: State, actor: usize) -> State {
        let card = get_card_by_enum(CardId::B4017Poltchageist);
        on_bench_from_hand(actor, &mut state, &card, 1);
        state
    }

    #[test]
    fn poltchageist_heal_is_offered_on_its_owners_turn() {
        let state = bench_poltchageist(board(3, 0, true), 0);
        assert_eq!(
            state.move_generation_stack,
            vec![(0, vec![SimpleAction::UseAbility { in_play_idx: 1 }, SimpleAction::Noop])]
        );
    }

    #[test]
    fn poltchageist_heal_is_not_offered_off_turn_or_in_setup() {
        // Player 0's Poltchageist benched on player 1's turn (for example by Team Rocket's Boss): no offer.
        assert!(bench_poltchageist(board(3, 1, true), 0).move_generation_stack.is_empty());
        // Setup (turn 0): no offer.
        assert!(bench_poltchageist(board(0, 0, true), 0).move_generation_stack.is_empty());
        // On its turn but with nothing to heal: no offer (the existing worth-offering check).
        assert!(bench_poltchageist(board(3, 0, false), 0).move_generation_stack.is_empty());
    }
}

/// `energy_missing` counts by type; this is the list version it replaced, and they must agree.
#[cfg(test)]
mod energy_missing_tests {
    use super::*;
    use crate::card_ids::CardId;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    fn by_list(pokemon: &PlayedCard, cost: &[EnergyType], state: &State, player: usize) -> Vec<EnergyType> {
        let mut energy_missing = vec![];
        let mut effective_attached = pokemon.get_effective_attached_energy(state, player);
        for energy in cost.iter().filter(|x| **x != EnergyType::Colorless) {
            if let Some(i) = effective_attached.iter().position(|x| *x == *energy) {
                effective_attached.remove(i);
            } else {
                energy_missing.push(*energy);
            }
        }
        let colorless = cost.iter().filter(|x| **x == EnergyType::Colorless).count();
        energy_missing.extend(vec![EnergyType::Colorless; colorless.saturating_sub(effective_attached.len())]);
        energy_missing
    }

    #[test]
    fn agrees_with_the_list_version_with_and_without_jungle_totem() {
        const TYPES: [EnergyType; 6] = [
            EnergyType::Grass,
            EnergyType::Fire,
            EnergyType::Water,
            EnergyType::Psychic,
            EnergyType::Darkness,
            EnergyType::Colorless,
        ];
        let mut rng = StdRng::seed_from_u64(7);
        // Tangela-like Grass holder beside a Serperior (Grass counts double), and a Fire holder without one.
        for (holder_id, with_serperior) in
            [(CardId::A1001Bulbasaur, true), (CardId::A1001Bulbasaur, false), (CardId::A1033Charmander, true)]
        {
            for _ in 0..3000 {
                let mut state = State::default();
                let attached: Vec<EnergyType> =
                    (0..rng.gen_range(0..6)).map(|_| TYPES[rng.gen_range(0..TYPES.len())]).collect();
                let cost: Vec<EnergyType> =
                    (0..rng.gen_range(0..6)).map(|_| TYPES[rng.gen_range(0..TYPES.len())]).collect();
                let holder = PlayedCard::from_id(holder_id).with_energy(attached);
                state.in_play_pokemon[0][0] = Some(holder.clone());
                if with_serperior {
                    state.in_play_pokemon[0][1] = Some(PlayedCard::from_id(CardId::A1a006Serperior));
                }
                let expected = by_list(&holder, &cost, &state, 0);
                assert_eq!(
                    energy_missing(&holder, &cost, &state, 0),
                    expected,
                    "attached {:?}, cost {cost:?}",
                    holder.attached_energy
                );
                assert_eq!(energy_missing_count(&holder, &cost, &state, 0), expected.len());
            }
        }
    }
}
