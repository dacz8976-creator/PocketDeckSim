//! The C2 and new P-C effects against older cards: copied attacks and Supporters, other protections, Tools
//! and Stadiums. Written from card text and rules/ by a reviewer who did not build the cards (Dec 16, 2026).
use super::*;
use deckgym::{models::StatusCondition, state::GameOutcome};

fn mon(id: CardId) -> PlayedCard {
    PlayedCard::from_id(id)
}
fn tool(p: PlayedCard, id: CardId) -> PlayedCard {
    p.with_tool(get_card_by_enum(id))
}
fn play(actor: usize, id: CardId) -> Action {
    action_of(
        actor,
        SimpleAction::Play {
            trainer_card: trainer_from_id(id),
        },
    )
}
fn swing(game: &mut Game<'static>, actor: usize, id: CardId, idx: usize) {
    act(game, action_of(actor, attack_action(id, idx)));
    game.play_until_stable();
}
fn stadium(game: &mut Game<'static>, id: CardId) {
    edit(game, |s| s.active_stadium = Some(get_card_by_enum(id)));
}
fn hand(game: &mut Game<'static>, player: usize, ids: &[CardId]) {
    edit(game, |s| s.hands[player] = cards(ids));
}
fn count(game: &Game<'static>, player: usize) -> usize {
    game.get_state_clone()
        .enumerate_in_play_pokemon(player)
        .count()
}
fn points(game: &Game<'static>) -> [u8; 2] {
    game.get_state_clone().points
}
fn titled(game: &Game<'static>, title: &str) -> Action {
    let offered = game.get_state_clone().generate_possible_actions().1;
    offered
        .iter()
        .find(|a| matches!(&a.action, SimpleAction::Attack(x) if x.title == title))
        .unwrap_or_else(|| panic!("{title} not offered: {offered:?}"))
        .clone()
}
/// Mew ex (player 0) copies `title` from player 1's Active.
fn genome(game: &mut Game<'static>, title: &str) {
    act(game, action_of(0, attack_action(CardId::A1a032MewEx, 1)));
    let a = titled(game, title);
    game.apply_action(&a);
}
fn mew(energy: &[EnergyType]) -> PlayedCard {
    ready(CardId::A1a032MewEx, energy)
}

// copied attacks
#[test]
fn mew_copies_aqua_burst_with_its_own_water() {
    for (e, left) in [
        ([Water, Water, Psychic], 90),
        ([Psychic, Psychic, Psychic], 150),
    ] {
        let mut g = game_of(0, vec![mew(&e)], vec![mon(CardId::C2019Kingdra)]);
        genome(&mut g, "Aqua Burst");
        assert_eq!(hp(&g, 1, 0), left);
    }
}

#[test]
fn zero_water_aqua_burst_gets_no_boost() {
    let mut g = game_of(
        0,
        vec![mew(&[Psychic; 3]), mon(CardId::C2041Togekiss)],
        vec![mon(CardId::C2019Kingdra)],
    );
    genome(&mut g, "Aqua Burst");
    assert_eq!(hp(&g, 1, 0), 150);
}

#[test]
fn mew_copies_zip_zap_only_paralyzes_when_mew_moved_up() {
    for moved in [false, true] {
        let m = mew(&[Psychic; 3]);
        let b = ready(CardId::A1001Bulbasaur, &[Grass]);
        let ours = if moved { vec![b, m] } else { vec![m, b] };
        let mut g = game_of(0, ours, vec![mon(CardId::C2030AlolanRaichu)]);
        if moved {
            act(&mut g, action_of(0, SimpleAction::Retreat(1)));
            g.play_until_stable();
        }
        genome(&mut g, "Zip-Zap Surfing");
        let s = g.get_state_clone();
        assert_eq!(s.get_active(1).get_remaining_hp(), 30);
        assert_eq!(s.get_active(1).is_paralyzed(), moved);
    }
}

#[test]
fn mew_copies_poltergeist_reading_the_other_hand_fossil_included() {
    let mut g = game_of(
        0,
        vec![mew(&[Psychic; 3])],
        vec![mon(CardId::C2049Polteageist), bulbasaur()],
    );
    hand(&mut g, 0, &[CardId::PA001Potion; 5]);
    hand(
        &mut g,
        1,
        &[CardId::A1216HelixFossil, CardId::A1001Bulbasaur],
    );
    genome(&mut g, "Poltergeist");
    assert_eq!(hp(&g, 1, 0), 40);
}

#[test]
fn poltergeist_with_no_trainer_gets_no_giovanni() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2049Polteageist, &[Psychic])],
        vec![wailord()],
    );
    hand(&mut g, 0, &[CardId::A1223Giovanni]);
    hand(&mut g, 1, &[CardId::A1001Bulbasaur]);
    act(&mut g, play(0, CardId::A1223Giovanni));
    attack(&mut g, CardId::C2049Polteageist);
    assert_eq!(hp(&g, 1, 0), 250);
}

#[test]
fn zoroark_copies_goal_saving_chop_with_its_effect() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::C1088Zoroark, &[Darkness, Darkness]).with_remaining_hp(10),
            bulbasaur(),
        ],
        vec![ready(CardId::C2052Machamp, &[Fighting; 4]), bulbasaur()],
    );
    act(&mut g, action_of(0, attack_action(CardId::C1088Zoroark, 0)));
    let a = titled(&g, "Goal-Saving Chop");
    g.apply_action(&a);
    g.play_until_stable();
    assert_eq!(hp(&g, 1, 0), 50);
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::C2052Machamp, 0);
    assert_eq!(count(&g, 0), 1);
    assert_eq!(points(&g), [0, 0]);
}

#[test]
fn ditto_copies_a_benched_jirachi() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::B1a055Ditto, &[Metal, Metal]),
            ready(CardId::C2072Jirachi, &[Metal, Metal]),
        ],
        vec![wailord(), bulbasaur()],
    );
    act(&mut g, action_of(0, attack_action(CardId::B1a055Ditto, 0)));
    let a = titled(&g, "Doom Desire");
    g.apply_action(&a);
    g.play_until_stable();
    assert!(energy(&g, 0, 0).is_empty());
    assert_eq!(energy(&g, 0, 1).len(), 2);
    end_turn(&mut g, 0);
    assert_eq!(count(&g, 1), 2);
    end_turn(&mut g, 1);
    assert_eq!(count(&g, 1), 1);
    assert_eq!(points(&g), [2, 0]);
}

#[test]
fn will_is_used_by_the_imitating_coin_not_by_the_copied_one() {
    let mut g = game_of(
        3,
        vec![ready(CardId::A3b035Mimikyu, &[Psychic, Psychic])],
        vec![mon(CardId::PC022Lechonk)],
    );
    edit(&mut g, |s| {
        s.hands[0] = cards(&[CardId::A4156Will]);
        s.discard_piles[0] = cards(&[CardId::A1001Bulbasaur]);
    });
    act(&mut g, play(0, CardId::A4156Will));
    act(
        &mut g,
        action_of(0, attack_action(CardId::A3b035Mimikyu, 0)),
    );
    let a = titled(&g, "Follow the Scent");
    let b = forecast(&g.get_state_clone(), &a);
    assert_close(
        chance(&b, |s| s.hands[0].len() == 1),
        0.5,
        "the copied coin is free",
    );
}

#[test]
fn mew_copies_every_new_attack_without_trouble() {
    for (id, title) in [
        (CardId::C2003Bellossom, "Petal Blizzard"),
        (CardId::C2013Braixen, "Alluring Fireball"),
        (CardId::C2014MegaDelphoxEx, "Mystic Flare"),
        (CardId::C2022Lapras, "Tornado Shot"),
        (CardId::C2025PiplupEx, "Bratty Bubble"),
        (CardId::C2032Lanturn, "Aqua Spark"),
        (CardId::C2047Hoopa, "Devilish Hands"),
        (CardId::C2048Sinistea, "Dual Draw"),
        (CardId::C2050Machop, "Training"),
        (CardId::C2065Bisharp, "Slashing Strike"),
        (CardId::C2070GalarianPerrserkerEx, "Scritch-Scratch Nails"),
        (CardId::C2072Jirachi, "Doom Desire"),
        (CardId::C2075Dragapult, "Dragon Darts"),
        (CardId::PC017MegaVictreebelEx, "Noxious Acid"),
        (CardId::PC022Lechonk, "Follow the Scent"),
    ] {
        for seed in 0..6 {
            let mut g = game_of(
                seed,
                vec![mew(&[Psychic, Psychic, Psychic]), bulbasaur()],
                vec![mon(id), snorlax(), bulbasaur()],
            );
            act(&mut g, action_of(0, attack_action(CardId::A1a032MewEx, 1)));
            let a = titled(&g, title);
            forecast(&g.get_state_clone(), &a);
            g.apply_action(&a);
            g.play_until_stable();
            end_turn(&mut g, 0);
            end_turn(&mut g, 1);
            assert_eq!(g.get_state_clone().current_player, 0, "{title}");
        }
    }
}

#[test]
fn miraculous_memory_can_draw_the_new_attacks() {
    for seed in 0..40 {
        let mut g = game_of(
            seed,
            vec![ready(CardId::B2b030Mew, &[Psychic, Psychic]), bulbasaur()],
            vec![wailord(), snorlax()],
        );
        edit(&mut g, |s| {
            s.hands[1] = cards(&[CardId::C2049Polteageist, CardId::C2052Machamp]);
            s.decks[1].cards = cards(&[
                CardId::C2072Jirachi,
                CardId::PC022Lechonk,
                CardId::C2048Sinistea,
                CardId::C2047Hoopa,
                CardId::C2030AlolanRaichu,
                CardId::C2019Kingdra,
                CardId::C2075Dragapult,
            ]);
        });
        act(&mut g, action_of(0, attack_action(CardId::B2b030Mew, 0)));
        g.play_until_stable();
        end_turn(&mut g, 0);
        end_turn(&mut g, 1);
    }
}

// Doom Desire
fn doom(theirs: Vec<PlayedCard>) -> Game<'static> {
    doom_seed(0, theirs)
}
fn doom_seed(seed: u64, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mut g = game_of(
        seed,
        vec![ready(CardId::C2072Jirachi, &[Metal, Metal]), bulbasaur()],
        theirs,
    );
    swing(&mut g, 0, CardId::C2072Jirachi, 0);
    end_turn(&mut g, 0);
    g
}

#[test]
fn doom_desire_gives_no_damage_with_togekiss_or_weakness() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::C2072Jirachi, &[Metal, Metal]),
            mon(CardId::C2041Togekiss),
        ],
        vec![mon(CardId::C2041Togekiss)], // weak to [M]
    );
    attack(&mut g, CardId::C2072Jirachi);
    assert_eq!(hp(&g, 1, 0), 140);
}

#[test]
fn doom_desire_on_glimmora_flips_its_coin_then_the_turn_goes_on() {
    let mut seen = [false; 2];
    for seed in 0..16 {
        let mut g = doom_seed(
            seed,
            vec![mon(CardId::B3a045Glimmora), bulbasaur(), snorlax()],
        );
        end_turn(&mut g, 1);
        let s = g.get_state_clone();
        assert_eq!((s.current_player, s.turn_count), (0, 5), "seed {seed}");
        assert_eq!(s.enumerate_in_play_pokemon(1).count(), 2);
        assert!(s.in_play_pokemon[1][0].is_some());
        assert_eq!(s.points[1], 0);
        seen[s.points[0] as usize] = true;
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn caterpie_that_evolves_by_quick_growth_loses_the_mark() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2072Jirachi, &[Metal, Metal]), bulbasaur()],
        vec![mon(CardId::B3b001Caterpie), bulbasaur()],
    );
    edit(&mut g, |s| {
        s.decks[1].cards = cards(&[CardId::A1006Metapod, CardId::A1006Metapod])
    });
    swing(&mut g, 0, CardId::C2072Jirachi, 0);
    end_turn(&mut g, 0);
    assert_eq!(g.get_state_clone().get_active(1).get_name(), "Metapod");
    end_turn(&mut g, 1);
    assert_eq!(count(&g, 1), 2);
    assert_eq!(points(&g), [0, 0]);
}

#[test]
fn doom_desire_on_a_mega_ex_or_the_last_pokemon_wins() {
    let mut g = doom(vec![mon(CardId::B2127MegaKangaskhanEx), bulbasaur()]);
    end_turn(&mut g, 1);
    let s = g.get_state_clone();
    assert_eq!((s.points, s.winner), ([3, 0], Some(GameOutcome::Win(0))));
    let mut g = doom(vec![bulbasaur()]);
    end_turn(&mut g, 1);
    let s = g.get_state_clone();
    assert_eq!((s.points, s.winner), ([1, 0], Some(GameOutcome::Win(0))));
}

#[test]
fn crystal_body_and_dive_stop_the_mark() {
    for (id, e, left) in [
        (CardId::C2057Relicanth, vec![Fighting; 3], 2),
        (CardId::A2034Regice, vec![Water; 2], 2),
    ] {
        let mut g = game_of(
            0,
            vec![
                ready(CardId::C2072Jirachi, &[Metal, Metal])
                    .with_tool(get_card_by_enum(CardId::A2147GiantCape)),
                bulbasaur(),
            ],
            vec![ready(id, &e), bulbasaur()],
        );
        hand(&mut g, 1, &[CardId::A4156Will]);
        end_turn(&mut g, 0);
        if id != CardId::A2034Regice {
            act(&mut g, play(1, CardId::A4156Will));
            swing(&mut g, 1, id, 0);
        }
        end_turn(&mut g, 1);
        swing(&mut g, 0, CardId::C2072Jirachi, 0);
        end_turn(&mut g, 0);
        end_turn(&mut g, 1);
        assert_eq!(count(&g, 1), left, "{id:?}");
    }
}

#[test]
fn doom_desire_is_not_stopped_by_guts_and_draws_no_lucky_egg() {
    let mut g = doom(vec![
        tool(mon(CardId::A3096Conkeldurr), CardId::B3148LuckyEgg),
        bulbasaur(),
    ]);
    let before = g.get_state_clone().hands[1].len();
    end_turn(&mut g, 1);
    assert_eq!(count(&g, 1), 1);
    assert_eq!(points(&g), [1, 0]);
    assert!(g.get_state_clone().hands[1].len() <= before);
}

#[test]
fn doom_and_chop_in_the_same_game() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::C2072Jirachi, &[Metal, Metal]),
            ready(CardId::A1211Snorlax, &[Fire; 4]),
        ],
        vec![
            ready(CardId::C2052Machamp, &[Fighting; 4]),
            bulbasaur().with_remaining_hp(10),
            bulbasaur(),
        ],
    );
    swing(&mut g, 0, CardId::C2072Jirachi, 0);
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::C2052Machamp, 0);
    assert_eq!(points(&g), [0, 1]);
    end_turn(&mut g, 1);
    assert_eq!(
        points(&g),
        [1, 1],
        "Doom Desire's point comes in player 1's turn"
    );
    let left = count(&g, 1);
    swing(&mut g, 0, CardId::A1211Snorlax, 0);
    assert_eq!(count(&g, 1), left - 1);
    assert_eq!(points(&g), [1, 1], "player 0 can't get points in this turn");
}

#[test]
fn doom_desire_on_a_fossil_is_one_point() {
    let mut g = doom(vec![mon(CardId::A1216HelixFossil), bulbasaur()]);
    end_turn(&mut g, 1);
    assert_eq!(points(&g), [1, 0]);
}

// Goal-Saving Chop
fn after_chop(ours_tool: Option<CardId>, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mut m = ready(CardId::C2052Machamp, &[Fighting; 4]).with_remaining_hp(10);
    if let Some(t) = ours_tool {
        m = tool(m, t);
    }
    let mut g = game_of(
        0,
        vec![m, bulbasaur().with_remaining_hp(10), snorlax()],
        theirs,
    );
    swing(&mut g, 0, CardId::C2052Machamp, 0);
    end_turn(&mut g, 0);
    g
}

#[test]
fn giant_bomb_scores_for_machamps_player_while_the_attacker_gets_nothing() {
    let mut g = after_chop(
        Some(CardId::C2084GiantBomb),
        vec![ready(CardId::A1146MachampEx, &[Fighting; 3]), bulbasaur()],
    );
    assert_eq!(hp(&g, 1, 0), 80);
    swing(&mut g, 1, CardId::A1146MachampEx, 0);
    assert_eq!((count(&g, 0), count(&g, 1)), (2, 1));
    assert_eq!(points(&g), [2, 0]);
}

#[test]
fn stinging_scales_gets_no_points_under_the_chop() {
    let mut g = after_chop(None, vec![wailord(), mon(CardId::C2005Venomoth)]);
    act(&mut g, use_ability(1, 1));
    g.play_until_stable();
    assert_eq!(count(&g, 0), 1);
    assert_eq!(points(&g), [0, 0]);
}

#[test]
fn the_chop_is_on_the_player_so_dive_does_not_stop_it() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2052Machamp, &[Fighting; 4]), bulbasaur()],
        vec![ready(CardId::C2057Relicanth, &[Fighting; 3]), bulbasaur()],
    );
    hand(&mut g, 1, &[CardId::A4156Will]);
    end_turn(&mut g, 0);
    act(&mut g, play(1, CardId::A4156Will));
    swing(&mut g, 1, CardId::C2057Relicanth, 0);
    end_turn(&mut g, 1);
    swing(&mut g, 0, CardId::C2052Machamp, 0);
    assert_eq!(hp(&g, 1, 0), 90);
    end_turn(&mut g, 0);
    edit(&mut g, |s| {
        s.in_play_pokemon[0][0] = s.in_play_pokemon[0][0]
            .take()
            .map(|p| p.with_remaining_hp(10))
    });
    swing(&mut g, 1, CardId::C2057Relicanth, 0);
    assert_eq!(count(&g, 0), 1);
    assert_eq!(points(&g), [0, 0]);
}

// Venomoth
#[test]
fn stinging_scales_passes_attack_only_protections_not_the_poncho_or_temple() {
    for temple in [false, true] {
        let mut g = game_of(
            0,
            vec![mon(CardId::C2005Venomoth)],
            vec![
                tool(
                    mon(CardId::A3066Oricorio).with_remaining_hp(40),
                    CardId::C1123Eviolite,
                ),
                mon(CardId::B1a018Wartortle).with_remaining_hp(50),
                tool(
                    bulbasaur().with_remaining_hp(50),
                    CardId::B2147ProtectivePoncho,
                ),
            ],
        );
        if temple {
            stadium(&mut g, CardId::C2088SunkenTemple);
        }
        act(&mut g, use_ability(0, 0));
        assert_eq!(
            [hp(&g, 1, 0), hp(&g, 1, 1), hp(&g, 1, 2)],
            [30, if temple { 50 } else { 40 }, 50]
        );
    }
}

#[test]
fn stinging_scales_double_knock_out_then_the_turn_goes_on() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2005Venomoth, &[Grass, Grass])],
        vec![
            bulbasaur().with_remaining_hp(10),
            bulbasaur().with_remaining_hp(10),
            snorlax(),
        ],
    );
    act(&mut g, use_ability(0, 0));
    g.play_until_stable();
    assert_eq!(points(&g), [2, 0]);
    assert!(!is_offered(&g.get_state_clone(), &use_ability(0, 0)));
    swing(&mut g, 0, CardId::C2005Venomoth, 0);
    assert_eq!(hp(&g, 1, 0), 100);
}

#[test]
fn stinging_scales_wins_by_the_last_pokemon() {
    let mut g = game_of(
        0,
        vec![mon(CardId::C2005Venomoth)],
        vec![bulbasaur().with_remaining_hp(10)],
    );
    act(&mut g, use_ability(0, 0));
    assert_eq!(g.get_state_clone().winner, Some(GameOutcome::Win(0)));
}

#[test]
fn a_cape_holder_at_its_printed_hp_is_damaged() {
    // Bulbasaur 70 + 20 cape with 20 damage has 70 left: it has damage on it.
    let mut g = game_of(
        0,
        vec![mon(CardId::C2005Venomoth)],
        vec![tool(bulbasaur(), CardId::A2147GiantCape)],
    );
    assert!(
        !is_offered(&g.get_state_clone(), &use_ability(0, 0)),
        "undamaged: {}",
        hp(&g, 1, 0)
    );
    edit(&mut g, |s| {
        s.in_play_pokemon[1][0] = s.in_play_pokemon[1][0].take().map(|p| p.with_damage(20))
    });
    act(&mut g, use_ability(0, 0));
    assert_eq!(hp(&g, 1, 0), 60);
}

// Togekiss
#[test]
fn both_punches_of_kangaskhan_get_the_tailwind_and_set_off_no_bomb() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::B2127MegaKangaskhanEx, &[Colorless; 3]),
            mon(CardId::C2041Togekiss),
        ],
        vec![tool(wailord(), CardId::C2084GiantBomb)],
    );
    swing(&mut g, 0, CardId::B2127MegaKangaskhanEx, 0);
    assert_eq!(hp(&g, 1, 0), 250 - 110 - 70);
    assert_eq!(hp(&g, 0, 0), 180);
}

#[test]
fn safeguard_still_stops_a_boosted_ex() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::B2127MegaKangaskhanEx, &[Colorless; 3]),
            mon(CardId::C2041Togekiss),
        ],
        vec![mon(CardId::A3066Oricorio)],
    );
    swing(&mut g, 0, CardId::B2127MegaKangaskhanEx, 0);
    assert_eq!(hp(&g, 1, 0), 70);
}

#[test]
fn tailwind_is_doubled_with_the_attack_under_bounded_field_and_can_set_off_the_bomb() {
    for (field, bomb, left, attacker) in [
        (false, true, 70, 60),
        (true, true, 30, 0),
        (true, false, 30, 60),
    ] {
        let holder = if bomb {
            tool(snorlax(), CardId::C2084GiantBomb)
        } else {
            snorlax()
        };
        let mut g = game_of(
            0,
            vec![
                ready(CardId::C2053Barboach, &[Fighting]),
                mon(CardId::C2041Togekiss),
            ],
            vec![holder],
        );
        if field {
            stadium(&mut g, CardId::B3155BoundedField);
        }
        swing(&mut g, 0, CardId::C2053Barboach, 0);
        assert_eq!(hp(&g, 1, 0), left);
        if attacker == 0 {
            assert_eq!(points(&g), [0, 1]);
        } else {
            assert_eq!(hp(&g, 0, 0), attacker);
        }
    }
}

#[test]
fn attacks_that_do_no_damage_get_no_tailwind() {
    for (id, e) in [
        (CardId::PC022Lechonk, vec![Colorless]),
        (CardId::C2048Sinistea, vec![Colorless]),
        (CardId::C2050Machop, vec![Fighting]),
        (CardId::PC006Cosmog, vec![Colorless]),
    ] {
        let mut g = game_of(
            0,
            vec![ready(id, &e), mon(CardId::C2041Togekiss)],
            vec![snorlax()],
        );
        swing(&mut g, 0, id, 0);
        assert_eq!(hp(&g, 1, 0), 150, "{id:?}");
    }
}

// Giant Bomb
#[test]
fn tools_discarded_before_damage_do_not_answer() {
    let mut g = game_of(
        0,
        vec![ready(CardId::B1127Hariyama, &[Fighting; 4])],
        vec![tool(snorlax(), CardId::C2084GiantBomb)],
    );
    swing(&mut g, 0, CardId::B1127Hariyama, 0);
    assert_eq!((hp(&g, 1, 0), hp(&g, 0, 0)), (20, 130));
}

#[test]
fn double_knock_out_at_the_last_point_ends_as_rocky_helmets() {
    let mut results = vec![];
    for (t, left) in [(CardId::C2084GiantBomb, 80), (CardId::A2148RockyHelmet, 20)] {
        let mut g = game_of(
            0,
            vec![
                ready(CardId::A1146MachampEx, &[Fighting; 3]).with_remaining_hp(left),
                bulbasaur(),
            ],
            vec![tool(bulbasaur(), t), bulbasaur()],
        );
        edit(&mut g, |s| s.points = [2, 1]);
        swing(&mut g, 0, CardId::A1146MachampEx, 0);
        let s = g.get_state_clone();
        results.push((s.points, s.winner));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], ([3, 3], Some(GameOutcome::Tie)));
}

#[test]
fn guts_holder_still_sets_the_bomb_off() {
    let mut g = game_of(
        0,
        vec![ready(CardId::A1146MachampEx, &[Fighting; 3])],
        vec![
            tool(mon(CardId::A3096Conkeldurr), CardId::C2084GiantBomb).with_remaining_hp(100),
            bulbasaur(),
        ],
    );
    let act_ = use_attack(CardId::A1146MachampEx);
    for (p, s) in forecast(&g.get_state_clone(), &act_) {
        assert_eq!(hp_in(&s, 0, 0), 100, "branch {p}");
    }
    swing(&mut g, 0, CardId::A1146MachampEx, 0);
    assert_eq!(hp(&g, 0, 0), 100);
}

#[test]
fn young_expeditioner_takes_a_130_hit_under_the_bombs_120() {
    for (card, left, attacker) in [(false, 20, 70), (true, 40, 150)] {
        let mut g = game_of(
            0,
            vec![tool(snorlax(), CardId::C2084GiantBomb)],
            vec![ready(CardId::C2066Kingambit, &[Darkness; 3])],
        );
        hand(&mut g, 0, &[CardId::C2087YoungExpeditioner]);
        if card {
            act(&mut g, play(0, CardId::C2087YoungExpeditioner));
        }
        end_turn(&mut g, 0);
        swing(&mut g, 1, CardId::C2066Kingambit, 0);
        assert_eq!((hp(&g, 0, 0), hp(&g, 1, 0)), (left, attacker));
        end_turn(&mut g, 1);
        assert!(g.get_state_clone().get_active(0).attached_tools.is_empty());
    }
}

#[test]
fn six_devilish_hands_on_one_pokemon_set_the_bomb_off() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2047Hoopa, &[Psychic; 3])],
        vec![tool(wailord(), CardId::C2084GiantBomb)],
    );
    swing(&mut g, 0, CardId::C2047Hoopa, 0);
    assert_eq!((hp(&g, 1, 0), hp(&g, 0, 0)), (130, 40));
}

#[test]
fn the_attacker_that_shuffled_itself_away_is_not_bombed() {
    for seed in 0..12 {
        let mut g = game_of(
            seed,
            vec![
                ready(CardId::B1a048Liepard, &[Darkness]),
                bulbasaur(),
                snorlax(),
            ],
            vec![tool(wailord(), CardId::C2084GiantBomb)],
        );
        hand(&mut g, 0, &[CardId::C2086Grimsley]);
        act(&mut g, play(0, CardId::C2086Grimsley));
        swing(&mut g, 0, CardId::B1a048Liepard, 0);
        let s = g.get_state_clone();
        assert!([190, 90].contains(&hp_in(&s, 1, 0)));
        assert_eq!(s.enumerate_in_play_pokemon(0).count(), 2);
        let mut left: Vec<u32> = s
            .enumerate_in_play_pokemon(0)
            .map(|(_, p)| p.get_remaining_hp())
            .collect();
        left.sort();
        assert_eq!(left, [70, 150]);
        assert_eq!(s.points, [0, 0]);
    }
}

#[test]
fn the_bomb_does_not_stay_armed_on_its_holder() {
    // 120 sets it off; the next turn's small hit on a holder of a new Bomb does not.
    let mut g = game_of(
        0,
        vec![ready(CardId::A1146MachampEx, &[Fighting; 3])],
        vec![tool(wailord(), CardId::C2084GiantBomb)],
    );
    swing(&mut g, 0, CardId::A1146MachampEx, 0);
    assert_eq!(hp(&g, 0, 0), 100);
    assert!(!serde_json::to_string(&g.get_state_clone())
        .unwrap()
        .contains("GiantBombSetOff"));
    end_turn(&mut g, 0);
    assert!(g.get_state_clone().get_active(1).attached_tools.is_empty());
}

// Sunken Temple
#[test]
fn destiny_burst_does_not_reach_a_benched_attacker_under_the_temple() {
    for temple in [false, true] {
        let mut g = game_of(
            0,
            vec![
                ready(CardId::C2029Pikachu, &[Lightning]),
                mon(CardId::C2031Chinchou),
            ],
            vec![
                mon(CardId::B4a020TeamRocketsElectrode).with_remaining_hp(20),
                bulbasaur(),
            ],
        );
        if temple {
            stadium(&mut g, CardId::C2088SunkenTemple);
        }
        swing(&mut g, 0, CardId::C2029Pikachu, 0);
        assert_eq!(count(&g, 1), 1);
        assert_eq!(count(&g, 0), if temple { 2 } else { 1 });
        assert_eq!(points(&g), [1, if temple { 0 } else { 1 }]);
    }
}

#[test]
fn random_and_chosen_bench_hits_do_nothing_under_the_temple() {
    for seed in 0..12 {
        for (id, e) in [
            (CardId::C2047Hoopa, vec![Psychic; 3]),
            (CardId::C2075Dragapult, vec![Fire, Psychic, Psychic]),
            (CardId::C2003Bellossom, vec![Grass, Grass]),
            (CardId::C2022Lapras, vec![Water, Water]),
        ] {
            let mut g = game_of(
                seed,
                vec![ready(id, &e)],
                vec![wailord(), snorlax(), snorlax()],
            );
            stadium(&mut g, CardId::C2088SunkenTemple);
            swing(&mut g, 0, id, 0);
            assert_eq!((hp(&g, 1, 1), hp(&g, 1, 2)), (150, 150), "{id:?}");
        }
    }
}

#[test]
fn alluring_fireball_hits_the_new_active_under_the_temple() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2013Braixen, &[Fire, Fire])],
        vec![wailord(), bulbasaur()],
    );
    stadium(&mut g, CardId::C2088SunkenTemple);
    swing(&mut g, 0, CardId::C2013Braixen, 0);
    assert_eq!(g.get_state_clone().get_active(1).get_name(), "Bulbasaur");
    assert_eq!((hp(&g, 1, 0), hp(&g, 1, 1)), (10, 250));
}

// copied Supporters
fn penny_game(seed: u64, ours: Vec<PlayedCard>, supporter: CardId) -> Game<'static> {
    let mut g = game_of(seed, ours, vec![wailord(), bulbasaur()]);
    edit(&mut g, |s| {
        s.hands[0] = cards(&[CardId::A3b069Penny]);
        s.decks[1].cards = cards(&[supporter]);
        s.decks[0].cards = cards(&[
            CardId::A1094Pikachu,
            CardId::A1094Pikachu,
            CardId::A1001Bulbasaur,
        ]);
    });
    g
}

#[test]
fn penny_copies_grimsley() {
    let slash = use_attack(CardId::A1a052Liepard);
    for gold in [false, true] {
        let mut ours = vec![ready(CardId::A1a052Liepard, &[Darkness])];
        if gold {
            ours.push(mon(CardId::B4a051Gholdengo));
        }
        let g = penny_game(0, ours.clone(), CardId::C2086Grimsley);
        let b = forecast(&g.get_state_clone(), &play(0, CardId::A3b069Penny));
        if !gold {
            let p: f64 = b
                .iter()
                .filter(|(_, s)| forecast(s, &slash)[0].1.get_active(1).get_remaining_hp() == 110)
                .map(|x| x.0)
                .sum();
            assert_close(p, 0.5, "heads");
        }
        for seed in 0..10 {
            let mut g = penny_game(seed, ours.clone(), CardId::C2086Grimsley);
            act(&mut g, play(0, CardId::A3b069Penny));
            g.play_until_stable();
            assert_eq!(g.get_state_clone().decks[1].cards.len(), 1);
            swing(&mut g, 0, CardId::A1a052Liepard, 0);
            assert!([210, 110].contains(&hp(&g, 1, 0)));
        }
    }
}

#[test]
fn penny_and_portrait_copy_canari_from_our_own_deck() {
    let mut g = penny_game(0, vec![bulbasaur()], CardId::C2085Canari);
    act(&mut g, play(0, CardId::A3b069Penny));
    g.play_until_stable();
    let s = g.get_state_clone();
    assert_eq!(s.hands[0], cards(&[CardId::A1094Pikachu; 2]));
    assert_eq!((s.decks[0].cards.len(), s.decks[1].cards.len()), (1, 1));
    for empty in [false, true] {
        let mut g = penny_game(0, vec![mon(CardId::B2130Smeargle)], CardId::C2085Canari);
        hand(&mut g, 1, &[CardId::C2085Canari]);
        if empty {
            edit(&mut g, |s| s.decks[0].cards.clear());
        }
        act(&mut g, use_ability(0, 0));
        g.play_until_stable();
        let s = g.get_state_clone();
        assert_eq!(s.hands[0].len(), if empty { 1 } else { 3 });
        assert_eq!(s.hands[1].len(), 1);
    }
}

#[test]
fn portrait_copies_young_expeditioner_for_our_side() {
    let mut g = game_of(
        0,
        vec![mon(CardId::B2130Smeargle)],
        vec![
            ready(CardId::C2051Machoke, &[Fighting; 3]).with_remaining_hp(50),
            bulbasaur(),
        ],
    );
    hand(&mut g, 1, &[CardId::C2087YoungExpeditioner]);
    act(&mut g, use_ability(0, 0));
    g.play_until_stable();
    edit(&mut g, |s| s.in_play_pokemon[0][0] = Some(snorlax()));
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::C2051Machoke, 0);
    assert_eq!(hp(&g, 0, 0), 150 - (70 + 20 - 20));
}

#[test]
fn penny_copies_alder_and_only_colorless_is_cut() {
    for (id, e, usable) in [
        (CardId::A1a014Volcarona, vec![Fire, Fire], true),
        (CardId::A1a014Volcarona, vec![Fire], false),
        (CardId::PC019Volcarona, vec![Fire, Fire], true),
        (CardId::PC019Volcarona, vec![Fire, Water], false),
        (CardId::C2011Volcarona, vec![], true),
        (CardId::A4150Bouffalant, vec![Water], true),
        (CardId::A4150Bouffalant, vec![], false),
        (CardId::PC021Bouffalant, vec![], true),
        (CardId::A1211Snorlax, vec![Water; 2], false),
    ] {
        let mut g = penny_game(0, vec![ready(id, &e)], CardId::PC023Alder);
        act(&mut g, play(0, CardId::A3b069Penny));
        g.play_until_stable();
        assert_eq!(
            is_offered(&g.get_state_clone(), &use_attack(id)),
            usable,
            "{id:?} {e:?}"
        );
    }
}

// the rest
#[test]
fn young_expeditioner_comes_off_after_weakness_and_not_for_swift() {
    for (field, id, e, left) in [
        (
            true,
            CardId::C2051Machoke,
            vec![Fighting; 3],
            150 - (140 - 20),
        ),
        (
            false,
            CardId::C2051Machoke,
            vec![Fighting; 3],
            150 - (90 - 20),
        ),
        (false, CardId::B2002Ledian, vec![Grass], 150 - 40),
    ] {
        let mut g = game_of(0, vec![snorlax()], vec![ready(id, &e)]);
        hand(&mut g, 0, &[CardId::C2087YoungExpeditioner]);
        if field {
            stadium(&mut g, CardId::B3155BoundedField);
        }
        act(&mut g, play(0, CardId::C2087YoungExpeditioner));
        end_turn(&mut g, 0);
        swing(&mut g, 1, id, 0);
        assert_eq!(hp(&g, 0, 0), left, "{id:?}");
    }
}

#[test]
fn memory_light_kingambit_uses_bisharps_strike_and_then_neither() {
    let mut k = tool(
        ready(CardId::C2066Kingambit, &[Darkness, Darkness]),
        CardId::A4a068MemoryLight,
    );
    k.cards_behind = cards(&[CardId::C2064Pawniard, CardId::C2065Bisharp]);
    let mut g = game_of(0, vec![k], vec![wailord()]);
    act(&mut g, use_attack(CardId::C2065Bisharp));
    g.play_until_stable();
    assert_eq!(hp(&g, 1, 0), 160);
    end_turn(&mut g, 0);
    end_turn(&mut g, 1);
    edit(&mut g, |s| {
        s.in_play_pokemon[0][0].as_mut().unwrap().attached_energy = vec![Darkness; 3]
    });
    let s = g.get_state_clone();
    assert!(!is_offered(&s, &use_attack(CardId::C2065Bisharp)));
    assert!(!is_offered(&s, &use_attack(CardId::C2066Kingambit)));
    assert!(is_offered(&s, &use_attack(CardId::C2064Pawniard)));
}

#[test]
fn perrserkers_coins_with_will_and_against_clear_veil() {
    for veil in [false, true] {
        let mut target = ready(CardId::B4037WailordEx, &[Water; 3]);
        if veil {
            target = tool(target, CardId::B4149ClearVeil);
        }
        let mut g = game_of(
            0,
            vec![ready(CardId::C2070GalarianPerrserkerEx, &[Metal, Metal])],
            vec![target],
        );
        hand(&mut g, 0, &[CardId::A4156Will]);
        act(&mut g, play(0, CardId::A4156Will));
        let b = forecast(
            &g.get_state_clone(),
            &use_attack(CardId::C2070GalarianPerrserkerEx),
        );
        let with = |n: usize| chance(&b, |s| s.get_active(1).attached_energy.len() == n);
        if veil {
            assert_close(with(3), 1.0, "veil");
        } else {
            assert_close(with(2), 0.5, "one");
            assert_close(with(1), 0.5, "two");
        }
    }
}

#[test]
fn noxious_acid_and_nihilego() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::PC017MegaVictreebelEx, &[Grass, Grass]),
            mon(CardId::A3a042Nihilego),
        ],
        vec![wailord()],
    );
    swing(&mut g, 0, CardId::PC017MegaVictreebelEx, 0);
    assert_eq!(hp(&g, 1, 0), 170);
    end_turn(&mut g, 0);
    assert_eq!(hp(&g, 1, 0), 130);
}

#[test]
fn mega_delphox_hits_a_psychic_weakness_once() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2014MegaDelphoxEx, &[Fire, Fire, Fire])],
        vec![mon(CardId::C2052Machamp)],
    );
    stadium(&mut g, CardId::B3155BoundedField); // a Mega keeps +20
    attack(&mut g, CardId::C2014MegaDelphoxEx);
    let s = g.get_state_clone();
    assert_eq!(s.get_active(1).get_remaining_hp(), 20);
    assert!(s.get_active(1).is_burned() && s.get_active(1).is_confused());
}

#[test]
fn dual_draw_with_empty_and_full_sides_then_no_deck_out_loss() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2048Sinistea, &[Colorless])],
        vec![wailord()],
    );
    edit(&mut g, |s| {
        s.hands[0] = vec![get_card_by_enum(CardId::A1001Bulbasaur); 10];
        s.decks[0].cards = cards(&[CardId::A1094Pikachu]);
        s.decks[1].cards = cards(&[CardId::A1094Pikachu]);
    });
    swing(&mut g, 0, CardId::C2048Sinistea, 0);
    let s = g.get_state_clone();
    assert_eq!((s.hands[0].len(), s.decks[0].cards.len()), (10, 1));
    assert_eq!((s.hands[1].len(), s.decks[1].cards.len()), (1, 0));
    end_turn(&mut g, 0);
    end_turn(&mut g, 1);
    assert_eq!(g.get_state_clone().winner, None);
}

#[test]
fn seal_in_clay_keeps_elesas_tools_in_hand_until_claydol_is_gone() {
    let mut g = game_of(
        0,
        vec![
            tool(bulbasaur(), CardId::C2084GiantBomb),
            mon(CardId::C2056Claydol),
        ],
        vec![tool(wailord(), CardId::A2147GiantCape)],
    );
    hand(&mut g, 0, &[CardId::B3b066Elesa]);
    act(&mut g, play(0, CardId::B3b066Elesa));
    g.play_until_stable();
    let bomb = play(0, CardId::C2084GiantBomb);
    assert_eq!(g.get_state_clone().hands[0].len(), 1);
    assert!(!is_offered(&g.get_state_clone(), &bomb));
    edit(&mut g, |s| s.in_play_pokemon[0][1] = None);
    assert!(is_offered(&g.get_state_clone(), &bomb));
}

#[test]
fn scent_of_everything_kinds_of_cards() {
    // Any kind of card comes back, each copy equally likely.
    let mut g = game_of(
        0,
        vec![ready(CardId::PC022Lechonk, &[Colorless])],
        vec![wailord()],
    );
    edit(&mut g, |s| {
        s.discard_piles[0] = cards(&[
            CardId::A1216HelixFossil,
            CardId::C2084GiantBomb,
            CardId::C2088SunkenTemple,
            CardId::A1094Pikachu,
            CardId::A1094Pikachu,
        ]);
        s.hands[0] = vec![get_card_by_enum(CardId::A1001Bulbasaur); 9];
    });
    let b = forecast(&g.get_state_clone(), &use_attack(CardId::PC022Lechonk));
    let got = |id: CardId| {
        chance(&b, |s| {
            s.hands[0].len() == 10 && s.hands[0][9] == get_card_by_enum(id)
        })
    };
    assert_close(got(CardId::A1094Pikachu), 0.2, "two copies");
    assert_close(got(CardId::C2088SunkenTemple), 0.1, "one copy");
}

#[test]
fn poison_of_the_attacker_and_chop_owner_order() {
    // Machamp's own Poisoned opponent is Knocked Out at the Checkup after player 1's turn: player 0 scores.
    let mut g = after_chop(None, vec![bulbasaur(), wailord()]);
    edit(&mut g, |s| {
        s.in_play_pokemon[1][0] = Some(bulbasaur().with_remaining_hp(10));
        s.apply_status_condition(1, 0, StatusCondition::Poisoned);
    });
    let before = points(&g);
    end_turn(&mut g, 1);
    assert_eq!(points(&g)[0], before[0] + 1);
}

fn icicles(temple: bool, target: usize) -> Game<'static> {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::B2a037ChienPaoEx, &[Water; 3]),
            mon(CardId::C2041Togekiss),
        ],
        vec![
            tool(wailord(), CardId::C2084GiantBomb),
            tool(mon(CardId::C2024Wailord), CardId::C2084GiantBomb),
        ],
    );
    if temple {
        stadium(&mut g, CardId::C2088SunkenTemple);
    }
    act(
        &mut g,
        action_of(0, attack_action(CardId::B2a037ChienPaoEx, 1)),
    );
    let offered = choices(&g);
    let pick = offered
        .iter()
        .find(|a| matches!(&a.action, SimpleAction::ApplyDamage { targets, .. } if targets.iter().any(|t| (t.1, t.2) == (1, target))))
        .unwrap_or_else(|| panic!("{offered:?}"))
        .clone();
    g.apply_action(&pick);
    g.play_until_stable();
    g
}

/// A chosen target: +30 and the Bomb on the Active only; the Temple stops the Bench hit.
#[test]
fn chosen_target_attacks() {
    let g = icicles(false, 0);
    assert_eq!((hp(&g, 1, 0), hp(&g, 0, 0)), (250 - 160, 130 - 80));
    let g = icicles(false, 1);
    assert_eq!((hp(&g, 1, 1), hp(&g, 0, 0)), (200 - 130, 130));
    let g = icicles(true, 1);
    assert_eq!((hp(&g, 1, 1), hp(&g, 0, 0)), (200, 130));
}

/// Cursed Prose's 90 comes at the end of player 0's turn, which the Chop of that turn does not cover.
#[test]
fn cursed_prose_at_the_end_of_the_chops_own_turn_scores() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::C2052Machamp, &[Fighting; 4]).with_remaining_hp(90),
            bulbasaur(),
        ],
        vec![ready(CardId::A4a033Mismagius, &[Psychic]), wailord()],
    );
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::A4a033Mismagius, 0);
    end_turn(&mut g, 1);
    swing(&mut g, 0, CardId::C2052Machamp, 0);
    assert_eq!(points(&g), [1, 0]);
    end_turn(&mut g, 0);
    assert_eq!(points(&g), [1, 1]);
}

#[test]
fn prevented_damage_sets_no_bomb_off() {
    for id in [CardId::B2073MimikyuEx, CardId::A3066Oricorio] {
        let mut g = game_of(
            0,
            vec![ready(CardId::A1146MachampEx, &[Fighting; 3])],
            vec![tool(mon(id), CardId::C2084GiantBomb)],
        );
        let full = hp(&g, 1, 0);
        swing(&mut g, 0, CardId::A1146MachampEx, 0);
        assert_eq!((hp(&g, 1, 0), hp(&g, 0, 0)), (full, 180), "{id:?}");
    }
}

/// Jolteon ex's Electromagnetic Wall is an Ability: the Temple stops it on the Bench.
#[test]
fn bratty_bubble_into_electromagnetic_wall() {
    for (temple, left) in [(false, 50), (true, 70)] {
        let mut g = game_of(
            0,
            vec![ready(CardId::C2025PiplupEx, &[Water]), bulbasaur()],
            vec![mon(CardId::B1081JolteonEx)],
        );
        if temple {
            stadium(&mut g, CardId::C2088SunkenTemple);
        }
        swing(&mut g, 0, CardId::C2025PiplupEx, 0);
        assert_eq!(energy(&g, 0, 1), [Water]);
        assert_eq!(hp(&g, 0, 1), left);
    }
}

#[test]
fn a_blocked_chop_leaves_no_effect() {
    let mut g = game_of(
        0,
        vec![ready(CardId::C2052Machamp, &[Fighting; 4])],
        vec![ready(CardId::C2068Dragalge, &[Darkness])],
    );
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::C2068Dragalge, 0);
    end_turn(&mut g, 1);
    let b = forecast(&g.get_state_clone(), &use_attack(CardId::C2052Machamp));
    let no_points = |s: &State| serde_json::to_string(s).unwrap().contains("NoPoints");
    assert_close(chance(&b, no_points), 0.5, "the block coin");
    assert_close(
        chance(&b, |s| no_points(s) == (s.points[0] == 1)),
        1.0,
        "together",
    );
}

#[test]
fn will_then_portrait_copying_grimsley_is_heads() {
    let mut g = game_of(0, vec![mon(CardId::B2130Smeargle)], vec![wailord()]);
    hand(&mut g, 0, &[CardId::A4156Will]);
    hand(&mut g, 1, &[CardId::C2086Grimsley]);
    act(&mut g, play(0, CardId::A4156Will));
    let b = forecast(&g.get_state_clone(), &use_ability(0, 0));
    assert_close(
        chance(&b, |s| {
            serde_json::to_string(s)
                .unwrap()
                .contains("IncreasedDamageForSpecificPokemon")
        }),
        1.0,
        "heads",
    );
}

#[test]
fn time_recall_gives_machamp_machops_training() {
    let mut m = ready(CardId::C2052Machamp, &[Fighting]);
    m.cards_behind = cards(&[CardId::C2050Machop, CardId::C2051Machoke]);
    let mut g = game_of(0, vec![m, mon(CardId::B3004Celebi)], vec![wailord()]);
    act(&mut g, use_attack(CardId::C2050Machop));
    g.play_until_stable();
    assert_eq!(energy(&g, 0, 0), [Fighting, Fighting]);
}

#[test]
fn stinging_scales_knocks_out_a_damaged_fossil_for_a_point() {
    let mut g = game_of(
        0,
        vec![mon(CardId::C2005Venomoth)],
        vec![
            wailord(),
            mon(CardId::A1216HelixFossil).with_remaining_hp(10),
        ],
    );
    act(&mut g, use_ability(0, 0));
    g.play_until_stable();
    assert_eq!((points(&g), hp(&g, 1, 0)), ([1, 0], 250));
}

#[test]
fn giant_bomb_and_rocky_helmet_after_a_self_switch_with_a_poncho() {
    // Tool damage is neither an attack's nor an Ability's: it reaches the attacker on the Bench.
    let mut g = game_of(
        0,
        vec![
            tool(
                ready(CardId::C2029Pikachu, &[Lightning]),
                CardId::B2147ProtectivePoncho,
            ),
            mon(CardId::C2031Chinchou),
        ],
        vec![tool(wailord(), CardId::A2148RockyHelmet)],
    );
    stadium(&mut g, CardId::C2088SunkenTemple);
    swing(&mut g, 0, CardId::C2029Pikachu, 0);
    assert_eq!(hp(&g, 0, 1), 40);
}

/// The first punch (80 + 60) Knocks Out a Bomb holder; the second (40 + 60) hits the new Active.
#[test]
fn kangaskhans_first_punch_sets_the_bomb_off_once() {
    let mut g = game_of(
        0,
        vec![
            ready(CardId::B2127MegaKangaskhanEx, &[Colorless; 3]),
            mon(CardId::C2041Togekiss),
            mon(CardId::C2041Togekiss),
        ],
        vec![tool(bulbasaur(), CardId::C2084GiantBomb), snorlax()],
    );
    swing(&mut g, 0, CardId::B2127MegaKangaskhanEx, 0);
    assert_eq!((hp(&g, 0, 0), hp(&g, 1, 0), points(&g)), (100, 50, [1, 0]));
}

#[test]
fn a_bomb_that_knocks_kangaskhan_out_goes_as_rocky_helmets() {
    let mut seen = vec![];
    for (t, left) in [(CardId::C2084GiantBomb, 80), (CardId::A2148RockyHelmet, 20)] {
        let mut g = game_of(
            0,
            vec![
                ready(CardId::B2127MegaKangaskhanEx, &[Colorless; 3]).with_remaining_hp(left),
                mon(CardId::C2041Togekiss),
                mon(CardId::C2041Togekiss),
            ],
            vec![tool(bulbasaur(), t), snorlax()],
        );
        swing(&mut g, 0, CardId::B2127MegaKangaskhanEx, 0);
        let s = g.get_state_clone();
        seen.push((s.points, s.winner, count(&g, 0), count(&g, 1), hp(&g, 1, 0)));
    }
    assert_eq!(seen[0], seen[1], "{seen:?}");
}

/// Played and copied the same turn: "Several reductions on one Pokémon add up" (rules/02 section 1).
#[test]
fn two_young_expeditioners_and_two_alders_add_up() {
    let mut g = game_of(
        0,
        vec![mon(CardId::B2130Smeargle)],
        vec![ready(CardId::C2051Machoke, &[Fighting; 3]), bulbasaur()],
    );
    hand(&mut g, 0, &[CardId::C2087YoungExpeditioner]);
    hand(&mut g, 1, &[CardId::C2087YoungExpeditioner]);
    act(&mut g, use_ability(0, 0));
    g.play_until_stable();
    act(&mut g, play(0, CardId::C2087YoungExpeditioner));
    edit(&mut g, |s| s.in_play_pokemon[0][0] = Some(snorlax()));
    end_turn(&mut g, 0);
    swing(&mut g, 1, CardId::C2051Machoke, 0);
    assert_eq!(hp(&g, 0, 0), 150 - (90 - 40));

    let mut g = game_of(0, vec![mon(CardId::B2130Smeargle)], vec![wailord()]);
    hand(&mut g, 0, &[CardId::PC023Alder]);
    hand(&mut g, 1, &[CardId::PC023Alder]);
    act(&mut g, use_ability(0, 0));
    g.play_until_stable();
    act(&mut g, play(0, CardId::PC023Alder));
    edit(&mut g, |s| {
        s.in_play_pokemon[0][0] = Some(mon(CardId::A4150Bouffalant))
    });
    assert!(is_offered(
        &g.get_state_clone(),
        &use_attack(CardId::A4150Bouffalant)
    ));
}

/// Two Claydol, one leaves: the other still seals; an opponent's Claydol seals our hand too.
#[test]
fn each_claydol_seals_both_hands() {
    for theirs in [false, true] {
        let (ours, opp) = if theirs {
            (
                vec![snorlax()],
                vec![
                    wailord(),
                    mon(CardId::C2056Claydol),
                    mon(CardId::C2056Claydol),
                ],
            )
        } else {
            (
                vec![
                    snorlax(),
                    mon(CardId::C2056Claydol),
                    mon(CardId::C2056Claydol),
                ],
                vec![wailord()],
            )
        };
        let mut g = game_of(0, ours, opp);
        hand(&mut g, 0, &[CardId::C2084GiantBomb]);
        let bomb = play(0, CardId::C2084GiantBomb);
        for left in [2, 1, 0] {
            assert_eq!(
                is_offered(&g.get_state_clone(), &bomb),
                left == 0,
                "theirs {theirs} left {left}"
            );
            edit(&mut g, |s| {
                if left > 0 {
                    s.in_play_pokemon[usize::from(theirs)][left] = None
                }
            });
        }
    }
}
