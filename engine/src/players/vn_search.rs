//! vn (big-swings sprint): a selective, deeper search on the trained evaluator: `vnw<w1>_<w2>_...`.
//!
//! km's search looks a fixed 3 actions ahead at full width, which is too shallow to see a whole turn of a
//! setup deck (search, place, evolve, attach, attack) and too wide to go deeper. With an evaluator that scores
//! any position from either side of the turn boundary, the search can spend its depth where it matters: at each
//! ply below the root it scores every legal action one step ahead, then searches only the best few further.
//!
//! `vnw3_2_2`: every root action, then the 3 best replies to it, then the 2 best, then the 2 best: up to 4 actions
//! deep on the player's own turn. It stops at the turn boundary, like km's (`opponent_ply` 0): what the opponent
//! can do about the resulting board is the evaluator's job. Everything else follows
//! `expectiminimax_with_public_reply` with no opponent ply: forced continuations cost no depth, unpriced actions
//! score the state they start from, a proven immediate opposing win scores as a loss.
//!
//! The same information as km's search: it starts from `PlayerObservation::search_state`, with the opponent's
//! hand and deck Unknown, and public pricing on.

use log::LevelFilter;
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};

use super::expectiminimax_player::ValueFunction;
use super::public_reply::{PublicReplyAssessment, PublicReplyProvenance};
use super::Player;
use crate::actions::{try_forecast_action, Action, SimpleAction};
use crate::models::Card;
use crate::observation::{hidden_continuation_reason, with_public_pricing, PlayerObservation};
use crate::state::GameOutcome;
use crate::{Deck, State};

pub struct VnSearchPlayer {
    pub deck: Deck,
    /// Children searched further at each ply below the root. Its length + 1 is the depth in actions.
    pub widths: Vec<usize>,
    pub value_function: ValueFunction,
    /// `vnt`: a line that runs out of depth on the player's own turn ends the turn there before it is scored, so
    /// every comparison is between boards at the same point of the game, the start of the opponent's turn.
    pub end_turn_leaves: bool,
    /// Scale of Gumbel noise on the root scores, for generating training data only. 0 in play.
    pub root_noise: f64,
}

impl std::fmt::Debug for VnSearchPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VnSearchPlayer({:?})", self.widths)
    }
}

/// The same frame test as `expectiminimax_player::is_current_promotion_frame`.
fn is_promotion_frame(state: &State, frame_actor: usize, choices: &[SimpleAction]) -> bool {
    if state.turn_count == 0
        || state.setup_opponent_hidden
        || choices.is_empty()
        || state.in_play_pokemon.get(frame_actor).is_none()
        || state.in_play_pokemon[frame_actor][0].is_some()
    {
        return false;
    }
    let mut current_bench = state.enumerate_bench_pokemon(frame_actor).map(|(idx, _)| idx).collect::<Vec<_>>();
    current_bench.sort_unstable();
    let mut offered = Vec::with_capacity(choices.len());
    for choice in choices {
        match choice {
            SimpleAction::Promote { player, in_play_idx }
                if *player == frame_actor
                    && state.in_play_pokemon[frame_actor].get(*in_play_idx).is_some_and(|slot| slot.is_some()) =>
            {
                offered.push(*in_play_idx);
            }
            _ => return false,
        }
    }
    offered.sort_unstable();
    offered == current_bench
}

impl VnSearchPlayer {
    fn leaf(&self, state: &State, myself: usize, ply: usize) -> f64 {
        // A sooner win is worth a hair more, so the search doesn't dawdle on a certain win.
        if state.winner == Some(GameOutcome::Win(myself)) {
            return 1.0 + 1e-6 * (self.widths.len() + 1).saturating_sub(ply) as f64;
        }
        (self.value_function)(state, myself)
    }

    /// The position at a turn boundary: a loss if the public-reply guard proves the opponent wins at once.
    fn boundary(&self, state: &State, myself: usize, ply: usize, provenance: PublicReplyProvenance) -> f64 {
        if matches!(provenance.assess(state, myself), PublicReplyAssessment::ProvenImmediateWin { .. }) {
            return -1.0;
        }
        self.leaf(state, myself, ply)
    }

    fn action_value(
        &self,
        rng: &mut StdRng,
        state: &State,
        action: &Action,
        ply: usize,
        myself: usize,
        provenance: PublicReplyProvenance,
    ) -> f64 {
        if hidden_continuation_reason(state, action).is_some() {
            return self.leaf(state, myself, ply);
        }
        let provenance = provenance.advance(state, action);
        let Ok(forecast) = try_forecast_action(state, action) else {
            return self.leaf(state, myself, ply);
        };
        let (probabilities, mutations) = forecast.into_branches();
        let mut total = 0.0;
        for (probability, mutation) in probabilities.iter().zip(mutations) {
            let mut outcome = state.clone();
            mutation(rng, &mut outcome, action);
            total += probability * self.node_value(rng, &outcome, ply, myself, provenance);
        }
        total
    }

    fn best_or_worst(
        &self,
        rng: &mut StdRng,
        state: &State,
        actions: &[Action],
        actor: usize,
        ply: usize,
        myself: usize,
        provenance: PublicReplyProvenance,
    ) -> f64 {
        let mut value = if actor == myself { f64::NEG_INFINITY } else { f64::INFINITY };
        for action in actions {
            let v = self.action_value(rng, state, action, ply, myself, provenance);
            value = if actor == myself { value.max(v) } else { value.min(v) };
        }
        value
    }

    fn node_value(
        &self,
        rng: &mut StdRng,
        state: &State,
        ply: usize,
        myself: usize,
        provenance: PublicReplyProvenance,
    ) -> f64 {
        if state.winner.is_some() {
            return self.leaf(state, myself, ply);
        }
        if let Some((_, choices)) = state.move_generation_stack.last() {
            if choices.is_empty() {
                return self.leaf(state, myself, ply);
            }
        }
        // Forced continuations cost no depth: the end of a turn, an attack's own pending choices, a promotion.
        let forced_end_turn = state.turn_count > 0
            && match state.move_generation_stack.last() {
                Some((_, choices)) => matches!(
                    choices.as_slice(),
                    [SimpleAction::EndTurn
                        | SimpleAction::ResolveKnockoutPoints { .. }
                        | SimpleAction::ResolveAttackRetaliation { .. }
                        | SimpleAction::ResolvePokemonCheckup
                        | SimpleAction::FinishPokemonCheckup
                        | SimpleAction::ResolveEndTurnEvolution { .. }]
                ),
                None => state.end_turn_pending,
            };
        if forced_end_turn {
            let (_, actions) = state.generate_possible_actions();
            return self.action_value(rng, state, &actions[0], ply, myself, provenance);
        }
        let queued_attack_damage = state.move_generation_stack.last().is_some_and(|(_, choices)| {
            !choices.is_empty()
                && choices.iter().all(|choice| {
                    matches!(
                        choice,
                        SimpleAction::ApplyQueuedAttackDamage { .. } | SimpleAction::ChooseRandomEvolutionTarget { .. }
                    )
                })
        });
        let promotion = state
            .move_generation_stack
            .last()
            .is_some_and(|(actor, choices)| is_promotion_frame(state, *actor, choices));
        if state.pending_attack_coin_choice.is_some()
            || state.pending_misty_target_choice.is_some()
            || state.pending_trainer_coin_choice.is_some()
            || queued_attack_damage
            || promotion
        {
            let (actor, actions) = state.generate_possible_actions();
            return self.best_or_worst(rng, state, &actions, actor, ply, myself, provenance);
        }
        if state.current_player != myself {
            // The turn has passed, or a hidden opponent is to act: stop here, as km's blind search does.
            let hidden = state.hands[state.current_player].contains(&Card::Unknown)
                || state.decks[state.current_player].cards.contains(&Card::Unknown)
                || state.decks[state.current_player].energy_types.is_empty();
            if hidden || ply >= self.widths.len() {
                return self.boundary(state, myself, ply, provenance);
            }
        }
        if ply >= self.widths.len() {
            if self.end_turn_leaves && ply < self.widths.len() + 8 {
                let (actor, actions) = state.generate_possible_actions();
                if actor == myself {
                    if let Some(end) = actions.iter().find(|a| !a.is_stack && matches!(a.action, SimpleAction::EndTurn)) {
                        // The forced part of ending the turn costs no depth, and this can't come back here on our
                        // own turn except through an effect that hands the turn back: the ply cap stops that.
                        return self.action_value(rng, state, end, ply + 1, myself, provenance);
                    }
                }
            }
            return self.leaf(state, myself, ply);
        }
        let (actor, actions) = state.generate_possible_actions();
        if actor != myself {
            // The opponent must act during our turn: a choice our action caused. Assume the worst for us.
            return self.best_or_worst(rng, state, &actions, actor, ply + 1, myself, provenance);
        }
        let width = self.widths[ply];
        if width >= actions.len() {
            return self.best_or_worst(rng, state, &actions, actor, ply + 1, myself, provenance);
        }
        // Score every action one step ahead; search the best few further.
        let last = self.widths.len();
        let mut scored: Vec<(f64, usize)> = actions
            .iter()
            .enumerate()
            .map(|(i, action)| (self.action_value(rng, state, action, last, myself, provenance), i))
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut value = f64::NEG_INFINITY;
        for (_, i) in scored.iter().take(width) {
            value = value.max(self.action_value(rng, state, &actions[*i], ply + 1, myself, provenance));
        }
        value
    }

    fn choose(&self, rng: &mut StdRng, state: &State, actions: &[Action], provenance: PublicReplyProvenance) -> Action {
        let myself = actions[0].actor;
        let (mut best, mut best_value) = (0, f64::NEG_INFINITY);
        for (i, action) in actions.iter().enumerate() {
            let mut value = self.action_value(rng, state, action, 0, myself, provenance);
            if self.root_noise > 0.0 {
                let u: f64 = rng.gen::<f64>().max(1e-12);
                value += self.root_noise * -(-u.ln()).ln();
            }
            if value >= best_value {
                best = i;
                best_value = value;
            }
        }
        actions[best].clone()
    }
}

impl Player for VnSearchPlayer {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let mut observation_rng = StdRng::seed_from_u64(rng.clone().next_u64() ^ 0x50444c5f4f425331);
        let state = observation.search_state(&mut observation_rng);
        let provenance = PublicReplyProvenance::from_observation(observation);
        let original_level = log::max_level();
        log::set_max_level(LevelFilter::Info);
        let chosen = with_public_pricing(|| self.choose(rng, &state, actions, provenance));
        log::set_max_level(original_level);
        chosen
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, actions: &[Action]) -> Action {
        let chosen = with_public_pricing(|| self.choose(rng, state, actions, PublicReplyProvenance::untrusted()));
        chosen
    }

    fn get_deck(&self) -> Deck {
        self.deck.clone()
    }
}
