//! Jirachi's Doom Desire: "Discard all Energy from this Pokémon. At the end of your opponent's next
//! turn, Knock Out the Defending Pokémon." Player 0's Jirachi uses it.
use super::*;
use deckgym::state::GameOutcome;

const JIRACHI: CardId = CardId::C2072Jirachi;

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(
        &[
            (JIRACHI, &[Metal, Fire]),
            (CardId::C2132Jirachi, &[Metal, Fire]),
        ],
        false,
    );
}

/// `id`, in front of `bench`, uses Doom Desire on `theirs[0]`, and the turn goes to player 1.
fn doomed(id: CardId, bench: Vec<PlayedCard>, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mut ours = vec![ready(id, &[Metal, Fire])];
    ours.extend(bench);
    let mut game = game_of(0, ours, theirs);
    attack(&mut game, id);
    end_turn(&mut game, 0);
    assert_eq!(game.get_state_clone().current_player, 1);
    game
}

fn active(game: &Game<'static>, player: usize) -> (String, u32) {
    let state = game.get_state_clone();
    let active = state.get_active(player);
    (active.get_name(), active.get_remaining_hp())
}

fn attack_back(game: &mut Game<'static>, id: CardId) {
    act(game, action_of(1, attack_action(id, 0)));
    game.play_until_stable();
}

#[test]
fn doom_desire_knocks_out_at_the_end_of_the_opponents_next_turn() {
    for id in [JIRACHI, CardId::C2132Jirachi] {
        let mut game = doomed(id, vec![], vec![wailord(), bulbasaur()]);
        let state = game.get_state_clone();
        assert!(state.get_active(0).attached_energy.is_empty(), "{id:?}");
        assert_eq!(state.discard_energies[0], [Metal, Fire]);
        assert_eq!(active(&game, 1), ("Wailord ex".to_string(), 250));
        assert_eq!(state.points, [0, 0]);

        end_turn(&mut game, 1);
        let state = game.get_state_clone();
        assert_eq!(active(&game, 1), ("Bulbasaur".to_string(), 70));
        assert!(state.discard_piles[1].contains(&get_card_by_enum(CardId::B4037WailordEx)));
        assert_eq!(state.points, [2, 0], "{id:?}");
        assert_eq!((state.current_player, state.winner), (0, None));
    }
}

/// Effects of attacks on a Pokémon end when it retreats or evolves (rules/03, rules/04 section 7).
#[test]
fn doom_desire_ends_when_the_defending_pokemon_retreats() {
    let defender = wailord().with_energy(vec![Water; 4]);
    let mut game = doomed(JIRACHI, vec![], vec![defender, bulbasaur()]);
    act(&mut game, action_of(1, SimpleAction::Retreat(1)));
    end_turn(&mut game, 1);
    let state = game.get_state_clone();
    assert_eq!(active(&game, 1), ("Bulbasaur".to_string(), 70));
    assert_eq!(state.enumerate_in_play_pokemon(1).count(), 2);
    assert_eq!(state.points, [0, 0]);
}

#[test]
fn doom_desire_ends_when_the_defending_pokemon_evolves() {
    let mut game = doomed(JIRACHI, vec![], vec![bulbasaur(), snorlax()]);
    edit(&mut game, |state| {
        state.hands[1] = cards(&[CardId::A1002Ivysaur])
    });
    let evolve = SimpleAction::Evolve {
        evolution: get_card_by_enum(CardId::A1002Ivysaur),
        in_play_idx: 0,
        from_deck: false,
    };
    act(&mut game, action_of(1, evolve));
    end_turn(&mut game, 1);
    assert_eq!(active(&game, 1), ("Ivysaur".to_string(), 90));
    assert_eq!(game.get_state_clone().points, [0, 0]);
}

/// It follows the Pokémon, not the Active Spot: the one that replaced it is safe. The doomed Snorlax is
/// Knocked Out earlier in the turn by Rocky Helmet.
#[test]
fn doom_desire_spares_the_replacement_of_the_defending_pokemon() {
    let attacker = ready(CardId::A1211Snorlax, &[Fire; 4]).with_remaining_hp(20);
    let theirs = vec![attacker, bulbasaur(), bulbasaur()];
    let mut game = doomed(JIRACHI, vec![], theirs);
    edit(&mut game, |state| {
        let helmet = get_card_by_enum(CardId::A2148RockyHelmet);
        state.in_play_pokemon[0][0] = Some(wailord().with_tool(helmet));
    });
    attack_back(&mut game, CardId::A1211Snorlax);
    end_turn(&mut game, 1);
    let state = game.get_state_clone();
    assert_eq!(active(&game, 1), ("Bulbasaur".to_string(), 70));
    assert_eq!(state.enumerate_in_play_pokemon(1).count(), 2);
    assert_eq!(state.points, [1, 0]);
}

/// The effect is on the Defending Pokémon: Jirachi may be gone by then.
#[test]
fn doom_desire_works_after_jirachi_is_knocked_out() {
    let attacker = ready(CardId::A1211Snorlax, &[Fire; 4]);
    let mut game = doomed(JIRACHI, vec![wailord()], vec![attacker, bulbasaur()]);
    attack_back(&mut game, CardId::A1211Snorlax);
    assert_eq!(active(&game, 0), ("Wailord ex".to_string(), 250));
    assert_eq!(game.get_state_clone().points, [0, 1]);
    end_turn(&mut game, 1);
    assert_eq!(active(&game, 1), ("Bulbasaur".to_string(), 70));
    assert_eq!(game.get_state_clone().points, [1, 1]);
}

/// Clear Veil prevents effects of the opponent's attacks done to its holder, and "Existing effects are
/// not removed". Jirachi's Energy is discarded either way.
#[test]
fn clear_veil_stops_doom_desire_only_when_it_is_attached_first() {
    for (before, expected) in [(true, [0, 0]), (false, [2, 0])] {
        let veil = get_card_by_enum(CardId::B4149ClearVeil);
        let mut defender = wailord();
        if before {
            defender = defender.with_tool(veil.clone());
        }
        let mut game = doomed(JIRACHI, vec![], vec![defender, bulbasaur()]);
        assert!(energy(&game, 0, 0).is_empty());
        edit(&mut game, |state| {
            let defender = state.in_play_pokemon[1][0].as_mut().unwrap();
            defender.attached_tools = vec![veil];
        });
        end_turn(&mut game, 1);
        assert_eq!(game.get_state_clone().points, expected, "before: {before}");
    }
}

/// It is not "Knocked Out by damage from an attack", so Rescue Scarf does nothing.
#[test]
fn rescue_scarf_does_not_return_a_pokemon_knocked_out_by_doom_desire() {
    let scarf = get_card_by_enum(CardId::A4155RescueScarf);
    let theirs = vec![wailord().with_tool(scarf), bulbasaur()];
    let mut game = doomed(JIRACHI, vec![], theirs);
    end_turn(&mut game, 1);
    let state = game.get_state_clone();
    let wailord = get_card_by_enum(CardId::B4037WailordEx);
    assert!(!state.hands[1].contains(&wailord));
    assert!(state.discard_piles[1].contains(&wailord));
}

#[test]
fn doom_desire_wins_with_the_third_point_or_on_the_last_pokemon() {
    for (points, bench, expected) in [
        ([1, 2], vec![bulbasaur()], [3, 2]),
        ([0, 0], vec![], [2, 0]),
    ] {
        let mut theirs = vec![wailord()];
        theirs.extend(bench);
        let mut game = doomed(JIRACHI, vec![], theirs);
        edit(&mut game, |state| state.points = points);
        end_turn(&mut game, 1);
        let state = game.get_state_clone();
        assert_eq!(state.points, expected);
        assert_eq!(state.winner, Some(GameOutcome::Win(0)));
    }
}

/// The official end-of-turn order (rules/03 section 5): the effects of the player whose turn is ending
/// come first. Deceptive Needle on the doomed Pokémon still does its 10 damage, and a third point it
/// gives wins before Doom Desire happens.
#[test]
fn the_ending_players_own_effects_come_before_doom_desire() {
    for (jirachi_hp, points, expected, winner) in [
        (60, [0, 0], [1, 0], None),
        (10, [0, 0], [1, 1], None),
        (10, [2, 2], [2, 3], Some(GameOutcome::Win(1))),
    ] {
        let needle = get_card_by_enum(CardId::B4148DeceptiveNeedle);
        let defender = PlayedCard::from_id(CardId::B2b040Darkrai).with_tool(needle);
        let mut game = doomed(JIRACHI, vec![snorlax()], vec![defender, bulbasaur()]);
        edit(&mut game, |state| {
            state.points = points;
            let jirachi = PlayedCard::from_id(JIRACHI).with_remaining_hp(jirachi_hp);
            state.in_play_pokemon[0][0] = Some(jirachi);
        });
        end_turn(&mut game, 1);
        let state = game.get_state_clone();
        assert_eq!(state.points, expected, "Jirachi with {jirachi_hp} HP left");
        assert_eq!(state.winner, winner);
        if winner.is_none() {
            let ours = match jirachi_hp {
                60 => ("Jirachi".to_string(), 50),
                _ => ("Snorlax".to_string(), 150),
            };
            assert_eq!(active(&game, 0), ours);
            assert_eq!(active(&game, 1), ("Bulbasaur".to_string(), 70));
        }
    }
}

/// Player 1's doomed Machamp Knocks Jirachi Out with Goal-Saving Chop and is Knocked Out as that same
/// turn ends. The Chop covers player 0's next turn, not this one, so player 0 gets the point.
#[test]
fn goal_saving_chop_does_not_deny_the_point_at_the_end_of_its_own_turn() {
    let machamp = ready(CardId::C2052Machamp, &[Fighting; 4]);
    let mut game = doomed(JIRACHI, vec![snorlax()], vec![machamp, bulbasaur()]);
    attack_back(&mut game, CardId::C2052Machamp);
    end_turn(&mut game, 1);
    assert_eq!(game.get_state_clone().points, [1, 1]);
}

/// The mark is public: player 1's bot sees the Knock Out in its own forecast of ending the turn. A
/// saved state keeps it.
#[test]
fn the_mark_is_seen_by_the_bots_and_kept_in_saved_states() {
    let state = doomed(JIRACHI, vec![], vec![wailord(), bulbasaur()]).get_state_clone();
    for seen in [searched_by(&state, 1), saved_and_loaded(&state)] {
        for (_, after) in forecast(&seen, &action_of(1, SimpleAction::EndTurn)) {
            assert_eq!(after.points, [2, 0]);
        }
    }
}

/// Scrunch and Iron Defense: "prevent all damage done to this Pokémon by attacks." Only damage, so an
/// attack's other effects still apply (rules/02 section 4): Doom Desire's mark and Skrelp's Poison land.
/// Dive prevents "all damage from—and effects of—attacks", and stops both.
#[test]
fn only_a_protection_from_effects_stops_the_mark() {
    for (id, cost, stops_effects) in [
        (CardId::A4131Chansey, vec![Colorless; 2], false),
        (CardId::PA045Nosepass, vec![Colorless; 2], false),
        (CardId::C2057Relicanth, vec![Fighting; 3], true),
    ] {
        // Player 1's `id` uses the attack with heads, and it is player 0's turn again.
        let protected = |attacker: PlayedCard| {
            let theirs = vec![ready(id, &cost), bulbasaur()];
            // A Giant Cape, so that the attacker lives through Dive.
            let cape = get_card_by_enum(CardId::A2147GiantCape);
            let mut game = game_of(0, vec![attacker.with_tool(cape), snorlax()], theirs);
            edit(&mut game, |state| {
                state.hands[1] = cards(&[CardId::A4156Will])
            });
            end_turn(&mut game, 0);
            let trainer_card = trainer_from_id(CardId::A4156Will);
            act(&mut game, action_of(1, SimpleAction::Play { trainer_card }));
            attack_back(&mut game, id);
            end_turn(&mut game, 1);
            game
        };
        let mut game = protected(ready(JIRACHI, &[Metal, Fire]));
        attack(&mut game, JIRACHI);
        end_turn(&mut game, 0);
        end_turn(&mut game, 1);
        let points = u8::from(!stops_effects);
        assert_eq!(game.get_state_clone().points, [points, 0], "{id:?}");

        let mut game = protected(ready(CardId::C2067Skrelp, &[Darkness]));
        attack(&mut game, CardId::C2067Skrelp);
        let state = game.get_state_clone();
        assert_eq!(state.get_active(1).is_poisoned(), !stops_effects, "{id:?}");

        let mut game = protected(ready(CardId::A1001Bulbasaur, &[Grass, Grass]));
        let before = hp(&game, 1, 0);
        attack(&mut game, CardId::A1001Bulbasaur);
        assert_eq!(hp(&game, 1, 0), before, "{id:?}: no damage");
    }
}
