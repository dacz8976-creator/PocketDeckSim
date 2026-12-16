//! Whole games with the C2 and new P-C cards: what a player can't see never changes what its bot is given,
//! forecasts are distributions, and played results fall as forecast. From the reviewers' checks (Dec 16, 2026).
use super::*;
use deckgym::{
    observation::canonical_actions,
    players::{create_players, parse_player_code},
    Deck,
};
use rand::seq::SliceRandom;
use std::collections::BTreeMap;

/// Test decks, not real lists: between them every new effect that draws, searches, flips or looks.
const DECKS: [&str; 5] = [
    "Energy: Water, Metal\n2 C2 072\n2 C2 025\n2 C2 022\n2 C2 079\n2 C2 083\n2 C2 084\n2 C2 087\n2 C2 088\n2 C2 048\n2 C2 049\n",
    "Energy: Fighting, Psychic\n2 C2 050\n2 C2 051\n2 C2 052\n2 C2 047\n2 C2 048\n2 C2 049\n2 C2 084\n2 C2 087\n2 P-C 022\n2 A1 225\n",
    "Energy: Darkness, Lightning\n2 C2 064\n2 C2 065\n2 C2 066\n2 C2 086\n2 C2 085\n2 A1 094\n2 C2 030\n2 C2 031\n2 C2 032\n2 C2 084\n",
    "Energy: Grass, Fire\n2 C2 004\n2 C2 005\n2 C2 012\n2 C2 013\n2 C2 014\n2 C2 010\n2 C2 011\n2 P-C 023\n2 P-C 021\n2 C2 088\n",
    "Energy: Psychic\n2 C2 048\n2 C2 049\n2 C2 047\n2 P-C 022\n2 C2 076\n2 C2 077\n2 C2 078\n2 C2 084\n2 C2 088\n2 A1 225\n",
];

fn new_game(ours: &str, theirs: &str, seed: u64) -> Game<'static> {
    let player = parse_player_code("w").unwrap();
    let decks = [ours, theirs].map(|list| Deck::from_string(list).unwrap());
    let [a, b] = decks;
    Game::new(create_players(a, b, vec![player.clone(), player]), seed)
}

/// The same position with the cards `actor` can't see dealt again, keeping those it has been shown.
fn dealt_again(state: &State, known: &RevealedKnowledge, actor: usize, rng: &mut StdRng) -> State {
    let mut twin = state.clone();
    let opponent = 1 - actor;
    if known.deck_top[opponent].is_empty() {
        let in_hand = twin.hands[opponent].len();
        let mut hidden = std::mem::take(&mut twin.decks[opponent].cards);
        if known.opponent_hand.is_empty() {
            hidden.append(&mut twin.hands[opponent]);
            hidden.shuffle(rng);
            twin.hands[opponent] = hidden.split_off(hidden.len() - in_hand);
        } else {
            hidden.shuffle(rng);
        }
        twin.decks[opponent].cards = hidden;
    }
    if known.deck_top[actor].is_empty() {
        twin.decks[actor].cards.shuffle(rng);
    }
    twin
}

#[test]
fn hidden_cards_never_show_and_every_forecast_adds_up() {
    let mut rng = StdRng::seed_from_u64(77);
    let (mut decisions, mut attacks_seen) = (0, BTreeMap::new());
    for (i, ours) in DECKS.iter().enumerate() {
        for (j, theirs) in DECKS.iter().enumerate() {
            let mut game = new_game(ours, theirs, (i * 10 + j) as u64);
            while !game.is_game_over() {
                let state = game.get_state_clone();
                assert!(state.hands.iter().all(|hand| hand.len() <= 10));
                if state.turn_count > 0 {
                    let (actor, mut actions) = state.generate_possible_actions();
                    canonical_actions(&mut actions);
                    let seen = game.observation(actor);

                    let twin = dealt_again(&state, &seen.revealed, actor, &mut rng);
                    let seen_in_twin = PlayerObservation::from_state(&twin, actor, &seen.revealed);
                    assert!(seen == seen_in_twin, "decks {i} and {j}: {actions:?}");
                    let mut actions_in_twin = twin.generate_possible_actions().1;
                    canonical_actions(&mut actions_in_twin);
                    assert_eq!(actions, actions_in_twin, "decks {i} and {j}");

                    for action in &actions {
                        if let SimpleAction::Attack(attack) = &action.action {
                            *attacks_seen.entry(attack.title.clone()).or_insert(0) += 1;
                        }
                        let Ok(outcomes) = try_forecast_action(&state, action) else {
                            continue;
                        };
                        let (chances, _) = outcomes.into_branches();
                        assert!(chances.iter().all(|chance| *chance > 0.0), "{action:?}");
                        assert_close(chances.iter().sum(), 1.0, "the branches");
                    }
                    decisions += 1;
                }
                game.play_tick();
            }
        }
    }
    assert!(decisions > 1000, "{decisions}");
    for title in [
        "Devilish Hands",
        "Dual Draw",
        "Poltergeist",
        "Follow the Scent",
    ] {
        assert!(
            attacks_seen.contains_key(title),
            "{title}: {attacks_seen:?}"
        );
    }
}

/// Everything the effects below can change: HP and Energy in play, hands, decks and discard piles as sets,
/// and the turn effects.
fn result_of(state: &State) -> String {
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names
    };
    let saved = serde_json::to_value(state).unwrap();
    assert!(saved["turn_effects"].is_object());
    let mut result = saved["turn_effects"].to_string();
    for player in 0..2 {
        for (idx, pokemon) in state.enumerate_in_play_pokemon(player) {
            let energy = pokemon.attached_energy.iter().map(|e| format!("{e:?}"));
            let (hp, energy) = (pokemon.get_remaining_hp(), sorted(energy.collect()));
            result += &format!("|{idx} {hp} {energy:?}");
        }
        for zone in [
            &state.hands[player],
            &state.decks[player].cards,
            &state.discard_piles[player],
        ] {
            result += &format!("|{:?}", sorted(zone.iter().map(Card::get_id).collect()));
        }
    }
    result
}

/// 4,000 plays of `action` against its forecast: nothing outside it, and each result about as often.
fn assert_played_as_forecast(name: &str, state: &State, action: &Action) {
    const PLAYS: usize = 4000;
    const DRAWS: u64 = 60;
    assert!(is_offered(state, action), "{name}");
    // A branch may still draw inside (which of two found cards fits in the hand), so each is run often.
    let mut expected: BTreeMap<String, f64> = BTreeMap::new();
    for seed in 0..DRAWS {
        let (chances, branches) = try_forecast_action(state, action).unwrap().into_branches();
        for (chance, branch) in chances.into_iter().zip(branches) {
            let mut next = state.clone();
            branch(
                &mut StdRng::seed_from_u64(seed * 7919 + 5),
                &mut next,
                action,
            );
            *expected.entry(result_of(&next)).or_default() += chance / DRAWS as f64;
        }
    }
    let mut played: BTreeMap<String, usize> = BTreeMap::new();
    let mut game = get_initialized_game_with_board(4242, 0, 3, vec![snorlax()], vec![snorlax()]);
    for _ in 0..PLAYS {
        game.set_state(state.clone());
        game.apply_action(action);
        *played
            .entry(result_of(&game.get_state_clone()))
            .or_default() += 1;
    }
    for result in played.keys() {
        assert!(
            expected.contains_key(result),
            "{name}: not forecast: {result}"
        );
    }
    for (result, chance) in &expected {
        let mean = chance * PLAYS as f64;
        let spread = (mean * (1.0 - chance).max(0.0)).sqrt();
        let count = *played.get(result).unwrap_or(&0) as f64;
        // 5 standard deviations, and a little more for results expected less than once or twice.
        let close = (count - mean).abs() <= 5.0 * spread + 3.0;
        assert!(
            close,
            "{name}: played {count}, forecast {mean:.1}: {result}"
        );
    }
}

#[test]
fn random_effects_are_played_as_forecast() {
    let hoopa = || ready(CardId::C2047Hoopa, &[Psychic; 3]);
    for (name, theirs, temple) in [
        (
            "Hoopa, 3 targets",
            vec![snorlax(), bulbasaur(), wailord()],
            false,
        ),
        ("Hoopa, 1 target", vec![snorlax()], false),
        ("Hoopa, Sunken Temple", vec![snorlax(), bulbasaur()], true),
    ] {
        let mut game = game_of(0, vec![hoopa()], theirs);
        if temple {
            let stadium = get_card_by_enum(CardId::C2088SunkenTemple);
            edit(&mut game, |state| state.active_stadium = Some(stadium));
        }
        let state = game.get_state_clone();
        assert_played_as_forecast(name, &state, &use_attack(CardId::C2047Hoopa));
    }

    for in_hand in [2, 9, 10] {
        let lechonk = ready(CardId::PC022Lechonk, &[Fire]);
        let mut game = game_of(0, vec![lechonk], vec![snorlax()]);
        edit(&mut game, |state| {
            state.hands[0] = cards(&vec![CardId::PA001Potion; in_hand]);
            state.discard_piles[0] = cards(&[
                CardId::PA001Potion,
                CardId::PA001Potion,
                CardId::A1001Bulbasaur,
                CardId::C2084GiantBomb,
            ]);
        });
        let name = format!("Lechonk with {in_hand} cards in hand");
        let state = game.get_state_clone();
        assert_played_as_forecast(&name, &state, &use_attack(CardId::PC022Lechonk));
    }

    let perrserker = CardId::C2070GalarianPerrserkerEx;
    let target = snorlax().with_energy(vec![Fire, Fire, Water, Grass]);
    let state =
        game_of(0, vec![ready(perrserker, &[Metal, Metal])], vec![target]).get_state_clone();
    assert_played_as_forecast("Galarian Perrserker ex", &state, &use_attack(perrserker));

    let play = |id: CardId| {
        let trainer_card = trainer_from_id(id);
        action_of(0, SimpleAction::Play { trainer_card })
    };
    for others in [0, 8, 9] {
        let mut game = game_of(0, vec![snorlax()], vec![snorlax()]);
        edit(&mut game, |state| {
            state.hands[0] = cards(&vec![CardId::PA001Potion; others]);
            state.hands[0].push(get_card_by_enum(CardId::C2085Canari));
            state.decks[0].cards = cards(&[
                CardId::C2029Pikachu,
                CardId::C2029Pikachu,
                CardId::C2031Chinchou,
                CardId::C2033Rotom,
                CardId::PA001Potion,
                CardId::A1001Bulbasaur,
            ]);
        });
        let name = format!("Canari with {others} other cards in hand");
        assert_played_as_forecast(&name, &game.get_state_clone(), &play(CardId::C2085Canari));
    }

    let mut game = game_of(0, vec![snorlax()], vec![snorlax()]);
    edit(&mut game, |state| {
        state.hands[0] = cards(&[CardId::C2086Grimsley])
    });
    assert_played_as_forecast(
        "Grimsley",
        &game.get_state_clone(),
        &play(CardId::C2086Grimsley),
    );
}
