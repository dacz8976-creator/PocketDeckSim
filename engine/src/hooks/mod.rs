/// These are the places/functions in the framework that custom logic is to be implemented per card.
/// That is those special "if Psyduck, do this", "if Darkrai, do that" kind of logic.
/// We call these "hooks" (like on_attach_energy, on_play, on_knockout, etc...).
mod core;
mod counterattack;
mod retreat;

pub(crate) use core::active_attack_damage_saturation_requirement;
pub(crate) use core::attack_effect_ignores_opponent_active_effects;
pub(crate) use core::can_evolve_into;
pub(crate) use core::can_play_item;
pub(crate) use core::can_play_support;
pub(crate) use core::contains_energy;
pub(crate) use core::energy_missing;
pub(crate) use core::energy_missing_count;
pub(crate) use core::get_attack_cost;
pub(crate) use core::get_extra_random_spread_hits;
pub(crate) use core::get_stage;
pub(crate) use core::has_named_pokemon_in_play;
pub(crate) use core::is_ancient_pokemon;
pub(crate) use core::is_future_pokemon;
pub(crate) use core::is_ultra_beast;
pub(crate) use core::modify_damage;
pub(crate) use core::permanent_tool_reduction;
pub(crate) use core::persistent_defender_damage;
pub(crate) use core::temporary_defender_reduction;
pub(crate) use core::DefenderHit;
pub(crate) use core::on_attack_knockout;
pub(crate) use core::on_bench_from_hand;
pub(crate) use core::on_end_turn;
pub(crate) use core::on_evolve;
pub(crate) use core::on_knockout;
pub use core::to_playable_card;
pub(crate) use core::DamageModifierContext;
pub(crate) use core::attack_hit_back_damage;
pub(crate) use counterattack::ability_counterattack_damage;
pub(crate) use counterattack::attack_counterattack_damage;
pub(crate) use counterattack::get_counterattack_damage;
pub(crate) use counterattack::giant_bomb_damage;
pub(crate) use counterattack::maybe_attach_energy_on_damaged;
pub(crate) use counterattack::maybe_shuffle_attacker_hand_card_on_damaged;
pub(crate) use counterattack::should_poison_attacker;
pub(crate) use counterattack::GIANT_BOMB_THRESHOLD;
pub(crate) use retreat::can_retreat;
pub(crate) use retreat::get_board_retreat_cost_for_player;
pub(crate) use retreat::get_board_retreat_cost_len_for_player;
pub(crate) use retreat::get_retreat_cost;
pub(crate) use retreat::get_retreat_cost_for_player;
pub(crate) use retreat::special_condition_blocks_attack_or_retreat;
