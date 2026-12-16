use crate::{
    actions::{
        abilities::{AbilityMechanic, NoRetreatCostCondition, NoRetreatCostTarget},
        get_in_play_ability_mechanic,
    },
    card_ids::CardId,
    effects::{CardEffect, TurnEffect},
    hooks::core::{has_another_pokemon_named_in_play, has_named_pokemon_in_play},
    models::{Card, EnergyType, PlayedCard},
    stadiums::get_peculiar_plaza_retreat_reduction,
    tools::{has_tool, tool_count},
    State,
};

pub(crate) fn can_retreat(state: &State) -> bool {
    let active = state.get_active(state.current_player);

    // Check if active card has CardEffect::NoRetreat
    let has_no_retreat_effect = active.has_active_effect(|effect| *effect == CardEffect::NoRetreat);

    // Check if active card is a Fossil (Fossils can never retreat)
    let is_fossil = active.is_fossil();

    !state.has_retreated
        && !has_no_retreat_effect
        && !is_fossil
        && !special_condition_blocks_attack_or_retreat(active)
}

/// Asleep and Paralyzed prevent the Active Pokemon from using its ordinary Attack and Retreat
/// actions. Effect-driven switches use Activate/Promote and are deliberately outside this gate.
pub(crate) fn special_condition_blocks_attack_or_retreat(active: &PlayedCard) -> bool {
    active.is_asleep() || active.is_paralyzed()
}

/// Resolves the passive `AbilityMechanic::NoRetreatCost` family (Speed Link, Fluffy Flight,
/// Fantastical Floating, Retreat Directive, Surge Surfer, Wimp Out) for the Pokémon that is about
/// to retreat.
///
/// Two shapes are folded together here: abilities that only free their own holder
/// ([`NoRetreatCostTarget::ThisPokemon`], read straight off `card`), and abilities that free your
/// Active Pokémon from anywhere in play ([`NoRetreatCostTarget::YourActive`] and
/// [`NoRetreatCostTarget::YourActiveNamed`], which need a scan of your board for the granting
/// Pokémon). Owner-scoped "your" checks use the explicit `player`; ordinary retreat
/// supplies `state.current_player`, while attacks inspecting the defender supply its owner.
/// The board scan applies only when `card` is the Active (`is_active`).
fn has_no_retreat_cost_ability(state: &State, player: usize, card: &PlayedCard, is_active: bool) -> bool {
    if let Some(AbilityMechanic::NoRetreatCost {
        target: NoRetreatCostTarget::ThisPokemon,
        condition,
    }) = get_in_play_ability_mechanic(state, card)
    {
        if no_retreat_cost_condition_holds(state, player, condition) {
            return true;
        }
    }
    is_active
        && state
            .enumerate_in_play_pokemon(player)
            .any(|(_, source)| grants_active_no_retreat_cost(state, player, source, card))
}

/// True if `source` (one of `player`'s in-play Pokémon) has an ability that removes the Retreat
/// Cost of `active`, their Active Pokémon.
fn grants_active_no_retreat_cost(
    state: &State,
    player: usize,
    source: &PlayedCard,
    active: &PlayedCard,
) -> bool {
    let Some(AbilityMechanic::NoRetreatCost { target, condition }) =
        get_in_play_ability_mechanic(state, source)
    else {
        return false;
    };
    let targets_active = match target {
        // Handled by reading the retreating Pokémon's own ability, not by this board scan.
        NoRetreatCostTarget::ThisPokemon => false,
        NoRetreatCostTarget::YourActive => true,
        NoRetreatCostTarget::YourActiveNamed(name) => active.get_name() == *name,
    };
    targets_active && no_retreat_cost_condition_holds(state, player, condition)
}

fn no_retreat_cost_condition_holds(
    state: &State,
    player: usize,
    condition: &NoRetreatCostCondition,
) -> bool {
    match condition {
        NoRetreatCostCondition::Always => true,
        NoRetreatCostCondition::NamedPokemonInPlay(names) => {
            has_named_pokemon_in_play(state, player, names)
        }
        NoRetreatCostCondition::StadiumInPlay => state.active_stadium.is_some(),
        NoRetreatCostCondition::YourFirstTurn => player == state.current_player && state.is_users_first_turn(),
    }
}

pub(crate) fn get_retreat_cost(state: &State, card: &PlayedCard) -> Vec<EnergyType> {
    get_retreat_cost_for_player(state, state.current_player, card)
}

/// Resolve the holder's side explicitly when another player inspects its Retreat Cost.
pub(crate) fn get_retreat_cost_for_player(state: &State, player: usize, card: &PlayedCard) -> Vec<EnergyType> {
    get_retreat_cost_for_player_internal(state, player, card, true, true)
}

/// Resolve the Retreat Cost supplied by the board while ignoring discounts that expire at the
/// end of the current turn. Public search leaves use this to avoid treating a consumed X Speed
/// or Leaf as a lasting improvement when no retreat follows.
pub(crate) fn get_board_retreat_cost_for_player(
    state: &State,
    player: usize,
    card: &PlayedCard,
) -> Vec<EnergyType> {
    get_retreat_cost_for_player_internal(state, player, card, false, true)
}

/// The Retreat Cost `card` (one of `player`'s Pokémon) has where it sits, for effects that read it: Heavy Helmet
/// reads the current cost (rules/09, confirmed in-game 2026-09-25). The board's cost for the Active; on the Bench
/// (`is_active` false) without the modifiers that name the Active Pokémon (Trap Territory, Sky Support, the typed
/// Bench discounts, the Abilities that free your Active). Discounts that expire at the end of this turn are left
/// out, as for [`get_board_retreat_cost_for_player`].
pub(crate) fn get_board_retreat_cost_at(
    state: &State,
    player: usize,
    card: &PlayedCard,
    is_active: bool,
) -> Vec<EnergyType> {
    get_retreat_cost_for_player_internal(state, player, card, false, is_active)
}

/// As [`get_board_retreat_cost_at`], but the cost right now: this turn's discounts (X Speed, Leaf: "your Active Pokémon")
/// count for the Active while it is `player`'s turn. For an effect read during its owner's own turn: Heavy Helmet against
/// a hit back (`attack_hit_back_damage`).
pub(crate) fn get_current_retreat_cost_at(
    state: &State,
    player: usize,
    card: &PlayedCard,
    is_active: bool,
) -> Vec<EnergyType> {
    get_retreat_cost_for_player_internal(state, player, card, is_active, is_active)
}

/// The length of [`get_board_retreat_cost_for_player`]'s cost, without building it: the evaluator
/// reads it for each Active at every leaf.
pub(crate) fn get_board_retreat_cost_len_for_player(state: &State, player: usize, card: &PlayedCard) -> usize {
    match retreat_cost_changes(state, player, card, false, true) {
        Some((removed, added)) => {
            card.card.retreat_cost_slice().map_or(0, |printed| printed.len().saturating_sub(removed)) + added
        }
        None => 0,
    }
}

fn get_retreat_cost_for_player_internal(
    state: &State,
    player: usize,
    card: &PlayedCard,
    include_temporary_turn_discounts: bool,
    is_active: bool,
) -> Vec<EnergyType> {
    let Some((removed, added)) =
        retreat_cost_changes(state, player, card, include_temporary_turn_discounts, is_active)
    else {
        return vec![];
    };
    let printed = card.card.retreat_cost_slice().unwrap_or(&[]);
    let mut cost = printed[..printed.len().saturating_sub(removed)].to_vec();
    cost.extend(std::iter::repeat_n(EnergyType::Colorless, added));
    cost
}

/// What changes `card`'s printed Retreat Cost where it sits: how many Energy come off its end, and
/// how many [C] then go on. `None` for a free retreat, and for a card with no Retreat Cost.
fn retreat_cost_changes(
    state: &State,
    player: usize,
    card: &PlayedCard,
    include_temporary_turn_discounts: bool,
    is_active: bool,
) -> Option<(usize, usize)> {
    if let Card::Pokemon(pokemon_card) = &card.card {
        if matches!(
            get_in_play_ability_mechanic(state, card),
            Some(AbilityMechanic::NoRetreatIfHasEnergy)
        ) && !card.attached_energy.is_empty()
        {
            return None;
        }
        if has_no_retreat_cost_ability(state, player, card, is_active) {
            return None;
        }
        let mut removed = 0usize;
        if has_tool(card, CardId::A4a067InflatableBoat)
            && state.pokemon_is_type(card, EnergyType::Water)
        {
            removed += tool_count(card, CardId::A4a067InflatableBoat) as usize;
        }
        if has_tool(card, CardId::B2a087BigAirBalloon) && pokemon_card.stage == 2 {
            return None;
        }
        if pokemon_card.stage == 0 {
            removed += tool_count(card, CardId::B3b064SmallBalloon) as usize;
        }
        // Implement Retreat Cost Modifiers here
        let mut to_subtract = if include_temporary_turn_discounts {
            state
                .current_turn_effects()
                .iter()
                .filter(|x| {
                    player == state.current_player
                        && matches!(x, TurnEffect::ReducedRetreatCost { .. })
                })
                .map(|x| match x {
                    TurnEffect::ReducedRetreatCost { amount } => *amount,
                    _ => 0,
                })
                .sum::<u8>()
        } else {
            0
        };

        if is_active {
            let current_player = player;
            for (_idx, benched_pokemon) in state.enumerate_bench_pokemon(current_player) {
                match get_in_play_ability_mechanic(state, benched_pokemon) {
                    // Shaymin's Sky Support: As long as this Pokémon is on your Bench, your Active Basic Pokémon's Retreat Cost is 1 less.
                    Some(AbilityMechanic::ReduceRetreatCostOfYourActiveBasicFromBench { amount: 1 })
                        if pokemon_card.stage == 0 =>
                    {
                        to_subtract += 1;
                    }
                    Some(AbilityMechanic::ReduceRetreatCostOfYourActiveTypedFromBench {
                        energy_type,
                        amount,
                    }) if state.pokemon_is_type(card, *energy_type) => {
                        to_subtract += *amount as u8;
                    }
                    _ => {}
                }
            }
        }

        // §47 — Beldum (B4 106): "If you have another Beldum in play, this Pokémon's Retreat Cost
        // is 2 less." Self-scoped and keyed on the holder's own name, so one variant covers every
        // card printed with this wording.
        if let Some(AbilityMechanic::ReduceOwnRetreatCostIfAnotherSameNameInPlay { amount }) =
            get_in_play_ability_mechanic(state, card)
        {
            if has_another_pokemon_named_in_play(state, player, &card.get_name()) {
                to_subtract += *amount;
            }
        }

        // Peculiar Plaza: Psychic Pokemon retreat cost is 2 less
        if state.active_stadium.is_some() {
            to_subtract += state
                .pokemon_energy_types(card)
                .into_iter()
                .map(|energy_type| get_peculiar_plaza_retreat_reduction(state, energy_type))
                .max()
                .unwrap_or(0);
        }

        // Retreat Effects accumulate so we add them.
        removed += to_subtract as usize; // Remove one colorless energy from retreat cost for each

        // Oranguru's Primate's Trap: "its Retreat Cost is 1 [C] more", stored on the Pokémon
        // itself. Added after the reductions so it can't be cancelled out of existence by a pop.
        let extra_retreat_cost: u8 = card
            .get_effects()
            .iter()
            .filter_map(|(effect, _)| match effect {
                CardEffect::IncreasedRetreatCost { amount } => Some(*amount),
                _ => None,
            })
            .sum();
        let mut added = extra_retreat_cost as usize;

        // Ariados Trap Territory: "Your opponent's Active Pokémon's Retreat Cost is 1 more." Each
        // Ariados in the OPPONENT's play adds its own 1, as the text on each says (Recording_QA
        // 213034: with two Ariados, Grass Knot read 2 more; the card-text job, Oct 2).
        let opponent = (player + 1) % 2;
        if !crate::actions::trap_territory_each_on() {
            // G6 (Trap Territory) of rules switch 2's revert switches: off, one 1 for any number of
            // Ariados, as before.
            for (_idx, pokemon) in state.enumerate_in_play_pokemon(opponent).filter(|_| is_active) {
                if matches!(
                    get_in_play_ability_mechanic(state, pokemon),
                    Some(AbilityMechanic::IncreaseRetreatCostForOpponentActive { amount: 1 })
                ) {
                    added += 1;
                    break;
                }
            }
        } else {
            for (_idx, pokemon) in state.enumerate_in_play_pokemon(opponent).filter(|_| is_active) {
                if let Some(AbilityMechanic::IncreaseRetreatCostForOpponentActive { amount }) =
                    get_in_play_ability_mechanic(state, pokemon)
                {
                    added += *amount as usize;
                }
            }
        }

        Some((removed, added))
    } else {
        None
    }
}

// Test Colorless is wildcard when counting energy
#[cfg(test)]
mod tests {
    use crate::{
        card_ids::CardId, database::get_card_by_enum, effects::TurnEffect,
        hooks::core::to_playable_card,
    };

    use super::*;

    #[test]
    fn test_retreat_costs() {
        let state = State::default();
        let card = get_card_by_enum(CardId::A1055Blastoise);
        let playable_card = to_playable_card(&card, false);
        let retreat_cost = get_retreat_cost(&state, &playable_card);
        assert_eq!(
            retreat_cost,
            vec![
                EnergyType::Colorless,
                EnergyType::Colorless,
                EnergyType::Colorless
            ]
        );
    }

    #[test]
    fn test_retreat_costs_with_xspeed() {
        let mut state = State::default();
        state.add_turn_effect(TurnEffect::ReducedRetreatCost { amount: 1 }, 0);
        let card = get_card_by_enum(CardId::A1055Blastoise);
        let playable_card = to_playable_card(&card, false);
        let retreat_cost = get_retreat_cost(&state, &playable_card);
        assert_eq!(
            retreat_cost,
            vec![EnergyType::Colorless, EnergyType::Colorless]
        );
    }

    #[test]
    fn test_retreat_costs_with_two_xspeed_and_two_leafs() {
        let mut state = State::default();
        state.add_turn_effect(TurnEffect::ReducedRetreatCost { amount: 1 }, 0);
        state.add_turn_effect(TurnEffect::ReducedRetreatCost { amount: 1 }, 0);
        state.add_turn_effect(TurnEffect::ReducedRetreatCost { amount: 2 }, 0);
        let card = get_card_by_enum(CardId::A1211Snorlax);
        let playable_card = to_playable_card(&card, false);
        let retreat_cost = get_retreat_cost(&state, &playable_card);
        assert_eq!(retreat_cost, vec![]);
    }

    #[test]
    fn test_retreat_costs_with_inflatable_boat() {
        let state = State::default();
        let card = get_card_by_enum(CardId::A1055Blastoise);
        let mut playable_card = to_playable_card(&card, false);
        playable_card.attached_tools = vec![crate::database::get_card_by_enum(
            CardId::A4a067InflatableBoat,
        )];
        let retreat_cost = get_retreat_cost(&state, &playable_card);
        assert_eq!(
            retreat_cost,
            vec![EnergyType::Colorless, EnergyType::Colorless]
        );
    }
}
