//! Silver Feather: "Attach 2 [W] Energy from your discard pile to your Active Lugia ex."
//!
//! Giant Bomb: "If this card is attached to a Pokémon, discard it at the end of your opponent's
//! turn. If the Pokémon this card is attached to is in the Active Spot and takes 120 or more
//! damage from an attack from your opponent's Pokémon, do 80 damage to the Attacking Pokémon."
//!
//! Sunken Temple: "Prevent all damage done to Benched Pokémon (both yours and your opponent's) by
//! the opponent's attacks and Abilities."

use deckgym::{
    actions::{Action, SimpleAction},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{Card, EnergyType, PlayedCard},
    test_support::{attack_action, get_initialized_game_with_board, play_trainer, trainer_from_id},
    Game, State,
};

const BOMB: CardId = CardId::C2084GiantBomb;
const TEMPLE: CardId = CardId::C2088SunkenTemple;
const FEATHERS: [CardId; 2] = [CardId::C2083SilverFeather, CardId::C2099SilverFeather];

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// It is `player`'s turn, with `mine` on their side and `theirs` on the other. Hands and discard
/// piles are empty.
fn game_for(
    seed: u64,
    player: usize,
    mine: Vec<PlayedCard>,
    theirs: Vec<PlayedCard>,
) -> Game<'static> {
    let (board_0, board_1) = if player == 0 {
        (mine, theirs)
    } else {
        (theirs, mine)
    };
    let mut game = get_initialized_game_with_board(seed, player, 3, board_0, board_1);
    let mut state = game.get_state_clone();
    state.hands = [vec![], vec![]];
    state.discard_piles = [vec![], vec![]];
    state.discard_energies = [vec![], vec![]];
    game.set_state(state);
    game
}

fn pokemon(id: CardId) -> PlayedCard {
    PlayedCard::from_id(id)
}

fn bulbasaur() -> PlayedCard {
    pokemon(CardId::A1001Bulbasaur)
}

fn snorlax() -> PlayedCard {
    pokemon(CardId::A1211Snorlax)
}

fn apply(game: &mut Game<'static>, actor: usize, action: SimpleAction) {
    game.apply_action(&Action {
        actor,
        action,
        is_stack: false,
    });
}

/// `actor` uses the first attack of `id`, and everything forced after it is resolved.
fn attack(game: &mut Game<'static>, actor: usize, id: CardId) {
    apply(game, actor, attack_action(id, 0));
    game.play_until_stable();
}

fn end_turn(game: &mut Game<'static>, actor: usize) {
    apply(game, actor, SimpleAction::EndTurn);
    game.play_until_stable();
}

/// Takes the offered choice that does exactly `targets` (damage, player, slot).
fn choose_damage(game: &mut Game<'static>, wanted: &[(u32, usize, usize)]) {
    let (_, choices) = game.get_state_clone().generate_possible_actions();
    let choice = choices
        .iter()
        .find(|choice| {
            matches!(
                &choice.action,
                SimpleAction::ApplyDamage { targets, .. } if targets.as_slice() == wanted
            )
        })
        .unwrap_or_else(|| panic!("{wanted:?} is not offered: {choices:?}"));
    game.apply_action(choice);
    game.play_until_stable();
}

fn add_to_hand(game: &mut Game<'static>, player: usize, id: CardId) {
    let mut state = game.get_state_clone();
    state.hands[player].push(get_card_by_enum(id));
    game.set_state(state);
}

/// `player` plays a Trainer card from their hand.
fn play(game: &mut Game<'static>, player: usize, id: CardId) {
    add_to_hand(game, player, id);
    assert!(can_play(game, id), "{id:?} should be playable");
    play_trainer(game, player, trainer_from_id(id));
}

fn can_play(game: &Game<'static>, id: CardId) -> bool {
    let wanted = trainer_from_id(id);
    let (_, actions) = game.get_state_clone().generate_possible_actions();
    actions.iter().any(|action| {
        matches!(&action.action, SimpleAction::Play { trainer_card } if trainer_card.id == wanted.id)
    })
}

/// Remaining HP of every Pokémon `player` has in play, Active first.
fn hps(game: &Game<'static>, player: usize) -> Vec<u32> {
    game.get_state_clone()
        .enumerate_in_play_pokemon(player)
        .map(|(_, pokemon)| pokemon.get_remaining_hp())
        .collect()
}

fn sorted(energy: &[EnergyType]) -> Vec<EnergyType> {
    let mut energy = energy.to_vec();
    energy.sort();
    energy
}

// ---------------------------------------------------------------------------------------------
// Silver Feather
// ---------------------------------------------------------------------------------------------

/// Player 0's `board`, with `discard` as their discarded Energy and one `feather` in hand.
fn feather_game(board: Vec<PlayedCard>, discard: &[EnergyType], feather: CardId) -> Game<'static> {
    let mut game = game_for(0, 0, board, vec![bulbasaur()]);
    let mut state = game.get_state_clone();
    state.discard_energies[0] = discard.to_vec();
    state.hands[0] = vec![get_card_by_enum(feather)];
    game.set_state(state);
    game
}

fn play_feather(game: &mut Game<'static>, feather: CardId) {
    assert!(can_play(game, feather), "{feather:?} should be playable");
    play_trainer(game, 0, trainer_from_id(feather));
    game.play_until_stable();
}

#[test]
fn silver_feather_attaches_exactly_two_water_to_any_active_lugia_ex() {
    for feather in FEATHERS {
        for lugia in [
            CardId::A4149LugiaEx,
            CardId::B2232LugiaEx,
            CardId::C2079LugiaEx,
            CardId::C2105LugiaEx,
            CardId::C2114LugiaEx,
            CardId::C2116LugiaEx,
        ] {
            let mut game = feather_game(
                vec![
                    pokemon(lugia).with_energy(vec![EnergyType::Lightning]),
                    pokemon(lugia),
                ],
                &[
                    EnergyType::Fire,
                    EnergyType::Water,
                    EnergyType::Water,
                    EnergyType::Lightning,
                    EnergyType::Water,
                ],
                feather,
            );
            let mut state = game.get_state_clone();
            state.discard_energies[1] = vec![EnergyType::Water; 2];
            game.set_state(state);
            play_feather(&mut game, feather);

            let state = game.get_state_clone();
            assert_eq!(
                sorted(&state.get_active(0).attached_energy),
                sorted(&[EnergyType::Lightning, EnergyType::Water, EnergyType::Water]),
                "{feather:?} on {lugia:?}"
            );
            assert_eq!(
                sorted(&state.discard_energies[0]),
                sorted(&[EnergyType::Fire, EnergyType::Lightning, EnergyType::Water]),
                "{feather:?} on {lugia:?}"
            );
            // Neither the Benched Lugia ex nor the opponent's discard pile is involved.
            let benched = state.in_play_pokemon[0][1].as_ref().unwrap();
            assert!(benched.attached_energy.is_empty());
            assert_eq!(state.discard_energies[1], vec![EnergyType::Water; 2]);
            // The Item itself is used up.
            assert!(state.hands[0].is_empty());
            assert_eq!(state.discard_piles[0], vec![get_card_by_enum(feather)]);
        }
    }
}

#[test]
fn silver_feather_needs_lugia_ex_in_the_active_spot() {
    let water = [EnergyType::Water; 2];
    for feather in FEATHERS {
        for board in [
            // Lugia ex is only on the Bench.
            vec![bulbasaur(), pokemon(CardId::C2079LugiaEx)],
            // Lugia is not Lugia ex.
            vec![pokemon(CardId::B2131Lugia)],
            vec![pokemon(CardId::B4037WailordEx)],
        ] {
            let game = feather_game(board, &water, feather);
            assert!(!can_play(&game, feather), "{feather:?}");
        }

        // "your Active Lugia ex": the opponent's does not count.
        let mut game = feather_game(vec![bulbasaur()], &water, feather);
        let mut state = game.get_state_clone();
        state.in_play_pokemon[1][0] = Some(pokemon(CardId::C2079LugiaEx));
        game.set_state(state);
        assert!(!can_play(&game, feather), "{feather:?}");
    }
}

/// With no [W] Energy in the player's own discard pile there is nothing to attach.
#[test]
fn silver_feather_is_not_playable_without_water_in_your_discard_pile() {
    for discard in [vec![], vec![EnergyType::Fire, EnergyType::Lightning]] {
        let mut game = feather_game(vec![pokemon(CardId::C2079LugiaEx)], &discard, FEATHERS[0]);
        let mut state = game.get_state_clone();
        state.discard_energies[1] = vec![EnergyType::Water; 2];
        game.set_state(state);
        assert!(!can_play(&game, FEATHERS[0]), "{discard:?}");
    }
}

/// The text does not say whether 1 [W] Energy is enough to play it. Either way, it never attaches
/// another type or more than is there.
#[test]
fn silver_feather_with_one_water_attaches_at_most_that_one() {
    let mut game = feather_game(
        vec![pokemon(CardId::C2079LugiaEx)],
        &[EnergyType::Fire, EnergyType::Water, EnergyType::Lightning],
        FEATHERS[0],
    );
    if !can_play(&game, FEATHERS[0]) {
        return;
    }
    play_feather(&mut game, FEATHERS[0]);
    let state = game.get_state_clone();
    assert_eq!(
        state.get_active(0).attached_energy,
        vec![EnergyType::Water; 1]
    );
    assert_eq!(
        sorted(&state.discard_energies[0]),
        sorted(&[EnergyType::Fire, EnergyType::Lightning])
    );
}

/// It is an Item, so two can be played in a turn, and Energy from the discard pile is not the
/// turn's Energy from the Energy Zone.
#[test]
fn silver_feather_can_be_played_twice_and_leaves_the_turn_attachment() {
    let mut game = feather_game(
        vec![pokemon(CardId::C2079LugiaEx)],
        &[EnergyType::Water; 4],
        FEATHERS[0],
    );
    let mut state = game.get_state_clone();
    state.energy_zone[0].current = Some(EnergyType::Fire);
    state.hands[0].push(get_card_by_enum(FEATHERS[0]));
    game.set_state(state);

    play_feather(&mut game, FEATHERS[0]);
    play_feather(&mut game, FEATHERS[0]);

    let state = game.get_state_clone();
    assert_eq!(
        state.get_active(0).attached_energy,
        vec![EnergyType::Water; 4]
    );
    assert!(state.discard_energies[0].is_empty());
    let turn_attachment = SimpleAction::Attach {
        attachments: vec![(1, EnergyType::Fire, 0)],
        is_turn_energy: true,
    };
    let (_, actions) = state.generate_possible_actions();
    assert!(actions
        .iter()
        .any(|action| action.action == turn_attachment));
}

// ---------------------------------------------------------------------------------------------
// Giant Bomb
// ---------------------------------------------------------------------------------------------

fn with_bomb(holder: PlayedCard) -> PlayedCard {
    holder.with_tool(get_card_by_enum(BOMB))
}

/// Does 120 for [F][F][F]; 180 HP, weak to [P].
fn machamp() -> PlayedCard {
    pokemon(CardId::A1146MachampEx).with_energy(vec![EnergyType::Fighting; 3])
}

/// Does 110 for [C][C][C][C]; 130 HP.
fn ursaring() -> PlayedCard {
    pokemon(CardId::A4a061Ursaring).with_energy(vec![EnergyType::Water; 4])
}

/// 250 HP, weak to [L].
fn wailord() -> PlayedCard {
    pokemon(CardId::B4037WailordEx)
}

/// Player 1's `attacker` uses its first attack on player 0's `holder`, which holds a Giant Bomb.
/// Both players have a Benched Bulbasaur.
fn attack_bomb_holder(holder: PlayedCard, attacker: PlayedCard, id: CardId) -> Game<'static> {
    let mut game = game_for(
        0,
        1,
        vec![attacker, bulbasaur()],
        vec![with_bomb(holder), bulbasaur()],
    );
    attack(&mut game, 1, id);
    game
}

fn tool_count(game: &Game<'static>, player: usize) -> usize {
    game.get_state_clone()
        .enumerate_in_play_pokemon(player)
        .map(|(_, pokemon)| pokemon.attached_tools.len())
        .sum()
}

fn discarded_bombs(game: &Game<'static>, player: usize) -> usize {
    let bomb: Card = get_card_by_enum(BOMB);
    game.get_state_clone().discard_piles[player]
        .iter()
        .filter(|card| **card == bomb)
        .count()
}

#[test]
fn giant_bomb_does_80_to_the_attacker_at_exactly_120() {
    let game = attack_bomb_holder(wailord(), machamp(), CardId::A1146MachampEx);
    assert_eq!(hps(&game, 0), vec![250 - 120, 70]);
    assert_eq!(hps(&game, 1), vec![180 - 80, 70]);
    assert_eq!(game.get_state_clone().points, [0, 0]);
}

#[test]
fn giant_bomb_does_nothing_at_110() {
    let game = attack_bomb_holder(wailord(), ursaring(), CardId::A4a061Ursaring);
    assert_eq!(hps(&game, 0), vec![250 - 110, 70]);
    assert_eq!(hps(&game, 1), vec![130, 70]);
}

/// What counts is the damage the holder takes, after Weakness and other changes.
#[test]
fn giant_bomb_counts_the_damage_actually_taken() {
    // 110 + 20 for Weakness.
    let steelix = pokemon(CardId::A4122Steelix).with_energy(vec![EnergyType::Metal; 4]);
    let game = attack_bomb_holder(
        pokemon(CardId::A2045Abomasnow),
        steelix,
        CardId::A4122Steelix,
    );
    assert_eq!(hps(&game, 0), vec![140 - 130, 70]);
    assert_eq!(hps(&game, 1), vec![150 - 80, 70]);

    // 110 + 10 for Giovanni.
    let mut game = game_for(0, 1, vec![ursaring()], vec![with_bomb(wailord())]);
    play(&mut game, 1, CardId::A1223Giovanni);
    attack(&mut game, 1, CardId::A4a061Ursaring);
    assert_eq!(hps(&game, 0), vec![250 - 120]);
    assert_eq!(hps(&game, 1), vec![130 - 80]);

    // 120 - 10 for Blue, played by the holder's owner the turn before.
    let mut game = game_for(0, 0, vec![with_bomb(wailord())], vec![machamp()]);
    play(&mut game, 0, CardId::A1a067Blue);
    end_turn(&mut game, 0);
    attack(&mut game, 1, CardId::A1146MachampEx);
    assert_eq!(hps(&game, 0), vec![250 - 110]);
    assert_eq!(hps(&game, 1), vec![180]);
}

/// Draco Meteor chooses among the opponent's Pokémon 3 times for 60 each. Against a lone Pokémon
/// the attack does 180 to it, although no single hit reaches 120.
#[test]
fn giant_bomb_counts_the_total_damage_of_one_attack() {
    let id = CardId::B4122Noivern;
    let noivern = pokemon(id).with_energy(vec![
        EnergyType::Psychic,
        EnergyType::Darkness,
        EnergyType::Darkness,
    ]);
    let mut game = game_for(0, 1, vec![noivern], vec![with_bomb(wailord())]);
    attack(&mut game, 1, id);
    assert_eq!(hps(&game, 0), vec![250 - 180]);
    assert_eq!(hps(&game, 1), vec![100 - 80]);
}

/// Like Rocky Helmet's, the Tool's damage is flat: Machamp ex is weak to the [P] holder.
#[test]
fn giant_bomb_damage_takes_no_weakness() {
    let game = attack_bomb_holder(
        pokemon(CardId::A1129MewtwoEx),
        machamp(),
        CardId::A1146MachampEx,
    );
    assert_eq!(hps(&game, 0), vec![150 - 120, 70]);
    assert_eq!(hps(&game, 1), vec![180 - 80, 70]);
}

#[test]
fn giant_bomb_works_when_the_hit_knocks_out_the_holder() {
    // Greninja has exactly 120 HP.
    let game = attack_bomb_holder(
        pokemon(CardId::A1089Greninja),
        machamp(),
        CardId::A1146MachampEx,
    );
    assert_eq!(hps(&game, 0), vec![70]);
    assert_eq!(game.get_state_clone().get_active(0).get_name(), "Bulbasaur");
    assert_eq!(hps(&game, 1), vec![180 - 80, 70]);
    assert_eq!(game.get_state_clone().points, [0, 1]);
    assert_eq!(discarded_bombs(&game, 0), 1);

    // The attack still does 120 to a holder with less HP left than that.
    let game = attack_bomb_holder(
        pokemon(CardId::A1089Greninja).with_remaining_hp(20),
        machamp(),
        CardId::A1146MachampEx,
    );
    assert_eq!(hps(&game, 1), vec![180 - 80, 70]);
    assert_eq!(game.get_state_clone().points, [0, 1]);
}

#[test]
fn giant_bomb_can_knock_out_the_attacker() {
    let id = CardId::A1146MachampEx;
    let game = attack_bomb_holder(wailord(), machamp().with_remaining_hp(90), id);
    assert_eq!(hps(&game, 1), vec![10, 70]);
    assert_eq!(game.get_state_clone().points, [0, 0]);

    let game = attack_bomb_holder(wailord(), machamp().with_remaining_hp(80), id);
    assert_eq!(hps(&game, 0), vec![250 - 120, 70]);
    assert_eq!(hps(&game, 1), vec![70]);
    assert_eq!(game.get_state_clone().points, [2, 0]);

    // Both are Knocked Out: Greninja is worth 1 point and Machamp ex 2.
    let game = attack_bomb_holder(
        pokemon(CardId::A1089Greninja),
        machamp().with_remaining_hp(80),
        id,
    );
    assert_eq!(hps(&game, 0), vec![70]);
    assert_eq!(hps(&game, 1), vec![70]);
    let state = game.get_state_clone();
    assert_eq!(state.points, [2, 1]);
    assert_eq!(state.winner, None);
}

/// Volt Bolt does 120 to 1 of the opponent's Pokémon, so the same attack hits either spot.
#[test]
fn giant_bomb_works_only_for_a_holder_in_the_active_spot() {
    let id = CardId::A2060Luxray;
    for (slot, luxray_hp) in [(0, 130 - 80), (1, 130)] {
        let mut board = vec![snorlax(), snorlax()];
        board[slot] = with_bomb(snorlax());
        let luxray = pokemon(id).with_energy(vec![EnergyType::Lightning; 3]);
        let mut game = game_for(0, 1, vec![luxray], board);
        apply(&mut game, 1, attack_action(id, 0));
        choose_damage(&mut game, &[(120, 0, slot)]);
        assert_eq!(hps(&game, 0)[slot], 150 - 120, "slot {slot}");
        assert_eq!(hps(&game, 0)[1 - slot], 150, "slot {slot}");
        assert_eq!(hps(&game, 1), vec![luxray_hp], "slot {slot}");
    }

    // A Benched holder does not answer for the Active Pokémon either.
    let mut game = game_for(
        0,
        1,
        vec![machamp()],
        vec![wailord(), with_bomb(bulbasaur())],
    );
    attack(&mut game, 1, CardId::A1146MachampEx);
    assert_eq!(hps(&game, 0), vec![250 - 120, 70]);
    assert_eq!(hps(&game, 1), vec![180]);
}

/// 120 damage that is not from an attack (the step an Ability's damage goes through).
#[test]
fn giant_bomb_ignores_damage_from_an_ability() {
    let mut game = game_for(0, 1, vec![machamp()], vec![with_bomb(wailord())]);
    apply(
        &mut game,
        1,
        SimpleAction::ApplyDamage {
            attacking_ref: (1, 0),
            targets: vec![(120, 0, 0)],
            is_from_active_attack: false,
        },
    );
    game.play_until_stable();
    assert_eq!(hps(&game, 0), vec![250 - 120]);
    assert_eq!(hps(&game, 1), vec![180]);
}

#[test]
fn giant_bomb_ignores_the_holders_own_attacks() {
    // The holder is the one attacking.
    let mut game = game_for(0, 0, vec![with_bomb(machamp())], vec![wailord()]);
    attack(&mut game, 0, CardId::A1146MachampEx);
    assert_eq!(hps(&game, 0), vec![180]);
    assert_eq!(hps(&game, 1), vec![250 - 120]);

    // "from your opponent's Pokémon": 120 damage an attack of the holder does to itself.
    let mut game = game_for(0, 0, vec![with_bomb(wailord())], vec![machamp()]);
    apply(
        &mut game,
        0,
        SimpleAction::ApplyDamage {
            attacking_ref: (0, 0),
            targets: vec![(120, 0, 0)],
            is_from_active_attack: true,
        },
    );
    game.play_until_stable();
    assert_eq!(hps(&game, 0), vec![250 - 120]);
    assert_eq!(hps(&game, 1), vec![180]);
}

/// Played on the owner's turn to an Active and a Benched Pokémon, both stay through the end of
/// that turn and are discarded at the end of the opponent's.
#[test]
fn giant_bomb_is_discarded_at_the_end_of_the_opponents_turn_from_any_spot() {
    let mut game = game_for(0, 0, vec![wailord(), bulbasaur()], vec![bulbasaur()]);
    for slot in [0, 1] {
        play(&mut game, 0, BOMB);
        let (_, choices) = game.get_state_clone().generate_possible_actions();
        let choice = choices
            .iter()
            .find(|choice| {
                matches!(&choice.action, SimpleAction::AttachTool { in_play_idx, .. }
                    if *in_play_idx == slot)
            })
            .unwrap_or_else(|| panic!("slot {slot} is not offered: {choices:?}"));
        game.apply_action(choice);
        game.play_until_stable();
    }
    assert_eq!(tool_count(&game, 0), 2);

    end_turn(&mut game, 0);
    assert_eq!(game.get_state_clone().current_player, 1);
    assert_eq!(tool_count(&game, 0), 2, "the owner's turn does not count");
    assert_eq!(discarded_bombs(&game, 0), 0);

    end_turn(&mut game, 1);
    assert_eq!(tool_count(&game, 0), 0);
    assert_eq!(discarded_bombs(&game, 0), 2);
    assert_eq!(discarded_bombs(&game, 1), 0);
}

/// "your opponent's turn" is read from each holder's side, whichever seat that is.
#[test]
fn giant_bomb_timer_belongs_to_each_holders_owner() {
    let mut game = game_for(
        0,
        0,
        vec![with_bomb(bulbasaur())],
        vec![with_bomb(bulbasaur())],
    );
    end_turn(&mut game, 0);
    assert_eq!((tool_count(&game, 0), tool_count(&game, 1)), (1, 0));
    assert_eq!(
        (discarded_bombs(&game, 0), discarded_bombs(&game, 1)),
        (0, 1)
    );
    end_turn(&mut game, 1);
    assert_eq!((tool_count(&game, 0), tool_count(&game, 1)), (0, 0));
    assert_eq!(
        (discarded_bombs(&game, 0), discarded_bombs(&game, 1)),
        (1, 1)
    );
}

#[test]
fn giant_bomb_stays_after_going_off_and_is_gone_the_turn_after() {
    let id = CardId::A1146MachampEx;
    let mut game = attack_bomb_holder(wailord(), machamp(), id);
    assert_eq!(hps(&game, 1)[0], 180 - 80);
    assert_eq!(tool_count(&game, 0), 1, "only the end of the turn discards");
    assert_eq!(discarded_bombs(&game, 0), 0);

    end_turn(&mut game, 1);
    assert_eq!(tool_count(&game, 0), 0);
    assert_eq!(discarded_bombs(&game, 0), 1);

    end_turn(&mut game, 0);
    attack(&mut game, 1, id);
    assert_eq!(hps(&game, 0)[0], 250 - 120 - 120);
    assert_eq!(hps(&game, 1)[0], 180 - 80, "no second 80");
}

// ---------------------------------------------------------------------------------------------
// Sunken Temple
// ---------------------------------------------------------------------------------------------

fn set_temple(game: &mut Game<'static>, owner: usize) {
    let mut state = game.get_state_clone();
    state.set_active_stadium_for_player(owner, get_card_by_enum(TEMPLE));
    game.set_state(state);
}

/// `game_for`, with a Sunken Temple in play if `temple`.
fn temple_game(
    temple: bool,
    player: usize,
    mine: Vec<PlayedCard>,
    theirs: Vec<PlayedCard>,
) -> Game<'static> {
    let mut game = game_for(0, player, mine, theirs);
    if temple {
        set_temple(&mut game, player);
    }
    game
}

/// Does 60, and 20 to each of the opponent's Benched Pokémon; 120 HP.
fn raichu() -> PlayedCard {
    pokemon(CardId::A1a026Raichu).with_energy(vec![EnergyType::Lightning; 3])
}

#[test]
fn sunken_temple_protects_both_benches_from_attacks_whoever_played_it() {
    for attacker in 0..2 {
        for temple_owner in [None, Some(0), Some(1)] {
            let defender = 1 - attacker;
            let mut game = game_for(
                0,
                attacker,
                vec![raichu(), bulbasaur()],
                vec![snorlax(), bulbasaur(), bulbasaur().with_remaining_hp(10)],
            );
            if let Some(owner) = temple_owner {
                set_temple(&mut game, owner);
            }
            attack(&mut game, attacker, CardId::A1a026Raichu);

            let case = format!("attacker {attacker}, Sunken Temple of {temple_owner:?}");
            // The Active Pokémon takes the 60 either way.
            let (expected, points) = if temple_owner.is_some() {
                (vec![150 - 60, 70, 10], 0)
            } else {
                (vec![150 - 60, 70 - 20], 1)
            };
            assert_eq!(hps(&game, defender), expected, "{case}");
            assert_eq!(hps(&game, attacker), vec![120, 70], "{case}");
            assert_eq!(game.get_state_clone().points[attacker], points, "{case}");
        }
    }
}

#[test]
fn sunken_temple_protects_only_the_benched_one_of_two_chosen_targets() {
    let id = CardId::C2075Dragapult;
    for (temple, bench_hp) in [(false, 150 - 60), (true, 150)] {
        let dragapult = pokemon(id).with_energy(vec![
            EnergyType::Fire,
            EnergyType::Psychic,
            EnergyType::Water,
        ]);
        let theirs = vec![snorlax(), snorlax(), snorlax()];
        let mut game = temple_game(temple, 0, vec![dragapult], theirs);
        apply(&mut game, 0, attack_action(id, 0));
        choose_damage(&mut game, &[(60, 1, 0), (60, 1, 1)]);
        assert_eq!(hps(&game, 1), vec![150 - 60, bench_hp, 150], "{temple}");
    }
}

/// Draco Meteor: 4 random choices among the opponent's Pokémon, 50 damage each.
#[test]
fn sunken_temple_stops_random_hits_that_land_on_the_bench() {
    let id = CardId::A1185Dragonite;
    let mut active_damage = vec![];
    for seed in 0..40 {
        let dragonite = pokemon(id).with_energy(vec![
            EnergyType::Water,
            EnergyType::Lightning,
            EnergyType::Water,
            EnergyType::Water,
        ]);
        let mut game = game_for(seed, 0, vec![dragonite], vec![wailord(), wailord()]);
        set_temple(&mut game, 1);
        attack(&mut game, 0, id);
        let hps = hps(&game, 1);
        assert_eq!(hps[1], 250, "seed {seed}");
        assert_eq!((250 - hps[0]) % 50, 0, "seed {seed}");
        active_damage.push(250 - hps[0]);
    }
    assert!(
        active_damage.iter().any(|damage| *damage > 0)
            && active_damage.iter().any(|damage| *damage < 200),
        "hits on the Bench are lost, not moved to the Active: {active_damage:?}"
    );
}

/// Water Shuriken: "Once during your turn, you may do 20 damage to 1 of your opponent's Pokémon."
#[test]
fn sunken_temple_protects_both_benches_from_abilities() {
    for player in 0..2 {
        for (temple, slot, damage) in [(false, 1, 20), (true, 1, 0), (true, 0, 20)] {
            let opponent = 1 - player;
            let mut game = temple_game(
                temple,
                player,
                vec![bulbasaur(), pokemon(CardId::A1089Greninja)],
                vec![bulbasaur(), bulbasaur()],
            );
            apply(
                &mut game,
                player,
                SimpleAction::UseAbility { in_play_idx: 1 },
            );
            choose_damage(&mut game, &[(20, opponent, slot)]);

            let mut expected = vec![70, 70];
            expected[slot] -= damage;
            let case = format!("player {player}, temple {temple}, slot {slot}");
            assert_eq!(hps(&game, opponent), expected, "{case}");
        }
    }
}

/// Abilities that do their damage without being used: Flygon ex's at Pokémon Checkup, Jolteon ex's
/// when the opponent attaches an Energy, Spiritomb's when it is Knocked Out.
#[test]
fn sunken_temple_protects_the_bench_from_passive_abilities() {
    for (temple, prevented) in [(false, 0), (true, 1)] {
        // "During Pokémon Checkup, ... do 10 damage to each of your opponent's Pokémon."
        let flygon = pokemon(CardId::B3126FlygonEx);
        let mut game = temple_game(temple, 0, vec![flygon], vec![snorlax(), bulbasaur()]);
        end_turn(&mut game, 0);
        assert_eq!(
            hps(&game, 1),
            vec![150 - 10, 60 + 10 * prevented],
            "Flygon ex, temple {temple}"
        );

        // "... whenever your opponent attaches an Energy from their Energy Zone to 1 of their
        // Pokémon, do 20 damage to that Pokémon."
        for slot in [0, 1] {
            let jolteon = pokemon(CardId::B1081JolteonEx);
            let mut game = temple_game(temple, 0, vec![bulbasaur(), bulbasaur()], vec![jolteon]);
            let mut state = game.get_state_clone();
            state.energy_zone[0].current = Some(EnergyType::Grass);
            game.set_state(state);
            apply(
                &mut game,
                0,
                SimpleAction::Attach {
                    attachments: vec![(1, EnergyType::Grass, slot)],
                    is_turn_energy: true,
                },
            );
            game.play_until_stable();
            let hp = if slot == 1 && temple { 70 } else { 50 };
            assert_eq!(
                hps(&game, 0)[slot],
                hp,
                "Jolteon ex, temple {temple}, slot {slot}"
            );
            assert_eq!(hps(&game, 0)[1 - slot], 70);
        }

        // "If this Pokémon is in the Active Spot and is Knocked Out by damage from an attack from
        // your opponent's Pokémon, do 10 damage to each of your opponent's Pokémon."
        let toucannon = pokemon(CardId::A3135Toucannon).with_energy(vec![EnergyType::Colorless]);
        let mut game = temple_game(
            temple,
            0,
            vec![toucannon, bulbasaur()],
            vec![pokemon(CardId::B2103Spiritomb), bulbasaur()],
        );
        attack(&mut game, 0, CardId::A3135Toucannon);
        assert_eq!(game.get_state_clone().points, [1, 0]);
        assert_eq!(
            hps(&game, 0),
            vec![140 - 10, 60 + 10 * prevented],
            "Spiritomb, temple {temple}"
        );
    }
}

/// Earthquake does 160, and 20 to each of the attacker's own Benched Pokémon.
#[test]
fn sunken_temple_does_not_stop_a_players_attack_on_their_own_bench() {
    let id = CardId::A4098Mamoswine;
    for player in 0..2 {
        for owner in 0..2 {
            let mamoswine = pokemon(id).with_energy(vec![EnergyType::Fighting; 4]);
            let mut game = game_for(
                0,
                player,
                vec![mamoswine, bulbasaur(), snorlax()],
                vec![wailord(), bulbasaur()],
            );
            set_temple(&mut game, owner);
            attack(&mut game, player, id);
            let case = format!("player {player}, Sunken Temple of {owner}");
            assert_eq!(hps(&game, player), vec![160, 70 - 20, 150 - 20], "{case}");
            assert_eq!(hps(&game, 1 - player), vec![250 - 160, 70], "{case}");
        }
    }
}

/// Enormous Explosion does 100, 100 to itself, and 50 to every Benched Pokémon on both sides: only
/// the opponent's Bench is protected.
#[test]
fn sunken_temple_splits_an_attack_that_hits_both_benches() {
    let id = CardId::B2b046Forretress;
    for (temple, opponent_bench_hp) in [(false, 150 - 50), (true, 150)] {
        let forretress = pokemon(id).with_energy(vec![EnergyType::Metal; 3]);
        let mut game = temple_game(
            temple,
            0,
            vec![forretress, snorlax()],
            vec![snorlax(), snorlax()],
        );
        attack(&mut game, 0, id);
        // Forretress has 100 HP, so its Benched Snorlax is now the Active Pokémon.
        assert_eq!(hps(&game, 0), vec![150 - 50], "{temple}");
        assert_eq!(hps(&game, 1), vec![150 - 100, opponent_bench_hp]);
        assert_eq!(game.get_state_clone().points, [0, 1]);
    }
}

/// Combust: "... attach a [R] Energy from your discard pile to this Pokémon. If you do, do 20
/// damage to this Pokémon."
#[test]
fn sunken_temple_does_not_stop_a_benched_pokemons_own_ability() {
    let flareon = pokemon(CardId::A3b009FlareonEx);
    let mut game = temple_game(true, 0, vec![bulbasaur(), flareon], vec![bulbasaur()]);
    let mut state = game.get_state_clone();
    state.discard_energies[0] = vec![EnergyType::Fire];
    game.set_state(state);
    apply(&mut game, 0, SimpleAction::UseAbility { in_play_idx: 1 });
    game.play_until_stable();
    let state: State = game.get_state_clone();
    let flareon = state.in_play_pokemon[0][1].as_ref().unwrap();
    assert_eq!(flareon.attached_energy, vec![EnergyType::Fire]);
    assert_eq!(hps(&game, 0), vec![70, 150 - 20]);
}

/// Flower Trick: "Choose a spot ... At the end of your opponent's next turn, do 70 damage to the
/// Pokémon in the spot you chose." That is still damage an opponent's attack does.
#[test]
fn sunken_temple_stops_delayed_attack_damage_to_a_bench_spot() {
    let id = CardId::B2a003MeowscaradaEx;
    for (temple, hp) in [(false, 150 - 70), (true, 150)] {
        let meowscarada = pokemon(id).with_energy(vec![EnergyType::Grass]);
        let mut game = temple_game(temple, 0, vec![meowscarada], vec![snorlax(), snorlax()]);
        apply(&mut game, 0, attack_action(id, 0));
        let (_, choices) = game.get_state_clone().generate_possible_actions();
        let choice = choices
            .iter()
            .find(|choice| {
                matches!(
                    &choice.action,
                    SimpleAction::ScheduleDelayedSpotDamage {
                        target_player: 1,
                        target_in_play_idx: 1,
                        ..
                    }
                )
            })
            .unwrap_or_else(|| panic!("the Bench spot is not offered: {choices:?}"));
        game.apply_action(choice);
        game.play_until_stable();
        end_turn(&mut game, 0);
        assert_eq!(hps(&game, 1), vec![150, 150], "temple {temple}");
        end_turn(&mut game, 1);
        assert_eq!(hps(&game, 1), vec![150, hp], "temple {temple}");
    }
}

/// Played from the hand it covers both players' turns, and its protection ends when another
/// Stadium replaces it.
#[test]
fn sunken_temple_works_from_when_it_is_played_until_it_leaves_play() {
    for replaced in [false, true] {
        let mut game = game_for(
            0,
            0,
            vec![raichu(), bulbasaur()],
            vec![raichu(), bulbasaur()],
        );
        play(&mut game, 0, TEMPLE);
        game.play_until_stable();
        assert_eq!(
            game.get_state_clone().active_stadium,
            Some(get_card_by_enum(TEMPLE))
        );
        attack(&mut game, 0, CardId::A1a026Raichu);
        assert_eq!(hps(&game, 1), vec![120 - 60, 70]);
        end_turn(&mut game, 0);

        if replaced {
            play(&mut game, 1, CardId::B2155PeculiarPlaza);
            game.play_until_stable();
            assert_eq!(
                game.get_state_clone().discard_piles[0],
                vec![get_card_by_enum(TEMPLE)]
            );
        }
        attack(&mut game, 1, CardId::A1a026Raichu);
        let bench_hp = if replaced { 70 - 20 } else { 70 };
        assert_eq!(
            hps(&game, 0),
            vec![120 - 60, bench_hp],
            "replaced: {replaced}"
        );
    }
}

/// Added after reading the implementation. Not about a new card: Protective Poncho, "As long as
/// the Pokémon this card is attached to is on your Bench, prevent all damage done to that Pokémon
/// by your opponent's attacks and Abilities.", against the same Ability as above.
#[test]
fn spiritombs_final_scream_is_stopped_by_a_protective_poncho() {
    let toucannon = pokemon(CardId::A3135Toucannon).with_energy(vec![EnergyType::Colorless]);
    let covered = bulbasaur().with_tool(get_card_by_enum(CardId::B2147ProtectivePoncho));
    let mut game = game_for(
        0,
        0,
        vec![toucannon, covered, bulbasaur()],
        vec![pokemon(CardId::B2103Spiritomb), bulbasaur()],
    );
    attack(&mut game, 0, CardId::A3135Toucannon);
    assert_eq!(hps(&game, 0), vec![140 - 10, 70, 70 - 10]);
}
