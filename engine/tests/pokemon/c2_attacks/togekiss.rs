//! Togekiss's Cheering Tailwind: "As long as this Pokémon is in play, attacks used by your Basic
//! Pokémon do +30 damage to your opponent's Active Pokémon."
use super::*;

const TOGEKISSES: [CardId; 2] = [CardId::C2041Togekiss, CardId::C2093Togekiss];

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(&TOGEKISSES.map(|id| (id, &[Fire, Water][..])), false);
}

fn togekiss() -> PlayedCard {
    PlayedCard::from_id(TOGEKISSES[0])
}

/// `attacker`, in front of `bench`, used its first attack on `theirs`.
fn after_attack(
    attacker: PlayedCard,
    bench: Vec<PlayedCard>,
    theirs: Vec<PlayedCard>,
) -> Game<'static> {
    let id = attacker.card.get_card_id();
    let mut ours = vec![attacker];
    ours.extend(bench);
    let mut game = game_of(0, ours, theirs);
    attack(&mut game, id);
    game.play_until_stable();
    game
}

/// The damage of Bulbasaur's Vine Whip (40) on a Wailord ex, which is not weak to it.
fn vine_whip(bench: Vec<PlayedCard>, their_bench: Vec<PlayedCard>) -> u32 {
    let attacker = ready(CardId::A1001Bulbasaur, &[Grass, Fire]);
    let mut theirs = vec![wailord()];
    theirs.extend(their_bench);
    250 - hp(&after_attack(attacker, bench, theirs), 1, 0)
}

/// Same-name passive Abilities stack (rules/04 section 5). The opponent's Togekiss is for their own
/// Pokémon.
#[test]
fn cheering_tailwind_adds_30_for_each_togekiss_of_ours() {
    assert_eq!(vine_whip(vec![], vec![]), 40);
    for id in TOGEKISSES {
        assert_eq!(vine_whip(vec![PlayedCard::from_id(id)], vec![]), 70);
    }
    assert_eq!(vine_whip(vec![togekiss(), togekiss()], vec![]), 100);
    assert_eq!(vine_whip(vec![], vec![togekiss()]), 40);
}

/// Alolan Muk's Power of Alchemy ("Basic Pokémon ... have no Abilities") doesn't reach a Stage 2.
#[test]
fn cheering_tailwind_works_beside_alolan_muk() {
    let muk = PlayedCard::from_id(CardId::B2097AlolanMuk);
    assert_eq!(vine_whip(vec![togekiss()], vec![muk]), 70);
}

#[test]
fn cheering_tailwind_does_not_help_evolved_pokemon() {
    for id in [CardId::A1002Ivysaur, TOGEKISSES[0]] {
        let attacker = ready(id, &[Grass; 3]);
        let game = after_attack(attacker, vec![togekiss()], vec![wailord()]);
        assert_eq!(hp(&game, 1, 0), 250 - 60, "{id:?}");
    }
}

/// Added before Weakness and the Defending Pokémon's cuts (rules/02 section 1): 40 + 30 + 20 on a
/// Pokémon weak to [G], 40 + 30 - 20 against Heavy Helmet.
#[test]
fn cheering_tailwind_adds_up_with_weakness_and_cuts() {
    let helmet = get_card_by_enum(CardId::B1219HeavyHelmet);
    for (defender, damage) in [(sandslash(), 90), (snorlax().with_tool(helmet), 50)] {
        let full = defender.get_remaining_hp();
        let attacker = ready(CardId::A1001Bulbasaur, &[Grass, Fire]);
        let game = after_attack(attacker, vec![togekiss()], vec![defender]);
        assert_eq!(hp(&game, 1, 0), full - damage);
    }
}

/// Only "your opponent's Active Pokémon": not a Benched Pokémon the attack also hits (Pikachu's Spark),
/// nor the attacker itself (Heatran's Steel Tackle). An attack that does no damage stays at 0 (Machop's
/// Training).
#[test]
fn cheering_tailwind_boosts_only_damage_to_the_opposing_active_pokemon() {
    let pikachu = ready(CardId::A2a025Pikachu, &[Lightning]);
    let game = after_attack(pikachu, vec![togekiss()], vec![snorlax(), snorlax()]);
    assert_eq!([hp(&game, 1, 0), hp(&game, 1, 1)], [110, 140]);

    let heatran = ready(CardId::A2120Heatran, &[Metal; 3]);
    let game = after_attack(heatran, vec![togekiss()], vec![wailord()]);
    assert_eq!([hp(&game, 1, 0), hp(&game, 0, 0)], [110, 100]);

    let machop = ready(CardId::C2050Machop, &[Fighting]);
    let game = after_attack(machop, vec![togekiss()], vec![snorlax()]);
    assert_eq!(hp(&game, 1, 0), 150);
}
