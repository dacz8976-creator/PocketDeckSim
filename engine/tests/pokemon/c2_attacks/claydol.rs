//! Claydol's Seal in Clay: "As long as this Pokémon is in play, each player can't attach any Pokémon
//! Tools from their hand."
use super::*;

const CLAYDOL: CardId = CardId::C2056Claydol;

#[test]
fn claydol_needs_its_printed_energy() {
    assert_printings(&[(CLAYDOL, &[Fire, Water])], false);
}

fn claydol() -> PlayedCard {
    PlayedCard::from_id(CLAYDOL)
}

/// Whether the player to act may play `id` from their hand.
fn can_play(game: &mut Game<'static>, id: CardId) -> bool {
    edit(game, |state| {
        state.hands[state.current_player] = cards(&[id])
    });
    let state = game.get_state_clone();
    let play = SimpleAction::Play {
        trainer_card: trainer_from_id(id),
    };
    is_offered(&state, &action_of(state.current_player, play))
}

/// Either player's Claydol, Active or Benched, stops both players' Tools. Claydol A3a 031 has another
/// Ability.
#[test]
fn seal_in_clay_stops_tools_for_both_players() {
    let other = || PlayedCard::from_id(CardId::A3a031Claydol);
    for (ours, theirs, tools) in [
        (vec![snorlax(), other()], vec![snorlax(), bulbasaur()], true),
        (vec![claydol(), bulbasaur()], vec![snorlax()], false),
        (vec![snorlax(), claydol()], vec![snorlax()], false),
        (vec![snorlax()], vec![claydol(), bulbasaur()], false),
        (vec![snorlax()], vec![snorlax(), claydol()], false),
    ] {
        let case = format!("{ours:?} against {theirs:?}");
        let mut game = game_of(0, ours, theirs);
        for player in [0, 1] {
            let offered = can_play(&mut game, CardId::A2147GiantCape);
            assert_eq!(offered, tools, "{case}, player {player}");
            end_turn(&mut game, player);
        }
    }
}

/// Only attaching a Tool from the hand is stopped: an attached Giant Cape still gives its 20 HP, and
/// other Trainer cards can be played.
#[test]
fn seal_in_clay_leaves_attached_tools_and_other_trainers_alone() {
    let cape = get_card_by_enum(CardId::A2147GiantCape);
    let ours = vec![bulbasaur().with_damage(20).with_tool(cape), claydol()];
    let mut game = game_of(0, ours, vec![snorlax()]);
    assert!(can_play(&mut game, CardId::PA001Potion));
    end_turn(&mut game, 0);
    end_turn(&mut game, 1);
    assert_eq!(hp(&game, 0, 0), 70);
}

#[test]
fn seal_in_clay_ends_when_claydol_leaves_play() {
    let mut game = game_of(
        0,
        vec![ready(CardId::A1211Snorlax, &[Fire; 4])],
        vec![claydol().with_remaining_hp(10), bulbasaur()],
    );
    assert!(!can_play(&mut game, CardId::A2147GiantCape));
    attack(&mut game, CardId::A1211Snorlax);
    game.play_until_stable();
    end_turn(&mut game, 0);
    assert!(can_play(&mut game, CardId::A2147GiantCape));
}

/// Prickly Powder switches the Active Claydol off until it leaves the Active Spot. Alolan Muk's Power of
/// Alchemy doesn't reach a Stage 1.
#[test]
fn seal_in_clay_is_off_while_the_ability_is_switched_off() {
    let mut game = game_of(
        0,
        vec![ready(CLAYDOL, &[Fire; 2]), bulbasaur()],
        vec![
            PlayedCard::from_id(CardId::B3013Budew),
            PlayedCard::from_id(CardId::B2097AlolanMuk),
        ],
    );
    assert!(!can_play(&mut game, CardId::A2147GiantCape));
    prickly_powder(&mut game);
    assert!(can_play(&mut game, CardId::A2147GiantCape));
    act(&mut game, action_of(0, SimpleAction::Retreat(1)));
    assert!(!can_play(&mut game, CardId::A2147GiantCape));
}
