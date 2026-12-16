//! The C2 and P-C Trainers where this fork has machinery of its own: exact forecasts, Will and Luxury
//! Coin, the 10-card hand, the bots' observation, and the answers to an attack after it resolves.
use deckgym::{
    actions::{try_forecast_action, Action, SimpleAction},
    card_ids::CardId,
    card_validation::{
        get_implementation_status, implementation_limitations, ImplementationStatus,
    },
    database::get_card_by_enum,
    models::{Card, EnergyType, PlayedCard},
    observation::{PlayerObservation, RevealedKnowledge},
    test_support::{attack_action, get_initialized_game_with_board, trainer_from_id},
    Game, State,
};
use rand::{rngs::StdRng, SeedableRng};
use EnergyType::{Colorless, Darkness, Fighting, Grass, Metal};

const BOMB: CardId = CardId::C2084GiantBomb;
const TEMPLE: CardId = CardId::C2088SunkenTemple;
const CANARI: CardId = CardId::C2085Canari;
const GRIMSLEY: CardId = CardId::C2086Grimsley;
const LIEPARD: CardId = CardId::A1a052Liepard;
/// 180 HP, 120 damage.
const MACHAMP: CardId = CardId::A1146MachampEx;

fn mon(id: CardId) -> PlayedCard {
    PlayedCard::from_id(id)
}

/// 70 HP.
fn bulbasaur() -> PlayedCard {
    mon(CardId::A1001Bulbasaur)
}

/// 250 HP, weak to [L].
fn wailord() -> PlayedCard {
    mon(CardId::B4037WailordEx)
}

fn machamp() -> PlayedCard {
    mon(MACHAMP).with_energy(vec![Fighting; 3])
}

/// Player 0 to act on turn 3, with empty hands and discard piles.
fn game_of(seed: u64, ours: Vec<PlayedCard>, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mut game = get_initialized_game_with_board(seed, 0, 3, ours, theirs);
    edit(&mut game, |state| {
        state.hands = [vec![], vec![]];
        state.discard_piles = [vec![], vec![]];
        state.discard_energies = [vec![], vec![]];
    });
    game
}

fn edit(game: &mut Game<'static>, change: impl FnOnce(&mut State)) {
    let mut state = game.get_state_clone();
    change(&mut state);
    game.set_state(state);
}

/// Lifts the one-Supporter limit for this turn, so two Supporters can be tried together.
fn allow_another_supporter(game: &mut Game<'static>) {
    let mut saved = serde_json::to_value(game.get_state_clone()).unwrap();
    assert_eq!(saved["has_played_support"], true);
    saved["has_played_support"] = false.into();
    game.set_state(serde_json::from_value(saved).unwrap());
}

fn cards(ids: &[CardId]) -> Vec<Card> {
    ids.iter().map(|id| get_card_by_enum(*id)).collect()
}

fn action_of(actor: usize, action: SimpleAction) -> Action {
    Action {
        actor,
        action,
        is_stack: false,
    }
}

fn play_of(id: CardId) -> Action {
    action_of(
        0,
        SimpleAction::Play {
            trainer_card: trainer_from_id(id),
        },
    )
}

fn offered(state: &State, action: &Action) -> bool {
    state.generate_possible_actions().1.contains(action)
}

fn act(game: &mut Game<'static>, action: Action) {
    assert!(
        offered(&game.get_state_clone(), &action),
        "{:?} should be offered",
        action.action
    );
    game.apply_action(&action);
}

fn attack(game: &mut Game<'static>, actor: usize, id: CardId) {
    act(game, action_of(actor, attack_action(id, 0)));
}

fn end_turn(game: &mut Game<'static>, actor: usize) {
    act(game, action_of(actor, SimpleAction::EndTurn));
    game.play_until_stable();
}

/// Takes the pending choice that moves `player`'s Pokémon at `idx` to the Active Spot.
fn move_up(game: &mut Game<'static>, player: usize, idx: usize) {
    let (_, choices) = game.get_state_clone().generate_possible_actions();
    let choice = choices
        .iter()
        .find(|choice| {
            matches!(choice.action, SimpleAction::Activate { player: p, in_play_idx }
                | SimpleAction::Promote { player: p, in_play_idx } if (p, in_play_idx) == (player, idx))
        })
        .unwrap_or_else(|| panic!("no way to move {idx} up: {choices:?}"))
        .clone();
    game.apply_action(&choice);
    game.play_until_stable();
}

/// Every branch of the exact forecast of an offered `action`: its probability and the state after it.
fn forecast(state: &State, action: &Action) -> Vec<(f64, State)> {
    assert!(
        offered(state, action),
        "{:?} should be offered",
        action.action
    );
    let (probabilities, mutations) = try_forecast_action(state, action)
        .expect("the forecast should be exactly priced")
        .into_branches();
    assert!((probabilities.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    probabilities
        .into_iter()
        .zip(mutations)
        .map(|(probability, mutation)| {
            let mut next = state.clone();
            mutation(&mut StdRng::seed_from_u64(0), &mut next, action);
            (probability, next)
        })
        .collect()
}

/// Remaining HP of every Pokémon `player` has in play, Active first.
fn hps(game: &Game<'static>, player: usize) -> Vec<u32> {
    game.get_state_clone()
        .enumerate_in_play_pokemon(player)
        .map(|(_, pokemon)| pokemon.get_remaining_hp())
        .collect()
}

fn with_tool(holder: PlayedCard, tool: CardId) -> PlayedCard {
    holder.with_tool(get_card_by_enum(tool))
}

fn set_temple(game: &mut Game<'static>) {
    edit(game, |state| {
        state.active_stadium = Some(get_card_by_enum(TEMPLE));
    });
}

#[test]
fn every_printing_is_playable_and_only_giant_bomb_names_an_open_rule() {
    for id in [
        CardId::C2083SilverFeather,
        CardId::C2099SilverFeather,
        CANARI,
        CardId::C2106Canari,
        GRIMSLEY,
        CardId::C2107Grimsley,
        CardId::C2087YoungExpeditioner,
        CardId::C2108YoungExpeditioner,
        TEMPLE,
        CardId::PC023Alder,
    ] {
        assert_eq!(
            get_implementation_status(id),
            ImplementationStatus::Complete,
            "{id:?}"
        );
    }
    assert_eq!(
        get_implementation_status(BOMB),
        ImplementationStatus::RulesUnverified
    );
    assert_eq!(implementation_limitations(BOMB).len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Canari: "Put 2 random Basic [L] Pokémon from your deck into your hand."
// ---------------------------------------------------------------------------------------------

/// A deck of two Pikachu, a Voltorb and cards Canari doesn't take.
const DECK: [CardId; 6] = [
    CardId::A1094Pikachu,
    CardId::A1001Bulbasaur,
    CardId::A1094Pikachu,
    CardId::A1099Voltorb,
    CardId::A1095Raichu,
    CardId::PA001Potion,
];

#[test]
fn canari_prices_every_pair_by_its_chance() {
    let mut game = game_of(0, vec![bulbasaur()], vec![bulbasaur()]);
    edit(&mut game, |state| {
        state.hands[0] = cards(&[CANARI]);
        state.decks[0].cards = cards(&DECK);
    });
    let branches = forecast(&game.get_state_clone(), &play_of(CANARI));
    let twins: f64 = branches
        .iter()
        .filter(|(_, next)| next.hands[0] == cards(&[CardId::A1094Pikachu, CardId::A1094Pikachu]))
        .map(|(probability, _)| probability)
        .sum();
    assert!((twins - 1.0 / 3.0).abs() < 1e-9, "{twins}");
    for (_, next) in &branches {
        assert_eq!((next.hands[0].len(), next.decks[0].cards.len()), (2, 4));
        assert!(next.hands[0]
            .iter()
            .all(|card| cards(&DECK[2..4]).contains(card)));
    }
}

/// Nothing is drawn past 10 cards: a hand of 9 after Canari takes 1, one of 10 takes none.
#[test]
fn canari_stops_at_ten_cards_in_hand() {
    for (others, taken) in [(8, 2), (9, 1), (10, 0)] {
        let mut game = game_of(0, vec![bulbasaur()], vec![bulbasaur()]);
        edit(&mut game, |state| {
            state.hands[0] = vec![get_card_by_enum(CardId::A1033Charmander); others];
            state.hands[0].extend(cards(&[CANARI]));
            state.decks[0].cards = cards(&DECK);
        });
        act(&mut game, play_of(CANARI));
        let state = game.get_state_clone();
        assert_eq!(state.hands[0].len(), others + taken);
        assert_eq!(state.decks[0].cards.len(), 6 - taken);
    }
}

/// rules/04: what the player can see decides. A deck with no Basic [L] Pokémon is still searched; an
/// empty deck blocks the card.
#[test]
fn canari_is_blocked_only_by_an_empty_deck() {
    for (deck, playable) in [(vec![], false), (cards(&[CardId::PA001Potion]), true)] {
        let mut game = game_of(0, vec![bulbasaur()], vec![bulbasaur()]);
        edit(&mut game, |state| {
            state.hands[0] = cards(&[CANARI]);
            state.decks[0].cards = deck;
        });
        assert_eq!(offered(&game.get_state_clone(), &play_of(CANARI)), playable);
    }
}

/// What Canari took is not shown to the opponent: two games that differ only in it look the same.
#[test]
fn canari_shows_the_opponent_nothing() {
    let after = |deck: &[CardId]| {
        let mut game = game_of(5, vec![bulbasaur()], vec![bulbasaur()]);
        edit(&mut game, |state| {
            state.hands[0] = cards(&[CANARI]);
            state.decks[0].cards = cards(deck);
        });
        act(&mut game, play_of(CANARI));
        let seen = PlayerObservation::from_state(
            &game.get_state_clone(),
            1,
            &RevealedKnowledge::default(),
        );
        serde_json::to_string(&seen).unwrap()
    };
    let pikachu = after(&[CardId::A1094Pikachu; 4]);
    assert_eq!(pikachu, after(&[CardId::A1099Voltorb; 4]));
}

// ---------------------------------------------------------------------------------------------
// Grimsley: "Flip a coin. If heads, during this turn, attacks used by your Liepard or Bisharp do
// +100 damage to your opponent's Active Pokémon."
// ---------------------------------------------------------------------------------------------

fn grimsley_game(seed: u64, bench: CardId, hand: &[CardId]) -> Game<'static> {
    let liepard = mon(LIEPARD).with_energy(vec![Darkness]);
    let mut game = game_of(seed, vec![liepard, mon(bench)], vec![wailord()]);
    edit(&mut game, |state| state.hands[0] = cards(hand));
    game
}

/// The damage Liepard's 40-damage Slash does to Wailord ex.
fn slash_damage(mut state: State) -> u32 {
    let slash = action_of(0, attack_action(LIEPARD, 0));
    let (_, mut mutations) = try_forecast_action(&state, &slash).unwrap().into_branches();
    assert_eq!(mutations.len(), 1);
    mutations.remove(0)(&mut StdRng::seed_from_u64(0), &mut state, &slash);
    250 - state.get_active(1).get_remaining_hp()
}

#[test]
fn grimsley_is_one_coin_in_the_forecast() {
    let game = grimsley_game(0, CardId::A1001Bulbasaur, &[GRIMSLEY]);
    let branches = forecast(&game.get_state_clone(), &play_of(GRIMSLEY));
    let mut outcomes: Vec<(f64, u32)> = branches
        .into_iter()
        .map(|(probability, next)| (probability, slash_damage(next)))
        .collect();
    outcomes.sort_by_key(|(_, damage)| *damage);
    assert_eq!(outcomes, vec![(0.5, 40), (0.5, 140)]);
}

/// Will makes the coin heads, and is used up by it.
#[test]
fn will_makes_grimsleys_coin_heads_in_play_and_in_the_forecast() {
    for seed in 0..20 {
        let mut game = grimsley_game(seed, CardId::A1001Bulbasaur, &[CardId::A4156Will, GRIMSLEY]);
        act(&mut game, play_of(CardId::A4156Will));
        allow_another_supporter(&mut game);
        for (probability, next) in forecast(&game.get_state_clone(), &play_of(GRIMSLEY)) {
            assert_eq!((probability, slash_damage(next)), (1.0, 140));
        }
        act(&mut game, play_of(GRIMSLEY));
        assert_eq!(slash_damage(game.get_state_clone()), 140, "seed {seed}");
    }
}

/// Gholdengo's Luxury Coin: "when you flip any coins for an effect of your Trainer cards, you may
/// ignore all results of those coin flips and begin flipping those coins again."
#[test]
fn luxury_coin_can_flip_grimsleys_coin_again() {
    for gholdengo in [CardId::B4a051Gholdengo, CardId::B4a109Gholdengo] {
        let mut after_reroll = std::collections::BTreeSet::new();
        for seed in 0..40 {
            let mut game = grimsley_game(seed, gholdengo, &[GRIMSLEY]);
            act(&mut game, play_of(GRIMSLEY));
            let paused = game.get_state_clone();
            let pending = paused
                .pending_trainer_coin_choice
                .as_ref()
                .expect("the coin should wait for Luxury Coin");
            let heads = pending.flips[0];
            assert_eq!(pending.flips.len(), 1);
            assert_eq!(paused.discard_piles[0], cards(&[GRIMSLEY]));

            let choice = |action| Action {
                actor: 0,
                action,
                is_stack: true,
            };
            let keep = choice(SimpleAction::KeepTrainerCoinResults);
            let reroll = choice(SimpleAction::RerollTrainerCoins {
                luxury_coin_in_play_idx: 1,
            });
            let kept = forecast(&paused, &keep);
            assert_eq!(kept.len(), 1);
            assert_eq!(
                slash_damage(kept[0].1.clone()),
                if heads { 140 } else { 40 }
            );
            let mut rerolled: Vec<(f64, u32)> = forecast(&paused, &reroll)
                .into_iter()
                .map(|(probability, next)| (probability, slash_damage(next)))
                .collect();
            rerolled.sort_by_key(|(_, damage)| *damage);
            assert_eq!(rerolled, vec![(0.5, 40), (0.5, 140)]);

            act(&mut game, reroll);
            assert!(game.get_state_clone().luxury_coin_used_this_turn[0]);
            after_reroll.insert((heads, slash_damage(game.get_state_clone())));
        }
        assert_eq!(
            after_reroll.len(),
            4,
            "either first face, then either damage: {after_reroll:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Giant Bomb: "If the Pokémon this card is attached to is in the Active Spot and takes 120 or more
// damage from an attack from your opponent's Pokémon, do 80 damage to the Attacking Pokémon."
// ---------------------------------------------------------------------------------------------

/// Throh's attack does 70, raised here to 120 by five Giovanni, and then switches the holder out.
#[test]
fn giant_bomb_goes_off_after_the_attack_has_moved_its_holder_to_the_bench() {
    let throh = CardId::B3085Throh;
    let theirs = vec![with_tool(wailord(), BOMB), bulbasaur()];
    let mut game = game_of(0, vec![mon(throh).with_energy(vec![Fighting; 3])], theirs);
    for _ in 0..5 {
        edit(&mut game, |state| {
            state.hands[0] = cards(&[CardId::A1223Giovanni]);
        });
        act(&mut game, play_of(CardId::A1223Giovanni));
        allow_another_supporter(&mut game);
    }
    attack(&mut game, 0, throh);
    game.play_until_stable();
    // Wailord ex (70 + 50) is on the Bench; Throh has 100 HP.
    assert_eq!(hps(&game, 1), vec![70, 250 - 120]);
    assert_eq!(hps(&game, 0), vec![100 - 80]);
}

/// Celebi's Temporal Leaves does 40, raised by two Togekiss (+60) and Weakness (+20) to 120 on Palossand,
/// and devolves it. The Tool stays attached, and its holder took the 120 in the Active Spot. A Palossand
/// with no card under it is not devolved, and answers the same.
#[test]
fn giant_bomb_goes_off_after_the_attack_has_devolved_its_holder() {
    let celebi = CardId::A4a006Celebi;
    for devolves in [true, false] {
        for (tool, left) in [(CardId::A2148RockyHelmet, 50), (BOMB, 0)] {
            let mut palossand = with_tool(mon(CardId::C2059Palossand), tool);
            if devolves {
                palossand.cards_behind = cards(&[CardId::C2058Sandygast]);
            }
            let mut game = game_of(
                0,
                vec![
                    mon(celebi).with_energy(vec![Grass; 2]),
                    mon(CardId::C2041Togekiss),
                    mon(CardId::C2041Togekiss),
                ],
                vec![palossand, wailord()],
            );
            attack(&mut game, 0, celebi);
            let state = game.get_state_clone();
            assert_eq!(state.hands[1].len(), usize::from(devolves));
            // Sandygast has fewer than 120 HP, so devolving Knocks it out.
            let (ours, theirs) = (u8::from(devolves), u8::from(left == 0));
            assert_eq!(state.points, [ours, theirs], "{tool:?} {devolves}");
            let still_there = state
                .enumerate_in_play_pokemon(0)
                .find(|(_, pokemon)| pokemon.get_name() == "Celebi")
                .map_or(0, |(_, pokemon)| pokemon.get_remaining_hp());
            assert_eq!(still_there, left, "{tool:?} {devolves}");
        }
    }
}

/// Rocky Helmet and Giant Bomb on one Pokémon (Revavroom's Dual Customization), and two Giant Bombs:
/// each Tool does its own damage.
#[test]
fn each_tool_of_one_holder_answers_the_hit() {
    for (tools, damage) in [([BOMB, CardId::A2148RockyHelmet], 100), ([BOMB, BOMB], 160)] {
        let holder = mon(CardId::B4115Revavroom).with_tools(cards(&tools));
        let mut game = game_of(0, vec![machamp()], vec![holder, bulbasaur()]);
        attack(&mut game, 0, MACHAMP);
        assert_eq!(hps(&game, 0), vec![180 - damage], "{tools:?}");
    }
}

/// Mega Kangaskhan ex: "This attack is used twice in a row. The second attack does 40 damage." These
/// are two attacks of 80 and 40, so neither does 120.
#[test]
fn giant_bomb_does_not_add_up_two_attacks() {
    let kangaskhan = CardId::B2127MegaKangaskhanEx;
    let attacker = mon(kangaskhan).with_energy(vec![Colorless; 3]);
    let full = attacker.get_remaining_hp();
    let mut game = game_of(0, vec![attacker], vec![with_tool(wailord(), BOMB)]);
    attack(&mut game, 0, kangaskhan);
    game.play_until_stable();
    assert_eq!(hps(&game, 1), vec![250 - 80 - 40]);
    assert_eq!(hps(&game, 0), vec![full]);
}

/// The hit back an attack left is damage from an attack (rules/02 section 4), so 120 or more of it sets
/// off the Attacking Pokémon's own Giant Bomb. Chesnaught's Needle Lariat hits back for 80 on a Sandslash
/// weak to [G]: 80 + 20, or 80 x 2 under Bounded Field.
#[test]
fn giant_bomb_on_the_attacker_answers_a_hit_back_of_120() {
    let chesnaught = CardId::B2010Chesnaught;
    let sandslash = CardId::A1138Sandslash;
    for (stadium, answer) in [(None, 0), (Some(CardId::B3155BoundedField), 80)] {
        let attacker = mon(chesnaught).with_energy(vec![Grass; 4]);
        let mut game = game_of(0, vec![attacker, bulbasaur()], vec![wailord(), bulbasaur()]);
        attack(&mut game, 0, chesnaught);
        end_turn(&mut game, 0);
        edit(&mut game, |state| {
            state.active_stadium = stadium.map(get_card_by_enum);
            state.in_play_pokemon[1][0] = Some(with_tool(
                mon(sandslash).with_energy(vec![Fighting; 3]),
                BOMB,
            ));
        });
        attack(&mut game, 1, sandslash);
        game.play_until_stable();
        // Sandslash did 70, and its 100 HP are gone either way.
        assert_eq!(hps(&game, 0), vec![160 - 70 - answer, 70], "{stadium:?}");
        assert_eq!(hps(&game, 1), vec![70], "{stadium:?}");
    }
}

/// A bot that looks one attack ahead sees the 80 damage: the forecast of the attack carries it.
#[test]
fn giant_bomb_shows_in_the_forecast() {
    let game = game_of(0, vec![machamp()], vec![with_tool(wailord(), BOMB)]);
    let observed =
        PlayerObservation::from_state(&game.get_state_clone(), 0, &RevealedKnowledge::default())
            .search_state(&mut StdRng::seed_from_u64(9));
    for (_, next) in forecast(&observed, &action_of(0, attack_action(MACHAMP, 0))) {
        assert_eq!(next.get_active(0).get_remaining_hp(), 180 - 80);
    }
}

// ---------------------------------------------------------------------------------------------
// Sunken Temple: "Prevent all damage done to Benched Pokémon (both yours and your opponent's) by the
// opponent's attacks and Abilities."
// ---------------------------------------------------------------------------------------------

/// Bisharp's Night Slash does 60 and switches Bisharp with a Benched Pokémon, so whatever answers the
/// hit lands on the Bench. An Ability's answer (Druddigon's Rough Skin, 20) and the hit back an attack
/// left (Togedemaru's Bristling Spikes, 30) are prevented; Rocky Helmet is a Tool and Giant Bomb too.
#[test]
fn sunken_temple_stops_the_answer_of_an_ability_or_an_attack_to_a_benched_attacker() {
    let bisharp = CardId::B3120Bisharp;
    for (temple, ability, hit_back, tool) in [(false, 20, 30, 20), (true, 0, 0, 20)] {
        let defenders = [
            (mon(CardId::A1a056Druddigon), ability),
            (
                mon(CardId::A3b048Togedemaru).with_energy(vec![Metal; 2]),
                hit_back,
            ),
            (with_tool(wailord(), CardId::A2148RockyHelmet), tool),
            (
                with_tool(mon(CardId::A1a056Druddigon), CardId::A2148RockyHelmet),
                ability + tool,
            ),
        ];
        for (defender, answer) in defenders {
            let name = defender.get_name();
            let togedemaru = name == "Togedemaru";
            let mut game = game_of(
                0,
                vec![
                    mon(bisharp).with_energy(vec![Colorless; 2]),
                    mon(CardId::A1211Snorlax),
                ],
                vec![defender, bulbasaur()],
            );
            let mut hurt = 0;
            if togedemaru {
                end_turn(&mut game, 0);
                attack(&mut game, 1, CardId::A3b048Togedemaru);
                game.play_until_stable();
                end_turn(&mut game, 1);
                hurt = 90 - hps(&game, 0)[0];
                assert!(hurt > 0);
            }
            if temple {
                set_temple(&mut game);
            }
            attack(&mut game, 0, bisharp);
            move_up(&mut game, 0, 1);
            assert_eq!(
                hps(&game, 0),
                vec![150, 90 - hurt - answer],
                "{name}, temple {temple}"
            );
        }
    }
}

/// Armaldo's Abyssal Drop Knocks Out whatever is in the chosen spot. That is no damage, so neither
/// Sunken Temple nor a Protective Poncho stops it on the Bench.
#[test]
fn sunken_temple_does_not_stop_a_knock_out_that_is_not_damage() {
    let armaldo = CardId::B4082Armaldo;
    for (temple, poncho) in [(false, false), (true, false), (false, true)] {
        let mut benched = mon(CardId::A1211Snorlax);
        if poncho {
            benched = with_tool(benched, CardId::B2147ProtectivePoncho);
        }
        let mut game = game_of(
            0,
            vec![mon(armaldo).with_energy(vec![Fighting; 3])],
            vec![bulbasaur(), benched],
        );
        if temple {
            set_temple(&mut game);
        }
        attack(&mut game, 0, armaldo);
        let (_, choices) = game.get_state_clone().generate_possible_actions();
        let spot = choices
            .iter()
            .find(|choice| {
                matches!(
                    choice.action,
                    SimpleAction::ScheduleDelayedSpotDamage {
                        target_player: 1,
                        target_in_play_idx: 1,
                        ..
                    }
                )
            })
            .expect("the Bench spot should be offered")
            .clone();
        game.apply_action(&spot);
        game.play_until_stable();
        end_turn(&mut game, 0);
        assert_eq!(hps(&game, 1), vec![70, 150]);
        end_turn(&mut game, 1);
        assert_eq!(hps(&game, 1), vec![70], "temple {temple}, poncho {poncho}");
        assert_eq!(game.get_state_clone().points, [1, 0]);
    }
}

// ---------------------------------------------------------------------------------------------
// Young Expeditioner
// ---------------------------------------------------------------------------------------------

/// "from attacks": the hit back an attack left is one too, but it lands on its own player's turn, so
/// the card is already over. Two copies add up (rules/02: several reductions add up).
#[test]
fn two_young_expeditioners_add_up() {
    let mut game = game_of(0, vec![mon(CardId::A1211Snorlax)], vec![machamp()]);
    for id in [
        CardId::C2087YoungExpeditioner,
        CardId::C2108YoungExpeditioner,
    ] {
        edit(&mut game, |state| state.hands[0] = cards(&[id]));
        act(&mut game, play_of(id));
        allow_another_supporter(&mut game);
    }
    end_turn(&mut game, 0);
    attack(&mut game, 1, MACHAMP);
    // 120 + 20 for Weakness - 40.
    assert_eq!(hps(&game, 0), vec![150 - 100]);
}
