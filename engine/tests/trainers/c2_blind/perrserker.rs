//! Galarian Perrserker ex, Scritch-Scratch Nails ([M][C], 70): "Flip 2 coins. For each heads,
//! discard a random Energy from your opponent's Active Pokémon."

use deckgym::{
    actions::{Action, SimpleAction},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{EnergyType, PlayedCard},
    test_support::{attack_action, get_initialized_game_with_board, play_trainer, trainer_from_id},
    Game, State,
};

const PERRSERKERS: [CardId; 3] = [
    CardId::C2070GalarianPerrserkerEx,
    CardId::C2104GalarianPerrserkerEx,
    CardId::C2113GalarianPerrserkerEx,
];
const PERRSERKER: CardId = PERRSERKERS[0];

/// Player 0's `perrserker` with [M][R] faces `theirs`. A Benched Bulbasaur with Energy sits behind
/// it, and the discard piles are empty.
fn game_against(seed: u64, perrserker: CardId, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mine = vec![
        PlayedCard::from_id(perrserker).with_energy(vec![EnergyType::Metal, EnergyType::Fire]),
        PlayedCard::from_id(CardId::A1001Bulbasaur).with_energy(vec![EnergyType::Grass]),
    ];
    let mut game = get_initialized_game_with_board(seed, 0, 3, mine, theirs);
    let mut state = game.get_state_clone();
    state.hands = [vec![], vec![]];
    state.discard_energies = [vec![], vec![]];
    game.set_state(state);
    game
}

/// 250 HP, not weak to [M].
fn wailord(energy: &[EnergyType]) -> PlayedCard {
    PlayedCard::from_id(CardId::B4037WailordEx).with_energy(energy.to_vec())
}

fn attack(game: &mut Game<'static>, perrserker: CardId) {
    game.apply_action(&Action {
        actor: 0,
        action: attack_action(perrserker, 0),
        is_stack: false,
    });
    game.play_until_stable();
}

/// The state after Scritch-Scratch Nails hits a Wailord ex holding `energy`.
fn after_nails(seed: u64, energy: &[EnergyType]) -> State {
    let mut game = game_against(seed, PERRSERKER, vec![wailord(energy)]);
    attack(&mut game, PERRSERKER);
    game.get_state_clone()
}

fn sorted(energy: &[EnergyType]) -> Vec<EnergyType> {
    let mut energy = energy.to_vec();
    energy.sort();
    energy
}

/// The 70 damage is there on any flips, every discarded Energy goes from the Active Pokémon to its
/// owner's discard pile, and no other Energy is touched.
fn assert_only_the_defender_lost_energy(state: &State, energy: &[EnergyType], case: &str) {
    let defender = state.get_active(1);
    assert_eq!(defender.get_remaining_hp(), 250 - 70, "{case}");
    let mut all = defender.attached_energy.clone();
    all.extend(&state.discard_energies[1]);
    assert_eq!(sorted(&all), sorted(energy), "{case}");

    assert_eq!(
        state.get_active(0).attached_energy,
        vec![EnergyType::Metal, EnergyType::Fire],
        "{case}"
    );
    let own_bench = state.in_play_pokemon[0][1].as_ref().unwrap();
    assert_eq!(own_bench.attached_energy, vec![EnergyType::Grass], "{case}");
    assert!(state.discard_energies[0].is_empty(), "{case}");
}

/// How often 0, 1 and 2 Energy were discarded over seeds 0..400, with `energy` attached.
fn discard_counts(energy: &[EnergyType]) -> [usize; 3] {
    let mut counts = [0; 3];
    for seed in 0..400 {
        let state = after_nails(seed, energy);
        assert_only_the_defender_lost_energy(&state, energy, &format!("seed {seed}"));
        counts[state.discard_energies[1].len()] += 1;
    }
    counts
}

/// 400 seeds at 1/4 and 1/2 average 100 and 200; the margin is over 4 standard deviations.
fn assert_about(count: usize, expected: usize) {
    assert!(
        count.abs_diff(expected) <= 45,
        "{count} times, expected about {expected}"
    );
}

#[test]
fn two_coins_discard_zero_one_or_two_energy() {
    for energy in [
        vec![EnergyType::Water; 2],
        vec![EnergyType::Water, EnergyType::Fire, EnergyType::Lightning],
    ] {
        let [none, one, two] = discard_counts(&energy);
        assert_about(none, 100);
        assert_about(one, 200);
        assert_about(two, 100);
    }
}

/// With 1 Energy attached, 1 heads and 2 heads both discard just that one.
#[test]
fn two_heads_with_one_energy_attached_discard_only_that_one() {
    let [none, one, two] = discard_counts(&[EnergyType::Water]);
    assert_about(none, 100);
    assert_about(one, 300);
    assert_eq!(two, 0);
}

#[test]
fn any_flips_with_no_energy_attached_just_do_the_damage() {
    assert_eq!(discard_counts(&[]), [400, 0, 0]);
}

/// Each attached Energy is equally likely, not each type: 1 [R] among 3 [W] is the single Energy
/// discarded 1 time in 4.
#[test]
fn the_discarded_energy_is_random_among_the_attached_ones() {
    let energy = [
        EnergyType::Water,
        EnergyType::Water,
        EnergyType::Water,
        EnergyType::Fire,
    ];
    let mut singles = 0;
    let mut fire = 0;
    for seed in 0..800 {
        let discarded = after_nails(seed, &energy).discard_energies[1].clone();
        if discarded.len() == 1 {
            singles += 1;
            fire += usize::from(discarded[0] == EnergyType::Fire);
        }
    }
    // About 400 single discards, and 100 of them [R] (standard deviation under 9).
    assert!((340..=460).contains(&singles), "{singles} single discards");
    assert!(
        (60..=140).contains(&fire),
        "[R] was {fire} of {singles} single discards"
    );
}

/// Will makes the first of the two coins heads, so at least 1 Energy always goes.
#[test]
fn will_makes_the_first_coin_heads() {
    let will = CardId::A4156Will;
    let mut seen = [0; 3];
    for seed in 0..60 {
        for energy in [vec![EnergyType::Water; 3], vec![EnergyType::Water]] {
            let mut game = game_against(seed, PERRSERKER, vec![wailord(&energy)]);
            let mut state = game.get_state_clone();
            state.hands[0] = vec![get_card_by_enum(will)];
            game.set_state(state);
            play_trainer(&mut game, 0, trainer_from_id(will));
            attack(&mut game, PERRSERKER);

            let state = game.get_state_clone();
            assert_only_the_defender_lost_energy(&state, &energy, &format!("seed {seed}"));
            let discarded = state.discard_energies[1].len();
            if energy.len() == 1 {
                assert_eq!(discarded, 1, "seed {seed}");
            } else {
                seen[discarded] += 1;
            }
        }
    }
    assert_eq!(seen[0], 0);
    assert!(seen[1] > 0 && seen[2] > 0, "{seen:?}");
}

#[test]
fn every_printing_spares_the_opponents_bench() {
    for id in PERRSERKERS {
        let mut discards = 0;
        for seed in 0..30 {
            let theirs = vec![
                wailord(&[EnergyType::Water]),
                wailord(&[EnergyType::Water, EnergyType::Fire]),
            ];
            let mut game = game_against(seed, id, theirs);
            attack(&mut game, id);
            let state = game.get_state_clone();
            assert_only_the_defender_lost_energy(
                &state,
                &[EnergyType::Water],
                &format!("{id:?}, seed {seed}"),
            );
            let benched = state.in_play_pokemon[1][1].as_ref().unwrap();
            assert_eq!(benched.get_remaining_hp(), 250);
            assert_eq!(
                benched.attached_energy,
                vec![EnergyType::Water, EnergyType::Fire]
            );
            discards += state.discard_energies[1].len();
        }
        assert!(discards > 0, "{id:?}");
    }
}

/// When the 70 damage is a Knock Out, the defender's Energy is in the discard pile exactly once
/// whatever the coins say, and the Pokémon that comes up keeps its own.
#[test]
fn a_knock_out_discards_the_defenders_energy_once() {
    for seed in 0..40 {
        let theirs = vec![
            PlayedCard::from_id(CardId::A1001Bulbasaur)
                .with_energy(vec![EnergyType::Grass, EnergyType::Fire]),
            wailord(&[EnergyType::Water, EnergyType::Water]),
        ];
        let mut game = game_against(seed, PERRSERKER, theirs);
        attack(&mut game, PERRSERKER);
        let state = game.get_state_clone();
        assert_eq!(state.points, [1, 0], "seed {seed}");
        assert_eq!(
            sorted(&state.discard_energies[1]),
            sorted(&[EnergyType::Grass, EnergyType::Fire]),
            "seed {seed}"
        );
        let promoted = state.get_active(1);
        assert_eq!(promoted.get_name(), "Wailord ex", "seed {seed}");
        assert_eq!(promoted.get_remaining_hp(), 250, "seed {seed}");
        assert_eq!(
            promoted.attached_energy,
            vec![EnergyType::Water; 2],
            "seed {seed}"
        );
    }
}

/// Clear Veil: "Prevent all effects of attacks used by your opponent's Pokémon done to the Pokémon
/// this card is attached to." The damage still lands.
#[test]
fn clear_veil_keeps_the_energy_but_not_the_hp() {
    let energy = [EnergyType::Water; 2];
    for seed in 0..40 {
        let holder = wailord(&energy).with_tool(get_card_by_enum(CardId::B4149ClearVeil));
        let mut game = game_against(seed, PERRSERKER, vec![holder]);
        attack(&mut game, PERRSERKER);
        let state = game.get_state_clone();
        assert_eq!(state.get_active(1).attached_energy, energy, "seed {seed}");
        assert_eq!(state.get_active(1).get_remaining_hp(), 250 - 70);
        assert!(state.discard_energies[1].is_empty(), "seed {seed}");
    }
}

/// The cost is one [M] and one Energy of any type.
#[test]
fn the_attack_needs_a_metal_and_one_more_energy() {
    for id in PERRSERKERS {
        for (energy, usable) in [
            (vec![], false),
            (vec![EnergyType::Metal], false),
            (vec![EnergyType::Fire; 2], false),
            (vec![EnergyType::Metal, EnergyType::Fire], true),
            (vec![EnergyType::Metal; 2], true),
        ] {
            let mut game = game_against(0, id, vec![wailord(&[EnergyType::Water])]);
            let mut state = game.get_state_clone();
            state.in_play_pokemon[0][0]
                .as_mut()
                .unwrap()
                .attached_energy = energy.clone();
            game.set_state(state);
            let (_, actions) = game.get_state_clone().generate_possible_actions();
            let nails: SimpleAction = attack_action(id, 0);
            assert_eq!(
                actions.iter().any(|action| action.action == nails),
                usable,
                "{id:?} with {energy:?}"
            );
        }
    }
}
