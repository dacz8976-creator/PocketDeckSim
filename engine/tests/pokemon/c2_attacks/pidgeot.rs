//! Pidgeot's Mach Draw: "Once during your turn, you may use this Ability. Draw a card."
use super::*;
use deckgym::observation::hidden_continuation_reason;

const PIDGEOT: CardId = CardId::C2078Pidgeot;

#[test]
fn pidgeot_needs_its_printed_energy() {
    assert_printings(&[(PIDGEOT, &[Fire, Water])], false);
}

/// Two Pidgeot, Active and Benched, with `hand` Potions in hand and `deck` cards in the deck.
fn pidgeot_game(hand: usize, deck: usize) -> Game<'static> {
    let pidgeot = || PlayedCard::from_id(PIDGEOT);
    let mut game = game_of(0, vec![pidgeot(), pidgeot()], vec![snorlax()]);
    edit(&mut game, |state| {
        state.hands[0] = cards(&vec![CardId::PA001Potion; hand]);
        let mut cards = cards(&[
            CardId::A1033Charmander,
            CardId::A1053Squirtle,
            CardId::A1220Misty,
        ]);
        cards.truncate(deck);
        state.decks[0].cards = cards;
    });
    game
}

#[test]
fn mach_draw_draws_the_top_card_once_a_turn_for_each_pidgeot() {
    let mut game = pidgeot_game(2, 3);
    let deck = game.get_state_clone().decks[0].cards.clone();
    for (idx, drawn) in [(0, 1), (1, 2)] {
        act(&mut game, use_ability(0, idx));
        game.play_until_stable();
        let state = game.get_state_clone();
        assert_eq!(state.hands[0][2..], deck[..drawn]);
        assert_eq!(state.decks[0].cards[..], deck[drawn..]);
        assert!(!is_offered(&state, &use_ability(0, idx)));
        assert_eq!(state.current_player, 0);
    }
}

/// rules/01 section 5: a draw past 10 cards is skipped and the card stays in the deck.
#[test]
fn mach_draw_with_a_full_hand_leaves_the_card_in_the_deck() {
    let mut game = pidgeot_game(10, 3);
    let before = game.get_state_clone();
    act(&mut game, use_ability(0, 0));
    game.play_until_stable();
    let after = game.get_state_clone();
    assert_eq!(after.hands[0], before.hands[0]);
    assert_eq!(after.decks[0].cards, before.decks[0].cards);
}

/// "Any card that draws is blocked when your deck is empty" (rules/04 section 6).
#[test]
fn mach_draw_is_not_offered_with_an_empty_deck() {
    let state = pidgeot_game(2, 0).get_state_clone();
    assert!(!is_offered(&state, &use_ability(0, 0)));
}

/// The deck's order is hidden. Its owner's search draws from the same made-up order whatever the real
/// one is, and the opponent's search stops at the draw.
#[test]
fn a_search_does_not_learn_the_card_mach_draw_will_draw() {
    let state = pidgeot_game(2, 3).get_state_clone();
    let mut reversed = state.clone();
    reversed.decks[0].cards.reverse();
    assert_ne!(state.decks[0].cards, reversed.decks[0].cards);
    assert_eq!(searched_by(&state, 0), searched_by(&reversed, 0));

    let theirs = searched_by(&state, 1);
    assert_eq!(theirs, searched_by(&reversed, 1));
    assert!(hidden_continuation_reason(&theirs, &use_ability(0, 0)).is_some());
}

#[test]
fn mach_draw_is_gone_while_the_ability_is_switched_off() {
    let mut game = pidgeot_game(2, 3);
    edit(&mut game, |state| {
        state.in_play_pokemon[1][0] = Some(PlayedCard::from_id(CardId::B3013Budew))
    });
    prickly_powder(&mut game);
    let state = game.get_state_clone();
    assert!(!is_offered(&state, &use_ability(0, 0)));
    assert!(is_offered(&state, &use_ability(0, 1)));
}
