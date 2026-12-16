//! rs2 tests: the exact per-target read of random-target attacks (`vn_random_target_read`) against the engine, for every
//! attack in the card database whose mechanic is `RandomSpreadDamage` or `RandomDamageToOpponentPokemonPerSelfEnergy`.
//!
//! Exact boards: the engine's own outcome enumeration (`enumerate_random_damage_outcomes`) run through its own damage
//! resolution (`handle_damage_only`) on a copy of the state, per outcome; the estimate must match to 1e-6.
//! Sampled boards (an Ability that flips a coin: the engine branches on the coin in its attack forecast): 2,000 seeded
//! applications of the attack in a real game; the estimate must lie within 3 standard errors of the mean (and match
//! exactly where it is 0 or 1).
//! `RSPREAD_TABLE=<path>` writes the printed table to that file.

use std::fmt::Write as _;

use strum::IntoEnumIterator;

use super::value_functions::{
    random_hits_on_target, random_target_shape, vn_estimated_damage, vn_estimated_damage_ex, vn_random_target_read,
    vn_owner_next_turn,
};
use super::vn_features::{vn_features, vn_features_ex, VN_NUM_FEATURES};
use crate::actions::attacks::Mechanic;
use crate::actions::{ability_mechanic_from_effect, enumerate_random_damage_outcomes, handle_damage_only, Action};
use crate::card_ids::CardId;
use crate::database::get_card_by_enum;
use crate::effects::TurnEffect;
use crate::hooks::{DamageModifierContext, DefenderHit};
use crate::models::{Attack, Card, EnergyType, PlayedCard};
use crate::test_support::{attack_action, get_initialized_game_with_board};
use crate::State;

const SEEDS: u64 = 2000;
const SEED_BASE: u64 = 20_000_015_000;

/// One attack of the class.
#[derive(Clone)]
struct Entry {
    id: CardId,
    set_number: String,
    name: String,
    attack_index: usize,
    attack: Attack,
    own_bench: bool,
    per_energy: Option<EnergyType>,
}

fn class() -> Vec<Entry> {
    let mut out = Vec::new();
    for id in CardId::iter() {
        let Card::Pokemon(pokemon) = get_card_by_enum(id) else { continue };
        for (attack_index, attack) in pokemon.attacks.iter().enumerate() {
            match attack.mechanic() {
                Some(Mechanic::RandomSpreadDamage { include_own_bench, .. }) => out.push(Entry {
                    id,
                    set_number: pokemon.id.to_string(),
                    name: pokemon.name.to_string(),
                    attack_index,
                    attack: attack.clone(),
                    own_bench: *include_own_bench,
                    per_energy: None,
                }),
                Some(Mechanic::RandomDamageToOpponentPokemonPerSelfEnergy { energy_type, .. }) => out.push(Entry {
                    id,
                    set_number: pokemon.id.to_string(),
                    name: pokemon.name.to_string(),
                    attack_index,
                    attack: attack.clone(),
                    own_bench: false,
                    per_energy: Some(*energy_type),
                }),
                _ => {}
            }
        }
    }
    out
}

fn bulbasaur(remaining: Option<u32>) -> PlayedCard {
    let card = PlayedCard::from_id(CardId::A1001Bulbasaur);
    match remaining {
        Some(hp) => card.with_remaining_hp(hp),
        None => card,
    }
}

/// The first card (in database order) matching `pick`.
fn find(pick: impl Fn(&crate::models::PokemonCard) -> bool) -> Option<CardId> {
    CardId::iter().find(|id| matches!(get_card_by_enum(*id), Card::Pokemon(p) if pick(&p)))
}

fn with_ability(mechanic: fn(&crate::actions::abilities::AbilityMechanic) -> bool) -> Option<CardId> {
    find(|p| p.ability.as_ref().is_some_and(|a| ability_mechanic_from_effect(&a.effect).is_some_and(mechanic)))
}

struct Board {
    label: String,
    /// The opposing Active, then its Bench.
    theirs: Vec<PlayedCard>,
    own_bench: usize,
    /// Needs the sampled comparison (a coin-flip Ability on the board).
    sampled: bool,
    /// Drayden's extra hit for the attack.
    drayden: bool,
}

fn boards(entry: &Entry) -> Vec<Board> {
    use crate::actions::abilities::AbilityMechanic as A;
    let mut out = Vec::new();
    let mut add = |label: &str, theirs: Vec<PlayedCard>, own_bench: usize, sampled: bool| {
        out.push(Board { label: label.to_string(), theirs, own_bench, sampled, drayden: false });
    };
    // 1 to 4 opposing targets, the Active low (one hit may knock it out), the Bench varied; then the same with own Bench.
    let bench = [Some(20), None, Some(60)];
    for behind in 0..=3usize {
        let mut theirs = vec![bulbasaur(Some(30))];
        theirs.extend(bench.iter().take(behind).map(|hp| bulbasaur(*hp)));
        add(&format!("low Active, {behind} behind"), theirs, 0, false);
    }
    if entry.own_bench {
        for behind in [1usize, 3] {
            let mut theirs = vec![bulbasaur(Some(30))];
            theirs.extend(bench.iter().take(behind).map(|hp| bulbasaur(*hp)));
            add(&format!("low Active, {behind} behind, own Bench 2"), theirs, 2, false);
        }
    }
    // A big Active.
    for behind in [1usize, 3] {
        let mut theirs = vec![PlayedCard::from_id(CardId::A1003Venusaur)];
        theirs.extend([bulbasaur(None), PlayedCard::from_id(CardId::A1003Venusaur), bulbasaur(Some(40))].into_iter().take(behind));
        add(&format!("high Active, {behind} behind"), theirs, 0, false);
    }
    // Weakness: a Basic weak to the attacker's type.
    let attacker_type = match get_card_by_enum(entry.id) {
        Card::Pokemon(p) => p.energy_type,
        _ => unreachable!(),
    };
    if let Some(weak) = find(|p| {
        p.stage == 0 && p.weakness == Some(attacker_type) && p.ability.is_none() && p.hp >= 60 && p.hp <= 120
    }) {
        add("weak Active full, 2 behind", vec![PlayedCard::from_id(weak), bulbasaur(None), bulbasaur(Some(20))], 0, false);
        add("weak Active low, 1 behind", vec![PlayedCard::from_id(weak).with_remaining_hp(50), bulbasaur(None)], 0, false);
    }
    // Damage reduction: an Ability (-20, -10, -30), a Tool, and Tools on the Bench (Poncho prevents Bench damage, Giant Cape adds HP).
    for (label, pick) in [
        ("reduce -", (|m: &A| matches!(m, A::ReduceDamageFromAttacks { .. })) as fn(&A) -> bool),
        ("Safeguard", |m: &A| matches!(m, A::PreventAllDamageFromEx)),
        ("Shell Shield", |m: &A| matches!(m, A::PreventDamageWhileBenched)),
    ] {
        if let Some(id) = with_ability(pick) {
            if label == "Shell Shield" {
                add("Shell Shield on the Bench", vec![bulbasaur(None), PlayedCard::from_id(id), bulbasaur(Some(40))], 0, false);
            } else {
                add(&format!("{label} Active, 2 behind"), vec![PlayedCard::from_id(id), bulbasaur(None), bulbasaur(Some(40))], 0, false);
            }
        }
    }
    let tool = |id: CardId| get_card_by_enum(id);
    add(
        "Tools: Heavy Helmet on the Active, Poncho and Giant Cape behind",
        vec![
            bulbasaur(None).with_tool(tool(CardId::B1219HeavyHelmet)),
            bulbasaur(Some(40)).with_tool(tool(CardId::B2147ProtectivePoncho)),
            bulbasaur(None).with_tool(tool(CardId::A2147GiantCape)),
        ],
        0,
        false,
    );
    add("Eviolite on the Active, low", vec![bulbasaur(Some(50)).with_tool(tool(CardId::C1123Eviolite)), bulbasaur(None)], 0, false);
    // Coin-flip Abilities and Guts: sampled.
    if let Some(id) = with_ability(|m: &A| matches!(m, A::CoinFlipToPreventDamage)) {
        add("coin prevents damage, Active, 2 behind", vec![PlayedCard::from_id(id), bulbasaur(None), bulbasaur(Some(40))], 0, true);
    }
    if let Some(id) = with_ability(|m: &A| matches!(m, A::CoinFlipToReduceDamage { .. })) {
        add("coin reduces damage, Active, 1 behind", vec![PlayedCard::from_id(id), bulbasaur(Some(60))], 0, true);
    }
    if let Some(id) = with_ability(|m: &A| matches!(m, A::CoinFlipToSurviveKnockOut)) {
        add("Guts Active low, 1 behind", vec![PlayedCard::from_id(id).with_remaining_hp(60), bulbasaur(None)], 0, true);
        add("Guts on the Bench, 2 behind", vec![bulbasaur(None), PlayedCard::from_id(id).with_remaining_hp(50), bulbasaur(Some(60))], 0, true);
    }
    // First-damage prevention (Disguise).
    if let Some(id) = with_ability(|m: &A| matches!(m, A::PreventFirstAttack)) {
        add("Disguise Active, 1 behind", vec![PlayedCard::from_id(id), bulbasaur(None)], 0, false);
    }
    if entry.attack.title == "Draco Meteor" {
        out.push(Board {
            label: "Drayden: one more hit, 2 behind".to_string(),
            theirs: vec![bulbasaur(Some(30)), bulbasaur(None), bulbasaur(Some(60))],
            own_bench: 0,
            sampled: false,
            drayden: true,
        });
    }
    out
}

fn mine(entry: &Entry, board_index: usize, own_bench: usize) -> Vec<PlayedCard> {
    let mut attacker = PlayedCard::from_id(entry.id);
    if let Some(energy) = entry.per_energy {
        attacker = attacker.with_energy(vec![energy; 1 + board_index % 4]);
    }
    let mut mine = vec![attacker];
    mine.extend((0..own_bench).map(|_| bulbasaur(Some(50))));
    mine
}

fn start_state(entry: &Entry, board: &Board, board_index: usize, seed: u64) -> (crate::Game<'static>, State) {
    let game = get_initialized_game_with_board(seed, 0, 3, mine(entry, board_index, board.own_bench), board.theirs.clone());
    let mut state = game.get_state_clone();
    if board.drayden {
        state.add_turn_effect(TurnEffect::ExtraRandomSpreadHits { amount: 1, attack_name: "Draco Meteor".to_string() }, 0);
    }
    (game, state)
}

/// (owner, in-play slot) of every Pokemon the attack can hit.
fn eligible(state: &State, entry: &Entry) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = state.enumerate_in_play_pokemon(1).map(|(i, _)| (1, i)).collect();
    if entry.own_bench {
        out.extend(state.enumerate_bench_pokemon(0).map(|(i, _)| (0, i)));
    }
    out
}

struct Cell {
    estimate_removed: f64,
    estimate_ko: f64,
    truth_removed: f64,
    truth_ko: f64,
    /// 0 for exact; the standard errors of the sampled mean otherwise.
    se_removed: f64,
    se_ko: f64,
    hp: u32,
    /// The shortcut the first attempt used, min(times x damage / targets, HP): a control that the comparison can tell it apart.
    shortcut: f64,
}

impl Cell {
    fn passes(&self, sampled: bool) -> bool {
        if !sampled {
            return (self.estimate_removed - self.truth_removed).abs() < 1e-6 && (self.estimate_ko - self.truth_ko).abs() < 1e-9;
        }
        let tolerance = |se: f64| 3.0 * se + 1e-6;
        (self.estimate_removed - self.truth_removed).abs() <= tolerance(self.se_removed)
            && (self.estimate_ko - self.truth_ko).abs() <= tolerance(self.se_ko)
    }
}

fn estimate(state: &State, entry: &Entry, target: (usize, usize)) -> (f64, f64, u32, f64) {
    let attacker = state.get_active(0).clone();
    let victim = state.in_play_pokemon[target.0][target.1].as_ref().unwrap();
    let hit = if target.0 == 1 && target.1 == 0 { DefenderHit::Active } else { DefenderHit::Benched };
    let read = vn_random_target_read(&entry.attack, &attacker, &attacker, state, 0, victim, target.0, hit, state.turn_count as u32)
        .expect("a random-target attack");
    let shape = random_target_shape(&entry.attack, &attacker, state, 0).unwrap();
    let shortcut = (shape.times as f64 * shape.damage_per_hit as f64 / shape.targets as f64).min(victim.get_remaining_hp() as f64);
    (read.expected_removed, read.ko_chance, victim.get_remaining_hp(), shortcut)
}

/// The engine's own enumeration through its own damage resolution.
fn exact_cells(entry: &Entry, state: &State) -> Vec<((usize, usize), Cell)> {
    let targets = eligible(state, entry);
    let shape = random_target_shape(&entry.attack, state.get_active(0), state, 0).unwrap();
    let outcomes = enumerate_random_damage_outcomes(&targets, shape.times, shape.damage_per_hit);
    let before: Vec<u32> = targets.iter().map(|t| state.in_play_pokemon[t.0][t.1].as_ref().unwrap().get_remaining_hp()).collect();
    let mut removed = vec![0.0f64; targets.len()];
    let mut ko = vec![0.0f64; targets.len()];
    let mut total_probability = 0.0;
    for (probability, distribution) in &outcomes {
        total_probability += probability;
        let mut copy = state.clone();
        let damage: Vec<(u32, usize, usize)> = distribution.iter().map(|(player, idx, d)| (*d, *player, *idx)).collect();
        handle_damage_only(
            &mut copy,
            (0, 0),
            &damage,
            true,
            DamageModifierContext { attack_name: Some(&entry.attack.title), attack_effect: entry.attack.effect.as_deref() },
        );
        for (n, t) in targets.iter().enumerate() {
            let after = copy.in_play_pokemon[t.0][t.1].as_ref().unwrap().get_remaining_hp();
            removed[n] += probability * (before[n] - after) as f64;
            if after == 0 {
                ko[n] += probability;
            }
        }
    }
    assert!((total_probability - 1.0).abs() < 1e-9, "outcome probabilities add to {total_probability}");
    targets
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let (estimate_removed, estimate_ko, hp, shortcut) = estimate(state, entry, *t);
            (*t, Cell { estimate_removed, estimate_ko, truth_removed: removed[n], truth_ko: ko[n], se_removed: 0.0, se_ko: 0.0, hp, shortcut })
        })
        .collect()
}

/// `SEEDS` seeded applications of the attack in a real game.
fn sampled_cells(entry: &Entry, board: &Board, board_index: usize) -> Vec<((usize, usize), Cell)> {
    let (_, probe) = start_state(entry, board, board_index, SEED_BASE);
    let targets = eligible(&probe, entry);
    let before: Vec<u32> = targets.iter().map(|t| probe.in_play_pokemon[t.0][t.1].as_ref().unwrap().get_remaining_hp()).collect();
    let mut sum = vec![0.0f64; targets.len()];
    let mut sum_sq = vec![0.0f64; targets.len()];
    let mut kos = vec![0u64; targets.len()];
    for i in 0..SEEDS {
        let (mut game, state) = start_state(entry, board, board_index, SEED_BASE + i);
        if board.drayden {
            game.set_state(state);
        }
        game.apply_action(&Action { actor: 0, action: attack_action(entry.id, entry.attack_index), is_stack: false });
        let after_state = game.get_state_clone();
        for (n, t) in targets.iter().enumerate() {
            let left = after_state.in_play_pokemon[t.0][t.1].as_ref().map_or(0, |p| p.get_remaining_hp());
            let lost = (before[n] - left) as f64;
            sum[n] += lost;
            sum_sq[n] += lost * lost;
            if left == 0 {
                kos[n] += 1;
            }
        }
    }
    let samples = SEEDS as f64;
    targets
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let mean = sum[n] / samples;
            let variance = (sum_sq[n] / samples - mean * mean).max(0.0);
            let p = kos[n] as f64 / samples;
            let (estimate_removed, estimate_ko, hp, shortcut) = estimate(&probe, entry, *t);
            // The standard error of the knockout rate uses the model's chance where the sample has none, so a cell where
            // the sample says 0 or 1 is still held to a real tolerance.
            let p_for_se = if p == 0.0 || p == 1.0 { estimate_ko } else { p };
            (
                *t,
                Cell {
                    estimate_removed,
                    estimate_ko,
                    truth_removed: mean,
                    truth_ko: p,
                    se_removed: (variance / samples).sqrt(),
                    se_ko: (p_for_se * (1.0 - p_for_se) / samples).sqrt(),
                    hp,
                    shortcut,
                },
            )
        })
        .collect()
}

struct Row {
    entry: usize,
    board: String,
    target: String,
    cell: Cell,
    sampled: bool,
}

fn run_table(sampled_boards: bool) -> (Vec<Entry>, Vec<Row>) {
    let entries = class();
    let mut rows = Vec::new();
    for (e, entry) in entries.iter().enumerate() {
        for (b, board) in boards(entry).iter().enumerate() {
            if board.sampled != sampled_boards {
                continue;
            }
            let (_, state) = start_state(entry, board, b, SEED_BASE);
            let cells = if board.sampled { sampled_cells(entry, board, b) } else { exact_cells(entry, &state) };
            for ((owner, idx), cell) in cells {
                let target = match (owner, idx) {
                    (1, 0) => "their Active".to_string(),
                    (1, i) => format!("their Bench {i}"),
                    (_, i) => format!("own Bench {i}"),
                };
                rows.push(Row { entry: e, board: board.label.clone(), target, cell, sampled: board.sampled });
            }
        }
    }
    (entries, rows)
}

fn render(entries: &[Entry], rows: &[Row]) -> String {
    let mut out = String::new();
    writeln!(out, "attack | set number | board | target | HP | est removed | engine removed | est KO | engine KO | method | result").unwrap();
    writeln!(out, "---|---|---|---|---|---|---|---|---|---|---").unwrap();
    for row in rows {
        let e = &entries[row.entry];
        let method = if row.sampled {
            format!("{SEEDS} seeds, se {:.2} / {:.4}", row.cell.se_removed, row.cell.se_ko)
        } else {
            "exact".to_string()
        };
        writeln!(
            out,
            "{} {} | {} | {} | {} | {} | {:.4} | {:.4} | {:.5} | {:.5} | {} | {}",
            e.name,
            e.attack.title,
            e.set_number,
            row.board,
            row.target,
            row.cell.hp,
            row.cell.estimate_removed,
            row.cell.truth_removed,
            row.cell.estimate_ko,
            row.cell.truth_ko,
            method,
            if row.cell.passes(row.sampled) { "PASS" } else { "FAIL" }
        )
        .unwrap();
    }
    out
}

#[test]
fn the_class_of_random_target_attacks() {
    let entries = class();
    println!("{} attacks (printings) with a random-target mechanic:", entries.len());
    for e in &entries {
        println!("  {} | {} | {} | {}", e.set_number, e.name, e.attack.title, if e.per_energy.is_some() { "per Energy" } else { "spread" });
    }
    assert!(entries.len() >= 12, "the class shrank: {}", entries.len());
}

#[test]
fn estimate_matches_the_engines_enumeration_on_every_exact_board() {
    let (entries, rows) = run_table(false);
    let table = render(&entries, &rows);
    if let Ok(path) = std::env::var("RSPREAD_TABLE") {
        std::fs::write(format!("{path}.exact.md"), &table).unwrap();
    }
    let failures: Vec<&str> = table.lines().filter(|l| l.ends_with("FAIL")).collect();
    let shortcut_misses = rows.iter().filter(|r| (r.cell.shortcut - r.cell.truth_removed).abs() > 1e-6).count();
    println!("exact cells: {}, failures: {}; the shortcut min(times x damage / targets, HP) is off by more than 1e-6 in {} of them", rows.len(), failures.len(), shortcut_misses);
    assert!(shortcut_misses > rows.len() / 4, "the comparison cannot tell the shortcut from the engine");
    for f in &failures {
        println!("{f}");
    }
    assert!(rows.len() > 500, "{} cells", rows.len());
    assert!(failures.is_empty(), "{} exact cells differ from the engine", failures.len());
}

#[test]
fn estimate_matches_the_engine_on_the_coin_flip_boards_within_3_standard_errors() {
    let (entries, rows) = run_table(true);
    let table = render(&entries, &rows);
    if let Ok(path) = std::env::var("RSPREAD_TABLE") {
        std::fs::write(format!("{path}.sampled.md"), &table).unwrap();
    }
    let failures: Vec<&str> = table.lines().filter(|l| l.ends_with("FAIL")).collect();
    println!("sampled cells: {}, failures: {}", rows.len(), failures.len());
    for f in &failures {
        println!("{f}");
    }
    assert!(!rows.is_empty());
    assert!(failures.is_empty(), "{} sampled cells differ from the engine", failures.len());
}

#[test]
fn averaging_after_the_cap_is_not_the_cap_of_the_average() {
    // 3 hits of 60 over 4 targets, an 80 HP Active: k=1 60, k=2 and k=3 knock it out.
    let read = random_hits_on_target(3, 4, 60, 80, false, &|raw| vec![(1.0, raw as f64)]);
    assert!((read.ko_chance - (0.140625 + 0.015625)).abs() < 1e-12, "{read:?}");
    assert!((read.expected_removed - (0.421875 * 60.0 + 0.15625 * 80.0)).abs() < 1e-12, "{read:?}");
    // The cap of the average would read min(45, 80) = 45.
    assert!(read.expected_removed < 45.0 - 7.0);
    // One target: every hit lands, 180 > 80, a certain knockout, 80 removed.
    let single = random_hits_on_target(3, 1, 60, 80, false, &|raw| vec![(1.0, raw as f64)]);
    assert!((single.ko_chance - 1.0).abs() < 1e-12 && (single.expected_removed - 80.0).abs() < 1e-12);
    // Weakness is added once to the sum of the hits (the engine's order), not once per hit: +20 on 60 and on 120.
    let weak = random_hits_on_target(2, 1, 60, 500, false, &|raw| vec![(1.0, (raw + 20) as f64)]);
    assert!((weak.expected_removed - 140.0).abs() < 1e-12, "{weak:?}");
    // No hits, no targets, no HP.
    assert_eq!(random_hits_on_target(0, 3, 50, 80, false, &|raw| vec![(1.0, raw as f64)]).expected_removed, 0.0);
    assert_eq!(random_hits_on_target(3, 0, 50, 80, false, &|raw| vec![(1.0, raw as f64)]).ko_chance, 0.0);
    assert_eq!(random_hits_on_target(3, 2, 50, 0, false, &|raw| vec![(1.0, raw as f64)]).ko_chance, 0.0);
}

fn first_attack(id: CardId) -> Attack {
    get_card_by_enum(id).get_attacks()[0].clone()
}

fn board_state(attacker: PlayedCard, own_bench: usize, victim: PlayedCard, behind: usize) -> State {
    let mut mine = vec![attacker];
    mine.extend((0..own_bench).map(|_| bulbasaur(None)));
    let mut theirs = vec![victim];
    theirs.extend((0..behind).map(|_| bulbasaur(None)));
    get_initialized_game_with_board(0, 0, 3, mine, theirs).get_state_clone()
}

#[test]
fn flag_off_is_the_old_estimate_and_flag_on_changes_only_these_attacks() {
    let noivern = PlayedCard::from_id(CardId::B4122Noivern).with_energy(vec![EnergyType::Psychic, EnergyType::Darkness]);
    let attack = first_attack(CardId::B4122Noivern);
    for behind in [0usize, 1, 3] {
        let state = board_state(noivern.clone(), 1, bulbasaur(None), behind);
        assert_eq!(vn_estimated_damage_ex(&attack, &noivern, &state, 0, false), vn_estimated_damage(&attack, &noivern, &state, 0));
        assert_eq!(vn_estimated_damage(&attack, &noivern, &state, 0), 0.0, "the card prints no damage");
        assert!(vn_estimated_damage_ex(&attack, &noivern, &state, 0, true) > 0.0);
    }
    let state = board_state(noivern, 1, bulbasaur(None), 3);
    let (mut plain, mut off, mut on) = ([0f32; VN_NUM_FEATURES], [0f32; VN_NUM_FEATURES], [0f32; VN_NUM_FEATURES]);
    vn_features(&state, 0, &mut plain);
    vn_features_ex(&state, 0, &mut off, false);
    vn_features_ex(&state, 0, &mut on, true);
    assert_eq!(off, plain, "flag off must be vn_features");
    assert_ne!(on, plain, "a loaded random-target attacker is now a damage threat");
    // A board with no such attacker: identical either way.
    let state = board_state(PlayedCard::from_id(CardId::A1033Charmander).with_energy(vec![EnergyType::Fire]), 1, bulbasaur(None), 2);
    vn_features_ex(&state, 0, &mut on, true);
    vn_features(&state, 0, &mut plain);
    assert_eq!(on, plain);
}

#[test]
fn the_damage_input_is_capped_and_the_knockout_input_uses_the_chance() {
    // Noivern (3 hits of 60) against an Active at 30 HP with 3 behind: damage input = expected HP removed, capped.
    let noivern = PlayedCard::from_id(CardId::B4122Noivern).with_energy(vec![EnergyType::Psychic, EnergyType::Darkness, EnergyType::Psychic, EnergyType::Darkness]);
    let attack = first_attack(CardId::B4122Noivern);
    let state = board_state(noivern.clone(), 0, bulbasaur(Some(30)), 3);
    let victim = state.get_active(1).clone();
    let read = vn_random_target_read(&attack, &noivern, &noivern, &state, 0, &victim, 1, DefenderHit::Active, 3).unwrap();
    // 4 targets, 3 hits, any hit knocks it out: 1 - (3/4)^3 = 0.578125, and 30 HP is all it can lose.
    assert!((read.ko_chance - 0.578125).abs() < 1e-12, "{read:?}");
    assert!((read.expected_removed - 0.578125 * 30.0).abs() < 1e-9, "{read:?}");
    let (mut plain, mut on) = ([0f32; VN_NUM_FEATURES], [0f32; VN_NUM_FEATURES]);
    let names = crate::players::vn_features::vn_feature_names(&state, 0);
    vn_features(&state, 0, &mut plain);
    vn_features_ex(&state, 0, &mut on, true);
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap();
    // Before: no damage, no knockout. After: 17.34 HP of damage and a knockout (0.578 >= 0.5).
    assert_eq!(plain[at("me_a_dmg_next")], 0.0);
    assert!((on[at("me_a_dmg_next")] - (0.578125 * 30.0 / 100.0) as f32).abs() < 1e-6, "{}", on[at("me_a_dmg_next")]);
    assert_eq!(plain[at("me_a_ko_next")], 0.0);
    assert_eq!(on[at("me_a_ko_next")], 1.0);
    // A 70 HP Active needs two of the three hits: 4 targets, P(2 or more) = 0.15625, not a yes, but damage is still read.
    let state = board_state(noivern.clone(), 0, bulbasaur(None), 3);
    on = [0f32; VN_NUM_FEATURES];
    vn_features_ex(&state, 0, &mut on, true);
    assert_eq!(on[at("me_a_ko_next")], 0.0);
    assert!(on[at("me_a_dmg_next")] > 0.0);
    // Bench threat: nothing reads damage to the Bench, so only the Active is read (see BUILD_NOTES).
    let _ = vn_owner_next_turn(&state, 0);
}

#[test]
fn the_per_energy_attack_counts_its_type_and_the_turn_effect_counts_for_the_current_player_only() {
    let attack = first_attack(CardId::B2a078GholdengoEx);
    for (metal, behind, times, targets) in [(3usize, 3usize, 3usize, 4usize), (1, 0, 1, 1), (0, 2, 0, 3)] {
        let gholdengo = PlayedCard::from_id(CardId::B2a078GholdengoEx).with_energy(vec![EnergyType::Metal; metal]);
        let state = board_state(gholdengo.clone(), 0, bulbasaur(None), behind);
        let shape = random_target_shape(&attack, &gholdengo, &state, 0).unwrap();
        assert_eq!((shape.times, shape.targets), (times, targets));
    }
    // Drayden's extra hit is this turn's: read for the player to move, not for the other side's next turn.
    let noivern = PlayedCard::from_id(CardId::B4122Noivern);
    let mut state = board_state(noivern.clone(), 0, bulbasaur(None), 1);
    state.add_turn_effect(TurnEffect::ExtraRandomSpreadHits { amount: 1, attack_name: "Draco Meteor".to_string() }, 0);
    let attack = first_attack(CardId::B4122Noivern);
    assert_eq!(random_target_shape(&attack, &noivern, &state, 0).unwrap().times, 4);
    assert_eq!(random_target_shape(&attack, &noivern, &state, 1).unwrap().times, 3);
}
