//! kz_tool: the tools around the `kz<N>` evaluator (players/kz_eval.rs). See ~/sprint/arena/KZ_INTERFACE.md.
use clap::{Parser, Subcommand};
use deckgym::observation::{canonical_actions, PlayerObservation, RevealedKnowledge};
use deckgym::players::value_functions::kz_eval::{
    feature_vector, kz_player, load_config, observed_feature_array, selftest, KzConfig, KzEval, TERM_NAMES,
};
use deckgym::players::{create_players, parse_player_code, Player, PlayerCode};
use deckgym::state::GameOutcome;
use deckgym::{Deck, Game, State};
use rand::{rngs::StdRng, SeedableRng};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::{Arc, Mutex};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print km's config with every key: the file format.
    Defaults,
    /// Parse a config and print it with every key filled in. Exit 1 on an unknown key.
    Check { config: String },
    /// The feature vector of a State JSON for one side, after masking it to what that side can see.
    Terms {
        state: String,
        side: usize,
        #[arg(long)]
        config: Option<String>,
    },
    /// Identity, dot-product and boundary checks on km3 v km3 games, over DECK_A DECK_B pairs.
    Selftest {
        #[arg(long, default_value_t = 5)]
        games: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// The config for the dot-product and boundary checks (default: km's).
        #[arg(long)]
        probe: Option<String>,
        decks: Vec<String>,
    },
    /// Play games and write each decision's feature vectors, from both sides' observations, as JSON lines.
    Features {
        #[arg(long)]
        deck_a: String,
        #[arg(long)]
        deck_b: String,
        /// The two seats' player codes, comma separated.
        #[arg(long, default_value = "km3,km3")]
        players: String,
        /// The config whose switches shape the terms (default: km's).
        #[arg(long)]
        terms_config: Option<String>,
        #[arg(long)]
        num: u64,
        #[arg(long)]
        seed: u64,
        #[arg(short = 'j', long, default_value_t = 4)]
        threads: usize,
        #[arg(long)]
        out: String,
    },
    /// Which switches really change the score and the chosen move: at each decision of base-v-base games, flips one thing
    /// at a time and re-searches. Flips: every switch, every clock mode, and the weights in --patches or the default list.
    Census {
        /// The base config (default: km's).
        #[arg(long)]
        base: Option<String>,
        /// A JSON list of {"name": ..., "patch": {...}} to measure instead of the default flips.
        #[arg(long)]
        patches: Option<String>,
        #[arg(long, default_value_t = 3)]
        depth: usize,
        #[arg(long, default_value_t = 10)]
        games: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(short = 'j', long, default_value_t = 4)]
        threads: usize,
        /// DECK_A DECK_B pairs.
        decks: Vec<String>,
    },
}

fn main() {
    if let Err(error) = run(Cli::parse().command) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Defaults => {
            println!("{}", serde_json::to_string_pretty(&KzConfig::default()).map_err(|e| e.to_string())?);
        }
        Command::Check { config } => {
            let eval = load_config(Some(config.as_str()))?;
            println!("{}", serde_json::to_string_pretty(&eval.config).map_err(|e| e.to_string())?);
        }
        Command::Terms { state, side, config } => {
            let text = std::fs::read_to_string(&state).map_err(|e| format!("{state}: {e}"))?;
            let state: State = serde_json::from_str(&text).map_err(|e| format!("{state}: {e}"))?;
            let eval = load_config(config.as_deref())?;
            let observation = PlayerObservation::from_state(&state, side, &RevealedKnowledge::default());
            let mut rng = StdRng::seed_from_u64(0);
            let searched = observation.search_state(&mut rng);
            let terms = feature_vector(&searched, side, &eval);
            println!("{}", json!({"score": eval.value(&searched, side), "terms": terms}));
        }
        Command::Selftest { games, seed, probe, decks } => {
            let probe = load_config(probe.as_deref())?;
            let mut failed = false;
            for pair in decks.chunks(2) {
                let [a, b] = pair else { return Err("selftest takes DECK_A DECK_B pairs".into()) };
                let (deck_a, deck_b) = (load_deck(a)?, load_deck(b)?);
                let report = selftest(&deck_a, &deck_b, games, seed, &probe);
                println!("{a} v {b}: {} games, {} states, {} failures", report.games, report.states, report.failures.len());
                for failure in &report.failures {
                    println!("  {failure}");
                }
                failed |= !report.failures.is_empty();
            }
            if failed {
                return Err("selftest FAILED".into());
            }
            println!("selftest passed");
        }
        Command::Features { deck_a, deck_b, players, terms_config, num, seed, threads, out } => {
            let (a, b) = (load_deck(&deck_a)?, load_deck(&deck_b)?);
            let codes: Vec<PlayerCode> =
                players.split(',').map(parse_player_code).collect::<Result<_, _>>()?;
            if codes.len() != 2 {
                return Err("--players takes two codes".into());
            }
            let eval = load_config(terms_config.as_deref())?;
            let file = std::fs::File::create(&out).map_err(|e| format!("{out}: {e}"))?;
            let writer = Mutex::new(std::io::BufWriter::new(file));
            let header = json!({
                "kind": "header", "names": TERM_NAMES.to_vec(), "weights": eval.effective_weights().to_vec(),
                "deck_a": deck_a, "deck_b": deck_b, "players": players, "terms_config": eval.source,
            });
            writeln!(writer.lock().unwrap(), "{header}").map_err(|e| e.to_string())?;
            pool(threads)?.install(|| {
                (0..num).into_par_iter().for_each(|index| {
                    let lines = feature_game(&a, &b, &codes, &eval, seed + index);
                    let mut writer = writer.lock().unwrap();
                    for line in lines {
                        writeln!(writer, "{line}").expect("write features");
                    }
                });
            });
            writer.lock().unwrap().flush().map_err(|e| e.to_string())?;
        }
        Command::Census { base, patches, depth, games, seed, threads, decks } => {
            let base = load_config(base.as_deref())?;
            let probes = census_probes(&base, patches.as_deref())?;
            let pairs: Vec<(Deck, Deck)> = decks
                .chunks(2)
                .map(|pair| match pair {
                    [a, b] => Ok((load_deck(a)?, load_deck(b)?)),
                    _ => Err("census takes DECK_A DECK_B pairs".to_string()),
                })
                .collect::<Result<_, _>>()?;
            let jobs: Vec<(usize, u64)> =
                (0..pairs.len()).flat_map(|p| (0..games).map(move |g| (p, g))).collect();
            let tally: Mutex<Tally> = Mutex::new(Tally::new(probes.len()));
            pool(threads)?.install(|| {
                jobs.par_iter().for_each(|(p, g)| {
                    let game_tally = census_game(&pairs[*p], &base, &probes, depth, seed + g);
                    tally.lock().unwrap().add(&game_tally);
                });
            });
            let tally = tally.into_inner().unwrap();
            println!("decisions: {} over {} games (base: {})", tally.decisions, jobs.len(), base.source);
            println!("flip | root score changed % | chosen move changed % | mean |score change|");
            for (index, (name, _)) in probes.iter().enumerate() {
                println!(
                    "{name} | {:.1} | {:.1} | {:.1}",
                    100.0 * tally.score_changed[index] as f64 / tally.decisions.max(1) as f64,
                    100.0 * tally.move_changed[index] as f64 / tally.decisions.max(1) as f64,
                    tally.score_delta[index] / tally.decisions.max(1) as f64,
                );
            }
        }
    }
    Ok(())
}

fn load_deck(path: &str) -> Result<Deck, String> {
    Deck::from_file(path).map_err(|e| format!("{path}: {e}"))
}

fn pool(threads: usize) -> Result<rayon::ThreadPool, String> {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| e.to_string())
}

fn rounded(values: &[f64]) -> Vec<f64> {
    values.iter().map(|v| (v * 10_000.0).round() / 10_000.0).collect()
}

/// One game's rows: a row per decision with more than one choice, then the result.
fn feature_game(a: &Deck, b: &Deck, codes: &[PlayerCode], eval: &KzEval, seed: u64) -> Vec<String> {
    let mut game = Game::new(create_players(a.clone(), b.clone(), codes.to_vec()), seed);
    let mut lines = Vec::new();
    let mut ticks = 0u64;
    while !game.is_game_over() && ticks < 5000 {
        let state = game.get_state_clone();
        let (actor, actions) = state.generate_possible_actions();
        if actions.len() > 1 {
            let v0 = observed_feature_array(&game.observation(0), eval, seed ^ ticks);
            let v1 = observed_feature_array(&game.observation(1), eval, seed ^ ticks);
            lines.push(
                json!({
                    "kind": "decision", "game_seed": seed, "tick": ticks, "turn": state.turn_count, "actor": actor,
                    "points": state.points, "v0": rounded(&v0), "v1": rounded(&v1),
                })
                .to_string(),
            );
        }
        game.play_tick();
        ticks += 1;
    }
    let state = game.get_state_clone();
    let winner: i64 = match state.winner {
        Some(GameOutcome::Win(winner)) => winner as i64,
        _ => -1,
    };
    lines.push(
        json!({"kind": "result", "game_seed": seed, "winner": winner, "points": state.points, "turn": state.turn_count})
            .to_string(),
    );
    lines
}

/// The default flips: every switch of `base` flipped, the other clock modes, and km's zero weights at their one
/// historical value, each by itself.
fn census_probes(base: &KzEval, patches: Option<&str>) -> Result<Vec<(String, Arc<KzEval>)>, String> {
    let mut list: Vec<(String, Value)> = Vec::new();
    if let Some(path) = patches {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let parsed: Vec<Value> = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
        for item in parsed {
            let name = item["name"].as_str().ok_or("a patch needs a name")?.to_string();
            list.push((name, item["patch"].clone()));
        }
    } else {
        let switches = serde_json::to_value(&base.config.switches).map_err(|e| e.to_string())?;
        for (key, value) in switches.as_object().ok_or("switches is not an object")? {
            if let Some(on) = value.as_bool() {
                list.push((format!("{key}={}", !on), json!({"switches": {key.clone(): !on}})));
            }
        }
        for mode in ["auto", "kt", "projected", "unified"] {
            list.push((format!("clock_mode={mode}"), json!({"switches": {"clock_mode": mode}})));
        }
        for (key, weight) in [
            ("bench_attacker", 250.0),
            ("online_pokemon_count", 50.0),
            ("energy_distance_to_online", -25.0),
        ] {
            list.push((format!("{key}={weight}"), json!({"weights": {key: weight}})));
        }
    }
    let mut probes = Vec::new();
    for (name, patch) in list {
        match base.config.patched(&patch) {
            Ok(config) => probes.push((name.clone(), Arc::new(KzEval::new(config, &name)?))),
            // A clock mode this build doesn't have.
            Err(error) => eprintln!("skipping {name}: {error}"),
        }
    }
    Ok(probes)
}

struct Tally {
    decisions: u64,
    score_changed: Vec<u64>,
    move_changed: Vec<u64>,
    score_delta: Vec<f64>,
}

impl Tally {
    fn new(probes: usize) -> Tally {
        Tally { decisions: 0, score_changed: vec![0; probes], move_changed: vec![0; probes], score_delta: vec![0.0; probes] }
    }

    fn add(&mut self, other: &Tally) {
        self.decisions += other.decisions;
        for index in 0..self.score_changed.len() {
            self.score_changed[index] += other.score_changed[index];
            self.move_changed[index] += other.move_changed[index];
            self.score_delta[index] += other.score_delta[index];
        }
    }
}

/// One base-v-base game. At each decision every probe searches the same observation with the same seed as the base.
fn census_game(pair: &(Deck, Deck), base: &Arc<KzEval>, probes: &[(String, Arc<KzEval>)], depth: usize, seed: u64) -> Tally {
    let seat = |deck: &Deck| -> Box<dyn Player> { Box::new(kz_player(deck.clone(), depth, base.clone())) };
    let mut game = Game::new(vec![seat(&pair.0), seat(&pair.1)], seed);
    let mut base_player = kz_player(Deck::default(), depth, base.clone());
    let mut players: Vec<_> = probes.iter().map(|(_, eval)| kz_player(Deck::default(), depth, eval.clone())).collect();
    let mut tally = Tally::new(probes.len());
    let mut ticks = 0u64;
    while !game.is_game_over() && ticks < 5000 {
        let state = game.get_state_clone();
        let (actor, mut actions) = state.generate_possible_actions();
        canonical_actions(&mut actions);
        if actions.len() > 1 {
            tally.decisions += 1;
            let observation = game.observation(actor);
            let decision_seed = seed.wrapping_mul(1_000_003).wrapping_add(ticks);
            let mut rng = StdRng::seed_from_u64(decision_seed);
            let searched = observation.search_state(&mut rng);
            let base_score = base.value(&searched, actor);
            let base_move = base_player.decision_fn(&mut StdRng::seed_from_u64(decision_seed), &observation, &actions);
            for (index, (_, eval)) in probes.iter().enumerate() {
                let delta = (eval.value(&searched, actor) - base_score).abs();
                if delta > 1e-9 {
                    tally.score_changed[index] += 1;
                    tally.score_delta[index] += delta;
                }
                let probe_move = players[index].decision_fn(&mut StdRng::seed_from_u64(decision_seed), &observation, &actions);
                if probe_move != base_move {
                    tally.move_changed[index] += 1;
                }
            }
        }
        game.play_tick();
        ticks += 1;
    }
    tally
}
