# 02 — Damage, Weakness, Knock Outs, points

Grades as in `01_game_structure.md`. Sources in `06_sources.md`.

---

## 1. Damage calculation order — OFFICIAL

The game's "Detailed Battle FAQ" (reached in-app from Menu › Tips › Detailed Battle FAQ) answers this directly:

> 1. Start with the attack's damage.
> 2. Apply any effects that affect the Attacking Pokémon.
> 3. Apply Weakness.
> 4. Apply any effects that affect the Defending Pokémon.
>
> Example: a 50-damage attack against an Active Pokémon that "takes –20 damage from attacks", with Bounded Field
> in play (Weakness ×2): **50 × 2 – 20 = 80**.

Japanese original: ワザの基本ダメージ → ワザを使うポケモンにかかっている効果 → 弱点 → ワザを受けるポケモンにかかっている効果. **[OFFICIAL]**

What belongs in each step (the FAQ does not list them; this sorting is **[INFERRED]** from the card wording, and the
observed cases below all fit it):

| Step | Contents | Examples |
|---|---|---|
| 1. Attack's damage | Printed number plus the attack's own text: "X more damage", "+30 for each…", "instead", coin-flip multipliers, "for each point you have" | Indeedee ex Psychic 30 + 30/Energy on the defender = 90/120/180 [OBSERVED]; Lightning Accelerator 80 + 30/point [OBSERVED]; Brilliant Storm 40 + 20/team Psychic [OBSERVED] |
| 2. Attacker-side effects | Supporter/Item "during this turn" boosts (Giovanni, Red, Clemont's Backpack), attacker Abilities (Lucario Fighting Coach, Aegislash Cursed Metal), Stadiums (Training Area), "your next turn +X" (Happiny Chubby Cheer), Tools on the attacker, and debuffs placed on the attacker ("Attacks do −X damage") | Training Area +10 and 2× Clemont's Backpack +20 each on Electrispark: 40+20+20+10 = 90 [OBSERVED trial-manectric] |
| 3. Weakness | +20 to the opponent's **Active** Pokémon if the attacker's type matches its Weakness (×2 instead under Bounded Field, for non-Mega attackers) | Phoenix Turbo 80 → on-screen "Weakness 100" [OBSERVED trial-revavroom]; V-Flame 40 → 60 [OBSERVED 014933] |
| 4. Defender-side effects | "takes −X damage from attacks" (Heavy Helmet, Metal Core Barrier, Steel Apron, Abilities, attack effects like Superb Shield), "takes +X damage from attacks", damage prevention (Safeguard, Disguise, "prevent all damage that is X or less", coin-flip prevention like Securely Sheltered) | Metal Core Barrier −50: Wild Swing 60 → 10, Mega Blaster 140 → 90 [OBSERVED 220914]; Fighting Coach +20 and Heavy Helmet −20 on 110 → 110 [OBSERVED 031007] |

- **Damage never goes below 0.** Hisuian Goodra's Securely Sheltered (Heads, −80) against a 70-damage Quick Straight gave a literal 0. [OBSERVED 031007]
- **An attack that step 2 takes to 0 does 0: no Weakness.**
  - [OBSERVED Growl_weakness_test, Oct 19]: under Cubone's Growl (−20 on the Defending Pokémon's attacks), Pheromosa's Jump Blues (20) did **0** to the Grass-weak Active Cubone. Weakness did not bring it back to 20.
  - **The cut also reaches the Bench:** the same Jump Blues did 0 to the Benched Hariyama.
  - **Control:** under the same −20, Shaymin's Flop (30) did 30 to Cubone (30 − 20 + 20).
  - **A defender-side "+X" doesn't bring it back either** [OBSERVED cut-to-zero-plus-x, Oct 20]: Luxray (Intimidating Fang, −20 on the opponent's Active's attacks) carried Espathra's Lumina Crash ("takes +50 damage from attacks"); Flittle's Flop (20) previewed 0 and did 0, and Luxray stayed at 100. **Control:** Slurpuff's Draining Kiss (50) did 80 to the same marked Luxray (50 − 20 + 50). (`Battle Logs/Recording_QA/LUXRAY_ESPATHRA_RETRY_2026-10-20/`, clip02 `ScreenRecording_10-20-2026 17-54-38_1.mp4`; Codex review, independent PASS, lead acceptance; clip02 04:01.5-04:10.5 and 05:13.5. Limits (Codex): these cards and conditions only; both tests changed the attacker before the hit (a retreat; a Knock Out and promotion); Peculiar Plaza was in play (it changes retreat only).)
  - **Engine ✓ since main-4d48844 (Oct 21):** 0, no Weakness (it gave 20 for the Active hit before); it already cut the Bench hit (`05` #11, `08` T7). A defender-side "+X damage" effect is skipped too when the cut reaches 0, and lands when the cut leaves damage, as recorded on Oct 20 (the next line); tests pin both.
- **A hit back keeps the attack's Weakness rules even when its holder is knocked out.**
  - [OBSERVED Boundedfield_hitback_test, Oct 19]: with Bounded Field in play, Alolan Sandslash's Spike Armor (40) hit back on the Water-weak Heatran with "Weakness 80" (40 × 2). This came after Heatran's attack had knocked Sandslash out.
  - Before Bounded Field, the same game's hit back on the Water-weak Litten showed Weakness 60 (40 + 20).
  - So Bounded Field doubles a non-Mega holder's hit back (section 2), and the holder's knockout doesn't stop it.
  - **Engine ✓:** the hit back runs before knockouts are handled, with Bounded Field's ×2. Its test, `a_hit_back_fires_from_a_knocked_out_holder_and_is_doubled_under_bounded_field` (`engine/src/hooks/core.rs`), is in the engine since main-4d48844 (501fc1dd).
  - **Since Dustin's ruling of Oct 20 (§4):** the hit back "is treated as an attack in every situation (weakness, attack blocking, bounded field) not like an ability".
- Boosts from several sources add up (two Clemont's Backpacks + Training Area = +50) [OBSERVED trial-manectric]; same-name passive boosts stack (two Fighting Coach = +40) [COMMUNITY] pokemon-zone. Several reductions on one Pokémon add up the same way: Metal Core Barrier (−50) plus Skarmory ex's Steel Wing ("During your opponent's next turn, this Pokémon takes −20 damage from attacks") stopped a 70-damage Turbo Shark completely (70 − 50 − 20 = 0) [OBSERVED native-skarmory-indeedee]. (An earlier fact-check wrongly said Steel Wing wasn't a real card and this was dropped; it is Skarmory ex's attack, A4 124.)
- The GameWith JP weakness page gives the same order independently: "10(ワザのダメージ)+20(弱点)-20(ワザの効果)". [COMMUNITY]

### Where this differs from the deckgym engine (upstream and the project fork)

`deckgym-fork-s193/src/hooks/core.rs` (~line 1705, the unified1 source; upstream `core.rs` ~lines 1308–1329) computes
`(base + all attacker bonuses + "takes +X" vulnerability) − all reductions, floored at 0`, **then** adds Weakness. Upstream
`bcollazo/deckgym-core` (Sep 17, 2026) does the same. Per the official order this is wrong whenever the order matters:

| Case | Official | Engine |
|---|---|---|
| 10 damage, Weak, defender −20 | 10 + 20 − 20 = **10** | max(10 − 20, 0) + 20 = **20** |
| 50 damage, Bounded Field (×2), defender −20 | 50 × 2 − 20 = **80** | (50 − 20) × 2 = **60** |
| **Seen in play (Dustin, 2026-09-21):** 60-damage Fire attack into Skarmory ex (weak to Fire) holding Metal Core Barrier (−50), Bounded Field in play | 60 × 2 − 50 = **70** ✓ — the game showed **70** | (60 − 50) × 2 = **20** ✗ |
| 30 damage, Weak, defender "prevent all damage done by attacks that is 40 or less" | 30 + 20 = 50 → **not** prevented, *if* the threshold is a step-4 Defending-Pokémon effect [INFERRED] | engine also checks the threshold after Weakness → 50, same |
| Flat additive cases with no floor (e.g. 60 +20 −30) | 50 | 50 (same) |

So flat cases agree; cases with a reduction bigger than the pre-Weakness damage, or Bounded Field, disagree. Dustin's Skarmory game confirms the official order in play (row above) [OBSERVED, video]. Same game, next turn: 60 into Skarmory ex with Metal Core Barrier + Jasmine + Steel Wing (−120 total per Dustin) → 0; both orders give 0 there. A 20-damage Fire hit on Skarmory ex under Bounded Field + Steel Wing also showed 0: the official order explains that only if more than −40 of reductions were on it (e.g. Metal Core Barrier still attached) — to check in the video.

**A second fixed-reduction case, Oct 1 [OBSERVED 210403 T18, 420-426]:** Double Smash flipped 1 heads (40) into a Bronzong weak to it, with Bounded Field in play and Bronzong's Guard Press (−20) in force. The game showed 60 as Weakness damage (120 → 60): 40 × 2 − 20 = 60. Reducing first would give 40, and ignoring the −20 would give 80. The 60 is seen; the order is arithmetic. The project's engine has used the official order since rules1 (`09`), so it matches. No coin-flip cut was involved, so this doesn't test Guarded Grill or Securely Sheltered.

## 2. Weakness details

| Rule | Grade |
|---|---|
| Weakness is **+20**, not ×2. There is **no Resistance**. | [COMMUNITY] Bulbapedia, Game8, GameWith, pokemon-zone + [OBSERVED] (80 → "Weakness 100") |
| Weakness applies **only to the Active Pokémon**, never to Benched Pokémon hit by an attack ("Don't apply Weakness for Benched Pokémon"). | [OFFICIAL] in-app Tips + [COMMUNITY] Game8 (Zebstrika/Staryu example), GameWith, pokemon-zone (Swirling Disaster "applies Weakness to the opponent's Active Pokémon") |
| Weakness does **not** apply when the attack does no damage: a no-damage attack, a failed attack, a coin-flip attack that rolled 0. It never applies to Poison/Burn or other non-attack damage. | [COMMUNITY] GameWith JP (five-item list) + [OBSERVED 214736, 289-297, Oct 1]: Greninja's Water Shuriken (Ability damage) did a plain 20 to the Active Typhlosion ex, which is weak to Water (types from `lib/card.py`) |
| **Return damage left by an attack takes Weakness.** "During your opponent's next turn, if this Pokémon is damaged by an attack, do X damage to the Attacking Pokémon" is part of the attack that set it up, so the hit back on the Attacking Pokémon gets +20 if that Pokémon is weak to the defender's type. Five attacks have this text: Mega Sableye ex's Cursed Jewel (40), Alolan Sandslash (40), Togedemaru (30), Chesnaught (80), Turtonator (20). A Tool's return damage stays flat: Rocky Helmet's 20 took no Weakness. Return damage from an **Ability** ("If this Pokémon is in the Active Spot and is damaged by an attack...": Druddigon, Ferrothorn, Iron Jugulis, Pawmot, Poliwrath, Zangoose; Pyukumuku and Team Rocket's Electrode on a Knock Out) **stays flat too**: Iron Jugulis's (Darkness) Automated Combat returned exactly 20, no Weakness, on all five hits by Darkness-weak attackers (shot-list row T15). **Engine ✓ since main-c045ede (rules switch 2, Oct 12):** the five attacks' hit back takes +20 on an Active attacker weak to the holder's type, or is doubled under Bounded Field unless the holder is a Mega Evolution Pokémon ex; a Tool's or an Ability's return damage stays flat (`handle_attack_retaliation`, apply_action_helpers.rs:774; `09`, "Fixed Oct 12"). Before it, no return damage took Weakness. **Since Dustin's ruling of Oct 20 (§4)** the hit back is damage from an attack in every situation, so the Attacking Pokémon's own cards act on it too (its cuts, its prevention, its Rocky Helmet); the engine does since main-4d48844 (Oct 21), except the coin-flip Abilities, Guts and the Knock Out triggers (`09`). | [OBSERVED 183108 @308 and @386, Oct 5]: Cursed Jewel did 60 to a Darkness-weak Houndstone, twice. [OBSERVED 215749 @99 and @161]: Rocky Helmet on a Fire Torchic did a flat 20 to the Metal Tinkatink attacking it, though Tinkatink is weak to Fire (roles corrected Oct 9: Torchic held the Helmet, Tinkatink attacked). [OBSERVED 20261006_220700000 @177-185, @240-250, @313-323, @371-378, @424-435, Oct 6]: Automated Combat did a flat 20 to Mimikyu ex (twice), Mega Gardevoir ex (twice) and Meloetta, each showing Darkness Weakness; control in the same game: Jugulis's Blasting Wind did 70+20 = 90 to them. Codex review accepted Oct 6 22:52 UTC (`Pocket Deck Lab/Boss Folder/rules-return-damage-2026-10-06/`). Dustin, Oct 6: "I know it is the case for sableye. It is from an attack the return damage is done, not from an ability." Triage: `rl/results/new_pause_games_triage_2026-10-06/` |
| Some attacks ignore it: "This attack's damage isn't affected by Weakness" (Hitmonchan ex Quick Straight); Ledian's Swift ignores Weakness **and** every effect on the Defending Pokémon (skip steps 3 and 4); "isn't affected by any effects on your opponent's Active Pokémon" (Morgrem, Mega Medicham ex) skips step 4. | card text + [OFFICIAL] Mimikyu ex FAQ (Swift ignores Disguise) |
| Some Pokémon have no Weakness (Baby Pokémon; effects that grant "No Weakness"). | card text + [IN-GAME TEXT] status labels |
| Bounded Field (Stadium): Weakness from non-Mega-ex attackers is ×2 instead of +20, for both players. | card text + [OFFICIAL] FAQ example |

## 3. Bench damage and which boosts reach it

- Weakness: never on the Bench (above).
- **Attacker-side boosts apply to whatever targets their text names.** "+X damage to your opponent's **Active** Pokémon" (Giovanni, Training Area, Fighting Coach, Cursed Metal, most Abilities) does **not** add to Bench hits; "+X damage to your opponent's **Pokémon**" (Clemont's Backpack) **does**.
  - [OBSERVED] four times: Electrispark's Bench portion got Clemont's Backpack's +20 but not Training Area's +10 (023151, trial-manectric); Random Spark on a Benched Darkrai got no Training Area bonus (second-altaria).
  - [COMMUNITY] did2memo (JP): Giovanni's +10 applies to the Active part of a spread/random attack only; not to Bench picks, not to Ability damage, not to a 0-damage result.
  - ⚠ Engine: every turn-long boost is Active-only (`hooks/core.rs:1015`), so Clemont's Backpack's +20 never reaches the Bench (`07` M2, shown by running it).
- **Attacker-side debuffs reach the Bench.** "Attacks used by this Pokémon do −X damage" (Growl, Moonblast, Teary Attack) cuts every target the attack damages. Under Growl, Jump Blues's 20 to a Benched Hariyama did 0 [OBSERVED Growl_weakness_test, Oct 19]. Engine ✓ (`modify_damage`'s carried reduction).
- Defender-side effects on a Benched Pokémon apply if their text doesn't restrict them to the Active Spot (e.g. Protective Poncho *only* works on the Bench; Rocky Helmet *only* in the Active Spot). [INFERRED from card text; Protective Poncho [OBSERVED second-altaria]]
  - Protective Poncho [OBSERVED 195929, Sept 29]: on the Bench it blocked Blizzard's Bench damage twice (Regice stayed at 10); on an Active Regice it did nothing (Ice Wing 110 → 70, Water Shuriken 110 → 90). Engine ✓. Not seen: Water Shuriken aimed at a Benched Poncho holder (its Ability protection is card text only).
- A protection Ability on the Active (Oricorio's Safeguard vs ex attacks) protects only that Pokémon; the same attack's Bench damage still lands. [OBSERVED 031901, 170229]
- Random multi-hit attacks ("1 of your opponent's Pokémon is chosen at random 4 times… do 50 damage to it"): a JP guide reports Giovanni's +10 was added **once** to the Active's total (50×2 → 110), i.e. hits on the same Pokémon are totalled before modifiers. [SINGLE] did2memo — not verified in the recordings. Engine (code read Nov 26, not run): the same. Hits on one Pokémon are added up first, then boosts, Weakness (+20 once on the total) and the defender's cuts apply once (`apply_action_helpers.rs`, `handle_damage_only`). So two 50s on a Weakness-hit Active are 120, not 140. Still resting on that one source; Dragonite is in 0.6% of current-format tournament entries.

## 4. Kinds of damage and prevention

| Damage source | Counts as "damage from an attack"? | Grade |
|---|---|---|
| The attack's damage to Active or Bench | Yes | — |
| Poison / Burn at Checkup | **No** | [OFFICIAL] Mimikyu ex FAQ |
| Ability damage (Greninja Water Shuriken, Crobat Cunning Link, Darkrai Nightmare Aura, Flygon ex Sand Slammer) | **No** | [OFFICIAL] Mimikyu FAQ + [COMMUNITY] did2memo (Giovanni's +10 not added to Water Shuriken) + [OBSERVED 195929, Sept 29]: Heavy Helmet didn't reduce Water Shuriken (full 20) + [OBSERVED 204425, Sept 29]: Cascoon's Harden ("prevent all damage done to this Pokémon by attacks if that damage is 40 or less") didn't stop Water Shuriken (110 → 90) but blocked Articuno ex's Ice Wing 40 the same turn; engine ✓. Hide and Blocking Shell not tested. (The recordings show Aegislash's "−80 from attacks by Pokémon ex" not reducing Crobat's Cunning Link, but Crobat isn't an ex, so that case doesn't prove this.) |
| Return damage left by an attack (Cursed Jewel, Spike Armor, Bristling Spikes, Needle Lariat, Shell Trap) | **Yes, in every situation** (Dustin's ruling, Oct 20, below). Weakness and Bounded Field's ×2 apply (§1-§2). Every card on the Pokémon it hits treats it as an attack's damage, each by its own wording: "−X damage from attacks" cuts apply (Heavy Helmet, seen: it cut a Bristling Spikes hit back from 30 to 10), attack-damage prevention applies (Safeguard, Disguise, the coin-flip Abilities), Rocky Helmet fires back, and Guts, Rescue Scarf, Lucky Egg and the Rough Skin-type Abilities answer it. Seen: Weakness, Bounded Field, Heavy Helmet, Togekiss's +30 (`05` #31), **Eviolite** (ScreenRecording_12-09-2026 20-00-48 T12: Cursed Jewel's 40 did 20 to a Mega Diancie ex) and **Safeguard** (11-14-2026 09-18-36 T6: Oricorio took nothing back from Mega Sableye ex; one game). Engine ✓ since main-4d48844 (Oct 21): Safeguard and the Bench shields prevent it; Intimidating Fang cuts it before Weakness; Weakness and Bounded Field as before; then the Attacking Pokémon's lasting cuts; Disguise prevents what is left (a hit back cut to 0 doesn't use it up); and its Rocky Helmet, 20-damage Ability and Poison Barb/Point answer it; not yet: the coin-flip Abilities, Guts, Bouncy Body, Dark Pendant and the Knock Out triggers (`09`, open entry) | [DUSTIN, Oct 20] + [OBSERVED 20261009_223237000 @03:32.5, Oct 9; control @03:07.5] + [OBSERVED Boundedfield_hitback_test, Oct 19] |
| Tool damage (Rocky Helmet, Deceptive Needle) | **No** | [OFFICIAL] Mimikyu FAQ + [OBSERVED 031901]: Safeguard didn't stop Deceptive Needle |
| Retaliation damage from an Ability (Rough Skin) | **No** — so Rough Skin does not trigger another Rough Skin or Rocky Helmet. Dustin, Oct 20: "Abilities don't trigger heavy helmet, attacks do" | [COMMUNITY] pokemon-zone Mythical Island rulings + [DUSTIN, Oct 20] |

Therefore "takes −X damage from attacks", Disguise, Safeguard, "prevent all damage done by attacks", Giovanni-style boosts
and Weakness all ignore those non-attack sources. Historical engine finding: `unified1` Heavy Helmet (B1 219, "−20
damage from attacks") also reduced Poison, Burn, Ability and Tool damage (`07` H2). This was repaired in rules1 and is
retained in active rules4: Heavy Helmet reduces attack damage only. Metal Core Barrier and Steel Apron are right.

**[DUSTIN] Sept 28, about 10:40 pm Central** (typed in the Fable session, relayed verbatim; recorded the same day): "Heavy
helmet doesn't protect against poison or effects. Just attack. It doesn't protect against greninja's snipe ability
either, but I'll get you proof." His in-game tests (Poison at Checkup, and Greninja's Water Shuriken on a Heavy Helmet
holder) are to follow, and go in `08_tests_to_record.md` and the upstream pull request (`../rl/results/upstream_pr_2026-09-28/`).
**[OBSERVED heavyhelmetpoisontest.MP4, Sept 28]** (Sol review with an independent lead check, `Battle Logs/Recording_QA/heavyhelmetpoisontest_sol/`):
- Wailmer (Retreat Cost 3) held Heavy Helmet and was Poisoned and Burned by Boiler Smog.
- Team Rocket's Magmar's Derisive Roasting (10 + 50 × 2 conditions = 110) showed 90 with the Helmet's indicator (00:72; 100 → 10 HP).
- Poison then did the full 10 (00:73.5; 10 → 0).
- So Heavy Helmet cuts attack damage and not Poison.

**[OBSERVED 195929, Sept 29]** (Sol review with an independent lead check, `Battle Logs/Recording_QA/20260929_195929000_iOS_rule_sol/`): **Heavy Helmet doesn't cut Water Shuriken.**
- Greninja's Water Shuriken did the full 20 to Active Regigigas (Retreat Cost 4) holding Heavy Helmet: 60 → 40.
- In the same clip Articuno ex's Blizzard (80) did 60 to that Regigigas (120 → 60).
- Engine ✓ (rules1 H2 repair: Ability damage bypasses Heavy Helmet). Dustin (Shot List): "Full 20 damage on regigas with heavy helmet on."
- Protective Poncho and Clear Veil from the same clip are in §3 and the prevention wordings below.

**[DUSTIN] Oct 20, 2026** (relayed verbatim; recorded the same day), on the hit back left by an attack: "if you are asking if Rocky helmet triggers after an attack back like mega sableye ex or alolan sandslash, the plain reading is the rule unless otherwise stated. The attack back is treated as an attack in every situation (weakness, attack blocking, bounded field) not like an ability. Abilities don't trigger heavy helmet, attacks do"
- **The rule:** the hit back from Cursed Jewel, Spike Armor, Bristling Spikes, Needle Lariat and Shell Trap is damage from an attack for every card on the Pokémon it hits (row in the table above). Its Rocky Helmet fires back, its "−X damage from attacks" cuts and attack-damage prevention apply, and Weakness and Bounded Field apply as before (§1-§2).
- **Unchanged:** a Tool's or an Ability's return damage (Rocky Helmet, Rough Skin and the like) is not damage from an attack: no Weakness, no cut, and it triggers no Rocky Helmet or Rough Skin.
- **How it is read** (the coordinator, Oct 20): the question was Rocky Helmet, and the last sentence names Heavy Helmet. Read together, an attack's damage, the hit back included, triggers either Helmet, and an Ability's damage triggers neither. The Heavy Helmet half matches the Oct 9 recording (the row above).
- **Not named in the ruling:** a boost on the holder's own side, e.g. Aegislash's Cursed Metal (+30 for [P] and [M] attackers) with a Metal Togedemaru's Bristling Spikes. Read plainly, "every situation" would add it as step 2, and that is what the game does: seen Dec 21 with Togekiss's Cheering Tailwind on Cursed Jewel (`05` #31). Engine ✓ on the local C2 branches since Dec 21, ✗ on `main`.
- **Engine ✓ since main-4d48844 (Oct 21; `09`, "Fixed Oct 21"):** `handle_attack_retaliation` runs the hit back through `attack_hit_back_damage` (`engine/src/hooks/core.rs`): the Attacking Pokémon's lasting cuts and prevention, then its Rocky Helmet, 20-damage Ability and Poison Barb or Poison Point answer. Before, main-c045ede gave it Weakness and Bounded Field's ×2 only. Not yet: the coin-flip Abilities, Guts, Bouncy Body, Dark Pendant and the Knock Out triggers (`09`, open entry).

The game has three separate prevention wordings, and they do different things **[IN-GAME TEXT]**:
- "Prevent all damage done by attacks" — damage only; Special Conditions and other effects still apply.
- "Prevent all effects of attacks used by the opponent's Pokémon" — effects only; damage still applies ("Damage are not effects": Regice). [COMMUNITY] pokemon-zone + [OBSERVED 195929, Sept 29]: Clear Veil (prevents all effects of the opponent's attacks on its holder) didn't stop Blizzard's Bench damage, Registeel 110 → 100 → 90. Engine ✓ (its effect-only prevention doesn't touch damage, `_research_notes/audit_2026-09-22/core_damage_status.md`). Not seen: a status or other effect aimed at the Veil holder, or an Ability hitting it.
- "Prevent all damage from—and effects of—attacks" — both. (Cramorant's Dive: attack damage/effects only, not Abilities or effects on other Pokémon.) [COMMUNITY]
- "Negate the entire attack" style (Manectric's Flash) stops Bench damage too. [COMMUNITY] pokemon-zone Triumphant Light rulings

## 5. When Knock Outs happen, and the order of everything after an attack

- A Pokémon is Knocked Out when its remaining HP reaches 0. The log shows "Knocked Out". [IN-GAME TEXT]
- **An attack resolves completely before Knock Outs are processed.** After lethal damage, the attack's other effects still happen: Turbo Shark still attached its Bench Energy after KO'ing its target (three uses, 220914); Mega Burning still applied Burn to and discarded Energy from the already-lethal hit (225430); Gyarados ex's Rampaging Whirlpool discards Energy "including from knocked-out Defending Pokémon". [OBSERVED] + [COMMUNITY] Seen again Oct 1: Turbo Shark attached its Energy after knocking out Ogerpon (213822, 94), and Destructive Inferno's coins ran after lethal damage (213822, 201.5; 214736, 177-194). [OBSERVED]
- Observed order after an attack's damage, battle 225430 (Mega Burning / Sunny Scorching into Team Rocket's Electrode holding Rocky Helmet): **attack damage → the attack's own effects (Burn, Energy discard) → Tool retaliation (Rocky Helmet 20) → on-KO Ability (Destiny Burst 70) → Knock Outs, points, promotion.** [OBSERVED, twice in the same battle]
- Official support for "attack effects before after-attack triggers": Budew's **Prickly Powder** (B3 013/159, JP ひりひりパウダー; earlier notes called it "Itchy Pollen": "The Defending Pokémon loses all Abilities…") stops Druddigon's Rough Skin from firing on that same attack — Budew takes no damage — but a pre-existing "−30 from attacks" Ability still reduced that attack. [OFFICIAL] JP Detailed Battle FAQ 57286218211225
  Engine ✓ since rules1 (`09`, row M4): retaliation reads the Ability through the switched-off check, so Prickly Powder and Alolan Muk's Power of Alchemy stop it, and Iron Jugulis and Dragalge ex B3 231 are included (`hooks/counterattack.rs`, re-read Nov 26). The staging after the attack's own effects is as `09` records it; not re-read. The earlier warning here (the `07` M4 finding) described the engine before that repair.
- Official (JP Pokémon Support, Gameplay section, article 41083304332057): when Grapploct's attack knocks the Defending Pokémon to the Bench and that damage is lethal, the Pokémon is Knocked Out **on the Bench**. So the attack's effect (the move) happens before the Knock Out, and the Pokémon is no longer "the Active Pokémon" when it's KO'd (it didn't count for an "Active Pokémon Knocked Out" Battle Trial). [OFFICIAL]
- **Retaliation still fires when the holder is Knocked Out by the attack** — Rocky Helmet did its 20 in four separate observed cases (Hydreigon 50→0 then Gabite 80→60; Heatmor; two Electrodes). [OBSERVED ×4] An Ability does too: Zangoose's Counterattack fired on a lethal hit and knocked out the attacker (203626, 229.5-241.5, Oct 1), and Iron Jugulis's Automated Combat did its 20 on two lethal hits (20261006_220700000 @313-323 and @424-435, Oct 6). [OBSERVED]
- Attacks that remove Tools "before doing damage" (Starly's Pluck) prevent Rocky Helmet. [COMMUNITY] pokemon-zone + card text
- A Pokémon cannot retreat or respond during the opponent's attack. [OBSERVED second-altaria]
- An attack's own "discard a card" cost was shown after its damage (Soul Shot). [OBSERVED 221914] — presentation order; whether it can matter is unclear.

## 6. Points

- 1 / 2 (ex) / 3 (Mega Evolution ex), awarded to the opponent of the Pokémon's owner, **no matter who caused the Knock Out** — e.g. Hailstorm's damage to its own Bench KO'd the attacker's own Carvanha and gave the defender a point in the same resolution as the main KO. [OBSERVED 024406, native-skarmory-indeedee]
- Several Knock Outs from one attack or one Checkup all score: "If a player Knocks Out more than one Pokémon at the same time, they get a point for each Pokémon." More than 1 point comes from Pokémon "with a Rule Box" (ex, Mega ex). [OFFICIAL] in-app Tips + [OBSERVED]
- The Knocked-Out Pokémon goes to its owner's discard pile with "all Energy and other cards attached to it" (Tools, the cards it evolved from). [OFFICIAL] in-app Tips
- A Knock Out can happen without points: Glimmora's Shattering Crystal (Heads → "Opponent was unable to get any points"); that Pokémon still counts as Knocked Out for other cards (Kingambit's Overlord's Blade counted it). [OBSERVED 181914] + [IN-GAME TEXT]
  The card text ("When this Pokémon is Knocked Out, flip a coin…") covers any Knock Out, including Poison/Burn and
  Ability damage. **Poison Knock Out [OBSERVED 200857, Sept 29]:** Poison took Glimmora 10 → 0 at Checkup, Shattering
  Crystal flipped heads, and "Opponent was unable to get any points" showed, with the score still empty, before the
  replacement prompt. Engine ✓ since rules1 (`09` M3). Not seen: Burn, tails. Dustin (Shot List): the coin flips on
  any Knock Out, as the text reads. Historical `unified1` finding: the coin flipped only for attack Knock Outs, so a
  Poisoned Glimmora always gave the point (40/40 runs, `07` M3).
- Extra points: "Get 1 more point if the opponent's Active Pokémon is Knocked Out by damage from an attack used by X". [IN-GAME TEXT]
- Removal without a Knock Out (discard effects, returning to hand) gives **no** points. [OFFICIAL] + [OBSERVED 150630: Gyarados's Wild Swing discarded Dustin's own two Benched Pokémon; the score stayed 1–1.] + [OBSERVED 213822, 145-161, Oct 1: Wild Swing discarded two Benched Mega ex, Mega Sharpedo ex and Mega Gyarados ex, and the opponent's score stayed 0.]
- Self-discarding a Fossil gives no points; a Fossil Knocked Out gives 1. [COMMUNITY] Bulbapedia, gameland

## 7. Promotion after a Knock Out

- The owner of a Knocked-Out Active chooses which Benched Pokémon to promote ("After that, the player puts one of their Benched Pokémon in the Active Spot"; a chooser is shown; with one option it is filled at once). [OFFICIAL] in-app Tips + [OBSERVED 031901, 220914]
- No Benched Pokémon → that player loses immediately (no prompt), "regardless of the number of points each player has" [OFFICIAL] in-app Tips. Narrow observed T2 exception: in the recorded seat, Dustin had 2 points and his last Pokémon received the 3rd point while being Knocked Out in the same attack; the result overlay was a tie. The opponent still had Pokémon, and its final 2 points are inferred from the ex Knock Out rather than shown on the overlay. Rules4 implements this narrow case; both-seat engine fixtures are regression coverage, not video evidence. See `05` #2 and the [rules4 repair record](../Boss%20Folder/rules4-t2-repair-2026-09-22/README.md). Other simultaneous-result rows remain unverified.
- A Pokémon promoted after a Knock Out did **not** "move from the Bench to the Active Spot this turn" for cards like Scizor's Gale Thrust. [OFFICIAL] Scizor FAQ
- **Double Knock Out (both Actives at once): the attacker (turn player) promotes first, then the opponent — who went first that battle doesn't matter.** [DUSTIN, from experience] + [OBSERVED 225430, frames 146–168 s, consistent] + [OBSERVED 203626, Oct 1: Dustin went second and attacked; Double Smash knocked out Zangoose, whose Counterattack then knocked out Darmanitan; at 244.5 s Dustin was asked first ("Please choose a Pokemon to switch in", both Active spots empty), then the opponent; Dustin: "I chose my pokemon and then they did." This separates "attacker first" from "first player first". Caveats: a Solo battle, so "the human is always asked first in Solo" isn't ruled out; the second Knock Out came from an Ability, not Rocky Helmet]. It is not "owner of the first Pokémon Knocked Out promotes first": Electrode hit 0 before Castform, yet Dustin (the attacker) promoted first. Full sequence seen: Castform's Sunny Scorching (30) KOs the 20-HP Team Rocket's Electrode and Burns it → Rocky Helmet 20 KOs Castform → Destiny Burst 70 on the already-zero Castform → both Pokémon leave play together → "+1 point!" for the turn player, then "+1 point!" for the opponent → turn player promotes (Mega Blaziken ex) → opponent promotes (Electrode) → "Opponent's turn — Current turn: 6".
  Engine: unified1 promoted by seat (wrong on player 1's turns). Fixed in rules1: after an attack the attacker promotes first in either seat. rules2 also fixed a crash in this exact Rocky Helmet → Destiny Burst double KO, found by replaying 225430 (Astra, 2026-09-22).
- **Knock Outs outside an attack during your turn are processed right away, and your turn goes on.** Ability damage (Greninja Water Shuriken, Crobat Cunning Link) or removing an HP bonus (Tool discarded, Stadium replaced): the point(s) are scored at once (the game ends there if it's the winning point); if the Pokémon was Active its owner promotes; then you can still attack. A Benched Pokémon Knocked Out this way gives the point with no promotion. [DUSTIN] + [OBSERVED 025604: Cunning Link KO'd Aegislash, the opponent promoted, then Crobat's Darkness Fang in the same turn]. Classic line: Water Shuriken a Benched Pokémon → Cyrus brings that damaged Pokémon Active → attack it. Engine ✓: a catch-all Knock Out check runs after every action (`apply_common_action_suffix`), and Guzma/Stadium play check directly.

## 8. HP changes and healing

- HP bonuses (Giant Cape +20, Leaf Cape +30, Elegant Cape +30, Starting Plains +20) raise maximum HP **and** remaining HP by the same amount; damage taken is unchanged (Slowking ex 110 remaining → 140, max 160). [OBSERVED accepted-232035] A Tool whose bonus depends on the holder (Elegant Cape: "The Stage 1 Pokémon this card is attached to gets +30 HP") does nothing on a Basic and starts working when it evolves: Type: Null 80 with Cape → Silvally 110 + 30 = 140. [OBSERVED 152812, twice]
- **Jungle Totem doubles Regal Bloom.** With a Serperior that has Jungle Totem in play (A1a 006: "Each [G] Energy attached to your [G] Pokémon provides 2 [G] Energy. This effect doesn't stack."), Regal Bloom on Serperior B4a 005 ("This Pokémon gets +30 HP for each [G] Energy attached to it.") counts each [G] Energy card twice, so each one gives +60 HP. "Dual serperior I got up to 430 hp with"; asked whether it doubles: "It doubles for sure". [DUSTIN] (Dec 2, 2026, Dustin, in chat, from his own ladder games; no recording was read for this row) One way to reach 430, as arithmetic and not his words: 100 printed HP + 30 from Leaf Cape (A3 147) + 60 × 5 Energy cards. Engine ✓: the HP refresh counts the doubled Energy (`refresh_hp_bonuses_all` in `engine/src/state/mod.rs` uses `get_effective_attached_energy`); test `regal_bloom_uses_effective_grass_energy_from_jungle_totem` (one [G] and one [R] attached, Jungle Totem on the Bench: 160 HP). This does not settle Teal Mask Ogerpon ex's Energized Leaves (README, card-effect pass, last item), which is a different card text.
- Removing the bonus (Tool discarded, Stadium replaced) removes the HP immediately ("If Giant Cape is removed, the Pokémon immediately loses the extra 20 HP"). [COMMUNITY] pokemon-zone. A Pokémon whose damage is ≥ its new HP is Knocked Out **right away**: points at once (game over if it's the winning point), its owner promotes if it was Active, and the turn continues — the player who removed the bonus can still attack. [DUSTIN] Engine ✓ (§7).
- An attack that discards Starting Plains (Machop's Shatter B2 079, Conkeldurr's Bedrock Breaker B4 089, Palkia's Spacial Rend C1 038 / C1 140): "The starting plains question is dumb. That clearly is not an attack. Just like using greninja snipe isn't an attack." [DUSTIN] (Nov 3, Dustin, in chat) "Oh the one attack that takes away the stadium, I would need to test to make sure. That wasn't how you worded the question above. If the attack damage is enough to KO then yes, I assume the stadium discard occurs next and that wouldn't count if they were still alive prior to that step." (Nov 3, Dustin, in chat; expected, to be confirmed in game) The attack's damage comes first, with the +20 still in place, and a Pokémon the damage Knocks Out is the attack's Knock Out. One still in play after the damage that then falls to the lost +20 is not, and its point still counts. Engine: R8-10e.
- Cards that care about maximum HP read the boosted value: Wallace can't choose a 50-HP Staryu wearing Giant Cape (maximum HP 70), and damage doesn't change maximum HP. [OFFICIAL] Detailed Battle FAQ (article 59513864093209) + Dustin. Engine ✓ since rules1: Wallace's playability check and its effect both read the current maximum HP (`can_play_wallace`, `wallace_effect`; test `wallace_uses_effective_max_hp_and_randomizes_only_after_target_choice`). `card_logic/wallace.rs` is old code with no caller.
- Healing can't exceed maximum HP (Watch Over healed only 10 of 20 at 140/150). [OBSERVED 031007]
- Healing does not cure Special Conditions unless the card says so. [IN-GAME TEXT card wording] + [OBSERVED first-altaria]
- Evolution keeps damage (e.g. 30 damage on Electrike → Mega Manectric ex at 150/180). [IN-GAME TEXT] + [OBSERVED ×5]
