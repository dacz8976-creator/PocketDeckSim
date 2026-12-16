//! Machamp's Goal-Saving Chop (100): "During your opponent's next turn, they can't get any points."
//! Player 0's Machamp uses it; player 1's next turn is the one it covers.
use super::*;
use deckgym::{models::StatusCondition, state::GameOutcome};

const MACHAMPS: [CardId; 2] = [CardId::C2052Machamp, CardId::C2095Machamp];
const COST: [EnergyType; 4] = [Fighting, Fighting, Fighting, Fire];

/// Whether a Checkup next to that turn counts as part of it is not filmed, and the card says so.
#[test]
fn every_printing_needs_its_printed_energy_and_names_its_open_rule() {
    assert_printings(&MACHAMPS.map(|id| (id, &COST[..])), true);
    for id in MACHAMPS {
        assert!(implementation_limitations(id)[0].contains("Checkup"));
    }
}

fn machamp(id: CardId, remaining_hp: u32) -> PlayedCard {
    ready(id, &COST).with_remaining_hp(remaining_hp)
}

/// Goal-Saving Chop does 120 to it (it is weak to [F]), which leaves 30 of its 150 HP.
fn attacking_snorlax() -> PlayedCard {
    ready(CardId::A1211Snorlax, &[Fire; 4])
}

/// Player 0 attacks with `attacker`, if any, and the turn goes to player 1.
fn pass(game: &mut Game<'static>, attacker: Option<CardId>) {
    if let Some(id) = attacker {
        attack(game, id);
        game.play_until_stable();
    }
    end_turn(game, 0);
    assert_eq!(game.get_state_clone().current_player, 1);
}

/// Player 1's turn after Machamp (10 HP left), in front of a Benched Bulbasaur and a Benched Wailord
/// ex (10 HP left each), used Goal-Saving Chop on `theirs` or, without `chop`, only ended the turn.
fn their_turn(id: CardId, chop: bool, theirs: Vec<PlayedCard>) -> Game<'static> {
    let ours = vec![
        machamp(id, 10),
        bulbasaur().with_remaining_hp(10),
        wailord().with_remaining_hp(10),
    ];
    let mut game = game_of(0, ours, theirs);
    pass(&mut game, chop.then_some(id));
    game
}

fn attack_back(game: &mut Game<'static>, id: CardId) {
    act(game, action_of(1, attack_action(id, 0)));
    game.play_until_stable();
}

fn points(game: &Game<'static>) -> [u8; 2] {
    game.get_state_clone().points
}

#[test]
fn goal_saving_chop_does_its_damage() {
    for id in MACHAMPS {
        let mut game = game_of(0, vec![machamp(id, 150)], vec![wailord()]);
        attack(&mut game, id);
        assert_eq!(hp(&game, 1, 0), 150);
    }
}

#[test]
fn a_knock_out_by_their_attack_gives_no_point() {
    for id in MACHAMPS {
        for (chop, expected) in [(false, 1), (true, 0)] {
            let mut game = their_turn(id, chop, vec![attacking_snorlax(), bulbasaur()]);
            attack_back(&mut game, CardId::A1211Snorlax);
            let state = game.get_state_clone();
            assert_eq!(state.enumerate_in_play_pokemon(0).count(), 2);
            assert_eq!(state.points, [0, expected], "{id:?} chop {chop}");
            assert_eq!(state.winner, None);
        }
    }
}

/// Greninja's Water Shuriken is an Ability, and a Pokémon ex is worth 2 points.
#[test]
fn a_knock_out_by_their_ability_gives_no_points() {
    for (chop, expected) in [(false, [1, 2]), (true, [0, 0])] {
        for target in [1, 2] {
            let theirs = vec![snorlax(), PlayedCard::from_id(CardId::A1089Greninja)];
            let mut game = their_turn(MACHAMPS[0], chop, theirs);
            act(&mut game, use_ability(1, 1));
            let shot = SimpleAction::ApplyDamage {
                attacking_ref: (1, 1),
                targets: vec![(20, 0, target)],
                is_from_active_attack: false,
            };
            let (_, offered) = game.get_state_clone().generate_possible_actions();
            let shot = offered.into_iter().find(|choice| choice.action == shot);
            game.apply_action(&shot.unwrap());
            game.play_until_stable();
            let state = game.get_state_clone();
            assert!(state.in_play_pokemon[0][target].is_none());
            assert_eq!(state.points, [0, expected[target - 1]], "chop {chop}");
        }
    }
}

/// Iris gives "1 more point" for Haxorus's Knock Out, which is a point they can't get either.
#[test]
fn the_extra_point_of_iris_is_denied_too() {
    for (chop, expected) in [(false, 2), (true, 0)] {
        let haxorus = ready(CardId::B2b056Haxorus, &[Fighting, Metal, Fire]);
        let mut game = their_turn(MACHAMPS[0], chop, vec![haxorus, bulbasaur()]);
        edit(&mut game, |state| {
            state.hands[1] = cards(&[CardId::B2b067Iris])
        });
        let iris = SimpleAction::Play {
            trainer_card: trainer_from_id(CardId::B2b067Iris),
        };
        act(&mut game, action_of(1, iris));
        attack_back(&mut game, CardId::B2b056Haxorus);
        assert_eq!(points(&game), [0, expected], "chop {chop}");
    }
}

/// "At the end of each turn" is still that turn: Darkrai's Bad Dreams Knocks Machamp Out as player 1's
/// turn ends.
#[test]
fn a_knock_out_at_the_end_of_their_turn_gives_no_point() {
    for (chop, expected) in [(false, 1), (true, 0)] {
        let theirs = vec![snorlax(), PlayedCard::from_id(CardId::B2b040Darkrai)];
        let mut game = their_turn(MACHAMPS[0], chop, theirs);
        edit(&mut game, |state| {
            state.apply_status_condition(0, 0, StatusCondition::Asleep)
        });
        end_turn(&mut game, 1);
        let state = game.get_state_clone();
        assert_eq!(state.enumerate_in_play_pokemon(0).count(), 2);
        assert_eq!(state.points, [0, expected], "chop {chop}");
    }
}

#[test]
fn with_two_points_they_do_not_win_by_a_knock_out() {
    for (chop, expected) in [(false, (3, Some(GameOutcome::Win(1)))), (true, (2, None))] {
        let theirs = vec![attacking_snorlax(), bulbasaur()];
        let mut game = their_turn(MACHAMPS[0], chop, theirs);
        edit(&mut game, |state| state.points = [0, 2]);
        attack_back(&mut game, CardId::A1211Snorlax);
        let state = game.get_state_clone();
        assert_eq!((state.points[1], state.winner), expected, "chop {chop}");
    }
}

/// A player with no Pokémon left loses "regardless of the number of points" (rules/01): that takes no
/// point.
#[test]
fn knocking_out_the_last_pokemon_still_wins() {
    let mut game = game_of(
        0,
        vec![machamp(MACHAMPS[0], 10)],
        vec![attacking_snorlax(), bulbasaur()],
    );
    pass(&mut game, Some(MACHAMPS[0]));
    attack_back(&mut game, CardId::A1211Snorlax);
    let state = game.get_state_clone();
    assert_eq!(state.points, [0, 0]);
    assert_eq!(state.winner, Some(GameOutcome::Win(1)));
}

/// "They" is the opponent: Machamp's own player still gets points during that turn. Rocky Helmet
/// Knocks Out the Snorlax that Knocks Out its holder.
#[test]
fn our_own_points_during_their_turn_still_count() {
    let helmet = get_card_by_enum(CardId::A2148RockyHelmet);
    let mut game = game_of(
        0,
        vec![machamp(MACHAMPS[0], 10).with_tool(helmet), bulbasaur()],
        vec![attacking_snorlax().with_remaining_hp(140), bulbasaur()],
    );
    pass(&mut game, Some(MACHAMPS[0]));
    assert_eq!(hp(&game, 1, 0), 20);
    attack_back(&mut game, CardId::A1211Snorlax);
    let state = game.get_state_clone();
    assert_eq!(state.enumerate_in_play_pokemon(0).count(), 1);
    assert_eq!(state.enumerate_in_play_pokemon(1).count(), 1);
    assert_eq!(state.points, [1, 0]);
}

/// The Chop's own turn is not "your opponent's next turn": Rocky Helmet's hit back on Machamp scores.
#[test]
fn a_hit_back_during_our_own_turn_still_scores() {
    let helmet = get_card_by_enum(CardId::A2148RockyHelmet);
    let mut game = game_of(
        0,
        vec![machamp(MACHAMPS[0], 10), bulbasaur()],
        vec![wailord().with_tool(helmet)],
    );
    attack(&mut game, MACHAMPS[0]);
    game.play_until_stable();
    assert_eq!(points(&game), [0, 1]);
}

#[test]
fn the_turn_after_that_they_score_again() {
    let mut game = game_of(
        0,
        vec![machamp(MACHAMPS[0], 10), bulbasaur(), bulbasaur()],
        vec![attacking_snorlax(), bulbasaur()],
    );
    pass(&mut game, Some(MACHAMPS[0]));
    attack_back(&mut game, CardId::A1211Snorlax);
    assert_eq!(points(&game), [0, 0]);
    end_turn(&mut game, 1);
    end_turn(&mut game, 0);
    attack_back(&mut game, CardId::A1211Snorlax);
    let state = game.get_state_clone();
    assert_eq!(state.enumerate_in_play_pokemon(0).count(), 1);
    assert_eq!(state.points, [0, 1]);
}

/// "Pokémon Checkup is not considered to be part of either player's turn" (rules/03), so neither the
/// Checkup before player 1's turn nor the one after it is covered. A Poisoned Machamp with 10 HP is
/// Knocked Out at the first, with 20 HP at the second.
#[test]
fn a_knock_out_at_either_checkup_gives_its_point() {
    for (remaining_hp, after_first) in [(10, 1), (20, 0)] {
        let mut game = game_of(
            0,
            vec![machamp(MACHAMPS[0], remaining_hp), bulbasaur()],
            vec![wailord()],
        );
        edit(&mut game, |state| {
            state.apply_status_condition(0, 0, StatusCondition::Poisoned)
        });
        pass(&mut game, Some(MACHAMPS[0]));
        assert_eq!(points(&game), [0, after_first], "{remaining_hp} HP");
        end_turn(&mut game, 1);
        let state = game.get_state_clone();
        assert_eq!(state.enumerate_in_play_pokemon(0).count(), 1);
        assert_eq!(state.points, [0, 1], "{remaining_hp} HP");
        assert_eq!(state.current_player, 0);
    }
}

#[test]
fn the_third_point_at_the_checkup_after_their_turn_wins() {
    let ours = vec![machamp(MACHAMPS[0], 20), bulbasaur()];
    let mut game = game_of(0, ours, vec![wailord()]);
    edit(&mut game, |state| {
        state.points = [0, 2];
        state.apply_status_condition(0, 0, StatusCondition::Poisoned);
    });
    pass(&mut game, Some(MACHAMPS[0]));
    end_turn(&mut game, 1);
    let state = game.get_state_clone();
    assert_eq!(state.points, [0, 3]);
    assert_eq!(state.winner, Some(GameOutcome::Win(1)));
}

/// Glimmora's coin ("If heads, your opponent can't get any points for it") pauses its Knock Out. The
/// point still goes by when the Knock Out happened: as the turn ended (Bad Dreams), or at the Checkup
/// after it (Poison).
#[test]
fn a_knock_out_paused_for_a_coin_keeps_its_time() {
    for (condition, chance_of_point) in [
        (StatusCondition::Asleep, 0.0),
        (StatusCondition::Poisoned, 0.5),
    ] {
        let theirs = vec![snorlax(), PlayedCard::from_id(CardId::B2b040Darkrai)];
        let mut game = their_turn(MACHAMPS[0], true, theirs);
        edit(&mut game, |state| {
            let glimmora = PlayedCard::from_id(CardId::B3a045Glimmora).with_remaining_hp(10);
            state.in_play_pokemon[0][0] = Some(glimmora);
            state.apply_status_condition(0, 0, condition);
        });
        act(&mut game, action_of(1, SimpleAction::EndTurn));
        let state = game.get_state_clone();
        let coin = state.generate_possible_actions().1.remove(0);
        assert!(
            matches!(coin.action, SimpleAction::ResolveKnockoutPoints { .. }),
            "{coin:?}"
        );
        let branches = forecast(&state, &coin);
        assert_eq!(branches.len(), 2);
        assert_close(
            chance(&branches, |state| state.points[1] == 1),
            chance_of_point,
            "a point for Glimmora",
        );
    }
}

/// The effect is public: it is in player 1's observation, so a search sees that a Knock Out gives
/// nothing. A saved state keeps it.
#[test]
fn the_effect_is_seen_by_the_bots_and_kept_in_saved_states() {
    for (chop, expected) in [(false, 1), (true, 0)] {
        let theirs = vec![attacking_snorlax(), bulbasaur()];
        let state = their_turn(MACHAMPS[0], chop, theirs).get_state_clone();
        let knock_out = action_of(1, attack_action(CardId::A1211Snorlax, 0));
        for seen in [searched_by(&state, 1), saved_and_loaded(&state)] {
            let branches = forecast(&seen, &knock_out);
            assert_eq!(branches.len(), 1);
            assert_eq!(branches[0].1.points, [0, expected], "chop {chop}");
        }
    }
}
