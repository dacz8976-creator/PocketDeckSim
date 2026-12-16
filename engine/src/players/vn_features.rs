//! vn (big-swings sprint): a fixed-length feature vector for a position, from one player's view, for a
//! small learned evaluator.
//!
//! Card-agnostic by construction: nothing here reads a card's id or name except to match an evolution to
//! what it evolves from. Every number is a property: HP, Energy, what an attack would do to the opposing
//! Active, how far it is from being paid, what a side has on its Bench.
//!
//! Information boundary: the OPPONENT's hand and deck are read as counts only, never as contents, even if
//! a caller passes an unmasked state. The player's own hand and deck contents are read, as a player knows
//! them. Deck order is never read. `vn_gen check` tests this by swapping the opponent's hidden cards.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::effects::CardEffect;
use crate::hooks::{
    energy_missing, energy_missing_count, get_attack_cost, get_board_retreat_cost_len_for_player,
    persistent_defender_damage, temporary_defender_reduction, DamageModifierContext, DefenderHit,
};
use crate::models::{Attack, Card, EnergyType, PlayedCard, TrainerCard, TrainerType};
use crate::State;

use super::value_functions::{
    vn_estimated_damage_ex, vn_km_parts, vn_only_damages_the_bench, vn_owner_next_turn, vn_random_target_read, RandomHitsOnTarget,
    VnKmParts,
};

/// Length of the feature vector. `vn_gen check` asserts it against the names.
pub const VN_NUM_FEATURES: usize = 222;

/// The last features are km's own terms (named `k_...`). They cost more than all the others together, so a model
/// that ignores them can skip them ([`vn_features_without_km`]).
pub const VN_KM_FEATURES: usize = 17;

/// Where a feature goes: the array at play time, a list of names for the model file's documentation.
pub trait Sink {
    fn put(&mut self, name: &'static str, value: f32);
}

struct ArraySink<'a> {
    out: &'a mut [f32; VN_NUM_FEATURES],
    at: usize,
}

impl Sink for ArraySink<'_> {
    #[inline(always)]
    fn put(&mut self, _name: &'static str, value: f32) {
        self.out[self.at] = value;
        self.at += 1;
    }
}

struct NameSink(Vec<&'static str>);

impl Sink for NameSink {
    fn put(&mut self, name: &'static str, _value: f32) {
        self.0.push(name);
    }
}

/// The feature vector for `state` from `myself`'s view.
pub fn vn_features(state: &State, myself: usize, out: &mut [f32; VN_NUM_FEATURES]) {
    vn_features_ex(state, myself, out, false)
}

/// [`vn_features`], and with `spread` on (the player code's `_q1`) a random-target attack's damage features read its
/// expected damage to the opposing Active (see [`random_expected_on_active`]). With `spread` off it is [`vn_features`].
pub fn vn_features_ex(state: &State, myself: usize, out: &mut [f32; VN_NUM_FEATURES], spread: bool) {
    let mut sink = ArraySink { out, at: 0 };
    extract(state, myself, &mut sink, spread);
    debug_assert_eq!(sink.at, VN_NUM_FEATURES);
}

/// [`vn_features`] with km's terms left at 0.
pub fn vn_features_without_km(state: &State, myself: usize, out: &mut [f32; VN_NUM_FEATURES]) {
    vn_features_without_km_ex(state, myself, out, false)
}

/// [`vn_features_without_km`] with the `spread` switch of [`vn_features_ex`].
pub fn vn_features_without_km_ex(state: &State, myself: usize, out: &mut [f32; VN_NUM_FEATURES], spread: bool) {
    let mut sink = ArraySink { out, at: 0 };
    extract_inner(state, myself, &mut sink, false, spread);
}

/// km's score and the feature vector together, reading km's terms once.
pub fn vn_features_and_km(state: &State, myself: usize, out: &mut [f32; VN_NUM_FEATURES]) -> f64 {
    let mut sink = ArraySink { out, at: 0 };
    extract(state, myself, &mut sink, false)
}

/// The names, in order. The length is the real feature count.
pub fn vn_feature_names(state: &State, myself: usize) -> Vec<&'static str> {
    let mut sink = NameSink(Vec::new());
    extract(state, myself, &mut sink, false);
    sink.0
}

#[derive(Clone, Copy, Default)]
struct MonRead {
    hp: f32,
    total: f32,
    energy: f32,
    ko: f32,
    stage: f32,
    retreat: f32,
    tools: f32,
    ability: bool,
    damaging: bool,
    utility_ready: bool,
    /// Best damage to the opposing Active with the attack paid for now, after Weakness and cuts.
    dmg_ready: f32,
    /// The same with one more Energy of the type the owner attaches next.
    dmg_next: f32,
    /// The same at any cost.
    dmg_max: f32,
    /// rs2: the best chance, over the attacks paid for now / with one more Energy / at any cost, that one knocks the opposing
    /// Active out (0 or 1 for an attack that does not choose at random). Read only with `_q1`.
    ko_ready: f32,
    ko_next: f32,
    ko_max: f32,
    /// Missing Energy of `dmg_max`'s attack.
    miss_best: f32,
    /// Fewest missing Energy of any damaging attack.
    miss_min: f32,
}

/// The Energy `owner` can attach at its next chance: this turn's, if it is to move and still has it.
fn next_attach(state: &State, owner: usize) -> Option<EnergyType> {
    let zone = &state.energy_zone[owner];
    if state.current_player == owner && !state.end_turn_pending && zone.current.is_some() {
        zone.current
    } else {
        zone.next
    }
}

#[inline]
fn hits(hp: f32, dmg: f32) -> f32 {
    if dmg <= 0.0 {
        6.0
    } else {
        (hp / dmg).ceil().min(6.0)
    }
}

/// rs2: what a random-target `attack` does to `victim`, the opposing Active: expected HP removed (each outcome capped at its
/// HP before averaging) and the chance it is Knocked Out (see `vn_random_target_read`). `shape_slot` is the Pokemon whose
/// Energy and place on the board the attack reads, `attacker` the one that attacks. `None` for an attack that does not choose
/// its targets at random. The net's damage inputs take the first number; its knockout inputs take the second, as a yes
/// when it is at least [`KO_CHANCE_YES`] (see the notes of `rspread`).
fn random_read_on_active(
    state: &State,
    owner: usize,
    shape_slot: &PlayedCard,
    attacker: &PlayedCard,
    attack: &Attack,
    victim: &PlayedCard,
    attack_turn: u32,
) -> Option<RandomHitsOnTarget> {
    vn_random_target_read(attack, shape_slot, attacker, state, owner, victim, 1 - owner, DefenderHit::Active, attack_turn)
}

/// rs2: with `_q1`, a knockout input reads 1 when the chance the attack knocks the Active out is at least this.
const KO_CHANCE_YES: f32 = 0.5;

/// rs2: a knockout input. With `spread` off it is the old test (`old`, the damage reaches the HP); with it on, the chance
/// of a knockout (1 or 0 for every attack that does not choose at random) is at least [`KO_CHANCE_YES`].
#[inline]
fn ko_yes(spread: bool, chance: f32, old: bool) -> bool {
    if spread {
        chance >= KO_CHANCE_YES
    } else {
        old
    }
}

/// `mon` read against `target`, the opposing Active (`None` when there isn't one: raw estimates then).
fn read_mon(
    state: &State,
    owner: usize,
    slot: usize,
    mon: &PlayedCard,
    target: Option<&PlayedCard>,
    attach: Option<EnergyType>,
    attack_turn: u32,
    spread: bool,
) -> MonRead {
    let mut read = MonRead {
        hp: mon.get_remaining_hp() as f32,
        total: mon.get_effective_total_hp() as f32,
        energy: mon.attached_energy.len() as f32,
        ko: mon.card.get_knockout_points() as f32,
        tools: mon.attached_tools.len() as f32,
        miss_best: 4.0,
        miss_min: 5.0,
        ..MonRead::default()
    };
    let Card::Pokemon(pokemon) = &mon.card else {
        return read;
    };
    read.stage = pokemon.stage as f32;
    read.ability = pokemon.ability.is_some();
    read.retreat = get_board_retreat_cost_len_for_player(state, owner, mon) as f32;
    let blocked = |title: &str| {
        slot == 0
            && mon
                .get_effects()
                .iter()
                .any(|(effect, _)| matches!(effect, CardEffect::CannotUseAttack(t) if t == title))
    };
    for attack in &pokemon.attacks {
        if blocked(&attack.title) {
            continue;
        }
        let cost_owned;
        let cost: &[EnergyType] = if slot == 0 {
            cost_owned = get_attack_cost(&attack.energy_required, state, owner);
            &cost_owned
        } else {
            &attack.energy_required
        };
        let miss = energy_missing_count(mon, cost, state, owner);
        let estimate = vn_estimated_damage_ex(attack, mon, state, owner, spread);
        if estimate <= 0.0 || vn_only_damages_the_bench(attack) {
            if miss == 0 && attack.effect.is_some() {
                read.utility_ready = true;
            }
            continue;
        }
        let random = match (spread, target) {
            (true, Some(victim)) => random_read_on_active(state, owner, mon, mon, attack, victim, attack_turn),
            _ => None,
        };
        let (damage, ko_chance) = match (random, target) {
            (Some(read), _) => (read.expected_removed as f32, read.ko_chance as f32),
            (None, Some(victim)) => {
                let context = DamageModifierContext {
                    attack_name: Some(&attack.title),
                    attack_effect: attack.effect.as_deref(),
                };
                let (first, _) = persistent_defender_damage(
                    state,
                    owner,
                    mon,
                    1 - owner,
                    victim,
                    estimate.round() as u32,
                    context,
                    DefenderHit::Active,
                );
                let cut = temporary_defender_reduction(state, 1 - owner, victim, mon, context, attack_turn);
                let damage = (first as f32 - cut as f32).max(0.0);
                (damage, (damage >= victim.get_remaining_hp() as f32) as u8 as f32)
            }
            (None, None) => (estimate as f32, 0.0),
        };
        read.damaging = true;
        if (miss as f32) < read.miss_min {
            read.miss_min = miss as f32;
        }
        if damage >= read.dmg_max {
            if damage > read.dmg_max || (miss as f32) < read.miss_best {
                read.miss_best = miss as f32;
            }
            read.dmg_max = damage;
        }
        read.ko_max = read.ko_max.max(ko_chance);
        if miss == 0 {
            read.dmg_ready = read.dmg_ready.max(damage);
            read.dmg_next = read.dmg_next.max(damage);
            read.ko_ready = read.ko_ready.max(ko_chance);
            read.ko_next = read.ko_next.max(ko_chance);
        } else if miss == 1 {
            let missing = energy_missing(mon, cost, state, owner);
            let fits = attach.is_some_and(|e| missing[0] == EnergyType::Colorless || missing[0] == e);
            if fits {
                read.dmg_next = read.dmg_next.max(damage);
                read.ko_next = read.ko_next.max(ko_chance);
            }
        }
    }
    read
}

macro_rules! side_name {
    ($side:expr, $name:literal) => {
        if $side == 0 {
            concat!("me_", $name)
        } else {
            concat!("op_", $name)
        }
    };
}

/// The public block for one side's board, read against the other side's Active.
fn put_board<S: Sink>(state: &State, owner: usize, side: usize, points_owner: u8, sink: &mut S, spread: bool) {
    let target = state.maybe_get_active(1 - owner);
    let attach = next_attach(state, owner);
    let attack_turn = vn_owner_next_turn(state, owner);
    let target_hp = target.map_or(0.0, |t| t.get_remaining_hp() as f32);
    let target_points = target.map_or(0.0, |t| t.card.get_knockout_points() as f32);
    let wins_if_ko = target.is_some() && points_owner as f32 + target_points >= 3.0;

    // The Active.
    let active = state.maybe_get_active(owner);
    let a = active.map_or(MonRead { miss_best: 4.0, miss_min: 5.0, ..MonRead::default() }, |mon| {
        read_mon(state, owner, 0, mon, target, attach, attack_turn, spread)
    });
    let (mut cut_in, mut cut_out, mut no_attack, mut coin_block, mut no_retreat, mut prevent_all) =
        (0u32, 0u32, false, false, false, false);
    if let Some(mon) = active {
        for (effect, _) in mon.get_effects() {
            match effect {
                CardEffect::ReducedDamage { amount } | CardEffect::ReducedDamageFromEx { amount } => cut_in += *amount,
                CardEffect::ReducedAttackDamage { amount } => cut_out += *amount,
                CardEffect::CannotAttack => no_attack = true,
                CardEffect::CoinFlipToBlockAttack => coin_block = true,
                CardEffect::NoRetreat => no_retreat = true,
                CardEffect::PreventAllDamageAndEffects | CardEffect::PreventAllDamageFromAttacks => prevent_all = true,
                _ => {}
            }
        }
    }
    let status = |f: &dyn Fn(&PlayedCard) -> bool| active.is_some_and(f) as u8 as f32;
    sink.put(side_name!(side, "a_present"), active.is_some() as u8 as f32);
    sink.put(side_name!(side, "a_hp"), a.hp / 100.0);
    sink.put(side_name!(side, "a_hp_frac"), if a.total > 0.0 { a.hp / a.total } else { 0.0 });
    sink.put(side_name!(side, "a_damage_taken"), (a.total - a.hp) / 100.0);
    sink.put(side_name!(side, "a_ko2"), (a.ko == 2.0) as u8 as f32);
    sink.put(side_name!(side, "a_ko3"), (a.ko == 3.0) as u8 as f32);
    sink.put(side_name!(side, "a_stage1"), (active.is_some() && a.stage == 1.0) as u8 as f32);
    sink.put(side_name!(side, "a_stage2"), (a.stage == 2.0) as u8 as f32);
    sink.put(side_name!(side, "a_energy"), a.energy / 4.0);
    sink.put(side_name!(side, "a_retreat"), a.retreat / 4.0);
    sink.put(side_name!(side, "a_retreat_paid"), (active.is_some() && a.energy >= a.retreat) as u8 as f32);
    sink.put(side_name!(side, "a_tools"), a.tools);
    sink.put(side_name!(side, "a_poisoned"), status(&|m| m.is_poisoned()));
    sink.put(side_name!(side, "a_burned"), status(&|m| m.is_burned()));
    sink.put(side_name!(side, "a_asleep"), status(&|m| m.is_asleep()));
    sink.put(side_name!(side, "a_paralyzed"), status(&|m| m.is_paralyzed()));
    sink.put(side_name!(side, "a_confused"), status(&|m| m.is_confused()));
    sink.put(side_name!(side, "a_no_attack"), no_attack as u8 as f32);
    sink.put(side_name!(side, "a_coin_block"), coin_block as u8 as f32);
    sink.put(side_name!(side, "a_no_retreat"), no_retreat as u8 as f32);
    sink.put(side_name!(side, "a_prevent_all"), prevent_all as u8 as f32);
    sink.put(side_name!(side, "a_cut_in"), cut_in as f32 / 50.0);
    sink.put(side_name!(side, "a_cut_out"), cut_out as f32 / 50.0);
    sink.put(side_name!(side, "a_ability"), a.ability as u8 as f32);
    sink.put(side_name!(side, "a_damaging"), a.damaging as u8 as f32);
    sink.put(side_name!(side, "a_utility_ready"), a.utility_ready as u8 as f32);
    sink.put(side_name!(side, "a_dmg_ready"), a.dmg_ready / 100.0);
    sink.put(side_name!(side, "a_dmg_next"), a.dmg_next / 100.0);
    sink.put(side_name!(side, "a_dmg_max"), a.dmg_max / 100.0);
    sink.put(side_name!(side, "a_miss_min"), a.miss_min / 4.0);
    sink.put(side_name!(side, "a_miss_best"), a.miss_best / 4.0);
    sink.put(side_name!(side, "a_ko_ready"), (target.is_some() && ko_yes(spread, a.ko_ready, a.dmg_ready >= target_hp)) as u8 as f32);
    sink.put(side_name!(side, "a_ko_next"), (target.is_some() && ko_yes(spread, a.ko_next, a.dmg_next >= target_hp)) as u8 as f32);
    sink.put(side_name!(side, "a_ko_max"), (target.is_some() && ko_yes(spread, a.ko_max, a.dmg_max >= target_hp)) as u8 as f32);
    sink.put(side_name!(side, "a_hits_next"), hits(target_hp, a.dmg_next) / 6.0);
    sink.put(side_name!(side, "a_hits_max"), hits(target_hp, a.dmg_max) / 6.0);
    sink.put(side_name!(side, "a_wins_if_ko"), wins_if_ko as u8 as f32);
    let (played, moved, attacked) = active.map_or((false, false, false), |m| {
        (m.played_this_turn, m.moved_to_active_this_turn, m.has_attacked_since_play)
    });
    sink.put(side_name!(side, "a_played_this_turn"), played as u8 as f32);
    sink.put(side_name!(side, "a_moved_this_turn"), moved as u8 as f32);
    sink.put(side_name!(side, "a_has_attacked"), attacked as u8 as f32);

    // The Bench, as aggregates: its slots have no order that means anything.
    let mut b = BenchRead { min_miss: 5.0, ..BenchRead::default() };
    let mut best = MonRead { miss_best: 4.0, miss_min: 5.0, ..MonRead::default() };
    let mut best_key = f32::NEG_INFINITY;
    for (slot, mon) in state.enumerate_bench_pokemon(owner) {
        let r = read_mon(state, owner, slot, mon, target, attach, attack_turn, spread);
        b.count += 1.0;
        b.sum_hp += r.hp;
        b.max_hp = b.max_hp.max(r.hp);
        b.min_hp = if b.count == 1.0 { r.hp } else { b.min_hp.min(r.hp) };
        b.damage += r.total - r.hp;
        b.sum_energy += r.energy;
        b.max_energy = b.max_energy.max(r.energy);
        b.sum_ko += r.ko;
        b.max_ko = b.max_ko.max(r.ko);
        b.tools += r.tools;
        b.ability += r.ability as u8 as f32;
        b.evolved += (r.stage > 0.0) as u8 as f32;
        b.statuses += mon.has_status_condition() as u8 as f32;
        if r.damaging {
            b.attackers += 1.0;
            if r.miss_min == 0.0 {
                b.ready += 1.0;
            } else if r.miss_min == 1.0 {
                b.one_away += 1.0;
            }
            b.min_miss = b.min_miss.min(r.miss_min);
        }
        b.dmg_ready = b.dmg_ready.max(r.dmg_ready);
        b.dmg_next = b.dmg_next.max(r.dmg_next);
        b.dmg_max = b.dmg_max.max(r.dmg_max);
        b.ko_ready = b.ko_ready.max(r.ko_ready);
        b.ko_next = b.ko_next.max(r.ko_next);
        // The next attacker: what it hits for soonest, then its most at any cost, a missing Energy costing 20.
        let key = r.dmg_next * 4.0 + r.dmg_max - 20.0 * r.miss_best;
        if r.damaging && key > best_key {
            best_key = key;
            best = r;
        }
    }
    sink.put(side_name!(side, "b_count"), b.count / 3.0);
    sink.put(side_name!(side, "b_empty"), (b.count == 0.0) as u8 as f32);
    sink.put(side_name!(side, "b_sum_hp"), b.sum_hp / 300.0);
    sink.put(side_name!(side, "b_max_hp"), b.max_hp / 200.0);
    sink.put(side_name!(side, "b_min_hp"), b.min_hp / 200.0);
    sink.put(side_name!(side, "b_damage"), b.damage / 100.0);
    sink.put(side_name!(side, "b_sum_energy"), b.sum_energy / 6.0);
    sink.put(side_name!(side, "b_max_energy"), b.max_energy / 4.0);
    sink.put(side_name!(side, "b_sum_ko"), b.sum_ko / 6.0);
    sink.put(side_name!(side, "b_max_ko"), b.max_ko / 3.0);
    sink.put(side_name!(side, "b_tools"), b.tools / 3.0);
    sink.put(side_name!(side, "b_ability"), b.ability / 3.0);
    sink.put(side_name!(side, "b_evolved"), b.evolved / 3.0);
    sink.put(side_name!(side, "b_statuses"), b.statuses / 3.0);
    sink.put(side_name!(side, "b_attackers"), b.attackers / 3.0);
    sink.put(side_name!(side, "b_ready"), b.ready / 3.0);
    sink.put(side_name!(side, "b_one_away"), b.one_away / 3.0);
    sink.put(side_name!(side, "b_min_miss"), b.min_miss / 4.0);
    sink.put(side_name!(side, "b_dmg_ready"), b.dmg_ready / 100.0);
    sink.put(side_name!(side, "b_dmg_next"), b.dmg_next / 100.0);
    sink.put(side_name!(side, "b_dmg_max"), b.dmg_max / 100.0);
    sink.put(
        side_name!(side, "b_ko_ready"),
        (target.is_some() && b.ready > 0.0 && ko_yes(spread, b.ko_ready, b.dmg_ready >= target_hp)) as u8 as f32,
    );
    sink.put(
        side_name!(side, "b_ko_next"),
        (target.is_some() && ko_yes(spread, b.ko_next, b.dmg_next >= target_hp) && b.dmg_next > 0.0) as u8 as f32,
    );
    // The best attacker waiting on the Bench.
    let has_best = b.attackers > 0.0;
    sink.put(side_name!(side, "n_hp"), best.hp / 100.0);
    sink.put(side_name!(side, "n_energy"), best.energy / 4.0);
    sink.put(side_name!(side, "n_miss"), if has_best { best.miss_best / 4.0 } else { 1.25 });
    sink.put(side_name!(side, "n_ko"), best.ko / 3.0);
    sink.put(side_name!(side, "n_retreat"), best.retreat / 4.0);
    sink.put(side_name!(side, "n_stage"), best.stage / 2.0);
    sink.put(side_name!(side, "n_hits_next"), hits(target_hp, best.dmg_next) / 6.0);
    sink.put(side_name!(side, "n_hits_max"), hits(target_hp, best.dmg_max) / 6.0);
    // Can the Active get out of the way this coming turn, for that attacker?
    let can_swap = active.is_some()
        && b.count > 0.0
        && a.energy + attach.is_some() as u8 as f32 >= a.retreat
        && !no_retreat
        && !active.is_some_and(|m| m.is_asleep() || m.is_paralyzed());
    sink.put(side_name!(side, "n_can_swap"), can_swap as u8 as f32);

    // Discard pile and counts everyone can see.
    let discard = &state.discard_piles[owner];
    let discard_pokemon = discard.iter().filter(|c| matches!(c, Card::Pokemon(_))).count();
    sink.put(side_name!(side, "x_discard"), discard.len() as f32 / 20.0);
    sink.put(side_name!(side, "x_discard_pokemon"), discard_pokemon as f32 / 5.0);
    sink.put(side_name!(side, "x_discard_energy"), state.discard_energies[owner].len() as f32 / 10.0);
    sink.put(side_name!(side, "x_own_kos"), state.own_knockouts_this_game[owner] as f32 / 3.0);
    sink.put(side_name!(side, "x_hand_count"), state.hands[owner].len() as f32 / 10.0);
    sink.put(side_name!(side, "x_deck_count"), state.decks[owner].cards.len() as f32 / 20.0);
    let usable_now = state.current_player == owner && !state.end_turn_pending && state.energy_zone[owner].current.is_some();
    sink.put(side_name!(side, "z_current"), usable_now as u8 as f32);
    // What the next attach does for the Active and for the next attacker. Public: the Energy Zone preview.
    let fills = |mon: Option<&PlayedCard>, slot: usize| -> f32 {
        let (Some(mon), Some(energy)) = (mon, attach) else {
            return 0.0;
        };
        let Card::Pokemon(pokemon) = &mon.card else {
            return 0.0;
        };
        let useful = pokemon.attacks.iter().any(|attack| {
            let missing = if slot == 0 {
                energy_missing(mon, &get_attack_cost(&attack.energy_required, state, owner), state, owner)
            } else {
                energy_missing(mon, &attack.energy_required, state, owner)
            };
            missing.iter().any(|m| *m == EnergyType::Colorless || *m == energy)
        });
        useful as u8 as f32
    };
    sink.put(side_name!(side, "z_fills_active"), fills(active, 0));
}

#[derive(Default)]
struct BenchRead {
    count: f32,
    sum_hp: f32,
    max_hp: f32,
    min_hp: f32,
    damage: f32,
    sum_energy: f32,
    max_energy: f32,
    sum_ko: f32,
    max_ko: f32,
    tools: f32,
    ability: f32,
    evolved: f32,
    statuses: f32,
    attackers: f32,
    ready: f32,
    one_away: f32,
    min_miss: f32,
    dmg_ready: f32,
    dmg_next: f32,
    dmg_max: f32,
    ko_ready: f32,
    ko_next: f32,
}

const TEXT_DRAW: u8 = 1;
const TEXT_SEARCH: u8 = 2;
const TEXT_HEAL: u8 = 4;
const TEXT_SWITCH: u8 = 8;
const TEXT_ATTACH: u8 = 16;
const TEXT_BOOST: u8 = 32;
const TEXT_DISRUPT: u8 = 64;

thread_local! {
    /// A Trainer's effect classes by card id: the text doesn't change, so read it once.
    static TEXT_CLASSES: RefCell<HashMap<String, u8>> = RefCell::new(HashMap::new());
}

/// What a Trainer's printed text says it does, as a set of broad classes. Keyed on the effect's words, never a name.
fn text_classes(trainer: &TrainerCard) -> u8 {
    TEXT_CLASSES.with(|cache| {
        if let Some(classes) = cache.borrow().get(trainer.id.as_str()) {
            return *classes;
        }
        let text = trainer.effect.to_lowercase();
        let mut classes = 0;
        if text.contains("draw") {
            classes |= TEXT_DRAW;
        }
        if text.contains("from your deck") {
            classes |= TEXT_SEARCH;
        }
        if text.contains("heal") {
            classes |= TEXT_HEAL;
        }
        if text.contains("switch") {
            classes |= TEXT_SWITCH;
        }
        if text.contains("attach") && text.contains("energy") {
            classes |= TEXT_ATTACH;
        }
        if text.contains("more damage") || text.contains("do +") {
            classes |= TEXT_BOOST;
        }
        if text.contains("opponent") {
            classes |= TEXT_DISRUPT;
        }
        cache.borrow_mut().insert(trainer.id.clone(), classes);
        classes
    })
}

/// What only `me` knows: its hand's and deck's contents, and what they can do for the board.
fn put_private<S: Sink>(state: &State, me: usize, sink: &mut S, spread: bool) {
    let hand = &state.hands[me];
    let deck = &state.decks[me].cards;
    let target = state.maybe_get_active(1 - me);
    let target_hp = target.map_or(0.0, |t| t.get_remaining_hp() as f32);
    let free_bench = (1..4).filter(|slot| state.in_play_pokemon[me][*slot].is_none()).count();

    let (mut basics, mut evolutions, mut supporters, mut items, mut tools, mut stadiums, mut fossils) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut text_counts = [0u8; 7];
    for card in hand {
        match card {
            Card::Pokemon(p) => {
                if p.stage == 0 {
                    basics += 1;
                } else {
                    evolutions += 1;
                }
            }
            Card::Trainer(t) => {
                match t.trainer_card_type {
                    TrainerType::Supporter => supporters += 1,
                    TrainerType::Item => items += 1,
                    TrainerType::Tool => tools += 1,
                    TrainerType::Stadium => stadiums += 1,
                    TrainerType::Fossil => fossils += 1,
                }
                let classes = text_classes(t);
                for (bit, count) in text_counts.iter_mut().enumerate() {
                    *count += (classes >> bit) & 1;
                }
            }
            Card::Unknown => {}
        }
    }
    let (mut deck_basics, mut deck_evolutions, mut deck_supporters, mut deck_items) = (0usize, 0usize, 0usize, 0usize);
    for card in deck {
        match card {
            Card::Pokemon(p) => {
                if p.stage == 0 {
                    deck_basics += 1;
                } else {
                    deck_evolutions += 1;
                }
            }
            Card::Trainer(t) => match t.trainer_card_type {
                TrainerType::Supporter => deck_supporters += 1,
                _ => deck_items += 1,
            },
            Card::Unknown => {}
        }
    }

    // Evolutions: which of my Pokemon have one in hand (usable now) or in the deck, and what the best
    // form on the way would hit the opposing Active for.
    let attack_turn = vn_owner_next_turn(state, me);
    let (mut evolve_now, mut lines_in_deck, mut active_evolve_now) = (0usize, 0usize, false);
    let (mut form_dmg, mut form_miss, mut form_in_hand) = (0.0f32, 5.0f32, false);
    let mut form_ko = 0.0f32;
    for (slot, mon) in state.enumerate_in_play_pokemon(me) {
        let Card::Pokemon(current) = &mon.card else {
            continue;
        };
        let mut in_hand = false;
        let mut in_deck = false;
        let mut consider = |form: &Card, steps: f32, from_hand: bool| {
            let Card::Pokemon(p) = form else {
                return;
            };
            let mut evolved = mon.clone();
            evolved.card = form.clone();
            for attack in &p.attacks {
                let estimate = vn_estimated_damage_ex(attack, mon, state, me, spread);
                if estimate <= 0.0 || vn_only_damages_the_bench(attack) {
                    continue;
                }
                let random = match (spread, target) {
                    (true, Some(victim)) => random_read_on_active(state, me, mon, &evolved, attack, victim, attack_turn),
                    _ => None,
                };
                let (damage, ko_chance) = match (random, target) {
                    (Some(read), _) => (read.expected_removed as f32, read.ko_chance as f32),
                    (None, Some(victim)) => {
                        let context = DamageModifierContext {
                            attack_name: Some(&attack.title),
                            attack_effect: attack.effect.as_deref(),
                        };
                        let (first, _) = persistent_defender_damage(
                            state,
                            me,
                            &evolved,
                            1 - me,
                            victim,
                            estimate.round() as u32,
                            context,
                            DefenderHit::Active,
                        );
                        let cut = temporary_defender_reduction(state, 1 - me, victim, &evolved, context, attack_turn);
                        let damage = (first as f32 - cut as f32).max(0.0);
                        (damage, (damage >= victim.get_remaining_hp() as f32) as u8 as f32)
                    }
                    (None, None) => (estimate as f32, 0.0),
                };
                form_ko = form_ko.max(ko_chance);
                let miss = energy_missing_count(mon, &attack.energy_required, state, me) as f32 + steps;
                if damage > form_dmg || (damage == form_dmg && miss < form_miss) {
                    form_dmg = damage;
                    form_miss = miss;
                    form_in_hand = from_hand;
                }
            }
        };
        for card in hand {
            if let Card::Pokemon(p) = card {
                if p.evolves_from.as_deref() == Some(current.name.as_str()) {
                    in_hand = true;
                    consider(card, 1.0, true);
                }
            }
        }
        for card in deck {
            if let Card::Pokemon(p) = card {
                if p.evolves_from.as_deref() == Some(current.name.as_str()) {
                    in_deck = true;
                    consider(card, 1.0, false);
                    // The stage after it, if the rest of the line is in hand or deck.
                    for later in hand.iter().chain(deck.iter()) {
                        if let Card::Pokemon(q) = later {
                            if q.evolves_from.as_deref() == Some(p.name.as_str()) {
                                consider(later, 2.0, false);
                            }
                        }
                    }
                }
            }
        }
        if in_hand && !mon.played_this_turn {
            evolve_now += 1;
            if slot == 0 {
                active_evolve_now = true;
            }
        }
        if in_deck {
            lines_in_deck += 1;
        }
    }
    sink.put("p_hand_basics", basics as f32 / 3.0);
    sink.put("p_hand_benchable", basics.min(free_bench) as f32 / 3.0);
    sink.put("p_hand_evolutions", evolutions as f32 / 3.0);
    sink.put("p_hand_supporters", supporters as f32 / 3.0);
    sink.put("p_hand_items", items as f32 / 3.0);
    sink.put("p_hand_tools", tools as f32 / 2.0);
    sink.put("p_hand_stadiums", stadiums as f32 / 2.0);
    sink.put("p_hand_fossils", fossils as f32 / 2.0);
    sink.put("p_supporter_open", (supporters > 0 && !state.has_played_support) as u8 as f32);
    sink.put("p_hand_draw", text_counts[0] as f32 / 2.0);
    sink.put("p_hand_search", text_counts[1] as f32 / 2.0);
    sink.put("p_hand_heal", text_counts[2] as f32 / 2.0);
    sink.put("p_hand_switch", text_counts[3] as f32 / 2.0);
    sink.put("p_hand_attach", text_counts[4] as f32 / 2.0);
    sink.put("p_hand_boost", text_counts[5] as f32 / 2.0);
    sink.put("p_hand_disrupt", text_counts[6] as f32 / 2.0);
    sink.put("p_deck_basics", deck_basics as f32 / 5.0);
    sink.put("p_deck_evolutions", deck_evolutions as f32 / 5.0);
    sink.put("p_deck_supporters", deck_supporters as f32 / 5.0);
    sink.put("p_deck_items", deck_items as f32 / 5.0);
    sink.put("p_evolve_now", evolve_now as f32 / 2.0);
    sink.put("p_active_evolve_now", active_evolve_now as u8 as f32);
    sink.put("p_lines_in_deck", lines_in_deck as f32 / 3.0);
    sink.put("p_form_dmg", form_dmg / 100.0);
    sink.put("p_form_miss", form_miss / 4.0);
    sink.put("p_form_in_hand", form_in_hand as u8 as f32);
    sink.put("p_form_ko", (target.is_some() && ko_yes(spread, form_ko, form_dmg >= target_hp) && form_dmg > 0.0) as u8 as f32);
}

/// Everything, in a fixed order. Returns km's score for the position.
fn extract<S: Sink>(state: &State, myself: usize, sink: &mut S, spread: bool) -> f64 {
    extract_inner(state, myself, sink, true, spread)
}

fn extract_inner<S: Sink>(state: &State, myself: usize, sink: &mut S, with_km: bool, spread: bool) -> f64 {
    let opponent = 1 - myself;
    let parts: VnKmParts = if with_km { vn_km_parts(state, myself) } else { VnKmParts::default() };
    let points = state.points;

    put_board(state, myself, 0, points[myself], sink, spread);
    put_board(state, opponent, 1, points[opponent], sink, spread);
    put_private(state, myself, sink, spread);

    let my_turn = state.current_player == myself;
    let turn = state.turn_count as f32;
    // Who moves on odd turns is fixed for the whole game: the player to act on an odd turn went first.
    let went_first = state.turn_count > 0 && ((state.turn_count % 2 == 1) == my_turn);
    let attacked = state.attack_name_used_this_turn[state.current_player].is_some();
    sink.put("g_my_turn", my_turn as u8 as f32);
    sink.put("g_turn", turn / 30.0);
    sink.put("g_turn_early", (state.turn_count <= 2) as u8 as f32);
    sink.put("g_turn_mid", (state.turn_count > 2 && state.turn_count <= 6) as u8 as f32);
    sink.put("g_went_first", went_first as u8 as f32);
    sink.put("g_my_points_1", (points[myself] == 1) as u8 as f32);
    sink.put("g_my_points_2", (points[myself] >= 2) as u8 as f32);
    sink.put("g_op_points_1", (points[opponent] == 1) as u8 as f32);
    sink.put("g_op_points_2", (points[opponent] >= 2) as u8 as f32);
    sink.put("g_points_diff", (points[myself] as f32 - points[opponent] as f32) / 3.0);
    sink.put("g_played_support", state.has_played_support as u8 as f32);
    sink.put("g_retreated", state.has_retreated as u8 as f32);
    sink.put("g_attacked", attacked as u8 as f32);
    sink.put("g_end_pending", state.end_turn_pending as u8 as f32);
    sink.put("g_stack", (!state.move_generation_stack.is_empty()) as u8 as f32);
    sink.put("g_stadium", state.active_stadium.is_some() as u8 as f32);
    sink.put("g_stadium_mine", (state.active_stadium_owner == Some(myself)) as u8 as f32);
    sink.put("g_setup", state.setup_opponent_hidden as u8 as f32);

    // km's own terms, its clocks and its score: a learned model can always fall back on them.
    let clock = |c: f64| (c.min(30.0) / 10.0) as f32;
    sink.put("k_pokemon_value_me", (parts.pokemon_value[0] / 500.0) as f32);
    sink.put("k_pokemon_value_op", (parts.pokemon_value[1] / 500.0) as f32);
    sink.put("k_online_me", parts.online[0] as f32);
    sink.put("k_online_op", parts.online[1] as f32);
    sink.put("k_safety_me", (parts.safety[0] / 100.0) as f32);
    sink.put("k_safety_op", (parts.safety[1] / 100.0) as f32);
    sink.put("k_clock_lose", clock(parts.clock[0]));
    sink.put("k_clock_win", clock(parts.clock[1]));
    sink.put("k_clock_diff", clock(parts.clock[0]) - clock(parts.clock[1]));
    sink.put("k_fuel_me", (parts.fuel[0] / 100.0) as f32);
    sink.put("k_fuel_op", (parts.fuel[1] / 100.0) as f32);
    sink.put("k_online_count_me", (parts.online_count[0] / 4.0) as f32);
    sink.put("k_online_count_op", (parts.online_count[1] / 4.0) as f32);
    sink.put("k_distance_me", (parts.energy_distance[0] / 8.0) as f32);
    sink.put("k_distance_op", (parts.energy_distance[1] / 8.0) as f32);
    // Scales km's score so its 10,000 for a point and its hundreds for everything else both show.
    sink.put("k_score", (parts.score / 1000.0).asinh() as f32);
    sink.put("k_score_small", (parts.score / 1000.0).clamp(-3.0, 3.0) as f32);
    parts.score
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{card_ids::CardId, models::PlayedCard, test_support::get_test_game_with_board};

    /// Both next-turn protections switch the same input on, for either side; without one it stays off.
    #[test]
    fn both_damage_preventions_are_read() {
        for effect in [None, Some(CardEffect::PreventAllDamageAndEffects), Some(CardEffect::PreventAllDamageFromAttacks)] {
            for owner in 0..2 {
                let game = get_test_game_with_board(
                    vec![PlayedCard::from_id(CardId::A4131Chansey)],
                    vec![PlayedCard::from_id(CardId::A4131Chansey)],
                );
                let mut state = game.get_state_clone();
                if let Some(effect) = effect.clone() {
                    state.in_play_pokemon[owner][0].as_mut().expect("an Active").add_effect(effect, 1);
                }
                let names = vn_feature_names(&state, 0);
                let mut values = [0.0f32; VN_NUM_FEATURES];
                vn_features(&state, 0, &mut values);
                let on = names.iter().zip(values).filter(|(name, v)| name.ends_with("a_prevent_all") && *v == 1.0).count();
                assert_eq!(on, effect.is_some() as usize, "{effect:?} on side {owner}");
            }
        }
    }
}
