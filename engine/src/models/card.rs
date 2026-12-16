use core::fmt;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
#[cfg(any(test, feature = "test-utils"))]
use std::ops::DerefMut;
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::actions::abilities::AbilityMechanic;
use crate::actions::attacks::Mechanic;
use crate::actions::{ability_mechanic_from_effect, EFFECT_MECHANIC_MAP};
use crate::card_ids::CardId;
use crate::card_logic::{evolution_names, EvolutionNames};
use crate::fast_hash::FastMap;

// Why `Card`, `PokemonCard`, `TrainerCard` and `Attack` are handles.
//
// What is printed on a card never changes during a game, yet the search copies whole game states
// and action lists all the time. These four types are therefore `Copy` handles to one read-only
// entry per distinct card or attack, which lives for the whole process. Copying a card is copying
// a pointer: no allocation and no shared counter, so play-out threads don't contend either.
//
// Every read still looks the same: `pokemon_card.hp`, `attack.effect` and `trainer_card.name` go
// through `Deref` to the printed data (`PokemonCardData`, `TrainerCardData`, `AttackData`). To make
// a card or an attack, write the data struct and call `.into()`. Equality, hashing, `Debug` and
// JSON are what they were before the change, byte for byte.
//
// Tests that edit a printed field in place (`card.weakness = Some(energy)`) get a private copy from
// `DerefMut`, so no other handle sees the edit. It exists only under `test` and `test-utils`, which
// is the compile-time proof that a real game never makes one.
macro_rules! interned_handle {
    ($handle:ident, $entry:ident, $data:ident) => {
        #[derive(Clone, Copy)]
        pub struct $handle(NonNull<$entry>);

        // SAFETY: an entry is never freed, and once a handle can reach it, it is never written
        // again (`DerefMut` writes only to a new entry that nothing else can reach yet).
        unsafe impl Send for $handle {}
        unsafe impl Sync for $handle {}

        impl $handle {
            /// The printed data, valid for the whole process.
            #[inline(always)]
            pub fn data(self) -> &'static $data {
                // SAFETY: see the `Send`/`Sync` note above.
                unsafe { &(*self.0.as_ptr()).data }
            }

            #[inline(always)]
            fn entry(self) -> &'static $entry {
                // SAFETY: see the `Send`/`Sync` note above.
                unsafe { &*self.0.as_ptr() }
            }

            fn leak(data: $data) -> Self {
                let entry = Box::into_raw(Box::new($entry { data, facts: OnceLock::new() }));
                // SAFETY: `Box::into_raw` never returns null.
                Self(unsafe { NonNull::new_unchecked(entry) })
            }
        }

        impl Deref for $handle {
            type Target = $data;

            #[inline(always)]
            fn deref(&self) -> &$data {
                // SAFETY: see the `Send`/`Sync` note above.
                unsafe { &(*self.0.as_ptr()).data }
            }
        }

        #[cfg(any(test, feature = "test-utils"))]
        impl DerefMut for $handle {
            fn deref_mut(&mut self) -> &mut $data {
                *self = Self::leak(self.data().clone());
                // SAFETY: the entry was made on the line above, and only `self` holds it; `self`
                // stays mutably borrowed for as long as the result lives.
                unsafe { &mut (*self.0.as_ptr()).data }
            }
        }

        impl Serialize for $handle {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.data().serialize(serializer)
            }
        }

        impl<'de> Deserialize<'de> for $handle {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                $data::deserialize(deserializer).map(Self::new)
            }
        }

        impl From<$data> for $handle {
            fn from(data: $data) -> Self {
                Self::new(data)
            }
        }
    };
}

/// Represents the type of energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub enum EnergyType {
    Grass,
    Fire,
    Water,
    Lightning,
    Psychic,
    Fighting,
    Darkness,
    Metal,
    Dragon,
    Colorless,
}
impl EnergyType {
    pub(crate) fn from_str(energy_type: &str) -> Option<Self> {
        match energy_type {
            "Grass" => Some(EnergyType::Grass),
            "Fire" => Some(EnergyType::Fire),
            "Water" => Some(EnergyType::Water),
            "Lightning" => Some(EnergyType::Lightning),
            "Psychic" => Some(EnergyType::Psychic),
            "Fighting" => Some(EnergyType::Fighting),
            "Darkness" => Some(EnergyType::Darkness),
            "Metal" => Some(EnergyType::Metal),
            "Dragon" => Some(EnergyType::Dragon),
            "Colorless" => Some(EnergyType::Colorless),
            _ => None,
        }
    }

    /// Whether a deck can be built around this energy, i.e. whether the Energy Zone
    /// can generate it (upstream #344).
    ///
    /// Dragon and Colorless cannot. Colorless only ever appears as an attack cost
    /// (payable by any energy), and there is no Dragon energy in the game: Dragon
    /// Pokémon are powered by other types.
    pub fn is_selectable(&self) -> bool {
        !matches!(self, EnergyType::Dragon | EnergyType::Colorless)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            EnergyType::Grass => "Grass",
            EnergyType::Fire => "Fire",
            EnergyType::Water => "Water",
            EnergyType::Lightning => "Lightning",
            EnergyType::Psychic => "Psychic",
            EnergyType::Fighting => "Fighting",
            EnergyType::Darkness => "Darkness",
            EnergyType::Metal => "Metal",
            EnergyType::Dragon => "Dragon",
            EnergyType::Colorless => "Colorless",
        }
    }
}

/// What an attack prints. See [`Attack`], the handle the game passes around.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AttackData {
    pub energy_required: Vec<EnergyType>,
    pub title: String,
    pub fixed_damage: u32,
    pub effect: Option<String>,
}

/// What `observation::hidden_continuation_reason` asks of an effect text, read once per text.
#[derive(Clone, Copy, Default)]
pub(crate) struct EffectTextFacts {
    pub(crate) mentions_opponent: bool,
    pub(crate) mentions_hand: bool,
    pub(crate) mentions_deck: bool,
    pub(crate) mentions_draw: bool,
    /// One of the texts public pricing may price (`public_pricing_player::is_audited`).
    pub(crate) audited: bool,
}

impl EffectTextFacts {
    fn of(text: &str) -> Self {
        let text = text.to_lowercase();
        Self {
            mentions_opponent: text.contains("opponent"),
            mentions_hand: text.contains("hand"),
            mentions_deck: text.contains("deck"),
            mentions_draw: text.contains("draw"),
            audited: crate::players::public_pricing_player::is_audited(&text),
        }
    }
}

/// What can be worked out once from an attack's printed data.
#[derive(Clone, Copy)]
struct AttackFacts {
    /// The mechanic mapped to the effect text.
    mechanic: Option<&'static Mechanic>,
    text: EffectTextFacts,
}

pub struct AttackEntry {
    data: AttackData,
    facts: OnceLock<AttackFacts>,
}

interned_handle!(Attack, AttackEntry, AttackData);

impl Attack {
    /// The one handle for this attack's data.
    pub fn new(data: AttackData) -> Self {
        static TABLE: LazyLock<Mutex<HashMap<AttackData, Attack>>> = LazyLock::new(Default::default);
        let mut table = TABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(found) = table.get(&data) {
            return *found;
        }
        let handle = Self::leak(data.clone());
        table.insert(data, handle);
        handle
    }

    #[inline]
    fn facts(&self) -> &'static AttackFacts {
        self.entry().facts.get_or_init(|| {
            let effect = self.data().effect.as_deref();
            AttackFacts {
                mechanic: effect.and_then(|effect| EFFECT_MECHANIC_MAP.get(effect)),
                text: effect.map(EffectTextFacts::of).unwrap_or_default(),
            }
        })
    }

    /// `EFFECT_MECHANIC_MAP`'s entry for this attack's effect text, if it has one.
    #[inline]
    pub(crate) fn mechanic(&self) -> Option<&'static Mechanic> {
        self.facts().mechanic
    }

    #[inline]
    pub(crate) fn text_facts(&self) -> EffectTextFacts {
        self.facts().text
    }
}

impl PartialEq for Attack {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 || self.data() == other.data()
    }
}
impl Eq for Attack {}
impl Hash for Attack {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.data().hash(state);
    }
}
impl fmt::Debug for Attack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attack")
            .field("energy_required", &self.energy_required)
            .field("title", &self.title)
            .field("fixed_damage", &self.fixed_damage)
            .field("effect", &self.effect)
            .finish()
    }
}

/// Represents an attack of a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ability {
    pub title: String,
    pub effect: String,
}

pub const BASIC_STAGE: u8 = 0;

/// Represents the data of a single pokemon card. See [`PokemonCard`], the handle the game passes
/// around.
///
/// Deserialization goes through the private `PokemonCardWire`, which accepts every printed-type
/// shape (see there). Serialization is the plain derive: `secondary_energy_type` is left out when
/// `None`, so a single-type card serializes exactly as before the field existed.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "PokemonCardWire")]
pub struct PokemonCardData {
    pub id: String,
    pub name: String,
    pub stage: u8, // 0 for Basic, 1 for Stage 1, 2 for Stage 2
    pub evolves_from: Option<String>,
    pub hp: u32,
    /// The *primary* printed type (the first one printed on a dual-type card).
    pub energy_type: EnergyType,
    /// The second printed type of a dual-type card (Dual Fusion's Mega Mewtwo X ex is
    /// Psychic/Fighting); `None` for every single-type card. Ask "is this a [X] Pokémon?" through
    /// [`Self::has_printed_type`] / [`Card::is_type`], not through `energy_type` alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_energy_type: Option<EnergyType>,
    pub ability: Option<Ability>,
    pub attacks: Vec<Attack>,
    pub weakness: Option<EnergyType>,
    pub retreat_cost: Vec<EnergyType>,
    pub rarity: String,
    pub booster_pack: String,
}

/// What can be worked out once from a Pokémon card's printed data.
#[derive(Clone, Copy)]
struct PokemonFacts {
    is_ex: bool,
    is_mega: bool,
    card_id: Option<CardId>,
    ability_mechanic: Option<&'static AbilityMechanic>,
    suppresses_basic_abilities: bool,
    ability_text: EffectTextFacts,
    evolutions: &'static EvolutionNames,
}

pub struct PokemonEntry {
    data: PokemonCardData,
    facts: OnceLock<PokemonFacts>,
}

interned_handle!(PokemonCard, PokemonEntry, PokemonCardData);

impl PokemonCard {
    /// The one handle for this card's printed data.
    pub fn new(data: PokemonCardData) -> Self {
        static TABLE: LazyLock<Mutex<HashMap<String, Vec<PokemonCard>>>> = LazyLock::new(Default::default);
        let mut table = TABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let same_id = table.entry(data.id.clone()).or_default();
        if let Some(found) = same_id.iter().find(|card| *card.data() == data) {
            return *found;
        }
        let handle = Self::leak(data);
        same_id.push(handle);
        handle
    }

    #[inline]
    fn facts(self) -> &'static PokemonFacts {
        self.entry().facts.get_or_init(|| {
            let data = self.data();
            let ability_mechanic = data
                .ability
                .as_ref()
                .and_then(|ability| ability_mechanic_from_effect(&ability.effect));
            PokemonFacts {
                is_ex: data.name.to_lowercase().split(' ').next_back() == Some("ex"),
                is_mega: data.name.starts_with("Mega "),
                card_id: CardId::from_card_id(&data.id),
                ability_mechanic,
                suppresses_basic_abilities: matches!(
                    ability_mechanic,
                    Some(AbilityMechanic::SuppressBasicAbilities)
                ),
                ability_text: data
                    .ability
                    .as_ref()
                    .map(|ability| EffectTextFacts::of(&ability.effect))
                    .unwrap_or_default(),
                evolutions: Box::leak(Box::new(evolution_names(data.stage, &data.name))),
            }
        })
    }

    /// What this card evolves into, by name.
    #[inline]
    pub(crate) fn evolutions(self) -> &'static EvolutionNames {
        self.facts().evolutions
    }
}

impl PartialEq for PokemonCard {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 || self.id == other.id
    }
}
impl Eq for PokemonCard {}
impl Hash for PokemonCard {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}
impl PokemonCardData {
    /// Every printed type of this card: `[energy_type]`, or `[energy_type, secondary_energy_type]`
    /// for a dual-type card. Printed only: Abilities such as Urshifu's Double Type are counted by
    /// `State::pokemon_energy_types`, not here.
    pub fn printed_types(&self) -> Vec<EnergyType> {
        let mut types = vec![self.energy_type];
        types.extend(self.secondary_energy_type);
        types
    }

    /// Whether `energy_type` is one of this card's printed types (any-of over
    /// [`Self::printed_types`], without allocating). For a single-type card this is exactly
    /// `self.energy_type == energy_type`.
    pub fn has_printed_type(&self, energy_type: EnergyType) -> bool {
        self.energy_type == energy_type || self.secondary_energy_type == Some(energy_type)
    }

    /// Upstream-compatible name (deckgym #430) for [`Self::printed_types`]: the primary type, then
    /// the secondary one unless it repeats the primary (a repeat is already refused at load).
    pub fn get_types(&self) -> Vec<EnergyType> {
        let mut types = self.printed_types();
        types.dedup();
        types
    }

    /// Upstream-compatible name (deckgym #430) for [`Self::has_printed_type`].
    pub fn is_type(&self, energy_type: EnergyType) -> bool {
        self.has_printed_type(energy_type)
    }
}

/// The accepted JSON shapes of a `PokemonCard` (database.json and every saved game state). Field
/// for field the same as `PokemonCard`, so a missing `ability`, `evolves_from` or `weakness` is
/// still `None`, unknown fields are still ignored and a `weakness` list is still an error. Only
/// the printed type has more than one shape:
/// - `"energy_type": "Psychic"` (every card today), optionally with
///   `"secondary_energy_type": "Fighting"` (upstream issue #429, option (a));
/// - `"energy_type": ["Psychic", "Fighting"]`;
/// - `"energy_types": ["Psychic", "Fighting"]` (#429 option (b)), alone, next to the fields
///   above when it repeats them exactly, or next to a one-type `"energy_type"` that is its first
///   entry (a transitional shape that keeps old readers working).
///
/// `TryFrom` normalises them to `energy_type` + `secondary_energy_type` and refuses an empty list,
/// more than two types, a repeated type, and shapes that disagree.
#[derive(Deserialize)]
struct PokemonCardWire {
    id: String,
    name: String,
    stage: u8,
    evolves_from: Option<String>,
    hp: u32,
    energy_type: Option<PrintedTypeField>,
    #[serde(default)]
    secondary_energy_type: Option<EnergyType>,
    #[serde(default)]
    energy_types: Option<Vec<EnergyType>>,
    ability: Option<Ability>,
    attacks: Vec<Attack>,
    weakness: Option<EnergyType>,
    retreat_cost: Vec<EnergyType>,
    rarity: String,
    booster_pack: String,
}

/// `energy_type` as written: one type, or a list of them.
enum PrintedTypeField {
    One(EnergyType),
    List(Vec<EnergyType>),
}

impl<'de> Deserialize<'de> for PrintedTypeField {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PrintedTypeVisitor;
        impl<'de> serde::de::Visitor<'de> for PrintedTypeVisitor {
            type Value = PrintedTypeField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an energy type or a list of energy types")
            }

            // Parsed by `EnergyType`'s own Deserialize, so an unknown type keeps serde's usual
            // "unknown variant" message.
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                EnergyType::deserialize(serde::de::value::StrDeserializer::<E>::new(value))
                    .map(PrintedTypeField::One)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                seq: A,
            ) -> Result<Self::Value, A::Error> {
                Vec::<EnergyType>::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
                    .map(PrintedTypeField::List)
            }
        }
        deserializer.deserialize_any(PrintedTypeVisitor)
    }
}

impl TryFrom<PokemonCardWire> for PokemonCardData {
    type Error = String;

    fn try_from(wire: PokemonCardWire) -> Result<Self, Self::Error> {
        let (energy_type, secondary_energy_type) = normalise_printed_types(
            wire.energy_type,
            wire.secondary_energy_type,
            wire.energy_types,
        )
        .map_err(|problem| format!("Pokémon card {:?}: {problem}", wire.id))?;
        Ok(PokemonCardData {
            id: wire.id,
            name: wire.name,
            stage: wire.stage,
            evolves_from: wire.evolves_from,
            hp: wire.hp,
            energy_type,
            secondary_energy_type,
            ability: wire.ability,
            attacks: wire.attacks,
            weakness: wire.weakness,
            retreat_cost: wire.retreat_cost,
            rarity: wire.rarity,
            booster_pack: wire.booster_pack,
        })
    }
}

/// The printed-type fields of a `PokemonCardWire` as (primary, optional secondary). See
/// `PokemonCardWire` for the accepted shapes.
fn normalise_printed_types(
    energy_type: Option<PrintedTypeField>,
    secondary_energy_type: Option<EnergyType>,
    energy_types: Option<Vec<EnergyType>>,
) -> Result<(EnergyType, Option<EnergyType>), String> {
    // A one-type `energy_type` with no `secondary_energy_type`: beside an `energy_types` list it may
    // be just the list's first entry (the transitional shape that keeps old readers working).
    let mut lone_primary = None;
    // The set that `energy_type` (+ `secondary_energy_type`) gives, if `energy_type` is present.
    let from_energy_type = match (energy_type, secondary_energy_type) {
        (Some(PrintedTypeField::One(primary)), secondary) => {
            if secondary.is_none() {
                lone_primary = Some(primary);
            }
            Some(std::iter::once(primary).chain(secondary).collect::<Vec<_>>())
        }
        (Some(PrintedTypeField::List(types)), None) => Some(types),
        // A list is the whole printed set: a `secondary_energy_type` beside it may only repeat
        // the list's second entry.
        (Some(PrintedTypeField::List(types)), Some(secondary)) => {
            if types.len() != 2 || types[1] != secondary {
                return Err(format!(
                    "`secondary_energy_type` {secondary:?} disagrees with the `energy_type` list {types:?}"
                ));
            }
            Some(types)
        }
        (None, Some(secondary)) => {
            return Err(format!(
                "`secondary_energy_type` {secondary:?} is given without `energy_type`"
            ));
        }
        (None, None) => None,
    };
    let types = match (from_energy_type, energy_types) {
        (Some(_), Some(energy_types))
            if lone_primary.is_some() && energy_types.first() == lone_primary.as_ref() =>
        {
            energy_types
        }
        (Some(from_energy_type), Some(energy_types)) if from_energy_type != energy_types => {
            return Err(format!(
                "`energy_types` {energy_types:?} disagrees with `energy_type` + `secondary_energy_type` {from_energy_type:?}"
            ));
        }
        (Some(types), _) | (None, Some(types)) => types,
        (None, None) => return Err("missing field `energy_type` (or `energy_types`)".to_string()),
    };
    match types[..] {
        [primary] => Ok((primary, None)),
        [primary, secondary] if primary != secondary => Ok((primary, Some(secondary))),
        [primary, _] => Err(format!("printed type {primary:?} is given twice")),
        [] => Err("the printed type list is empty".to_string()),
        _ => Err(format!(
            "{} printed types {types:?}; a Pokémon card has one or two",
            types.len()
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrainerType {
    Supporter,
    Item,
    Tool,
    Fossil,
    Stadium,
}

impl TrainerType {
    /// Whether a card of this type is a card of the printed kind `printed`. A Fossil's printed kind is Item (rules/01,
    /// rules/04 §6): it is an "Item card" wherever a card text says so, though the engine plays it as a 40-HP Basic.
    /// Every other type matches only itself.
    pub fn is_printed_as(&self, printed: &TrainerType) -> bool {
        // G11 (P3) of rules switch 2's revert switches: off, every type matches only itself, as before.
        self == printed
            || (crate::actions::fossil_as_item_on()
                && *printed == TrainerType::Item
                && *self == TrainerType::Fossil)
    }
}

/// Represents the data of a single trainer card. See [`TrainerCard`], the handle the game passes
/// around.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct TrainerCardData {
    pub id: String,
    pub trainer_card_type: TrainerType,
    pub name: String,
    pub effect: String,
    pub rarity: String,
    pub booster_pack: String,
}

/// What can be worked out once from a trainer card's printed data.
#[derive(Clone, Copy)]
struct TrainerFacts {
    card_id: Option<CardId>,
    /// `trainer_identity::canonical_trainer_id`'s answer.
    canonical_id: Option<CardId>,
    /// A number per distinct effect text. `tools::tool_count` and `stadiums::has_stadium` compare
    /// these, as printings of one effect have one number.
    effect_id: u32,
    text: EffectTextFacts,
}

fn effect_text_id(text: &str) -> u32 {
    static IDS: LazyLock<Mutex<FastMap<String, u32>>> = LazyLock::new(Default::default);
    let mut ids = IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let next = ids.len() as u32;
    *ids.entry(text.to_string()).or_insert(next)
}

pub struct TrainerEntry {
    data: TrainerCardData,
    facts: OnceLock<TrainerFacts>,
}

interned_handle!(TrainerCard, TrainerEntry, TrainerCardData);

impl TrainerCard {
    /// The one handle for this card's printed data.
    pub fn new(data: TrainerCardData) -> Self {
        static TABLE: LazyLock<Mutex<HashMap<String, Vec<TrainerCard>>>> = LazyLock::new(Default::default);
        let mut table = TABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let same_id = table.entry(data.id.clone()).or_default();
        if let Some(found) = same_id.iter().find(|card| *card.data() == data) {
            return *found;
        }
        let handle = Self::leak(data);
        same_id.push(handle);
        handle
    }

    #[inline]
    fn facts(self) -> &'static TrainerFacts {
        self.entry().facts.get_or_init(|| {
            let data = self.data();
            let card_id = CardId::from_card_id(&data.id);
            TrainerFacts {
                card_id,
                canonical_id: crate::trainer_identity::canonical_id_of(card_id, &data.effect),
                effect_id: effect_text_id(&data.effect),
                text: EffectTextFacts::of(&data.effect),
            }
        })
    }

    /// Two trainer cards have the same number exactly when their effect texts are equal.
    #[inline]
    pub(crate) fn effect_id(self) -> u32 {
        self.facts().effect_id
    }

    #[inline]
    pub(crate) fn card_id(self) -> Option<CardId> {
        self.facts().card_id
    }

    #[inline]
    pub(crate) fn text_facts(self) -> EffectTextFacts {
        self.facts().text
    }

    #[inline]
    pub(crate) fn canonical_id(self) -> Option<CardId> {
        self.facts().canonical_id
    }
}

impl PartialEq for TrainerCard {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 || self.id == other.id
    }
}
impl Eq for TrainerCard {}
impl Hash for TrainerCard {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Card {
    Pokemon(PokemonCard),
    Trainer(TrainerCard),
    /// A count-preserving placeholder for a card whose identity is not observable.
    ///
    /// This is deliberately not a card from the catalog and must never be played or
    /// included in a legal deck. It exists only in sanitized observations/search worlds.
    Unknown,
}
impl Hash for Card {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.id.hash(state),
            Card::Trainer(trainer_card) => trainer_card.id.hash(state),
            Card::Unknown => "Unknown".hash(state),
        }
    }
}
impl Card {
    pub fn get_id(&self) -> String {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.id.clone(),
            Card::Trainer(trainer_card) => trainer_card.id.clone(),
            Card::Unknown => "Unknown".to_string(),
        }
    }

    pub fn get_name(&self) -> String {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.name.clone(),
            Card::Trainer(trainer_card) => trainer_card.name.clone(),
            Card::Unknown => "Unknown".to_string(),
        }
    }

    /// [`Self::get_id`] without the copy.
    #[inline]
    pub fn id_str(&self) -> &'static str {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.data().id.as_str(),
            Card::Trainer(trainer_card) => trainer_card.data().id.as_str(),
            Card::Unknown => "Unknown",
        }
    }

    /// [`Self::get_name`] without the copy.
    #[inline]
    pub fn name_str(&self) -> &'static str {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.data().name.as_str(),
            Card::Trainer(trainer_card) => trainer_card.data().name.as_str(),
            Card::Unknown => "Unknown",
        }
    }

    /// [`Self::get_attacks`] without the copy.
    #[inline]
    pub fn attacks(&self) -> &'static [Attack] {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.data().attacks.as_slice(),
            _ => &[],
        }
    }

    /// [`Self::get_retreat_cost`] without the copy.
    #[inline]
    pub fn retreat_cost_slice(&self) -> Option<&'static [EnergyType]> {
        match self {
            Card::Pokemon(pokemon_card) => Some(pokemon_card.data().retreat_cost.as_slice()),
            _ => None, // Fossils
        }
    }

    /// [`Self::get_ability`] without the copy.
    #[inline]
    pub fn ability_ref(&self) -> Option<&'static Ability> {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.data().ability.as_ref(),
            _ => None,
        }
    }

    /// The mechanic mapped to this card's printed Ability, looked up once per card.
    #[inline]
    pub(crate) fn printed_ability_mechanic(&self) -> Option<&'static AbilityMechanic> {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.facts().ability_mechanic,
            _ => None,
        }
    }

    /// Whether this card's printed Ability switches off the Abilities of Basic Pokémon.
    #[inline]
    pub(crate) fn suppresses_basic_abilities(&self) -> bool {
        matches!(self, Card::Pokemon(pokemon_card) if pokemon_card.facts().suppresses_basic_abilities)
    }

    /// [`EffectTextFacts`] of this card's printed Ability; all false without one.
    #[inline]
    pub(crate) fn ability_text_facts(&self) -> EffectTextFacts {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.facts().ability_text,
            _ => EffectTextFacts::default(),
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Card::Unknown)
    }

    pub(crate) fn get_attacks(&self) -> Vec<Attack> {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.attacks.clone(),
            _ => vec![],
        }
    }

    pub fn get_retreat_cost(&self) -> Option<Vec<EnergyType>> {
        match self {
            Card::Pokemon(pokemon_card) => Some(pokemon_card.retreat_cost.clone()),
            _ => None, // Fossils
        }
    }

    pub(crate) fn is_ex(&self) -> bool {
        // A pokemon is EX if after splitting by spaces in the name, the last word is "EX"
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.facts().is_ex,
            _ => false,
        }
    }

    pub(crate) fn is_mega(&self) -> bool {
        // A pokemon is Mega if the name starts with "Mega "
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.facts().is_mega,
            _ => false,
        }
    }

    pub(crate) fn get_knockout_points(&self) -> u8 {
        if self.is_unknown() {
            return 0;
        }
        // Mega pokemon are worth 3 points, ex pokemon are worth 2, regular pokemon are worth 1
        if self.is_mega() {
            3
        } else if self.is_ex() {
            2
        } else {
            1
        }
    }

    pub(crate) fn get_ability(&self) -> Option<Ability> {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.ability.clone(),
            _ => None,
        }
    }

    pub(crate) fn is_support(&self) -> bool {
        match self {
            Card::Trainer(trainer_card) => trainer_card.trainer_card_type == TrainerType::Supporter,
            _ => false,
        }
    }

    /// The *primary* printed type of a Pokémon card (`None` otherwise). A value, for code that
    /// needs one type as data; ask "is this a [X] Pokémon?" with [`Self::is_type`] instead.
    /// Its only caller left is the Python binding.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(crate) fn get_type(&self) -> Option<EnergyType> {
        match self {
            Card::Pokemon(pokemon_card) => Some(pokemon_card.energy_type),
            _ => None,
        }
    }

    /// Every printed type of a Pokémon card ([`PokemonCard::printed_types`]); empty for a Trainer
    /// or an Unknown card. Same name and meaning as upstream deckgym #374.
    pub fn get_types(&self) -> Vec<EnergyType> {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.printed_types(),
            _ => vec![],
        }
    }

    /// Whether this is a Pokémon card printed as `energy_type`, counting either type of a
    /// dual-type card; `false` for a Trainer or an Unknown card (upstream deckgym #374's
    /// `is_type`). Printed only: Abilities such as Urshifu's Double Type are counted by
    /// `State::pokemon_is_type`, not here.
    pub fn is_type(&self, energy_type: EnergyType) -> bool {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.has_printed_type(energy_type),
            _ => false,
        }
    }

    pub fn get_card_id(&self) -> CardId {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.facts().card_id,
            Card::Trainer(trainer_card) => trainer_card.card_id(),
            Card::Unknown => CardId::from_card_id("Unknown"),
        }
        .expect("Card ID should be valid")
    }

    pub fn is_basic(&self) -> bool {
        match self {
            Card::Pokemon(pokemon_card) => pokemon_card.stage == BASIC_STAGE,
            _ => false,
        }
    }

    pub fn is_fossil(&self) -> bool {
        match self {
            Card::Trainer(trainer_card) => trainer_card.trainer_card_type == TrainerType::Fossil,
            _ => false,
        }
    }

    /// An Item card, a Fossil included (its printed kind; `TrainerType::is_printed_as`).
    pub fn is_item(&self) -> bool {
        matches!(self, Card::Trainer(t) if t.trainer_card_type.is_printed_as(&TrainerType::Item))
    }

    pub fn as_trainer(&self) -> TrainerCard {
        match self {
            Card::Trainer(trainer_card) => *trainer_card,
            _ => panic!("Card is not a Trainer"),
        }
    }

    /// Whether `evolution_card` evolves from this card by the *printed* rule (name match).
    ///
    /// Ability-granted evolution (Eevee's Veevee 'volve) is deliberately not handled here: it
    /// depends on the board, because Power of Alchemy switches off Basic Pokémon's Abilities.
    /// Use `hooks::can_evolve_into` for a Pokémon that is in play.
    pub fn can_evolve_into(&self, evolution_card: &Card) -> bool {
        matches!(evolution_card, Card::Pokemon(evolution_pokemon)
            if evolution_pokemon.evolves_from.as_deref() == Some(self.name_str()))
    }
}

/// What the generated `database.rs` writes: the printed fields as static data, under the names it
/// has always used. [`index_by_card_id`] turns them into the handles a game uses. Without a
/// `.to_string()` or a `vec!` per field, that file is nearly free to compile.
pub(crate) mod literals {
    use super::{AttackData, CardId, HashMap, PokemonCardData, TrainerCardData};
    pub(crate) use super::{EnergyType, TrainerType};

    pub(crate) struct Ability {
        pub title: &'static str,
        pub effect: &'static str,
    }

    pub(crate) struct Attack {
        pub energy_required: &'static [EnergyType],
        pub title: &'static str,
        pub fixed_damage: u32,
        pub effect: Option<&'static str>,
    }

    pub(crate) struct PokemonCard {
        pub id: &'static str,
        pub name: &'static str,
        pub stage: u8,
        pub evolves_from: Option<&'static str>,
        pub hp: u32,
        pub energy_type: EnergyType,
        pub secondary_energy_type: Option<EnergyType>,
        pub ability: Option<Ability>,
        pub attacks: &'static [Attack],
        pub weakness: Option<EnergyType>,
        pub retreat_cost: &'static [EnergyType],
        pub rarity: &'static str,
        pub booster_pack: &'static str,
    }

    pub(crate) struct TrainerCard {
        pub id: &'static str,
        pub trainer_card_type: TrainerType,
        pub name: &'static str,
        pub effect: &'static str,
        pub rarity: &'static str,
        pub booster_pack: &'static str,
    }

    pub(crate) enum Card {
        Pokemon(PokemonCard),
        Trainer(TrainerCard),
    }

    impl From<Card> for super::Card {
        fn from(card: Card) -> Self {
            match card {
                Card::Pokemon(p) => super::Card::Pokemon(super::PokemonCard::new(PokemonCardData {
                    id: p.id.to_string(),
                    name: p.name.to_string(),
                    stage: p.stage,
                    evolves_from: p.evolves_from.map(str::to_string),
                    hp: p.hp,
                    energy_type: p.energy_type,
                    secondary_energy_type: p.secondary_energy_type,
                    ability: p.ability.map(|ability| super::Ability {
                        title: ability.title.to_string(),
                        effect: ability.effect.to_string(),
                    }),
                    attacks: p
                        .attacks
                        .iter()
                        .map(|attack| {
                            super::Attack::new(AttackData {
                                energy_required: attack.energy_required.to_vec(),
                                title: attack.title.to_string(),
                                fixed_damage: attack.fixed_damage,
                                effect: attack.effect.map(str::to_string),
                            })
                        })
                        .collect(),
                    weakness: p.weakness,
                    retreat_cost: p.retreat_cost.to_vec(),
                    rarity: p.rarity.to_string(),
                    booster_pack: p.booster_pack.to_string(),
                })),
                Card::Trainer(t) => super::Card::Trainer(super::TrainerCard::new(TrainerCardData {
                    id: t.id.to_string(),
                    trainer_card_type: t.trainer_card_type,
                    name: t.name.to_string(),
                    effect: t.effect.to_string(),
                    rarity: t.rarity.to_string(),
                    booster_pack: t.booster_pack.to_string(),
                })),
            }
        }
    }

    /// The catalog as a table indexed by `CardId as usize`, so looking a card up is one array read.
    pub(crate) fn index_by_card_id(map: HashMap<CardId, Card>) -> Vec<Option<super::Card>> {
        let size = map.keys().map(|id| *id as usize + 1).max().unwrap_or(0);
        let mut table = vec![None; size];
        for (id, card) in map {
            table[id as usize] = Some(card.into());
        }
        table
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusCondition {
    Poisoned,
    Paralyzed,
    Asleep,
    Burned,
    Confused,
}

impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Card::Pokemon(pokemon_card) => write!(f, "{}", pokemon_card.name),
            Card::Trainer(trainer_card) => write!(f, "{}", trainer_card.name),
            Card::Unknown => write!(f, "Unknown"),
        }
    }
}

impl fmt::Display for EnergyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnergyType::Grass => write!(f, "Grass"),
            EnergyType::Fire => write!(f, "Fire"),
            EnergyType::Water => write!(f, "Water"),
            EnergyType::Lightning => write!(f, "Lightning"),
            EnergyType::Psychic => write!(f, "Psychic"),
            EnergyType::Fighting => write!(f, "Fighting"),
            EnergyType::Darkness => write!(f, "Darkness"),
            EnergyType::Metal => write!(f, "Metal"),
            EnergyType::Dragon => write!(f, "Dragon"),
            EnergyType::Colorless => write!(f, "Colorless"),
        }
    }
}

impl fmt::Debug for PokemonCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            write!(f, "{}", self.name)
        } else {
            write!(f, "{} {}", self.id, self.name)
        }
    }
}

impl fmt::Debug for TrainerCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            write!(f, "{}", self.name)
        } else {
            write!(f, "{} {}", self.id, self.name)
        }
    }
}

/// Cards and attacks are `Copy` handles: everything a caller can see of them must be what it was
/// when they were plain structs, and a test's edit must stay private to its copy.
#[cfg(test)]
mod handle_tests {
    use super::*;
    use crate::{actions::SimpleAction, database::get_card_by_enum, test_support::nth_attack};

    fn pokemon(id: CardId) -> PokemonCard {
        match get_card_by_enum(id) {
            Card::Pokemon(pokemon) => pokemon,
            other => panic!("expected a Pokémon, got {other:?}"),
        }
    }

    fn trainer(id: CardId) -> TrainerCard {
        match get_card_by_enum(id) {
            Card::Trainer(trainer) => trainer,
            other => panic!("expected a Trainer, got {other:?}"),
        }
    }

    #[test]
    fn debug_text_is_what_the_plain_structs_printed() {
        let card = get_card_by_enum(CardId::A1001Bulbasaur);
        assert_eq!(format!("{card:?}"), "Pokemon(A1 001 Bulbasaur)");
        assert_eq!(format!("{:#?}", pokemon(CardId::A1001Bulbasaur)), "Bulbasaur");
        assert_eq!(format!("{:?}", trainer(CardId::PA001Potion)), "P-A 001 Potion");
        let attack = nth_attack(CardId::A1001Bulbasaur, 0);
        assert_eq!(
            format!("{attack:?}"),
            "Attack { energy_required: [Grass, Colorless], title: \"Vine Whip\", fixed_damage: 40, effect: None }"
        );
        assert_eq!(
            format!("{:?}", SimpleAction::Attack(attack)),
            "Attack(Attack { energy_required: [Grass, Colorless], title: \"Vine Whip\", fixed_damage: 40, effect: None })"
        );
    }

    #[test]
    fn json_round_trips_to_the_same_entry() {
        for id in [CardId::A1001Bulbasaur, CardId::A1003Venusaur, CardId::PA001Potion, CardId::B3081MegaLucarioEx] {
            let card = get_card_by_enum(id);
            let json = serde_json::to_string(&card).unwrap();
            let back: Card = serde_json::from_str(&json).unwrap();
            assert_eq!(back, card);
            assert_eq!(serde_json::to_string(&back).unwrap(), json, "the bytes must survive");
            // The same printed data interns to one entry, whichever way it arrived.
            match (back, card) {
                (Card::Pokemon(a), Card::Pokemon(b)) => assert!(std::ptr::eq(a.data(), b.data())),
                (Card::Trainer(a), Card::Trainer(b)) => assert!(std::ptr::eq(a.data(), b.data())),
                _ => panic!("the kind changed"),
            }
        }
        let attack = nth_attack(CardId::A1003Venusaur, 0);
        let json = serde_json::to_string(&attack).unwrap();
        assert!(json.starts_with("{\"energy_required\":["), "{json}");
        let back: Attack = serde_json::from_str(&json).unwrap();
        assert_eq!(back, attack);
        assert!(std::ptr::eq(back.data(), attack.data()));
    }

    #[test]
    fn a_new_attack_interns_by_its_whole_text() {
        let data = AttackData {
            energy_required: vec![EnergyType::Fire],
            title: "A test attack".to_string(),
            fixed_damage: 30,
            effect: Some("A test effect.".to_string()),
        };
        let a: Attack = data.clone().into();
        let b: Attack = data.clone().into();
        assert!(std::ptr::eq(a.data(), b.data()));
        let other: Attack = AttackData { fixed_damage: 31, ..data }.into();
        assert_ne!(a, other, "attacks compare by every field, as the derive did");
    }

    #[test]
    fn an_edit_stays_on_its_own_copy() {
        let original = pokemon(CardId::A1001Bulbasaur);
        let hp = original.hp;
        let mut edited = original;
        edited.hp = hp + 10;
        assert_eq!(edited.hp, hp + 10);
        assert_eq!(original.hp, hp, "the other handle must not see the edit");
        assert_eq!(pokemon(CardId::A1001Bulbasaur).hp, hp, "nor must the catalog");
        assert_eq!(edited, original, "a card's identity is its id, as before");

        let mut attack = nth_attack(CardId::A1001Bulbasaur, 0);
        attack.fixed_damage += 5;
        assert_ne!(attack, nth_attack(CardId::A1001Bulbasaur, 0));
        assert_eq!(nth_attack(CardId::A1001Bulbasaur, 0).fixed_damage, 40);
    }

    #[test]
    fn facts_follow_an_edit_of_the_printed_data() {
        let mut card = pokemon(CardId::A1001Bulbasaur);
        assert!(!Card::Pokemon(card).is_ex());
        assert_eq!(Card::Pokemon(card).get_knockout_points(), 1);
        card.name = "Bulbasaur ex".to_string();
        assert!(Card::Pokemon(card).is_ex(), "an edited copy works its facts out afresh");
        assert_eq!(Card::Pokemon(card).get_knockout_points(), 2);
        card.name = "Mega Bulbasaur ex".to_string();
        assert_eq!(Card::Pokemon(card).get_knockout_points(), 3);
    }

    #[test]
    fn every_catalog_card_reads_back_with_its_id_and_mechanics() {
        use strum::IntoEnumIterator;
        for id in CardId::iter() {
            let card = get_card_by_enum(id);
            assert_eq!(card.get_card_id(), id);
            assert_eq!(card.id_str(), card.get_id());
            assert_eq!(card.name_str(), card.get_name());
            assert_eq!(card.attacks(), card.get_attacks().as_slice());
            assert_eq!(
                card.printed_ability_mechanic(),
                card.get_ability().and_then(|ability| ability_mechanic_from_effect(&ability.effect))
            );
            for attack in card.attacks() {
                assert_eq!(
                    attack.mechanic(),
                    attack.effect.as_deref().and_then(|effect| EFFECT_MECHANIC_MAP.get(effect))
                );
            }
        }
    }
}
