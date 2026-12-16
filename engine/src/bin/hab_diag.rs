//! habfix: why does the whole-turn planner skip free evolutions and hold back Basics?
//!
//! Plays the planner against km3. At every decision of the planner's that ends its turn (EndTurn or an attack) with an
//! evolution or a Bench placement still legal, writes one row per such move: the planner's own values for each first action,
//! the net's value of the end-of-turn board with and without the move, which features make the difference, and paired
//! play-outs of both boards (the same deck orders and seeds) to say what the move was really worth.
//!
//!   hab_diag --a train.txt --b panel2.txt --games 400 --seed 97100000 --code wt_evn_r1_h1 --rollouts 32 --out rows.jsonl
//!
//! A diagnostic: the play-outs read the real game state, reshuffled. Nothing here plays in the arena.

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use clap::Parser;
use deckgym::actions::{Action, SimpleAction};
use deckgym::observation::{canonical_actions, PlayerObservation};
use deckgym::players::turn_planner::{apply_for_diagnostic as apply_action, TurnPlanParams, TurnPlanner};
use deckgym::players::vn_features::{vn_feature_names, vn_features_without_km, VN_NUM_FEATURES};
use deckgym::players::vn_model::model_for_slot;
use deckgym::players::{create_players, parse_player_code, public_clock_effect_km_value_function, Player, PlayerCode};
use deckgym::state::GameOutcome;
use deckgym::{Deck, Game, State};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

#[derive(Parser)]
struct Cli {
    #[arg(long)]
    a: String,
    #[arg(long)]
    b: String,
    #[arg(long)]
    games: u64,
    #[arg(long)]
    seed: u64,
    #[arg(long, default_value = "wt_evn_r1_h1")]
    code: String,
    #[arg(long, default_value = "km3")]
    opp: String,
    /// Code both seats play the paired play-outs with.
    #[arg(long, default_value = "km3")]
    rollout: String,
    #[arg(long, default_value_t = 32)]
    rollouts: usize,
    #[arg(long, default_value_t = 4)]
    threads: usize,
    #[arg(long)]
    out: String,
}

struct Shared(Rc<RefCell<TurnPlanner>>);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shared")
    }
}

impl Player for Shared {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        self.0.borrow_mut().decision_fn(rng, observation, actions)
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, actions: &[Action]) -> Action {
        self.0.borrow_mut().decide_omniscient(rng, state, actions)
    }

    fn get_deck(&self) -> Deck {
        self.0.borrow().get_deck()
    }
}

fn read_deck_list(path: &str) -> Vec<(String, Deck)> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| (line.to_string(), Deck::from_file(line).unwrap_or_else(|e| panic!("{line}: {e}"))))
        .collect()
}

fn paused() -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(&format!("{home}/sprint/PAUSE")).exists()
}

fn short(action: &Action) -> String {
    match &action.action {
        SimpleAction::Play { trainer_card } => format!("Play {}", trainer_card.name),
        SimpleAction::Attack(attack) => format!("Attack {}", attack.title),
        SimpleAction::Place(card, slot) => format!("Place {} {slot}", card.get_name()),
        SimpleAction::Evolve { evolution, in_play_idx, .. } => format!("Evolve {} {in_play_idx}", evolution.get_name()),
        SimpleAction::EndTurn => "EndTurn".to_string(),
        other => format!("{other}").chars().take(60).collect(),
    }
}

/// Applies the moves in order, as far as they stay legal, then ends the turn. Stack choices take the first option.
fn finish_turn(mut s: State, me: usize, t0: u8, line: &[Action], rng: &mut StdRng) -> State {
    let over = |s: &State| s.winner.is_some() || s.turn_count != t0;
    let settle = |s: &mut State, rng: &mut StdRng| {
        while !(s.winner.is_some() || s.turn_count != t0) && !s.move_generation_stack.is_empty() {
            let (_, acts) = s.generate_possible_actions();
            let Some(pick) = acts.first().cloned() else { break };
            apply_action(rng, s, &pick);
        }
    };
    for action in line {
        settle(&mut s, rng);
        if over(&s) {
            return s;
        }
        let (actor, acts) = s.generate_possible_actions();
        if actor != me {
            break;
        }
        if acts.contains(action) {
            apply_action(rng, &mut s, action);
        } else if matches!(action.action, SimpleAction::Attack(_)) {
            // The evolution changed the attacks: the first one it offers.
            if let Some(pick) = acts.iter().find(|a| matches!(a.action, SimpleAction::Attack(_))).cloned() {
                apply_action(rng, &mut s, &pick);
            }
        }
    }
    for _ in 0..64 {
        settle(&mut s, rng);
        if over(&s) {
            break;
        }
        let (_, acts) = s.generate_possible_actions();
        let Some(pick) = acts.iter().find(|a| matches!(a.action, SimpleAction::EndTurn)).or(acts.first()).cloned() else { break };
        apply_action(rng, &mut s, &pick);
    }
    s
}

fn value_of(state: &State, me: usize) -> (f64, [f32; VN_NUM_FEATURES]) {
    let mut x = [0f32; VN_NUM_FEATURES];
    vn_features_without_km(state, me, &mut x);
    let logit = model_for_slot(0).logit(&x) as f64;
    (logit, x)
}

fn p_of(state: &State, me: usize) -> f64 {
    if let Some(outcome) = state.winner {
        return match outcome {
            GameOutcome::Win(w) if w == me => 1.0,
            GameOutcome::Win(_) => 0.0,
            GameOutcome::Tie => 0.5,
        };
    }
    let (logit, _) = value_of(state, me);
    1.0 / (1.0 + (-logit).exp())
}

/// Half the sum of each feature's effect moved alone, from either end: which features make the difference between two boards.
fn attribution(a: &[f32; VN_NUM_FEATURES], b: &[f32; VN_NUM_FEATURES], names: &[&'static str]) -> Vec<(String, f64, f32, f32)> {
    let model = model_for_slot(0);
    let (la, lb) = (model.logit(a), model.logit(b));
    let mut out = Vec::new();
    for i in 0..VN_NUM_FEATURES {
        if a[i] == b[i] || names[i].starts_with("k_") {
            continue;
        }
        let mut x = *a;
        x[i] = b[i];
        let forward = model.logit(&x) - la;
        let mut y = *b;
        y[i] = a[i];
        let backward = lb - model.logit(&y);
        out.push((names[i].to_string(), 0.5 * (forward + backward) as f64, a[i], b[i]));
    }
    out.sort_by(|p, q| q.1.abs().partial_cmp(&p.1.abs()).unwrap());
    out
}

#[allow(clippy::too_many_arguments)]
fn rollouts(state: &State, me: usize, t0: u8, line: &[Action], deck_a: &Deck, deck_b: &Deck, code: &PlayerCode, n: usize, seed: u64) -> Vec<f32> {
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let world_seed = seed ^ (0x5157 + k as u64).wrapping_mul(0x9e3779b97f4a7c15);
        let mut world_rng = StdRng::seed_from_u64(world_seed);
        let mut world = state.clone();
        world.decks[0].cards.shuffle(&mut world_rng);
        world.decks[1].cards.shuffle(&mut world_rng);
        let leaf = finish_turn(world, me, t0, line, &mut world_rng);
        let players = create_players(deck_a.clone(), deck_b.clone(), vec![code.clone(), code.clone()]);
        let mut game = Game::from_state(leaf, players, world_seed ^ 0x77);
        let outcome = game.play();
        out.push(match outcome {
            Some(GameOutcome::Win(w)) if w == me => 1.0,
            Some(GameOutcome::Win(_)) => 0.0,
            _ => 0.5,
        });
    }
    out
}

/// The evolutions and Bench placements on offer, one per distinct move: a Basic counts once, at the lowest free slot.
fn development_moves(state: &State, actions: &[Action]) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::new();
    for action in actions {
        match &action.action {
            SimpleAction::Evolve { .. } => {}
            SimpleAction::Place(_, slot) if *slot != 0 => {
                let lowest = (1..4).find(|&i| state.in_play_pokemon[action.actor][i].is_none());
                if Some(*slot) != lowest {
                    continue;
                }
            }
            _ => continue,
        }
        if !out.contains(action) {
            out.push(action.clone());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn play_one(
    seed: u64,
    deck_a: &Deck,
    deck_b: &Deck,
    params: &TurnPlanParams,
    opp: &PlayerCode,
    rollout_code: &PlayerCode,
    n_rollouts: usize,
    names: &[&'static str],
    meta: serde_json::Value,
    rows: &mut Vec<String>,
) -> (u64, u64, u64) {
    let mut params = params.clone();
    params.explain = true;
    let planner = Rc::new(RefCell::new(TurnPlanner::new(deck_a.clone(), params)));
    let mut players = create_players(deck_a.clone(), deck_b.clone(), vec![opp.clone(), opp.clone()]);
    players[0] = Box::new(Shared(planner.clone()));
    let mut game = Game::new(players, seed);
    let me = 0usize;
    let (mut turns, mut chances, mut holds) = (0u64, 0u64, 0u64);
    loop {
        let state = game.get_state_clone();
        if state.winner.is_some() {
            break;
        }
        let (actor, mut actions) = state.generate_possible_actions();
        canonical_actions(&mut actions);
        let free = actor == me && state.current_player == me && state.turn_count > 0 && state.move_generation_stack.is_empty() && actions.len() > 1;
        let action = game.play_tick();
        if !free {
            continue;
        }
        if !matches!(action.action, SimpleAction::EndTurn | SimpleAction::Attack(_)) {
            continue;
        }
        turns += 1;
        let moves = development_moves(&state, &actions);
        if moves.is_empty() {
            continue;
        }
        chances += 1;
        holds += moves.len() as u64;
        let table = planner.borrow().last_table.clone();
        let no_regret = planner.borrow().last_no_regret;
        let t0 = state.turn_count;
        for (m, dev) in moves.iter().enumerate() {
            let event_seed = seed.wrapping_mul(1000).wrapping_add(t0 as u64 * 10 + m as u64) ^ 0x4841_4246_4958;
            let hold_line = vec![action.clone()];
            let do_line = vec![dev.clone(), action.clone()];
            // The net and km's evaluator on both boards, the same seeds: an attack's coins fall alike.
            let (mut p_hold, mut p_do, mut km_hold, mut km_do) = (0.0, 0.0, 0.0, 0.0);
            let k = 8;
            let mut attrib = Vec::new();
            let (mut logit_hold, mut logit_do) = (0.0, 0.0);
            for j in 0..k {
                let mut r1 = StdRng::seed_from_u64(event_seed ^ (j as u64 + 1));
                let mut r2 = StdRng::seed_from_u64(event_seed ^ (j as u64 + 1));
                let h = finish_turn(state.clone(), me, t0, &hold_line, &mut r1);
                let d = finish_turn(state.clone(), me, t0, &do_line, &mut r2);
                p_hold += p_of(&h, me) / k as f64;
                p_do += p_of(&d, me) / k as f64;
                km_hold += public_clock_effect_km_value_function(&h, me) / k as f64;
                km_do += public_clock_effect_km_value_function(&d, me) / k as f64;
                if j == 0 && h.winner.is_none() && d.winner.is_none() {
                    let (lh, xh) = value_of(&h, me);
                    let (ld, xd) = value_of(&d, me);
                    logit_hold = lh;
                    logit_do = ld;
                    attrib = attribution(&xh, &xd, names);
                }
            }
            let (kind, target_active) = match &dev.action {
                SimpleAction::Evolve { in_play_idx, .. } => ("evolve", *in_play_idx == 0),
                _ => ("place", false),
            };
            let (q_hold, q_do) = if n_rollouts > 0 {
                (
                    rollouts(&state, me, t0, &hold_line, deck_a, deck_b, rollout_code, n_rollouts, event_seed),
                    rollouts(&state, me, t0, &do_line, deck_a, deck_b, rollout_code, n_rollouts, event_seed),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let mean = |v: &[f32]| if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 };
            let row = serde_json::json!({
                "meta": meta,
                "seed": seed,
                "turn": t0,
                "points": state.points,
                "chosen": short(&action),
                "move": short(dev),
                "kind": kind,
                "on_active": target_active,
                "bench_count": state.enumerate_bench_pokemon(me).count(),
                "op_count": state.enumerate_in_play_pokemon(1 - me).count(),
                "no_regret": no_regret,
                "table": table.iter().map(|r| serde_json::json!({"move": r.label, "s": (r.q_static * 10000.0).round() / 10000.0, "f": (r.q_final * 10000.0).round() / 10000.0})).collect::<Vec<_>>(),
                "p_hold": (p_hold * 10000.0).round() / 10000.0,
                "p_do": (p_do * 10000.0).round() / 10000.0,
                "logit_hold": logit_hold,
                "logit_do": logit_do,
                "km_hold": km_hold.round(),
                "km_do": km_do.round(),
                "attrib": attrib.iter().take(40).map(|(n, d, a, b)| serde_json::json!([n, (*d * 10000.0).round() / 10000.0, a, b])).collect::<Vec<_>>(),
                "q_hold": mean(&q_hold),
                "q_do": mean(&q_do),
                "q_n": q_hold.len(),
                "q_pair_var": if q_hold.len() > 1 {
                    let d: Vec<f32> = q_do.iter().zip(&q_hold).map(|(a, b)| a - b).collect();
                    let m = mean(&d);
                    d.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / (d.len() as f32 - 1.0)
                } else { 0.0 },
            });
            rows.push(row.to_string());
        }
    }
    (turns, chances, holds)
}

fn main() {
    let cli = Cli::parse();
    let decks_a = read_deck_list(&cli.a);
    let decks_b = read_deck_list(&cli.b);
    let PlayerCode::WT { params } = parse_player_code(&cli.code).unwrap_or_else(|e| panic!("{e}")) else {
        panic!("{} isn't a wt code", cli.code)
    };
    let opp = parse_player_code(&cli.opp).unwrap();
    let rollout_code = parse_player_code(&cli.rollout).unwrap();
    let names_state = {
        let players = create_players(decks_a[0].1.clone(), decks_b[0].1.clone(), vec![PlayerCode::R, PlayerCode::R]);
        Game::new(players, 1).get_state_clone()
    };
    let names = vn_feature_names(&names_state, 0);
    std::panic::set_hook(Box::new(|info| {
        eprintln!("hab_diag: panic: {info}");
    }));
    let writer = Mutex::new(BufWriter::new(File::create(&cli.out).unwrap()));
    let next = AtomicU64::new(0);
    let (turns, chances, holds, failed) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..cli.threads {
            let worker = std::thread::Builder::new().stack_size(16 << 20);
            let _ = worker.spawn_scoped(scope, || loop {
                while paused() {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= cli.games {
                    break;
                }
                let ia = (index as usize) % decks_a.len();
                let ib = (index as usize / decks_a.len()) % decks_b.len();
                let meta = serde_json::json!({"deck": decks_a[ia].0, "opp": decks_b[ib].0});
                let mut rows = Vec::new();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    play_one(cli.seed.wrapping_add(index), &decks_a[ia].1, &decks_b[ib].1, &params, &opp, &rollout_code, cli.rollouts, &names, meta, &mut rows)
                }));
                match result {
                    Ok((t, c, h)) => {
                        turns.fetch_add(t, Ordering::Relaxed);
                        chances.fetch_add(c, Ordering::Relaxed);
                        holds.fetch_add(h, Ordering::Relaxed);
                    }
                    Err(_) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let mut w = writer.lock().unwrap();
                for row in rows {
                    writeln!(w, "{row}").unwrap();
                }
                w.flush().unwrap();
            });
        }
    });
    println!(
        "{} games, {} turn-ending decisions, {} with a development move open, {} moves, {} failed",
        cli.games,
        turns.load(Ordering::Relaxed),
        chances.load(Ordering::Relaxed),
        holds.load(Ordering::Relaxed),
        failed.load(Ordering::Relaxed)
    );
}
