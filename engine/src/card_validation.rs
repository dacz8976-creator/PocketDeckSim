use crate::{
    actions::{ability_mechanic_from_effect, EFFECT_MECHANIC_MAP},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{Card, TrainerType},
    move_generation::trainer_move_generation_implementation,
    state::State,
    tools::is_tool_effect_implemented,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImplementationStatus {
    Complete,
    CardNotFound,
    MissingAttack,
    MissingAbility,
    MissingTrainer,
    MissingTool,
    /// Mechanics are present, but known rule boundaries still need verification.
    RulesUnverified,
}

impl ImplementationStatus {
    pub fn is_complete(&self) -> bool {
        matches!(self, ImplementationStatus::Complete)
    }

    pub fn description(&self) -> &'static str {
        match self {
            ImplementationStatus::Complete => "Fully implemented",
            ImplementationStatus::CardNotFound => "Card ID not found",
            ImplementationStatus::MissingAttack => "Attack effect not implemented",
            ImplementationStatus::MissingAbility => "Ability not implemented",
            ImplementationStatus::MissingTrainer => "Trainer logic not implemented",
            ImplementationStatus::MissingTool => "Tool not implemented",
            ImplementationStatus::RulesUnverified => "Implemented with unverified rule boundaries",
        }
    }
}

pub fn get_implementation_status(card_id: CardId) -> ImplementationStatus {
    let card = get_card_by_enum(card_id);

    match card {
        Card::Pokemon(pokemon) => {
            // Verify attacks have no effects or effects are implemented
            for attack in &pokemon.attacks {
                if let Some(effect_text) = &attack.effect {
                    if EFFECT_MECHANIC_MAP.get(&effect_text[..]).is_none() {
                        return ImplementationStatus::MissingAttack;
                    }
                }
            }

            // Verify ability is implemented
            if let Some(ability) = &pokemon.ability {
                if ability_mechanic_from_effect(&ability.effect).is_none() {
                    return ImplementationStatus::MissingAbility;
                }
            }
        }
        Card::Trainer(trainer_card) => {
            if trainer_card.trainer_card_type == TrainerType::Tool
                && !is_tool_effect_implemented(&trainer_card)
            {
                return ImplementationStatus::MissingTool;
            }

            // Verify it can generate moves
            let moves = trainer_move_generation_implementation(&State::default(), &trainer_card);
            if moves.is_none() {
                return ImplementationStatus::MissingTrainer;
            };
        }
        // This sentinel is never present in the catalog, so it has no implementation status.
        Card::Unknown => return ImplementationStatus::CardNotFound,
    }

    if !implementation_limitations(card_id).is_empty() {
        return ImplementationStatus::RulesUnverified;
    }

    ImplementationStatus::Complete
}

/// Known limitations are explicit and printing-specific. This list is not a certification of
/// other mapped cards: the implementation-status checker only verifies dispatch coverage.
pub fn implementation_limitations(card_id: CardId) -> &'static [&'static str] {
    match card_id {
        CardId::B4115Revavroom => &[
            "Owner-approved assumption, not verified in Pokémon TCG Pocket: when suppression or devolution removes Dual Customization, discard excess Tools most-recently-attached first.",
            "Owner-approved assumption, not verified in Pokémon TCG Pocket: duplicate Sitrus Berries resolve sequentially and recheck current HP after every successful heal; Heal Block leaves them attached.",
            "Owner-approved assumption, not verified in Pokémon TCG Pocket: duplicate Lum Berries resolve sequentially; the first cure removes all Special Conditions, so later copies remain attached.",
        ],
        CardId::B3025Victini | CardId::PB049Victini => &[
            "Victory Star supports printed attack-effect coin batches. The gate coins come first and are never offered for a reroll: Confusion (rules/04 §9, seen in Pocket Sept 29) and a block coin (\"if the Defending Pokémon tries to use an attack, your opponent flips a coin\"; Victory Star covers only \"coins for an attack of 1 of your [R] Pokémon\", TEXT_AUDIT.md A1). After their heads the attack's own coins are offered, with no second gate coin. A pending Will goes to a block coin when there is one (flipped for the effect of an attack), otherwise to the attack's own first coin (Recording_QA 210403), and a reroll is a fresh batch it does not touch (203626).",
            "Still open, decided by no card text: which of the Confusion coin and a block coin comes first when both apply (nothing visible depends on it). The block coin's not being offered rests on the plain reading of Victory Star's text; a recording of shot row victory-star-block-coin would confirm it.",
        ],
        CardId::B4a051Gholdengo | CardId::B4a109Gholdengo => &[
            "Provisional engine convention, not verified in Pokémon TCG Pocket: complete Trainer coin batches are public while Luxury Coin is pending.",
            "Engine reading of the card text (\"coins for an effect of your Trainer cards\"; the card-text follow-up, Oct 2, TEXT_AUDIT.md A6b), not verified in Pokémon TCG Pocket: Luxury Coin is offered on Arcade, Mesagoza or Abandoned Station only when the player activating it played that Stadium, not on the opponent's; a Stadium with no recorded player keeps the offer.",
            "Unverified Pokémon TCG Pocket boundary: Luxury Coin applies to coin batches produced by a Trainer source selected by Penny, but not to Portrait or Portrait copying Penny because those outer effects are Abilities.",
            "Initial and replacement batches with infinitely many observable face sequences are explicitly unpriced (Misty, Sweet Honey, Team Rocket Grunt, and Team Rocket's Researcher), even when the resulting damage, healing or Energy states eventually saturate.",
        ],
        CardId::B4a018HisuianBasculegion => &[
            "Pokémon Checkup points are attributed to the turn that just ended; whether Pocket includes between-turn Checkup in ‘during their last turn’ remains unverified.",
            "Legacy serialized states default the new turn-local point history to zero; a replay loaded midgame cannot reconstruct points from the preceding turn.",
        ],
        CardId::B4a069TeamRocketsResearcher | CardId::B4a085TeamRocketsResearcher => &[
            "Unverified Pokémon TCG Pocket boundary: random Pokémon transferred by this effect are not capped at a 10-card hand; this inherits the engine's existing random-search transfer policy.",
            "Unverified Pokémon TCG Pocket boundary: the deck is shuffled exactly once after resolution, including zero heads or no eligible Pokémon; this inherits the engine's hidden-zone normalization policy rather than printed card text.",
        ],
        CardId::C1015Ribombee | CardId::C1135Ribombee => &[
            "Unverified Pokémon TCG Pocket boundaries of the Sweet Honey rental card (not filmed): Honey Gather is not offered while the hand holds 10 cards; a rental card shuffled into a deck by another effect (Amoonguss's Astonish, Red Card, Mars, or any other hand-to-deck effect) stays there as an ordinary Sweet Honey and can be drawn again.",
        ],
        CardId::C1051Jigglypuff | CardId::C1184Jigglypuff => &[
            "Unverified Pokémon TCG Pocket boundary (not filmed): an ordinary Sleep that lands on a Pokémon already Asleep from Soothing Lullaby replaces it, so that Pokémon flips 1 coin at Pokémon Checkup instead of 2 (the reset reading, as upstream). Card text, not filmed: a Soothing Lullaby Sleep flips 2 coins at Pokémon Checkup and wakes only if both are heads.",
        ],
        CardId::C2047Hoopa => &[
            "Open Pokémon TCG Pocket rule (to be filmed): whether Devilish Hands's hits on the Active Pokémon get Weakness. The engine keeps its reading for this wording (Dragonite's Draco Meteor; rules/02 §3, one source): the hits on one Pokémon are added up, then Weakness (+20) counts once on the Active Pokémon's total and never on the Bench.",
        ],
        CardId::C2052Machamp | CardId::C2095Machamp => &[
            "Open Pokémon TCG Pocket rule (to be filmed): whether Goal-Saving Chop also denies the points of a Knock Out at the Pokémon Checkup just before or just after the opponent's next turn (Poison, Burn). The engine gives those points, by the in-app Tips: \"Pokémon Checkup is not considered to be part of either player's turn\" (rules/03 §5). \"At the end of the turn\" effects are part of the turn, and their points are denied.",
        ],
        CardId::C2084GiantBomb => &[
            "Open Pokémon TCG Pocket rule (to be filmed): whether Giant Bomb's 80 damage comes when the hit of 120 or more Knocks Out its holder. The engine does it, as Rocky Helmet's 20 was seen to come from a Knocked Out holder (rules/02 §5), and counts the hit's full damage, not only the HP that was left.",
        ],
        CardId::PC022Lechonk => &[
            "Open Pokémon TCG Pocket rule (to be filmed): Follow the Scent's heads with 10 cards already in hand. The engine leaves the card in the discard pile, by analogy with a draw past 10 cards and the in-game message \"Hand full; unable to return card\" (rules/01, rules/05 #9); upstream puts an 11th card into the hand.",
        ],
        _ => &[],
    }
}
