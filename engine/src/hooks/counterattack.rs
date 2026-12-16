use log::debug;

use crate::{
    actions::{abilities::AbilityMechanic, get_in_play_ability_mechanic, SimpleAction},
    card_ids::CardId,
    effects::CardEffect,
    models::{EnergyType, PlayedCard},
    tools::{has_tool, tool_count},
    State,
};

/// Some cards counterattack either because of RockyHelmet or because of their own ability.
pub(crate) fn get_counterattack_damage(state: &State, card: &PlayedCard) -> u32 {
    let mut total_damage = 0;
    if has_tool(card, CardId::A2148RockyHelmet) {
        total_damage += 20 * tool_count(card, CardId::A2148RockyHelmet);
    }

    // Temporary counterattack effects (e.g. Alolan Sandslash's Spike Armor).
    total_damage += attack_counterattack_damage(card);

    total_damage + ability_counterattack_damage(state, card)
}

/// The part of a Pokémon's return damage that its Ability does (Rough Skin, Counterattack and the like).
pub(crate) fn ability_counterattack_damage(state: &State, card: &PlayedCard) -> u32 {
    match get_in_play_ability_mechanic(state, card) {
        Some(AbilityMechanic::CounterattackDamage { amount }) => *amount,
        _ => 0,
    }
}

/// The part of a Pokémon's return damage that an attack left (`CardEffect::Counterattack`: Cursed Jewel, Spike Armor,
/// Bristling Spikes, Needle Lariat, Shell Trap). It is the attack's damage in every situation (Dustin, Oct 20), so it
/// takes Weakness and the receiver's own protection (`attack_hit_back_damage`); Rocky Helmet's and an Ability's stay flat.
pub(crate) fn attack_counterattack_damage(card: &PlayedCard) -> u32 {
    card.get_active_effects()
        .iter()
        .filter_map(|effect| match effect {
            CardEffect::Counterattack { amount } => Some(*amount),
            _ => None,
        })
        .sum::<u32>()
}

/// Giant Bomb (C2 084): "If the Pokémon this card is attached to is in the Active Spot and takes 120 or
/// more damage from an attack from your opponent's Pokémon, do 80 damage to the Attacking Pokémon."
pub(crate) const GIANT_BOMB_THRESHOLD: u32 = 120;

/// What `holder`'s Giant Bombs do once a hit has set them off: 80 each. Kept apart from
/// `get_counterattack_damage`, which answers every hit.
pub(crate) fn giant_bomb_damage(holder: &PlayedCard) -> u32 {
    80 * tool_count(holder, CardId::C2084GiantBomb)
}

/// Jellicent's Bouncy Body: "If this Pokémon is in the Active Spot and is damaged by an attack from
/// your opponent's Pokémon, take a [W] Energy from your Energy Zone and attach it to 1 of your
/// Benched Pokémon."
///
/// Fires from the same on-damaged spot as the counterattack abilities and Poison Barb, so the
/// caller has already checked that this was an opponent's attack landing on `player`'s Active
/// Pokémon. Which Benched Pokémon receives the Energy is the defender's choice, so this pushes a
/// list of `Attach` actions onto the `move_generation_stack` (mirroring Passimian ex's Offload
/// Pass) rather than resolving it here. An empty Bench leaves no legal target, so nothing is
/// pushed and the Energy is simply not taken.
pub(crate) fn maybe_attach_energy_on_damaged(
    state: &mut State,
    player: usize,
    damaged_idx: usize,
) {
    let energy_type = state.in_play_pokemon[player][damaged_idx]
        .as_ref()
        .and_then(|pokemon| match get_in_play_ability_mechanic(state, pokemon) {
            Some(AbilityMechanic::AttachEnergyFromZoneToBenchOnDamaged { energy_type }) => {
                Some(*energy_type)
            }
            _ => None,
        });
    let Some(energy_type) = energy_type else {
        return;
    };

    let choices = bench_attach_choices(state, player, energy_type);
    if choices.is_empty() {
        return;
    }
    debug!("Bouncy Body: player {player} attaches a {energy_type:?} Energy to their Bench");
    state.move_generation_stack.push((player, choices));
}

fn bench_attach_choices(
    state: &State,
    player: usize,
    energy_type: EnergyType,
) -> Vec<SimpleAction> {
    state
        .enumerate_bench_pokemon(player)
        .map(|(in_play_idx, _)| SimpleAction::Attach {
            attachments: vec![(1, energy_type, in_play_idx)],
            is_turn_energy: false,
        })
        .collect()
}

/// Dark Pendant (A4 154): "If the [D] Pokémon this card is attached to is in the Active Spot and
/// is damaged by an attack from your opponent's Pokémon, your opponent reveals a random card from
/// their hand and shuffles it into their deck."
///
/// Fires from the same on-damaged spot as Poison Barb and Jellicent's Bouncy Body, so the caller
/// has already checked that this was an opponent's attack landing on `player`'s Active Pokémon.
/// Which card is revealed is random and the on-damaged path carries no RNG, so the disruption is
/// queued as a one-option `move_generation_stack` entry and resolved when that action is applied.
/// Nothing is queued when the attacker's hand is empty.
pub(crate) fn maybe_shuffle_attacker_hand_card_on_damaged(
    state: &mut State,
    player: usize,
    damaged_idx: usize,
    attacking_player: usize,
) {
    let count = state.in_play_pokemon[player][damaged_idx]
        .as_ref()
        .map_or(0, |pokemon| {
        if state.pokemon_is_type(pokemon, EnergyType::Darkness) {
            tool_count(pokemon, CardId::A4154DarkPendant)
        } else { 0 }
    });
    if state.hands[attacking_player].is_empty() { return; }
    for _ in 0..count {
        state.move_generation_stack.push((player, vec![SimpleAction::ShuffleRandomOpponentHandCard]));
    }
}

/// Check if the defending Pokemon should poison the attacker when damaged.
/// Returns true if the attacker should be poisoned.
pub(crate) fn should_poison_attacker(state: &State, card: &PlayedCard) -> bool {
    if has_tool(card, CardId::A3146PoisonBarb) {
        return true;
    }

    matches!(get_in_play_ability_mechanic(state, card),
        Some(AbilityMechanic::PoisonAttackerOnDamaged))
}
