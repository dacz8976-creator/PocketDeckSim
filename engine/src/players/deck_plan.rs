//! Per-deck plan files for the whole-turn planner (`wt...`). DATA ONLY: this module names no card.
//!
//! A plan is a JSON file that belongs to one exact 20-card list. It holds up to 24 small "terms".
//! A term says: when the position after my turn looks like THIS, nudge the planner's score by
//! THAT much. The planner's own evaluator still does the scoring; the plan only adds nudges, and
//! their sum is capped. A finished game gets no nudge, so a plan can never be traded for a win.
//!
//! The file is read from the path in the environment variable `F1_PLAN_FILE`. A planner whose own
//! list is not exactly the plan's list ignores the file, so the opposing pilot in the same
//! process is untouched. No file, no change: the planner is then bit-for-bit the plain pilot.
//!
//! What a term can see (all read from the position; "mine" is the plan's side):
//!   turn, points, hand_size, deck_size, bench_count, in_play, energy_on, remaining_hp, tools_on,
//!   in_hand (mine only: the opponent's hand is hidden), in_discard, stadium.
//! A term cannot see which moves were made, only the position they left.
//!
//! Disposable by design: a plan is rewritten when the list or the card pool changes. Adding a deck
//! needs a new JSON file and no rebuild.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use rand::rngs::StdRng;
use serde::Deserialize;

use super::ValueFunction;
use crate::actions::{apply_action, Action};
use crate::models::{Card, PlayedCard};
use crate::{Deck, State};

pub const NO_SEAT: usize = usize::MAX;
const MAX_TERMS: usize = 24;
const MAX_TERM_VALUE: f64 = 0.2;
const MAX_CAP: f64 = 0.5;
const KINDS: [&str; 12] = [
    "turn", "points", "hand_size", "deck_size", "bench_count", "in_play", "energy_on", "remaining_hp", "tools_on", "in_hand",
    "in_discard", "stadium",
];

fn default_where() -> String {
    "any".to_string()
}
fn default_side() -> String {
    "mine".to_string()
}
fn default_cap() -> f64 {
    0.3
}

/// One number read from a position, with optional bounds (as a condition) or a cap (as a multiplier).
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub kind: String,
    /// Card names (exactly as printed), or card ids such as "B4a 005" for a list that runs two different cards with
    /// the same name. Empty = any card.
    #[serde(default)]
    pub cards: Vec<String>,
    /// The entries of `cards` that are card ids, normalised; filled in by [`DeckPlan::parse`].
    #[serde(skip)]
    ids: Vec<String>,
    /// Only for `tools_on`: count a Pokemon only if it holds one of these Tools (names or card ids). Empty = any Tool.
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(skip)]
    tool_ids: Vec<String>,
    /// Some(true) = only Pokemon ex, Some(false) = only non-ex.
    #[serde(default)]
    pub ex: Option<bool>,
    /// "active", "bench" or "any".
    #[serde(rename = "where", default = "default_where")]
    pub place: String,
    /// "mine" or "opp".
    #[serde(default = "default_side")]
    pub side: String,
    /// For energy_on and remaining_hp: "max" (default), "min" or "sum" over the matching Pokemon.
    #[serde(default)]
    pub agg: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// Only for `times`: the multiplier never exceeds this.
    #[serde(default)]
    pub cap: Option<f64>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Term {
    pub name: String,
    /// The plain-language reason, for the person reading the plan. Not used by the planner.
    #[serde(default)]
    pub why: String,
    /// Every condition must hold.
    #[serde(default)]
    pub when: Vec<Probe>,
    /// The nudge, in the evaluator's units (-1 = lost, +1 = won).
    pub value: f64,
    /// Optional: multiply the nudge by this number (capped by its `cap`).
    #[serde(default)]
    pub times: Option<Probe>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct DeckPlan {
    pub deck_name: String,
    /// The 20 card ids of the list this plan belongs to.
    pub applies_to: Vec<String>,
    /// The sum of all nudges is kept within plus or minus this.
    #[serde(default = "default_cap")]
    pub cap: f64,
    #[serde(default)]
    pub notes: String,
    pub terms: Vec<Term>,
}

fn norm_id(id: &str) -> String {
    let id = id.trim();
    match id.rsplit_once(' ') {
        Some((set, number)) => match number.trim().parse::<u32>() {
            Ok(n) => format!("{} {:03}", set.trim(), n),
            Err(_) => id.to_string(),
        },
        None => id.to_string(),
    }
}

/// "B4a 005", "P-A 7": one set code, one space, a number. A printed card name never has this shape.
fn looks_like_id(entry: &str) -> bool {
    match entry.trim().split_once(' ') {
        Some((set, number)) => !set.is_empty() && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

fn is_ex(pokemon: &PlayedCard) -> bool {
    pokemon.card.name_str().ends_with(" ex")
}

impl Probe {
    fn check(&self, what: &str) -> Result<(), String> {
        if !KINDS.contains(&self.kind.as_str()) {
            return Err(format!("{what}: unknown kind '{}' (known: {})", self.kind, KINDS.join(", ")));
        }
        if !["active", "bench", "any"].contains(&self.place.as_str()) {
            return Err(format!("{what}: 'where' must be active, bench or any"));
        }
        if !["mine", "opp"].contains(&self.side.as_str()) {
            return Err(format!("{what}: 'side' must be mine or opp"));
        }
        if let Some(agg) = &self.agg {
            if !["max", "min", "sum"].contains(&agg.as_str()) {
                return Err(format!("{what}: 'agg' must be max, min or sum"));
            }
        }
        if !self.tools.is_empty() && self.kind != "tools_on" {
            return Err(format!("{what}: 'tools' is only for kind tools_on"));
        }
        if self.kind == "in_hand" && self.side == "opp" {
            return Err(format!("{what}: in_hand is for 'mine' only (the opponent's hand is hidden; use hand_size)"));
        }
        if ["in_hand", "in_discard", "stadium"].contains(&self.kind.as_str()) && self.cards.is_empty() {
            return Err(format!("{what}: kind '{}' needs 'cards'", self.kind));
        }
        Ok(())
    }

    /// Fill `ids` from the entries of `cards` that are card ids.
    fn prepare(&mut self) {
        self.ids = self.cards.iter().filter(|entry| looks_like_id(entry)).map(|entry| norm_id(entry)).collect();
        self.tool_ids = self.tools.iter().filter(|entry| looks_like_id(entry)).map(|entry| norm_id(entry)).collect();
    }

    /// Is this attached Tool one the reading asks for (any Tool when `tools` is empty)?
    fn wants_tool(&self, tool: &Card) -> bool {
        self.tools.is_empty()
            || self.tools.iter().any(|name| name == tool.name_str())
            || (!self.tool_ids.is_empty() && self.tool_ids.contains(&norm_id(&tool.get_id())))
    }

    /// Does one of `cards` name this card, by printed name or by card id?
    fn names(&self, card: &Card) -> bool {
        self.cards.iter().any(|name| name == card.name_str()) || (!self.ids.is_empty() && self.ids.contains(&norm_id(&card.get_id())))
    }

    fn slot_matches(&self, index: usize, pokemon: &PlayedCard) -> bool {
        let place = match self.place.as_str() {
            "active" => index == 0,
            "bench" => index > 0,
            _ => true,
        };
        place && (self.cards.is_empty() || self.names(&pokemon.card)) && self.ex.map_or(true, |want| is_ex(pokemon) == want)
    }

    fn fold(&self, values: impl Iterator<Item = f64>) -> f64 {
        let agg = self.agg.as_deref().unwrap_or("max");
        let mut any = false;
        let mut out = 0.0;
        for v in values {
            out = if !any {
                v
            } else {
                match agg {
                    "sum" => out + v,
                    "min" => out.min(v),
                    _ => out.max(v),
                }
            };
            any = true;
        }
        out
    }

    pub fn value(&self, state: &State, me: usize) -> f64 {
        let p = if self.side == "opp" { 1 - me } else { me };
        let slots = || state.in_play_pokemon[p].iter().enumerate().filter_map(|(i, slot)| slot.as_ref().map(|pokemon| (i, pokemon))).filter(|(i, pokemon)| self.slot_matches(*i, pokemon));
        match self.kind.as_str() {
            "turn" => state.turn_count as f64,
            "points" => state.points[p] as f64,
            "hand_size" => state.hands[p].len() as f64,
            "deck_size" => state.decks[p].cards.len() as f64,
            "bench_count" => state.in_play_pokemon[p].iter().skip(1).filter(|slot| slot.is_some()).count() as f64,
            "in_play" => slots().count() as f64,
            "energy_on" => self.fold(slots().map(|(_, pokemon)| pokemon.attached_energy.len() as f64)),
            "remaining_hp" => self.fold(slots().map(|(_, pokemon)| pokemon.get_remaining_hp() as f64)),
            "tools_on" => slots().filter(|(_, pokemon)| pokemon.attached_tools.iter().any(|tool| self.wants_tool(tool))).count() as f64,
            "in_hand" => state.hands[me].iter().filter(|card| self.names(card)).count() as f64,
            "in_discard" => state.discard_piles[p].iter().filter(|card| self.names(card)).count() as f64,
            "stadium" => state.active_stadium.as_ref().map_or(0.0, |card| if self.names(card) { 1.0 } else { 0.0 }),
            _ => 0.0,
        }
    }

    fn holds(&self, state: &State, me: usize) -> bool {
        let v = self.value(state, me);
        self.min.map_or(true, |min| v >= min) && self.max.map_or(true, |max| v <= max)
    }
}

impl DeckPlan {
    pub fn parse(text: &str) -> Result<DeckPlan, String> {
        let mut plan: DeckPlan = serde_json::from_str(text).map_err(|error| format!("plan file: {error}"))?;
        for term in &mut plan.terms {
            term.when.iter_mut().for_each(Probe::prepare);
            if let Some(times) = &mut term.times {
                times.prepare();
            }
        }
        if plan.terms.len() > MAX_TERMS {
            return Err(format!("plan file: {} terms, at most {MAX_TERMS}", plan.terms.len()));
        }
        if !(plan.cap > 0.0 && plan.cap <= MAX_CAP) {
            return Err(format!("plan file: cap must be above 0 and at most {MAX_CAP}"));
        }
        if plan.applies_to.len() != 20 {
            return Err(format!("plan file: applies_to holds {} card ids, a list has 20", plan.applies_to.len()));
        }
        for term in &plan.terms {
            if !(term.value.is_finite() && term.value.abs() <= MAX_TERM_VALUE) {
                return Err(format!("term '{}': value must be within plus or minus {MAX_TERM_VALUE}", term.name));
            }
            for probe in &term.when {
                probe.check(&format!("term '{}'", term.name))?;
                if probe.min.is_none() && probe.max.is_none() {
                    return Err(format!("term '{}': a condition needs 'min' or 'max'", term.name));
                }
            }
            if let Some(times) = &term.times {
                times.check(&format!("term '{}' times", term.name))?;
            }
        }
        Ok(plan)
    }

    pub fn belongs_to(&self, deck: &Deck) -> bool {
        let mut mine: Vec<String> = deck.cards.iter().map(|card| norm_id(&card.get_id())).collect();
        let mut wanted: Vec<String> = self.applies_to.iter().map(|id| norm_id(id)).collect();
        mine.sort();
        wanted.sort();
        mine == wanted
    }

    /// The sum of the nudges for the plan's side `me` on this position, within the cap. Zero once the game is over.
    pub fn score(&self, state: &State, me: usize) -> f64 {
        if state.is_game_over() {
            return 0.0;
        }
        let mut total = 0.0;
        for term in &self.terms {
            if term.when.iter().all(|probe| probe.holds(state, me)) {
                let times = match &term.times {
                    Some(probe) => {
                        let v = probe.value(state, me).max(0.0);
                        probe.cap.map_or(v, |cap| v.min(cap))
                    }
                    None => 1.0,
                };
                total += term.value * times;
            }
        }
        total.clamp(-self.cap, self.cap)
    }

    /// The names of the terms that hold on this position (for traces and tests).
    pub fn active_terms(&self, state: &State, me: usize) -> Vec<&str> {
        self.terms.iter().filter(|term| term.when.iter().all(|probe| probe.holds(state, me))).map(|term| term.name.as_str()).collect()
    }
}

/// The plan in `F1_PLAN_FILE`, if the variable is set and the plan belongs to exactly this list. A file that does not
/// parse stops the run: a silently ignored plan would be reported as a tested one.
pub fn load_for(deck: &Deck) -> Option<Arc<DeckPlan>> {
    let path = std::env::var("F1_PLAN_FILE").ok().filter(|path| !path.is_empty())?;
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("F1_PLAN_FILE {path}: {error}"));
    let plan = DeckPlan::parse(&text).unwrap_or_else(|error| panic!("F1_PLAN_FILE {path}: {error}"));
    if !plan.belongs_to(deck) {
        return None;
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| eprintln!("deck plan '{}' ({} terms, cap {}) is in use for its list", plan.deck_name, plan.terms.len(), plan.cap));
    Some(Arc::new(plan))
}

/// The evaluator with the plan's nudges. Seen from the plan's own seat the nudge is added; seen from the other seat
/// (the planner also scores positions from the opponent's side in its play-ons) it is subtracted. Until the planner
/// has been asked for a move the seat is unknown and nothing is added.
pub fn wrap(base: ValueFunction, plan: Arc<DeckPlan>, seat: Arc<AtomicUsize>) -> ValueFunction {
    Box::new(move |state: &State, player: usize| {
        let value = base(state, player);
        let mine = seat.load(Ordering::Relaxed);
        if mine == NO_SEAT {
            value
        } else if player == mine {
            value + plan.score(state, mine)
        } else {
            value - plan.score(state, mine)
        }
    })
}

/// At setup the planner takes its helper's placement. With a plan, the placement whose resulting position the plan
/// scores highest is taken instead, when the plan tells the placements apart; otherwise `None` (the helper's move).
pub fn setup_choice(plan: &DeckPlan, visible: &State, me: usize, actions: &[Action], helper_move: &Action, rng: &StdRng) -> Option<Action> {
    let score_after = |action: &Action| -> Option<f64> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut state = visible.clone();
            let mut rng = rng.clone();
            apply_action(&mut rng, &mut state, action);
            plan.score(&state, me)
        }))
        .ok()
    };
    let helper = score_after(helper_move)?;
    let mut best: Option<(f64, &Action)> = None;
    for action in actions {
        let score = score_after(action)?;
        if best.map_or(true, |(top, _)| score > top + 1e-9) {
            best = Some((score, action));
        }
    }
    match best {
        Some((score, action)) if score > helper + 1e-9 => Some(action.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = r#"{
        "deck_name": "test", "applies_to": ["A1 001","A1 001","A1 002","A1 002","A1 003","A1 003","A1 004","A1 004","A1 005","A1 005",
        "A1 006","A1 006","A1 007","A1 007","A1 008","A1 008","A1 009","A1 009","A1 010","A1 010"],
        "terms": [
            {"name": "early bench", "why": "test", "when": [{"kind": "turn", "max": 4}], "value": 0.05, "times": {"kind": "bench_count", "cap": 2}},
            {"name": "never", "when": [{"kind": "points", "min": 9}], "value": 0.2}
        ]}"#;

    #[test]
    fn a_plan_parses_and_bad_plans_are_refused() {
        let plan = DeckPlan::parse(PLAN).expect("parses");
        assert_eq!(plan.terms.len(), 2);
        assert_eq!(plan.cap, 0.3);
        assert!(DeckPlan::parse(&PLAN.replace("\"turn\"", "\"moves_made\"")).is_err());
        assert!(DeckPlan::parse(&PLAN.replace("0.05", "0.9")).is_err());
        assert!(DeckPlan::parse(&PLAN.replace("\"test\", \"applies_to\"", "\"test\", \"surprise\": 1, \"applies_to\"")).is_err());
    }

    #[test]
    fn an_empty_board_scores_only_terms_that_hold() {
        let plan = DeckPlan::parse(PLAN).expect("parses");
        let state = State::default();
        assert_eq!(plan.score(&state, 0), 0.0);
        assert_eq!(plan.active_terms(&state, 0), vec!["early bench"]);
    }

    /// A list can run two different cards with one printed name. A term then names one of them by card id.
    #[test]
    fn a_card_id_tells_two_same_named_cards_apart() {
        use crate::card_ids::CardId;
        use crate::database::get_card_by_enum;
        let text = PLAN.replace(
            r#"{"name": "never", "when": [{"kind": "points", "min": 9}], "value": 0.2}"#,
            r#"{"name": "by name", "when": [{"kind": "in_play", "cards": ["Serperior"], "min": 2}], "value": 0.01},
               {"name": "by id", "when": [{"kind": "in_play", "cards": ["B4a 5"], "min": 1, "max": 1}], "value": 0.01},
               {"name": "other id", "when": [{"kind": "in_play", "cards": ["A1a 006"], "where": "active", "min": 1}], "value": 0.01},
               {"name": "id in hand", "when": [{"kind": "in_hand", "cards": ["B4a 005"], "min": 1}], "value": 0.01}"#,
        );
        let plan = DeckPlan::parse(&text).expect("parses");
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(PlayedCard::from_card(&get_card_by_enum(CardId::A1a006Serperior)));
        state.in_play_pokemon[0][1] = Some(PlayedCard::from_card(&get_card_by_enum(CardId::B4a005Serperior)));
        let active = plan.active_terms(&state, 0);
        assert!(active.contains(&"by name") && active.contains(&"by id") && active.contains(&"other id"), "{active:?}");
        assert!(!active.contains(&"id in hand"));
        state.hands[0].push(get_card_by_enum(CardId::B4a005Serperior));
        assert!(plan.active_terms(&state, 0).contains(&"id in hand"));
        assert!(looks_like_id("P-A 007") && !looks_like_id("Serperior") && !looks_like_id("Professor's Research"));
    }

    /// `tools_on` can ask for one named Tool, so a plan can say which Tool belongs on which Pokemon.
    #[test]
    fn a_tool_can_be_named() {
        use crate::card_ids::CardId;
        use crate::database::get_card_by_enum;
        let card = |id: &str| get_card_by_enum(CardId::from_card_id(id).expect("card id"));
        let text = PLAN.replace(
            r#"{"name": "never", "when": [{"kind": "points", "min": 9}], "value": 0.2}"#,
            r#"{"name": "cape on regal", "when": [{"kind": "tools_on", "cards": ["B4a 005"], "tools": ["Leaf Cape"], "min": 1}], "value": 0.01},
               {"name": "poncho on regal", "when": [{"kind": "tools_on", "cards": ["B4a 005"], "tools": ["Protective Poncho"], "min": 1}], "value": 0.01},
               {"name": "poncho by id on totem", "when": [{"kind": "tools_on", "cards": ["A1a 006"], "tools": ["B2 147"], "where": "bench", "min": 1}], "value": 0.01},
               {"name": "any tool", "when": [{"kind": "tools_on", "min": 2}], "value": 0.01}"#,
        );
        let plan = DeckPlan::parse(&text).expect("parses");
        let mut state = State::default();
        state.in_play_pokemon[0][0] = Some(PlayedCard::from_card(&card("B4a 005")).with_tool(card("A3 147")));
        state.in_play_pokemon[0][1] = Some(PlayedCard::from_card(&card("A1a 006")).with_tool(card("B2 147")));
        let active = plan.active_terms(&state, 0);
        assert!(active.contains(&"cape on regal") && active.contains(&"poncho by id on totem") && active.contains(&"any tool"), "{active:?}");
        assert!(!active.contains(&"poncho on regal"));
        assert!(DeckPlan::parse(&PLAN.replace(r#"{"kind": "points", "min": 9}"#, r#"{"kind": "points", "tools": ["Leaf Cape"], "min": 9}"#)).is_err());
    }

    #[test]
    fn card_ids_compare_whatever_the_padding() {
        assert_eq!(norm_id("B1a 24"), norm_id("B1a 024"));
        assert_ne!(norm_id("B1a 024"), norm_id("B1 024"));
    }
}
