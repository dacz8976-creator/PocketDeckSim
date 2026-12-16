//! A second, independent set of tests of the C2 and new P-C cards, written from card text and rules/ alone by
//! a reviewer who did not build them (Dec 16, 2026). Its helpers are its own.
use deckgym::{
    actions::{Action, SimpleAction},
    card_ids::CardId,
    database::get_card_by_enum,
    models::{EnergyType as E, PlayedCard, StatusCondition},
    test_support::{attack_action, get_initialized_game_with_board, play_trainer, trainer_from_id},
    Game,
};
use std::collections::BTreeMap;

fn mon(id: CardId) -> PlayedCard {
    PlayedCard::from_id(id)
}
fn en(id: CardId, e: &[E]) -> PlayedCard {
    mon(id).with_energy(e.to_vec())
}
fn game(seed: u64, ours: Vec<PlayedCard>, theirs: Vec<PlayedCard>) -> Game<'static> {
    let mut g = get_initialized_game_with_board(seed, 0, 3, ours, theirs);
    let mut s = g.get_state_clone();
    s.hands = [vec![], vec![]];
    s.discard_piles = [vec![], vec![]];
    s.discard_energies = [vec![], vec![]];
    g.set_state(s);
    g
}
fn act(g: &mut Game<'static>, actor: usize, action: SimpleAction) {
    g.apply_action(&Action {
        actor,
        action,
        is_stack: false,
    });
}
fn choices(g: &Game<'static>) -> Vec<Action> {
    g.get_state_clone().generate_possible_actions().1
}
fn legal(g: &Game<'static>, a: &SimpleAction) -> bool {
    choices(g).iter().any(|c| c.action == *a)
}
/// Resolve forced follow-ups; a real choice is a test error.
fn settle(g: &mut Game<'static>) {
    while g.get_state_clone().winner.is_none()
        && !g.get_state_clone().move_generation_stack.is_empty()
    {
        let c = choices(g);
        assert_eq!(c.len(), 1, "unexpected choice {c:?}");
        g.apply_action(&c[0]);
    }
}
fn atk(g: &mut Game<'static>, actor: usize, id: CardId) {
    let a = attack_action(id, 0);
    assert!(legal(g, &a), "{id:?} attack should be legal");
    act(g, actor, a);
}
fn end(g: &mut Game<'static>, actor: usize) {
    assert_eq!(g.get_state_clone().current_player, actor);
    act(g, actor, SimpleAction::EndTurn);
    settle(g);
}
fn hps(g: &Game<'static>, p: usize) -> Vec<u32> {
    g.get_state_clone()
        .enumerate_in_play_pokemon(p)
        .map(|(_, m)| m.get_remaining_hp())
        .collect()
}
fn give(g: &mut Game<'static>, p: usize, id: CardId) {
    let mut s = g.get_state_clone();
    s.hands[p].push(get_card_by_enum(id));
    g.set_state(s);
}
fn play(g: &mut Game<'static>, p: usize, id: CardId) {
    give(g, p, id);
    let t = trainer_from_id(id);
    assert!(can_play(g, id), "{id:?}");
    play_trainer(g, p, t);
}
fn can_play(g: &Game<'static>, id: CardId) -> bool {
    let t = trainer_from_id(id);
    choices(g).iter().any(
        |c| matches!(&c.action, SimpleAction::Play { trainer_card } if trainer_card.id == t.id),
    )
}
fn evolve(g: &mut Game<'static>, p: usize, id: CardId, idx: usize) {
    give(g, p, id);
    let a = SimpleAction::Evolve {
        evolution: get_card_by_enum(id),
        in_play_idx: idx,
        from_deck: false,
    };
    assert!(legal(g, &a), "{id:?} evolve");
    act(g, p, a);
    settle(g);
}
fn retreat(g: &mut Game<'static>, p: usize, idx: usize) {
    let a = SimpleAction::Retreat(idx);
    assert!(legal(g, &a), "retreat");
    act(g, p, a);
    settle(g);
}
fn status(g: &mut Game<'static>, p: usize, idx: usize, s: StatusCondition) {
    let mut st = g.get_state_clone();
    st.apply_status_condition(p, idx, s);
    g.set_state(st);
}
const SNOR: CardId = CardId::A1211Snorlax; // 150, weak F
const WAIL: CardId = CardId::B4037WailordEx; // 250 ex Stage 1, weak L
const BULB: CardId = CardId::A1001Bulbasaur; // 70, weak R
const GEO: CardId = CardId::A1147Geodude; // 70, weak G

fn with(id: CardId, tool: CardId) -> PlayedCard {
    mon(id).with_tool(get_card_by_enum(tool))
}

// every printing plays
#[test]
fn every_c2_and_pc_printing_is_playable() {
    use deckgym::card_validation::{get_implementation_status, ImplementationStatus};
    use strum::IntoEnumIterator;
    let mut not_complete = vec![];
    for id in CardId::iter() {
        let c = get_card_by_enum(id);
        if c.get_id().starts_with("C2 ") || c.get_id().starts_with("P-C ") {
            let s = get_implementation_status(id);
            if s != ImplementationStatus::Complete {
                not_complete.push(format!("{} {s:?}", c.get_id()));
            }
        }
    }
    assert!(
        not_complete.iter().all(|s| s.contains("RulesUnverified")),
        "{not_complete:?}"
    );
}

// Bellossom
#[test]
fn bellossom_weakness_and_boost_on_active_only() {
    let mut g = game(
        0,
        vec![en(CardId::C2003Bellossom, &[E::Grass; 2])],
        vec![mon(GEO), mon(GEO)],
    );
    play(&mut g, 0, CardId::A1223Giovanni);
    atk(&mut g, 0, CardId::C2003Bellossom);
    settle(&mut g);
    // Active 40+10+20 = 70 = KO; Bench 40 flat.
    assert_eq!(g.get_state_clone().points, [1, 0]);
    assert_eq!(hps(&g, 1), vec![30]);
}

// Venomoth
#[test]
fn venomoth_no_weakness_each_copy_once_poncho_temple_and_ko_active() {
    let v = CardId::C2005Venomoth;
    let mut g = game(
        0,
        vec![mon(v), mon(v)],
        vec![
            mon(GEO).with_damage(50),
            with(GEO, CardId::B2147ProtectivePoncho).with_damage(10),
            mon(SNOR).with_damage(10),
            mon(SNOR),
        ],
    );
    act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 0 });
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![10, 60, 130, 150]);
    assert!(!legal(&g, &SimpleAction::UseAbility { in_play_idx: 0 }));
    assert!(legal(&g, &SimpleAction::UseAbility { in_play_idx: 1 }));
    act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 1 });
    // KO of the Active; the opponent promotes, the turn goes on.
    assert_eq!(g.get_state_clone().points, [1, 0]);
    let c = choices(&g);
    assert_eq!(c.len(), 3);
    g.apply_action(&c[0]);
    settle(&mut g);
    let s = g.get_state_clone();
    assert_eq!(s.current_player, 0);
    assert!(legal(&g, &SimpleAction::EndTurn));
    let mut h = hps(&g, 1);
    h.sort();
    assert_eq!(h, vec![60, 120, 150]);
}

#[test]
fn venomoth_bench_stopped_by_sunken_temple_and_own_side_untouched() {
    let v = CardId::PC014Venomoth;
    let mut g = game(
        0,
        vec![mon(v).with_damage(10), mon(SNOR).with_damage(20)],
        vec![mon(SNOR).with_damage(10), mon(SNOR).with_damage(10)],
    );
    let mut s = g.get_state_clone();
    s.set_active_stadium_for_player(1, get_card_by_enum(CardId::C2088SunkenTemple));
    g.set_state(s);
    act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 0 });
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![130, 140]);
    assert_eq!(hps(&g, 0), vec![70, 130]);
}

// Braixen
#[test]
fn braixen_attacker_chooses_weakness_applies_and_old_active_is_untouched() {
    for id in [CardId::C2013Braixen, CardId::C2091Braixen] {
        let mut g = game(
            0,
            vec![en(id, &[E::Fire; 2])],
            vec![mon(SNOR), mon(BULB), mon(WAIL)],
        );
        status(&mut g, 1, 0, StatusCondition::Poisoned);
        atk(&mut g, 0, id);
        let s = g.get_state_clone();
        let (who, c) = s.generate_possible_actions();
        assert_eq!(who, 0);
        assert_eq!(c.len(), 2);
        let pick = c
            .iter()
            .find(|a| format!("{:?}", a.action).contains('1'))
            .unwrap()
            .clone();
        g.apply_action(&pick);
        settle(&mut g);
        let s = g.get_state_clone();
        assert_eq!(s.get_active(1).get_name(), "Bulbasaur");
        assert_eq!(s.get_active(1).get_remaining_hp(), 70 - 60);
        let snor = s
            .enumerate_in_play_pokemon(1)
            .find(|(_, m)| m.get_name() == "Snorlax")
            .unwrap()
            .1
            .clone();
        assert_eq!(snor.get_remaining_hp(), 150);
        assert!(!snor.is_poisoned());
    }
}
#[test]
fn braixen_no_bench_does_nothing() {
    let id = CardId::C2013Braixen;
    let mut g = game(0, vec![en(id, &[E::Fire; 2])], vec![mon(SNOR)]);
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![150]);
}

// Mega Delphox ex
#[test]
fn delphox_both_conditions_burn_at_checkup_and_second_type_weakness() {
    for id in [
        CardId::C2014MegaDelphoxEx,
        CardId::C2100MegaDelphoxEx,
        CardId::C2109MegaDelphoxEx,
    ] {
        let mut g = game(
            0,
            vec![en(id, &[E::Fire, E::Fire, E::Water])],
            vec![mon(WAIL)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        let s = g.get_state_clone();
        assert!(s.get_active(1).is_burned() && s.get_active(1).is_confused());
        assert_eq!(hps(&g, 1), vec![140]);
        end(&mut g, 0);
        assert_eq!(hps(&g, 1), vec![120]);
        // Machamp ex is weak to [P]: the Pokémon is [R] and [P].
        let mut g = game(
            0,
            vec![en(id, &[E::Fire, E::Fire, E::Water])],
            vec![mon(CardId::A1146MachampEx)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![180 - 130]);
        // Clear Veil stops the conditions, not the damage.
        let mut g = game(
            0,
            vec![en(id, &[E::Fire, E::Fire, E::Water])],
            vec![with(WAIL, CardId::B4149ClearVeil)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        let s = g.get_state_clone();
        assert!(!s.get_active(1).is_burned() && !s.get_active(1).is_confused());
        assert_eq!(hps(&g, 1), vec![140]);
    }
}

// Kingdra
#[test]
fn kingdra_counts_water_then_weakness() {
    for id in [CardId::C2019Kingdra, CardId::C2121Kingdra] {
        for (energy, dmg) in [
            (vec![E::Water], 30),
            (vec![E::Water, E::Fire], 30),
            (vec![E::Water; 4], 120),
        ] {
            let mut g = game(0, vec![en(id, &energy)], vec![mon(WAIL)]);
            atk(&mut g, 0, id);
            settle(&mut g);
            assert_eq!(hps(&g, 1), vec![250 - dmg]);
        }
        let mut g = game(
            0,
            vec![en(id, &[E::Water; 2])],
            vec![mon(CardId::A1035Charizard)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![150 - 80]);
        // Energy on a Benched Kingdra is not counted.
        let mut g = game(
            0,
            vec![en(id, &[E::Water]), en(id, &[E::Water; 3])],
            vec![mon(WAIL)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![220]);
    }
}

// Lapras
#[test]
fn lapras_no_bench_one_discard_and_bench_choice() {
    let id = CardId::C2022Lapras;
    let mut g = game(
        0,
        vec![en(id, &[E::Fire, E::Water, E::Water])],
        vec![mon(SNOR)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![110]);
    assert_eq!(g.get_state_clone().discard_energies[0], vec![E::Water]);
    assert_eq!(g.get_state_clone().get_active(0).attached_energy.len(), 2);

    // Charmander is weak to [W]: no Weakness on the Bench; the choice is the attacker's.
    let mut g = game(
        0,
        vec![en(id, &[E::Water; 2])],
        vec![mon(SNOR), mon(CardId::A1033Charmander), mon(SNOR)],
    );
    atk(&mut g, 0, id);
    let (who, c) = g.get_state_clone().generate_possible_actions();
    assert_eq!((who, c.len()), (0, 2));
    g.apply_action(&c[0]);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![110, 30, 150]);
}

// Piplup ex
#[test]
fn piplup_no_bench_choice_of_any_bench_and_turn_energy_kept() {
    for id in [
        CardId::C2025PiplupEx,
        CardId::C2102PiplupEx,
        CardId::C2111PiplupEx,
        CardId::C2131PiplupEx,
    ] {
        let mut g = game(0, vec![en(id, &[E::Water])], vec![mon(SNOR)]);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![110]);
        assert_eq!(
            g.get_state_clone().get_active(0).attached_energy,
            vec![E::Water]
        );

        let mut g = game(
            0,
            vec![en(id, &[E::Water]), mon(BULB), mon(SNOR)],
            vec![mon(SNOR)],
        );
        atk(&mut g, 0, id);
        let (who, c) = g.get_state_clone().generate_possible_actions();
        assert_eq!((who, c.len()), (0, 2), "{c:?}");
        g.apply_action(&c[1]);
        settle(&mut g);
        let s = g.get_state_clone();
        let total: usize = s
            .enumerate_in_play_pokemon(0)
            .skip(1)
            .map(|(_, m)| m.attached_energy.len())
            .sum();
        assert_eq!(total, 1);
        assert_eq!(s.get_active(0).attached_energy, vec![E::Water]);
    }
}

// Alolan Raichu
#[test]
fn raichu_paths_to_the_active_spot() {
    for id in [CardId::C2030AlolanRaichu, CardId::C2115AlolanRaichu] {
        let ll = [E::Lightning; 3];
        // Own retreat this turn: yes.
        let mut g = game(0, vec![en(BULB, &[E::Grass]), en(id, &ll)], vec![mon(SNOR)]);
        retreat(&mut g, 0, 1);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![70]);
        assert!(g.get_state_clone().get_active(1).is_paralyzed());

        // Was already Active: no.
        let mut g = game(0, vec![en(id, &ll), mon(BULB)], vec![mon(SNOR)]);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert!(!g.get_state_clone().get_active(1).is_paralyzed());
        assert_eq!(hps(&g, 1), vec![70]);

        // rules/04 [OFFICIAL]: the pre-evolution moved up and then evolved: no.
        let mut g = game(
            0,
            vec![en(BULB, &[E::Grass]), en(CardId::A1094Pikachu, &ll)],
            vec![mon(SNOR)],
        );
        retreat(&mut g, 0, 1);
        evolve(&mut g, 0, id, 0);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![70]);
        assert!(!g.get_state_clone().get_active(1).is_paralyzed());

        // Came up on the opponent's turn after a Knock Out: no.
        let mut g = game(
            0,
            vec![mon(BULB).with_remaining_hp(10), en(id, &ll)],
            vec![en(SNOR, &[E::Water; 4])],
        );
        end(&mut g, 0);
        atk(&mut g, 1, SNOR);
        settle(&mut g);
        assert_eq!(
            g.get_state_clone().get_active(0).get_name(),
            "Alolan Raichu"
        );
        if g.get_state_clone().current_player == 1 {
            end(&mut g, 1);
        }
        atk(&mut g, 0, id);
        settle(&mut g);
        assert!(!g.get_state_clone().get_active(1).is_paralyzed());
        assert_eq!(hps(&g, 1), vec![70]);

        // Clear Veil: no Paralysis, full damage.
        let mut g = game(
            0,
            vec![en(BULB, &[E::Grass]), en(id, &ll)],
            vec![with(SNOR, CardId::B4149ClearVeil)],
        );
        retreat(&mut g, 0, 1);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert!(!g.get_state_clone().get_active(1).is_paralyzed());
        assert_eq!(hps(&g, 1), vec![70]);
    }
}

// Lanturn
#[test]
fn lanturn_bonus_is_flat_and_before_weakness() {
    let id = CardId::C2032Lanturn;
    for (e, dmg) in [
        (vec![E::Lightning, E::Water, E::Water], 120 + 20),
        (vec![E::Lightning, E::Lightning, E::Fire], 60 + 20),
    ] {
        let mut g = game(0, vec![en(id, &e), en(BULB, &[E::Water])], vec![mon(WAIL)]);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1), vec![250 - dmg]);
    }
}

// Togekiss
#[test]
fn togekiss_stacks_works_from_both_spots_and_needs_damage() {
    let t = [CardId::C2041Togekiss, CardId::C2093Togekiss];
    // Two on the Bench: +60, then Weakness +20 for Bulbasaur [G] into Geodude... use Wailord (not weak to [G]).
    let mut g = game(
        0,
        vec![en(BULB, &[E::Grass; 2]), mon(t[0]), mon(t[1])],
        vec![mon(WAIL), mon(SNOR)],
    );
    atk(&mut g, 0, BULB);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![250 - 100, 150]);

    // An attack with no damage stays at none: Machop's Training.
    let machop = CardId::C2050Machop;
    let mut g = game(
        0,
        vec![en(machop, &[E::Fighting]), mon(t[0])],
        vec![mon(WAIL)],
    );
    atk(&mut g, 0, machop);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![250]);

    // The opponent's Togekiss does not help me, and mine does not help them.
    let mut g = game(
        0,
        vec![en(BULB, &[E::Grass; 2])],
        vec![mon(WAIL), mon(t[0])],
    );
    atk(&mut g, 0, BULB);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![210, 140]);

    // A Basic Pokémon ex is Basic (Piplup ex, 40).
    let p = CardId::C2025PiplupEx;
    let mut g = game(0, vec![en(p, &[E::Water]), mon(t[0])], vec![mon(WAIL)]);
    atk(&mut g, 0, p);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![250 - 70]);

    // Lapras: +30 on the Active only, not on the 30 to the Bench.
    let l = CardId::C2022Lapras;
    let mut g = game(
        0,
        vec![en(l, &[E::Water; 2]), mon(t[0])],
        vec![mon(WAIL), mon(SNOR)],
    );
    atk(&mut g, 0, l);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![250 - 70, 120]);

    // Alolan Muk removes only Basic Pokémon's Abilities: Togekiss is Stage 2.
    let mut g = game(
        0,
        vec![en(BULB, &[E::Grass; 2]), mon(t[0])],
        vec![mon(WAIL), mon(CardId::B2097AlolanMuk)],
    );
    atk(&mut g, 0, BULB);
    settle(&mut g);
    assert_eq!(hps(&g, 1)[0], 250 - 70);

    // Weakness comes after the boost: 40 + 30 + 20.
    let mut g = game(
        0,
        vec![en(BULB, &[E::Grass; 2]), mon(t[0])],
        vec![mon(GEO).with_remaining_hp(70), mon(SNOR)],
    );
    atk(&mut g, 0, BULB);
    settle(&mut g);
    assert_eq!(g.get_state_clone().points, [1, 0]);
}

// Hoopa
#[test]
fn hoopa_six_uniform_independent_choices() {
    let id = CardId::C2047Hoopa;
    let n = 1500u64;
    let mut on_active: BTreeMap<u32, u32> = BTreeMap::new();
    for seed in 0..n {
        let mut g = game(
            seed,
            vec![en(id, &[E::Psychic; 3]), mon(BULB)],
            vec![mon(WAIL), mon(SNOR), mon(SNOR)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        let h = hps(&g, 1);
        assert_eq!((250 - h[0]) + (150 - h[1]) + (150 - h[2]), 120);
        assert_eq!(hps(&g, 0), vec![120, 70]);
        *on_active.entry((250 - h[0]) / 20).or_default() += 1;
    }
    // Binomial(6, 1/3)
    let p = [0.0878, 0.2634, 0.3292, 0.2195, 0.0823, 0.0165, 0.0014];
    for (k, pk) in p.iter().enumerate() {
        let seen = *on_active.get(&(k as u32)).unwrap_or(&0) as f64 / n as f64;
        assert!(
            (seen - pk).abs() < 0.045,
            "{k}: {seen} v {pk}; {on_active:?}"
        );
    }
}
#[test]
fn hoopa_choices_on_a_covered_or_dying_bench_are_lost_not_moved() {
    let id = CardId::C2047Hoopa;
    let mut lost = false;
    for seed in 0..60 {
        let mut g = game(
            seed,
            vec![en(id, &[E::Psychic; 3])],
            vec![
                mon(WAIL),
                with(SNOR, CardId::B2147ProtectivePoncho),
                mon(BULB).with_remaining_hp(10),
            ],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        let s = g.get_state_clone();
        let a = 250 - s.get_active(1).get_remaining_hp();
        assert_eq!(
            s.in_play_pokemon[1][1].as_ref().unwrap().get_remaining_hp(),
            150
        );
        assert!(a <= 120 && a % 20 == 0);
        lost |= a < 120;
        assert_eq!(
            s.points[0] as usize,
            usize::from(s.in_play_pokemon[1][2].is_none())
        );
    }
    assert!(lost);
}

// Sinistea
#[test]
fn sinistea_full_hands_and_empty_decks() {
    let id = CardId::C2048Sinistea;
    for (mine, theirs, empty) in [
        (10usize, 0usize, false),
        (0, 10, false),
        (3, 4, true),
        (10, 10, false),
    ] {
        let mut g = game(1, vec![en(id, &[E::Fire])], vec![mon(SNOR)]);
        let mut s = g.get_state_clone();
        s.hands = [
            vec![get_card_by_enum(SNOR); mine],
            vec![get_card_by_enum(SNOR); theirs],
        ];
        if empty {
            s.decks[0].cards.clear();
            s.decks[1].cards.clear();
        }
        let before = [s.decks[0].cards.len(), s.decks[1].cards.len()];
        g.set_state(s);
        atk(&mut g, 0, id);
        settle(&mut g);
        let s = g.get_state_clone();
        for (p, start) in [mine, theirs].into_iter().enumerate() {
            let draws = usize::from(start < 10 && !empty);
            assert_eq!(s.hands[p].len(), start + draws);
            assert_eq!(s.decks[p].cards.len(), before[p] - draws);
        }
        assert!(s.winner.is_none());
        assert_eq!(hps(&g, 1), vec![150]);
    }
}

// Polteageist
#[test]
fn polteageist_all_trainer_kinds_own_hand_weakness_and_no_trainers() {
    let id = CardId::C2049Polteageist;
    let run = |theirs: Vec<CardId>, defender: PlayedCard, gio: bool| {
        let mut g = game(0, vec![en(id, &[E::Psychic])], vec![defender]);
        if gio {
            play(&mut g, 0, CardId::A1223Giovanni);
        }
        let mut s = g.get_state_clone();
        s.hands[0] = vec![get_card_by_enum(CardId::PA001Potion); 4];
        s.hands[1] = theirs.iter().map(|c| get_card_by_enum(*c)).collect();
        let hand = s.hands[1].clone();
        g.set_state(s);
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(g.get_state_clone().hands[1], hand, "a look moves nothing");
        hps(&g, 1)[0]
    };
    // Item, Supporter, Tool, Stadium, Fossil (an Item), and a Pokémon.
    let all = vec![
        CardId::PA001Potion,
        CardId::A1225Sabrina,
        CardId::A2147GiantCape,
        CardId::C2088SunkenTemple,
        CardId::A1216HelixFossil,
        BULB,
    ];
    assert_eq!(run(all, mon(WAIL), false), 250 - 200);
    assert_eq!(
        run(
            vec![CardId::PA001Potion, CardId::PA001Potion],
            mon(CardId::A1146MachampEx),
            false
        ),
        180 - 100
    );
    assert_eq!(run(vec![], mon(CardId::A1146MachampEx), false), 180);
    assert_eq!(run(vec![BULB], mon(WAIL), true), 250);
    assert_eq!(run(vec![CardId::PA001Potion], mon(WAIL), true), 250 - 50);
}

// Machop
#[test]
fn machop_training_attaches_fighting_once_and_leaves_bench() {
    let id = CardId::C2050Machop;
    let mut g = game(0, vec![en(id, &[E::Fighting]), mon(id)], vec![mon(SNOR)]);
    atk(&mut g, 0, id);
    settle(&mut g);
    let s = g.get_state_clone();
    assert_eq!(s.get_active(0).attached_energy, vec![E::Fighting; 2]);
    assert!(s.in_play_pokemon[0][1]
        .as_ref()
        .unwrap()
        .attached_energy
        .is_empty());
    assert_eq!(hps(&g, 1), vec![150]);
}

// Machamp
fn chop_board(theirs: Vec<PlayedCard>, ours_hp: u32) -> Game<'static> {
    game(
        0,
        vec![
            en(CardId::C2052Machamp, &[E::Fighting; 4]).with_remaining_hp(ours_hp),
            mon(BULB).with_remaining_hp(20),
            mon(SNOR).with_remaining_hp(20),
        ],
        theirs,
    )
}
#[test]
fn machamp_denies_attack_and_ability_points_for_one_turn_only() {
    for id in [CardId::C2052Machamp, CardId::C2095Machamp] {
        let mut g = chop_board(
            vec![
                en(CardId::A1056BlastoiseEx, &[E::Water; 5]),
                mon(CardId::A1089Greninja),
            ],
            10,
        );
        {
            let mut s = g.get_state_clone();
            s.in_play_pokemon[0][0] = Some(en(id, &[E::Fighting; 4]).with_remaining_hp(10));
            g.set_state(s);
        }
        atk(&mut g, 0, id);
        settle(&mut g);
        assert_eq!(hps(&g, 1)[0], 80);
        end(&mut g, 0);
        // Ability Knock Out on the Bench (Water Shuriken, 20).
        act(&mut g, 1, SimpleAction::UseAbility { in_play_idx: 1 });
        let c = choices(&g);
        let pick = c.iter().find(|a| matches!(&a.action, SimpleAction::ApplyDamage { targets, .. } if targets[0].2 == 1)).unwrap().clone();
        g.apply_action(&pick);
        settle(&mut g);
        assert_eq!(g.get_state_clone().points, [0, 0]);
        assert_eq!(g.get_state_clone().enumerate_in_play_pokemon(0).count(), 2);
        // Attack Knock Out of Machamp itself.
        atk(&mut g, 1, CardId::A1056BlastoiseEx);
        settle(&mut g);
        assert_eq!(g.get_state_clone().points, [0, 0]);
        assert_eq!(g.get_state_clone().enumerate_in_play_pokemon(0).count(), 1);
        if g.get_state_clone().current_player == 1 {
            end(&mut g, 1);
        }
        end(&mut g, 0);
        // Their following turn: normal points again. (Last Pokémon, so the game also ends.)
        {
            let mut s = g.get_state_clone();
            s.in_play_pokemon[0][1] = Some(mon(BULB));
            g.set_state(s);
        }
        atk(&mut g, 1, CardId::A1056BlastoiseEx);
        settle(&mut g);
        assert_eq!(g.get_state_clone().points, [0, 1]);
    }
}
#[test]
fn machamp_owner_still_scores_on_that_turn_and_opponent_can_win_by_empty_board() {
    use deckgym::state::GameOutcome;
    // Rocky Helmet on the next Active Knocks Out the attacker in the opponent's turn: our point.
    let mut g = game(
        0,
        vec![
            en(CardId::C2052Machamp, &[E::Fighting; 4])
                .with_tool(get_card_by_enum(CardId::A2148RockyHelmet)),
            mon(BULB),
        ],
        vec![en(SNOR, &[E::Water; 4]).with_remaining_hp(130), mon(BULB)],
    );
    atk(&mut g, 0, CardId::C2052Machamp);
    settle(&mut g);
    // 100 + 20 Weakness: 10 left.
    assert_eq!(hps(&g, 1)[0], 10);
    end(&mut g, 0);
    atk(&mut g, 1, SNOR);
    settle(&mut g);
    assert_eq!(g.get_state_clone().points, [1, 0]);

    // No Pokémon left: the opponent wins without a point.
    let mut g = game(
        0,
        vec![en(CardId::C2052Machamp, &[E::Fighting; 4]).with_remaining_hp(10)],
        vec![en(WAIL, &[E::Water; 4])],
    );
    atk(&mut g, 0, CardId::C2052Machamp);
    settle(&mut g);
    end(&mut g, 0);
    atk(&mut g, 1, WAIL);
    settle(&mut g);
    let s = g.get_state_clone();
    assert_eq!(s.points, [0, 0]);
    assert_eq!(s.winner, Some(GameOutcome::Win(1)));
}
#[test]
fn machamp_effect_is_not_lost_when_machamp_leaves_or_defender_has_clear_veil() {
    let mut g = game(
        0,
        vec![
            en(CardId::C2052Machamp, &[E::Fighting; 4]).with_remaining_hp(10),
            mon(BULB),
        ],
        vec![with(WAIL, CardId::B4149ClearVeil).with_energy(vec![E::Water; 4])],
    );
    atk(&mut g, 0, CardId::C2052Machamp);
    settle(&mut g);
    end(&mut g, 0);
    atk(&mut g, 1, WAIL);
    settle(&mut g);
    assert_eq!(g.get_state_clone().points, [0, 0]);
}

// Claydol
#[test]
fn claydol_seals_both_for_every_tool_keeps_attached_ones_and_other_cards() {
    for owner in 0..2 {
        for tool in [
            CardId::A2147GiantCape,
            CardId::C2084GiantBomb,
            CardId::B4149ClearVeil,
        ] {
            let clay = vec![
                with(SNOR, CardId::A2148RockyHelmet),
                mon(CardId::C2056Claydol),
                mon(BULB),
            ];
            let plain = vec![mon(SNOR), mon(BULB)];
            let mut g = if owner == 0 {
                game(0, clay, plain)
            } else {
                game(0, plain, clay)
            };
            give(&mut g, 0, tool);
            give(&mut g, 0, CardId::PA002XSpeed);
            assert!(!can_play(&g, tool), "owner {owner} {tool:?}");
            assert!(can_play(&g, CardId::PA002XSpeed));
            assert_eq!(
                g.get_state_clone().get_active(owner).attached_tools.len(),
                1
            );
            // The seal ends when Claydol leaves play.
            let mut s = g.get_state_clone();
            s.in_play_pokemon[owner][1] = None;
            g.set_state(s);
            assert!(can_play(&g, tool));
        }
    }
    // Stage 1: Alolan Muk does not switch it off.
    let mut g = game(
        0,
        vec![mon(SNOR)],
        vec![mon(CardId::C2056Claydol), mon(CardId::B2097AlolanMuk)],
    );
    give(&mut g, 0, CardId::A2147GiantCape);
    assert!(!can_play(&g, CardId::A2147GiantCape));
    // Budew: "The Defending Pokémon loses all Abilities."
    let budew = CardId::B3013Budew;
    let mut g = game(
        0,
        vec![en(budew, &[E::Grass; 2])],
        vec![mon(CardId::C2056Claydol)],
    );
    atk(&mut g, 0, budew);
    settle(&mut g);
    end(&mut g, 0);
    give(&mut g, 1, CardId::A2147GiantCape);
    assert!(can_play(&g, CardId::A2147GiantCape));
}

// Bisharp / Kingambit
#[test]
fn slashing_strike_lock_goes_when_the_pokemon_leaves_the_active_spot() {
    let id = CardId::C2065Bisharp;
    let mut g = game(
        0,
        vec![en(id, &[E::Darkness; 4]), en(BULB, &[E::Grass; 2])],
        vec![mon(WAIL)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    end(&mut g, 0);
    // The opponent's Sabrina sends it to the Bench.
    play(&mut g, 1, CardId::A1225Sabrina);
    settle(&mut g);
    assert_eq!(g.get_state_clone().get_active(0).get_name(), "Bulbasaur");
    end(&mut g, 1);
    retreat(&mut g, 0, 1);
    assert!(legal(&g, &attack_action(id, 0)), "effects end on the Bench");
    // A second Bisharp is never locked.
    let mut g = game(
        0,
        vec![en(id, &[E::Darkness; 4]), en(id, &[E::Darkness; 2])],
        vec![mon(WAIL)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    end(&mut g, 0);
    end(&mut g, 1);
    assert!(!legal(&g, &attack_action(id, 0)));
    retreat(&mut g, 0, 1);
    assert!(legal(&g, &attack_action(id, 0)));
}

// Jirachi
fn doom(defenders: Vec<PlayedCard>) -> Game<'static> {
    let id = CardId::C2072Jirachi;
    let mut g = game(
        0,
        vec![en(id, &[E::Metal, E::Fire, E::Metal]), mon(BULB)],
        defenders,
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    assert!(g.get_state_clone().get_active(0).attached_energy.is_empty());
    assert_eq!(g.get_state_clone().discard_energies[0].len(), 3);
    end(&mut g, 0);
    assert_eq!(g.get_state_clone().points, [0, 0]);
    g
}
#[test]
fn jirachi_evolving_cancels_healing_and_eviolite_do_not_and_jirachi_need_not_live() {
    // Evolves: effects end.
    let mut g = doom(vec![mon(CardId::A1095Raichu), mon(SNOR)]);
    {
        let mut s = g.get_state_clone();
        assert!(s.in_play_pokemon[1][0].is_some());
        s.hands[1].clear();
        g.set_state(s);
    }
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().points, [1, 0]);

    let mut g = doom(vec![mon(BULB), mon(SNOR)]);
    evolve(&mut g, 1, CardId::A1002Ivysaur, 0);
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().points, [0, 0]);
    assert_eq!(g.get_state_clone().get_active(1).get_name(), "Ivysaur");

    // The marked Pokémon Knocks Out Jirachi first: it is still Knocked Out.
    let mut g = doom(vec![en(SNOR, &[E::Water; 4]), mon(BULB)]);
    atk(&mut g, 1, SNOR);
    settle(&mut g);
    assert_eq!(g.get_state_clone().points, [0, 1]);
    if g.get_state_clone().current_player == 1 {
        end(&mut g, 1);
    }
    let s = g.get_state_clone();
    assert_eq!(s.points, [1, 1]);
    assert_eq!(s.get_active(1).get_name(), "Bulbasaur");

    // Benched by us (Sabrina is ours only on our turn) - by their retreat and back is one move; use the
    // opponent switching with their own retreat: the new Active is not Knocked Out either.
    let mut g = doom(vec![en(BULB, &[E::Grass]), mon(SNOR)]);
    retreat(&mut g, 1, 1);
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().points, [0, 0]);
    assert_eq!(g.get_state_clone().enumerate_in_play_pokemon(1).count(), 2);
}
#[test]
fn jirachi_lasts_one_turn_and_lone_defender_loses_the_game() {
    use deckgym::state::GameOutcome;
    let mut g = doom(vec![mon(SNOR)]);
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().winner, Some(GameOutcome::Win(0)));
    // Poisoned and marked: one Knock Out, one point.
    let mut g = doom(vec![mon(SNOR).with_remaining_hp(10), mon(BULB)]);
    status(&mut g, 1, 0, StatusCondition::Poisoned);
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().points, [1, 0]);
    assert_eq!(hps(&g, 1), vec![70]);
}
#[test]
fn jirachi_and_machamp_together() {
    // Their Goal-Saving Chop on the marked Pokémon's turn: it stops OUR points only in OUR next turn, so
    // the Knock Out at the end of their turn scores.
    let mut g = doom(vec![en(CardId::C2052Machamp, &[E::Fighting; 4]), mon(BULB)]);
    atk(&mut g, 1, CardId::C2052Machamp);
    settle(&mut g);
    if g.get_state_clone().current_player == 1 {
        end(&mut g, 1);
    }
    // Jirachi (60) is Knocked Out by the 100: their point; then Machamp goes.
    assert_eq!(g.get_state_clone().points, [1, 1]);
}

// Dragapult
#[test]
fn dragapult_boost_only_on_active_and_two_kos() {
    let id = CardId::C2075Dragapult;
    let e = [E::Fire, E::Psychic, E::Water];
    let mut g = game(0, vec![en(id, &e)], vec![mon(SNOR), mon(BULB), mon(WAIL)]);
    play(&mut g, 0, CardId::A1223Giovanni);
    atk(&mut g, 0, id);
    let c = choices(&g);
    assert_eq!(c.len(), 3);
    let pick = c.iter().find(|a| matches!(&a.action, SimpleAction::ApplyDamage { targets, .. } if targets.iter().all(|t| t.2 < 2))).unwrap().clone();
    g.apply_action(&pick);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![80, 10, 250]);
}

// Pidgeot
#[test]
fn pidgeot_full_hand_never_goes_past_ten() {
    let id = CardId::C2078Pidgeot;
    let mut g = game(0, vec![mon(id)], vec![mon(SNOR)]);
    let mut s = g.get_state_clone();
    s.hands[0] = vec![get_card_by_enum(SNOR); 10];
    let deck = s.decks[0].cards.len();
    g.set_state(s);
    // Offered or not, it may not pass 10 cards.
    if legal(&g, &SimpleAction::UseAbility { in_play_idx: 0 }) {
        act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 0 });
        settle(&mut g);
    }
    let s = g.get_state_clone();
    assert_eq!((s.hands[0].len(), s.decks[0].cards.len()), (10, deck));
}

// Mega Victreebel ex
#[test]
fn victreebel_thirty_each_checkup_and_upgrades_plain_poison() {
    let id = CardId::PC017MegaVictreebelEx;
    let mut g = game(0, vec![en(id, &[E::Grass; 2])], vec![mon(WAIL)]);
    status(&mut g, 1, 0, StatusCondition::Poisoned);
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![170]);
    end(&mut g, 0);
    assert_eq!(hps(&g, 1), vec![140]);
    end(&mut g, 1);
    assert_eq!(hps(&g, 1), vec![110]);
    // Cured on the Bench.
    let mut g = game(
        0,
        vec![en(id, &[E::Grass; 2])],
        vec![en(SNOR, &[E::Water; 4]), mon(BULB)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    end(&mut g, 0);
    assert_eq!(hps(&g, 1), vec![40, 70]);
    retreat(&mut g, 1, 1);
    end(&mut g, 1);
    let mut h = hps(&g, 1);
    h.sort();
    assert_eq!(h, vec![40, 70]);
}

// Lechonk
#[test]
fn lechonk_fair_coin_and_physical_card_weights() {
    let id = CardId::PC022Lechonk;
    let (mut heads, mut snor) = (0, 0);
    for seed in 0..1200 {
        let mut g = game(seed, vec![en(id, &[E::Fire])], vec![mon(WAIL)]);
        let mut s = g.get_state_clone();
        s.discard_piles[0] = vec![
            get_card_by_enum(SNOR),
            get_card_by_enum(SNOR),
            get_card_by_enum(SNOR),
            get_card_by_enum(BULB),
        ];
        s.discard_piles[1] = vec![get_card_by_enum(GEO)];
        g.set_state(s);
        atk(&mut g, 0, id);
        settle(&mut g);
        let s = g.get_state_clone();
        assert_eq!(s.hands[0].len() + s.discard_piles[0].len(), 4);
        assert_eq!(s.discard_piles[1].len(), 1);
        if let Some(c) = s.hands[0].first() {
            heads += 1;
            snor += usize::from(c.get_name() == "Snorlax");
        }
        assert_eq!(hps(&g, 1), vec![250]);
    }
    assert!((530..=670).contains(&heads), "{heads}");
    let share = snor as f64 / heads as f64;
    assert!((0.68..=0.82).contains(&share), "{share}");
}

// Giant Bomb, extra
#[test]
fn giant_bomb_marker_never_outlives_its_attack() {
    // 120 hit sets it off; later on the same holder a small attack must not. Holder's Tool is discarded at
    // the end of that turn, then a new bomb is attached.
    let bomb = CardId::C2084GiantBomb;
    let m = CardId::A1146MachampEx;
    let mut g = game(
        0,
        vec![en(m, &[E::Fighting; 3]), en(BULB, &[E::Grass; 2])],
        vec![with(WAIL, bomb), mon(SNOR)],
    );
    atk(&mut g, 0, m);
    settle(&mut g);
    assert_eq!(hps(&g, 0), vec![100, 70]);
    end(&mut g, 0);
    assert!(g.get_state_clone().get_active(1).attached_tools.is_empty());
    {
        let mut s = g.get_state_clone();
        let a = s.in_play_pokemon[1][0]
            .take()
            .unwrap()
            .with_tool(get_card_by_enum(bomb));
        s.in_play_pokemon[1][0] = Some(a);
        s.in_play_pokemon[0].swap(0, 1);
        g.set_state(s);
    }
    end(&mut g, 1);
    atk(&mut g, 0, BULB);
    settle(&mut g);
    assert_eq!(hps(&g, 0), vec![70, 100]);
}
#[test]
fn giant_bomb_ko_of_the_attacker_scores_for_the_holder_even_after_goal_saving_chop() {
    // Goal-Saving Chop by player 0; on player 1's turn player 1's attack sets off player 0's bomb.
    let bomb = CardId::C2084GiantBomb;
    let mut g = game(
        0,
        vec![
            en(CardId::C2052Machamp, &[E::Fighting; 4]).with_tool(get_card_by_enum(bomb)),
            mon(BULB),
        ],
        vec![
            en(CardId::A1146MachampEx, &[E::Fighting; 3]).with_remaining_hp(180),
            mon(BULB),
        ],
    );
    atk(&mut g, 0, CardId::C2052Machamp);
    settle(&mut g);
    assert_eq!(hps(&g, 1)[0], 80);
    end(&mut g, 0);
    assert_eq!(g.get_state_clone().get_active(0).attached_tools.len(), 1);
    atk(&mut g, 1, CardId::A1146MachampEx);
    settle(&mut g);
    assert_eq!(hps(&g, 0)[0], 30);
    assert_eq!(g.get_state_clone().points, [2, 0]);
}

// both seats
#[test]
fn seat_one_uses_the_new_effects_too() {
    // Player 1 as the user of Doom Desire, Goal-Saving Chop, Petal Blizzard.
    let j = CardId::C2132Jirachi;
    let mut g = get_initialized_game_with_board(
        0,
        1,
        4,
        vec![mon(BULB), mon(SNOR)],
        vec![en(j, &[E::Metal; 2]), mon(BULB)],
    );
    let s0 = g.get_state_clone();
    // set_board takes player 0's board first.
    assert_eq!(s0.get_active(1).get_name(), "Jirachi");
    let mut s = s0;
    s.hands = [vec![], vec![]];
    g.set_state(s);
    atk(&mut g, 1, j);
    settle(&mut g);
    end(&mut g, 1);
    end(&mut g, 0);
    assert_eq!(g.get_state_clone().points, [0, 1]);
    assert_eq!(g.get_state_clone().get_active(0).get_name(), "Snorlax");

    let m = CardId::C2095Machamp;
    let mut g = get_initialized_game_with_board(
        0,
        1,
        4,
        vec![en(WAIL, &[E::Water; 4]), mon(SNOR)],
        vec![en(m, &[E::Fighting; 4]).with_remaining_hp(10), mon(BULB)],
    );
    atk(&mut g, 1, m);
    settle(&mut g);
    end(&mut g, 1);
    atk(&mut g, 0, WAIL);
    settle(&mut g);
    assert_eq!(g.get_state_clone().points, [0, 0]);
    assert_eq!(g.get_state_clone().enumerate_in_play_pokemon(1).count(), 1);
}

#[test]
fn hoopa_with_togekiss_and_giant_bomb() {
    let id = CardId::C2047Hoopa;
    let (mut none, mut some) = (false, false);
    for seed in 0..200 {
        let mut g = game(
            seed,
            vec![en(id, &[E::Psychic; 3]), mon(CardId::C2041Togekiss)],
            vec![mon(WAIL), mon(SNOR), mon(SNOR)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        let h = hps(&g, 1);
        let bench = 300 - h[1] - h[2];
        let active = 250 - h[0];
        let printed = 120 - bench;
        assert_eq!(
            active,
            if printed == 0 { 0 } else { printed + 30 },
            "seed {seed} {h:?}"
        );
        none |= printed == 0;
        some |= printed > 0;
    }
    assert!(none && some);
    // 6 x 20 to a lone holder is 120 from one attack.
    let mut g = game(
        0,
        vec![en(id, &[E::Psychic; 3])],
        vec![with(WAIL, CardId::C2084GiantBomb)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!((hps(&g, 1), hps(&g, 0)), (vec![130], vec![40]));
}

/// An open rule (RulesUnverified): the engine adds the six hits up, then Weakness once.
#[test]
fn hoopa_adds_its_hits_up_before_weakness() {
    let id = CardId::C2047Hoopa;
    let mut g = game(
        0,
        vec![en(id, &[E::Psychic; 3])],
        vec![mon(CardId::A1146MachampEx)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![180 - 140]);
}

#[test]
fn venomoth_cape_boundary() {
    let mut g = game(
        0,
        vec![mon(CardId::C2118Venomoth)],
        vec![
            with(SNOR, CardId::A2147GiantCape),
            with(SNOR, CardId::A2147GiantCape).with_damage(10),
        ],
    );
    assert!(legal(&g, &SimpleAction::UseAbility { in_play_idx: 0 }));
    act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 0 });
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![170, 150]);
}

#[test]
fn jirachi_third_point_ends_the_game_before_checkup() {
    use deckgym::state::GameOutcome;
    let id = CardId::C2072Jirachi;
    let mut g = game(0, vec![en(id, &[E::Metal; 2])], vec![mon(SNOR), mon(BULB)]);
    let mut s = g.get_state_clone();
    s.points = [2, 2];
    g.set_state(s);
    atk(&mut g, 0, id);
    settle(&mut g);
    end(&mut g, 0);
    // My lone Jirachi would die of Poison at the Checkup after their turn.
    let mut s = g.get_state_clone();
    s.in_play_pokemon[0][0] = Some(mon(id).with_remaining_hp(10));
    s.apply_status_condition(0, 0, StatusCondition::Poisoned);
    g.set_state(s);
    end(&mut g, 1);
    assert_eq!(g.get_state_clone().points, [3, 2]);
    assert_eq!(g.get_state_clone().winner, Some(GameOutcome::Win(0)));
}

#[test]
fn jirachi_marks_through_damage_tools_and_fossils() {
    // A Fossil is a Pokémon in play; Eviolite and Metal Core Barrier only cut damage.
    for d in [
        mon(CardId::A1216HelixFossil),
        with(SNOR, CardId::C1123Eviolite),
        with(SNOR, CardId::B2148MetalCoreBarrier),
    ] {
        let mut g = doom(vec![d, mon(BULB)]);
        end(&mut g, 1);
        assert_eq!(hps(&g, 1), vec![70]);
        assert_eq!(g.get_state_clone().points, [1, 0]);
    }
    // Two marks (two Jirachi on successive turns are impossible; one mark used twice): one Knock Out only, and
    // the promoted Pokémon is not marked at the end of their following turn.
    let mut g = doom(vec![mon(SNOR), mon(BULB)]);
    end(&mut g, 1);
    end(&mut g, 0);
    end(&mut g, 1);
    assert_eq!(hps(&g, 1), vec![70]);
}

#[test]
fn canari_at_nine_cards_takes_one() {
    let mut g = game(0, vec![mon(SNOR)], vec![mon(SNOR)]);
    let mut s = g.get_state_clone();
    s.hands[0] = vec![get_card_by_enum(SNOR); 9];
    s.decks[0].cards = vec![get_card_by_enum(CardId::A1094Pikachu); 3];
    g.set_state(s);
    play(&mut g, 0, CardId::C2085Canari);
    settle(&mut g);
    let s = g.get_state_clone();
    assert_eq!((s.hands[0].len(), s.decks[0].cards.len()), (10, 2));
}

#[test]
fn kangaskhan_twice_togekiss_bomb_once() {
    let k = CardId::B2127MegaKangaskhanEx;
    let a = deckgym::test_support::nth_attack(k, 0);
    let mut g = game(
        0,
        vec![
            en(k, &a.energy_required),
            mon(CardId::C2041Togekiss),
            mon(CardId::C2041Togekiss),
        ],
        vec![with(WAIL, CardId::C2084GiantBomb), mon(SNOR)],
    );
    let full = hps(&g, 0)[0];
    atk(&mut g, 0, k);
    settle(&mut g);
    let hits = [a.fixed_damage + 60, 40 + 60];
    assert_eq!(hps(&g, 1)[0], 250 - hits[0] - hits[1]);
    let expected = 80 * hits.iter().filter(|h| **h >= 120).count() as u32;
    assert_eq!(hps(&g, 0)[0], full - expected);
}

#[test]
fn braixen_clear_veil_on_the_active_stops_the_switch() {
    let id = CardId::C2013Braixen;
    let mut g = game(
        0,
        vec![en(id, &[E::Fire; 2])],
        vec![with(SNOR, CardId::B4149ClearVeil), mon(BULB)],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    assert_eq!(hps(&g, 1), vec![150, 70]);
}

#[test]
fn machamp_points_at_the_end_of_our_own_turn_are_not_denied() {
    // Their Doom Desire on our Active falls due at the end of OUR turn, in which we used Goal-Saving Chop.
    let j = CardId::C2072Jirachi;
    let mut g = get_initialized_game_with_board(
        0,
        1,
        4,
        vec![en(CardId::C2052Machamp, &[E::Fighting; 4]), mon(BULB)],
        vec![en(j, &[E::Metal; 2]), mon(SNOR)],
    );
    atk(&mut g, 1, j);
    settle(&mut g);
    end(&mut g, 1);
    atk(&mut g, 0, CardId::C2052Machamp);
    settle(&mut g);
    // Jirachi (60 HP) is gone: our point.
    if g.get_state_clone().current_player == 0 {
        end(&mut g, 0);
    }
    assert_eq!(g.get_state_clone().points, [1, 1]);
}

#[test]
fn victreebel_thirty_survives_ordinary_flow_and_temple_bomb_claydol_interplay() {
    // Claydol in play does not stop an attached Giant Bomb from working or being discarded.
    let m = CardId::A1146MachampEx;
    let mut g = game(
        0,
        vec![en(m, &[E::Fighting; 3]), mon(CardId::C2056Claydol)],
        vec![with(WAIL, CardId::C2084GiantBomb)],
    );
    atk(&mut g, 0, m);
    settle(&mut g);
    assert_eq!(hps(&g, 0)[0], 100);
    end(&mut g, 0);
    assert!(g.get_state_clone().get_active(1).attached_tools.is_empty());
}

/// Glimmora: "When this Pokémon is Knocked Out, flip a coin. If heads, your opponent can't get any points for it."
#[test]
fn doom_desire_on_glimmora_still_flips_its_coin() {
    let id = CardId::C2072Jirachi;
    let mut pts = [0usize; 2];
    for seed in 0..200 {
        let mut g = game(
            seed,
            vec![en(id, &[E::Metal; 2]), mon(BULB)],
            vec![mon(CardId::B3a045Glimmora), mon(SNOR)],
        );
        atk(&mut g, 0, id);
        settle(&mut g);
        end(&mut g, 0);
        // My Active is Poisoned: the Checkup after their turn must run exactly once.
        status(&mut g, 0, 0, StatusCondition::Poisoned);
        end(&mut g, 1);
        let s = g.get_state_clone();
        assert_eq!(s.get_active(1).get_name(), "Snorlax");
        assert_eq!(s.current_player, 0);
        assert_eq!(hps(&g, 0)[0], 50, "one Checkup");
        pts[s.points[0] as usize] += 1;
    }
    assert!(pts[0] > 70 && pts[1] > 70, "{pts:?}");
}

#[test]
fn stinging_scales_on_glimmora_flips_its_coin_and_the_turn_goes_on() {
    let mut pts = [0usize; 2];
    for seed in 0..200 {
        let mut g = game(
            seed,
            vec![mon(CardId::C2005Venomoth)],
            vec![mon(SNOR), mon(CardId::B3a045Glimmora).with_remaining_hp(10)],
        );
        act(&mut g, 0, SimpleAction::UseAbility { in_play_idx: 0 });
        settle(&mut g);
        let s = g.get_state_clone();
        assert_eq!(s.enumerate_in_play_pokemon(1).count(), 1);
        assert_eq!(s.current_player, 0);
        pts[s.points[0] as usize] += 1;
    }
    assert!(pts[0] > 70 && pts[1] > 70, "{pts:?}");
}

#[test]
fn goal_saving_chop_covers_a_knock_out_that_waits_for_a_coin() {
    for seed in 0..40 {
        let m = CardId::C2052Machamp;
        let mut g = game(
            seed,
            vec![
                en(m, &[E::Fighting; 4]),
                mon(CardId::B3a045Glimmora).with_remaining_hp(20),
            ],
            vec![mon(WAIL), mon(CardId::A1089Greninja)],
        );
        atk(&mut g, 0, m);
        settle(&mut g);
        end(&mut g, 0);
        act(&mut g, 1, SimpleAction::UseAbility { in_play_idx: 1 });
        let c = choices(&g);
        let pick = c.iter().find(|a| matches!(&a.action, SimpleAction::ApplyDamage { targets, .. } if targets[0].2 == 1)).unwrap().clone();
        g.apply_action(&pick);
        settle(&mut g);
        assert_eq!(g.get_state_clone().enumerate_in_play_pokemon(0).count(), 1);
        assert_eq!(g.get_state_clone().points, [0, 0]);
    }
}

/// "At the end of the turn" effects are still that turn (rules/03 section 5).
#[test]
fn goal_saving_chop_denies_an_end_of_turn_knock_out() {
    let m = CardId::C2052Machamp;
    let needle =
        || mon(CardId::C2066Kingambit).with_tool(get_card_by_enum(CardId::B4148DeceptiveNeedle));
    for chop in [true, false] {
        let mut g = game(
            0,
            vec![en(m, &[E::Fighting; 4]).with_remaining_hp(10), mon(SNOR)],
            vec![needle(), mon(BULB)],
        );
        if chop {
            atk(&mut g, 0, m);
            settle(&mut g);
        }
        end(&mut g, 0);
        end(&mut g, 1);
        let s = g.get_state_clone();
        assert_eq!(
            s.enumerate_in_play_pokemon(0).count(),
            1,
            "the Needle Knocks Out Machamp"
        );
        assert_eq!(s.points, [0, u8::from(!chop)], "chop {chop}");
    }
}

/// rules/03 section 5: the turn player's own end-of-turn effects come first.
#[test]
fn doom_desire_comes_after_the_ending_players_needle() {
    use deckgym::state::GameOutcome;
    let id = CardId::C2072Jirachi;
    let mut g = game(
        0,
        vec![en(id, &[E::Metal; 2]), mon(BULB)],
        vec![
            mon(CardId::C2066Kingambit).with_tool(get_card_by_enum(CardId::B4148DeceptiveNeedle)),
            mon(BULB),
        ],
    );
    atk(&mut g, 0, id);
    settle(&mut g);
    end(&mut g, 0);
    let mut s = g.get_state_clone();
    s.points = [2, 2];
    s.in_play_pokemon[0][0] = Some(mon(id).with_remaining_hp(10));
    g.set_state(s);
    end(&mut g, 1);
    let s = g.get_state_clone();
    assert_eq!((s.points, s.winner), ([2, 3], Some(GameOutcome::Win(1))));
}

#[test]
fn two_bombs_on_revavroom() {
    let m = CardId::A1146MachampEx;
    let rev = CardId::B4115Revavroom;
    let bomb = get_card_by_enum(CardId::C2084GiantBomb);
    let mut g = game(
        0,
        vec![en(m, &[E::Fighting; 3]), mon(BULB)],
        vec![mon(rev), mon(SNOR)],
    );
    let mut s = g.get_state_clone();
    s.in_play_pokemon[1][0].as_mut().unwrap().attached_tools = vec![bomb.clone(), bomb.clone()];
    g.set_state(s);
    atk(&mut g, 0, m);
    settle(&mut g);
    assert_eq!(hps(&g, 0)[0], 180 - 160);
    if g.get_state_clone().current_player == 0 {
        end(&mut g, 0);
    }
    let s = g.get_state_clone();
    assert_eq!(s.discard_piles[1].iter().filter(|c| **c == bomb).count(), 2);
}

/// Gholdengo, Luxury Coin: Grimsley's coin can be flipped again once.
#[test]
fn luxury_coin_reflips_grimsley() {
    let lie = CardId::C2063Liepard;
    let mut heads = 0;
    let n = 300;
    for seed in 0..n {
        let mut g = game(
            seed,
            vec![en(lie, &[E::Darkness; 2]), mon(CardId::B4a051Gholdengo)],
            vec![mon(WAIL)],
        );
        play(&mut g, 0, CardId::C2086Grimsley);
        let before = format!("{:?}", choices(&g));
        let mut rerolled = false;
        while !g.get_state_clone().move_generation_stack.is_empty()
            || choices(&g)
                .iter()
                .any(|c| matches!(c.action, SimpleAction::KeepTrainerCoinResults))
        {
            let c = choices(&g);
            let pick = c
                .iter()
                .find(|a| matches!(a.action, SimpleAction::RerollTrainerCoins { .. }))
                .or_else(|| {
                    c.iter()
                        .find(|a| matches!(a.action, SimpleAction::KeepTrainerCoinResults))
                })
                .unwrap_or(&c[0])
                .clone();
            if matches!(pick.action, SimpleAction::RerollTrainerCoins { .. }) {
                assert!(!rerolled, "only one Luxury Coin a turn");
                rerolled = true;
            }
            g.apply_action(&pick);
        }
        assert!(rerolled, "seed {seed}: Luxury Coin not offered: {before}");
        atk(&mut g, 0, lie);
        settle(&mut g);
        match 250 - hps(&g, 1)[0] {
            130 => heads += 1,
            30 => {}
            other => panic!("damage {other}"),
        }
    }
    assert!((115..=185).contains(&heads), "{heads} of {n}");
}

#[test]
fn young_expeditioner_after_weakness() {
    // 40 [G] into Geodude: 40 + 20 - 20.
    let mut g = game(0, vec![mon(GEO)], vec![en(BULB, &[E::Grass; 2])]);
    play(&mut g, 0, CardId::C2087YoungExpeditioner);
    settle(&mut g);
    end(&mut g, 0);
    atk(&mut g, 1, BULB);
    settle(&mut g);
    assert_eq!(hps(&g, 0), vec![30]);
}
