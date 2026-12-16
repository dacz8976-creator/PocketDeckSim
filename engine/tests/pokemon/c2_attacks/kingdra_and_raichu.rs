use super::*;

#[test]
fn every_printing_needs_its_printed_energy() {
    assert_printings(
        &[
            (CardId::C2019Kingdra, &[Water]),
            (CardId::C2121Kingdra, &[Water]),
            (
                CardId::C2030AlolanRaichu,
                &[Lightning, Lightning, Lightning],
            ),
            (
                CardId::C2115AlolanRaichu,
                &[Lightning, Lightning, Lightning],
            ),
        ],
        false,
    );
}

// Kingdra, Aqua Burst: "This attack does 30 damage for each [W] Energy attached to this Pokémon."

/// The printed 30 is the amount for each Energy, not a base, and only this Pokémon's [W] counts.
#[test]
fn aqua_burst_does_30_for_each_water_energy() {
    for id in [CardId::C2019Kingdra, CardId::C2121Kingdra] {
        for (attached, damage) in [
            (vec![Water], 30),
            (vec![Water, Fire, Colorless], 30),
            (vec![Water, Water, Water, Fire], 90),
            (vec![Water; 6], 180),
        ] {
            let ours = vec![
                ready(id, &attached),
                ready(CardId::C2022Lapras, &[Water, Water]),
            ];
            let mut game = game_of(0, ours, vec![wailord()]);
            attack(&mut game, id);
            assert_eq!(250 - hp(&game, 1, 0), damage, "{id:?} with {attached:?}");
            assert_eq!(energy(&game, 0, 0), attached);
        }
    }
}

// Alolan Raichu, Zip-Zap Surfing (80): "During this turn, if this Pokémon moved from your Bench to
// the Active Spot, your opponent's Active Pokémon is now Paralyzed."

const RAICHUS: [CardId; 2] = [CardId::C2030AlolanRaichu, CardId::C2115AlolanRaichu];

fn raichu_result(game: &Game<'static>) -> (u32, bool) {
    let state = game.get_state_clone();
    (
        150 - hp_in(&state, 1, 0),
        state.get_active(1).is_paralyzed(),
    )
}

fn retreat_into(second: PlayedCard) -> Game<'static> {
    let mut game = game_of(
        0,
        vec![ready(CardId::A1001Bulbasaur, &[Grass]), second],
        vec![snorlax()],
    );
    act(&mut game, action_of(0, SimpleAction::Retreat(1)));
    game
}

#[test]
fn zip_zap_surfing_paralyzes_after_moving_up_this_turn() {
    for id in RAICHUS {
        let mut game = retreat_into(ready(id, &[Lightning; 3]));
        attack(&mut game, id);
        assert_eq!(raichu_result(&game), (80, true), "{id:?}");
    }
}

#[test]
fn zip_zap_surfing_only_does_damage_when_it_did_not_move_up_this_turn() {
    for id in RAICHUS {
        let mut game = game_of(0, vec![ready(id, &[Lightning; 3])], vec![snorlax()]);
        attack(&mut game, id);
        assert_eq!(raichu_result(&game), (80, false), "{id:?}");

        // It moved up on an earlier turn.
        let mut game = retreat_into(ready(id, &[Lightning; 3]));
        end_turn(&mut game, 0);
        end_turn(&mut game, 1);
        edit(&mut game, |state| {
            state.in_play_pokemon[1][0] = Some(snorlax());
        });
        attack(&mut game, id);
        assert_eq!(raichu_result(&game), (80, false), "{id:?}");
    }
}

/// rules/04 (the Scizor ruling): a Pokémon that moved up and then evolved is not the one that moved.
#[test]
fn zip_zap_surfing_does_not_paralyze_when_pikachu_moved_up_and_then_evolved() {
    for id in RAICHUS {
        let mut game = retreat_into(ready(CardId::C2029Pikachu, &[Lightning; 3]));
        edit(&mut game, |state| state.hands[0] = cards(&[id]));
        act(
            &mut game,
            action_of(
                0,
                SimpleAction::Evolve {
                    evolution: get_card_by_enum(id),
                    in_play_idx: 0,
                    from_deck: false,
                },
            ),
        );
        attack(&mut game, id);
        assert_eq!(raichu_result(&game), (80, false), "{id:?}");
    }
}
