//! vn (big-swings sprint): dump positions and eventual results from self-play to a compact binary file,
//! for the trainer in `vn_train/train.py`. Also: `check`, the information-boundary and km-parts test, and
//! `logits`, the cross-check between Rust inference and the trainer's.
//!
//!   vn_gen gen --a decks.txt --b decks.txt --games 1000 --seed 1 --threads 4 --out data.bin
//!   vn_gen check --a decks.txt --games 50 --seed 1
//!   vn_gen logits --data data.bin --model m.vnm --n 1000

#[path = "../fast_alloc.rs"]
mod fast_alloc;

#[global_allocator]
static GLOBAL: fast_alloc::FastAlloc = fast_alloc::FastAlloc;

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use clap::{Parser, Subcommand};
use deckgym::actions::Action;
use deckgym::models::Card;
use deckgym::observation::{PlayerObservation, RevealedKnowledge};
use deckgym::players::vn_features::{vn_feature_names, vn_features, vn_features_and_km, vn_features_without_km, VN_KM_FEATURES, VN_NUM_FEATURES};
use deckgym::players::vn_model::{model_for_slot, noisy_player, VnModel};
use deckgym::players::{create_players, parse_player_code, public_clock_effect_km_value_function, Player, PlayerCode};
use deckgym::state::GameOutcome;
use deckgym::{Deck, Game, State};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

const META_BYTES: usize = 24;
const RECORD_BYTES: usize = META_BYTES + 2 * VN_NUM_FEATURES;
const SCALE: f32 = 256.0;

const FLAG_BOUNDARY: u8 = 1;
const FLAG_SETUP: u8 = 2;
const FLAG_AFTER_RANDOM: u8 = 4;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Play games and write positions.
    Gen {
        /// Text file of deck paths for the first seat, one per line, relative to the working directory.
        #[arg(long)]
        a: String,
        /// The same for the second seat.
        #[arg(long)]
        b: String,
        #[arg(long)]
        games: u64,
        #[arg(long)]
        seed: u64,
        #[arg(long, default_value_t = 4)]
        threads: usize,
        #[arg(long)]
        out: String,
        /// Player codes to draw each seat's policy from, comma separated.
        #[arg(long, default_value = "km3")]
        policies: String,
        /// Share of real decisions recorded from the actor's view.
        #[arg(long, default_value_t = 0.5)]
        p_decision: f64,
        /// Share of games with planted random moves.
        #[arg(long, default_value_t = 0.5)]
        explore_games: f64,
        /// Random moves planted in an exploring game: 1 up to this many.
        #[arg(long, default_value_t = 2)]
        explore_moves: usize,
        /// Random moves are planted among this many first real decisions.
        #[arg(long, default_value_t = 40)]
        explore_horizon: u32,
        /// Stop once the file reaches this many bytes.
        #[arg(long, default_value_t = 1_800_000_000)]
        max_bytes: u64,
        /// Share of seats that play with Gumbel noise on their root scores (a soft version of their move).
        #[arg(long, default_value_t = 0.0)]
        noise_seats: f64,
        /// Noise scale for km codes, in km's evaluator points.
        #[arg(long, default_value_t = 150.0)]
        noise_km: f64,
        /// Noise scale for vn codes, in units of 2 P(win) - 1.
        #[arg(long, default_value_t = 0.02)]
        noise_vn: f64,
    },
    /// Check the feature extractor on played positions: names, km's parts, the information boundary.
    Check {
        #[arg(long)]
        a: String,
        #[arg(long, default_value_t = 50)]
        games: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// A player code to test too: its chosen move, given the same search seed, with the opponent's hidden cards swapped.
        #[arg(long)]
        code: Option<String>,
    },
    /// Print the model's log-odds for the first records of a data file.
    Logits {
        #[arg(long)]
        data: String,
        #[arg(long)]
        model: String,
        #[arg(long, default_value_t = 1000)]
        n: usize,
    },
    /// Counterfactual positions: every candidate move at sampled decisions, played out several times.
    Qgen {
        #[arg(long)]
        a: String,
        #[arg(long)]
        b: String,
        #[arg(long)]
        games: u64,
        #[arg(long)]
        seed: u64,
        #[arg(long, default_value_t = 4)]
        threads: usize,
        #[arg(long)]
        out: String,
        /// Codes for the game that reaches the decisions, one drawn per seat.
        #[arg(long, default_value = "km3")]
        policies: String,
        /// The code both seats use in the play-outs.
        #[arg(long, default_value = "km3")]
        rollout: String,
        /// Decisions sampled per game.
        #[arg(long, default_value_t = 2)]
        roots: usize,
        /// Decisions are sampled among this many first ones.
        #[arg(long, default_value_t = 60)]
        horizon: u32,
        /// Candidate moves tried per decision, at most.
        #[arg(long, default_value_t = 8)]
        cands: usize,
        /// Play-outs per candidate.
        #[arg(long, default_value_t = 8)]
        rollouts: usize,
        /// Stop a play-out this many turns after the decision and score it with the model in VN_MODEL. 0: play it out.
        #[arg(long, default_value_t = 0)]
        rollout_turns: u8,
        #[arg(long, default_value_t = 1_800_000_000)]
        max_bytes: u64,
    },
    /// Habit counts: what each code does with its turns, playing the other code, on the same deals.
    Stats {
        #[arg(long)]
        a: String,
        #[arg(long)]
        b: String,
        #[arg(long)]
        code: String,
        #[arg(long, default_value = "km3")]
        opp: String,
        #[arg(long, default_value_t = 200)]
        games: u64,
        #[arg(long, default_value_t = 4)]
        threads: usize,
        #[arg(long, default_value_t = 97000000)]
        seed: u64,
    },
    /// Time the extractor and the model on played positions.
    Bench {
        #[arg(long)]
        a: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value_t = 30)]
        games: u64,
    },
}

fn read_deck_list(path: &str) -> Vec<(String, Deck)> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let deck = Deck::from_file(line).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert!(deck.is_valid(), "{line} is not a legal deck");
            (line.to_string(), deck)
        })
        .collect()
}

/// Shared between the two seats of one game: which real decision we're on, and which get a random move.
struct ExplorePlan {
    decision: u32,
    random_at: HashSet<u32>,
    /// Ticks (by `Shared::tick`) at which a random move was actually made, and who made it.
    random_moves: Vec<(u32, usize)>,
    tick: u32,
}

struct ExplorePlayer {
    inner: Box<dyn Player>,
    seat: usize,
    plan: Rc<RefCell<ExplorePlan>>,
}

impl std::fmt::Debug for ExplorePlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExplorePlayer({:?})", self.inner)
    }
}

impl Player for ExplorePlayer {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let random = {
            let mut plan = self.plan.borrow_mut();
            let at = plan.decision;
            plan.decision += 1;
            if plan.random_at.contains(&at) {
                let tick = plan.tick;
                plan.random_moves.push((tick, self.seat));
                true
            } else {
                false
            }
        };
        if random {
            return actions.choose(rng).expect("a decision has actions").clone();
        }
        self.inner.decision_fn(rng, observation, actions)
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, actions: &[Action]) -> Action {
        self.inner.decide_omniscient(rng, state, actions)
    }

    fn get_deck(&self) -> Deck {
        self.inner.get_deck()
    }

    fn before_decision(&mut self, decision: &deckgym::game::DecisionRandomness) {
        self.inner.before_decision(decision);
    }

    fn on_public_event(&mut self, event: &deckgym::protocol::PublicEvent) {
        self.inner.on_public_event(event);
    }
}

struct Pending {
    view: usize,
    tick: u32,
    turn: u8,
    flags: u8,
    km: f32,
    x: [f32; VN_NUM_FEATURES],
}

fn observe(game: &Game, view: usize, turn: u8, tick: u32, flags: u8, rng: &mut StdRng) -> Pending {
    let observation = game.observation(view);
    let state = observation.search_state(rng);
    let mut x = [0f32; VN_NUM_FEATURES];
    let km = vn_features_and_km(&state, view, &mut x);
    let setup = if state.setup_opponent_hidden { FLAG_SETUP } else { 0 };
    Pending { view, tick, turn, flags: flags | setup, km: km as f32, x }
}

struct GameOut {
    pending: Vec<Pending>,
    outcome: Option<GameOutcome>,
    random_moves: Vec<(u32, usize)>,
    ticks: u32,
    decisions: u32,
}

#[allow(clippy::too_many_arguments)]
fn play_one(
    seed: u64,
    deck_a: &Deck,
    deck_b: &Deck,
    code_a: &PlayerCode,
    code_b: &PlayerCode,
    p_decision: f64,
    explore_games: f64,
    explore_moves: usize,
    explore_horizon: u32,
    noise: [f64; 2],
) -> GameOut {
    let mut rng = StdRng::seed_from_u64(seed ^ 0x564e5f47454e5f31);
    let mut random_at = HashSet::new();
    if rng.gen::<f64>() < explore_games {
        let k = rng.gen_range(1..=explore_moves.max(1));
        for _ in 0..k {
            random_at.insert(rng.gen_range(0..explore_horizon.max(1)));
        }
    }
    let plan = Rc::new(RefCell::new(ExplorePlan { decision: 0, random_at, random_moves: Vec::new(), tick: 0 }));
    let players = create_players(deck_a.clone(), deck_b.clone(), vec![code_a.clone(), code_b.clone()]);
    let players: Vec<Box<dyn Player>> = players
        .into_iter()
        .enumerate()
        .map(|(seat, inner)| {
            let inner = if noise[seat] > 0.0 {
                let (deck, code) = if seat == 0 { (deck_a, code_a) } else { (deck_b, code_b) };
                noisy_player(deck.clone(), code, noise[seat])
            } else {
                inner
            };
            Box::new(ExplorePlayer { inner, seat, plan: plan.clone() }) as Box<dyn Player>
        })
        .collect();
    let mut game = Game::new(players, seed);
    let mut pending = Vec::new();
    let mut last: Option<(usize, u8)> = None;
    let mut force_view: Option<usize> = None;
    let mut seen_random = 0usize;
    let mut tick = 0u32;
    loop {
        let state = game.get_state_clone();
        if state.winner.is_some() {
            break;
        }
        let (actor, actions) = state.generate_possible_actions();
        let turn_passed = last.is_some_and(|(player, turn)| turn != state.turn_count && player != state.current_player);
        if turn_passed {
            let (player, _) = last.unwrap();
            pending.push(observe(&game, player, state.turn_count, tick, FLAG_BOUNDARY, &mut rng));
            if force_view == Some(player) {
                force_view = None;
            }
        }
        if actions.len() > 1 && rng.gen::<f64>() < p_decision {
            pending.push(observe(&game, actor, state.turn_count, tick, 0, &mut rng));
            if force_view == Some(actor) {
                force_view = None;
            }
        }
        if let Some(view) = force_view.take() {
            let flags = if state.current_player == view { FLAG_AFTER_RANDOM } else { FLAG_BOUNDARY | FLAG_AFTER_RANDOM };
            pending.push(observe(&game, view, state.turn_count, tick, flags, &mut rng));
        }
        last = Some((state.current_player, state.turn_count));
        plan.borrow_mut().tick = tick;
        game.play_tick();
        tick += 1;
        let plan_ref = plan.borrow();
        if plan_ref.random_moves.len() > seen_random {
            force_view = Some(plan_ref.random_moves[seen_random].1);
            seen_random = plan_ref.random_moves.len();
        }
    }
    let outcome = game.get_state_clone().winner;
    let plan_ref = plan.borrow();
    GameOut { pending, outcome, random_moves: plan_ref.random_moves.clone(), ticks: tick, decisions: plan_ref.decision }
}

#[allow(clippy::too_many_arguments)]
fn encode(buf: &mut Vec<u8>, game: u32, p: &Pending, deck_me: u16, deck_op: u16, result: i8, before: u8, after: u8, policy_me: u8, policy_op: u8, noisy: u16) {
    buf.extend_from_slice(&game.to_le_bytes());
    buf.extend_from_slice(&p.km.to_le_bytes());
    buf.extend_from_slice(&deck_me.to_le_bytes());
    buf.extend_from_slice(&deck_op.to_le_bytes());
    buf.push(p.turn);
    buf.push(p.flags);
    buf.push(result as u8);
    buf.push(before);
    buf.push(after);
    buf.push(policy_me);
    buf.push(policy_op);
    buf.push(p.view as u8);
    buf.extend_from_slice(&(p.tick.min(65535) as u16).to_le_bytes());
    buf.extend_from_slice(&noisy.to_le_bytes());
    for v in p.x.iter() {
        let q = (v * SCALE).round().clamp(-32767.0, 32767.0) as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
}

fn paused() -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(&format!("{home}/sprint/PAUSE")).exists()
}

#[allow(clippy::too_many_arguments)]
fn cmd_gen(
    a: String,
    b: String,
    games: u64,
    seed: u64,
    threads: usize,
    out: String,
    policies: String,
    p_decision: f64,
    explore_games: f64,
    explore_moves: usize,
    explore_horizon: u32,
    max_bytes: u64,
    noise_seats: f64,
    noise_km: f64,
    noise_vn: f64,
) {
    let decks_a = read_deck_list(&a);
    let decks_b = read_deck_list(&b);
    let mut deck_names: Vec<String> = decks_a.iter().map(|d| d.0.clone()).collect();
    let b_offset = deck_names.len();
    deck_names.extend(decks_b.iter().map(|d| d.0.clone()));
    let codes: Vec<PlayerCode> =
        policies.split(',').map(|c| parse_player_code(c).unwrap_or_else(|e| panic!("{c}: {e}"))).collect();
    let code_names: Vec<String> = policies.split(',').map(str::to_string).collect();

    std::panic::set_hook(Box::new(|info| {
        eprintln!("vn_gen: game panicked: {info}");
    }));

    let names_state = {
        let players = create_players(decks_a[0].1.clone(), decks_b[0].1.clone(), vec![PlayerCode::R, PlayerCode::R]);
        Game::new(players, 1).get_state_clone()
    };
    let names = vn_feature_names(&names_state, 0);
    assert_eq!(names.len(), VN_NUM_FEATURES, "VN_NUM_FEATURES is out of date");
    let early = serde_json::json!({
        "n_features": VN_NUM_FEATURES, "meta_bytes": META_BYTES, "record_bytes": RECORD_BYTES, "scale": SCALE,
        "names": names, "decks": deck_names, "policies": code_names, "games": 0, "failures": 0, "records": 0,
        "seed": seed, "ties": 0, "wins_seat0": 0, "mean_ticks": 0.0, "mean_decisions": 0.0, "seconds": 0.0, "in_progress": true,
    });
    std::fs::write(format!("{out}.json"), serde_json::to_string_pretty(&early).unwrap()).expect("write meta");

    let writer = Mutex::new(BufWriter::with_capacity(1 << 20, File::create(&out).expect("create output")));
    let next = AtomicU64::new(0);
    let written = AtomicU64::new(0);
    let records = AtomicU64::new(0);
    let failures = AtomicU64::new(0);
    let finished = AtomicU64::new(0);
    let plies = AtomicU64::new(0);
    let decisions = AtomicU64::new(0);
    let wins_seat0 = AtomicU64::new(0);
    let ties = AtomicU64::new(0);
    let start = Instant::now();

    std::thread::scope(|scope| {
        for _ in 0..threads {
            let worker = std::thread::Builder::new().stack_size(16 << 20);
            let _ = worker.spawn_scoped(scope, || {
                let mut buf = Vec::with_capacity(1 << 16);
                loop {
                    while paused() {
                        std::thread::sleep(std::time::Duration::from_secs(30));
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= games || written.load(Ordering::Relaxed) >= max_bytes {
                        break;
                    }
                    let game_seed = seed.wrapping_add(index);
                    let mut rng = StdRng::seed_from_u64(game_seed ^ 0x564e5f5041495253);
                    let ia = rng.gen_range(0..decks_a.len());
                    let ib = rng.gen_range(0..decks_b.len());
                    let pa = rng.gen_range(0..codes.len());
                    let pb = rng.gen_range(0..codes.len());
                    let sigma = |code: &PlayerCode| match code {
                        PlayerCode::KM { .. } => noise_km,
                        PlayerCode::VNet { .. } | PlayerCode::VNetWide { .. } => noise_vn,
                        _ => 0.0,
                    };
                    let noise = [
                        if rng.gen::<f64>() < noise_seats { sigma(&codes[pa]) } else { 0.0 },
                        if rng.gen::<f64>() < noise_seats { sigma(&codes[pb]) } else { 0.0 },
                    ];
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        play_one(
                            game_seed,
                            &decks_a[ia].1,
                            &decks_b[ib].1,
                            &codes[pa],
                            &codes[pb],
                            p_decision,
                            explore_games,
                            explore_moves,
                            explore_horizon,
                            noise,
                        )
                    }));
                    let Ok(played) = result else {
                        failures.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let Some(outcome) = played.outcome else {
                        failures.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    match outcome {
                        GameOutcome::Win(0) => {
                            wins_seat0.fetch_add(1, Ordering::Relaxed);
                        }
                        GameOutcome::Tie => {
                            ties.fetch_add(1, Ordering::Relaxed);
                        }
                        _ => {}
                    }
                    buf.clear();
                    let mut kept = 0u64;
                    for p in &played.pending {
                        let before = played.random_moves.iter().filter(|(t, _)| *t < p.tick).count() as u8;
                        let after = played.random_moves.iter().filter(|(t, _)| *t >= p.tick).count() as u8;
                        // What follows a planted random move no longer says what this position was worth.
                        if after > 0 {
                            continue;
                        }
                        let result = match outcome {
                            GameOutcome::Win(winner) if winner == p.view => 1i8,
                            GameOutcome::Win(_) => -1i8,
                            GameOutcome::Tie => 0i8,
                        };
                        let (deck_me, deck_op) = if p.view == 0 {
                            (ia as u16, (b_offset + ib) as u16)
                        } else {
                            ((b_offset + ib) as u16, ia as u16)
                        };
                        let (policy_me, policy_op) = if p.view == 0 { (pa as u8, pb as u8) } else { (pb as u8, pa as u8) };
                        let noisy = if p.view == 0 {
                            (noise[0] > 0.0) as u16 + 2 * (noise[1] > 0.0) as u16
                        } else {
                            (noise[1] > 0.0) as u16 + 2 * (noise[0] > 0.0) as u16
                        };
                        encode(&mut buf, index as u32, p, deck_me, deck_op, result, before, after, policy_me, policy_op, noisy);
                        kept += 1;
                    }
                    writer.lock().unwrap().write_all(&buf).expect("write");
                    written.fetch_add(buf.len() as u64, Ordering::Relaxed);
                    records.fetch_add(kept, Ordering::Relaxed);
                    plies.fetch_add(played.ticks as u64, Ordering::Relaxed);
                    decisions.fetch_add(played.decisions as u64, Ordering::Relaxed);
                    let done = finished.fetch_add(1, Ordering::Relaxed) + 1;
                    if done % 2000 == 0 {
                        let secs = start.elapsed().as_secs_f64();
                        eprintln!(
                            "{done} games, {} records, {:.0} MB, {:.1} games/s, {} failed",
                            records.load(Ordering::Relaxed),
                            written.load(Ordering::Relaxed) as f64 / 1e6,
                            done as f64 / secs,
                            failures.load(Ordering::Relaxed),
                        );
                    }
                }
            });
        }
    });
    writer.lock().unwrap().flush().expect("flush");
    let done = finished.load(Ordering::Relaxed);
    let meta = serde_json::json!({
        "n_features": VN_NUM_FEATURES,
        "meta_bytes": META_BYTES,
        "record_bytes": RECORD_BYTES,
        "scale": SCALE,
        "names": names,
        "decks": deck_names,
        "policies": code_names,
        "games": done,
        "failures": failures.load(Ordering::Relaxed),
        "records": records.load(Ordering::Relaxed),
        "seed": seed,
        "p_decision": p_decision,
        "explore_games": explore_games,
        "explore_moves": explore_moves,
        "explore_horizon": explore_horizon,
        "noise_seats": noise_seats,
        "noise_km": noise_km,
        "noise_vn": noise_vn,
        "wins_seat0": wins_seat0.load(Ordering::Relaxed),
        "ties": ties.load(Ordering::Relaxed),
        "mean_ticks": plies.load(Ordering::Relaxed) as f64 / done.max(1) as f64,
        "mean_decisions": decisions.load(Ordering::Relaxed) as f64 / done.max(1) as f64,
        "seconds": start.elapsed().as_secs_f64(),
    });
    std::fs::write(format!("{out}.json"), serde_json::to_string_pretty(&meta).unwrap()).expect("write meta");
    eprintln!("{}", serde_json::to_string(&meta["seconds"]).unwrap());
    println!(
        "done: {done} games, {} records, {} failed, {:.0}s, mean ticks {:.1}, mean decisions {:.1}",
        records.load(Ordering::Relaxed),
        failures.load(Ordering::Relaxed),
        start.elapsed().as_secs_f64(),
        meta["mean_ticks"].as_f64().unwrap(),
        meta["mean_decisions"].as_f64().unwrap(),
    );
}

/// The opponent's hidden cards in `state` replaced: its hand and deck get other cards, same counts.
fn swap_hidden(state: &State, view: usize, other: &[Card], rng: &mut StdRng) -> State {
    let opponent = 1 - view;
    let mut changed = state.clone();
    for zone in [&mut changed.hands[opponent], &mut changed.decks[opponent].cards] {
        for slot in zone.iter_mut() {
            *slot = other.choose(rng).unwrap().clone();
        }
    }
    changed
}

fn cmd_check(a: String, games: u64, seed: u64, code: Option<String>) {
    let tested_code = code.map(|c| parse_player_code(&c).unwrap_or_else(|e| panic!("{c}: {e}")));
    let (mut choices_checked, mut choices_differ) = (0u64, 0u64);
    let decks = read_deck_list(&a);
    let everything: Vec<Card> = decks.iter().flat_map(|d| d.1.cards.iter().cloned()).collect();
    let mut rng = StdRng::seed_from_u64(seed);
    let (mut positions, mut km_diff, mut masked_diff, mut raw_diff, mut order_diff) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut raw_names: std::collections::BTreeMap<&'static str, u64> = Default::default();
    let mut names_checked = false;
    for g in 0..games {
        let ia = rng.gen_range(0..decks.len());
        let ib = rng.gen_range(0..decks.len());
        let players =
            create_players(decks[ia].1.clone(), decks[ib].1.clone(), vec![PlayerCode::KM { max_depth: 2 }, PlayerCode::KM { max_depth: 2 }]);
        let mut game = Game::new(players, seed.wrapping_add(g));
        loop {
            let state = game.get_state_clone();
            if state.winner.is_some() {
                break;
            }
            if let Some(tested) = &tested_code {
                let (actor, mut actions) = state.generate_possible_actions();
                deckgym::observation::canonical_actions(&mut actions);
                if actions.len() > 1 && state.current_player == actor {
                    let mut players = create_players(decks[ia].1.clone(), decks[ib].1.clone(), vec![tested.clone(), tested.clone()]);
                    let changed = swap_hidden(&state, actor, &everything, &mut rng);
                    let known = RevealedKnowledge::default();
                    let search_seed = rng.gen::<u64>();
                    let first = players[actor].decision_fn(
                        &mut StdRng::seed_from_u64(search_seed),
                        &PlayerObservation::from_state(&state, actor, &known),
                        &actions,
                    );
                    let second = players[actor].decision_fn(
                        &mut StdRng::seed_from_u64(search_seed),
                        &PlayerObservation::from_state(&changed, actor, &known),
                        &actions,
                    );
                    choices_checked += 1;
                    if first != second {
                        choices_differ += 1;
                    }
                }
            }
            for view in 0..2 {
                if !names_checked {
                    let names = vn_feature_names(&state, view);
                    assert_eq!(names.len(), VN_NUM_FEATURES, "VN_NUM_FEATURES is out of date");
                    assert!(names[VN_NUM_FEATURES - VN_KM_FEATURES..].iter().all(|n| n.starts_with("k_")), "VN_KM_FEATURES is out of date");
                    assert!(names[..VN_NUM_FEATURES - VN_KM_FEATURES].iter().all(|n| !n.starts_with("k_")), "VN_KM_FEATURES is out of date");
                    let distinct: HashSet<_> = names.iter().collect();
                    assert_eq!(distinct.len(), names.len(), "duplicate feature names");
                    names_checked = true;
                }
                let observation = game.observation(view);
                let seen_seed = rng.gen::<u64>();
                let searched = observation.search_state(&mut StdRng::seed_from_u64(seen_seed));
                let mut x = [0f32; VN_NUM_FEATURES];
                let km = vn_features_and_km(&searched, view, &mut x);
                positions += 1;
                // km's parts add up to km's own evaluator.
                let direct = public_clock_effect_km_value_function(&searched, view);
                if (km - direct).abs() > 1e-6 * direct.abs().max(1.0) {
                    km_diff += 1;
                    if km_diff <= 5 {
                        eprintln!("km parts {km} v km evaluator {direct} at turn {}", state.turn_count);
                    }
                }
                // Another own-deck order: the features don't read order.
                let mut y = [0f32; VN_NUM_FEATURES];
                let other_order = observation.search_state(&mut StdRng::seed_from_u64(seen_seed ^ 77));
                vn_features(&other_order, view, &mut y);
                if x != y {
                    order_diff += 1;
                }
                // The opponent's hidden cards swapped in the referee's state: the observation can't tell.
                let changed = swap_hidden(&state, view, &everything, &mut rng);
                let known = RevealedKnowledge::default();
                let base = PlayerObservation::from_state(&state, view, &known).search_state(&mut StdRng::seed_from_u64(seen_seed));
                let swapped = PlayerObservation::from_state(&changed, view, &known).search_state(&mut StdRng::seed_from_u64(seen_seed));
                let mut p = [0f32; VN_NUM_FEATURES];
                let mut q = [0f32; VN_NUM_FEATURES];
                vn_features(&base, view, &mut p);
                vn_features(&swapped, view, &mut q);
                if p != q {
                    masked_diff += 1;
                }
                // The stronger test: handed the unmasked referee state, the extractor still reads no hidden
                // card. Only live turns: at setup the referee state also shows the opponent's board.
                if state.turn_count > 0 {
                    let mut r = [0f32; VN_NUM_FEATURES];
                    let mut s = [0f32; VN_NUM_FEATURES];
                    vn_features(&state, view, &mut r);
                    vn_features(&changed, view, &mut s);
                    if r != s {
                        raw_diff += 1;
                        let names = vn_feature_names(&state, view);
                        for i in 0..VN_NUM_FEATURES {
                            if r[i] != s[i] {
                                *raw_names.entry(names[i]).or_default() += 1;
                            }
                        }
                    }
                }
            }
            game.play_tick();
        }
    }
    println!("positions {positions}");
    println!("km parts differ from km evaluator: {km_diff}");
    println!("features differ with another own deck order: {order_diff}");
    println!("features differ with the opponent's hidden cards swapped, through the observation: {masked_diff}");
    println!("features differ with them swapped, reading the unmasked state: {raw_diff} {raw_names:?}");
    println!("chosen move differs with them swapped: {choices_differ} of {choices_checked} decisions");
    let pass = km_diff == 0 && order_diff == 0 && masked_diff == 0 && choices_differ == 0;
    println!("{}", if pass { "PASS" } else { "FAIL" });
}

fn cmd_logits(data: String, model: String, n: usize) {
    let model = VnModel::load(&model).unwrap();
    let mut file = File::open(&data).unwrap();
    let mut record = vec![0u8; RECORD_BYTES];
    for _ in 0..n {
        if file.read_exact(&mut record).is_err() {
            break;
        }
        let mut x = [0f32; VN_NUM_FEATURES];
        for (i, v) in x.iter_mut().enumerate() {
            let at = META_BYTES + 2 * i;
            *v = i16::from_le_bytes([record[at], record[at + 1]]) as f32 / SCALE;
        }
        println!("{}", model.logit(&x));
    }
}

fn cmd_bench(a: String, model: Option<String>, games: u64) {
    let decks = read_deck_list(&a);
    let model = model.map(|m| VnModel::load(&m).unwrap());
    let mut rng = StdRng::seed_from_u64(9);
    let mut states = Vec::new();
    for g in 0..games {
        let ia = rng.gen_range(0..decks.len());
        let ib = rng.gen_range(0..decks.len());
        let players =
            create_players(decks[ia].1.clone(), decks[ib].1.clone(), vec![PlayerCode::KM { max_depth: 2 }, PlayerCode::KM { max_depth: 2 }]);
        let mut game = Game::new(players, 5000 + g);
        loop {
            let state = game.get_state_clone();
            if state.winner.is_some() {
                break;
            }
            let observation = game.observation(state.current_player);
            states.push((observation.search_state(&mut rng), state.current_player));
            game.play_tick();
        }
    }
    let t = Instant::now();
    let mut total = 0.0;
    for (s, v) in &states {
        total += public_clock_effect_km_value_function(s, *v);
    }
    let km_ns = t.elapsed().as_nanos() as f64 / states.len() as f64;
    let t = Instant::now();
    let mut x = [0f32; VN_NUM_FEATURES];
    let mut sum = 0f32;
    for (s, v) in &states {
        vn_features(s, *v, &mut x);
        sum += x[3];
    }
    let features_ns = t.elapsed().as_nanos() as f64 / states.len() as f64;
    let t = Instant::now();
    for (s, v) in &states {
        vn_features_without_km(s, *v, &mut x);
        sum += x[3];
    }
    let light_ns = t.elapsed().as_nanos() as f64 / states.len() as f64;
    let mut model_ns = 0.0;
    if let Some(model) = &model {
        let t = Instant::now();
        for _ in 0..200000 {
            sum += model.logit(&x);
        }
        model_ns = t.elapsed().as_nanos() as f64 / 200000.0;
    }
    println!(
        "{} positions: km evaluator {:.1} us, vn features with km's terms {:.1} us, without {:.1} us, model {:.2} us ({total} {sum})",
        states.len(),
        km_ns / 1000.0,
        features_ns / 1000.0,
        light_ns / 1000.0,
        model_ns / 1000.0
    );
}

/// A coarse kind for a move, for reading results by kind. 0 is everything else.
fn action_kind(action: &deckgym::actions::SimpleAction) -> u8 {
    use deckgym::actions::SimpleAction as A;
    match action {
        A::Attack(_) => 1,
        A::EndTurn => 2,
        A::Attach { is_turn_energy: true, attachments } => {
            if attachments.iter().any(|(_, _, slot)| *slot == 0) {
                3
            } else {
                4
            }
        }
        A::Play { .. } => 5,
        A::Place(_, slot) => {
            if *slot == 0 {
                6
            } else {
                7
            }
        }
        A::Evolve { .. } => 8,
        A::Retreat(_) => 9,
        A::UseAbility { .. } => 10,
        A::AttachTool { .. } => 11,
        A::Promote { .. } => 12,
        _ => 0,
    }
}

struct QPosition {
    x: [f32; VN_NUM_FEATURES],
    km: f32,
    turn: u8,
    flags: u8,
    sum: f64,
    count: u32,
}

/// One root: every candidate move, `rollouts` play-outs each on the same reshuffled deck orders. Returns the records.
#[allow(clippy::too_many_arguments)]
fn q_root(
    state: &State,
    actions: &[Action],
    view: usize,
    deck_a: &Deck,
    deck_b: &Deck,
    code: &PlayerCode,
    cands: usize,
    rollouts: usize,
    rollout_turns: u8,
    root_seed: u64,
    root_id: u32,
    deck_ids: [u16; 2],
    buf: &mut Vec<u8>,
) -> u64 {
    let mut rng = StdRng::seed_from_u64(root_seed);
    let mut order: Vec<usize> = (0..actions.len()).collect();
    order.shuffle(&mut rng);
    order.truncate(cands);
    let turn0 = state.turn_count;
    let mut written = 0u64;
    for (cand, index) in order.iter().enumerate() {
        let action = &actions[*index];
        let mut positions: Vec<QPosition> = Vec::new();
        for k in 0..rollouts {
            let mut world_rng = StdRng::seed_from_u64(root_seed ^ (0x5157 + k as u64).wrapping_mul(0x9e3779b97f4a7c15));
            let mut world = state.clone();
            // Neither player knows the deck orders: each play-out gets its own, the same for every candidate.
            world.decks[0].cards.shuffle(&mut world_rng);
            world.decks[1].cards.shuffle(&mut world_rng);
            let players = create_players(deck_a.clone(), deck_b.clone(), vec![code.clone(), code.clone()]);
            let mut game = Game::from_state(world, players, world_rng.gen());
            game.apply_action(action);
            // On to the position a search leaf would score: forced continuations resolved, the turn passed if it ends.
            let mut flags = 0u8;
            if turn0 > 0 {
                loop {
                    let now = game.get_state_clone();
                    if now.winner.is_some() {
                        break;
                    }
                    if now.turn_count != turn0 {
                        flags = FLAG_BOUNDARY;
                        break;
                    }
                    let (actor, next) = now.generate_possible_actions();
                    if actor == view && next.len() > 1 {
                        break;
                    }
                    game.play_tick();
                }
            }
            let at_leaf = game.get_state_clone();
            let mut slot = None;
            if at_leaf.winner.is_none() {
                let search = game.observation(view).search_state(&mut world_rng);
                let mut x = [0f32; VN_NUM_FEATURES];
                let km = vn_features_and_km(&search, view, &mut x);
                if search.setup_opponent_hidden {
                    flags |= FLAG_SETUP;
                }
                slot = Some(match positions.iter().position(|p| p.x == x) {
                    Some(i) => i,
                    None => {
                        positions.push(QPosition { x, km: km as f32, turn: at_leaf.turn_count, flags, sum: 0.0, count: 0 });
                        positions.len() - 1
                    }
                });
            }
            let outcome = if rollout_turns == 0 {
                game.play()
            } else {
                let stop_at = turn0.max(1).saturating_add(rollout_turns);
                loop {
                    let now = game.get_state_clone();
                    if now.winner.is_some() || now.turn_count >= stop_at {
                        break now.winner;
                    }
                    game.play_tick();
                }
            };
            let y = match outcome {
                Some(GameOutcome::Win(winner)) if winner == view => 1.0,
                Some(GameOutcome::Win(_)) => 0.0,
                Some(GameOutcome::Tie) => 0.5,
                None => {
                    let search = game.observation(view).search_state(&mut world_rng);
                    let mut x = [0f32; VN_NUM_FEATURES];
                    vn_features(&search, view, &mut x);
                    1.0 / (1.0 + (-(model_for_slot(0).logit(&x) as f64)).exp())
                }
            };
            if let Some(i) = slot {
                positions[i].sum += y;
                positions[i].count += 1;
            }
        }
        for position in &positions {
            let mean = position.sum / position.count.max(1) as f64;
            buf.extend_from_slice(&root_id.to_le_bytes());
            buf.extend_from_slice(&position.km.to_le_bytes());
            buf.extend_from_slice(&deck_ids[0].to_le_bytes());
            buf.extend_from_slice(&deck_ids[1].to_le_bytes());
            buf.push(position.turn);
            buf.push(position.flags);
            buf.push(if mean > 0.5 { 1u8 } else if mean < 0.5 { 255u8 } else { 0u8 });
            buf.push(cand as u8);
            buf.push(action_kind(&action.action));
            buf.push(0);
            buf.push(0);
            buf.push(view as u8);
            buf.extend_from_slice(&(position.count.min(65535) as u16).to_le_bytes());
            buf.extend_from_slice(&((mean * 65535.0).round() as u16).to_le_bytes());
            for v in position.x.iter() {
                let q = (v * SCALE).round().clamp(-32767.0, 32767.0) as i16;
                buf.extend_from_slice(&q.to_le_bytes());
            }
            written += 1;
        }
    }
    written
}

#[allow(clippy::too_many_arguments)]
fn cmd_qgen(
    a: String,
    b: String,
    games: u64,
    seed: u64,
    threads: usize,
    out: String,
    policies: String,
    rollout: String,
    roots: usize,
    horizon: u32,
    cands: usize,
    rollouts: usize,
    rollout_turns: u8,
    max_bytes: u64,
) {
    let decks_a = read_deck_list(&a);
    let decks_b = read_deck_list(&b);
    let mut deck_names: Vec<String> = decks_a.iter().map(|d| d.0.clone()).collect();
    let b_offset = deck_names.len();
    deck_names.extend(decks_b.iter().map(|d| d.0.clone()));
    let codes: Vec<PlayerCode> =
        policies.split(',').map(|c| parse_player_code(c).unwrap_or_else(|e| panic!("{c}: {e}"))).collect();
    let rollout_code = parse_player_code(&rollout).unwrap_or_else(|e| panic!("{rollout}: {e}"));
    let names_state = {
        let players = create_players(decks_a[0].1.clone(), decks_b[0].1.clone(), vec![PlayerCode::R, PlayerCode::R]);
        Game::new(players, 1).get_state_clone()
    };
    let names = vn_feature_names(&names_state, 0);
    let meta = serde_json::json!({
        "n_features": VN_NUM_FEATURES, "meta_bytes": META_BYTES, "record_bytes": RECORD_BYTES, "scale": SCALE,
        "names": names, "decks": deck_names, "policies": policies, "rollout": rollout, "q_labels": true,
        "games": games, "seed": seed, "roots": roots, "horizon": horizon, "cands": cands, "rollouts": rollouts, "rollout_turns": rollout_turns,
    });
    std::fs::write(format!("{out}.json"), serde_json::to_string_pretty(&meta).unwrap()).expect("write meta");
    std::panic::set_hook(Box::new(|info| {
        eprintln!("vn_gen: game panicked: {info}");
    }));
    let writer = Mutex::new(BufWriter::with_capacity(1 << 16, File::create(&out).expect("create output")));
    let next = AtomicU64::new(0);
    let written = AtomicU64::new(0);
    let records = AtomicU64::new(0);
    let roots_done = AtomicU64::new(0);
    let failures = AtomicU64::new(0);
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let worker = std::thread::Builder::new().stack_size(16 << 20);
            let _ = worker.spawn_scoped(scope, || {
                let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
                loop {
                    while paused() {
                        std::thread::sleep(std::time::Duration::from_secs(30));
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= games || written.load(Ordering::Relaxed) >= max_bytes {
                        break;
                    }
                    let game_seed = seed.wrapping_add(index);
                    let mut rng = StdRng::seed_from_u64(game_seed ^ 0x564e5f5141);
                    let ia = rng.gen_range(0..decks_a.len());
                    let ib = rng.gen_range(0..decks_b.len());
                    let pa = rng.gen_range(0..codes.len());
                    let pb = rng.gen_range(0..codes.len());
                    let mut root_at = HashSet::new();
                    for _ in 0..roots {
                        root_at.insert(rng.gen_range(0..horizon.max(1)));
                    }
                    buf.clear();
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        let (deck_a, deck_b) = (&decks_a[ia].1, &decks_b[ib].1);
                        let players = create_players(deck_a.clone(), deck_b.clone(), vec![codes[pa].clone(), codes[pb].clone()]);
                        let mut game = Game::new(players, game_seed);
                        let mut decision = 0u32;
                        let mut root_index = 0u32;
                        let mut count = 0u64;
                        loop {
                            let state = game.get_state_clone();
                            if state.winner.is_some() {
                                break;
                            }
                            let (actor, mut actions) = state.generate_possible_actions();
                            if actions.len() > 1 {
                                if root_at.contains(&decision) {
                                    deckgym::observation::canonical_actions(&mut actions);
                                    let deck_ids = if actor == 0 {
                                        [ia as u16, (b_offset + ib) as u16]
                                    } else {
                                        [(b_offset + ib) as u16, ia as u16]
                                    };
                                    count += q_root(
                                        &state,
                                        &actions,
                                        actor,
                                        deck_a,
                                        deck_b,
                                        &rollout_code,
                                        cands,
                                        rollouts,
                                        rollout_turns,
                                        rng.gen(),
                                        (index as u32).wrapping_mul(16).wrapping_add(root_index),
                                        deck_ids,
                                        &mut buf,
                                    );
                                    root_index += 1;
                                }
                                decision += 1;
                            }
                            game.play_tick();
                        }
                        (count, root_index as u64)
                    }));
                    let Ok((count, root_count)) = result else {
                        failures.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    writer.lock().unwrap().write_all(&buf).expect("write");
                    written.fetch_add(buf.len() as u64, Ordering::Relaxed);
                    records.fetch_add(count, Ordering::Relaxed);
                    let done = roots_done.fetch_add(root_count, Ordering::Relaxed) + root_count;
                    if done % 200 < root_count.max(1) {
                        writer.lock().unwrap().flush().expect("flush");
                        eprintln!(
                            "{done} roots, {} records, {:.0} MB, {:.2} roots/s, {} failed",
                            records.load(Ordering::Relaxed),
                            written.load(Ordering::Relaxed) as f64 / 1e6,
                            done as f64 / start.elapsed().as_secs_f64(),
                            failures.load(Ordering::Relaxed),
                        );
                    }
                }
            });
        }
    });
    writer.lock().unwrap().flush().expect("flush");
    println!(
        "done: {} roots, {} records, {} failed, {:.0}s",
        roots_done.load(Ordering::Relaxed),
        records.load(Ordering::Relaxed),
        failures.load(Ordering::Relaxed),
        start.elapsed().as_secs_f64()
    );
}

#[derive(Default, Clone, Copy)]
struct Habits {
    games: u64,
    wins: u64,
    turns: u64,
    turns_attack_open: u64,
    turns_attacked: u64,
    turns_attack_skipped: u64,
    ko_open_turns: u64,
    ko_taken_turns: u64,
    energy_open_turns: u64,
    energy_used_turns: u64,
    energy_to_active: u64,
    energy_to_bench: u64,
    energy_on_doomed_active: u64,
    placed_bench: u64,
    evolved: u64,
    retreats: u64,
    trainers: u64,
    tools: u64,
    abilities: u64,
    bench_at_turn_end: u64,
    ready_bench_at_turn_end: u64,
    game_turns: u64,
}

impl Habits {
    fn add(&mut self, o: &Habits) {
        self.games += o.games;
        self.wins += o.wins;
        self.turns += o.turns;
        self.turns_attack_open += o.turns_attack_open;
        self.turns_attacked += o.turns_attacked;
        self.turns_attack_skipped += o.turns_attack_skipped;
        self.ko_open_turns += o.ko_open_turns;
        self.ko_taken_turns += o.ko_taken_turns;
        self.energy_open_turns += o.energy_open_turns;
        self.energy_used_turns += o.energy_used_turns;
        self.energy_to_active += o.energy_to_active;
        self.energy_to_bench += o.energy_to_bench;
        self.energy_on_doomed_active += o.energy_on_doomed_active;
        self.placed_bench += o.placed_bench;
        self.evolved += o.evolved;
        self.retreats += o.retreats;
        self.trainers += o.trainers;
        self.tools += o.tools;
        self.abilities += o.abilities;
        self.bench_at_turn_end += o.bench_at_turn_end;
        self.ready_bench_at_turn_end += o.ready_bench_at_turn_end;
        self.game_turns += o.game_turns;
    }
}

/// The feature index of a name, from the names list.
fn feature_index(names: &[&'static str], name: &str) -> usize {
    names.iter().position(|n| *n == name).unwrap_or_else(|| panic!("no feature {name}"))
}

fn play_stats(seed: u64, deck_a: &Deck, deck_b: &Deck, codes: &[PlayerCode; 2], pilot: usize, names: &[&'static str]) -> Option<Habits> {
    use deckgym::actions::SimpleAction;
    let (ko_ready, ko_next_op, b_count, b_ready, a_miss) = (
        feature_index(names, "me_a_ko_ready"),
        feature_index(names, "op_a_ko_next"),
        feature_index(names, "me_b_count"),
        feature_index(names, "me_b_ready"),
        feature_index(names, "me_a_miss_min"),
    );
    let _ = a_miss;
    let mut h = Habits { games: 1, ..Habits::default() };
    let players = create_players(deck_a.clone(), deck_b.clone(), vec![codes[0].clone(), codes[1].clone()]);
    let mut game = Game::new(players, seed);
    let mut rng = StdRng::seed_from_u64(seed ^ 0x564e5f5354415453);
    // Facts about the pilot's turn in progress.
    let mut turn_now: Option<u8> = None;
    let turn_now_shown = std::cell::Cell::new(0u8);
    let score_shown = std::cell::Cell::new([0u8; 2]);
    let (mut attack_open, mut attacked, mut ko_open, mut energy_open, mut energy_used) = (false, false, false, false, false);
    let mut close_turn = |h: &mut Habits, attack_open: bool, attacked: bool, ko_open: bool, energy_open: bool, energy_used: bool, x: &[f32; VN_NUM_FEATURES]| {
        h.turns += 1;
        h.turns_attack_open += attack_open as u64;
        h.turns_attacked += attacked as u64;
        h.turns_attack_skipped += (attack_open && !attacked) as u64;
        h.ko_open_turns += ko_open as u64;
        h.ko_taken_turns += (ko_open && attacked) as u64;
        if ko_open && !attacked && std::env::var_os("VN_SHOW_SKIPS").is_some() {
            println!("ko skipped: seed {seed} turn {:?} score {:?}", turn_now_shown.get(), score_shown.get());
        }
        h.energy_open_turns += energy_open as u64;
        h.energy_used_turns += energy_used as u64;
        h.bench_at_turn_end += (x[b_count] * 3.0).round() as u64;
        h.ready_bench_at_turn_end += (x[b_ready] * 3.0).round() as u64;
    };
    let mut last_x = [0f32; VN_NUM_FEATURES];
    loop {
        let state = game.get_state_clone();
        if state.winner.is_some() {
            break;
        }
        turn_now_shown.set(state.turn_count);
        score_shown.set(state.points);
        let (actor, actions) = state.generate_possible_actions();
        let is_pilot_turn = state.current_player == pilot && state.turn_count > 0;
        if turn_now.is_some() && (!is_pilot_turn || turn_now != Some(state.turn_count)) {
            close_turn(&mut h, attack_open, attacked, ko_open, energy_open, energy_used, &last_x);
            turn_now = None;
        }
        let mut x = [0f32; VN_NUM_FEATURES];
        if is_pilot_turn && actor == pilot {
            if turn_now.is_none() {
                turn_now = Some(state.turn_count);
                attack_open = false;
                attacked = false;
                ko_open = false;
                energy_open = false;
                energy_used = false;
            }
            let search = game.observation(pilot).search_state(&mut rng);
            vn_features(&search, pilot, &mut x);
            last_x = x;
            if actions.iter().any(|a| matches!(a.action, SimpleAction::Attack(_))) {
                attack_open = true;
                if x[ko_ready] > 0.5 {
                    ko_open = true;
                }
            }
            if actions.iter().any(|a| matches!(a.action, SimpleAction::Attach { is_turn_energy: true, .. })) {
                energy_open = true;
            }
        }
        let was_doomed = is_pilot_turn && x[ko_next_op] > 0.5;
        let action = game.play_tick();
        if actor == pilot && state.turn_count > 0 {
            match &action.action {
                SimpleAction::Attack(_) => attacked = true,
                SimpleAction::Attach { attachments, is_turn_energy: true } => {
                    energy_used = true;
                    if attachments.iter().any(|(_, _, slot)| *slot == 0) {
                        h.energy_to_active += 1;
                        h.energy_on_doomed_active += was_doomed as u64;
                    } else {
                        h.energy_to_bench += 1;
                    }
                }
                SimpleAction::Place(_, slot) if *slot != 0 => h.placed_bench += 1,
                SimpleAction::Evolve { .. } => h.evolved += 1,
                SimpleAction::Retreat(_) => h.retreats += 1,
                SimpleAction::Play { .. } => h.trainers += 1,
                SimpleAction::AttachTool { .. } => h.tools += 1,
                SimpleAction::UseAbility { .. } => h.abilities += 1,
                _ => {}
            }
        }
    }
    if turn_now.is_some() {
        close_turn(&mut h, attack_open, attacked, ko_open, energy_open, energy_used, &last_x);
    }
    let state = game.get_state_clone();
    h.game_turns = state.turn_count as u64;
    if state.winner == Some(GameOutcome::Win(pilot)) {
        h.wins = 1;
    }
    Some(h)
}

fn cmd_stats(a: String, b: String, code: String, opp: String, games: u64, threads: usize, seed: u64) {
    let decks_a = read_deck_list(&a);
    let decks_b = read_deck_list(&b);
    let codes = [parse_player_code(&code).unwrap(), parse_player_code(&opp).unwrap()];
    let names_state = {
        let players = create_players(decks_a[0].1.clone(), decks_b[0].1.clone(), vec![PlayerCode::R, PlayerCode::R]);
        Game::new(players, 1).get_state_clone()
    };
    let names = vn_feature_names(&names_state, 0);
    let total = Mutex::new(Habits::default());
    let next = AtomicU64::new(0);
    std::panic::set_hook(Box::new(|info| {
        eprintln!("vn_gen: game panicked: {info}");
    }));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let worker = std::thread::Builder::new().stack_size(16 << 20);
            let _ = worker.spawn_scoped(scope, || loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= games {
                    break;
                }
                let game_seed = seed.wrapping_add(index);
                let ia = (index as usize) % decks_a.len();
                let ib = (index as usize / decks_a.len()) % decks_b.len();
                let played = catch_unwind(AssertUnwindSafe(|| play_stats(game_seed, &decks_a[ia].1, &decks_b[ib].1, &codes, 0, &names)));
                if let Ok(Some(h)) = played {
                    total.lock().unwrap().add(&h);
                }
            });
        }
    });
    let h = *total.lock().unwrap();
    let per_turn = |v: u64| v as f64 / h.turns.max(1) as f64;
    let share = |v: u64, of: u64| v as f64 / of.max(1) as f64;
    println!("{code} v {opp}: {} games, won {:.1}%, game length {:.1} turns, its turns {}", h.games, 100.0 * share(h.wins, h.games), share(h.game_turns, h.games), h.turns);
    println!("  attack open on {:.1}% of its turns; attacked on {:.1}%; skipped an open attack on {:.1}% of the open ones", 100.0 * per_turn(h.turns_attack_open), 100.0 * per_turn(h.turns_attacked), 100.0 * share(h.turns_attack_skipped, h.turns_attack_open));
    println!("  knockout on the Active open on {:.1}% of its turns; attacked on {:.1}% of those", 100.0 * per_turn(h.ko_open_turns), 100.0 * share(h.ko_taken_turns, h.ko_open_turns));
    println!("  Energy attach open on {:.1}% of its turns; used on {:.1}% of those", 100.0 * per_turn(h.energy_open_turns), 100.0 * share(h.energy_used_turns, h.energy_open_turns));
    println!("  Energy went to the Active {:.1}%, the Bench {:.1}%; to an Active the opponent can knock out next turn: {:.1}%", 100.0 * share(h.energy_to_active, h.energy_to_active + h.energy_to_bench), 100.0 * share(h.energy_to_bench, h.energy_to_active + h.energy_to_bench), 100.0 * share(h.energy_on_doomed_active, h.energy_to_active + h.energy_to_bench));
    println!("  per turn: bench placed {:.2}, evolved {:.2}, retreated {:.3}, trainers {:.2}, tools {:.2}, abilities {:.2}; at turn end bench size {:.2}, bench attackers ready {:.2}", per_turn(h.placed_bench), per_turn(h.evolved), per_turn(h.retreats), per_turn(h.trainers), per_turn(h.tools), per_turn(h.abilities), per_turn(h.bench_at_turn_end), per_turn(h.ready_bench_at_turn_end));
}

fn main() {
    match Cli::parse().command {
        Cmd::Gen { a, b, games, seed, threads, out, policies, p_decision, explore_games, explore_moves, explore_horizon, max_bytes, noise_seats, noise_km, noise_vn } => {
            cmd_gen(a, b, games, seed, threads, out, policies, p_decision, explore_games, explore_moves, explore_horizon, max_bytes, noise_seats, noise_km, noise_vn)
        }
        Cmd::Check { a, games, seed, code } => cmd_check(a, games, seed, code),
        Cmd::Logits { data, model, n } => cmd_logits(data, model, n),
        Cmd::Stats { a, b, code, opp, games, threads, seed } => cmd_stats(a, b, code, opp, games, threads, seed),
        Cmd::Qgen { a, b, games, seed, threads, out, policies, rollout, roots, horizon, cands, rollouts, rollout_turns, max_bytes } => {
            cmd_qgen(a, b, games, seed, threads, out, policies, rollout, roots, horizon, cands, rollouts, rollout_turns, max_bytes)
        }
        Cmd::Bench { a, model, games } => cmd_bench(a, model, games),
    }
}
