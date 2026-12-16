//! The whole-turn planner (`wt...`; sprint track wt, Nov 5, 2026). A new search design, not a km tweak: km<N> looks N
//! actions ahead and kx<N> varies only the first action, while a Pocket turn is often 5-10 actions.
//!
//! At each decision with two or more distinct moves, on each of several worlds sampled from the player's observation:
//!  1. enumerate the player's own lines to the END OF THE TURN (depth-first, states deduplicated, Bench order ignored,
//!     a node cap), with coins and other forecast chance as expectations, and score each end of turn with km's
//!     evaluator or a kz config (stage a);
//!  2. optionally play on from the best few distinct end-of-turn boards with km<r> on both sides for `h` more turns
//!     (h = 1: the opponent's reply; h large: to the end of the game), and score that instead (stages b and c). A "class" is
//!     the public board a plan leaves; a class's correction, pooled over the worlds, applies to every leaf of the class. With
//!     `_s<N>`, the better half of the classes get twice the worlds, N times (successive halving);
//!  3. back the values up to the first actions, average them over the worlds and play the best first action. The
//!     next decision plans again.
//!
//! A first action that closes none of the classes worth playing on, in every world, is played without play-ons.
//! With `_a<N>`, a setup choice made before the opponent has set up gets N play-outs per option, km's move kept within the
//! noise (kx3's rule); otherwise setup choices are km3's.
//!
//! The information boundary: `decision_fn` gets only a `PlayerObservation`. Every world comes from
//! `WorldSampler::sample`, the same sampler as kx3's REALISTIC mode: own deck order shuffled, the opponent's hand and deck
//! drawn from the pool's lists consistent with the public cards. The planner is never handed the opponent's list
//! (`get_player` doesn't pass it, and the sampler's LAB field is empty), and `decide_omniscient` plays km3's move.
//! `wt_check boundary` plays that out: two real states with one observation give one decision.
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

use log::LevelFilter;
use rand::{rngs::StdRng, Rng, RngCore, SeedableRng};

use super::playout_player::WorldSampler;
use super::playout_pool::ExtraList;
use super::public_reply::{PublicReplyAssessment, PublicReplyProvenance};
use super::{get_player, value_functions, Player, PlayerCode, ValueFunction};
use crate::actions::{apply_action, try_forecast_action, Action, SimpleAction};
use crate::models::{Card, PlayedCard};
use crate::observation::{without_unpriced_records, PlayerObservation, RevealedKnowledge};
use crate::state::{GameOutcome, PrivateRevealKind};
use crate::{Deck, State};

#[path = "turn_planner_pool.rs"]
mod pool;

const MAX_DEPTH: usize = 48;
const TIE: f64 = 1e-9;
const TAG_SAMPLE: u64 = 0x5754_5341_4d50_4c45;
const TAG_ROLLOUT: u64 = 0x5754_524f_4c4c_4f55;
/// Every Pocket list is 20 cards (kx3's setup rule reads the constant, never the opponent's list).
const DECK_SIZE: usize = 20;

type EvalFn = dyn Fn(&State, usize) -> f64;

/// panel2's lists as extra assumed lists for the sampler, parsed once per process.
fn panel_lists() -> Vec<ExtraList> {
    static LISTS: std::sync::OnceLock<Vec<ExtraList>> = std::sync::OnceLock::new();
    LISTS
        .get_or_init(|| {
            pool::PANEL2
                .iter()
                .map(|(name, path, sha256, text)| ExtraList {
                    name: name.to_string(),
                    path: path.to_string(),
                    fnv1a64: sha256.to_string(),
                    deck: Deck::from_string(text).unwrap_or_else(|error| panic!("wt's list {path}: {error}")),
                })
                .collect()
        })
        .clone()
}

/// Which of km's family scores a leaf, when no kz config is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalKind {
    Km,
    Kq,
    Kpr,
    Kph,
    Koh,
    /// vn's trained evaluator (vn_model.rs), the model in VN_MODEL or the embedded one.
    Vn,
}

impl EvalKind {
    fn function(self) -> fn(&State, usize) -> f64 {
        match self {
            EvalKind::Km => value_functions::public_clock_effect_km_value_function,
            EvalKind::Kq => value_functions::public_clock_effect_kq_value_function,
            EvalKind::Kpr => value_functions::public_clock_effect_kpr_value_function,
            EvalKind::Kph => value_functions::public_clock_effect_kph_value_function,
            EvalKind::Koh => value_functions::public_clock_effect_koh_value_function,
            EvalKind::Vn => super::vn_model::vn_static_value,
        }
    }

    fn name(self) -> &'static str {
        match self {
            EvalKind::Km => "km",
            EvalKind::Kq => "kq",
            EvalKind::Kpr => "kpr",
            EvalKind::Kph => "kph",
            EvalKind::Koh => "koh",
            EvalKind::Vn => "vn",
        }
    }
}

/// The pilot's parameters, all in its code: `wt[_w<worlds>][_n<node cap>][_b<branches>][_r<km depth>][_h<turns>]
/// [_k<classes>][_s<halvings>][_a<setup play-outs>][_m<0|1|2>][_l<0|1>][_c<0|1>][_v<prior>][_u<scale>][_z<z>][_e<evaluator>][_p1][_stats][_trace][@<kz config>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnPlanParams {
    /// Worlds sampled per decision (the first round, with `halvings`).
    pub worlds: usize,
    /// Search nodes per world.
    pub node_cap: usize,
    /// At most this many chance branches per action (weighted sample without replacement above it).
    pub max_branches: usize,
    /// km depth of the play-on stage; 0 means no play-on (stage a).
    pub reply_depth: usize,
    /// Turns played past the plan: 1 is the opponent's reply; 99 is the rest of the game.
    pub horizon: usize,
    /// Distinct end-of-turn boards per world taken to the play-on stage.
    pub classes: usize,
    /// Successive halving rounds after the first: the better half of the classes, twice the worlds.
    pub halvings: usize,
    /// Play-outs per option at a setup choice made before the opponent has set up; 0 keeps km3's setup.
    pub setup_rollouts: usize,
    /// Who plans whole turns (the static search, a small cap) inside the play-ons: 0 nobody (km<r> both sides), 1 the
    /// player, 2 both sides.
    pub rollout_planner: usize,
    /// With z > 0, the play-on stage replaces stage a's first action only if its paired lead over the worlds exceeds z
    /// standard errors. At a setup choice, km's move is replaced only beyond max(z, 2) standard errors.
    pub z: f64,
    pub eval: EvalKind,
    /// With N > 0, the play-on is a search instead of a played-out line: the opponent's N best turns by their own static
    /// value, then the player's best next turn on each, static at the end of it.
    pub replies: usize,
    /// Search nodes for each of those turns.
    pub reply_cap: usize,
    /// The value of a board over the opponent's replies: blend x the worst for the player + (1 - blend) x their top plan's.
    pub blend: f64,
    /// In the play-ons the opponent has only what the board shows: their hand and deck are Unknown.
    pub public_opponent: bool,
    /// The turn's play-ons stay in memory for its next decisions, until a card shows up.
    pub turn_memory: bool,
    /// Assumed lists for the opponent's hidden cards: 0 kx3's 8 lists, 1 those and panel2's 18 current tournament lists.
    pub lists: usize,
    /// How many play-ons the static value is worth when a class's value is read (a prior centred on the static value plus
    /// the mean correction).
    pub prior: f64,
    /// Values are compared as tanh(value / scale): a point (10000) is worth tanh(1/3), about a 66% game at 30000.
    pub scale: f64,
    /// 1: a class is the Active, who holds Energy, the attack, and what it did to the other side; Tools, a bare Bench and
    /// plays that leave no mark are left to the static value. 0: the whole public board.
    pub coarse: bool,
    /// A kz config for the leaf evaluator, in place of `eval`.
    pub config: Option<String>,
    /// The play-on policy uses the kz config too (km's search with that evaluator).
    pub policy_config: bool,
    pub stats: bool,
    pub trace: bool,
    /// Keep the last decision's values per first action in `TurnPlanner::last_table`, for a diagnostic. No effect on play.
    pub explain: bool,
    /// With d > 0: a first action that ends the turn gives way to a free evolution or Bench placement valued within d of it.
    /// The trained net counts a card in hand as an asset and has no pairs to weigh it against the same card in play, so small
    /// gaps against playing a card out say little; wide ones often have a real reason behind them.
    pub develop: f64,
    /// With f1 the rule above is narrower: a Basic only with two or fewer in play, where play-outs back it, and an evolution
    /// on the Active never at the cost of this turn's attack, since the lower stage may be the one that can pay for it.
    pub develop_focused: bool,
    /// With q1 (and the vn evaluator) the net's damage features read a random-target attack (one that picks its victims at
    /// random) at its expected damage to the opposing Active, in the static value and the play-ons, not as no damage.
    pub spread_random: bool,
}

impl TurnPlanParams {
    pub fn new() -> Self {
        TurnPlanParams {
            worlds: 4,
            node_cap: 3000,
            max_branches: 6,
            reply_depth: 0,
            horizon: 1,
            classes: 6,
            halvings: 0,
            setup_rollouts: 0,
            rollout_planner: 0,
            z: 0.0,
            eval: EvalKind::Km,
            replies: 0,
            reply_cap: 400,
            blend: 0.5,
            public_opponent: false,
            turn_memory: true,
            lists: 1,
            prior: 8.0,
            scale: 30000.0,
            coarse: true,
            config: None,
            policy_config: false,
            stats: false,
            trace: false,
            explain: false,
            develop: 0.0,
            develop_focused: false,
            spread_random: false,
        }
    }

    /// Parses the code after the `wt` prefix (lowercase), e.g. `` or `_w8_r1_k6`, and the config path that followed an `@`.
    pub fn parse(rest: &str, config: Option<&str>) -> Result<Self, String> {
        let invalid = |why: &str| {
            format!("Invalid player code: wt{rest} ({why}). Use 'wt[_w<worlds>][_n<node cap>][_b<branches>][_r<km depth>][_h<turns>][_k<classes>][_s<halvings>][_a<setup play-outs>][_m<0|1|2>][_y<replies>][_x<cap>][_g<blend>][_o1][_t<0|1>][_l<0|1>][_c<0|1>][_v<prior>][_u<scale>][_z<z>][_e<km|kq|kpr|kph|koh>][_q1][_p1][_stats][_trace][@<kz config>]'")
        };
        let mut params = TurnPlanParams::new();
        for part in rest.split('_').filter(|p| !p.is_empty()) {
            let number = |p: &str| p.parse::<usize>().map_err(|_| invalid(part));
            match part {
                "trace" => params.trace = true,
                "stats" => params.stats = true,
                "p1" => params.policy_config = true,
                "o1" => params.public_opponent = true,
                "o0" => params.public_opponent = false,
                "ekm" => params.eval = EvalKind::Km,
                "ekq" => params.eval = EvalKind::Kq,
                "ekpr" => params.eval = EvalKind::Kpr,
                "ekph" => params.eval = EvalKind::Kph,
                "ekoh" => params.eval = EvalKind::Koh,
                "evn" => params.eval = EvalKind::Vn,
                p if p.starts_with('w') => params.worlds = number(&p[1..])?.max(1),
                p if p.starts_with('n') => params.node_cap = number(&p[1..])?.max(1),
                p if p.starts_with('b') => params.max_branches = number(&p[1..])?.max(1),
                p if p.starts_with('r') => params.reply_depth = number(&p[1..])?,
                p if p.starts_with('h') => params.horizon = number(&p[1..])?.max(1),
                p if p.starts_with('k') => params.classes = number(&p[1..])?.max(1),
                p if p.starts_with('s') => params.halvings = number(&p[1..])?.min(4),
                p if p.starts_with('a') => params.setup_rollouts = number(&p[1..])?,
                p if p.starts_with('m') => params.rollout_planner = number(&p[1..])?.min(2),
                p if p.starts_with('l') => params.lists = number(&p[1..])?.min(1),
                p if p.starts_with('y') => params.replies = number(&p[1..])?,
                p if p.starts_with('x') => params.reply_cap = number(&p[1..])?.max(1),
                p if p.starts_with('g') => {
                    params.blend = p[1..].parse::<f64>().ok().filter(|g| g.is_finite() && (0.0..=1.0).contains(g)).ok_or_else(|| invalid(part))?;
                }
                p if p.starts_with('t') => params.turn_memory = number(&p[1..])? != 0,
                p if p.starts_with('c') => params.coarse = number(&p[1..])? != 0,
                p if p.starts_with('v') => {
                    params.prior = p[1..].parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).ok_or_else(|| invalid(part))?;
                }
                p if p.starts_with('u') => {
                    params.scale = p[1..].parse::<f64>().ok().filter(|u| u.is_finite() && *u > 0.0).ok_or_else(|| invalid(part))?;
                }
                p if p.starts_with('d') => {
                    params.develop = p[1..].parse::<f64>().ok().filter(|d| d.is_finite() && *d >= 0.0).ok_or_else(|| invalid(part))?;
                }
                p if p.starts_with('f') => params.develop_focused = number(&p[1..])? != 0,
                p if p.starts_with('q') => params.spread_random = number(&p[1..])? != 0,
                p if p.starts_with('z') => {
                    params.z =p[1..].parse::<f64>().ok().filter(|z| z.is_finite() && *z >= 0.0).ok_or_else(|| invalid(part))?;
                }
                _ => return Err(invalid(&format!("unknown part '{part}'"))),
            }
        }
        if let Some(path) = config {
            value_functions::kz_eval::load_config(Some(path)).map_err(|error| invalid(&error))?;
            params.config = Some(path.to_string());
        }
        // The trained evaluator's values are already within -1 and 1.
        if params.eval == EvalKind::Vn && params.scale == 30000.0 {
            params.scale = 1.0;
        }
        Ok(params)
    }

    pub fn code(&self) -> String {
        format!(
            "wt_w{}_n{}_b{}_r{}_h{}_k{}_s{}_a{}_m{}{}{}_t{}_l{}_c{}_v{}_u{}_z{}_e{}{}{}{}{}{}",
            self.worlds,
            self.node_cap,
            self.max_branches,
            self.reply_depth,
            self.horizon,
            self.classes,
            self.halvings,
            self.setup_rollouts,
            self.rollout_planner,
            if self.replies > 0 { format!("_y{}_x{}_g{}", self.replies, self.reply_cap, self.blend) } else { String::new() },
            if self.public_opponent { "_o1" } else { "" },
            u8::from(self.turn_memory),
            self.lists,
            u8::from(self.coarse),
            self.prior,
            self.scale,
            self.z,
            self.eval.name(),
            if self.policy_config { "_p1" } else { "" },
            if self.develop > 0.0 { format!("_d{}", self.develop) } else { String::new() },
            if self.develop_focused { "_f1" } else { "" },
            if self.spread_random { "_q1" } else { "" },
            self.config.as_ref().map(|c| format!("@{c}")).unwrap_or_default(),
        )
    }
}

impl Default for TurnPlanParams {
    fn default() -> Self {
        Self::new()
    }
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn hash_one<T: Hash>(value: &T) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// The search's identity for a state: the derived hash, with each side's Bench hashed as a multiset when no choice is
/// pending (a pending choice can name a slot, so then the slots count).
fn state_key(state: &mut State) -> u64 {
    let mut h = DefaultHasher::new();
    if state.move_generation_stack.is_empty() {
        let board = std::mem::take(&mut state.in_play_pokemon);
        state.hash(&mut h);
        let mut bench = [0u64; 2];
        for (side, slots) in board.iter().enumerate() {
            slots[0].hash(&mut h);
            for slot in &slots[1..] {
                bench[side] = bench[side].wrapping_add(hash_one(slot));
            }
        }
        bench.hash(&mut h);
        state.in_play_pokemon = board;
    } else {
        state.hash(&mut h);
    }
    h.finish()
}

/// Equal actions once, and a Basic goes to the lowest empty Bench slot only (no effect reads a Bench slot's number).
pub(crate) fn canonical_moves(state: &State, actions: Vec<Action>) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::with_capacity(actions.len());
    for action in actions {
        if let SimpleAction::Place(_, slot) = &action.action {
            let lowest = (1..4).find(|&i| state.in_play_pokemon[action.actor][i].is_none());
            if *slot != 0 && Some(*slot) != lowest {
                continue;
            }
        }
        if !out.iter().any(|other| *other == action) {
            out.push(action);
        }
    }
    out
}

/// Among first actions of equal value, what a player does first: what shows more cards, then what can't change.
fn priority(action: &Action) -> u8 {
    match &action.action {
        SimpleAction::Play { .. } | SimpleAction::UseAbility { .. } | SimpleAction::UseStadium => 0,
        SimpleAction::Evolve { .. } => 1,
        SimpleAction::Place(..) => 2,
        SimpleAction::Attach { .. } | SimpleAction::AttachTool { .. } => 3,
        SimpleAction::Attack(_) => 4,
        SimpleAction::EndTurn => 5,
        // A Retreat worth exactly as much as staying (two equal Pokemon, a free Retreat) isn't made.
        SimpleAction::Retreat(_) => 6,
        _ => 3,
    }
}

fn label(action: &Action) -> String {
    let text = match &action.action {
        SimpleAction::Play { trainer_card } => format!("Play({})", trainer_card.name),
        SimpleAction::Attack(attack) => format!("Attack({})", attack.title),
        SimpleAction::Place(card, slot) => format!("Place({}, {slot})", card.get_name()),
        SimpleAction::Evolve { evolution, in_play_idx, .. } => format!("Evolve({}, {in_play_idx})", evolution.get_name()),
        SimpleAction::AttachTool { in_play_idx, tool_card } => format!("AttachTool({}, {in_play_idx})", tool_card.get_name()),
        other => format!("{other}"),
    };
    text.chars().take(80).collect()
}

fn energy_counts(pokemon: &PlayedCard) -> [u8; 10] {
    let mut counts = [0u8; 10];
    for energy in &pokemon.attached_energy {
        counts[*energy as usize] = counts[*energy as usize].saturating_add(1);
    }
    counts
}

fn slot_hash(slot: &Option<PlayedCard>) -> u64 {
    match slot {
        None => 0,
        Some(pokemon) => hash_one(&(&pokemon.card, energy_counts(pokemon), pokemon.get_remaining_hp(), pokemon.attached_tools.len())),
    }
}

/// A plan's class: the public board it leaves (own Active, Bench as a multiset with Energy and HP, the opponent's Active and
/// total HP, points, the attack used). Leaves of a class differ only in hidden zones.
fn plan_class(state: &State, me: usize, coarse: bool) -> u64 {
    let opponent = 1 - me;
    // Coarse: a benched Pokemon counts only if it holds Energy, and only its card and Energy do.
    let bench_slot = |slot: &Option<PlayedCard>| -> u64 {
        match slot {
            Some(pokemon) if coarse && pokemon.attached_energy.is_empty() => 0,
            Some(pokemon) if coarse => hash_one(&(&pokemon.card, energy_counts(pokemon))),
            _ => slot_hash(slot),
        }
    };
    let mut bench: Vec<u64> = state.in_play_pokemon[me][1..].iter().map(bench_slot).filter(|h| *h != 0).collect();
    bench.sort_unstable();
    let opponent_hp: u32 = state.enumerate_in_play_pokemon(opponent).map(|(_, p)| p.get_remaining_hp()).sum();
    let opponent_count = state.enumerate_in_play_pokemon(opponent).count();
    let attack = state.attack_name_used_last_turn[me].as_ref().or(state.attack_name_used_this_turn[me].as_ref());
    hash_one(&(
        state.in_play_pokemon[me][0].as_ref().map(|p| {
            if coarse {
                hash_one(&(&p.card, energy_counts(p), p.get_remaining_hp()))
            } else {
                slot_hash(&state.in_play_pokemon[me][0])
            }
        }),
        bench,
        state.in_play_pokemon[opponent][0].as_ref().map(|p| p.card.get_id()),
        opponent_hp,
        opponent_count,
        state.points,
        attack,
        state.winner,
    ))
}

fn describe_board(state: &State, me: usize) -> String {
    let side = |player: usize| -> String {
        state
            .enumerate_in_play_pokemon(player)
            .map(|(slot, p)| {
                let tools = if p.attached_tools.is_empty() { "" } else { "+T" };
                format!("{}{}:{}/{}E{tools}", if slot == 0 { "*" } else { "" }, p.card.get_name(), p.get_remaining_hp(), p.attached_energy.len())
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    let attack = state.attack_name_used_last_turn[me].as_ref().or(state.attack_name_used_this_turn[me].as_ref());
    format!("me[{}] opp[{}] pts{:?} hand{} atk:{}", side(me), side(1 - me), state.points, state.hands[me].len(), attack.map(|a| a.as_str()).unwrap_or("-"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Leaf,
    Max,
    Min,
}

struct Edge {
    action: Action,
    /// (probability, node).
    outcomes: Vec<(f64, u32)>,
}

struct Node {
    kind: Kind,
    edges: Vec<Edge>,
    stat: f64,
    class: u64,
    terminal: bool,
}

/// The best (by the evaluator) leaf of a class, kept for the play-on stage.
struct ClassRep {
    stat: f64,
    terminal: bool,
    state: Box<State>,
}

struct WorldSearch<'a> {
    me: usize,
    eval: &'a EvalFn,
    /// A state past this turn is a leaf.
    boundary_turn: u8,
    max_branches: usize,
    seed: u64,
    keep_reps: bool,
    coarse: bool,
    nodes: Vec<Node>,
    memo: HashMap<u64, u32>,
    on_path: HashSet<u64>,
    /// `nodes.len()` limit for the branch being expanded.
    budget_end: usize,
    capped: usize,
    cycles: usize,
    reps: HashMap<u64, ClassRep>,
    /// Whether any line changed the own deck or the opponent's hand or deck, or looked at the opponent's whole hand.
    /// If none did, every world has this tree.
    touched: bool,
    root: &'a State,
    policy: &'a mut dyn Player,
    /// km's public lethal check on every end of turn, not only on the short lines km's depth reaches.
    certificate: PublicReplyProvenance,
}

impl WorldSearch<'_> {
    fn push_leaf(&mut self, state: Box<State>, key: u64) -> u32 {
        let mut stat = (self.eval)(&*state, self.me);
        let terminal = state.is_game_over();
        if !terminal && state.turn_count > self.boundary_turn {
            if let PublicReplyAssessment::ProvenImmediateWin { .. } = self.certificate.assess(&state, self.me) {
                let mut lost = (*state).clone();
                lost.winner = Some(GameOutcome::Win(1 - self.me));
                stat = (self.eval)(&lost, self.me);
            }
        }
        let class = if self.keep_reps { plan_class(&state, self.me, self.coarse) } else { 0 };
        if self.keep_reps {
            let better = self.reps.get(&class).map_or(true, |rep| stat > rep.stat);
            if better {
                self.reps.insert(class, ClassRep { stat, terminal, state });
            }
        }
        let id = self.nodes.len() as u32;
        self.nodes.push(Node { kind: Kind::Leaf, edges: Vec::new(), stat, class, terminal });
        self.memo.insert(key, id);
        id
    }

    fn note_touch(&mut self, state: &State) {
        if self.touched {
            return;
        }
        let opponent = 1 - self.me;
        self.touched = state.decks[self.me].cards != self.root.decks[self.me].cards
            || state.decks[opponent].cards != self.root.decks[opponent].cards
            || state.hands[opponent] != self.root.hands[opponent];
    }

    /// An effect that shows the whole opposing hand can read it without changing it (Poltergeist's damage), so its
    /// result belongs to this world's guess only. Checked before the memo, which could answer with an equal board.
    fn note_look(&mut self, state: &State) {
        self.touched |= state
            .private_reveal_events
            .iter()
            .any(|event| event.viewer == self.me && event.kind == PrivateRevealKind::WholeHand);
    }

    fn expand(&mut self, mut state: Box<State>, depth: usize) -> u32 {
        let key = state_key(&mut state);
        if let Some(&id) = self.memo.get(&key) {
            return id;
        }
        self.note_touch(&state);
        if state.is_game_over() || state.turn_count > self.boundary_turn {
            return self.push_leaf(state, key);
        }
        if self.on_path.contains(&key) {
            self.cycles += 1;
            return self.push_leaf(state, key);
        }
        if self.nodes.len() >= self.budget_end || depth >= MAX_DEPTH {
            self.capped += 1;
            return self.push_leaf(state, key);
        }
        let (actor, actions) = state.generate_possible_actions();
        if actions.is_empty() {
            return self.push_leaf(state, key);
        }
        let mut actions = canonical_moves(&state, actions);
        if actor != self.me && actions.len() > 1 && actions.iter().any(|a| !a.is_stack) {
            // A free decision of the opponent's (a choice was forced on the player during the opponent's turn, and the
            // opponent's turn goes on): the fast policy's one move, on this sampled world's cards.
            let observation = PlayerObservation::from_state(&state, actor, &RevealedKnowledge::default());
            let mut policy_rng = StdRng::seed_from_u64(mix(self.seed ^ key));
            let chosen = self.policy.decision_fn(&mut policy_rng, &observation, &actions);
            actions = vec![chosen];
        }
        self.on_path.insert(key);
        let mut edges = Vec::with_capacity(actions.len());
        for action in actions {
            let outcomes = self.apply(&state, &action, key, depth);
            edges.push(Edge { action, outcomes });
        }
        self.on_path.remove(&key);
        let id = self.nodes.len() as u32;
        let kind = if actor == self.me { Kind::Max } else { Kind::Min };
        self.nodes.push(Node { kind, edges, stat: 0.0, class: 0, terminal: false });
        self.memo.insert(key, id);
        id
    }

    /// The action's chance branches as (probability, node): the forecast's, or one sampled outcome where the engine has
    /// no exact forecast.
    fn apply(&mut self, state: &State, action: &Action, key: u64, depth: usize) -> Vec<(f64, u32)> {
        let mut rng = StdRng::seed_from_u64(mix(self.seed ^ key ^ hash_one(&action.action)));
        match try_forecast_action(state, action) {
            Ok(forecast) => {
                let (probabilities, mutations) = forecast.into_branches();
                let keep = select_branches(&probabilities, self.max_branches, &mut rng);
                let total: f64 = keep.iter().map(|&i| probabilities[i]).sum();
                let budget_end = self.budget_end;
                let branches = keep.len();
                let mut out = Vec::with_capacity(branches);
                let mut mutations: Vec<Option<_>> = mutations.into_iter().map(Some).collect();
                for (nth, &i) in keep.iter().enumerate() {
                    if branches > 1 {
                        self.budget_end = self.nodes.len() + budget_end.saturating_sub(self.nodes.len()) / (branches - nth);
                    }
                    let mut child = Box::new(state.clone());
                    let mutation = mutations[i].take().expect("each branch once");
                    mutation(&mut rng, &mut *child, action);
                    self.note_look(&child);
                    let id = self.expand(child, depth + 1);
                    out.push((probabilities[i] / total, id));
                }
                self.budget_end = budget_end;
                out
            }
            Err(_) => {
                let mut child = Box::new(state.clone());
                apply_action(&mut rng, &mut *child, action);
                self.note_look(&child);
                vec![(1.0, self.expand(child, depth + 1))]
            }
        }
    }
}

/// All branches up to `max`; above it, a weighted sample without replacement.
fn select_branches(probabilities: &[f64], max: usize, rng: &mut StdRng) -> Vec<usize> {
    if probabilities.len() <= max {
        return (0..probabilities.len()).collect();
    }
    let mut pool: Vec<usize> = (0..probabilities.len()).collect();
    let mut keep = Vec::with_capacity(max);
    while keep.len() < max && !pool.is_empty() {
        let total: f64 = pool.iter().map(|&i| probabilities[i]).sum();
        let mut x = rng.gen::<f64>() * total;
        let mut pick = pool.len() - 1;
        for (position, &i) in pool.iter().enumerate() {
            x -= probabilities[i];
            if x <= 0.0 {
                pick = position;
                break;
            }
        }
        keep.push(pool.swap_remove(pick));
    }
    keep
}

fn edge_value(outcomes: &[(f64, u32)], values: &[f64]) -> f64 {
    outcomes.iter().map(|(p, c)| p * values[*c as usize]).sum()
}

/// Children have smaller ids than parents, so one pass backs everything up.
fn backup(nodes: &[Node], leaf: impl Fn(&Node) -> f64) -> Vec<f64> {
    let mut values = vec![0.0; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        values[i] = match node.kind {
            Kind::Leaf => leaf(node),
            Kind::Max => node.edges.iter().map(|e| edge_value(&e.outcomes, &values)).fold(f64::NEG_INFINITY, f64::max),
            Kind::Min => node.edges.iter().map(|e| edge_value(&e.outcomes, &values)).fold(f64::INFINITY, f64::min),
        };
    }
    values
}

/// The leaves a line can reach if the opponent makes their forced choices as the Min nodes assume.
fn live_leaves(nodes: &[Node], root_edges: &[Vec<(f64, u32)>], values: &[f64]) -> Vec<u32> {
    let mut seen = vec![false; nodes.len()];
    let mut stack: Vec<u32> = root_edges.iter().flatten().map(|(_, c)| *c).collect();
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if std::mem::replace(&mut seen[id as usize], true) {
            continue;
        }
        let node = &nodes[id as usize];
        match node.kind {
            Kind::Leaf => out.push(id),
            Kind::Max => stack.extend(node.edges.iter().flat_map(|e| e.outcomes.iter().map(|(_, c)| *c))),
            Kind::Min => {
                let mut best: Option<(&Edge, f64)> = None;
                for edge in &node.edges {
                    let value = edge_value(&edge.outcomes, values);
                    if best.as_ref().map_or(true, |(_, v)| value < *v) {
                        best = Some((edge, value));
                    }
                }
                if let Some((edge, _)) = best {
                    stack.extend(edge.outcomes.iter().map(|(_, c)| *c));
                }
            }
        }
    }
    out
}

/// One built search tree.
struct Tree {
    nodes: Vec<Node>,
    root_edges: Vec<Vec<(f64, u32)>>,
    reps: HashMap<u64, ClassRep>,
    /// Classes of the live leaves, best static value first.
    ranked: Vec<u64>,
    values: Vec<f64>,
    q_static: Vec<f64>,
    touched: bool,
    capped: usize,
    cycles: usize,
    /// State key to node, for following the tree inside a play-on.
    memo: HashMap<u64, u32>,
}

impl Tree {
    /// Whether this first action has one outcome, is on a best line, and still leaves open every one of the top classes.
    fn keeps_every_top_plan(&self, root: usize, classes: usize) -> bool {
        let top = &self.ranked[..classes.min(self.ranked.len())];
        let best = self.q_static.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if top.is_empty() || self.root_edges[root].len() != 1 || self.q_static[root] < best - TIE {
            return false;
        }
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = vec![self.root_edges[root][0].1];
        let mut found: Vec<u64> = Vec::with_capacity(top.len());
        while let Some(id) = stack.pop() {
            if std::mem::replace(&mut seen[id as usize], true) {
                continue;
            }
            let node = &self.nodes[id as usize];
            if node.kind == Kind::Leaf {
                if top.contains(&node.class) && !found.contains(&node.class) {
                    found.push(node.class);
                }
            } else {
                stack.extend(node.edges.iter().flat_map(|e| e.outcomes.iter().map(|(_, c)| *c)));
            }
        }
        found.len() == top.len()
    }
}

/// A first action that closes no plan worth playing on, in every world: playing on would only confirm it.
fn no_regret_first_action(trees: &[Tree], roots: &[Action], classes: usize) -> Option<usize> {
    let mut order: Vec<usize> = (0..roots.len()).collect();
    order.sort_by_key(|&i| priority(&roots[i]));
    order.into_iter().find(|&i| trees.iter().all(|tree| tree.keeps_every_top_plan(i, classes)))
}

/// What a search needs from its caller.
struct SearchSpec<'a> {
    me: usize,
    eval: &'a EvalFn,
    boundary_turn: u8,
    node_cap: usize,
    max_branches: usize,
    certificate: PublicReplyProvenance,
    coarse: bool,
    /// Keep end-of-turn states for the play-on stage: the top `classes`, and these.
    keep_classes: Option<(usize, &'a [u64])>,
}

fn build_tree(world: &State, roots: &[Action], spec: &SearchSpec<'_>, seed: u64, policy: &mut dyn Player) -> Tree {
    let keep_reps = spec.keep_classes.is_some();
    let mut search = WorldSearch {
        certificate: spec.certificate,
        me: spec.me,
        eval: spec.eval,
        boundary_turn: spec.boundary_turn,
        max_branches: spec.max_branches,
        seed,
        keep_reps,
        coarse: spec.coarse,
        nodes: Vec::new(),
        memo: HashMap::new(),
        on_path: HashSet::new(),
        budget_end: 0,
        capped: 0,
        cycles: 0,
        reps: HashMap::new(),
        touched: false,
        root: world,
        policy,
    };
    let mut root_edges = Vec::with_capacity(roots.len());
    let root_key = state_key(&mut world.clone());
    for (i, action) in roots.iter().enumerate() {
        // Half of what's left, all of it for the last first action: most trees fit well inside the cap, and the first
        // lines share their states with the later ones.
        let remaining = spec.node_cap.saturating_sub(search.nodes.len());
        search.budget_end = search.nodes.len() + if i + 1 == roots.len() { remaining } else { remaining / 2 };
        root_edges.push(search.apply(world, action, root_key, 0));
    }
    let WorldSearch { nodes, mut reps, touched, capped, cycles, memo, .. } = search;
    let values = backup(&nodes, |node| node.stat);
    let q_static: Vec<f64> = root_edges.iter().map(|outcomes| edge_value(outcomes, &values)).collect();
    let mut ranked = Vec::new();
    if let Some((classes, extra)) = spec.keep_classes {
        let mut live: Vec<(f64, u64)> = live_leaves(&nodes, &root_edges, &values)
            .iter()
            .map(|&id| (nodes[id as usize].stat, nodes[id as usize].class))
            .collect();
        live.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
        let mut seen = HashSet::new();
        ranked = live.into_iter().filter(|(_, c)| seen.insert(*c)).map(|(_, c)| c).collect();
        // Only the boards that can be played on keep their whole states.
        let kept = &ranked[..classes.min(ranked.len())];
        reps.retain(|class, _| kept.contains(class) || extra.contains(class));
    }
    Tree { nodes, root_edges, reps, ranked, values, q_static, touched, capped, cycles, memo }
}

/// The last whole-turn search of a play-on: whose it was and its tree.
struct TurnCache {
    actor: usize,
    tree: Tree,
}

/// The static whole-turn search's move for a side inside a play-on, on the world as it stands. It follows the side's last
/// tree while the state is in it (the turn's plan, until a chance event leaves the tree), and searches again otherwise.
fn whole_turn_move(state: &mut State, actor: usize, actions: &[Action], eval: &EvalFn, km: &mut dyn Player, seed: u64, cache: &mut Option<TurnCache>) -> Action {
    let key = state_key(state);
    if let Some(TurnCache { actor: owner, tree }) = cache.as_ref() {
        if *owner == actor {
            if let Some(node) = tree.memo.get(&key).map(|id| &tree.nodes[*id as usize]) {
                if node.kind == Kind::Max && !node.edges.is_empty() {
                    let mut best = 0;
                    let mut best_value = f64::NEG_INFINITY;
                    for (i, edge) in node.edges.iter().enumerate() {
                        let value = edge_value(&edge.outcomes, &tree.values);
                        if value > best_value + TIE || (value >= best_value - TIE && priority(&edge.action) < priority(&node.edges[best].action)) {
                            best = i;
                            best_value = value;
                        }
                    }
                    let chosen = &node.edges[best].action;
                    if actions.contains(chosen) {
                        return chosen.clone();
                    }
                }
            }
        }
    }
    let state: &State = state;
    let roots = canonical_moves(state, actions.to_vec());
    if roots.len() == 1 {
        return roots.into_iter().next().expect("one move");
    }
    let spec = SearchSpec {
        me: actor,
        eval,
        boundary_turn: if state.current_player == actor { state.turn_count } else { state.turn_count.saturating_add(1) },
        node_cap: 400,
        max_branches: 3,
        certificate: PublicReplyProvenance::untrusted(),
        coarse: false,
        keep_classes: None,
    };
    let tree = build_tree(state, &roots, &spec, seed, km);
    let chosen = roots[best_first_action(&tree.q_static, &roots)].clone();
    *cache = Some(TurnCache { actor, tree });
    chosen
}

/// km<depth> (or, for a seat in `plan_seats`, the static whole-turn search) from `state` until the turn number reaches
/// `stop_turn` or the game ends. Each side sees its own observation of this (already sampled) world. Plain engine calls: no
/// knowledge tracking, no event handlers.
pub(crate) fn play_forward(state: &mut State, km: &mut dyn Player, rng: &mut StdRng, stop_turn: usize, plan_seats: [bool; 2], eval: &EvalFn) {
    let empty = RevealedKnowledge::default();
    let mut ticks = 0;
    let mut cache: Option<TurnCache> = None;
    while !state.is_game_over() && (state.turn_count as usize) < stop_turn && ticks < 4000 {
        ticks += 1;
        let (actor, actions) = state.generate_possible_actions();
        let action = match actions.len() {
            0 => break,
            1 => actions.into_iter().next().expect("one action"),
            _ if plan_seats[actor] && state.turn_count > 0 => {
                let seed = rng.next_u64();
                whole_turn_move(state, actor, &actions, eval, km, seed, &mut cache)
            }
            _ => {
                let observation = PlayerObservation::from_state(state, actor, &empty);
                let mut search_rng = StdRng::seed_from_u64(rng.next_u64());
                km.decision_fn(&mut search_rng, &observation, &actions)
            }
        };
        apply_action(rng, state, &action);
        state.private_reveal_events.clear();
        state.public_reveal_events.clear();
        state.luxury_coin_resolution_events.clear();
    }
}

/// One world's rollout table, for the trace.
struct ClassRow {
    class: u64,
    world: usize,
    board: String,
    stat: f64,
    after: f64,
}

/// One play-on, in tanh units: a class, the value reached, and that class's static value in this world.
struct PlayOn {
    class: u64,
    reached: f64,
    start: f64,
}

/// What the play-ons say about each class so far: the sums of `reached` and `start`, and how many.
#[derive(Default)]
struct Pool {
    classes: HashMap<u64, (f64, f64, usize)>,
    /// Classes in the order first played on (nothing iterates a HashMap where the order could matter).
    order: Vec<u64>,
}

impl Pool {
    fn add(&mut self, play: &PlayOn) {
        let order = &mut self.order;
        let entry = self.classes.entry(play.class).or_insert_with(|| {
            order.push(play.class);
            (0.0, 0.0, 0)
        });
        entry.0 += play.reached;
        entry.1 += play.start;
        entry.2 += 1;
    }

    /// The mean of (reached - start) over all play-ons: how far play-ons move every class from its static value.
    fn shift(&self) -> f64 {
        let (mut gain, mut n) = (0.0, 0usize);
        for class in &self.order {
            let (reached, start, count) = self.classes[class];
            gain += reached - start;
            n += count;
        }
        if n == 0 {
            0.0
        } else {
            gain / n as f64
        }
    }

    /// Each class's correction to its static value: the play-ons and a prior worth `prior` play-ons at the mean shift. With
    /// a large prior, the static value decides; with none, the play-ons alone do.
    fn corrections(&self, prior: f64) -> (HashMap<u64, f64>, f64) {
        let shift = self.shift();
        let corrections = self
            .classes
            .iter()
            .map(|(class, (reached, start, count))| (*class, (prior * shift + reached - start) / (prior + *count as f64)))
            .collect();
        (corrections, shift)
    }

    /// Play-ons of this class so far.
    fn count(&self, class: &u64) -> usize {
        self.classes.get(class).map_or(0, |entry| entry.2)
    }

    /// The classes still in play, best first, read the same way.
    fn standing(&self, prior: f64, active: Option<&Vec<u64>>) -> Vec<u64> {
        let shift = self.shift();
        let mut rows: Vec<(f64, u64)> = self
            .order
            .iter()
            .filter(|class| active.map_or(true, |list| list.contains(class)))
            .map(|class| {
                let (reached, start, count) = self.classes[class];
                let n = count as f64;
                ((prior * (start / n + shift) + reached) / (prior + n), *class)
            })
            .collect();
        rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
        rows.into_iter().map(|(_, class)| class).collect()
    }
}

/// How a board is played on.
struct PlayOnSpec<'a> {
    me: usize,
    eval: &'a EvalFn,
    stop_turn: usize,
    plan_seats: [bool; 2],
    public_opponent: bool,
    scale: f64,
    replies: usize,
    reply_cap: usize,
    blend: f64,
}

/// The player's best whole next turn from `state`: the static value at its end.
fn next_turn_value(state: &State, spec: &PlayOnSpec<'_>, km: &mut dyn Player, seed: u64) -> f64 {
    if state.is_game_over() {
        return (spec.eval)(state, spec.me);
    }
    let (actor, actions) = state.generate_possible_actions();
    if actions.is_empty() {
        return (spec.eval)(state, spec.me);
    }
    let roots = canonical_moves(state, actions);
    let search = SearchSpec {
        me: spec.me,
        eval: spec.eval,
        boundary_turn: state.turn_count,
        node_cap: spec.reply_cap,
        max_branches: 3,
        certificate: PublicReplyProvenance::untrusted(),
        coarse: false,
        keep_classes: None,
    };
    let tree = build_tree(state, &roots, &search, seed, km);
    if actor == spec.me {
        tree.q_static.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    } else {
        tree.q_static.iter().copied().fold(f64::INFINITY, f64::min)
    }
}

/// A board's value through the opponent's replies: their best few turns by their own static value, each followed by the
/// player's best next turn; a blend of the worst of those for the player and the value after the opponent's top plan.
fn reply_search_value(state: &State, spec: &PlayOnSpec<'_>, km: &mut dyn Player, seed: u64) -> f64 {
    if state.is_game_over() {
        return (spec.eval)(state, spec.me);
    }
    let (_, actions) = state.generate_possible_actions();
    if actions.is_empty() {
        return (spec.eval)(state, spec.me);
    }
    let roots = canonical_moves(state, actions);
    let no_extra: &[u64] = &[];
    let search = SearchSpec {
        me: 1 - spec.me,
        eval: spec.eval,
        boundary_turn: state.turn_count,
        node_cap: spec.reply_cap,
        max_branches: 3,
        certificate: PublicReplyProvenance::untrusted(),
        coarse: true,
        keep_classes: Some((spec.replies, no_extra)),
    };
    let tree = build_tree(state, &roots, &search, mix(seed ^ 0x5245_504c_5900_0001), km);
    let mut values = Vec::with_capacity(spec.replies);
    for class in tree.ranked.iter().take(spec.replies) {
        let Some(rep) = tree.reps.get(class) else { continue };
        values.push(next_turn_value(&rep.state, spec, km, mix(seed ^ *class)));
    }
    let Some(&top) = values.first() else {
        return (spec.eval)(state, spec.me);
    };
    let worst = values.iter().copied().fold(f64::INFINITY, f64::min);
    spec.blend * worst + (1.0 - spec.blend) * top
}

/// The play-on stage on one world: these boards played on, with one seed. `hidden`: a later world's hidden zones, when the
/// tree came from an earlier world and doesn't depend on them.
fn play_on_classes(
    tree: &Tree,
    targets: &[u64],
    hidden: Option<&State>,
    spec: &PlayOnSpec<'_>,
    km: &mut dyn Player,
    seed: u64,
    rollouts: &mut usize,
    rows: Option<&mut Vec<ClassRow>>,
) -> Vec<PlayOn> {
    let me = spec.me;
    let eval = spec.eval;
    let scale = spec.scale;
    let opponent = 1 - me;
    let rollout_seed = mix(seed ^ TAG_ROLLOUT);
    let mut out = Vec::with_capacity(targets.len());
    let mut rows = rows;
    for class in targets {
        let Some(rep) = tree.reps.get(class) else { continue };
        if rep.terminal {
            continue;
        }
        let mut state = (*rep.state).clone();
        if let Some(world) = hidden {
            state.hands[opponent] = world.hands[opponent].clone();
            state.decks[opponent] = world.decks[opponent].clone();
            state.decks[me] = world.decks[me].clone();
        }
        if spec.public_opponent {
            state.hands[opponent].fill(Card::Unknown);
            state.decks[opponent].cards.fill(Card::Unknown);
        }
        let after = if spec.replies > 0 {
            reply_search_value(&state, spec, km, rollout_seed)
        } else {
            let mut rng = StdRng::seed_from_u64(rollout_seed);
            play_forward(&mut state, km, &mut rng, spec.stop_turn, spec.plan_seats, eval);
            eval(&state, me)
        };
        *rollouts += 1;
        out.push(PlayOn { class: *class, reached: (after / scale).tanh(), start: (rep.stat / scale).tanh() });
        if let Some(rows) = rows.as_deref_mut() {
            rows.push(ClassRow { class: *class, world: 0, board: describe_board(&rep.state, me), stat: rep.stat, after });
        }
    }
    out
}

/// The first actions' values in one tree, in tanh units, with these corrections; a class without one takes the shift.
fn q_with(tree: &Tree, corrections: &HashMap<u64, f64>, shift: f64, scale: f64) -> Vec<f64> {
    let values = backup(&tree.nodes, |node| {
        if node.terminal {
            // A finished game beats any estimate of an unfinished one.
            if node.stat > 0.0 {
                1.001
            } else if node.stat < 0.0 {
                -1.001
            } else {
                0.0
            }
        } else {
            ((node.stat / scale).tanh() + corrections.get(&node.class).copied().unwrap_or(shift)).clamp(-1.0, 1.0)
        }
    });
    tree.root_edges.iter().map(|outcomes| edge_value(outcomes, &values)).collect()
}

/// The best first action: highest value, then `priority`, then the offer order.
fn best_first_action(values: &[f64], roots: &[Action]) -> usize {
    let mut best = 0;
    for i in 1..roots.len() {
        if values[i] > values[best] + TIE || (values[i] >= values[best] - TIE && priority(&roots[i]) < priority(&roots[best])) {
            best = i;
        }
    }
    best
}

/// A first action that ends the turn gives way to the best free evolution or Bench placement valued within `margin` of it.
/// The moves are told apart by kind and legality only. `focus` carries the trees and the Pokémon in play for `develop_focused`.
fn develop_first(values: &[f64], roots: &[Action], chosen: usize, margin: f64, focus: Option<(&[Tree], usize)>) -> usize {
    if margin <= 0.0 || !matches!(roots[chosen].action, SimpleAction::EndTurn | SimpleAction::Attack(_)) {
        return chosen;
    }
    let attacking = matches!(roots[chosen].action, SimpleAction::Attack(_));
    let mut best = chosen;
    let mut best_value = f64::NEG_INFINITY;
    for (i, root) in roots.iter().enumerate() {
        let develops = match &root.action {
            SimpleAction::Evolve { .. } => true,
            SimpleAction::Place(_, slot) => *slot != 0,
            _ => false,
        };
        if !develops {
            continue;
        }
        if let Some((trees, in_play)) = focus {
            match &root.action {
                SimpleAction::Place(..) if in_play > THIN_BOARD => continue,
                SimpleAction::Evolve { in_play_idx: 0, .. } if attacking && !still_attacks(trees, i) => continue,
                _ => {}
            }
        }
        if values[i] >= values[chosen] - margin && values[i] > best_value {
            best = i;
            best_value = values[i];
        }
    }
    best
}

/// A board this size or smaller is thin: placing another Basic is the rule's business. A bigger one is left to the search.
const THIN_BOARD: usize = 2;

/// Whether any line after this first action still attacks this turn, in any world. A line cut off by the node cap doesn't count.
fn still_attacks(trees: &[Tree], root: usize) -> bool {
    trees.iter().any(|tree| {
        let mut stack: Vec<u32> = tree.root_edges[root].iter().map(|(_, c)| *c).collect();
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let node = &tree.nodes[id as usize];
            if node.kind != Kind::Max {
                continue;
            }
            for edge in &node.edges {
                match edge.action.action {
                    SimpleAction::Attack(_) => return true,
                    SimpleAction::EndTurn => {}
                    _ => stack.extend(edge.outcomes.iter().map(|(_, c)| *c)),
                }
            }
        }
        false
    })
}

/// The principal line of a first action in one tree, most likely branch at each chance node.
fn principal_line(tree: &Tree, root: usize) -> Vec<String> {
    let mut line = Vec::new();
    let mut next = tree.root_edges[root].iter().max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)).map(|(_, c)| *c);
    while let Some(id) = next {
        let node = &tree.nodes[id as usize];
        if node.kind == Kind::Leaf || line.len() > 24 {
            break;
        }
        let edges = node.edges.iter().map(|e| (e, edge_value(&e.outcomes, &tree.values)));
        let best = match node.kind {
            Kind::Max => edges.max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)),
            _ => edges.min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)),
        };
        let Some((edge, _)) = best else { break };
        line.push(label(&edge.action));
        next = edge.outcomes.iter().max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)).map(|(_, c)| *c);
    }
    line
}

/// `apply_action` for a diagnostic bin (the engine's is private to the crate).
pub fn apply_for_diagnostic(rng: &mut StdRng, state: &mut State, action: &Action) {
    apply_action(rng, state, action);
}

/// One first action's values at a decision (`TurnPlanParams::explain`).
#[derive(Debug, Clone)]
pub struct RootRow {
    pub label: String,
    pub q_static: f64,
    pub q_final: f64,
}

pub struct TurnPlanner {
    params: TurnPlanParams,
    deck: Deck,
    sampler: WorldSampler,
    evaluator: ValueFunction,
    /// A per-deck plan file for exactly this list, if `F1_PLAN_FILE` names one (deck_plan.rs). Data only.
    plan: Option<std::sync::Arc<super::deck_plan::DeckPlan>>,
    plan_seat: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// km3: setup choices, hidden frames, failures and the diagnostic entry.
    km: Box<dyn Player>,
    reply: Option<Box<dyn Player>>,
    policy: Box<dyn Player>,
    /// The turn's play-ons so far, with what they were true for: (turn, own deck size, opponent's hand size).
    memory: Option<((u8, usize, usize), Pool)>,
    pub decisions: usize,
    pub millis: f64,
    pub total_nodes: usize,
    pub total_capped: usize,
    pub total_cycles: usize,
    pub total_rollouts: usize,
    pub failed_worlds: usize,
    pub changed_by_rollouts: usize,
    pub no_regret: usize,
    /// Decisions that ended the turn with an attack on offer.
    pub declined_attacks: usize,
    pub setup_changed: usize,
    /// Decisions where the development rule replaced a turn-ending move.
    pub developed: usize,
    pub last_table: Vec<RootRow>,
    pub last_no_regret: bool,
}

impl std::fmt::Debug for TurnPlanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TurnPlanner({})", self.params.code())
    }
}

impl TurnPlanner {
    /// Note what isn't an argument: the opponent's list.
    pub fn new(deck: Deck, params: TurnPlanParams) -> Self {
        let empty = Deck::default();
        let km = get_player(deck.clone(), &empty, &PlayerCode::KM { max_depth: 3 });
        let evaluator: ValueFunction = match &params.config {
            Some(path) => value_functions::kz_eval::value_function(value_functions::kz_eval::load_config(Some(path)).unwrap_or_else(|error| panic!("wt config: {error}"))),
            None if params.eval == EvalKind::Vn && params.spread_random => Box::new(super::vn_model::vn_static_value_spread),
            None => Box::new(params.eval.function()),
        };
        let plan = super::deck_plan::load_for(&deck);
        let plan_seat = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(super::deck_plan::NO_SEAT));
        let evaluator: ValueFunction = match &plan {
            Some(plan) => super::deck_plan::wrap(evaluator, plan.clone(), plan_seat.clone()),
            None => evaluator,
        };
        let reply = (params.reply_depth > 0 || params.replies > 0).then(|| {
            let depth = params.reply_depth.max(1);
            let code = match (&params.config, params.policy_config) {
                (Some(path), true) => PlayerCode::KZ { max_depth: depth, config: Some(path.clone()) },
                _ if params.eval == EvalKind::Vn && params.spread_random => {
                    return super::vn_net_player_spread(Deck::default(), depth);
                }
                _ if params.eval == EvalKind::Vn => PlayerCode::VNet { max_depth: depth, slot: 0 },
                _ => PlayerCode::KM { max_depth: depth },
            };
            get_player(Deck::default(), &empty, &code)
        });
        let policy = get_player(Deck::default(), &empty, &PlayerCode::KM { max_depth: 1 });
        let sampler = WorldSampler::new(deck.clone(), if params.lists == 1 { panel_lists() } else { Vec::new() });
        TurnPlanner {
            params,
            deck,
            sampler,
            evaluator,
            plan,
            plan_seat,
            km,
            reply,
            policy,
            memory: None,
            decisions: 0,
            millis: 0.0,
            total_nodes: 0,
            total_capped: 0,
            total_cycles: 0,
            total_rollouts: 0,
            failed_worlds: 0,
            changed_by_rollouts: 0,
            no_regret: 0,
            declined_attacks: 0,
            setup_changed: 0,
            developed: 0,
            last_table: Vec::new(),
            last_no_regret: false,
        }
    }

    /// A setup choice made before the opponent has set up: every option played out to the end of the game from sampled
    /// worlds, km's move kept within the noise. After the opponent's hidden setup: km's move, as kx3 does.
    fn plan_setup(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let km_move = self.km.decision_fn(&mut rng.clone(), observation, actions);
        let me = observation.actor;
        let visible = observation.visible_state();
        if let Some(plan) = &self.plan {
            if let Some(choice) = super::deck_plan::setup_choice(plan, visible, me, actions, &km_move, rng) {
                self.setup_changed += 1;
                return choice;
            }
        }
        let opponent = 1 - me;
        let n = self.params.setup_rollouts;
        if n == 0 || visible.hands[opponent].len() + visible.decks[opponent].cards.len() < DECK_SIZE {
            return km_move;
        }
        let km = &mut self.km;
        let eval: &EvalFn = &*self.evaluator;
        let mut roots = canonical_moves(visible, actions.to_vec());
        // km's move stands for all the equal moves; a Bench slot it chose above the lowest counts as the lowest.
        let mine = roots.iter().position(|a| *a == km_move).or_else(|| match &km_move.action {
            SimpleAction::Place(card, _) => roots.iter().position(|a| matches!(&a.action, SimpleAction::Place(c, slot) if c == card && *slot != 0)),
            _ => None,
        });
        let Some(mine) = mine else { return km_move };
        if roots.len() == 1 {
            return km_move;
        }
        roots.swap(0, mine);
        let base = rng.clone().next_u64() ^ 0x5754_5345_5455_5031;
        let mut table: Vec<Vec<f64>> = Vec::with_capacity(n);
        for j in 0..n {
            let seed = mix(base.wrapping_add(j as u64));
            let sampler = &self.sampler;
            let row = catch_unwind(AssertUnwindSafe(|| {
                let mut sample_rng = StdRng::seed_from_u64(mix(seed ^ TAG_SAMPLE));
                let (world, _) = sampler.sample(observation, &mut sample_rng);
                roots
                    .iter()
                    .map(|action| {
                        let mut state = world.clone();
                        let mut play_rng = StdRng::seed_from_u64(mix(seed ^ TAG_ROLLOUT));
                        apply_action(&mut play_rng, &mut state, action);
                        play_forward(&mut state, &mut **km, &mut play_rng, 255, [false, false], eval);
                        eval(&state, me)
                    })
                    .collect::<Vec<f64>>()
            }));
            match row {
                Ok(row) => table.push(row),
                Err(_) => self.failed_worlds += 1,
            }
        }
        self.total_rollouts += table.len() * roots.len();
        if table.len() < 2 {
            return km_move;
        }
        let rounds = table.len() as f64;
        let mut best = 0;
        let mut best_lead = 0.0;
        let z = self.params.z.max(2.0);
        for i in 1..roots.len() {
            let diffs: Vec<f64> = table.iter().map(|row| row[i] - row[0]).collect();
            let lead = diffs.iter().sum::<f64>() / rounds;
            let se = (diffs.iter().map(|d| (d - lead).powi(2)).sum::<f64>() / (rounds - 1.0)).sqrt() / rounds.sqrt();
            if lead > best_lead && lead > z * se {
                best = i;
                best_lead = lead;
            }
        }
        if best == 0 {
            return km_move;
        }
        self.setup_changed += 1;
        roots[best].clone()
    }

    fn plan(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let start = Instant::now();
        let me = observation.actor;
        let visible = observation.visible_state();
        let roots = canonical_moves(visible, actions.to_vec());
        if roots.len() == 1 {
            return roots.into_iter().next().expect("one move");
        }
        // On the player's own turn, the plan ends with that turn. A choice forced during the opponent's turn (a promotion) is
        // judged through the player's next whole turn.
        let boundary_turn = if visible.current_player == me { visible.turn_count } else { visible.turn_count.saturating_add(1) };
        let stop_turn = boundary_turn as usize + 1 + self.params.horizon;
        let base = rng.clone().next_u64() ^ 0x5754_504c_414e_3031;
        let params = self.params.clone();
        let eval: &EvalFn = &*self.evaluator;
        let play_on = params.reply_depth > 0 || params.replies > 0;
        let trace = params.trace;
        let mut plan_seats = [false; 2];
        plan_seats[me] = params.rollout_planner >= 1;
        plan_seats[1 - me] = params.rollout_planner >= 2;
        let certificate = PublicReplyProvenance::from_observation(observation);
        let play_on_spec = PlayOnSpec {
            me,
            eval,
            stop_turn,
            plan_seats,
            public_opponent: params.public_opponent,
            scale: params.scale,
            replies: params.replies,
            reply_cap: params.reply_cap,
            blend: params.blend,
        };

        // (world, seed, its tree's index, whether it built that tree)
        let mut worlds: Vec<(State, u64, usize, bool)> = Vec::with_capacity(params.worlds);
        let mut trees: Vec<Tree> = Vec::new();
        let mut next_world = 0u64;
        let mut active: Option<Vec<u64>> = None;
        let memory_key = (visible.turn_count, observation.known_own_deck.len(), visible.hands[1 - me].len());
        let mut pooled = match self.memory.take() {
            Some((key, pool)) if key == memory_key && params.turn_memory => pool,
            _ => Pool::default(),
        };
        let mut q_paired: Vec<Vec<f64>> = Vec::new();
        let mut rollouts = 0;
        let mut rows: Vec<ClassRow> = Vec::new();
        let mut no_regret = None;
        let rounds = if play_on { params.halvings } else { 0 };
        for round in 0..=rounds {
            // Worlds for this round: a tree per world, or one tree for all when no line touches a hidden zone.
            let first_new = worlds.len();
            for _ in 0..(params.worlds << round) {
                let seed = mix(base.wrapping_add(next_world));
                next_world += 1;
                let sampler = &self.sampler;
                let policy = &mut *self.policy;
                let shared = trees.first().is_some_and(|t: &Tree| !t.touched);
                let extra: &[u64] = active.as_deref().unwrap_or(&[]);
                let spec = SearchSpec {
                    me,
                    eval,
                    boundary_turn,
                    node_cap: params.node_cap,
                    max_branches: params.max_branches,
                    certificate,
                    coarse: params.coarse,
                    keep_classes: play_on.then_some((params.classes, extra)),
                };
                let built = catch_unwind(AssertUnwindSafe(|| {
                    let mut sample_rng = StdRng::seed_from_u64(mix(seed ^ TAG_SAMPLE));
                    let (world, _list) = sampler.sample(observation, &mut sample_rng);
                    let tree = (!shared).then(|| build_tree(&world, &roots, &spec, seed, policy));
                    (world, tree)
                }));
                match built {
                    Ok((world, tree)) => {
                        let own = tree.is_some();
                        trees.extend(tree);
                        worlds.push((world, seed, trees.len() - 1, own));
                        // With no play-on stage and a tree no hidden card can change, one world is every world.
                        if !play_on && !trees[trees.len() - 1].touched {
                            break;
                        }
                    }
                    Err(_) => self.failed_worlds += 1,
                }
            }
            if worlds.is_empty() {
                return self.km.decision_fn(rng, observation, actions);
            }
            if !play_on {
                break;
            }
            // The stage is skipped when a first action closes no plan worth playing on.
            if round == 0 {
                no_regret = no_regret_first_action(&trees, &roots, params.classes);
                if no_regret.is_some() {
                    break;
                }
            }
            let Some(km) = self.reply.as_mut() else { break };
            for j in first_new..worlds.len() {
                let (world, seed, index, own) = &worlds[j];
                let tree = &trees[*index];
                let mut targets: Vec<u64> = match &active {
                    None => tree.ranked.iter().take(params.classes).copied().collect(),
                    Some(list) => list.iter().filter(|c| tree.reps.contains_key(c)).copied().collect(),
                };
                // A board with enough play-ons for this round already, from this turn's earlier decisions, gets none.
                let enough = params.worlds * ((1usize << (round + 1)) - 1);
                targets.retain(|class| pooled.count(class) < enough);
                if targets.is_empty() {
                    continue;
                }
                let rows_before = rows.len();
                let rows_slot = &mut rows;
                let count = &mut rollouts;
                let result = catch_unwind(AssertUnwindSafe(|| {
                    play_on_classes(
                        tree,
                        &targets,
                        (!*own).then_some(world),
                        &play_on_spec,
                        &mut **km,
                        *seed,
                        count,
                        trace.then_some(rows_slot),
                    )
                }));
                for row in &mut rows[rows_before..] {
                    row.world = j;
                }
                match result {
                    Ok(plays) => {
                        let mut this_world = Pool::default();
                        for play in &plays {
                            this_world.add(play);
                            pooled.add(play);
                        }
                        let (corrections, shift) = this_world.corrections(params.prior);
                        q_paired.push(q_with(tree, &corrections, shift, params.scale));
                    }
                    Err(_) => self.failed_worlds += 1,
                }
            }
            // The better half goes on to the next round.
            if round < rounds {
                let standing = pooled.standing(params.prior, active.as_ref());
                let keep = (standing.len() + 1) / 2;
                if keep < 2 {
                    break;
                }
                active = Some(standing.into_iter().take(keep).collect());
            }
        }
        let nodes: usize = trees.iter().map(|t| t.nodes.len()).sum();
        let capped: usize = trees.iter().map(|t| t.capped).sum();
        self.total_cycles += trees.iter().map(|t| t.cycles).sum::<usize>();
        if let Some(i) = no_regret {
            self.no_regret += 1;
            if params.explain {
                self.last_no_regret = true;
                self.last_table.clear();
            }
            // A plan the static values alone settled: the same rule, on those values.
            let settled: Vec<f64> = (0..roots.len()).map(|r| trees.iter().map(|t| t.q_static[r]).sum::<f64>() / trees.len() as f64).collect();
            let focus = params.develop_focused.then(|| (&trees[..], visible.enumerate_in_play_pokemon(me).count()));
            let picked = develop_first(&settled, &roots, i, params.develop, focus);
            if picked != i {
                self.developed += 1;
            }
            let i = picked;
            if trace {
                eprintln!("WT_TRACE {}", serde_json::json!({"turn": visible.turn_count, "seat": me, "no_regret": label(&roots[i]), "nodes": nodes}));
            }
            self.decisions += 1;
            self.millis += start.elapsed().as_secs_f64() * 1000.0;
            self.total_nodes += nodes;
            self.total_capped += capped;
            self.memory = Some((memory_key, pooled));
            return roots[i].clone();
        }
        let q_static: Vec<Vec<f64>> = worlds.iter().map(|(_, _, index, _)| trees[*index].q_static.clone()).collect();
        let q_final: Vec<Vec<f64>> = if play_on {
            let (corrections, shift) = pooled.corrections(params.prior);
            worlds.iter().map(|(_, _, index, _)| q_with(&trees[*index], &corrections, shift, params.scale)).collect()
        } else {
            q_static.clone()
        };
        let n = q_final.len() as f64;
        let mean = |table: &Vec<Vec<f64>>| -> Vec<f64> { (0..roots.len()).map(|i| table.iter().map(|row| row[i]).sum::<f64>() / n).collect() };
        let mean_static = mean(&q_static);
        let mean_final = mean(&q_final);
        if params.explain {
            self.last_no_regret = false;
            self.last_table = (0..roots.len()).map(|i| RootRow { label: label(&roots[i]), q_static: mean_static[i], q_final: mean_final[i] }).collect();
        }
        let static_best = best_first_action(&mean_static, &roots);
        let mut chosen = best_first_action(&mean_final, &roots);
        let mut lead_se = (0.0, 0.0);
        if chosen != static_best {
            let table = if q_paired.is_empty() { &q_final } else { &q_paired };
            let m = table.len() as f64;
            let diffs: Vec<f64> = table.iter().map(|row| row[chosen] - row[static_best]).collect();
            let lead = diffs.iter().sum::<f64>() / m;
            let se = if diffs.len() < 2 { f64::INFINITY } else { (diffs.iter().map(|d| (d - lead).powi(2)).sum::<f64>() / (m - 1.0)).sqrt() / m.sqrt() };
            lead_se = (lead, se);
            if params.z > 0.0 && !(lead > params.z * se) {
                chosen = static_best;
            }
        }
        let focus = params.develop_focused.then(|| (&trees[..], visible.enumerate_in_play_pokemon(me).count()));
        let developed = develop_first(&mean_final, &roots, chosen, params.develop, focus);
        if developed != chosen {
            self.developed += 1;
            chosen = developed;
        }
        let millis = start.elapsed().as_secs_f64() * 1000.0;
        self.decisions += 1;
        self.millis += millis;
        self.total_nodes += nodes;
        self.total_capped += capped;
        self.total_rollouts += rollouts;
        if matches!(roots[chosen].action, SimpleAction::EndTurn) && roots.iter().any(|a| matches!(a.action, SimpleAction::Attack(_))) {
            self.declined_attacks += 1;
        }
        if chosen != static_best {
            self.changed_by_rollouts += 1;
        }
        if trace {
            let plans: Vec<Vec<String>> = (0..roots.len()).map(|i| principal_line(&trees[0], i)).collect();
            let km_move = self.km.decision_fn(&mut rng.clone(), observation, actions);
            let line = serde_json::json!({
                "turn": visible.turn_count,
                "seat": me,
                "code": params.code(),
                "worlds": q_final.len(),
                "trees": trees.len(),
                "touched": trees.iter().any(|t| t.touched),
                "nodes": nodes,
                "capped": capped,
                "rollouts": rollouts,
                "ms": (millis * 10.0).round() / 10.0,
                "km3": label(&km_move),
                "chosen": label(&roots[chosen]),
                "static_best": label(&roots[static_best]),
                "lead_se": [lead_se.0, lead_se.1],
                "moves": (0..roots.len()).map(|i| serde_json::json!({
                    "move": label(&roots[i]),
                    "static": mean_static[i].round(),
                    "final": if play_on { (mean_final[i] * 100000.0).round() } else { mean_final[i].round() },
                    "plan": plans[i].join(" > "),
                })).collect::<Vec<_>>(),
                "classes": rows.iter().map(|r| serde_json::json!({"class": format!("{:016x}", r.class), "world": r.world, "board": r.board, "stat": r.stat.round(), "after": r.after.round()})).collect::<Vec<_>>(),
            });
            eprintln!("WT_TRACE {line}");
        }
        self.memory = Some((memory_key, pooled));
        roots[chosen].clone()
    }
}

impl Player for TurnPlanner {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, possible_actions: &[Action]) -> Action {
        self.plan_seat.store(observation.actor, std::sync::atomic::Ordering::Relaxed);
        let visible = observation.visible_state();
        if possible_actions.len() < 2 || visible.move_generation_stack.iter().any(|(_, choices)| choices.is_empty()) {
            // Another player's private frame: km3's move, as kx3 does there.
            return self.km.decision_fn(rng, observation, possible_actions);
        }
        let level = log::max_level();
        log::set_max_level(LevelFilter::Info);
        let chosen = without_unpriced_records(|| {
            if observation.visible_state().turn_count == 0 {
                self.plan_setup(rng, observation, possible_actions)
            } else {
                self.plan(rng, observation, possible_actions)
            }
        });
        log::set_max_level(level);
        chosen
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, possible_actions: &[Action]) -> Action {
        // A full state would show hidden cards to the plan. Never called by `Game`.
        self.km.decide_omniscient(rng, state, possible_actions)
    }

    fn get_deck(&self) -> Deck {
        self.deck.clone()
    }
}

impl Drop for TurnPlanner {
    fn drop(&mut self) {
        if self.params.stats || self.params.trace {
            eprintln!(
                "WT_STATS {}",
                serde_json::json!({
                    "code": self.params.code(),
                    "decisions": self.decisions,
                    "ms": self.millis.round(),
                    "nodes": self.total_nodes,
                    "capped": self.total_capped,
                    "cycles": self.total_cycles,
                    "rollouts": self.total_rollouts,
                    "failed_worlds": self.failed_worlds,
                    "changed_by_rollouts": self.changed_by_rollouts,
                    "no_regret": self.no_regret,
                    "declined_attacks": self.declined_attacks,
                    "setup_changed": self.setup_changed,
                    "developed": self.developed,
                })
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{card_ids::CardId, models::EnergyType};

    #[test]
    fn the_code_parses_and_prints() {
        let params = TurnPlanParams::parse("_w8_n500_b4_r1_h2_k3_s1_a16_z1.5_ekq_trace", None).unwrap();
        assert_eq!(params.code(), "wt_w8_n500_b4_r1_h2_k3_s1_a16_m0_t1_l1_c1_v8_u30000_z1.5_ekq");
        assert!(params.trace);
        assert_eq!(TurnPlanParams::parse("", None).unwrap(), TurnPlanParams::new());
        assert!(TurnPlanParams::parse("_j1", None).is_err());
        let develop = TurnPlanParams::parse("_evn_r1_h1_d0.05", None).unwrap();
        assert_eq!(develop.develop, 0.05);
        assert!(develop.code().ends_with("_evn_d0.05"));
        let focused = TurnPlanParams::parse("_evn_r1_h1_d0.1_f1", None).unwrap();
        assert!(focused.develop_focused);
        assert!(focused.code().ends_with("_evn_d0.1_f1"));
    }

    /// One world's tree for player 0's Active using its first attack or ending the turn, with `hand` as the guessed
    /// opposing hand: whether it counts as depending on the guess, and the static value of each choice.
    fn attack_tree(attacker: CardId, energy: EnergyType, hand: Vec<CardId>) -> (bool, Vec<f64>) {
        use crate::database::get_card_by_enum;
        let game = crate::test_support::get_test_game_with_board(
            vec![PlayedCard::from_id(attacker).with_energy(vec![energy; 3])],
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur), PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        let mut world = game.get_state_clone();
        world.hands[1] = hand.into_iter().map(get_card_by_enum).collect();
        let (actor, actions) = world.generate_possible_actions();
        assert_eq!(actor, 0);
        let roots: Vec<Action> =
            actions.into_iter().filter(|a| matches!(a.action, SimpleAction::Attack(..) | SimpleAction::EndTurn)).collect();
        assert_eq!(roots.len(), 2, "{roots:?}");
        let observation = PlayerObservation::from_state(&world, 0, &RevealedKnowledge::default());
        let eval = |state: &State, me: usize| {
            -(state.in_play_pokemon[1 - me][0].as_ref().map_or(0.0, |mon| mon.get_remaining_hp() as f64)) / 100.0
        };
        let spec = SearchSpec {
            me: 0,
            eval: &eval,
            boundary_turn: world.turn_count,
            node_cap: 500,
            max_branches: 4,
            certificate: PublicReplyProvenance::from_observation(&observation),
            coarse: true,
            keep_classes: None,
        };
        let mut policy = crate::players::EndTurnPlayer { deck: Deck { cards: Vec::new(), energy_types: vec![energy] } };
        let tree = build_tree(&world, &roots, &spec, 7, &mut policy);
        (tree.touched, tree.q_static)
    }

    /// Poltergeist reads the guessed hand without changing it, so one world's tree can't stand for the others, even when
    /// the guess holds no Trainer and the attack looks like ending the turn. An attack that reads nothing hidden still shares.
    #[test]
    fn a_look_at_the_whole_hand_keeps_a_tree_per_world() {
        let (touched, none) = attack_tree(CardId::C2049Polteageist, EnergyType::Psychic, vec![CardId::A1001Bulbasaur]);
        assert!(touched);
        let (touched, one) = attack_tree(CardId::C2049Polteageist, EnergyType::Psychic, vec![CardId::A1225Sabrina]);
        assert!(touched);
        assert_ne!(none, one, "the guessed hand sets the damage");
        let (touched, _) = attack_tree(CardId::A1001Bulbasaur, EnergyType::Grass, vec![CardId::A1225Sabrina]);
        assert!(!touched);
    }

    #[test]
    fn the_random_target_flag_parses_prints_and_defaults_off() {
        let plain = TurnPlanParams::parse("_evn_r1_h1_d0.1_f1", None).unwrap();
        assert!(!plain.spread_random);
        let flagged = TurnPlanParams::parse("_evn_r1_h1_d0.1_f1_q1", None).unwrap();
        assert!(flagged.spread_random);
        assert!(flagged.code().ends_with("_evn_d0.1_f1_q1"));
        assert_eq!(TurnPlanParams::parse("_evn_r1_h1_d0.1_f1_q0", None).unwrap(), plain);
        assert!(!plain.code().contains("_q1"));
        assert!(TurnPlanParams::parse("_evn_q", None).is_err());
        // The flag does not collide with the km depth ("r") or any other prefix.
        assert_eq!(flagged.reply_depth, 1);
    }
}
