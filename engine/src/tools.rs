use std::sync::LazyLock;

use crate::{
    card_ids::CardId,
    database::get_card_by_enum,
    models::{Card, PlayedCard, TrainerCard, TrainerType},
    State,
};

/// True when `card` is a Pokémon Tool. Single definition of "is a Tool", shared by deck searches
/// (Ambipom's Catching Tail) and by the move generation that gates them.
pub(crate) fn is_tool_card(card: &Card) -> bool {
    matches!(card, Card::Trainer(trainer_card) if trainer_card.trainer_card_type == TrainerType::Tool)
}

pub(crate) fn ensure_tool_card(card: &Card) -> &TrainerCard {
    match card {
        Card::Trainer(trainer_card) => ensure_tool_trainer(trainer_card),
        _ => panic!("Expected TrainerCard of subtype Tool, got non-trainer card"),
    }
}

pub(crate) fn ensure_tool_trainer(trainer_card: &TrainerCard) -> &TrainerCard {
    if trainer_card.trainer_card_type != TrainerType::Tool {
        panic!(
            "Expected TrainerCard of subtype Tool, got {:?}",
            trainer_card.trainer_card_type
        );
    }
    trainer_card
}

fn tool_effect_text_from_card_id(tool_card_id: CardId) -> String {
    let card = get_card_by_enum(tool_card_id);
    let trainer_card = ensure_tool_card(&card);
    trainer_card.effect.clone()
}

static GIANT_CAPE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A2147GiantCape));
static ROCKY_HELMET_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A2148RockyHelmet));
static POISON_BARB_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A3146PoisonBarb));
static LEAF_CAPE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A3147LeafCape));
static ELECTRICAL_CORD_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A3a065ElectricalCord));
static INFLATABLE_BOAT_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A4a067InflatableBoat));
static STEEL_APRON_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A4153SteelApron));
static HEAVY_HELMET_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B1219HeavyHelmet));
static PROTECTIVE_PONCHO_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B2147ProtectivePoncho));
static METAL_CORE_BARRIER_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B2148MetalCoreBarrier));
static BIG_AIR_BALLOON_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B2a087BigAirBalloon));
static LUCKY_EGG_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B3148LuckyEgg));
static ANCIENT_BOOSTER_ENERGY_CAPSULE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B3a069AncientBoosterEnergyCapsule));
static FUTURE_BOOSTER_ENERGY_CAPSULE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B3a070FutureBoosterEnergyCapsule));
static SMALL_BALLOON_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B3b064SmallBalloon));
static ELEGANT_CAPE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B3b065ElegantCape));
static LEFTOVERS_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A3b067Leftovers));
static MEMORY_LIGHT_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A4a068MemoryLight));
static LUCKY_MITTENS_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B1220LuckyMittens));
static LUM_BERRY_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A2149LumBerry));
static SITRUS_BERRY_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B1218SitrusBerry));
static RESCUE_SCARF_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A4155RescueScarf));
static BEASTITE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A3a066Beastite));
static DARK_PENDANT_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::A4154DarkPendant));
/// §47 — Clear Veil (B4 149): "Prevent all effects of attacks used by your opponent's Pokémon
/// done to the Pokémon this card is attached to." The Tool-borne twin of Crystal Body
/// (`AbilityMechanic::PreventAttackEffects`); both are resolved in `State::prevents_attack_effects`.
static CLEAR_VEIL_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B4149ClearVeil));
static DECEPTIVE_NEEDLE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::B4148DeceptiveNeedle));
/// Eviolite (C1 123): "The Basic Pokémon this card is attached to takes -20 damage from attacks
/// from your opponent's Pokémon." Resolved in `hooks::core` (`eviolite_reduction`).
static EVIOLITE_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::C1123Eviolite));
/// Light Ball (C1 124): "Attacks used by the Pikachu ex this card is attached to do +30 damage to
/// your opponent's Active Pokémon." Resolved in `hooks::core` (`get_light_ball_damage_bonus`).
static LIGHT_BALL_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::C1124LightBall));
/// Giant Bomb (C2 084): its answer to a hit of 120 or more is in `handle_attack_retaliation`
/// (`hooks::giant_bomb_damage`), its discard in `hooks::core::on_end_turn`.
static GIANT_BOMB_EFFECT: LazyLock<String> =
    LazyLock::new(|| tool_effect_text_from_card_id(CardId::C2084GiantBomb));

pub fn tool_effects_equal(trainer_card: &TrainerCard, reference_tool_id: CardId) -> bool {
    ensure_tool_trainer(trainer_card);
    let reference_card = get_card_by_enum(reference_tool_id);
    trainer_card.effect_id() == ensure_tool_card(&reference_card).effect_id()
}

#[inline]
pub fn has_tool(played_card: &PlayedCard, reference_tool_id: CardId) -> bool {
    tool_count(played_card, reference_tool_id) > 0
}

/// Count mechanically matching Tools, including different printings and duplicate copies.
#[inline]
pub fn tool_count(played_card: &PlayedCard, reference_tool_id: CardId) -> u32 {
    if played_card.attached_tools.is_empty() {
        return 0;
    }
    attached_tool_count(played_card, reference_tool_id)
}

fn attached_tool_count(played_card: &PlayedCard, reference_tool_id: CardId) -> u32 {
    let reference_card = get_card_by_enum(reference_tool_id);
    let reference_effect = ensure_tool_card(&reference_card).effect_id();
    played_card.attached_tools.iter()
        .filter(|tool| ensure_tool_card(tool).effect_id() == reference_effect)
        .count() as u32
}

pub(crate) fn tool_capacity(state: &State, pokemon: &PlayedCard) -> usize {
    match crate::actions::get_in_play_ability_mechanic(state, pokemon) {
        Some(crate::actions::abilities::AbilityMechanic::ToolCapacity { max_tools }) => *max_tools,
        _ => 1,
    }
}

/// Whether either player's Claydol (C2 056, Seal in Clay) stops both players attaching Tools from their
/// hand. Playing the Tool card is the only way a Tool gets from a hand onto a Pokémon, so
/// `can_play_tool` is the one place that asks.
pub(crate) fn tools_from_hand_sealed(state: &State) -> bool {
    (0..2).any(|player| {
        state.enumerate_in_play_pokemon(player).any(|(_, pokemon)| {
            crate::actions::has_in_play_ability_mechanic(
                state,
                pokemon,
                &crate::actions::abilities::AbilityMechanic::NoToolsFromHand,
            )
        })
    })
}

pub(crate) fn enumerate_tool_choices<'a>(
    trainer_card: &TrainerCard,
    state: &'a State,
    actor: usize,
) -> Vec<(usize, &'a PlayedCard)> {
    ensure_tool_trainer(trainer_card);
    // Pokémon Tools can be attached to ANY Pokémon — the game never restricts attachment by
    // type or stage. Tools whose effect is type/stage-specific (Leaf Cape [G] +30 HP, Big Air
    // Balloon Stage-2 free retreat, Steel Apron [M] −10, etc.) gate the *effect* at its
    // application site, not the attachment. Capacity is normally one, or two with Dual Customization.
    state
        .enumerate_in_play_pokemon(actor)
        .filter(|(_, x)| x.attached_tools.len() < tool_capacity(state, x))
        .collect()
}

pub fn is_tool_effect_implemented(trainer_card: &TrainerCard) -> bool {
    let trainer_card = ensure_tool_trainer(trainer_card);
    let effect = trainer_card.effect.as_str();
    matches!(
        effect,
        e if e == GIANT_CAPE_EFFECT.as_str()
            || e == ROCKY_HELMET_EFFECT.as_str()
            || e == POISON_BARB_EFFECT.as_str()
            || e == LEAF_CAPE_EFFECT.as_str()
            || e == ELECTRICAL_CORD_EFFECT.as_str()
            || e == INFLATABLE_BOAT_EFFECT.as_str()
            || e == STEEL_APRON_EFFECT.as_str()
            || e == HEAVY_HELMET_EFFECT.as_str()
            || e == PROTECTIVE_PONCHO_EFFECT.as_str()
            || e == METAL_CORE_BARRIER_EFFECT.as_str()
            || e == BIG_AIR_BALLOON_EFFECT.as_str()
            || e == LUCKY_EGG_EFFECT.as_str()
            || e == ANCIENT_BOOSTER_ENERGY_CAPSULE_EFFECT.as_str()
            || e == FUTURE_BOOSTER_ENERGY_CAPSULE_EFFECT.as_str()
            || e == SMALL_BALLOON_EFFECT.as_str()
            || e == ELEGANT_CAPE_EFFECT.as_str()
            || e == LEFTOVERS_EFFECT.as_str()
            || e == MEMORY_LIGHT_EFFECT.as_str()
            || e == LUCKY_MITTENS_EFFECT.as_str()
            || e == LUM_BERRY_EFFECT.as_str()
            || e == SITRUS_BERRY_EFFECT.as_str()
            || e == RESCUE_SCARF_EFFECT.as_str()
            || e == BEASTITE_EFFECT.as_str()
            || e == DARK_PENDANT_EFFECT.as_str()
            || e == DECEPTIVE_NEEDLE_EFFECT.as_str()
            || e == CLEAR_VEIL_EFFECT.as_str()
            || e == EVIOLITE_EFFECT.as_str()
            || e == LIGHT_BALL_EFFECT.as_str()
            || e == GIANT_BOMB_EFFECT.as_str()
    )
}
