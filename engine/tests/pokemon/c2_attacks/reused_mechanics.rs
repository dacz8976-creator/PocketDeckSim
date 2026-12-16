//! Cards whose attacks map to mechanics older cards already use.
use super::*;

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(
        &[
            (CardId::C2003Bellossom, &[Grass, Grass]),
            (CardId::C2089Bellossom, &[Grass, Grass]),
            (CardId::C2013Braixen, &[Fire, Fire]),
            (CardId::C2091Braixen, &[Fire, Fire]),
            (CardId::C2014MegaDelphoxEx, &[Fire, Fire, Water]),
            (CardId::C2100MegaDelphoxEx, &[Fire, Fire, Water]),
            (CardId::C2109MegaDelphoxEx, &[Fire, Fire, Water]),
            (CardId::C2022Lapras, &[Water, Water]),
            (CardId::C2025PiplupEx, &[Water]),
            (CardId::C2102PiplupEx, &[Water]),
            (CardId::C2111PiplupEx, &[Water]),
            (CardId::C2131PiplupEx, &[Water]),
            (CardId::C2032Lanturn, &[Lightning, Fire, Fire]),
            (CardId::C2050Machop, &[Fighting]),
            (CardId::C2070GalarianPerrserkerEx, &[Metal, Fire]),
            (CardId::C2104GalarianPerrserkerEx, &[Metal, Fire]),
            (CardId::C2113GalarianPerrserkerEx, &[Metal, Fire]),
            (CardId::C2075Dragapult, &[Fire, Psychic, Water]),
            (CardId::C2097Dragapult, &[Fire, Psychic, Water]),
            (CardId::PC017MegaVictreebelEx, &[Grass, Grass]),
            (CardId::C2065Bisharp, &[Darkness, Fire]),
            (CardId::C2066Kingambit, &[Darkness, Fire, Fire]),
        ],
        false,
    );
}

/// Whether Weakness counts on the Active Pokémon is open, and the card says so.
#[test]
fn hoopa_names_its_open_rule() {
    let id = CardId::C2047Hoopa;
    assert_printings(&[(id, &[Psychic, Psychic, Psychic])], true);
    assert!(implementation_limitations(id)[0].contains("Weakness"));
}

// Bellossom, Petal Blizzard: "This attack does 40 damage to each of your opponent's Pokémon."

/// Weakness counts on the Active Pokémon only, and the attacker's side is untouched.
#[test]
fn petal_blizzard_hits_each_opposing_pokemon_for_40() {
    for id in [CardId::C2003Bellossom, CardId::C2089Bellossom] {
        let ours = vec![ready(id, &[Grass, Grass]), bulbasaur()];
        let mut game = game_of(0, ours, vec![sandslash(), sandslash(), snorlax()]);
        attack(&mut game, id);
        assert_eq!(
            [hp(&game, 1, 0), hp(&game, 1, 1), hp(&game, 1, 2)],
            [40, 60, 110],
            "{id:?}"
        );
        assert_eq!([hp(&game, 0, 0), hp(&game, 0, 1)], [130, 70], "{id:?}");
    }
}

// Braixen, Alluring Fireball: "Switch in 1 of your opponent's Benched Pokémon to the Active Spot. If
// you do, this attack does 40 damage to the new Active Pokémon."

#[test]
fn alluring_fireball_hits_the_pokemon_the_attacker_switches_in() {
    for id in [CardId::C2013Braixen, CardId::C2091Braixen] {
        for (pick, remaining) in [(1, 70 - 40 - 20), (2, 100 - 40)] {
            let mut game = game_of(
                0,
                vec![ready(id, &[Fire, Fire])],
                vec![wailord(), bulbasaur(), sandslash()],
            );
            attack(&mut game, id);
            let offered = choices(&game);
            let activate = |in_play_idx| SimpleAction::Activate {
                player: 1,
                in_play_idx,
            };
            assert_eq!(offered.len(), 2);
            assert!(offered
                .iter()
                .any(|choice| choice.action == activate(3 - pick)));
            let choice = offered
                .iter()
                .find(|choice| choice.action == activate(pick))
                .unwrap();
            game.apply_action(choice);
            game.play_until_stable();

            assert_eq!(hp(&game, 1, 0), remaining, "{id:?}, {pick}");
            assert_eq!(hp(&game, 1, pick), 250, "the old Active Pokémon is unhurt");
        }
    }
}

#[test]
fn alluring_fireball_with_no_benched_pokemon_does_nothing() {
    let id = CardId::C2013Braixen;
    let mut game = game_of(0, vec![ready(id, &[Fire, Fire])], vec![bulbasaur()]);
    attack(&mut game, id);
    game.play_until_stable();
    assert_eq!(hp(&game, 1, 0), 70);
}

// Mega Delphox ex, Mystic Flare (110): "Your opponent's Active Pokémon is now Burned and Confused."

#[test]
fn mystic_flare_burns_and_confuses_the_active_pokemon() {
    for id in [
        CardId::C2014MegaDelphoxEx,
        CardId::C2100MegaDelphoxEx,
        CardId::C2109MegaDelphoxEx,
    ] {
        let mut game = game_of(
            0,
            vec![ready(id, &[Fire, Fire, Water])],
            vec![wailord(), snorlax()],
        );
        attack(&mut game, id);
        let state = game.get_state_clone();
        let defender = state.get_active(1);
        assert_eq!(defender.get_remaining_hp(), 250 - 110, "{id:?}");
        assert!(defender.is_burned() && defender.is_confused(), "{id:?}");
        assert!(!defender.is_poisoned() && !defender.is_asleep() && !defender.is_paralyzed());
        assert_eq!(hp(&game, 1, 1), 150);
        assert!(!state.get_active(0).is_burned() && !state.get_active(0).is_confused());
    }
}

// Lapras, Tornado Shot (40): "Discard a [W] Energy from this Pokémon, and this attack also does 30
// damage to 1 of your opponent's Benched Pokémon."

#[test]
fn tornado_shot_discards_a_water_energy_and_hits_one_chosen_benched_pokemon() {
    let id = CardId::C2022Lapras;
    for pick in [1, 2] {
        let mut game = game_of(
            0,
            vec![ready(id, &[Water, Fire, Water])],
            // Charmander is weak to [W], which doesn't count on the Bench.
            vec![
                wailord(),
                PlayedCard::from_id(CardId::A1033Charmander),
                snorlax(),
            ],
        );
        attack(&mut game, id);
        let offered = choices(&game);
        assert_eq!(offered.len(), 2);
        let targets = vec![(40, 1, 0), (30, 1, pick)];
        let choice = offered
            .iter()
            .find(|choice| {
                matches!(&choice.action, SimpleAction::ApplyDamage { targets: t, .. } if *t == targets)
            })
            .expect("each Benched Pokémon should be offered");
        game.apply_action(choice);
        let expected = if pick == 1 {
            [210, 30, 150]
        } else {
            [210, 60, 120]
        };
        assert_eq!(
            [hp(&game, 1, 0), hp(&game, 1, 1), hp(&game, 1, 2)],
            expected
        );
        assert_eq!(energy(&game, 0, 0).len(), 2);
        assert_eq!(
            energy(&game, 0, 0).iter().filter(|e| **e == Water).count(),
            1
        );
        assert_eq!(game.get_state_clone().discard_energies[0], vec![Water]);
    }
}

#[test]
fn tornado_shot_with_no_benched_target_still_does_40_and_discards() {
    let id = CardId::C2022Lapras;
    let mut game = game_of(0, vec![ready(id, &[Water, Water])], vec![wailord()]);
    attack(&mut game, id);
    game.play_until_stable();
    assert_eq!(hp(&game, 1, 0), 210);
    assert_eq!(energy(&game, 0, 0), vec![Water]);
}

// Piplup ex, Bratty Bubble (40): "Take a [W] Energy from your Energy Zone and attach it to 1 of your
// Benched Pokémon."

/// Any Benched Pokémon, whatever its type, and never the attacker. The turn's own Energy is not used.
#[test]
fn bratty_bubble_attaches_a_water_energy_to_a_chosen_benched_pokemon() {
    for id in [
        CardId::C2025PiplupEx,
        CardId::C2102PiplupEx,
        CardId::C2111PiplupEx,
        CardId::C2131PiplupEx,
    ] {
        for pick in [1, 2] {
            let ours = vec![
                ready(id, &[Water]),
                bulbasaur(),
                PlayedCard::from_id(CardId::C2022Lapras),
            ];
            let mut game = game_of(0, ours, vec![wailord()]);
            let zone = game.get_state_clone().energy_zone[0].current;
            attack(&mut game, id);
            let offered = choices(&game);
            let attach = |in_play_idx| SimpleAction::Attach {
                attachments: vec![(1, Water, in_play_idx)],
                is_turn_energy: false,
            };
            assert_eq!(offered.len(), 2, "{id:?}");
            let choice = offered
                .iter()
                .find(|choice| choice.action == attach(pick))
                .unwrap();
            game.apply_action(choice);

            assert_eq!(hp(&game, 1, 0), 250 - 40);
            assert_eq!(energy(&game, 0, pick), vec![Water]);
            assert!(energy(&game, 0, 3 - pick).is_empty());
            assert_eq!(energy(&game, 0, 0), vec![Water]);
            assert_eq!(game.get_state_clone().energy_zone[0].current, zone);
        }
    }
}

#[test]
fn bratty_bubble_with_no_bench_just_does_its_damage() {
    let id = CardId::C2025PiplupEx;
    let mut game = game_of(0, vec![ready(id, &[Water])], vec![wailord()]);
    attack(&mut game, id);
    game.play_until_stable();
    assert_eq!(hp(&game, 1, 0), 210);
    assert_eq!(energy(&game, 0, 0), vec![Water]);
}

// Lanturn, Aqua Spark (60): "If this Pokémon has any [W] Energy attached, this attack does 60 more
// damage."

#[test]
fn aqua_spark_does_60_more_once_with_any_water_energy() {
    let id = CardId::C2032Lanturn;
    for (attached, damage) in [
        (vec![Lightning, Lightning, Fire], 60),
        (vec![Lightning, Water, Fire], 120),
        (vec![Lightning, Water, Water, Water], 120),
    ] {
        // Snorlax is not weak to [L]. A [W] Energy on the Bench doesn't count.
        let ours = vec![ready(id, &attached), ready(CardId::C2022Lapras, &[Water])];
        let mut game = game_of(0, ours, vec![snorlax()]);
        attack(&mut game, id);
        assert_eq!(150 - hp(&game, 1, 0), damage, "{attached:?}");
    }
}

// Hoopa, Devilish Hands: "1 of your opponent's Pokémon is chosen at random 6 times. For each time a
// Pokémon was chosen, do 20 damage to it."

fn hoopa() -> PlayedCard {
    ready(CardId::C2047Hoopa, &[Psychic; 3])
}

/// With 4 opposing Pokémon there are 84 ways to split 6 hits. Every one does 120 in all, each
/// Pokémon is hit by a binomial(6, 1/4) number of them, and nothing of the attacker's is hit.
#[test]
fn devilish_hands_forecast_spreads_six_hits_of_20_evenly() {
    let game = game_of(
        0,
        vec![hoopa(), snorlax()],
        vec![wailord(), wailord(), wailord(), wailord()],
    );
    let state = game.get_state_clone();
    let branches = forecast(&state, &use_attack(CardId::C2047Hoopa));
    assert_eq!(branches.len(), 84);
    for (_, after) in &branches {
        let damage: u32 = (0..4).map(|idx| 250 - hp_in(after, 1, idx)).sum();
        assert_eq!(damage, 120);
        assert_eq!([hp_in(after, 0, 0), hp_in(after, 0, 1)], [120, 150]);
    }
    let ways = [1.0, 6.0, 15.0, 20.0, 15.0, 6.0, 1.0];
    for idx in 0..4 {
        for hits in 0..=6u32 {
            let expected = ways[hits as usize] * 3f64.powi(6 - hits as i32) / 4f64.powi(6);
            let actual = chance(&branches, |after| 250 - hp_in(after, 1, idx) == 20 * hits);
            assert_close(actual, expected, &format!("{hits} hits on {idx}"));
        }
    }
}

#[test]
fn devilish_hands_played_out_stays_within_its_forecast() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..30 {
        let mut game = game_of(seed, vec![hoopa()], vec![wailord(), wailord()]);
        attack(&mut game, CardId::C2047Hoopa);
        let damage = [250 - hp(&game, 1, 0), 250 - hp(&game, 1, 1)];
        assert_eq!(damage[0] + damage[1], 120, "seed {seed}");
        assert_eq!(damage[0] % 20, 0);
        seen.insert(damage[0]);
    }
    assert!(seen.len() >= 3, "{seen:?}");
}

/// The open rule keeps the engine's reading for this wording: the hits on one Pokémon are added up
/// and Weakness is counted once, on the Active Pokémon only. Machamp: 150 HP, weak to [P].
#[test]
fn devilish_hands_counts_weakness_once_on_the_active_pokemon() {
    let machamp = || PlayedCard::from_id(CardId::C2052Machamp);
    let game = game_of(0, vec![hoopa()], vec![machamp()]);
    let branches = forecast(&game.get_state_clone(), &use_attack(CardId::C2047Hoopa));
    assert_eq!(branches.len(), 1);
    assert_eq!(hp_in(&branches[0].1, 1, 0), 150 - 120 - 20);

    let game = game_of(0, vec![hoopa()], vec![machamp(), machamp()]);
    for (_, after) in forecast(&game.get_state_clone(), &use_attack(CardId::C2047Hoopa)) {
        let benched = 150 - hp_in(&after, 1, 1);
        let active = if benched == 120 {
            0
        } else {
            120 - benched + 20
        };
        assert_eq!(150 - hp_in(&after, 1, 0), active, "{benched} on the Bench");
    }
}

// Machop, Training: "Take a [F] Energy from your Energy Zone and attach it to this Pokémon."

#[test]
fn training_attaches_a_fighting_energy_to_machop() {
    let id = CardId::C2050Machop;
    let mut game = game_of(
        0,
        vec![ready(id, &[Fighting]), bulbasaur()],
        vec![wailord()],
    );
    let zone = game.get_state_clone().energy_zone[0].current;
    attack(&mut game, id);
    game.play_until_stable();
    assert_eq!(energy(&game, 0, 0), vec![Fighting, Fighting]);
    assert!(energy(&game, 0, 1).is_empty());
    assert_eq!(hp(&game, 1, 0), 250);
    assert_eq!(game.get_state_clone().energy_zone[0].current, zone);
}

// Galarian Perrserker ex, Scritch-Scratch Nails (70): "Flip 2 coins. For each heads, discard a random
// Energy from your opponent's Active Pokémon."

const PERRSERKERS: [CardId; 3] = [
    CardId::C2070GalarianPerrserkerEx,
    CardId::C2104GalarianPerrserkerEx,
    CardId::C2113GalarianPerrserkerEx,
];

/// 70 on any flips (the text has no "does nothing"), and each attached Energy is equally likely.
#[test]
fn scritch_scratch_nails_discards_one_random_energy_for_each_heads() {
    for id in PERRSERKERS {
        let theirs = vec![
            wailord().with_energy(vec![Water, Water, Water, Fire]),
            wailord().with_energy(vec![Grass]),
        ];
        let game = game_of(0, vec![ready(id, &[Metal, Fire])], theirs);
        let branches = forecast(&game.get_state_clone(), &use_attack(id));
        for (_, after) in &branches {
            assert_eq!(hp_in(after, 1, 0), 250 - 70);
            let attached = &after.get_active(1).attached_energy;
            assert_eq!(attached.len() + after.discard_energies[1].len(), 4);
            assert_eq!(after.get_active(0).attached_energy, vec![Metal, Fire]);
            assert_eq!(
                after.in_play_pokemon[1][1]
                    .as_ref()
                    .unwrap()
                    .attached_energy,
                vec![Grass]
            );
        }
        let discards = |count: usize, fire: bool| {
            chance(&branches, |after| {
                let pile = &after.discard_energies[1];
                pile.len() == count && pile.contains(&Fire) == fire
            })
        };
        assert_close(discards(0, false), 0.25, "two tails");
        assert_close(discards(1, true), 0.5 * 0.25, "one heads, [R]");
        assert_close(discards(1, false), 0.5 * 0.75, "one heads, [W]");
        assert_close(discards(2, true), 0.25 * 0.5, "two heads, [R] among them");
        assert_close(discards(2, false), 0.25 * 0.5, "two heads, both [W]");
    }
}

/// Two heads can only discard what is there.
#[test]
fn scritch_scratch_nails_with_one_or_no_energy_to_discard() {
    for (attached, chance_of_none) in [(vec![Water], 0.25), (vec![], 1.0)] {
        let theirs = vec![wailord().with_energy(attached)];
        let game = game_of(0, vec![ready(PERRSERKERS[0], &[Metal, Fire])], theirs);
        let branches = forecast(&game.get_state_clone(), &use_attack(PERRSERKERS[0]));
        let none = chance(&branches, |after| after.discard_energies[1].is_empty());
        assert_close(none, chance_of_none, "nothing discarded");
        assert!(branches
            .iter()
            .all(|(_, after)| after.discard_energies[1].len() <= 1));
        assert!(branches.iter().all(|(_, after)| hp_in(after, 1, 0) == 180));
    }
}

// Dragapult, Dragon Darts: "This attack does 60 damage to 2 of your opponent's Pokémon."

const DRAGAPULTS: [CardId; 2] = [CardId::C2075Dragapult, CardId::C2097Dragapult];

/// Two different Pokémon of the attacker's choice, Active or Benched; no Energy is discarded.
#[test]
fn dragon_darts_does_60_to_each_of_two_chosen_pokemon() {
    for id in DRAGAPULTS {
        for (first, second) in [(0, 1), (0, 2), (1, 2)] {
            let mut game = game_of(
                0,
                vec![ready(id, &[Fire, Psychic, Water])],
                vec![wailord(), snorlax(), sandslash()],
            );
            attack(&mut game, id);
            let offered = choices(&game);
            assert_eq!(offered.len(), 3, "{id:?}");
            let pair = vec![(60, 1, first), (60, 1, second)];
            let choice = offered
                .iter()
                .find(|choice| {
                    matches!(&choice.action, SimpleAction::ApplyDamage { targets, .. } if *targets == pair)
                })
                .expect("every pair should be offered");
            game.apply_action(choice);
            for (idx, full) in [(0, 250), (1, 150), (2, 100)] {
                let damage = if idx == first || idx == second { 60 } else { 0 };
                assert_eq!(hp(&game, 1, idx), full - damage, "{id:?}, {idx}");
            }
            assert_eq!(energy(&game, 0, 0), vec![Fire, Psychic, Water]);
            assert!(game.get_state_clone().discard_energies[0].is_empty());
        }
    }
}

#[test]
fn dragon_darts_hits_a_lone_pokemon_once() {
    let id = DRAGAPULTS[0];
    let mut game = game_of(0, vec![ready(id, &[Fire, Psychic, Water])], vec![wailord()]);
    attack(&mut game, id);
    game.play_until_stable();
    assert_eq!(hp(&game, 1, 0), 190);
}

// Mega Victreebel ex, Noxious Acid (80): "Your opponent's Active Pokémon is now Poisoned. Do 30 damage
// to this Pokémon instead of the usual amount for this Special Condition."

#[test]
fn noxious_acid_poisons_for_30_at_every_checkup() {
    let id = CardId::PC017MegaVictreebelEx;
    let mut game = game_of(
        0,
        vec![ready(id, &[Grass, Grass])],
        vec![wailord(), wailord()],
    );
    attack(&mut game, id);
    assert!(game.get_state_clone().get_active(1).is_poisoned());
    assert_eq!(hp(&game, 1, 0), 170);
    end_turn(&mut game, 0);
    assert_eq!(hp(&game, 1, 0), 140);
    end_turn(&mut game, 1);
    assert_eq!(hp(&game, 1, 0), 110);
    assert_eq!(hp(&game, 1, 1), 250);
    assert_eq!(hp(&game, 0, 0), 230);
}

// Bisharp (90) and Kingambit (130), Slashing Strike: "During your next turn, this Pokémon can't use
// Slashing Strike."

#[test]
fn slashing_strike_is_locked_for_the_next_turn_only() {
    for (id, damage) in [(CardId::C2065Bisharp, 90), (CardId::C2066Kingambit, 130)] {
        let mut game = game_of(0, vec![ready(id, &[Darkness; 3])], vec![wailord()]);
        attack(&mut game, id);
        assert_eq!(hp(&game, 1, 0), 250 - damage, "{id:?}");
        end_turn(&mut game, 0);
        end_turn(&mut game, 1);
        assert!(
            !is_offered(&game.get_state_clone(), &use_attack(id)),
            "{id:?}"
        );
        end_turn(&mut game, 0);
        end_turn(&mut game, 1);
        attack(&mut game, id);
    }
}

/// rules/04 §3: the effect is on "this Pokémon", and evolving ends it.
#[test]
fn kingambit_can_use_slashing_strike_the_turn_after_bisharp_did() {
    let (bisharp, kingambit) = (CardId::C2065Bisharp, CardId::C2066Kingambit);
    let mut game = game_of(0, vec![ready(bisharp, &[Darkness; 3])], vec![wailord()]);
    attack(&mut game, bisharp);
    end_turn(&mut game, 0);
    end_turn(&mut game, 1);
    edit(&mut game, |state| state.hands[0] = cards(&[kingambit]));
    act(
        &mut game,
        action_of(
            0,
            SimpleAction::Evolve {
                evolution: get_card_by_enum(kingambit),
                in_play_idx: 0,
                from_deck: false,
            },
        ),
    );
    attack(&mut game, kingambit);
    assert_eq!(hp(&game, 1, 0), 250 - 90 - 130);
}
