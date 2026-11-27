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

/// 3. A Pokémon returned to the hand by Koga or Budding Expeditioner, or shuffled into the deck by
/// Primal Wingbeat, leaves its Tool in the discard pile and its Energy in the Energy discard pile
/// (rules/04 section 6; Dustin, Nov 26, 2026: "Discard pile is where things are discarded").
mod returned_or_shuffled_pokemon {
    use deckgym::{
        actions::{try_forecast_action, Action, SimpleAction},
        card_ids::CardId,
        database::get_card_by_enum,
        models::{EnergyType, PlayedCard},
        test_support::{attack_action, get_test_game_with_board, play_trainer, trainer_from_id},
        Game, State,
    };
    use rand::{rngs::StdRng, SeedableRng};

    /// `active` (with its attachments) Active and a Bulbasaur on the Bench; `trainer` in hand;
    /// both discard piles empty.
    fn board(active: PlayedCard, trainer: CardId) -> Game<'static> {
        let mut game = get_test_game_with_board(
            vec![active, PlayedCard::from_id(CardId::A1001Bulbasaur)],
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        let mut state = game.get_state_clone();
        state.hands[0] = vec![get_card_by_enum(trainer)];
        state.discard_piles = [vec![], vec![]];
        state.discard_energies = [vec![], vec![]];
        game.set_state(state);
        game
    }

    fn after_playing(active: PlayedCard, trainer: CardId) -> State {
        let mut game = board(active, trainer);
        play_trainer(&mut game, 0, trainer_from_id(trainer));
        game.get_state_clone()
    }

    fn promotion_is_asked(state: &State) -> bool {
        let (actor, choices) = state.generate_possible_actions();
        actor == 0
            && !choices.is_empty()
            && choices
                .iter()
                .all(|a| matches!(a.action, SimpleAction::Promote { player: 0, .. }))
    }

    /// Must change: Koga on a Muk holding a Giant Cape and two Energy.
    #[test]
    fn koga_discards_the_tool_and_the_energy() {
        let state = after_playing(
            PlayedCard::from_id(CardId::A1175Muk)
                .with_energy(vec![EnergyType::Darkness, EnergyType::Darkness])
                .with_tool(get_card_by_enum(CardId::A2147GiantCape)),
            CardId::A1222Koga,
        );
        assert!(state.hands[0].contains(&get_card_by_enum(CardId::A1175Muk)));
        assert!(!state.hands[0].contains(&get_card_by_enum(CardId::A2147GiantCape)));
        assert!(state.discard_piles[0].contains(&get_card_by_enum(CardId::A2147GiantCape)));
        assert_eq!(
            state.discard_energies[0],
            vec![EnergyType::Darkness, EnergyType::Darkness]
        );
        assert!(promotion_is_asked(&state));
    }

    /// Must not change: Koga on a Muk with nothing attached. Muk returns, nothing else moves.
    #[test]
    fn koga_with_nothing_attached_moves_only_the_pokemon() {
        let state = after_playing(PlayedCard::from_id(CardId::A1175Muk), CardId::A1222Koga);
        assert!(state.hands[0].contains(&get_card_by_enum(CardId::A1175Muk)));
        assert!(!state.discard_piles[0].contains(&get_card_by_enum(CardId::A2147GiantCape)));
        assert!(state.discard_energies[0].is_empty());
        assert!(promotion_is_asked(&state));
    }

    /// Must change: Budding Expeditioner on a Mew ex holding a Giant Cape and one Energy.
    #[test]
    fn budding_expeditioner_discards_the_tool_and_the_energy() {
        let state = after_playing(
            PlayedCard::from_id(CardId::A1a032MewEx)
                .with_energy(vec![EnergyType::Psychic])
                .with_tool(get_card_by_enum(CardId::A2147GiantCape)),
            CardId::A1a066BuddingExpeditioner,
        );
        assert!(state.hands[0].contains(&get_card_by_enum(CardId::A1a032MewEx)));
        assert!(state.discard_piles[0].contains(&get_card_by_enum(CardId::A2147GiantCape)));
        assert_eq!(state.discard_energies[0], vec![EnergyType::Psychic]);
        assert!(promotion_is_asked(&state));
    }

    /// Both coin results of Primal Wingbeat against a Bulbasaur holding a Giant Cape and one
    /// Energy: (heads, tails). Heads is the result that empties the opponent's Active Spot.
    fn primal_wingbeat_results() -> (State, State) {
        let mut game = get_test_game_with_board(
            vec![PlayedCard::from_id(CardId::A1210Aerodactyl)
                .with_energy(vec![EnergyType::Colorless, EnergyType::Colorless])],
            vec![
                PlayedCard::from_id(CardId::A1001Bulbasaur)
                    .with_energy(vec![EnergyType::Grass])
                    .with_tool(get_card_by_enum(CardId::A2147GiantCape)),
                PlayedCard::from_id(CardId::A1211Snorlax),
            ],
        );
        let mut state = game.get_state_clone();
        state.discard_piles = [vec![], vec![]];
        state.discard_energies = [vec![], vec![]];
        game.set_state(state);

        let before = game.get_state_clone();
        let attack = Action {
            actor: 0,
            action: attack_action(CardId::A1210Aerodactyl, 0),
            is_stack: false,
        };
        let (probabilities, mutations) = try_forecast_action(&before, &attack)
            .expect("Primal Wingbeat should have an exact forecast")
            .into_branches();
        assert_eq!(probabilities, vec![0.5, 0.5]);
        let mut results: Vec<State> = mutations
            .into_iter()
            .enumerate()
            .map(|(index, mutation)| {
                let mut state = before.clone();
                mutation(&mut StdRng::seed_from_u64(70 + index as u64), &mut state, &attack);
                state
            })
            .collect();
        let heads_index = results
            .iter()
            .position(|state| state.in_play_pokemon[1][0].is_none())
            .expect("one result should shuffle the Active Pokémon into the deck");
        let heads = results.remove(heads_index);
        let tails = results.remove(0);
        (heads, tails)
    }

    /// Must change: on heads the Tool is in the discard pile (the Energy already was).
    #[test]
    fn primal_wingbeat_heads_discards_the_tool() {
        let (heads, _tails) = primal_wingbeat_results();
        assert!(heads.discard_piles[1].contains(&get_card_by_enum(CardId::A2147GiantCape)));
        assert_eq!(heads.discard_energies[1], vec![EnergyType::Grass]);
        assert!(heads.decks[1].cards.contains(&get_card_by_enum(CardId::A1001Bulbasaur)));
        assert!(!heads.decks[1].cards.contains(&get_card_by_enum(CardId::A2147GiantCape)));
    }

    /// Must not change: on tails nothing moves.
    #[test]
    fn primal_wingbeat_tails_moves_nothing() {
        let (_heads, tails) = primal_wingbeat_results();
        let active = tails.in_play_pokemon[1][0].as_ref().expect("the Active Pokémon stays");
        assert_eq!(active.attached_tools, vec![get_card_by_enum(CardId::A2147GiantCape)]);
        assert_eq!(active.attached_energy, vec![EnergyType::Grass]);
        assert!(tails.discard_piles[1].is_empty());
        assert!(tails.discard_energies[1].is_empty());
    }
}

/// 4. Alolan Muk's Power of Alchemy stops while Muk's own Ability is switched off. Budew's Prickly
/// Powder ("The Defending Pokémon loses all Abilities", with no stage limit) can do that to an
/// Active Alolan Muk. By card text; not seen in a game (rules/05 #41).
mod power_of_alchemy_switched_off {
    use deckgym::{
        actions::{Action, SimpleAction},
        card_ids::CardId,
        models::PlayedCard,
        test_support::{attack_action, get_test_game_with_board},
    };

    /// Budew faces `opponent_board`, which holds a Giratina ex (Basic; Broken-Space Bellow is used
    /// from anywhere in play) at `giratina_idx`. Budew uses Prickly Powder or just ends the turn.
    /// Returns whether the opponent is then offered Giratina ex's Ability.
    fn giratina_ability_offered(
        opponent_board: Vec<PlayedCard>,
        giratina_idx: usize,
        use_prickly_powder: bool,
    ) -> bool {
        let mut game = get_test_game_with_board(
            vec![PlayedCard::from_id(CardId::B3013Budew)],
            opponent_board,
        );
        if use_prickly_powder {
            game.apply_action(&Action {
                actor: 0,
                action: attack_action(CardId::B3013Budew, 0),
                is_stack: false,
            });
        }
        game.apply_action(&Action {
            actor: 0,
            action: SimpleAction::EndTurn,
            is_stack: false,
        });
        game.play_until_stable();

        let (actor, choices) = game.get_state_clone().generate_possible_actions();
        assert_eq!(actor, 1);
        choices.iter().any(
            |choice| matches!(choice.action, SimpleAction::UseAbility { in_play_idx } if in_play_idx == giratina_idx),
        )
    }

    fn muk_active() -> Vec<PlayedCard> {
        vec![
            PlayedCard::from_id(CardId::B2097AlolanMuk),
            PlayedCard::from_id(CardId::A2b035GiratinaEx),
        ]
    }

    /// Must change: Prickly Powder hits the Active Alolan Muk, so the Basics get their Abilities back.
    #[test]
    fn prickly_powder_on_alolan_muk_switches_power_of_alchemy_off() {
        assert!(giratina_ability_offered(muk_active(), 1, true));
    }

    /// Must not change: with no Prickly Powder, Power of Alchemy keeps Giratina ex's Ability off.
    #[test]
    fn power_of_alchemy_still_switches_off_a_basic() {
        assert!(!giratina_ability_offered(muk_active(), 1, false));
    }

    /// Must not change: Prickly Powder on another Active Pokémon leaves a Benched Alolan Muk's
    /// Power of Alchemy on.
    #[test]
    fn prickly_powder_on_another_pokemon_leaves_power_of_alchemy_on() {
        let board = vec![
            PlayedCard::from_id(CardId::A1211Snorlax),
            PlayedCard::from_id(CardId::B2097AlolanMuk),
            PlayedCard::from_id(CardId::A2b035GiratinaEx),
        ];
        assert!(!giratina_ability_offered(board, 2, true));
    }

    /// Must not change: with no Alolan Muk in play the Ability is offered.
    #[test]
    fn giratina_ability_is_offered_without_alolan_muk() {
        let board = vec![
            PlayedCard::from_id(CardId::A1211Snorlax),
            PlayedCard::from_id(CardId::A2b035GiratinaEx),
        ];
        assert!(giratina_ability_offered(board, 1, false));
    }
}

/// 5. Metal Core Barrier: "takes -50 damage from attacks from your opponent's Pokémon". Nothing
/// comes off the damage its own side's attack does to it (card text).
mod metal_core_barrier {
    use deckgym::{
        actions::Action,
        card_ids::CardId,
        database::get_card_by_enum,
        models::{EnergyType, PlayedCard},
        test_support::{attack_action, get_test_game_with_board},
    };

    fn skarmory_with_barrier() -> PlayedCard {
        PlayedCard::from_id(CardId::A2111Skarmory)
            .with_tool(get_card_by_enum(CardId::B2148MetalCoreBarrier))
    }

    /// Must change: Great Tusk's Shaking Stomp does its 20 to its own Benched Skarmory.
    #[test]
    fn the_barrier_does_not_cut_its_own_sides_attack() {
        let mut game = get_test_game_with_board(
            vec![
                PlayedCard::from_id(CardId::B3a034GreatTusk)
                    .with_energy(vec![EnergyType::Fighting, EnergyType::Fighting]),
                skarmory_with_barrier(),
            ],
            vec![PlayedCard::from_id(CardId::A1211Snorlax)],
        );
        game.apply_action(&Action {
            actor: 0,
            action: attack_action(CardId::B3a034GreatTusk, 0),
            is_stack: false,
        });

        let state = game.get_state_clone();
        assert_eq!(
            state.in_play_pokemon[0][1].as_ref().unwrap().get_remaining_hp(),
            80 - 20
        );
    }

    /// Must not change: the opponent's attack is still cut by 50 (Vine Whip, 40, does nothing).
    #[test]
    fn the_barrier_still_cuts_the_opponents_attack() {
        let mut game = get_test_game_with_board(
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)
                .with_energy(vec![EnergyType::Grass, EnergyType::Colorless])],
            vec![skarmory_with_barrier()],
        );
        game.apply_action(&Action {
            actor: 0,
            action: attack_action(CardId::A1001Bulbasaur, 0),
            is_stack: false,
        });

        assert_eq!(game.get_state_clone().get_active(1).get_remaining_hp(), 80);
    }

    /// Must not change: without a Barrier the Benched Skarmory takes the same 20.
    #[test]
    fn shaking_stomp_does_20_to_a_bench_without_a_barrier() {
        let mut game = get_test_game_with_board(
            vec![
                PlayedCard::from_id(CardId::B3a034GreatTusk)
                    .with_energy(vec![EnergyType::Fighting, EnergyType::Fighting]),
                PlayedCard::from_id(CardId::A2111Skarmory),
            ],
            vec![PlayedCard::from_id(CardId::A1211Snorlax)],
        );
        game.apply_action(&Action {
            actor: 0,
            action: attack_action(CardId::B3a034GreatTusk, 0),
            is_stack: false,
        });

        let state = game.get_state_clone();
        assert_eq!(
            state.in_play_pokemon[0][1].as_ref().unwrap().get_remaining_hp(),
            80 - 20
        );
    }
}

/// 6. Koga ("Put your Muk or Weezing in the Active Spot into your hand.") goes by the Active
/// Pokémon's name, on every printing. Other names do not count (Dustin, Nov 27, 2026, checked in
/// the game with Alolan Muk, Alolan Muk ex and Team Rocket's Muk; rules/05 #42). The six plain
/// printings after the first set were not tested in the game; they follow the card text.
mod koga_names {
    use deckgym::{
        actions::SimpleAction, card_ids::CardId, database::get_card_by_enum, models::PlayedCard,
        test_support::get_test_game_with_board,
    };

    /// Whether Koga (the printing `koga`, alone in hand) is offered to player 0 with `mine` in
    /// play; `mine[0]` is the Active Pokémon.
    fn koga_offered(koga: CardId, mine: Vec<CardId>) -> bool {
        let mut game = get_test_game_with_board(
            mine.into_iter().map(PlayedCard::from_id).collect(),
            vec![PlayedCard::from_id(CardId::A1001Bulbasaur)],
        );
        let mut state = game.get_state_clone();
        state.hands[0] = vec![get_card_by_enum(koga)];
        game.set_state(state);
        let (actor, actions) = game.get_state_clone().generate_possible_actions();
        assert_eq!(actor, 0);
        actions.iter().any(|a| {
            matches!(&a.action, SimpleAction::Play { trainer_card } if trainer_card.name == "Koga")
        })
    }

    /// `active` in the Active Spot, a Bulbasaur on the Bench, Koga A1 222 in hand.
    fn offered_on(active: CardId) -> bool {
        koga_offered(CardId::A1222Koga, vec![active, CardId::A1001Bulbasaur])
    }

    /// Must change: the six plain Muk and Weezing printings after the first set.
    #[test]
    fn koga_is_offered_on_the_later_muk_and_weezing_printings() {
        for active in [
            CardId::A1a050Weezing,
            CardId::B1a046Muk,
            CardId::B3102Weezing,
            CardId::B3216Muk,
            CardId::B4092Muk,
            CardId::B4217Weezing,
        ] {
            assert!(offered_on(active), "Koga should be offered on {active:?}");
        }
    }

    /// Must not change: the three printings of the first set, and Koga's other printing.
    #[test]
    fn koga_is_offered_on_the_first_printings() {
        for active in [CardId::A1175Muk, CardId::A1177Weezing, CardId::A1243Weezing] {
            assert!(offered_on(active), "Koga should be offered on {active:?}");
        }
        assert!(koga_offered(
            CardId::A1269Koga,
            vec![CardId::A1175Muk, CardId::A1001Bulbasaur]
        ));
    }

    /// Must not change: other names do not count. The first three were checked in the game;
    /// Team Rocket's Weezing ex was not, and follows the same exact-name reading.
    #[test]
    fn koga_is_not_offered_on_other_names() {
        for active in [
            CardId::B2097AlolanMuk,
            CardId::A3111AlolanMukEx,
            CardId::B4a041TeamRocketsMuk,
            CardId::B4a043TeamRocketsWeezingEx,
            CardId::A1001Bulbasaur,
        ] {
            assert!(!offered_on(active), "Koga should not be offered on {active:?}");
        }
    }

    /// Must not change: the Muk or Weezing has to be in the Active Spot.
    #[test]
    fn koga_is_not_offered_for_a_benched_muk_or_weezing() {
        for benched in [CardId::A1175Muk, CardId::B1a046Muk, CardId::B4217Weezing] {
            assert!(
                !koga_offered(CardId::A1222Koga, vec![CardId::A1001Bulbasaur, benched]),
                "Koga should not be offered with {benched:?} only on the Bench"
            );
        }
    }
}
