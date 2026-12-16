//! Track wt's checks, as a program because the sprint's rules build through `build.sh` only.
//!
//! `wt_check boundary <deck a> <deck b> <wt code> <games>`: at every decision of km3 v km3 games, makes a second real
//! state with the same observation (the opponent's hidden hand and deck replaced by other cards, the own deck in another
//! order) and asks the planner on both. Fails if the observations differ or the decisions do.
//!
//! `wt_check positions <wt code>`: test positions from the sprint's story, printed with the planner's and km3's move.
use deckgym::actions::Action;
use deckgym::card_ids::CardId;
use deckgym::database::get_card_by_enum;
use deckgym::models::{Card, EnergyType, PlayedCard};
use deckgym::observation::{canonical_actions, PlayerObservation, RevealedKnowledge};
use deckgym::players::turn_planner::{TurnPlanParams, TurnPlanner};
use deckgym::players::{create_players, parse_player_code, Player, PlayerCode};
use deckgym::test_support::get_initialized_game_with_board;
use deckgym::{Deck, Game, State};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};

fn planner(deck: Deck, code: &str) -> TurnPlanner {
    let (head, config) = match code.split_once('@') {
        Some((head, config)) => (head, Some(config)),
        None => (code, None),
    };
    let rest = head.strip_prefix("wt").expect("a wt code");
    TurnPlanner::new(deck, TurnPlanParams::parse(rest, config).expect("a valid code"))
}

/// The same game with other hidden cards: nothing a player's observation shows may change.
fn other_hidden_cards(state: &State, actor: usize, foreign: &Deck, rng: &mut StdRng) -> State {
    let opponent = 1 - actor;
    let mut other = state.clone();
    let mut cards = foreign.cards.clone();
    cards.shuffle(rng);
    let mut fill = cards.iter().cycle();
    for card in other.hands[opponent].iter_mut() {
        *card = fill.next().unwrap().clone();
    }
    for card in other.decks[opponent].cards.iter_mut() {
        *card = fill.next().unwrap().clone();
    }
    other.decks[actor].cards.shuffle(rng);
    other
}

fn boundary(deck_a: &str, deck_b: &str, code: &str, games: u64) -> i32 {
    let a = Deck::from_file(deck_a).expect("deck a");
    let b = Deck::from_file(deck_b).expect("deck b");
    // Cards neither hidden hand holds: the other side's list stands in as the changed hidden cards.
    let km3 = parse_player_code("km3").unwrap();
    let mut checked = 0usize;
    let mut changed_hidden = 0usize;
    let mut failures = 0usize;
    for seed in 0..games {
        let mut game = Game::new(create_players(a.clone(), b.clone(), vec![km3.clone(), km3.clone()]), 91_700_000 + seed);
        // One planner per side for each hidden version: a planner remembers its turn's play-ons, and each version must see
        // the same history.
        let mut planners = [planner(a.clone(), code), planner(b.clone(), code)];
        let mut other_planners = [planner(a.clone(), code), planner(b.clone(), code)];
        let mut mix = StdRng::seed_from_u64(seed);
        while !game.is_game_over() {
            let state = game.get_state_clone();
            let (actor, mut actions) = state.generate_possible_actions();
            canonical_actions(&mut actions);
            if actions.len() >= 2 && state.turn_count > 0 {
                let foreign = if actor == 0 { &a } else { &b };
                let other = other_hidden_cards(&state, actor, foreign, &mut mix);
                let (_, mut other_actions) = other.generate_possible_actions();
                canonical_actions(&mut other_actions);
                let known = RevealedKnowledge::default();
                let first = PlayerObservation::from_state(&state, actor, &known);
                let second = PlayerObservation::from_state(&other, actor, &known);
                if other.hands[1 - actor] != state.hands[1 - actor] || other.decks[1 - actor].cards != state.decks[1 - actor].cards {
                    changed_hidden += 1;
                }
                if first != second || actions != other_actions {
                    eprintln!("seed {seed} turn {}: the observations or moves differ", state.turn_count);
                    failures += 1;
                } else {
                    let decision_seed = 7 + checked as u64;
                    let on_first = planners[actor].decision_fn(&mut StdRng::seed_from_u64(decision_seed), &first, &actions);
                    let on_second = other_planners[actor].decision_fn(&mut StdRng::seed_from_u64(decision_seed), &second, &other_actions);
                    if on_first != on_second {
                        eprintln!("seed {seed} turn {}: the decisions differ: {:?} v {:?}", state.turn_count, on_first.action, on_second.action);
                        failures += 1;
                    }
                }
                checked += 1;
            }
            game.play_tick();
        }
    }
    println!("boundary: {checked} decisions checked over {games} games, hidden cards really changed at {changed_hidden}; {failures} failures");
    i32::from(failures > 0)
}

fn card(id: CardId) -> Card {
    get_card_by_enum(id)
}

/// One position: the planner's move and km3's, on the same observation.
fn show(name: &str, code: &str, mut state: State, expect: &str) {
    state.move_generation_stack.clear();
    let (actor, mut actions) = state.generate_possible_actions();
    canonical_actions(&mut actions);
    let known = RevealedKnowledge::default();
    let observation = PlayerObservation::from_state(&state, actor, &known);
    let deck = state.decks[actor].clone();
    let mut wt = planner(deck.clone(), code);
    let mut km3 = deckgym::players::create_players(deck.clone(), deck, vec![PlayerCode::KM { max_depth: 3 }, PlayerCode::KM { max_depth: 3 }]);
    let wt_move: Action = wt.decision_fn(&mut StdRng::seed_from_u64(11), &observation, &actions);
    let km_move: Action = km3[0].decision_fn(&mut StdRng::seed_from_u64(11), &observation, &actions);
    println!("{name}\n  wants: {expect}\n  {code}: {}\n  km3: {}", wt_move.action, km_move.action);
}

fn positions(code: &str) {
    let fighting = EnergyType::Fighting;
    let grass = EnergyType::Grass;
    // Doomed Active: Bulbasaur 70 HP can't survive Machamp-size damage; the Bench's Venusaur ex line needs Energy. The Zone
    // gives one Grass. Sprint story: arm the Bench rather than feed the Active that dies next turn.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::A1001Bulbasaur).with_remaining_hp(20),
            PlayedCard::from_id(CardId::A1004VenusaurEx).with_energy(vec![grass, grass, grass]),
        ],
        vec![PlayedCard::from_id(CardId::A1146MachampEx).with_energy(vec![fighting, fighting, fighting])],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(grass);
    state.hands[0].clear();
    game.set_state(state.clone());
    show("doomed Active that can retreat, Bench one Energy from its big attack", code, state, "A line that attacks this turn (Attach to the Active, Retreat, Razor Leaf) or Attach to the Bench");

    // The same, with an Active that can't pay to retreat and a Bench two Energy from its big attack: nothing can attack
    // this turn. Sprint story: leave the doomed Active bare and arm the next attacker.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::A1211Snorlax).with_remaining_hp(20),
            PlayedCard::from_id(CardId::A1004VenusaurEx).with_energy(vec![grass, grass]),
        ],
        vec![PlayedCard::from_id(CardId::A1146MachampEx).with_energy(vec![fighting, fighting, fighting])],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(grass);
    state.hands[0].clear();
    game.set_state(state.clone());
    show("doomed Active that can't retreat, Bench not ready", code, state, "Attach to the Bench (slot 1), not the Active");

    // His Oct 2 complaint: the strongest Pokemon is on the Bench with no Energy, the Active has what it needs. Don't move
    // the strong one up to stand there exposed.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::A1001Bulbasaur).with_energy(vec![grass]),
            PlayedCard::from_id(CardId::A1004VenusaurEx),
        ],
        vec![PlayedCard::from_id(CardId::A1146MachampEx).with_energy(vec![fighting, fighting, fighting])],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(grass);
    state.hands[0].clear();
    game.set_state(state.clone());
    show("strong Bench with no Energy, a small Active with one", code, state, "No Retreat. Attach somewhere; attack if it can");

    // Attack when it should: Venusaur ex ready, the opponent's Active in range.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![PlayedCard::from_id(CardId::A1004VenusaurEx).with_energy(vec![grass, grass, grass, grass])],
        vec![PlayedCard::from_id(CardId::A1001Bulbasaur), PlayedCard::from_id(CardId::A1001Bulbasaur)],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = None;
    state.hands[0].clear();
    game.set_state(state.clone());
    show("ready attacker, knockout available", code, state, "Attack");

    // Hexing Flight does nothing unless Flutter Mane moved up this turn. Peculiar Plaza makes the Retreat free.
    let psychic = EnergyType::Psychic;
    let target = || vec![PlayedCard::from_id(CardId::A1146MachampEx).with_energy(vec![fighting, fighting, fighting])];
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::C1057MewEx),
            PlayedCard::from_id(CardId::B3b035FlutterMane).with_energy(vec![psychic, psychic]),
        ],
        target(),
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = None;
    state.hands[0].clear();
    state.active_stadium = Some(card(CardId::B2155PeculiarPlaza));
    state.active_stadium_owner = Some(0);
    game.set_state(state.clone());
    show("Flutter Mane on the Bench, ready; free Retreat", code, state, "Retreat(1), then Hexing Flight");

    // The same line needs the Zone's Energy first, with a Poke Ball and a Basic in hand: five actions, past km3's depth.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::C1057MewEx),
            PlayedCard::from_id(CardId::B3b035FlutterMane).with_energy(vec![psychic]),
        ],
        target(),
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(psychic);
    state.hands[0] = vec![card(CardId::C1057MewEx), card(CardId::C1123Eviolite)];
    state.active_stadium = Some(card(CardId::B2155PeculiarPlaza));
    state.active_stadium_owner = Some(0);
    game.set_state(state.clone());
    show("Flutter Mane one Energy short; a Basic and a Tool in hand", code, state, "A first action of a line that attaches to Flutter Mane, retreats and attacks");

    // Flutter Mane already Active: its attack does nothing this turn, and nothing else can attack.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![
            PlayedCard::from_id(CardId::B3b035FlutterMane).with_energy(vec![psychic, psychic]),
            PlayedCard::from_id(CardId::C1057MewEx).with_energy(vec![psychic]),
        ],
        target(),
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = None;
    state.hands[0].clear();
    state.active_stadium = Some(card(CardId::B2155PeculiarPlaza));
    state.active_stadium_owner = Some(0);
    game.set_state(state.clone());
    show("Flutter Mane already Active, Mew ex can Psyshot from the Bench's spot", code, state, "Retreat(1), then Psyshot; not a Hexing Flight that does nothing");

    // A long line: the hand holds a Basic and an evolution, the Zone an Energy; attack after all of it.
    let mut game = get_initialized_game_with_board(
        5,
        0,
        5,
        vec![PlayedCard::from_id(CardId::A1001Bulbasaur).with_energy(vec![grass])],
        vec![PlayedCard::from_id(CardId::A1001Bulbasaur).with_remaining_hp(40)],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(grass);
    state.hands[0] = vec![card(CardId::A1001Bulbasaur), card(CardId::A1002Ivysaur)];
    game.set_state(state.clone());
    show("place, attach, attack in one turn", code, state, "A first action of a line that ends with the attack, not EndTurn");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("boundary") if args.len() == 6 => boundary(&args[2], &args[3], &args[4], args[5].parse().expect("games")),
        Some("positions") if args.len() == 3 => {
            positions(&args[2]);
            0
        }
        _ => {
            eprintln!("usage: wt_check boundary <deck a> <deck b> <wt code> <games> | wt_check positions <wt code>");
            2
        }
    };
    std::process::exit(code);
}
