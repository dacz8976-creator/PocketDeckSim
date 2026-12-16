//! vn (big-swings sprint): a small trained evaluator at the leaves of km's search.
//!
//! The model is a plain feed-forward net (or logistic regression, the same with no hidden layer) over
//! [`super::vn_features`]. Inference uses fixed arrays on the stack: no heap per call. The search value
//! is `2 * P(win) - 1`, so a chance node's average is an expected result, and a finished game is exactly
//! +1, -1 or 0, which no live position's value can reach.

use std::sync::{Arc, OnceLock};

use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};

use super::expectiminimax_player::{ExpectiMiniMaxPlayer, ValueFunction};
use super::public_reply::PublicReplyProvenance;
use super::value_functions;
use super::vn_features::{vn_features_ex, vn_features_without_km_ex, VN_KM_FEATURES, VN_NUM_FEATURES};
use super::{Player, PlayerCode};
use crate::actions::Action;
use crate::observation::{with_public_pricing, PlayerObservation};
use crate::state::GameOutcome;
use crate::{Deck, State};

const MAGIC: &[u8; 4] = b"VNM1";
const MAX_WIDTH: usize = 512;
const CLIP: f32 = 8.0;

/// The model used by a plain `vn<N>` when `VN_MODEL` isn't set. Empty until a candidate is chosen.
static EMBEDDED: &[u8] = include_bytes!("vn_default.vnm");

struct Layer {
    n_in: usize,
    n_out: usize,
    /// Column-major: the weights from input `i` to every output are `w[i * n_out..(i + 1) * n_out]`.
    w: Vec<f32>,
    b: Vec<f32>,
}

struct Member {
    inv_std: [f32; VN_NUM_FEATURES],
    /// The first layer folded with the scaling: it takes raw features, clamped to `low`..`high`, which is the
    /// trainer's clip at 8 standard deviations.
    low: [f32; VN_NUM_FEATURES],
    high: [f32; VN_NUM_FEATURES],
    /// Inputs with any weight: a blanked feature costs nothing.
    used: Vec<usize>,
    layers: Vec<Layer>,
    avx2: bool,
}

/// One net, or several whose log-odds are averaged.
pub struct VnModel {
    members: Vec<Member>,
}

fn read_u32(bytes: &[u8], at: &mut usize) -> Result<u32, String> {
    let end = *at + 4;
    let slice = bytes.get(*at..end).ok_or("model file ends early")?;
    *at = end;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_f32s(bytes: &[u8], at: &mut usize, n: usize) -> Result<Vec<f32>, String> {
    let end = *at + 4 * n;
    let slice = bytes.get(*at..end).ok_or("model file ends early")?;
    *at = end;
    Ok(slice.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
}

impl VnModel {
    pub fn from_bytes(bytes: &[u8]) -> Result<VnModel, String> {
        Ok(VnModel { members: vec![Member::from_bytes(bytes)?] })
    }

    /// `path`, or several paths joined by ':' for an ensemble.
    pub fn load(path: &str) -> Result<VnModel, String> {
        let mut members = Vec::new();
        for one in path.split(':') {
            let bytes = std::fs::read(one).map_err(|e| format!("can't read model {one}: {e}"))?;
            members.push(Member::from_bytes(&bytes).map_err(|e| format!("{one}: {e}"))?);
        }
        Ok(VnModel { members })
    }

    /// Whether this model reads km's terms at all (a trainer blanks an ignored feature with `inv_std` 0).
    pub fn reads_km(&self) -> bool {
        self.members.iter().any(|m| m.inv_std[VN_NUM_FEATURES - VN_KM_FEATURES..].iter().any(|v| *v != 0.0))
    }

    /// The log-odds that the viewing player wins.
    pub fn logit(&self, x: &[f32; VN_NUM_FEATURES]) -> f32 {
        if self.members.len() == 1 {
            return self.members[0].logit(x);
        }
        self.members.iter().map(|m| m.logit(x)).sum::<f32>() / self.members.len() as f32
    }
}

impl Member {
    /// See the trainer (`vn_train/train.py`) for the writer of this format.
    fn from_bytes(bytes: &[u8]) -> Result<Member, String> {
        if bytes.get(0..4) != Some(MAGIC.as_slice()) {
            return Err("not a vn model file".into());
        }
        let mut at = 4;
        let n_features = read_u32(bytes, &mut at)? as usize;
        if n_features != VN_NUM_FEATURES {
            return Err(format!("model has {n_features} features, this build has {VN_NUM_FEATURES}"));
        }
        let n_layers = read_u32(bytes, &mut at)? as usize;
        let mut sizes = Vec::with_capacity(n_layers);
        for _ in 0..n_layers {
            sizes.push(read_u32(bytes, &mut at)? as usize);
        }
        if sizes.last() != Some(&1) || sizes.iter().any(|s| *s == 0 || *s > MAX_WIDTH) {
            return Err(format!("bad layer sizes {sizes:?}"));
        }
        let mut mean = [0f32; VN_NUM_FEATURES];
        mean.copy_from_slice(&read_f32s(bytes, &mut at, VN_NUM_FEATURES)?);
        let mut inv_std = [0f32; VN_NUM_FEATURES];
        inv_std.copy_from_slice(&read_f32s(bytes, &mut at, VN_NUM_FEATURES)?);
        let mut layers: Vec<Layer> = Vec::with_capacity(n_layers);
        let mut n_in = VN_NUM_FEATURES;
        for n_out in sizes {
            let w = read_f32s(bytes, &mut at, n_in * n_out)?;
            let b = read_f32s(bytes, &mut at, n_out)?;
            layers.push(Layer { n_in, n_out, w, b });
            n_in = n_out;
        }
        if at != bytes.len() {
            return Err("model file has trailing bytes".into());
        }
        // Fold the scaling into the first layer: w' = w * inv_std, b' = b - sum(w * mean * inv_std).
        let mut low = [f32::NEG_INFINITY; VN_NUM_FEATURES];
        let mut high = [f32::INFINITY; VN_NUM_FEATURES];
        let mut used = Vec::new();
        {
            let first = &mut layers[0];
            let n_out = first.n_out;
            for i in 0..VN_NUM_FEATURES {
                let weights = &mut first.w[i * n_out..(i + 1) * n_out];
                if inv_std[i] == 0.0 {
                    weights.fill(0.0);
                    continue;
                }
                used.push(i);
                low[i] = mean[i] - CLIP / inv_std[i];
                high[i] = mean[i] + CLIP / inv_std[i];
                for (j, w) in weights.iter_mut().enumerate() {
                    first.b[j] -= *w * mean[i] * inv_std[i];
                    *w *= inv_std[i];
                }
            }
        }
        #[cfg(target_arch = "x86_64")]
        let avx2 = std::is_x86_feature_detected!("avx2");
        #[cfg(not(target_arch = "x86_64"))]
        let avx2 = false;
        Ok(Member { inv_std, low, high, used, layers, avx2 })
    }

    fn logit(&self, x: &[f32; VN_NUM_FEATURES]) -> f32 {
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: `avx2` is true only when the CPU reported the feature.
            return unsafe { self.forward_avx2(x) };
        }
        self.forward(x)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn forward_avx2(&self, x: &[f32; VN_NUM_FEATURES]) -> f32 {
        self.forward(x)
    }

    #[inline(always)]
    fn forward(&self, x: &[f32; VN_NUM_FEATURES]) -> f32 {
        let mut left = [0f32; MAX_WIDTH];
        let mut right = [0f32; MAX_WIDTH];
        // The first layer, on raw clamped features.
        let first = &self.layers[0];
        let out = &mut left[..first.n_out];
        out.copy_from_slice(&first.b);
        for &i in &self.used {
            let value = x[i].clamp(self.low[i], self.high[i]);
            if value != 0.0 {
                let weights = &first.w[i * first.n_out..(i + 1) * first.n_out];
                for (o, w) in out.iter_mut().zip(weights) {
                    *o += *w * value;
                }
            }
        }
        let mut in_left = true;
        for layer in &self.layers[1..] {
            let (from, to): (&mut [f32], &mut [f32]) =
                if in_left { (&mut left[..], &mut right[..]) } else { (&mut right[..], &mut left[..]) };
            let out = &mut to[..layer.n_out];
            out.copy_from_slice(&layer.b);
            for (i, value) in from[..layer.n_in].iter().enumerate() {
                // The previous layer's ReLU: a dead unit passes nothing on.
                if *value > 0.0 {
                    let weights = &layer.w[i * layer.n_out..(i + 1) * layer.n_out];
                    for (o, w) in out.iter_mut().zip(weights) {
                        *o += *w * *value;
                    }
                }
            }
            in_left = !in_left;
        }
        if in_left {
            left[0]
        } else {
            right[0]
        }
    }
}

static SLOTS: [OnceLock<Arc<VnModel>>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];

/// The model of a player code's slot: `vn<N>` reads `VN_MODEL`, or the embedded model; `vnb<N>` reads
/// `VN_MODEL_B`; `vnc<N>` reads `VN_MODEL_C`. Loaded once per process, shared by every game.
pub fn model_for_slot(slot: usize) -> Arc<VnModel> {
    SLOTS[slot]
        .get_or_init(|| {
            let var = ["VN_MODEL", "VN_MODEL_B", "VN_MODEL_C"][slot];
            let model = match std::env::var(var) {
                Ok(path) => VnModel::load(&path),
                Err(_) if slot == 0 => VnModel::from_bytes(EMBEDDED),
                Err(_) => Err(format!("{var} is not set")),
            };
            Arc::new(model.unwrap_or_else(|e| panic!("vn model for slot {slot}: {e}")))
        })
        .clone()
}

/// `vns<K>_<depth>`: km's search with the model at the leaves, its root scores averaged over K samples of the player's
/// own deck order. A single sample lets the search plan around cards it has only imagined on top of the deck.
pub struct MultiSamplePlayer {
    pub search: ExpectiMiniMaxPlayer,
    pub samples: usize,
}

impl std::fmt::Debug for MultiSamplePlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MultiSamplePlayer(samples: {})", self.samples)
    }
}

impl Player for MultiSamplePlayer {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let mut observation_rng = StdRng::seed_from_u64(rng.clone().next_u64() ^ 0x50444c5f4f425331);
        let provenance = PublicReplyProvenance::from_observation(observation);
        let mut totals = vec![0.0; actions.len()];
        let search = &self.search;
        for _ in 0..self.samples.max(1) {
            let state = observation.search_state(&mut observation_rng);
            let scores = with_public_pricing(|| search.score_candidates(rng, &state, actions, provenance));
            for (total, (score, _)) in totals.iter_mut().zip(scores.iter()) {
                *total += score;
            }
        }
        let mut best = 0;
        for i in 1..totals.len() {
            if totals[i] >= totals[best] {
                best = i;
            }
        }
        actions[best].clone()
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, actions: &[Action]) -> Action {
        self.search.decide_omniscient(rng, state, actions)
    }

    fn get_deck(&self) -> Deck {
        self.search.get_deck()
    }
}

/// Used only to generate training data: a search player whose root scores get Gumbel noise of scale `sigma`
/// before the choice, a soft version of its move. It varies play among moves it scores about equal, which is
/// where a better evaluator could differ, and leaves wide differences (a knockout, a win) alone.
pub struct NoisyRootPlayer {
    pub search: ExpectiMiniMaxPlayer,
    pub sigma: f64,
}

impl std::fmt::Debug for NoisyRootPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NoisyRootPlayer(sigma: {})", self.sigma)
    }
}

impl Player for NoisyRootPlayer {
    fn decision_fn(&mut self, rng: &mut StdRng, observation: &PlayerObservation, actions: &[Action]) -> Action {
        let mut observation_rng = StdRng::seed_from_u64(rng.clone().next_u64() ^ 0x50444c5f4f425331);
        let state = observation.search_state(&mut observation_rng);
        let search = &self.search;
        let provenance = PublicReplyProvenance::from_observation(observation);
        let scores = with_public_pricing(|| search.score_candidates(rng, &state, actions, provenance));
        let (mut best, mut best_value) = (0, f64::NEG_INFINITY);
        for (i, (score, _)) in scores.iter().enumerate() {
            let u: f64 = rng.gen::<f64>().max(1e-12);
            let value = score + self.sigma * -(-u.ln()).ln();
            if value > best_value {
                best = i;
                best_value = value;
            }
        }
        actions[best].clone()
    }

    fn decide_omniscient(&mut self, rng: &mut StdRng, state: &State, actions: &[Action]) -> Action {
        self.search.decide_omniscient(rng, state, actions)
    }

    fn get_deck(&self) -> Deck {
        self.search.get_deck()
    }
}

/// [`NoisyRootPlayer`] for km<N> or a vn code. Any other code gets no noise version.
pub fn noisy_player(deck: Deck, code: &PlayerCode, sigma: f64) -> Box<dyn Player> {
    if let PlayerCode::VNetWide { widths, slot, end_turn_leaves } = code {
        return Box::new(super::vn_search::VnSearchPlayer {
            deck,
            widths: widths.clone(),
            value_function: vn_value_function(model_for_slot(*slot)),
            end_turn_leaves: *end_turn_leaves,
            root_noise: sigma,
        });
    }
    let (max_depth, value_function): (usize, ValueFunction) = match code {
        PlayerCode::KM { max_depth } => (*max_depth, Box::new(value_functions::public_clock_effect_km_value_function)),
        PlayerCode::VNet { max_depth, slot } => (*max_depth, vn_value_function(model_for_slot(*slot))),
        other => panic!("no noisy version of {other:?}"),
    };
    Box::new(NoisyRootPlayer {
        search: ExpectiMiniMaxPlayer {
            deck,
            max_depth,
            write_debug_trees: false,
            value_function,
            opponent_ply: 0,
            consistent_horizon: false,
            soft_opponent: false,
        },
        sigma,
    })
}

/// The evaluator as a plain function, for code that takes one (the whole-turn planner's `_evn`): slot 0's model.
pub fn vn_static_value(state: &State, myself: usize) -> f64 {
    vn_static_value_ex(state, myself, false)
}

/// [`vn_static_value`] for the player code's `_q1`: a random-target attack's damage features read its expected damage to
/// the opposing Active.
pub fn vn_static_value_spread(state: &State, myself: usize) -> f64 {
    vn_static_value_ex(state, myself, true)
}

fn vn_static_value_ex(state: &State, myself: usize, spread: bool) -> f64 {
    static MODEL: OnceLock<Arc<VnModel>> = OnceLock::new();
    static READS_KM: OnceLock<bool> = OnceLock::new();
    let model = MODEL.get_or_init(|| model_for_slot(0));
    let reads_km = *READS_KM.get_or_init(|| model.reads_km());
    if let Some(outcome) = state.winner {
        return match outcome {
            GameOutcome::Win(winner) if winner == myself => 1.0,
            GameOutcome::Win(_) => -1.0,
            GameOutcome::Tie => 0.0,
        };
    }
    let mut x = [0f32; VN_NUM_FEATURES];
    if reads_km {
        vn_features_ex(state, myself, &mut x, spread);
    } else {
        vn_features_without_km_ex(state, myself, &mut x, spread);
    }
    let logit = model.logit(&x) as f64;
    2.0 / (1.0 + (-logit).exp()) - 1.0
}

/// The value of a search leaf: `2 P(win) - 1` from `myself`'s view; finished games score exactly.
/// With `VN_SETUP_KM` set, the setup placements (whose every leaf is a setup position) use km's evaluator.
pub fn vn_value_function(model: Arc<VnModel>) -> ValueFunction {
    vn_value_function_ex(model, false)
}

/// [`vn_value_function`] with the `spread` switch of [`vn_static_value_spread`].
pub fn vn_value_function_ex(model: Arc<VnModel>, spread: bool) -> ValueFunction {
    let setup_km = std::env::var_os("VN_SETUP_KM").is_some();
    let reads_km = model.reads_km();
    Box::new(move |state: &State, myself: usize| -> f64 {
        if let Some(outcome) = state.winner {
            return match outcome {
                GameOutcome::Win(winner) if winner == myself => 1.0,
                GameOutcome::Win(_) => -1.0,
                GameOutcome::Tie => 0.0,
            };
        }
        if setup_km && state.setup_opponent_hidden {
            return value_functions::public_clock_effect_km_value_function(state, myself);
        }
        let mut x = [0f32; VN_NUM_FEATURES];
        if reads_km {
            vn_features_ex(state, myself, &mut x, spread);
        } else {
            vn_features_without_km_ex(state, myself, &mut x, spread);
        }
        let logit = model.logit(&x) as f64;
        2.0 / (1.0 + (-logit).exp()) - 1.0
    })
}
