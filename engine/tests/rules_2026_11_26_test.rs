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

/// 2. A switched-off Ability still counts as "has an Ability" (Dustin, Nov 24, 2026, tested with
/// Honchkrow and Alolan Muk; rules/04 section 5). Silver Cannon and Team Star Grunt ask the same
/// question and follow the same reading; they were not tested in the game. Nor was an Ability
/// lost to Budew's Prickly Powder, which is counted by the same reading.
mod has_an_ability {
    use deckgym::{
        actions::{Action, SimpleAction},
        card_ids::CardId,
        database::get_card_by_enum,
        effects::CardEffect,
        models::{EnergyType, PlayedCard},
        test_support::{attack_action, get_test_game_with_board},
    };

    /// Damage done to the opponent's Active by `attacker`'s first attack, with or without an
    /// Alolan Muk (Power of Alchemy: Basic Pokémon have no Abilities) on the attacker's Bench.
    fn damage_done(
        attacker: CardId,
        energy: Vec<EnergyType>,
        with_muk: bool,
        opponent_board: Vec<PlayedCard>,
    ) -> u32 {
        let mut mine = vec![PlayedCard::from_id(attacker).with_energy(energy)];
        if with_muk {
            mine.push(PlayedCard::from_id(CardId::B2097AlolanMuk));
        }
        let mut game = get_test_game_with_board(mine, opponent_board);
        let before = game.get_state_clone().get_active(1).get_remaining_hp();
        game.apply_action(&Action {
            actor: 0,
            action: attack_action(attacker, 0),
            is_stack: false,
        });
        game.play_until_stable();
        before - game.get_state_clone().get_active(1).get_remaining_hp()
    }

    /// Evil Admonition: 40, plus 40 for each of the opponent's Pokémon that has an Ability.
    /// The opponent: Snorlax (no Ability) Active and two of `bench` on the Bench.
    fn evil_admonition(with_muk: bool, bench: CardId) -> u32 {
        damage_done(
            CardId::B1149Honchkrow,
            vec![EnergyType::Colorless, EnergyType::Colorless],
            with_muk,
            vec![
                PlayedCard::from_id(CardId::A1211Snorlax),
                PlayedCard::from_id(bench),
                PlayedCard::from_id(bench),
            ],
        )
    }

    /// Must change: two Oricorio (Basic, Safeguard) switched off by Power of Alchemy still count.
    #[test]
    fn evil_admonition_counts_abilities_switched_off_by_power_of_alchemy() {
        assert_eq!(evil_admonition(true, CardId::A3066Oricorio), 40 + 2 * 40);
    }

    /// Must not change: the same board without Alolan Muk.
    #[test]
    fn evil_admonition_counts_abilities_that_are_on() {
        assert_eq!(evil_admonition(false, CardId::A3066Oricorio), 40 + 2 * 40);
    }

    /// Must not change: Pokémon with no printed Ability are not counted, Muk or no Muk.
    #[test]
    fn evil_admonition_does_not_count_pokemon_without_an_ability() {
        assert_eq!(evil_admonition(true, CardId::A1001Bulbasaur), 40);
        assert_eq!(evil_admonition(false, CardId::A1001Bulbasaur), 40);
    }

    /// Silver Cannon: 40, plus 40 if the opponent's Active Pokémon has an Ability.
    fn silver_cannon(with_muk: bool, defender: CardId) -> u32 {
        damage_done(
            CardId::A3123Magearna,
            vec![EnergyType::Metal, EnergyType::Metal],
            with_muk,
            vec![PlayedCard::from_id(defender)],
        )
    }

    /// Must change: Regigigas (Basic, Seal of Antiquity) switched off by Power of Alchemy.
    #[test]
    fn silver_cannon_counts_an_ability_switched_off_by_power_of_alchemy() {
        assert_eq!(silver_cannon(true, CardId::B3134Regigigas), 40 + 40);
    }

    /// Must not change: the Ability is on; and a defender with no printed Ability.
    #[test]
    fn silver_cannon_controls() {
        assert_eq!(silver_cannon(false, CardId::B3134Regigigas), 40 + 40);
        assert_eq!(silver_cannon(true, CardId::A1211Snorlax), 40);
        assert_eq!(silver_cannon(false, CardId::A1211Snorlax), 40);
    }

    /// Must change, by the same reading and NOT tested in the game: an Ability lost to Budew's
    /// Prickly Powder ("The Defending Pokémon loses all Abilities") still counts as an Ability.
    #[test]
    fn silver_cannon_counts_an_ability_lost_to_prickly_powder() {
        let mut regigigas = PlayedCard::from_id(CardId::B3134Regigigas);
        regigigas.add_effect(CardEffect::NoAbilities, 1);
        let damage = damage_done(
            CardId::A3123Magearna,
            vec![EnergyType::Metal, EnergyType::Metal],
            false,
            vec![regigigas],
        );
        assert_eq!(damage, 40 + 40);
    }

    /// Team Star Grunt can be played only when one of the opponent's Pokémon that has an Ability
    /// has Energy attached.
    fn team_star_grunt_offered(with_muk: bool, opponent_active: CardId) -> bool {
        let mut mine = vec![PlayedCard::from_id(CardId::A1001Bulbasaur)];
        if with_muk {
            mine.push(PlayedCard::from_id(CardId::B2097AlolanMuk));
        }
        let mut game = get_test_game_with_board(
            mine,
            vec![PlayedCard::from_id(opponent_active).with_energy(vec![EnergyType::Colorless])],
        );
        let mut state = game.get_state_clone();
        state.hands[0] = vec![get_card_by_enum(CardId::B2a088TeamStarGrunt)];
        game.set_state(state);
        let (_actor, actions) = game.get_state_clone().generate_possible_actions();
        actions.iter().any(|a| {
            matches!(&a.action, SimpleAction::Play { trainer_card } if trainer_card.name == "Team Star Grunt")
        })
    }

    /// Must change: Regigigas's Ability is switched off by Power of Alchemy, and it still counts.
    #[test]
    fn team_star_grunt_counts_an_ability_switched_off_by_power_of_alchemy() {
        assert!(team_star_grunt_offered(true, CardId::B3134Regigigas));
    }

    /// Must not change: offered when the Ability is on; never for a Pokémon with no Ability.
    #[test]
    fn team_star_grunt_controls() {
        assert!(team_star_grunt_offered(false, CardId::B3134Regigigas));
        assert!(!team_star_grunt_offered(true, CardId::A1211Snorlax));
        assert!(!team_star_grunt_offered(false, CardId::A1211Snorlax));
    }
}
