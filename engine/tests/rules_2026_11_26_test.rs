//! Rule fixes of Nov 26, 2026, made before the pocket-zero port. One module per fix. Each has a
//! board where the result had to change and a matched board where it must stay the same.

/// 1. Energy left unattached is discarded at the end of the turn, into the Energy discard pile
/// (Dustin, Nov 26, 2026; rules/05 #36).
mod unattached_energy {
    use deckgym::{
        actions::{Action, SimpleAction},
        card_ids::CardId,
        models::{EnergyType, PlayedCard},
        test_support::get_test_game_with_board,
        Game,
    };

    fn duel(turn_energy: Option<EnergyType>) -> Game<'static> {
        let mut game = get_test_game_with_board(
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        let mut state = game.get_state_clone();
        state.energy_zone[0].current = turn_energy;
        state.discard_energies = [vec![], vec![]];
        game.set_state(state);
        game
    }

    fn end_turn(game: &mut Game<'static>) {
        game.apply_action(&Action {
            actor: 0,
            action: SimpleAction::EndTurn,
            is_stack: false,
        });
        game.play_until_stable();
    }

    /// Must change: the turn ends with its Energy still in the Energy Zone.
    #[test]
    fn unattached_energy_goes_to_the_energy_discard_pile() {
        let mut game = duel(Some(EnergyType::Fire));
        end_turn(&mut game);

        let state = game.get_state_clone();
        assert_eq!(state.current_player, 1, "the turn should have passed");
        assert_eq!(state.discard_energies[0], vec![EnergyType::Fire]);
        assert_eq!(
            state.energy_zone[0].current, None,
            "nothing stays in the zone of the player whose turn ended"
        );
        assert!(state.discard_energies[1].is_empty());
    }

    /// Must not change: the Energy was attached, so nothing is discarded.
    #[test]
    fn attached_energy_is_not_discarded() {
        let mut game = duel(Some(EnergyType::Fire));
        game.apply_action(&Action {
            actor: 0,
            action: SimpleAction::Attach {
                attachments: vec![(1, EnergyType::Fire, 0)],
                is_turn_energy: true,
            },
            is_stack: false,
        });
        end_turn(&mut game);

        let state = game.get_state_clone();
        assert!(state.discard_energies[0].is_empty());
        assert_eq!(
            state.in_play_pokemon[0][0].as_ref().unwrap().attached_energy,
            vec![EnergyType::Fire]
        );
    }

    /// Must not change: a turn with no Energy in the zone (as on the first player's first turn)
    /// discards nothing.
    #[test]
    fn a_turn_without_energy_discards_nothing() {
        let mut game = duel(None);
        end_turn(&mut game);

        let state = game.get_state_clone();
        assert!(state.discard_energies[0].is_empty());
        assert!(state.discard_energies[1].is_empty());
    }
}
