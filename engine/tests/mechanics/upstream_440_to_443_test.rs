//! The situations of upstream's fixes after #439 (#440, #441, #442, #443), checked in this fork.
use deckgym::{
    actions::{Action, SimpleAction},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{EnergyType, PlayedCard},
    test_support::{attack_action, get_initialized_game_with_board, trainer_from_id},
    Game, State,
};
use EnergyType::{Colorless, Darkness, Fire, Water};

fn mon(id: CardId) -> PlayedCard {
    PlayedCard::from_id(id)
}

fn act(game: &mut Game<'static>, actor: usize, action: SimpleAction) {
    game.apply_action(&Action {
        actor,
        action,
        is_stack: false,
    });
}

fn play(game: &mut Game<'static>, id: CardId) {
    let mut state = game.get_state_clone();
    state.hands[0] = vec![get_card_by_enum(id)];
    game.set_state(state);
    act(
        game,
        0,
        SimpleAction::Play {
            trainer_card: trainer_from_id(id),
        },
    );
}

fn energy_of(state: &State, player: usize, idx: usize) -> usize {
    state.in_play_pokemon[player][idx]
        .as_ref()
        .unwrap()
        .attached_energy
        .len()
}

/// #440. Swampert's Large Whirlpool: "Discard a random Energy from among the Energy attached to all
/// Pokémon (both yours and your opponent's)." Clear Veil and Crystal Body keep their holders' Energy.
#[test]
fn shielded_pokemon_keep_their_energy_from_a_random_discard_of_the_whole_board() {
    let mut lost_elsewhere = 0;
    for seed in 0..40 {
        let mut game = get_initialized_game_with_board(
            seed,
            1,
            3,
            vec![
                mon(CardId::A1202Chansey).with_energy(vec![Colorless; 2]),
                mon(CardId::A1202Chansey)
                    .with_energy(vec![Colorless; 2])
                    .with_tool(get_card_by_enum(CardId::B4149ClearVeil)),
                mon(CardId::A2034Regice).with_energy(vec![Water; 2]),
            ],
            vec![mon(CardId::B2035Swampert).with_energy(vec![Water; 3])],
        );
        act(&mut game, 1, attack_action(CardId::B2035Swampert, 0));
        game.play_until_stable();
        let state = game.get_state_clone();
        assert_eq!(energy_of(&state, 0, 1), 2, "Clear Veil, seed {seed}");
        assert_eq!(energy_of(&state, 0, 2), 2, "Crystal Body, seed {seed}");
        lost_elsewhere += usize::from(energy_of(&state, 0, 0) + energy_of(&state, 1, 0) < 5);
    }
    assert!(lost_elsewhere > 0);
}

/// #441. Misty and Sweet Honey: the Pokémon is chosen first, and the choice shows no coin.
#[test]
fn misty_and_sweet_honey_are_aimed_before_their_coins() {
    for (id, targets) in [(CardId::A1220Misty, 2), (CardId::C1119SweetHoney, 2)] {
        let mut first = None;
        for seed in 0..20 {
            let mut game = get_initialized_game_with_board(
                seed,
                0,
                3,
                vec![
                    mon(CardId::A1053Squirtle).with_remaining_hp(10),
                    mon(CardId::A1001Bulbasaur),
                    mon(CardId::A1074Staryu).with_remaining_hp(10),
                ],
                vec![mon(CardId::A1033Charmander)],
            );
            play(&mut game, id);
            let (_, choices) = game.get_state_clone().generate_possible_actions();
            assert_eq!(choices.len(), targets, "{id:?}: {choices:?}");
            let choices = format!("{choices:?}");
            assert_eq!(*first.get_or_insert(choices.clone()), choices, "{id:?}");
        }
    }
}

/// #441. Darkrai ex's Nightmare Aura works on a [D] Energy an effect attaches from the Energy Zone.
#[test]
fn nightmare_aura_works_on_an_effect_attachment() {
    for (energy, damage) in [(Darkness, 20), (Water, 0)] {
        let mut game = get_initialized_game_with_board(
            0,
            0,
            3,
            vec![mon(CardId::A2110DarkraiEx)],
            vec![mon(CardId::A1001Bulbasaur)],
        );
        act(
            &mut game,
            0,
            SimpleAction::Attach {
                attachments: vec![(1, energy, 0)],
                is_turn_energy: false,
            },
        );
        let hp = game.get_state_clone().get_active(1).get_remaining_hp();
        assert_eq!(hp, 70 - damage, "{energy:?}");
    }
}

/// #442. Froakie (60 HP, +20 from Starting Plains) with 70 damage evolves into Frogadier (70 HP, no
/// bonus), which is Knocked Out at once. Sudden Duplication must not be offered for the empty spot.
#[test]
fn an_evolution_that_is_knocked_out_at_once_offers_no_ability() {
    for benched in [false, true] {
        let froakie = mon(CardId::C1040Froakie);
        let slot = usize::from(benched);
        let mut board = vec![mon(CardId::A1001Bulbasaur); 2];
        board[slot] = froakie;
        let mut game = get_initialized_game_with_board(
            0,
            0,
            3,
            board,
            vec![mon(CardId::A1001Bulbasaur)],
        );
        play(&mut game, CardId::B2154StartingPlains);
        let mut state = game.get_state_clone();
        let frogadier = get_card_by_enum(CardId::C1041Frogadier);
        state.hands[0] = vec![frogadier.clone()];
        state.decks[0].cards = vec![get_card_by_enum(CardId::A1088Frogadier)];
        game.set_state(state);
        act(
            &mut game,
            1,
            SimpleAction::ApplyDamage {
                attacking_ref: (1, 0),
                targets: vec![(70, 0, slot)],
                is_from_active_attack: false,
            },
        );
        act(
            &mut game,
            0,
            SimpleAction::Evolve {
                evolution: frogadier,
                in_play_idx: slot,
                from_deck: false,
            },
        );
        let state = game.get_state_clone();
        assert!(state.in_play_pokemon[0][slot].is_none());
        assert_eq!(state.points, [0, 1]);
        // Every choice a player could be offered from here resolves.
        let (_, choices) = state.generate_possible_actions();
        assert!(
            !choices
                .iter()
                .any(|choice| matches!(choice.action, SimpleAction::UseAbility { .. })),
            "benched {benched}: {choices:?}"
        );
        for choice in &choices {
            game.apply_action(choice);
            game.set_state(state.clone());
        }
        game.play_until_stable();
        let state = game.get_state_clone();
        assert_eq!(state.get_active(0).get_name(), "Bulbasaur");
        assert_eq!(state.decks[0].cards.len(), 1);
    }
}

/// Attaches to a Benched Pokémon of player 0 among the offered choices.
fn attach(game: &mut Game<'static>, wanted: &[(u32, EnergyType, usize)]) {
    let (_, choices) = game.get_state_clone().generate_possible_actions();
    let choice = choices
        .iter()
        .find(|choice| {
            matches!(&choice.action, SimpleAction::Attach { attachments, .. }
                if attachments.as_slice() == wanted)
        })
        .unwrap_or_else(|| panic!("{wanted:?} is not offered: {choices:?}"))
        .clone();
    game.apply_action(&choice);
}

/// #443. Flareon's Assisting Heater Knocks Out the Active Pokémon, then attaches a [R] Energy to a
/// Benched Charizard: Flame Aura has nothing left to damage.
#[test]
fn flame_aura_after_the_attacks_own_knock_out_damages_nothing() {
    let mut game = get_initialized_game_with_board(
        0,
        0,
        3,
        vec![
            mon(CardId::A3b008Flareon).with_energy(vec![Fire; 2]),
            mon(CardId::C1018Charizard),
        ],
        vec![
            mon(CardId::A1001Bulbasaur).with_remaining_hp(40),
            mon(CardId::A1001Bulbasaur),
        ],
    );
    act(&mut game, 0, attack_action(CardId::A3b008Flareon, 0));
    attach(&mut game, &[(1, Fire, 1)]);
    game.play_until_stable();
    let state = game.get_state_clone();
    assert_eq!(energy_of(&state, 0, 1), 1);
    assert_eq!(state.points, [1, 0]);
    assert_eq!(state.get_active(1).get_remaining_hp(), 70);
}

/// The same empty Active Spot, reached without any attack damage: Moltres ex's Inferno Dance attaches
/// to two Charizard, and the first Flame Aura Knocks Out the Active Pokémon.
#[test]
fn a_second_flame_aura_after_the_first_one_knocked_out_the_active_damages_nothing() {
    let mut reached = false;
    for seed in 0..40 {
        let mut game = get_initialized_game_with_board(
            seed,
            0,
            3,
            vec![
                mon(CardId::A1047MoltresEx).with_energy(vec![Fire]),
                mon(CardId::C1018Charizard),
                mon(CardId::C1018Charizard),
            ],
            vec![
                mon(CardId::A1001Bulbasaur).with_remaining_hp(30),
                mon(CardId::A1001Bulbasaur),
            ],
        );
        act(&mut game, 0, attack_action(CardId::A1047MoltresEx, 0));
        let split = vec![(1, Fire, 1), (1, Fire, 2)];
        let (_, choices) = game.get_state_clone().generate_possible_actions();
        let offered = choices.iter().any(|choice| {
            matches!(&choice.action, SimpleAction::Attach { attachments, .. } if *attachments == split)
        });
        if !offered {
            continue;
        }
        reached = true;
        attach(&mut game, &split);
        game.play_until_stable();
        let state = game.get_state_clone();
        assert_eq!((energy_of(&state, 0, 1), energy_of(&state, 0, 2)), (1, 1));
        assert_eq!(state.points, [1, 0]);
        assert_eq!(state.get_active(1).get_remaining_hp(), 70);
    }
    assert!(reached, "two heads should come up");
}
