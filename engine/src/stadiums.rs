use std::sync::LazyLock;

use crate::{
    card_ids::CardId,
    database::get_card_by_enum,
    models::{Card, EnergyType, TrainerCard, TrainerType},
    State,
};

pub(crate) fn ensure_stadium_card(card: &Card) -> &TrainerCard {
    match card {
        Card::Trainer(trainer_card) => ensure_stadium_trainer(trainer_card),
        _ => panic!("Expected TrainerCard of subtype Stadium, got non-trainer card"),
    }
}

pub(crate) fn ensure_stadium_trainer(trainer_card: &TrainerCard) -> &TrainerCard {
    if trainer_card.trainer_card_type != TrainerType::Stadium {
        panic!(
            "Expected TrainerCard of subtype Stadium, got {:?}",
            trainer_card.trainer_card_type
        );
    }
    trainer_card
}

fn stadium_effect_text_from_card_id(stadium_card_id: CardId) -> String {
    let card = get_card_by_enum(stadium_card_id);
    let trainer_card = ensure_stadium_card(&card);
    trainer_card.effect.clone()
}

static PECULIAR_PLAZA_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B2155PeculiarPlaza));
static TRAINING_AREA_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B2153TrainingArea));
static STARTING_PLAINS_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B2154StartingPlains));
static MESAGOZA_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B2a093Mesagoza));
static HIKING_TRAIL_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B2b069HikingTrail));
static BOUNDED_FIELD_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B3155BoundedField));
static ARENA_OF_ANTIQUITY_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B3154ArenaofAntiquity));
static FRAGRANT_FOREST_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B3153FragrantForest));
static AREA_ZERO_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B3a074AreaZero));
static KIDS_ROOM_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B3b069KidsRoom));
static SOOTHING_SHORE_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B4154SoothingShore));
static RAINBOW_CAVE_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B4155RainbowCave));
static ARCADE_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::B4a072Arcade));
static ABANDONED_STATION_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::C1131AbandonedStation));
static SUNKEN_TEMPLE_EFFECT: LazyLock<String> =
    LazyLock::new(|| stadium_effect_text_from_card_id(CardId::C2088SunkenTemple));

pub fn is_stadium_effect_implemented(trainer_card: &TrainerCard) -> bool {
    ensure_stadium_trainer(trainer_card);
    let effect = trainer_card.effect.as_str();
    matches!(
        effect,
        e if e == PECULIAR_PLAZA_EFFECT.as_str()
            || e == TRAINING_AREA_EFFECT.as_str()
            || e == STARTING_PLAINS_EFFECT.as_str()
            || e == MESAGOZA_EFFECT.as_str()
            || e == HIKING_TRAIL_EFFECT.as_str()
            || e == BOUNDED_FIELD_EFFECT.as_str()
            || e == ARENA_OF_ANTIQUITY_EFFECT.as_str()
            || e == FRAGRANT_FOREST_EFFECT.as_str()
            || e == AREA_ZERO_EFFECT.as_str()
            || e == KIDS_ROOM_EFFECT.as_str()
            || e == SOOTHING_SHORE_EFFECT.as_str()
            || e == RAINBOW_CAVE_EFFECT.as_str()
            || e == ARCADE_EFFECT.as_str()
            || e == ABANDONED_STATION_EFFECT.as_str()
            || e == SUNKEN_TEMPLE_EFFECT.as_str()
    )
}

pub fn is_hiking_trail_active(state: &State) -> bool {
    has_stadium(state, CardId::B2b069HikingTrail)
}

pub fn is_bounded_field_active(state: &State) -> bool {
    has_stadium(state, CardId::B3155BoundedField)
}

/// Returns true if Mesagoza stadium is active
pub fn is_mesagoza_active(state: &State) -> bool {
    has_stadium(state, CardId::B2a093Mesagoza)
}

/// Returns true if the player can use Mesagoza's effect. The contents of a nonempty deck are
/// hidden, so absence of a Pokemon cannot block the attempt before the coin is flipped.
pub fn can_use_mesagoza(state: &State, player: usize) -> bool {
    if !is_mesagoza_active(state) {
        return false;
    }
    if state.has_used_stadium[player] {
        return false;
    }
    !state.decks[player].cards.is_empty()
}

pub fn has_stadium(state: &State, reference_stadium_id: CardId) -> bool {
    let reference_effect = stadium_effect_text_from_card_id(reference_stadium_id);
    let Some(active_stadium) = &state.active_stadium else {
        return false;
    };
    let trainer_card = ensure_stadium_card(active_stadium);
    trainer_card.effect == reference_effect
}

pub fn is_starting_plains_active(state: &State) -> bool {
    has_stadium(state, CardId::B2154StartingPlains)
}

/// Returns the retreat cost reduction for Peculiar Plaza.
/// Peculiar Plaza: "The Retreat Cost of each [P] Pokemon in play (both yours and your opponent's) is 2 less."
pub fn get_peculiar_plaza_retreat_reduction(state: &State, energy_type: EnergyType) -> u8 {
    if energy_type == EnergyType::Psychic && has_stadium(state, CardId::B2155PeculiarPlaza) {
        2
    } else {
        0
    }
}

/// Returns the damage bonus for Training Area.
/// Training Area: "Attacks used by Stage 1 Pokémon in play (both yours and your opponent's) do +10 damage to the opponent's Active Pokémon."
pub fn get_training_area_damage_bonus(state: &State, attacker_stage: u8) -> u32 {
    if attacker_stage == 1 && has_stadium(state, CardId::B2153TrainingArea) {
        10
    } else {
        0
    }
}

pub fn is_arena_of_antiquity_active(state: &State) -> bool {
    has_stadium(state, CardId::B3154ArenaofAntiquity)
}

/// Returns the damage bonus for Arena of Antiquity.
/// Arena of Antiquity: "Attacks used by each [F] Pokémon in play (both yours and your opponent's) do +20 damage to the opponent's Active Pokémon ex."
pub fn get_arena_of_antiquity_damage_bonus(
    state: &State,
    attacker_energy_type: EnergyType,
    target_is_ex: bool,
) -> u32 {
    if attacker_energy_type == EnergyType::Fighting
        && target_is_ex
        && is_arena_of_antiquity_active(state)
    {
        20
    } else {
        0
    }
}

pub fn is_fragrant_forest_active(state: &State) -> bool {
    has_stadium(state, CardId::B3153FragrantForest)
}

/// Returns true if the player can use Fragrant Forest's effect. Eligibility inside a nonempty
/// deck is hidden; a failed search is still a legal use.
pub fn can_use_fragrant_forest(state: &State, player: usize) -> bool {
    if !is_fragrant_forest_active(state) {
        return false;
    }
    if state.has_used_stadium[player] {
        return false;
    }
    !state.decks[player].cards.is_empty()
}

pub fn is_area_zero_active(state: &State) -> bool {
    has_stadium(state, CardId::B3a074AreaZero)
}

/// Returns true if the player can use Area Zero's effect (stadium is active, not used this turn, hand has Basic Pokemon)
pub fn can_use_area_zero(state: &State, player: usize) -> bool {
    if !is_area_zero_active(state) {
        return false;
    }
    if state.has_used_stadium[player] {
        return false;
    }
    state.hands[player].iter().any(|card| card.is_basic())
}

pub fn is_soothing_shore_active(state: &State) -> bool {
    has_stadium(state, CardId::B4154SoothingShore)
}

pub fn is_rainbow_cave_active(state: &State) -> bool {
    has_stadium(state, CardId::B4155RainbowCave)
}

/// Returns true if the player can use Rainbow Cave's effect (stadium is active, not used this
/// turn, and there is an Energy currently generated in their Energy Zone to discard).
pub fn can_use_rainbow_cave(state: &State, player: usize) -> bool {
    is_rainbow_cave_active(state)
        && !state.has_used_stadium[player]
        && state.energy_zone[player].current.is_some()
}

pub fn is_kids_room_active(state: &State) -> bool {
    has_stadium(state, CardId::B3b069KidsRoom)
}

/// Returns true if the player can use Kid's Room's effect (stadium is active, not used this turn,
/// hand has a card, and the deck is nonempty. Whether it contains a Tool is hidden.
pub fn can_use_kids_room(state: &State, player: usize) -> bool {
    if !is_kids_room_active(state) {
        return false;
    }
    if state.has_used_stadium[player] {
        return false;
    }
    if state.hands[player].is_empty() {
        return false;
    }
    !state.decks[player].cards.is_empty()
}

pub fn is_arcade_active(state: &State) -> bool {
    has_stadium(state, CardId::B4a072Arcade)
}

pub fn can_use_arcade(state: &State, player: usize) -> bool {
    is_arcade_active(state)
        && !state.has_used_stadium[player]
        && state.hands[player].len() < 7
        && !state.decks[player].cards.is_empty()
}

/// Sunken Temple (C2 088): "Prevent all damage done to Benched Pokémon (both yours and your
/// opponent's) by the opponent's attacks and Abilities." For a Benched Pokémon the opponent is its own
/// player's opponent, so what a player does to their own Bench still lands; and a Tool's damage (Rocky
/// Helmet, Giant Bomb) is neither an attack's nor an Ability's.
pub fn is_sunken_temple_active(state: &State) -> bool {
    has_stadium(state, CardId::C2088SunkenTemple)
}

/// Abandoned Station: "Once during each player's turn, that player may use this effect. Flip a
/// coin. If heads, draw a card."
pub fn is_abandoned_station_active(state: &State) -> bool {
    has_stadium(state, CardId::C1131AbandonedStation)
}

/// Returns true if the player can use Abandoned Station's effect (stadium is active, not used
/// this turn, and the deck has a card to draw). The flag is per player, so each player may use it
/// once during their own turn. As for Mesagoza, Fragrant Forest, Kid's Room and Arcade, an empty
/// deck takes the offer away (heads would draw nothing); a full hand does not, and heads then
/// draws nothing (`State::maybe_draw_card` stops at 10 cards).
pub fn can_use_abandoned_station(state: &State, player: usize) -> bool {
    is_abandoned_station_active(state)
        && !state.has_used_stadium[player]
        && !state.decks[player].cards.is_empty()
}
