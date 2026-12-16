//! Canari, Grimsley, Young Expeditioner and Alder.
use std::collections::BTreeSet;

use deckgym::{
    actions::{Action, SimpleAction},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{
        Card,
        EnergyType::{self, Colorless, Darkness, Fire, Grass, Lightning, Metal, Water},
        PlayedCard, StatusCondition,
    },
    test_support::{attack_action, get_initialized_game_with_board, play_trainer, trainer_from_id},
    Game,
};

const SEEDS: u64 = 40;
/// 250 HP, Stage 1, weak to [L] only.
const WALL: CardId = CardId::B4037WailordEx;
const LIEPARD: CardId = CardId::A1a052Liepard;

fn mon(id: CardId, energy: &[EnergyType]) -> PlayedCard {
    PlayedCard::from_id(id).with_energy(energy.to_vec())
}

/// Player 0's turn 3, after both first turns, so evolving and attacking are allowed.
fn start(seed: u64, ours: &[PlayedCard], theirs: &[PlayedCard]) -> Game<'static> {
    get_initialized_game_with_board(seed, 0, 3, ours.to_vec(), theirs.to_vec())
}

fn act(game: &mut Game<'static>, actor: usize, action: SimpleAction) {
    game.apply_action(&Action {
        actor,
        action,
        is_stack: false,
    });
}

/// Resolves forced follow-ups. A real choice left open is a test error.
fn settle(game: &mut Game<'static>) {
    while !game.get_state_clone().move_generation_stack.is_empty() {
        let (_, actions) = game.get_state_clone().generate_possible_actions();
        assert_eq!(actions.len(), 1, "unexpected choice: {actions:?}");
        game.apply_action(&actions[0]);
    }
}

fn end_turn(game: &mut Game<'static>, actor: usize) {
    act(game, actor, SimpleAction::EndTurn);
    settle(game);
}

fn legal(game: &Game<'static>, action: &SimpleAction) -> bool {
    let (_, actions) = game.get_state_clone().generate_possible_actions();
    actions.iter().any(|possible| possible.action == *action)
}

/// Player 0's hand becomes `supporter` plus `rest`.
fn deal(game: &mut Game<'static>, supporter: CardId, rest: &[CardId]) {
    let mut state = game.get_state_clone();
    state.hands[0] = vec![get_card_by_enum(supporter)];
    state.hands[0].extend(rest.iter().map(|id| get_card_by_enum(*id)));
    game.set_state(state);
}

fn offered(game: &Game<'static>, supporter: CardId) -> bool {
    let id = get_card_by_enum(supporter).get_id();
    let (_, actions) = game.get_state_clone().generate_possible_actions();
    actions
        .iter()
        .any(|a| matches!(&a.action, SimpleAction::Play { trainer_card } if trainer_card.id == id))
}

/// Player 0 plays `supporter` out of a hand that otherwise holds `rest`.
fn play(game: &mut Game<'static>, supporter: CardId, rest: &[CardId]) {
    deal(game, supporter, rest);
    assert!(offered(game, supporter), "{supporter:?} must be playable");
    play_trainer(game, 0, trainer_from_id(supporter));
    settle(game);
    let state = game.get_state_clone();
    let card = get_card_by_enum(supporter);
    assert!(!state.hands[0].contains(&card), "{supporter:?}");
    assert!(state.discard_piles[0].contains(&card), "{supporter:?}");
}

/// Chooses `player`'s Pokémon at `idx` as the target of the pending damage.
fn pick_target(game: &mut Game<'static>, player: usize, idx: usize) {
    let (_, actions) = game.get_state_clone().generate_possible_actions();
    let choice = actions
        .iter()
        .find(|a| {
            matches!(&a.action, SimpleAction::ApplyDamage { targets, .. }
                if targets.iter().any(|t| (t.1, t.2) == (player, idx)))
        })
        .expect("the target should be offered");
    game.apply_action(choice);
    settle(game);
}

fn hp(game: &Game<'static>, player: usize) -> Vec<u32> {
    game.get_state_clone()
        .enumerate_in_play_pokemon(player)
        .map(|(_, pokemon)| pokemon.get_remaining_hp())
        .collect()
}

fn evolve(game: &mut Game<'static>, evolution: CardId, in_play_idx: usize) {
    let action = SimpleAction::Evolve {
        evolution: get_card_by_enum(evolution),
        in_play_idx,
        from_deck: false,
    };
    assert!(legal(game, &action), "{evolution:?} must be playable");
    act(game, 0, action);
    settle(game);
}

// ---------------------------------------------------------------------------------------------
// Canari: "Put 2 random Basic [L] Pokémon from your deck into your hand."
// ---------------------------------------------------------------------------------------------

const CANARIS: [CardId; 2] = [CardId::C2085Canari, CardId::C2106Canari];

/// Evolved [L] Pokémon, Basic Pokémon of other types, an evolved one of another type, a Trainer.
const NOT_BASIC_LIGHTNING: [CardId; 7] = [
    CardId::A1095Raichu,
    CardId::A1100Electrode,
    CardId::A1098Magneton,
    CardId::A1001Bulbasaur,
    CardId::A1211Snorlax,
    CardId::A1002Ivysaur,
    CardId::PA001Potion,
];

fn sorted_ids(cards: &[Card]) -> Vec<String> {
    let mut ids: Vec<String> = cards.iter().map(|card| card.get_id()).collect();
    ids.sort();
    ids
}

fn ids(cards: &[CardId]) -> Vec<String> {
    let cards: Vec<Card> = cards.iter().map(|id| get_card_by_enum(*id)).collect();
    sorted_ids(&cards)
}

fn game_with_deck(seed: u64, deck: &[CardId]) -> Game<'static> {
    let mut game = start(seed, &[mon(CardId::A1001Bulbasaur, &[])], &[mon(WALL, &[])]);
    let mut state = game.get_state_clone();
    state.decks[0].cards = deck.iter().map(|id| get_card_by_enum(*id)).collect();
    game.set_state(state);
    game
}

/// Plays Canari with a Poké Ball as the rest of the hand. Returns the ids that joined the hand;
/// everything else must still be in the deck, and the opponent's cards must not have moved.
fn canari_picks(canari: CardId, seed: u64, deck: &[CardId]) -> Vec<String> {
    let mut game = game_with_deck(seed, deck);
    let before = game.get_state_clone();
    play(&mut game, canari, &[CardId::PA005PokeBall]);
    let state = game.get_state_clone();

    let mut picks = sorted_ids(&state.hands[0]);
    let kept = get_card_by_enum(CardId::PA005PokeBall).get_id();
    let kept_at = picks.iter().position(|id| *id == kept);
    picks.remove(kept_at.expect("the rest of the hand stays"));

    let mut all = sorted_ids(&state.decks[0].cards);
    all.extend(picks.clone());
    all.sort();
    assert_eq!(all, ids(deck), "cards only move from the deck to the hand");
    assert_eq!(state.hands[1], before.hands[1]);
    assert_eq!(state.decks[1].cards, before.decks[1].cards);
    picks
}

#[test]
fn canari_takes_two_random_basic_lightning_pokemon_and_reaches_every_pair() {
    // Pikachu ex is a Basic [L] Pokémon too.
    let basics = [
        CardId::A1094Pikachu,
        CardId::A1096PikachuEx,
        CardId::A1099Voltorb,
        CardId::A1103Zapdos,
    ];
    let mut deck = NOT_BASIC_LIGHTNING.to_vec();
    deck.extend(basics);
    let mut pairs = BTreeSet::new();
    for (i, first) in basics.iter().enumerate() {
        for second in &basics[i + 1..] {
            pairs.insert(ids(&[*first, *second]));
        }
    }
    assert_eq!(pairs.len(), 6);

    for canari in CANARIS {
        let seen: BTreeSet<_> = (0..150)
            .map(|seed| canari_picks(canari, seed, &deck))
            .collect();
        assert_eq!(seen, pairs, "{canari:?}");
    }
}

#[test]
fn canari_takes_both_when_the_deck_has_exactly_two() {
    let mut deck = NOT_BASIC_LIGHTNING.to_vec();
    deck.extend([CardId::A1099Voltorb, CardId::A1094Pikachu]);
    for seed in 0..SEEDS {
        assert_eq!(
            canari_picks(CardId::C2085Canari, seed, &deck),
            ids(&[CardId::A1094Pikachu, CardId::A1099Voltorb])
        );
    }
}

#[test]
fn canari_can_take_two_copies_of_the_same_card() {
    let (pikachu, voltorb) = (CardId::A1094Pikachu, CardId::A1099Voltorb);
    let mut deck = NOT_BASIC_LIGHTNING.to_vec();
    deck.extend([pikachu, pikachu, voltorb]);
    let seen: BTreeSet<_> = (0..100)
        .map(|seed| canari_picks(CardId::C2085Canari, seed, &deck))
        .collect();
    let expected = BTreeSet::from([ids(&[pikachu, pikachu]), ids(&[pikachu, voltorb])]);
    assert_eq!(seen, expected);

    assert_eq!(
        canari_picks(CardId::C2085Canari, 0, &[pikachu, pikachu]),
        ids(&[pikachu, pikachu])
    );
}

#[test]
fn canari_takes_the_only_one_when_the_deck_has_just_one() {
    let mut deck = NOT_BASIC_LIGHTNING.to_vec();
    deck.push(CardId::A1094Pikachu);
    for canari in CANARIS {
        for seed in 0..SEEDS {
            assert_eq!(
                canari_picks(canari, seed, &deck),
                ids(&[CardId::A1094Pikachu]),
                "{canari:?}"
            );
        }
    }
}

/// The text does not say whether Canari can be played for nothing, so both answers pass; if it
/// can be played, no card may move.
#[test]
fn canari_never_takes_anything_else_when_the_deck_has_none() {
    for deck in [&NOT_BASIC_LIGHTNING[..], &[]] {
        for seed in 0..SEEDS {
            let mut game = game_with_deck(seed, deck);
            deal(&mut game, CardId::C2085Canari, &[]);
            if offered(&game, CardId::C2085Canari) {
                assert_eq!(
                    canari_picks(CardId::C2085Canari, seed, deck),
                    Vec::<String>::new()
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Grimsley: "Flip a coin. If heads, during this turn, attacks used by your Liepard or Bisharp do
// +100 damage to your opponent's Active Pokémon."
// ---------------------------------------------------------------------------------------------

const GRIMSLEYS: [CardId; 2] = [CardId::C2086Grimsley, CardId::C2107Grimsley];

/// Over many seeds: player 0 plays Grimsley and the Active Pokémon uses `attack`, on the chosen
/// `target` if it has one. Returns every (our HP, their HP) seen.
fn grimsley_results(
    grimsley: CardId,
    ours: &[PlayedCard],
    theirs: &[PlayedCard],
    attack: SimpleAction,
    target: Option<usize>,
) -> BTreeSet<(Vec<u32>, Vec<u32>)> {
    (0..SEEDS)
        .map(|seed| {
            let mut game = start(seed, ours, theirs);
            play(&mut game, grimsley, &[]);
            act(&mut game, 0, attack.clone());
            if let Some(idx) = target {
                pick_target(&mut game, 1, idx);
            }
            settle(&mut game);
            (hp(&game, 0), hp(&game, 1))
        })
        .collect()
}

#[test]
fn grimsley_adds_100_on_heads_and_nothing_on_tails_for_every_liepard_and_bisharp() {
    let attackers: [(CardId, u32, u32); 7] = [
        (LIEPARD, 90, 40),
        (CardId::A3b046Liepard, 90, 70),
        (CardId::C2063Liepard, 90, 30),
        (CardId::C2096Liepard, 90, 30),
        (CardId::A1180Bisharp, 90, 70),
        (CardId::B3a042Bisharp, 80, 50),
        (CardId::C2065Bisharp, 90, 90),
    ];
    for grimsley in GRIMSLEYS {
        for (id, own_hp, damage) in attackers {
            let energy = if id == CardId::A1180Bisharp {
                Metal
            } else {
                Darkness
            };
            let seen = grimsley_results(
                grimsley,
                &[mon(id, &[energy; 2])],
                &[mon(WALL, &[])],
                attack_action(id, 0),
                None,
            );
            let expected = BTreeSet::from([
                (vec![own_hp], vec![250 - damage]),
                (vec![own_hp], vec![250 - damage - 100]),
            ]);
            assert_eq!(seen, expected, "{grimsley:?} with {id:?}");
        }
    }
}

#[test]
fn grimsley_flips_one_fair_coin() {
    let heads = (0..200)
        .filter(|seed| {
            let mut game = start(*seed, &[mon(LIEPARD, &[Darkness])], &[mon(WALL, &[])]);
            play(&mut game, CardId::C2086Grimsley, &[]);
            act(&mut game, 0, attack_action(LIEPARD, 0));
            hp(&game, 1) == [250 - 140]
        })
        .count();
    assert!((60..=140).contains(&heads), "{heads} heads in 200 flips");
}

/// The earlier and later Evolutions of the named Pokémon are not the named Pokémon, and having
/// Liepard and Bisharp on the Bench does not help another attacker.
#[test]
fn grimsley_does_not_boost_other_pokemon() {
    let attackers = [
        (CardId::C2062Purrloin, 50, 30),
        (CardId::C2064Pawniard, 60, 20),
        (CardId::C2066Kingambit, 150, 130),
        (CardId::A1211Snorlax, 150, 70),
    ];
    for (id, own_hp, damage) in attackers {
        let seen = grimsley_results(
            CardId::C2086Grimsley,
            &[
                mon(id, &[Darkness; 4]),
                mon(LIEPARD, &[]),
                mon(CardId::C2065Bisharp, &[]),
            ],
            &[mon(WALL, &[])],
            attack_action(id, 0),
            None,
        );
        let expected = BTreeSet::from([(vec![own_hp, 90, 90], vec![250 - damage])]);
        assert_eq!(seen, expected, "{id:?}");
    }
}

/// No Liepard or Bisharp has a printed attack that reaches the Bench, so these use other cards'
/// attacks as if Liepard had copied them.
#[test]
fn grimsley_does_not_boost_bench_damage() {
    let liepard = [mon(LIEPARD, &[Darkness])];
    let theirs = [mon(WALL, &[]), mon(CardId::A1211Snorlax, &[])];

    // Gigashock: 60, and 20 to each of the opponent's Benched Pokémon.
    let seen = grimsley_results(
        CardId::C2086Grimsley,
        &liepard,
        &theirs,
        attack_action(CardId::A1a026Raichu, 0),
        None,
    );
    let expected = BTreeSet::from([
        (vec![90], vec![250 - 60, 150 - 20]),
        (vec![90], vec![250 - 160, 150 - 20]),
    ]);
    assert_eq!(seen, expected, "Gigashock");

    // Fire Arrow: 50 to 1 of the opponent's Pokémon.
    let fire_arrow = attack_action(CardId::B3032Volcarona, 0);
    let seen = grimsley_results(
        CardId::C2086Grimsley,
        &liepard,
        &theirs,
        fire_arrow.clone(),
        Some(1),
    );
    let expected = BTreeSet::from([(vec![90], vec![250, 150 - 50])]);
    assert_eq!(seen, expected, "Fire Arrow on the Bench");
    let seen = grimsley_results(
        CardId::C2086Grimsley,
        &liepard,
        &theirs,
        fire_arrow,
        Some(0),
    );
    let expected = BTreeSet::from([
        (vec![90], vec![250 - 50, 150]),
        (vec![90], vec![250 - 150, 150]),
    ]);
    assert_eq!(seen, expected, "Fire Arrow on the Active Pokémon");
}

/// Steel Tackle: 110, and 20 to the attacker itself. Copied, as above.
#[test]
fn grimsley_does_not_boost_damage_the_attacker_does_to_itself() {
    let seen = grimsley_results(
        CardId::C2086Grimsley,
        &[mon(CardId::C2065Bisharp, &[Darkness; 2])],
        &[mon(WALL, &[])],
        attack_action(CardId::A2120Heatran, 0),
        None,
    );
    let expected = BTreeSet::from([
        (vec![90 - 20], vec![250 - 110]),
        (vec![90 - 20], vec![250 - 210]),
    ]);
    assert_eq!(seen, expected);
}

#[test]
fn grimsley_is_over_by_your_next_turn() {
    let mut first_turn = BTreeSet::new();
    for seed in 0..SEEDS {
        let mut game = start(seed, &[mon(LIEPARD, &[Darkness])], &[mon(WALL, &[])]);
        play(&mut game, CardId::C2086Grimsley, &[]);
        act(&mut game, 0, attack_action(LIEPARD, 0));
        settle(&mut game);
        let after_first = hp(&game, 1)[0];
        first_turn.insert(after_first);

        end_turn(&mut game, 0);
        end_turn(&mut game, 1);
        act(&mut game, 0, attack_action(LIEPARD, 0));
        settle(&mut game);
        assert_eq!(hp(&game, 1), vec![after_first - 40], "seed {seed}");
    }
    assert_eq!(first_turn, BTreeSet::from([250 - 40, 250 - 140]));
}

#[test]
fn grimsley_does_not_boost_the_opponents_liepard() {
    for seed in 0..SEEDS {
        let mut game = start(
            seed,
            &[mon(CardId::A1211Snorlax, &[]), mon(LIEPARD, &[])],
            &[mon(LIEPARD, &[Darkness])],
        );
        play(&mut game, CardId::C2086Grimsley, &[]);
        end_turn(&mut game, 0);
        act(&mut game, 1, attack_action(LIEPARD, 0));
        settle(&mut game);
        assert_eq!(hp(&game, 0), vec![150 - 40, 90], "seed {seed}");
    }
}

/// The text looks at who uses the attack, not at who was in play when the coin was flipped.
#[test]
fn grimsley_boosts_a_liepard_that_evolves_later_in_the_turn() {
    let mut seen = BTreeSet::new();
    for seed in 0..SEEDS {
        let mut game = start(
            seed,
            &[
                mon(CardId::C2062Purrloin, &[Darkness]),
                mon(CardId::C2065Bisharp, &[]),
            ],
            &[mon(WALL, &[])],
        );
        play(&mut game, CardId::C2086Grimsley, &[LIEPARD]);
        evolve(&mut game, LIEPARD, 0);
        act(&mut game, 0, attack_action(LIEPARD, 0));
        settle(&mut game);
        seen.insert(hp(&game, 1)[0]);
    }
    assert_eq!(seen, BTreeSet::from([250 - 40, 250 - 140]));
}

// ---------------------------------------------------------------------------------------------
// Young Expeditioner: "During your opponent's next turn, all of your Basic Pokémon take -20 damage
// from attacks from your opponent's Pokémon."
// ---------------------------------------------------------------------------------------------

const EXPEDITIONERS: [CardId; 2] = [
    CardId::C2087YoungExpeditioner,
    CardId::C2108YoungExpeditioner,
];
const EXPEDITIONER: CardId = EXPEDITIONERS[0];

/// The start of the opponent's next turn, after player 0 played `supporter` (if any).
fn opponents_turn(
    supporter: Option<CardId>,
    ours: &[PlayedCard],
    theirs: PlayedCard,
) -> Game<'static> {
    let mut game = start(0, ours, &[theirs]);
    if let Some(supporter) = supporter {
        play(&mut game, supporter, &[]);
    }
    end_turn(&mut game, 0);
    assert_eq!(game.get_state_clone().current_player, 1);
    game
}

/// The opponent's Active Pokémon uses its first attack, on the chosen `target` if it has one.
fn opponent_attacks(game: &mut Game<'static>, attacker: CardId, target: Option<usize>) {
    act(game, 1, attack_action(attacker, 0));
    if let Some(idx) = target {
        pick_target(game, 0, idx);
    }
    settle(game);
}

/// Razor Leaf: 60 damage, no effect.
fn venusaur_ex() -> PlayedCard {
    mon(CardId::A1004VenusaurEx, &[Grass, Colorless, Colorless])
}

/// Two Basic Pokémon (Active and Benched), then a Stage 1 and a Stage 2 on the Bench.
fn mixed_board() -> Vec<PlayedCard> {
    vec![
        mon(CardId::A1211Snorlax, &[]),
        mon(CardId::A1202Chansey, &[]),
        mon(CardId::A1095Raichu, &[]),
        mon(CardId::C2066Kingambit, &[]),
    ]
}

#[test]
fn young_expeditioner_takes_20_off_an_attack_on_an_active_basic() {
    for (id, max_hp) in [(CardId::A1211Snorlax, 150), (CardId::A1096PikachuEx, 120)] {
        let mut plain = opponents_turn(None, &[mon(id, &[])], venusaur_ex());
        opponent_attacks(&mut plain, CardId::A1004VenusaurEx, None);
        assert_eq!(hp(&plain, 0), vec![max_hp - 60], "{id:?}");

        for supporter in EXPEDITIONERS {
            let mut game = opponents_turn(Some(supporter), &[mon(id, &[])], venusaur_ex());
            opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
            assert_eq!(hp(&game, 0), vec![max_hp - 40], "{supporter:?} {id:?}");
        }
    }
}

#[test]
fn young_expeditioner_does_not_protect_an_active_evolution_pokemon() {
    // Stage 1, then Stage 2.
    for (id, max_hp) in [(WALL, 250), (CardId::A1056BlastoiseEx, 180)] {
        let ours = [mon(id, &[]), mon(CardId::A1211Snorlax, &[])];
        let mut game = opponents_turn(Some(EXPEDITIONER), &ours, venusaur_ex());
        opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
        assert_eq!(hp(&game, 0), vec![max_hp - 60, 150], "{id:?}");
    }
}

/// Gigashock: 60, and 20 to each of the opponent's Benched Pokémon.
#[test]
fn young_expeditioner_covers_all_basics_hit_by_one_attack_and_no_evolution() {
    let raichu = mon(CardId::A1a026Raichu, &[Lightning; 3]);
    let mut plain = opponents_turn(None, &mixed_board(), raichu.clone());
    opponent_attacks(&mut plain, CardId::A1a026Raichu, None);
    assert_eq!(hp(&plain, 0), vec![150 - 60, 120 - 20, 100 - 20, 150 - 20]);

    let mut game = opponents_turn(Some(EXPEDITIONER), &mixed_board(), raichu);
    opponent_attacks(&mut game, CardId::A1a026Raichu, None);
    assert_eq!(hp(&game, 0), vec![150 - 40, 120, 100 - 20, 150 - 20]);
}

/// Fire Arrow: 50 to 1 of the opponent's Pokémon.
#[test]
fn young_expeditioner_takes_20_off_a_single_hit_on_the_bench_for_basics_only() {
    for (idx, damage) in [30, 30, 50, 50].into_iter().enumerate() {
        let volcarona = mon(CardId::B3032Volcarona, &[Fire; 2]);
        let mut game = opponents_turn(Some(EXPEDITIONER), &mixed_board(), volcarona);
        opponent_attacks(&mut game, CardId::B3032Volcarona, Some(idx));
        let mut expected = vec![150, 120, 100, 150];
        expected[idx] -= damage;
        assert_eq!(hp(&game, 0), expected, "target {idx}");
    }
}

#[test]
fn young_expeditioner_never_takes_damage_below_zero() {
    let attackers = [
        (CardId::C2010Larvesta, 10),
        (CardId::A1053Squirtle, 20),
        (CardId::C2062Purrloin, 30),
    ];
    for (id, damage) in attackers {
        // Already damaged, so a negative amount would show up as healing.
        let ours = [mon(CardId::A1211Snorlax, &[]).with_damage(50)];
        let theirs = mon(id, &[Water, Darkness]);
        let mut game = opponents_turn(Some(EXPEDITIONER), &ours, theirs);
        opponent_attacks(&mut game, id, None);
        let expected = 100 - u32::saturating_sub(damage, 20);
        assert_eq!(hp(&game, 0), vec![expected], "{id:?}");
    }
}

#[test]
fn young_expeditioner_lasts_only_the_opponents_next_turn() {
    let ours = [mon(CardId::A1211Snorlax, &[])];
    let mut game = opponents_turn(Some(EXPEDITIONER), &ours, venusaur_ex());
    opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
    assert_eq!(hp(&game, 0), vec![150 - 40]);

    end_turn(&mut game, 1);
    end_turn(&mut game, 0);
    opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
    assert_eq!(hp(&game, 0), vec![150 - 40 - 60]);
}

#[test]
fn young_expeditioner_does_not_protect_the_opponents_basics() {
    let snorlax = CardId::A1211Snorlax;
    let mut game = start(0, &[mon(snorlax, &[Water; 4])], &[mon(snorlax, &[])]);
    play(&mut game, EXPEDITIONER, &[]);
    act(&mut game, 0, attack_action(snorlax, 0));
    settle(&mut game);
    assert_eq!(hp(&game, 1), vec![150 - 70]);
}

/// Water Shuriken is an Ability: its 20 damage is not from an attack. Mist Slash (60) is.
#[test]
fn young_expeditioner_does_not_reduce_ability_damage() {
    for idx in 0..2 {
        let ours = [
            mon(CardId::A1211Snorlax, &[]),
            mon(CardId::A1202Chansey, &[]),
        ];
        let greninja = mon(CardId::A1089Greninja, &[Water; 2]);
        let mut game = opponents_turn(Some(EXPEDITIONER), &ours, greninja);
        act(&mut game, 1, SimpleAction::UseAbility { in_play_idx: 0 });
        pick_target(&mut game, 0, idx);
        let mut expected = vec![150, 120];
        expected[idx] -= 20;
        assert_eq!(hp(&game, 0), expected, "Water Shuriken on {idx}");

        opponent_attacks(&mut game, CardId::A1089Greninja, None);
        expected[0] -= 40;
        assert_eq!(hp(&game, 0), expected, "Mist Slash after {idx}");
    }
}

/// One Pokémon Checkup on each side of the opponent's turn, 10 Poison damage each.
#[test]
fn young_expeditioner_does_not_reduce_poison_damage() {
    let mut game = start(
        0,
        &[mon(CardId::A1211Snorlax, &[])],
        &[mon(CardId::A1004VenusaurEx, &[])],
    );
    let mut state = game.get_state_clone();
    state.apply_status_condition(0, 0, StatusCondition::Poisoned);
    game.set_state(state);
    play(&mut game, EXPEDITIONER, &[]);
    end_turn(&mut game, 0);
    assert_eq!(hp(&game, 0), vec![140]);
    end_turn(&mut game, 1);
    assert_eq!(hp(&game, 0), vec![130]);
}

/// "All of your Basic Pokémon" is read when the attack hits, so a Basic Pokémon that came into
/// play after the card is covered and one that evolved after it is not.
#[test]
fn young_expeditioner_looks_at_the_board_when_the_attack_hits() {
    let chansey = CardId::A1202Chansey;
    let mut game = start(
        0,
        &[mon(CardId::A1211Snorlax, &[])],
        &[mon(CardId::B3032Volcarona, &[Fire; 2])],
    );
    play(&mut game, EXPEDITIONER, &[chansey]);
    act(
        &mut game,
        0,
        SimpleAction::Place(get_card_by_enum(chansey), 1),
    );
    settle(&mut game);
    end_turn(&mut game, 0);
    opponent_attacks(&mut game, CardId::B3032Volcarona, Some(1));
    assert_eq!(hp(&game, 0), vec![150, 120 - 30], "benched later");

    let mut game = start(0, &[mon(CardId::A1094Pikachu, &[])], &[venusaur_ex()]);
    play(&mut game, EXPEDITIONER, &[CardId::A1095Raichu]);
    evolve(&mut game, CardId::A1095Raichu, 0);
    end_turn(&mut game, 0);
    opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
    assert_eq!(hp(&game, 0), vec![100 - 60], "evolved later");
}

// ---------------------------------------------------------------------------------------------
// Alder: "During this turn, attacks used by your Bouffalant and Volcarona cost 2 less [C] Energy."
// ---------------------------------------------------------------------------------------------

const ALDER: CardId = CardId::PC023Alder;
/// Revenge: [C][C], 40 damage.
const BOUFFALANT: CardId = CardId::B1a064Bouffalant;
/// Heat Wave: [C][C], 30 damage.
const VOLCARONA: CardId = CardId::C2011Volcarona;

/// Whether `id`, Active with `energy`, can use its attack (before, after) Alder is played. A
/// Bouffalant is always on the Bench, so Alder has a named Pokémon in play.
fn usable(id: CardId, energy: &[EnergyType]) -> (bool, bool) {
    let ours = [mon(id, energy), mon(BOUFFALANT, &[])];
    let mut game = start(0, &ours, &[mon(WALL, &[])]);
    let attack = attack_action(id, 0);
    let before = legal(&game, &attack);
    play(&mut game, ALDER, &[]);
    (before, legal(&game, &attack))
}

#[test]
fn alder_takes_exactly_two_colorless_off_every_bouffalant() {
    for id in [BOUFFALANT, CardId::PC021Bouffalant] {
        assert_eq!(usable(id, &[]), (false, true), "{id:?}");
    }
    // [C][C][C] still needs 1 Energy, of any type.
    let three = CardId::A4150Bouffalant;
    assert_eq!(usable(three, &[]), (false, false));
    assert_eq!(usable(three, &[Water]), (false, true));
    assert_eq!(usable(three, &[Fire]), (false, true));
    assert_eq!(usable(three, &[Water; 3]), (true, true));
}

#[test]
fn alder_takes_colorless_but_never_fire_off_volcarona() {
    assert_eq!(usable(VOLCARONA, &[]), (false, true));

    // [R][R][C]: only 1 [C] to take off; the rest of the discount is lost.
    for id in [CardId::A1a014Volcarona, CardId::PA028Volcarona] {
        assert_eq!(usable(id, &[]), (false, false), "{id:?}");
        assert_eq!(usable(id, &[Fire]), (false, false), "{id:?}");
        assert_eq!(usable(id, &[Fire, Water]), (false, false), "{id:?}");
        assert_eq!(usable(id, &[Water; 3]), (false, false), "{id:?}");
        assert_eq!(usable(id, &[Fire; 2]), (false, true), "{id:?}");
    }

    // [R][R][C][C].
    let flare_shot = CardId::PC019Volcarona;
    assert_eq!(usable(flare_shot, &[Fire]), (false, false));
    let one_fire = [Fire, Water, Water, Water];
    assert_eq!(usable(flare_shot, &one_fire), (false, false));
    assert_eq!(usable(flare_shot, &[Fire; 2]), (false, true));
    assert_eq!(usable(flare_shot, &[Fire, Fire, Water]), (false, true));

    // [R][R]: no [C] at all.
    let fire_arrow = CardId::B3032Volcarona;
    assert_eq!(usable(fire_arrow, &[]), (false, false));
    assert_eq!(usable(fire_arrow, &[Fire]), (false, false));
    assert_eq!(usable(fire_arrow, &[Fire, Water]), (false, false));
    assert_eq!(usable(fire_arrow, &[Fire; 2]), (true, true));
}

/// Includes Larvesta, which evolves into Volcarona, and other Pokémon with [C]-only costs.
#[test]
fn alder_does_not_help_other_pokemon() {
    assert_eq!(usable(CardId::C2010Larvesta, &[]), (false, false));
    assert_eq!(usable(CardId::A1a013Larvesta, &[Fire]), (false, false));
    let three = CardId::A1202Chansey;
    assert_eq!(usable(three, &[Water]), (false, false));
    assert_eq!(usable(three, &[Water; 2]), (false, false));
    assert_eq!(usable(CardId::A1211Snorlax, &[Water; 2]), (false, false));
}

#[test]
fn alder_attacks_do_their_normal_damage() {
    // Revenge with no Energy; Flare Shot (180, discards all Energy) with only [R][R].
    let attackers: [(CardId, &[EnergyType], u32); 2] = [
        (BOUFFALANT, &[], 40),
        (CardId::PC019Volcarona, &[Fire, Fire], 180),
    ];
    for (id, energy, damage) in attackers {
        let mut game = start(0, &[mon(id, energy)], &[mon(WALL, &[])]);
        play(&mut game, ALDER, &[]);
        let attack = attack_action(id, 0);
        assert!(legal(&game, &attack), "{id:?}");
        act(&mut game, 0, attack);
        settle(&mut game);
        assert_eq!(hp(&game, 1), vec![250 - damage], "{id:?}");
    }
}

#[test]
fn alder_lasts_only_this_turn_and_does_not_help_the_opponent() {
    for id in [BOUFFALANT, VOLCARONA] {
        let mut game = start(0, &[mon(id, &[])], &[mon(id, &[])]);
        let attack = attack_action(id, 0);
        play(&mut game, ALDER, &[]);
        assert!(legal(&game, &attack), "{id:?}");

        end_turn(&mut game, 0);
        assert_eq!(game.get_state_clone().current_player, 1);
        assert!(legal(&game, &SimpleAction::EndTurn));
        assert!(!legal(&game, &attack), "the opponent's {id:?}");

        end_turn(&mut game, 1);
        assert_eq!(game.get_state_clone().current_player, 0);
        assert!(legal(&game, &SimpleAction::EndTurn));
        assert!(!legal(&game, &attack), "our {id:?} next turn");
    }
}

#[test]
fn alder_does_not_change_the_retreat_cost() {
    let retreat = SimpleAction::Retreat(1);
    for (energy, can_retreat) in [(vec![Water], false), (vec![Water; 2], true)] {
        let ours = [mon(BOUFFALANT, &energy), mon(CardId::A1211Snorlax, &[])];
        let mut game = start(0, &ours, &[mon(WALL, &[])]);
        assert_eq!(legal(&game, &retreat), can_retreat);
        play(&mut game, ALDER, &[]);
        assert_eq!(legal(&game, &retreat), can_retreat, "after Alder");
    }
}

/// The text looks at who uses the attack during the turn, not at who was Active, or already a
/// Volcarona, when Alder was played.
#[test]
fn alder_covers_a_named_pokemon_that_becomes_the_attacker_later_in_the_turn() {
    let heat_wave = attack_action(VOLCARONA, 0);

    let ours = [mon(BOUFFALANT, &[Water; 2]), mon(VOLCARONA, &[])];
    let mut game = start(0, &ours, &[mon(WALL, &[])]);
    play(&mut game, ALDER, &[]);
    act(&mut game, 0, SimpleAction::Retreat(1));
    settle(&mut game);
    assert!(legal(&game, &heat_wave), "moved to the Active Spot");

    let ours = [mon(CardId::C2010Larvesta, &[]), mon(BOUFFALANT, &[])];
    let mut game = start(0, &ours, &[mon(WALL, &[])]);
    play(&mut game, ALDER, &[VOLCARONA]);
    assert!(!legal(&game, &heat_wave));
    evolve(&mut game, VOLCARONA, 0);
    assert!(legal(&game, &heat_wave), "evolved");
}

// ---------------------------------------------------------------------------------------------
// Added after reading the implementation
// ---------------------------------------------------------------------------------------------

/// Helix Fossil: "Play this card as if it were a 40-HP Basic [C] Pokémon." It is one of "all of
/// your Basic Pokémon", Active or Benched.
#[test]
fn young_expeditioner_covers_a_fossil_played_as_a_basic() {
    let fossil = CardId::A1216HelixFossil;
    let ours = [mon(fossil, &[]), mon(CardId::A1211Snorlax, &[])];
    let purrloin = CardId::C2062Purrloin;
    let mut plain = opponents_turn(None, &ours, mon(purrloin, &[Darkness]));
    opponent_attacks(&mut plain, purrloin, None);
    assert_eq!(hp(&plain, 0), vec![40 - 30, 150]);

    let mut game = opponents_turn(Some(EXPEDITIONER), &ours, mon(purrloin, &[Darkness]));
    opponent_attacks(&mut game, purrloin, None);
    assert_eq!(hp(&game, 0), vec![40 - 10, 150]);
}

/// Will: "The next time you flip any number of coins for the effect of an attack, Ability, or
/// Trainer card after using this card on this turn, the first coin flip will definitely be heads."
/// Both are Supporters, so the second one is applied without asking whether it is offered.
#[test]
fn will_makes_grimsleys_coin_heads() {
    for seed in 0..SEEDS {
        let mut game = start(seed, &[mon(LIEPARD, &[Darkness])], &[mon(WALL, &[])]);
        play(&mut game, CardId::A4156Will, &[]);
        deal(&mut game, CardId::C2086Grimsley, &[]);
        play_trainer(&mut game, 0, trainer_from_id(CardId::C2086Grimsley));
        settle(&mut game);
        act(&mut game, 0, attack_action(LIEPARD, 0));
        settle(&mut game);
        assert_eq!(hp(&game, 1), vec![250 - 140], "seed {seed}");
    }
}

/// Plays Penny while the opponent's deck holds only `copied`.
fn play_penny(game: &mut Game<'static>, copied: CardId) {
    let mut state = game.get_state_clone();
    state.decks[1].cards = vec![get_card_by_enum(copied); 3];
    game.set_state(state);
    play(game, CardId::A3b069Penny, &[]);
}

/// Penny: "Use the effect of that card as the effect of this card."
#[test]
fn penny_copies_each_of_the_four_supporters() {
    // Canari takes from the deck of the player who used Penny.
    let deck = [
        CardId::A1099Voltorb,
        CardId::A1094Pikachu,
        CardId::A1001Bulbasaur,
    ];
    let mut game = game_with_deck(0, &deck);
    play_penny(&mut game, CardId::C2085Canari);
    let state = game.get_state_clone();
    assert_eq!(sorted_ids(&state.hands[0]), ids(&deck[..2]));
    assert_eq!(state.decks[1].cards.len(), 3);

    let mut seen = BTreeSet::new();
    for seed in 0..SEEDS {
        let mut game = start(seed, &[mon(LIEPARD, &[Darkness])], &[mon(WALL, &[])]);
        play_penny(&mut game, CardId::C2086Grimsley);
        act(&mut game, 0, attack_action(LIEPARD, 0));
        settle(&mut game);
        seen.insert(hp(&game, 1)[0]);
    }
    assert_eq!(seen, BTreeSet::from([250 - 40, 250 - 140]));

    let mut game = start(0, &[mon(CardId::A1211Snorlax, &[])], &[venusaur_ex()]);
    play_penny(&mut game, EXPEDITIONER);
    // The opponent draws one of the three cards.
    end_turn(&mut game, 0);
    opponent_attacks(&mut game, CardId::A1004VenusaurEx, None);
    assert_eq!(hp(&game, 0), vec![150 - 40]);

    let mut game = start(0, &[mon(BOUFFALANT, &[])], &[mon(WALL, &[])]);
    let attack = attack_action(BOUFFALANT, 0);
    assert!(!legal(&game, &attack));
    play_penny(&mut game, ALDER);
    assert!(legal(&game, &attack));
}

/// Goomy's Sticky Membrane makes the attack cost 1 [C] more; Alder's 2 come off the raised cost.
#[test]
fn alder_counts_an_added_colorless() {
    for (id, enough) in [
        (BOUFFALANT, vec![Water]),
        (CardId::PA028Volcarona, vec![Fire; 2]),
    ] {
        let mut game = start(0, &[mon(id, &enough)], &[mon(CardId::B1177Goomy, &[])]);
        let attack = attack_action(id, 0);
        assert!(!legal(&game, &attack), "{id:?}");
        play(&mut game, ALDER, &[]);
        assert!(legal(&game, &attack), "{id:?}");
    }
}
