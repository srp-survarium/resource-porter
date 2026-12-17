// SPDX-License-Identifier: GPL-3.0-or-later
//! Add older retail maps to 0.26g without replacing its maps or shaders,
//! with opt-in legacy fog compatibility for 0.21d maps.
pub mod fill;

use crate::manifest::BuiltFile;
use crate::{BinaryConfig, ConfigValue, NamedValue, ResourceDb};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

mod cuts;
mod early;
pub mod later;
pub mod lighting;
mod shared_textures;
pub mod surface;
pub mod tone;
mod skylight;
mod campfire;
mod grade;
mod grass;
pub use campfire::Campfires;
pub use grade::Grade;
pub use cuts::Cut;
pub use skylight::SkylightProbe;
pub use early::{collector_visual, repair_chemical_collector_zone};

const DICTIONARY: &str = "gameplay/db_static_dictionaries";
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum SourceBuild {
    #[serde(rename = "0.10b")]
    V010b,
    #[serde(rename = "0.11a")]
    V011a,
    #[serde(rename = "0.11e")]
    V011e,
    #[serde(rename = "0.20e")]
    V020e,
    #[default]
    #[serde(rename = "0.21d")]
    V021d,
    /// 0.46c2 (2016), split into 36 volumes: the 16-byte configs of 0.69d
    /// with the 0.26 vertex basis and material vocabulary; see `later`.
    #[serde(rename = "0.46c2")]
    V046c2,
    /// 0.69d0 (2022), split into 76 volumes; see `later`.
    #[serde(rename = "0.69d")]
    V069d,
}

impl SourceBuild {
    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Self::V010b => "v010b",
            Self::V011a => "v011a",
            Self::V011e => "v011e",
            Self::V020e => "v020e",
            Self::V021d => "v021d",
            Self::V046c2 => "v046c2",
            Self::V069d => "v069d",
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::V010b => "0.10b-802",
            Self::V011a => "0.11a-816",
            Self::V011e => "0.11e-884",
            Self::V020e => "0.20e-1916",
            Self::V021d => "0.21d-2010",
            Self::V046c2 => "0.46c2",
            Self::V069d => "0.69d0",
        }
    }
    fn early(self) -> bool {
        matches!(self, Self::V010b | Self::V011a | Self::V011e)
    }
}

/// The weather-shader marker of a map with the 0.21 conversions:
/// `MARKER_BASE - id` (maps_dict id), written in its environment's
/// `mie_fog_base_height` (a native fog field these maps do not use) and
/// compared by every converted shader. One per map and weather, not one for
/// all: each marker selects that weather's own constants baked into the
/// shaders (the forward fog's 0.21 Rayleigh colour, the scattering's
/// Rayleigh sun gain), which 0.26g's CPU does not upload. The u16 map ids give
/// exactly representable integer markers below any height a map has.
pub const MARKER_BASE: f32 = -32021.0;

pub fn map_marker(id: u16) -> f32 {
    MARKER_BASE - f32::from(id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub source_build: SourceBuild,
    pub donor_sha256: String,
    pub target_sha256: String,
    #[serde(default)]
    pub server_project_fallback: Option<ServerProjectFallback>,
    pub maps: Vec<Map>,
    /// Additional native projects supplying missing object schemas, after the
    /// selected maps' own templates. No objects or placements are imported.
    #[serde(default)]
    pub object_template_projects: BTreeSet<String>,
    #[serde(default)]
    pub reference_replacements: BTreeMap<String, String>,
    #[serde(default)]
    pub material_templates: BTreeMap<String, String>,
    #[serde(default)]
    pub surface_renames: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub lod0_promotions: BTreeSet<String>,
    #[serde(default)]
    pub missing_collision_resources: BTreeSet<String>,
    /// Surfaces audited to use repeating UVs; integer island offsets preserve sampling.
    #[serde(default)]
    pub wrapped_uv_surfaces: BTreeSet<String>,
    /// Donor collision directories replaced by the developers' re-authored
    /// collision of the same model in the target build, pinned by both
    /// primitive payload hashes. Used only for audited authored defects.
    #[serde(default)]
    pub collision_successors: BTreeMap<String, CollisionSuccessor>,
    /// Reviewed game-material bindings: model settings path -> surface -> material.
    #[serde(default)]
    pub game_material_overrides: BTreeMap<String, BTreeMap<String, String>>,
    /// Audited replacements of individual collision primitives, keyed by the
    /// donor collision directory and pinned by its primitive payload hash.
    #[serde(default)]
    pub collision_primitive_overrides: BTreeMap<String, PrimitiveOverrides>,
    /// Donor material switch restorations observed loading at runtime, for
    /// cases where the static variant proof is too conservative. Each entry
    /// is pinned to the shipped shader catalogue the loads were observed with.
    #[serde(default)]
    pub runtime_proven_switches: BTreeMap<String, RuntimeProvenSwitches>,
    /// Donor models imported (with their dependencies, under the namespace)
    /// though no map places them: the state a game swaps an imported model
    /// into (Skhid's breakable lamps put `alarm_broken` where `alarm_red` was).
    #[serde(default)]
    pub extra_models: BTreeSet<String>,
    /// A reviewed constant finish for a donor material 0.26g has no material
    /// of (a material of the same path takes the native finish).
    #[serde(default)]
    pub material_finishes: BTreeMap<String, crate::material_finish::ConstantFinish>,
    /// Reviewed exceptions kept over a material's native or constant finish.
    #[serde(default)]
    pub finish_exceptions: BTreeMap<String, crate::material_finish::FinishException>,
    /// Rebuild static tangent frames 0.26's g-buffer cannot use (a vector too
    /// short to normalise, or two of the three parallel), and refuse emitted
    /// geometry, material constants or environment values that are
    /// non-finite or that a 0.26 shader would turn into NaN. Converted
    /// X-Ray maps carry such frames from their source tangent bake.
    #[serde(default)]
    pub strict_finite: bool,
    /// Deterministic colour grades of donor DXT textures (donor path ->
    /// saturation/contrast), for source textures far more contrasty than
    /// their surroundings once 0.26 lights them.
    #[serde(default)]
    pub texture_grades: BTreeMap<String, Grade>,
}

/// Set the number at a dotted path that holds one: a whole value keeps an
/// integer an integer, any other value makes it a float (0.26 reads either
/// for a number; a fraction is never cut to an integer).
pub(crate) fn set_number(root: &mut ConfigValue, path: &str, value: f32) -> Result<()> {
    ensure!(value.is_finite(), "{path}: {value} is not a finite number");
    let current = path
        .split('.')
        .try_fold(&*root, |v, part| v.named(part))
        .with_context(|| format!("{path}: no such value"))?;
    let new = match current {
        ConfigValue::Integer(_) if value.fract() == 0. && value.abs() < 2f32.powi(31) => {
            ConfigValue::Integer(value as i32)
        }
        ConfigValue::Integer(_) | ConfigValue::Float(_) => ConfigValue::Float(value),
        _ => bail!("{path} is not a number"),
    };
    root.set_path(path, new)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeProvenSwitches {
    pub shader_catalog_sha256: String,
    pub switches: BTreeMap<String, i64>,
    /// Sessions or captures that loaded the restored material without a
    /// missing-shader error.
    pub evidence: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrimitiveOverrides {
    pub donor_primitives_sha256: String,
    pub reason: String,
    pub primitives: Vec<PrimitiveOverride>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrimitiveOverride {
    pub index: usize,
    pub from: PrimitiveTransform,
    pub to: PrimitiveTransform,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrimitiveTransform {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CollisionSuccessor {
    pub donor_primitives_sha256: String,
    pub target_primitives_sha256: String,
    pub reason: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerProjectFallback {
    pub source_build: SourceBuild,
    pub donor_sha256: String,
    /// Only these missing server projects may be read, each pinned by payload hash.
    pub projects: BTreeMap<String, String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Map {
    pub id: u16,
    /// Native level whose `{weather}_{mode}` project supplies the object
    /// schemas, environment template and game-mode options.
    pub level: String,
    pub weather: String,
    /// Look-defining environment choices for early donors. Bug fixes apply
    /// to every look; only the choices listed on `EnvironmentLook` differ.
    #[serde(default, skip_serializing_if = "EnvironmentLook::is_source")]
    pub environment_look: EnvironmentLook,
    /// Optional, not source-faithful: add the native map's ambient emitters
    /// (object_sound) that the early scene lacks. 0.11e Chemical has one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_ambient_fill: bool,
    /// Native game mode suffix: 2 (battery collectors, the default) or 4
    /// (team deathmatch, `{level}_{weather}_4.options`). 0.26g has no
    /// free-for-all mode; mode 3 is the charger variant of mode 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
    /// Donor project directory under `projects/` when the map is not the
    /// retail `{level}{weather}` scene, e.g. a Shadow of Chernobyl map
    /// converted into 0.10b (`soc_mp_pool`). `level` then only selects the
    /// native template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub donor_project: Option<String>,
    /// Deathmatch spawns. Every source gameplay group is replaced by these
    /// points, each registered for both teams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deathmatch: Option<Deathmatch>,
    /// Invisible walker-only ramps standing in for ladders: 0.26g has no
    /// ladder gameplay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub walker_ramps: Vec<WalkerRamp>,
    /// Invisible walker-only boxes: lids over ladder pits and shafts, or
    /// blockers in front of ladders that lead nowhere reachable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub walker_boxes: Vec<WalkerBox>,
    /// Native 0.26g props placed with their render visual, collision and
    /// walker collision (e.g. crates stacked as steps up to a plank).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<Prop>,
    /// Boxes cut out of the converted map's static render surfaces and
    /// collision (e.g. a ceiling hatch widened for a plank route).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cuts: Vec<Cut>,
    /// Keep 0.26's height-based ambient. Early maps turn it off so the
    /// encoded-probe decode runs; a scene without environment probes (a
    /// converted X-Ray map) has no probe light to decode, and its source
    /// skylight is what height-based ambient replaced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub height_ambient: bool,
    /// Add a map-wide environment probe holding the source 0.10b skylight
    /// (see `skylight`). For converted maps without probes, whose 0.26
    /// ambient is otherwise zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skylight_probe: Option<SkylightProbe>,
    /// X-Ray campfires replaced by native 0.26 bonfires (see `campfire`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub campfires: Option<Campfires>,
    /// The map's own HUD minimap key, written as the project's
    /// `project_name` (the key hud.swf's Minimap.setProps looks up). Only for
    /// a converted `donor_project` map whose minimap
    /// tools/playable-map-pack/hud_minimaps.py adds to hud.swf; without it
    /// the map shows its template level's minimap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_key: Option<String>,
    /// Display name. Registered as `st_<hud_key>_name` in every
    /// localization table and used as the mode's `ui.map_name`; without it
    /// the map shows its template level's name. Requires `hud_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_name: Option<String>,
    /// The map's own loading screen, a source image under the repository
    /// root that tools/playable-map-pack/lobby_loading.py adds to
    /// lobby_menu.swf. The mode's `ui.loading_screen_id` becomes
    /// `NATIVE_LOADING_SCREENS + k`, k counting the maps with a loading image
    /// in manifest order (the tool assigns the same ids). Requires `hud_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loading_image: Option<String>,
    /// The mode's `ui.loading_screen_id`, set outright: the id of a loading
    /// image the target's own lobby movie already holds (skhid builds
    /// lobby_menu from source). Takes the place of `loading_image`'s count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loading_screen_id: Option<i32>,
    /// The mode's `match_making_params.map_id`: the level number the lobby
    /// and the match maker group maps by (the template's otherwise, which
    /// would show the map as its template level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_number: Option<u8>,
    /// `map_name` in other languages, by localization table
    /// (`russian`, `ukrainian`, ...); the rest take `map_name`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map_names: BTreeMap<String, String>,
    /// Ammo stashes: the native mode project's resupply zone of that team
    /// (zone, its collision geometry, ammo decal and container) moved here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resupply: Vec<Resupply>,
    /// Take the lighting objects (environment probes, ambient lights, lights)
    /// from the native 0.26 project of the same level and weather instead of
    /// the donor's. For levels that 0.26 itself ships, whose probes were
    /// re-baked and re-tuned for 0.26's lighting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_lighting: bool,
    /// Explicit per-weather environment adjustments, applied after filling the
    /// target schema. Only existing properties with compatible types may change.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment_overrides: BTreeMap<String, serde_json::Value>,
    /// Use the pinned original fog arithmetic for this map. The shared shader
    /// retains its native path for unmarked maps. Experimental visual parity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_fog_021: bool,
    /// Original sky arithmetic for this map, sharing the legacy fog marker.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_sky_021: bool,
    /// Original cloud shading, source defaults and rotation convention.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_clouds_021: bool,
    /// Original atmospheric lookup coefficients and authored Rayleigh gain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_scattering_021: bool,
    /// Original fog interpolation for the checked batched particle variants.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_particle_fog_021: bool,
    /// Original fog in the checked forward-water pixel variants.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_water_fog_021: bool,
    /// Omit 0.26's additional rain diffuse attenuation, absent in 0.21.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_rain_albedo_021: bool,
    /// Original quality-1 ambient occlusion, normalized for native application.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_ambient_occlusion_021: bool,
    /// Original radial sun-ray falloff, retaining native mask and application.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_god_rays_falloff_021: bool,
    /// Original direct-sun diffuse/specular block; native foliage retained.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_sun_lighting_021: bool,
    /// Original tone curve; native grading and unmarked maps remain intact.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_tonemap_021: bool,
    /// `mode.match_making_params.map_id` of the mode config: the number a
    /// server counts a map by, whatever its weather and mode. Unset, the
    /// native map's (3 for level_03), which makes the import a weather
    /// variant of the native map to the server. The client never reads it
    /// (the exe has no `map_id` key); the server reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_id: Option<u8>,
    /// The map's own name (`mode.ui.map_name`) in the client's six
    /// languages. Unset, the native map's (`st_level_03_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<MapName>,
}

/// A map name string: its localization key and its text in each language
/// the 0.26g client ships (`original` is the Russian).
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapName {
    pub key: String,
    pub english: String,
    pub russian: String,
    pub ukrainian: String,
    pub german: String,
    pub polish: String,
}
impl MapName {
    fn text(&self, language: &str) -> Result<&str> {
        Ok(match language {
            "english" => &self.english,
            "original" | "russian" => &self.russian,
            "ukrainian" => &self.ukrainian,
            "german" => &self.german,
            "polish" => &self.polish,
            _ => bail!("no map name for the {language} localization"),
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resupply {
    /// 0 or 1, as the respawn points' `team`.
    pub team: u8,
    /// The container's base on the floor, map coordinates.
    pub position: [f32; 3],
    /// Why here (the planner's reason), kept in the notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Deathmatch {
    /// Where the points come from, e.g. the source `level.game` records.
    pub source: String,
    /// `[x, y, z, yaw]` in the map's coordinates, feet on the floor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub respawns: Vec<[f32; 4]>,
    /// Per-team points instead (team 0, team 1): each registered for its
    /// team only. Either this or `respawns`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<Vec<[f32; 4]>>,
    /// Points dropped after review, with the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dropped: BTreeMap<String, String>,
    /// Points moved after review (source position -> reason).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adjusted: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WalkerRamp {
    pub name: String,
    /// Centre of the ramp's lower end, on the lower floor.
    pub from: [f32; 3],
    /// Centre of the ramp's upper end, on the upper floor.
    pub to: [f32; 3],
    pub width: f32,
    pub reason: String,
    /// Lay visible native wooden planks on the ramp (the walker slab stays
    /// the collision; the planks are render-only props on its top face).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub planks: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WalkerBox {
    pub name: String,
    pub centre: [f32; 3],
    /// Half extents along the box's own axes (x, y up, z) before `yaw`.
    pub half: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
    /// Cover the top face with planks running along the box's x axis.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub planks: bool,
    pub reason: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Prop {
    pub name: String,
    /// Native model under `models/`, e.g. `props/box/woodbox`.
    pub model: String,
    pub position: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
    /// Full Euler rotation (the collision-primitive convention) for a tilted
    /// prop, e.g. a broken slab hanging from a rim; replaces `yaw`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 3]>,
    pub reason: String,
}

impl Prop {
    fn euler(&self) -> [f32; 3] {
        self.rotation.unwrap_or([0.0, self.yaw, 0.0])
    }
}

/// Native 0.26 board laid as a plank: 0.28 m wide, 2 m long along +y from
/// its origin, 2.6 cm thick (props/cover/plywood_04).
pub const PLANK_MODEL: &str = "props/cover/plywood_04";
const PLANK_LENGTH: f32 = 2.0;
const PLANK_PITCH: f32 = 0.3;
const PLANK_HALF_THICKNESS: f32 = 0.013;

/// Euler angles whose `primitive_rotation` has these rows (local axes).
pub fn euler_from_rows(r: [[f32; 3]; 3]) -> [f32; 3] {
    [
        (-r[1][2]).atan2(r[2][2]),
        r[0][2].clamp(-1.0, 1.0).asin(),
        (-r[0][1]).atan2(r[0][0]),
    ]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit_hash(seed: &str, index: usize, salt: u32) -> f32 {
    let mut h: u32 = 0x811c_9dc5 ^ salt;
    for b in seed.bytes().chain((index as u32).to_le_bytes()) {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65535.0
}

/// Plank transforms (position, rotation, scale) covering a strip that starts
/// at `start` and runs `length` along `dir` on a surface with normal
/// `normal`, `lanes` planks side by side, each slightly uneven.
pub fn plank_strip(
    name: &str,
    start: [f32; 3],
    dir: [f32; 3],
    normal: [f32; 3],
    length: f32,
    lanes: usize,
) -> Vec<([f32; 3], [f32; 3], [f32; 3])> {
    let pieces = if length <= PLANK_LENGTH {
        1
    } else {
        ((length - 0.1) / (PLANK_LENGTH - 0.1)).ceil() as usize
    };
    let stretch = if pieces == 1 { length / PLANK_LENGTH } else { 1.0 };
    let step = if pieces > 1 { (length - PLANK_LENGTH) / (pieces - 1) as f32 } else { 0.0 };
    let mut out = Vec::new();
    for lane in 0..lanes {
        for piece in 0..pieces {
            let index = lane * pieces + piece;
            let turn = (unit_hash(name, index, 1) - 0.5) * 0.05; // about +-1.4 degrees
            let lateral = (lane as f32 - (lanes as f32 - 1.0) * 0.5) * PLANK_PITCH
                + (unit_hash(name, index, 2) - 0.5) * 0.03;
            let lift = PLANK_HALF_THICKNESS + unit_hash(name, index, 3) * 0.008
                + if piece % 2 == 1 { 2.0 * PLANK_HALF_THICKNESS } else { 0.0 };
            let along = piece as f32 * step + (unit_hash(name, index, 4) - 0.5) * 0.06;
            let side = cross(dir, normal);
            let (s, c) = turn.sin_cos();
            let u: [f32; 3] = std::array::from_fn(|i| dir[i] * c + side[i] * s);
            let a = cross(u, normal);
            let origin = std::array::from_fn(|i| {
                start[i] + dir[i] * along.max(0.0) + side[i] * lateral + normal[i] * lift
            });
            out.push((origin, euler_from_rows([a, u, normal]), [1.0, stretch, 1.0]));
        }
    }
    out
}

/// Steepest walker ramp accepted.
pub const MAX_RAMP_DEGREES: f32 = 40.0;
/// Ramp slab half thickness, and how far each end runs past its landing.
const RAMP_HALF_THICKNESS: f32 = 0.1;
const RAMP_OVERLAP: f32 = 0.3;

/// Named environment looks. `source` follows the donor; the legacy look
/// reproduces the earlier 0.10b-atmosphere candidate (snapshot
/// survarium-look-variants/2026-10-15-legacy-010b-atmosphere): Rayleigh haze
/// starts at the native template's near distance. Its LUT, geometry fog,
/// tone curve and god-ray choices live in the matching preset variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnvironmentLook {
    #[default]
    Source,
    Legacy010bAtmosphere,
}
impl EnvironmentLook {
    fn is_source(&self) -> bool {
        *self == Self::Source
    }
}

impl Map {
    fn mode_number(&self) -> u8 {
        self.mode.unwrap_or(2)
    }
    fn donor_project(&self, source: SourceBuild) -> String {
        if let Some(project) = &self.donor_project {
            return format!("projects/{project}/client_project");
        }
        if source.early() {
            let suffix = match self.weather.as_str() {
                "day" => "",
                "evening" => "_evn",
                "rain" => "_rain",
                _ => unreachable!(),
            };
            format!("projects/{}{suffix}/client_project", self.level)
        } else {
            format!("projects/{}/{}/client_project", self.level, self.weather)
        }
    }
    fn target_project(&self) -> String {
        format!(
            "projects/{}/{}_{}/client_project",
            self.level,
            self.weather,
            self.mode_number()
        )
    }
    fn project_name(&self, source: SourceBuild) -> String {
        let root = if source.early() || self.donor_project.is_some() {
            self.donor_project(source)
                .trim_start_matches("projects/")
                .trim_end_matches("/client_project")
                .to_owned()
        } else {
            self.level.clone()
        };
        format!(
            "{}_{root}/{}_{}",
            source.prefix(),
            self.weather,
            self.mode_number()
        )
    }
    fn output_project(&self, source: SourceBuild) -> String {
        format!("projects/{}/client_project", self.project_name(source))
    }
    fn mode(&self) -> String {
        format!(
            "{}_{}_{}.options",
            self.level,
            if self.weather == "evening" {
                "evn"
            } else {
                &self.weather
            },
            self.mode_number()
        )
    }
    /// The project_name the HUD minimap lookup uses.
    pub(crate) fn hud_key(&self) -> &str {
        self.hud_key.as_deref().unwrap_or(&self.level)
    }
    /// The localization id of `map_name`.
    fn map_name_id(&self) -> Option<String> {
        self.map_name.as_ref().map(|_| format!("st_{}_name", self.hud_key()))
    }
    /// The project variant key environment probes are looked up by.
    fn variant(&self) -> String {
        format!("{}_{}", self.weather, self.mode_number())
    }
    /// The model holding this map's ladder ramps, relocated like donor models.
    fn ramp_model(&self, source: SourceBuild) -> String {
        let project = self
            .donor_project(source)
            .trim_start_matches("projects/")
            .trim_end_matches("/client_project")
            .replace('/', "_");
        format!("models/ported/{}/srp/{project}_ramps.model", source.prefix())
    }
}

/// Euler angles (the collision-primitive convention: rows of
/// `rotation(a)` are the local axes in world space) and half extents of the
/// slab whose top face runs from `from` to `to`, plus its centre.
pub fn ramp_box(ramp: &WalkerRamp) -> Result<([f32; 3], [f32; 3], [f32; 3])> {
    let d: [f32; 3] = std::array::from_fn(|i| ramp.to[i] - ramp.from[i]);
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let run = (d[0] * d[0] + d[2] * d[2]).sqrt();
    ensure!(
        ramp.from.iter().chain(&ramp.to).all(|v| v.is_finite()) && run > 0.5 && d[1] > 0.0,
        "ramp {} must rise over at least 0.5 m of run",
        ramp.name
    );
    ensure!(
        ramp.width.is_finite() && (0.4..=4.0).contains(&ramp.width),
        "ramp {} width must be 0.4-4 m",
        ramp.name
    );
    let slope = d[1].atan2(run).to_degrees();
    ensure!(
        slope <= MAX_RAMP_DEGREES,
        "ramp {} rises {slope:.1} degrees; at most {MAX_RAMP_DEGREES}",
        ramp.name
    );
    let u = d.map(|v| v / length);
    // Local x runs up the ramp, local y is the slab normal (world up made
    // perpendicular to x), local z = x cross y is the level width axis.
    let up = [-u[0] * u[1], 1.0 - u[1] * u[1], -u[2] * u[1]];
    let n = (up[0] * up[0] + up[1] * up[1] + up[2] * up[2]).sqrt();
    let normal = up.map(|v| v / n);
    let width = [
        u[1] * normal[2] - u[2] * normal[1],
        u[2] * normal[0] - u[0] * normal[2],
        u[0] * normal[1] - u[1] * normal[0],
    ];
    // Rows of rotation(a): r00 = cy*cz, r01 = -cy*sz, r02 = sy,
    // r12 = -sx*cy, r22 = cx*cy.
    let ry = u[2].clamp(-1.0, 1.0).asin();
    let rz = (-u[1]).atan2(u[0]);
    let rx = (-normal[2]).atan2(width[2]);
    let centre = std::array::from_fn(|i| {
        (ramp.from[i] + ramp.to[i]) * 0.5 - normal[i] * RAMP_HALF_THICKNESS
    });
    let half = [
        length * 0.5 + RAMP_OVERLAP,
        RAMP_HALF_THICKNESS,
        ramp.width * 0.5,
    ];
    Ok(([rx, ry, rz], half, centre))
}

/// The collision-primitive rotation convention (rows are local axes).
pub fn primitive_rotation(a: [f32; 3]) -> [[f32; 3]; 3] {
    let (sx, cx) = a[0].sin_cos();
    let (sy, cy) = a[1].sin_cos();
    let (sz, cz) = a[2].sin_cos();
    [
        [cy * cz, -cy * sz, sy],
        [sy * sx * cz + cx * sz, -sx * sy * sz + cx * cz, -sx * cy],
        [-cx * sy * cz + sx * sz, cx * sy * sz + sx * cz, cx * cy],
    ]
}

#[derive(Serialize)]
pub struct Record {
    pub format_version: u32,
    pub asset_id: String,
    pub donor_build: String,
    pub target_build: String,
    pub target_db_sha256: String,
    pub server_project_fallback: Option<ServerProjectFallback>,
    pub maps: Vec<Map>,
    pub files: Vec<BuiltFile>,
    pub converted_materials: BTreeMap<String, String>,
    pub shared_dependencies: BTreeSet<String>,
    pub repaired_model_settings: BTreeSet<String>,
    pub adapted_particles: BTreeSet<String>,
    pub collision_repairs: BTreeMap<String, String>,
    pub converted_geometry: BTreeSet<String>,
    pub compatibility_notes: Vec<String>,
    pub vegetation_instances: BTreeMap<String, usize>,
    /// Converted materials that took the finish of the 0.26g material of the
    /// same path ([`crate::material_finish::adopt_native_finish`]).
    pub native_finish_materials: BTreeSet<String>,
    /// Donor textures referenced as the target's own, not imported.
    pub native_textures: BTreeMap<String, crate::native_equivalence::TextureMatch>,
    /// Donor materials whose conversion is the target's material of the same
    /// path, referenced as the target's own.
    pub native_materials: BTreeSet<String>,
}

pub fn check_hash(path: &Path, expected: &str) -> Result<()> {
    if path
        .extension()
        .is_some_and(|e| e == crate::archive::SPLIT_EXTENSION)
    {
        ensure!(
            crate::archive::split_fingerprint(path)? == expected,
            "split database fingerprint mismatch: {}",
            path.display()
        );
        return Ok(());
    }
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0; 1024 * 1024];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        hash.update(&bytes[..n]);
    }
    ensure!(
        format!("{:x}", hash.finalize()) == expected,
        "database fingerprint mismatch: {}",
        path.display()
    );
    Ok(())
}

/// An early donor's static surface in the 0.26 layout (`early::geometry`),
/// its broken tangent frames rebuilt and its wall overlays lifted.
fn early_surface(
    path: &str,
    mut bytes: Vec<u8>,
    m: &Manifest,
    donor: &mut ResourceDb,
    overlay_lods: &mut BTreeMap<String, BTreeMap<String, f32>>,
    notes: &mut Vec<String>,
) -> Result<Vec<u8>> {
    bytes = early::geometry(&bytes, m.wrapped_uv_surfaces.contains(path))
        .with_context(|| format!("converting early geometry {path}"))?;
    if m.wrapped_uv_surfaces.contains(path) {
        notes.push(format!("{path}: integer UV island offsets removed before half packing; repeating material sampling preserved"));
    }
    if m.strict_finite {
        let repaired = early::repair_tangent_frames(&mut bytes)
            .with_context(|| format!("repairing tangent frames of {path}"))?;
        if repaired > 0 {
            notes.push(format!("{path}: {repaired} degenerate tangent frames rebuilt orthonormal around the kept normal (a parallel or zero-length tangent/binormal can normalise to NaN in the 0.26 g-buffer)"));
        }
    }
    if let Some((model, surface)) = path
        .strip_suffix("/converted_model")
        .and_then(|p| p.split_once(".model/render/"))
    {
        if !overlay_lods.contains_key(model) {
            let settings = format!("{model}.model/settings");
            let surfaces = if donor.is_file(&settings) {
                early::wall_overlay_lifts(&cfg(donor, &settings)?)
                    .with_context(|| format!("reading LOD surfaces of {settings}"))?
            } else {
                BTreeMap::new()
            };
            overlay_lods.insert(model.to_owned(), surfaces);
        }
        if let Some(&lift) = overlay_lods[model].get(surface) {
            let vertices = early::lift_along_normals(&mut bytes, lift)
                .with_context(|| format!("lifting wall overlay {path}"))?;
            notes.push(format!("{path}: wall-overlay surface lifted {lift} m along its normals ({vertices} vertices; the authored moss sits up to 1.2 cm (LOD0) / 8.2 cm (LOD1) inside the wall and flickers in 0.26)"));
        }
    }
    Ok(bytes)
}

fn cfg(db: &mut ResourceDb, path: &str) -> Result<ConfigValue> {
    Ok(BinaryConfig::parse(&db.read(path)?)
        .with_context(|| format!("decoding {path}"))?
        .root)
}
fn string<'a>(c: &'a ConfigValue, k: &str) -> Option<&'a str> {
    match c.named(k) {
        Some(ConfigValue::String(s)) => Some(s),
        _ => None,
    }
}
fn array(c: &ConfigValue) -> Result<&[ConfigValue]> {
    match c {
        ConfigValue::Indexed(v) => Ok(v),
        ConfigValue::Named(v) if v.is_empty() => Ok(&[]),
        _ => bail!("expected array"),
    }
}

/// Fill new fields, preserving the donor's authored values and array members.
/// Reviewed manifest bindings (any surface) win. Early builds also have a
/// single `foliage` game material; 0.20e and 0.26 split it into
/// deciduous/coniferous with different hit pairs, so unreviewed foliage takes
/// the target build's own class for the same model surface, else the
/// coniferous fallback is recorded for review. Reviewed bindings also carry
/// footstep fixes: 0.26 adds sprint/crouch actor pairs that early builds lack
/// (0.11e pairs only `actor`/`actor_local`), and some native classes such as
/// `mud` leave `actor_local_sprint` empty.
fn classify_early_game_materials(
    path: &str,
    settings: &ConfigValue,
    target: &mut ResourceDb,
    reviewed: Option<&BTreeMap<String, String>>,
    notes: &mut Vec<String>,
) -> Result<BTreeMap<String, String>> {
    let Some(ConfigValue::Named(entries)) = settings.named("game_material_settings") else {
        return Ok(BTreeMap::new());
    };
    let native = if target.is_file(path) {
        Some(cfg(target, path)?)
    } else {
        None
    };
    let mut bindings = BTreeMap::new();
    for entry in entries {
        if let Some(name) = reviewed.and_then(|r| r.get(&entry.name)) {
            bindings.insert(entry.name.clone(), name.clone());
            continue;
        }
        if string(&entry.value, "game_material_name") != Some("foliage") {
            continue;
        }
        let successor = native
            .as_ref()
            .and_then(|n| n.named("game_material_settings"))
            .and_then(|g| g.named(&entry.name))
            .and_then(|e| string(e, "game_material_name"))
            .filter(|name| name.starts_with("foliage_"));
        match successor {
            Some(name) => {
                bindings.insert(entry.name.clone(), name.to_owned());
            }
            None => notes.push(format!(
                "{path}: {} foliage has no reviewed or target class; coniferous fallback",
                entry.name
            )),
        }
    }
    if let Some(reviewed) = reviewed {
        for surface in reviewed.keys() {
            ensure!(
                bindings.contains_key(surface),
                "{path}: reviewed game material for missing surface {surface}"
            );
        }
    }
    Ok(bindings)
}

/// Replace audited primitives of one donor collision payload. The payload
/// hash and every replaced primitive's exact type and transform are checked,
/// so a changed donor stops the build instead of moving other geometry.
fn apply_primitive_overrides(
    root: &mut ConfigValue,
    original: &[u8],
    overrides: &PrimitiveOverrides,
) -> Result<()> {
    ensure!(
        format!("{:x}", Sha256::digest(original)) == overrides.donor_primitives_sha256,
        "donor collision primitives changed"
    );
    let Some(ConfigValue::Indexed(primitives)) = root.named_mut("primitives") else {
        bail!("collision has no primitive array");
    };
    let mut seen = BTreeSet::new();
    for o in &overrides.primitives {
        ensure!(seen.insert(o.index), "primitive {} overridden twice", o.index);
        let primitive = primitives
            .get_mut(o.index)
            .with_context(|| format!("no primitive {}", o.index))?;
        let field = |p: &ConfigValue, name: &str| match p.named(name) {
            Some(ConfigValue::Float3(v)) => Ok(*v),
            _ => bail!("primitive {} lacks {name}", o.index),
        };
        let current = PrimitiveTransform {
            position: field(primitive, "position")?,
            rotation: field(primitive, "rotation")?,
            scale: field(primitive, "scale")?,
        };
        ensure!(
            current == o.from,
            "primitive {} does not match its audited source",
            o.index
        );
        for (name, value) in [
            ("position", o.to.position),
            ("rotation", o.to.rotation),
            ("scale", o.to.scale),
        ] {
            ensure!(value.iter().all(|v| v.is_finite()), "non-finite override");
            primitive.set_path(name, ConfigValue::Float3(value))?;
        }
    }
    Ok(())
}

/// Respawn-point gameplay rules introduced after the early/0.20e builds.
const RESPAWN_RULES: [&str; 3] = [
    "invulnerability_time",
    "ally_check_radius",
    "enemy_check_radius",
];

fn fill_missing(value: &mut ConfigValue, template: &ConfigValue) {
    if let (ConfigValue::Named(dst), ConfigValue::Named(src)) = (value, template) {
        for field in src {
            if let Some(old) = dst.iter_mut().find(|v| v.name == field.name) {
                fill_missing(&mut old.value, &field.value);
            } else {
                dst.push(field.clone());
            }
        }
    }
}

fn fill_missing_empty_groups(value: &mut ConfigValue, template: &ConfigValue) {
    if let (ConfigValue::Named(dst), ConfigValue::Named(src)) = (value, template) {
        for field in src {
            if !dst.iter().any(|v| v.name == field.name) {
                let value = match &field.value {
                    ConfigValue::Indexed(_) => ConfigValue::Indexed(Vec::new()),
                    ConfigValue::Named(_) => ConfigValue::Named(Vec::new()),
                    other => other.clone(),
                };
                dst.push(NamedValue {
                    name: field.name.clone(),
                    value,
                });
            }
        }
    }
}

pub fn battery_collision_offset(options: &ConfigValue) -> Result<[f32; 3]> {
    let collision = array(
        options
            .named("collision_geometries")
            .context("battery collisions")?,
    )?
    .first()
    .context("battery collision missing")?;
    match collision.named("position") {
        Some(ConfigValue::Float3(position)) if position.iter().all(|v| v.is_finite()) => {
            Ok(*position)
        }
        _ => bail!("invalid battery collision offset"),
    }
}

pub fn battery_body_transform(object: &ConfigValue, offset: [f32; 3]) -> Result<ConfigValue> {
    let Some(ConfigValue::Float3(position)) = object.named("position") else {
        bail!("battery spawn has no position");
    };
    let Some(ConfigValue::Float3(rotation)) = object.named("rotation") else {
        bail!("battery spawn has no rotation");
    };
    ensure!(
        position
            .iter()
            .chain(rotation)
            .chain(&offset)
            .all(|v| v.is_finite()),
        "invalid battery spawn transform"
    );
    let basis = crate::skeleton_animation::euler_to_basis(*rotation);
    let body_position = std::array::from_fn(|axis| {
        position[axis] + (0..3).map(|i| offset[i] * basis[i][axis]).sum::<f32>()
    });
    Ok(ConfigValue::Named(vec![
        NamedValue {
            name: "position".into(),
            value: ConfigValue::Float3(body_position),
        },
        NamedValue {
            name: "rotation".into(),
            value: ConfigValue::Float3(*rotation),
        },
    ]))
}

fn adapt_objects(
    objects: &mut ConfigValue,
    templates: &[ConfigValue],
    battery_offset: [f32; 3],
    replaced: &[&str],
) -> Result<()> {
    let ConfigValue::Indexed(objects) = objects else {
        return Ok(());
    };
    for object in objects {
        let kind = string(object, "game_object_type")
            .context("object has no type")?
            .to_owned();
        if kind == "lpv_occluder" {
            // Native 2777 load (0x290f80) only calls load_transform (0x2a61f0).
            // No retail map supplies a template; retain the complete donor box.
            for field in ["position", "rotation", "scale"] {
                ensure!(
                    matches!(object.named(field), Some(ConfigValue::Float3(v)) if v.iter().all(|x| x.is_finite())),
                    "invalid LPV occluder {field}"
                );
            }
            object.set_path("is_temporary", ConfigValue::Boolean(false))?;
            continue;
        }
        let template = templates
            .iter()
            .find(|p| {
                string(p, "game_object_type") == Some(&kind)
                    && string(p, "lib_name") == string(object, "lib_name")
            })
            .or_else(|| {
                templates
                    .iter()
                    .find(|p| string(p, "game_object_type") == Some(&kind))
            });
        let Some(template) = template else {
            ensure!(
                replaced.contains(&kind.as_str()),
                "no 0.26 object template for {kind}"
            );
            continue;
        };
        // A new nested world-space transform must come from this spawn, never
        // from an unrelated point in the template map.
        if kind == "victory_item_spawner" && object.named("spawned_item").is_none() {
            object.set_path(
                "spawned_item",
                battery_body_transform(object, battery_offset)?,
            )?;
        }
        // A new local transform belongs to this light, never to a different
        // lamp chosen as the native schema template.
        if kind == "light" && object.named("offset").is_none() {
            object.set_path(
                "offset",
                ConfigValue::Named(
                    [
                        ("position", [0.0; 3]),
                        ("rotation", [0.0; 3]),
                        ("scale", [1.0; 3]),
                    ]
                    .into_iter()
                    .map(|(name, value)| NamedValue {
                        name: name.into(),
                        value: ConfigValue::Float3(value),
                    })
                    .collect(),
                ),
            )?;
        }
        // Native anomaly loaders retain compatibility defaults for absent
        // fields. A different map's template supplies gameplay values and
        // object links, not schema: keep the donor object intact instead.
        if !matches!(
            kind.as_str(),
            "generic_anomaly_core" | "damage_zone" | "artefact_container"
        ) {
            // Respawn rules the source never had stay at the native loader's
            // absent-key defaults (0x2F4400: protection 0, ally/enemy check
            // radius 0 = no check) instead of another map's 6 s / 0.8 / 1.2.
            let absent: Vec<&str> = if kind == "respawn_point" {
                RESPAWN_RULES
                    .iter()
                    .copied()
                    .filter(|field| object.named(field).is_none())
                    .collect()
            } else {
                Vec::new()
            };
            fill_missing(object, template);
            if let ConfigValue::Named(fields) = object {
                fields.retain(|f| !absent.contains(&f.name.as_str()));
            }
        }
        object.set_path("is_temporary", ConfigValue::Boolean(false))?;
        if kind == "environment_probe" {
            if let Some(ConfigValue::Named(textures)) = object.named_mut("textures") {
                // The lookup uses the project variant, now suffixed by mode.
                let old: Vec<_> = textures
                    .iter()
                    .filter(|v| matches!(v.name.as_str(), "day" | "evening" | "rain"))
                    .cloned()
                    .collect();
                for entry in old {
                    // 0.21 bakes by weather, not mode. Never leave a native
                    // template's cubemap on a later TDM or FFA project copy.
                    for mode in [2, 3, 4, 5, 8] {
                        let mut alias = entry.clone();
                        alias.name = format!("{}_{mode}", entry.name);
                        textures.retain(|v| v.name != alias.name);
                        textures.push(alias);
                    }
                }
            }
        }
    }
    Ok(())
}

fn preserve_020_cloud_lighting(project: &mut ConfigValue) -> Result<usize> {
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("source project lacks client objects");
    };
    let mut changed = 0;
    for object in objects {
        if string(object, "game_object_type") != Some("environment") {
            continue;
        }
        let properties = object
            .named_mut("properties")
            .context("environment lacks properties")?;
        // 020's constructor defaults this absent switch to false. The native
        // template enables its expanded cloud-lighting implementation.
        if properties.named("use_sky_clouds_lighting").is_none() {
            properties.set_path("use_sky_clouds_lighting", ConfigValue::Boolean(false))?;
            changed += 1;
        }
    }
    Ok(changed)
}

fn preserve_020_mie_falloff(project: &mut ConfigValue) -> Result<usize> {
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("source project lacks client objects");
    };
    let mut changed = 0;
    for object in objects {
        if string(object, "game_object_type") != Some("environment") {
            continue;
        }
        let properties = object
            .named_mut("properties")
            .context("environment lacks properties")?;
        if properties.named("mie_fog_sun_color_falloff").is_none() {
            // 020's angular sun/fog exponent was renamed in 026. Its source
            // constructor defaults to 1; do not inherit another map's value.
            let value = properties
                .named("mie_fog_falloff")
                .cloned()
                .unwrap_or(ConfigValue::Float(1.0));
            properties.set_path("mie_fog_sun_color_falloff", value)?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Lighting object types replaced by `Map::native_lighting`.
pub(crate) const LIGHTING_OBJECT_TYPES: [&str; 3] = ["environment_probe", "ambient_light", "light"];

/// Restore authored lighting in an already ported project without importing
/// geometry or gameplay again. Uses the same schema and probe-alias conversion
/// as a map built with donor lighting from the start.
pub fn original_lighting_objects(donor: &ConfigValue, native: &ConfigValue) -> Result<ConfigValue> {
    let objects = array(donor.named("client_objects").context("donor client objects")?)?;
    let templates = array(native.named("client_objects").context("native client objects")?)?;
    let mut lighting = ConfigValue::Indexed(objects.iter().filter(|object| {
        string(object, "game_object_type").is_some_and(|kind| LIGHTING_OBJECT_TYPES.contains(&kind))
    }).cloned().collect());
    // Lighting objects hold no battery spawns: no battery offset applies.
    adapt_objects(&mut lighting, templates, [0.0; 3], &[])?;
    Ok(lighting)
}

/// Translation from the native project's layout to the donor's: the most
/// common position difference of models placed exactly once in both. 0.26
/// level_03 matches 0.21d exactly; 0.26 level_06 is the same layout raised by
/// 7.28 m.
fn layout_offset(donor: &ConfigValue, native: &ConfigValue) -> Result<[f32; 3]> {
    let placements = |project: &ConfigValue| -> Result<BTreeMap<String, Vec<[f32; 3]>>> {
        let mut result: BTreeMap<String, Vec<[f32; 3]>> = BTreeMap::new();
        if let Some(visuals) = project.named("render_visuals") {
            for visual in array(visuals)? {
                if let (Some(name), Some(ConfigValue::Float3(position))) =
                    (string(visual, "lib_name"), visual.named("position"))
                {
                    result.entry(name.to_owned()).or_default().push(*position);
                }
            }
        }
        Ok(result)
    };
    let (donor, native) = (placements(donor)?, placements(native)?);
    let mut votes: BTreeMap<[i64; 3], usize> = BTreeMap::new();
    let mut unique = 0;
    for (name, at) in &donor {
        let Some(other) = native.get(name) else { continue };
        if at.len() != 1 || other.len() != 1 {
            continue;
        }
        unique += 1;
        let key = [0, 1, 2].map(|i| ((at[0][i] - other[0][i]) * 100.).round() as i64);
        *votes.entry(key).or_default() += 1;
    }
    let (key, count) = votes
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .context("no model placed once in both projects")?;
    ensure!(
        count >= 10 && count * 2 >= unique,
        "native layout does not match the donor: best common offset has {count} of {unique} unique models"
    );
    Ok(key.map(|v| v as f32 / 100.))
}

/// Replace the donor's lighting objects with the native project's, moved by
/// `offset` (native to donor layout). Returns (removed, added).
fn adopt_native_lighting(
    project: &mut ConfigValue,
    native: &ConfigValue,
    offset: [f32; 3],
) -> Result<(usize, usize)> {
    let is_lighting = |o: &ConfigValue| {
        string(o, "game_object_type").is_some_and(|kind| LIGHTING_OBJECT_TYPES.contains(&kind))
    };
    let replacement: Vec<ConfigValue> = array(
        native
            .named("client_objects")
            .context("native project lacks client_objects")?,
    )?
    .iter()
    .filter(|o| is_lighting(o))
    .cloned()
    .map(|mut o| {
        if let Some(ConfigValue::Float3(position)) = o.named_mut("position") {
            for i in 0..3 {
                position[i] += offset[i];
            }
        }
        o
    })
    .collect();
    ensure!(
        replacement
            .iter()
            .any(|o| string(o, "game_object_type") == Some("environment_probe")),
        "native project has no environment probes"
    );
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("project lacks indexed client_objects");
    };
    let before = objects.len();
    objects.retain(|o| !is_lighting(o));
    let removed = before - objects.len();
    let added = replacement.len();
    objects.extend(replacement);
    Ok((removed, added))
}

fn object_templates(project: &ConfigValue) -> Result<Vec<ConfigValue>> {
    let mut templates = array(project.named("client_objects").context("target objects missing")?)?.to_vec();
    if let Some(ConfigValue::Named(groups)) = project.named("server_objects") {
        for group in groups {
            templates.extend(array(&group.value)?.iter().cloned());
        }
    }
    Ok(templates)
}

fn adapt_project(
    mut donor: ConfigValue,
    target: &ConfigValue,
    map: &Map,
    all_templates: &[ConfigValue],
    battery_offset: [f32; 3],
) -> Result<ConfigValue> {
    let mut templates = object_templates(target)?;
    templates.extend_from_slice(all_templates);
    let donor_objects = donor
        .named_mut("client_objects")
        .context("source project lacks client_objects")?;
    let replaced: &[&str] = if map.native_lighting {
        &LIGHTING_OBJECT_TYPES
    } else {
        &[]
    };
    adapt_objects(donor_objects, &templates, battery_offset, replaced)?;
    let ConfigValue::Named(groups) = donor
        .named_mut("server_objects")
        .context("source project lacks server_objects")?
    else {
        bail!("invalid server_objects")
    };
    for group in groups {
        adapt_objects(&mut group.value, &templates, battery_offset, replaced)?;
    }
    // Add root-level fields only. Recursing across heterogeneous object arrays
    // would incorrectly copy another map's objects and transforms.
    if let (Some(dst), Some(src)) = (
        donor.named_mut("server_objects"),
        target.named("server_objects"),
    ) {
        fill_missing_empty_groups(dst, src);
    }
    fill_missing_empty_groups(&mut donor, target);
    // This is the HUD minimap key, not the resource directory. The retail HUD
    // falls back to level_09 for unknown names. Keep the authored key while
    // output_project()/mode.map_name relocate the actual project resources.
    ensure!(
        string(&donor, "project_name") == Some(map.hud_key()),
        "source project has no matching HUD minimap key"
    );
    if let Some(ConfigValue::Indexed(visuals)) = donor.named_mut("render_visuals") {
        for visual in visuals {
            if visual.named("visual_name").is_none() {
                visual.set_path(
                    "visual_name",
                    ConfigValue::String(
                        string(visual, "lib_name")
                            .context("render visual lacks model lib_name")?
                            .to_owned(),
                    ),
                )?;
            }
        }
    }
    validate_anomalies(&donor)?;
    apply_environment_overrides(&mut donor, &map.environment_overrides)?;
    if map.mode_number() == 4 {
        validate_deathmatch(&donor)?;
    } else {
        validate_gameplay(&donor)?;
    }
    Ok(donor)
}

/// Anomaly links are scene object names, not resource dependencies.
fn validate_anomalies(project: &ConfigValue) -> Result<()> {
    let objects = array(
        project
            .named("client_objects")
            .context("missing client objects")?,
    )?;
    let by_name: BTreeMap<_, _> = objects
        .iter()
        .filter_map(|o| Some((string(o, "full_name")?, string(o, "game_object_type")?)))
        .collect();
    let require = |name: &str, kind: &str| -> Result<()> {
        ensure!(
            by_name.get(name) == Some(&kind),
            "missing {kind} anomaly link {name}"
        );
        Ok(())
    };
    for object in objects {
        let kind = string(object, "game_object_type");
        if kind == Some("generic_anomaly_core") {
            for state in array(object.named("states").context("anomaly has no states")?)? {
                for group in array(
                    state
                        .named("groups")
                        .context("anomaly state has no groups")?,
                )? {
                    for zone in array(group.named("zones").context("anomaly group has no zones")?)?
                    {
                        let ConfigValue::String(name) = zone else {
                            bail!("invalid anomaly zone link")
                        };
                        require(name, "damage_zone")?;
                    }
                }
            }
            if object.named("artefacts_enabled") == Some(&ConfigValue::Boolean(true)) {
                for container in array(
                    object
                        .named("artefact_containers")
                        .context("enabled anomaly has no containers")?,
                )? {
                    let ConfigValue::String(name) = container else {
                        bail!("invalid artefact container link")
                    };
                    require(name, "artefact_container")?;
                }
            }
        }
        if matches!(kind, Some("damage_zone" | "artefact_container")) {
            for geometry in array(
                object
                    .named("collision_geometries")
                    .context("anomaly object has no collision zones")?,
            )? {
                require(
                    string(geometry, "name").context("unnamed anomaly collision zone")?,
                    "collision_geometry",
                )?;
            }
        }
    }
    Ok(())
}

fn apply_environment_overrides(
    project: &mut ConfigValue,
    overrides: &BTreeMap<String, serde_json::Value>,
) -> Result<()> {
    if overrides.is_empty() {
        return Ok(());
    }
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("environment overrides require client objects");
    };
    let mut environments = objects.iter_mut()
        .filter(|o| string(o, "game_object_type") == Some("environment"));
    let environment = environments.next().context("environment overrides require an environment")?;
    ensure!(environments.next().is_none(), "ambiguous environment overrides: multiple environments");
    let properties = environment.named_mut("properties").context("environment properties missing")?;
    // Validate every edit first; an invalid key/type must not partly apply a profile.
    let mut edits = Vec::new();
    for (name, value) in overrides {
        ensure!(!name.contains('.'), "environment override must be a direct property: {name}");
        let old = properties.named(name).with_context(|| format!("unknown environment property {name}"))?;
        let new = crate::content_pack::value::to_config(value, Some(old))?;
        let numeric = |v: &ConfigValue| matches!(v, ConfigValue::Float(_) | ConfigValue::Integer(_));
        ensure!(std::mem::discriminant(old) == std::mem::discriminant(&new)
                || (numeric(old) && numeric(&new)), "environment property type changed: {name}");
        let finite = match &new {
            ConfigValue::Float(v) => v.is_finite(),
            ConfigValue::Float2(v) => v.iter().all(|v| v.is_finite()),
            ConfigValue::Float3(v) => v.iter().all(|v| v.is_finite()),
            ConfigValue::Float4(v) => v.iter().all(|v| v.is_finite()),
            ConfigValue::Named(_) | ConfigValue::Indexed(_) => false,
            _ => true,
        };
        ensure!(finite, "environment override must be a finite scalar/vector: {name}");
        edits.push((name, new));
    }
    for (name, value) in edits {
        properties.set_path(name, value)?;
    }
    Ok(())
}

fn mark_legacy_fog(project: &mut ConfigValue, map: &Map) -> Result<crate::weather_fog_021::Profile> {
    ensure!(!map.native_lighting, "legacy fog requires donor lighting");
    ensure!(!map.environment_overrides.keys().any(|k| k.starts_with("mie_fog_") || k.starts_with("rayleigh_fog_")),
            "legacy fog cannot be combined with fog property overrides");
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("legacy fog requires client objects");
    };
    let mut environments = objects.iter_mut().filter(|o| string(o, "game_object_type") == Some("environment"));
    let environment = environments.next().context("legacy fog requires an environment")?;
    ensure!(environments.next().is_none(), "legacy fog requires one environment");
    let properties = environment.named_mut("properties").context("missing environment properties")?;
    let Some(ConfigValue::Float4(color)) = properties.named("rayleigh_fog_color") else {
        bail!("original Rayleigh color is missing");
    };
    let color = [color[0].powf(2.2), color[1].powf(2.2), color[2].powf(2.2)];
    ensure!(color.iter().all(|v| v.is_finite() && *v >= 0.0), "invalid original Rayleigh color");
    let marker = map_marker(map.id);
    ensure!(properties.named("mie_fog_base_height").is_some(), "missing native fog marker field");
    properties.set_path("mie_fog_base_height", ConfigValue::Float(marker))?;
    Ok(crate::weather_fog_021::Profile { marker, color })
}

fn prepare_legacy_clouds(project: &mut ConfigValue, map: &Map) -> Result<()> {
    ensure!(
        ![
            "sky_clouds_rotation",
            "stratosphere_rotation",
            "sky_clouds_fog_color",
            "sky_clouds_sunlight",
            "use_sky_clouds_lighting"
        ]
        .iter()
        .any(|k| map.environment_overrides.contains_key(*k)),
        "original cloud conversion conflicts with cloud overrides"
    );
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("original clouds require client objects");
    };
    let mut environments = objects
        .iter_mut()
        .filter(|o| string(o, "game_object_type") == Some("environment"));
    let environment = environments
        .next()
        .context("original clouds require an environment")?;
    ensure!(
        environments.next().is_none(),
        "original clouds require one environment"
    );
    let properties = environment
        .named_mut("properties")
        .context("missing cloud environment properties")?;
    let mut edits = Vec::new();
    for key in ["sky_clouds_rotation", "stratosphere_rotation"] {
        let angle = match properties.named(key) {
            Some(ConfigValue::Float(v)) => *v,
            Some(ConfigValue::Integer(v)) => *v as f32,
            _ => bail!("missing original cloud angle {key}"),
        };
        ensure!(angle.is_finite(), "nonfinite original cloud angle");
        // Original uploads (cos,sin), native uploads (sin,cos).
        edits.push((key, ConfigValue::Float((90.0 - angle).rem_euclid(360.0))));
    }
    // Read the donor before schema filling: an omitted original fog color
    // means white, as observed in the retail draw, not the native map's black.
    if properties.named("sky_clouds_fog_color").is_none() {
        edits.push(("sky_clouds_fog_color", ConfigValue::Float4([1.0; 4])));
    }
    if properties.named("use_sky_clouds_lighting").is_none() {
        edits.push(("use_sky_clouds_lighting", ConfigValue::Boolean(false)));
    }
    // 0.26 additionally multiplies the uploaded tint by this new property.
    // The original uploads gamma-corrected color * authored multiplier only.
    ensure!(
        properties.named("sky_clouds_sunlight").is_none(),
        "unexpected original cloud sunlight field"
    );
    edits.push(("sky_clouds_sunlight", ConfigValue::Float(1.0)));
    for (key, value) in edits {
        properties.set_path(key, value)?;
    }
    Ok(())
}

fn original_scattering_profile(
    project: &ConfigValue,
    map: &Map,
    marker: f32,
) -> Result<crate::weather_fog_021::ScatteringProfile> {
    ensure!(
        !map.environment_overrides
            .keys()
            .any(|k| k.starts_with("atmosphere_")),
        "original scattering conflicts with atmosphere overrides"
    );
    let objects = array(
        project
            .named("client_objects")
            .context("missing scattering environment")?,
    )?;
    let environment = objects
        .iter()
        .find(|o| string(o, "game_object_type") == Some("environment"))
        .context("missing scattering environment")?;
    let props = environment
        .named("properties")
        .context("missing scattering properties")?;
    let value = match props.named("atmosphere_rayleighSun_multiplier") {
        Some(ConfigValue::Float(v)) => *v,
        Some(ConfigValue::Integer(v)) => *v as f32,
        _ => bail!("missing original Rayleigh sunlight multiplier"),
    };
    ensure!(
        value.is_finite() && value >= 0.0,
        "invalid original Rayleigh sunlight multiplier"
    );
    Ok(crate::weather_fog_021::ScatteringProfile {
        marker,
        rayleigh_sun: value,
    })
}

/// Team deathmatch: respawns for both teams and no battery objectives.
/// lobby_menu.swf's native loading images (LobbyMenu._load_images, ids
/// 0-25; the engine passes `ui.loading_screen_id` to set_loading_level).
pub const NATIVE_LOADING_SCREENS: i32 = 26;

/// The loading screen id of a map with its own loading image.
pub fn loading_screen_id(maps: &[Map], id: u16) -> Option<i32> {
    let mut next = NATIVE_LOADING_SCREENS;
    for map in maps.iter().filter(|m| m.loading_image.is_some()) {
        if map.id == id {
            return Some(next);
        }
        next += 1;
    }
    None
}

/// HUD minimap keys hud.swf already knows (survarium.controls.Minimap).
pub const NATIVE_HUD_KEYS: &[&str] = &[
    "default", "level_01", "level_02", "level_03", "level_03_evn", "level_03_rain", "level_04",
    "level_05", "level_06", "level_07", "level_08", "level_09", "test",
];

/// Add `strings.<id> = name` entries; an id the table already has is an
/// error rather than an overwrite.
pub fn add_map_names(table: &mut ConfigValue, names: &[(String, String)]) -> Result<()> {
    let Some(ConfigValue::Named(strings)) = table.named_mut("strings") else {
        bail!("localization table has no strings");
    };
    for (id, name) in names {
        ensure!(
            strings.iter().all(|s| s.name != *id),
            "localization already defines {id}"
        );
        strings.push(NamedValue {
            name: id.clone(),
            value: ConfigValue::String(name.clone()),
        });
    }
    Ok(())
}

fn validate_deathmatch(project: &ConfigValue) -> Result<()> {
    let groups = project
        .named("server_objects")
        .context("missing server objects")?;
    for group in ["victory_items_containers", "victory_item_spawners"] {
        if let Some(items) = groups.named(group) {
            ensure!(array(items)?.is_empty(), "deathmatch must not keep {group}");
        }
    }
    let objects = array(
        project
            .named("client_objects")
            .context("missing client objects")?,
    )?;
    ensure!(
        !objects
            .iter()
            .any(|o| string(o, "game_object_type") == Some("victory_items_container")),
        "deathmatch must not keep collectors"
    );
    let teams: BTreeSet<i32> = array(
        groups
            .named("respawn_points")
            .context("deathmatch has no respawn points")?,
    )?
    .iter()
    .filter_map(|p| match p.named("team") {
        Some(ConfigValue::Integer(team)) => Some(*team),
        _ => None,
    })
    .collect();
    ensure!(
        teams == BTreeSet::from([0, 1]),
        "deathmatch respawns must cover teams 0 and 1"
    );
    Ok(())
}

/// All authored interaction-zone references must still resolve after upgrading.
fn validate_gameplay(project: &ConfigValue) -> Result<()> {
    let objects = array(
        project
            .named("client_objects")
            .context("missing client objects")?,
    )?;
    let names: BTreeSet<_> = objects
        .iter()
        .filter(|o| string(o, "game_object_type") == Some("collision_geometry"))
        .filter_map(|o| string(o, "full_name"))
        .collect();
    let groups = project
        .named("server_objects")
        .context("missing server objects")?;
    let collectors = array(
        groups
            .named("victory_items_containers")
            .context("missing collectors")?,
    )?;
    ensure!(
        collectors.len() == 2,
        "battery mode requires two collectors"
    );
    let teams: BTreeSet<_> = collectors
        .iter()
        .filter_map(|o| match o.named("team") {
            Some(ConfigValue::Integer(v)) => Some(*v),
            _ => None,
        })
        .collect();
    ensure!(
        teams == BTreeSet::from([0, 1]),
        "collectors must belong to opposite teams"
    );
    fn check(c: &ConfigValue, names: &BTreeSet<&str>) -> Result<()> {
        match c {
            ConfigValue::Named(fields) => {
                for field in fields {
                    if field.name == "collision_geometries" {
                        for zone in array(&field.value)? {
                            let name = string(zone, "name").context("unnamed interaction zone")?;
                            ensure!(names.contains(name), "missing interaction zone {name}");
                        }
                    } else {
                        check(&field.value, names)?;
                    }
                }
            }
            ConfigValue::Indexed(v) => {
                for child in v {
                    check(child, names)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    check(groups, &names)
}

/// Native walker-only box model the ladder ramps are cloned from: an
/// invisible surface (empty material) and walker collision primitives.
const RAMP_TEMPLATE: &str = "models/level/04/level_border.model";

/// Write one walker-collision model holding every ramp of `map` as box
/// primitives and instance it (walker mask only) in `project`.
fn emit_walker_ramps(
    map: &Map,
    source: SourceBuild,
    target: &mut ResourceDb,
    project: &mut ConfigValue,
    output: &Path,
    files: &mut Vec<BuiltFile>,
) -> Result<(usize, usize)> {
    let model = map.ramp_model(source);
    ensure!(
        target.is_file(&format!("models/{PLANK_MODEL}.model/settings"))
            || !(map.walker_ramps.iter().any(|r| r.planks) || map.walker_boxes.iter().any(|b| b.planks)),
        "plank model {PLANK_MODEL} is missing from the target"
    );
    let mut planks: Vec<([f32; 3], [f32; 3], [f32; 3])> = Vec::new();
    for path in [
        "settings",
        "render/export_properties",
        "render/donotwalkhere_sg/export_properties",
        "render/donotwalkhere_sg/converted_model",
    ] {
        let dest = format!("{model}/{path}");
        ensure!(!target.contains(&dest), "ramp model overwrites native {dest}");
        let bytes = target.read(&format!("{RAMP_TEMPLATE}/{path}"))?;
        emit(output, &dest, &bytes, "0.26g-walker-box-template", files)?;
    }
    let mut primitives = cfg(target, &format!("{RAMP_TEMPLATE}/walker_collision/exported_primitives"))?;
    let template = array(primitives.named("primitives").context("template primitives")?)?
        .first()
        .context("template has no primitive")?
        .clone();
    let mut boxes = Vec::new();
    for (index, ramp) in map.walker_ramps.iter().enumerate() {
        let (rotation, half, centre) = ramp_box(ramp)?;
        let mut primitive = template.clone();
        primitive.set_path("type", ConfigValue::Integer(1))?;
        primitive.set_path("mtl", ConfigValue::Integer(0))?;
        primitive.set_path("position", ConfigValue::Float3(centre))?;
        primitive.set_path("rotation", ConfigValue::Float3(rotation))?;
        primitive.set_path("scale", ConfigValue::Float3(half))?;
        primitive.set_path(
            "node_name",
            ConfigValue::String(format!("|ladder_ramps|walker_col|{}_{index:02}", ramp.name)),
        )?;
        boxes.push(primitive);
        if ramp.planks {
            let r = primitive_rotation(rotation);
            let length = (0..3).map(|i| (ramp.to[i] - ramp.from[i]).powi(2)).sum::<f32>().sqrt();
            let lanes = ((ramp.width / PLANK_PITCH).round() as usize).max(2);
            planks.extend(plank_strip(&ramp.name, ramp.from, r[0], r[1], length + 0.25, lanes));
        }
    }
    for (index, block) in map.walker_boxes.iter().enumerate() {
        ensure!(
            block.centre.iter().chain(&block.half).all(|v| v.is_finite())
                && block.half.iter().all(|v| *v > 0.0 && *v < 20.0)
                && block.yaw.is_finite(),
            "invalid walker box {}",
            block.name
        );
        let mut primitive = template.clone();
        primitive.set_path("type", ConfigValue::Integer(1))?;
        primitive.set_path("mtl", ConfigValue::Integer(0))?;
        primitive.set_path("position", ConfigValue::Float3(block.centre))?;
        primitive.set_path("rotation", ConfigValue::Float3([0.0, block.yaw, 0.0]))?;
        primitive.set_path("scale", ConfigValue::Float3(block.half))?;
        primitive.set_path(
            "node_name",
            ConfigValue::String(format!("|ladder_ramps|walker_col|{}_{:02}", block.name, map.walker_ramps.len() + index)),
        )?;
        boxes.push(primitive);
        if block.planks {
            let r = primitive_rotation([0.0, block.yaw, 0.0]);
            let top = [block.centre[0], block.centre[1] + block.half[1], block.centre[2]];
            let start = std::array::from_fn(|i| top[i] - r[0][i] * (block.half[0] + 0.15));
            let lanes = ((2.0 * block.half[2] / PLANK_PITCH).ceil() as usize).max(2);
            planks.extend(plank_strip(&block.name, start, r[0], [0.0, 1.0, 0.0], 2.0 * block.half[0] + 0.3, lanes));
        }
    }
    let count = boxes.len();
    primitives.set_path("primitives", ConfigValue::Indexed(boxes))?;
    emit(
        output,
        &format!("{model}/walker_collision/exported_primitives"),
        &BinaryConfig { root: primitives }.to_bytes()?,
        "srp-ladder-ramps",
        files,
    )?;
    let ConfigValue::Indexed(collisions) = project
        .named_mut("collision_objects")
        .context("project has no collision_objects")?
    else {
        bail!("collision_objects is not indexed")
    };
    collisions.push(ConfigValue::Named(vec![
        NamedValue { name: "rotation".into(), value: ConfigValue::Float3([0.0; 3]) },
        NamedValue { name: "position".into(), value: ConfigValue::Float3([0.0; 3]) },
        NamedValue { name: "cmask".into(), value: ConfigValue::Integer(4) },
        NamedValue {
            name: "lib_name".into(),
            value: ConfigValue::String(format!("resources/{model}/walker_collision")),
        },
        NamedValue { name: "cgroup".into(), value: ConfigValue::Integer(2) },
        NamedValue { name: "scale".into(), value: ConfigValue::Float3([1.0; 3]) },
    ]));
    if !planks.is_empty() {
        let ConfigValue::Indexed(visuals) = project
            .named_mut("render_visuals")
            .context("project has no render_visuals")?
        else {
            bail!("render_visuals is not indexed")
        };
        let prototype = visuals.first().context("project has no render visual")?.clone();
        for (position, rotation, scale) in &planks {
            let mut visual = prototype.clone();
            visual.set_path("position", ConfigValue::Float3(*position))?;
            visual.set_path("rotation", ConfigValue::Float3(*rotation))?;
            visual.set_path("scale", ConfigValue::Float3(*scale))?;
            visual.set_path("lib_name", ConfigValue::String(PLANK_MODEL.into()))?;
            visual.set_path("visual_name", ConfigValue::String(PLANK_MODEL.into()))?;
            visuals.push(visual);
        }
    }
    emit_props(&map.props, target, project)?;
    Ok((count, planks.len()))
}

/// Place native props as the native projects do: one render visual plus a
/// collision (cmask 16, cgroup 8) and a walker collision (cmask 4, cgroup 2)
/// instance of the model's own primitives.
fn emit_props(props: &[Prop], target: &mut ResourceDb, project: &mut ConfigValue) -> Result<()> {
    if props.is_empty() {
        return Ok(());
    }
    let mut collisions_added = Vec::new();
    let mut visuals_added = Vec::new();
    for prop in props {
        ensure!(
            prop.position.iter().chain(&prop.euler()).all(|v| v.is_finite()),
            "invalid prop {}",
            prop.name
        );
        for part in ["settings", "collision/exported_primitives", "walker_collision/exported_primitives"] {
            ensure!(
                target.is_file(&format!("models/{}.model/{part}", prop.model)),
                "prop {} model {} has no native {part}",
                prop.name,
                prop.model
            );
        }
        let rotation = ConfigValue::Float3(prop.euler());
        for (part, cmask, cgroup) in [("collision", 16, 8), ("walker_collision", 4, 2)] {
            collisions_added.push(ConfigValue::Named(vec![
                NamedValue { name: "rotation".into(), value: rotation.clone() },
                NamedValue { name: "position".into(), value: ConfigValue::Float3(prop.position) },
                NamedValue { name: "cmask".into(), value: ConfigValue::Integer(cmask) },
                NamedValue {
                    name: "lib_name".into(),
                    value: ConfigValue::String(format!("resources/models/{}.model/{part}", prop.model)),
                },
                NamedValue { name: "cgroup".into(), value: ConfigValue::Integer(cgroup) },
                NamedValue { name: "scale".into(), value: ConfigValue::Float3([1.0; 3]) },
            ]));
        }
        visuals_added.push(prop);
    }
    let ConfigValue::Indexed(collisions) = project
        .named_mut("collision_objects")
        .context("project has no collision_objects")?
    else {
        bail!("collision_objects is not indexed")
    };
    collisions.extend(collisions_added);
    let ConfigValue::Indexed(visuals) = project
        .named_mut("render_visuals")
        .context("project has no render_visuals")?
    else {
        bail!("render_visuals is not indexed")
    };
    let prototype = visuals.first().context("project has no render visual")?.clone();
    for prop in visuals_added {
        let mut visual = prototype.clone();
        visual.set_path("position", ConfigValue::Float3(prop.position))?;
        visual.set_path("rotation", ConfigValue::Float3(prop.euler()))?;
        visual.set_path("scale", ConfigValue::Float3([1.0; 3]))?;
        visual.set_path("lib_name", ConfigValue::String(prop.model.clone()))?;
        visual.set_path("visual_name", ConfigValue::String(prop.model.clone()))?;
        visuals.push(visual);
    }
    Ok(())
}

/// Replace audited donor collision with the target build's re-authored
/// collision of the same model. Both primitive payloads are hash-pinned, the
/// donor directory must actually be imported, and every target file in the
/// directory (including meshes the donor lacks) is relocated beside the
/// donor model, so instance transforms and material bindings stay unchanged.
fn emit_collision_successors(
    successors: &BTreeMap<String, CollisionSuccessor>,
    donor_files: &BTreeSet<String>,
    donor: &mut ResourceDb,
    target: &mut ResourceDb,
    source: SourceBuild,
    output: &Path,
    files: &mut Vec<BuiltFile>,
    repairs: &mut BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    for (dir, pin) in successors {
        ensure!(
            dir.starts_with("models/")
                && (dir.ends_with(".model/collision") || dir.ends_with(".model/walker_collision")),
            "collision successor must name a model collision directory: {dir}"
        );
        let primitives = format!("{dir}/exported_primitives");
        ensure!(
            donor_files.contains(&primitives),
            "collision successor is not imported from the donor: {dir}"
        );
        let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        ensure!(
            digest(&donor.read(&primitives)?) == pin.donor_primitives_sha256,
            "donor collision changed: {dir}"
        );
        ensure!(
            digest(&target.read(&primitives)?) == pin.target_primitives_sha256,
            "target successor collision changed: {dir}"
        );
        let prefix = format!("{dir}/");
        let paths: Vec<String> = target
            .paths_with_prefix(&prefix)
            .filter(|p| target.is_file(p))
            .map(str::to_owned)
            .collect();
        for path in paths {
            let dest = relocate_path(&path, source);
            ensure!(
                !target.contains(&dest),
                "would overwrite native resource {dest}"
            );
            let bytes = target.read(&path)?;
            emit(output, &dest, &bytes, "0.26g-successor-collision", files)?;
        }
        repairs.insert(
            dir.clone(),
            format!("target-build successor collision: {}", pin.reason),
        );
        dirs.push(dir.clone());
    }
    Ok(dirs)
}

fn relocate_path(path: &str, source: SourceBuild) -> String {
    let namespace = format!("ported/{}", source.prefix());
    for family in ["sounds/single/", "sounds/collections/", "sounds/composite/"] {
        if let Some(tail) = path.strip_prefix(family) {
            if source.early() && family == "sounds/single/" {
                if let Some(stem) = tail.strip_suffix(".single_sound_options") {
                    return format!("{family}{namespace}/{stem}.raw_options");
                }
            }
            return format!("{family}{namespace}/{tail}");
        }
    }
    let (family, tail) = path.split_once('/').expect("resource has a family");
    if family == "projects" {
        format!("projects/{}_{tail}", source.prefix())
    } else {
        format!("{family}/{namespace}/{tail}")
    }
}

fn replacements(paths: &BTreeSet<String>, source: SourceBuild) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for path in paths {
        let dest = relocate_path(path, source);
        result.insert(path.clone(), dest.clone());
        result.insert(format!("resources/{path}"), format!("resources/{dest}"));
        for marker in [".model/", ".skinned_model/"] {
            if let Some((model, _)) = path.split_once(marker) {
                let model_ext = &marker[..marker.len() - 1];
                let full = format!("{model}{model_ext}");
                let relocated = relocate_path(&full, source);
                result.insert(full.clone(), relocated.clone());
                result.insert(
                    format!("resources/{full}"),
                    format!("resources/{relocated}"),
                );
                result.insert(
                    model.trim_start_matches("models/").into(),
                    relocated
                        .trim_start_matches("models/")
                        .trim_end_matches(model_ext)
                        .into(),
                );
            }
        }
        for (family, ext) in [
            ("textures/", ".dds"),
            ("material_instances/", ".material"),
            ("particles/", ".particle"),
            ("particles/", ".binary_particle"),
            ("sounds/single/", ".raw_options"),
            ("sounds/single/", ".single_sound_options"),
            ("sounds/collections/", ".sound_collection"),
            ("sounds/composite/", ".composite_sound"),
        ] {
            if path.starts_with(family) && path.ends_with(ext) {
                result.insert(
                    path.trim_start_matches(family).trim_end_matches(ext).into(),
                    dest.trim_start_matches(family)
                        .trim_end_matches(ext)
                        .trim_end_matches(".raw_options")
                        .into(),
                );
            }
        }
    }
    result
}

fn rewrite(c: &mut ConfigValue, substitutions: &BTreeMap<String, String>) {
    rewrite_inner(c, substitutions, false, None);
}

fn rewrite_inner(
    c: &mut ConfigValue,
    substitutions: &BTreeMap<String, String>,
    resource_names: bool,
    family: Option<&str>,
) {
    match c {
        ConfigValue::String(s) => {
            let normalized = s.replace('\\', "/");
            if let Some(family) = family {
                // Short names are local to their resource family. A material
                // and a shared native particle can both be fx/lights/oil_lamp.
                let candidates: &[(&str, &str)] = match family {
                    "particle" => &[
                        ("particles/", ".particle"),
                        ("particles/", ".binary_particle"),
                    ],
                    "texture" => &[("textures/", ".dds")],
                    "material" => &[("material_instances/", ".material")],
                    "sound" => &[
                        ("sounds/single/", ".raw_options"),
                        ("sounds/single/", ".single_sound_options"),
                        ("sounds/collections/", ".sound_collection"),
                        ("sounds/composite/", ".composite_sound"),
                    ],
                    _ => unreachable!(),
                };
                for (prefix, extension) in candidates {
                    if let Some(dest) =
                        substitutions.get(&format!("{prefix}{normalized}{extension}"))
                    {
                        let short = dest.strip_prefix(prefix).unwrap();
                        *s = short
                            .strip_suffix(extension)
                            .or_else(|| {
                                (*extension == ".single_sound_options")
                                    .then(|| short.strip_suffix(".raw_options"))
                                    .flatten()
                            })
                            .expect("relocated resource extension")
                            .into();
                        return;
                    }
                }
                // Explicitly qualified references still have an unambiguous
                // mapping. Otherwise retain the shared native short name.
                if let Some(dest) = substitutions.get(&normalized).filter(|_| {
                    normalized.starts_with("resources/")
                        || candidates.iter().any(|(p, _)| normalized.starts_with(p))
                }) {
                    *s = dest.clone();
                }
                return;
            }
            let (base, suffix) = normalized
                .split_once('#')
                .map_or((normalized.as_str(), ""), |(a, b)| (a, b));
            let mapped = substitutions.get(base).cloned().or_else(|| {
                // Model collision subresources carry suffixes such as /collision.
                [".model/", ".skinned_model/"].iter().find_map(|marker| {
                    let at = base.find(marker)? + marker.len() - 1;
                    substitutions
                        .get(&base[..at])
                        .map(|p| format!("{p}{}", &base[at..]))
                })
            });
            if let Some(mut mapped) = mapped {
                if !suffix.is_empty() {
                    mapped.push('#');
                    mapped.push_str(suffix);
                }
                *s = mapped;
            }
        }
        ConfigValue::Named(v) => {
            let particle = v.iter().any(|f| {
                f.name == "game_object_type"
                    && matches!(&f.value, ConfigValue::String(s) if s == "particle")
            });
            for f in v {
                let child_family = if !resource_names {
                    None
                } else if f.name == "lib_name" && particle {
                    Some("particle")
                } else if f.name.starts_with("texture_") || f.name.ends_with("_texture") {
                    Some("texture")
                } else if f.name == "material_name" || f.name == "Material" {
                    Some("material")
                } else if f.name == "sound_name" {
                    Some("sound")
                } else if f.name == "value" {
                    family
                } else {
                    None
                };
                rewrite_inner(&mut f.value, substitutions, resource_names, child_family)
            }
        }
        ConfigValue::Indexed(v) => {
            for f in v {
                rewrite_inner(f, substitutions, resource_names, family)
            }
        }
        _ => (),
    }
}

/// Remove stale references to geometry absent from the donor itself, retaining
/// its LOD assignments. New material associations require an explicit review.
fn repair_settings(
    c: &mut ConfigValue,
    actual: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
) -> Result<bool> {
    let before = c.clone();
    if let Some(ConfigValue::Named(materials)) = c.named_mut("material_settings") {
        for entry in materials.iter_mut() {
            if let Some(name) = renames.get(&entry.name) {
                entry.name = name.clone();
            }
        }
        materials.retain(|entry| actual.contains(&entry.name));
        let named: BTreeSet<_> = materials.iter().map(|entry| entry.name.clone()).collect();
        ensure!(
            &named == actual,
            "render geometry has no reviewed material association: {:?}",
            actual.difference(&named).collect::<Vec<_>>()
        );
    } else {
        bail!("model has no material_settings")
    }
    fn prune(c: &mut ConfigValue, actual: &BTreeSet<String>, renames: &BTreeMap<String, String>) {
        match c {
            ConfigValue::Indexed(v) => {
                for value in v.iter_mut() {
                    if let ConfigValue::String(s) = value {
                        if let Some(new) = renames.get(s) {
                            *s = new.clone();
                        }
                    }
                }
                v.retain(|value| !matches!(value,ConfigValue::String(s) if !actual.contains(s)));
            }
            ConfigValue::Named(v) => {
                for entry in v {
                    prune(&mut entry.value, actual, renames)
                }
            }
            _ => (),
        }
    }
    if let Some(lod) = c.named_mut("lod_hierrarchy") {
        prune(lod, actual, renames);
    }
    Ok(*c != before)
}

fn particle_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "particle_entity_emitter_type" => &["AffectTransformToVelocity"],
        "particle_action_random_velocity_type" => {
            &["UseAnimatedMultiplier", "AnimatedVelocityMultiplier"]
        }
        "particle_action_turbulence_type" => &["Noise"],
        "particle_action_light_type" => &["MinScreenFactorForShadowCasting", "AffectClouds"],
        _ => &[],
    }
}
pub(crate) fn particle_defaults(target: &mut ResourceDb) -> Result<BTreeMap<String, ConfigValue>> {
    fn collect(c: &ConfigValue, defaults: &mut BTreeMap<String, ConfigValue>) {
        if let Some(kind) = string(c, "particle_entity_type") {
            if let Some(properties) = c.named("properties") {
                for name in particle_fields(kind) {
                    if let Some(value) = properties.named(name) {
                        defaults
                            .entry(format!("{kind}/{name}"))
                            .or_insert_with(|| value.clone());
                    }
                }
            }
        }
        match c {
            ConfigValue::Named(v) => {
                for e in v {
                    collect(&e.value, defaults)
                }
            }
            ConfigValue::Indexed(v) => {
                for e in v {
                    collect(e, defaults)
                }
            }
            _ => (),
        }
    }
    let mut defaults = BTreeMap::new();
    let paths: Vec<_> = target
        .paths_with_prefix("particles/")
        .filter(|p| p.ends_with(".particle"))
        .map(str::to_owned)
        .collect();
    for path in paths {
        collect(&cfg(target, &path)?, &mut defaults);
    }
    // These switches did not exist in 0.21; leave the new behaviours off.
    for (kind, name) in [
        ("particle_entity_emitter_type", "AffectTransformToVelocity"),
        (
            "particle_action_random_velocity_type",
            "UseAnimatedMultiplier",
        ),
        ("particle_action_light_type", "AffectClouds"),
    ] {
        let key = format!("{kind}/{name}");
        ensure!(
            defaults.contains_key(&key),
            "missing native particle property {key}"
        );
        defaults.insert(key, ConfigValue::Boolean(false));
    }
    Ok(defaults)
}
pub(crate) fn adapt_particle(c: &mut ConfigValue, defaults: &BTreeMap<String, ConfigValue>) -> Result<bool> {
    let mut changed = false;
    if let Some(kind) = string(c, "particle_entity_type").map(str::to_owned) {
        if let Some(properties) = c.named_mut("properties") {
            for name in particle_fields(&kind) {
                if properties.named(name).is_none() {
                    let value = defaults
                        .get(&format!("{kind}/{name}"))
                        .with_context(|| format!("no native particle default for {kind}/{name}"))?;
                    properties.set_path(name, value.clone())?;
                    changed = true;
                }
            }
        }
    }
    match c {
        ConfigValue::Named(v) => {
            for e in v {
                changed |= adapt_particle(&mut e.value, defaults)?
            }
        }
        ConfigValue::Indexed(v) => {
            for e in v {
                changed |= adapt_particle(e, defaults)?
            }
        }
        _ => (),
    }
    Ok(changed)
}
fn adapt_collisions(
    project: &mut ConfigValue,
    donor: &ResourceDb,
    allowed_missing: &BTreeSet<String>,
    project_path: &str,
    repairs: &mut BTreeMap<String, String>,
) -> Result<()> {
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("collision_objects") else {
        return Ok(());
    };
    let mut retained = Vec::new();
    let available = |path: &str| {
        donor.is_file(path)
            || donor
                .paths_with_prefix(&format!("{path}/"))
                .any(|p| donor.is_file(p))
    };
    for mut object in std::mem::take(objects) {
        let reference = string(&object, "lib_name")
            .context("collision lacks lib_name")?
            .to_owned();
        let normalized = reference.replace('\\', "/");
        let (base, suffix) = normalized
            .split_once('#')
            .map_or((normalized.as_str(), String::new()), |(a, b)| {
                (a, format!("#{b}"))
            });
        let path = base.trim_start_matches("resources/");
        if !available(path) && donor.contains(path) {
            // An empty folder node is an authored "no shape": the source cook
            // probes it by path and creates nothing (retail 0.26 ships the
            // same empty walker nodes for these models). Substituting the
            // other collision kind would add bullet geometry to the movement
            // group, or walker geometry to the bullet group.
            repairs.insert(
                format!("{project_path} -> {reference}"),
                "omitted: empty collision payload in donor; source creates no shape".into(),
            );
            continue;
        }
        if !available(path) {
            let (model, kind) = path.rsplit_once('/').context("invalid collision path")?;
            let alternate = format!(
                "{model}/{}",
                if kind == "walker_collision" {
                    "collision"
                } else {
                    "walker_collision"
                }
            );
            if available(&alternate) {
                let replacement = format!(
                    "{}{alternate}{suffix}",
                    if base.starts_with("resources/") {
                        "resources/"
                    } else {
                        ""
                    }
                );
                object.set_path("lib_name", ConfigValue::String(replacement.clone()))?;
                repairs.insert(format!("{project_path} -> {reference}"), replacement);
            } else {
                ensure!(
                    allowed_missing.contains(path),
                    "no donor collision for {reference}"
                );
                repairs.insert(
                    format!("{project_path} -> {reference}"),
                    "omitted: no collision payload in donor".into(),
                );
                continue;
            }
        }
        retained.push(object);
    }
    *objects = retained;
    Ok(())
}

/// Early sound files whose donor stem has a native-format `.raw_options`.
/// The 0.11e loader reads only spl_preset/spl_value; 0.26 re-mixed many of the
/// same-named sounds (different spl_value plus volume_k), so resolving the
/// shared native options changes their level. Import the donor stem whole.
/// Stems with only a legacy `.single_sound_options` (0.10b/0.11a) are left to
/// the dependency scanner.
fn early_sound_with_raw_options(donor: &ResourceDb, path: &str) -> bool {
    let Some(tail) = path.strip_prefix("sounds/single/") else {
        return false;
    };
    let stem = [".raw_options", ".high.ogg", ".high.rms"]
        .iter()
        .find_map(|ext| tail.strip_suffix(ext));
    stem.is_some_and(|stem| donor.is_file(&format!("sounds/single/{stem}.raw_options")))
}

/// The options of a texture whose donor payload is BC2. The converter
/// re-encodes BC2 as BC3, so the declared format must say DXT5 (0.11e's own
/// remains textures declare DXT1a over DXT3 data). Returns the rewritten
/// options, or None when the format already matches or the texture is not BC2.
fn options_for_reencoded_bc2(options: &[u8], donor_dds: &[u8]) -> Result<Option<Vec<u8>>> {
    if donor_dds.get(84..88) != Some(b"DXT3".as_slice()) {
        return Ok(None);
    }
    let mut config = BinaryConfig::parse(options).context("decoding texture options")?;
    if config.root.named("options").and_then(|o| o.named("format"))
        == Some(&ConfigValue::String("DXT5".into()))
    {
        return Ok(None);
    }
    config
        .root
        .set_path("options.format", ConfigValue::String("DXT5".into()))?;
    Ok(Some(config.to_bytes()?))
}

fn is_material(path: &str) -> bool {
    path.starts_with("material_instances/") && path.ends_with(".material")
}

fn texture_options(dds: &str) -> String {
    format!("{}.options", dds.strip_suffix(".dds").unwrap_or(dds))
}

struct ConvertedMaterial {
    root: ConfigValue,
    template_path: String,
    /// The native maps it binds ([`crate::material_finish::adopt_native_finish`]).
    native_maps: BTreeSet<String>,
    native_finish: bool,
    /// The catalogue's notes on the material switches it restored or bound.
    switch_notes: Vec<String>,
}

fn visibility_selector(name: &str) -> bool {
    matches!(name, "two_sided" | "is_cast_shadow" | "use_alpha_test"
        | "use_vertex_alpha_test" | "texture_alpha_multiply_vertex_alpha"
        | "use_alphablended_diffuse" | "use_alphablended_normal" | "use_soft_edges")
}

/// A same-path native template supplies the schema and finish, not the donor's
/// visibility contract. In particular stucco_06 became two-sided after 0.21;
/// copying that selector draws the backs of School's basement ceilings. Do this
/// before native-equivalence deduplication so a differing contract stays private.
fn preserve_material_visibility(donor: &ConfigValue, converted: &mut ConfigValue) -> Result<()> {
    fn apply(source: &ConfigValue, target: &mut ConfigValue, path: &str) -> Result<()> {
        let ConfigValue::Named(fields) = source else { return Ok(()) };
        for field in fields {
            let path = format!("{path}.{}", field.name);
            if visibility_selector(&field.name) {
                let value = field.value.named("value").context(format!("{path}.value missing"))?;
                ensure!(matches!(value, ConfigValue::Boolean(_)), "{path}.value is not boolean");
                let destination = target.named_mut(&field.name)
                    .with_context(|| format!("native schema cannot preserve {path}"))?;
                ensure!(matches!(destination.named("value"), Some(ConfigValue::Boolean(_))),
                    "native schema cannot preserve boolean {path}.value");
                destination.set_path("value", value.clone())?;
            } else if let Some(destination) = target.named_mut(&field.name) {
                apply(&field.value, destination, &path)?;
            } else if contains_visibility(&field.value) {
                bail!("native schema cannot preserve visibility stage {path}");
            }
        }
        Ok(())
    }
    fn contains_visibility(value: &ConfigValue) -> bool {
        match value {
            ConfigValue::Named(fields) => fields.iter().any(|f|
                visibility_selector(&f.name) || contains_visibility(&f.value)),
            _ => false,
        }
    }
    apply(donor, converted, "root")
}

/// A material's render stages (`material/common/stages`: forward, lighting, g_stage...).
fn material_stages(root: &ConfigValue) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(ConfigValue::Named(stages)) = root
        .named("material")
        .and_then(|m| m.named("common"))
        .and_then(|c| c.named("stages"))
    {
        out.extend(stages.iter().map(|s| s.name.clone()));
    }
    out
}

/// A particle's emitters: each `Material` it names, with the path of names that leads to it (an
/// emitter's child id), so two effects compare emitter by emitter.
fn particle_emitters(root: &ConfigValue) -> BTreeSet<(String, String)> {
    fn walk(value: &ConfigValue, at: &str, out: &mut BTreeSet<(String, String)>) {
        match value {
            ConfigValue::Named(fields) => {
                for field in fields {
                    match &field.value {
                        ConfigValue::String(material) if field.name == "Material" => {
                            out.insert((at.to_owned(), material.replace('\\', "/")));
                        }
                        child => walk(child, &format!("{at}/{}", field.name), out),
                    }
                }
            }
            ConfigValue::Indexed(items) => {
                for (i, item) in items.iter().enumerate() {
                    walk(item, &format!("{at}[{i}]"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(root, "", &mut out);
    out
}

fn is_particle_material(root: &ConfigValue) -> bool {
    root.named("material")
        .and_then(|m| m.named("instance"))
        .and_then(|i| string(i, "base_material"))
        == Some("default_particle")
}

/// Whether `template` has each of the donor's render stages that hold a
/// visibility selector ([`preserve_material_visibility`] needs them).
fn has_visibility_stages(donor: &ConfigValue, template: &ConfigValue) -> bool {
    fn holds_visibility(value: &ConfigValue) -> bool {
        match value {
            ConfigValue::Named(fields) => fields.iter().any(|f|
                visibility_selector(&f.name) || holds_visibility(&f.value)),
            _ => false,
        }
    }
    let Some(ConfigValue::Named(stages)) = donor.named("material") else { return true };
    stages.iter().all(|stage| !holds_visibility(&stage.value)
        || template.named("material").is_some_and(|m| m.named(&stage.name).is_some()))
}

/// A donor material on its 0.26 template, with the finish of the target's
/// material of the same path, or the manifest's reviewed constant finish.
fn convert_material(
    m: &Manifest,
    catalog: &crate::material_conversion::MaterialCatalog,
    donor: &ResourceDb,
    target: &mut ResourceDb,
    path: &str,
    bytes: &[u8],
) -> Result<ConvertedMaterial> {
    // The target's material of the same path is the template only while it
    // has every donor render stage that carries visibility. Chemical Plant's
    // green_smoke is a forward particle in 0.21 and a lit one in 0.26: on that
    // template the donor's stage and its visibility would be gone. Such a
    // material is converted like one the target does not have. An early
    // donor's material never takes the target's of the same path.
    let donor_root = BinaryConfig::parse(bytes)?.root;
    let native = !m.source_build.early()
        && target.is_file(path)
        && has_visibility_stages(&donor_root, &cfg(target, path)?);
    let explicit = m
        .material_templates
        .get(path)
        .map(String::as_str)
        .or_else(|| native.then_some(path));
    let converted = catalog
        .convert(path, bytes, explicit, donor, target)
        .with_context(|| format!("converting {path}"))?;
    let mut root = BinaryConfig::parse(&converted.bytes)?.root;
    let mut native_maps = BTreeSet::new();
    if native {
        ensure!(
            !m.material_finishes.contains_key(path),
            "{path} has a native material; it takes the native finish"
        );
        native_maps = crate::material_finish::adopt_native_finish(&mut root, &cfg(target, path)?)
            .with_context(|| format!("native finish of {path}"))?;
    } else if let Some(finish) = m.material_finishes.get(path) {
        crate::material_finish::set_constant_finish(&mut root, *finish)
            .with_context(|| format!("finish of {path}"))?;
    }
    if let Some(exception) = m.finish_exceptions.get(path) {
        crate::material_finish::apply_finish_exception(&mut root, exception)
            .with_context(|| format!("finish exception of {path}"))?;
    }
    preserve_material_visibility(&donor_root, &mut root)
        .with_context(|| format!("original visibility of {path}"))?;
    Ok(ConvertedMaterial {
        root,
        template_path: converted.template_path,
        native_maps,
        native_finish: native,
        switch_notes: converted.switch_notes,
    })
}

/// The donor textures and converted materials that are the target's own
/// (see [`crate::native_equivalence`]). A converted material is the
/// target's when it is the same config and every texture it binds is the
/// target's.
fn native_equivalents(
    donor: &mut ResourceDb,
    target: &mut ResourceDb,
    donor_files: &BTreeSet<String>,
    materials: &BTreeMap<String, ConvertedMaterial>,
    native_bound: &BTreeSet<String>,
) -> Result<(
    BTreeMap<String, crate::native_equivalence::TextureMatch>,
    BTreeSet<String>,
)> {
    // A particle's transparency keeps the target's file while the full-size
    // image is the same: 0.21's `points` textures raise alpha in their small
    // mips (2 of 255 at full size, 122-190 from 16x16 down), 0.26's particle
    // pass samples those levels and draws pale square sprites.
    let visibility_textures: BTreeSet<_> = materials.values()
        .filter(|converted| !is_particle_material(&converted.root))
        .flat_map(|converted| crate::material_finish::material_alpha_textures(&converted.root))
        .map(|name| format!("textures/{name}.dds"))
        .collect();
    let mut textures = BTreeMap::new();
    for path in donor_files
        .iter()
        .filter(|p| p.starts_with("textures/") && p.ends_with(".dds"))
    {
        if !target.is_file(path) {
            continue;
        }
        let options = texture_options(path);
        let donor_options = if donor.is_file(&options) {
            Some(donor.read(&options)?)
        } else {
            None
        };
        let target_options = if target.is_file(&options) {
            Some(target.read(&options)?)
        } else {
            None
        };
        if let Some(kind) = crate::native_equivalence::texture_match(
            &donor.read(path)?,
            donor_options.as_deref(),
            &target.read(path)?,
            target_options.as_deref(),
            if visibility_textures.contains(path) {
                crate::native_equivalence::TextureUsage::Alpha
            } else {
                crate::native_equivalence::TextureUsage::Colour
            },
        ) {
            textures.insert(path.clone(), kind);
        }
    }
    let mut native_materials = BTreeSet::new();
    for (path, converted) in materials {
        if !target.is_file(path) || cfg(target, path)? != converted.root {
            continue;
        }
        let all_native = crate::material_finish::material_textures(&converted.root)
            .iter()
            .all(|texture| {
                let Ok(name) = crate::material_conversion::canonical_texture_reference(texture)
                else {
                    return false;
                };
                let dds = format!("textures/{name}.dds");
                native_bound.contains(&name)
                    || textures.contains_key(&dds)
                    || (!donor_files.contains(&dds) && target.is_file(&dds))
            });
        if all_native {
            native_materials.insert(path.clone());
        }
    }
    Ok((textures, native_materials))
}

fn is_config_resource(path: &str) -> bool {
    matches!(
        path.rsplit('/').next().unwrap_or(path),
        "client_project"
            | "server_project"
            | "settings"
            | "export_properties"
            | "exported_primitives"
    ) || [
        ".material",
        ".options",
        ".particle",
        ".binary_particle",
        ".sound_collection",
        ".composite_sound",
        ".raw_options",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
}

/// Refuse a config with a non-finite float, and an environment whose values a
/// 0.26 shader would turn into NaN (`early::environment_hazards`).
fn check_finite_config(path: &str, root: &ConfigValue) -> Result<()> {
    let bad = early::nonfinite_values(root);
    ensure!(
        bad.is_empty(),
        "{path}: non-finite values: {}",
        bad.join(", ")
    );
    if let Some(objects) = root.named("client_objects") {
        for object in array(objects)? {
            if string(object, "game_object_type") != Some("environment") {
                continue;
            }
            if let Some(properties) = object.named("properties") {
                let hazards = early::environment_hazards(properties);
                ensure!(
                    hazards.is_empty(),
                    "{path}: environment yields NaN in 0.26: {}",
                    hazards.join("; ")
                );
            }
        }
    }
    Ok(())
}

/// A 4x4 single-mip DXT5 texture that is zero in every channel, followed by
/// the archive's trailing sRGB byte (0: linear).
fn null_texture_dds() -> Vec<u8> {
    let mut dds = Vec::with_capacity(128 + 16 + 1);
    dds.extend_from_slice(b"DDS ");
    let mut header = [0u32; 31];
    header[0] = 124; // dwSize
    header[1] = 0x1 | 0x2 | 0x4 | 0x1000 | 0x80000; // CAPS|HEIGHT|WIDTH|PIXELFORMAT|LINEARSIZE
    header[2] = 4; // height
    header[3] = 4; // width
    header[4] = 16; // linear size
    header[6] = 1; // mip count
    header[18] = 32; // pixel format size
    header[19] = 0x4; // DDPF_FOURCC
    header[20] = u32::from_le_bytes(*b"DXT5");
    header[26] = 0x1000; // DDSCAPS_TEXTURE
    for word in header {
        dds.extend_from_slice(&word.to_le_bytes());
    }
    dds.extend_from_slice(&[0u8; 16]);
    dds.push(0);
    dds
}

fn emit(
    output: &Path,
    path: &str,
    bytes: &[u8],
    source: &str,
    files: &mut Vec<BuiltFile>,
) -> Result<()> {
    let dest = crate::archive::safe_join(&output.join("overlay"), path)?;
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::write(dest, bytes)?;
    files.push(crate::weapon::record_file(path, source, bytes));
    Ok(())
}

/// Remove from a converted material every render stage (`common.stages.<name>`
/// and its `<name>` section) that the source material lacks. A generated X-Ray
/// glow or light ray is cloned from the v0.100b tracer, which is forward only;
/// its 0.26 namesake adds a distortion stage (fx/pfx/distort_09), and that pass
/// refracts the wall behind every light-ray box into banded, cut-out contours.
/// Dropping a pass requests no new shader variant. Returns the dropped names.
fn drop_template_only_stages(converted: &mut Vec<u8>, source: &[u8]) -> Result<Vec<String>> {
    let stages = |c: &ConfigValue| -> Vec<String> {
        match c.named("material").and_then(|m| m.named("common")).and_then(|m| m.named("stages")) {
            Some(ConfigValue::Named(fields)) => fields.iter().map(|f| f.name.clone()).collect(),
            _ => Vec::new(),
        }
    };
    let source = BinaryConfig::parse(source)?.root;
    let mut config = BinaryConfig::parse(converted)?;
    let keep = stages(&source);
    if keep.is_empty() {
        return Ok(Vec::new());
    }
    let dropped: Vec<String> = stages(&config.root).into_iter().filter(|s| !keep.contains(s)).collect();
    if dropped.is_empty() {
        return Ok(dropped);
    }
    let Some(ConfigValue::Named(material)) = config.root.named_mut("material") else {
        bail!("converted material has no material section");
    };
    material.retain(|f| !dropped.contains(&f.name));
    let Some(ConfigValue::Named(common)) = material.iter_mut().find(|f| f.name == "common").map(|f| &mut f.value) else {
        bail!("converted material has no common section");
    };
    let Some(ConfigValue::Named(stage_list)) = common.iter_mut().find(|f| f.name == "stages").map(|f| &mut f.value) else {
        bail!("converted material has no stage list");
    };
    stage_list.retain(|f| !dropped.contains(&f.name));
    ensure!(!stage_list.is_empty(), "dropping template-only stages left no stage");
    *converted = config.to_bytes()?;
    Ok(dropped)
}

/// The `Material` names of a particle's emitters.
fn particle_materials(c: &ConfigValue, out: &mut BTreeSet<String>) {
    match c {
        ConfigValue::Named(fields) => {
            for f in fields {
                match &f.value {
                    ConfigValue::String(s) if f.name == "Material" && !s.is_empty() => {
                        out.insert(s.replace('\\', "/"));
                    }
                    value => particle_materials(value, out),
                }
            }
        }
        ConfigValue::Indexed(values) => values.iter().for_each(|v| particle_materials(v, out)),
        _ => (),
    }
}

/// The materials the target's particles draw with, by their render stages'
/// effects: what 0.26g's particle renderer has every technique of (a stage
/// effect no stock particle uses can lack the particle path: the lighting
/// stage of a forward_lighting material has no technique 2, which
/// stage_lights 0x193360 asks of a lit particle, and the game faults in
/// res_effect::apply_pass 0x3D7230).
fn particle_material_kinds(
    target: &mut ResourceDb,
) -> Result<BTreeMap<BTreeMap<String, String>, BTreeSet<String>>> {
    let paths: Vec<_> = target
        .paths_with_prefix("particles/")
        .filter(|p| p.ends_with(".particle"))
        .map(str::to_owned)
        .collect();
    let mut names = BTreeSet::new();
    for path in paths {
        particle_materials(&cfg(target, &path)?, &mut names);
    }
    let mut kinds: BTreeMap<_, BTreeSet<String>> = BTreeMap::new();
    for name in names {
        let path = format!("material_instances/{name}.material");
        if !target.is_file(&path) {
            continue;
        }
        let effects = crate::material_conversion::effect_signature(&cfg(target, &path)?);
        if !effects.is_empty() {
            kinds.entry(effects).or_default().insert(path);
        }
    }
    Ok(kinds)
}

/// The render stages' effects a donor particle material takes in 0.26g:
/// 0.10b splits the lit particle 0.26g draws in one lighting stage
/// (`particle_lighting`) into distortion, lighting and forward stages (the
/// 0.1.1e smoke and dust: its forward and distortion stages draw nothing,
/// emissive multiplier 0 and distortion scale 0); any other the same.
fn particle_counterpart(donor: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let split: BTreeMap<String, String> = [
        ("distortion", "distortion_default"),
        ("forward", "forward_default"),
        ("lighting", "lighting_default"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    if *donor == split {
        BTreeMap::from([("lighting".to_owned(), "particle_lighting".to_owned())])
    } else {
        donor.clone()
    }
}

/// The (entity type, property) pairs the target's particles hold as data
/// sources: a table naming its `selected_source`.
fn particle_source_properties(target: &mut ResourceDb) -> Result<BTreeSet<(String, String)>> {
    fn collect(c: &ConfigValue, out: &mut BTreeSet<(String, String)>) {
        if let (Some(kind), Some(ConfigValue::Named(properties))) =
            (string(c, "particle_entity_type"), c.named("properties"))
        {
            for p in properties {
                if p.value.named("selected_source").is_some() {
                    out.insert((kind.to_owned(), p.name.clone()));
                }
            }
        }
        match c {
            ConfigValue::Named(v) => v.iter().for_each(|e| collect(&e.value, out)),
            ConfigValue::Indexed(v) => v.iter().for_each(|e| collect(e, out)),
            _ => (),
        }
    }
    let mut out = BTreeSet::new();
    let paths: Vec<_> = target
        .paths_with_prefix("particles/")
        .filter(|p| p.ends_with(".particle"))
        .map(str::to_owned)
        .collect();
    for path in paths {
        collect(&cfg(target, &path)?, &mut out);
    }
    Ok(out)
}

/// A constant float source of `value`, as 0.26g writes one (the stock
/// billboards' MovieStartFrame): one key of a curve of the particle's age.
fn constant_float_source(value: f32) -> ConfigValue {
    let named = |pairs: Vec<(&str, ConfigValue)>| {
        ConfigValue::Named(
            pairs
                .into_iter()
                .map(|(name, value)| NamedValue { name: name.into(), value })
                .collect(),
        )
    };
    named(vec![
        ("color", ConfigValue::String("red".into())),
        ("type", ConfigValue::String("float_curve".into())),
        (
            "data",
            named(vec![(
                "curve0",
                named(vec![(
                    "key0",
                    named(vec![
                        ("left_tangent", ConfigValue::Float2([0.0, value])),
                        ("right_tangent", ConfigValue::Float2([2.0, value])),
                        ("position", ConfigValue::Float2([1.0, value])),
                    ]),
                )]),
            )]),
        ),
    ])
}

/// An earlier particle's number where 0.26g reads a data source, as a constant
/// source of that number, inline and in the particle's `data_sources/float`.
/// 0.10b reads a billboard's MovieStartFrame as a float (0 a random first
/// frame, n frame n); 0.26g reads it as a curve, and counting a particle's
/// sources (0x366FC0 -> 0x366970) takes the number for a table: the game faults
/// at its first particle load (0.1.1e's material hits). Returns how many.
fn scalar_sources(root: &mut ConfigValue, sources: &BTreeSet<(String, String)>) -> Result<usize> {
    fn walk(
        c: &mut ConfigValue,
        sources: &BTreeSet<(String, String)>,
        next: &mut usize,
        made: &mut Vec<(String, ConfigValue)>,
    ) -> Result<()> {
        if let Some(kind) = string(c, "particle_entity_type").map(str::to_owned) {
            if let Some(ConfigValue::Named(properties)) = c.named_mut("properties") {
                for p in properties.iter_mut() {
                    let value = match p.value {
                        ConfigValue::Integer(v) => v as f32,
                        ConfigValue::Float(v) => v,
                        _ => continue,
                    };
                    if !sources.contains(&(kind.clone(), p.name.clone())) {
                        continue;
                    }
                    let name = format!("float{next}");
                    *next += 1;
                    let source = constant_float_source(value);
                    p.value = ConfigValue::Named(vec![
                        NamedValue { name: "Input".into(), value: ConfigValue::String("Age".into()) },
                        NamedValue { name: "source".into(), value: source.clone() },
                        NamedValue { name: "selected_source".into(), value: ConfigValue::String(name.clone()) },
                    ]);
                    made.push((name, source));
                }
            }
        }
        match c {
            ConfigValue::Named(v) => {
                for e in v {
                    walk(&mut e.value, sources, next, made)?
                }
            }
            ConfigValue::Indexed(v) => {
                for e in v {
                    walk(e, sources, next, made)?
                }
            }
            _ => (),
        }
        Ok(())
    }
    let mut next = match root.named("data_sources").and_then(|d| d.named("float")) {
        Some(ConfigValue::Named(floats)) => floats
            .iter()
            .filter_map(|f| f.name.strip_prefix("float")?.parse::<usize>().ok())
            .max()
            .map_or(0, |n| n + 1),
        _ => 0,
    };
    let mut made = Vec::new();
    walk(root, sources, &mut next, &mut made)?;
    if made.is_empty() {
        return Ok(0);
    }
    let count = made.len();
    if root.named("data_sources").is_none() {
        root.set_path("data_sources", ConfigValue::Named(Vec::new()))?;
    }
    let data_sources = root.named_mut("data_sources").context("particle data_sources")?;
    if data_sources.named("float").is_none() {
        data_sources.set_path("float", ConfigValue::Named(Vec::new()))?;
    }
    let Some(ConfigValue::Named(floats)) = data_sources.named_mut("float") else {
        bail!("particle data_sources/float is not a table");
    };
    for (name, source) in made {
        floats.push(NamedValue {
            name,
            value: ConfigValue::Named(vec![
                NamedValue { name: "Input".into(), value: ConfigValue::String("Age".into()) },
                NamedValue { name: "source".into(), value: source },
            ]),
        });
    }
    Ok(count)
}

/// Effects of an earlier build (particles with the materials and textures they
/// draw with) as a bundle of 0.26g resources under `ported/<build>`, each file
/// converted as a map port converts the same file of its dependency closure:
/// a particle with the emitter and action properties 0.26g's loader asks for
/// ([`adapt_particle`]) and a constant source where the donor has a number and
/// 0.26g reads a source ([`scalar_sources`]); a material through a template
/// (`MaterialCatalog::convert`) of the kind the target's particles draw with
/// ([`particle_material_kinds`], [`particle_counterpart`]): the target's
/// material of its path when it is of that kind, else the closest one; the
/// donor's values, the donor's visibility kept, an early one's matte colour
/// gloss and template-only stages as a map port does;
/// a texture BC2 as BC3 with its options, an early one in the native DDS
/// container. Every reference among them is renamed to its new path. The
/// engine's own textures (`editor/`, `engine/`) and a texture the target has
/// byte for byte stay the target's.
pub fn port_effects(
    donor_path: &Path,
    target_path: &Path,
    source: SourceBuild,
    particles: &[String],
    output: &Path,
) -> Result<()> {
    crate::weapon::prepare_empty_output(output)?;
    let overlay = output.join("overlay");
    let mut donor = ResourceDb::open(donor_path)?;
    let mut target = ResourceDb::open(target_path)?;
    let defaults = particle_defaults(&mut target)?;
    let source_properties = particle_source_properties(&mut target)?;
    let particle_kinds = particle_material_kinds(&mut target)?;
    let catalog = crate::material_conversion::MaterialCatalog::load(&mut target)?;

    let mut paths = BTreeSet::new();
    let mut materials = BTreeSet::new();
    for path in particles {
        ensure!(
            path.starts_with("particles/") && path.ends_with(".particle"),
            "{path} is not a particle"
        );
        particle_materials(&cfg(&mut donor, path)?, &mut materials);
        paths.insert(path.clone());
    }
    let mut converted = BTreeMap::new();
    for name in &materials {
        let path = format!("material_instances/{name}.material");
        let bytes = donor.read(&path).with_context(|| format!("the material {name}"))?;
        let donor_root = BinaryConfig::parse(&bytes)?.root;
        // The template is a material the target's particles draw with, of the
        // stages' effects the donor's takes in 0.26g: the target's material of
        // the same path when it is one (the donor's own material as the target
        // build saved it), else the closest of them. A donor material no stock
        // particle's kind answers is refused.
        let wanted = particle_counterpart(&crate::material_conversion::effect_signature(&donor_root));
        let allowed = particle_kinds.get(&wanted).with_context(|| {
            format!("{path}: no particle of the target draws with the stages {wanted:?}")
        })?;
        let same_kind = target.is_file(&path)
            && crate::material_conversion::effect_signature(&cfg(&mut target, &path)?) == wanted;
        let template = if same_kind {
            path.clone()
        } else {
            catalog.closest_among(&path, &bytes, allowed)?
        };
        let result = catalog
            .convert(&path, &bytes, Some(&template), &donor, &target)
            .with_context(|| format!("converting {path}"))?;
        let mut root = BinaryConfig::parse(&result.bytes)?.root;
        // The donor's stages the counterpart has no stage for draw nothing
        // (particle_counterpart): their visibility goes with them.
        let mut donor_kept = donor_root.clone();
        let kept = material_stages(&root);
        if let Some(ConfigValue::Named(stages)) = donor_kept.named_mut("material") {
            let dropped: BTreeSet<String> =
                material_stages(&donor_root).difference(&kept).cloned().collect();
            stages.retain(|f| !dropped.contains(&f.name));
        }
        preserve_material_visibility(&donor_kept, &mut root)
            .with_context(|| format!("original visibility of {path}"))?;
        // What the template binds the target loads as it does for its own material.
        let template_textures = crate::material_finish::material_textures(&cfg(&mut target, &template)?);
        for texture in crate::material_finish::material_textures(&root) {
            let name = crate::material_conversion::canonical_texture_reference(&texture)?;
            let dds = format!("textures/{name}.dds");
            let engine = name.starts_with("editor/") || name.starts_with("engine/");
            let native = engine
                || (target.is_file(&dds)
                    && donor.is_file(&dds)
                    && donor.read(&dds)? == target.read(&dds)?);
            if !native && donor.is_file(&dds) {
                paths.insert(dds.clone());
                let options = texture_options(&dds);
                if donor.is_file(&options) {
                    paths.insert(options);
                }
            } else {
                // The engine's own defaults (editor/default_bump) and a name the
                // template binds too (spark_old's skin/skin_shadow) are files of
                // neither build: they stay as the target has them.
                ensure!(
                    engine || target.is_file(&dds) || template_textures.contains(&texture),
                    "{path} binds {name}, which neither build has"
                );
            }
        }
        converted.insert(path.clone(), (root, bytes, result.template_path));
        paths.insert(path);
    }

    let substitutions = replacements(&paths, source);
    fs::create_dir_all(&overlay)?;
    let mut files = Vec::new();
    for path in &paths {
        let destination = relocate_path(path, source);
        let mut bytes;
        let mut origin = format!("{}:{path}", source.label());
        if let Some((root, donor_bytes, template)) = converted.remove(path) {
            let mut c = BinaryConfig { root };
            if source.early() {
                early::matte_colour_gloss(&mut c.root)
                    .with_context(|| format!("the gloss of {path}"))?;
            }
            rewrite_inner(&mut c.root, &substitutions, true, None);
            bytes = c.to_bytes()?;
            if source.early() {
                drop_template_only_stages(&mut bytes, &donor_bytes)
                    .with_context(|| format!("matching the render stages of {path}"))?;
            }
            origin = format!("{origin} through {template}");
        } else if path.ends_with(".particle") {
            let mut c = BinaryConfig::parse(&donor.read(path)?)?;
            adapt_particle(&mut c.root, &defaults)?;
            let made = scalar_sources(&mut c.root, &source_properties)
                .with_context(|| format!("the data sources of {path}"))?;
            if made > 0 {
                origin = format!("{origin}, {made} number(s) as constant sources");
            }
            rewrite_inner(&mut c.root, &substitutions, true, None);
            bytes = c.to_bytes()?;
        } else if path.ends_with(".dds") {
            bytes = donor.read(path)?;
            if let Some((bc3, _)) = crate::dds_bc3::bc2_to_bc3(&bytes)? {
                bytes = bc3;
            }
            if source.early() {
                if let Some(fixed) = early::native_dds_header(&bytes)? {
                    bytes = fixed;
                }
            }
        } else {
            bytes = donor.read(path)?;
            if let Some(dds) = path.strip_suffix(".options").map(|stem| format!("{stem}.dds")) {
                if let Some(options) = options_for_reencoded_bc2(&bytes, &donor.read(&dds)?)? {
                    bytes = options;
                }
            }
        }
        let file = crate::archive::safe_join(&overlay, &destination)?;
        fs::create_dir_all(file.parent().context("overlay file without folder")?)?;
        fs::write(&file, &bytes)?;
        files.push(crate::weapon::record_file(&destination, &origin, &bytes));
    }
    let record = serde_json::json!({
        "format_version": 1,
        "asset_id": format!("{}-effects", source.prefix()),
        "particles": particles,
        "renamed": substitutions.iter()
            .filter(|(from, _)| paths.contains(*from))
            .collect::<BTreeMap<_, _>>(),
        "files": files,
    });
    fs::write(output.join("port-manifest.json"), serde_json::to_vec_pretty(&record)?)?;
    Ok(())
}

/// Native School geometry with School's overcast lighting and Rudnya's fog class.
pub fn build_native_fog(target_path: &Path, output: &Path) -> Result<()> {
    const HASH: &str = "c74078be702d17113b9ca23f59aa2b0087238481e7f01fb793620d51d875492c";
    const PROJECT: &str = "projects/level_02/day_2/client_project";
    check_hash(target_path, HASH)?;
    ensure!(!output.exists(), "output already exists");
    let mut db = ResourceDb::open(target_path)?;
    let mut school = cfg(&mut db, PROJECT)?;
    let original = school.clone();
    let rain = cfg(&mut db, "projects/level_02/rain_2/client_project")?;
    let rudnya = cfg(&mut db, "projects/level_01/day_2/client_project")?;
    let scene_object = |project: &ConfigValue, kind: &str| -> Result<ConfigValue> {
        let objects = array(
            project
                .named("client_objects")
                .context("missing client objects")?,
        )?;
        let matches: Vec<_> = objects
            .iter()
            .filter(|o| string(o, "game_object_type") == Some(kind))
            .collect();
        ensure!(matches.len() == 1, "expected one {kind}");
        Ok(matches[0].clone())
    };
    let rain_env = scene_object(&rain, "environment")?;
    let mut properties = rain_env
        .named("properties")
        .context("environment properties")?
        .clone();
    for (key, value) in [
        ("rayleigh_fog_near_distance", 0.0),
        ("rayleigh_fog_far_distance", 90.0),
        ("mie_fog_near_distance", 1.0),
        ("mie_fog_far_distance", 70.0),
        ("mie_fog_base_height", 100.0),
        ("sun_intensity", 0.05),
        ("god_rays_intensity", 0.0),
        ("sky_clouds_fog_up_limit", 1.0),
    ] {
        properties.set_path(key, ConfigValue::Float(value))?;
    }
    for key in [
        "use_rain",
        "use_sun",
        "use_sun_shadows",
        "use_dynamic_lens_flare",
    ] {
        properties.set_path(key, ConfigValue::Boolean(false))?;
    }
    properties.set_path(
        "mie_fog_color",
        ConfigValue::Float4([0.55, 0.58, 0.60, 1.0]),
    )?;
    properties.set_path(
        "sky_clouds_fog_color",
        ConfigValue::Float4([0.55, 0.58, 0.60, 1.0]),
    )?;
    let mut fog = scene_object(&rudnya, "volume_fog")?;
    // AABB extends beyond the 220 x 220 School minimap and all playable floors.
    fog.set_path("position", ConfigValue::Float3([21.079, 30.0, 105.098]))?;
    fog.set_path("scale", ConfigValue::Float3([160.0, 90.0, 160.0]))?;
    fog.set_path("color", ConfigValue::Float3([0.55, 0.58, 0.60]))?;
    for (key, value) in [
        ("density", 0.06),
        ("transparency_multiplier", 0.85),
        ("near_density", 0.4),
        // Native fog noise whitens the scene during iron-sight aiming in 0.26g.
        // Zero noise retains volumetric density and height falloff; playtested.
        ("noise_scale", 0.0),
        ("wave_length", 0.25),
        ("speed", 0.15),
        ("density_offset", 0.2),
        ("height_falloff_offset", 0.01),
    ] {
        fog.set_path(key, ConfigValue::Float(value))?;
    }
    let ConfigValue::Indexed(objects) = school
        .named_mut("client_objects")
        .context("client objects")?
    else {
        bail!("expected indexed client objects");
    };
    let env = objects
        .iter_mut()
        .find(|o| string(o, "game_object_type") == Some("environment"))
        .context("School environment")?;
    env.set_path("properties", properties)?;
    objects.push(fog);
    // Restore the two intentional scene edits and compare the entire project.
    let mut unchanged = school.clone();
    let ConfigValue::Indexed(objects) = unchanged.named_mut("client_objects").unwrap() else {
        unreachable!()
    };
    objects.pop();
    let original_environment = scene_object(&original, "environment")?;
    *objects
        .iter_mut()
        .find(|o| string(o, "game_object_type") == Some("environment"))
        .unwrap() = original_environment;
    ensure!(
        unchanged == original,
        "unexpected non-environment project change"
    );
    fn sort_fields(value: &mut ConfigValue) {
        match value {
            ConfigValue::Named(fields) => {
                fields.sort_by_key(|field| crc32fast::hash(field.name.as_bytes()));
                for field in fields {
                    sort_fields(&mut field.value);
                }
            }
            ConfigValue::Indexed(values) => {
                for value in values {
                    sort_fields(value);
                }
            }
            _ => {}
        }
    }
    sort_fields(&mut school);
    let bytes = BinaryConfig {
        root: school.clone(),
    }
    .to_bytes()?;
    ensure!(
        BinaryConfig::parse(&bytes)?.root == school,
        "project roundtrip changed values"
    );
    let mut files = Vec::new();
    emit(
        output,
        PROJECT,
        &bytes,
        "native-026-overcast-volume-fog",
        &mut files,
    )?;
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "format_version": 1, "asset_id": "native-026-school-volume-fog",
            "target_db_sha256": HASH, "files": files,
        }))?,
    )?;
    Ok(())
}

/// `shader_patches`: the `resources.db.patch_<n>` files players have over
/// the target (ascending n). The converted weather shaders are built over
/// the target's shader bytes with these laid over it, the bytes the game
/// loads, never stock bytes a patch replaced; none, the target's own.
pub fn build(
    manifest_path: &Path,
    donor_path: &Path,
    target_path: &Path,
    shader_patches: &[PathBuf],
    output: &Path,
    server_donor_path: Option<&Path>,
) -> Result<Record> {
    let m: Manifest = serde_json::from_reader(fs::File::open(manifest_path)?)?;
    eprintln!("Checking donor and target fingerprints...");
    check_hash(donor_path, &m.donor_sha256)?;
    check_hash(target_path, &m.target_sha256)?;
    let mut server_donor = match (&m.server_project_fallback, server_donor_path) {
        (None, None) => None,
        (Some(fallback), Some(path)) => {
            check_hash(path, &fallback.donor_sha256)?;
            Some(ResourceDb::open(path)?)
        }
        _ => bail!("server fallback manifest and --server-donor-db must be supplied together"),
    };
    ensure!(!m.maps.is_empty(), "no maps requested");
    let mut ids = BTreeSet::new();
    let mut projects = BTreeSet::new();
    let mut hud_keys = BTreeSet::new();
    for map in &m.maps {
        ensure!(!map.legacy_scattering_021 || map.legacy_sky_021,"original scattering requires legacy_sky_021");
        ensure!(!map.legacy_particle_fog_021 || map.legacy_fog_021, "original particle fog requires legacy_fog_021");
        ensure!(!map.legacy_water_fog_021 || map.legacy_fog_021, "original water fog requires legacy_fog_021");
        ensure!(!map.legacy_rain_albedo_021 || (map.legacy_fog_021 && map.weather == "rain"), "original rain albedo requires rain weather and legacy_fog_021");
        ensure!(!map.legacy_sun_lighting_021 || map.legacy_fog_021, "original sun lighting requires legacy_fog_021");
        ensure!(!map.legacy_tonemap_021 || map.legacy_fog_021, "original tone curve requires legacy_fog_021");
        ensure!(!map.legacy_god_rays_falloff_021 || map.legacy_fog_021, "original god-rays falloff requires legacy_fog_021");
        ensure!(!map.legacy_ambient_occlusion_021 || map.legacy_fog_021, "original ambient occlusion requires legacy_fog_021");
        ensure!(
            !map.legacy_sky_021 || map.legacy_fog_021,
            "original sky requires legacy_fog_021"
        );
        ensure!(
            !map.legacy_clouds_021 || map.legacy_fog_021,
            "original clouds require legacy_fog_021"
        );
        ensure!(
            matches!(
                map.level.as_str(),
                "level_01" | "level_02" | "level_03" | "level_04" | "level_05" | "level_06"
            ),
            "unsupported source level"
        );
        ensure!(
            matches!(map.weather.as_str(), "day" | "evening" | "rain"),
            "unsupported weather"
        );
        ensure!(
            matches!(map.mode_number(), 2 | 4),
            "unsupported game mode {}",
            map.mode_number()
        );
        ensure!(
            (map.mode_number() == 4) == map.deathmatch.is_some(),
            "map {}: team deathmatch (mode 4) and deathmatch respawns go together",
            map.id
        );
        if let Some(project) = &map.donor_project {
            ensure!(
                m.source_build.early()
                    && !project.is_empty()
                    && project
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "donor project {project} must be one early project directory name"
            );
        }
        if let Some(key) = &map.hud_key {
            ensure!(
                map.donor_project.is_some()
                    && !key.is_empty()
                    && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && !NATIVE_HUD_KEYS.contains(&key.as_str()),
                "map {}: hud_key {key} must be a new lowercase key of a donor_project map",
                map.id
            );
            ensure!(hud_keys.insert(key.clone()), "duplicate hud_key {key}");
        }
        if let Some(name) = &map.map_name {
            ensure!(
                map.hud_key.is_some() && !name.trim().is_empty(),
                "map {}: map_name needs a hud_key",
                map.id
            );
        }
        if let Some(image) = &map.loading_image {
            ensure!(
                map.hud_key.is_some() && !image.trim().is_empty(),
                "map {}: loading_image needs a hud_key",
                map.id
            );
        }
        ensure!(
            ids.insert(map.id) && projects.insert(map.donor_project(m.source_build)),
            "duplicate map ID or project"
        );
    }
    let mut donor = ResourceDb::open(donor_path)?;
    let mut target = ResourceDb::open(target_path)?;
    let battery_offset =
        battery_collision_offset(&cfg(&mut target, "gameplay/victory_items/default.options")?)?;
    // The dependency scan's roots: the maps' projects and every file of the
    // extra models.
    let mut roots = projects.clone();
    for model in &m.extra_models {
        let prefix = format!("models/{model}.model/");
        let files: Vec<String> = donor
            .paths_with_prefix(&prefix)
            .filter(|p| donor.is_file(p))
            .map(str::to_owned)
            .collect();
        ensure!(!files.is_empty(), "extra model {model}: the donor has no {prefix}");
        roots.extend(files);
    }
    let mut dictionary = cfg(&mut target, DICTIONARY)?;
    let ConfigValue::Indexed(registered) = dictionary
        .named("maps_dict")
        .context("0.26 has no maps_dict")?
    else {
        bail!("unexpected map dictionary schema")
    };
    let mut native_map_ids = BTreeSet::new();
    for entry in registered {
        if let Some(ConfigValue::Integer(id)) = entry.named("id") {
            ensure!(
                !ids.contains(&u16::try_from(*id)?),
                "map ID {id} already used"
            );
        }
        // The server's map numbers the target's modes use (1 to 8, 88).
        if let Some(name) = string(entry, "cfg_mode_name") {
            let path = format!("gameplay/game_modes/{name}");
            if target.is_file(&path)
                && let Some(ConfigValue::Integer(map_id)) = cfg(&mut target, &path)?
                    .named("mode")
                    .and_then(|mode| mode.named("match_making_params"))
                    .and_then(|making| making.named("map_id"))
            {
                native_map_ids.insert(*map_id);
            }
        }
    }
    // A map number is one map: the variants of one source level share theirs,
    // and it is no native map's.
    let mut map_ids: BTreeMap<u8, &str> = BTreeMap::new();
    let mut name_keys: BTreeMap<&str, &str> = BTreeMap::new();
    for map in &m.maps {
        if let Some(map_id) = map.map_id {
            ensure!(
                !native_map_ids.contains(&i32::from(map_id)),
                "map number {map_id} of {} is a native map's",
                map.donor_project(m.source_build)
            );
            let level = *map_ids.entry(map_id).or_insert(&map.level);
            ensure!(
                level == map.level,
                "map number {map_id} is given to {level} and {}",
                map.level
            );
        }
        ensure!(
            m.maps
                .iter()
                .filter(|other| other.level == map.level)
                .all(|other| other.map_id == map.map_id),
            "the variants of {} have different map numbers",
            map.level
        );
        if let Some(name) = &map.name {
            let level = *name_keys.entry(&name.key).or_insert(&map.level);
            ensure!(
                level == map.level,
                "name key {} is given to {level} and {}",
                name.key,
                map.level
            );
        }
    }
    let mut localizations = BTreeMap::new();
    if m.maps.iter().any(|map| map.name.is_some()) {
        for language in crate::localization_026::LANGUAGES {
            let root = cfg(
                &mut target,
                &crate::content_pack::localization_path(language),
            )?;
            for map in &m.maps {
                if let Some(name) = &map.name {
                    ensure!(
                        crate::localization_026::string_of(&root, &name.key)?.is_none(),
                        "the {language} localization already has {}",
                        name.key
                    );
                }
            }
            localizations.insert(language.to_owned(), root);
        }
    }
    let mut templates = Vec::new();
    let mut target_projects = BTreeMap::new();
    for map in &m.maps {
        let project = cfg(&mut target, &map.target_project())?;
        templates.extend(object_templates(&project)?);
        target_projects.insert(map.target_project(), project);
    }
    if m.source_build.early() || m.source_build == SourceBuild::V020e {
        // Factory no longer authors some old scene types (fog volumes and
        // wire sets). Rudnya supplies schemas, never its placed objects.
        let fallback = cfg(&mut target, "projects/level_01/day_2/client_project")?;
        templates.extend(
            array(
                fallback
                    .named("client_objects")
                    .context("fallback objects")?,
            )?
            .iter()
            .cloned(),
        );
    }
    for path in &m.object_template_projects {
        templates.extend(object_templates(&cfg(&mut target, path)?)?);
    }
    let mut overrides = BTreeMap::new();
    let mut collision_repairs = BTreeMap::new();
    let mut compatibility_notes = Vec::new();
    let mut fog_profiles = Vec::new();
    let mut sky_markers = Vec::new();
    let mut cloud_markers = Vec::new();
    let mut scattering_profiles = Vec::new();
    let mut particle_fog_profiles = Vec::new();
    let mut water_fog_profiles = Vec::new();
    let mut rain_albedo_markers = Vec::new();
    let mut ao_markers = Vec::new();
    let mut god_rays_markers = Vec::new();
    let mut sun_lighting_markers = Vec::new();
    let mut tonemap_markers = Vec::new();
    for map in &m.maps {
        let raw = cfg(&mut donor, &map.donor_project(m.source_build))?;
        let mut raw = if m.source_build.early() {
            let server_path = map
                .donor_project(m.source_build)
                .replace("client_project", "server_project");
            let server = if donor.is_file(&server_path) {
                cfg(&mut donor, &server_path)?
            } else {
                let fallback = m
                    .server_project_fallback
                    .as_ref()
                    .context("missing source server project; no fallback declared")?;
                let expected = fallback
                    .projects
                    .get(&server_path)
                    .context("missing server project is not allowlisted")?;
                let bytes = server_donor.as_mut().unwrap().read(&server_path)?;
                ensure!(
                    format!("{:x}", Sha256::digest(&bytes)) == *expected,
                    "fallback server payload hash mismatch"
                );
                let server = BinaryConfig::parse(&bytes)?.root;
                early::validate_server_fallback(&raw, &server)?;
                compatibility_notes.push(format!("{server_path}: absent from {}; gameplay uses pinned {} server project {expected}; respawns, collectors and zones exactly match the primary client", m.source_build.label(), fallback.source_build.label()));
                server
            };
            early::project(
                raw,
                &mut donor,
                server,
                &target_projects[&map.target_project()],
                map,
                m.source_build,
                &mut compatibility_notes,
            )?
        } else {
            raw
        };
        if m.source_build == SourceBuild::V020e {
            let count = preserve_020_cloud_lighting(&mut raw)?;
            compatibility_notes.push(format!(
                "{}: restored source-default cloud lighting off in {count} environments with no authored switch",
                map.donor_project(m.source_build)
            ));
            let count = preserve_020_mie_falloff(&mut raw)?;
            compatibility_notes.push(format!(
                "{}: mapped source Mie angular falloff to its native field in {count} environments",
                map.donor_project(m.source_build)
            ));
        }
        if map.legacy_clouds_021 {
            prepare_legacy_clouds(&mut raw, map)?;
        }
        let mut project = adapt_project(
            raw,
            &target_projects[&map.target_project()],
            map,
            &templates,
            battery_offset,
        )
        .with_context(|| format!("adapting {}", map.donor_project(m.source_build)))?;
        if map.legacy_fog_021 {
            let profile = mark_legacy_fog(&mut project, map)?;
            if map.legacy_rain_albedo_021 {
                rain_albedo_markers.push(profile.marker);
            }
            if map.legacy_sun_lighting_021 {
                sun_lighting_markers.push(profile.marker);
            }
            if map.legacy_god_rays_falloff_021 {
                god_rays_markers.push(profile.marker);
            }
            if map.legacy_ambient_occlusion_021 {
                ao_markers.push(profile.marker);
            }
            if map.legacy_water_fog_021 {
                water_fog_profiles.push(profile.clone());
            }
            if map.legacy_particle_fog_021 {
                particle_fog_profiles.push(profile.clone());
            }
            if map.legacy_scattering_021 {
                scattering_profiles.push(original_scattering_profile(&project,map,profile.marker)?);
            }
            if map.legacy_sky_021 {
                sky_markers.push(profile.marker);
            }
            if map.legacy_clouds_021 {
                cloud_markers.push(profile.marker);
            }
            fog_profiles.push(profile);
        }
        if map.native_lighting {
            let native = &target_projects[&map.target_project()];
            let offset = layout_offset(&project, native)
                .with_context(|| format!("native lighting layout for {}", map.donor_project(m.source_build)))?;
            let (removed, added) = adopt_native_lighting(&mut project, native, offset)
                .with_context(|| format!("native lighting for {}", map.donor_project(m.source_build)))?;
            eprintln!(
                "{}: {removed} donor lighting objects (probes, ambient lights, lights) replaced by the {added} of native {} moved by {offset:?}; the donor probes were baked and tuned for 0.21 (diffuse multipliers up to 7.5; 0.26 has no sun light object)",
                map.donor_project(m.source_build),
                map.target_project()
            );
        }
        adapt_collisions(
            &mut project,
            &donor,
            &m.missing_collision_resources,
            &map.donor_project(m.source_build),
            &mut collision_repairs,
        )?;
        rewrite(&mut project, &m.reference_replacements);
        overrides.insert(
            map.donor_project(m.source_build),
            BinaryConfig { root: project }.to_bytes()?,
        );
    }
    // Validate both retail shader fingerprints and assemble the compatibility
    // branch before writing any output. With no opt-in, emit no shader change.
    let mut shaders = ResourceDb::open_layers(&crate::content_pack::patch::base_layers(
        target_path,
        shader_patches,
    )?)?;
    let fog_shader = if fog_profiles.is_empty() {
        None
    } else {
        Some(crate::weather_fog_021::build(
            &donor.read(crate::weather_fog_021::PATH)?,
            &shaders.read(crate::weather_fog_021::PATH)?,
            &fog_profiles,
        )?)
    };
    let sky_shader = if sky_markers.is_empty() {
        None
    } else {
        Some(crate::weather_fog_021::build_sky(
            &donor.read(crate::weather_fog_021::SKY_PATH)?,
            &shaders.read(crate::weather_fog_021::SKY_PATH)?,
            &sky_markers,
        )?)
    };
    let mut cloud_shaders = Vec::new();
    let ao_shader = if ao_markers.is_empty() { None } else {
        Some(crate::weather_fog_021::build_ambient_occlusion(
            &donor.read(crate::weather_fog_021::AO_SOURCE)?,
            &shaders.read(crate::weather_fog_021::AO_PATH)?, &ao_markers)?)
    };
    let mut god_rays_shaders = Vec::new();
    if !god_rays_markers.is_empty() {
        for quality in 0..4 {
            let path = crate::weather_fog_021::god_rays_path(quality);
            let shader = crate::weather_fog_021::build_god_rays_falloff(
                &donor.read(&path)?, &shaders.read(&path)?, quality, &god_rays_markers)?;
            god_rays_shaders.push((path, shader));
        }
    }
    for map in &m.maps {
        if map.legacy_tonemap_021 {
            tonemap_markers.push(map_marker(map.id));
        }
    }
    let mut tonemap_shaders = Vec::new();
    if !tonemap_markers.is_empty() {
        let source = donor.read(crate::weather_fog_021::TONEMAP_SOURCE)?;
        let paths: Vec<_> = shaders.paths_with_prefix(crate::weather_fog_021::TONEMAP_PREFIX)
            .filter(|p| shaders.is_file(p)).map(str::to_owned).collect();
        ensure!(paths.len() == 12, "unexpected native tone-map variant count");
        for path in paths {
            if let Some(shader) = crate::weather_fog_021::build_tonemap(&source, &shaders.read(&path)?, &tonemap_markers)? {
                tonemap_shaders.push((path, shader));
            }
        }
        ensure!(tonemap_shaders.len() == 4, "unexpected compatible tone-map variant count");
    }
    let mut composition_shaders = Vec::new();
    if !rain_albedo_markers.is_empty() || !sun_lighting_markers.is_empty() {
        let sun_source = donor.read(crate::weather_fog_021::SUN_COMPOSITION_SOURCE)?;
        let source = donor.read(crate::weather_fog_021::COMPOSITION_SOURCE)?;
        let template = shaders.read(crate::weather_fog_021::COMPOSITION_TEMPLATE)?;
        let paths: Vec<_> = shaders.paths_with_prefix(crate::weather_fog_021::COMPOSITION_PREFIX)
            .filter(|p| shaders.is_file(p)).map(str::to_owned).collect();
        ensure!(paths.len() == 64, "unexpected native composition variant count");
        for path in paths {
            if let Some(shader) = crate::weather_fog_021::build_composition(
                &source, &sun_source, &shaders.read(&path)?, &template, &rain_albedo_markers, &sun_lighting_markers)? {
                composition_shaders.push((path, shader));
            }
        }
        ensure!(composition_shaders.len() == 4, "unexpected compatible weather composition variant count");
    }
    let mut particle_fog_shaders = Vec::new();
    if !particle_fog_profiles.is_empty() {
        let source = donor.read(crate::weather_fog_021::PARTICLE_SOURCE)?;
        let template = shaders.read(crate::weather_fog_021::PARTICLE_TEMPLATE)?;
        let paths: Vec<_> = shaders.paths_with_prefix(crate::weather_fog_021::PARTICLE_PREFIX)
            .filter(|p| shaders.is_file(p)).map(str::to_owned).collect();
        ensure!(paths.len() == 480, "unexpected native particle variant count");
        for path in paths {
            if let Some(shader) = crate::weather_fog_021::build_particle(
                &source, &shaders.read(&path)?, &template, &particle_fog_profiles)? {
                particle_fog_shaders.push((path,shader));
            }
        }
        ensure!(particle_fog_shaders.len() == 24, "unexpected compatible particle fog variant count");
    }
    let mut water_fog_shaders = Vec::new();
    if !water_fog_profiles.is_empty() {
        let source = donor.read(crate::weather_fog_021::WATER_SOURCE)?;
        let template = shaders.read(crate::weather_fog_021::WATER_TEMPLATE)?;
        let paths: Vec<_> = shaders.paths_with_prefix(crate::weather_fog_021::WATER_PREFIX)
            .filter(|p| shaders.is_file(p)).map(str::to_owned).collect();
        ensure!(paths.len() == 120, "unexpected native water variant count");
        for path in paths {
            if let Some(shader) = crate::weather_fog_021::build_water(
                &source, &shaders.read(&path)?, &template, &water_fog_profiles)? {
                water_fog_shaders.push((path,shader));
            }
        }
        ensure!(water_fog_shaders.len() == 8, "unexpected compatible water fog variant count");
    }
    let scattering_shader = if scattering_profiles.is_empty() {None} else {
        Some(crate::weather_fog_021::build_scattering(
            &donor.read(crate::weather_fog_021::SCATTERING_PATH)?,
            &shaders.read(crate::weather_fog_021::SCATTERING_PATH)?,
            &shaders.read(crate::weather_fog_021::SKY_PATH)?,
            &scattering_profiles)?)
    };
    if !cloud_markers.is_empty() {
        let paths: Vec<_> = target
            .paths_with_prefix(crate::weather_fog_021::CLOUD_PREFIX)
            .filter(|p| shaders.is_file(p))
            .map(str::to_owned)
            .collect();
        ensure!(paths.len() == 8, "unexpected native cloud variant count");
        for path in paths {
            let variant = path
                .strip_prefix(crate::weather_fog_021::CLOUD_PREFIX)
                .unwrap();
            ensure!(
                variant.len() == 67 && matches!(variant.as_bytes()[31], b'0' | b'1'),
                "unexpected cloud variant key"
            );
            let lit = variant.as_bytes()[31] == b'1';
            let shader = crate::weather_fog_021::build_cloud(
                &donor.read(&crate::weather_fog_021::cloud_source_path(lit))?,
                &shaders.read(&path)?,
                &cloud_markers,
                lit,
            )?;
            cloud_shaders.push((path, shader));
        }
    }
    let forced: BTreeSet<String> = donor
        .paths()
        .filter(|p| {
            donor.is_file(p)
                && (p.starts_with("textures/")
                    || p.starts_with("material_instances/")
                    || (m.source_build == SourceBuild::V020e
                        && (p.starts_with("particles/") || p.starts_with("sounds/")))
                    || (m.source_build.early() && early_sound_with_raw_options(&donor, p))
                    || p.ends_with(".veg"))
        })
        .map(str::to_owned)
        .chain(
            donor
                .paths()
                .filter_map(|p| p.split_once(".model/").map(|(p, _)| format!("{p}.model"))),
        )
        .collect();
    let mut forced = forced;
    // A particle 0.26g also ships stays 0.26g's (its retunes are kept, as a material's finish is)
    // unless 0.26g redesigned the effect: its copy lacks one of the donor's emitters, or one of the
    // materials the donor's names is drawn by another render stage in 0.26g (a forward glow that
    // 0.26g made a lit particle; the material rule below then keeps the donor's material, which
    // only the donor's particle names). Then the donor's effect is imported. On 0.21d's Chemical
    // Plant anomaly: `radial_smoke` (0.26g dropped its green emitter), `spori`, `spori_mini`.
    let particles: Vec<String> = donor
        .paths()
        .filter(|p| p.starts_with("particles/") && p.ends_with(".particle"))
        .map(str::to_owned)
        .collect();
    for path in particles {
        if !donor.is_file(&path) || !target.is_file(&path) {
            continue;
        }
        let ours = particle_emitters(&BinaryConfig::parse(&target.read(&path)?)?.root);
        let theirs = particle_emitters(&BinaryConfig::parse(&donor.read(&path)?)?.root);
        if !theirs.is_subset(&ours) {
            eprintln!("{path}: 0.26g's lacks an emitter of the donor's; the donor's is imported");
            forced.insert(path);
            continue;
        }
        for (_, material) in &theirs {
            let file = format!("material_instances/{material}.material");
            if !donor.is_file(&file) || !target.is_file(&file) {
                continue;
            }
            let stages = |bytes: &[u8]| -> Result<BTreeSet<String>> {
                Ok(material_stages(&BinaryConfig::parse(bytes)?.root))
            };
            if stages(&donor.read(&file)?)? != stages(&target.read(&file)?)? {
                eprintln!("{path}: {material} is drawn by another stage in 0.26g; the donor's is imported");
                forced.insert(path.clone());
                break;
            }
        }
    }
    eprintln!("Resolving map dependencies...");
    let first = crate::dependency::scan_with_forced_donor_and_overrides(
        &mut donor,
        &mut target,
        roots.clone(),
        forced.clone(),
        &overrides,
    )?;
    ensure!(
        first.unresolved_references.is_empty(),
        "unresolved dependencies: {:?}",
        first.unresolved_references
    );
    // Convert the materials first: a material that takes the native finish
    // binds native maps, which must resolve to the target's textures.
    let mut catalog = crate::material_conversion::MaterialCatalog::load(&mut target)?;
    catalog.set_runtime_proven_switches(m.runtime_proven_switches.iter().map(|(material, entry)| {
        (material.as_str(), entry.shader_catalog_sha256.as_str(), &entry.switches)
    }))?;
    let null_texture = format!("ported/{}/srp/null", m.source_build.prefix());
    catalog.set_null_texture(Some(null_texture.clone()));
    let mut null_texture_used = false;
    let mut scan_overrides = overrides.clone();
    let mut converted_roots = BTreeMap::new();
    let mut native_bound = BTreeSet::new();
    let mut donor_bound = BTreeSet::new();
    let mut native_finish_materials = BTreeSet::new();
    for path in first.donor_files.iter().filter(|p| is_material(p)) {
        let bytes = donor.read(path)?;
        let converted = convert_material(&m, &catalog, &donor, &mut target, path, &bytes)?;
        // The native finish maps and the template's own textures that the
        // donor material does not bind (a template's unused
        // `normal_waves_texture`) are the target's, as the template has them,
        // unless a donor slot binds the same name: one name is one texture,
        // and the donor's art stays (0.26g's `flora/bark_rot_aref_vc` reads
        // the bark colour map `flora/bark_rot` as gloss).
        let donor_textures: BTreeSet<String> =
            crate::material_finish::material_textures(&BinaryConfig::parse(&bytes)?.root)
                .iter()
                .filter_map(|name| crate::material_conversion::canonical_texture_reference(name).ok())
                .collect();
        for (slot, name) in crate::material_finish::material_texture_slots(&converted.root) {
            let Ok(name) = crate::material_conversion::canonical_texture_reference(&name) else {
                continue;
            };
            let native_slot = converted.native_finish
                && crate::material_finish::is_finish_slot(&slot)
                && converted.native_maps.contains(&name);
            if !native_slot && donor_textures.contains(&name) {
                donor_bound.insert(name);
            } else {
                native_bound.insert(name);
            }
        }
        if converted.native_finish {
            native_finish_materials.insert(path.clone());
        }
        scan_overrides.insert(
            path.clone(),
            BinaryConfig {
                root: converted.root.clone(),
            }
            .to_bytes()?,
        );
        converted_roots.insert(path.clone(), converted);
    }
    // Retail can name a map it lacks (0.26g's `vehicle/truck/uaz/uaz` names
    // 0.21d's `editor/default_spec`): that one stays the donor's.
    let native_bound: BTreeSet<String> = native_bound
        .into_iter()
        .filter(|name| {
            !donor_bound.contains(name) && target.is_file(&format!("textures/{name}.dds"))
        })
        .collect();
    for path in m.material_finishes.keys().chain(m.finish_exceptions.keys()) {
        ensure!(
            converted_roots.contains_key(path),
            "the manifest's finish for {path} names a material the maps do not use"
        );
    }
    let (native_textures, native_materials) = native_equivalents(
        &mut donor,
        &mut target,
        &first.donor_files,
        &converted_roots,
        &native_bound,
    )?;
    eprintln!(
        "{} materials take the native finish; {} donor textures and {} converted materials are the target's own",
        native_finish_materials.len(),
        native_textures.len(),
        native_materials.len()
    );
    for name in &native_bound {
        for extension in [".dds", ".options"] {
            forced.remove(&format!("textures/{name}{extension}"));
        }
    }
    for path in native_textures.keys() {
        forced.remove(path);
        forced.remove(&texture_options(path));
    }
    for path in &native_materials {
        forced.remove(path);
    }
    let plan = crate::dependency::scan_with_forced_donor_and_overrides(
        &mut donor,
        &mut target,
        roots.clone(),
        forced,
        &scan_overrides,
    )?;
    ensure!(
        plan.unresolved_references.is_empty(),
        "unresolved dependencies: {:?}",
        plan.unresolved_references
    );
    // Only map assets may be imported. Runtime gameplay, shaders and character
    // animation remain native; an unsupported donor-only dependency must stop.
    for path in &plan.donor_files {
        ensure!(
            [
                "models/",
                "textures/",
                "material_instances/",
                "projects/",
                "sounds/",
                "particles/"
            ]
            .iter()
            .any(|p| path.starts_with(p)),
            "unsupported donor dependency {path}"
        );
    }
    let imported_models: BTreeSet<_> = plan
        .donor_files
        .iter()
        .filter_map(|p| {
            p.split_once(".model/")
                .map(|(model, _)| format!("{model}.model/"))
        })
        .collect();
    for prefix in imported_models {
        for path in donor
            .paths_with_prefix(&prefix)
            .filter(|p| donor.is_file(p))
        {
            ensure!(
                plan.donor_files.contains(path),
                "incomplete donor model: missing {path}"
            );
        }
    }
    let mut substitutions = replacements(&plan.donor_files, m.source_build);
    for map in &m.maps {
        substitutions.insert(
            map.donor_project(m.source_build),
            map.output_project(m.source_build),
        );
    }
    // Grass loading prepends the project resource directory to filenames.
    // The namespace preserves each project's directory layout, so relative
    // vegetation paths must remain relative after relocation.
    eprintln!(
        "Importing {} donor files; sharing {} target files...",
        plan.donor_files.len(),
        plan.target_files.len()
    );
    // Missing render/collision assets must fail even when generic string
    // scanning mistakes a scene label for a non-resource identifier.
    for map in &m.maps {
        let project = BinaryConfig::parse(&overrides[&map.donor_project(m.source_build)])?;
        for group in ["render_visuals", "collision_objects"] {
            for object in array(
                project
                    .root
                    .named(group)
                    .context("missing model instances")?,
            )? {
                let reference =
                    string(object, "lib_name").context("model instance lacks lib_name")?;
                let normalized = reference.replace('\\', "/");
                let normalized = normalized.trim_start_matches("resources/");
                let model = if let Some((model, _)) = normalized.split_once(".model/") {
                    format!("{model}.model")
                } else {
                    format!("models/{normalized}.model")
                };
                let imported = if group == "render_visuals" {
                    plan.donor_files.contains(&format!("{model}/settings"))
                } else {
                    plan.donor_files
                        .range(format!("{model}/")..)
                        .next()
                        .is_some_and(|p| p.starts_with(&format!("{model}/")))
                };
                ensure!(imported, "source model not imported: {reference}");
            }
        }
    }
    let game_materials = crate::target_native_map::load_game_materials(&mut target)?;
    let material_names = BTreeMap::from([
        ("foliage".into(), "foliage_coniferous".into()),
        ("wood_tin".into(), "wood_thin".into()),
    ]);
    let particle_defaults = particle_defaults(&mut target)?;
    let mut adapted_particles = BTreeSet::new();
    crate::weapon::prepare_empty_output(output)?;
    let mut files = Vec::new();
    let mut converted_geometry = BTreeSet::new();
    let mut overlay_lods: BTreeMap<String, BTreeMap<String, f32>> = BTreeMap::new();
    let mut vegetation_instances = BTreeMap::new();
    if converted_roots.get("material_instances/terrain_tiled/dirt_vc.material")
        .and_then(|m| m.root.named("material"))
        .and_then(|m| m.named("g_stage"))
        .and_then(|m| m.named("effect"))
        .and_then(|m| m.named("use_alpha_test"))
        .and_then(|m| m.named("value")) == Some(&ConfigValue::Boolean(true))
    {
        for (path, shader) in crate::weather_fog_021::visibility::build(&mut shaders)? {
            emit(output, &path, &shader,
                "original-dirt-alpha-contract+native-parallax-and-bindings", &mut files)?;
        }
    }
    if let Some(shader) = fog_shader {
        emit(output, crate::weather_fog_021::PATH, &shader,
             "0.21d-fog-equations+unchanged-0.26g-fallback", &mut files)?;
    }
    if let Some(shader) = sky_shader {
        emit(
            output,
            crate::weather_fog_021::SKY_PATH,
            &shader,
            "0.21d-sky-equations+unchanged-0.26g-fallback",
            &mut files,
        )?;
    }
    for (path, shader) in cloud_shaders {
        emit(
            output,
            &path,
            &shader,
            "0.21d-cloud-equations+unchanged-0.26g-fallback",
            &mut files,
        )?;
    }
    if let Some(shader) = scattering_shader {
        emit(output,crate::weather_fog_021::SCATTERING_PATH,&shader,
             "0.21d-scattering-equations+unchanged-0.26g-fallback",&mut files)?;
    }
    for (path, shader) in particle_fog_shaders {
        emit(output, &path, &shader, "0.21d-particle-fog+native-geometry-lighting-and-fallback", &mut files)?;
    }
    for (path, shader) in water_fog_shaders {
        emit(output, &path, &shader, "0.21d-water-fog+native-waves-reflections-lighting-and-fallback", &mut files)?;
    }
    for (path, shader) in composition_shaders {
        emit(output, &path, &shader, "0.21d-selected-weather-composition+native-unmarked-fallback", &mut files)?;
    }
    for (path, shader) in tonemap_shaders {
        emit(output, &path, &shader, "0.21d-tone-curve+native-grading-and-unmarked-fallback", &mut files)?;
    }
    for (path, shader) in god_rays_shaders {
        emit(output, &path, &shader, "0.21d-god-rays-falloff+native-sampling-and-unmarked-fallback", &mut files)?;
    }
    if let Some(shader) = ao_shader {
        emit(output, crate::weather_fog_021::AO_PATH, &shader,
             "0.21d-quality1-ambient-occlusion+native-unmarked-fallback", &mut files)?;
    }
    let mut converted_materials = BTreeMap::new();
    let mut repaired_model_settings = BTreeSet::new();
    let mut dds_headers_fixed = 0usize;
    for path in &m.wrapped_uv_surfaces {
        ensure!(
            m.source_build.early()
                && path.ends_with("/converted_model")
                && plan.donor_files.contains(path),
            "wrapped UV surface must name a selected early geometry resource: {path}"
        );
    }
    for dir in m.collision_primitive_overrides.keys() {
        ensure!(
            plan.donor_files.contains(&format!("{dir}/exported_primitives")),
            "primitive override names a collision the maps do not import: {dir}"
        );
    }
    for map in &m.maps {
        if map.walker_ramps.is_empty() && map.walker_boxes.is_empty() && map.props.is_empty() {
            continue;
        }
        let donor_project = map.donor_project(m.source_build);
        let mut project = BinaryConfig::parse(&overrides[&donor_project])?;
        let added = emit_walker_ramps(map, m.source_build, &mut target, &mut project.root, output, &mut files)?;
        compatibility_notes.push(format!(
            "{donor_project}: {} walker-only primitives, {} plank props and {} native props stand in for ladders (0.26g has no ladder gameplay): {}",
            added.0,
            added.1,
            map.props.len(),
            map.walker_ramps
                .iter()
                .map(|r| format!("ramp {}{} ({})", r.name, if r.planks { " with planks" } else { "" }, r.reason))
                .chain(map.walker_boxes.iter().map(|b| format!(
                    "box {}{} ({})",
                    b.name,
                    if b.planks { " with planks" } else { "" },
                    b.reason
                )))
                .chain(map.props.iter().map(|p| format!("prop {} {} ({})", p.name, p.model, p.reason)))
                .chain(map.cuts.iter().map(|c| format!("cut {} ({})", c.name, c.reason)))
                .collect::<Vec<_>>()
                .join("; ")
        ));
        overrides.insert(donor_project, project.to_bytes()?);
    }
    for map in &m.maps {
        let Some(fires) = &map.campfires else {
            continue;
        };
        ensure!(m.source_build.early(), "campfires replace converted X-Ray campfires");
        let donor_project = map.donor_project(m.source_build);
        let mut project = BinaryConfig::parse(&overrides[&donor_project])?;
        let note = campfire::emit(map, fires, &mut target, &mut project.root)
            .with_context(|| format!("adding the campfires of {donor_project}"))?;
        compatibility_notes.push(note);
        overrides.insert(donor_project, project.to_bytes()?);
    }
    for map in &m.maps {
        if map.resupply.is_empty() {
            continue;
        }
        let donor_project = map.donor_project(m.source_build);
        let mut project = BinaryConfig::parse(&overrides[&donor_project])?;
        early::resupply_apply(
            &mut project.root,
            &target_projects[&map.target_project()],
            &map.resupply,
            &donor_project,
            &mut compatibility_notes,
        )
        .with_context(|| format!("adding the ammo stashes of {donor_project}"))?;
        overrides.insert(donor_project, project.to_bytes()?);
    }
    let hidden_campfire_materials: Vec<String> = m
        .maps
        .iter()
        .filter_map(|map| map.campfires.as_ref())
        .map(Campfires::settings_material)
        .collect::<Result<_>>()?;
    let mut hidden_campfire_surfaces = 0usize;
    for map in &m.maps {
        let Some(settings) = &map.skylight_probe else {
            continue;
        };
        ensure!(m.source_build.early(), "a skylight probe ports a 0.10b skylight");
        let donor_project = map.donor_project(m.source_build);
        let mut project = BinaryConfig::parse(&overrides[&donor_project])?;
        let note = skylight::emit(
            map,
            settings,
            m.source_build,
            &mut donor,
            &mut target,
            &target_projects[&map.target_project()],
            &mut project.root,
            output,
            &mut files,
        )
        .with_context(|| format!("adding the skylight probe of {donor_project}"))?;
        compatibility_notes.push(note);
        overrides.insert(donor_project, project.to_bytes()?);
    }
    // 0.26 renders NaN where a drawn probe has no cube (native Cologne
    // prerain names two it does not ship: black screen when firing,
    // spreading squares), and a scene with no probe at all leaves forward
    // passes without one. A converted scene must end with a probe.
    for map in m.maps.iter().filter(|map| map.donor_project.is_some()) {
        let project = BinaryConfig::parse(&overrides[&map.donor_project(m.source_build)])?;
        ensure!(
            array(project.root.named("client_objects").context("project objects")?)?
                .iter()
                .any(|o| string(o, "game_object_type") == Some("environment_probe")),
            "{}: the converted scene has no environment probe (0.26 renders NaN without one); set skylight_probe",
            map.donor_project(m.source_build)
        );
    }
    let successor_dirs = emit_collision_successors(
        &m.collision_successors,
        &plan.donor_files,
        &mut donor,
        &mut target,
        m.source_build,
        output,
        &mut files,
        &mut collision_repairs,
    )?;
    let map_cuts: Vec<&Cut> = m.maps.iter().flat_map(|map| &map.cuts).collect();
    for cut in &map_cuts {
        cut.validate()?;
    }
    // Per cut: what it did to the render surfaces and to the collision.
    let mut cut_hits = vec![(cuts::Opened::default(), cuts::Opened::default()); map_cuts.len()];
    let mut cut_counts: BTreeMap<String, cuts::SurfaceCounts> = BTreeMap::new();
    let successor = |path: &str| successor_dirs.iter().any(|dir| path.starts_with(&format!("{dir}/")));
    // The surfaces and collision under the cuts' models, made first: a cut's
    // caps come from every surface it opens, so those are cut together.
    let mut prepared: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    if !map_cuts.is_empty() {
        let under_cut = |path: &str| !successor(path) && map_cuts.iter().any(|c| path.starts_with(&c.models));
        let mut surfaces = Vec::new();
        for path in plan.donor_files.iter().filter(|p| p.ends_with("/converted_model") && under_cut(p)) {
            let mut bytes = match overrides.get(path) {
                Some(b) => b.clone(),
                None => donor.read(path)?,
            };
            if m.source_build.early() {
                bytes = early_surface(path, bytes, &m, &mut donor, &mut overlay_lods, &mut compatibility_notes)?;
                converted_geometry.insert(path.clone());
            }
            let surface = cuts::StaticSurface::parse(&bytes).with_context(|| format!("reading {path} to cut"))?;
            surfaces.push((path.clone(), bytes, surface));
        }
        let mut collisions = Vec::new();
        for path in plan.donor_files.iter().filter(|p| p.ends_with("/collision/vertices") && under_cut(p)) {
            let base = path.trim_end_matches("/vertices").to_owned();
            let mut read = |name: &str| donor.read(&format!("{base}/{name}"));
            let (v, i, f) = (read("vertices")?, read("indices")?, read("face_data")?);
            let mesh = cuts::CollisionMesh::parse(&v, &i, &f).with_context(|| format!("reading {base} to cut"))?;
            collisions.push((base, mesh));
        }
        for (k, cut) in map_cuts.iter().enumerate() {
            let mut opened: Vec<_> =
                surfaces.iter_mut().filter(|(p, ..)| p.starts_with(&cut.models)).map(|(.., s)| s).collect();
            cut_hits[k].0 = cuts::cut_surfaces(&mut opened, cut);
            let mut opened: Vec<_> =
                collisions.iter_mut().filter(|(p, _)| p.starts_with(&cut.models)).map(|(_, c)| c).collect();
            cut_hits[k].1 = cuts::cut_collisions(&mut opened, cut);
        }
        for (path, bytes, surface) in surfaces {
            let bytes = match surface.into_bytes().with_context(|| format!("writing cut {path}"))? {
                Some((cut, counts)) => {
                    let properties = path.trim_end_matches("converted_model").to_owned() + "export_properties";
                    ensure!(plan.donor_files.contains(&properties), "cut surface {path} has no export_properties");
                    cut_counts.insert(properties, counts);
                    cut
                }
                None => bytes,
            };
            prepared.insert(path, bytes);
        }
        for (base, mesh) in collisions {
            if let Some((v, i, f)) = mesh.into_bytes().with_context(|| format!("writing cut {base}"))? {
                prepared.insert(format!("{base}/vertices"), v);
                prepared.insert(format!("{base}/indices"), i);
                prepared.insert(format!("{base}/face_data"), f);
            }
        }
    }
    let grass_plan = {
        let mut layers = Vec::new();
        for path in plan.donor_files.iter().filter(|p| p.ends_with(".veg")) {
            let bytes = match overrides.get(path) {
                Some(b) => b.clone(),
                None => donor.read(path)?,
            };
            layers.push((path.as_str(), grass::instances(&bytes).with_context(|| format!("counting {path}"))?));
        }
        grass::Plan::new(layers)?
    };
    let mut thinned_grass = BTreeMap::new();
    for path in &plan.donor_files {
        if successor(path) {
            continue;
        }
        let mut bytes = if let Some(b) = prepared.remove(path) {
            b
        } else {
            let b = match overrides.get(path) {
                Some(b) => b.clone(),
                None => donor.read(path)?,
            };
            if m.source_build.early() && path.ends_with("/converted_model") {
                converted_geometry.insert(path.clone());
                early_surface(path, b, &m, &mut donor, &mut overlay_lods, &mut compatibility_notes)?
            } else {
                b
            }
        };
        if let Some(stem) = path
            .strip_prefix("textures/")
            .and_then(|p| p.strip_suffix(".options"))
        {
            let dds = format!("textures/{stem}.dds");
            if donor.is_file(&dds) {
                if let Some(options) = options_for_reencoded_bc2(&bytes, &donor.read(&dds)?)
                    .with_context(|| format!("rewriting texture options {path}"))?
                {
                    compatibility_notes.push(format!(
                        "{path}: declared format set to DXT5 to match the BC2 payload re-encoded as BC3"
                    ));
                    bytes = options;
                }
            }
        }
        if let Some(grade) = m.texture_grades.get(path) {
            bytes = grade::grade_dds(&bytes, grade)
                .with_context(|| format!("grading {path}"))?
                .with_context(|| format!("{path} is not a DXT1/DXT5 texture to grade"))?;
            compatibility_notes.push(format!(
                "{path}: graded (saturation {}, contrast {}): {}",
                grade.saturation, grade.contrast, grade.reason
            ));
        }
        if path.starts_with("textures/") && path.ends_with(".dds") {
            if let Some((bc3, report)) = crate::dds_bc3::bc2_to_bc3(&bytes)
                .with_context(|| format!("re-encoding BC2 texture {path}"))?
            {
                bytes = bc3;
                compatibility_notes.push(format!(
                    "{path}: BC2 re-encoded as BC3 for the 0.26 texture streamer (colour blocks, mips and sRGB byte kept; {} blocks, max alpha error {:.1}/255, {} alpha-test threshold crossings)",
                    report.blocks, report.max_alpha_error, report.threshold_crossings
                ));
            }
            if m.source_build.early() {
                if let Some(fixed) = early::native_dds_header(&bytes)
                    .with_context(|| format!("checking the DDS header of {path}"))?
                {
                    bytes = fixed;
                    dds_headers_fixed += 1;
                }
            }
        }
        if path.ends_with(".veg") {
            vegetation_instances.insert(
                path.clone(),
                grass::instances(&bytes)
                    .with_context(|| format!("checking original vegetation {path}"))?,
            );
            bytes = grass_plan.layer(path, &bytes)?;
            if let Some((total, kept)) = grass_plan.map_of(path).filter(|(total, kept)| total > kept) {
                thinned_grass.insert(path.rsplit_once("/vegetation/").map_or(path.as_str(), |(map, _)| map).to_owned(), (total, kept));
            }
        }
        if m.source_build.early() && path.ends_with(".single_sound_options") {
            bytes = target.read("sounds/single/weather/wind/wind_day.raw_options")?;
            compatibility_notes.push(format!("{path}: original audio retained with native wind ambience attenuation; legacy SPL curve not reproduced"));
        }
        if is_material(path) {
            let converted = match converted_roots.remove(path) {
                Some(converted) => converted,
                None => convert_material(&m, &catalog, &donor, &mut target, path, &bytes)?,
            };
            for note in &converted.switch_notes {
                null_texture_used |= note.contains("bound to the all-zero texture");
                compatibility_notes.push(format!("{path}: {note}"));
            }
            let mut emitted = BinaryConfig {
                root: converted.root,
            }
            .to_bytes()?;
            if m.source_build.early() && path.starts_with("material_instances/ported/") {
                let dropped = drop_template_only_stages(&mut emitted, &bytes)
                    .with_context(|| format!("matching the render stages of {path}"))?;
                if !dropped.is_empty() {
                    compatibility_notes.push(format!(
                        "{path}: render stages the source material does not have dropped ({}): the 0.26 template's distortion pass bends the scene behind X-Ray light rays and glows into banded contours",
                        dropped.join(", ")
                    ));
                }
            }
            bytes = emitted;
            converted_materials.insert(path.clone(), converted.template_path);
        }
        if is_config_resource(path) {
            let mut c =
                BinaryConfig::parse(&bytes).with_context(|| format!("decoding config {path}"))?;
            if m.source_build.early()
                && path.starts_with("material_instances/")
                && early::matte_colour_gloss(&mut c.root).with_context(|| format!("the gloss of {path}"))?
            {
                compatibility_notes.push(format!(
                    "{path}: its colour texture is its gloss map: gloss {} at both ends of the range",
                    early::COLOUR_GLOSS
                ));
            }
            if let Some(overrides) = path
                .strip_suffix("/exported_primitives")
                .and_then(|dir| m.collision_primitive_overrides.get(dir))
            {
                apply_primitive_overrides(&mut c.root, &bytes, overrides)
                    .with_context(|| format!("overriding primitives of {path}"))?;
                collision_repairs.insert(path.clone(), overrides.reason.clone());
            }
            if let Some(&(vertices, indices)) = cut_counts.get(path) {
                c.root.set_path("source.vertices", ConfigValue::Integer(i32::try_from(vertices)?))?;
                c.root.set_path("source.indices", ConfigValue::Integer(i32::try_from(indices)?))?;
                c.root.set_path("source.primitives", ConfigValue::Integer(i32::try_from(indices / 3)?))?;
            }
            if path.ends_with(".particle") && adapt_particle(&mut c.root, &particle_defaults)? {
                adapted_particles.insert(path.clone());
            }
            if let Some(model) = path.strip_suffix(".model/settings") {
                for material in &hidden_campfire_materials {
                    hidden_campfire_surfaces += campfire::hide_surfaces(&mut c.root, material)?.len();
                }
                if m.source_build.early() && c.root.named("game_material_settings").is_some() {
                    let bindings = classify_early_game_materials(
                        path,
                        &c.root,
                        &mut target,
                        m.game_material_overrides.get(path),
                        &mut compatibility_notes,
                    )?;
                    crate::target_native_map::remap_game_material_settings(
                        &mut c.root,
                        path,
                        &game_materials,
                        &material_names,
                        Some(&bindings),
                    )?;
                }
                let prefix = format!("{model}.model/render/");
                let actual: BTreeSet<_> = plan
                    .donor_files
                    .range(prefix.clone()..)
                    .take_while(|p| p.starts_with(&prefix))
                    .filter_map(|p| {
                        p.strip_prefix(&prefix)?
                            .strip_suffix("/converted_model")
                            .map(str::to_owned)
                    })
                    .collect();
                if !actual.is_empty()
                    && repair_settings(
                        &mut c.root,
                        &actual,
                        m.surface_renames.get(path).unwrap_or(&BTreeMap::new()),
                    )
                    .with_context(|| format!("repairing {path}"))?
                {
                    repaired_model_settings.insert(path.clone());
                }
            }
            if m.lod0_promotions.contains(path) {
                let old = c
                    .root
                    .named("lod_hierrarchy")
                    .context("promotion has no LODs")?;
                let level = old
                    .named("LOD1")
                    .and_then(|l| l.named("surfaces"))
                    .context("promotion has no LOD1 surfaces")?
                    .clone();
                ensure!(!array(&level)?.is_empty(), "cannot promote an empty LOD");
                c.root.set_path(
                    "lod_hierrarchy",
                    ConfigValue::Named(vec![
                        NamedValue {
                            name: "LOD0".into(),
                            value: ConfigValue::Named(vec![NamedValue {
                                name: "surfaces".into(),
                                value: level,
                            }]),
                        },
                        NamedValue {
                            name: "unassigned".into(),
                            value: ConfigValue::Named(Vec::new()),
                        },
                    ]),
                )?;
                c.root
                    .set_path("lod_switching.default_params", ConfigValue::Boolean(true))?;
                repaired_model_settings.insert(path.clone());
            }
            rewrite(&mut c.root, &m.reference_replacements);
            rewrite_inner(&mut c.root, &substitutions, true, None);
            if m.strict_finite {
                check_finite_config(path, &c.root)?;
            }
            bytes = c.to_bytes()?;
        }
        if m.strict_finite && m.source_build.early() && path.ends_with("/converted_model") {
            let defects = early::audit_static_vertices(&bytes)
                .with_context(|| format!("auditing vertices of {path}"))?;
            ensure!(
                defects.is_clean(),
                "{path}: emitted vertices are unusable in 0.26: {defects:?}"
            );
        }
        let dest = substitutions.get(path).context("missing output mapping")?;
        ensure!(
            !target.contains(dest),
            "would overwrite native resource {dest}"
        );
        let diffuse_probe = if m.source_build.early()
            && path.contains("/environment_probes/")
            && path.ends_with(".dds")
            && !path.ends_with("_diffuse.dds")
        {
            Some(
                early::diffuse_probe(&bytes)
                    .with_context(|| format!("deriving diffuse probe {path}"))?,
            )
        } else {
            None
        };
        emit(
            output,
            dest,
            &bytes,
            &format!("{}+0.26g-adapter", m.source_build.label()),
            &mut files,
        )?;
        // A donor that ships its own RMS cache (0.11e) keeps it; only builds
        // without one (0.10b/0.11a) get a cache generated from the audio.
        if m.source_build.early()
            && path.ends_with(".high.ogg")
            && !plan
                .donor_files
                .contains(&(path.trim_end_matches(".ogg").to_owned() + ".rms"))
        {
            let rms =
                early::sound_rms(&bytes).with_context(|| format!("generating RMS for {path}"))?;
            emit(
                output,
                &(dest.trim_end_matches(".ogg").to_owned() + ".rms"),
                &rms,
                "original-audio-rms",
                &mut files,
            )?;
        }
        if let Some(diffuse) = diffuse_probe {
            let diffuse_path = dest.trim_end_matches(".dds").to_owned() + "_diffuse.dds";
            ensure!(
                !target.contains(&diffuse_path),
                "derived probe overwrites native resource"
            );
            emit(
                output,
                &diffuse_path,
                &diffuse,
                "early-probe-coarse-mips",
                &mut files,
            )?;
            let options_path = path.trim_end_matches(".dds").to_owned() + ".options";
            let options = donor.read(&options_path)?;
            emit(
                output,
                &(dest.trim_end_matches(".dds").to_owned() + "_diffuse.options"),
                &options,
                "early-probe-options",
                &mut files,
            )?;
            compatibility_notes.push(format!(
                "{diffuse_path}: source HDR bytes retained; source 16x16 mip tail approximates diffuse irradiance"
            ));
        }
    }
    for map in &m.maps {
        let (mode_name, name) = match &map.donor_project {
            // Several converted maps can share one native template mode.
            Some(project) => (
                format!("{}_{project}_{}", m.source_build.prefix(), map.mode()),
                format!("{}_{project}_{}", m.source_build.prefix(), map.mode_number()),
            ),
            None => (
                format!("{}_{}", m.source_build.prefix(), map.mode()),
                format!("{}_{}_{}", m.source_build.prefix(), map.level, map.mode_number()),
            ),
        };
        let mut mode = cfg(&mut target, &format!("gameplay/game_modes/{}", map.mode()))?;
        mode.set_path("mode.name", ConfigValue::String(name))?;
        if let Some(id) = map.map_name_id() {
            mode.set_path("mode.ui.map_name", ConfigValue::String(id))?;
        }
        if let Some(level) = map.level_number {
            ensure!(
                matches!(mode.named("mode").and_then(|v| v.named("match_making_params")).and_then(|v| v.named("map_id")),
                         Some(ConfigValue::Integer(_))),
                "template mode has no match_making_params.map_id"
            );
            mode.set_path("mode.match_making_params.map_id", ConfigValue::Integer(level.into()))?;
        }
        if let Some(id) = map.loading_screen_id.or_else(|| loading_screen_id(&m.maps, map.id)) {
            ensure!(
                matches!(mode.named("mode").and_then(|v| v.named("ui")).and_then(|v| v.named("loading_screen_id")),
                         Some(ConfigValue::Integer(_))),
                "template mode has no ui.loading_screen_id"
            );
            mode.set_path("mode.ui.loading_screen_id", ConfigValue::Integer(id))?;
        }
        mode.set_path(
            "mode.match_making_params.map_name",
            ConfigValue::String(map.project_name(m.source_build)),
        )?;
        if let Some(map_id) = map.map_id {
            mode.set_path(
                "mode.match_making_params.map_id",
                ConfigValue::Integer(map_id.into()),
            )?;
        }
        if let Some(name) = &map.name {
            mode.set_path("mode.ui.map_name", ConfigValue::String(name.key.clone()))?;
            for language in crate::localization_026::LANGUAGES {
                let localization = localizations
                    .get_mut(language)
                    .with_context(|| format!("0.26 has no {language} localization"))?;
                crate::localization_026::set_string(localization, &name.key, name.text(language)?)?;
            }
        }
        let path = format!("gameplay/game_modes/{mode_name}");
        ensure!(!target.contains(&path), "mode already exists");
        ensure!(
            !files.iter().any(|f| f.path == path),
            "two maps would write the same mode {path}"
        );
        emit(
            output,
            &path,
            &BinaryConfig { root: mode }.to_bytes()?,
            "0.26g-mode-template",
            &mut files,
        )?;
        let ConfigValue::Indexed(entries) = dictionary.named_mut("maps_dict").unwrap() else {
            unreachable!()
        };
        entries.push(ConfigValue::Named(vec![
            NamedValue {
                name: "id".into(),
                value: ConfigValue::Integer(map.id.into()),
            },
            NamedValue {
                name: "cfg_mode_name".into(),
                value: ConfigValue::String(mode_name),
            },
        ]));
    }
    emit(
        output,
        DICTIONARY,
        &BinaryConfig { root: dictionary }.to_bytes()?,
        "0.26g+additive-map-registration",
        &mut files,
    )?;
    let names: Vec<(String, String)> = m
        .maps
        .iter()
        .filter_map(|map| Some((map.map_name_id()?, map.map_name.clone()?)))
        .collect();
    if !names.is_empty() {
        let tables: Vec<String> = target
            .paths_with_prefix("localization/")
            .filter(|path| path.ends_with("/localization"))
            .map(str::to_owned)
            .collect();
        ensure!(!tables.is_empty(), "the target has no localization tables");
        for table in &tables {
            let mut strings = cfg(&mut target, table)?;
            let language = table.trim_start_matches("localization/").trim_end_matches("/localization");
            let names: Vec<(String, String)> = m
                .maps
                .iter()
                .filter_map(|map| {
                    let id = map.map_name_id()?;
                    let text = map.map_names.get(language).or(map.map_name.as_ref())?;
                    Some((id, text.clone()))
                })
                .collect();
            add_map_names(&mut strings, &names).with_context(|| format!("adding map names to {table}"))?;
            emit(
                output,
                table,
                &BinaryConfig { root: strings }.to_bytes()?,
                "0.26g+additive-map-names",
                &mut files,
            )?;
        }
        compatibility_notes.push(format!(
            "{}: map names {}",
            tables.join(", "),
            names.iter().map(|(id, name)| format!("{id} = {name:?}")).collect::<Vec<_>>().join(", ")
        ));
    }
    for path in m.texture_grades.keys() {
        ensure!(plan.donor_files.contains(path), "texture grade names a texture the maps do not import: {path}");
    }
    for (map, (total, kept)) in &thinned_grass {
        compatibility_notes.push(format!(
            "{map}: grass thinned evenly from {total} to {kept} instances (0.26's grass cook overflows its 2 MiB thread at about 130,000)"
        ));
    }
    if !hidden_campfire_materials.is_empty() {
        ensure!(hidden_campfire_surfaces > 0, "no surface uses the campfire materials {hidden_campfire_materials:?}");
        compatibility_notes.push(format!("{hidden_campfire_surfaces} X-Ray campfire log surfaces hidden (empty material)"));
    }
    for (cut, (surfaces, meshes)) in map_cuts.iter().zip(&cut_hits) {
        ensure!(
            surfaces.meshes > 0 && meshes.meshes > 0,
            "cut {} changes {} render surfaces and {} collision meshes; it must open both",
            cut.name,
            surfaces.meshes,
            meshes.meshes
        );
        compatibility_notes.push(format!(
            "cut {}: box {:?} +- {:?} removed from {} static surfaces and {} collision meshes under {} ({}); closed where it goes through something solid with {} render and {} collision cap triangles ({} / {} edges left uncapped: a nearer surface faces them)",
            cut.name, cut.centre, cut.half, surfaces.meshes, meshes.meshes, cut.models, cut.reason, surfaces.caps, meshes.caps, surfaces.uncapped, meshes.uncapped
        ));
    }
    if dds_headers_fixed > 0 {
        compatibility_notes.push(format!(
            "{dds_headers_fixed} DDS headers given the native pitch field (DDSD_PITCH set, dwPitchOrLinearSize = payload + colour-space byte): with the payload alone the 0.26 streamer misplaces the packed mip tail and distant mips render as colour noise"
        ));
    }
    if null_texture_used {
        let dds = format!("textures/{null_texture}.dds");
        ensure!(!target.contains(&dds), "null texture overwrites native resource {dds}");
        emit(output, &dds, &null_texture_dds(), "srp-null-texture", &mut files)?;
        emit(
            output,
            &format!("textures/{null_texture}.options"),
            &target.read("textures/editor/default_nmap.options")?,
            "srp-null-texture (linear options of textures/editor/default_nmap)",
            &mut files,
        )?;
    }
    if m.maps.iter().any(|map| map.name.is_some()) {
        for (language, root) in localizations {
            emit(
                output,
                &crate::content_pack::localization_path(&language),
                &BinaryConfig { root }.to_bytes()?,
                "0.26g+additive-map-names",
                &mut files,
            )?;
        }
    }
    let record = Record {
        format_version: 1,
        asset_id: format!("retail-{}-maps-to-026g", m.source_build.prefix()),
        donor_build: m.source_build.label().into(),
        target_build: "0.26g0-2777".into(),
        target_db_sha256: m.target_sha256,
        server_project_fallback: m.server_project_fallback,
        maps: m.maps,
        files,
        converted_materials,
        shared_dependencies: plan.target_files,
        repaired_model_settings,
        adapted_particles,
        collision_repairs,
        converted_geometry,
        compatibility_notes,
        vegetation_instances,
        native_finish_materials,
        native_textures,
        native_materials,
    };
    serde_json::to_writer_pretty(
        fs::File::create(output.join("port-manifest.json"))?,
        &record,
    )?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_material_visibility_survives_native_template_and_dedup() {
        let material = |two_sided, shadow, finish| {
            let property = |v| named(vec![("value", ConfigValue::Boolean(v))]);
            named(vec![("material", named(vec![("g_stage", named(vec![
                ("effect", named(vec![
                    ("two_sided", property(two_sided)),
                    ("use_tfresnel", property(finish)),
                    ("use_alpha_test", property(two_sided)),
                ])),
                ("is_cast_shadow", property(shadow)),
            ]))]))])
        };
        // Both mismatches exist in the five maps: stucco_06 gained backfaces,
        // whereas concrete_blocks lost them. Native finish remains deliberate.
        for donor_two_sided in [false, true] {
            let donor = material(donor_two_sided, false, false);
            let native = material(!donor_two_sided, true, true);
            let mut converted = native.clone();
            preserve_material_visibility(&donor, &mut converted).unwrap();
            assert_eq!(converted, material(donor_two_sided, false, true));
            assert_ne!(converted, native, "must not deduplicate to native material");
            assert_eq!(native, material(!donor_two_sided, true, true));
            let unchanged = converted.clone();
            preserve_material_visibility(&donor, &mut converted).unwrap();
            assert_eq!(converted, unchanged);
        }
    }

    #[test]
    fn original_material_visibility_rejects_unsupported_native_schema() {
        let donor = named(vec![("material", named(vec![("forward", named(vec![
            ("two_sided", named(vec![("value", ConfigValue::Boolean(true))])),
        ]))]))]);
        let mut missing = ConfigValue::Named(vec![]);
        assert!(preserve_material_visibility(&donor, &mut missing).is_err());
        let mut wrong_type = donor.clone();
        wrong_type.set_path("material.forward.two_sided.value", ConfigValue::Integer(1)).unwrap();
        assert!(preserve_material_visibility(&donor, &mut wrong_type).is_err());
        let mut supported = donor.clone();
        preserve_material_visibility(&donor, &mut supported).unwrap();
        assert_eq!(donor, supported);
    }

    #[test]
    fn same_path_template_needs_the_donor_stages_that_carry_visibility() {
        // Chemical Plant's green_smoke: a forward particle in 0.21, a lit one in 0.26.
        let stage = |name| named(vec![(name, named(vec![
            ("two_sided", named(vec![("value", ConfigValue::Boolean(true))])),
        ]))]);
        let donor = named(vec![("material", stage("forward"))]);
        assert!(has_visibility_stages(&donor, &donor));
        assert!(!has_visibility_stages(&donor, &named(vec![("material", stage("lighting"))])));
        // A donor stage without visibility (walker_collision's debug stage) asks nothing of the template.
        let plain = named(vec![("material", named(vec![
            ("debug", named(vec![("draw_mode", named(vec![("value", ConfigValue::Integer(0))]))])),
        ]))]);
        assert!(has_visibility_stages(&plain, &named(vec![("material", stage("lighting"))])));
    }

    #[test]
    fn original_glass_soft_edges_survive_native_template() {
        let donor = named(vec![("material", named(vec![("forward", named(vec![
            ("effect", named(vec![("use_soft_edges", named(vec![
                ("value", ConfigValue::Boolean(true)),
            ]))])),
        ]))]))]);
        let mut native = donor.clone();
        native.set_path("material.forward.effect.use_soft_edges.value", ConfigValue::Boolean(false)).unwrap();
        let mut converted = native.clone();
        preserve_material_visibility(&donor, &mut converted).unwrap();
        assert_eq!(converted, donor);
        assert_ne!(converted, native, "native glass remains unchanged");
    }

    #[test]
    fn native_lighting_replaces_only_lighting_objects() {
        let object = |kind: &str, name: &str| {
            ConfigValue::Named(vec![
                NamedValue { name: "game_object_type".into(), value: ConfigValue::String(kind.into()) },
                NamedValue { name: "name".into(), value: ConfigValue::String(name.into()) },
            ])
        };
        let objects = |list: Vec<ConfigValue>| {
            ConfigValue::Named(vec![NamedValue {
                name: "client_objects".into(),
                value: ConfigValue::Indexed(list),
            }])
        };
        let mut project = objects(vec![
            object("environment_probe", "old probe"),
            object("light", "sun"),
            object("ambient_light", "old fill"),
            object("respawn_point", "spawn"),
            object("collision_geometry", "zone"),
        ]);
        let native = objects(vec![
            object("environment_probe", "indoor"),
            object("environment_probe", "global"),
            object("light", "spot_light"),
            object("ambient_light", "fill"),
            object("particle", "smoke"),
        ]);
        assert_eq!(adopt_native_lighting(&mut project, &native, [0., -1.5, 0.]).unwrap(), (3, 4));
        let names: Vec<_> = array(project.named("client_objects").unwrap())
            .unwrap()
            .iter()
            .map(|o| string(o, "name").unwrap().to_owned())
            .collect();
        assert_eq!(names, ["spawn", "zone", "indoor", "global", "spot_light", "fill"]);
        assert!(adopt_native_lighting(&mut project, &objects(vec![object("light", "x")]), [0.; 3]).is_err());
        // Positions follow the layout offset.
        let mut probe = object("environment_probe", "p");
        probe.set_path("position", ConfigValue::Float3([1., 10., 2.])).unwrap_or_else(|_| {
            if let ConfigValue::Named(v) = &mut probe {
                v.push(NamedValue { name: "position".into(), value: ConfigValue::Float3([1., 10., 2.]) });
            }
        });
        let mut target = objects(vec![]);
        adopt_native_lighting(&mut target, &objects(vec![probe]), [0., -7.28, 0.]).unwrap();
        let moved = &array(target.named("client_objects").unwrap()).unwrap()[0];
        assert_eq!(moved.named("position"), Some(&ConfigValue::Float3([1., 10. - 7.28, 2.])));
    }

    #[test]
    fn layout_offset_finds_the_common_translation() {
        let visual = |name: &str, at: [f32; 3]| {
            ConfigValue::Named(vec![
                NamedValue { name: "lib_name".into(), value: ConfigValue::String(name.into()) },
                NamedValue { name: "position".into(), value: ConfigValue::Float3(at) },
            ])
        };
        let project = |list: Vec<ConfigValue>| {
            ConfigValue::Named(vec![NamedValue { name: "render_visuals".into(), value: ConfigValue::Indexed(list) }])
        };
        let donor = project((0..12).map(|i| visual(&format!("m{i}"), [i as f32, 0., 0.])).collect());
        let mut moved: Vec<_> = (0..11).map(|i| visual(&format!("m{i}"), [i as f32, 7.28, 0.])).collect();
        moved.push(visual("m11", [50., 0., 0.]));
        assert_eq!(layout_offset(&donor, &project(moved)).unwrap(), [0., -7.28, 0.]);
        let unrelated = project((0..12).map(|i| visual(&format!("m{i}"), [i as f32 * 3., 1., 0.])).collect());
        assert!(layout_offset(&donor, &unrelated).is_err());
    }
    #[test]
    fn a_set_number_keeps_an_integer_only_for_a_whole_value() {
        let mut root = named(vec![
            ("ao_saturation", ConfigValue::Integer(2)),
            ("lens_flares_multiplier", ConfigValue::Integer(2)),
            ("god_rays_intensity", ConfigValue::Float(1.)),
            ("effect", named(vec![("min", named(vec![("value", ConfigValue::Integer(1))]))])),
            ("use_sun", ConfigValue::Boolean(true)),
        ]);
        set_number(&mut root, "ao_saturation", 1.).unwrap();
        set_number(&mut root, "lens_flares_multiplier", 0.7).unwrap();
        set_number(&mut root, "god_rays_intensity", 3.).unwrap();
        set_number(&mut root, "effect.min.value", 0.04).unwrap();
        assert_eq!(root.named("ao_saturation"), Some(&ConfigValue::Integer(1)));
        assert_eq!(root.named("lens_flares_multiplier"), Some(&ConfigValue::Float(0.7)));
        assert_eq!(root.named("god_rays_intensity"), Some(&ConfigValue::Float(3.)));
        assert_eq!(
            root.named("effect").and_then(|e| e.named("min")).and_then(|m| m.named("value")),
            Some(&ConfigValue::Float(0.04))
        );
        // Only a number that is there: no new key, no other type.
        assert!(set_number(&mut root, "god_rays_attenuation", 3.).is_err());
        assert!(set_number(&mut root, "use_sun", 0.).is_err());
        assert!(set_number(&mut root, "ao_saturation", f32::NAN).is_err());
        assert!(root.named("god_rays_attenuation").is_none());
    }

    #[test]
    fn shared_particle_and_texture_names_do_not_follow_a_material_alias() {
        let paths = BTreeSet::from(["material_instances/fx/lights/oil_lamp.material".into()]);
        let mut scene = named(vec![
            ("game_object_type", ConfigValue::String("particle".into())),
            ("lib_name", ConfigValue::String("fx/lights/oil_lamp".into())),
            (
                "texture_diffuse",
                named(vec![(
                    "value",
                    ConfigValue::String("fx/lights/oil_lamp".into()),
                )]),
            ),
            (
                "material_name",
                ConfigValue::String("fx/lights/oil_lamp".into()),
            ),
        ]);
        rewrite_inner(
            &mut scene,
            &replacements(&paths, SourceBuild::V021d),
            true,
            None,
        );
        assert_eq!(string(&scene, "lib_name"), Some("fx/lights/oil_lamp"));
        assert_eq!(
            string(scene.named("texture_diffuse").unwrap(), "value"),
            Some("fx/lights/oil_lamp")
        );
        assert_eq!(
            string(&scene, "material_name"),
            Some("ported/v021d/fx/lights/oil_lamp")
        );
        let paths = BTreeSet::from([
            "particles/fx/lights/oil_lamp.particle".into(),
            "textures/fx/lights/oil_lamp.dds".into(),
        ]);
        rewrite_inner(
            &mut scene,
            &replacements(&paths, SourceBuild::V021d),
            true,
            None,
        );
        assert_eq!(
            string(&scene, "lib_name"),
            Some("ported/v021d/fx/lights/oil_lamp")
        );
        assert_eq!(
            string(scene.named("texture_diffuse").unwrap(), "value"),
            Some("ported/v021d/fx/lights/oil_lamp")
        );
    }

    #[test]
    fn extra_project_templates_fill_schema_without_replacing_authored_light() {
        let mut donor = ConfigValue::Indexed(vec![named(vec![
            ("game_object_type", ConfigValue::String("light".into())),
            ("position", ConfigValue::Float3([1., 2., 3.])),
            ("properties", named(vec![("intensity", ConfigValue::Float(7.5))])),
        ])]);
        assert!(adapt_objects(&mut donor.clone(), &[], [0.; 3], &[]).is_err());
        let extra = named(vec![("client_objects", ConfigValue::Indexed(vec![named(vec![
            ("game_object_type", ConfigValue::String("light".into())),
            ("position", ConfigValue::Float3([9., 9., 9.])),
            ("properties", named(vec![
                ("intensity", ConfigValue::Float(1.)),
                ("is_editor_visible", ConfigValue::Boolean(true)),
            ])),
        ])]))]);
        adapt_objects(&mut donor, &object_templates(&extra).unwrap(), [0.; 3], &[]).unwrap();
        let objects = array(&donor).unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].named("position"), Some(&ConfigValue::Float3([1., 2., 3.])));
        let properties = objects[0].named("properties").unwrap();
        assert_eq!(properties.named("intensity"), Some(&ConfigValue::Float(7.5)));
        assert_eq!(properties.named("is_editor_visible"), Some(&ConfigValue::Boolean(true)));
    }

    #[test]
    fn a_particle_missing_a_donor_emitter_is_told_apart_from_a_retune() {
        let emitter = |id: &str, material: &str, rate: f32| {
            (id.to_owned(), named(vec![
                ("properties", named(vec![
                    ("Material", ConfigValue::String(material.into())),
                    ("Rate", ConfigValue::Float(rate)),
                ])),
            ]))
        };
        let effect = |emitters: Vec<(String, ConfigValue)>| {
            named(vec![("LOD 0", named(vec![(
                "children",
                ConfigValue::Named(emitters.into_iter().map(|(name, value)| NamedValue { name, value }).collect()),
            )]))])
        };
        let donor = effect(vec![emitter("a", "fx/smoke_sample", 1.0), emitter("b", "fx/radial_smoke", 1.0)]);
        let dropped = effect(vec![emitter("a", "fx/smoke_sample", 1.0)]);
        let retuned = effect(vec![emitter("a", "fx/smoke_sample", 4.0), emitter("b", "fx/radial_smoke", 0.5)]);
        let donor = particle_emitters(&donor);
        assert_eq!(donor.len(), 2);
        assert!(!donor.is_subset(&particle_emitters(&dropped)));
        assert!(donor.is_subset(&particle_emitters(&retuned)));
    }

    #[test]
    fn a_material_drawn_by_another_stage_is_told_apart() {
        let material = |stage: &str| {
            named(vec![("material", named(vec![("common", named(vec![(
                "stages",
                named(vec![(stage, ConfigValue::Integer(1))]),
            )]))]))])
        };
        assert_ne!(material_stages(&material("forward")), material_stages(&material("lighting")));
        assert_eq!(material_stages(&material("forward")), BTreeSet::from(["forward".to_owned()]));
    }

    #[test]
    fn particle_material_keeps_native_material_when_only_particle_is_imported() {
        // School's point effect and its shared native material have the same
        // short name. A particle alias must not turn its Material into a
        // missing ported material (the engine draws opaque fallback quads).
        let paths = BTreeSet::from([
            "particles/fx/level_2_anomaly_2/points_small.particle".into(),
            "material_instances/fx/level_2_anomaly_2/plasma.material".into(),
        ]);
        for (before, after) in [
            ("fx/level_2_anomaly_2/points_small", "fx/level_2_anomaly_2/points_small"),
            ("fx/level_2_anomaly_2/plasma", "ported/v021d/fx/level_2_anomaly_2/plasma"),
        ] {
            let mut emitter = named(vec![("properties", named(vec![(
                "Material", ConfigValue::String(before.into()),
            )]))]);
            rewrite_inner(&mut emitter, &replacements(&paths, SourceBuild::V021d), true, None);
            assert_eq!(string(emitter.named("properties").unwrap(), "Material"), Some(after));
        }
    }

    #[test]
    fn donor_probe_cubemaps_follow_every_mode_copy() {
        let mut donor = ConfigValue::Indexed(vec![named(vec![
            ("game_object_type", ConfigValue::String("environment_probe".into())),
            ("textures", named(vec![("day", ConfigValue::String("donor/day".into()))])),
        ])]);
        let native = named(vec![
            ("game_object_type", ConfigValue::String("environment_probe".into())),
            ("textures", named(vec![("day_4", ConfigValue::String("native/tdm".into()))])),
        ]);
        adapt_objects(&mut donor, &[native], [0., 0.12, 0.], &[]).unwrap();
        let textures = array(&donor).unwrap()[0].named("textures").unwrap();
        for key in ["day", "day_2", "day_3", "day_4", "day_5", "day_8"] {
            assert_eq!(textures.named(key), Some(&ConfigValue::String("donor/day".into())));
        }
    }

    fn named(fields: Vec<(&str, ConfigValue)>) -> ConfigValue {
        ConfigValue::Named(
            fields
                .into_iter()
                .map(|(k, v)| NamedValue {
                    name: k.into(),
                    value: v,
                })
                .collect(),
        )
    }
    #[test]
    fn environment_overrides_are_scoped_typed_and_atomic() {
        let mut project = named(vec![("client_objects", ConfigValue::Indexed(vec![
            named(vec![
                ("game_object_type", ConfigValue::String("environment".into())),
                ("properties", named(vec![
                    ("mie_fog_base_height", ConfigValue::Integer(75)),
                    ("use_sky_clouds_lighting", ConfigValue::Boolean(true)),
                    ("sun_color", ConfigValue::Float4([1., 0.8, 0.6, 1.])),
                ])),
            ]),
            named(vec![("game_object_type", ConfigValue::String("light".into())),
                       ("intensity", ConfigValue::Float(2.))]),
        ]))]);
        let original = project.clone();
        let overrides = BTreeMap::from([
            ("mie_fog_base_height".into(), serde_json::json!(0)),
            ("use_sky_clouds_lighting".into(), serde_json::json!(false)),
        ]);
        apply_environment_overrides(&mut project, &overrides).unwrap();
        let objects = array(project.named("client_objects").unwrap()).unwrap();
        assert_eq!(objects[0].named("properties").unwrap().named("mie_fog_base_height"), Some(&ConfigValue::Integer(0)));
        assert_eq!(objects[1], array(original.named("client_objects").unwrap()).unwrap()[1]);
        for bad in [serde_json::json!({"mie_fog_base_height": 0, "typo": 1}),
                    serde_json::json!({"mie_fog_base_height": 0, "sun_color": [1, 2]}),
                    serde_json::json!({"mie_fog_base_height": 1e300}),
                    serde_json::json!({"use_sky_clouds_lighting": 1})] {
            let mut candidate = original.clone();
            assert!(apply_environment_overrides(&mut candidate, &serde_json::from_value(bad).unwrap()).is_err());
            assert_eq!(candidate, original);
        }
        apply_environment_overrides(&mut project, &BTreeMap::new()).unwrap();
    }

    #[test]
    fn original_cloud_defaults_angles_and_authored_values() {
        let map: Map = serde_json::from_value(serde_json::json!({
            "id": 176, "level": "level_06", "weather": "evening", "legacy_fog_021": true,
            "legacy_clouds_021": true
        }))
        .unwrap();
        let original = named(vec![(
            "client_objects",
            ConfigValue::Indexed(vec![named(vec![
                (
                    "game_object_type",
                    ConfigValue::String("environment".into()),
                ),
                (
                    "properties",
                    named(vec![
                        ("sky_clouds_rotation", ConfigValue::Float(316.74)),
                        ("stratosphere_rotation", ConfigValue::Integer(0)),
                        ("sky_clouds_rotation_speed", ConfigValue::Float(0.1)),
                        ("stratosphere_rotation_speed", ConfigValue::Integer(0)),
                    ]),
                ),
            ])]),
        )]);
        for color in [None, Some(ConfigValue::Float4([0.265, 0.265, 0.265, 1.0]))] {
            let lighting = color.is_some();
            let mut project = original.clone();
            let ConfigValue::Indexed(objects) = project.named_mut("client_objects").unwrap() else {
                panic!()
            };
            if let Some(ref color) = color {
                objects[0]
                    .named_mut("properties")
                    .unwrap()
                    .set_path("sky_clouds_fog_color", color.clone())
                    .unwrap();
                objects[0]
                    .named_mut("properties")
                    .unwrap()
                    .set_path("use_sky_clouds_lighting", ConfigValue::Boolean(true))
                    .unwrap();
            }
            prepare_legacy_clouds(&mut project, &map).unwrap();
            let props = array(project.named("client_objects").unwrap()).unwrap()[0]
                .named("properties")
                .unwrap();
            assert_eq!(
                props.named("sky_clouds_fog_color"),
                Some(&color.unwrap_or(ConfigValue::Float4([1.0; 4])))
            );
            assert_eq!(
                props.named("sky_clouds_rotation_speed"),
                Some(&ConfigValue::Float(0.1))
            );
            assert_eq!(
                props.named("stratosphere_rotation_speed"),
                Some(&ConfigValue::Integer(0))
            );
            assert_eq!(
                props.named("sky_clouds_sunlight"),
                Some(&ConfigValue::Float(1.0))
            );
            assert_eq!(
                props.named("use_sky_clouds_lighting"),
                Some(&ConfigValue::Boolean(lighting))
            );
            for (key, old) in [
                ("sky_clouds_rotation", 316.74f32),
                ("stratosphere_rotation", 0.0),
            ] {
                let Some(ConfigValue::Float(new)) = props.named(key) else {
                    panic!()
                };
                assert!((new.to_radians().sin() - old.to_radians().cos()).abs() < 1e-6);
                assert!((new.to_radians().cos() - old.to_radians().sin()).abs() < 1e-6);
            }
        }
        let mut invalid = original.clone();
        let ConfigValue::Indexed(objects) = invalid.named_mut("client_objects").unwrap() else {
            panic!()
        };
        objects[0]
            .named_mut("properties")
            .unwrap()
            .set_path(
                "stratosphere_rotation",
                ConfigValue::String("invalid".into()),
            )
            .unwrap();
        let untouched = invalid.clone();
        assert!(prepare_legacy_clouds(&mut invalid, &map).is_err());
        assert_eq!(invalid, untouched);
    }

    #[test]
    fn scattering_uses_authored_gain_instead_of_sun_intensity() {
        let mut map: Map = serde_json::from_value(
            serde_json::json!({"id":176,"level":"level_06","weather":"evening"}),
        )
        .unwrap();
        let project = named(vec![(
            "client_objects",
            ConfigValue::Indexed(vec![named(vec![
                (
                    "game_object_type",
                    ConfigValue::String("environment".into()),
                ),
                (
                    "properties",
                    named(vec![
                        ("sun_intensity", ConfigValue::Integer(2)),
                        (
                            "atmosphere_rayleighSun_multiplier",
                            ConfigValue::Float(4.67),
                        ),
                    ]),
                ),
            ])]),
        )]);
        assert_eq!(
            original_scattering_profile(&project, &map, -32197.0)
                .unwrap()
                .rayleigh_sun,
            4.67
        );
        map.environment_overrides.insert(
            "atmosphere_rayleighSun_multiplier".into(),
            serde_json::json!(2),
        );
        assert!(original_scattering_profile(&project, &map, -32197.0).is_err());
    }

    #[test]
    fn legacy_fog_preserves_authored_colors_and_rejects_conflicting_overrides() {
        let mut map: Map = serde_json::from_value(serde_json::json!({
            "id": 176, "level": "level_06", "weather": "evening", "legacy_fog_021": true
        })).unwrap();
        let original = named(vec![("client_objects", ConfigValue::Indexed(vec![named(vec![
            ("game_object_type", ConfigValue::String("environment".into())),
            ("properties", named(vec![
                ("rayleigh_fog_color", ConfigValue::Float4([1.583, 1.2, 0.9, 1.0])),
                ("mie_fog_color", ConfigValue::Float4([0.3, 0.5, 0.7, 1.0])),
                ("mie_fog_base_height", ConfigValue::Float(75.0)),
            ])),
        ])]))]);
        let mut changed = original.clone();
        let profile = mark_legacy_fog(&mut changed, &map).unwrap();
        assert_eq!(profile.marker, -32197.0);
        assert_eq!(profile.color, [1.583f32.powf(2.2), 1.2f32.powf(2.2), 0.9f32.powf(2.2)]);
        let ConfigValue::Indexed(objects) = changed.named_mut("client_objects").unwrap() else { panic!() };
        objects[0].named_mut("properties").unwrap().set_path("mie_fog_base_height", ConfigValue::Float(75.0)).unwrap();
        assert_eq!(changed, original); // The marker is the only environment edit.
        map.environment_overrides.insert("mie_fog_color".into(), serde_json::json!([1, 1, 1, 1]));
        assert!(mark_legacy_fog(&mut changed, &map).is_err());
        assert_eq!(changed, original);
        map.environment_overrides.clear(); map.native_lighting = true;
        assert!(mark_legacy_fog(&mut changed, &map).is_err());
        assert_eq!(changed, original);
    }

    #[test]
    fn template_only_stages_are_dropped() {
        let named = |fields: Vec<(&str, ConfigValue)>| {
            ConfigValue::Named(fields.into_iter().map(|(n, v)| NamedValue { name: n.into(), value: v }).collect())
        };
        let material = |stages: &[&str]| {
            let mut sections: Vec<(&str, ConfigValue)> = stages.iter().map(|s| (*s, named(vec![]))).collect();
            sections.push(("common", named(vec![("stages", named(stages.iter().map(|s| (*s, ConfigValue::Integer(1))).collect()))])));
            BinaryConfig { root: named(vec![("material", named(sections))]) }.to_bytes().unwrap()
        };
        let source = material(&["forward"]);
        let mut converted = material(&["distortion", "forward"]);
        assert_eq!(drop_template_only_stages(&mut converted, &source).unwrap(), vec!["distortion".to_string()]);
        assert_eq!(converted, material(&["forward"]));
        assert!(drop_template_only_stages(&mut converted, &source).unwrap().is_empty());
    }

    #[test]
    fn imported_project_retains_hud_key_without_losing_resource_namespace() {
        let occluder = named(vec![
            (
                "game_object_type",
                ConfigValue::String("lpv_occluder".into()),
            ),
            ("position", ConfigValue::Float3([88.238, 6.05, 118.91])),
            ("rotation", ConfigValue::Float3([0.; 3])),
            ("scale", ConfigValue::Float3([39.459, 11.679, 21.743])),
        ]);
        let mut objects = ConfigValue::Indexed(vec![occluder.clone()]);
        adapt_objects(&mut objects, &[], [0., 0.12, 0.], &[]).unwrap();
        for field in ["position", "rotation", "scale"] {
            assert_eq!(
                array(&objects).unwrap()[0].named(field),
                occluder.named(field)
            );
        }
        let collectors = (0..2)
            .map(|team| {
                named(vec![
                    (
                        "game_object_type",
                        ConfigValue::String("victory_items_container".into()),
                    ),
                    ("team", ConfigValue::Integer(team)),
                ])
            })
            .collect();
        let donor = named(vec![
            ("project_name", ConfigValue::String("level_02".into())),
            ("client_objects", ConfigValue::Indexed(Vec::new())),
            (
                "server_objects",
                named(vec![(
                    "victory_items_containers",
                    ConfigValue::Indexed(collectors),
                )]),
            ),
        ]);
        let map = Map {
            id: 165,
            level: "level_02".into(),
            weather: "rain".into(),
            environment_look: Default::default(),
            native_ambient_fill: false,
            ..Default::default()
        };
        let output = adapt_project(donor.clone(), &donor, &map, &[], [0., 0.12, 0.]).unwrap();
        assert_eq!(string(&output, "project_name"), Some("level_02"));
        assert_eq!(
            map.output_project(SourceBuild::V021d),
            "projects/v021d_level_02/rain_2/client_project"
        );
        assert_eq!(
            map.project_name(SourceBuild::V021d),
            "v021d_level_02/rain_2"
        );
    }
    #[test]
    fn objects_do_not_inherit_another_maps_gameplay_or_light_transform() {
        for (old, explicit, expected) in [
            (Some(2.0), None, 2.0),
            (None, None, 1.0),
            (Some(2.0), Some(3.0), 3.0),
        ] {
            let mut properties = named(vec![]);
            for (key, value) in [
                ("mie_fog_falloff", old),
                ("mie_fog_sun_color_falloff", explicit),
            ] {
                if let Some(value) = value {
                    properties.set_path(key, ConfigValue::Float(value)).unwrap();
                }
            }
            let mut project = named(vec![(
                "client_objects",
                ConfigValue::Indexed(vec![named(vec![
                    ("game_object_type", ConfigValue::String("environment".into())),
                    ("properties", properties),
                ])]),
            )]);
            assert_eq!(
                preserve_020_mie_falloff(&mut project).unwrap(),
                usize::from(explicit.is_none())
            );
            let env = &array(project.named("client_objects").unwrap()).unwrap()[0];
            assert_eq!(
                env.named("properties")
                    .unwrap()
                    .named("mie_fog_sun_color_falloff"),
                Some(&ConfigValue::Float(expected))
            );
        }
        for authored in [None, Some(false), Some(true)] {
            let mut properties = named(vec![]);
            if let Some(value) = authored {
                properties
                    .set_path("use_sky_clouds_lighting", ConfigValue::Boolean(value))
                    .unwrap();
            }
            let mut project = named(vec![(
                "client_objects",
                ConfigValue::Indexed(vec![named(vec![
                    ("game_object_type", ConfigValue::String("environment".into())),
                    ("properties", properties),
                ])]),
            )]);
            assert_eq!(
                preserve_020_cloud_lighting(&mut project).unwrap(),
                usize::from(authored.is_none())
            );
            let env = &array(project.named("client_objects").unwrap()).unwrap()[0];
            assert_eq!(
                env.named("properties")
                    .unwrap()
                    .named("use_sky_clouds_lighting"),
                Some(&ConfigValue::Boolean(authored.unwrap_or(false)))
            );
        }
        for kind in ["generic_anomaly_core", "damage_zone", "artefact_container"] {
            let donor = named(vec![
                ("game_object_type", ConfigValue::String(kind.into())),
                ("lib_name", ConfigValue::String(kind.into())),
                ("position", ConfigValue::Float3([1.0, 2.0, 3.0])),
            ]);
            let template = named(vec![
                ("game_object_type", ConfigValue::String(kind.into())),
                ("lib_name", ConfigValue::String(kind.into())),
                ("position", ConfigValue::Float3([4.0, 5.0, 6.0])),
                ("max_artefacts_count", ConfigValue::Integer(1)),
                ("artefacts_first_spawn_time_sec", ConfigValue::Integer(60)),
                ("artefacts_cooldown_time_sec", ConfigValue::Integer(30)),
                (
                    "artefact_containers",
                    ConfigValue::Indexed(vec![ConfigValue::String("native/other-zone".into())]),
                ),
                (
                    "idle_particle",
                    ConfigValue::String("native/other-particle".into()),
                ),
            ]);
            let mut expected = donor.clone();
            expected
                .set_path("is_temporary", ConfigValue::Boolean(false))
                .unwrap();
            let mut objects = ConfigValue::Indexed(vec![donor]);
            adapt_objects(&mut objects, &[template], [0., 0.12, 0.], &[]).unwrap();
            assert_eq!(objects, ConfigValue::Indexed(vec![expected]));
        }
        // Respawn rules absent from the source keep the loader defaults; an
        // authored (already converted) protection time is retained.
        let spawn_template = named(vec![
            ("game_object_type", ConfigValue::String("respawn_point".into())),
            ("lib_name", ConfigValue::String("respawn_point".into())),
            ("invulnerability_time", ConfigValue::Integer(6)),
            ("ally_check_radius", ConfigValue::Float(0.8)),
            ("enemy_check_radius", ConfigValue::Float(1.2)),
            ("layer", ConfigValue::String("default".into())),
        ]);
        for authored in [None, Some(2)] {
            let mut donor = named(vec![
                ("game_object_type", ConfigValue::String("respawn_point".into())),
                ("lib_name", ConfigValue::String("respawn_point".into())),
                ("team", ConfigValue::Integer(1)),
            ]);
            if let Some(seconds) = authored {
                donor
                    .set_path("invulnerability_time", ConfigValue::Integer(seconds))
                    .unwrap();
            }
            let mut objects = ConfigValue::Indexed(vec![donor]);
            adapt_objects(&mut objects, &[spawn_template.clone()], [0., 0.12, 0.], &[])
                .unwrap();
            let spawn = &array(&objects).unwrap()[0];
            assert_eq!(spawn.named("ally_check_radius"), None);
            assert_eq!(spawn.named("enemy_check_radius"), None);
            assert_eq!(
                spawn.named("invulnerability_time"),
                authored.map(ConfigValue::Integer).as_ref()
            );
            assert_eq!(
                spawn.named("layer"),
                Some(&ConfigValue::String("default".into()))
            );
        }
        let light = named(vec![
            ("game_object_type", ConfigValue::String("light".into())),
            ("lib_name", ConfigValue::String("spot_light".into())),
            ("position", ConfigValue::Float3([3., 4., 5.])),
        ]);
        let mut template = light.clone();
        template.set_path("offset", named(vec![])).unwrap();
        template
            .set_path(
                "offset.position",
                ConfigValue::Float3([0.01, -0.265, 0.002]),
            )
            .unwrap();
        template
            .set_path("offset.rotation", ConfigValue::Float3([0.; 3]))
            .unwrap();
        template
            .set_path("offset.scale", ConfigValue::Float3([1.; 3]))
            .unwrap();
        for authored_offset in [None, Some([0., 0.5, 0.])] {
            let mut donor = light.clone();
            if let Some(value) = authored_offset {
                donor.set_path("offset", named(vec![])).unwrap();
                donor
                    .set_path("offset.position", ConfigValue::Float3(value))
                    .unwrap();
            }
            let mut objects = ConfigValue::Indexed(vec![donor]);
            adapt_objects(&mut objects, &[template.clone()], [0., 0.12, 0.], &[]).unwrap();
            let result = &array(&objects).unwrap()[0];
            assert_eq!(result.named("position"), light.named("position"));
            assert_eq!(
                result.named("offset").unwrap().named("position"),
                Some(&ConfigValue::Float3(authored_offset.unwrap_or([0.; 3])))
            );
        }
    }
    #[test]
    fn new_particle_fields_do_not_replace_authored_properties() {
        let kind = "particle_action_random_velocity_type";
        let mut node = named(vec![
            ("particle_entity_type", ConfigValue::String(kind.into())),
            (
                "properties",
                named(vec![("Velocity", ConfigValue::Float(7.0))]),
            ),
        ]);
        let defaults = BTreeMap::from([
            (
                format!("{kind}/UseAnimatedMultiplier"),
                ConfigValue::Boolean(false),
            ),
            (format!("{kind}/AnimatedVelocityMultiplier"), named(vec![])),
        ]);
        assert!(adapt_particle(&mut node, &defaults).unwrap());
        let p = node.named("properties").unwrap();
        assert_eq!(p.named("Velocity"), Some(&ConfigValue::Float(7.0)));
        assert_eq!(
            p.named("UseAnimatedMultiplier"),
            Some(&ConfigValue::Boolean(false))
        );
        assert!(!adapt_particle(&mut node, &defaults).unwrap());
    }

    #[test]
    fn early_foliage_takes_reviewed_or_successor_class() {
        let settings = |surfaces: &[(&str, &str)]| {
            named(vec![(
                "game_material_settings",
                ConfigValue::Named(
                    surfaces
                        .iter()
                        .map(|(surface, material)| NamedValue {
                            name: (*surface).into(),
                            value: named(vec![
                                (
                                    "game_material_name",
                                    ConfigValue::String((*material).into()),
                                ),
                                ("game_material_id", ConfigValue::Integer(1)),
                            ]),
                        })
                        .collect(),
                ),
            )])
        };
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join("target");
        let native = |path: &str, surfaces: &[(&str, &str)]| {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let bytes = BinaryConfig {
                root: settings(surfaces),
            }
            .to_bytes()
            .unwrap();
            fs::write(file, bytes).unwrap();
        };
        native("models/bush.model/settings", &[("leaves", "foliage_deciduous")]);
        native("models/fir.model/settings", &[("leaves", "wood_tree")]);
        let db = temp.path().join("target.db");
        crate::archive::write_folder(&root, &db).unwrap();
        let mut target = ResourceDb::open(db).unwrap();
        let early = settings(&[("leaves", "foliage"), ("trunk", "wood_tree")]);
        let mut notes = Vec::new();
        // The target's own foliage class for the same model surface.
        let mut classify = |path: &str, reviewed: Option<&BTreeMap<String, String>>| {
            classify_early_game_materials(path, &early, &mut target, reviewed, &mut notes)
        };
        let bush = classify("models/bush.model/settings", None).unwrap();
        assert_eq!(
            bush,
            BTreeMap::from([("leaves".into(), "foliage_deciduous".into())])
        );
        // A non-foliage successor binding is not a class: fallback, recorded.
        assert!(classify("models/fir.model/settings", None).unwrap().is_empty());
        // A reviewed binding wins; one for an absent surface is rejected.
        let reviewed = BTreeMap::from([("leaves".into(), "foliage_coniferous".into())]);
        let poplar = classify("models/poplar.model/settings", Some(&reviewed)).unwrap();
        assert_eq!(poplar, reviewed);
        let wrong = BTreeMap::from([("bark".into(), "foliage_deciduous".into())]);
        assert!(classify("models/poplar.model/settings", Some(&wrong)).is_err());
        // Reviewed bindings apply to any surface (e.g. a footstep class).
        let walkable = BTreeMap::from([("trunk".into(), "grass".into())]);
        assert_eq!(
            classify("models/bush.model/settings", Some(&walkable)).unwrap(),
            BTreeMap::from([
                ("leaves".into(), "foliage_deciduous".into()),
                ("trunk".into(), "grass".into()),
            ])
        );
        drop(classify);
        // The fir fallback, then the unreviewed surface of the rejected call.
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn primitive_override_moves_only_audited_boxes() {
        let boxed = |z: f32| {
            named(vec![
                ("type", ConfigValue::Integer(1)),
                ("position", ConfigValue::Float3([22.5, 37.7, z])),
                ("rotation", ConfigValue::Float3([1.5707964, 0., 0.])),
                ("scale", ConfigValue::Float3([26.3, 1.76, 37.6])),
            ])
        };
        let root = named(vec![(
            "primitives",
            ConfigValue::Indexed(vec![boxed(10.), boxed(133.64)]),
        )]);
        let bytes = BinaryConfig { root: root.clone() }.to_bytes().unwrap();
        let transform = |z: f32, thickness: f32| PrimitiveTransform {
            position: [22.5, 37.7, z],
            rotation: [1.5707964, 0., 0.],
            scale: [26.3, thickness, 37.6],
        };
        let overrides = |hash: String, from_z: f32| PrimitiveOverrides {
            donor_primitives_sha256: hash,
            reason: "test".into(),
            primitives: vec![PrimitiveOverride {
                index: 1,
                from: transform(from_z, 1.76),
                to: transform(139.89, 1.57),
            }],
        };
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let mut moved = root.clone();
        apply_primitive_overrides(&mut moved, &bytes, &overrides(hash.clone(), 133.64))
            .unwrap();
        let primitives = array(moved.named("primitives").unwrap()).unwrap();
        assert_eq!(primitives[0], boxed(10.));
        assert_eq!(
            primitives[1].named("position"),
            Some(&ConfigValue::Float3([22.5, 37.7, 139.89]))
        );
        assert_eq!(
            primitives[1].named("scale"),
            Some(&ConfigValue::Float3([26.3, 1.57, 37.6]))
        );
        // A changed payload or a primitive that is not the audited one is rejected.
        let other = format!("{:x}", Sha256::digest(b"other"));
        let rejected = |o: PrimitiveOverrides| {
            apply_primitive_overrides(&mut root.clone(), &bytes, &o).is_err()
        };
        assert!(rejected(overrides(other, 133.64)));
        assert!(rejected(overrides(hash, 133.0)));
    }

    #[test]
    fn collision_successor_replaces_only_a_pinned_imported_directory() {
        let temp = tempfile::TempDir::new().unwrap();
        let pack = |name: &str, files: &[(&str, &[u8])]| {
            let root = temp.path().join(name);
            for (path, bytes) in files {
                let file = root.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, bytes).unwrap();
            }
            let db = temp.path().join(format!("{name}.db"));
            crate::archive::write_folder(&root, &db).unwrap();
            ResourceDb::open(db).unwrap()
        };
        let dir = "models/boiler.model/walker_collision";
        let primitives = format!("{dir}/exported_primitives");
        let mut donor = pack("donor", &[(&primitives, b"lying drums")]);
        let mut target = pack(
            "target",
            &[(&primitives, b"vertical tanks"), (&format!("{dir}/vertices"), b"mesh")],
        );
        let digest = |b: &[u8]| format!("{:x}", Sha256::digest(b));
        let pin = |donor_hash: String| {
            BTreeMap::from([(
                dir.to_owned(),
                CollisionSuccessor {
                    donor_primitives_sha256: donor_hash,
                    target_primitives_sha256: digest(b"vertical tanks"),
                    reason: "test".into(),
                },
            )])
        };
        let imported = BTreeSet::from([primitives.clone()]);
        let mut run = |successors: &BTreeMap<String, CollisionSuccessor>,
                       imported: &BTreeSet<String>,
                       out: &str| {
            let output = temp.path().join(out);
            let mut files = Vec::new();
            let result = emit_collision_successors(
                successors,
                imported,
                &mut donor,
                &mut target,
                SourceBuild::V011e,
                &output,
                &mut files,
                &mut BTreeMap::new(),
            );
            (result, files, output)
        };
        let (dirs, files, output) = run(&pin(digest(b"lying drums")), &imported, "ok");
        assert_eq!(dirs.unwrap(), vec![dir.to_owned()]);
        let mut written: Vec<_> = files.iter().map(|f| f.path.clone()).collect();
        written.sort();
        assert_eq!(
            written,
            [
                "models/ported/v011e/boiler.model/walker_collision/exported_primitives",
                "models/ported/v011e/boiler.model/walker_collision/vertices"
            ]
        );
        assert_eq!(
            fs::read(output.join("overlay").join(&written[0])).unwrap(),
            b"vertical tanks"
        );
        // A changed donor payload or a directory the map does not import is rejected.
        assert!(run(&pin(digest(b"other")), &imported, "changed").0.is_err());
        assert!(run(&pin(digest(b"lying drums")), &BTreeSet::new(), "unused").0.is_err());
    }

    #[test]
    fn collision_fallback_retains_scale_and_missing_geometry_needs_review() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join("input");
        let file = root.join("models/one.model/collision/vertices");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"geometry").unwrap();
        let dbpath = temp.path().join("source.db");
        crate::archive::write_folder(&root, &dbpath).unwrap();
        let db = ResourceDb::open(dbpath).unwrap();
        let make = |r: &str| named(vec![("lib_name", ConfigValue::String(r.into()))]);
        let project = || {
            named(vec![(
                "collision_objects",
                ConfigValue::Indexed(vec![
                    make("resources/models/one.model/walker_collision#[2][2][2]"),
                    make("resources/models/two.model/collision"),
                ]),
            )])
        };
        assert!(
            adapt_collisions(
                &mut project(),
                &db,
                &BTreeSet::new(),
                "map",
                &mut BTreeMap::new()
            )
            .is_err()
        );
        let mut p = project();
        let mut repairs = BTreeMap::new();
        adapt_collisions(
            &mut p,
            &db,
            &BTreeSet::from(["models/two.model/collision".into()]),
            "map",
            &mut repairs,
        )
        .unwrap();
        let objects = array(p.named("collision_objects").unwrap()).unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(
            string(&objects[0], "lib_name"),
            Some("resources/models/one.model/collision#[2][2][2]")
        );
        assert_eq!(repairs.len(), 2);
    }

    #[test]
    fn empty_collision_folder_is_omitted_not_replaced_by_the_other_kind() {
        // Retail 0.21d level/03/anomal_tree_0X_ (RLS Vostok and Mamayev
        // Kurgan), soviet_comp_01 and barrel_stove_01_fire: one kind is an
        // empty folder node, the other has a mesh. Each instance must keep
        // exactly the source's shape set: nothing for the empty kind. A
        // reference to a folder the donor lacks altogether still takes the
        // other kind, as before.
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join("input");
        for (model, full, empty) in [
            ("tree", "collision", Some("walker_collision")),
            ("comp", "walker_collision", Some("collision")),
            ("absent", "collision", None),
        ] {
            let file = root.join(format!("models/{model}.model/{full}/vertices"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"geometry").unwrap();
            if let Some(empty) = empty {
                fs::create_dir_all(root.join(format!("models/{model}.model/{empty}"))).unwrap();
            }
        }
        let dbpath = temp.path().join("source.db");
        crate::archive::write_folder(&root, &dbpath).unwrap();
        let db = ResourceDb::open(dbpath).unwrap();
        assert!(db.is_empty_folder("models/tree.model/walker_collision"));
        assert!(!db.contains("models/absent.model/walker_collision"));
        let make = |r: &str| named(vec![("lib_name", ConfigValue::String(r.into()))]);
        let mut project = named(vec![(
            "collision_objects",
            ConfigValue::Indexed(vec![
                make("resources/models/tree.model/collision"),
                make("resources/models/tree.model/walker_collision#[1.67][1.67][1.67]"),
                make("resources/models/comp.model/walker_collision"),
                make("resources/models/comp.model/collision"),
                make("resources/models/absent.model/walker_collision#[2][2][2]"),
            ]),
        )]);
        let mut repairs = BTreeMap::new();
        adapt_collisions(&mut project, &db, &BTreeSet::new(), "map", &mut repairs).unwrap();
        let kept: Vec<_> = array(project.named("collision_objects").unwrap())
            .unwrap()
            .iter()
            .map(|o| string(o, "lib_name").unwrap().to_owned())
            .collect();
        assert_eq!(
            kept,
            [
                "resources/models/tree.model/collision",
                "resources/models/comp.model/walker_collision",
                "resources/models/absent.model/collision#[2][2][2]",
            ]
        );
        assert_eq!(repairs.len(), 3);
        let omitted: Vec<_> = repairs
            .iter()
            .filter(|(_, v)| v.starts_with("omitted: empty"))
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(
            omitted,
            [
                "map -> resources/models/comp.model/collision",
                "map -> resources/models/tree.model/walker_collision#[1.67][1.67][1.67]",
            ]
        );
    }

    #[test]
    fn early_sound_stems_with_raw_options_come_from_the_donor() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join("input");
        for file in [
            "sounds/single/scapes/industrial_space.raw_options",
            "sounds/single/scapes/industrial_space.high.ogg",
            "sounds/single/scapes/industrial_space.high.rms",
            "sounds/single/weather/rain/rain.single_sound_options",
            "sounds/single/weather/rain/rain.high.ogg",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        }
        let dbpath = temp.path().join("donor.db");
        crate::archive::write_folder(&root, &dbpath).unwrap();
        let db = ResourceDb::open(dbpath).unwrap();
        for ext in ["raw_options", "high.ogg", "high.rms"] {
            assert!(early_sound_with_raw_options(
                &db,
                &format!("sounds/single/scapes/industrial_space.{ext}")
            ));
        }
        // Legacy options keep the scanner's native-companion policy.
        assert!(!early_sound_with_raw_options(
            &db,
            "sounds/single/weather/rain/rain.high.ogg"
        ));
        assert!(!early_sound_with_raw_options(
            &db,
            "sounds/single/weather/rain/rain.single_sound_options"
        ));
        assert!(!early_sound_with_raw_options(&db, "particles/x.particle"));
    }

    #[test]
    fn options_of_a_reencoded_bc2_texture_declare_dxt5() {
        let named = |name: &str, value| NamedValue { name: name.into(), value };
        let options = |format: &str| {
            BinaryConfig {
                root: ConfigValue::Named(vec![named(
                    "options",
                    ConfigValue::Named(vec![
                        named("srgb", ConfigValue::Integer(1)),
                        named("format", ConfigValue::String(format.into())),
                    ]),
                )]),
            }
            .to_bytes()
            .unwrap()
        };
        let mut dds = vec![0u8; 128];
        dds[84..88].copy_from_slice(b"DXT3");
        let fixed = options_for_reencoded_bc2(&options("DXT1a"), &dds).unwrap().unwrap();
        let root = BinaryConfig::parse(&fixed).unwrap().root;
        let options_node = root.named("options").unwrap();
        assert_eq!(options_node.named("format"), Some(&ConfigValue::String("DXT5".into())));
        assert_eq!(options_node.named("srgb"), Some(&ConfigValue::Integer(1)));
        assert!(options_for_reencoded_bc2(&options("DXT5"), &dds).unwrap().is_none());
        dds[84..88].copy_from_slice(b"DXT1");
        assert!(options_for_reencoded_bc2(&options("DXT1a"), &dds).unwrap().is_none());
    }

    #[test]
    fn a_collision_folder_whose_files_share_another_kinds_bytes_is_kept() {
        // Retail 0.21d stores level/03/anomal_tree_01_'s walker_collision as
        // the same bytes as its collision (one copy, two nodes), and
        // barrel_stove_01_fire's collision as its hq_collision's. Both kinds
        // are there: every instance keeps its own kind (an archive reader
        // that missed shared nodes made the walker instances bullet ones).
        use resources_db::write::{Stored, write_to};
        let files: BTreeMap<String, Vec<u8>> = [
            ("models/tree.model/collision/vertices", b"tree vertices".as_slice()),
            ("models/tree.model/collision/indices", b"tree indices"),
            ("models/tree.model/walker_collision/vertices", b"tree vertices"),
            ("models/tree.model/walker_collision/indices", b"tree indices"),
        ]
        .into_iter()
        .map(|(path, bytes)| (path.to_owned(), bytes.to_vec()))
        .collect();
        let table: BTreeMap<String, Stored> = files
            .iter()
            .map(|(path, bytes)| {
                let kind = if path.ends_with("vertices") { 1 } else { 2 };
                let stored = Stored {
                    size: u32::try_from(bytes.len()).unwrap(),
                    hash: resources_db::crc32(bytes),
                    share: Some(kind),
                };
                (path.clone(), stored)
            })
            .collect();
        let temp = tempfile::TempDir::new().unwrap();
        let dbpath = temp.path().join("source.db");
        let mut out = fs::File::create(&dbpath).unwrap();
        write_to(&mut out, &table, &BTreeSet::new(), |path| Ok(files[path].clone())).unwrap();
        drop(out);
        let db = ResourceDb::open(dbpath).unwrap();
        assert!(db.is_file("models/tree.model/walker_collision/vertices"));
        let references = [
            "resources/models/tree.model/collision",
            "resources/models/tree.model/walker_collision#[1.67][1.67][1.67]",
        ];
        let make = |r: &str| named(vec![("lib_name", ConfigValue::String(r.into()))]);
        let mut project = named(vec![(
            "collision_objects",
            ConfigValue::Indexed(references.iter().map(|r| make(r)).collect()),
        )]);
        let mut repairs = BTreeMap::new();
        adapt_collisions(&mut project, &db, &BTreeSet::new(), "map", &mut repairs).unwrap();
        let kept: Vec<_> = array(project.named("collision_objects").unwrap())
            .unwrap()
            .iter()
            .map(|o| string(o, "lib_name").unwrap().to_owned())
            .collect();
        assert_eq!(kept, references);
        assert!(repairs.is_empty(), "{repairs:?}");
    }

    #[test]
    fn visual_name_is_the_model_resource_not_an_instance_label() {
        let collector = |team| {
            named(vec![
                (
                    "game_object_type",
                    ConfigValue::String("victory_items_container".into()),
                ),
                ("team", ConfigValue::Integer(team)),
            ])
        };
        let donor = named(vec![
            ("project_name", ConfigValue::String("level_03".into())),
            ("client_objects", ConfigValue::Indexed(Vec::new())),
            (
                "server_objects",
                named(vec![(
                    "victory_items_containers",
                    ConfigValue::Indexed(vec![collector(0), collector(1)]),
                )]),
            ),
            (
                "render_visuals",
                ConfigValue::Indexed(vec![named(vec![(
                    "lib_name",
                    ConfigValue::String("level/03/ground".into()),
                )])]),
            ),
        ]);
        let map = Map {
            id: 166,
            level: "level_03".into(),
            weather: "day".into(),
            environment_look: Default::default(),
            native_ambient_fill: false,
            ..Default::default()
        };
        let converted = adapt_project(donor.clone(), &donor, &map, &[], [0., 0.12, 0.]).unwrap();
        let visual = &array(converted.named("render_visuals").unwrap()).unwrap()[0];
        assert_eq!(string(visual, "visual_name"), Some("level/03/ground"));
    }

    #[test]
    fn collision_and_vegetation_payloads_are_never_decoded_as_configs() {
        for p in [
            "models/a.model/collision/indices",
            "models/a.model/render/a/converted_model",
            "projects/a/vegetation/grass.veg",
        ] {
            assert!(!is_config_resource(p));
        }
        assert!(is_config_resource("models/a.model/settings"));
    }

    #[test]
    fn stale_geometry_references_are_pruned_without_reassigning_lods() {
        let list = |names: &[&str]| {
            ConfigValue::Indexed(
                names
                    .iter()
                    .map(|s| ConfigValue::String((*s).into()))
                    .collect(),
            )
        };
        let mut c = named(vec![
            (
                "material_settings",
                named(vec![
                    ("body", named(vec![])),
                    ("missing", named(vec![])),
                    ("distant", named(vec![])),
                ]),
            ),
            (
                "lod_hierrarchy",
                named(vec![
                    (
                        "LOD0",
                        named(vec![("surfaces", list(&["body", "missing"]))]),
                    ),
                    ("LOD2", named(vec![("surfaces", list(&["distant"]))])),
                ]),
            ),
        ]);
        let actual = BTreeSet::from(["body".into(), "distant".into()]);
        assert!(repair_settings(&mut c, &actual, &BTreeMap::new()).unwrap());
        let lod = c.named("lod_hierrarchy").unwrap();
        assert_eq!(
            lod.named("LOD0").unwrap().named("surfaces"),
            Some(&list(&["body"]))
        );
        assert_eq!(
            lod.named("LOD2").unwrap().named("surfaces"),
            Some(&list(&["distant"]))
        );
        let unknown = BTreeSet::from(["unreviewed".into()]);
        assert!(repair_settings(&mut c, &unknown, &BTreeMap::new()).is_err());
    }

    #[test]
    fn new_object_groups_are_empty_not_copied_from_template() {
        let mut donor = named(vec![(
            "old",
            ConfigValue::Indexed(vec![ConfigValue::Integer(7)]),
        )]);
        let target = named(vec![
            ("old", ConfigValue::Indexed(vec![ConfigValue::Integer(9)])),
            ("new", ConfigValue::Indexed(vec![ConfigValue::Integer(99)])),
        ]);
        fill_missing_empty_groups(&mut donor, &target);
        assert_eq!(donor.named("new"), Some(&ConfigValue::Indexed(Vec::new())));
        assert_eq!(
            donor.named("old"),
            Some(&ConfigValue::Indexed(vec![ConfigValue::Integer(7)]))
        );
    }
    #[test]
    fn a_replaced_type_needs_no_template() {
        // Retail 0.21d level_01 has a "light" (its sun) that native level_01
        // has no template for; under native_lighting the native's replaces it.
        let light = named(vec![("game_object_type", ConfigValue::String("light".into()))]);
        let mut objects = ConfigValue::Indexed(vec![light]);
        assert!(adapt_objects(&mut objects, &[], [0.; 3], &[]).is_err());
        adapt_objects(&mut objects, &[], [0.; 3], &LIGHTING_OBJECT_TYPES).unwrap();
    }
    #[test]
    fn battery_spawn_uses_its_own_transform() {
        let make = |x| {
            named(vec![
                (
                    "game_object_type",
                    ConfigValue::String("victory_item_spawner".into()),
                ),
                ("position", ConfigValue::Float3([x, 2., 3.])),
                ("rotation", ConfigValue::Float3([0., 1., 0.])),
            ])
        };
        let donor = make(10.);
        let mut template = make(999.);
        template
            .set_path(
                "spawned_item",
                named(vec![
                    ("position", ConfigValue::Float3([999.; 3])),
                    ("rotation", ConfigValue::Float3([0.; 3])),
                ]),
            )
            .unwrap();
        let mut objects = ConfigValue::Indexed(vec![donor]);
        adapt_objects(&mut objects, &[template.clone()], [0., 0.12, 0.], &[]).unwrap();
        let o = &array(&objects).unwrap()[0];
        assert_eq!(
            o.named("spawned_item").unwrap().named("position"),
            Some(&ConfigValue::Float3([10., 2.12, 3.]))
        );
        assert_eq!(
            o.named("position"),
            Some(&ConfigValue::Float3([10., 2., 3.]))
        );
        let once = objects.clone();
        adapt_objects(&mut objects, &[template], [0., 0.12, 0.], &[]).unwrap();
        assert_eq!(
            objects, once,
            "existing body origins must not receive a second offset"
        );
        // Native authored examples cover tilted and nearly inverted Euler bases.
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tools/day-map-objectives/native-battery-origin-contract-20261014.json"
        ))
        .unwrap();
        let options = named(vec![(
            "collision_geometries",
            ConfigValue::Indexed(vec![named(vec![(
                "position",
                ConfigValue::Float3([0., 0.12, 0.]),
            )])]),
        )]);
        let offset = battery_collision_offset(&options).unwrap();
        for row in fixture["native_spawners"].as_array().unwrap() {
            let xyz =
                |v: &serde_json::Value| std::array::from_fn(|i| v[i].as_f64().unwrap() as f32);
            let object = named(vec![
                ("position", ConfigValue::Float3(xyz(&row["position"]))),
                ("rotation", ConfigValue::Float3(xyz(&row["rotation"]))),
            ]);
            let result = battery_body_transform(&object, offset).unwrap();
            let ConfigValue::Float3(actual) = result.named("position").unwrap() else {
                panic!()
            };
            let expected: [f32; 3] = xyz(&row["spawned_item"]["position"]);
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| (a - b).abs() < 0.001)
            );
        }
    }

    #[test]
    fn the_two_map_release_names_its_maps_and_gives_each_its_own_number() {
        // Skhid revision 17: RLS Vostok and Mamayev Kurgan of 0.21d, by day,
        // numbered 10 and 11 (not the native 3 and 6), each named in all six
        // languages as "<the language's name> (v0.21)".
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("ports/survarium-021d-two-maps-to-026g.json");
        let m: Manifest = serde_json::from_reader(fs::File::open(path).unwrap()).unwrap();
        let summary: Vec<_> = m
            .maps
            .iter()
            .map(|map| {
                (
                    map.id,
                    map.level.as_str(),
                    map.weather.as_str(),
                    map.native_lighting,
                    map.map_id,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (166, "level_03", "day", true, Some(10)),
                (175, "level_06", "day", true, Some(11))
            ]
        );
        for map in &m.maps {
            let name = map.name.as_ref().unwrap();
            assert_eq!(name.key, format!("st_level_{}_name", map.map_id.unwrap()));
            for language in crate::localization_026::LANGUAGES {
                let text = name.text(language).unwrap();
                let place = text.strip_suffix(" (v0.21)").unwrap();
                assert!(!place.is_empty() && !place.contains("0.21"), "{text}");
            }
        }
        assert_eq!(m.maps[0].name.as_ref().unwrap().english, "Vostok Radar Station (v0.21)");
        assert_eq!(m.maps[1].name.as_ref().unwrap().english, "Mamayev Kurgan (v0.21)");
    }

    #[test]
    fn relocation_covers_render_collision_material_and_texture_references() {
        let paths = BTreeSet::from([
            "models/item/quest/container.model/settings".into(),
            "textures/a.dds".into(),
            "material_instances/a.material".into(),
        ]);
        let swaps = replacements(&paths, SourceBuild::V021d);
        for (before, after) in [
            ("item/quest/container", "ported/v021d/item/quest/container"),
            (
                "resources/models/item/quest/container.model/collision#[1,1,1]",
                "resources/models/ported/v021d/item/quest/container.model/collision#[1,1,1]",
            ),
            ("a", "ported/v021d/a"),
        ] {
            let mut v = ConfigValue::String(before.into());
            rewrite(&mut v, &swaps);
            assert_eq!(v, ConfigValue::String(after.into()));
        }
    }

    fn dm_map() -> Map {
        Map {
            id: 197,
            level: "level_03".into(),
            weather: "day".into(),
            mode: Some(4),
            donor_project: Some("soc_mp_pool".into()),
            deathmatch: Some(Deathmatch {
                source: "test".into(),
                respawns: vec![[1.0, 0.0, 2.0, 0.5], [3.0, 5.35, 4.0, -1.0]],
                teams: Vec::new(),
                dropped: BTreeMap::new(),
                adjusted: BTreeMap::new(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn own_hud_key_and_map_name_leave_native_entries_alone() {
        let mut map = dm_map();
        assert_eq!(map.hud_key(), "level_03");
        assert_eq!(map.map_name_id(), None);
        map.hud_key = Some("cs_mp_sport_center".into());
        map.map_name = Some("Sports Center".into());
        assert_eq!(map.hud_key(), "cs_mp_sport_center");
        assert_eq!(map.map_name_id().as_deref(), Some("st_cs_mp_sport_center_name"));
        assert!(NATIVE_HUD_KEYS.contains(&"level_03") && !NATIVE_HUD_KEYS.contains(&map.hud_key()));
        let native = || {
            named(vec![(
                "strings",
                named(vec![("st_level_03_name", ConfigValue::String("Vostok Radar Station".into()))]),
            )])
        };
        let mut table = native();
        let names = vec![(map.map_name_id().unwrap(), "Sports Center".to_owned())];
        add_map_names(&mut table, &names).unwrap();
        assert_eq!(
            table.named("strings").and_then(|s| s.named("st_level_03_name")),
            native().named("strings").and_then(|s| s.named("st_level_03_name"))
        );
        assert_eq!(
            string(table.named("strings").unwrap(), "st_cs_mp_sport_center_name"),
            Some("Sports Center")
        );
        // Loading screens follow the 26 native ones, in manifest order.
        let mut maps = vec![dm_map(), dm_map(), dm_map()];
        maps[1].id = 198;
        maps[2].id = 199;
        maps[0].loading_image = Some("a.jpg".into());
        maps[2].loading_image = Some("c.jpg".into());
        assert_eq!(loading_screen_id(&maps, 197), Some(26));
        assert_eq!(loading_screen_id(&maps, 198), None);
        assert_eq!(loading_screen_id(&maps, 199), Some(27));
        // Never overwrite an id the game already has.
        assert!(add_map_names(&mut table, &names).is_err());
        let clash = vec![("st_level_03_name".to_owned(), "x".to_owned())];
        assert!(add_map_names(&mut native(), &clash).is_err());
    }

    #[test]
    fn deathmatch_map_uses_the_native_mode_four_project_and_options() {
        let map = dm_map();
        assert_eq!(map.donor_project(SourceBuild::V010b), "projects/soc_mp_pool/client_project");
        assert_eq!(map.target_project(), "projects/level_03/day_4/client_project");
        assert_eq!(map.mode(), "level_03_day_4.options");
        assert_eq!(map.project_name(SourceBuild::V010b), "v010b_soc_mp_pool/day_4");
        assert_eq!(map.output_project(SourceBuild::V010b), "projects/v010b_soc_mp_pool/day_4/client_project");
        assert_eq!(map.variant(), "day_4");
        assert_eq!(map.ramp_model(SourceBuild::V010b), "models/ported/v010b/srp/soc_mp_pool_ramps.model");
        // The retail maps keep their established mode-2 names.
        let factory = Map { id: 180, level: "level_03".into(), weather: "day".into(), ..Default::default() };
        assert_eq!(factory.target_project(), "projects/level_03/day_2/client_project");
        assert_eq!(factory.mode(), "level_03_day_2.options");
        assert_eq!(factory.project_name(SourceBuild::V010b), "v010b_level_03/day_2");
        let manifest: Manifest = serde_json::from_str(
            r#"{"source_build": "0.10b", "donor_sha256": "a", "target_sha256": "b",
                "maps": [{"id": 197, "level": "level_03", "weather": "day", "mode": 4,
                          "donor_project": "soc_mp_pool", "height_ambient": true,
                          "deathmatch": {"source": "s", "respawns": [[0, 0, 0, 0]]},
                          "walker_ramps": [{"name": "r", "from": [0, 0, 0], "to": [4, 2, 0],
                                            "width": 1, "reason": "ladder"}]}]}"#,
        )
        .unwrap();
        assert!(manifest.maps[0].height_ambient && manifest.maps[0].walker_ramps.len() == 1);
    }

    #[test]
    fn deathmatch_points_serve_both_teams_with_native_rules_and_no_zones() {
        let template = named(vec![
            ("position", ConfigValue::Float3([70.0, 1.0, 12.0])),
            ("rotation", ConfigValue::Float3([3.1, 1.4, 3.1])),
            ("team", ConfigValue::Integer(1)),
            ("invulnerability_time", ConfigValue::Integer(6)),
            ("enemy_check_radius", ConfigValue::Float(1.2)),
            ("ally_zones", named(vec![])),
            ("enemy_zones", named(vec![])),
            ("name", ConfigValue::String("respawn_point(13)".into())),
        ]);
        let target = named(vec![(
            "server_objects",
            named(vec![("respawn_points", ConfigValue::Indexed(vec![template]))]),
        )]);
        let map = dm_map();
        let mut notes = Vec::new();
        let groups =
            early::deathmatch_groups(map.deathmatch.as_ref().unwrap(), &target, "p", &mut notes).unwrap();
        let ConfigValue::Named(fields) = &groups else { panic!() };
        assert_eq!(fields.len(), 1, "only respawn points survive");
        let points = array(groups.named("respawn_points").unwrap()).unwrap();
        assert_eq!(points.len(), 4);
        let teams: Vec<_> = points.iter().map(|p| p.named("team").cloned()).collect();
        assert_eq!(
            teams,
            [0, 0, 1, 1].map(|t| Some(ConfigValue::Integer(t))).to_vec()
        );
        assert_eq!(points[1].named("position"), Some(&ConfigValue::Float3([3.0, 5.35, 4.0])));
        assert_eq!(points[1].named("rotation"), Some(&ConfigValue::Float3([0.0, -1.0, 0.0])));
        assert_eq!(points[3].named("invulnerability_time"), Some(&ConfigValue::Integer(6)));
        assert!(points.iter().all(|p| p.named("ally_zones").is_none() && p.named("enemy_zones").is_none()));
        // Mode 4 validation: both teams, and no battery objectives anywhere.
        let project = named(vec![
            ("client_objects", ConfigValue::Indexed(vec![])),
            ("server_objects", groups.clone()),
        ]);
        validate_deathmatch(&project).unwrap();
        let mut with_collector = project.clone();
        with_collector
            .set_path(
                "server_objects.victory_items_containers",
                ConfigValue::Indexed(vec![named(vec![])]),
            )
            .unwrap();
        assert!(validate_deathmatch(&with_collector).is_err());
    }

    #[test]
    fn ladder_ramp_slab_top_runs_through_both_landings() {
        let check = |from: [f32; 3], to: [f32; 3]| {
            let ramp = WalkerRamp { name: "r".into(), from, to, width: 1.0, reason: String::new(), planks: true };
            let (rotation, half, centre) = ramp_box(&ramp).unwrap();
            let r = primitive_rotation(rotation);
            // Local x points from `from` to `to`; local y is the up-facing normal.
            let d: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            for i in 0..3 {
                assert!((r[0][i] - d[i] / len).abs() < 1e-5, "{from:?}->{to:?} axis {i}");
            }
            assert!(r[1][1] > 0.5 && r[2][1].abs() < 1e-5, "normal up, width level");
            // Top face centre (centre + normal * half thickness) is the midpoint.
            for i in 0..3 {
                let top = centre[i] + r[1][i] * half[1];
                assert!((top - (from[i] + to[i]) * 0.5).abs() < 1e-5);
            }
            assert!((half[0] - (len * 0.5 + RAMP_OVERLAP)).abs() < 1e-5 && half[2] == 0.5);
        };
        check([16.0, -2.93, -39.0], [11.97, 0.0, -39.0]);
        check([18.2, 0.0, -31.75], [25.64, 5.35, -31.75]);
        check([21.0, 16.4, 8.0], [21.0, 19.0, 3.5]);
        check([0.0, 0.0, 0.0], [3.0, 1.5, 3.0]);
        let steep = WalkerRamp { name: "s".into(), from: [0.0; 3], to: [1.0, 2.0, 0.0], width: 1.0, reason: String::new(), planks: false };
        assert!(ramp_box(&steep).is_err());
    }

    #[test]
    fn planks_lie_on_the_ramp_side_by_side_and_cover_its_length() {
        let ramp = WalkerRamp {
            name: "pool_exit".into(),
            from: [16.0, -2.93, -39.0],
            to: [11.97, 0.0, -39.0],
            width: 1.0,
            reason: String::new(),
            planks: true,
        };
        let (rotation, _, _) = ramp_box(&ramp).unwrap();
        let r = primitive_rotation(rotation);
        let length = 4.99_f32;
        let planks = plank_strip(&ramp.name, ramp.from, r[0], r[1], length + 0.25, 3);
        assert_eq!(planks.len(), 3 * 3, "three lanes of three 2 m boards");
        for (position, euler, scale) in &planks {
            let p = primitive_rotation(*euler);
            // Each board's long axis stays within 2 degrees of the ramp and its
            // face normal is the ramp normal; it rests on (just above) the slab top.
            let along: f32 = (0..3).map(|i| p[1][i] * r[0][i]).sum();
            assert!(along > 0.999, "{along}");
            let up: f32 = (0..3).map(|i| p[2][i] * r[1][i]).sum();
            assert!(up > 0.9999);
            let height: f32 = (0..3).map(|i| (position[i] - ramp.from[i]) * r[1][i]).sum();
            assert!((0.0..0.06).contains(&height), "{height}");
            assert_eq!(*scale, [1.0, 1.0, 1.0]);
        }
        // Lanes spread across the width, not on top of each other.
        let lateral: Vec<f32> = planks
            .iter()
            .step_by(3)
            .map(|(p, _, _)| (0..3).map(|i| (p[i] - ramp.from[i]) * r[2][i]).sum())
            .collect();
        assert!((lateral[2] - lateral[0]).abs() > 0.5);
        // Deterministic.
        assert_eq!(plank_strip(&ramp.name, ramp.from, r[0], r[1], length + 0.25, 3), planks);
        // A short cover is one stretched board per lane.
        let lid = plank_strip("lid", [0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1.9, 7);
        assert_eq!(lid.len(), 7);
        assert!((lid[0].2[1] - 0.95).abs() < 1e-6);
    }
}
