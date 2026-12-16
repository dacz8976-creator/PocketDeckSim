use super::*;
use deckgym::{
    models::StatusCondition,
    observation::{
        hidden_continuation_reason, with_public_pricing, PlayerObservation, RevealedKnowledge,
    },
};

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(
        &[
            (CardId::C2048Sinistea, &[Fire]),
            (CardId::C2049Polteageist, &[Psychic]),
            (CardId::C2094Polteageist, &[Psychic]),
        ],
        false,
    );
}

// Sinistea, Dual Draw: "Each player draws a card."

fn sinistea_game(hand_sizes: [usize; 2], deck_sizes: [usize; 2]) -> Game<'static> {
    let mut game = game_of(
        0,
        vec![ready(CardId::C2048Sinistea, &[Fire])],
        vec![snorlax()],
    );
    edit(&mut game, |state| {
        for player in 0..2 {
            state.hands[player] = cards(&vec![CardId::PA001Potion; hand_sizes[player]]);
            let mut deck = cards(&[
                CardId::A1033Charmander,
                CardId::A1053Squirtle,
                CardId::A1220Misty,
            ]);
            deck.truncate(deck_sizes[player]);
            state.decks[player].cards = deck;
        }
    });
    game
}

#[test]
fn dual_draw_gives_each_player_the_top_card_of_their_own_deck() {
    for (hands, decks, drawn) in [
        ([2, 3], [3, 3], [1, 1]),
        // A full hand or an empty deck stops only its own player's draw.
        ([10, 3], [3, 3], [0, 1]),
        ([2, 10], [3, 3], [1, 0]),
        ([2, 3], [0, 3], [0, 1]),
        ([2, 3], [3, 0], [1, 0]),
    ] {
        let mut game = sinistea_game(hands, decks);
        let before = game.get_state_clone();
        let branches = forecast(&before, &use_attack(CardId::C2048Sinistea));
        assert_eq!(branches.len(), 1);
        attack(&mut game, CardId::C2048Sinistea);
        game.play_until_stable();
        let after = game.get_state_clone();
        for player in 0..2 {
            let mut hand = before.hands[player].clone();
            hand.extend(
                before.decks[player]
                    .cards
                    .iter()
                    .take(drawn[player])
                    .cloned(),
            );
            assert_eq!(
                after.hands[player], hand,
                "{hands:?} {decks:?} player {player}"
            );
            assert_eq!(branches[0].1.hands[player], hand);
            assert_eq!(
                after.decks[player].cards[..],
                before.decks[player].cards[drawn[player]..]
            );
        }
        assert_eq!(hp(&game, 1, 0), 150);
    }
}

/// A bot can look past Dual Draw without learning either card: its own is whatever its sampled deck
/// order gives, the opponent's stays Unknown, and after the attack it sees only its own new card.
#[test]
fn dual_draw_shows_neither_player_the_others_card() {
    let dual_draw = use_attack(CardId::C2048Sinistea);
    let mut game = sinistea_game([2, 3], [3, 3]);
    let observation = game.observation(0);
    let sampled = observation.search_state(&mut StdRng::seed_from_u64(5));
    assert_eq!(hidden_continuation_reason(&sampled, &dual_draw), None);
    let after = &forecast(&sampled, &dual_draw)[0].1;
    assert_eq!(after.hands[0].len(), 3);
    assert!(!after.hands[0].contains(&Card::Unknown));
    assert_eq!(after.hands[1], vec![Card::Unknown; 4]);

    // Other cards in the opponent's deck and another order of its own change nothing it sees.
    let mut other = game.get_state_clone();
    other.decks[0].cards.reverse();
    other.decks[1].cards = cards(&[CardId::PA001Potion; 3]);
    assert_eq!(
        PlayerObservation::from_state(&other, 0, &RevealedKnowledge::default()),
        observation
    );

    game.apply_action(&dual_draw);
    for player in 0..2 {
        let opponent = 1 - player;
        let seen = game.observation(player);
        let hand = game.get_state_clone().hands[opponent].len();
        assert_eq!(
            seen.visible_state().hands[opponent],
            vec![Card::Unknown; hand]
        );
        assert!(seen.revealed.opponent_hand.is_empty());
        assert!(seen.revealed.deck_top.iter().all(Vec::is_empty));
    }
}

// Polteageist, Poltergeist: "Look at your opponent's hand, and this attack does 40 damage for each
// Trainer card you find there."

const POLTEAGEISTS: [CardId; 2] = [CardId::C2049Polteageist, CardId::C2094Polteageist];

fn poltergeist_game(id: CardId, theirs: PlayedCard, hand: &[CardId]) -> Game<'static> {
    let mut game = game_of(0, vec![ready(id, &[Psychic])], vec![theirs]);
    edit(&mut game, |state| {
        state.hands[0] = cards(&[CardId::PA001Potion, CardId::A1220Misty]);
        state.hands[1] = cards(hand);
    });
    game
}

/// Every kind of Trainer card counts (Item, Supporter, Tool, Stadium and Fossil), the printed 40 is
/// not added on top, and the attacker's own hand doesn't count.
#[test]
fn poltergeist_does_40_for_each_trainer_card_in_the_opponents_hand() {
    for id in POLTEAGEISTS {
        for (hand, damage) in [
            (vec![], 0),
            (vec![CardId::A1001Bulbasaur, CardId::A1053Squirtle], 0),
            (vec![CardId::A1001Bulbasaur, CardId::PA001Potion], 40),
            (
                vec![
                    CardId::PA001Potion,
                    CardId::PA001Potion,
                    CardId::A1220Misty,
                    CardId::A2147GiantCape,
                    CardId::B4a072Arcade,
                    CardId::A1216HelixFossil,
                ],
                240,
            ),
        ] {
            let mut game = poltergeist_game(id, wailord(), &hand);
            let before = game.get_state_clone();
            let branches = forecast(&before, &use_attack(id));
            assert_eq!(branches.len(), 1);
            assert_eq!(
                250 - hp_in(&branches[0].1, 1, 0),
                damage,
                "{id:?}, {hand:?}"
            );
            attack(&mut game, id);
            assert_eq!(250 - hp(&game, 1, 0), damage, "{id:?}, {hand:?}");
            assert_eq!(
                game.get_state_clone().hands,
                before.hands,
                "the cards stay in hand"
            );
        }
    }
}

/// rules/05 #11: an attack whose own damage is 0 does 0, Weakness or not. Machamp is weak to [P].
#[test]
fn poltergeist_that_finds_no_trainer_card_ignores_weakness() {
    for (hand, remaining) in [(CardId::A1001Bulbasaur, 150), (CardId::PA001Potion, 90)] {
        let machamp = PlayedCard::from_id(CardId::C2052Machamp);
        let mut game = poltergeist_game(CardId::C2049Polteageist, machamp, &[hand]);
        attack(&mut game, CardId::C2049Polteageist);
        assert_eq!(hp(&game, 1, 0), remaining);
    }
}

/// Before the attack the opponent's hand is hidden: hands with and without Trainer cards look the
/// same to the attacker, and a bot's search stops at the attack instead of pricing it from them.
#[test]
fn poltergeist_tells_a_bot_nothing_before_it_is_used() {
    for id in POLTEAGEISTS {
        let views: Vec<PlayerObservation> = [
            [CardId::PA001Potion, CardId::A1220Misty],
            [CardId::A1001Bulbasaur, CardId::A1053Squirtle],
        ]
        .iter()
        .map(|hand| {
            let game = poltergeist_game(id, wailord(), hand);
            let mut state = game.get_state_clone();
            state.decks[1].cards = cards(&[CardId::A1001Bulbasaur; 4]);
            PlayerObservation::from_state(&state, 0, &RevealedKnowledge::default())
        })
        .collect();
        assert_eq!(views[0], views[1]);
        for seed in 0..4 {
            let sampled = views[0].search_state(&mut StdRng::seed_from_u64(seed));
            assert_eq!(sampled.hands[1], vec![Card::Unknown; 2]);
            assert_eq!(
                hidden_continuation_reason(&sampled, &use_attack(id)),
                Some("effect or choice depends on unrevealed opponent cards")
            );
        }
    }
}

/// The `kp` bots' public pricing counts only Trainer cards they have really seen: an unseen hand is
/// worth 0 damage, whatever it holds, and stays Unknown after the attack in their search.
#[test]
fn poltergeist_under_public_pricing_counts_only_cards_already_seen() {
    let id = CardId::C2049Polteageist;
    let hand = [
        CardId::PA001Potion,
        CardId::A1220Misty,
        CardId::A1053Squirtle,
    ];
    let mut game = poltergeist_game(id, wailord(), &hand);
    edit(&mut game, |state| {
        state.decks[1].cards = cards(&[CardId::PA001Potion; 4])
    });
    for (seen, damage) in [(0, 0), (1, 40), (3, 80)] {
        let known = RevealedKnowledge {
            opponent_hand: cards(&hand[..seen]),
            ..Default::default()
        };
        let observation = PlayerObservation::from_state(&game.get_state_clone(), 0, &known);
        let sampled = observation.search_state(&mut StdRng::seed_from_u64(9));
        with_public_pricing(|| {
            assert_eq!(hidden_continuation_reason(&sampled, &use_attack(id)), None);
            let branches = forecast(&sampled, &use_attack(id));
            assert_eq!(branches.len(), 1);
            assert_eq!(250 - hp_in(&branches[0].1, 1, 0), damage, "{seen} seen");
            assert_eq!(branches[0].1.hands[1], sampled.hands[1]);
        });
    }
}

/// The attack's look is remembered as Hand Scope's is: the attacker knows those cards, and only
/// those. The opponent learns nothing of the attacker's hand.
#[test]
fn poltergeist_shows_the_attacker_the_hand_it_looked_at() {
    let id = CardId::C2049Polteageist;
    let hand = [CardId::A1001Bulbasaur, CardId::PA001Potion];
    let mut game = poltergeist_game(id, wailord(), &hand);
    assert_eq!(
        game.observation(0).visible_state().hands[1],
        vec![Card::Unknown; 2]
    );
    attack(&mut game, id);

    let attacker = game.observation(0);
    assert_eq!(attacker.revealed.opponent_hand, cards(&hand));
    assert_eq!(attacker.visible_state().hands[1], cards(&hand));
    assert!(attacker.visible_state().decks[1]
        .cards
        .iter()
        .all(|card| *card == Card::Unknown));
    let defender = game.observation(1);
    assert!(defender.revealed.opponent_hand.is_empty());
    assert_eq!(defender.visible_state().hands[0], vec![Card::Unknown; 2]);

    // The card the opponent then draws for their turn is hidden; the two that were seen are still
    // there. Once the hand changes in any other way, nothing of it is claimed to be known.
    end_turn(&mut game, 0);
    let mut seen = cards(&hand);
    seen.push(Card::Unknown);
    assert_eq!(game.observation(0).visible_state().hands[1], seen);
    act(
        &mut game,
        action_of(1, SimpleAction::Place(get_card_by_enum(hand[0]), 1)),
    );
    assert_eq!(
        game.observation(0).visible_state().hands[1],
        vec![Card::Unknown; 2]
    );
}

/// A Confused Polteageist whose coin is tails does not attack, so it doesn't look either.
#[test]
fn poltergeist_stopped_by_confusion_looks_at_nothing() {
    let id = CardId::C2049Polteageist;
    let (mut heads, mut tails) = (0, 0);
    for seed in 0..20 {
        let confused = ready(id, &[Psychic]).with_status_condition(StatusCondition::Confused);
        let mut game = game_of(seed, vec![confused], vec![wailord()]);
        edit(&mut game, |state| {
            state.hands[1] = cards(&[CardId::PA001Potion])
        });
        attack(&mut game, id);
        let looked = !game.observation(0).revealed.opponent_hand.is_empty();
        assert_eq!(looked, hp(&game, 1, 0) == 210, "seed {seed}");
        if looked {
            heads += 1;
        } else {
            tails += 1;
        }
    }
    assert!(heads > 0 && tails > 0);
}
