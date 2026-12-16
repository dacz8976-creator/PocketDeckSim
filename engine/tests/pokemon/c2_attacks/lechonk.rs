use super::*;
use deckgym::test_support::{play_trainer, trainer_from_id};

// Lechonk, Follow the Scent: "Flip a coin. If heads, put a random card from your discard pile into
// your hand."

const LECHONK: CardId = CardId::PC022Lechonk;

/// What a full hand does is open, and the card says so.
#[test]
fn lechonk_needs_one_energy_and_names_its_open_rule() {
    assert_printings(&[(LECHONK, &[Fire])], true);
    assert!(implementation_limitations(LECHONK)[0].contains("10 cards"));
}

fn lechonk_game(seed: u64, hand: &[CardId], discard_pile: &[CardId]) -> Game<'static> {
    let mut game = game_of(seed, vec![ready(LECHONK, &[Fire])], vec![snorlax()]);
    edit(&mut game, |state| {
        state.hands[0] = cards(hand);
        state.discard_piles[0] = cards(discard_pile);
        state.discard_piles[1] = cards(&[CardId::A1129MewtwoEx]);
    });
    game
}

/// Any kind of card, each physical card equally likely, from the attacker's own discard pile only.
#[test]
fn follow_the_scent_returns_any_one_card_on_heads() {
    let pile = [
        CardId::PA001Potion,
        CardId::A1001Bulbasaur,
        CardId::PA001Potion,
        CardId::A1220Misty,
    ];
    let game = lechonk_game(0, &[CardId::A1053Squirtle], &pile);
    let before = game.get_state_clone();
    let branches = forecast(&before, &use_attack(LECHONK));
    assert_close(
        chance(&branches, |after| after.hands == before.hands),
        0.5,
        "tails",
    );
    for (id, expected) in [
        (CardId::PA001Potion, 0.25),
        (CardId::A1001Bulbasaur, 0.125),
        (CardId::A1220Misty, 0.125),
    ] {
        let hand = cards(&[CardId::A1053Squirtle, id]);
        assert_close(
            chance(&branches, |after| after.hands[0] == hand),
            expected,
            &format!("{id:?}"),
        );
    }
    for (_, after) in &branches {
        let total = after.hands[0].len() + after.discard_piles[0].len();
        assert_eq!(total, 5);
        assert_eq!(after.discard_piles[1], before.discard_piles[1]);
        assert_eq!(hp_in(after, 1, 0), 150);
    }
}

#[test]
fn follow_the_scent_played_out_matches_its_forecast() {
    let pile = [CardId::PA001Potion, CardId::A1001Bulbasaur];
    let mut counts = [0; 3];
    for seed in 0..400 {
        let mut game = lechonk_game(seed, &[], &pile);
        attack(&mut game, LECHONK);
        let hand = &game.get_state_clone().hands[0];
        let outcome = match hand.as_slice() {
            [] => 0,
            [card] if *card == get_card_by_enum(CardId::PA001Potion) => 1,
            [card] if *card == get_card_by_enum(CardId::A1001Bulbasaur) => 2,
            other => panic!("{other:?}"),
        };
        counts[outcome] += 1;
    }
    // 200, 100 and 100 on average; over 4 standard deviations either way.
    for (count, expected) in counts.into_iter().zip([200i32, 100, 100]) {
        assert!((count - expected).abs() <= 42, "{counts:?}");
    }
}

/// Will makes the coin heads.
#[test]
fn follow_the_scent_coin_is_covered_by_will() {
    for seed in 0..10 {
        let mut game = lechonk_game(seed, &[CardId::A4156Will], &[]);
        play_trainer(&mut game, 0, trainer_from_id(CardId::A4156Will));
        attack(&mut game, LECHONK);
        let state = game.get_state_clone();
        assert_eq!(state.hands[0], cards(&[CardId::A4156Will]), "seed {seed}");
        assert!(state.discard_piles[0].is_empty());
    }
}

/// Nothing to return, or (the open rule, by analogy with a draw) no room for it: the card stays in
/// the discard pile. With 9 cards there is room for one.
#[test]
fn follow_the_scent_stops_at_an_empty_pile_and_at_10_cards() {
    let game = lechonk_game(0, &[], &[]);
    let branches = forecast(&game.get_state_clone(), &use_attack(LECHONK));
    assert!(branches.iter().all(|(_, after)| after.hands[0].is_empty()));

    for (held, heads) in [(9, 0.5), (10, 0.0)] {
        let game = lechonk_game(0, &vec![CardId::A1053Squirtle; held], &[CardId::A1220Misty]);
        let branches = forecast(&game.get_state_clone(), &use_attack(LECHONK));
        let returned = chance(&branches, |after| after.hands[0].len() == held + 1);
        assert_close(returned, heads, &format!("{held} cards"));
        for (_, after) in &branches {
            assert_eq!(
                after.hands[0].len() + after.discard_piles[0].len(),
                held + 1
            );
        }
    }
}
