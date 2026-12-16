//! Attacks and Abilities of Legend of the Silver Ocean (C2) and the new P-C cards, written from the
//! card texts, every printing. Effects that are random, draw cards or read a hidden hand are also checked
//! through the exact forecast and the bots' observation. Shared helpers are here.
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
use EnergyType::{Colorless, Darkness, Fighting, Fire, Grass, Lightning, Metal, Psychic, Water};

mod card_text_review;
mod claydol;
mod games_and_forecasts;
mod jirachi;
mod kingdra_and_raichu;
mod lechonk;
mod machamp;
mod pidgeot;
mod reused_mechanics;
mod sinistea_and_polteageist;
mod togekiss;
mod venomoth;
mod with_older_cards;

fn ready(id: CardId, energy: &[EnergyType]) -> PlayedCard {
    PlayedCard::from_id(id).with_energy(energy.to_vec())
}

/// 150 HP, weak to [F].
fn snorlax() -> PlayedCard {
    PlayedCard::from_id(CardId::A1211Snorlax)
}

/// 250 HP, weak to [L].
fn wailord() -> PlayedCard {
    PlayedCard::from_id(CardId::B4037WailordEx)
}

/// 70 HP, weak to [R].
fn bulbasaur() -> PlayedCard {
    PlayedCard::from_id(CardId::A1001Bulbasaur)
}

/// 100 HP, weak to [G].
fn sandslash() -> PlayedCard {
    PlayedCard::from_id(CardId::A1138Sandslash)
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

fn use_attack(id: CardId) -> Action {
    action_of(0, attack_action(id, 0))
}

fn use_ability(actor: usize, in_play_idx: usize) -> Action {
    action_of(actor, SimpleAction::UseAbility { in_play_idx })
}

fn is_offered(state: &State, action: &Action) -> bool {
    state.generate_possible_actions().1.contains(action)
}

/// Takes an offered action.
fn act(game: &mut Game<'static>, action: Action) {
    assert!(
        is_offered(&game.get_state_clone(), &action),
        "{:?} should be offered",
        action.action
    );
    game.apply_action(&action);
}

fn attack(game: &mut Game<'static>, id: CardId) {
    act(game, use_attack(id));
}

fn end_turn(game: &mut Game<'static>, actor: usize) {
    act(game, action_of(actor, SimpleAction::EndTurn));
    game.play_until_stable();
}

/// Player 1's Active Budew takes the Abilities of player 0's Active Pokémon with Prickly Powder, and it
/// is player 0's turn again.
fn prickly_powder(game: &mut Game<'static>) {
    end_turn(game, 0);
    act(game, action_of(1, attack_action(CardId::B3013Budew, 0)));
    end_turn(game, 1);
}

/// The state `player`'s bot searches from: only what that player can see.
fn searched_by(state: &State, player: usize) -> State {
    PlayerObservation::from_state(state, player, &RevealedKnowledge::default())
        .search_state(&mut StdRng::seed_from_u64(9))
}

fn saved_and_loaded(state: &State) -> State {
    serde_json::from_str(&serde_json::to_string(state).unwrap()).unwrap()
}

/// The choices the last action left to player 0.
fn choices(game: &Game<'static>) -> Vec<Action> {
    let state = game.get_state_clone();
    assert!(
        !state.move_generation_stack.is_empty(),
        "a choice should be pending"
    );
    let (actor, choices) = state.generate_possible_actions();
    assert_eq!(actor, 0, "the attacking player chooses");
    choices
}

fn hp(game: &Game<'static>, player: usize, in_play_idx: usize) -> u32 {
    hp_in(&game.get_state_clone(), player, in_play_idx)
}

fn hp_in(state: &State, player: usize, in_play_idx: usize) -> u32 {
    state.in_play_pokemon[player][in_play_idx]
        .as_ref()
        .map_or(0, PlayedCard::get_remaining_hp)
}

fn energy(game: &Game<'static>, player: usize, in_play_idx: usize) -> Vec<EnergyType> {
    game.get_state_clone().in_play_pokemon[player][in_play_idx]
        .as_ref()
        .unwrap()
        .attached_energy
        .clone()
}

/// Every branch of the exact forecast of an offered `action`: its probability and the state after
/// it. The probabilities are positive and sum to 1.
fn forecast(state: &State, action: &Action) -> Vec<(f64, State)> {
    assert!(
        is_offered(state, action),
        "{:?} should be offered",
        action.action
    );
    let (probabilities, mutations) = try_forecast_action(state, action)
        .expect("the forecast should be exactly priced")
        .into_branches();
    assert!(probabilities.iter().all(|probability| *probability > 0.0));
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

fn chance(branches: &[(f64, State)], holds: impl Fn(&State) -> bool) -> f64 {
    branches
        .iter()
        .filter(|(_, state)| holds(state))
        .map(|(probability, _)| probability)
        .sum()
}

fn assert_close(actual: f64, expected: f64, case: &str) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{case}: {actual}, expected {expected}"
    );
}

/// Every printing is playable and needs its printed Energy: `cost` pays for the attack, and the same
/// Energy without its first does not. `open`: the card names an open rule (RulesUnverified) instead
/// of being Complete.
fn assert_printings(printings: &[(CardId, &[EnergyType])], open: bool) {
    let expected = if open {
        ImplementationStatus::RulesUnverified
    } else {
        ImplementationStatus::Complete
    };
    for &(id, cost) in printings {
        assert_eq!(get_implementation_status(id), expected, "{id:?}");
        assert_eq!(
            implementation_limitations(id).len(),
            usize::from(open),
            "{id:?}"
        );
        for (energy, usable) in [(cost, true), (&cost[1..], false)] {
            let game = game_of(0, vec![ready(id, energy), bulbasaur()], vec![wailord()]);
            let offered = is_offered(&game.get_state_clone(), &use_attack(id));
            assert_eq!(offered, usable, "{id:?} with {energy:?}");
        }
    }
}
