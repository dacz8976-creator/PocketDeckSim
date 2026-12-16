//! `kz<N>`: km<N>'s search with an evaluator that reads ALL its weights and switches at run time from a JSON config
//! (big swings sprint, track kz, Nov 5 2026; an experiment, not adopted). Interface: `~/sprint/arena/KZ_INTERFACE.md`.
//!
//! - The config comes from `kz<N>@<path>` in the player code, or from the file named by `KZ_CONFIG`, or, with neither,
//!   is km's settings. A file is parsed once, when its player code is parsed, and cached; the search never parses.
//! - The score is one dot product, weights times [`TERM_NAMES`]' terms, in the order km's score adds them, so with km's
//!   config the sum is the same float as `public_clock_effect_km_value_function` (checked by [`selftest`]).
//! - [`feature_vector`] is that term vector for a state and a side, so `score == dot(weights, terms)` always.
//!
//! The information boundary: the player only ever sees `decision_fn`'s observation (opponent hand and deck `Unknown`, own
//! deck contents in a hypothetical order). The opponent's side of every term reads the board and counts only;
//! [`selftest`] blanks the opponent's hand and deck on raw game states and requires every term to stay the same.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use rand::{rngs::StdRng, SeedableRng};
use serde::{Deserialize, Serialize};

use super::*;
use crate::observation::{with_public_pricing, PlayerObservation};
use crate::players::expectiminimax_player::{ExpectiMiniMaxPlayer, ValueFunction};
use crate::players::public_pricing_player::PublicPricingPlayer;
use crate::players::{create_players, parse_player_code};
use crate::{Deck, Game};

/// The file a bare `kz<N>` reads. Unset or empty: km's settings.
pub const CONFIG_ENV: &str = "KZ_CONFIG";

macro_rules! term_table {
    ($($name:ident = $default:expr,)*) => {
        /// One weight per term of the score. A key left out of the JSON keeps km's value (below).
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct KzWeights { $(pub $name: f64,)* }

        impl Default for KzWeights {
            fn default() -> Self { KzWeights { $($name: $default,)* } }
        }

        impl KzWeights {
            fn to_array(&self) -> [f64; N_TERMS] { [$(self.$name,)*] }
        }

        /// The terms' names, in the order the score adds them. These are also the weights' JSON keys.
        pub const TERM_NAMES: [&str; N_TERMS] = [$(stringify!($name),)*];

        #[allow(non_camel_case_types, dead_code)]
        #[derive(Clone, Copy)]
        enum T { $($name,)* COUNT }

        /// How many terms the score adds.
        pub const N_TERMS: usize = T::COUNT as usize;
    };
}

term_table! {
    // km's 13 weights (`ValueFunctionParams::baseline`), in the order its score adds them.
    points = 10_000.0,
    pokemon_value = 1.0,
    hand_size = 1.0,
    deck_size = 1.0,
    active_retreat_cost = 1.0,
    active_pokemon_online_score = 500.0,
    active_safety = 1.0,
    active_has_tool = 10.0,
    is_winner = 100_000.0,
    turns_until_opponent_wins = 100.0,
    online_pokemon_count = 0.0,
    energy_distance_to_online = 0.0,
    opponent_discard_size = 0.1,
    // Sub-terms km adds with a fixed weight or a switch: the discard-Energy credit (km: pokemon_value's 1), the
    // opening-Active term (km: 1), the best benched attacker's readiness (`bench_attacker_weight`; km: 0, kq: 250).
    fuel_credit = 1.0,
    opening_term = 1.0,
    bench_attacker = 0.0,
}

/// Which threat clock feeds `turns_until_opponent_wins`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockMode {
    /// As the code has always chosen: kt's clock if `defender_cuts` or `counter_damage` is on (km is), else the projected
    /// clock. On kt's clock `next_attack_reduction`, `defender_modifiers`, `zone_to_bench` and the clock half of
    /// `projected_readiness` are never read.
    #[default]
    Auto,
    /// kt's clock whatever the switches (with `defender_cuts` and `counter_damage` off it is kp's arithmetic).
    Kt,
    /// The projected clock (kp, kq, kd, kpr, kph) whatever the switches. `defender_cuts`, `counter_damage` and
    /// `stadium_bonus_in_clock` are never read.
    Projected,
}

/// Every switch. A key left out of the JSON keeps km's value (below).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KzSwitches {
    /// The additive Pokemon value (HP + damage + evolution potential) in place of HP x (Energy + 1). km: off.
    pub value_aware: bool,
    /// The evolution-aware threat scan. km: on.
    pub clock_aware: bool,
    /// The effect-aware damage estimator and the re-anchored online score. km: on.
    pub effect_aware: bool,
    /// The estimator's spread classes and the old discard credit in the additive value. km: off.
    pub reserve_aware: bool,
    pub clock_mode: ClockMode,
    pub next_attack_reduction: bool,
    pub defender_modifiers: bool,
    pub projected_readiness: bool,
    pub opening_first_turn_active: bool,
    pub opening_bench_working: bool,
    pub opening_readiness: bool,
    pub fuel_credit: bool,
    pub defender_cuts: bool,
    pub tool_by_holder: bool,
    pub counter_damage: bool,
    pub evolution_steps: bool,
    pub zone_to_bench: bool,
    pub stadium_bonus_in_clock: bool,
}

impl Default for KzSwitches {
    /// km's settings: `EvalFeatures::KM` and km's positional arguments.
    fn default() -> Self {
        KzSwitches {
            value_aware: false,
            clock_aware: true,
            effect_aware: true,
            reserve_aware: false,
            clock_mode: ClockMode::Auto,
            next_attack_reduction: false,
            defender_modifiers: false,
            projected_readiness: false,
            opening_first_turn_active: true,
            opening_bench_working: false,
            opening_readiness: false,
            fuel_credit: true,
            defender_cuts: true,
            tool_by_holder: false,
            counter_damage: false,
            evolution_steps: false,
            zone_to_bench: false,
            stadium_bonus_in_clock: true,
        }
    }
}

/// The JSON file. Every key may be left out; `{}` is km's evaluator. An unknown key is an error, so a typo can't
/// silently test nothing.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KzConfig {
    pub name: String,
    pub note: String,
    pub weights: KzWeights,
    pub switches: KzSwitches,
}

impl KzConfig {
    pub fn from_json(text: &str) -> Result<KzConfig, String> {
        serde_json::from_str(text).map_err(|error| format!("bad kz config: {error}"))
    }

    /// This config with `patch` merged over it (nested objects merge, other values replace), as a config file would be.
    pub fn patched(&self, patch: &serde_json::Value) -> Result<KzConfig, String> {
        fn merge(base: &mut serde_json::Value, patch: &serde_json::Value) {
            match (base, patch) {
                (serde_json::Value::Object(base), serde_json::Value::Object(patch)) => {
                    for (key, value) in patch {
                        merge(base.entry(key.clone()).or_insert(serde_json::Value::Null), value);
                    }
                }
                (base, patch) => *base = patch.clone(),
            }
        }
        let mut value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        merge(&mut value, patch);
        serde_json::from_value(value).map_err(|error| format!("bad kz patch: {error}"))
    }
}

/// A config ready for the search: parsed, checked, with its features and effective weights worked out.
#[derive(Debug)]
pub struct KzEval {
    pub config: KzConfig,
    /// Where the config came from (a path, or the built-in default).
    pub source: String,
    features: EvalFeatures,
    weights: [f64; N_TERMS],
}

impl KzEval {
    pub fn new(config: KzConfig, source: &str) -> Result<KzEval, String> {
        let raw = config.weights.to_array();
        if let Some(bad) = raw.iter().position(|weight| !weight.is_finite()) {
            return Err(format!("kz config {source}: weight {} is not finite", TERM_NAMES[bad]));
        }
        let s = &config.switches;
        let features = EvalFeatures {
            next_attack_reduction: s.next_attack_reduction,
            bench_attacker_weight: config.weights.bench_attacker,
            defender_modifiers: s.defender_modifiers,
            projected_readiness: s.projected_readiness,
            opening_first_turn_active: s.opening_first_turn_active,
            opening_bench_working: s.opening_bench_working,
            opening_readiness: s.opening_readiness,
            fuel_credit: s.fuel_credit,
            defender_cuts: s.defender_cuts,
            tool_by_holder: s.tool_by_holder,
            counter_damage: s.counter_damage,
            evolution_steps: s.evolution_steps,
            zone_to_bench: s.zone_to_bench,
            stadium_bonus_in_clock: s.stadium_bonus_in_clock,
        };
        let mut weights = raw;
        if !s.fuel_credit {
            weights[T::fuel_credit as usize] = 0.0;
        }
        // kt's switch 2: no flat term for a Tool on the Active.
        if s.tool_by_holder {
            weights[T::active_has_tool as usize] = 0.0;
        }
        Ok(KzEval { config, source: source.to_string(), features, weights })
    }

    /// The weights the score really uses: the config's, with a term its switch turned off at 0.
    pub fn effective_weights(&self) -> [f64; N_TERMS] {
        self.weights
    }

    /// The score of `state` for `myself`: the effective weights times the terms, added in [`TERM_NAMES`]' order.
    pub fn value(&self, state: &State, myself: usize) -> f64 {
        let terms = self.terms(state, myself, false);
        let mut score = 0.0;
        for (term, weight) in terms.iter().zip(self.weights.iter()) {
            score += term * weight;
        }
        score
    }

    /// The terms of `state` for `myself`. `all`: compute even the terms whose effective weight is 0, for the feature
    /// vector; otherwise those stay 0 and cost nothing. The base terms are always computed, as km computes them.
    fn terms(&self, state: &State, myself: usize, all: bool) -> [f64; N_TERMS] {
        let mut t = [0.0; N_TERMS];
        let s = &self.config.switches;
        let f = self.features;
        // A completed game has outcome utility only.
        if let Some(outcome) = state.winner {
            t[T::is_winner as usize] = match outcome {
                GameOutcome::Win(winner) if winner == myself => 1.0,
                GameOutcome::Win(_) => -1.0,
                GameOutcome::Tie => 0.0,
            };
            return t;
        }
        // Own development terms only, as parametric_value_function_ex6: a concealed opposing board isn't an empty one.
        if state.setup_opponent_hidden {
            t[T::pokemon_value as usize] = if s.value_aware {
                calculate_pokemon_value_damage_aware(state, myself, 1.0, false, false, false)
            } else {
                calculate_pokemon_value(state, myself, 1.0)
            };
            let (online, distance) = calculate_online_metrics(state, myself, 1.0);
            t[T::hand_size as usize] = state.hands[myself].len() as f64;
            t[T::deck_size as usize] = -(state.decks[myself].cards.len() as f64);
            t[T::active_retreat_cost as usize] = -(get_active_retreat_cost(state, myself, true) as f64);
            t[T::active_pokemon_online_score as usize] = calculate_active_pokemon_online_score_ex(
                state,
                myself,
                false,
                false,
                false,
                f.projected_readiness.then_some(Horizon::ThroughNextTurn),
                f.evolution_steps,
            );
            t[T::active_safety as usize] = calculate_active_safety(state, myself);
            t[T::online_pokemon_count as usize] = online;
            t[T::energy_distance_to_online as usize] = distance;
            if f.any_opening_switch() {
                t[T::opening_term as usize] = crate::players::opening_class::opening_active_term(
                    state,
                    myself,
                    f.opening_first_turn_active,
                    f.opening_bench_working,
                    f.opening_readiness,
                );
            }
            return t;
        }
        let opponent = (myself + 1) % 2;
        let clocks: Option<(f64, f64)> = if !s.clock_aware {
            None
        } else {
            match s.clock_mode {
                ClockMode::Auto if f.kt_clock() => {
                    Some(kt_clocks(state, myself, true, s.effect_aware, s.reserve_aware, f))
                }
                ClockMode::Kt => Some(kt_clocks(state, myself, true, s.effect_aware, s.reserve_aware, f)),
                ClockMode::Auto | ClockMode::Projected => None,
            }
        };
        let my = extract_features(
            state,
            myself,
            1.0,
            false,
            s.value_aware,
            s.clock_aware,
            s.effect_aware,
            s.reserve_aware,
            true,
            f.next_attack_reduction,
            f.defender_modifiers,
            f.projected_readiness.then_some(Horizon::ThroughNextTurn),
            f.projected_readiness.then_some(Horizon::NextAttack),
            clocks.map(|(mine, _)| mine),
            f.evolution_steps,
            f.zone_to_bench,
            true,
        );
        let opp = extract_features(
            state,
            opponent,
            1.0,
            true,
            s.value_aware,
            s.clock_aware,
            s.effect_aware,
            s.reserve_aware,
            true,
            f.next_attack_reduction,
            f.defender_modifiers,
            f.projected_readiness.then_some(Horizon::NextAttack),
            f.projected_readiness.then_some(Horizon::ThroughNextTurn),
            clocks.map(|(_, theirs)| theirs),
            f.evolution_steps,
            f.zone_to_bench,
            true,
        );
        t[T::points as usize] = my.points - opp.points;
        t[T::pokemon_value as usize] = my.pokemon_value - opp.pokemon_value;
        t[T::hand_size as usize] = my.hand_size - opp.hand_size;
        t[T::deck_size as usize] = opp.deck_size - my.deck_size;
        t[T::active_retreat_cost as usize] = -my.active_retreat_cost;
        t[T::active_pokemon_online_score as usize] = my.active_pokemon_online_score - opp.active_pokemon_online_score;
        t[T::active_safety as usize] = my.active_safety - opp.active_safety;
        t[T::active_has_tool as usize] = my.active_has_tool - opp.active_has_tool;
        t[T::is_winner as usize] = my.is_winner - opp.is_winner;
        t[T::turns_until_opponent_wins as usize] = my.turns_until_opponent_wins - opp.turns_until_opponent_wins;
        t[T::online_pokemon_count as usize] = my.online_pokemon_count - opp.online_pokemon_count;
        t[T::energy_distance_to_online as usize] = my.energy_distance_to_online - opp.energy_distance_to_online;
        t[T::opponent_discard_size as usize] = opp.discard_size;
        if all || self.weights[T::fuel_credit as usize] != 0.0 {
            // Over the pile R's projection left, or the whole pile with R off, as parametric_value_function_ex6.
            let rest = |side: usize, horizon: Horizon| -> Vec<EnergyType> {
                match (f.projected_readiness, state.maybe_get_active(side)) {
                    (true, Some(active)) => projected_active_energy_and_discard(state, side, active, horizon).1,
                    _ => state.discard_energies[side].clone(),
                }
            };
            let my_fuel = crate::players::fuel_credit::fuel_credit(state, myself, true, &rest(myself, Horizon::ThroughNextTurn));
            let opp_fuel = crate::players::fuel_credit::fuel_credit(state, opponent, false, &rest(opponent, Horizon::NextAttack));
            t[T::fuel_credit as usize] = my_fuel - opp_fuel;
        }
        if all || self.weights[T::bench_attacker as usize] != 0.0 {
            t[T::bench_attacker as usize] = best_benched_attacker_online_score(state, myself, false, s.effect_aware, s.reserve_aware)
                - best_benched_attacker_online_score(state, opponent, true, s.effect_aware, s.reserve_aware);
        }
        t
    }
}

static ENV_CONFIG: OnceLock<Result<Arc<KzEval>, String>> = OnceLock::new();
static PATH_CONFIGS: OnceLock<Mutex<HashMap<String, Arc<KzEval>>>> = OnceLock::new();

fn eval_from_file(path: &str) -> Result<KzEval, String> {
    let expanded = match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_string(),
    };
    let text = std::fs::read_to_string(&expanded).map_err(|error| format!("kz config {expanded}: {error}"))?;
    let config = KzConfig::from_json(&text).map_err(|error| format!("kz config {expanded}: {error}"))?;
    KzEval::new(config, &expanded)
}

/// The evaluator for `kz<N>@<path>` (`Some(path)`) or a bare `kz<N>` ([`CONFIG_ENV`], else km's settings). Each file is
/// parsed once per process and shared; a change to the file during a run is not read.
pub fn load_config(path: Option<&str>) -> Result<Arc<KzEval>, String> {
    match path {
        None => ENV_CONFIG
            .get_or_init(|| match std::env::var(CONFIG_ENV) {
                Ok(file) if !file.trim().is_empty() => eval_from_file(file.trim()).map(Arc::new),
                _ => KzEval::new(KzConfig::default(), "built-in km defaults").map(Arc::new),
            })
            .clone(),
        Some(file) => {
            let cache = PATH_CONFIGS.get_or_init(|| Mutex::new(HashMap::new()));
            let mut cache = cache.lock().map_err(|_| "kz config cache poisoned".to_string())?;
            if let Some(eval) = cache.get(file) {
                return Ok(eval.clone());
            }
            let eval = Arc::new(eval_from_file(file)?);
            cache.insert(file.to_string(), eval.clone());
            Ok(eval)
        }
    }
}

/// `eval` as the search's value function.
pub fn value_function(eval: Arc<KzEval>) -> ValueFunction {
    Box::new(move |state: &State, myself: usize| eval.value(state, myself))
}

/// km's player with `eval` in place of km's evaluator: the KM arm of `get_player`, field for field.
pub fn kz_player(deck: Deck, max_depth: usize, eval: Arc<KzEval>) -> PublicPricingPlayer {
    PublicPricingPlayer {
        search: ExpectiMiniMaxPlayer {
            deck,
            max_depth,
            write_debug_trees: false,
            value_function: value_function(eval),
            opponent_ply: 0,
            consistent_horizon: false,
            soft_opponent: false,
        },
    }
}

/// Every term of `state` for `side`, named, computed even where its weight is 0. Always
/// `eval.value(state, side) == dot(eval.effective_weights(), terms)`.
///
/// `state` is read as given: pass a search state from an observation ([`observed_feature_array`]) unless the state is
/// already one. The opponent's hidden zones are never read; `side`'s own deck and hand are, as a player may.
pub fn feature_vector(state: &State, side: usize, eval: &KzEval) -> Vec<(&'static str, f64)> {
    TERM_NAMES.iter().copied().zip(feature_array(state, side, eval)).collect()
}

/// [`feature_vector`]'s values, in [`TERM_NAMES`]' order.
pub fn feature_array(state: &State, side: usize, eval: &KzEval) -> [f64; N_TERMS] {
    with_public_pricing(|| eval.terms(state, side, true))
}

/// [`feature_array`] on the state `observation`'s player would search from (`seed` picks the hypothetical order of its
/// own deck, which no term depends on except through that deck's contents).
pub fn observed_feature_array(observation: &PlayerObservation, eval: &KzEval, seed: u64) -> [f64; N_TERMS] {
    let mut rng = StdRng::seed_from_u64(seed);
    let state = observation.search_state(&mut rng);
    feature_array(&state, observation.actor, eval)
}

/// What [`selftest`] found.
#[derive(Debug, Default)]
pub struct SelftestReport {
    pub games: u64,
    pub states: u64,
    pub failures: Vec<String>,
}

/// Plays km3 v km3 games and checks, on every state after every tick, for both sides, on the state as that side would
/// search it and on the raw game state:
/// 1. km's defaults score exactly what `public_clock_effect_km_value_function` scores;
/// 2. `probe`'s score is the dot product of its effective weights and its feature vector;
/// 3. blanking the opponent's hand and deck on the raw state changes none of `probe`'s terms (the boundary).
pub fn selftest(deck_a: &Deck, deck_b: &Deck, games: u64, seed: u64, probe: &KzEval) -> SelftestReport {
    let km_defaults = KzEval::new(KzConfig::default(), "built-in km defaults").expect("km's defaults are valid");
    let code = parse_player_code("km3").expect("km3 parses");
    let mut report = SelftestReport::default();
    let fail = |report: &mut SelftestReport, message: String| {
        if report.failures.len() < 20 {
            report.failures.push(message);
        }
    };
    for game_index in 0..games {
        let players = create_players(deck_a.clone(), deck_b.clone(), vec![code.clone(), code.clone()]);
        let mut game = Game::new(players, seed + game_index);
        let mut ticks = 0;
        while !game.is_game_over() && ticks < 5000 {
            game.play_tick();
            ticks += 1;
            let raw = game.get_state_clone();
            for side in 0..2 {
                report.states += 1;
                let observation = game.observation(side);
                let mut rng = StdRng::seed_from_u64(seed ^ ticks);
                let searched = observation.search_state(&mut rng);
                for (what, state) in [("searched", &searched), ("raw", &raw)] {
                    with_public_pricing(|| {
                        let km = public_clock_effect_km_value_function(state, side);
                        let kz = km_defaults.value(state, side);
                        if km != kz {
                            fail(&mut report, format!("game {game_index} tick {ticks} side {side} {what}: km {km} kz {kz}"));
                        }
                        let dot: f64 = feature_array(state, side, probe)
                            .iter()
                            .zip(probe.effective_weights().iter())
                            .map(|(term, weight)| term * weight)
                            .sum();
                        let score = probe.value(state, side);
                        if (dot - score).abs() > 1e-6 {
                            fail(&mut report, format!("game {game_index} tick {ticks} side {side} {what}: dot {dot} score {score}"));
                        }
                    });
                }
                let opponent = (side + 1) % 2;
                let mut blanked = raw.clone();
                blanked.hands[opponent].fill(Card::Unknown);
                blanked.decks[opponent].cards.fill(Card::Unknown);
                let (real, blank) = (feature_array(&raw, side, probe), feature_array(&blanked, side, probe));
                for index in 0..N_TERMS {
                    if real[index] != blank[index] {
                        fail(
                            &mut report,
                            format!(
                                "game {game_index} tick {ticks} side {side}: {} reads the opponent's hidden zones: {} v {}",
                                TERM_NAMES[index], real[index], blank[index]
                            ),
                        );
                    }
                }
            }
        }
        report.games += 1;
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::load_test_decks;

    #[test]
    fn km_defaults_match_km_features_and_weights() {
        let eval = KzEval::new(KzConfig::default(), "test").unwrap();
        assert_eq!(format!("{:?}", eval.features), format!("{:?}", EvalFeatures::KM));
        let km = ValueFunctionParams::baseline();
        let weights = KzWeights::default();
        assert_eq!(km.points, weights.points);
        assert_eq!(km.active_pokemon_online_score, weights.active_pokemon_online_score);
        assert_eq!(km.online_pokemon_count, weights.online_pokemon_count);
        assert_eq!(km.opponent_discard_size, weights.opponent_discard_size);
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        assert!(KzConfig::from_json(r#"{"weights": {"pointz": 1}}"#).is_err());
        assert!(KzConfig::from_json(r#"{"switches": {"value_awar": true}}"#).is_err());
        assert_eq!(KzConfig::from_json("{}").unwrap(), KzConfig::default());
    }

    #[test]
    fn selftest_passes_on_the_test_decks() {
        let (deck_a, deck_b) = load_test_decks();
        let probe = KzEval::new(
            KzConfig::from_json(r#"{"weights": {"bench_attacker": 250, "online_pokemon_count": 50}, "switches": {"value_aware": true, "tool_by_holder": true}}"#)
                .unwrap(),
            "test",
        )
        .unwrap();
        let report = selftest(&deck_a, &deck_b, 2, 7, &probe);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
    }
}
