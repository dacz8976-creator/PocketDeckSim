//! Venomoth's Stinging Scales: "Once during your turn, you may use this Ability. Do 10 damage to each
//! of your opponent's Pokémon that has damage on it."
use super::*;

const VENOMOTHS: [CardId; 3] = [
    CardId::C2005Venomoth,
    CardId::C2118Venomoth,
    CardId::PC014Venomoth,
];

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(&VENOMOTHS.map(|id| (id, &[Fire, Water][..])), false);
}

fn venomoth() -> PlayedCard {
    PlayedCard::from_id(VENOMOTHS[0])
}

/// From the Active Spot or the Bench: 10 to every damaged opposing Pokémon, with no Weakness (Sandslash
/// is weak to [G]), and nothing to any other Pokémon.
#[test]
fn stinging_scales_hits_each_damaged_opposing_pokemon() {
    for id in VENOMOTHS {
        for idx in [0, 1] {
            let mut ours = vec![snorlax().with_damage(20), bulbasaur().with_damage(20)];
            ours[idx] = PlayedCard::from_id(id);
            let theirs = vec![
                sandslash().with_damage(20),
                bulbasaur(),
                snorlax().with_damage(10),
            ];
            let mut game = game_of(0, ours, theirs);
            let before = game.get_state_clone();
            assert_eq!(forecast(&before, &use_ability(0, idx)).len(), 1);
            act(&mut game, use_ability(0, idx));
            game.play_until_stable();
            let theirs = [0, 1, 2].map(|slot| hp(&game, 1, slot));
            assert_eq!(theirs, [70, 70, 130], "{id:?} at {idx}");
            for slot in [0, 1] {
                assert_eq!(hp(&game, 0, slot), hp_in(&before, 0, slot));
            }
            assert_eq!(game.get_state_clone().points, [0, 0]);
        }
    }
}

#[test]
fn stinging_scales_is_once_a_turn_for_each_venomoth() {
    let theirs = vec![snorlax().with_damage(10)];
    let mut game = game_of(0, vec![venomoth(), venomoth()], theirs);
    for idx in [0, 1] {
        act(&mut game, use_ability(0, idx));
        game.play_until_stable();
        assert!(!is_offered(&game.get_state_clone(), &use_ability(0, idx)));
    }
    assert_eq!(hp(&game, 1, 0), 120);
    end_turn(&mut game, 0);
    end_turn(&mut game, 1);
    assert!(is_offered(&game.get_state_clone(), &use_ability(0, 0)));
}

/// With no damage on any opposing Pokémon it can visibly do nothing, so it can't be used (rules/04
/// section 6). Damage on our own Pokémon doesn't count.
#[test]
fn stinging_scales_needs_a_damaged_opposing_pokemon() {
    let ours = vec![venomoth().with_damage(10), bulbasaur().with_damage(10)];
    let mut game = game_of(0, ours, vec![snorlax(), bulbasaur()]);
    assert!(!is_offered(&game.get_state_clone(), &use_ability(0, 0)));
    edit(&mut game, |state| {
        state.in_play_pokemon[1][1] = Some(bulbasaur().with_damage(10))
    });
    assert!(is_offered(&game.get_state_clone(), &use_ability(0, 0)));
}

/// It is an Ability's damage (rules/02 section 4): Protective Poncho stops it, on the Bench only. Heavy
/// Helmet and Disguise are about attacks, and Disguise isn't used up.
#[test]
fn stinging_scales_meets_only_protections_that_name_abilities() {
    let holding = |tool| snorlax().with_damage(10).with_tool(get_card_by_enum(tool));
    let theirs = vec![
        holding(CardId::B2147ProtectivePoncho),
        holding(CardId::B2147ProtectivePoncho),
        holding(CardId::B1219HeavyHelmet),
        PlayedCard::from_id(CardId::B2073MimikyuEx).with_damage(10),
    ];
    let mut game = game_of(0, vec![venomoth()], theirs);
    act(&mut game, use_ability(0, 0));
    game.play_until_stable();
    let theirs = [0, 1, 2, 3].map(|slot| hp(&game, 1, slot));
    assert_eq!(theirs, [130, 140, 130, 100]);
    let state = game.get_state_clone();
    let mimikyu = state.in_play_pokemon[1][3].as_ref().unwrap();
    assert!(!mimikyu.prevent_first_attack_damage_used);
}

/// Several Knock Outs at once each give their points, the Active Spot is filled, and the turn goes on.
#[test]
fn stinging_scales_can_knock_out_several_pokemon() {
    let theirs = vec![
        snorlax().with_remaining_hp(10),
        snorlax(),
        bulbasaur().with_remaining_hp(10),
    ];
    let mut game = game_of(0, vec![ready(VENOMOTHS[0], &[Fire, Water])], theirs);
    act(&mut game, use_ability(0, 0));
    game.play_until_stable();
    let state = game.get_state_clone();
    assert_eq!(state.points, [2, 0]);
    assert_eq!(state.enumerate_in_play_pokemon(1).count(), 1);
    assert_eq!(state.current_player, 0);
    assert_eq!(hp(&game, 1, 0), 150);
    attack(&mut game, VENOMOTHS[0]);
    assert_eq!(hp(&game, 1, 0), 100);
}

/// Budew's Prickly Powder takes the Active Venomoth's Ability, not the Benched one's. Alolan Muk's
/// Power of Alchemy is about Basic Pokémon.
#[test]
fn stinging_scales_is_gone_while_the_ability_is_switched_off() {
    let theirs = vec![
        PlayedCard::from_id(CardId::B3013Budew),
        PlayedCard::from_id(CardId::B2097AlolanMuk).with_damage(10),
    ];
    let mut game = game_of(0, vec![venomoth(), venomoth()], theirs);
    prickly_powder(&mut game);
    let state = game.get_state_clone();
    assert!(!is_offered(&state, &use_ability(0, 0)));
    assert!(is_offered(&state, &use_ability(0, 1)));
}
