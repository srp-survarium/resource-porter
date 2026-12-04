// SPDX-License-Identifier: GPL-3.0-or-later
//! Bring a map of a later build (0.69d0, 2022) down to 0.26g.
//!
//! 0.69d ships its resources as 76 patch volumes (see `ResourceDb` split sets)
//! with 16-byte config records (see `binary_config`). Static geometry keeps the
//! 0.26 vertex layout except for the tangent basis; materials use a
//! metalness/smoothness effect that 0.26 has no shader for, and the scene uses
//! object types and photometric lighting 0.26 does not know.
//!
//! The conversion is template-first: every emitted scene object and material
//! starts from a native 0.26 one and takes only values whose meaning is the
//! same in both builds. Native shader permutations therefore never change.
//! What has no 0.26 equivalent keeps the native look of the template map.
use super::{BinaryConfig, ConfigValue, NamedValue, Record, ResourceDb, SourceBuild, Map};
use super::{array, check_hash, emit, string};
use super::lighting::{DonorLight, DonorProbe, LightEffect, LightScale, NativeLight, Shape, Volume};
use crate::ambient_facing::Facing;
use super::surface::Gloss;
use crate::manifest::BuiltFile;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};

const DICTIONARY: &str = "gameplay/db_static_dictionaries";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub source_build: SourceBuild,
    /// `archive::split_fingerprint` of the donor volume list.
    pub donor_fingerprint: String,
    pub target_sha256: String,
    /// What is ported: a map (`map`) or a lobby scene (`lobby`); exactly one
    /// (`Manifest::port`).
    #[serde(default)]
    pub map: Option<MapSpec>,
    #[serde(default)]
    pub lobby: Option<LobbySpec>,
    /// Where imported resources go, under each family (`models/<it>/...`);
    /// default `ported/<build prefix>`. Ports of one build that may ship side
    /// by side take their own, so no file of one overwrites another's.
    #[serde(default)]
    pub namespace: Option<String>,
    /// 0.69d-only game materials (collision surfaces) -> the 0.26 material
    /// that behaves the same for bullets and footsteps.
    pub game_material_names: BTreeMap<String, String>,
    /// 0.26 template material per converted-material category.
    pub material_templates: BTreeMap<String, String>,
    /// A factor from the donor's gloss values to 0.26's `t_roughness` channel
    /// (which the g-buffer pass reads as gloss), in place of the build's own
    /// rule (`ConversionManifest::gloss`): the ports made before the rule
    /// keep the factor they were fitted with.
    #[serde(default)]
    pub roughness_scale: Option<f32>,
    /// Models never taken from 0.26 even when an equivalent ships there.
    #[serde(default)]
    pub force_donor_models: BTreeSet<String>,
    /// Donor materials drawn with a native 0.26 material as it is, by donor
    /// name (a material whose category's template would draw it wrongly:
    /// 0.69d's window panes made of a still-water material).
    #[serde(default)]
    pub native_materials: BTreeMap<String, String>,
    /// 0.69d's water drawn with 0.69d's look (`donor_water_look`) on 0.26's
    /// water material of the same name (or the category's template), where
    /// the map is lit by the donor's sun: its colour, depth and the map-wide
    /// probe's reflection. Off, a native water of the same name is drawn as
    /// it is (the ports made before the rule: Rudnya, Vostok).
    #[serde(default)]
    pub donor_water: bool,
    /// G-stage constants set on converted materials whose donor name starts
    /// with `prefix` (every matching rule applies, in order), where the
    /// template has the field: e.g. the ground's Fresnel, which 0.26's own
    /// ground materials keep at 0.
    #[serde(default)]
    pub material_constants: Vec<MaterialConstants>,
    /// Native particles that stand in for 0.69d particles, by donor name.
    #[serde(default)]
    pub particle_replacements: BTreeMap<String, String>,
    /// Halve every imported texture larger than this many texels on a side.
    #[serde(default)]
    pub max_texture_size: Option<u32>,
    /// Tighter limits for texture names ending with a suffix (e.g. `_smap`,
    /// smoothness maps 0.26 only samples as a low-range gloss channel).
    #[serde(default)]
    pub texture_limits: BTreeMap<String, u32>,
    /// Donor textures whose 0.26 namesake is the same image
    /// (`native_same_image`) are drawn from 0.26's file, not imported: 0.69d
    /// re-encoded most of the textures it kept from 0.26.
    #[serde(default)]
    pub reuse_native_textures: bool,
    /// Distance LOD switching (0.26 type 0: LOD0 below the first distance,
    /// LOD1 below the second, LOD2 below the third) for imported models with
    /// LODs. 0.69d authors most of them for projected size, which keeps big
    /// structures at full detail across the map. Without it they keep the
    /// donor's switching and merge only with models alike.
    #[serde(default)]
    pub lod_distances: Option<[f32; 3]>,
    /// Model-name prefixes of regular-grid terrain whose render mesh keeps
    /// every second grid line (collision is unchanged).
    #[serde(default)]
    pub decimate_terrain: Vec<String>,
    /// Mesh simplification of imported far LODs (meshoptimizer, error-bounded).
    #[serde(default)]
    pub simplify: Option<Simplify>,
    /// Native ambient emitters (`object_sound`) borrowed from another native
    /// map: 0.69d's sound environments have no 0.26 counterpart.
    #[serde(default)]
    pub ambient_sounds: Option<AmbientSounds>,
    /// Static batching: render instances of one imported model within a
    /// square cell of this size (metres) become one render-only model with
    /// the instance transforms baked in (one draw per surface instead of one
    /// per instance). Collision instances are unchanged.
    #[serde(default)]
    pub batch_cell: Option<f32>,
    /// Material clusters: the imported render instances of a square cell
    /// become one render-only model with one surface per material and LOD.
    /// 0.26 picks a model's LOD by the distance to its bounding-box centre,
    /// so the cluster switches `max distance from its centre to a member's`
    /// later than `lod_distances`: no member is drawn coarser than alone.
    #[serde(default)]
    pub material_clusters: Option<MaterialClusters>,
    /// Render instances of imported models whose LOD0 equals another's up to
    /// a translation draw that one, moved (memory for repeated structures).
    #[serde(default)]
    pub dedup_translated_copies: bool,
    /// Imported models draw LOD0 where they would draw LOD1, and LOD1
    /// geometry is not imported: it is a third of the static geometry, which
    /// 0.26 keeps in an 88 MB vertex pool ("No enough memory in vertices
    /// pool" beyond it).
    #[serde(default)]
    pub lod1_shares_lod0: bool,
    /// Terrain render meshes (`decimate_terrain`) simplified with their open
    /// borders locked, so neighbouring tiles stay sealed whatever each one
    /// sheds; collision is unchanged. Without it grid tiles keep every second
    /// grid line.
    #[serde(default)]
    pub terrain_simplify: Option<TerrainSimplify>,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialClusters {
    /// Cell size (metres, x and z).
    pub cell: f32,
    /// Instances of larger models (bounding radius with instance scale,
    /// metres) merge only with models alike.
    pub max_member_radius: f32,
    /// Cell size for clusters of models alike (same LOD switching, same
    /// material set; copies of one model or e.g. native trees sharing one
    /// material), formed first. Foliage, grass (whose shading may depend on
    /// the instance), native models and models above `max_member_radius`
    /// only ever merge this way.
    pub model_cell: f32,
    /// Models whose render geometry (all LODs, bytes) exceeds this stay
    /// instanced: baking copies of heavy models multiplies their memory
    /// (0.26 maps load 25-54 MiB of static geometry).
    pub max_member_bytes: usize,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainSimplify {
    /// Target triangle ratio.
    pub ratio: f32,
    /// Relative error bound (fraction of the tile extent).
    pub max_error: f32,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AmbientSounds {
    pub project: String,
    /// `full_name` or `sound_name` prefixes of the emitters to copy.
    pub include: Vec<String>,
    /// Added to every copied position (the two maps' ground heights differ).
    pub offset: [f32; 3],
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Simplify {
    /// Target index-count ratio of authored LOD1 / LOD2 surfaces.
    pub lod1_ratio: f32,
    pub lod2_ratio: f32,
    /// Surfaces with fewer triangles stay as they are.
    pub min_triangles: usize,
    /// Relative error bound (fraction of the mesh extent).
    pub max_error: f32,
    /// Error bound of LOD2 surfaces (drawn beyond the second LOD distance),
    /// when looser than `max_error`.
    #[serde(default)]
    pub lod2_max_error: Option<f32>,
    /// LOD2 surfaces may collapse across UV and normal seams and drop small
    /// disconnected parts (meshoptimizer `Permissive | Prune`): far geometry
    /// is otherwise held at its seams.
    #[serde(default)]
    pub lod2_permissive: bool,
    /// The same for LOD1 surfaces (drawn from the first LOD distance on).
    #[serde(default)]
    pub lod1_permissive: bool,
    /// Keep every open edge of LOD0 and LOD-less surfaces in place
    /// (meshoptimizer `LockBorder`): models
    /// meet other models and the terrain along open edges (cave mouths,
    /// walls on the ground), and a moved edge opens a crack the sky shows
    /// through.
    #[serde(default)]
    pub lock_borders: bool,
    /// Target ratio for LOD0 and LOD-less surfaces (None: kept as authored).
    #[serde(default)]
    pub lod0_ratio: Option<f32>,
    /// Their error bound (fraction of the mesh extent); default `max_error`.
    #[serde(default)]
    pub lod0_max_error: Option<f32>,
    /// Their size threshold; default `min_triangles`.
    #[serde(default)]
    pub lod0_min_triangles: Option<usize>,
    /// Models without LODs whose LOD0 exceeds this many triangles get
    /// generated LOD1/LOD2 surfaces at the two ratios.
    pub generate_above: usize,
}

impl Simplify {
    fn options(&self, lod: usize) -> meshopt::SimplifyOptions {
        let mut options = if (lod >= 2 && self.lod2_permissive) || (lod == 1 && self.lod1_permissive) {
            meshopt::SimplifyOptions::Permissive | meshopt::SimplifyOptions::Prune
        } else {
            meshopt::SimplifyOptions::None
        };
        // Near geometry only: far LODs (beyond the second distance) would
        // keep most of their triangles at their seams.
        if self.lock_borders && lod == 0 {
            options |= meshopt::SimplifyOptions::LockBorder;
        }
        options
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialConstants {
    pub prefix: String,
    pub g_stage: BTreeMap<String, f32>,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    pub id: u16,
    /// HUD key; 0.26 has no minimap for it.
    pub level: String,
    pub donor_project: String,
    /// Native project the scene schema, environment and global probe come from.
    pub template_project: String,
    /// Native mode options to clone (its `mode.mode` selects the rules).
    pub template_mode: String,
    /// Output project directory under `projects/`.
    pub output_project: String,
    pub mode_name: String,
    /// Centre and radius of the map-wide sphere probe 0.26 lights the open
    /// ground with (0.69d has none: its outdoor probes are boxes), where the
    /// template's own map-wide sphere does not fit (a template of another
    /// map: Duga on Vostok's).
    #[serde(default)]
    pub global_probe_position: Option<[f32; 3]>,
    #[serde(default)]
    pub global_probe_radius: Option<f32>,
    /// What the probes draw.
    pub probes: MapProbes,
    /// Native environment properties set over the template's, by name
    /// (`properties.<name>`): 0.26 values tuned to the donor's frames where
    /// the two builds' models differ (its turbid sky).
    #[serde(default)]
    pub environment: BTreeMap<String, f32>,
    /// Which donor respawn folder supplies the spawns (TDM).
    pub spawn_folder: String,
    /// Donor mode options whose `ui.map_name` names the map.
    pub donor_mode: String,
    /// `mode.ui.loading_screen_id`: the lobby_menu.swf slot that shows the
    /// donor's loading screen (filled by the UI bundle).
    #[serde(default)]
    pub loading_screen_id: Option<u8>,
    /// `mode.match_making_params.map_id`, the level number the lobby keys
    /// names, room tiles and play counts by; default the template's. A port
    /// of a map 0.26 already has (0.69d Rudnya over level_01) takes its own.
    #[serde(default)]
    pub level_id: Option<u8>,
    /// `mode.ui.map_name`: a key the target's dictionaries already have (the
    /// server's content adds it), instead of the donor's key with its texts
    /// copied in. For a map whose donor key 0.26 uses for another map.
    #[serde(default)]
    pub map_name: Option<String>,
    /// Native objects every mode of the port carries, taken from a native
    /// project as they are (the two maps share coordinates): native Rudnya's
    /// swamp anomaly and its artefact spawners.
    #[serde(default)]
    pub native_objects: Option<NativeObjects>,
    /// More modes of the map, each the ported scene with a native mode's
    /// layout ([`ModeSpec`]).
    #[serde(default)]
    pub modes: Vec<ModeSpec>,
    /// Published resources.db patches (sha256, in mount order) mounted over
    /// the target to read the modes' native projects and options: a mode the
    /// stock database lacks (skhid's Research) comes from one.
    #[serde(default)]
    pub published_patches: Vec<String>,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeObjects {
    pub project: String,
    /// `full_name` prefixes of the client objects to copy.
    pub include: Vec<String>,
}

/// A mode beside the port's own: the ported scene, plus what a native mode
/// project of the same map has over the native template project (its props
/// in every top-level array, by model and position; its client objects, by
/// `full_name`), with that mode project's server objects (spawns, battery
/// chargers, containers, stations) and its options.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeSpec {
    /// `maps_dict` id.
    pub id: u16,
    pub native_project: String,
    pub native_mode: String,
    pub output_project: String,
    pub mode_name: String,
    /// Native props left out: they do not fit the ported geometry.
    #[serde(default)]
    pub drop: Vec<PlacedModel>,
    /// Native client objects left out with them, by `full_name`.
    #[serde(default)]
    pub drop_objects: Vec<NamedObject>,
    /// Native objects moved to fit the ported geometry, by `full_name`.
    #[serde(default)]
    pub moves: Vec<Move>,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlacedModel {
    /// The entry's `lib_name`.
    pub model: String,
    pub position: [f32; 3],
    pub why: String,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedObject {
    pub full_name: String,
    pub why: String,
}

/// An object's `position` and its world-space parts' (`spawned_item`,
/// `visual_geometry`) shifted by `by`.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub full_name: String,
    pub by: [f32; 3],
    pub why: String,
}

/// A lobby scene: the project the lobby menu loads behind the character (0.26
/// loads `lobby_scene/day`; another worker picks among these). It is a client
/// project only: no server project, mode or registration. The donor's
/// character stands where 0.26's does (the origin, facing -z: both builds'
/// `gameplay/lobby_menu.options` put `local_player` at (0, 0, 0), rotation
/// 180), so the scene keeps the donor's coordinates.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct LobbySpec {
    /// The donor's lobby project.
    pub donor_project: String,
    /// The native lobby whose objects are the templates (environment, probes,
    /// lights), and whose ambient lights' median the donor's are scaled to.
    pub template_project: String,
    /// Output project directory under `projects/` (`lobby_scene/<name>`).
    pub output_project: String,
    /// Folder under the level's `vegetation/` for this lobby's instance
    /// files: every lobby is in `projects/lobby_scene/`, and the donors name
    /// theirs alike (`vegetation/green.veg`).
    pub vegetation_folder: String,
    /// How the donor's environment probes are drawn.
    pub probes: LobbyProbes,
    /// Donor model-name prefixes whose instances are left out (a seasonal
    /// event's dressing).
    #[serde(default)]
    pub exclude_models: Vec<String>,
    /// Where a weapon's middle floats in its upgrade window (skhid-srp's
    /// client patch 45 reads the project's `srp_lobby.weapon`): in the clear
    /// above a table.
    pub weapon: [f32; 3],
    /// The camera's yaw there, in the 0.26 lobby camera's convention
    /// (forward = (-sin yaw, 0, cos yaw)): `atan2(-dx, dz)` of the direction
    /// it looks along (`srp_lobby.weapon_view`).
    pub weapon_view: f32,
    /// Invisible walls for the lobby camera: its distance (1.5..4.6 m) is
    /// cut by a ray against the project's static collision, so a wall whose
    /// collision has an opening (a window, a doorway) lets the eye out of a
    /// small room. Each is a box of 0.26's unit primitive
    /// (`editor/walker_collision`) scaled to these half extents.
    #[serde(default)]
    pub camera_walls: Vec<CameraWall>,
    /// 0.26's own models placed in the lobby (a workbench under the
    /// weapon's spot), with their collision.
    #[serde(default)]
    pub native_props: Vec<NativeProp>,
    /// 0.26's own models drawn outside the room (the view through its
    /// windows): no collision, so the lobby camera's ray never meets them.
    #[serde(default)]
    pub native_scenery: Vec<NativeScenery>,
    /// Donor models whose instances are turned to this rotation (x, y, z
    /// radians) in place of the donor's: a prop 0.69d's fixed camera only
    /// saw one way, which the 0.26 lobby camera's orbit shows the wrong way
    /// round (the camp's double door, its leaves facing out of the room).
    #[serde(default)]
    pub instance_rotations: BTreeMap<String, [f32; 3]>,
    /// The room's windows as lights (a donor-lit lobby): the daylight each
    /// opening lets in, as a shadowed spot light outside it (`WindowLight`).
    #[serde(default)]
    pub window_lights: Vec<WindowLight>,
    /// The scene's ambient occlusion where the donor's environment has none
    /// of its own fields: (0.69d's ssao_intensity, ssao_radius).
    #[serde(default)]
    pub ambient_occlusion: Option<[f32; 2]>,
    /// The room's light between its surfaces (`Indirect`), in place of the
    /// donor probes' own level.
    #[serde(default)]
    pub indirect: Option<Indirect>,
    /// The exposure the scene is lit for, in place of the donor's
    /// (max_auto_exposure_value): one EV lower doubles every light.
    #[serde(default)]
    pub exposure_ev: Option<f32>,
    /// The template's own exposure, tone curve and post-process (0.26g's eye
    /// adaptation and curve, its bloom, god rays and blue shift, no grading
    /// table) in place of 0.69d's fixed exposure profile and curve.
    #[serde(default)]
    pub native_tone: bool,
    /// The donor's painted fills inside the room (its adding ambient lights and
    /// the ones that brighten the probe light under them) left out: they stood in
    /// for the daylight the window lights and the bounce now give. Its darkening
    /// ones (contact shadows) stay.
    #[serde(default)]
    pub drop_painted_fills: bool,
    /// The donor's folder of painted room light (its fills and the darkening
    /// strips that balanced them along the window walls), left out whole with
    /// `drop_painted_fills`; the contact shadows under things are elsewhere.
    #[serde(default)]
    pub painted_folder: Option<String>,
    /// The outside's light compressed toward the room's (`Exterior`).
    #[serde(default)]
    pub exterior: Option<Exterior>,
    /// Environment fields set after the conversion, by eye against the
    /// donor's screenshots (0.26 has no 0.69d exposure or tone curve):
    /// numbers become floats, 3 or 4 numbers a vector.
    #[serde(default)]
    pub environment_overrides: BTreeMap<String, serde_json::Value>,
    /// Surfaces that glow (0.69d lights a lamp's glass from the bulb inside;
    /// 0.26 draws it with the material's emission): the surface gets a copy
    /// of its converted material, `<material>_glow`, emitting its albedo.
    #[serde(default)]
    pub glowing_surfaces: Vec<GlowingSurface>,
    /// Parts of donor models' surfaces left out.
    #[serde(default)]
    pub removed_parts: Vec<RemovedPart>,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct GlowingSurface {
    /// The donor model (`props/electric/lustra_patina`).
    pub model: String,
    /// Its render surface.
    pub surface: String,
    /// The donor material the surface has.
    pub material: String,
    /// Emission colour and multiplier (0.26's bulb, props/light/lamp_lights_light: 8.4).
    pub colour: [f32; 3],
    pub multiplier: f32,
    /// Only the surface's triangles within `radius` (model space) of these
    /// points glow (the shades with a bulb behind them): they become a
    /// surface of their own, `srp_glow_<surface>`; the rest keep the plain
    /// material. Empty: the whole surface glows.
    #[serde(default)]
    pub near: Vec<[f32; 3]>,
    #[serde(default)]
    pub radius: f32,
}

/// The light a room's surfaces pass between them, by the split-flux rule of
/// interior lighting: the flux its windows let in, `sum(pi L A)`, reflected
/// with the room's mean reflectance `rho` over and over, gives every surface
/// `E = Phi rho / (S (1 - rho))` (`S` the room's surface, the box of `room`).
/// The named interior probes keep their shape (the SH's direction, the
/// donor's) and take that level: a white surface lit by them alone sends
/// `E / pi` back, so the windows' direct light, shadowed, carries the room.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Indirect {
    /// The probe whose box is the room.
    pub room: String,
    /// The probes that light the room's interior.
    pub probes: Vec<String>,
    pub reflectance: f32,
    /// The room's mean albedo per channel (linear, its surfaces' diffuse
    /// textures weighted by their area): the bounce takes `rho_c / (1 - rho_c)`
    /// in each channel, so a yellow room's light between its walls is warm.
    /// None: `reflectance` in every channel, the donor probes' own colour.
    #[serde(default)]
    pub albedo: Option<[f32; 3]>,
    /// The room's surface (m^2), in place of its probe box's.
    #[serde(default)]
    pub surface: Option<f32>,
}

/// The outside of a room lit for its inside. Daylight outside is about 100
/// times the light inside a room (the sun and sky on a horizontal surface
/// against the room's mean irradiance, `Indirect`'s flux over the room's
/// surface and its bounce); a view out of the window at the room's exposure is
/// white. The sun, the sky (0.26g's follows the sun's intensity) and the named
/// outdoor probes and ambient lights take `k = 2^stops E_room / E_out`, so the
/// sunlit outside sits `stops` above the room's mean. The window lights keep
/// the uncompressed outdoor luminance (they are worked out before).
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exterior {
    pub stops: f32,
    /// The outdoor probes (the map-wide sphere, a copy of the largest, is `env_and_lights/probes/global`).
    pub probes: Vec<String>,
    /// Ambient lights whose full name starts so are outdoor ones.
    pub lights: String,
    /// The outdoor probes' diffuse light toward its luminance by this much (1:
    /// the donor's blue sky light; the Room's earlier look had 0.15, under its
    /// warm sun).
    #[serde(default = "one")]
    pub saturation: f32,
}

fn one() -> f32 {
    1.0
}

/// A window of a donor-lit lobby as a light. 0.69d lit its rooms by probes and
/// painted ambient lights only, so the daylight through an opening reached a
/// room as its probe's soft, shadowless light. Here each opening is also a
/// light: a spot outside it, aimed in, casting shadows (the frame, the sill,
/// the furniture and the people in the room), its luminous intensity the
/// opening's area times the luminance it looks out on (the probe outside it,
/// that probe's irradiance over pi facing out), in the scene's scale.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowLight {
    pub name: String,
    /// The opening's centre (its pane).
    pub centre: [f32; 3],
    /// Out of the room: +x, -x, +z or -z.
    pub outward: [f32; 3],
    /// Width and height of the opening (m).
    pub size: [f32; 2],
    /// How far below the horizontal the light falls into the room (degrees):
    /// the sky it sees is above the horizon.
    pub tilt: f32,
    /// Where its light ends (m).
    pub range: f32,
    /// The donor probe that holds what the opening looks out on (the outdoor
    /// one: the small probes in the window recesses carry an artist's boost).
    pub probe: String,
}

/// Parts of a donor model's surfaces left out: the triangles whose centre
/// lies within `radius` (model space) of a point (the camp door's hinge
/// knuckles, which show on the jamb from the room).
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RemovedPart {
    pub model: String,
    pub surfaces: Vec<String>,
    pub near: Vec<[f32; 3]>,
    pub radius: f32,
}

/// The glowing part of a surface: its triangles whose centre lies within
/// `radius` of a point, and the rest (both with the whole vertex buffer).
fn split_mesh(bytes: &[u8], near: &[[f32; 3]], radius: f32) -> Result<(Vec<u8>, Vec<u8>)> {
    let s = stride(bytes).context("not a static mesh")?;
    let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
    let size = u(4);
    let at = 8 + size;
    ensure!(u(at) == 4, "expected index chunk");
    let n = u(at + 8);
    let index = |k: usize| u16::from_le_bytes([bytes[at + 12 + 2 * k], bytes[at + 13 + 2 * k]]);
    let position = |i: u16| -> [f32; 3] {
        let o = 12 + i as usize * s;
        std::array::from_fn(|c| f32::from_le_bytes(bytes[o + 4 * c..o + 4 * c + 4].try_into().unwrap()))
    };
    let (mut lit, mut rest) = (Vec::new(), Vec::new());
    for t in 0..n / 3 {
        let tri = [index(3 * t), index(3 * t + 1), index(3 * t + 2)];
        let c: [f32; 3] = std::array::from_fn(|k| tri.iter().map(|&i| position(i)[k]).sum::<f32>() / 3.0);
        let close = near.iter().any(|p| (0..3).map(|k| (c[k] - p[k]).powi(2)).sum::<f32>() <= radius * radius);
        (if close { &mut lit } else { &mut rest }).extend_from_slice(&tri);
    }
    let mesh = |indices: &[u16]| -> Result<Vec<u8>> {
        let mut b = bytes[..at].to_vec();
        b.extend(4u32.to_le_bytes());
        b.extend(u32::try_from(4 + indices.len() * 2)?.to_le_bytes());
        b.extend(u32::try_from(indices.len())?.to_le_bytes());
        for i in indices {
            b.extend(i.to_le_bytes());
        }
        Ok(b)
    };
    ensure!(!lit.is_empty() && !rest.is_empty(), "glowing surface: the points select {} of {} triangles", lit.len() / 3, n / 3);
    Ok((mesh(&lit)?, mesh(&rest)?))
}

/// The `radius` 0.26g draws a box probe by. Its visibility stage sorts the
/// visible probes by radius, largest first, and each draws over the ones
/// before it; probes of equal radius come in its probe tree's order, which
/// changes from run to run with the order their cubemaps load in. A box's
/// volume is its scale, and its radius is only that sort key: 0.10b's engine
/// set it to 0.75 x the largest half-extent itself, 0.26g takes the
/// project's. So the larger box draws first and the smaller ones over it.
fn box_probe_radius(half_extents: [f32; 3]) -> f32 {
    0.75 * half_extents.iter().cloned().fold(0.0, f32::max)
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CameraWall {
    pub centre: [f32; 3],
    pub half_extents: [f32; 3],
}

/// A model of 0.26's own in the lobby frame, turned about y (the engine's
/// create_rotation(0, yaw, 0)).
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeProp {
    /// `models/<lib>.model`, as 0.26 has it.
    pub lib: String,
    pub position: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
}

/// A model of 0.26's own drawn in the lobby frame, turned about y and
/// scaled alike on every axis.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeScenery {
    /// `models/<lib>.model`, as 0.26 has it.
    pub lib: String,
    pub position: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
    #[serde(default = "unit_scale")]
    pub scale: f32,
}

fn unit_scale() -> f32 {
    1.0
}


/// The lobby's native scenery as render visuals only (no collision object:
/// the lobby camera's ray stays inside the room). `exists` says whether 0.26
/// has a resource.
fn place_native_scenery(project: &mut ConfigValue, scenery: &[NativeScenery], exists: impl Fn(&str) -> bool) -> Result<String> {
    let Some(ConfigValue::Indexed(visuals)) = project.named_mut("render_visuals") else { bail!("no render_visuals") };
    let mut models = BTreeSet::new();
    for item in scenery {
        let settings = format!("models/{}.model/settings", item.lib);
        ensure!(exists(&settings), "native scenery {}: {settings} is not in 0.26", item.lib);
        ensure!(item.scale > 0.0 && item.scale.is_finite(), "native scenery {}: scale {}", item.lib, item.scale);
        visuals.push(named(vec![
            ("lib_name", ConfigValue::String(item.lib.clone())),
            ("position", ConfigValue::Float3(item.position)),
            ("rotation", ConfigValue::Float3([0.0, item.yaw, 0.0])),
            ("scale", ConfigValue::Float3([item.scale; 3])),
        ]));
        models.insert(item.lib.as_str());
    }
    Ok(format!("native scenery: {} instances of {} 0.26 models outside the room, without collision", scenery.len(), models.len()))
}

/// 0.26's unit box collision (half extents 1), scaled per instance.
const UNIT_BOX_COLLISION: &str = "resources/models/editor/walker_collision.model/collision";

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LobbyProbes {
    /// The donor's own cubemaps, imported with their volumes. 0.46c2 bakes
    /// probes as 0.26 does: a DXT5 cubemap and its `_diffuse` irradiance.
    Donor,
    /// The donor's own light, as a donor-lit map's (`MapProbes::Donor`,
    /// `donor_lighting`): its probes re-encoded with their SH irradiance, its
    /// ambient and point lights, its sun, exposure and curve, in one scale.
    DonorLight,
    /// The donor's volumes, drawn with this template probe's (`full_name`)
    /// cubemaps: 0.69d probes are encoded for its exposure pipeline and carry
    /// their irradiance as SH coefficients, with no `_diffuse` cubemap.
    Template { native: String },
}

/// What one manifest ports, parsed from its `map` / `lobby` keys.
#[derive(Clone)]
pub enum Port {
    Map(MapSpec),
    Lobby(LobbySpec),
}

/// How a scene is lit (`Port::lighting`).
enum Lighting<'a> {
    /// The donor's own light in one scale (`donor_lighting`).
    Donor,
    /// A map's donor volumes on native probes (`MapProbes::Native`).
    NativeProbes { classes: &'a [ProbeClass], ambient_lights: bool },
    /// A lobby's probes as its `LobbyProbes` says (not `DonorLight`).
    Lobby(&'a LobbySpec),
}

impl Port {
    fn donor_project(&self) -> &str {
        match self {
            Self::Map(m) => &m.donor_project,
            Self::Lobby(l) => &l.donor_project,
        }
    }
    fn template_project(&self) -> &str {
        match self {
            Self::Map(m) => &m.template_project,
            Self::Lobby(l) => &l.template_project,
        }
    }
    fn output_project(&self) -> &str {
        match self {
            Self::Map(m) => &m.output_project,
            Self::Lobby(l) => &l.output_project,
        }
    }
    fn excluded(&self, model: &str) -> bool {
        match self {
            Self::Map(_) => false,
            Self::Lobby(l) => l.exclude_models.iter().any(|p| model.starts_with(p.as_str())),
        }
    }
    /// How the scene is lit.
    fn lighting(&self) -> Lighting<'_> {
        match self {
            Self::Map(MapSpec { probes: MapProbes::Donor { .. }, .. }) | Self::Lobby(LobbySpec { probes: LobbyProbes::DonorLight, .. }) => Lighting::Donor,
            Self::Map(MapSpec { probes: MapProbes::Native { classes, ambient_lights, .. }, .. }) => {
                Lighting::NativeProbes { classes, ambient_lights: *ambient_lights }
            }
            Self::Lobby(lobby) => Lighting::Lobby(lobby),
        }
    }
    fn donor_lit(&self) -> bool {
        matches!(self.lighting(), Lighting::Donor)
    }
    /// A donor-lit scene's exposure profile marker (`exposure_marker`): a
    /// map's by its level; 0.69d's one lobby `LOBBY_EXPOSURE_MARKER`.
    fn exposure_marker(&self) -> Result<f32> {
        match self {
            Self::Map(map) => exposure_marker(&map.level),
            Self::Lobby(_) => Ok(LOBBY_EXPOSURE_MARKER),
        }
    }
    /// An instance's rotation: the manifest's for its model, else the donor's.
    fn rotation(&self, model: &str, donor: [f32; 3]) -> [f32; 3] {
        match self {
            Self::Map(_) => donor,
            Self::Lobby(l) => l.instance_rotations.get(model).copied().unwrap_or(donor),
        }
    }
}

impl Manifest {
    pub fn port(&self) -> Result<Port> {
        match (&self.map, &self.lobby) {
            (Some(map), None) => Ok(Port::Map(map.clone())),
            (None, Some(lobby)) => Ok(Port::Lobby(lobby.clone())),
            _ => bail!("a manifest ports one map (`map`) or one lobby (`lobby`)"),
        }
    }
    /// The folder imported resources take under each family.
    pub fn namespace(&self) -> String {
        self.namespace.clone().unwrap_or_else(|| format!("ported/{}", self.source_build.prefix()))
    }
    /// 0.69d stores light in photometric units (lux, lumen); 0.46c2 in 0.26's
    /// unitless intensities.
    fn photometric(&self) -> bool {
        self.source_build == SourceBuild::V069d
    }

    /// The donor's gloss values in 0.26's: 0.69d's smoothness by the two
    /// builds' GGX alpha (`surface::Gloss::Smoothness`), 0.46c2's as they
    /// are (it has 0.26's gloss channel), or the manifest's own factor.
    fn gloss(&self) -> Gloss {
        match (self.roughness_scale, self.source_build) {
            (Some(factor), _) => Gloss::Scaled(factor),
            (None, SourceBuild::V069d) => Gloss::Smoothness,
            (None, _) => Gloss::Scaled(1.0),
        }
    }
}

fn value_of<'a>(effect: &'a ConfigValue, name: &str) -> Option<&'a ConfigValue> {
    let field = effect.named(name)?;
    Some(field.named("value").unwrap_or(field))
}

fn flag(effect: &ConfigValue, name: &str) -> bool {
    matches!(value_of(effect, name), Some(ConfigValue::Boolean(true)))
}

fn text<'a>(effect: &'a ConfigValue, name: &str) -> Option<&'a str> {
    match value_of(effect, name) {
        Some(ConfigValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

fn number(effect: &ConfigValue, name: &str) -> Option<f32> {
    match value_of(effect, name)? {
        ConfigValue::Float(v) => Some(*v),
        ConfigValue::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Repack a 0.69d static `converted_model` for 0.26.
///
/// Both builds store position (float3), a 12-byte tangent basis, half2 UV and
/// an optional colour. 0.26 packs each basis vector as bytes `z, y, x, alpha`;
/// 0.69d stores each as one float whose value is `(x << 16 | y << 8 | z) /
/// 2^24` - the same three bytes, carried exactly by the float mantissa. The
/// alpha bytes (normal 127, tangent/binormal 255 on 0.26's static meshes) are
/// not stored by 0.69d and take the canonical values. 0.46c2 already packs
/// the basis as 0.26 does (the same mesh is byte-identical in both), so only
/// its chunks change. Chunks 110, 113 (0.46c2) and 114 (0.69d) are mesh
/// statistics and are dropped; any other unknown chunk is an error.
pub fn geometry(bytes: &[u8], build: SourceBuild) -> Result<Vec<u8>> {
    let u32_at = |offset: usize| -> Result<usize> {
        Ok(u32::from_le_bytes(
            bytes
                .get(offset..offset + 4)
                .context("truncated geometry")?
                .try_into()
                .unwrap(),
        ) as usize)
    };
    ensure!(u32_at(0)? == 3, "expected a static vertex chunk first");
    let size = u32_at(4)?;
    let count = u32_at(8)?;
    ensure!(count > 0 && size >= 4, "empty vertex chunk");
    let stride = (size - 4) / count;
    ensure!(
        matches!(stride, 28 | 32) && 4 + stride * count == size && bytes.len() >= 8 + size,
        "unsupported static vertex chunk (stride {stride})"
    );
    let mut result = bytes[..8 + size].to_vec();
    let float_basis = build == SourceBuild::V069d;
    for vertex in result[12..8 + size].chunks_exact_mut(stride).filter(|_| float_basis) {
        for (slot, alpha) in [(12, 0x7f_u32), (16, 0xff), (20, 0xff)] {
            let raw = u32::from_le_bytes(vertex[slot..slot + 4].try_into().unwrap());
            let value = f32::from_bits(raw);
            ensure!(
                value.is_finite() && (0.0..1.0).contains(&value),
                "basis value {raw:#010x} is not a 0.69d packed float"
            );
            let packed = (value as f64 * 16_777_216.0).round() as u32;
            ensure!(packed <= 0xff_ffff, "packed basis overflow");
            vertex[slot..slot + 4].copy_from_slice(&(alpha << 24 | packed).to_le_bytes());
        }
    }
    let mut offset = 8 + size;
    let mut indices = false;
    while offset < bytes.len() {
        let id = u32_at(offset)?;
        let length = u32_at(offset + 4)?;
        let end = offset + 8 + length;
        ensure!(end <= bytes.len(), "truncated chunk {id}");
        match id {
            4 => {
                ensure!(!indices, "duplicate index chunk");
                indices = true;
                result.extend_from_slice(&bytes[offset..end]);
            }
            110 | 113 | 114 => {}
            other => bail!("unknown {} geometry chunk {other}", build.label()),
        }
        offset = end;
    }
    ensure!(indices, "geometry has no index chunk");
    Ok(result)
}

/// Keep every second line of a regular-grid static mesh (0.26 layout).
/// Returns `None` when the vertices do not form a full grid.
pub fn decimate_grid(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let s = stride(bytes).context("not a static mesh")?;
    let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
    let size = u(4);
    let count = u(8);
    let vertices = &bytes[12..8 + size];
    let position = |i: usize| -> [f32; 3] {
        let v = &vertices[i * s..];
        [0, 4, 8].map(|o| f32::from_le_bytes(v[o..o + 4].try_into().unwrap()))
    };
    let key = |x: f32| (x * 1000.0).round() as i64;
    let xs: BTreeSet<i64> = (0..count).map(|i| key(position(i)[0])).collect();
    let zs: BTreeSet<i64> = (0..count).map(|i| key(position(i)[2])).collect();
    if xs.len() * zs.len() != count || xs.len() < 3 || zs.len() < 3 {
        return Ok(None);
    }
    let xi: BTreeMap<i64, usize> = xs.iter().enumerate().map(|(i, k)| (*k, i)).collect();
    let zi: BTreeMap<i64, usize> = zs.iter().enumerate().map(|(i, k)| (*k, i)).collect();
    let mut grid = vec![usize::MAX; count];
    for i in 0..count {
        let p = position(i);
        let cell = zi[&key(p[2])] * xs.len() + xi[&key(p[0])];
        if grid[cell] != usize::MAX {
            return Ok(None);
        }
        grid[cell] = i;
    }
    // Index chunk and the winding the mesh uses (sign of the XZ cross product).
    let at = 8 + size;
    ensure!(u(at) == 4, "expected index chunk");
    let n = u(at + 8);
    let index = |k: usize| u16::from_le_bytes([bytes[at + 12 + 2 * k], bytes[at + 13 + 2 * k]]) as usize;
    ensure!(n >= 3, "no triangles");
    let winding = {
        let (a, b, c) = (position(index(0)), position(index(1)), position(index(2)));
        ((b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0])).signum()
    };
    let keep = |len: usize| -> Vec<usize> {
        let mut v: Vec<usize> = (0..len).step_by(2).collect();
        if *v.last().unwrap() != len - 1 {
            v.push(len - 1);
        }
        v
    };
    let (kx, kz) = (keep(xs.len()), keep(zs.len()));
    let mut remap = BTreeMap::new();
    let mut out_vertices = Vec::new();
    for &z in &kz {
        for &x in &kx {
            let old = grid[z * xs.len() + x];
            remap.insert(old, remap.len());
            out_vertices.extend_from_slice(&vertices[old * s..(old + 1) * s]);
        }
    }
    let mut out_indices: Vec<u16> = Vec::new();
    for zw in kz.windows(2) {
        for xw in kx.windows(2) {
            let corner = |x: usize, z: usize| grid[z * xs.len() + x];
            let (a, b, c, d) = (corner(xw[0], zw[0]), corner(xw[1], zw[0]), corner(xw[1], zw[1]), corner(xw[0], zw[1]));
            for tri in [[a, b, c], [a, c, d]] {
                let (p, q, r) = (position(tri[0]), position(tri[1]), position(tri[2]));
                let sign = ((q[0] - p[0]) * (r[2] - p[2]) - (q[2] - p[2]) * (r[0] - p[0])).signum();
                let tri = if sign == winding { tri } else { [tri[0], tri[2], tri[1]] };
                for v in tri {
                    out_indices.push(u16::try_from(remap[&v])?);
                }
            }
        }
    }
    let mut out = Vec::new();
    out.extend(3u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_vertices.len())?.to_le_bytes());
    out.extend(u32::try_from(remap.len())?.to_le_bytes());
    out.extend(out_vertices);
    out.extend(4u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_indices.len() * 2)?.to_le_bytes());
    out.extend(u32::try_from(out_indices.len())?.to_le_bytes());
    for i in out_indices {
        out.extend(i.to_le_bytes());
    }
    Ok(Some(out))
}

/// Simplify a converted static mesh (0.26 layout) to about `ratio` of its
/// triangles within `max_error` of its extent; unused vertices are dropped.
/// `None` when it would not shed at least a tenth of the triangles.
pub fn simplify_mesh(bytes: &[u8], ratio: f32, max_error: f32) -> Result<Option<Vec<u8>>> {
    simplify_mesh_with(bytes, ratio, max_error, meshopt::SimplifyOptions::None)
}

/// `simplify_mesh` with meshoptimizer options (`LockBorder` keeps open
/// edges, so adjacent pieces such as terrain tiles stay closed).
pub fn simplify_mesh_with(bytes: &[u8], ratio: f32, max_error: f32, options: meshopt::SimplifyOptions) -> Result<Option<Vec<u8>>> {
    let s = stride(bytes).context("not a static mesh")?;
    let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
    let size = u(4);
    let count = u(8);
    let vertices = &bytes[12..8 + size];
    let at = 8 + size;
    ensure!(u(at) == 4, "expected index chunk");
    let n = u(at + 8);
    let indices: Vec<u32> = (0..n)
        .map(|k| u16::from_le_bytes([bytes[at + 12 + 2 * k], bytes[at + 13 + 2 * k]]) as u32)
        .collect();
    ensure!(indices.iter().all(|&i| (i as usize) < count), "index outside vertices");
    let adapter = meshopt::VertexDataAdapter::new(vertices, s, 0).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let target = ((n as f32 * ratio) as usize / 3 * 3).max(3);
    let simplified = meshopt::simplify(&indices, &adapter, target, max_error, options, None);
    if simplified.len() * 10 > n * 9 || simplified.is_empty() {
        return Ok(None);
    }
    let mut remap = BTreeMap::new();
    let mut out_vertices = Vec::new();
    let mut out_indices = Vec::with_capacity(simplified.len());
    for i in simplified {
        let next = remap.len();
        let j = *remap.entry(i).or_insert_with(|| {
            out_vertices.extend_from_slice(&vertices[i as usize * s..(i as usize + 1) * s]);
            next
        });
        out_indices.push(u16::try_from(j)?);
    }
    let mut out = Vec::new();
    out.extend(3u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_vertices.len())?.to_le_bytes());
    out.extend(u32::try_from(remap.len())?.to_le_bytes());
    out.extend(out_vertices);
    out.extend(4u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_indices.len() * 2)?.to_le_bytes());
    out.extend(u32::try_from(out_indices.len())?.to_le_bytes());
    for i in out_indices {
        out.extend(i.to_le_bytes());
    }
    Ok(Some(out))
}

fn triangles(bytes: &[u8]) -> usize {
    let u = |o: usize| bytes.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    u(8 + u(4) + 8) / 3
}

/// LOD index of each surface (the lowest LOD naming it).
/// A surface name as a path component without spaces or signs: 0.69d names
/// some by their Maya material (`material #25`), which 0.26's own surfaces
/// never are and skhid-srp's release tools (space-separated lists) cannot
/// carry. Letters, digits and `_` stay; every other run becomes one `_`.
fn plain_surface(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out
}

/// A texture name (or path) without whitespace: 0.69d has `tiled/floor/floor_plate_tile `,
/// which skhid-srp's release tools (space-separated lists) cannot carry. Each
/// whitespace character becomes `_`.
fn plain_texture(name: &str) -> String {
    name.chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect()
}

/// A model file's path with its surface folder (`.model/render/<surface>/`) plain.
fn plain_render_path(path: &str) -> String {
    let Some((model, rest)) = path.split_once(".model/render/") else { return path.to_owned() };
    match rest.split_once('/') {
        Some((surface, file)) => format!("{model}.model/render/{}/{file}", plain_surface(surface)),
        None => path.to_owned(),
    }
}

/// The surfaces a model's settings name (materials, LOD lists), plain as
/// their folders (`plain_render_path`).
fn plain_surfaces(settings: &mut ConfigValue) {
    if let Some(ConfigValue::Named(entries)) = settings.named_mut("material_settings") {
        for entry in entries {
            entry.name = plain_surface(&entry.name);
        }
    }
    if let Some(ConfigValue::Named(lods)) = settings.named_mut("lod_hierrarchy") {
        for lod in lods {
            if let Some(ConfigValue::Indexed(surfaces)) = lod.value.named_mut("surfaces") {
                for surface in surfaces {
                    if let ConfigValue::String(name) = surface {
                        *name = plain_surface(name);
                    }
                }
            }
        }
    }
}

/// A donor model's settings, its LOD surface lists as 0.26 writes them.
fn model_settings(db: &mut ResourceDb, path: &str, build: SourceBuild) -> Result<ConfigValue> {
    let mut c = cfg(db, path)?;
    if build == SourceBuild::V046c2 {
        lod_lists(&mut c);
    }
    Ok(c)
}

/// 0.46c2 writes a LOD's surfaces as a table of names with empty values
/// (`LOD0.surfaces.bushsg = ""`); 0.26 and 0.69d as a list of names, which
/// 0.26 requires. Lists are left as they are.
fn lod_lists(settings: &mut ConfigValue) {
    let Some(ConfigValue::Named(lods)) = settings.named_mut("lod_hierrarchy") else { return };
    for lod in lods {
        let Some(surfaces) = lod.value.named_mut("surfaces") else { continue };
        if let ConfigValue::Named(names) = surfaces {
            let list = names.iter().map(|n| ConfigValue::String(n.name.clone())).collect();
            *surfaces = ConfigValue::Indexed(list);
        }
    }
}

fn surface_lods(settings: &ConfigValue) -> BTreeMap<String, usize> {
    let mut result = BTreeMap::new();
    for (index, lod) in ["LOD0", "LOD1", "LOD2"].iter().enumerate() {
        if let Some(ConfigValue::Indexed(surfaces)) = settings.named("lod_hierrarchy").and_then(|h| h.named(lod)).and_then(|l| l.named("surfaces")) {
            for surface in surfaces {
                if let ConfigValue::String(name) = surface {
                    let e = result.entry(name.clone()).or_insert(index);
                    *e = (*e).min(index);
                }
            }
        }
    }
    result
}

/// Euler rotation of scene instances (as `audit_collision_region.rotation`;
/// row vectors: world = (v * scale) * R + position).
fn instance_rotation(a: [f32; 3]) -> [[f32; 3]; 3] {
    let (sx, cx) = a[0].sin_cos();
    let (sy, cy) = a[1].sin_cos();
    let (sz, cz) = a[2].sin_cos();
    [
        [cy * cz, -cy * sz, sy],
        [sy * sx * cz + cx * sz, -sx * sy * sz + cx * cz, -sx * cy],
        [-cx * sy * cz + sx * sz, cx * sy * sz + sx * cz, cx * cy],
    ]
}

#[derive(Clone, Copy)]
pub struct Placement {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Placement {
    fn apply(&self, r: &[[f32; 3]; 3], v: [f32; 3], scale: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|j| (0..3).map(|i| v[i] * scale[i] * r[i][j]).sum())
    }
}

fn unpack_basis(word: u32) -> [f32; 3] {
    [(word >> 16) & 255, (word >> 8) & 255, word & 255].map(|c| c as f32 / 127.5 - 1.0)
}

fn pack_basis(v: [f32; 3], alpha: u32) -> u32 {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
    let c = |x: f32| (((x / length + 1.0) * 127.5).floor() as i32).clamp(0, 255) as u32;
    alpha << 24 | c(v[0]) << 16 | c(v[1]) << 8 | c(v[2])
}

/// Bake several placements of one static mesh (0.26 layout) into one mesh.
/// Returns the mesh and its world bounds.
pub fn bake_instances(bytes: &[u8], placements: &[Placement]) -> Result<(Vec<u8>, [f32; 3], [f32; 3])> {
    let s = stride(bytes).context("not a static mesh")?;
    let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
    let size = u(4);
    let count = u(8);
    let vertices = &bytes[12..8 + size];
    let at = 8 + size;
    ensure!(u(at) == 4, "expected index chunk");
    let n = u(at + 8);
    ensure!(count * placements.len() <= 65_536, "batch exceeds 16-bit indices");
    let mut out_vertices = Vec::with_capacity(vertices.len() * placements.len());
    let mut out_indices: Vec<u16> = Vec::with_capacity(n * placements.len());
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (k, p) in placements.iter().enumerate() {
        let r = instance_rotation(p.rotation);
        let inverse: [f32; 3] = p.scale.map(|x| if x.abs() > 1e-9 { 1.0 / x } else { 0.0 });
        let flip = p.scale[0] * p.scale[1] * p.scale[2] < 0.0;
        for v in vertices.chunks_exact(s) {
            let mut v = v.to_vec();
            let position: [f32; 3] = [0, 4, 8].map(|o| f32::from_le_bytes(v[o..o + 4].try_into().unwrap()));
            let world = p.apply(&r, position, p.scale);
            let world: [f32; 3] = std::array::from_fn(|i| world[i] + p.position[i]);
            for i in 0..3 {
                lo[i] = lo[i].min(world[i]);
                hi[i] = hi[i].max(world[i]);
                v[i * 4..i * 4 + 4].copy_from_slice(&world[i].to_le_bytes());
            }
            for (slot, normal) in [(12, true), (16, false), (20, false)] {
                let word = u32::from_le_bytes(v[slot..slot + 4].try_into().unwrap());
                let rotated = p.apply(&r, unpack_basis(word), if normal { inverse } else { p.scale });
                v[slot..slot + 4].copy_from_slice(&pack_basis(rotated, word >> 24).to_le_bytes());
            }
            out_vertices.extend(v);
        }
        let base = (k * count) as u32;
        for t in 0..n / 3 {
            let tri: [u32; 3] = std::array::from_fn(|i| u16::from_le_bytes([bytes[at + 12 + 2 * (3 * t + i)], bytes[at + 13 + 2 * (3 * t + i)]]) as u32);
            let tri = if flip { [tri[0], tri[2], tri[1]] } else { tri };
            for i in tri {
                out_indices.push(u16::try_from(base + i)?);
            }
        }
    }
    let mut out = Vec::new();
    out.extend(3u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_vertices.len())?.to_le_bytes());
    out.extend(u32::try_from(count * placements.len())?.to_le_bytes());
    out.extend(out_vertices);
    out.extend(4u32.to_le_bytes());
    out.extend(u32::try_from(4 + out_indices.len() * 2)?.to_le_bytes());
    out.extend(u32::try_from(out_indices.len())?.to_le_bytes());
    for i in out_indices {
        out.extend(i.to_le_bytes());
    }
    Ok((out, lo, hi))
}

/// Largest merged surface. 0.26 loads a static surface's buffers on the
/// main thread's stack (`static_render_surface::load` overflows it with a
/// 1.2 MB surface); native surfaces stop at 35 001 vertices, 980 084 bytes
/// of vertex data and 103 935 indices.
pub const MAX_SURFACE_VERTICES: usize = 32_000;
pub const MAX_SURFACE_VERTEX_BYTES: usize = 900_000;
pub const MAX_SURFACE_INDICES: usize = 96_000;

/// Concatenate static meshes of one stride (0.26 layout, world space) into
/// as few meshes as the native surface limits allow. Returns each merged
/// mesh with its bounds.
pub fn concat_meshes(meshes: &[Vec<u8>]) -> Result<Vec<(Vec<u8>, [f32; 3], [f32; 3])>> {
    let mut out = Vec::new();
    let mut current: Option<(usize, Vec<u8>, usize, Vec<u16>, [f32; 3], [f32; 3])> = None;
    let finish = |c: (usize, Vec<u8>, usize, Vec<u16>, [f32; 3], [f32; 3]), out: &mut Vec<(Vec<u8>, [f32; 3], [f32; 3])>| -> Result<()> {
        let (_, vertices, count, indices, lo, hi) = c;
        let mut b = Vec::new();
        b.extend(3u32.to_le_bytes());
        b.extend(u32::try_from(4 + vertices.len())?.to_le_bytes());
        b.extend(u32::try_from(count)?.to_le_bytes());
        b.extend(vertices);
        b.extend(4u32.to_le_bytes());
        b.extend(u32::try_from(4 + indices.len() * 2)?.to_le_bytes());
        b.extend(u32::try_from(indices.len())?.to_le_bytes());
        for i in indices {
            b.extend(i.to_le_bytes());
        }
        out.push((b, lo, hi));
        Ok(())
    };
    for mesh in meshes {
        let s = stride(mesh).context("not a static mesh")?;
        let u = |o: usize| u32::from_le_bytes(mesh[o..o + 4].try_into().unwrap()) as usize;
        let (size, count) = (u(4), u(8));
        let vertices = &mesh[12..8 + size];
        let at = 8 + size;
        ensure!(u(at) == 4, "expected index chunk");
        let n = u(at + 8);
        // A mesh at the native maximum (0.69d splits like 0.26 does) stays a
        // surface of its own; merged ones stay under the limits.
        ensure!(count <= 35_001 && count * s <= 980_084 && n <= 103_935, "a {count}-vertex, {n}-index mesh exceeds the largest native surface");
        if current.as_ref().is_some_and(|c| {
            c.0 != s || c.2 + count > MAX_SURFACE_VERTICES || (c.2 + count) * s > MAX_SURFACE_VERTEX_BYTES || c.3.len() + n > MAX_SURFACE_INDICES
        }) {
            finish(current.take().unwrap(), &mut out)?;
        }
        let c = current.get_or_insert_with(|| (s, Vec::new(), 0, Vec::new(), [f32::MAX; 3], [f32::MIN; 3]));
        for v in vertices.chunks_exact(s) {
            for i in 0..3 {
                let x = f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap());
                c.4[i] = c.4[i].min(x);
                c.5[i] = c.5[i].max(x);
            }
        }
        c.1.extend_from_slice(vertices);
        for k in 0..n {
            let i = u16::from_le_bytes([mesh[at + 12 + 2 * k], mesh[at + 13 + 2 * k]]) as usize;
            c.3.push(u16::try_from(c.2 + i)?);
        }
        c.2 += count;
    }
    if let Some(c) = current {
        finish(c, &mut out)?;
    }
    Ok(out)
}

/// Geometry key of a model's LOD0 surfaces (0.26 layout, sorted by surface
/// name) up to a translation: positions relative to the first vertex at
/// 1 mm, the remaining vertex bytes except the packed basis (exports
/// differ by one in its rounding), and the set of triangles (their order
/// differs between exports). Returns the key and the first vertex.
pub fn translation_key(surfaces: &[(String, Vec<u8>)]) -> Option<(Vec<u8>, [f32; 3])> {
    let mut key = Vec::new();
    let mut origin = None;
    for (name, mesh) in surfaces {
        let s = stride(mesh)?;
        let u = |o: usize| u32::from_le_bytes(mesh[o..o + 4].try_into().unwrap()) as usize;
        let (size, count) = (u(4), u(8));
        let at = 8 + size;
        if mesh.get(at..at + 4)? != 4u32.to_le_bytes() {
            return None;
        }
        let n = u(at + 8);
        let o = *origin.get_or_insert_with(|| std::array::from_fn::<f32, 3, _>(|i| f32::from_le_bytes(mesh[12 + 4 * i..16 + 4 * i].try_into().unwrap())));
        key.extend(name.as_bytes());
        key.extend((count as u32).to_le_bytes());
        for v in mesh[12..8 + size].chunks_exact(s) {
            for i in 0..3 {
                let x = f32::from_le_bytes(v[4 * i..4 * i + 4].try_into().unwrap()) - o[i];
                key.extend(((x * 1000.0).round() as i32).to_le_bytes());
            }
            key.extend(&v[24..]);
        }
        let mut triangles: Vec<[u16; 3]> = (0..n / 3)
            .map(|t| {
                let mut tri: [u16; 3] = std::array::from_fn(|k| u16::from_le_bytes([mesh[at + 12 + 2 * (3 * t + k)], mesh[at + 13 + 2 * (3 * t + k)]]));
                // Same winding, any rotation.
                let r = (0..3).min_by_key(|&k| tri[k]).unwrap();
                tri.rotate_left(r);
                tri
            })
            .collect();
        triangles.sort();
        for t in triangles {
            for i in t {
                key.extend(i.to_le_bytes());
            }
        }
    }
    Some((key, origin?))
}

/// Bounds of a static mesh's positions.
fn mesh_bounds(mesh: &[u8]) -> Option<([f32; 3], [f32; 3])> {
    let s = stride(mesh)?;
    let size = u32::from_le_bytes(mesh[4..8].try_into().ok()?) as usize;
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in mesh.get(12..8 + size)?.chunks_exact(s) {
        for i in 0..3 {
            let x = f32::from_le_bytes(v[4 * i..4 * i + 4].try_into().unwrap());
            lo[i] = lo[i].min(x);
            hi[i] = hi[i].max(x);
        }
    }
    Some((lo, hi))
}

/// One render instance offered to a material cluster: its placement and,
/// per LOD (0..3, an empty LOD falls back to the one below), its surfaces as
/// (material, model-space mesh).
pub struct ClusterMember {
    pub placement: Placement,
    pub lods: [Vec<(String, Vec<u8>)>; 3],
}

/// Bake cluster members into world space and merge their surfaces by
/// material per LOD. With `lods` false every member is LOD-less and only
/// LOD0 is produced.
pub fn merge_cluster(members: &[ClusterMember], lods: bool) -> Result<Vec<Vec<(String, Vec<u8>, [f32; 3], [f32; 3])>>> {
    let levels = if lods { 3 } else { 1 };
    let mut out = Vec::new();
    for level in 0..levels {
        let mut by_material: BTreeMap<(String, usize), Vec<Vec<u8>>> = BTreeMap::new();
        for member in members {
            let surfaces = (0..=level).rev().map(|l| &member.lods[l]).find(|s| !s.is_empty()).context("member without LOD0")?;
            for (material, mesh) in surfaces {
                let (baked, _, _) = bake_instances(mesh, &[member.placement])?;
                by_material.entry((material.clone(), stride(mesh).context("not static")?)).or_default().push(baked);
            }
        }
        let mut merged = Vec::new();
        for ((material, _), meshes) in by_material {
            for (mesh, lo, hi) in concat_meshes(&meshes)? {
                merged.push((material.clone(), mesh, lo, hi));
            }
        }
        out.push(merged);
    }
    Ok(out)
}

fn set_bounds(properties: &mut ConfigValue, lo: [f32; 3], hi: [f32; 3]) -> Result<()> {
    properties.set_path("bounding_box", named(vec![("min", ConfigValue::Float3(lo)), ("max", ConfigValue::Float3(hi))]))?;
    if properties.named("bounding_sphere").is_some() {
        let center: [f32; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
        let radius = (0..3).map(|i| (hi[i] - lo[i]).powi(2)).sum::<f32>().sqrt() / 2.0;
        properties.set_path("bounding_sphere", named(vec![("center", ConfigValue::Float3(center)), ("radius", ConfigValue::Float(radius))]))?;
    }
    Ok(())
}

/// Vertex stride of a converted static model, if it is one.
fn stride(bytes: &[u8]) -> Option<usize> {
    let u = |o: usize| Some(u32::from_le_bytes(bytes.get(o..o + 4)?.try_into().ok()?) as usize);
    (u(0)? == 3).then_some(())?;
    let count = u(8)?;
    let size = u(4)?;
    (count > 0 && size >= 4).then(|| (size - 4) / count)
}

/// Whether 0.26g draws a static surface of this material with its sway program, which moves
/// the vertices about the model's origin: `vertex_base.vs` builds `CONFIG_WIND_MOTION` 2, and
/// 1 on a mesh without vertex colour (28-byte vertices; with colour, 1 is the detail bending,
/// which reads only the world position and the colour), into an orbit of
/// `|p| p.y wind 0.000356` with its phase from the instance's translation. A model merged
/// into a cluster at the world origin (`p` its world position, 15 to 25 m high and up to
/// 150 m out) swings about a metre where it should a millimetre, every cluster in one phase:
/// School's bushes on the second floor. Such a model keeps its own instance.
fn sways_about_origin(material: &ConfigValue, mesh_stride: usize) -> bool {
    match effect_value(material, "g_stage", "wind_motion") {
        Some(ConfigValue::Integer(2)) => true,
        Some(ConfigValue::Integer(1)) => mesh_stride == 28,
        _ => false,
    }
}

/// Bounding box of render geometry from its `export_properties`.
fn bounding_box(properties: &ConfigValue) -> Option<([f32; 3], [f32; 3])> {
    let b = properties.named("bounding_box")?;
    match (b.named("min")?, b.named("max")?) {
        (ConfigValue::Float3(lo), ConfigValue::Float3(hi)) => Some((*lo, *hi)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Textures
// ---------------------------------------------------------------------------

fn dds_info(bytes: &[u8]) -> Result<(u32, u32, u32, [u8; 4])> {
    ensure!(bytes.len() >= 128 && &bytes[..4] == b"DDS ", "not a DDS");
    let get = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let mut fourcc = [0; 4];
    fourcc.copy_from_slice(&bytes[84..88]);
    Ok((get(16), get(12), get(28).max(1), fourcc))
}

/// Drop the top mip of a 2D BC1/BC3 texture (halving it), keeping the
/// trailing byte the archives append after the pixel data.
fn drop_top_mip(bytes: &[u8]) -> Result<Vec<u8>> {
    let (width, height, mips, fourcc) = dds_info(bytes)?;
    let block = match &fourcc {
        b"DXT1" => 8,
        b"DXT5" => 16,
        _ => bail!("cannot halve {:?}", String::from_utf8_lossy(&fourcc)),
    };
    let caps2 = u32::from_le_bytes(bytes[112..116].try_into().unwrap());
    ensure!(caps2 & 0xfe00 == 0, "cannot halve a cubemap");
    ensure!(mips >= 2 && width >= 8 && height >= 8, "texture too small to halve");
    let level = |w: u32, h: u32| ((w / 4).max(1) * (h / 4).max(1) * block) as usize;
    let mut total = 0;
    for mip in 0..mips {
        total += level(width >> mip, height >> mip);
    }
    let trailer = bytes.len() - 128 - total;
    ensure!(trailer <= 1, "unexpected DDS length");
    let top = level(width, height);
    let mut result = bytes[..128].to_vec();
    let set = |r: &mut Vec<u8>, o: usize, v: u32| r[o..o + 4].copy_from_slice(&v.to_le_bytes());
    set(&mut result, 12, height / 2);
    set(&mut result, 16, width / 2);
    set(&mut result, 28, mips - 1);
    result.extend_from_slice(&bytes[128 + top..]);
    // Native pitch: every byte after the header (mips + colour-space byte).
    let after = u32::try_from(result.len() - 128)?;
    set(&mut result, 20, after);
    Ok(result)
}

/// Retail 0.26 textures: flags 0xA100F and dwPitchOrLinearSize = every byte
/// after the 128-byte header, which is the mip chain (all faces) plus one
/// trailing colour-space byte. 0.26's streamer locates mips from that field
/// and reads the tail one byte early otherwise (colour noise on distant mips).
/// Checks the layout and writes the native flags and pitch.
pub fn canonical_dds(bytes: &mut [u8]) -> Result<()> {
    ensure!(bytes.len() > 128 && &bytes[..4] == b"DDS ", "not a DDS");
    let (width, height, mips, fourcc) = dds_info(bytes)?;
    let block = match &fourcc {
        b"DXT1" => 8,
        b"DXT3" | b"DXT5" => 16,
        other => bail!("unsupported texture format {:?}", String::from_utf8_lossy(other)),
    };
    let caps2 = u32::from_le_bytes(bytes[112..116].try_into().unwrap());
    let faces = if caps2 & 0xfe00 != 0 { 6 } else { 1 };
    let chain: usize = (0..mips.max(1)).map(|m| (((width >> m).max(1).div_ceil(4)) * ((height >> m).max(1).div_ceil(4)) * block) as usize).sum();
    let after = bytes.len() - 128;
    ensure!(after == chain * faces + 1, "DDS layout: {after} bytes after the header, the mip chain needs {} plus the colour-space byte", chain * faces);
    bytes[8..12].copy_from_slice(&0xA100Fu32.to_le_bytes());
    bytes[20..24].copy_from_slice(&u32::try_from(after)?.to_le_bytes());
    Ok(())
}

// ---------------------------------------------------------------------------
// Materials
// ---------------------------------------------------------------------------

/// How a donor material is drawn in 0.26.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Opaque,
    OpaqueTwoSided,
    /// Vertex-colour mesh drawing one texture.
    VertexColour { two_sided: bool },
    /// Vertex-colour mesh blending two textures by its vertex colour; with
    /// `alpha_test`, the blend gates the cut-out (0.69d's
    /// `alpha_test_consider_vertex_blend`: a blended-in opaque texture
    /// closes the holes of the base one).
    VertexBlend { two_sided: bool, alpha_test: bool },
    AlphaTest,
    AlphaTestTwoSided,
    Foliage,
    Grass,
    /// g-stage glass (order-independent transparency in 0.69d), cut out.
    GlassCutout,
    /// Forward-lit glass: a native glass material, used as it is.
    Glass,
    /// Forward water: a native water material, used as it is.
    Water,
    /// Mesh surface multiplying the albedo below it.
    Decal,
    /// Projected `decal` scene object.
    ProjectedDecal,
    Terrain,
}

impl Category {
    fn key(self) -> &'static str {
        match self {
            Self::Opaque => "opaque",
            Self::OpaqueTwoSided => "opaque_two_sided",
            Self::VertexColour { two_sided: false } => "vertex_colour",
            Self::VertexColour { two_sided: true } => "vertex_colour_two_sided",
            Self::VertexBlend { two_sided: false, alpha_test: false } => "vertex_blend",
            Self::VertexBlend { two_sided: true, alpha_test: false } => "vertex_blend_two_sided",
            Self::VertexBlend { two_sided: false, alpha_test: true } => "vertex_blend_alpha_test",
            Self::VertexBlend { two_sided: true, alpha_test: true } => "vertex_blend_alpha_test_two_sided",
            Self::AlphaTest => "alpha_test",
            Self::AlphaTestTwoSided => "alpha_test_two_sided",
            Self::Foliage => "foliage",
            Self::Grass => "grass",
            Self::GlassCutout => "glass_cutout",
            Self::Glass => "glass",
            Self::Water => "water",
            Self::Decal => "decal",
            Self::ProjectedDecal => "projected_decal",
            Self::Terrain => "terrain",
        }
    }

    /// The category drawn instead when a manifest names no template for
    /// this one (manifests older than the two-sided and alpha-tested
    /// vertex-colour templates), and what that loses.
    fn fallback(self) -> Option<(Category, &'static str)> {
        match self {
            Self::VertexColour { two_sided: true } => Some((Self::VertexColour { two_sided: false }, "drawn one-sided")),
            Self::VertexBlend { two_sided: true, alpha_test: false } => {
                Some((Self::VertexBlend { two_sided: false, alpha_test: false }, "drawn one-sided"))
            }
            Self::VertexBlend { two_sided, alpha_test: true } => Some((
                if two_sided { Self::AlphaTestTwoSided } else { Self::AlphaTest },
                "cut out by its base texture alone, without the blend",
            )),
            _ => None,
        }
    }
}

/// How a material is used by the meshes that reference it.
#[derive(Clone, Copy, Default, Debug)]
pub struct Usage {
    pub vertex_colour: bool,
    pub vegetation: bool,
}

fn stages(root: &ConfigValue) -> Vec<String> {
    match root
        .named("material")
        .and_then(|m| m.named("common"))
        .and_then(|c| c.named("stages"))
    {
        Some(ConfigValue::Named(v)) => v.iter().map(|s| s.name.clone()).collect(),
        _ => Vec::new(),
    }
}

fn g_stage(root: &ConfigValue) -> Option<&ConfigValue> {
    root.named("material")?.named("g_stage")
}

/// 0.69d makes no stage whose effect samples a texture it does not ship
/// ("effect creation failed", "effect for stage 0 failed to load": School's
/// anomaly/anomaly_stalactite_moss names 0.26's `_spec` map, which 0.69d
/// dropped) and draws the material without it: so does the port. Returns
/// each stage left out and the texture it lacked.
fn drop_failing_stages(root: &mut ConfigValue, ships: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let Some(material) = root.named("material") else { return Vec::new() };
    let failing: Vec<(String, String)> = stages(root)
        .into_iter()
        .filter_map(|stage| {
            let effect = material.named(&stage)?.named("effect")?;
            let ConfigValue::Named(fields) = effect else { return None };
            let missing = fields.iter().filter(|f| f.name.starts_with("t_") && flag(effect, &format!("use_{}", f.name))).find_map(|f| text(effect, &f.name).filter(|t| !ships(t)))?;
            Some((stage, missing.to_owned()))
        })
        .collect();
    if let Some(ConfigValue::Named(material)) = root.named_mut("material") {
        material.retain(|s| !failing.iter().any(|(stage, _)| *stage == s.name));
        if let Some(ConfigValue::Named(stages)) = material.iter_mut().find(|s| s.name == "common").and_then(|c| c.value.named_mut("stages")) {
            stages.retain(|s| !failing.iter().any(|(stage, _)| *stage == s.name));
        }
    }
    failing
}

pub fn categorize(root: &ConfigValue, usage: Usage) -> Result<Category> {
    let stages = stages(root);
    if stages.iter().any(|s| s == "decals") {
        return Ok(Category::ProjectedDecal);
    }
    if stages.iter().any(|s| s.contains("decal")) {
        return Ok(Category::Decal);
    }
    if stages.iter().any(|s| s == "forward_water") {
        return Ok(Category::Water);
    }
    if g_stage(root).is_none() && stages.iter().any(|s| s == "forward") {
        return Ok(Category::Glass);
    }
    let stage = g_stage(root).context("material has neither g_stage nor decal stage")?;
    let effect = stage.named("effect").context("g_stage has no effect")?;
    let effect_id = text(effect, "effect_id").unwrap_or("");
    if effect_id == "g_stage_terrain_layered" {
        return Ok(Category::Terrain);
    }
    ensure!(
        effect_id == "g_stage_default",
        "unsupported 0.69d effect {effect_id}"
    );
    let two_sided = flag(stage, "two_sided") || flag(effect, "two_sided");
    let alpha = flag(effect, "use_alpha_test");
    let base = root
        .named("material")
        .and_then(|m| m.named("instance"))
        .and_then(|i| string(i, "base_material"))
        .unwrap_or("");
    if usage.vegetation {
        return Ok(Category::Grass);
    }
    if flag(effect, "use_olta") {
        return Ok(Category::GlassCutout);
    }
    if alpha && (matches!(base, "flora" | "grass") || flag(effect, "use_t_translucency")) {
        return Ok(Category::Foliage);
    }
    // Technique 2 draws no second layer in either build (it cuts the base
    // where the masked weight is under 0.4), so it is a blend without one.
    let blends = usage.vertex_colour
        && (text(effect, "texture_vertex_blended_diffuse").is_some() || number(effect, "vertex_blend_technique") == Some(2.0))
        && (flag(effect, "use_tiled_vertex_blended_mask") || flag(effect, "use_vertex_blended_normal"));
    if blends {
        return Ok(Category::VertexBlend { two_sided, alpha_test: alpha });
    }
    if alpha {
        return Ok(if two_sided { Category::AlphaTestTwoSided } else { Category::AlphaTest });
    }
    if usage.vertex_colour {
        return Ok(Category::VertexColour { two_sided });
    }
    Ok(if two_sided { Category::OpaqueTwoSided } else { Category::Opaque })
}

/// Texture names a donor material binds that the converted material uses.
pub fn donor_textures(root: &ConfigValue) -> Vec<String> {
    let mut result = Vec::new();
    let mut visit = |effect: &ConfigValue, names: &[&str]| {
        for name in names {
            if let Some(t) = text(effect, name) {
                result.push(t.replace('\\', "/"));
            }
        }
    };
    if let Some(material) = root.named("material") {
        if let ConfigValue::Named(stages) = material {
            for stage in stages {
                if let Some(effect) = stage.value.named("effect") {
                    visit(
                        effect,
                        &[
                            "t_albedo",
                            "t_normal",
                            "t_smoothness",
                            "t_translucency",
                            "texture_vertex_blended_diffuse",
                            "texture_vertex_blended_normal",
                            "texture_vertex_blended_tiled_mask",
                        ],
                    );
                    if flag(effect, "use_emission") && flag(effect, "use_t_emission") {
                        visit(effect, &["t_emission"]);
                    }
                    if text(effect, "effect_id") == Some("g_stage_terrain_layered") {
                        for layer in 0..5 {
                            visit(
                                effect,
                                &[
                                    &format!("layer_{layer}_texture_albedo"),
                                    &format!("layer_{layer}_texture_normal"),
                                ],
                            );
                        }
                    }
                }
            }
        }
    }
    result.sort();
    result.dedup();
    result
}

fn set_effect(root: &mut ConfigValue, stage: &str, name: &str, value: ConfigValue) -> Result<()> {
    let path = format!("material.{stage}.effect.{name}");
    let field = root
        .named("material")
        .and_then(|m| m.named(stage))
        .and_then(|s| s.named("effect"))
        .and_then(|e| e.named(name))
        .with_context(|| format!("template has no {stage}.{name}"))?;
    // Material fields are {value, is_model_parameter} tables; keep the shape.
    if field.named("value").is_some() {
        root.set_path(&format!("{path}.value"), value)
    } else {
        root.set_path(&path, value)
    }
}

fn effect_text(root: &ConfigValue, stage: &str, name: &str) -> Option<String> {
    let effect = root.named("material")?.named(stage)?.named("effect")?;
    text(effect, name).map(str::to_owned)
}

fn effect_value<'a>(root: &'a ConfigValue, stage: &str, name: &str) -> Option<&'a ConfigValue> {
    value_of(root.named("material")?.named(stage)?.named("effect")?, name)
}

fn effect_flag(root: &ConfigValue, stage: &str, name: &str) -> bool {
    root.named("material")
        .and_then(|m| m.named(stage))
        .and_then(|s| s.named("effect"))
        .is_some_and(|e| flag(e, name))
}

pub struct ConvertedMaterial {
    pub root: ConfigValue,
    pub template: String,
    pub category: Category,
    pub notes: Vec<String>,
    /// Set for a material with a metalness map: the build binds the maps it
    /// makes (`MetalSource`).
    pub metal: Option<MetalSource>,
}

/// Convert one 0.69d material onto its category's native 0.26 template.
///
/// Only texture names and constants whose meaning is the same in both builds
/// change; every switch stays the template's, so the shader permutation is a
/// shipped one. `default_normal` stands in where the donor binds no normal
/// map but the template samples one.
pub fn convert_material(
    donor: &ConfigValue,
    usage: Usage,
    templates: &BTreeMap<String, (String, ConfigValue)>,
    gloss: Gloss,
    default_normal: &str,
) -> Result<ConvertedMaterial> {
    let mut category = categorize(donor, usage)?;
    let mut notes = Vec::new();
    let mut metal = None;
    // A metalness map (0.69d's `_fmap`, as 0.26's metals name theirs) takes
    // the category's `_metal` template where the manifest has one: 0.26's
    // Fresnel map, which darkens the diffuse by f0 and tints the specular by
    // the albedo's hue above f0 0.5 (`composition.ps`).
    //
    // A constant metalness above a dielectric's (0.69d's `metalness` with no
    // map, more than 0.1: barbed wire's 0.7) is a metal surface as a mapped
    // one is, its maps made with that value in every texel.
    let donor_effect = g_stage(donor).and_then(|s| s.named("effect"));
    let metalness = match donor_effect.filter(|e| flag(e, "use_t_metalness")).and_then(|e| text(e, "t_metalness")) {
        Some(map) => Some(Metalness::Map(map.to_owned())),
        None => donor_effect
            .and_then(|e| number(e, "metalness"))
            .filter(|m| gloss == Gloss::Smoothness && *m > DIELECTRIC_METALNESS)
            .map(Metalness::Constant),
    };
    // Vertex-colour meshes need a template compiled for that vertex input
    // (`<category>_vc`).
    let vc_key = |category: Category| format!("{}_vc", category.key());
    // A vertex blend draws by its technique and tiled-mask switch (0.69d
    // `g_stage_default.ps`, 0.26g `gbuffer_pass.ps`: linear, by the albedo's
    // alpha, by a tiled mask); a manifest may name a template per switch
    // (`<category>_technique<n>[_tiled_mask]`), the category's own drawing the
    // others.
    //
    // A blend whose second layer has its own normal map (`use_vertex_blended_normal`) needs a
    // template that draws one (`..._normal`): drawn by a template without it, the base's normal
    // map lay under the second layer too. School's dirt and rubble over its wooden floors
    // showed the boards' grooves, lit by the sun and the probes' reflections as polished wood
    // (45 of its 87 blends; the owner, 2026-11-28: "the glossy ground floor").
    let blend_normal = g_stage(donor).and_then(|s| s.named("effect")).is_some_and(|e| flag(e, "use_vertex_blended_normal") && text(e, "texture_vertex_blended_normal").is_some());
    let blend_keys = |category: Category| -> Vec<String> {
        let Some(effect) = g_stage(donor).and_then(|s| s.named("effect")) else { return Vec::new() };
        if !matches!(category, Category::VertexBlend { .. }) {
            return Vec::new();
        }
        let technique = number(effect, "vertex_blend_technique").unwrap_or(0.0) as i32;
        let mask = if flag(effect, "use_tiled_vertex_blended_mask") { "_tiled_mask" } else { "" };
        let key = format!("{}_technique{technique}{mask}", category.key());
        if blend_normal { vec![format!("{key}_normal"), key] } else { vec![key] }
    };
    let lookup = |category: Category| {
        let metal_key = format!("{}_metal", if usage.vertex_colour { vc_key(category) } else { category.key().to_owned() });
        let metal_template = metalness.as_ref().and_then(|_| templates.get(&metal_key));
        metal_template
            .map(|t| (t, true))
            .or_else(|| blend_keys(category).iter().find_map(|k| templates.get(k)).map(|t| (t, false)))
            .or_else(|| if usage.vertex_colour { templates.get(&vc_key(category)) } else { None }.map(|t| (t, false)))
            .or_else(|| templates.get(category.key()).map(|t| (t, false)))
    };
    let ((template_path, template), metal_template) = loop {
        if let Some(found) = lookup(category) {
            break found;
        }
        let (instead, loss) = category.fallback().with_context(|| format!("no template for category {}", category.key()))?;
        notes.push(format!("the manifest names no {} template: {loss}", category.key()));
        category = instead;
    };
    if usage.vertex_colour {
        ensure!(
            matches!(
                template.named("material").and_then(|m| m.named("g_stage")).and_then(|g| g.named("with_static_vertex_color_meshes")).map(|v| v.named("value").unwrap_or(v)),
                Some(ConfigValue::Boolean(true))
            ) || !matches!(
                category,
                Category::Opaque
                    | Category::OpaqueTwoSided
                    | Category::VertexColour { .. }
                    | Category::VertexBlend { .. }
                    | Category::AlphaTest
                    | Category::AlphaTestTwoSided
                    | Category::Foliage
                    | Category::GlassCutout
            ),
            "template {template_path} for vertex-colour {} meshes is not compiled for them; declare {}",
            category.key(),
            vc_key(category)
        );
    }
    if blend_normal && matches!(category, Category::VertexBlend { .. }) {
        let draws = template.named("material").and_then(|m| m.named("g_stage")).and_then(|g| g.named("effect")).is_some_and(|e| flag(e, "use_vertex_blended_normal"));
        if !draws {
            notes.push(format!(
                "vertex blend: template {template_path} draws no second-layer normal map (declare {}): the base's lies under the second layer",
                blend_keys(category).first().map_or("", String::as_str)
            ));
        }
    }
    let mut root = template.clone();
    match category {
        Category::Decal | Category::ProjectedDecal => {
            let stage = stages(donor)
                .into_iter()
                .find(|s| s.contains("decal"))
                .unwrap();
            let effect = donor
                .named("material")
                .and_then(|m| m.named(&stage))
                .and_then(|s| s.named("effect"))
                .context("decal has no effect")?;
            let albedo = text(effect, "t_albedo")
                .or_else(|| text(effect, "texture_diffuse"))
                .context("decal binds no albedo")?;
            if category == Category::Decal {
                // The native multiply decal draws its texture as emissive
                // through a multiply blend.
                set_effect(&mut root, "forward", "texture_emissive", ConfigValue::String(albedo.into()))?;
            } else {
                set_effect(&mut root, "decals", "texture_diffuse", ConfigValue::String(albedo.into()))?;
                let normal = text(effect, "t_normal")
                    .filter(|_| flag(effect, "use_t_normal"))
                    .unwrap_or(default_normal);
                set_effect(&mut root, "decals", "texture_normal", ConfigValue::String(normal.into()))?;
                if let Some(ConfigValue::Float4(c)) = value_of(effect, "albedo_color") {
                    set_effect(&mut root, "decals", "constant_diffuse", ConfigValue::Float4(*c))?;
                }
            }
        }
        Category::Terrain => bail!("terrain materials are converted per layer"),
        Category::Glass | Category::Water => {
            notes.push(format!("drawn with native {template_path} as it is (0.69d forward shading has no 0.26 counterpart)"));
        }
        _ => {
            let effect = g_stage(donor)
                .and_then(|s| s.named("effect"))
                .context("material has no g_stage effect")?;
            let albedo = text(effect, "t_albedo").context("material binds no albedo")?;
            let albedo = albedo.to_owned();
            let normal = text(effect, "t_normal")
                .filter(|_| flag(effect, "use_t_normal"))
                .map(str::to_owned);
            let stage = "g_stage";
            set_effect(&mut root, stage, "texture_diffuse", ConfigValue::String(albedo.clone()))?;
            if effect_flag(&root, stage, "use_nmap") {
                let n = normal.clone().unwrap_or_else(|| default_normal.to_owned());
                set_effect(&mut root, stage, "texture_normal", ConfigValue::String(n.clone()))?;
                // Unused unless a template switch enables them; keep them on
                // this material's own maps rather than another material's.
                for field in ["texture_detail_normal", "texture_alphablended_normal"] {
                    if effect_text(&root, stage, field).is_some() {
                        set_effect(&mut root, stage, field, ConfigValue::String(n.clone()))?;
                    }
                }
            }
            let smoothness_map = text(effect, "t_smoothness")
                .filter(|_| flag(effect, "use_t_smoothness"))
                .map(str::to_owned);
            let max = number(effect, "max_smoothness").unwrap_or(1.0);
            let min = number(effect, "min_smoothness").unwrap_or(0.0);
            let constant = number(effect, "smoothness").unwrap_or(0.5);
            // With a map 0.69d never reads the constant (`g_stage_default.ps`:
            // `min + (max - min) * map.g`): a template that cannot draw the map
            // would draw that unused value instead (0.8 on Rudnya's rusty
            // sheet metal, which its map makes nearly matte: a wet shine).
            ensure!(
                smoothness_map.is_none() || effect_flag(&root, stage, "use_troughness"),
                "{template_path}, the {} template, draws no gloss map and {} binds a smoothness map; declare a template with use_troughness",
                category.key(),
                albedo
            );
            if effect_flag(&root, stage, "use_troughness") {
                match &smoothness_map {
                    Some(map) => {
                        set_effect(&mut root, stage, "texture_roughness", ConfigValue::String(map.clone()))?;
                        set_effect(&mut root, stage, "constant_roughness_min", ConfigValue::Float(gloss.end(min)))?;
                        set_effect(&mut root, stage, "constant_roughness_max", ConfigValue::Float(gloss.end(max)))?;
                    }
                    None => {
                        // A flat channel: min == max makes the tap irrelevant.
                        let v = gloss.constant(constant);
                        set_effect(&mut root, stage, "texture_roughness", ConfigValue::String(albedo.clone()))?;
                        set_effect(&mut root, stage, "constant_roughness_min", ConfigValue::Float(v))?;
                        set_effect(&mut root, stage, "constant_roughness_max", ConfigValue::Float(v))?;
                    }
                }
            } else if root
                .named("material")
                .and_then(|m| m.named(stage))
                .and_then(|s| s.named("effect"))
                .and_then(|e| e.named("constant_roughness"))
                .is_some()
            {
                set_effect(&mut root, stage, "constant_roughness", ConfigValue::Float(gloss.constant(constant)))?;
            }
            if effect_flag(&root, stage, "use_tspecular_intensity") {
                let map = smoothness_map.clone().unwrap_or_else(|| albedo.clone());
                set_effect(&mut root, stage, "texture_specular_intensity", ConfigValue::String(map))?;
            }
            // 0.69d grass is lit through by its sun alone, in the sun's
            // direction and shadow (the environment's translucency_dir_power
            // 25); 0.26g's composition adds translucency x (0.02 of the sun,
            // unshadowed, + a sky term under the leaf) to every grass pixel,
            // so the grass under Cologne's bridge glowed yellow (58,70,37
            // where 0.69d is 28,43,30). Off for 0.69d grass (the permutation
            // ships: Cologne's grass drew so, no shader error in the log).
            if category == Category::Grass && gloss == Gloss::Smoothness && effect_flag(&root, stage, "use_ttranslucency") {
                set_effect(&mut root, stage, "use_ttranslucency", ConfigValue::Boolean(false))?;
                notes.push("grass: no translucency (0.26g's composition lights it through unshadowed; 0.69d's back-light follows the sun)".into());
            }
            if effect_flag(&root, stage, "use_ttranslucency") {
                let map = text(effect, "t_translucency")
                    .filter(|_| flag(effect, "use_t_translucency"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| albedo.clone());
                set_effect(&mut root, stage, "texture_translucency", ConfigValue::String(map))?;
            }
            if effect_flag(&root, stage, "use_alpha_test") {
                if let Some(r) = number(effect, "alpha_ref") {
                    set_effect(&mut root, stage, "alpha_ref", ConfigValue::Float(r))?;
                }
            }
            if let Category::VertexBlend { .. } | Category::VertexColour { .. } = category {
                let blends = matches!(category, Category::VertexBlend { .. });
                let blend_diffuse = text(effect, "texture_vertex_blended_diffuse")
                    .filter(|_| blends)
                    .map(str::to_owned)
                    .unwrap_or_else(|| albedo.clone());
                let blend_normal = text(effect, "texture_vertex_blended_normal")
                    .filter(|_| blends)
                    .map(str::to_owned)
                    .or_else(|| normal.clone())
                    .unwrap_or_else(|| default_normal.to_owned());
                for (field, value) in [
                    ("texture_vertex_blended_diffuse", blend_diffuse),
                    ("texture_vertex_blended_normal", blend_normal),
                ] {
                    // A template that draws the second layer's normal map takes
                    // the donor's even where its own field is empty.
                    let drawn = field == "texture_vertex_blended_normal" && effect_flag(&root, stage, "use_vertex_blended_normal");
                    if effect_text(&root, stage, field).is_some() || drawn {
                        set_effect(&mut root, stage, field, ConfigValue::String(value))?;
                    }
                }
                if effect_text(&root, stage, "texture_vertex_blended_tiled_mask").is_some() {
                    let mask = text(effect, "texture_vertex_blended_tiled_mask")
                        .filter(|_| blends)
                        .map(str::to_owned)
                        .unwrap_or_else(|| albedo.clone());
                    set_effect(&mut root, stage, "texture_vertex_blended_tiled_mask", ConfigValue::String(mask))?;
                }
                // The blend's own numbers. Both builds weigh the base layer by
                // `sat(pow(w, (1 - mask)^2 falloff) strength)` with the mask
                // turned and scaled by its rotation and UV scale, and sample the
                // second layer at the UV times its tile (0.69d
                // `g_stage_default.ps`, 0.26g `gbuffer_pass.ps`): the donor's
                // values, where the template draws the same technique with the
                // same mask switch (else the formula differs and the template's
                // stay, noted).
                if blends {
                    let same = number(effect, "vertex_blend_technique") == effect_value(&root, stage, "vertex_blend_technique").and_then(|v| match v {
                        ConfigValue::Integer(i) => Some(*i as f32),
                        ConfigValue::Float(f) => Some(*f),
                        _ => None,
                    }) && flag(effect, "use_tiled_vertex_blended_mask") == effect_flag(&root, stage, "use_tiled_vertex_blended_mask");
                    if same {
                        for field in [
                            "constant_vertex_blended_strength",
                            "constant_vertex_blended_falloff",
                            "constant_vertex_blended_textures_tile",
                            "constant_tiled_mask_uv_scale",
                            "constant_tiled_mask_uv_rotation",
                        ] {
                            // In the template's own type (an integer stays one
                            // where the value is whole).
                            let value = match (number(effect, field), effect_value(&root, stage, field)) {
                                (Some(v), Some(ConfigValue::Integer(_))) if v.fract() == 0.0 => ConfigValue::Integer(v as i32),
                                (Some(v), Some(_)) => ConfigValue::Float(v),
                                _ => continue,
                            };
                            set_effect(&mut root, stage, field, value)?;
                        }
                    } else {
                        notes.push("vertex blend: the template's technique or tiled-mask switch differs from the donor's; its blend constants are kept".into());
                    }
                    if let Some(note) = blend_cut(effect, &mut root, stage, same)? {
                        notes.push(note);
                    }
                }
            }
            if let Some(ConfigValue::Float4(c)) = value_of(effect, "albedo_color") {
                if root
                    .named("material")
                    .and_then(|m| m.named(stage))
                    .and_then(|s| s.named("effect"))
                    .and_then(|e| e.named("constant_diffuse"))
                    .is_some()
                {
                    set_effect(&mut root, stage, "constant_diffuse", ConfigValue::Float4(*c))?;
                }
            }
            // A metal: the build makes the surface's diffuse and Fresnel
            // maps from its metalness and the albedo (`MetalSource`).
            if let Some(map) = &metalness {
                let colour = match value_of(effect, "albedo_color") {
                    Some(ConfigValue::Float4(c)) => [c[0], c[1], c[2]].map(|v| v.max(0.0).powf(2.2)),
                    _ => [1.0; 3],
                };
                metal = Some(MetalSource { albedo: albedo.clone(), metalness: map.clone(), colour });
                let _ = metal_template;
            } else if gloss == Gloss::Smoothness {
                // 0.69d without a map and a constant `metalness` of at most
                // 0.1 (0.02 and 0.04 on most): Fresnel 0.04 + m (A - 0.04), a
                // dielectric's 0.04 within 0.1 (A - 0.04). Above it the
                // surface is a metal (`Metalness::Constant`, above).
                flat_fresnel(&mut root, stage, 0.04)?;
            }
            if gloss == Gloss::Smoothness {
                // 0.69d has no specular scale or map: 0.26's at 1 (its sun
                // highlight still carries 1/pi of 0.69d's energy).
                for (field, value) in [("constant_specular_color_multiplier", 1.0), ("constant_specular_intensity_min", 1.0), ("constant_specular_intensity_max", 1.0)] {
                    if matches!(effect_value(&root, stage, field), Some(ConfigValue::Float(_))) {
                        set_effect(&mut root, stage, field, ConfigValue::Float(value))?;
                    }
                }
                if matches!(effect_value(&root, stage, "constant_specular_color"), Some(ConfigValue::Float4(_))) {
                    set_effect(&mut root, stage, "constant_specular_color", ConfigValue::Float4([1.0; 4]))?;
                }
            }
            for (switch, what) in [
                ("use_parallax", "parallax"),
                ("use_displacement", "displacement"),
                ("use_fuzziness", "fuzziness"),
                ("use_t_normal_detail", "detail normal"),
                ("use_t_albedo_detail", "detail albedo"),
                ("use_subsurface_scattering", "subsurface scattering"),
                ("use_flicker", "flicker"),
                ("use_emission_flicker", "emission flicker"),
                ("use_uv_sequence", "UV sequence"),
            ] {
                if flag(effect, switch) {
                    notes.push(format!("{what} is not reproduced (template switch kept)"));
                }
            }
            // Emission (a screen, a lit bulb): 0.69d's own texture and colour
            // in 0.26's g_stage emission, from whichever stage has it.
            let emission = ["g_stage", "forward"]
                .iter()
                .filter_map(|st| donor.named("material")?.named(st)?.named("effect"))
                .find(|e| flag(e, "use_emission") && flag(e, "use_t_emission"));
            if let Some(e) = emission
                && let Some(t) = text(e, "t_emission")
            {
                let colour = match value_of(e, "emission_color") {
                    Some(ConfigValue::Float4(c)) => *c,
                    _ => [1.0; 4],
                };
                set_effect(&mut root, stage, "use_emissive", ConfigValue::Boolean(true))?;
                set_effect(&mut root, stage, "texture_emissive", ConfigValue::String(t.replace('\\', "/")))?;
                set_effect(&mut root, stage, "constant_emissive", ConfigValue::Float4(colour))?;
                set_effect(&mut root, stage, "constant_emissive_multiplier", ConfigValue::Float(number(e, "emission_intensity").unwrap_or(1.0)))?;
                notes.push(format!("emission: {t} as 0.26's g_stage emissive"));
            }
        }
    }
    Ok(ConvertedMaterial {
        root,
        template: template_path.clone(),
        category,
        notes,
        metal,
    })
}

/// A donor-lit scene's emission as 0.69d draws it (its forward effect,
/// constants from 0x53d758; `g_stage` has none): `t_emission * colour^2.2 *
/// 2^(EV_m - 3)` cd/m^2, `EV_m = exposure_value + (EV + autoexposure_bias -
/// exposure_value) * autoexposure_factor` at the scene's exposure `EV`, an
/// additive one (blend mode 2) times its alpha (`transparency`). 0.26 adds
/// its emission unlit, `constant_emissive * multiplier * texture`, with no
/// gamma: the colour linear, the multiplier in the scene's scale.
fn donor_emission(donor: &ConfigValue, converted: &mut ConvertedMaterial, scale: LightScale, ev: f32) -> Result<()> {
    let Some(e) = donor.named("material").and_then(|m| m.named("forward")).and_then(|s| s.named("effect")) else { return Ok(()) };
    if !(flag(e, "use_emission") && flag(e, "use_t_emission")) {
        return Ok(());
    }
    let Some(stage) = ["g_stage", "forward"].into_iter().find(|st| effect_flag(&converted.root, st, "use_emissive")) else { return Ok(()) };
    let own = number(e, "exposure_value").unwrap_or(13.0);
    let ev_m = own + (ev + number(e, "autoexposure_bias").unwrap_or(0.0) - own) * number(e, "autoexposure_factor").unwrap_or(0.0);
    let alpha = match number(e, "blend_mode").unwrap_or(0.0) as i32 {
        1 | 2 => number(e, "transparency").unwrap_or(1.0).clamp(0.0, 1.0),
        _ => 1.0,
    };
    let colour = match value_of(e, "emission_color") {
        Some(ConfigValue::Float4(c)) => [c[0].max(0.0).powf(2.2), c[1].max(0.0).powf(2.2), c[2].max(0.0).powf(2.2), 1.0],
        _ => [1.0; 4],
    };
    let multiplier = 2f32.powf(ev_m - 3.0) * scale.0 * alpha;
    set_effect(&mut converted.root, stage, "constant_emissive", ConfigValue::Float4(colour))?;
    set_effect(&mut converted.root, stage, "constant_emissive_multiplier", ConfigValue::Float(multiplier))?;
    converted.notes.push(format!("emission: 0.69d's at its exposure value {ev_m} (alpha {alpha}) in the scene's scale: multiplier {multiplier:.3}, linear colour"));
    Ok(())
}

/// The map-wide probe volume a donor-lit map gets (`donor_lighting`).
const MAP_WIDE_PROBE: &str = "env_and_lights/probes/global";

/// 0.69d's water program for 0.26g (shaders/forward_water_069d.ps, the pack
/// water-069d), in place of 0.26g's forward_water for a material that names
/// it (skhid-srp patch 221).
pub const WATER_069D_PROGRAM: &str = "forward_water_069d";

/// The share of 0.69d's in-scattered sunlight (`scattering_color * E * (1 -
/// e^-a d)`) the program draws: 0.69d's program multiplies by a material
/// constant whose source field its bytecode does not name; fitted on
/// Cologne's river against 0.69d's frames (ground_03's deep water).
pub const WATER_069D_IN_SCATTERING: f32 = 0.35;

/// The keys skhid-srp patch 221 reads in a 0.69d water material's
/// `material.forward.effect`: the program (`srp_pixel_shader`), 0.69d's
/// normal map in t_normal_map (`srp_textures`, a `texture_path` the build's
/// texture rewrite names), and its parameters as the program's float4s
/// (`srp_constants`; their layout is the program's `water_069d_*`):
/// layer0/1 (tile u, tile v, scroll u, scroll v), sine0/1 (sine tile,
/// speed, amplitude; detail_factor, smoothness), scattering (the linear
/// scattering colour, the scattering coefficient), medium (the extinction
/// coefficient, 1 / fade depth, the probe's multiplier 1,
/// `WATER_069D_IN_SCATTERING`).
fn water_069d_program(root: &mut ConfigValue, e: &ConfigValue, scattering_color: [f32; 3]) -> Result<()> {
    use crate::binary_config::NamedValue;
    let n = |key: &str, default: f32| number(e, key).unwrap_or(default);
    let entry = |fields: Vec<(&str, ConfigValue)>| ConfigValue::Named(fields.into_iter().map(|(name, value)| NamedValue { name: name.into(), value }).collect());
    let float4 = |name: &str, v: [f32; 4]| entry(vec![("name", ConfigValue::String(name.into())), ("value", ConfigValue::Indexed(v.iter().map(|x| ConfigValue::Float(*x)).collect()))]);
    let linear = scattering_color.map(|c| c.max(0.0).powf(2.2));
    let fade = n("fade_depth", 0.05).max(0.001);
    let constants = vec![
        float4("water_069d_layer0", [n("uv_tiling_u_factor_0", 1.0), n("uv_tiling_v_factor_0", 1.0), n("uv_scroll_u_direction_0", 0.0), n("uv_scroll_v_direction_0", 0.0)]),
        float4("water_069d_layer1", [n("uv_tiling_u_factor_1", 1.0), n("uv_tiling_v_factor_1", 1.0), n("uv_scroll_u_direction_1", 0.0), n("uv_scroll_v_direction_1", 0.0)]),
        float4("water_069d_sine0", [n("sine_tile_factor_0", 0.0), n("sine_speed_0", 0.0), n("sine_amplitude_0", 0.0), n("detail_factor", 1.0)]),
        float4("water_069d_sine1", [n("sine_tile_factor_1", 0.0), n("sine_speed_1", 0.0), n("sine_amplitude_1", 0.0), n("smoothness", 0.95)]),
        float4("water_069d_scattering", [linear[0], linear[1], linear[2], n("scattering_coefficient", 0.0)]),
        float4("water_069d_medium", [n("extinction_coefficient", 0.0), 1.0 / fade, 1.0, WATER_069D_IN_SCATTERING]),
    ];
    let base = "material.forward.effect";
    root.set_path(&format!("{base}.srp_pixel_shader"), entry(vec![("from", ConfigValue::String("forward_water".into())), ("to", ConfigValue::String(WATER_069D_PROGRAM.into()))]))?;
    root.set_path(&format!("{base}.srp_constants"), ConfigValue::Indexed(constants))?;
    if let Some(normal) = text(e, "t_normal").filter(|_| flag(e, "use_t_normal")) {
        root.set_path(
            &format!("{base}.srp_textures"),
            ConfigValue::Indexed(vec![entry(vec![("slot", ConfigValue::String("t_normal_map".into())), ("texture_path", ConfigValue::String(normal.replace('\\', "/")))])]),
        )?;
    }
    Ok(())
}

/// 0.69d water's in-scattered sunlight over 0.26's opaque fog colour, per
/// unit of `scattering_color` (linear) times the sun's illuminance.
pub const WATER_SCATTER_SHARE: f32 = 0.14;
/// 0.26's `wave_fog_density` per unit of 0.69d's `extinction_coefficient`.
pub const WATER_DENSITY_PER_EXTINCTION: f32 = 0.47;

/// 0.69d water (`forward_water_stage_default.ps`) in 0.26's
/// `forward_water.ps` terms: `water_fog_color` and `wave_fog_density`.
///
/// 0.69d blends over the scene by its depth `d` under the surface with
/// alpha `1 - e^-ad + 1 - e^-bd` and adds `scattering_color * E * (1 - e^-ad)`,
/// `E` the sun's illuminance (`sun colour * SOLAR`, `sun_radiance` times pi):
/// the water is lit by the sun, a clear river turns its colour with depth.
/// 0.26 draws `lerp(fog colour, scene, T)` with
/// `T = min(1, e^(2 - 15 density min(20 sqrt(d / 1000), 1)))` (`d` its view
/// depth under the surface, metres; saturating at 2.5 m) and a fog colour
/// as it is, unlit. So the fog colour is the linear scattering colour times
/// the scene's sun illuminance (`sun` is `E / pi` in the light scale) times
/// `WATER_SCATTER_SHARE`, and the density `WATER_DENSITY_PER_EXTINCTION`
/// times the extinction: both fitted on Cologne's river against 0.69d's own
/// frames (the shallows' bed clear, the deep water teal; docs/porting-water.md).
pub fn donor_water_look(scattering_color: [f32; 3], extinction: f32, sun: [f32; 3]) -> ([f32; 4], f32) {
    let fog = std::array::from_fn(|c| if c == 3 { 1.0 } else { scattering_color[c].max(0.0).powf(2.2) * sun[c] * std::f32::consts::PI * WATER_SCATTER_SHARE });
    (fog, extinction.max(0.0) * WATER_DENSITY_PER_EXTINCTION)
}

/// 0.69d cuts an alpha-tested blend by its second layer's alpha where that
/// layer is not considered opaque (`consider_blended_albedo_opaque` false);
/// 0.26g's programs only cut by the base layer. The selector is the blend
/// strength, as skhid's `v021d-vertex-blend@4` reads it (resource-porter
/// `weather_fog_021::vertex_blend::blend_cut`, on the lighting packs' line).
pub const BLEND_CUT_LINEAR: i32 = -21069;

/// The strength that selects the masked cut with `strength` (`-(2^25 + strength * 2^17)`).
pub fn blend_cut_masked(strength: f32) -> Option<i32> {
    let encoded = -(33_554_432.0f64 + strength as f64 * 131_072.0);
    ((0.0..256.0).contains(&strength) && encoded == encoded.round() && (encoded as f32) as f64 == encoded).then_some(encoded as i32)
}

/// Select 0.69d's cut on a converted alpha-tested blend, from the donor's
/// own flags (technique 1, `g_stage_default.ps`): without a tiled mask and
/// with the base layer opaque, `alpha = B.a + w (1 - B.a)` on the raw vertex
/// weight; with a tiled mask and neither layer opaque,
/// `alpha = B.a + W (mask - B.a)` on the masked weight. `same`: the template
/// draws the donor's technique and mask switch (its blend numbers are the
/// donor's). A note for what is selected or left as 0.26g cuts it.
fn blend_cut(effect: &ConfigValue, root: &mut ConfigValue, stage: &str, same: bool) -> Result<Option<String>> {
    let cuts_by_second = flag(effect, "use_alpha_test")
        && flag(effect, "alpha_test_consider_vertex_blend")
        && !flag(effect, "consider_blended_albedo_opaque")
        && number(effect, "vertex_blend_technique") != Some(2.0);
    if !cuts_by_second {
        return Ok(None);
    }
    let template_cuts = effect_flag(root, stage, "use_alpha_test") && effect_flag(root, stage, "alpha_test_consider_vertex_blend");
    let technique = number(effect, "vertex_blend_technique").unwrap_or(0.0);
    let mask = flag(effect, "use_tiled_vertex_blended_mask");
    let base_opaque = flag(effect, "consider_albedo_opaque");
    let typed = |root: &ConfigValue, field: &str, v: f32| match effect_value(root, stage, field) {
        Some(ConfigValue::Integer(_)) if v.fract() == 0.0 => Some(ConfigValue::Integer(v as i32)),
        Some(_) => Some(ConfigValue::Float(v)),
        None => None,
    };
    let selector = match (template_cuts, technique == 1.0, mask, base_opaque) {
        (true, true, false, true) => {
            // The weight is the raw vertex alpha whatever the template's
            // mask; the second layer keeps its own tile.
            if let Some(tile) = number(effect, "constant_vertex_blended_textures_tile")
                && let Some(value) = typed(root, "constant_vertex_blended_textures_tile", tile)
            {
                set_effect(root, stage, "constant_vertex_blended_textures_tile", value)?;
            }
            Some((BLEND_CUT_LINEAR, "the raw vertex weight, the base layer opaque"))
        }
        (true, true, true, false) if same && effect_flag(root, stage, "use_tiled_vertex_blended_mask") => {
            let strength = number(effect, "constant_vertex_blended_strength").unwrap_or(1.0);
            let encoded = blend_cut_masked(strength).with_context(|| format!("blend strength {strength} has no exact masked-cut encoding"))?;
            Some((encoded, "the masked weight, the tiled mask as the base layer's alpha"))
        }
        _ => None,
    };
    let Some((value, what)) = selector else {
        return Ok(Some(format!(
            "vertex blend: 0.69d cuts it by its second layer's alpha (technique {technique}, tiled mask {mask}, base opaque {base_opaque}); not converted, 0.26g cuts by the base layer"
        )));
    };
    let field = "constant_vertex_blended_strength";
    let written = match effect_value(root, stage, field) {
        Some(ConfigValue::Integer(_)) => ConfigValue::Integer(value),
        Some(_) => ConfigValue::Float(value as f32),
        None => bail!("the template has no {field}"),
    };
    set_effect(root, stage, field, written)?;
    Ok(Some(format!("vertex blend: 0.69d's cut by the second layer's alpha ({what}), strength selector {value} (v021d-vertex-blend@4)")))
}

/// One Fresnel value on a converted material, whether its template draws a
/// constant or a map's range.
fn flat_fresnel(root: &mut ConfigValue, stage: &str, value: f32) -> Result<()> {
    for field in ["constant_fresnel", "constant_fresnel_min", "constant_fresnel_max"] {
        if matches!(effect_value(root, stage, field), Some(ConfigValue::Float(_))) {
            set_effect(root, stage, field, ConfigValue::Float(value))?;
        }
    }
    Ok(())
}

/// A converted material's metal surface: 0.69d's albedo map, its metalness
/// and its linear albedo multiplier (`albedo_color^2.2`), from which the build
/// makes 0.26's diffuse and Fresnel maps (`surface::metal_maps`).
#[derive(Clone, Debug, PartialEq)]
pub struct MetalSource {
    pub albedo: String,
    pub metalness: Metalness,
    pub colour: [f32; 3],
}

/// A 0.69d light's `luminous_power` when its object has none (lumen): the light
/// class's constructor default.
const DONOR_LUMINOUS_POWER: f32 = 1200.0;

/// The most metalness a 0.69d material without a map has and is still drawn
/// as a dielectric (Fresnel 0.04, within 0.1 (A - 0.04) of 0.69d's).
const DIELECTRIC_METALNESS: f32 = 0.1;

/// A metal surface's metalness: 0.69d's map (`t_metalness`), or its constant
/// `metalness` over the whole surface.
#[derive(Clone, Debug, PartialEq)]
pub enum Metalness {
    Map(String),
    Constant(f32),
}

impl Metalness {
    /// The part of the made maps' name that tells this metalness.
    fn key(&self) -> String {
        match self {
            Metalness::Map(map) => plain_texture(map.rsplit('/').next().unwrap_or(map)),
            Metalness::Constant(m) => format!("m{:03}", (m.clamp(0.0, 1.0) * 100.0).round() as u32),
        }
    }
}

impl std::fmt::Display for Metalness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Metalness::Map(map) => f.write_str(map),
            Metalness::Constant(m) => write!(f, "constant metalness {m}"),
        }
    }
}

/// 0.46c2 materials still name their maps as 0.26 does (`texture_diffuse`,
/// `use_nmap`, `texture_roughness`: 0.26's gloss channel); 0.69d renamed them
/// (`t_albedo`, `use_t_normal`, `t_smoothness`). Every field 0.69d reads is
/// added under its 0.69d name, so `categorize` and `convert_material` read
/// both builds alike; the manifest's `roughness_scale` is then 1 (the values
/// are 0.26's already).
pub fn vocabulary_046(root: &mut ConfigValue) {
    const NAMES: [(&str, &str); 14] = [
        ("texture_diffuse", "t_albedo"),
        ("use_tdiffuse", "use_t_albedo"),
        ("texture_normal", "t_normal"),
        ("use_nmap", "use_t_normal"),
        ("texture_roughness", "t_smoothness"),
        ("use_troughness", "use_t_smoothness"),
        ("constant_roughness", "smoothness"),
        ("constant_roughness_min", "min_smoothness"),
        ("constant_roughness_max", "max_smoothness"),
        ("texture_translucency", "t_translucency"),
        ("use_ttranslucency", "use_t_translucency"),
        ("constant_diffuse", "albedo_color"),
        ("use_tditail_diffuse", "use_t_albedo_detail"),
        ("use_tparallax", "use_parallax"),
    ];
    let Some(ConfigValue::Named(stages)) = root.named_mut("material") else { return };
    for stage in stages {
        let Some(ConfigValue::Named(fields)) = stage.value.named_mut("effect") else { continue };
        for (old, new) in NAMES {
            if fields.iter().any(|f| f.name == new) {
                continue;
            }
            if let Some(field) = fields.iter().find(|f| f.name == old).cloned() {
                fields.push(NamedValue { name: new.into(), value: field.value });
            }
        }
    }
}

/// 0.46c2 exports surfaces without a game material (render-only background
/// models) with an empty name and id 0; 0.26 writes its 65535 sentinel.
fn unassigned_046(settings: &mut ConfigValue) {
    let Some(ConfigValue::Named(entries)) = settings.named_mut("game_material_settings") else { return };
    for entry in entries {
        if matches!(entry.value.named("game_material_name"), Some(ConfigValue::String(n)) if n.is_empty()) {
            if let Some(id) = entry.value.named_mut("game_material_id") {
                *id = ConfigValue::Integer(65_535);
            }
        }
    }
}

/// Every texture-valued effect field of a converted material.
/// A map of 0.26's own terrain effect (`g_stage_terrain`), as the build
/// brings 0.69d's to it (`surface::raw_view`, `surface::linear_overlay_detail`).
#[derive(Clone, Debug, PartialEq)]
enum TerrainMap {
    /// A layer's colour, sampled raw by 0.26 and as sRGB by 0.69d.
    Colour,
    /// The detail map laid over the layers; `layers`: their 0.69d colour maps.
    Detail { layers: Vec<String> },
    /// Data both builds sample alike (the mask, normal and height maps).
    Data,
}

impl TerrainMap {
    fn of(field: &str) -> Self {
        if field.starts_with("texture_diffuse_") {
            TerrainMap::Colour
        } else if field.starts_with("texture_detail_") {
            TerrainMap::Detail { layers: Vec::new() }
        } else {
            TerrainMap::Data
        }
    }
}

/// The textures a `g_stage_terrain` material binds, by field, its detail
/// maps with the colour maps they are laid over.
fn terrain_effect_textures(root: &ConfigValue) -> Vec<(String, String, TerrainMap)> {
    let mut fields = Vec::new();
    if let Some(ConfigValue::Named(entries)) = g_stage(root).and_then(|s| s.named("effect")) {
        for entry in entries.iter().filter(|e| e.name.starts_with("texture_")) {
            if let Some(ConfigValue::String(t)) = Some(entry.value.named("value").unwrap_or(&entry.value)) {
                if !t.is_empty() {
                    fields.push((entry.name.clone(), t.replace('\\', "/")));
                }
            }
        }
    }
    let colours: Vec<String> = fields.iter().filter(|(f, _)| TerrainMap::of(f) == TerrainMap::Colour).map(|(_, t)| t.clone()).collect();
    fields
        .into_iter()
        .map(|(field, t)| {
            let kind = match TerrainMap::of(&field) {
                TerrainMap::Detail { .. } => TerrainMap::Detail { layers: colours.clone() },
                other => other,
            };
            (field, t, kind)
        })
        .collect()
}

fn bound_textures(root: &ConfigValue) -> Vec<String> {
    let mut result = Vec::new();
    if let Some(ConfigValue::Named(stages)) = root.named("material") {
        for stage in stages {
            if let Some(ConfigValue::Named(fields)) = stage.value.named("effect") {
                for field in fields {
                    if field.name.starts_with("texture_") || field.name.ends_with("_texture") {
                        if let Some(ConfigValue::String(s)) =
                            Some(field.value.named("value").unwrap_or(&field.value))
                        {
                            if !s.is_empty() {
                                result.push(s.replace('\\', "/"));
                            }
                        }
                    }
                }
            }
        }
    }
    result
}

/// Template fields naming textures that ship in neither build (native
/// templates keep such names in fields their switches leave unused) are
/// pointed at the material's own diffuse, so every bound name resolves.
fn fill_missing_textures(root: &mut ConfigValue, exists: &dyn Fn(&str) -> bool, cube: &str) -> Result<Vec<String>> {
    let mut fallback = None;
    if let Some(ConfigValue::Named(stages)) = root.named("material") {
        for stage in stages {
            if let Some(effect) = stage.value.named("effect") {
                for field in ["texture_diffuse", "texture_emissive"] {
                    if let Some(t) = text(effect, field).filter(|t| exists(t)) {
                        fallback.get_or_insert_with(|| t.to_owned());
                    }
                }
            }
        }
    }
    let fallback = fallback.unwrap_or_else(|| cube.to_owned());
    ensure!(exists(&fallback), "diffuse {fallback} exists in neither build");
    let mut replaced = Vec::new();
    if let Some(ConfigValue::Named(stages)) = root.named_mut("material") {
        for stage in stages {
            if let Some(ConfigValue::Named(fields)) = stage.value.named_mut("effect") {
                for field in fields {
                    if !(field.name.starts_with("texture_") || field.name.ends_with("_texture")) {
                        continue;
                    }
                    let slot = if matches!(field.value, ConfigValue::Named(_)) {
                        field.value.named_mut("value")
                    } else {
                        Some(&mut field.value)
                    };
                    if let Some(ConfigValue::String(t)) = slot {
                        if !t.is_empty() && !exists(&t.replace('\\', "/")) {
                            replaced.push(format!("{}={t}", field.name));
                            *t = if field.name.contains("reflection") || field.name.contains("cubemap") {
                                cube.to_owned()
                            } else {
                                fallback.clone()
                            };
                        }
                    }
                }
            }
        }
    }
    Ok(replaced)
}

// ---------------------------------------------------------------------------
// Terrain
// ---------------------------------------------------------------------------

/// Decode one BC1/BC3 texel block row-major into RGBA (top mip only).
fn decode_bc(bytes: &[u8]) -> Result<(usize, usize, Vec<[u8; 4]>)> {
    let (width, height, _, fourcc) = dds_info(bytes)?;
    let (w, h) = (width as usize, height as usize);
    let block = match &fourcc {
        b"DXT1" => 8,
        b"DXT5" => 16,
        _ => bail!("cannot decode {:?}", String::from_utf8_lossy(&fourcc)),
    };
    ensure!(w % 4 == 0 && h % 4 == 0, "odd texture size");
    ensure!(bytes.len() >= 128 + (w / 4) * (h / 4) * block, "truncated texture");
    let mut out = vec![[0u8; 4]; w * h];
    let c565 = |c: u16| {
        let r = ((c >> 11) & 31) as u32;
        let g = ((c >> 5) & 63) as u32;
        let b = (c & 31) as u32;
        [(r * 255 / 31) as u8, (g * 255 / 63) as u8, (b * 255 / 31) as u8]
    };
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let o = 128 + (by * (w / 4) + bx) * block;
            let mut alpha = [255u8; 16];
            let co = if block == 16 {
                let a0 = bytes[o] as u32;
                let a1 = bytes[o + 1] as u32;
                let bits = u64::from_le_bytes([
                    bytes[o + 2], bytes[o + 3], bytes[o + 4], bytes[o + 5], bytes[o + 6], bytes[o + 7], 0, 0,
                ]);
                let palette: [u32; 8] = if a0 > a1 {
                    [a0, a1, (6 * a0 + a1) / 7, (5 * a0 + 2 * a1) / 7, (4 * a0 + 3 * a1) / 7, (3 * a0 + 4 * a1) / 7, (2 * a0 + 5 * a1) / 7, (a0 + 6 * a1) / 7]
                } else {
                    [a0, a1, (4 * a0 + a1) / 5, (3 * a0 + 2 * a1) / 5, (2 * a0 + 3 * a1) / 5, (a0 + 4 * a1) / 5, 0, 255]
                };
                for (i, a) in alpha.iter_mut().enumerate() {
                    *a = palette[((bits >> (3 * i)) & 7) as usize] as u8;
                }
                o + 8
            } else {
                o
            };
            let c0 = u16::from_le_bytes([bytes[co], bytes[co + 1]]);
            let c1 = u16::from_le_bytes([bytes[co + 2], bytes[co + 3]]);
            let bits = u32::from_le_bytes(bytes[co + 4..co + 8].try_into().unwrap());
            let (p0, p1) = (c565(c0), c565(c1));
            let mix = |a: u8, b: u8, wa: u32, wb: u32| ((a as u32 * wa + b as u32 * wb) / (wa + wb)) as u8;
            let palette: [[u8; 3]; 4] = if c0 > c1 || block == 16 {
                [p0, p1, std::array::from_fn(|i| mix(p0[i], p1[i], 2, 1)), std::array::from_fn(|i| mix(p0[i], p1[i], 1, 2))]
            } else {
                [p0, p1, std::array::from_fn(|i| mix(p0[i], p1[i], 1, 1)), [0, 0, 0]]
            };
            for i in 0..16 {
                let p = palette[((bits >> (2 * i)) & 3) as usize];
                let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                out[y * w + x] = [p[0], p[1], p[2], alpha[i]];
            }
        }
    }
    Ok((w, h, out))
}

/// Whether a donor texture shows the same image as 0.26's file: the same
/// size, and per 4x4 block (one compressed block, whose mean colour a
/// re-encode of the same source keeps) the mean RGBA within 2 levels on
/// average, no channel's mean over the image moved by 1.5 or more, and 99% of
/// blocks within 12 levels in every channel (an edit painted into a corner
/// is not the same image). 0.69d re-encoded the textures it kept from 0.26:
/// those differ by about 1 level, its retouched ones by 3 to 60.
fn native_same_image(donor: &[u8], native: &[u8]) -> Result<bool> {
    let (Ok((w, h, a)), Ok((nw, nh, b))) = (decode_bc(donor), decode_bc(native)) else {
        return Ok(false);
    };
    if (w, h) != (nw, nh) {
        return Ok(false);
    }
    let blocks = (w / 4) * (h / 4);
    ensure!(blocks > 0, "empty texture");
    let mut block_max = Vec::with_capacity(blocks);
    let (mut sum, mut means) = (0.0f64, [0.0f64; 8]);
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let mut m = [0.0f32; 8];
            for i in 0..16 {
                let o = (by * 4 + i / 4) * w + bx * 4 + i % 4;
                for c in 0..4 {
                    m[c] += f32::from(a[o][c]) / 16.0;
                    m[4 + c] += f32::from(b[o][c]) / 16.0;
                }
            }
            let d: [f32; 4] = std::array::from_fn(|c| (m[c] - m[4 + c]).abs());
            sum += f64::from(d.iter().sum::<f32>()) / 4.0;
            block_max.push(d.iter().copied().fold(0.0f32, f32::max));
            for (acc, v) in means.iter_mut().zip(m) {
                *acc += f64::from(v);
            }
        }
    }
    let n = blocks as f64;
    let shift = (0..4).map(|c| (means[c] - means[4 + c]).abs() / n).fold(0.0f64, f64::max);
    block_max.sort_by(f32::total_cmp);
    let p99 = block_max[(blocks - 1) * 99 / 100];
    Ok(sum / n < 2.0 && shift < 1.5 && p99 < 12.0)
}

/// Layer weights of the 0.69d layered terrain at a mask texel: channels
/// R, G, B, A weigh layers 1..4 over the base layer 0.
fn layer_weights(texel: [u8; 4]) -> [f32; 5] {
    let mut w = [0.0f32; 5];
    let mut remaining = 1.0f32;
    // Later layers paint over earlier ones.
    for layer in (1..5).rev() {
        let a = texel[layer - 1] as f32 / 255.0;
        w[layer] = remaining * a;
        remaining *= 1.0 - a;
    }
    w[0] = remaining;
    w
}

/// Dominant terrain layer of a terrain mesh, sampling the blend mask at every
/// vertex (mask UV = mesh UV / tile factor).
fn dominant_layer(
    geometry: &[u8],
    mask: &(usize, usize, Vec<[u8; 4]>),
    tile: f32,
    invert_v: bool,
) -> Result<(usize, [f32; 5])> {
    let s = stride(geometry).context("terrain is not static geometry")?;
    let count = u32::from_le_bytes(geometry[8..12].try_into().unwrap()) as usize;
    let mut total = [0.0f32; 5];
    let (w, h, texels) = mask;
    for v in geometry[12..12 + count * s].chunks_exact(s) {
        let uv = [24, 26].map(|o| half_to_f32(u16::from_le_bytes([v[o], v[o + 1]])));
        let mut u = uv[0] / tile;
        let mut t = uv[1] / tile;
        if invert_v {
            t = 1.0 - t;
        }
        u = u.clamp(0.0, 0.999_999);
        t = t.clamp(0.0, 0.999_999);
        let texel = texels[(t * *h as f32) as usize * w + (u * *w as f32) as usize];
        for (acc, x) in total.iter_mut().zip(layer_weights(texel)) {
            *acc += x;
        }
    }
    let n = count.max(1) as f32;
    let share = total.map(|x| x / n);
    let best = (0..5)
        .max_by(|a, b| share[*a].total_cmp(&share[*b]))
        .unwrap();
    Ok((best, share))
}

/// Add a vertex colour to a static mesh whose alpha carries the weight of
/// the `base` layer against `blended` (0.26 colored-static vertex blending
/// draws the blend map with weight 1 - occlusion, occlusion being the
/// colour's fourth component). RGB stays white.
fn blend_colours(geometry: &[u8], mask: &(usize, usize, Vec<[u8; 4]>), tile: f32, base: usize, blended: usize) -> Result<Vec<u8>> {
    let s = stride(geometry).context("terrain is not static geometry")?;
    ensure!(s == 28, "terrain already has vertex colours");
    let u = |o: usize| u32::from_le_bytes(geometry[o..o + 4].try_into().unwrap()) as usize;
    let (size, count) = (u(4), u(8));
    let (w, h, texels) = mask;
    let mut out = Vec::with_capacity(geometry.len() + count * 4);
    out.extend(3u32.to_le_bytes());
    out.extend(u32::try_from(4 + count * 32)?.to_le_bytes());
    out.extend(u32::try_from(count)?.to_le_bytes());
    for v in geometry[12..8 + size].chunks_exact(28) {
        let uv = [24, 26].map(|o| half_to_f32(u16::from_le_bytes([v[o], v[o + 1]])));
        let (x, y) = ((uv[0] / tile).clamp(0.0, 0.999_999), (uv[1] / tile).clamp(0.0, 0.999_999));
        let weights = layer_weights(texels[(y * *h as f32) as usize * w + (x * *w as f32) as usize]);
        let (a, b) = (weights[base], weights[blended]);
        let occlusion = if a + b > 1e-6 { a / (a + b) } else { 1.0 };
        out.extend_from_slice(v);
        out.extend([255, 255, 255, (occlusion * 255.0).round() as u8]);
    }
    out.extend_from_slice(&geometry[8 + size..]);
    Ok(out)
}

fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = ((h >> 10) & 31) as i32;
    let mantissa = (h & 1023) as f32;
    if exponent == 0 {
        sign * mantissa * 2f32.powi(-24)
    } else if exponent == 31 {
        f32::NAN
    } else {
        sign * (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15)
    }
}

// ---------------------------------------------------------------------------
// Scene
// ---------------------------------------------------------------------------

fn named(fields: Vec<(&str, ConfigValue)>) -> ConfigValue {
    ConfigValue::Named(
        fields
            .into_iter()
            .map(|(name, value)| NamedValue {
                name: name.into(),
                value,
            })
            .collect(),
    )
}

fn float3(object: &ConfigValue, field: &str) -> Result<[f32; 3]> {
    match object.named(field) {
        Some(ConfigValue::Float3(v)) if v.iter().all(|x| x.is_finite()) => Ok(*v),
        _ => bail!("object field {field} is not a finite float3"),
    }
}

fn integer(object: &ConfigValue, field: &str) -> Option<i32> {
    match object.named(field)? {
        ConfigValue::Integer(v) => Some(*v),
        ConfigValue::Float(v) => Some(*v as i32),
        _ => None,
    }
}

fn real(object: &ConfigValue, field: &str) -> Option<f32> {
    match object.named(field)? {
        ConfigValue::Integer(v) => Some(*v as f32),
        ConfigValue::Float(v) => Some(*v),
        _ => None,
    }
}

/// A particle that is a part of a composite object (`__type` "subobject"): 0.69d's project
/// writes every such part disabled (School: its 1894, the two bonfires' flames among the random
/// anomalies' zones and cores), and 0.69d draws the particle all the same (School's fireplaces
/// burn in the reference rig, `environment_and_lights/bonefire_01_with_fire/bonfire/bonfire`).
/// The other parts (an anomaly's damage zones, collision, core, artefact container) are the
/// random anomalies', switched on by its logic, and stay out.
fn composite_particle(object: &ConfigValue) -> bool {
    kind(object) == "particle" && string(object, "__type") == Some("subobject")
}

fn kind(object: &ConfigValue) -> &str {
    string(object, "game_object_type").unwrap_or("")
}

/// Native objects of a type in the template project (client and server).
fn templates_of<'a>(template: &'a ConfigValue, wanted: &str) -> Vec<&'a ConfigValue> {
    let mut result = Vec::new();
    if let Some(ConfigValue::Indexed(objects)) = template.named("client_objects") {
        result.extend(objects.iter().filter(|o| kind(o) == wanted));
    }
    if let Some(ConfigValue::Named(groups)) = template.named("server_objects") {
        for group in groups {
            if let ConfigValue::Indexed(objects) = &group.value {
                result.extend(objects.iter().filter(|o| kind(o) == wanted));
            }
        }
    }
    result
}

fn first_template(template: &ConfigValue, wanted: &str) -> Result<ConfigValue> {
    templates_of(template, wanted)
        .first()
        .map(|o| (*o).clone())
        .with_context(|| format!("template project has no {wanted}"))
}


/// A map's environment probes.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MapProbes {
    /// The donor's volumes on native cubemaps: the template's largest sphere
    /// probe over the map, and per donor folder a template probe
    /// (`classes`, first prefix wins). Matte water (0.69d smoothness below
    /// 0.5: cave puddles) reflects the template probe `matte_water`.
    Native {
        classes: Vec<ProbeClass>,
        #[serde(default)]
        matte_water: Option<String>,
        /// Keep 0.69d ambient lights, scaled so their median matches the
        /// template's (off by default: 0.26's only darken).
        #[serde(default)]
        ambient_lights: bool,
    },
    /// The donor's own light (`donor_lighting`): every probe volume with its
    /// cubemap re-encoded for 0.26 (`DonorProbe`) and the irradiance cubemap
    /// 0.26 reads evaluated from its SH coefficients, every ambient light as
    /// a 0.26 ambient light, the sun, all in one scale (`LightScale`). 0.26
    /// has no sky light, so the donor's largest probe is also the map-wide
    /// sphere. Matte water reflects the donor probe `matte_water`.
    Donor {
        #[serde(default)]
        matte_water: Option<String>,
    },
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeClass {
    pub prefix: String,
    /// `full_name` of a probe in the template project.
    pub native: String,
}

/// A 0.69d probe's lighting data (`lighting::DonorProbe`).
fn donor_probe(object: &ConfigValue) -> Result<DonorProbe> {
    let full_name = string(object, "full_name").unwrap_or("environment_probe");
    let texture = string(object, "texture").with_context(|| format!("{full_name}: no texture"))?.replace('\\', "/");
    let mut sh = [[0.0; 3]; 9];
    for (i, c) in sh.iter_mut().enumerate() {
        *c = float3(object, &format!("sh_coefficient_{i}")).with_context(|| format!("{full_name}: SH coefficient {i}"))?;
    }
    Ok(DonorProbe {
        texture,
        capture_exposure_value: real(object, "capture_exposure_value").unwrap_or(13.0),
        directional_factor: real(object, "directional_factor").unwrap_or(0.5),
        multiplier: real(object, "multiplier").unwrap_or(1.0).max(0.0),
        sh,
    })
}

/// A donor-lit scene's tone (`super::tone`): its exposure profile, selected
/// by the environment's `mie_fog_base_height`, and the grading texture the
/// build makes for it on the header of the template's own (`like`).
#[derive(Clone, Debug)]
pub struct SceneTone {
    pub tone: super::tone::Tone,
    pub exposure: super::tone::Exposure,
    pub like: String,
}

/// The grading texture a donor-lit scene's environment names (under the
/// port's namespace).
const GRADING_TEXTURE: &str = "color_grading/day";

/// A donor-lit scene's exposure marker: `mie_fog_base_height` 33000 plus the
/// donor's level number. Every native shader reads that field only as
/// `min(1, exp((base - eye_y) * falloff))`, which is 1 for an eye below the
/// base, so a height above every camera changes nothing by itself;
/// resource-porter's lighting pack keeps the markers apart (0.21 scenes are
/// below -32000, London's 32909 to 32929).
fn exposure_marker(level: &str) -> Result<f32> {
    let number: u32 = level.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().with_context(|| format!("no level number in {level}"))?;
    Ok(33000.0 + number as f32)
}

/// The exposure marker of 0.69d's lobby (`lobby_scene/day`), above every
/// map's (33000 plus a level number).
const LOBBY_EXPOSURE_MARKER: f32 = 33100.0;

/// The radius of a donor-lit lobby's map-wide sphere: everything it shows
/// outside the donor's probes, to its horizon (the tree belts 300 m out), is
/// lit by the largest of them.
const LOBBY_HORIZON: f32 = 1000.0;

/// A probe cubemap pair made for 0.26: `textures/<ns>/<texture>.dds` from
/// the donor probe's cube and `<texture>_diffuse.dds` from its SH.
#[derive(Clone, Debug)]
pub struct GeneratedProbe {
    /// The volume's `full_name` in the scene.
    pub full_name: String,
    pub texture: String,
    pub probe: DonorProbe,
    pub scale: LightScale,
}

/// A donor-lit scene's sun.
#[derive(Clone, Copy, Debug)]
pub struct SceneSun {
    /// The radiance of a white surface facing it (`E / pi`), per channel, in
    /// the light scale.
    pub radiance: [f32; 3],
}

/// One 0.26 probe volume of a donor-lit map.
struct LitVolume {
    full_name: String,
    volume: Volume,
    texture: String,
    probe: DonorProbe,
    reflection: ProbeReflection,
    tier: ProbeTier,
}

/// What a probe's cube reflects in 0.26.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ProbeReflection {
    /// 0.69d's own `specular_multiplier` (the map-wide sphere: 1).
    Own(f32),
    /// 0.69d reflected nothing from this probe (`specular_multiplier` -1, its
    /// default, which its probe constant clamps to 0). 0.26's own models
    /// (weapons, hands, characters: dark albedo, Fresnel-map materials) take
    /// their light in shade from the probe's reflection and draw black under
    /// a probe with 0, so it reflects its cube at 1 here. The cube is the
    /// light of where it was captured (Vostok's map-size "fake" boxes share
    /// the outdoor one), so a darkening ambient light over it darkens the
    /// reflection as it does the diffuse (`NativeLight::darkens_reflections`).
    StandIn,
}

impl ProbeReflection {
    fn of(donor: Option<f32>) -> Self {
        match donor {
            Some(m) if m > 0.0 => Self::Own(m),
            _ => Self::StandIn,
        }
    }

    fn multiplier(self) -> f32 {
        match self {
            Self::Own(m) => m,
            Self::StandIn => 1.0,
        }
    }
}

/// 0.69d's probe tiers (`layer`, render properties +214h): it averages the probes of a tier by
/// their weights, `sum(w L) / max(W, 1)`, draws the detail tier (layer 2) first and each tier below
/// only where `1 - W` of the ones above remains (`environment_probe_stage::execute` 0x20050B200;
/// `compose_local_probe_lighting.ps` scales the local tier by `saturate(1 - W_detail)`). 0.26 lerps
/// every probe over the ones before it; skhid's exe patch 203 draws the local tier and then the
/// detail tier over it as 0.69d does, for the probes this marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeTier {
    /// Layer 0, and the map-wide sphere: 0.26's own draw.
    Global,
    /// Layer 1 or 2: the radius below 0 marks it for patch 203 (`tiered_probe_radius`), with
    /// its tier and its falloff.
    Tiered { layer: TierLayer, falloff: ProbeFalloff },
}

/// A tiered probe's tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TierLayer {
    /// Layer 1, 0.69d's local tier.
    Local,
    /// Layer 2, 0.69d's detail tier, drawn after the local one and over it.
    Detail,
}

/// A tiered probe's falloff as 0.69d's `environment_probe.ps` draws it: per axis `(1 - t)^power`
/// over the side width, and with `gradient_attenuation` times `saturate(0.5 - 0.5 y)^power` along
/// its local y (`cb4[1].w` the power, `cb4[2].w > 0.5` the gradient).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProbeFalloff {
    /// `attenuation_power` in twentieths, 1 to 127 (0.05 to 6.35; 0.69d's default 1: 20;
    /// Cologne's 0.1, School's 2 and 6).
    twentieths: u8,
    gradient: bool,
}

impl ProbeFalloff {
    fn of(object: &ConfigValue, full_name: &str) -> Result<ProbeFalloff> {
        let power = real(object, "attenuation_power").unwrap_or(1.0);
        let twentieths = (power * 20.0).round();
        ensure!(
            (1.0..=127.0).contains(&twentieths) && (twentieths / 20.0 - power).abs() < 1e-4,
            "{full_name}: attenuation_power {power}: patch 203's tier programs draw 0.05 to 6.35 in steps of 0.05"
        );
        Ok(ProbeFalloff { twentieths: twentieths as u8, gradient: matches!(object.named("gradient_attenuation"), Some(ConfigValue::Boolean(true))) })
    }
}

impl ProbeTier {
    fn of(object: &ConfigValue, full_name: &str) -> Result<ProbeTier> {
        let layer = match integer(object, "layer").unwrap_or(0) {
            0 => return Ok(ProbeTier::Global),
            1 => TierLayer::Local,
            2 => TierLayer::Detail,
            layer => bail!("{full_name}: probe layer {layer}: 0.69d has layers 0 to 2"),
        };
        Ok(ProbeTier::Tiered { layer, falloff: ProbeFalloff::of(object, full_name)? })
    }
}

/// A detail probe's radius is below this: the sort (largest first) puts the detail tier after
/// the local one, and patch 203 tells them apart by it (`probe_tiers.rs` `DETAIL_RADIUS`).
const DETAIL_RADIUS: f32 = -1024.0;

/// A tiered probe's radius for patch 203: below 0 (the mark),
/// `-(1024 detail + 1 + K + (c + 0.5) / 1024)` with `K = floor(511 / (1 + R))` of the sort radius
/// `R`, so the sort (largest first) and the forward models' choice (the smallest radius whose box
/// holds them) keep 0.26's order in a tier, and `c = shape + 4 gradient + 8 twentieths`, the
/// shape (0 a box, 1 a cylinder about local y, 2 a sphere, each drawn on the box around it) and
/// the falloff the `environment_probe_tier_falloff_*` programs draw. The engine adds a tie-breaker
/// of 0 to 0.1 to every probe's radius (a hash of its address, the render probe's +380h), so the
/// fraction does not reach a program through `light_range`: patch 203 reads the radius with the
/// tie taken off, parses `c` and sends it as `light_range`, the side width as `inner_radius`
/// (three-maps-021-lighting@28). The sort and the tiers read only the sign and whether it is below
/// `DETAIL_RADIUS` (the tie keeps both).
fn tiered_probe_radius(volume: &Volume, layer: TierLayer, falloff: ProbeFalloff) -> Result<f32> {
    let shape = match volume.shape {
        Shape::Box { .. } => 0,
        Shape::Cylinder { .. } => 1,
        Shape::Sphere { .. } => 2,
    };
    ensure!(falloff.twentieths <= 127, "attenuation_power above 6.35");
    let code = shape + 4 * u32::from(falloff.gradient) + 8 * u32::from(falloff.twentieths);
    let rank = (511.0 / (1.0 + volume.sort_radius())).floor();
    let base = match layer {
        TierLayer::Local => 0.0,
        TierLayer::Detail => -DETAIL_RADIUS,
    };
    Ok(-(base + 1.0 + rank + (code as f32 + 0.5) / 1024.0))
}

/// Put a 0.69d tiered probe on `volume` for patch 203: a box (a cylinder's or a sphere's
/// circumscribed one, the programs cut the shape out of it), the marked radius, no smart attenuation (the four box
/// effects without it are the ones with tier techniques).
fn place_tiered_probe(native: &mut ConfigValue, volume: &Volume, full_name: &str, layer: TierLayer, falloff: ProbeFalloff) -> Result<()> {
    place_volume(native, volume, full_name)?;
    let scale = match volume.shape {
        Shape::Box { half } => half,
        Shape::Cylinder { radius, half_height } => [radius, half_height, radius],
        Shape::Sphere { radius } => [radius; 3],
    };
    native.set_path("geometry", ConfigValue::Integer(1))?;
    native.set_path("scale", ConfigValue::Float3(scale))?;
    native.set_path("radius", ConfigValue::Float(tiered_probe_radius(volume, layer, falloff).with_context(|| full_name.to_owned())?))?;
    native.set_path("smart_attenuation", ConfigValue::Boolean(false))?;
    Ok(())
}

struct DonorLighting {
    /// In 0.26's drawing order (largest first): the map-wide sphere, then
    /// the donor's probes.
    volumes: Vec<LitVolume>,
    /// The donor's ambient lights as 0.26 draws them, by `full_name`.
    lights: Vec<(String, NativeLight)>,
    /// How many of them add light, brighten (drawn as adding the share of
    /// the light under them) and darken.
    counts: [usize; 3],
}

/// The volume of a 0.69d probe or ambient light (scale = half extents).
fn donor_volume(object: &ConfigValue, side_width_field: &str) -> Result<Volume> {
    let scale = float3(object, "scale")?;
    let shape = match integer(object, "geometry").unwrap_or(0) {
        0 | 3 => Shape::Sphere { radius: scale.iter().cloned().fold(0.0, f32::max) },
        2 => Shape::Cylinder { radius: scale[0].max(scale[2]), half_height: scale[1] },
        _ => Shape::Box { half: scale },
    };
    Ok(Volume {
        centre: float3(object, "position")?,
        rotation: float3(object, "rotation")?,
        shape,
        side_width: real(object, side_width_field).unwrap_or(0.5),
    })
}

/// A 0.69d ambient light: type 0 adds `illuminance` (klux) as
/// `illuminance * 1000 / pi * colour^2.2` (cd/m^2 off a white surface),
/// type 1 multiplies by `multiplier * colour^2.2` (`ambient_light_*.ps`).
fn donor_light(object: &ConfigValue) -> Result<(DonorLight, [f32; 3])> {
    let colour = float3(object, "color").unwrap_or([1.0; 3]);
    let linear = colour.map(|c| c.max(0.0).powf(2.2));
    let effect = if integer(object, "type") == Some(1) {
        let m = real(object, "multiplier").unwrap_or(1.0);
        LightEffect::Multiply { factor: linear.map(|c| c * m) }
    } else {
        let e = real(object, "illuminance").unwrap_or(1.0) * 1000.0 / std::f32::consts::PI;
        LightEffect::Add { radiance: linear.map(|c| c * e) }
    };
    let facing = matches!(object.named("dot_normal"), Some(ConfigValue::Boolean(true)))
        .then(|| Facing { cutoff: real(object, "dot_normal_cutoff").unwrap_or(0.0), power: real(object, "dot_normal_power").unwrap_or(1.0) });
    let gradient = matches!(object.named("gradient_attenuation"), Some(ConfigValue::Boolean(true)));
    let light = DonorLight { volume: donor_volume(object, "side_width")?, effect, attenuation_power: real(object, "attenuation_power").unwrap_or(1.0), facing, gradient };
    Ok((light, colour))
}

/// Put a 0.26 probe or ambient light on `volume`.
fn place_volume(native: &mut ConfigValue, volume: &Volume, full_name: &str) -> Result<()> {
    native.set_path("position", ConfigValue::Float3(volume.centre))?;
    native.set_path("rotation", ConfigValue::Float3(volume.rotation))?;
    native.set_path("pivot", ConfigValue::Float3([0.0; 3]))?;
    let (geometry, scale, radius) = match volume.shape {
        Shape::Sphere { radius } => (0, [1.0; 3], radius),
        Shape::Box { half } => (1, half, volume.sort_radius()),
        // 0.26 has no cylinder: the box of the same footprint area (corners
        // reach 1.25 radii, not the circumscribed square's 1.41), so a dark
        // disk does not darken a square's corners round it.
        Shape::Cylinder { radius, half_height } => {
            let side = radius * std::f32::consts::PI.sqrt() / 2.0;
            (1, [side, half_height, side], volume.sort_radius())
        }
    };
    native.set_path("geometry", ConfigValue::Integer(geometry))?;
    native.set_path("scale", ConfigValue::Float3(scale))?;
    native.set_path("radius", ConfigValue::Float(radius))?;
    if native.named("probe_side_width").is_some() {
        native.set_path("probe_side_width", ConfigValue::Float(volume.side_width))?;
    }
    let name = full_name.rsplit('/').next().unwrap_or(full_name);
    native.set_path("name", ConfigValue::String(name.into()))?;
    native.set_path("full_name", ConfigValue::String(full_name.into()))?;
    if native.named("is_temporary").is_some() {
        native.set_path("is_temporary", ConfigValue::Boolean(false))?;
    }
    Ok(())
}

/// A texture name without signs (the porter's surface folders avoid them).
fn plain_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// Where players can be, as far as a light's fade goes: the ground box
/// (x, z) around every respawn point the donor has, of every mode. Players
/// walk between the bases, so the box holds the rooms between them. A
/// light's distance to the spawns themselves dropped room lights 0.69d shows
/// to a player who walks in: Vostok's 12 hospital and window fills (30 and
/// 40 m fades, 35 to 49 m from the nearest spawn), School's gym fill (60 m,
/// 63 m).
#[derive(Clone, Copy, Debug)]
struct PlayArea {
    min: [f32; 2],
    max: [f32; 2],
}

impl PlayArea {
    fn of_donor(donor: &ConfigValue) -> Result<Option<PlayArea>> {
        let Some(respawns) = donor.named("server_objects").and_then(|s| s.named("respawn_points")) else { return Ok(None) };
        let mut area: Option<PlayArea> = None;
        for spawn in array(respawns)? {
            let p = float3(spawn, "position")?;
            let a = area.get_or_insert(PlayArea { min: [p[0], p[2]], max: [p[0], p[2]] });
            a.min = [a.min[0].min(p[0]), a.min[1].min(p[2])];
            a.max = [a.max[0].max(p[0]), a.max[1].max(p[2])];
        }
        Ok(area)
    }

    /// The ground distance from a point to the area (0 inside).
    fn distance(&self, at: [f32; 3]) -> f32 {
        let dx = (self.min[0] - at[0]).max(at[0] - self.max[0]).max(0.0);
        let dz = (self.min[1] - at[2]).max(at[2] - self.max[1]).max(0.0);
        (dx * dx + dz * dz).sqrt()
    }
}

/// 0.69d fades an ambient light out beyond its `fade_out_distance` from the
/// camera; 0.26's lights have no such fade. A light farther than that from
/// everywhere players can be (`ambient_light_chaes`, 430 m, over the power
/// plant 444 m out of Rudnya's spawn box) never shows in play, and kept it
/// would light the backdrop for good. Every other light shows to a player who
/// walks near it, whatever the distance to the spawns.
fn faded_out_in_play(object: &ConfigValue, area: Option<&PlayArea>) -> bool {
    let (Some(fade), Ok(at), Some(area)) = (real(object, "fade_out_distance"), float3(object, "position"), area) else { return false };
    area.distance(at) > fade
}

/// 0.69d's probes and ambient lights as 0.26's own objects.
///
/// Probes: every donor probe keeps its volume, cube and SH; 0.26 draws them
/// largest first, each over the ones before by its falloff. The map-wide
/// sphere (`map_wide`: 0.26 lights open ground with one, 0.69d has none)
/// takes the donor's largest probe.
///
/// Lights, in `scale` (0.26's units): 0.69d adds `E / pi` or multiplies the
/// light under it (`ambient_light_additive.ps`, `_multiplicative.ps`); 0.26
/// adds with an intensity above 1 and multiplies towards its colour below
/// (`ambient_light.ps`), through a target that cannot hold more than 1. So an
/// adding light adds, a darkening one multiplies, and a brightening one
/// (factor above 1) adds the share it brightens by of the probe light under
/// its centre.
fn donor_lighting(probes: &[&ConfigValue], objects: &[ConfigValue], area: Option<&PlayArea>, map_wide: Volume, scale: LightScale) -> Result<DonorLighting> {
    let size = |v: &Volume| match v.shape {
        Shape::Sphere { radius } => radius.powi(3) * 4.19,
        Shape::Box { half } => 8.0 * half[0] * half[1] * half[2],
        Shape::Cylinder { radius, half_height } => 6.28 * radius * radius * half_height,
    };
    let mut pending: Vec<(String, Volume, DonorProbe, ProbeReflection, ProbeTier)> = Vec::new();
    for object in probes {
        let full_name = string(object, "full_name").unwrap_or("environment_probe").to_owned();
        let specular = ProbeReflection::of(real(object, "specular_multiplier"));
        let tier = ProbeTier::of(object, &full_name)?;
        pending.push((full_name, donor_volume(object, "probe_side_width")?, donor_probe(object)?, specular, tier));
    }
    let largest = pending
        .iter()
        .max_by(|a, b| size(&a.1).total_cmp(&size(&b.1)).then_with(|| b.0.cmp(&a.0)))
        .context("donor has no environment probe")?
        .2
        .clone();
    // 0.26's order: larger first; the map-wide sphere first of all.
    pending.sort_by(|a, b| b.1.sort_radius().total_cmp(&a.1.sort_radius()));
    pending.insert(0, (MAP_WIDE_PROBE.into(), map_wide, largest, ProbeReflection::Own(1.0), ProbeTier::Global));
    let mut volumes: Vec<LitVolume> = Vec::new();
    let mut names = BTreeSet::new();
    for (full_name, volume, probe, reflection, tier) in pending {
        let base = probe.texture.rsplit('/').next().unwrap_or(&probe.texture);
        let stem = if volumes.is_empty() { "environment_probes/map_wide".to_owned() } else { format!("environment_probes/{}", plain_name(base)) };
        let mut texture = stem.clone();
        let mut n = 1;
        while !names.insert(texture.clone()) {
            n += 1;
            texture = format!("{stem}_{n}");
        }
        volumes.push(LitVolume { full_name, volume, texture, probe, reflection, tier });
    }

    let mut donor_lights = Vec::new();
    for object in objects.iter().filter(|o| kind(o) == "ambient_light") {
        if matches!(object.named("is_enabled"), Some(ConfigValue::Boolean(false))) || faded_out_in_play(object, area) {
            continue;
        }
        donor_lights.push((string(object, "full_name").unwrap_or("ambient_light").to_owned(), donor_light(object)?.0));
    }
    // The probe light under a point, averaged over every facing (0.69d
    // scene units): 0.69d draws its multiplying lights before the adding
    // ones, so they multiply the probes' light alone.
    let probe_at = |p: [f32; 3]| volumes.iter().rev().find(|v| v.volume.contains(p)).unwrap_or(&volumes[0]);
    let under = |p: [f32; 3]| -> [f32; 3] {
        let probe = &probe_at(p).probe;
        let k = probe.diffuse_scale() * 0.282_094_78;
        probe.sh[0].map(|c| (c * k).max(0.0))
    };
    let mut lights = Vec::new();
    let mut counts = [0; 3];
    for (full_name, light) in &donor_lights {
        let native = match light.effect {
            LightEffect::Add { radiance } => {
                counts[0] += 1;
                light.native_additive(radiance.map(|c| c * scale.0))
            }
            LightEffect::Multiply { factor } if factor.iter().all(|f| *f <= 1.0) => {
                counts[2] += 1;
                // 0.69d's darkening leaves a probe's own reflection alone; a
                // stand-in one (the outdoor cube over Vostok's repair hangar,
                // the diffuse there x0.18) darkens with the diffuse.
                light.native_multiply(factor, probe_at(light.volume.centre).reflection == ProbeReflection::StandIn)
            }
            LightEffect::Multiply { factor } => {
                counts[1] += 1;
                let below = under(light.volume.centre);
                light.native_additive(std::array::from_fn(|c| (factor[c] - 1.0).max(0.0) * below[c] * scale.0))
            }
        };
        lights.push((full_name.clone(), native.with_context(|| format!("ambient light {full_name}"))?));
    }
    Ok(DonorLighting { volumes, lights, counts })
}

/// A window as a donor light object (`WindowLight`): a spot outside the
/// opening aimed in and `tilt` degrees down, casting shadows, its luminous
/// power such that 0.69d's spot formula (`lighting::PointLight`) gives, on
/// its axis, `L A / (pi d^2)` off a white surface: the light of an opening of
/// area `A` and luminance `L` seen from `d`. `L` is the irradiance over pi of
/// the probe outside the opening facing out (what the opening looks out on).
fn window_light(w: &WindowLight, volumes: &[LitVolume]) -> Result<(ConfigValue, String)> {
    let n = w.outward;
    ensure!((n[0].abs() + n[1].abs() + n[2].abs() - 1.0).abs() < 1e-4 && n[1] == 0.0, "{}: outward is +x, -x, +z or -z", w.name);
    let v = volumes.iter().find(|v| v.full_name == w.probe).with_context(|| format!("{}: no probe {}", w.name, w.probe))?;
    let luminance = window_rgb(w, v);
    let peak = luminance.iter().cloned().fold(1e-6, f32::max);
    let area = w.size[0] * w.size[1];
    // 0.69d's spot: radiance(d) = P 1000 / pi^2 / d^2 on its axis.
    let power = luminance.iter().zip([0.2126, 0.7152, 0.0722]).map(|(c, y)| c * y).sum::<f32>() * area * std::f32::consts::PI / 1000.0;
    let colour = luminance.map(|c| (c / peak).powf(1.0 / 2.2));
    // Out of the opening by half its width, so the frame and the sill throw their shadows.
    let back = 0.5 * w.size[0].max(w.size[1]);
    let position = [w.centre[0] + back * n[0], w.centre[1], w.centre[2] + back * n[2]];
    // A spot looks along -y turned by `rotation` (left-handed, as 0.26g's own window
    // spots in lobby_scene/day: z -1.09 aims +x).
    let turn = (90.0 - w.tilt).to_radians();
    let rotation = match (n[0], n[2]) {
        (x, _) if x < 0.0 => [0.0, 0.0, -turn],
        (x, _) if x > 0.0 => [0.0, 0.0, turn],
        (_, z) if z < 0.0 => [turn, 0.0, 0.0],
        _ => [-turn, 0.0, 0.0],
    };
    let light = named(vec![
        ("game_object_type", ConfigValue::String("light".into())),
        ("full_name", ConfigValue::String(format!("environment_and_lights/windows/{}", w.name))),
        ("is_enabled", ConfigValue::Boolean(true)),
        ("position", ConfigValue::Float3(position)),
        ("rotation", ConfigValue::Float3(rotation)),
        ("scale", ConfigValue::Float3([1.0; 3])),
        ("color", ConfigValue::Float3(colour)),
        ("light_type", ConfigValue::Integer(1)),
        ("luminous_power", ConfigValue::Float(power)),
        ("range", ConfigValue::Float(w.range)),
        ("spot_umbra_angle", ConfigValue::Float(1.684)),
        ("spot_penumbra_angle", ConfigValue::Float(1.853)),
        ("is_cast_shadow", ConfigValue::Boolean(true)),
        ("shadow_map_size_index", ConfigValue::Integer(2)),
        ("diffuse_influence_factor", ConfigValue::Integer(1)),
    ]);
    let note = format!(
        "window {}: {:.2} m^2 looking out on {:.0} cd/m^2 ({}, facing {:?}) as a shadowed spot {back:.2} m outside, {:.1} degrees down: {power:.2} lm by 0.69d's spot formula",
        w.name, area, luminance.iter().zip([0.2126, 0.7152, 0.0722]).map(|(c, y)| c * y).sum::<f32>(), v.full_name, n, w.tilt
    );
    Ok((light, note))
}

/// What an opening looks out on (cd/m^2, rgb): its probe's irradiance over pi facing out.
fn window_rgb(w: &WindowLight, v: &LitVolume) -> [f32; 3] {
    let k = v.probe.diffuse_scale();
    v.probe.sh_eval(w.outward).map(|c| c * k)
}

fn window_luminance(w: &WindowLight, volumes: &[LitVolume]) -> Result<f32> {
    let v = volumes.iter().find(|v| v.full_name == w.probe).with_context(|| format!("{}: no probe {}", w.name, w.probe))?;
    Ok(luma(window_rgb(w, v)))
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Point every weather variant of a probe at one cubemap.
fn set_probe_texture(probe: &mut ConfigValue, texture: &str) -> Result<()> {
    probe.set_path("texture", ConfigValue::String(texture.into()))?;
    if let Some(ConfigValue::Named(variants)) = probe.named_mut("textures") {
        for v in variants {
            v.value = ConfigValue::String(texture.into());
        }
    }
    Ok(())
}

fn probe_texture(probe: &ConfigValue) -> Option<String> {
    probe
        .named("textures")
        .and_then(|t| string(t, "day_4"))
        .or_else(|| string(probe, "texture"))
        .map(str::to_owned)
}

/// Copy the transform and naming of a donor object onto a native clone.
fn place(native: &mut ConfigValue, donor: &ConfigValue, full_name: &str) -> Result<()> {
    for field in ["position", "rotation", "scale"] {
        native.set_path(field, ConfigValue::Float3(float3(donor, field)?))?;
    }
    native.set_path("pivot", ConfigValue::Float3([0.0; 3]))?;
    let name = full_name.rsplit('/').next().unwrap_or(full_name);
    native.set_path("name", ConfigValue::String(name.into()))?;
    native.set_path("full_name", ConfigValue::String(full_name.into()))?;
    if native.named("is_temporary").is_some() {
        native.set_path("is_temporary", ConfigValue::Boolean(false))?;
    }
    Ok(())
}

/// Copy donor values of fields the native object also has, with the same
/// value kind (numbers may change between integer and float encodings).
fn copy_shared(native: &mut ConfigValue, donor: &ConfigValue, fields: &[&str]) -> Result<()> {
    for field in fields {
        let (Some(old), Some(new)) = (native.named(field), donor.named(field)) else {
            continue;
        };
        let value = match (old, new) {
            (ConfigValue::Float(_), ConfigValue::Integer(v)) => ConfigValue::Float(*v as f32),
            (ConfigValue::Integer(_), ConfigValue::Float(v)) if v.fract() == 0.0 => {
                ConfigValue::Integer(*v as i32)
            }
            // A fractional value over the template's integer one stays the
            // donor's (a 0.25 m decal kept the template's 2 m).
            (ConfigValue::Integer(_), ConfigValue::Float(v)) => ConfigValue::Float(*v),
            (ConfigValue::Float(_), ConfigValue::Float(_))
            | (ConfigValue::Integer(_), ConfigValue::Integer(_))
            | (ConfigValue::Boolean(_), ConfigValue::Boolean(_))
            | (ConfigValue::String(_), ConfigValue::String(_))
            | (ConfigValue::Float3(_), ConfigValue::Float3(_))
            | (ConfigValue::Float4(_), ConfigValue::Float4(_)) => new.clone(),
            _ => continue,
        };
        native.set_path(field, value)?;
    }
    Ok(())
}

/// The 0.26 ambient light colour: an i32 with red in the low byte (A, B, G,
/// R from the top; `object_ambient_light::load`, skhid-srp renderer-026g.md
/// 5.4). Packed the other way round, a warm fill draws blue.
fn packed_colour(rgb: [f32; 3]) -> i32 {
    let c = |v: f32| ((v.clamp(0.0, 1.0) * 255.0).round() as u32) & 255;
    (0xff00_0000 | c(rgb[2]) << 16 | c(rgb[1]) << 8 | c(rgb[0])) as i32
}

/// The form an emitter plays its sound in, which its `resource_id` names
/// (the resource class: 256 a single sound, 257 a composite sound, 258 a
/// sound collection). The
/// game asks for that form under the sound's name, so the port must supply
/// that form: a collection id over a name 0.26 has only as a single sound
/// finds no collection config, and the collection cook reads the null config
/// (`sound_collection_cook::collection_config_loaded`, 0x5F65E). School
/// (v0.69) crashed so as its level started: 0.69d has `creaking_floor` and
/// `door_closed` both as a single sound and as a collection of it (its
/// emitters play the collection: the sound four times, a few seconds apart),
/// and the port imported the single only. A composite plays its items
/// (singles and collections, each with its own distances) at once: School's
/// two fireplaces play `scapes/lobby/fire` so in both builds (0.26's native
/// School too), and the port left them silent until the form was known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SoundForm {
    Single,
    Composite,
    Collection,
}

impl SoundForm {
    /// The form a donor emitter plays; None for another resource class.
    pub fn of_emitter(object: &ConfigValue) -> Option<Self> {
        match integer(object, "resource_id")? {
            256 => Some(Self::Single),
            257 => Some(Self::Composite),
            258 => Some(Self::Collection),
            _ => None,
        }
    }

    /// The form of a composite's or a collection's item (its `resource_type`).
    fn of_item(item: &ConfigValue) -> Option<Self> {
        match integer(item, "resource_type").unwrap_or(256) {
            256 => Some(Self::Single),
            257 => Some(Self::Composite),
            258 => Some(Self::Collection),
            _ => None,
        }
    }

    /// The file the game reads first for a sound of this form.
    fn config(self, name: &str) -> String {
        match self {
            Self::Single => format!("sounds/single/{name}.raw_options"),
            Self::Composite => format!("sounds/composite/{name}.composite_sound"),
            Self::Collection => format!("sounds/collections/{name}.sound_collection"),
        }
    }
}

/// Where a donor emitter's sound comes from, in the form the emitter plays
/// it (`SoundForm`): 0.26 ships it (0.69d kept most of 0.26's ambience under
/// the same names), or the donor's own files are imported. A single sound's
/// are `sounds/single/<name>.*` (an Ogg stream, its loudness track and
/// options with the same fields in both builds); a collection's are its
/// config (the same fields in both builds: its type, repeat rule and items,
/// each a single sound with its start offset and end delay ranges) and its
/// items' files where 0.26 does not ship them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundFiles {
    Native,
    Imported(Vec<String>),
}

impl SoundFiles {
    /// None when neither build can supply the sound in that form (a
    /// collection with an item neither build has).
    fn find(donor: &mut ResourceDb, target: &ResourceDb, name: &str, form: SoundForm) -> Result<Option<Self>> {
        if target.is_file(&form.config(name)) {
            return Ok(Some(Self::Native));
        }
        match form {
            SoundForm::Single => {
                let prefix = format!("sounds/single/{name}.");
                let files: Vec<String> = donor.paths_with_prefix(&prefix).filter(|p| donor.is_file(p)).map(str::to_owned).collect();
                Ok(files.iter().any(|p| p.ends_with(".raw_options")).then_some(Self::Imported(files)))
            }
            SoundForm::Composite => {
                // Its config (the same fields in both builds) and each item in its own form.
                let path = form.config(name);
                if !donor.is_file(&path) {
                    return Ok(None);
                }
                let composite = cfg(donor, &path)?;
                let items = composite
                    .named("composite_sound")
                    .and_then(|c| c.named("sound_items"))
                    .with_context(|| format!("{path}: no composite_sound/sound_items"))?;
                let mut files = vec![path.clone()];
                for item in array(items)? {
                    let item_name = string(item, "filename").with_context(|| format!("{path}: an item without a filename"))?;
                    let Some(item_form) = SoundForm::of_item(item) else { return Ok(None) };
                    match Self::find(donor, target, item_name, item_form)? {
                        Some(Self::Native) => {}
                        Some(Self::Imported(more)) => files.extend(more.into_iter().filter(|f| !files.contains(f)).collect::<Vec<_>>()),
                        None => return Ok(None),
                    }
                }
                Ok(Some(Self::Imported(files)))
            }
            SoundForm::Collection => {
                let path = form.config(name);
                if !donor.is_file(&path) {
                    return Ok(None);
                }
                let collection = cfg(donor, &path)?;
                let items = collection
                    .named("collection")
                    .and_then(|c| c.named("sound_items"))
                    .with_context(|| format!("{path}: no collection/sound_items"))?;
                let mut files = vec![path.clone()];
                for item in array(items)? {
                    let item_name = string(item, "filename").with_context(|| format!("{path}: an item without a filename"))?;
                    match Self::find(donor, target, item_name, SoundForm::Single)? {
                        Some(Self::Native) => {}
                        Some(Self::Imported(more)) => files.extend(more.into_iter().filter(|f| !files.contains(f)).collect::<Vec<_>>()),
                        None => return Ok(None),
                    }
                }
                Ok(Some(Self::Imported(files)))
            }
        }
    }
}

pub struct SceneReport {
    pub project: ConfigValue,
    /// Donor model names (without `models/`) referenced by render and
    /// collision instances.
    pub models: BTreeSet<String>,
    /// Model names referenced by vegetation layers.
    pub vegetation_models: BTreeSet<String>,
    /// Vegetation instance files relative to the level directory: the
    /// donor's name -> the emitted one.
    pub vegetation_files: BTreeMap<String, String>,
    /// Donor cubemaps the scene's probes name (lobbies with `LobbyProbes::Donor`).
    pub probe_textures: BTreeSet<String>,
    /// Probe cubemaps made for 0.26 (maps with `MapProbes::Donor`).
    pub generated_probes: Vec<GeneratedProbe>,
    /// The donor's exposure, grading and curve for a donor-lit map
    /// (`SceneTone`).
    pub tone: Option<SceneTone>,
    /// A donor-lit scene's light scale and the exposure it is fixed at (EV).
    pub light_scale: Option<(LightScale, f32)>,
    /// A donor-lit scene's sun.
    pub sun: Option<SceneSun>,
    /// Sounds the donor's emitters kept in the scene play (`sound_name`).
    pub sounds: BTreeSet<(String, SoundForm)>,
    /// Donor textures the environment names that the target lacks.
    pub environment_textures: BTreeSet<String>,
    pub decal_materials: BTreeSet<String>,
    pub counts: BTreeMap<String, usize>,
    pub notes: Vec<String>,
}

/// A 0.69d map's ambient occlusion: 0.69d's own fields, for skhid-srp exe
/// patch 240, which draws 0.69d's program (`ssao_generate.ps`: samples within
/// a radius in metres, counted by their angle to the surface's normal less
/// 0.25, faded out from 20 to 50 m) as `ssao_contact.ps` in 0.26g's SSAO pass,
/// reading `ao_radius` as its radius in metres and `ao_saturation` x 4 as its
/// exponent. 0.26g's own programs (screen-space offsets, a depth-ratio test, a
/// 4 x 4 rotation tile that leaves an 8-pixel grid at quality 1) read the
/// same two fields otherwise (skhid-srp renderer-026g.md 5.6); a map that
/// wants them sets ao_radius below 0. The donor's ssao_radius (1 m; School 2)
/// and ssao_intensity (4; School 3) as ao_radius and ao_saturation =
/// intensity / 4 (1: an integer where the template has one, which
/// build-content's type check keeps one; School 0.75).
fn ao_fields(donor_environment: &ConfigValue) -> Result<(f32, f32)> {
    let intensity = real(donor_environment, "ssao_intensity").context("the donor environment's ssao_intensity")?;
    let radius = real(donor_environment, "ssao_radius").context("the donor environment's ssao_radius")?;
    ensure!(intensity > 0.0 && radius > 0.0, "the donor's ssao_intensity {intensity} and ssao_radius {radius}");
    Ok((intensity / 4.0, radius))
}

/// A number in the template's encoding of the field: an integer stays an
/// integer (skhid-srp's build-content keeps every key at its type), so a
/// value it cannot hold stops the build.
fn number_like(template: Option<&ConfigValue>, field: &str, value: f32) -> Result<ConfigValue> {
    match template {
        Some(ConfigValue::Integer(_)) if value.fract() == 0.0 => Ok(ConfigValue::Integer(value as i32)),
        Some(ConfigValue::Integer(_)) => bail!("the template's {field} is an integer, which cannot hold {value}"),
        _ => Ok(ConfigValue::Float(value)),
    }
}

/// The environment fields of 0.26g (names the executable registers, all
/// read from `properties`), which 0.46c2's environment shares by name.
const ENVIRONMENT_026: &[&str] = &[
    "aberration_amount", "aberration_blue", "aberration_red", "ao_radius", "ao_saturation", "atmosphere_use_sun_illumination",
    "bloom_color", "bloom_intensity", "bloom_ratio", "blur_kernel", "bokeh_density", "bokeh_radius", "channel_blur_amount",
    "channel_blur_power", "cloud_distance", "color_grading_texture", "dof_blur_kernel", "dof_far_blurness_amount", "dof_focus_distance",
    "dof_focus_region", "dof_near_blurness_amount", "environment_probes_diffuse_intensity_multiplier",
    "environment_probes_specular_intensity_multiplier", "eye_adaptation_speed", "god_rays_attenuation", "god_rays_color_1",
    "god_rays_color_2", "god_rays_color_blend_power", "god_rays_intensity", "height_based_ambient_high_color",
    "height_based_ambient_high_limit", "height_based_ambient_low_color", "height_based_ambient_low_limit", "height_based_ambient_power",
    "image_grain_intensity", "image_grain_update_frequency", "lens_flares_mask_texture", "lens_flares_multiplier", "mie_fog_base_height",
    "mie_fog_bias", "mie_fog_color", "mie_fog_density", "mie_fog_falloff_height", "mie_fog_far_distance", "mie_fog_near_distance",
    "mie_fog_sun_color_falloff", "radial_blur_amount", "radial_blur_intensity", "radial_blur_power", "rain_random_base_offset",
    "rain_surface_intensity", "rain_v_scale", "rayleigh_fog_density", "rayleigh_fog_far_distance", "rayleigh_fog_near_distance",
    "sharpen_amount", "sky_clouds_blend_mode", "sky_clouds_color", "sky_clouds_fog_color", "sky_clouds_fog_power", "sky_clouds_fog_up_limit",
    "sky_clouds_normal_texture", "sky_clouds_rotation", "sky_clouds_rotation_speed", "sky_clouds_skylight", "sky_clouds_sunlight",
    "sky_clouds_texture", "sky_color_multiplier", "sky_shadows_moving_x", "sky_shadows_moving_y", "sky_shadows_texture", "sky_shadows_tiling",
    "stratosphere_intensity_multiplier", "stratosphere_rotation", "stratosphere_rotation_speed", "stratosphere_texture", "sun_angle",
    "sun_color", "sun_intensity", "sun_moon_billboard_color_intensity", "sun_moon_billboard_scale", "sun_position_azimut",
    "sun_shadow_filter_radius", "sun_shadow_penumbra", "sun_shadow_rain", "sun_size", "use_aberration", "use_ambient_occlusion",
    "use_bokeh_dof", "use_bokeh_template_image", "use_channel_blur", "use_color_grading_texture", "use_dynamic_lens_flare",
    "use_height_based_ambient", "use_image_grain", "use_radial_blur", "use_rain", "use_sharpen", "use_sky_clouds",
    "use_sky_clouds_lighting", "use_sky_shadows", "use_stratosphere", "use_sun", "use_sun_shadows", "vignette_effect_power",
    "wind_direction", "wind_strength",
];

/// Environment fields the 0.26 lobby template leaves out that 0.26g's maps
/// write as floats where 0.46c2 has integers (found by skhid-srp's
/// build-content, which keeps every key at 0.26g's type).
const ENVIRONMENT_FLOATS_026: &[&str] = &["wind_strength"];

fn model_of_reference(reference: &str) -> String {
    let normalized = reference.replace('\\', "/");
    let base = normalized.split('#').next().unwrap();
    let base = base.trim_start_matches("resources/");
    if let Some((model, _)) = base.split_once(".model/") {
        model.trim_start_matches("models/").to_owned()
    } else {
        base.trim_start_matches("models/")
            .trim_end_matches(".model")
            .to_owned()
    }
}

/// The model scale 0.26g needs to draw a grass instance as large as 0.69d
/// draws one of scale `s`.
///
/// Both builds give an instance `scale ± random_scale` (0.26g
/// `0x160D78`..`0x160DC5`, 0.69d `0x2004C0042`..`0x2004C00B1`) and both grass
/// vertex programs draw `rows · (byte scale × 10 × position)` (0.26g
/// `vertex_base.vs` with `GrassColor`, 0.69d `g_stage_default.vs` with
/// `WORLD_POSITION`). 0.69d's `add_instance` (`0x2004C03EF`..`0x2004C04CB`)
/// keeps the scale apart and makes the rows unit length, so it draws `s`;
/// 0.26g's patch (`grass_patch::create_render_buffer` `0x1CCD80`..`0x1CCF4E`)
/// packs the scaled rows as they are, clamped to [-1, 1], and their longest
/// as the scale byte, so it draws `s²` up to 1 and, above, `s` tall with the
/// rows clamped (the up row is 1). So `√s` up to 1, `s` above.
fn grass_scale_026(s: f32) -> f32 {
    if s <= 1.0 { s.max(0.0).sqrt() } else { s }
}

/// A 0.69d vegetation layer's scales for 0.26g (`grass_scale_026`): each
/// model's range `scale ± random_scale` mapped end to end, the layer's one
/// `random_scale` from its models' mean by probability. Returns how many
/// layers changed.
fn grass_scales_026(project: &mut ConfigValue) -> Result<usize> {
    let mut changed = 0;
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else { return Ok(0) };
    for object in objects.iter_mut().filter(|o| string(o, "game_object_type") == Some("vegetation")) {
        let Some(ConfigValue::Indexed(layers)) = object.named_mut("layers") else { continue };
        for layer in layers.iter_mut() {
            let spread = real(layer, "random_scale").unwrap_or(0.0);
            let Some(ConfigValue::Indexed(models)) = layer.named_mut("model_def") else { continue };
            let weights: Vec<(f32, f32)> =
                models.iter().map(|m| (real(m, "probability").unwrap_or(0.0).max(0.0), real(m, "scale").unwrap_or(1.0))).collect();
            let total: f32 = weights.iter().map(|(w, _)| w).sum();
            let mean = if total > 0.0 {
                weights.iter().map(|(w, s)| w * s).sum::<f32>() / total
            } else {
                weights.iter().map(|(_, s)| s).sum::<f32>() / weights.len().max(1) as f32
            };
            let ends = |s: f32| (grass_scale_026((s - spread).max(0.0)), grass_scale_026(s + spread));
            // Ranges wholly above 1 are drawn as they are: left untouched.
            if weights.iter().all(|(_, s)| s - spread >= 1.0) {
                continue;
            }
            for model in models.iter_mut() {
                let (low, high) = ends(real(model, "scale").unwrap_or(1.0));
                model.set_path("scale", ConfigValue::Float((low + high) / 2.0))?;
            }
            let (low, high) = ends(mean);
            layer.set_path("random_scale", ConfigValue::Float((high - low) / 2.0))?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Build the 0.26 scene from the donor's scene (a 0.69d map's TDM scene, or a
/// lobby) and the native template. `photometric`: the donor's lights are in
/// lux and lumen (0.69d), not 0.26's unitless intensities (0.46c2).
pub fn convert_scene(
    donor: &ConfigValue,
    template: &ConfigValue,
    port: &Port,
    photometric: bool,
    particle_replacements: &BTreeMap<String, String>,
    donor_sounds: Option<&BTreeSet<(String, SoundForm)>>,
) -> Result<SceneReport> {
    let mut counts = BTreeMap::<String, usize>::new();
    let mut notes = Vec::new();
    let mut models = BTreeSet::new();
    let mut count = |k: &str| *counts.entry(k.to_owned()).or_default() += 1;

    // Render and collision instances.
    let mut visuals = Vec::new();
    let mut excluded = 0usize;
    for visual in array(donor.named("render_visuals").context("no render_visuals")?)? {
        let model = string(visual, "model_name").context("render visual without model_name")?;
        if port.excluded(&model_of_reference(model)) {
            excluded += 1;
            continue;
        }
        models.insert(model_of_reference(model));
        visuals.push(named(vec![
            ("lib_name", ConfigValue::String(model.replace('\\', "/"))),
            ("position", ConfigValue::Float3(float3(visual, "position")?)),
            ("rotation", ConfigValue::Float3(port.rotation(&model_of_reference(model), float3(visual, "rotation")?))),
            ("scale", ConfigValue::Float3(float3(visual, "scale")?)),
        ]));
        count("render_visual");
    }
    let mut collisions = Vec::new();
    for collision in array(donor.named("collision_objects").context("no collision_objects")?)? {
        let model = string(collision, "model_name").context("collision without model_name")?;
        if port.excluded(&model_of_reference(model)) {
            continue;
        }
        models.insert(model_of_reference(model));
        collisions.push(named(vec![
            ("lib_name", ConfigValue::String(model.replace('\\', "/"))),
            ("position", ConfigValue::Float3(float3(collision, "position")?)),
            ("rotation", ConfigValue::Float3(port.rotation(&model_of_reference(model), float3(collision, "rotation")?))),
            ("scale", ConfigValue::Float3(float3(collision, "scale")?)),
            ("cmask", ConfigValue::Integer(integer(collision, "cmask").context("cmask")?)),
            ("cgroup", ConfigValue::Integer(integer(collision, "cgroup").context("cgroup")?)),
        ]));
        count("collision_object");
    }

    let donor_objects = array(donor.named("client_objects").context("no client_objects")?)?;
    let by_name: BTreeMap<&str, &ConfigValue> = donor_objects
        .iter()
        .filter_map(|o| Some((string(o, "full_name")?, o)))
        .collect();
    let mut objects = Vec::new();
    let mut decal_materials = BTreeSet::new();
    let mut vegetation_models = BTreeSet::new();
    let mut vegetation_files = BTreeMap::new();
    let mut probe_textures = BTreeSet::new();
    let mut generated_probes = Vec::<GeneratedProbe>::new();
    let mut scene_tone = None;
    let mut scene_sun = None;
    let mut dropped = BTreeMap::<String, usize>::new();
    if excluded > 0 {
        notes.push(format!("left out: {excluded} render instances of the excluded models and their collision"));
    }

    // Environment: the native one, lit from the donor's sun direction.
    let mut environment = first_template(template, "environment")?;
    let donor_environment = donor
        .named("server_objects")
        .and_then(|s| s.named("logic_objects"))
        .and_then(|l| match l {
            ConfigValue::Indexed(v) => v.iter().find(|o| kind(o) == "environment"),
            _ => None,
        })
        .or_else(|| donor_objects.iter().find(|o| kind(o) == "environment"))
        .context("donor has no environment")?;
    let elevation = real(donor_environment, "sun_elevation").context("sun_elevation")?;
    let azimuth = real(donor_environment, "sun_azimuth").context("sun_azimuth")?;
    let mut environment_textures = BTreeSet::new();
    environment.set_path("properties.sun_angle", ConfigValue::Float(elevation))?;
    environment.set_path("properties.sun_position_azimut", ConfigValue::Float(azimuth))?;
    // A donor-lit scene: one scale for the sun, the probes and the lights.
    // 0.26 values are 0.69d's exposed values at its outdoor exposure (the auto
    // exposure's ceiling, where a sunlit view sits).
    let light_scale = if port.donor_lit() {
        notes.push(format!(
            "environment: native {} sky, fog and post-process; the donor's sun direction (elevation {elevation}, azimuth {azimuth}); its light shafts have no 0.26 counterpart",
            port.template_project()
        ));
        {
            let ev = match port {
                Port::Lobby(LobbySpec { exposure_ev: Some(ev), .. }) => {
                    notes.push(format!("exposure: lit for EV {ev} (the manifest's), not the donor's"));
                    *ev
                }
                _ => real(donor_environment, "max_auto_exposure_value").context("max_auto_exposure_value")?,
            };
            let scale = LightScale(1.0 / (1.2 * 2f32.powf(ev)));
            let white = super::lighting::sun_radiance(
                real(donor_environment, "sun_intensity_r2").context("sun_intensity_r2")?,
                real(donor_environment, "air_density").context("air_density")?,
                real(donor_environment, "air_turbidity").context("air_turbidity")?,
                elevation,
            )
            .map(|v| v * scale.0);
            let sky = super::lighting::DonorSky::read(donor_environment)?;
            let sun = sky.tinted(white);
            scene_sun = Some(SceneSun { radiance: sun });
            let sky_scale = sky.scale_over_026(white, sun);
            let (colour, intensity) = super::lighting::sun_environment(sun);
            environment.set_path("properties.sun_color", ConfigValue::Float4([colour[0], colour[1], colour[2], 1.0]))?;
            environment.set_path("properties.sun_intensity", ConfigValue::Float(intensity))?;
            // 0.69d has no height-based ambient; 0.26's multiplies the
            // probes' light (purple below y 10 in native Rudnya).
            environment.set_path("properties.use_height_based_ambient", ConfigValue::Boolean(false))?;
            // The donor's clouds (imported by the build), lit through the
            // template's cloud normal map: unlit, 0.26 draws them dark.
            if let Some(clouds) = string(donor_environment, "sky_clouds_texture") {
                environment.set_path("properties.sky_clouds_texture", ConfigValue::String(clouds.into()))?;
            }
            notes.push(format!(
                "sun: 0.69d's (intensity {}, tint {:?}, its atmosphere's transmittance at {elevation} degrees) at exposure EV {ev}: sun_color {:?} (the game raises it to 2.2), intensity {intensity:.3}; no height-based ambient",
                real(donor_environment, "sun_intensity_r2").unwrap_or(0.0),
                sky.sun_tint,
                colour.map(|v| (v * 1000.0).round() / 1000.0)
            ));
            notes.push(format!(
                "sky: 0.69d's is {sky_scale:.4} times what 0.26's atmosphere draws under this sun (sun_tint {:?}, sky_intensity {}; 0.26's Rayleigh sky follows sun_intensity^1.4, 0.69d's the tinted sun times sky_intensity)",
                sky.sun_tint, sky.sky_intensity
            ));
            // Exposure, grading and curve: 0.69d's own (`super::tone`).
            {
                let tone = super::tone::Tone::read(donor_environment)?;
                let exposure = tone.exposure(port.exposure_marker()?);
                let like = environment.named("properties").and_then(|p| string(p, "color_grading_texture")).context("the template environment has no colour grading texture")?.to_owned();
                let native_tone = matches!(port, Port::Lobby(LobbySpec { native_tone: true, .. }));
                if !native_tone {
                // 0.26g keeps the field as an integer (a whole marker).
                environment.set_path("properties.mie_fog_base_height", ConfigValue::Integer(exposure.marker as i32))?;
                environment.set_path("properties.use_color_grading_texture", ConfigValue::Boolean(true))?;
                environment.set_path("properties.color_grading_texture", ConfigValue::String(GRADING_TEXTURE.into()))?;
                // 0.26g turns dark colours blue (`blueshift`: its share of
                // the colour kept is `saturate(luma * blueshift + 0.21)`);
                // 0.69d has no such term.
                environment.set_path("properties.blueshift", ConfigValue::Float(1e6))?;
                // 0.26g lerps the frame toward its bloom by `bloom_intensity`
                // (`complex_post_process_blend.ps`; the bloom is six blur levels
                // picked per pixel by the lens dirt texture where the environment
                // names one), and 0.69d adds that share of a bloom of the light
                // above its `bloom_luminance_threshold` (`tone_mapping.ps`). The
                // donor's share, not the template's: native Cologne's 1.3 drew
                // every view as its own blur (a milky veil, the dirt's blotches
                // over the dark); 0.69d level_08's 0.02 draws a faint halo.
                let template_bloom = environment.named("properties").and_then(|p| real(p, "bloom_intensity")).unwrap_or(0.0);
                let donor_bloom = real(donor_environment, "bloom_intensity").unwrap_or(0.0);
                environment.set_path("properties.bloom_intensity", ConfigValue::Float(donor_bloom))?;
                notes.push(format!("bloom: the donor's bloom_intensity {donor_bloom} (the template's was {template_bloom})"));
                // The template's god rays are its own sun effect (`god_rays.ps`, a
                // radial blur of the sky round the sun added before the curve in
                // its colours `god_rays_color_1/2`); 0.69d draws light shafts of
                // its own, which 0.26g has no program for. Native Cologne's 1.65
                // laid a warm glow over the girders round the sun, which 0.69d
                // does not draw: none.
                let template_rays = environment.named("properties").and_then(|p| real(p, "god_rays_intensity")).unwrap_or(0.0);
                environment.set_path("properties.god_rays_intensity", ConfigValue::Float(0.0))?;
                notes.push(format!("god rays: none (the template's god_rays_intensity was {template_rays}; 0.69d's light shafts, {}, have no 0.26 program)", real(donor_environment, "light_shaft_intensity").unwrap_or(0.0)));
                } else {
                    notes.push(format!("tone: the template's own (0.26g's eye adaptation and curve, its bloom, god rays and blue shift, no grading table: {} off), not 0.69d's", like));
                }
                // Ambient occlusion: 0.69d's own fields, for exe patch 240's
                // program (`ao_fields`), not the template's.
                let template_ao = |field| environment.named("properties").and_then(|p| real(p, field)).unwrap_or(0.0);
                let (template_saturation, template_radius) = (template_ao("ao_saturation"), template_ao("ao_radius"));
                // 0.69d's lobby environment has neither field: it keeps the template's (0.26g's own programs).
                let manifest_ao = match port {
                    Port::Lobby(l) => l.ambient_occlusion,
                    Port::Map(_) => None,
                };
                let donor_has_ao = donor_environment.named("ssao_intensity").is_some() || donor_environment.named("ssao_radius").is_some();
                if !donor_has_ao && manifest_ao.is_none() {
                    notes.push(format!(
                        "ambient occlusion: the donor's environment has no ssao_intensity or ssao_radius; the template's kept (ao_saturation {template_saturation}, ao_radius {template_radius})"
                    ));
                } else {
                    let (saturation, radius) = match (donor_has_ao, manifest_ao) {
                        (false, Some([intensity, radius])) => (intensity / 4.0, radius),
                        _ => ao_fields(donor_environment)?,
                    };
                    for (field, value) in [("ao_saturation", saturation), ("ao_radius", radius)] {
                        let value = number_like(environment.named("properties").and_then(|p| p.named(field)), field, value)?;
                        environment.set_path(&format!("properties.{field}"), value)?;
                    }
                    notes.push(format!(
                        "ambient occlusion: ao_saturation {saturation}, ao_radius {radius}: 0.69d's ssao_intensity / 4 and ssao_radius, which skhid-srp exe patch 240 draws as 0.69d does (the template's were {template_saturation} and {template_radius})"
                    ));
                }
                if !native_tone { notes.push(format!(
                    "tone: 0.69d's exposure range EV {} to {} as exposure profile marker {} (mie_fog_base_height), floor {:.6}, ceiling {:.6}, key {:.4} (resource-porter's lighting pack draws it: its exposure_profiles row); its {}curve {:?} as the scene's own colour grading texture; no blue shift",
                    tone.min_ev,
                    tone.max_ev,
                    exposure.marker,
                    exposure.floor,
                    exposure.ceiling,
                    exposure.key,
                    if tone.grading.is_some() { "colour grading and " } else { "" },
                    tone.curve
                )); }
                if !native_tone {
                    scene_tone = Some(SceneTone { tone, exposure, like });
                }
            }
            Some((scale, ev))
        }
    } else if photometric {
        // 0.69d grades with a white balance (6500 K: neutral) and no table;
        // the template's table is the classic lobby's warm one.
        let grading = matches!(donor_environment.named("use_color_grading"), Some(ConfigValue::Boolean(true)));
        environment.set_path("properties.use_color_grading_texture", ConfigValue::Boolean(grading))?;
        notes.push(format!(
            "environment: native {} sky, clouds, fog and post-process; the donor's sun direction (elevation {elevation}, azimuth {azimuth}) and colour grading ({}); its exposure, white balance, tone curve, light shafts and fog volumes have no 0.26 counterpart",
            port.template_project(),
            if grading { "on" } else { "off: white balance only" }
        ));
        None
    } else {
        // 0.46c2's environment is 0.26's with more fields: every field the
        // 0.26 executable reads (ENVIRONMENT_026) takes the donor's value.
        let mut copied = 0;
        for field in ENVIRONMENT_026 {
            let Some(value) = donor_environment.named(field) else { continue };
            if let ConfigValue::String(t) = value
                && field.ends_with("_texture")
                && !t.is_empty()
            {
                environment_textures.insert(t.replace('\\', "/"));
            }
            // In the template's encoding where it has the field (skhid-srp's
            // build-content keeps every key at 0.26g's type).
            let value = match (environment.named("properties").and_then(|p| p.named(field)), value) {
                (Some(ConfigValue::Integer(_)), ConfigValue::Float(v)) => ConfigValue::Integer(v.round() as i32),
                (Some(ConfigValue::Float(_)), ConfigValue::Integer(v)) => ConfigValue::Float(*v as f32),
                (None, ConfigValue::Integer(v)) if ENVIRONMENT_FLOATS_026.contains(field) => ConfigValue::Float(*v as f32),
                (_, v) => v.clone(),
            };
            environment.set_path(&format!("properties.{field}"), value)?;
            copied += 1;
        }
        notes.push(format!(
            "environment: the donor's ({copied} fields of the 0.26 environment: sun {elevation}/{azimuth}, sky, clouds, fog, height ambient, colour grading, post-process)"
        ));
        None
    };
    if let Port::Map(map) = port {
        for (name, value) in &map.environment {
            environment.set_path(&format!("properties.{name}"), ConfigValue::Float(*value))?;
            notes.push(format!("environment: {name} {value} (manifest)"));
        }
    }
    if let Port::Lobby(lobby) = port {
        for (field, value) in &lobby.environment_overrides {
            let numbers = || value.as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).map(|v| v as f32).collect::<Vec<_>>());
            let v = match value {
                serde_json::Value::Bool(b) => ConfigValue::Boolean(*b),
                serde_json::Value::Number(n) => ConfigValue::Float(n.as_f64().context("number")? as f32),
                serde_json::Value::String(t) => ConfigValue::String(t.clone()),
                _ => match numbers().as_deref() {
                    Some(&[a, b, c]) => ConfigValue::Float3([a, b, c]),
                    Some(&[a, b, c, d]) => ConfigValue::Float4([a, b, c, d]),
                    _ => bail!("environment override {field}: a bool, number, string or 3/4 numbers"),
                },
            };
            environment.set_path(&format!("properties.{field}"), v)?;
        }
        if !lobby.environment_overrides.is_empty() {
            notes.push(format!("environment overrides (by eye against the donor's screenshots): {}", lobby.environment_overrides.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    objects.push(environment);
    count("environment");

    // The map-wide sphere: 0.26 has no sky light, so open ground is lit
    // by its largest probe (the template's largest sphere, renamed, where the
    // manifest puts it; a lobby's reaches its horizon).
    let global = || -> Result<ConfigValue> {
        let mut global = templates_of(template, "environment_probe")
            .into_iter()
            .filter(|p| integer(p, "geometry") == Some(0))
            .max_by(|a, b| real(a, "radius").unwrap_or(0.0).total_cmp(&real(b, "radius").unwrap_or(0.0)))
            .context("template has no sphere probe")?
            .clone();
        global.set_path("name", ConfigValue::String("global".into()))?;
        global.set_path("full_name", ConfigValue::String(MAP_WIDE_PROBE.into()))?;
        match port {
            Port::Map(map) => {
                if let Some(position) = map.global_probe_position {
                    global.set_path("position", ConfigValue::Float3(position))?;
                }
                if let Some(radius) = map.global_probe_radius {
                    global.set_path("radius", ConfigValue::Float(radius))?;
                }
            }
            Port::Lobby(_) => global.set_path("radius", ConfigValue::Float(LOBBY_HORIZON))?,
        }
        Ok(global)
    };
    let donor_probe_objects: Vec<&ConfigValue> = donor_objects
        .iter()
        .filter(|o| kind(o) == "environment_probe")
        .filter(|o| !matches!(o.named("is_enabled"), Some(ConfigValue::Boolean(false))))
        .collect();
    // Lights the port adds to the donor's, converted as the donor's are (a lobby's windows).
    let mut extra_lights: Vec<ConfigValue> = Vec::new();
    match port.lighting() {
        Lighting::Donor => {
            let (scale, outdoor_ev) = light_scale.context("donor lighting needs the donor's exposure")?;
            let global = global()?;
            // Where the scene is seen from: a light 0.69d fades out farther
            // than that never shows. A map's play area; a lobby's room (no
            // light of 0.69d's lobby fades out within 200 m).
            let area = match port {
                Port::Map(_) => PlayArea::of_donor(donor)?,
                Port::Lobby(_) => None,
            };
            let faded: Vec<&str> = donor_objects
                .iter()
                .filter(|o| kind(o) == "ambient_light" && faded_out_in_play(o, area.as_ref()))
                .filter_map(|o| string(o, "full_name"))
                .collect();
            if !faded.is_empty() {
                notes.push(format!("ambient lights 0.69d fades out farther than the play area (the box around its spawns) is from them, left out: {faded:?}"));
            }
            let map_wide = Volume {
                centre: float3(&global, "position")?,
                rotation: [0.0; 3],
                shape: Shape::Sphere { radius: real(&global, "radius").context("the map-wide probe's radius")? },
                side_width: 0.5,
            };
            let mut lit = donor_lighting(&donor_probe_objects, donor_objects, area.as_ref(), map_wide, scale)?;
            // The outdoor probes' reflections take `exterior`'s factor too (set on the probe objects below).
            let mut exterior_reflections: Option<(f32, Vec<String>)> = None;
            // The windows' light from the outdoor luminance as the donor has it (before `exterior`).
            if let Port::Lobby(l) = port {
                for w in &l.window_lights {
                    let (light, note) = window_light(w, &lit.volumes)?;
                    notes.push(note);
                    extra_lights.push(light);
                }
            }
            if let Port::Lobby(LobbySpec { indirect: Some(ind), window_lights, .. }) = port {
                let flux: f32 = window_lights
                    .iter()
                    .map(|w| window_luminance(w, &lit.volumes).map(|l| std::f32::consts::PI * l * w.size[0] * w.size[1]))
                    .sum::<Result<f32>>()?;
                let room = lit.volumes.iter().find(|v| v.full_name == ind.room).with_context(|| format!("no probe {}", ind.room))?;
                let Shape::Box { half } = room.volume.shape else { bail!("{}: the room probe is not a box", ind.room) };
                let surface = ind.surface.unwrap_or(8.0 * (half[0] * half[1] + half[1] * half[2] + half[0] * half[2]));
                let rho = ind.albedo.map_or(ind.reflectance, luma);
                let target = flux * rho / (surface * (1.0 - rho)) / std::f32::consts::PI;
                // Per channel with the room's albedo, at the same luminance: rho_c / (1 - rho_c).
                let tint = ind.albedo.map(|a| {
                    let t = a.map(|r| r / (1.0 - r));
                    let y = luma(t);
                    t.map(|c| c / y)
                });
                for v in lit.volumes.iter_mut().filter(|v| ind.probes.contains(&v.full_name)) {
                    let mean = luma(v.probe.sh[0]) * 0.282_094_78 * v.probe.diffuse_scale();
                    let before = v.probe.multiplier;
                    v.probe.multiplier *= target / mean.max(1e-6);
                    if let Some(t) = tint {
                        // The probe's colour (band 0) becomes the bounce's, its direction kept.
                        let c0 = v.probe.sh[0];
                        let y0 = luma(c0).max(1e-6);
                        let gain: [f32; 3] = std::array::from_fn(|i| t[i] * y0 / c0[i].max(1e-6));
                        for c in v.probe.sh.iter_mut() {
                            *c = std::array::from_fn(|i| c[i] * gain[i]);
                        }
                        let k = y0 / luma(v.probe.sh[0]).max(1e-6);
                        for c in v.probe.sh.iter_mut() {
                            *c = c.map(|x| x * k);
                        }
                    }
                    notes.push(format!(
                        "indirect: {} at {target:.0} cd/m^2 off white (its mean was {mean:.0}; multiplier {before} -> {:.3}): {flux:.0} lm through the windows, reflectance {rho}, {surface:.0} m^2 of room",
                        v.full_name, v.probe.multiplier
                    ));
                }
                if let Port::Lobby(LobbySpec { exterior: Some(ext), .. }) = port {
                    // The room's mean irradiance over pi (direct from the windows and its bounce) and
                    // the outside's on a horizontal surface (the sun at its elevation and the sky above).
                    let room_white = flux / (surface * (1.0 - rho)) / std::f32::consts::PI;
                    let sun = scene_sun.as_ref().context("no sun")?.radiance;
                    let outdoor = lit.volumes.iter().find(|v| ext.probes.contains(&v.full_name)).context("no outdoor probe")?;
                    let sky_white = luma(outdoor.probe.sh_eval([0.0, 1.0, 0.0])) * outdoor.probe.diffuse_scale();
                    let sun_white = luma(sun) / scale.0 * elevation.to_radians().sin();
                    let k = (2f32.powf(ext.stops) * room_white / (sun_white + sky_white)).min(1.0);
                    exterior_reflections = Some((k, ext.probes.clone()));
                    for v in lit.volumes.iter_mut().filter(|v| ext.probes.contains(&v.full_name)) {
                        v.probe.multiplier *= k;
                        for c in v.probe.sh.iter_mut() {
                            let y = luma(*c);
                            *c = c.map(|x| y + (x - y) * ext.saturation);
                        }
                    }
                    let mut dimmed = 0;
                    for (name, light) in lit.lights.iter_mut().filter(|(n, _)| n.starts_with(&ext.lights)) {
                        if light.intensity > 1.0 {
                            light.intensity = 1.0 + (light.intensity - 1.0) * k;
                            dimmed += 1;
                        }
                        let _ = name;
                    }
                    let env = objects.iter_mut().find(|o| kind(o) == "environment").context("no environment")?;
                    let sun_intensity = env.named("properties").and_then(|p| real(p, "sun_intensity")).context("sun_intensity")?;
                    env.set_path("properties.sun_intensity", ConfigValue::Float(sun_intensity * k))?;
                    if let Some(s) = scene_sun.as_mut() {
                        s.radiance = s.radiance.map(|c| c * k);
                    }
                    notes.push(format!(
                        "exterior: the sun, the sky (0.26g's follows the sun) and the outdoor probes {:?} and {dimmed} outdoor ambient lights x {k:.4}: the outside {} stops above the room ({:.0} cd/m^2 off white sunlit and under the sky, {room_white:.0} in the room); sun_intensity {sun_intensity:.2} -> {:.2}",
                        ext.probes, ext.stops, sun_white + sky_white, sun_intensity * k
                    ));
                }
                if matches!(port, Port::Lobby(LobbySpec { drop_painted_fills: true, .. })) {
                    let outdoor = match port {
                        Port::Lobby(LobbySpec { exterior: Some(e), .. }) => e.lights.clone(),
                        _ => "environment_and_lights/outdoor/".into(),
                    };
                    let before = lit.lights.len();
                    let folder = match port {
                        Port::Lobby(LobbySpec { painted_folder: Some(f), .. }) => Some(f.clone()),
                        _ => None,
                    };
                    let painted = |n: &str, l: &super::lighting::NativeLight| {
                        !n.starts_with(&outdoor) && (l.intensity > 1.0 || folder.as_ref().is_some_and(|f| n.starts_with(f.as_str())))
                    };
                    let dropped: Vec<String> = lit.lights.iter().filter(|(n, l)| painted(n, l)).map(|(n, _)| n.clone()).collect();
                    lit.lights.retain(|(n, l)| !painted(n, l));
                    notes.push(format!("painted fills left out ({} of {before}; the window lights and the bounce give that light): {dropped:?}", dropped.len()));
                }
            }
            // 0.26 draws probes largest first, each over the ones
            // before it by its falloff (`environment_probe_lighting`
            // blends with the weight in alpha).
            for v in &lit.volumes {
                let mut p = global.clone();
                match v.tier {
                    ProbeTier::Global => place_volume(&mut p, &v.volume, &v.full_name)?,
                    ProbeTier::Tiered { layer, falloff } => place_tiered_probe(&mut p, &v.volume, &v.full_name, layer, falloff)?,
                }
                set_probe_texture(&mut p, &v.texture)?;
                p.set_path("diffuse_multiplier", ConfigValue::Float(1.0))?;
                p.set_path("specular_multiplier", ConfigValue::Float(v.reflection.multiplier()))?;
                objects.push(p);
                count("environment_probe");
                generated_probes.push(GeneratedProbe { full_name: v.full_name.clone(), texture: v.texture.clone(), probe: v.probe.clone(), scale });
            }
            let tiered = |want: TierLayer| lit.volumes.iter().filter(move |v| matches!(v.tier, ProbeTier::Tiered { layer, .. } if layer == want));
            let (locals, details) = (tiered(TierLayer::Local).count(), tiered(TierLayer::Detail).count());
            let shaped = |what: &dyn Fn(&LitVolume) -> bool| lit.volumes.iter().filter(|v| matches!(v.tier, ProbeTier::Tiered { .. }) && what(v)).count();
            notes.push(format!(
                "probe tiers: {locals} local probes (0.69d layer 1) and {details} detail probes (layer 2, drawn over the local tier) marked by a radius below 0 for skhid's exe patch 203 with their falloff ({} cylinders, {} spheres, {} with gradient_attenuation, {} with an attenuation_power other than 1; needs it and three-maps-021-lighting's environment_probe_tier_falloff_* programs), {} global",
                shaped(&|v| matches!(v.volume.shape, Shape::Cylinder { .. })),
                shaped(&|v| matches!(v.volume.shape, Shape::Sphere { .. })),
                shaped(&|v| matches!(v.tier, ProbeTier::Tiered { falloff, .. } if falloff.gradient)),
                shaped(&|v| matches!(v.tier, ProbeTier::Tiered { falloff, .. } if falloff.twentieths != 20)),
                lit.volumes.len() - locals - details
            ));
            let ambient_template = first_template(template, "ambient_light")?;
            for (full_name, light) in &lit.lights {
                let mut a = ambient_template.clone();
                place_volume(&mut a, &light.volume, full_name)?;
                a.set_path("color", ConfigValue::Integer(packed_colour(light.colour)))?;
                a.set_path("intensity", ConfigValue::Float(light.intensity))?;
                a.set_path("attenuation_power", ConfigValue::Float(light.attenuation_power))?;
                a.set_path("side_width", ConfigValue::Float(light.volume.side_width))?;
                a.set_path("dot_normal", ConfigValue::Boolean(light.dot_normal()))?;
                a.set_path("affect_specular", ConfigValue::Boolean(light.darkens_reflections))?;
                a.set_path("smart_attenuation", ConfigValue::Boolean(false))?;
                a.set_path("enabled", ConfigValue::Boolean(true))?;
                objects.push(a);
                count("ambient_light");
            }
            if let Some((k, names)) = &exterior_reflections {
                for o in objects.iter_mut().filter(|o| kind(o) == "environment_probe") {
                    if string(o, "full_name").is_some_and(|n| names.iter().any(|m| m == n)) {
                        let m = real(o, "specular_multiplier").unwrap_or(1.0);
                        o.set_path("specular_multiplier", ConfigValue::Float(m * k))?;
                    }
                }
            }
            notes.push(format!(
                "light: the donor's {} probe volumes with their own cubemaps re-encoded for 0.26 (scale {:.4e}: 0.69d's exposure at EV {}) and irradiance from their SH, the largest ({}) also as the map-wide sphere; its ambient lights as 0.26 ambient lights: {} adding, {} brightening (adding their share of the light under them), {} darkening",
                donor_probe_objects.len(),
                scale.0,
                outdoor_ev,
                lit.volumes[0].probe.texture,
                lit.counts[0],
                lit.counts[1],
                lit.counts[2]
            ));
        }
        Lighting::NativeProbes { classes, .. } => {
            // Each donor volume on a clone of `native`, drawn with `texture`.
            let volume = |native: &ConfigValue, object: &ConfigValue, texture: &str| -> Result<ConfigValue> {
                let full_name = string(object, "full_name").unwrap_or("");
                let mut p = native.clone();
                place(&mut p, object, full_name)?;
                set_probe_texture(&mut p, texture)?;
                let scale = float3(object, "scale")?;
                // 0.69d shapes: 0 sphere, 1 box, 2/3 boxes with other falloffs.
                // 0.26 draws the larger probes first (by radius), each
                // smaller one over them by its falloff.
                let sphere = integer(object, "geometry") == Some(0);
                p.set_path("geometry", ConfigValue::Integer(if sphere { 0 } else { 1 }))?;
                if sphere {
                    p.set_path("radius", ConfigValue::Float(scale.iter().cloned().fold(0.0, f32::max)))?;
                    p.set_path("scale", ConfigValue::Float3([1.0; 3]))?;
                } else {
                    p.set_path("radius", ConfigValue::Float(scale.iter().map(|v| v * v).sum::<f32>().sqrt()))?;
                }
                copy_shared(&mut p, object, &["probe_side_width"])?;
                Ok(p)
            };
            let mut global = global()?;
            let global_texture = probe_texture(&global).context("global probe texture")?;
            set_probe_texture(&mut global, &global_texture)?;
            objects.push(global);
            count("environment_probe");
            let mut class_probes = Vec::new();
            for class in classes {
                let native = templates_of(template, "environment_probe")
                    .into_iter()
                    .find(|p| string(p, "full_name") == Some(class.native.as_str()))
                    .with_context(|| format!("template has no probe {}", class.native))?;
                class_probes.push((class.prefix.clone(), native.clone(), probe_texture(native).context("probe texture")?));
            }
            for object in donor_probe_objects {
                let full_name = string(object, "full_name").unwrap_or("");
                let Some((_, native, texture)) = class_probes.iter().find(|(prefix, _, _)| full_name.starts_with(prefix.as_str())) else {
                    continue;
                };
                objects.push(volume(native, object, texture)?);
                count("environment_probe");
            }
        }
        Lighting::Lobby(lobby) => {
            // The donor's volumes on the template's probe; their cubemaps the
            // donor's own or the template's.
            let native = match &lobby.probes {
                LobbyProbes::Donor | LobbyProbes::DonorLight => templates_of(template, "environment_probe").into_iter().next(),
                LobbyProbes::Template { native } => templates_of(template, "environment_probe")
                    .into_iter()
                    .find(|p| string(p, "full_name") == Some(native.as_str())),
            }
            .context("template has no such environment probe")?
            .clone();
            let native_texture = probe_texture(&native).context("template probe texture")?;
            let first_probe = objects.len();
            for object in donor_objects.iter().filter(|o| kind(o) == "environment_probe") {
                if matches!(object.named("is_enabled"), Some(ConfigValue::Boolean(false))) {
                    continue;
                }
                let full_name = string(object, "full_name").unwrap_or("environment_probe");
                let mut p = native.clone();
                place(&mut p, object, full_name)?;
                let texture = match &lobby.probes {
                    LobbyProbes::Donor => {
                        let t = string(object, "texture").context("donor probe without texture")?.replace('\\', "/");
                        probe_textures.insert(t.clone());
                        // Same model of probe: every value of both builds' schema.
                        copy_shared(
                            &mut p,
                            object,
                            &[
                                "radius", "geometry", "probe_side_width", "diffuse_multiplier", "specular_multiplier", "ambient_multiplier",
                                "affect_diffuse", "smart_attenuation", "use_parallax_correction", "priority", "cubemap_resolution_index",
                            ],
                        )?;
                        // Fractional multipliers over the template's integer 1
                        // (0.26g's own probes have them as floats).
                        for field in ["diffuse_multiplier", "specular_multiplier", "ambient_multiplier", "probe_side_width"] {
                            if let Some(v) = real(object, field) {
                                p.set_path(field, ConfigValue::Float(v))?;
                            }
                        }
                        t
                    }
                    LobbyProbes::DonorLight => unreachable!("a donor-lit lobby is lit by Lighting::Donor"),
                    LobbyProbes::Template { .. } => {
                        let scale = float3(object, "scale")?;
                        let sphere = integer(object, "geometry") == Some(0);
                        p.set_path("geometry", ConfigValue::Integer(if sphere { 0 } else { 1 }))?;
                        if sphere {
                            p.set_path("radius", ConfigValue::Float(scale.iter().cloned().fold(0.0, f32::max)))?;
                            p.set_path("scale", ConfigValue::Float3([1.0; 3]))?;
                        }
                        native_texture.clone()
                    }
                };
                set_probe_texture(&mut p, &texture)?;
                if integer(&p, "geometry") != Some(0) {
                    let radius = box_probe_radius(float3(&p, "scale")?);
                    p.set_path("radius", ConfigValue::Float(radius))?;
                }
                objects.push(p);
                count("environment_probe");
            }
            // In the order 0.26g draws them (box_probe_radius), every radius
            // its own: a box tying the one before it (equal largest
            // half-extents) goes just below, so the donor's order decides.
            objects[first_probe..].sort_by(|a, b| real(b, "radius").unwrap_or(0.0).total_cmp(&real(a, "radius").unwrap_or(0.0)));
            let mut above = f32::INFINITY;
            for p in &mut objects[first_probe..] {
                let mut radius = real(p, "radius").unwrap_or(0.0);
                if radius >= above && integer(p, "geometry") != Some(0) {
                    radius = above.next_down();
                    p.set_path("radius", ConfigValue::Float(radius))?;
                }
                above = radius;
            }
            notes.push(match &lobby.probes {
                LobbyProbes::Donor => format!("environment probes: the donor's volumes and cubemaps ({} cubemaps)", probe_textures.len()),
                LobbyProbes::DonorLight => unreachable!("a donor-lit lobby is lit by Lighting::Donor"),
                LobbyProbes::Template { native } => format!("environment probes: the donor's volumes drawn with {native} of {} ({native_texture})", lobby.template_project),
            });
        }
    }

    let ambient_template = first_template(template, "ambient_light")?;
    let decal_template = first_template(template, "decal")?;
    // Asked for only when the donor has lights (native Rudnya has none).
    let light_template = || {
        templates_of(template, "light")
            .into_iter()
            .find(|l| integer(l, "light_type") == Some(1))
            .or_else(|| templates_of(template, "light").into_iter().next())
            .cloned()
            .context("template has no light")
    };
    // Only maps have resupply zones (a lobby's template has none).
    let resupply_template = || first_template(template, "resupply_zone");
    let collision_geometry_template = || {
        templates_of(template, "collision_geometry")
            .into_iter()
            .find(|c| array(c.named("meshes").unwrap_or(&ConfigValue::Indexed(vec![]))).is_ok_and(|m| m.len() == 1))
            .cloned()
            .context("template has no single-mesh collision geometry")
    };
    /// What becomes of the donor's ambient lights.
    enum AmbientLights {
        Drop,
        Keep,
        /// Already made into 0.26 lights (`donor_lighting`).
        Converted,
    }
    let ambient_lights = match port.lighting() {
        Lighting::Donor => AmbientLights::Converted,
        Lighting::NativeProbes { ambient_lights: true, .. } | Lighting::Lobby(_) => AmbientLights::Keep,
        Lighting::NativeProbes { .. } => AmbientLights::Drop,
    };
    let particle_template = templates_of(template, "particle").first().map(|p| (*p).clone());
    let sound_template = templates_of(template, "object_sound").first().map(|p| (*p).clone());
    let mut sounds = BTreeSet::new();

    let mut kept_collision_geometry = BTreeSet::new();
    for object in donor_objects.iter().chain(extra_lights.iter()) {
        let t = kind(object);
        let full_name = string(object, "full_name").unwrap_or("").to_owned();
        if matches!(object.named("is_enabled"), Some(ConfigValue::Boolean(false))) && !composite_particle(object) {
            *dropped.entry(format!("{t} (disabled)")).or_default() += 1;
            continue;
        }
        match t {
            "ambient_light" if matches!(ambient_lights, AmbientLights::Drop) => {
                *dropped.entry("ambient_light (photometric units and shapes 2/3 have no 0.26 equivalent)".into()).or_default() += 1;
            }
            "ambient_light" if matches!(ambient_lights, AmbientLights::Converted) => {}
            "environment_probe" => {}
            // 0.69d's `type` 1 ambient lights multiply the light under them
            // (the scene's painted contact shadows, a multiplier below 1);
            // 0.26's only add.
            "ambient_light" if photometric && integer(object, "type") == Some(1) => {
                *dropped.entry("multiplying ambient light (0.69d type 1, contact shadows; 0.26's ambient lights only add)".into()).or_default() += 1;
            }
            "ambient_light" => {
                let mut a = ambient_template.clone();
                place(&mut a, object, &full_name)?;
                copy_shared(
                    &mut a,
                    object,
                    &["attenuation_power", "side_width", "affect_specular", "geometry", "smart_attenuation", "dot_normal", "radius", "enabled"],
                )?;
                let colour = float3(object, "color").unwrap_or([1.0; 3]);
                // 0.69d lights in lux (illuminance x multiplier); 0.26 in a
                // unitless intensity on an sRGB colour. The scale makes the
                // map's median ambient light match the template's median.
                // 0.46c2's are 0.26's intensities.
                let intensity = if photometric {
                    real(object, "illuminance").unwrap_or(1.0)
                        * real(object, "multiplier").unwrap_or(1.0)
                        * real(object, "intensity").unwrap_or(1.0)
                } else {
                    real(object, "intensity").unwrap_or(1.0)
                };
                a.set_path("color", ConfigValue::Integer(packed_colour(colour)))?;
                a.set_path("intensity", ConfigValue::Float(intensity))?;
                // 0.69d sizes a sphere by its scale (radius 5 times the
                // largest scale); 0.26 by its radius at scale 1.
                if photometric && integer(object, "geometry") == Some(0) {
                    let scale = float3(object, "scale")?;
                    let radius = real(object, "radius").unwrap_or(1.0) * scale.iter().cloned().fold(0.0, f32::max);
                    a.set_path("radius", ConfigValue::Float(radius))?;
                    a.set_path("scale", ConfigValue::Float3([1.0; 3]))?;
                }
                objects.push(a);
                count("ambient_light");
            }
            "decal" => {
                let material = string(object, "decal_material").context("decal material")?;
                let mut d = decal_template.clone();
                place(&mut d, object, &full_name)?;
                copy_shared(
                    &mut d,
                    object,
                    &[
                        "alpha_angle", "clip_angle", "decal_far_distance", "decal_height", "decal_width", "draw_priority",
                        "projection_on_particle_geometry", "projection_on_skeleton_geometry", "projection_on_static_geometry",
                        "projection_on_terrain_geometry",
                    ],
                )?;
                d.set_path("decal_material", ConfigValue::String(material.into()))?;
                decal_materials.insert(material.replace('\\', "/"));
                objects.push(d);
                count("decal");
            }
            "light" => {
                let mut l = light_template()?;
                place(&mut l, object, &full_name)?;
                copy_shared(
                    &mut l,
                    object,
                    &[
                        "attenuation_power", "color", "diffuse_influence_factor", "specular_influence_factor", "is_cast_shadow",
                        "light_type", "range", "spot_falloff", "spot_penumbra_angle", "spot_umbra_angle", "z_bias",
                        "static_shadows", "lighting_model", "shadow_map_size_index",
                    ],
                )?;
                // A fractional range over the template's integer one (0.26g's
                // own lights have it as a float).
                if let Some(range) = real(object, "range") {
                    l.set_path("range", ConfigValue::Float(range))?;
                }
                if let Some((scale, _)) = light_scale {
                    // A donor-lit scene: 0.69d's light in the scene's scale (`PointLight`).
                    let light = super::lighting::PointLight {
                        // A light without the field has its class's default: 0.69d0's light
                        // constructor sets 1200 lm (`+0x54`, 0x2001e4058; the loader at
                        // 0x2006196b8 leaves it when the key is absent). Vostok's spot_light(12).
                        luminous_power: real(object, "luminous_power").unwrap_or(DONOR_LUMINOUS_POWER),
                        range: real(object, "range").context("range")?,
                        diffuse_influence: real(object, "diffuse_influence_factor").unwrap_or(1.0),
                        spot_penumbra: (integer(object, "light_type") == Some(1)).then(|| real(object, "spot_penumbra_angle").unwrap_or(0.785)),
                    };
                    let (intensity, power) = light.native(scale);
                    l.set_path("intensity", ConfigValue::Float(intensity))?;
                    l.set_path("attenuation_power", ConfigValue::Float(power))?;
                    // 0.26's lights ignore both factors; the diffuse one is in the intensity.
                    // 1 in the type 0.26g's own lights keep each in (diffuse an integer: a
                    // float there is refused by skhid's build-content type check).
                    for field in ["diffuse_influence_factor", "specular_influence_factor"] {
                        let one = match light_template()?.named(field) {
                            Some(ConfigValue::Integer(_)) => ConfigValue::Integer(1),
                            _ => ConfigValue::Float(1.0),
                        };
                        l.set_path(field, one)?;
                    }
                    notes.push(format!(
                        "{full_name}: {} lm over {} m as 0.26 intensity {intensity:.3}, attenuation power {power:.2}",
                        light.luminous_power, light.range
                    ));
                } else if photometric {
                    // 0.69d photometric power (lumen); 0.26 intensity is unitless.
                    let power = real(object, "luminous_power").unwrap_or(30.0) * real(object, "intensity").unwrap_or(1.0);
                    let intensity = (power / 30.0).clamp(0.2, 3.0);
                    l.set_path("intensity", ConfigValue::Float(intensity))?;
                    notes.push(format!("{full_name}: point light intensity {intensity} from luminous power {power}"));
                } else {
                    l.set_path("intensity", ConfigValue::Float(real(object, "intensity").unwrap_or(1.0)))?;
                }
                objects.push(l);
                count("light");
            }
            "resupply_zone" => {
                // Team 2 is neutral in both builds. 0.26 maps only author team
                // zones, so a neutral zone becomes one zone per team.
                let team = integer(object, "team").unwrap_or(2);
                let links: Vec<String> = match object.named("collision_geometries") {
                    Some(ConfigValue::Named(links)) => links
                        .iter()
                        .filter_map(|l| string(&l.value, "resolved_path").map(str::to_owned))
                        .collect(),
                    _ => Vec::new(),
                };
                ensure!(!links.is_empty(), "{full_name}: resupply zone links no collision");
                for link in &links {
                    ensure!(by_name.contains_key(link.as_str()), "{full_name}: missing {link}");
                    kept_collision_geometry.insert(link.clone());
                }
                let teams: Vec<i32> = if team == 2 { vec![0, 1] } else { vec![team] };
                let resupply_template = resupply_template()?;
                for (i, team) in teams.iter().enumerate() {
                    let mut r = resupply_template.clone();
                    let name = if i == 0 { full_name.clone() } else { format!("{full_name}_team{team}") };
                    place(&mut r, object, &name)?;
                    copy_shared(&mut r, object, &["resupply_time_in_ms"])?;
                    r.set_path("team", ConfigValue::Integer(*team))?;
                    r.set_path(
                        "collision_geometries",
                        ConfigValue::Indexed(
                            links
                                .iter()
                                .map(|l| named(vec![("name", ConfigValue::String(l.clone()))]))
                                .collect(),
                        ),
                    )?;
                    objects.push(r);
                    count("resupply_zone");
                }
            }
            "vegetation" => {
                let mut v = first_template(template, "vegetation")?;
                let native_layer = array(v.named("layers").context("template vegetation layers")?)?.first().cloned().context("template vegetation has no layer")?;
                place(&mut v, object, &full_name)?;
                let mut layers = Vec::new();
                for layer in array(object.named("layers").context("vegetation layers")?)? {
                    let mut l = layer.clone();
                    // 0.26's grass cook reads every native layer key (a layer
                    // without wind_factor crashes the client on match setup):
                    // keys the donor lacks come from the template's layer.
                    if let (ConfigValue::Named(fields), ConfigValue::Named(native)) = (&mut l, &native_layer) {
                        for field in native {
                            if field.name != "model_def" && !fields.iter().any(|f| f.name == field.name) {
                                fields.push(field.clone());
                            }
                        }
                    }
                    for def in array(layer.named("model_def").context("model_def")?)? {
                        vegetation_models.insert(model_of_reference(string(def, "name").context("veg model")?));
                    }
                    let file = string(layer, "filename").context("veg filename")?.replace('\\', "/");
                    let emitted = match port {
                        Port::Map(_) => file.clone(),
                        Port::Lobby(lobby) => {
                            let name = file.strip_prefix("vegetation/").unwrap_or(&file);
                            let emitted = format!("vegetation/{}/{name}", lobby.vegetation_folder);
                            l.set_path("filename", ConfigValue::String(emitted.clone()))?;
                            emitted
                        }
                    };
                    vegetation_files.insert(file, emitted);
                    layers.push(l);
                }
                v.set_path("layers", ConfigValue::Indexed(layers))?;
                objects.push(v);
                count("vegetation");
            }
            "particle" => {
                let name = string(object, "particle_name").or_else(|| string(object, "lib_name")).unwrap_or("");
                match (particle_replacements.get(name), &particle_template) {
                    (Some(native), Some(template)) => {
                        let mut p = template.clone();
                        place(&mut p, object, &full_name)?;
                        p.set_path("lib_name", ConfigValue::String(native.clone()))?;
                        if p.named("path").is_some() {
                            p.set_path("path", ConfigValue::String(native.clone()))?;
                        }
                        objects.push(p);
                        count("particle");
                    }
                    _ => *dropped.entry(format!("particle {name}")).or_default() += 1,
                }
            }
            // A sound emitter: the same object in both builds (0.69d adds a
            // fade-in time and an importance flag 0.26 does not read).
            "object_sound" if donor_sounds.is_some() => {
                let name = string(object, "sound_name").unwrap_or("");
                let form = SoundForm::of_emitter(object);
                let playable = form.filter(|f| donor_sounds.is_some_and(|playable| playable.contains(&(name.to_owned(), *f))));
                match (playable, &sound_template) {
                    (Some(form), Some(template)) => {
                        let mut s = template.clone();
                        place(&mut s, object, &full_name)?;
                        copy_shared(&mut s, object, &["sound_name", "sound_type", "resource_id"])?;
                        objects.push(s);
                        count("object_sound");
                        sounds.insert((name.to_owned(), form));
                    }
                    _ => *dropped.entry(format!("object_sound {name} {form:?} (0.26 has no such sound in that form and the donor none to import)")).or_default() += 1,
                }
            }
            // A hanging cable: the same object in both builds (0.46c2 adds a
            // texture tile 0.26 does not read).
            "wire_set" if templates_of(template, "wire_set").first().is_some() => {
                let mut w = first_template(template, "wire_set")?;
                place(&mut w, object, &full_name)?;
                copy_shared(
                    &mut w,
                    object,
                    &["fragments_count", "iterations", "margin", "offset1", "points_count", "stiftness", "timescale", "wire_width"],
                )?;
                w.set_path("points", object.named("points").context("wire_set without points")?.clone())?;
                objects.push(w);
                count("wire_set");
            }
            // Height fog in a box (the pond's mist): the same object and
            // fields in both builds.
            "volume_fog" if !templates_of(template, "volume_fog").is_empty() => {
                let mut f = first_template(template, "volume_fog")?;
                place(&mut f, object, &full_name)?;
                copy_shared(
                    &mut f,
                    object,
                    &[
                        "color", "density", "density_offset", "direction", "height_falloff_offset", "near_density", "noise_scale", "speed",
                        "transparency_multiplier", "wave_length",
                    ],
                )?;
                objects.push(f);
                count("volume_fog");
            }
            "collision_geometry" => {} // linked ones are added below
            "environment" => {}
            other => *dropped.entry(other.to_owned()).or_default() += 1,
        }
    }
    for link in &kept_collision_geometry {
        let donor_geometry = by_name[link.as_str()];
        let mut c = collision_geometry_template()?;
        place(&mut c, donor_geometry, link)?;
        copy_shared(&mut c, donor_geometry, &["collision_filter_group", "collision_filter_mask", "filter_group", "filter_mask", "mode"])?;
        let meshes = array(donor_geometry.named("meshes").context("collision meshes")?)?;
        let native_mesh = array(c.named("meshes").unwrap())?[0].clone();
        let mut out = Vec::new();
        for mesh in meshes {
            let mut m = native_mesh.clone();
            for field in ["position", "rotation", "scale"] {
                m.set_path(field, ConfigValue::Float3(float3(mesh, field)?))?;
            }
            m.set_path("type", ConfigValue::Integer(integer(mesh, "type").context("mesh type")?))?;
            out.push(m);
        }
        c.set_path("meshes", ConfigValue::Indexed(out))?;
        objects.push(c);
        count("collision_geometry");
    }

    for (what, n) in &dropped {
        let why = match port {
            Port::Map(_) => "no 0.26 counterpart or not part of TDM",
            Port::Lobby(_) => "no 0.26 counterpart",
        };
        notes.push(format!("dropped {n} {what} ({why})"));
    }

    let mut project = match port {
        Port::Map(map) => {
            // Spawns: the donor's TDM folder, on native respawn points.
            let respawn_template = first_template(template, "respawn_point")?;
            let mut respawns = Vec::new();
            let mut teams = BTreeMap::<i32, usize>::new();
            let donor_respawns = donor
                .named("server_objects")
                .and_then(|s| s.named("respawn_points"))
                .context("donor has no respawn points")?;
            for spawn in array(donor_respawns)? {
                let full_name = string(spawn, "full_name").unwrap_or("");
                if !full_name.starts_with(&map.spawn_folder) {
                    continue;
                }
                let mut r = respawn_template.clone();
                place(&mut r, spawn, full_name)?;
                let team = integer(spawn, "team").context("spawn team")?;
                ensure!(matches!(team, 0 | 1), "{full_name}: unexpected team {team}");
                copy_shared(&mut r, spawn, &["team", "priority", "point_id", "invulnerability_time"])?;
                // 0.26's loader treats absent check radii as no check; the donor's
                // radii are authored for its spawns, keep them.
                for field in ["ally_check_radius", "enemy_check_radius"] {
                    if let Some(v) = real(spawn, field) {
                        r.set_path(field, ConfigValue::Float(v))?;
                    }
                }
                *teams.entry(team).or_default() += 1;
                respawns.push(r);
            }
            ensure!(
                teams.get(&0).copied().unwrap_or(0) > 0 && teams.get(&1).copied().unwrap_or(0) > 0,
                "both teams need spawns, got {teams:?}"
            );
            counts.insert("respawn_point".into(), respawns.len());
            notes.push(format!("spawns: {} from {} (team 0: {}, team 1: {})", respawns.len(), map.spawn_folder, teams[&0], teams[&1]));
            // project_name is the HUD minimap key, not a directory. 0.26's
            // Minimap.setProps sends keys it does not know to its level_09 slot,
            // which no 0.26 map uses; the UI bundle (build_069d_ui.py) puts the
            // donor minimap there.
            notes.push(format!("HUD minimap key: the donor's {:?}; 0.26 resolves unknown keys to its unused level_09 minimap slot", map.level));
            named(vec![
                ("project_name", ConfigValue::String(map.level.clone())),
                ("client_objects", ConfigValue::Indexed(objects)),
                ("render_visuals", ConfigValue::Indexed(visuals)),
                ("collision_objects", ConfigValue::Indexed(collisions)),
                (
                    "server_objects",
                    named(vec![("respawn_points", ConfigValue::Indexed(respawns))]),
                ),
            ])
        }
        // A lobby is a client project: no server objects.
        Port::Lobby(lobby) => {
            // The lobby menu plays the project's camera track from the start
            // and refuses a project without one: the 0.26 lobby's.
            objects.push(first_template(template, "track")?);
            count("track");
            for wall in &lobby.camera_walls {
                let [x, y, z] = wall.half_extents;
                collisions.push(named(vec![
                    ("lib_name", ConfigValue::String(format!("{UNIT_BOX_COLLISION}#[{x:.2}][{y:.2}][{z:.2}]"))),
                    ("position", ConfigValue::Float3(wall.centre)),
                    ("rotation", ConfigValue::Float3([0.0; 3])),
                    ("scale", ConfigValue::Float3(wall.half_extents)),
                    // The groups of the 0.26 lobby's static collision.
                    ("cmask", ConfigValue::Integer(16)),
                    ("cgroup", ConfigValue::Integer(8)),
                ]));
                count("camera_wall");
            }
            named(vec![
                (
                    "project_name",
                    ConfigValue::String(string(template, "project_name").unwrap_or("lobby_scene").to_owned()),
                ),
                ("client_objects", ConfigValue::Indexed(objects)),
                ("render_visuals", ConfigValue::Indexed(visuals)),
                ("collision_objects", ConfigValue::Indexed(collisions)),
                (
                    "srp_lobby",
                    named(vec![
                        ("weapon", ConfigValue::Float3(lobby.weapon)),
                        ("weapon_view", ConfigValue::Float(lobby.weapon_view)),
                    ]),
                ),
            ])
        }
    };
    if let Some(camera) = template.named("camera") {
        let mut camera = camera.clone();
        if let Some(c) = donor.named("camera") {
            copy_shared(&mut camera, c, &["position", "rotation", "direction", "fov"])?;
        }
        project.set_path("camera", camera)?;
    }
    // Groups every native project carries (victory_item_spawn_points,
    // temporary_* instances) are present, empty: the 0.26 client reads them
    // on match setup whatever the mode is. Scalars (levelmap bounds) are not
    // copied; level_07 ships without them.
    if let (ConfigValue::Named(fields), ConfigValue::Named(native)) = (&mut project, template) {
        for field in native {
            let empty = match field.value {
                ConfigValue::Indexed(_) => ConfigValue::Indexed(Vec::new()),
                ConfigValue::Named(_) => ConfigValue::Named(Vec::new()),
                _ => continue,
            };
            if !fields.iter().any(|f| f.name == field.name) {
                fields.push(NamedValue { name: field.name.clone(), value: empty });
            }
        }
    }
    Ok(SceneReport {
        project,
        models,
        vegetation_models,
        vegetation_files,
        probe_textures,
        generated_probes,
        tone: scene_tone,
        light_scale,
        sun: scene_sun,
        sounds,
        environment_textures,
        decal_materials,
        counts,
        notes,
    })
}

/// The brightest 0.26 ambient light a scaled 0.69d one becomes (0.26's own
/// stop at 2.2 in the lobby and 4 in 0.46c2's).
const AMBIENT_MAX: f32 = 3.0;

/// Normalize ambient light intensities so their median matches
/// `target_median`, at most `AMBIENT_MAX`.
fn calibrate_ambient(project: &mut ConfigValue, target_median: f32) -> Result<f32> {
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else {
        bail!("no client objects")
    };
    let mut values: Vec<f32> = objects
        .iter()
        .filter(|o| kind(o) == "ambient_light")
        .filter_map(|o| real(o, "intensity"))
        .filter(|v| *v > 0.0)
        .collect();
    if values.is_empty() {
        return Ok(1.0);
    }
    values.sort_by(f32::total_cmp);
    let median = values[values.len() / 2];
    let scale = target_median / median;
    // 0.69d's brightest (lamp shades, painted window light) are tens of times
    // its median under its auto exposure; 0.26 has none and draws them white.
    for o in objects.iter_mut().filter(|o| kind(o) == "ambient_light") {
        let v = (real(o, "intensity").unwrap_or(0.0) * scale).min(AMBIENT_MAX);
        o.set_path("intensity", ConfigValue::Float(v))?;
    }
    Ok(scale)
}

fn median_ambient(template: &ConfigValue) -> f32 {
    let mut v: Vec<f32> = templates_of(template, "ambient_light")
        .into_iter()
        .filter_map(|o| real(o, "intensity"))
        .collect();
    if v.is_empty() {
        return 1.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

fn cfg(db: &mut ResourceDb, path: &str) -> Result<ConfigValue> {
    Ok(BinaryConfig::parse(&db.read(path)?)
        .with_context(|| format!("decoding {path}"))?
        .root)
}

/// Whether the 0.26 model at the same path draws and collides like the donor:
/// identical collision payloads and render bounds within 5 cm.
/// A model's `game_material_settings` as the donor names them: shading group
/// -> game material name (an unassigned group left out).
fn game_material_names_of(settings: &ConfigValue) -> BTreeMap<String, String> {
    let Some(ConfigValue::Named(entries)) = settings.named("game_material_settings") else { return BTreeMap::new() };
    entries
        .iter()
        .filter_map(|e| match e.value.named("game_material_name") {
            Some(ConfigValue::String(n)) if !n.is_empty() && n != "not assigned or deleted" => Some((e.name.clone(), n.clone())),
            _ => None,
        })
        .collect()
}

/// The faces of a collision mesh's `face_data` by shading group (chunk 0x1b:
/// `u16 n` and n NUL-terminated names; chunk 0x1c: a `u16` name index a
/// face). Both builds write it so.
fn faces_by_group(bytes: &[u8]) -> BTreeMap<String, usize> {
    let mut names = Vec::new();
    let mut counts = BTreeMap::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let id = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let Some(body) = bytes.get(at + 8..at + 8 + size) else { break };
        match id {
            0x1b if body.len() >= 2 => {
                let n = u16::from_le_bytes([body[0], body[1]]) as usize;
                names = body[2..].split(|&b| b == 0).take(n).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
            }
            0x1c => {
                for face in body.chunks_exact(2) {
                    let i = u16::from_le_bytes([face[0], face[1]]) as usize;
                    if let Some(name) = names.get(i) {
                        *counts.entry(name.clone()).or_insert(0) += 1;
                    }
                }
            }
            _ => {}
        }
        at += 8 + size;
    }
    counts
}

/// The character controller takes a face by its game material's
/// `physic.walker_behaviour` (0.26g's step-down callback 0x84420: 0 ground
/// up to the slope limit, 1 always ground, 2 never ground, only a slide), so a
/// donor material must land on a target one that walks the same. The two
/// builds' dictionaries give one name different behaviours: 0.69d's
/// `ground_not_walkable` (the walker meshes' floors and stairs) is ground by
/// slope, 0.26g's is never ground, and a body on it in the port cannot walk.
/// The build stops on such a pair; `game_material_names` maps the donor
/// material to a target one that walks as it does.
struct WalkerBehaviours {
    donor: BTreeMap<String, i32>,
    target: BTreeMap<String, i32>,
    /// (donor name, target name) -> (models using it, walker faces and
    /// primitives, collision faces and primitives).
    pairs: BTreeMap<(String, String), (usize, usize, usize)>,
    /// Pairs that walk otherwise: (donor name, target name) -> a model.
    differing: BTreeMap<(String, String), String>,
}

impl WalkerBehaviours {
    fn new(donor: &mut ResourceDb, target: &mut ResourceDb) -> Result<Self> {
        Ok(Self {
            donor: crate::target_native_map::load_walker_behaviours(donor)?,
            target: crate::target_native_map::load_walker_behaviours(target)?,
            pairs: BTreeMap::new(),
            differing: BTreeMap::new(),
        })
    }

    fn describe(behaviour: i32) -> &'static str {
        match behaviour {
            0 => "ground by slope",
            1 => "always ground",
            2 => "never ground",
            _ => "an unknown behaviour",
        }
    }

    fn check(
        &mut self,
        donor: &mut ResourceDb,
        model_root: &str,
        donor_names: &BTreeMap<String, String>,
        resolved: &BTreeMap<String, (String, i32)>,
    ) -> Result<()> {
        // A mesh's faces by shading group (face_data) and its primitives
        // (exported_primitives: a box, sphere or cylinder a primitive, its
        // `mtl` an index into `mtl_list`): School's basement floors are boxes.
        let mut used = |mesh: &str| -> Result<BTreeMap<String, usize>> {
            let path = format!("{model_root}/{mesh}/face_data");
            let mut counts = if donor.contains(&path) { faces_by_group(&donor.read(&path)?) } else { BTreeMap::new() };
            let path = format!("{model_root}/{mesh}/exported_primitives");
            if donor.contains(&path) {
                let config = BinaryConfig::parse(&donor.read(&path)?)?.root;
                let names: Vec<String> = match config.named("mtl_list") {
                    Some(ConfigValue::Indexed(list)) => list.iter().map(|v| if let ConfigValue::String(s) = v { s.clone() } else { String::new() }).collect(),
                    _ => Vec::new(),
                };
                if let Some(ConfigValue::Indexed(primitives)) = config.named("primitives") {
                    for primitive in primitives {
                        if let Some(name) = primitive.named("mtl").and_then(|m| if let ConfigValue::Integer(i) = m { names.get(*i as usize) } else { None }) {
                            *counts.entry(name.clone()).or_insert(0) += 1;
                        }
                    }
                }
            }
            Ok(counts)
        };
        let (walker_used, collision_used) = (used("walker_collision")?, used("collision")?);
        for (group, (target_name, _)) in resolved {
            let Some(source) = donor_names.get(group) else { continue };
            let key = (source.clone(), target_name.clone());
            let (a, b) = (self.donor.get(source).copied().unwrap_or(0), self.target.get(target_name).copied().unwrap_or(0));
            if a != b {
                self.differing.entry(key.clone()).or_insert_with(|| model_root.to_owned());
            }
            let (w, c) = (walker_used.get(group).copied().unwrap_or(0), collision_used.get(group).copied().unwrap_or(0));
            let e = self.pairs.entry(key).or_insert((0, 0, 0));
            if w + c > 0 {
                e.0 += 1;
                e.1 += w;
                e.2 += c;
            }
        }
        Ok(())
    }

    /// The build's notes: each donor material the manifest maps to another
    /// name so that it walks the same, and how much it covers; an error for
    /// a pair that walks otherwise.
    fn notes(&self, names: &BTreeMap<String, String>) -> Result<Vec<String>> {
        if !self.differing.is_empty() {
            let list: Vec<String> = self
                .differing
                .iter()
                .map(|((s, t), model)| {
                    let (models, w, c) = self.pairs[&(s.clone(), t.clone())];
                    format!(
                        "{s} ({} in the donor) as {t} ({} in 0.26g): {w} walker and {c} collision faces or primitives in {models} models, first {model}",
                        Self::describe(self.donor.get(s).copied().unwrap_or(0)),
                        Self::describe(self.target.get(t).copied().unwrap_or(0)),
                    )
                })
                .collect();
            bail!(
                "game materials that would walk otherwise in the port; map each in game_material_names to a 0.26g material that walks as the donor's does:\n  {}",
                list.join("\n  ")
            );
        }
        Ok(self
            .pairs
            .iter()
            .filter(|((s, t), _)| s != t && names.get(s) == Some(t) && self.target.contains_key(s))
            .map(|((s, t), (models, w, c))| {
                format!(
                    "walker behaviour: the donor's {s} ({}) is {t} ({}), 0.26g's {s} being {}: {w} walker and {c} collision faces or primitives in {models} models",
                    Self::describe(self.donor.get(s).copied().unwrap_or(0)),
                    Self::describe(self.target.get(t).copied().unwrap_or(0)),
                    Self::describe(self.target[s]),
                )
            })
            .collect())
    }
}

fn native_equivalent(model: &str, donor: &mut ResourceDb, target: &mut ResourceDb) -> Result<bool> {
    let root = format!("models/{model}.model/");
    if !target.is_file(&format!("{root}settings")) {
        return Ok(false);
    }
    for kind in ["collision", "walker_collision"] {
        for member in ["vertices", "indices", "exported_primitives"] {
            let path = format!("{root}{kind}/{member}");
            match (donor.is_file(&path), target.is_file(&path)) {
                (false, false) => {}
                (true, true) => {
                    if donor.read(&path)? != target.read(&path)? {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    let properties = format!("{root}render/export_properties");
    if !(donor.is_file(&properties) && target.is_file(&properties)) {
        return Ok(false);
    }
    let (Some(a), Some(b)) = (
        bounding_box(&cfg(donor, &properties)?),
        bounding_box(&cfg(target, &properties)?),
    ) else {
        return Ok(false);
    };
    Ok(a.0.iter().chain(&a.1).zip(b.0.iter().chain(&b.1)).all(|(x, y)| (x - y).abs() <= 0.05))
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(a, _)| a)
}

fn relocate(path: &str, namespace: &str) -> String {
    let (family, tail) = path.split_once('/').expect("resource has a family");
    format!("{family}/{namespace}/{tail}")
}

/// Where the modes' native projects and options are read: the target with
/// the manifest's published patches mounted over it, each checked.
fn mode_sources(target_path: &Path, expected: &[String], given: &[std::path::PathBuf]) -> Result<ResourceDb> {
    ensure!(
        expected.len() == given.len(),
        "the manifest names {} published patches, {} given",
        expected.len(),
        given.len()
    );
    for (path, sha) in given.iter().zip(expected) {
        check_hash(path, sha)?;
    }
    let volumes: Vec<std::path::PathBuf> = std::iter::once(target_path.to_path_buf()).chain(given.iter().cloned()).collect();
    ResourceDb::open_split(&volumes)
}

fn path_value<'a>(config: &'a ConfigValue, path: &str) -> Option<&'a ConfigValue> {
    path.split('.').try_fold(config, |config, key| config.named(key))
}

fn full_names(objects: &[ConfigValue]) -> BTreeSet<String> {
    objects.iter().filter_map(|o| string(o, "full_name")).map(str::to_owned).collect()
}

/// The client objects of `source` whose `full_name` starts with one of
/// `spec.include`, added to the scene as they are.
fn add_native_objects(project: &mut ConfigValue, source: &ConfigValue, spec: &NativeObjects, notes: &mut Vec<String>) -> Result<()> {
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else { bail!("no objects") };
    let taken = full_names(objects);
    let native = array(source.named("client_objects").with_context(|| format!("{} has no client objects", spec.project))?)?;
    let mut added = BTreeMap::<String, usize>::new();
    for object in native {
        let name = string(object, "full_name").unwrap_or("");
        if !spec.include.iter().any(|prefix| name.starts_with(prefix.as_str())) {
            continue;
        }
        ensure!(!taken.contains(name), "{name}: the scene has an object of that name");
        objects.push(object.clone());
        *added.entry(kind(object).to_owned()).or_default() += 1;
    }
    ensure!(!added.is_empty(), "no client object of {} starts with {:?}", spec.project, spec.include);
    notes.push(format!("native objects of {} under {:?}, in every mode: {added:?}", spec.project, spec.include));
    Ok(())
}

/// Shifts an object's `position` and its world-space parts'.
fn shift(object: &mut ConfigValue, by: [f32; 3]) -> Result<()> {
    let moved = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| p[i] + by[i]) };
    let p = float3(object, "position")?;
    object.set_path("position", ConfigValue::Float3(moved(p)))?;
    for part in ["spawned_item", "visual_geometry"] {
        if let Some(part) = object.named_mut(part) {
            let p = float3(part, "position")?;
            part.set_path("position", ConfigValue::Float3(moved(p)))?;
        }
    }
    Ok(())
}

/// The ported scene with a native mode's layout ([`ModeSpec`]); `template`
/// is the native project the scene was made on (the map's team deathmatch).
fn mode_project(scene: &ConfigValue, native: &ConfigValue, template: &ConfigValue, mode: &ModeSpec, notes: &mut Vec<String>) -> Result<ConfigValue> {
    let mut project = scene.clone();
    let ConfigValue::Named(fields) = native else { bail!("{} is not a project", mode.native_project) };
    let mut added = BTreeMap::<String, usize>::new();
    let mut dropped = vec![0_usize; mode.drop.len()];
    let mut dropped_objects = 0;
    let placed = |entry: &ConfigValue| (string(entry, "lib_name").map(str::to_owned), float3(entry, "position").ok().map(|p| p.map(f32::to_bits)));
    for field in fields {
        match (field.name.as_str(), &field.value) {
            ("server_objects", value) => project.set_path("server_objects", value.clone())?,
            ("client_objects", value) => {
                let in_template = full_names(array(template.named("client_objects").context("template has no client objects")?)?);
                let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else { bail!("no objects") };
                let taken = full_names(objects);
                for object in array(value)? {
                    let name = string(object, "full_name").unwrap_or("");
                    if in_template.contains(name) {
                        continue;
                    }
                    if let Some(d) = mode.drop_objects.iter().find(|d| d.full_name == name) {
                        notes.push(format!("{}: left out {name}: {}", mode.output_project, d.why));
                        dropped_objects += 1;
                        continue;
                    }
                    ensure!(!taken.contains(name), "{name}: the scene has an object of that name");
                    objects.push(object.clone());
                    *added.entry(format!("client {}", kind(object))).or_default() += 1;
                }
            }
            (name, ConfigValue::Indexed(entries)) => {
                let in_template: BTreeSet<_> = match template.named(name) {
                    Some(list) => array(list)?.iter().map(placed).collect(),
                    None => BTreeSet::new(),
                };
                let mut kept = Vec::new();
                for entry in entries {
                    if in_template.contains(&placed(entry)) {
                        continue;
                    }
                    let lib = string(entry, "lib_name").unwrap_or("");
                    let at = float3(entry, "position").unwrap_or([f32::NAN; 3]);
                    if let Some(i) = mode.drop.iter().position(|d| {
                        (lib == d.model || lib.starts_with(&format!("resources/models/{}.model/", d.model)))
                            && d.position.iter().zip(at).all(|(a, b)| (a - b).abs() < 0.01)
                    }) {
                        dropped[i] += 1;
                        continue;
                    }
                    kept.push(entry.clone());
                }
                if kept.is_empty() {
                    continue;
                }
                *added.entry(name.to_owned()).or_default() += kept.len();
                match project.named_mut(name) {
                    Some(ConfigValue::Indexed(list)) => list.extend(kept),
                    _ => project.set_path(name, ConfigValue::Indexed(kept))?,
                }
            }
            _ => {}
        }
    }
    for (d, n) in mode.drop.iter().zip(&dropped) {
        ensure!(*n > 0, "{}: nothing of {} at {:?} to leave out", mode.native_project, d.model, d.position);
        notes.push(format!("{}: left out {} at {:?} ({n} entries): {}", mode.output_project, d.model, d.position, d.why));
    }
    ensure!(dropped_objects == mode.drop_objects.len(), "{}: {} of the client objects to leave out found", mode.native_project, dropped_objects);
    for m in &mode.moves {
        let mut found = 0;
        let mut visit = |objects: &mut Vec<ConfigValue>| -> Result<()> {
            for object in objects.iter_mut().filter(|o| string(o, "full_name") == Some(m.full_name.as_str())) {
                shift(object, m.by)?;
                found += 1;
            }
            Ok(())
        };
        if let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") {
            visit(objects)?;
        }
        if let Some(ConfigValue::Named(groups)) = project.named_mut("server_objects") {
            for group in groups {
                if let ConfigValue::Indexed(objects) = &mut group.value {
                    visit(objects)?;
                }
            }
        }
        ensure!(found == 1, "{}: {} objects named {}", mode.output_project, found, m.full_name);
        notes.push(format!("{}: moved {} by {:?}: {}", mode.output_project, m.full_name, m.by, m.why));
    }
    let server: BTreeMap<String, usize> = match project.named("server_objects") {
        Some(ConfigValue::Named(groups)) => groups.iter().map(|g| (g.name.clone(), array(&g.value).map_or(0, <[_]>::len))).collect(),
        _ => BTreeMap::new(),
    };
    notes.push(format!("{}: {}'s layout over the scene: added {added:?}; its server objects {server:?}", mode.output_project, mode.native_project));
    Ok(project)
}

/// The manifest's `modes`: each one's project and options. The port's own
/// options (`port_mode`) give every mode its level, loading screen and map
/// name.
fn emit_modes(
    scene: &ConfigValue,
    port_mode: &ConfigValue,
    spec: &MapSpec,
    sources: &mut ResourceDb,
    output: &Path,
    files: &mut Vec<BuiltFile>,
    notes: &mut Vec<String>,
) -> Result<Vec<(u16, String)>> {
    let template = cfg(sources, &spec.template_project)?;
    let mut registered = Vec::new();
    for mode in &spec.modes {
        let native = cfg(sources, &mode.native_project)?;
        let project = mode_project(scene, &native, &template, mode, notes)?;
        let project_path = format!("projects/{}/client_project", mode.output_project);
        ensure!(!sources.contains(&project_path), "{project_path} exists");
        let what = format!("the scene with the mode layout of {}", mode.native_project);
        emit(output, &project_path, &BinaryConfig { root: project }.to_bytes()?, &what, files)?;
        let mut options = cfg(sources, &mode.native_mode)?;
        options.set_path("mode.name", ConfigValue::String(mode.mode_name.trim_end_matches(".options").into()))?;
        options.set_path("mode.match_making_params.map_name", ConfigValue::String(mode.output_project.clone()))?;
        for path in ["mode.match_making_params.map_id", "mode.ui.loading_screen_id", "mode.ui.map_name"] {
            let value = path_value(port_mode, path).with_context(|| format!("the port's mode has no {path}"))?;
            options.set_path(path, value.clone())?;
        }
        let mode_path = format!("gameplay/game_modes/{}", mode.mode_name);
        ensure!(!sources.contains(&mode_path), "{mode_path} exists");
        let what = format!("{} on the port's level and names", mode.native_mode);
        emit(output, &mode_path, &BinaryConfig { root: options }.to_bytes()?, &what, files)?;
        registered.push((mode.id, mode.mode_name.clone()));
    }
    Ok(registered)
}

pub fn build(
    manifest_path: &Path,
    donor_path: &Path,
    target_path: &Path,
    published_patches: &[std::path::PathBuf],
    shared_packs: &[std::path::PathBuf],
    output: &Path,
) -> Result<Record> {
    let m: Manifest = serde_json::from_reader(fs::File::open(manifest_path)?)
        .with_context(|| format!("reading {}", manifest_path.display()))?;
    ensure!(
        matches!(m.source_build, SourceBuild::V069d | SourceBuild::V046c2),
        "this builder ports 0.69d and 0.46c2 scenes"
    );
    let port = m.port()?;
    let ns = m.namespace();
    let relocate = |path: &str| relocate(path, &ns);
    eprintln!("Checking donor and target fingerprints...");
    check_hash(donor_path, &m.donor_fingerprint)?;
    check_hash(target_path, &m.target_sha256)?;
    let mut donor = ResourceDb::open(donor_path)?;
    // The target through the vendored reader, as the 0.69d packs were built:
    // it shows a hard link to a folder in 0.26g (alarm_red.model/collision)
    // as a bare node, where skhid-srp's reader lists the folder's files and
    // School would take 0.26g's own alarm_red. To be revisited for alarm_red.
    let mut target = ResourceDb::open_split(&[target_path.to_path_buf()])?;
    let mut mode_sources = match &port {
        Port::Map(spec) if !spec.modes.is_empty() => Some(mode_sources(target_path, &spec.published_patches, published_patches)?),
        _ => {
            ensure!(published_patches.is_empty(), "published patches serve the manifest's `modes`; it has none");
            None
        }
    };

    let mut dictionary = cfg(&mut target, DICTIONARY)?;
    if let Port::Map(spec) = &port {
        if let Some(ConfigValue::Indexed(entries)) = dictionary.named("maps_dict") {
            for id in std::iter::once(spec.id).chain(spec.modes.iter().map(|mode| mode.id)) {
                ensure!(
                    !entries.iter().any(|entry| integer(entry, "id") == Some(id.into())),
                    "map ID {id} is already registered"
                );
            }
        } else {
            bail!("0.26 dictionary has no maps_dict");
        }
    }
    let template = cfg(&mut target, port.template_project())?;
    let donor_project = cfg(&mut donor, port.donor_project())?;
    eprintln!("Converting the scene...");
    // Scene objects both builds have, from the donor's own project:
    // a particle 0.26 ships under the same name (0.69d kept the effect) is
    // drawn with 0.26's, and, unless the manifest takes a native map's
    // emitters (`ambient_sounds`), the donor's sound emitters play the sounds
    // 0.26 ships or the donor's own files can be imported for (`SoundFiles`).
    let donor_client_objects = array(donor_project.named("client_objects").context("no client_objects")?)?;
    let mut particles = m.particle_replacements.clone();
    for object in donor_client_objects.iter().filter(|o| kind(o) == "particle") {
        if let Some(name) = string(object, "particle_name").or_else(|| string(object, "lib_name")) {
            if !particles.contains_key(name) && target.is_file(&format!("particles/{name}.particle")) {
                particles.insert(name.to_owned(), name.to_owned());
            }
        }
    }
    let mut sound_files = BTreeMap::<(String, SoundForm), SoundFiles>::new();
    if m.ambient_sounds.is_none() && !m.source_build.early() {
        for o in donor_client_objects.iter().filter(|o| kind(o) == "object_sound") {
            let (Some(name), Some(form)) = (string(o, "sound_name"), SoundForm::of_emitter(o)) else { continue };
            let key = (name.to_owned(), form);
            if !sound_files.contains_key(&key) {
                if let Some(files) = SoundFiles::find(&mut donor, &target, name, form)? {
                    sound_files.insert(key, files);
                }
            }
        }
    }
    let playable: BTreeSet<(String, SoundForm)> = sound_files.keys().cloned().collect();
    let mut scene = convert_scene(&donor_project, &template, &port, m.photometric(), &particles, m.ambient_sounds.is_none().then_some(&playable))?;
    if m.source_build == SourceBuild::V069d {
        let layers = grass_scales_026(&mut scene.project)?;
        if layers > 0 {
            scene.notes.push(format!(
                "grass size: {layers} vegetation layers' model scales s as √s up to 1 (0.26g draws a grass instance at s², 0.69d at s; above 1 0.26g's clamped rows draw s tall), random_scale over the same map"
            ));
        }
    }
    if let Port::Lobby(lobby) = &port {
        for prop in &lobby.native_props {
            let settings = format!("models/{}.model/settings", prop.lib);
            ensure!(target.is_file(&settings), "native prop {}: {settings} is not in 0.26", prop.lib);
            let collision = format!("models/{}.model/collision", prop.lib);
            let has_collision =
                ["vertices", "exported_primitives"].iter().any(|leaf| target.is_file(&format!("{collision}/{leaf}")));
            let placed = |lib: String, extra: Vec<(&str, ConfigValue)>| {
                let mut fields = vec![
                    ("lib_name", ConfigValue::String(lib)),
                    ("position", ConfigValue::Float3(prop.position)),
                    ("rotation", ConfigValue::Float3([0.0, prop.yaw, 0.0])),
                    ("scale", ConfigValue::Float3([1.0; 3])),
                ];
                fields.extend(extra);
                named(fields)
            };
            let Some(ConfigValue::Indexed(visuals)) = scene.project.named_mut("render_visuals") else { bail!("no render_visuals") };
            visuals.push(placed(prop.lib.clone(), Vec::new()));
            if has_collision {
                let Some(ConfigValue::Indexed(collisions)) = scene.project.named_mut("collision_objects") else {
                    bail!("no collision_objects")
                };
                // the groups of the 0.26 lobby's prop collision, which its camera's ray meets
                collisions.push(placed(
                    format!("resources/{collision}"),
                    vec![("cmask", ConfigValue::Integer(16)), ("cgroup", ConfigValue::Integer(8))],
                ));
            }
            scene.notes.push(format!(
                "native prop {} at ({:.2}, {:.2}, {:.2}), yaw {:.3}{}",
                prop.lib,
                prop.position[0],
                prop.position[1],
                prop.position[2],
                prop.yaw,
                if has_collision { ", with its collision" } else { "" }
            ));
        }
    }
    if let Port::Lobby(lobby) = &port
        && !lobby.native_scenery.is_empty()
    {
        let note = place_native_scenery(&mut scene.project, &lobby.native_scenery, |p| target.is_file(p))?;
        scene.notes.push(note);
    }
    let donor_lit = port.donor_lit();
    let ambient_scale = if m.photometric() && !donor_lit {
        Some(calibrate_ambient(&mut scene.project, median_ambient(&template))?)
    } else {
        None
    };
    if let Some(sounds) = &m.ambient_sounds {
        let source = cfg(&mut target, &sounds.project)?;
        let Some(ConfigValue::Indexed(objects)) = scene.project.named_mut("client_objects") else { bail!("no objects") };
        let mut added = 0;
        for sound in templates_of(&source, "object_sound") {
            let names = [string(sound, "full_name").unwrap_or(""), string(sound, "sound_name").unwrap_or("")];
            if !sounds.include.iter().any(|p| names.iter().any(|n| n.starts_with(p.as_str()))) {
                continue;
            }
            let mut sound = sound.clone();
            let p = float3(&sound, "position")?;
            sound.set_path("position", ConfigValue::Float3(std::array::from_fn(|i| p[i] + sounds.offset[i])))?;
            objects.push(sound);
            added += 1;
        }
        scene.counts.insert("object_sound".into(), added);
        scene.notes.push(format!("ambience: {added} native object_sound emitters from {} (the donor's sound environments have no 0.26 counterpart)", sounds.project));
    }
    if m.ambient_sounds.is_none() && !scene.sounds.is_empty() {
        let imported: Vec<String> = scene.sounds.iter().filter(|k| matches!(sound_files.get(*k), Some(SoundFiles::Imported(_)))).map(|(n, f)| format!("{n} ({f:?})")).collect();
        scene.notes.push(format!(
            "ambience: the donor's {} sound emitters where it has them, {} sounds; its own files for the ones 0.26 does not ship: {imported:?}",
            scene.counts.get("object_sound").copied().unwrap_or(0),
            scene.sounds.len()
        ));
    }
    let mut notes = std::mem::take(&mut scene.notes);
    match ambient_scale {
        Some(scale) => notes.push(format!("ambient lights: 0.69d lux scaled by {scale:.4} so their median intensity matches the template's")),
        None if donor_lit => {}
        None => notes.push(format!("ambient lights and lights: {}'s intensities, which are 0.26's", m.source_build.label())),
    }

    // Which models come from 0.26 and which from the donor.
    let mut native_models = BTreeSet::new();
    let mut donor_models = BTreeSet::new();
    let all_models: BTreeSet<String> = scene.models.iter().chain(&scene.vegetation_models).cloned().collect();
    for model in &all_models {
        let root = format!("models/{model}.model/");
        let in_donor = donor.paths_with_prefix(&root).next().is_some();
        let use_native = !m.force_donor_models.contains(model)
            && !scene.vegetation_models.contains(model)
            && (!in_donor || native_equivalent(model, &mut donor, &mut target)?);
        if use_native {
            ensure!(
                target.paths_with_prefix(&root).next().is_some(),
                "model {model} exists in neither build"
            );
            native_models.insert(model.clone());
        } else {
            donor_models.insert(model.clone());
        }
    }
    notes.push(format!(
        "models: {} native 0.26 models reused (same collision, render bounds within 5 cm), {} imported from {}",
        native_models.len(),
        donor_models.len(),
        m.source_build.label()
    ));

    // Donor files: the imported models' files, their materials and textures.
    let mut donor_files = BTreeSet::new();
    let mut material_usage: BTreeMap<String, Usage> = BTreeMap::new();
    let mut surface_strides: BTreeMap<String, usize> = BTreeMap::new();
    let mut surface_lod: BTreeMap<String, usize> = BTreeMap::new();
    let mut lod1_only: BTreeSet<String> = BTreeSet::new();
    // Surface directory -> (stride, vertices, indices) of the mesh as emitted.
    let mut emitted_meshes: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    // Model root -> LOD0 surfaces that get generated LOD1/LOD2 copies.
    let mut generate_lods: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for model in &donor_models {
        let root = format!("models/{model}.model/");
        let mut files: Vec<String> = donor
            .paths_with_prefix(&root)
            .filter(|p| donor.is_file(p))
            .map(str::to_owned)
            .collect();
        ensure!(!files.is_empty(), "donor model {model} has no files");
        // Render geometry no material or LOD names is not drawn by 0.69d
        // either (stale export leftovers); it is not imported.
        let settings_probe = model_settings(&mut donor, &format!("{root}settings"), m.source_build)?;
        let mut referenced = BTreeSet::new();
        if let Some(ConfigValue::Named(entries)) = settings_probe.named("material_settings") {
            referenced.extend(entries.iter().map(|e| e.name.clone()));
        }
        let stale: Vec<String> = files
            .iter()
            .filter_map(|f| f.strip_prefix(&format!("{root}render/"))?.strip_suffix("/converted_model").map(str::to_owned))
            .filter(|surface| !referenced.contains(surface))
            .collect();
        if !stale.is_empty() {
            files.retain(|f| !stale.iter().any(|s| f.starts_with(&format!("{root}render/{s}/"))));
            notes.push(format!("{root}: unreferenced render geometry not imported: {}", stale.join(", ")));
        }
        for file in &files {
            if file.ends_with("/converted_model") {
                let bytes = donor.read(file)?;
                surface_strides.insert(file.clone(), stride(&bytes).context("not static")?);
            }
        }
        let settings_path = format!("{root}settings");
        let settings = model_settings(&mut donor, &settings_path, m.source_build)?;
        let lods = surface_lods(&settings);
        for (surface, lod) in &lods {
            surface_lod.insert(format!("{root}render/{surface}/converted_model"), *lod);
        }
        // Surfaces listed only in LOD1 (some models also list one in LOD2).
        let listed = |lod: &str| -> BTreeSet<String> {
            match settings.named("lod_hierrarchy").and_then(|h| h.named(lod)).and_then(|l| l.named("surfaces")) {
                Some(ConfigValue::Indexed(v)) => v.iter().filter_map(|x| match x { ConfigValue::String(s) => Some(s.clone()), _ => None }).collect(),
                _ => BTreeSet::new(),
            }
        };
        let (l0, l2) = (listed("LOD0"), listed("LOD2"));
        for surface in listed("LOD1") {
            if !l0.contains(&surface) && !l2.contains(&surface) {
                lod1_only.insert(format!("{root}render/{surface}/converted_model"));
            }
        }
        if let Some(simplify) = m.simplify {
            let has_lod1 = lods.values().any(|l| *l > 0);
            let lod0: Vec<&String> = lods.iter().filter(|(_, l)| **l == 0).map(|(s, _)| s).collect();
            let terrain = m.decimate_terrain.iter().any(|p| model.starts_with(p.as_str()));
            if !has_lod1 && !lod0.is_empty() && !scene.vegetation_models.contains(model) && !terrain {
                let mut total = 0;
                for surface in &lod0 {
                    let path = format!("{root}render/{surface}/converted_model");
                    if donor.is_file(&path) {
                        total += triangles(&donor.read(&path)?);
                    }
                }
                if total > simplify.generate_above {
                    generate_lods.insert(root.trim_end_matches('/').to_owned(), lod0.iter().map(|s| (*s).clone()).collect::<Vec<_>>());
                }
            }
        }
        if let Some(ConfigValue::Named(entries)) = settings.named("material_settings") {
            for entry in entries {
                let Some(material) = string(&entry.value, "material_name") else { continue };
                if material.is_empty() {
                    continue;
                }
                let material = material.replace('\\', "/");
                let surface = format!("{root}render/{}/converted_model", entry.name);
                let usage = material_usage.entry(material).or_default();
                if surface_strides.get(&surface) == Some(&32) {
                    usage.vertex_colour = true;
                }
                if scene.vegetation_models.contains(model) {
                    usage.vegetation = true;
                }
            }
        }
        donor_files.extend(files);
    }
    for material in &scene.decal_materials {
        material_usage.entry(material.clone()).or_default();
    }

    // Material templates.
    let mut templates = BTreeMap::new();
    for (category, path) in &m.material_templates {
        let config = cfg(&mut target, &format!("material_instances/{path}.material"))
            .with_context(|| format!("loading template {path}"))?;
        templates.insert(category.clone(), (path.clone(), config));
    }
    let default_normal = "editor/default_nmap";
    // A native probe stands in for reflection cubemaps that ship nowhere: the
    // map's global one, or a lobby template's (a lobby's may be the donor's).
    let cube = match &port {
        // The template's largest probe (the map's global one when its probes
        // are native).
        Port::Map(_) => templates_of(&template, "environment_probe")
            .into_iter()
            .max_by(|a, b| real(a, "radius").unwrap_or(0.0).total_cmp(&real(b, "radius").unwrap_or(0.0)))
            .and_then(probe_texture)
            .context("template has no probe")?,
        Port::Lobby(_) => {
            let Some(ConfigValue::Indexed(objects)) = template.named("client_objects") else { bail!("no objects") };
            let probe = objects.iter().find(|o| kind(o) == "environment_probe").context("no probe")?;
            string(probe, "texture").context("probe texture")?.to_owned()
        }
    };
    ensure!(target.is_file(&format!("textures/{cube}.dds")), "global probe texture {cube} missing");
    ensure!(target.is_file(&format!("textures/{default_normal}.dds")), "no default normal map");

    // Terrain: one material per layer; segments take their dominant layer.
    let mut converted_materials: BTreeMap<String, ConvertedMaterial> = BTreeMap::new();
    let mut terrain_layers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut terrain_surface_material: BTreeMap<String, String> = BTreeMap::new();
    // Terrain surfaces drawn as a two-layer vertex blend: (base, blended) layer.
    let mut terrain_blend: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut terrain_mask: Option<((usize, usize, Vec<[u8; 4]>), f32)> = None;
    let mut textures = BTreeSet::new();
    // A donor-lit map draws the donor's clouds (its cirrus, 0.26's cumulus
    // bakes a sun glow in): the texture is imported.
    if donor_lit {
        let Some(ConfigValue::Indexed(objects)) = scene.project.named_mut("client_objects") else { bail!("no objects") };
        let environment = objects.iter_mut().find(|o| kind(o) == "environment").context("no environment")?;
        let clouds = environment.named("properties").and_then(|p| string(p, "sky_clouds_texture")).map(str::to_owned);
        if let Some(t) = clouds.filter(|t| donor.is_file(&format!("textures/{t}.dds")) && !target.is_file(&format!("textures/{t}.dds"))) {
            environment.set_path("properties.sky_clouds_texture", ConfigValue::String(format!("{ns}/{}", plain_texture(&t))))?;
            textures.insert(t);
        }
        // The scene's own colour grading texture (`SceneTone`).
        if scene.tone.is_some() {
            environment.set_path("properties.color_grading_texture", ConfigValue::String(format!("{ns}/{GRADING_TEXTURE}")))?;
        }
    }
    // Probe cubemaps this build makes (`MapProbes::Donor`).
    let mut generated_textures: BTreeSet<String> = scene.generated_probes.iter().map(|g| format!("{ns}/{}", g.texture)).collect();
    let mut metal_maps = BTreeMap::<String, (MetalSource, super::surface::MetalMaps)>::new();
    // 0.69d's maps of 0.26's own terrain effect the build makes, by the name
    // the material binds: what each is and the donor texture it comes from.
    let mut terrain_effect_maps = BTreeMap::<String, (TerrainMap, String)>::new();
    let mut material_notes = BTreeMap::<String, Vec<String>>::new();
    for (material, usage) in &material_usage {
        let path = format!("material_instances/{material}.material");
        if let Some(native) = m.native_materials.get(material) {
            ensure!(target.is_file(&format!("material_instances/{native}.material")), "native material {native} missing");
            notes.push(format!("{material}: drawn with the native {native} (manifest)"));
            continue;
        }
        if !donor.is_file(&path) {
            notes.push(format!(
                "{material}: named by a 0.69d surface but shipped by 0.69d {}; the name is kept",
                if target.is_file(&path) { "not, 0.26 has it" } else { "nor 0.26 (editor-only surface)" }
            ));
            continue;
        }
        let mut root = cfg(&mut donor, &path).with_context(|| format!("decal or model material {material}"))?;
        if m.source_build == SourceBuild::V046c2 {
            vocabulary_046(&mut root);
        }
        for (stage, texture) in drop_failing_stages(&mut root, |t| donor.is_file(&format!("textures/{t}.dds"))) {
            notes.push(format!("{material}: its {stage} samples {texture}, which 0.69d does not ship: 0.69d makes no {stage} for it, nor does the port"));
        }
        // 0.26's own terrain effect, which 0.69d kept for ground it did not
        // re-make (School's, Chemical Plant's): the native material of the
        // same name (its shipped permutation) with 0.69d's maps, as 0.69d
        // draws them (`TerrainEffectMaps`).
        if g_stage(&root).and_then(|s| s.named("effect")).and_then(|e| text(e, "effect_id")) == Some("g_stage_terrain") {
            ensure!(target.is_file(&path), "{material}: 0.26's g_stage_terrain, but 0.26 has no material of that name");
            let mut native = cfg(&mut target, &path).with_context(|| format!("0.26's {material}"))?;
            let mut what = Vec::new();
            for (field, donor_texture, kind) in terrain_effect_textures(&root) {
                let dds = format!("textures/{donor_texture}.dds");
                if !donor.is_file(&dds) {
                    // 0.69d binds a map it does not ship (its height maps):
                    // 0.26's own stays.
                    continue;
                }
                // A colour map 0.26 ships as the same image: 0.26's file,
                // raw already.
                let native_colour = kind == TerrainMap::Colour
                    && m.reuse_native_textures
                    && target.is_file(&dds)
                    && native_same_image(&donor.read(&dds)?, &target.read(&dds)?).with_context(|| format!("comparing {dds} with 0.26's"))?;
                let bound = match kind {
                    TerrainMap::Data => donor_texture.clone(),
                    TerrainMap::Colour if native_colour => donor_texture.clone(),
                    kind => {
                        let name = format!("{ns}/terrain_effect/{}", plain_texture(&donor_texture));
                        terrain_effect_maps.entry(name.clone()).or_insert((kind, donor_texture.clone()));
                        generated_textures.insert(name.clone());
                        what.push(format!("{field} {donor_texture}"));
                        name
                    }
                };
                set_effect(&mut native, "g_stage", &field, ConfigValue::String(bound))?;
            }
            // 0.26's material may name a map no build ships (School's
            // grass_03_bump): 0.26 draws it so, and so does the port.
            for t in bound_textures(&native) {
                if donor.is_file(&format!("textures/{t}.dds")) || target.is_file(&format!("textures/{t}.dds")) || generated_textures.contains(&t) {
                    textures.insert(t);
                }
            }
            notes.push(format!(
                "{material}: 0.26's own terrain effect, as 0.26's material of that name with 0.69d's maps; its colour maps raw and its detail map re-expressed for 0.26's overlay of encoded values (0.69d overlays in linear light): {}",
                what.join(", ")
            ));
            converted_materials.insert(material.clone(), ConvertedMaterial { root: native, template: material.clone(), category: Category::Opaque, notes: Vec::new(), metal: None });
            continue;
        }
        let category = categorize(&root, *usage).with_context(|| format!("categorizing {material}"))?;
        if category == Category::Terrain {
            let effect = g_stage(&root).and_then(|s| s.named("effect")).context("terrain effect")?;
            let layer_count = number(effect, "layer_count").unwrap_or(5.0) as usize;
            let mut names = Vec::new();
            let mut layer_maps: Vec<(String, Option<String>, Option<String>)> = Vec::new();
            for layer in 0..layer_count {
                let albedo = text(effect, &format!("layer_{layer}_texture_albedo"))
                    .with_context(|| format!("terrain layer {layer} albedo"))?;
                let normal = text(effect, &format!("layer_{layer}_texture_normal"));
                let smoothness = text(effect, &format!("layer_{layer}_texture_smoothness"));
                // A synthetic donor material for the layer, then the normal path.
                let synthetic = named(vec![(
                    "material",
                    named(vec![
                        ("instance", named(vec![("base_material", ConfigValue::String("dielectric".into()))])),
                        ("common", named(vec![("stages", named(vec![("g_stage", ConfigValue::Integer(1))]))])),
                        (
                            "g_stage",
                            named(vec![(
                                "effect",
                                named(vec![
                                    ("effect_id", ConfigValue::String("g_stage_default".into())),
                                    ("t_albedo", ConfigValue::String(albedo.into())),
                                    ("use_t_albedo", ConfigValue::Boolean(true)),
                                    ("t_normal", ConfigValue::String(normal.unwrap_or("").into())),
                                    ("use_t_normal", ConfigValue::Boolean(normal.is_some())),
                                    ("t_smoothness", ConfigValue::String(smoothness.unwrap_or("").into())),
                                    ("use_t_smoothness", ConfigValue::Boolean(smoothness.is_some())),
                                ]),
                            )]),
                        ),
                    ]),
                )]);
                let mut converted = convert_material(&synthetic, Usage::default(), &templates, m.gloss(), default_normal)?;
                if let Some((t, template)) = templates.get("terrain") {
                    // Prefer the native terrain template's switches.
                    let mut root = template.clone();
                    for (field, value) in [("texture_diffuse", albedo), ("texture_normal", normal.unwrap_or(default_normal))] {
                        set_effect(&mut root, "g_stage", field, ConfigValue::String(value.into()))?;
                    }
                    if effect_flag(&root, "g_stage", "use_troughness") {
                        set_effect(&mut root, "g_stage", "texture_roughness", ConfigValue::String(smoothness.unwrap_or(albedo).into()))?;
                        // A layer without a smoothness map draws its albedo
                        // there: a tenth of the range, as before the rule.
                        let top = if smoothness.is_some() { 1.0 } else { 0.1 };
                        set_effect(&mut root, "g_stage", "constant_roughness_min", ConfigValue::Float(m.gloss().end(0.0)))?;
                        set_effect(&mut root, "g_stage", "constant_roughness_max", ConfigValue::Float(m.gloss().end(top)))?;
                    }
                    converted = ConvertedMaterial { root, template: t.clone(), category: Category::Terrain, notes: Vec::new(), metal: None };
                }
                layer_maps.push((albedo.to_owned(), normal.map(str::to_owned), smoothness.map(str::to_owned)));
                let layer_material = format!("{material}_layer_{layer}");
                let exists = |t: &str| donor.is_file(&format!("textures/{t}.dds")) || target.is_file(&format!("textures/{t}.dds"));
                fill_missing_textures(&mut converted.root, &exists, &cube)?;
                for t in bound_textures(&converted.root) {
                    textures.insert(t);
                }
                converted_materials.insert(layer_material.clone(), converted);
                names.push(layer_material);
            }
            terrain_layers.insert(material.clone(), names);
            material_notes.entry(material.clone()).or_default().push(format!(
                "layered terrain ({layer_count} layers): each segment blends its two dominant layers by vertex colour sampled from the 0.69d blend mask (0.26 vertex blend); further layers, height blending and the per-texel mask have no 0.26 counterpart"
            ));
            let mask = text(effect, "texture_layer_mask").context("terrain mask")?;
            let tile = number(effect, "layer_mask_tile_factor").unwrap_or(1.0);
            let invert = flag(effect, "invert_layer_mask_tile_factor");
            let mask_bytes = donor.read(&format!("textures/{mask}.dds"))?;
            let decoded = decode_bc(&mask_bytes)?;
            // Assign every terrain surface its dominant layer.
            for (surface, _) in surface_strides.iter() {
                let Some((model_root, surface_name)) = surface.strip_suffix("/converted_model").and_then(|p| p.split_once(".model/render/")) else { continue };
                let settings = model_settings(&mut donor, &format!("{model_root}.model/settings"), m.source_build)?;
                let uses = settings
                    .named("material_settings")
                    .and_then(|s| s.named(surface_name))
                    .and_then(|e| string(e, "material_name"))
                    .is_some_and(|n| n.replace('\\', "/") == *material);
                if !uses {
                    continue;
                }
                let bytes = donor.read(surface)?;
                let mask_tile = if invert { tile } else { 1.0 / tile };
                let (layer, share) = dominant_layer(&bytes, &decoded, mask_tile, false)?;
                let second = (0..share.len())
                    .filter(|l| *l != layer)
                    .max_by(|a, b| share[*a].total_cmp(&share[*b]))
                    .unwrap();
                match templates.get("terrain_blend") {
                    Some((template_path, template)) if share[second] >= 0.03 => {
                        let blend = format!("{material}_blend_{layer}_{second}");
                        if !converted_materials.contains_key(&blend) {
                            let mut root = template.clone();
                            let (a, b) = (&layer_maps[layer], &layer_maps[second]);
                            let normal_a = a.1.clone().unwrap_or_else(|| default_normal.to_owned());
                            let normal_b = b.1.clone().unwrap_or_else(|| default_normal.to_owned());
                            for (field, value) in [
                                ("texture_diffuse", a.0.clone()),
                                ("texture_normal", normal_a.clone()),
                                ("texture_vertex_blended_diffuse", b.0.clone()),
                                ("texture_vertex_blended_normal", normal_b),
                            ] {
                                set_effect(&mut root, "g_stage", field, ConfigValue::String(value))?;
                            }
                            for field in ["texture_detail_normal", "texture_alphablended_normal"] {
                                if effect_text(&root, "g_stage", field).is_some() {
                                    set_effect(&mut root, "g_stage", field, ConfigValue::String(normal_a.clone()))?;
                                }
                            }
                            if effect_text(&root, "g_stage", "texture_vertex_blended_specular").is_some() {
                                set_effect(&mut root, "g_stage", "texture_vertex_blended_specular", ConfigValue::String(b.2.clone().unwrap_or_else(|| b.0.clone())))?;
                            }
                            if effect_flag(&root, "g_stage", "use_troughness") {
                                set_effect(&mut root, "g_stage", "texture_roughness", ConfigValue::String(a.2.clone().unwrap_or_else(|| a.0.clone())))?;
                                set_effect(&mut root, "g_stage", "constant_roughness_min", ConfigValue::Float(m.gloss().end(0.0)))?;
                                set_effect(&mut root, "g_stage", "constant_roughness_max", ConfigValue::Float(m.gloss().end(1.0)))?;
                            }
                            let exists = |t: &str| donor.is_file(&format!("textures/{t}.dds")) || target.is_file(&format!("textures/{t}.dds"));
                            fill_missing_textures(&mut root, &exists, &cube)?;
                            for t in bound_textures(&root) {
                                textures.insert(t);
                            }
                            converted_materials.insert(blend.clone(), ConvertedMaterial { root, template: template_path.clone(), category: Category::Terrain, notes: Vec::new(), metal: None });
                        }
                        terrain_surface_material.insert(surface.clone(), blend);
                        terrain_blend.insert(surface.clone(), (layer, second));
                    }
                    _ => {
                        terrain_surface_material.insert(surface.clone(), terrain_layers[material][layer].clone());
                    }
                }
            }
            terrain_mask = Some((decoded, if invert { tile } else { 1.0 / tile }));
            continue;
        }
        // 0.69d's water on its 0.26 namesake (`donor_water`): that material's
        // own waves and foam, 0.69d's colour, depth and reflection.
        let donor_water = m.donor_water && category == Category::Water && scene.sun.is_some();
        if matches!(category, Category::Glass | Category::Water) && target.is_file(&path) && !donor_water {
            notes.push(format!("{material}: the native 0.26 material of the same name is used"));
            continue;
        }
        let mut converted = if donor_water && target.is_file(&path) {
            ConvertedMaterial {
                root: cfg(&mut target, &path).with_context(|| format!("native {material}"))?,
                template: material.clone(),
                category,
                notes: vec![format!("drawn with the native {material} (0.26's water of the same name) and 0.69d's look")],
                metal: None,
            }
        } else {
            convert_material(&root, *usage, &templates, m.gloss(), default_normal).with_context(|| format!("converting {material}"))?
        };
        if let Some((scale, ev)) = scene.light_scale {
            donor_emission(&root, &mut converted, scale, ev)?;
        }
        // A metal surface: its two maps made texel by texel
        // (`surface::metal_maps`), under the port's namespace, one pair for
        // every material of the same albedo, metalness map and colour.
        if let Some(source) = &converted.metal {
            let tinted = source.colour != [1.0; 3];
            let name = format!(
                "{ns}/metal/{}__{}{}",
                plain_texture(&source.albedo),
                source.metalness.key(),
                if tinted { format!("__{:06x}", source.colour.iter().fold(0u32, |a, c| a << 8 | (c.clamp(0.0, 1.0) * 255.0).round() as u32)) } else { String::new() }
            );
            if !metal_maps.contains_key(&name) {
                let metalness = match &source.metalness {
                    Metalness::Map(map) => super::surface::MetalInput::Map(donor.read(&format!("textures/{map}.dds"))?),
                    Metalness::Constant(m) => super::surface::MetalInput::Constant(*m),
                };
                let maps = super::surface::metal_maps(&donor.read(&format!("textures/{}.dds", source.albedo))?, &metalness, source.colour)
                .with_context(|| format!("the metal maps of {material}"))?;
                metal_maps.insert(name.clone(), (source.clone(), maps));
            }
            let mean = metal_maps[&name].1.mean_fresnel;
            set_effect(&mut converted.root, "g_stage", "texture_diffuse", ConfigValue::String(format!("{name}_d")))?;
            generated_textures.insert(format!("{name}_d"));
            if matches!(effect_value(&converted.root, "g_stage", "constant_diffuse"), Some(ConfigValue::Float4(_))) {
                set_effect(&mut converted.root, "g_stage", "constant_diffuse", ConfigValue::Float4([1.0; 4]))?;
            }
            if effect_flag(&converted.root, "g_stage", "use_tfresnel") {
                set_effect(&mut converted.root, "g_stage", "texture_fresnel", ConfigValue::String(format!("{name}_f")))?;
                set_effect(&mut converted.root, "g_stage", "constant_fresnel_min", ConfigValue::Float(0.0))?;
                set_effect(&mut converted.root, "g_stage", "constant_fresnel_max", ConfigValue::Float(1.0))?;
                generated_textures.insert(format!("{name}_f"));
                converted.notes.push(format!("metal: diffuse and Fresnel maps {name}_d, _f from the albedo and {} (mean Fresnel {mean:.3})", source.metalness));
            } else {
                flat_fresnel(&mut converted.root, "g_stage", mean)?;
                converted.notes.push(format!("metal: diffuse map {name}_d from the albedo and {}; its template draws one Fresnel value, the map's mean {mean:.3}", source.metalness));
            }
        }
        if converted.category == Category::Water {
            // 0.26's water reflects a fixed sky probe where its screen-space
            // reflection finds nothing: in the caves it drew bright flat sheets.
            let effect = root.named("material").and_then(|m| m.named("forward_water")).and_then(|s| s.named("effect"));
            let scattering = match effect.and_then(|e| value_of(e, "scattering_color")) {
                Some(ConfigValue::Float4(c)) => Some(*c),
                _ => None,
            };
            if let (true, Some(sun), Some(c)) = (donor_water, scene.sun, scattering) {
                let extinction = effect.and_then(|e| number(e, "extinction_coefficient")).unwrap_or(0.0);
                let (fog, density) = donor_water_look([c[0], c[1], c[2]], extinction, sun.radiance);
                set_effect(&mut converted.root, "forward", "water_fog_color", ConfigValue::Float4(fog))?;
                set_effect(&mut converted.root, "forward", "wave_fog_density", ConfigValue::Float(density))?;
                converted.notes.push(format!(
                    "0.69d's water (scattering colour {:?}, extinction {extinction}) under the scene's sun: fog colour {:?}, density {density:.3}",
                    [c[0], c[1], c[2]],
                    fog.map(|v| (v * 1000.0).round() / 1000.0)
                ));
                // 0.26's water reflects one cube where its screen-space
                // reflection finds nothing; the namesake's is its own map's
                // (or one that ships nowhere): the map-wide probe.
                if let Some(wide) = scene.generated_probes.iter().find(|g| g.full_name == MAP_WIDE_PROBE) {
                    let cube = format!("{}/{}", m.namespace(), wide.texture);
                    set_effect(&mut converted.root, "forward", "texture_reflection", ConfigValue::String(cube.clone()))?;
                    converted.notes.push(format!("reflects the map-wide probe {cube}"));
                }
                // 0.69d's own program where the exe draws it (skhid-srp patch
                // 221, the pack water-069d): its waves, medium, sun and
                // reflection from 0.69d's parameters (WATER_069D_PROGRAM).
                if let Some(e) = effect {
                    water_069d_program(&mut converted.root, e, [c[0], c[1], c[2]])?;
                    if let Some(normal) = text(e, "t_normal").filter(|_| flag(e, "use_t_normal")) {
                        textures.insert(normal.replace('\\', "/"));
                    }
                    converted.notes.push(format!("drawn with 0.69d's program {WATER_069D_PROGRAM} (skhid-srp patch 221): its normal map, waves, medium and sun"));
                }
            } else if let Some(c) = scattering {
                set_effect(&mut converted.root, "forward", "water_fog_color", ConfigValue::Float4(c))?;
                converted.notes.push("water fog colour: the 0.69d scattering colour".into());
            }
            let smoothness = effect.and_then(|e| number(e, "smoothness")).unwrap_or(1.0);
            let matte_water_probe = match &port {
                Port::Map(MapSpec { probes: MapProbes::Native { matte_water, .. } | MapProbes::Donor { matte_water, .. }, .. }) => matte_water.as_ref(),
                Port::Lobby(_) => None,
            };
            if let (true, Some(probe)) = (smoothness < 0.5, matte_water_probe) {
                let cube = match &port {
                    Port::Map(MapSpec { probes: MapProbes::Donor { .. }, .. }) => {
                        let made = scene.generated_probes.iter().find(|g| g.full_name == *probe).with_context(|| format!("no probe {probe}"))?;
                        format!("{}/{}", m.namespace(), made.texture)
                    }
                    _ => {
                        let native = templates_of(&template, "environment_probe").into_iter().find(|p| string(p, "full_name") == Some(probe.as_str())).with_context(|| format!("template has no probe {probe}"))?;
                        probe_texture(native).context("matte water probe texture")?
                    }
                };
                set_effect(&mut converted.root, "forward", "texture_reflection", ConfigValue::String(cube.clone()))?;
                set_effect(&mut converted.root, "forward", "use_local_reflections", ConfigValue::Boolean(false))?;
                converted.notes.push(format!("matte 0.69d water (smoothness {smoothness}): reflects {cube} ({probe}), no local reflections"));
            }
        }
        let exists = |t: &str| donor.is_file(&format!("textures/{t}.dds")) || target.is_file(&format!("textures/{t}.dds")) || generated_textures.contains(t);
        let replaced = fill_missing_textures(&mut converted.root, &exists, &cube).with_context(|| format!("checking textures of {material}"))?;
        if !replaced.is_empty() {
            converted.notes.push(format!("unused template texture names that ship nowhere now name the diffuse: {}", replaced.join(", ")));
        }
        for t in bound_textures(&converted.root) {
            textures.insert(t);
        }
        material_notes.entry(material.clone()).or_default().extend(converted.notes.iter().cloned());
        for rule in m.material_constants.iter().filter(|r| material.starts_with(&r.prefix)) {
            for (field, value) in &rule.g_stage {
                if effect_value(&converted.root, "g_stage", field).is_some() {
                    set_effect(&mut converted.root, "g_stage", field, ConfigValue::Float(*value))?;
                    material_notes.entry(material.clone()).or_default().push(format!("{field} {value} (manifest, {})", rule.prefix));
                }
            }
        }
        converted_materials.insert(material.clone(), converted);
    }

    // Textures: donor ones are imported, everything else must be native.
    let mut donor_textures = BTreeSet::new();
    let mut native_textures = BTreeSet::new();
    let mut native_texture_bytes = 0usize;
    for t in textures.iter().filter(|t| !generated_textures.contains(*t)) {
        let dds = format!("textures/{t}.dds");
        if donor.is_file(&dds) {
            if m.reuse_native_textures && target.is_file(&dds) {
                let bytes = donor.read(&dds)?;
                if native_same_image(&bytes, &target.read(&dds)?).with_context(|| format!("comparing {dds} with 0.26's"))? {
                    native_texture_bytes += bytes.len();
                    native_textures.insert(t.clone());
                    continue;
                }
            }
            donor_textures.insert(t.clone());
            donor_files.insert(dds);
            let options = format!("textures/{t}.options");
            if donor.is_file(&options) {
                donor_files.insert(options);
            }
        } else {
            ensure!(target.is_file(&dds), "texture {t} exists in neither build");
        }
    }
    if m.reuse_native_textures {
        notes.push(format!(
            "textures: {} drawn from 0.26's own file at the same path, the same image ({:.1} MiB not imported)",
            native_textures.len(),
            native_texture_bytes as f64 / (1024.0 * 1024.0)
        ));
    }
    // Vegetation files are relative to the project's level directory.
    let donor_level_dir = parent_dir(parent_dir(port.donor_project()));
    let output_level_dir = parent_dir(&format!("projects/{}/client_project", port.output_project())).to_owned();
    let output_level_dir = parent_dir(&output_level_dir).to_owned();
    // Donor files that keep their place in the level (vegetation instances).
    let mut level_files = BTreeMap::new();
    for (veg, emitted) in &scene.vegetation_files {
        let path = format!("{donor_level_dir}/{veg}");
        ensure!(donor.is_file(&path), "vegetation file {path} missing");
        level_files.insert(path.clone(), format!("{output_level_dir}/{emitted}"));
        donor_files.insert(path);
    }
    // The environment's textures: native where 0.26 has them, else the donor's.
    let mut environment_textures = BTreeSet::new();
    for t in &scene.environment_textures {
        let dds = format!("textures/{t}.dds");
        if target.is_file(&dds) {
            continue;
        }
        ensure!(donor.is_file(&dds), "environment texture {t} exists in neither build");
        donor_files.insert(dds);
        let options = format!("textures/{t}.options");
        if donor.is_file(&options) {
            donor_files.insert(options);
        }
        environment_textures.insert(t.clone());
    }
    // The donor's probe cubemaps (a cubemap, its irradiance and their options).
    let mut probe_textures = BTreeSet::new();
    for t in &scene.probe_textures {
        for suffix in [".dds", ".options", "_diffuse.dds", "_diffuse.options"] {
            let path = format!("textures/{t}{suffix}");
            ensure!(donor.is_file(&path) || suffix.ends_with(".options"), "probe cubemap {path} missing");
            if donor.is_file(&path) {
                donor_files.insert(path);
            }
        }
        probe_textures.insert(t.clone());
    }

    // References to rewrite: imported donor resources move to the namespace.
    let mut substitutions = BTreeMap::new();
    for model in &donor_models {
        let dest = format!("{ns}/{model}");
        substitutions.insert(model.clone(), dest.clone());
        substitutions.insert(format!("models/{model}.model"), format!("models/{dest}.model"));
        substitutions.insert(format!("resources/models/{model}.model"), format!("resources/models/{dest}.model"));
    }
    let material_dest = |name: &str| format!("{ns}/{name}");
    for t in &donor_textures {
        substitutions.insert(format!("texture:{t}"), format!("{ns}/{t}"));
    }

    crate::weapon::prepare_empty_output(output)?;
    let mut files: Vec<BuiltFile> = Vec::new();
    // Metal surfaces' diffuse and Fresnel maps (`surface::metal_maps`), with
    // the options of the albedo and of the metalness map.
    for (name, (source, maps)) in &metal_maps {
        let what = format!("0.26's diffuse and Fresnel of the 0.69d metal surface {} with {}", source.albedo, source.metalness);
        // A constant metalness has no map: its Fresnel map takes the albedo's
        // options, as linear data.
        let fresnel_like = match &source.metalness {
            Metalness::Map(map) => map,
            Metalness::Constant(_) => &source.albedo,
        };
        for (suffix, bytes, like) in [("d", &maps.diffuse, &source.albedo), ("f", &maps.fresnel, fresnel_like)] {
            if !generated_textures.contains(&format!("{name}_{suffix}")) {
                continue;
            }
            let mut dds = bytes.clone();
            canonical_dds(&mut dds).with_context(|| format!("{name}_{suffix}"))?;
            emit(output, &format!("textures/{name}_{suffix}.dds"), &dds, &what, &mut files)?;
            let mut options = BinaryConfig::parse(&donor.read(&format!("textures/{like}.options"))?)?;
            // The Fresnel map is laid out as the albedo is.
            if suffix == "f" {
                let format = if &maps.fresnel[84..88] == b"DXT5" { "DXT5" } else { "DXT1" };
                options.root.set_path("options.format", ConfigValue::String(format.into()))?;
                if matches!(source.metalness, Metalness::Constant(_)) {
                    options.root.set_path("options.srgb", ConfigValue::Integer(0))?;
                }
            }
            emit(output, &format!("textures/{name}_{suffix}.options"), &options.to_bytes()?, &what, &mut files)?;
        }
    }
    // 0.69d's maps of 0.26's own terrain effect (`TerrainMap`): the colour
    // maps raw, the detail map re-expressed for 0.26's overlay; options the
    // donor's, raw.
    for (name, (kind, source)) in &terrain_effect_maps {
        let bytes = donor.read(&format!("textures/{source}.dds"))?;
        let (dds, what) = match kind {
            TerrainMap::Colour => (super::surface::raw_view(&bytes).with_context(|| format!("{source}"))?, format!("0.69d's {source}, raw as 0.26's terrain effect samples it")),
            TerrainMap::Detail { layers } => {
                let mut histogram = [0u64; 256];
                for layer in layers {
                    super::surface::texel_histogram(&donor.read(&format!("textures/{layer}.dds"))?, &mut histogram).with_context(|| format!("{layer}"))?;
                }
                let table = super::surface::linear_overlay_table(&histogram);
                notes.push(format!(
                    "terrain effect detail {source}: sRGB {} {} {} {} becomes {} {} {} {} for 0.26's overlay over {}",
                    64, 97, 128, 192, table[64], table[97], table[128], table[192], layers.join(", ")
                ));
                (super::surface::linear_overlay_detail(&bytes, &table).with_context(|| format!("{source}"))?, format!("0.69d's {source} for 0.26's overlay of encoded values (0.69d's is in linear light)"))
            }
            TerrainMap::Data => bail!("{name}: data maps are imported, not made"),
        };
        emit(output, &format!("textures/{name}.dds"), &dds, &what, &mut files)?;
        let mut options = BinaryConfig::parse(&donor.read(&format!("textures/{source}.options"))?)?;
        options.root.set_path("options.srgb", ConfigValue::Integer(0))?;
        emit(output, &format!("textures/{name}.options"), &options.to_bytes()?, &what, &mut files)?;
    }
    // Sounds the donor's emitters play that 0.26 does not ship (`SoundFiles`).
    for key in &scene.sounds {
        if let Some(SoundFiles::Imported(paths)) = sound_files.get(key) {
            let what = format!("0.69d sound {} ({:?}): a donor emitter plays it and 0.26 ships none", key.0, key.1);
            for path in paths {
                let bytes = donor.read(path)?;
                let bytes = if path.ends_with(".raw_options") || path.ends_with(".sound_collection") { BinaryConfig::parse(&bytes)?.to_bytes()? } else { bytes };
                emit(output, path, &bytes, &what, &mut files)?;
            }
        }
    }
    // The scene's own colour grading texture (`SceneTone`), on the header
    // and options of the template's.
    if let Some(t) = &scene.tone {
        let like = target.read(&format!("textures/{}.dds", t.like))?;
        let what = "0.69d's colour grading and tone curve for 0.26g's curve under the scene's exposure profile";
        emit(output, &format!("textures/{ns}/{GRADING_TEXTURE}.dds"), &t.tone.lut(&t.exposure, &like)?, what, &mut files)?;
        emit(output, &format!("textures/{ns}/{GRADING_TEXTURE}.options"), &target.read(&format!("textures/{}.options", t.like))?, what, &mut files)?;
    }
    // Probe cubemaps made from the donor's (`MapProbes::Donor`), with the
    // options native probes carry.
    if !scene.generated_probes.is_empty() {
        let native = templates_of(&template, "environment_probe")
            .into_iter()
            .find_map(probe_texture)
            .context("template has no probe cubemap")?;
        let options = target.read(&format!("textures/{native}.options"))?;
        let diffuse_options = target.read(&format!("textures/{native}_diffuse.options"))?;
        let mut cubes = BTreeMap::<String, Vec<u8>>::new();
        let mut clamped = 0;
        for g in &scene.generated_probes {
            let key = g.probe.texture.clone();
            if !cubes.contains_key(&key) {
                // 0.69d probes name their cube under `environment_probes/`.
                let bytes = donor.read(&format!("textures/environment_probes/{}.dds", g.probe.texture))?;
                let (cube, over) = super::lighting::specular_cube(&bytes, &g.probe, g.scale, 0)?;
                clamped += over;
                cubes.insert(key.clone(), cube);
            }
            let base = format!("textures/{ns}/{}", g.texture);
            let what = format!("0.69d probe {} re-encoded for 0.26 ({})", g.probe.texture, g.full_name);
            emit(output, &format!("{base}.dds"), &cubes[&key], &what, &mut files)?;
            emit(output, &format!("{base}.options"), &options, &what, &mut files)?;
            let diffuse = super::lighting::diffuse_cube(&g.probe, g.scale);
            emit(output, &format!("{base}_diffuse.dds"), &diffuse, &what, &mut files)?;
            emit(output, &format!("{base}_diffuse.options"), &diffuse_options, &what, &mut files)?;
            probe_textures.insert(g.texture.clone());
        }
        notes.push(format!("probe cubemaps: {} made, {clamped} texels above 0.26's range clamped", scene.generated_probes.len()));
    }
    let game_materials = crate::target_native_map::load_game_materials(&mut target)?;
    let mut walker = WalkerBehaviours::new(&mut donor, &mut target)?;
    let mut converted_geometry = BTreeSet::new();
    let mut repaired_model_settings = BTreeSet::new();
    let mut vegetation_instances = BTreeMap::new();
    let source = format!("{}+0.26g-adapter", m.source_build.label());
    let source = source.as_str();
    let mut halved = 0usize;
    let mut decimated = 0usize;
    let mut terrain_triangles = (0usize, 0usize);
    let mut lod0_triangles = (0usize, 0usize);
    let mut simplified_triangles = (0usize, 0usize);
    let mut blended_terrain = 0usize;
    let mut generated: BTreeMap<String, Vec<(usize, String, String)>> = BTreeMap::new();
    let mut lod_switched = 0usize;
    let mut lods_generated = 0usize;
    eprintln!("Emitting {} donor files...", donor_files.len());
    for path in &donor_files {
        if m.lod1_shares_lod0 {
            let surface_file = path.rsplit_once('/').map(|(dir, _)| format!("{dir}/converted_model"));
            if surface_file.is_some_and(|f| lod1_only.contains(&f)) {
                continue;
            }
        }
        let mut bytes = donor.read(path)?;
        let dest = plain_render_path(&level_files.get(path).cloned().unwrap_or_else(|| relocate(path)));
        let dest = if dest.starts_with("textures/") { plain_texture(&dest) } else { dest };
        if path.ends_with("/converted_model") {
            bytes = geometry(&bytes, m.source_build).with_context(|| format!("repacking {path}"))?;
            let terrain = m.decimate_terrain.iter().any(|p| path.starts_with(&format!("models/{p}")));
            // Blend overlays (`*_vc`) keep every vertex: their vertex alpha
            // gates the alpha test, and simplifying averages it away.
            let decimate = terrain && !path.trim_end_matches("/converted_model").ends_with("_vc");
            let locked = match (decimate, m.terrain_simplify) {
                (true, Some(t)) => simplify_mesh_with(&bytes, t.ratio, t.max_error, meshopt::SimplifyOptions::LockBorder)?,
                _ => None,
            };
            if let Some(smaller) = locked {
                terrain_triangles.0 += triangles(&bytes);
                terrain_triangles.1 += triangles(&smaller);
                decimated += 1;
                bytes = smaller;
            } else if decimate {
                match decimate_grid(&bytes) {
                    Ok(Some(smaller)) => {
                        decimated += 1;
                        bytes = smaller;
                    }
                    Ok(None) => {
                        // Tiles re-cut around buildings are not grids; keep
                        // their borders so neighbouring tiles stay sealed.
                        match simplify_mesh_with(&bytes, 0.25, 0.005, meshopt::SimplifyOptions::LockBorder)? {
                            Some(smaller) => {
                                decimated += 1;
                                bytes = smaller;
                            }
                            None => notes.push(format!("{path}: terrain kept at full density")),
                        }
                    }
                    Err(e) => return Err(e.context(format!("decimating {path}"))),
                }
            }
            if let (Some(&(base, blended)), Some((mask, tile))) = (terrain_blend.get(path), &terrain_mask) {
                bytes = blend_colours(&bytes, mask, *tile, base, blended).with_context(|| format!("blending {path}"))?;
                blended_terrain += 1;
            }
            // LOD0 (and LOD-less) surfaces: 0.69d meshes are several times
            // denser than 0.26's, whose maps load 25-54 MiB of static geometry.
            if let (Some(simplify), Some(ratio), false) = (m.simplify, m.simplify.and_then(|s| s.lod0_ratio), terrain) {
                if surface_lod.get(path).copied().unwrap_or(0) == 0 && triangles(&bytes) >= simplify.lod0_min_triangles.unwrap_or(simplify.min_triangles) {
                    if let Some(smaller) = simplify_mesh_with(&bytes, ratio, simplify.lod0_max_error.unwrap_or(simplify.max_error), simplify.options(0)).with_context(|| format!("simplifying {path}"))? {
                        lod0_triangles.0 += triangles(&bytes);
                        lod0_triangles.1 += triangles(&smaller);
                        bytes = smaller;
                    }
                }
            }
            if let (Some(simplify), Some(&lod)) = (m.simplify, surface_lod.get(path)) {
                if lod > 0 && triangles(&bytes) >= simplify.min_triangles {
                    let ratio = if lod == 1 { simplify.lod1_ratio } else { simplify.lod2_ratio };
                    let error = if lod == 1 { simplify.max_error } else { simplify.lod2_max_error.unwrap_or(simplify.max_error) };
                    if let Some(smaller) = simplify_mesh_with(&bytes, ratio, error, simplify.options(lod)).with_context(|| format!("simplifying {path}"))? {
                        simplified_triangles.0 += triangles(&bytes);
                        simplified_triangles.1 += triangles(&smaller);
                        bytes = smaller;
                    }
                }
            }
            if let (Some(simplify), Some((model_root, surface))) = (m.simplify, path.strip_suffix("/converted_model").and_then(|p| p.split_once("/render/"))) {
                if generate_lods.get(model_root).is_some_and(|l| l.iter().any(|x| x == surface)) {
                    for (level, ratio) in [(1, simplify.lod1_ratio), (2, simplify.lod2_ratio)] {
                        if level == 1 && m.lod1_shares_lod0 {
                            continue;
                        }
                        let error = if level == 1 { simplify.max_error } else { simplify.lod2_max_error.unwrap_or(simplify.max_error) };
                        let lod = simplify_mesh_with(&bytes, ratio, error, simplify.options(level))?.unwrap_or_else(|| bytes.clone());
                        let name = format!("srp_lod{level}_{surface}");
                        let gen_dest = plain_render_path(&relocate(&format!("{model_root}/render/{name}/converted_model")));
                        emit(output, &gen_dest, &lod, "0.69d LOD0 simplified by meshoptimizer", &mut files)?;
                        let properties = donor.read(&format!("{model_root}/render/{surface}/export_properties"))?;
                        let mut properties = BinaryConfig::parse(&properties)?;
                        if properties.root.named("source").is_some() {
                            let u = |o: usize| u32::from_le_bytes(lod[o..o + 4].try_into().unwrap()) as usize;
                            let (vertices, indices) = (u(8), u(8 + u(4) + 8));
                            properties.root.set_path("source.vertices", ConfigValue::Integer(i32::try_from(vertices)?))?;
                            properties.root.set_path("source.indices", ConfigValue::Integer(i32::try_from(indices)?))?;
                            properties.root.set_path("source.primitives", ConfigValue::Integer(i32::try_from(indices / 3)?))?;
                        }
                        let properties = properties.to_bytes()?;
                        emit(output, &plain_render_path(&relocate(&format!("{model_root}/render/{name}/export_properties"))), &properties, source, &mut files)?;
                        generated.entry(model_root.to_owned()).or_insert_with(Vec::new).push((level, surface.to_owned(), name));
                    }
                }
            }
            if let (Port::Lobby(lobby), Some((model_root, surface))) = (&port, path.strip_suffix("/converted_model").and_then(|p| p.split_once("/render/"))) {
                if let Some(part) = lobby.removed_parts.iter().find(|r| model_root == format!("models/{}.model", r.model) && r.surfaces.iter().any(|x| x == surface)) {
                    let before = triangles(&bytes);
                    let (_, rest) = split_mesh(&bytes, &part.near, part.radius).with_context(|| format!("removing a part of {path}"))?;
                    notes.push(format!("{path}: {} of {before} triangles left out (removed_parts)", before - triangles(&rest)));
                    bytes = rest;
                }
                if let Some(glow) = lobby.glowing_surfaces.iter().find(|g| !g.near.is_empty() && model_root == format!("models/{}.model", g.model) && g.surface == surface) {
                    let (lit, rest) = split_mesh(&bytes, &glow.near, glow.radius).with_context(|| format!("splitting {path}"))?;
                    let name = format!("srp_glow_{surface}");
                    emit(output, &plain_render_path(&relocate(&format!("{model_root}/render/{name}/converted_model"))), &lit, "the glowing part of the surface", &mut files)?;
                    let properties = donor.read(&format!("{model_root}/render/{surface}/export_properties"))?;
                    let mut properties = BinaryConfig::parse(&properties)?;
                    if properties.root.named("source").is_some() {
                        let u = |o: usize| u32::from_le_bytes(lit[o..o + 4].try_into().unwrap()) as usize;
                        let (vertices, indices) = (u(8), u(8 + u(4) + 8));
                        properties.root.set_path("source.vertices", ConfigValue::Integer(i32::try_from(vertices)?))?;
                        properties.root.set_path("source.indices", ConfigValue::Integer(i32::try_from(indices)?))?;
                        properties.root.set_path("source.primitives", ConfigValue::Integer(i32::try_from(indices / 3)?))?;
                    }
                    emit(output, &plain_render_path(&relocate(&format!("{model_root}/render/{name}/export_properties"))), &properties.to_bytes()?, source, &mut files)?;
                    generated.entry(model_root.to_owned()).or_insert_with(Vec::new).push((0, surface.to_owned(), name));
                    bytes = rest;
                }
            }
            converted_geometry.insert(path.clone());
            if let Some(s) = stride(&bytes) {
                let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
                emitted_meshes.insert(path.trim_end_matches("/converted_model").to_owned(), (s, u(8), u(8 + u(4) + 8)));
            }
        } else if path.ends_with(".model/settings") {
            let mut c = BinaryConfig::parse(&bytes)?.root;
            lod_lists(&mut c);
            let model_root = path.trim_end_matches("/settings");
            if c.named("game_material_settings").is_some() {
                if m.source_build == SourceBuild::V046c2 {
                    unassigned_046(&mut c);
                }
                let donor_names = game_material_names_of(&c);
                let resolved = crate::target_native_map::remap_game_material_settings(
                    &mut c,
                    path,
                    &game_materials,
                    &m.game_material_names,
                    None,
                )?;
                if let Port::Map(_) = &port {
                    walker.check(&mut donor, model_root, &donor_names, &resolved)?;
                }
            }
            if let Some(ConfigValue::Named(entries)) = c.named_mut("material_settings") {
                for entry in entries {
                    let surface = format!("{model_root}/render/{}/converted_model", entry.name);
                    let Some(ConfigValue::String(name)) = entry.value.named_mut("material_name") else { continue };
                    let normalized = name.replace('\\', "/");
                    if let Some(layer) = terrain_surface_material.get(&surface) {
                        *name = material_dest(layer);
                        repaired_model_settings.insert(path.clone());
                    } else if let Some(first) = terrain_layers.get(&normalized) {
                        *name = material_dest(&first[0]);
                    } else if converted_materials.contains_key(&normalized) {
                        let glows = match &port {
                            Port::Lobby(l) => l.glowing_surfaces.iter().any(|g| g.near.is_empty() && model_root == format!("models/{}.model", g.model) && g.surface == entry.name && g.material == normalized),
                            Port::Map(_) => false,
                        };
                        *name = if glows { format!("{}_glow", material_dest(&normalized)) } else { material_dest(&normalized) };
                    } else if let Some(native) = m.native_materials.get(&normalized) {
                        *name = native.clone();
                    }
                }
            }
            if let Some(list) = generated.get(model_root) {
                for (level, surface, name) in list {
                    let material = c
                        .named("material_settings")
                        .and_then(|ms| ms.named(surface))
                        .cloned()
                        .with_context(|| format!("{path}: no material for {surface}"))?;
                    c.set_path(&format!("material_settings.{name}"), material)?;
                    let lod_path = format!("lod_hierrarchy.LOD{level}");
                    let existing = c.named("lod_hierrarchy").and_then(|h| h.named(&format!("LOD{level}"))).and_then(|l| l.named("surfaces")).cloned();
                    match existing {
                        Some(ConfigValue::Indexed(_)) => {}
                        Some(other) if array(&other).is_ok_and(|a| a.is_empty()) => {
                            c.set_path(&format!("{lod_path}.surfaces"), ConfigValue::Indexed(Vec::new()))?;
                        }
                        Some(_) => bail!("{path}: LOD{level} surfaces are not a list"),
                        None => c.set_path(&lod_path, named(vec![("surfaces", ConfigValue::Indexed(Vec::new()))]))?,
                    }
                    let Some(ConfigValue::Indexed(list)) = c.named_mut("lod_hierrarchy").and_then(|h| h.named_mut(&format!("LOD{level}"))).and_then(|l| l.named_mut("surfaces")) else {
                        bail!("{path}: LOD{level} surfaces are not a list");
                    };
                    list.push(ConfigValue::String(name.clone()));
                }
                lods_generated += 1;
            }
            if let Port::Lobby(lobby) = &port {
                for glow in lobby.glowing_surfaces.iter().filter(|g| !g.near.is_empty() && model_root == format!("models/{}.model", g.model)) {
                    c.set_path(&format!("material_settings.srp_glow_{}.material_name", glow.surface), ConfigValue::String(format!("{}_glow", material_dest(&glow.material))))?;
                }
            }
            let prefix = format!("{model_root}/render/");
            let mut actual: BTreeSet<String> = donor_files
                .range(prefix.clone()..)
                .take_while(|p| p.starts_with(&prefix))
                .filter_map(|p| p.strip_prefix(&prefix)?.strip_suffix("/converted_model").map(str::to_owned))
                .collect();
            if let Some(list) = generated.get(model_root) {
                actual.extend(list.iter().map(|(_, _, name)| name.clone()));
            }
            if !actual.is_empty() && super::repair_settings(&mut c, &actual, &BTreeMap::new()).with_context(|| format!("repairing {path}"))? {
                repaired_model_settings.insert(path.clone());
            }
            if m.lod1_shares_lod0 {
                let list = |c: &ConfigValue, lod: &str| -> Vec<ConfigValue> {
                    c.named("lod_hierrarchy").and_then(|h| h.named(lod)).and_then(|l| l.named("surfaces")).and_then(|s| array(s).ok()).map(<[ConfigValue]>::to_vec).unwrap_or_default()
                };
                let (lod0, lod1, lod2) = (list(&c, "LOD0"), list(&c, "LOD1"), list(&c, "LOD2"));
                if !lod0.is_empty() && (!lod1.is_empty() || !lod2.is_empty()) {
                    c.set_path("lod_hierrarchy.LOD1", named(vec![("surfaces", ConfigValue::Indexed(lod0.clone()))]))?;
                    if let Some(ConfigValue::Named(entries)) = c.named_mut("material_settings") {
                        entries.retain(|e| !lod1.contains(&ConfigValue::String(e.name.clone())) || lod0.contains(&ConfigValue::String(e.name.clone())) || lod2.contains(&ConfigValue::String(e.name.clone())));
                    }
                }
            }
            let has_lod1 = c
                .named("lod_hierrarchy")
                .and_then(|h| h.named("LOD1"))
                .and_then(|l| l.named("surfaces"))
                .is_some_and(|s| array(s).is_ok_and(|a| !a.is_empty()));
            if let (Some(d), true) = (m.lod_distances, has_lod1) {
                c.set_path(
                    "lod_switching",
                    named(vec![
                        ("type", ConfigValue::Integer(0)),
                        ("default_params", ConfigValue::Boolean(false)),
                        ("param0", ConfigValue::Float(d[0])),
                        ("param1", ConfigValue::Float(d[1])),
                        ("param2", ConfigValue::Float(d[2])),
                    ]),
                )?;
                lod_switched += 1;
            }
            plain_surfaces(&mut c);
            bytes = BinaryConfig { root: c }.to_bytes()?;
        } else if path.ends_with(".veg") {
            vegetation_instances.insert(path.clone(), super::early::vegetation_instances(&bytes).with_context(|| format!("checking {path}"))?);
        } else if path.starts_with("textures/color_grading/") && path.ends_with(".dds") {
            // A colour grading table: a 16x16x16 RGBA8 volume, laid out as
            // 0.26's own (color_grading/l_03d), so it ships as it is.
            let caps2 = u32::from_le_bytes(bytes.get(112..116).context("short DDS")?.try_into().unwrap());
            ensure!(caps2 & 0x20_0000 != 0, "{path}: a colour grading table is a volume texture");
        } else if path.starts_with("textures/") && path.ends_with(".dds") {
            let (w, h, _, fourcc) = dds_info(&bytes).with_context(|| format!("reading {path}"))?;
            ensure!(matches!(&fourcc, b"DXT1" | b"DXT5"), "{path}: unsupported texture format {:?}", String::from_utf8_lossy(&fourcc));
            let stem = path.trim_end_matches(".dds");
            let limit = m
                .texture_limits
                .iter()
                .filter(|(suffix, _)| stem.ends_with(suffix.as_str()))
                .map(|(_, l)| *l)
                .min()
                .or(m.max_texture_size);
            if let Some(limit) = limit {
                let caps2 = u32::from_le_bytes(bytes[112..116].try_into().unwrap());
                let (mut w, mut h) = (w, h);
                while w.max(h) > limit && caps2 & 0xfe00 == 0 && w >= 8 && h >= 8 {
                    bytes = drop_top_mip(&bytes).with_context(|| format!("halving {path}"))?;
                    (w, h) = (w / 2, h / 2);
                    halved += 1;
                }
            }
            canonical_dds(&mut bytes).with_context(|| format!("{path}: native DDS header"))?;
        } else if super::is_config_resource(path) {
            // export_properties, exported_primitives and texture options are
            // schema-identical; re-encode in the 24-byte layout.
            let mut c = BinaryConfig::parse(&bytes).with_context(|| format!("decoding {path}"))?;
            // A surface's properties follow its mesh as emitted: 0.26 reads the
            // vertex layout from `type` (2: with vertex colour, 32 bytes) and
            // the counts from `source` (blended terrain gains a colour, and
            // simplified meshes shrink).
            if let Some(&(s, vertices, indices)) = path.strip_suffix("/export_properties").and_then(|d| emitted_meshes.get(d)) {
                if let Some(ConfigValue::Integer(t)) = c.root.named("type") {
                    let t = match (s, *t) {
                        (32, _) => 2,
                        (_, 2) => 0,
                        (_, t) => t,
                    };
                    c.root.set_path("type", ConfigValue::Integer(t))?;
                }
                if c.root.named("source").is_some() {
                    c.root.set_path("source.vertices", ConfigValue::Integer(i32::try_from(vertices)?))?;
                    c.root.set_path("source.indices", ConfigValue::Integer(i32::try_from(indices)?))?;
                    c.root.set_path("source.primitives", ConfigValue::Integer(i32::try_from(indices / 3)?))?;
                }
            }
            bytes = c.to_bytes()?;
        }
        ensure!(!target.contains(&dest), "would overwrite native resource {dest}");
        emit(output, &dest, &bytes, source, &mut files)?;
    }
    if let (true, Some(t)) = (decimated > 0, m.terrain_simplify) {
        notes.push(format!("{decimated} terrain render meshes simplified with locked borders from {} to {} triangles (error bound {} of the tile extent; collision unchanged)", terrain_triangles.0, terrain_triangles.1, t.max_error));
    } else if decimated > 0 {
        notes.push(format!("{decimated} terrain render meshes reduced to about a quarter of their triangles (every second grid line, or border-locked simplification for re-cut tiles; collision unchanged)"));
    }
    if blended_terrain > 0 {
        notes.push(format!("{blended_terrain} terrain meshes carry two-layer blend weights in a new vertex colour (stride 28 -> 32)"));
    }
    if lod0_triangles.0 > 0 {
        let s = m.simplify.unwrap();
        notes.push(format!("LOD0 and LOD-less surfaces simplified from {} to {} triangles (meshoptimizer, error bound {} of the mesh extent; collision unchanged)", lod0_triangles.0, lod0_triangles.1, s.lod0_max_error.unwrap_or(s.max_error)));
    }
    if simplified_triangles.0 > 0 {
        notes.push(format!("authored LOD1/LOD2 surfaces simplified from {} to {} triangles (meshoptimizer, error bound {}, LOD2 {})", simplified_triangles.0, simplified_triangles.1, m.simplify.unwrap().max_error, m.simplify.unwrap().lod2_max_error.unwrap_or(m.simplify.unwrap().max_error)));
    }
    // (the count includes models given a glowing surface, which have no simplify settings)
    if let (true, Some(simplify)) = (lods_generated > 0, m.simplify) {
        notes.push(format!("{lods_generated} imported models without LODs above {} LOD0 triangles got generated LOD1/LOD2 surfaces", simplify.generate_above));
    }
    if lod_switched > 0 {
        notes.push(format!("{lod_switched} imported models with LODs switch by distance {:?} m instead of projected size", m.lod_distances.unwrap()));
    }
    notes.extend(walker.notes(&m.game_material_names)?);
    if halved > 0 {
        notes.push(format!("{halved} top mips dropped from imported textures above {:?} texels (per-suffix limits {:?}) for 0.26 memory budgets", m.max_texture_size, m.texture_limits));
    }

    // Textures an earlier 0.69d pack ships with the same bytes and options are drawn
    // from it (`shared_textures`): only those the materials bind.
    let referenced: BTreeSet<String> = converted_materials
        .values()
        .flat_map(|c| {
            let mut root = c.root.clone();
            rewrite_textures(&mut root, &donor_textures, &native_textures, &ns);
            bound_textures(&root)
        })
        .collect();
    let shared = super::shared_textures::Shared::take(&super::shared_textures::SharedTextures::load(shared_packs)?, &output.join("overlay"), &ns, &referenced, &mut files)?;
    if !shared_packs.is_empty() {
        notes.push(format!(
            "textures: {} the same bytes and options as a file of an earlier 0.69d pack, drawn from it ({:.1} MiB not imported; requires {})",
            shared.textures.len(),
            shared.bytes as f64 / (1024.0 * 1024.0),
            if shared.requires.is_empty() { "none".to_owned() } else { shared.requires.iter().cloned().collect::<Vec<_>>().join(", ") }
        ));
    }

    // Materials.
    for (name, converted) in &converted_materials {
        let mut root = converted.root.clone();
        rewrite_textures(&mut root, &donor_textures, &native_textures, &ns);
        shared.redirect(&mut root);
        let dest = format!("material_instances/{}.material", material_dest(name));
        ensure!(!target.contains(&dest), "would overwrite native {dest}");
        emit(output, &dest, &BinaryConfig { root }.to_bytes()?, &format!("0.26g template {}", converted.template), &mut files)?;
    }
    if let Port::Lobby(lobby) = &port {
        for glow in &lobby.glowing_surfaces {
            let converted = converted_materials.get(&glow.material).with_context(|| format!("glowing surface: no converted material {}", glow.material))?;
            let mut root = converted.root.clone();
            rewrite_textures(&mut root, &donor_textures, &native_textures, &ns);
            shared.redirect(&mut root);
            let albedo = effect_text(&root, "g_stage", "texture_diffuse").context("glowing surface: no diffuse texture")?;
            set_effect(&mut root, "g_stage", "use_emissive", ConfigValue::Boolean(true))?;
            set_effect(&mut root, "g_stage", "texture_emissive", ConfigValue::String(albedo))?;
            set_effect(&mut root, "g_stage", "constant_emissive", ConfigValue::Float4([glow.colour[0], glow.colour[1], glow.colour[2], 1.0]))?;
            set_effect(&mut root, "g_stage", "constant_emissive_multiplier", ConfigValue::Float(glow.multiplier))?;
            let dest = format!("material_instances/{}_glow.material", material_dest(&glow.material));
            emit(output, &dest, &BinaryConfig { root }.to_bytes()?, &format!("{} with its albedo emitted ({}'s {})", converted.template, glow.model, glow.surface), &mut files)?;
        }
    }
    for (name, list) in &material_notes {
        for note in list {
            notes.push(format!("{name}: {note}"));
        }
    }

    // Static batching of repeated imported models.
    if let Some(cell) = m.batch_cell {
        let overlay = output.join("overlay");
        let read_config = |rel: &str| -> Result<ConfigValue> {
            Ok(BinaryConfig::parse(&fs::read(overlay.join(rel)).with_context(|| format!("reading {rel}"))?)?.root)
        };
        let Some(ConfigValue::Indexed(visuals)) = scene.project.named_mut("render_visuals") else { bail!("no render visuals") };
        let mut groups: BTreeMap<(String, i64, i64), Vec<usize>> = BTreeMap::new();
        for (i, v) in visuals.iter().enumerate() {
            let model = model_of_reference(string(v, "lib_name").unwrap_or(""));
            if !donor_models.contains(&model) || scene.vegetation_models.contains(&model) {
                continue;
            }
            let p = float3(v, "position")?;
            groups.entry((model, (p[0] / cell).floor() as i64, (p[2] / cell).floor() as i64)).or_default().push(i);
        }
        let mut removed = BTreeSet::new();
        let mut added = Vec::new();
        let (mut batches, mut batched) = (0usize, 0usize);
        for ((model, cx, cz), members) in groups {
            if members.len() < 2 {
                continue;
            }
            let root = format!("models/{ns}/{model}.model");
            let mut surfaces = Vec::new();
            for entry in fs::read_dir(overlay.join(&root).join("render"))? {
                let entry = entry?;
                if entry.path().join("converted_model").is_file() {
                    surfaces.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
            surfaces.sort();
            let mut largest = 1;
            for surface in &surfaces {
                let bytes = fs::read(overlay.join(&root).join("render").join(surface).join("converted_model"))?;
                largest = largest.max(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize);
            }
            let per_batch = 65_536 / largest;
            if per_batch < 2 {
                continue;
            }
            let settings = read_config(&format!("{root}/settings"))?;
            let model_properties = read_config(&format!("{root}/render/export_properties"))?;
            for (chunk_index, chunk) in members.chunks(per_batch).enumerate() {
                if chunk.len() < 2 {
                    continue;
                }
                let placements: Vec<Placement> = chunk
                    .iter()
                    .map(|&i| Ok(Placement { position: float3(&visuals[i], "position")?, rotation: float3(&visuals[i], "rotation")?, scale: float3(&visuals[i], "scale")? }))
                    .collect::<Result<_>>()?;
                let name = format!("srp_batch/{}_{cx}_{cz}_{chunk_index}", model.replace('/', "__"));
                let dest = format!("models/{ns}/{name}.model");
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for surface in &surfaces {
                    let bytes = fs::read(overlay.join(&root).join("render").join(surface).join("converted_model"))?;
                    let (baked, a, b) = bake_instances(&bytes, &placements).with_context(|| format!("batching {model}/{surface}"))?;
                    for i in 0..3 {
                        lo[i] = lo[i].min(a[i]);
                        hi[i] = hi[i].max(b[i]);
                    }
                    emit(output, &format!("{dest}/render/{surface}/converted_model"), &baked, "0.69d instances baked into one static batch", &mut files)?;
                    let mut properties = read_config(&format!("{root}/render/{surface}/export_properties"))?;
                    set_bounds(&mut properties, a, b)?;
                    emit(output, &format!("{dest}/render/{surface}/export_properties"), &BinaryConfig { root: properties }.to_bytes()?, source, &mut files)?;
                }
                let mut properties = model_properties.clone();
                set_bounds(&mut properties, lo, hi)?;
                emit(output, &format!("{dest}/render/export_properties"), &BinaryConfig { root: properties }.to_bytes()?, source, &mut files)?;
                let mut batch_settings = settings.clone();
                for field in ["collision_enabled", "walker_collision_enabled"] {
                    if batch_settings.named(field).is_some() {
                        batch_settings.set_path(field, ConfigValue::Boolean(false))?;
                    }
                }
                emit(output, &format!("{dest}/settings"), &BinaryConfig { root: batch_settings }.to_bytes()?, source, &mut files)?;
                added.push(named(vec![
                    ("lib_name", ConfigValue::String(format!("{ns}/{name}"))),
                    ("position", ConfigValue::Float3([0.0; 3])),
                    ("rotation", ConfigValue::Float3([0.0; 3])),
                    ("scale", ConfigValue::Float3([1.0; 3])),
                ]));
                removed.extend(chunk.iter().copied());
                batches += 1;
                batched += chunk.len();
            }
        }
        let mut index = 0;
        visuals.retain(|_| {
            index += 1;
            !removed.contains(&(index - 1))
        });
        visuals.extend(added);
        notes.push(format!("static batching ({cell} m cells): {batched} render instances of repeated imported models baked into {batches} render-only batch models; collision instances unchanged"));
    }

    // Imported models that are translated copies of another (0.69d exports
    // the Duga antenna sections as eight models at their own offsets): their
    // render instances draw the first copy, moved by the offset. Collision
    // instances keep their own models; the copies' files stay emitted.
    if m.dedup_translated_copies {
        // Per model: LOD structure and materials, then per LOD0 surface its
        // translation key, first vertex, vertex count and bounds.
        struct Shape {
            model: String,
            structure: String,
            origin: [f32; 3],
            surfaces: Vec<(Vec<u8>, [f32; 3], usize, [f32; 3], [f32; 3])>,
        }
        let mut shapes: Vec<Shape> = Vec::new();
        for model in &donor_models {
            if scene.vegetation_models.contains(model) || m.decimate_terrain.iter().any(|p| model.starts_with(p.as_str())) {
                continue;
            }
            let root = format!("models/{model}.model");
            let settings = cfg(&mut donor, &format!("{root}/settings"))?;
            let Some(ConfigValue::Indexed(list)) = settings.named("lod_hierrarchy").and_then(|h| h.named("LOD0")).and_then(|l| l.named("surfaces")) else { continue };
            let mut surfaces = Vec::new();
            let mut materials = Vec::new();
            for surface in list {
                let ConfigValue::String(surface) = surface else { continue };
                let path = format!("{root}/render/{surface}/converted_model");
                if !donor.is_file(&path) {
                    continue;
                }
                surfaces.push((surface.clone(), geometry(&donor.read(&path)?, m.source_build)?));
                materials.push(settings.named("material_settings").and_then(|t| t.named(surface)).and_then(|e| string(e, "material_name")).unwrap_or("").to_owned());
            }
            surfaces.sort();
            let mut shape = Shape {
                model: model.clone(),
                structure: format!("{:?}{materials:?}{:?}", settings.named("lod_hierrarchy"), surfaces.iter().map(|s| &s.0).collect::<Vec<_>>()),
                origin: [0.0; 3],
                surfaces: Vec::new(),
            };
            let mut ok = !surfaces.is_empty();
            for (k, (name, mesh)) in surfaces.iter().enumerate() {
                let Some((key, first)) = translation_key(&[(name.clone(), mesh.clone())]) else { ok = false; break };
                let Some((lo, hi)) = mesh_bounds(mesh) else { ok = false; break };
                if k == 0 {
                    shape.origin = first;
                }
                let count = u32::from_le_bytes(mesh[8..12].try_into().unwrap()) as usize;
                shape.surfaces.push((key, first, count, lo, hi));
            }
            if ok {
                shapes.push(shape);
            }
        }
        // A copy matches surface by surface: the same geometry at the model's
        // offset, or (re-exported wires and the like) a vertex count within
        // 0.2% and the same bounds within 1 cm; at least half of the vertices
        // in exactly equal surfaces.
        let same_copy = |a: &Shape, b: &Shape| -> bool {
            if a.structure != b.structure {
                return false;
            }
            let offset: [f32; 3] = std::array::from_fn(|i| b.origin[i] - a.origin[i]);
            let close = |x: [f32; 3], y: [f32; 3], tolerance: f32| (0..3).all(|i| (y[i] - x[i] - offset[i]).abs() <= tolerance);
            let (mut exact, mut total) = (0, 0);
            for (sa, sb) in a.surfaces.iter().zip(&b.surfaces) {
                total += sa.2;
                if sa.0 == sb.0 && close(sa.1, sb.1, 0.001) {
                    exact += sa.2;
                } else if sa.2.abs_diff(sb.2) * 500 > sa.2 || !close(sa.3, sb.3, 0.01) || !close(sa.4, sb.4, 0.01) {
                    return false;
                }
            }
            exact * 2 >= total
        };
        let mut alias: BTreeMap<String, (String, [f32; 3])> = BTreeMap::new();
        let mut canonical: Vec<usize> = Vec::new();
        for (i, shape) in shapes.iter().enumerate() {
            match canonical.iter().find(|&&c| same_copy(&shapes[c], shape)) {
                Some(&c) => {
                    alias.insert(shape.model.clone(), (shapes[c].model.clone(), std::array::from_fn(|k| shape.origin[k] - shapes[c].origin[k])));
                }
                None => canonical.push(i),
            }
        }
        let Some(ConfigValue::Indexed(visuals)) = scene.project.named_mut("render_visuals") else { bail!("no render visuals") };
        let mut moved = 0;
        for v in visuals.iter_mut() {
            let lib = string(v, "lib_name").unwrap_or("").to_owned();
            let model = model_of_reference(&lib);
            let Some((canonical, offset)) = alias.get(&model) else { continue };
            let placement = Placement { position: float3(v, "position")?, rotation: float3(v, "rotation")?, scale: float3(v, "scale")? };
            let d = placement.apply(&instance_rotation(placement.rotation), *offset, placement.scale);
            v.set_path("position", ConfigValue::Float3(std::array::from_fn(|i| placement.position[i] + d[i])))?;
            v.set_path("lib_name", ConfigValue::String(lib.replacen(&model, canonical, 1)))?;
            moved += 1;
        }
        notes.push(format!("{} imported models are translated copies of others; {moved} render instances draw the original moved by the offset", alias.len()));
    }

    // Material clusters of render instances.
    if let Some(cluster) = m.material_clusters {
        let overlay = output.join("overlay");
        // A model's files: imported ones from the overlay, native ones from 0.26.
        fn read_model_file(target: &mut ResourceDb, overlay: &Path, native: bool, rel: &str) -> Result<Vec<u8>> {
            if native { target.read(rel) } else { fs::read(overlay.join(rel)).with_context(|| format!("reading {rel}")) }
        }
        fn read_model_config(target: &mut ResourceDb, overlay: &Path, native: bool, rel: &str) -> Result<ConfigValue> {
            Ok(BinaryConfig::parse(&read_model_file(target, overlay, native, rel)?)?.root)
        }
        // Blended and terrain materials stay per instance (draw order, tile
        // borders); foliage and grass merge only with models of the same
        // material set.
        let category = |material: &str| {
            let name = material.strip_prefix(&format!("{ns}/")).unwrap_or(material);
            converted_materials.get(name).map(|c| c.category)
        };
        let alone = |material: &str| matches!(category(material), Some(Category::Glass | Category::Water | Category::Terrain | Category::ProjectedDecal));
        let own_model = |material: &str| matches!(category(material), Some(Category::Foliage | Category::Grass));
        let imported_distances = m.lod_distances;
        let Some(ConfigValue::Indexed(visuals)) = scene.project.named_mut("render_visuals") else { bail!("no render visuals") };
        struct Prepared {
            settings: ConfigValue,
            root: String,
            native: bool,
            /// Per LOD: (material, surface).
            lods: [Vec<(String, String)>; 3],
            centre: [f32; 3],
            radius: f32,
            /// Merges only with models of the same material set.
            own: bool,
            /// Type-0 switching distances; None for a LOD-less model.
            distances: Option<[f32; 3]>,
            /// Distances and material set: models alike merge first.
            signature: String,
        }
        let mut prepared: BTreeMap<String, Option<Prepared>> = BTreeMap::new();
        // Models left instanced because a surface sways about the model's origin.
        let mut swaying: BTreeSet<String> = BTreeSet::new();
        let mut cells: BTreeMap<(i64, i64, String), Vec<usize>> = BTreeMap::new();
        // (instance, world centre, merges only with models alike)
        let mut alike: BTreeMap<(i64, i64, String), Vec<(usize, [f32; 3], bool)>> = BTreeMap::new();
        for (i, v) in visuals.iter().enumerate() {
            let model = model_of_reference(string(v, "lib_name").unwrap_or(""));
            let native = native_models.contains(&model);
            if !(native || donor_models.contains(&model))
                || scene.vegetation_models.contains(&model)
                || m.decimate_terrain.iter().any(|p| model.starts_with(p.as_str()))
            {
                continue;
            }
            if !prepared.contains_key(&model) {
                let root = if native { format!("models/{model}.model") } else { format!("models/{ns}/{model}.model") };
                let settings = read_model_config(&mut target, &overlay, native, &format!("{root}/settings"))?;
                let materials = settings.named("material_settings");
                let mut lods: [Vec<(String, String)>; 3] = Default::default();
                let (mut ok, mut own, mut geometry_bytes) = (true, native, 0usize);
                for (level, lod) in ["LOD0", "LOD1", "LOD2"].iter().enumerate() {
                    let Some(ConfigValue::Indexed(list)) = settings.named("lod_hierrarchy").and_then(|h| h.named(lod)).and_then(|l| l.named("surfaces")) else { continue };
                    for surface in list {
                        let ConfigValue::String(surface) = surface else { continue };
                        let material = materials.and_then(|m| m.named(surface)).and_then(|e| string(e, "material_name")).unwrap_or("");
                        own |= own_model(material);
                        ok &= !material.is_empty() && !alone(material);
                        match read_model_file(&mut target, &overlay, native, &format!("{root}/render/{surface}/converted_model")) {
                            // Only the 0.26 static layouts bake (basis words at 12..24).
                            Ok(mesh) => {
                                ok &= matches!(stride(&mesh), Some(28 | 32));
                                geometry_bytes += mesh.len();
                                // A surface that sways about its model's origin keeps the model's own instance.
                                if let (Some(s), false) = (stride(&mesh), material.is_empty()) {
                                    let imported = material.starts_with(&format!("{ns}/"));
                                    let path = format!("material_instances/{material}.material");
                                    if let Ok(config) = read_model_config(&mut target, &overlay, !imported, &path) {
                                        if sways_about_origin(&config, s) {
                                            ok = false;
                                            swaying.insert(model.clone());
                                        }
                                    }
                                }
                            }
                            Err(_) => ok = false,
                        }
                        lods[level].push((material.to_owned(), surface.clone()));
                    }
                }
                ok &= settings.named("lod_hierrarchy").and_then(|h| h.named("LOD3")).is_none() && !lods[0].is_empty();
                ok &= geometry_bytes <= cluster.max_member_bytes;
                let has_lods = !lods[1].is_empty() || !lods[2].is_empty();
                let switching = settings.named("lod_switching");
                let distances = match (has_lods, switching.and_then(|s| integer(s, "type")), switching.and_then(|s| s.named("default_params"))) {
                    (false, _, _) => None,
                    // 0.26 select_lod defaults (see docs: 20/40/240).
                    (true, None | Some(0), None | Some(ConfigValue::Boolean(true))) => Some([20.0, 40.0, 240.0]),
                    (true, Some(0), _) => {
                        let s = switching.unwrap();
                        Some([real(s, "param0").unwrap_or(20.0), real(s, "param1").unwrap_or(40.0), real(s, "param2").unwrap_or(240.0)])
                    }
                    _ => {
                        ok = false;
                        None
                    }
                };
                let (lo, hi) = bounding_box(&read_model_config(&mut target, &overlay, native, &format!("{root}/render/export_properties"))?).context("model bounds")?;
                let centre: [f32; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0);
                let radius = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f32>().sqrt() / 2.0;
                let materials: BTreeSet<&str> = lods.iter().flatten().map(|(m, _)| m.as_str()).collect();
                let signature = format!("{distances:?} {}", materials.into_iter().collect::<Vec<_>>().join(" "));
                prepared.insert(model.clone(), ok.then_some(Prepared { settings, root, native, lods, centre, radius, own, distances, signature }));
            }
            let Some(p) = &prepared[&model] else { continue };
            let scale = float3(v, "scale")?;
            // Larger instances, and models keeping the donor's own LOD
            // distances, merge only with models alike.
            let own = p.own || (p.distances.is_some() && m.lod_distances.is_none()) || p.radius * scale.iter().fold(0.0f32, |a, s| a.max(s.abs())) > cluster.max_member_radius;
            // Cells hold the instance's world bounding-box centre (some models
            // are authored far from their origin).
            let placement = Placement { position: float3(v, "position")?, rotation: float3(v, "rotation")?, scale };
            let c = placement.apply(&instance_rotation(placement.rotation), p.centre, scale);
            let c: [f32; 3] = std::array::from_fn(|k| c[k] + placement.position[k]);
            let size = cluster.model_cell;
            alike.entry(((c[0] / size).floor() as i64, (c[2] / size).floor() as i64, p.signature.clone())).or_default().push((i, c, own));
        }
        // Instances of models alike (same switching, same materials) in a
        // model cell merge first; what is left of the small imported ones
        // merges across models in the finer cells.
        let mut signatures = Vec::new();
        for ((cx, cz, signature), members) in alike {
            if members.len() >= 2 {
                signatures.push(signature);
                cells.insert((cx, cz, format!("alike{}", signatures.len() - 1)), members.iter().map(|m| m.0).collect());
                continue;
            }
            for (i, c, own) in members {
                if !own {
                    cells.entry(((c[0] / cluster.cell).floor() as i64, (c[2] / cluster.cell).floor() as i64, String::new())).or_default().push(i);
                }
            }
        }
        let mut removed = BTreeSet::new();
        let mut added = Vec::new();
        let (mut clusters, mut clustered, mut native_clustered, mut draws_before, mut draws_after) = (0usize, 0usize, 0usize, [0usize; 3], [0usize; 3]);
        for ((cx, cz, group), members) in cells {
            if members.len() < 2 {
                continue;
            }
            let mut offered = Vec::new();
            let mut centres = Vec::new();
            let mut first: Option<(ConfigValue, String, bool)> = None;
            // (material, stride) -> export_properties of a source surface (its
            // mesh `type` says whether the surface carries vertex colour).
            let mut surface_properties: BTreeMap<(String, usize), ConfigValue> = BTreeMap::new();
            let mut distances: Option<[f32; 3]> = None;
            for &i in &members {
                let model = model_of_reference(string(&visuals[i], "lib_name").unwrap_or(""));
                let p = prepared[&model].as_ref().unwrap();
                let placement = Placement { position: float3(&visuals[i], "position")?, rotation: float3(&visuals[i], "rotation")?, scale: float3(&visuals[i], "scale")? };
                let r = instance_rotation(placement.rotation);
                let c = placement.apply(&r, p.centre, placement.scale);
                centres.push(std::array::from_fn::<f32, 3, _>(|k| c[k] + placement.position[k]));
                if let Some(d) = p.distances {
                    ensure!(distances.is_none_or(|x| x == d), "cluster {group} {cx},{cz} mixes LOD distances");
                    distances = Some(d);
                }
                let mut member = ClusterMember { placement, lods: Default::default() };
                for level in 0..3 {
                    for (material, surface) in &p.lods[level] {
                        let mesh = read_model_file(&mut target, &overlay, p.native, &format!("{}/render/{surface}/converted_model", p.root))?;
                        let key = (material.clone(), stride(&mesh).context("not static")?);
                        if !surface_properties.contains_key(&key) {
                            surface_properties.insert(key, read_model_config(&mut target, &overlay, p.native, &format!("{}/render/{surface}/export_properties", p.root))?);
                        }
                        member.lods[level].push((material.clone(), mesh));
                    }
                }
                for level in 0..3 {
                    draws_before[level] += (0..=level).rev().map(|l| member.lods[l].len()).find(|n| *n > 0).unwrap_or(0);
                }
                native_clustered += p.native as usize;
                first.get_or_insert_with(|| (p.settings.clone(), p.root.clone(), p.native));
                offered.push(member);
            }
            if group.is_empty() && distances.is_some() {
                ensure!(distances == imported_distances, "mixed cluster {cx},{cz} has non-imported LOD distances");
            }
            let lods = distances.is_some();
            // Members whose LOD1 is their LOD0 (or LOD-less ones) let the cluster share it too.
            let share1 = members.iter().all(|&i| {
                let p = prepared[&model_of_reference(string(&visuals[i], "lib_name").unwrap_or(""))].as_ref().unwrap();
                p.lods[1].is_empty() || p.lods[1] == p.lods[0]
            });
            let merged = merge_cluster(&offered, lods).with_context(|| format!("clustering cell {cx},{cz}"))?;
            let (settings, member_root, member_native) = first.unwrap();
            let name = if group.is_empty() { format!("srp_cluster/cell_{cx}_{cz}") } else { format!("srp_cluster/{group}_{cx}_{cz}") };
            let dest = format!("models/{ns}/{name}.model");
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            let mut hierarchy: Vec<NamedValue> = Vec::new();
            let mut material_settings = Vec::new();
            for (level, surfaces) in merged.iter().enumerate() {
                let mut names = Vec::new();
                if level == 1 && share1 {
                    names = hierarchy[0].value.named("surfaces").and_then(|s| array(s).ok()).map(<[ConfigValue]>::to_vec).unwrap_or_default();
                    draws_after[level] += names.len();
                    hierarchy.push(NamedValue { name: "LOD1".into(), value: named(vec![("surfaces", ConfigValue::Indexed(names))]) });
                    continue;
                }
                for (k, (material, mesh, a, b)) in surfaces.iter().enumerate() {
                    let surface = format!("lod{level}_{k}");
                    for j in 0..3 {
                        lo[j] = lo[j].min(a[j]);
                        hi[j] = hi[j].max(b[j]);
                    }
                    emit(output, &format!("{dest}/render/{surface}/converted_model"), mesh, "instances merged by material", &mut files)?;
                    let mut properties = surface_properties[&(material.clone(), stride(mesh).context("not static")?)].clone();
                    set_bounds(&mut properties, *a, *b)?;
                    if properties.named("source").is_some() {
                        // Counts of the merged mesh, as the STK2 builder writes them.
                        let u = |o: usize| u32::from_le_bytes(mesh[o..o + 4].try_into().unwrap()) as usize;
                        let (vertices, indices) = (u(8), u(8 + u(4) + 8));
                        properties.set_path("source.vertices", ConfigValue::Integer(i32::try_from(vertices)?))?;
                        properties.set_path("source.indices", ConfigValue::Integer(i32::try_from(indices)?))?;
                        properties.set_path("source.primitives", ConfigValue::Integer(i32::try_from(indices / 3)?))?;
                    }
                    emit(output, &format!("{dest}/render/{surface}/export_properties"), &BinaryConfig { root: properties }.to_bytes()?, "instances merged by material", &mut files)?;
                    material_settings.push(NamedValue { name: surface.clone(), value: named(vec![("material_name", ConfigValue::String(material.clone()))]) });
                    names.push(ConfigValue::String(surface));
                }
                draws_after[level] += names.len();
                hierarchy.push(NamedValue { name: format!("LOD{level}"), value: named(vec![("surfaces", ConfigValue::Indexed(names))]) });
            }
            if !lods {
                for level in 1..3 {
                    draws_after[level] += merged[0].len();
                }
            }
            let centre: [f32; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0);
            let reach = centres.iter().map(|c| (0..3).map(|k| (c[k] - centre[k]).powi(2)).sum::<f32>().sqrt()).fold(0.0f32, f32::max);
            let mut settings = settings;
            settings.set_path("lod_hierrarchy", ConfigValue::Named(hierarchy))?;
            settings.set_path("material_settings", ConfigValue::Named(material_settings))?;
            if settings.named("game_material_settings").is_some() {
                settings.set_path("game_material_settings", ConfigValue::Named(Vec::new()))?;
            }
            for field in ["collision_enabled", "walker_collision_enabled"] {
                if settings.named(field).is_some() {
                    settings.set_path(field, ConfigValue::Boolean(false))?;
                }
            }
            if let Some(d) = distances {
                settings.set_path(
                    "lod_switching",
                    named(vec![
                        ("type", ConfigValue::Integer(0)),
                        ("default_params", ConfigValue::Boolean(false)),
                        ("param0", ConfigValue::Float(d[0] + reach)),
                        ("param1", ConfigValue::Float(d[1] + reach)),
                        ("param2", ConfigValue::Float(d[2] + reach)),
                    ]),
                )?;
            }
            emit(output, &format!("{dest}/settings"), &BinaryConfig { root: settings }.to_bytes()?, "instances merged by material", &mut files)?;
            let mut properties = read_model_config(&mut target, &overlay, member_native, &format!("{member_root}/render/export_properties"))?;
            set_bounds(&mut properties, lo, hi)?;
            emit(output, &format!("{dest}/render/export_properties"), &BinaryConfig { root: properties }.to_bytes()?, "instances merged by material", &mut files)?;
            added.push(named(vec![
                ("lib_name", ConfigValue::String(format!("{ns}/{name}"))),
                ("position", ConfigValue::Float3([0.0; 3])),
                ("rotation", ConfigValue::Float3([0.0; 3])),
                ("scale", ConfigValue::Float3([1.0; 3])),
            ]));
            removed.extend(members.iter().copied());
            clusters += 1;
            clustered += members.len();
        }
        let mut index = 0;
        visuals.retain(|_| {
            index += 1;
            !removed.contains(&(index - 1))
        });
        visuals.extend(added);
        notes.push(format!(
            "material clusters (instances of models alike, same LOD switching and material set, per {2} m cell first, then the remaining imported instances up to {1} m radius across models per {0} m cell; foliage, native and larger models only with models alike; models above {3} bytes of geometry stay instanced): {clustered} render instances ({native_clustered} of native models) merged into {clusters} render-only models, one surface per material and LOD; surfaces per LOD {draws_before:?} -> {draws_after:?}; each cluster switches LOD later by its centre-to-member reach; collision instances unchanged",
            cluster.cell, cluster.max_member_radius, cluster.model_cell, cluster.max_member_bytes
        ));
        if !swaying.is_empty() {
            notes.push(format!(
                "{} models stay instanced: a surface of theirs sways about the model's origin in 0.26g (wind_motion 2, or 1 without vertex colour), which a cluster at the world origin would swing by metres: {swaying:?}",
                swaying.len()
            ));
        }
    }

    let mut project = scene.project;
    // Environment textures the target lacks: the donor's, in the namespace.
    if !environment_textures.is_empty() {
        let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else { bail!("no objects") };
        for object in objects.iter_mut().filter(|o| kind(o) == "environment") {
            let Some(ConfigValue::Named(fields)) = object.named_mut("properties") else { continue };
            for field in fields.iter_mut() {
                if let ConfigValue::String(t) = &mut field.value
                    && environment_textures.contains(t.as_str())
                {
                    *t = format!("{ns}/{t}");
                }
            }
        }
    }

    // Scene references.
    rewrite_scene(&mut project, &donor_models, &converted_materials, &probe_textures, &ns)?;
    if let Port::Map(MapSpec { native_objects: Some(native), .. }) = &port {
        add_native_objects(&mut project, &cfg(&mut target, &native.project)?, native, &mut notes)?;
    }
    let output_project = format!("projects/{}/client_project", port.output_project());
    ensure!(!target.contains(&output_project), "project exists");
    let what = format!("{} scene on 0.26g templates", m.source_build.label());
    emit(output, &output_project, &BinaryConfig { root: project.clone() }.to_bytes()?, &what, &mut files)?;

    if let Port::Map(spec) = &port {
        // Mode and registration.
        let mut mode = cfg(&mut target, &spec.template_mode)?;
        mode.set_path("mode.name", ConfigValue::String(spec.mode_name.trim_end_matches(".options").into()))?;
        mode.set_path("mode.match_making_params.map_name", ConfigValue::String(spec.output_project.clone()))?;
        if let Some(level) = spec.level_id {
            mode.set_path("mode.match_making_params.map_id", ConfigValue::Integer(level.into()))?;
            notes.push(format!("level number (match_making_params.map_id): {level}"));
        }
        if let Some(id) = spec.loading_screen_id {
            mode.set_path("mode.ui.loading_screen_id", ConfigValue::Integer(id.into()))?;
            notes.push(format!("loading screen: slot {id} of lobby_menu.swf (the UI bundle puts the donor's image there)"));
        }
        if let Some(name_key) = &spec.map_name {
            mode.set_path("mode.ui.map_name", ConfigValue::String(name_key.clone()))?;
            notes.push(format!("map name: {name_key}, its texts the target's dictionaries'"));
        } else {
            add_donor_map_name(&mut mode, spec, &mut donor, &mut target, output, &mut files, &mut notes)?;
        }
        let mode_path = format!("gameplay/game_modes/{}", spec.mode_name);
        ensure!(!target.contains(&mode_path), "mode exists");
        emit(output, &mode_path, &BinaryConfig { root: mode.clone() }.to_bytes()?, "0.26g mode template", &mut files)?;
        let mut registered = vec![(spec.id, spec.mode_name.clone())];
        if let Some(sources) = &mut mode_sources {
            registered.extend(emit_modes(&project, &mode, spec, sources, output, &mut files, &mut notes)?);
        }
        let ConfigValue::Indexed(entries) = dictionary.named_mut("maps_dict").unwrap() else { unreachable!() };
        for (id, mode_name) in registered {
            entries.push(named(vec![
                ("id", ConfigValue::Integer(id.into())),
                ("cfg_mode_name", ConfigValue::String(mode_name)),
            ]));
        }
        emit(output, DICTIONARY, &BinaryConfig { root: dictionary }.to_bytes()?, "0.26g+additive-map-registration", &mut files)?;
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    let record = Record {
        format_version: 1,
        asset_id: match &port {
            Port::Map(spec) => format!("retail-{}-{}-to-026g", m.source_build.prefix(), spec.output_project.replace('/', "-")),
            Port::Lobby(l) => format!("retail-{}-{}-to-026g", m.source_build.prefix(), l.output_project.replace('/', "-")),
        },
        donor_build: m.source_build.label().into(),
        target_build: "0.26g0-2777".into(),
        target_db_sha256: m.target_sha256.clone(),
        server_project_fallback: None,
        // The server learns the map from this (the content pack's `server.maps`).
        maps: match &port {
            Port::Map(spec) => std::iter::once(spec.id)
                .chain(spec.modes.iter().map(|mode| mode.id))
                .map(|id| Map {
                    id,
                    level: spec.level.clone(),
                    weather: "day".into(),
                    environment_look: Default::default(),
                    native_ambient_fill: false,
                    ..Default::default()
                })
                .collect(),
            Port::Lobby(_) => Vec::new(),
        },
        files,
        converted_materials: converted_materials.iter().map(|(k, v)| (k.clone(), v.template.clone())).collect(),
        shared_dependencies: native_models.iter().map(|m| format!("models/{m}.model")).collect(),
        repaired_model_settings,
        adapted_particles: BTreeSet::new(),
        collision_repairs: BTreeMap::new(),
        converted_geometry,
        compatibility_notes: notes,
        vegetation_instances,
        native_finish_materials: BTreeSet::new(),
        native_textures: BTreeMap::new(),
        native_materials: BTreeSet::new(),
    };
    shared.check(&output.join("overlay"), &record.files)?;
    // The packs this one requires (`shared_textures`), for its pack.json.
    serde_json::to_writer_pretty(fs::File::create(output.join("shared-packs.json"))?, &shared)?;
    serde_json::to_writer_pretty(fs::File::create(output.join("port-manifest.json"))?, &record)?;
    let summary = match &port {
        Port::Map(spec) => serde_json::json!({ "map": spec, "counts": scene.counts, "native_models": native_models, "donor_models": donor_models }),
        Port::Lobby(spec) => serde_json::json!({ "lobby": spec, "counts": scene.counts, "native_models": native_models, "donor_models": donor_models }),
    };
    serde_json::to_writer_pretty(fs::File::create(output.join("scene-summary.json"))?, &summary)?;
    Ok(record)
}

/// The donor's own map name (`ui.map_name`) on the mode, its texts added to
/// every 0.26 localization that lacks the key.
fn add_donor_map_name(
    mode: &mut ConfigValue,
    spec: &MapSpec,
    donor: &mut ResourceDb,
    target: &mut ResourceDb,
    output: &Path,
    files: &mut Vec<BuiltFile>,
    notes: &mut Vec<String>,
) -> Result<()> {
    {
        let donor_mode = cfg(donor, &spec.donor_mode)?;
        let name_key = string(&donor_mode, "mode.ui.map_name").or_else(|| donor_mode.named("mode").and_then(|m| m.named("ui")).and_then(|u| string(u, "map_name"))).context("donor mode has no ui.map_name")?.to_owned();
        mode.set_path("mode.ui.map_name", ConfigValue::String(name_key.clone()))?;
        let mut added_strings = Vec::new();
        for path in target.paths_with_prefix("localization/").filter(|p| p.ends_with("/localization")).map(str::to_owned).collect::<Vec<_>>() {
            let mut strings = cfg(target, &path)?;
            let ConfigValue::Named(entries) = strings.named("strings").context("localization without strings")? else { bail!("{path}: strings is not a table") };
            if entries.iter().any(|e| e.name == name_key) {
                continue;
            }
            // The same language from the donor, else its English text.
            let donor_path = if donor.is_file(&path) { path.clone() } else { "localization/english/localization".to_owned() };
            let donor_strings = cfg(donor, &donor_path)?;
            let text = donor_strings.named("strings").and_then(|s| string(s, &name_key)).with_context(|| format!("{donor_path} has no {name_key}"))?.to_owned();
            let Some(ConfigValue::Named(entries)) = strings.named_mut("strings") else { unreachable!() };
            entries.push(NamedValue { name: name_key.clone(), value: ConfigValue::String(text) });
            emit(output, &path, &BinaryConfig { root: strings }.to_bytes()?, &format!("0.26g localization + {name_key} from {donor_path}"), files)?;
            added_strings.push(path.split('/').nth(1).unwrap_or("").to_owned());
        }
        ensure!(!added_strings.is_empty() || target.is_file("localization/english/localization"), "no localization to extend");
        notes.push(format!("map name: the donor's {name_key} added to 0.26 localization ({})", added_strings.join(", ")));
    }
    Ok(())
}

/// Imported textures move to the namespace; reused native ones keep their
/// name, written with `/` as 0.26's own materials write it.
fn rewrite_textures(root: &mut ConfigValue, donor_textures: &BTreeSet<String>, native_textures: &BTreeSet<String>, ns: &str) {
    match root {
        ConfigValue::Named(fields) => {
            for field in fields {
                let is_texture = field.name.starts_with("texture_") || field.name.ends_with("_texture");
                if is_texture {
                    let slot = if let ConfigValue::Named(_) = field.value {
                        field.value.named_mut("value")
                    } else {
                        Some(&mut field.value)
                    };
                    if let Some(ConfigValue::String(s)) = slot {
                        let n = s.replace('\\', "/");
                        if donor_textures.contains(&n) {
                            *s = format!("{ns}/{}", plain_texture(&n));
                        } else if native_textures.contains(&n) {
                            *s = n;
                        }
                    }
                } else {
                    rewrite_textures(&mut field.value, donor_textures, native_textures, ns);
                }
            }
        }
        ConfigValue::Indexed(values) => values.iter_mut().for_each(|v| rewrite_textures(v, donor_textures, native_textures, ns)),
        _ => {}
    }
}

fn rewrite_scene(
    project: &mut ConfigValue,
    donor_models: &BTreeSet<String>,
    materials: &BTreeMap<String, ConvertedMaterial>,
    probe_textures: &BTreeSet<String>,
    ns: &str,
) -> Result<()> {
    let relocate_model = |reference: &str| -> String {
        let model = model_of_reference(reference);
        if !donor_models.contains(&model) {
            return reference.to_owned();
        }
        reference.replacen(&model, &format!("{ns}/{model}"), 1)
    };
    for group in ["render_visuals", "collision_objects"] {
        let Some(ConfigValue::Indexed(items)) = project.named_mut(group) else { bail!("no {group}") };
        for item in items {
            let Some(ConfigValue::String(s)) = item.named_mut("lib_name") else { bail!("no lib_name") };
            *s = relocate_model(s);
        }
    }
    let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") else { bail!("no objects") };
    for object in objects {
        match kind(object) {
            "decal" => {
                if let Some(ConfigValue::String(s)) = object.named_mut("decal_material") {
                    let n = s.replace('\\', "/");
                    if materials.contains_key(&n) {
                        *s = format!("{ns}/{n}");
                    }
                }
            }
            "environment_probe" => {
                let Some(texture) = string(object, "texture").map(|t| t.replace('\\', "/")) else { continue };
                if probe_textures.contains(&texture) {
                    set_probe_texture(object, &format!("{ns}/{texture}"))?;
                }
            }
            "vegetation" => {
                if let Some(ConfigValue::Indexed(layers)) = object.named_mut("layers") {
                    for layer in layers {
                        if let Some(ConfigValue::Indexed(defs)) = layer.named_mut("model_def") {
                            for def in defs {
                                if let Some(ConfigValue::String(s)) = def.named_mut("name") {
                                    *s = relocate_model(s);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_face_data_counts_its_faces_by_shading_group() {
        let names = b"\x02\x00walker_col_s\0walker_col_walk_s\0";
        let mut bytes = Vec::new();
        bytes.extend(0x1bu32.to_le_bytes());
        bytes.extend((names.len() as u32).to_le_bytes());
        bytes.extend(names);
        bytes.extend(0x1cu32.to_le_bytes());
        bytes.extend(8u32.to_le_bytes());
        for face in [0u16, 1, 0, 0] {
            bytes.extend(face.to_le_bytes());
        }
        let counts = faces_by_group(&bytes);
        assert_eq!(counts["walker_col_s"], 3);
        assert_eq!(counts["walker_col_walk_s"], 1);
    }

    #[test]
    fn a_donor_material_that_walks_otherwise_stops_the_build_and_a_mapped_one_is_noted() {
        let names = |v: &[(&str, i32)]| v.iter().map(|(n, b)| (n.to_string(), *b)).collect::<BTreeMap<_, _>>();
        let mut walker = WalkerBehaviours {
            donor: names(&[("ground_not_walkable", 0), ("ground", 0)]),
            target: names(&[("ground_not_walkable", 2), ("ground", 0)]),
            pairs: BTreeMap::new(),
            differing: BTreeMap::new(),
        };
        let kept = ("ground_not_walkable".to_string(), "ground_not_walkable".to_string());
        walker.pairs.insert(kept.clone(), (1, 2300, 0));
        walker.differing.insert(kept, "models/level/02/school_parts/school_p_02/school_p_02_indoor_5.model".into());
        let error = walker.notes(&BTreeMap::new()).unwrap_err().to_string();
        assert!(error.contains("ground_not_walkable (ground by slope in the donor) as ground_not_walkable (never ground in 0.26g)"), "{error}");

        walker.differing.clear();
        walker.pairs.clear();
        walker.pairs.insert(("ground_not_walkable".into(), "ground".into()), (3, 2897, 0));
        let mapping = BTreeMap::from([("ground_not_walkable".to_string(), "ground".to_string())]);
        let notes = walker.notes(&mapping).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("is ground (ground by slope), 0.26g's ground_not_walkable being never ground"), "{}", notes[0]);
    }

    #[test]
    fn a_light_fades_out_in_play_only_farther_than_its_fade_from_the_box_around_every_spawn() {
        let spawn = |x: f32, z: f32, folder: &str| {
            named(vec![("position", ConfigValue::Float3([x, 0.0, z])), ("full_name", ConfigValue::String(format!("{folder}/respawn_point")))])
        };
        let donor = named(vec![(
            "server_objects",
            named(vec![(
                "respawn_points",
                ConfigValue::Indexed(vec![spawn(-50.0, -100.0, "logic/modes/tdm"), spawn(70.0, 30.0, "logic/modes/tdm"), spawn(0.0, 40.0, "logic/respawn/team1")]),
            )]),
        )]);
        let area = PlayArea::of_donor(&donor).unwrap().unwrap();
        let light = |x: f32, z: f32, fade: f32| named(vec![("position", ConfigValue::Float3([x, 5.0, z])), ("fade_out_distance", ConfigValue::Float(fade))]);
        // between the bases, 45 m from the nearest spawn: a player walks there
        assert!(!faded_out_in_play(&light(-10.0, -10.0, 40.0), Some(&area)));
        // the far power plant, 430 m fade, 450 m out of the box
        assert!(faded_out_in_play(&light(-500.0, -50.0, 430.0), Some(&area)));
        // out of the box by less than its fade, the box of every mode's spawns (z 40)
        assert!(!faded_out_in_play(&light(0.0, 60.0, 30.0), Some(&area)));
        // a lobby (no area) and a light without a fade are kept
        assert!(!faded_out_in_play(&light(-500.0, -50.0, 430.0), None));
        assert!(!faded_out_in_play(&named(vec![("position", ConfigValue::Float3([-500.0, 0.0, 0.0]))]), Some(&area)));
    }

    #[test]
    fn a_surface_sways_about_its_origin_with_wind_motion_2_or_1_without_vertex_colour() {
        let material = |motion: i32| {
            named(vec![(
                "material",
                named(vec![("g_stage", named(vec![("effect", named(vec![("wind_motion", named(vec![("value", ConfigValue::Integer(motion))]))]))]))]),
            )])
        };
        // sway: 2 on any mesh, 1 on a mesh without vertex colour (28-byte vertices)
        assert!(sways_about_origin(&material(2), 32));
        assert!(sways_about_origin(&material(2), 28));
        assert!(sways_about_origin(&material(1), 28));
        // detail bending (1 with vertex colour), none (0) and 3 (no motion on a static mesh)
        assert!(!sways_about_origin(&material(1), 32));
        assert!(!sways_about_origin(&material(0), 28));
        assert!(!sways_about_origin(&material(3), 28));
        assert!(!sways_about_origin(&named(vec![]), 28));
    }

    fn static_mesh(basis: [u32; 3], stride: usize, extra: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(3u32.to_le_bytes());
        b.extend(((4 + stride) as u32).to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend([0u8; 12]);
        for w in basis {
            b.extend(w.to_le_bytes());
        }
        b.extend([0x00, 0x3c, 0x00, 0x38]);
        if stride == 32 {
            b.extend([1, 2, 3, 4]);
        }
        b.extend(4u32.to_le_bytes());
        b.extend(10u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0, 0, 0, 0, 0, 0]);
        for (id, payload) in extra {
            b.extend(id.to_le_bytes());
            b.extend((payload.len() as u32).to_le_bytes());
            b.extend(payload);
        }
        b
    }

    #[test]
    fn basis_floats_become_packed_bytes_and_statistics_chunks_are_dropped() {
        // From the same mesh in both builds (metal_floor_03): 0.69d
        // 0x3f000080 0x3eff0000 0x3f7f807f is N = (0,-1,0), T = (0,0,-1),
        // B = (1,0,0); bytes x=0x80 y=0x00 z=0x80 etc.
        let mesh = static_mesh([0x3f000080, 0x3eff0000, 0x3f7f807f], 28, &[(110, vec![0; 4]), (114, vec![0; 72])]);
        let out = geometry(&mesh, SourceBuild::V069d).unwrap();
        let v = &out[12..40];
        assert_eq!(&v[12..16], &[0x80, 0x00, 0x80, 0x7f]);
        assert_eq!(&v[16..20], &[0x00, 0x80, 0x7f, 0xff]);
        assert_eq!(&v[20..24], &[0x7f, 0x80, 0xff, 0xff]);
        assert_eq!(&v[24..28], &[0x00, 0x3c, 0x00, 0x38], "UV untouched");
        // Vertex chunk + index chunk only.
        assert_eq!(out.len(), 8 + 4 + 28 + 8 + 10);
        // Vertex colour survives.
        let vc = geometry(&static_mesh([0x3f000080, 0x3eff0000, 0x3f7f807f], 32, &[]), SourceBuild::V069d).unwrap();
        assert_eq!(&vc[12 + 28..12 + 32], &[1, 2, 3, 4]);
    }

    #[test]
    fn a_026_packed_basis_or_unknown_chunk_is_rejected() {
        assert!(geometry(&static_mesh([0x7f7f007f, 0xff7e7f00, 0xfffe7f7e], 28, &[]), SourceBuild::V069d).is_err());
        assert!(geometry(&static_mesh([0x3f000080, 0x3eff0000, 0x3f7f807f], 28, &[(77, vec![0; 4])]), SourceBuild::V069d).is_err());
    }

    #[test]
    fn a_regular_grid_keeps_every_second_line_and_its_winding() {
        // 5 x 5 grid, two triangles per cell, x-major rows.
        let mut b = Vec::new();
        b.extend(3u32.to_le_bytes());
        b.extend((4 + 25 * 28u32).to_le_bytes());
        b.extend(25u32.to_le_bytes());
        for z in 0..5 {
            for x in 0..5 {
                for v in [x as f32, (x * z) as f32 * 0.1, z as f32] {
                    b.extend(v.to_le_bytes());
                }
                b.extend([0u8; 16]);
            }
        }
        let mut idx = Vec::new();
        for z in 0..4u16 {
            for x in 0..4u16 {
                let (a, bb, c, d) = (z * 5 + x, z * 5 + x + 1, (z + 1) * 5 + x + 1, (z + 1) * 5 + x);
                idx.extend([a, c, bb, a, d, c]);
            }
        }
        b.extend(4u32.to_le_bytes());
        b.extend((4 + idx.len() as u32 * 2).to_le_bytes());
        b.extend((idx.len() as u32).to_le_bytes());
        for i in &idx {
            b.extend(i.to_le_bytes());
        }
        let out = decimate_grid(&b).unwrap().unwrap();
        assert_eq!(u32::from_le_bytes(out[8..12].try_into().unwrap()), 9, "3 x 3 vertices");
        let at = 8 + u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(out[at + 8..at + 12].try_into().unwrap()), 8 * 3, "eight triangles");
        // Corners keep their exact heights (x * z * 0.1 at (4, 4) = 1.6).
        let last = 12 + 8 * 28;
        assert_eq!(f32::from_le_bytes(out[last + 4..last + 8].try_into().unwrap()), 1.6);
        // Same winding as the source (a, c, b): negative XZ cross product.
        let p = |i: usize| [f32::from_le_bytes(out[12 + i * 28..16 + i * 28].try_into().unwrap()), f32::from_le_bytes(out[20 + i * 28..24 + i * 28].try_into().unwrap())];
        let t: Vec<usize> = (0..3).map(|k| u16::from_le_bytes([out[at + 12 + 2 * k], out[at + 13 + 2 * k]]) as usize).collect();
        let (a, bb, c) = (p(t[0]), p(t[1]), p(t[2]));
        assert!((bb[0] - a[0]) * (c[1] - a[1]) - (bb[1] - a[1]) * (c[0] - a[0]) < 0.0);
        // A mesh that is not a grid is left alone.
        assert!(decimate_grid(&static_mesh([0x3f000080, 0x3eff0000, 0x3f7f807f], 28, &[])).unwrap().is_none());
    }

    #[test]
    fn baked_instances_follow_the_collision_transform_convention() {
        // One vertex at (1, 0, 0) with normal +X, one triangle (0, 0, 0).
        let mut b = Vec::new();
        b.extend(3u32.to_le_bytes());
        b.extend((4 + 28u32).to_le_bytes());
        b.extend(1u32.to_le_bytes());
        for v in [1.0f32, 0.0, 0.0] {
            b.extend(v.to_le_bytes());
        }
        b.extend(pack_basis([1.0, 0.0, 0.0], 0x7f).to_le_bytes());
        b.extend(pack_basis([0.0, 0.0, 1.0], 0xff).to_le_bytes());
        b.extend(pack_basis([0.0, 1.0, 0.0], 0xff).to_le_bytes());
        b.extend([0u8; 4]);
        b.extend(4u32.to_le_bytes());
        b.extend(10u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0u8; 6]);
        let quarter = std::f32::consts::FRAC_PI_2;
        let placements = [
            Placement { position: [10.0, 0.0, 0.0], rotation: [0.0; 3], scale: [2.0, 1.0, 1.0] },
            Placement { position: [0.0, 5.0, 0.0], rotation: [0.0, quarter, 0.0], scale: [1.0; 3] },
        ];
        let (out, lo, hi) = bake_instances(&b, &placements).unwrap();
        let position = |k: usize| -> [f32; 3] { [0, 4, 8].map(|o| f32::from_le_bytes(out[12 + k * 28 + o..16 + k * 28 + o].try_into().unwrap())) };
        assert_eq!(position(0), [12.0, 0.0, 0.0], "scale then translate");
        // Row-vector rotation about Y by +90 degrees: x -> (cos, 0, sin) row of R = (0, 0, 1).
        let p1 = position(1);
        assert!((p1[0]).abs() < 1e-6 && (p1[1] - 5.0).abs() < 1e-6 && (p1[2] - 1.0).abs() < 1e-6, "{p1:?}");
        let n1 = unpack_basis(u32::from_le_bytes(out[12 + 28 + 12..12 + 28 + 16].try_into().unwrap()));
        assert!(n1[2] > 0.98, "normal follows the rotation: {n1:?}");
        assert_eq!(out[12 + 28 + 15], 0x7f, "basis alpha kept");
        assert!(hi[0] >= 12.0 && lo[1] <= 0.0);
        // Second copy's triangle indexes its own vertex.
        let at = 8 + u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
        assert_eq!(&out[at + 12 + 6..at + 12 + 12], &[1, 0, 1, 0, 1, 0]);
    }

    /// `count` vertices along +X at x = 0..count, triangles (i, i+1, i+2).
    fn strip(count: usize, stride: usize) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(3u32.to_le_bytes());
        b.extend(((4 + stride * count) as u32).to_le_bytes());
        b.extend((count as u32).to_le_bytes());
        for i in 0..count {
            for v in [i as f32, 0.0, 0.0] {
                b.extend(v.to_le_bytes());
            }
            b.extend(pack_basis([0.0, 1.0, 0.0], 0x7f).to_le_bytes());
            b.extend(pack_basis([1.0, 0.0, 0.0], 0xff).to_le_bytes());
            b.extend(pack_basis([0.0, 0.0, 1.0], 0xff).to_le_bytes());
            b.extend(vec![0u8; stride - 24]);
        }
        let tris = count - 2;
        b.extend(4u32.to_le_bytes());
        b.extend(((4 + tris * 6) as u32).to_le_bytes());
        b.extend(((tris * 3) as u32).to_le_bytes());
        for t in 0..tris {
            for i in [t, t + 1, t + 2] {
                b.extend((i as u16).to_le_bytes());
            }
        }
        b
    }

    fn mesh_counts(m: &[u8]) -> (usize, Vec<u16>) {
        let u = |o: usize| u32::from_le_bytes(m[o..o + 4].try_into().unwrap()) as usize;
        let at = 8 + u(4);
        (u(8), (0..u(at + 8)).map(|k| u16::from_le_bytes([m[at + 12 + 2 * k], m[at + 13 + 2 * k]])).collect())
    }

    #[test]
    fn concatenated_meshes_rebase_indices_and_split_at_the_16_bit_limit() {
        let merged = concat_meshes(&[strip(4, 28), strip(3, 28)]).unwrap();
        assert_eq!(merged.len(), 1);
        let (count, indices) = mesh_counts(&merged[0].0);
        assert_eq!(count, 7);
        assert_eq!(indices, [0, 1, 2, 1, 2, 3, 4, 5, 6], "second mesh indexes its own vertices");
        assert_eq!((merged[0].1[0], merged[0].2[0]), (0.0, 3.0));
        // 20000 + 15000 vertices exceed a native-sized surface; a stride change starts another.
        let parts = concat_meshes(&[strip(20_000, 28), strip(15_000, 28), strip(3, 32)]).unwrap();
        assert_eq!(parts.iter().map(|p| mesh_counts(&p.0).0).collect::<Vec<_>>(), [20_000, 15_000, 3]);
        assert_eq!(stride(&parts[2].0), Some(32));
        // 900 kB of vertex data at most: 28 000 vertices of stride 32 do not fit with 4 000 more.
        let parts = concat_meshes(&[strip(25_000, 32), strip(4_000, 32)]).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(concat_meshes(&[strip(3, 28), strip(34_000, 28)]).unwrap().len(), 2, "a native-sized mesh stays alone");
        assert!(concat_meshes(&[strip(36_000, 28)]).is_err(), "a mesh above the native maximum is an error");
    }

    #[test]
    fn a_cluster_merges_surfaces_by_material_per_lod_and_lod_less_members_fill_every_level() {
        let at = |x: f32| Placement { position: [x, 0.0, 0.0], rotation: [0.0; 3], scale: [1.0; 3] };
        let with_lods = ClusterMember {
            placement: at(0.0),
            lods: [
                vec![("brick".into(), strip(4, 28)), ("metal".into(), strip(3, 28))],
                vec![("brick".into(), strip(3, 28))],
                vec![],
            ],
        };
        let lod_less = ClusterMember { placement: at(100.0), lods: [vec![("brick".into(), strip(3, 28))], vec![], vec![]] };
        let merged = merge_cluster(&[with_lods, lod_less], true).unwrap();
        let summary: Vec<Vec<(String, usize)>> = merged
            .iter()
            .map(|level| level.iter().map(|(m, mesh, _, _)| (m.clone(), mesh_counts(mesh).0)).collect())
            .collect();
        assert_eq!(summary, [
            vec![("brick".into(), 7), ("metal".into(), 3)],
            vec![("brick".into(), 6)],
            vec![("brick".into(), 6)],
        ], "an empty LOD2 falls back to LOD1, as 0.26 does");
        let (_, _, lo, hi) = &merged[0][0];
        assert_eq!((lo[0], hi[0]), (0.0, 102.0), "members are baked at their placements");
        assert_eq!(merge_cluster(&[ClusterMember { placement: at(0.0), lods: [vec![("a".into(), strip(3, 28))], vec![], vec![]] }], false).unwrap().len(), 1);
    }

    #[test]
    fn translated_copies_share_a_key_whatever_their_triangle_order() {
        let a = strip(5, 28);
        let mut b = a.clone();
        // Move every vertex by (25, 0, 0) and reverse the triangle order.
        for k in 0..5 {
            let o = 12 + 28 * k;
            let x = f32::from_le_bytes(b[o..o + 4].try_into().unwrap()) + 25.0;
            b[o..o + 4].copy_from_slice(&x.to_le_bytes());
        }
        let at = 8 + u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize + 12;
        let tris: Vec<[u8; 6]> = b[at..at + 18].chunks(6).map(|c| c.try_into().unwrap()).rev().collect();
        b[at..at + 18].copy_from_slice(&tris.concat());
        let (ka, oa) = translation_key(&[("s".into(), a.clone())]).unwrap();
        let (kb, ob) = translation_key(&[("s".into(), b)]).unwrap();
        assert_eq!(ka, kb);
        assert_eq!(ob[0] - oa[0], 25.0);
        let mut c = a;
        c[12 + 28 + 24] ^= 1; // a different UV
        assert_ne!(translation_key(&[("s".into(), c)]).unwrap().0, ka);
    }

    #[test]
    fn halving_drops_the_top_mip_and_keeps_the_trailer() {
        let mut dds = vec![0u8; 128];
        dds[..4].copy_from_slice(b"DDS ");
        dds[12..16].copy_from_slice(&8u32.to_le_bytes());
        dds[16..20].copy_from_slice(&8u32.to_le_bytes());
        dds[28..32].copy_from_slice(&2u32.to_le_bytes());
        dds[84..88].copy_from_slice(b"DXT1");
        dds.extend([1u8; 32]); // 8x8: 4 blocks
        dds.extend([2u8; 8]); // 4x4: 1 block
        dds.push(9);
        let half = drop_top_mip(&dds).unwrap();
        assert_eq!(&half[12..16], &4u32.to_le_bytes());
        assert_eq!(&half[28..32], &1u32.to_le_bytes());
        assert_eq!(&half[128..], &[2, 2, 2, 2, 2, 2, 2, 2, 9]);
        assert_eq!(&half[20..24], &9u32.to_le_bytes(), "pitch: every byte after the header");
    }

    #[test]
    fn dds_headers_take_the_native_flags_and_pitch() {
        let mut dds = vec![0u8; 128];
        dds[..4].copy_from_slice(b"DDS ");
        dds[8..12].copy_from_slice(&0xA1007u32.to_le_bytes());
        dds[12..16].copy_from_slice(&8u32.to_le_bytes());
        dds[16..20].copy_from_slice(&8u32.to_le_bytes());
        dds[20..24].copy_from_slice(&32u32.to_le_bytes()); // top mip only
        dds[28..32].copy_from_slice(&2u32.to_le_bytes());
        dds[84..88].copy_from_slice(b"DXT1");
        dds.extend([0u8; 40]);
        dds.push(1);
        canonical_dds(&mut dds).unwrap();
        assert_eq!(&dds[8..12], &0xA100Fu32.to_le_bytes());
        assert_eq!(&dds[20..24], &41u32.to_le_bytes());
        dds.pop();
        assert!(canonical_dds(&mut dds).is_err(), "a chain without the colour-space byte is refused");
    }

    /// An 8x8 DXT1 texture, each of its four blocks one flat 565 colour.
    fn flat_dxt1(colours: [u16; 4]) -> Vec<u8> {
        let mut dds = vec![0u8; 128];
        dds[..4].copy_from_slice(b"DDS ");
        dds[12..16].copy_from_slice(&8u32.to_le_bytes());
        dds[16..20].copy_from_slice(&8u32.to_le_bytes());
        dds[28..32].copy_from_slice(&1u32.to_le_bytes());
        dds[84..88].copy_from_slice(b"DXT1");
        for c in colours {
            dds.extend(c.to_le_bytes());
            dds.extend(c.to_le_bytes());
            dds.extend([0u8; 4]);
        }
        dds
    }

    #[test]
    fn native_textures_are_reused_only_for_the_same_image() {
        let grey = 0x8410; // (16, 32, 16): 132, 130, 132
        let base = flat_dxt1([grey; 4]);
        assert!(native_same_image(&base, &base).unwrap());
        // One step of green in one block: a re-encode's difference.
        assert!(native_same_image(&flat_dxt1([grey, grey, grey, grey + 0x20]), &base).unwrap());
        // A block repainted: an edit, though the average moves little.
        assert!(!native_same_image(&flat_dxt1([grey, grey, grey, 0xffff]), &base).unwrap());
        // The whole image a few levels brighter: a retouch.
        assert!(!native_same_image(&flat_dxt1([grey + 0x0841; 4]), &base).unwrap());
        // Another size is never the same file.
        let mut wide = flat_dxt1([grey; 4]);
        wide[16..20].copy_from_slice(&16u32.to_le_bytes());
        wide.extend(flat_dxt1([grey; 4])[128..].to_vec());
        assert!(!native_same_image(&wide, &base).unwrap());
    }

    #[test]
    fn terrain_layer_weights_paint_later_layers_over_earlier_ones() {
        assert_eq!(layer_weights([0, 0, 0, 0]), [1.0, 0.0, 0.0, 0.0, 0.0]);
        let w = layer_weights([255, 0, 0, 255]);
        assert_eq!(w[4], 1.0);
        assert_eq!(w[1], 0.0);
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-6);
    }

    fn material(stage_fields: Vec<(&str, ConfigValue)>, base: &str) -> ConfigValue {
        let effect: Vec<(&str, ConfigValue)> = stage_fields
            .into_iter()
            .map(|(k, v)| (k, named(vec![("value", v), ("is_model_parameter", ConfigValue::Boolean(true))])))
            .collect();
        named(vec![(
            "material",
            named(vec![
                ("instance", named(vec![("base_material", ConfigValue::String(base.into()))])),
                ("common", named(vec![("stages", named(vec![("g_stage", ConfigValue::Integer(1))]))])),
                ("g_stage", named(vec![("effect", named(effect))])),
            ]),
        )])
    }

    fn template(switches: &[(&str, bool)]) -> ConfigValue {
        let mut effect = vec![
            ("effect_id", ConfigValue::String("g_stage_default".into())),
            ("texture_diffuse", ConfigValue::String("native/d".into())),
            ("texture_normal", ConfigValue::String("native/n".into())),
            ("texture_roughness", ConfigValue::String("native/s".into())),
            ("constant_roughness_min", ConfigValue::Integer(0)),
            ("constant_roughness_max", ConfigValue::Integer(1)),
            ("texture_fresnel", ConfigValue::String("native/f".into())),
            ("constant_fresnel_min", ConfigValue::Float(0.04)),
            ("constant_fresnel_max", ConfigValue::Integer(1)),
            ("alpha_ref", ConfigValue::Float(0.25)),
        ];
        for (k, v) in switches {
            effect.push((k, ConfigValue::Boolean(*v)));
        }
        material(effect, "dielectric")
    }

    #[test]
    fn converted_material_keeps_template_switches_and_takes_donor_maps() {
        let donor = material(
            vec![
                ("effect_id", ConfigValue::String("g_stage_default".into())),
                ("t_albedo", ConfigValue::String("tiled/a".into())),
                ("use_t_albedo", ConfigValue::Boolean(true)),
                ("t_normal", ConfigValue::String("tiled/a_nmap".into())),
                ("use_t_normal", ConfigValue::Boolean(true)),
                ("t_smoothness", ConfigValue::String("tiled/a_smap".into())),
                ("use_t_smoothness", ConfigValue::Boolean(true)),
                ("max_smoothness", ConfigValue::Integer(1)),
                ("use_t_metalness", ConfigValue::Boolean(true)),
            ],
            "complex",
        );
        let templates = BTreeMap::from([(
            "opaque".to_owned(),
            ("tiled/concrete/concrete_01".to_owned(), template(&[("use_nmap", true), ("use_troughness", true)])),
        )]);
        let c = convert_material(&donor, Usage::default(), &templates, Gloss::Scaled(0.2), "editor/default_nmap").unwrap();
        assert_eq!(c.category, Category::Opaque);
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(text(e, "texture_diffuse"), Some("tiled/a"));
        assert_eq!(text(e, "texture_normal"), Some("tiled/a_nmap"));
        assert_eq!(text(e, "texture_roughness"), Some("tiled/a_smap"));
        assert_eq!(number(e, "constant_roughness_max"), Some(0.2));
        assert!(flag(e, "use_troughness") && flag(e, "use_nmap"));
        // A template with no gloss map would draw the donor's unused
        // constant: the build stops and names the template to declare.
        let flat = BTreeMap::from([("opaque".to_owned(), ("flora/roots_tile".to_owned(), template(&[("use_nmap", true), ("use_troughness", false)])))]);
        let error = convert_material(&donor, Usage::default(), &flat, Gloss::Smoothness, "editor/default_nmap").err().unwrap();
        assert!(format!("{error:#}").contains("use_troughness"), "{error:#}");
        // The switch without a map is no metal surface.
        assert!(c.metal.is_none());
        // 0.69d's own rule: the smoothness range by the two builds' alpha.
        let c = convert_material(&donor, Usage::default(), &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        let (offset, slope) = crate::survarium_026::surface::gloss_line();
        assert_eq!((number(e, "constant_roughness_min"), number(e, "constant_roughness_max")), (Some(offset), Some(offset + slope)));
        // With a metalness map the `opaque_metal` template is taken and the
        // build is told which maps to make its diffuse and Fresnel from.
        let mut donor = donor;
        donor.set_path("material.g_stage.effect.t_metalness", ConfigValue::String("tiled/a_fmap".into())).unwrap();
        let mut templates = templates;
        templates.insert(
            "opaque_metal".to_owned(),
            ("props/box/props_boxes_metal".to_owned(), template(&[("use_nmap", true), ("use_troughness", true), ("use_tfresnel", true)])),
        );
        let c = convert_material(&donor, Usage::default(), &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(c.template, "props/box/props_boxes_metal");
        assert_eq!(c.metal, Some(MetalSource { albedo: "tiled/a".into(), metalness: Metalness::Map("tiled/a_fmap".into()), colour: [1.0; 3] }));
    }

    #[test]
    fn vertex_colour_meshes_and_alpha_select_their_categories() {
        let base = |alpha: bool, two: bool| {
            material(
                vec![
                    ("effect_id", ConfigValue::String("g_stage_default".into())),
                    ("t_albedo", ConfigValue::String("a".into())),
                    ("use_alpha_test", ConfigValue::Boolean(alpha)),
                    ("two_sided", ConfigValue::Boolean(two)),
                ],
                "dielectric",
            )
        };
        let vc = Usage { vertex_colour: true, vegetation: false };
        assert_eq!(categorize(&base(false, false), vc).unwrap(), Category::VertexColour { two_sided: false });
        assert_eq!(categorize(&base(false, true), vc).unwrap(), Category::VertexColour { two_sided: true });
        // Alpha-tested without a blend: the base texture's alpha alone.
        assert_eq!(categorize(&base(true, true), vc).unwrap(), Category::AlphaTestTwoSided);
        assert_eq!(categorize(&base(true, true), Usage::default()).unwrap(), Category::AlphaTestTwoSided);
        assert_eq!(categorize(&base(false, true), Usage::default()).unwrap(), Category::OpaqueTwoSided);
        assert_eq!(categorize(&base(true, true), Usage { vertex_colour: false, vegetation: true }).unwrap(), Category::Grass);
        // A blend keeps two-sidedness, and gates an alpha test (0.69d's
        // stucco over laths: the blended-in plaster closes the gaps).
        let blending = |alpha: bool, two: bool| {
            let mut m = base(alpha, two);
            for (k, v) in [
                ("texture_vertex_blended_diffuse", ConfigValue::String("b".into())),
                ("use_vertex_blended_normal", ConfigValue::Boolean(true)),
            ] {
                m.set_path(&format!("material.g_stage.effect.{k}"), named(vec![("value", v)])).unwrap();
            }
            m
        };
        assert_eq!(categorize(&blending(false, false), vc).unwrap(), Category::VertexBlend { two_sided: false, alpha_test: false });
        assert_eq!(categorize(&blending(false, true), vc).unwrap(), Category::VertexBlend { two_sided: true, alpha_test: false });
        assert_eq!(categorize(&blending(true, true), vc).unwrap(), Category::VertexBlend { two_sided: true, alpha_test: true });
        assert_eq!(categorize(&blending(true, true), Usage::default()).unwrap(), Category::AlphaTestTwoSided);
        // Technique 2 with a tiled mask and no second layer (the terrain
        // overlays `terrain_tiled/*_vc`): a blend, cut by the masked weight.
        let cut = |alpha: bool| {
            let mut m = base(alpha, false);
            for (k, v) in [("vertex_blend_technique", ConfigValue::Integer(2)), ("use_tiled_vertex_blended_mask", ConfigValue::Boolean(true))] {
                m.set_path(&format!("material.g_stage.effect.{k}"), named(vec![("value", v)])).unwrap();
            }
            m
        };
        assert_eq!(categorize(&cut(false), vc).unwrap(), Category::VertexBlend { two_sided: false, alpha_test: false });
        assert_eq!(categorize(&cut(true), vc).unwrap(), Category::VertexBlend { two_sided: false, alpha_test: true });
    }

    #[test]
    fn a_blend_takes_the_donors_numbers_where_it_draws_the_same_technique() {
        let donor = |mask: bool| {
            material(
                vec![
                    ("effect_id", ConfigValue::String("g_stage_default".into())),
                    ("t_albedo", ConfigValue::String("tiled/a".into())),
                    ("texture_vertex_blended_diffuse", ConfigValue::String("tiled/b".into())),
                    ("use_vertex_blended_normal", ConfigValue::Boolean(true)),
                    ("vertex_blend_technique", ConfigValue::Integer(1)),
                    ("use_tiled_vertex_blended_mask", ConfigValue::Boolean(mask)),
                    ("constant_vertex_blended_strength", ConfigValue::Integer(2)),
                    ("constant_vertex_blended_falloff", ConfigValue::Integer(4)),
                    ("constant_vertex_blended_textures_tile", ConfigValue::Integer(3)),
                    ("constant_tiled_mask_uv_scale", ConfigValue::Float(1.5)),
                ],
                "dielectric",
            )
        };
        let mut t = template(&[("use_vertex_blended_textures", true), ("use_tiled_vertex_blended_mask", true)]);
        for (k, v) in [
            ("texture_vertex_blended_diffuse", ConfigValue::String("native/b".into())),
            ("vertex_blend_technique", ConfigValue::Integer(1)),
            ("constant_vertex_blended_strength", ConfigValue::Integer(4)),
            ("constant_vertex_blended_falloff", ConfigValue::Integer(15)),
            ("constant_vertex_blended_textures_tile", ConfigValue::Integer(1)),
            ("constant_tiled_mask_uv_scale", ConfigValue::Integer(2)),
        ] {
            t.set_path(&format!("material.g_stage.effect.{k}"), named(vec![("value", v)])).unwrap();
        }
        t.set_path("material.g_stage.with_static_vertex_color_meshes", ConfigValue::Boolean(true)).unwrap();
        let templates = BTreeMap::from([("vertex_blend".to_owned(), ("tiled/x_vc".to_owned(), t))]);
        let vc = Usage { vertex_colour: true, vegetation: false };
        let c = convert_material(&donor(true), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(value_of(e, "constant_vertex_blended_strength"), Some(&ConfigValue::Integer(2)));
        assert_eq!(value_of(e, "constant_vertex_blended_falloff"), Some(&ConfigValue::Integer(4)));
        assert_eq!(value_of(e, "constant_vertex_blended_textures_tile"), Some(&ConfigValue::Integer(3)));
        assert_eq!(value_of(e, "constant_tiled_mask_uv_scale"), Some(&ConfigValue::Float(1.5)));
        // Without the donor's mask the template's formula is another one: its numbers stay.
        let c = convert_material(&donor(false), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(value_of(e, "constant_vertex_blended_strength"), Some(&ConfigValue::Integer(4)));
        assert!(c.notes.iter().any(|n| n.contains("blend constants are kept")));
        // A manifest's template for that switch draws it, with the donor's numbers.
        let mut unmasked = templates["vertex_blend"].1.clone();
        unmasked.set_path("material.g_stage.effect.use_tiled_vertex_blended_mask", named(vec![("value", ConfigValue::Boolean(false))])).unwrap();
        let mut templates = templates;
        templates.insert("vertex_blend_technique1".to_owned(), ("tiled/y_vc".to_owned(), unmasked));
        let c = convert_material(&donor(false), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(c.template, "tiled/y_vc");
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(value_of(e, "constant_vertex_blended_strength"), Some(&ConfigValue::Integer(2)));
        assert!(!c.notes.iter().any(|n| n.contains("blend constants are kept")), "{:?}", c.notes);
        // The masked donor keeps the category's template.
        assert_eq!(convert_material(&donor(true), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap().template, "tiled/x_vc");
    }

    #[test]
    fn a_blend_with_a_second_layer_normal_map_takes_a_template_that_draws_it() {
        let donor = material(
            vec![
                ("effect_id", ConfigValue::String("g_stage_default".into())),
                ("t_albedo", ConfigValue::String("tiled/floor/pol".into())),
                ("texture_vertex_blended_diffuse", ConfigValue::String("tiled/trash/trash_dirt".into())),
                ("texture_vertex_blended_normal", ConfigValue::String("tiled/trash/trash_dirt_nmap".into())),
                ("use_vertex_blended_normal", ConfigValue::Boolean(true)),
                ("vertex_blend_technique", ConfigValue::Integer(1)),
                ("use_tiled_vertex_blended_mask", ConfigValue::Boolean(true)),
            ],
            "dielectric",
        );
        let mut t = template(&[("use_vertex_blended_textures", true), ("use_tiled_vertex_blended_mask", true), ("use_vertex_blended_normal", false)]);
        for (k, v) in [("texture_vertex_blended_diffuse", ConfigValue::String("native/b".into())), ("texture_vertex_blended_normal", ConfigValue::String(String::new())), ("vertex_blend_technique", ConfigValue::Integer(1))] {
            t.set_path(&format!("material.g_stage.effect.{k}"), named(vec![("value", v)])).unwrap();
        }
        t.set_path("material.g_stage.with_static_vertex_color_meshes", ConfigValue::Boolean(true)).unwrap();
        let mut templates = BTreeMap::from([("vertex_blend".to_owned(), ("tiled/x_vc".to_owned(), t.clone()))]);
        let vc = Usage { vertex_colour: true, vegetation: false };
        // Without a template that draws one, the base's normal map lies under the second layer: noted.
        let c = convert_material(&donor, vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(c.template, "tiled/x_vc");
        assert!(c.notes.iter().any(|n| n.contains("vertex_blend_technique1_tiled_mask_normal")), "{:?}", c.notes);
        // The manifest's template of that switch draws the donor's second-layer normal map.
        let mut drawing = t;
        drawing.set_path("material.g_stage.effect.use_vertex_blended_normal", named(vec![("value", ConfigValue::Boolean(true))])).unwrap();
        templates.insert("vertex_blend_technique1_tiled_mask_normal".to_owned(), ("tiled/n_vc".to_owned(), drawing));
        let c = convert_material(&donor, vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(c.template, "tiled/n_vc");
        assert!(!c.notes.iter().any(|n| n.contains("second-layer normal")), "{:?}", c.notes);
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(text(e, "texture_vertex_blended_normal"), Some("tiled/trash/trash_dirt_nmap"));
    }

    #[test]
    fn a_blend_cut_by_its_second_layer_selects_0_69d_cut_by_its_own_flags() {
        let donor = |mask: bool, base_opaque: bool, technique: i32| {
            material(
                vec![
                    ("effect_id", ConfigValue::String("g_stage_default".into())),
                    ("t_albedo", ConfigValue::String("tiled/wall/paper".into())),
                    ("texture_vertex_blended_diffuse", ConfigValue::String("tiled/stucco/lath".into())),
                    ("use_vertex_blended_normal", ConfigValue::Boolean(true)),
                    ("use_alpha_test", ConfigValue::Boolean(true)),
                    ("alpha_test_consider_vertex_blend", ConfigValue::Boolean(true)),
                    ("consider_albedo_opaque", ConfigValue::Boolean(base_opaque)),
                    ("consider_blended_albedo_opaque", ConfigValue::Boolean(false)),
                    ("vertex_blend_technique", ConfigValue::Integer(technique)),
                    ("use_tiled_vertex_blended_mask", ConfigValue::Boolean(mask)),
                    ("constant_vertex_blended_strength", ConfigValue::Integer(3)),
                    ("constant_vertex_blended_textures_tile", ConfigValue::Integer(3)),
                ],
                "dielectric",
            )
        };
        let mut t = template(&[("use_vertex_blended_textures", true), ("use_tiled_vertex_blended_mask", true), ("use_alpha_test", true), ("alpha_test_consider_vertex_blend", true)]);
        for (k, v) in [
            ("texture_vertex_blended_diffuse", ConfigValue::String("native/b".into())),
            ("vertex_blend_technique", ConfigValue::Integer(1)),
            ("constant_vertex_blended_strength", ConfigValue::Integer(4)),
            ("constant_vertex_blended_textures_tile", ConfigValue::Integer(1)),
        ] {
            t.set_path(&format!("material.g_stage.effect.{k}"), named(vec![("value", v)])).unwrap();
        }
        t.set_path("material.g_stage.with_static_vertex_color_meshes", ConfigValue::Boolean(true)).unwrap();
        let templates = BTreeMap::from([("vertex_blend_alpha_test".to_owned(), ("tiled/x_vc".to_owned(), t))]);
        let vc = Usage { vertex_colour: true, vegetation: false };
        let strength = |c: &ConvertedMaterial| value_of(c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap(), "constant_vertex_blended_strength").cloned();
        // The lath under the wallpaper: no mask, base opaque.
        let c = convert_material(&donor(false, true, 1), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(strength(&c), Some(ConfigValue::Integer(BLEND_CUT_LINEAR)));
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(value_of(e, "constant_vertex_blended_textures_tile"), Some(&ConfigValue::Integer(3)));
        // Masked, neither layer opaque: the donor's strength rides in the selector.
        let c = convert_material(&donor(true, false, 1), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert_eq!(strength(&c), Some(ConfigValue::Integer(-(33_554_432 + 3 * 131_072))));
        // Another technique that cuts by the second layer: left as 0.26g cuts it, noted.
        let c = convert_material(&donor(true, false, 0), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert!(c.notes.iter().any(|n| n.contains("not converted")), "{:?}", c.notes);
        // Technique 2 draws no second layer in either build, so neither cuts by
        // it: nothing to select, nothing noted.
        let c = convert_material(&donor(true, false, 2), vc, &templates, Gloss::Smoothness, "editor/default_nmap").unwrap();
        assert!(!c.notes.iter().any(|n| n.contains("second layer's alpha")), "{:?}", c.notes);
        assert_eq!(blend_cut_masked(0.5), Some(-(33_554_432 + 65_536)));
    }

    #[test]
    fn vertex_colour_categories_without_their_template_fall_back_with_a_note() {
        let donor = material(
            vec![
                ("effect_id", ConfigValue::String("g_stage_default".into())),
                ("t_albedo", ConfigValue::String("tiled/a".into())),
                ("use_alpha_test", ConfigValue::Boolean(true)),
                ("two_sided", ConfigValue::Boolean(true)),
                ("texture_vertex_blended_diffuse", ConfigValue::String("tiled/b".into())),
                ("use_vertex_blended_normal", ConfigValue::Boolean(true)),
            ],
            "dielectric",
        );
        let vc_template = |path: &str| {
            let mut t = template(&[("use_alpha_test", true)]);
            t.set_path("material.g_stage.effect.texture_vertex_blended_diffuse", named(vec![("value", ConfigValue::String("native/b".into()))]))
                .unwrap();
            t.set_path("material.g_stage.with_static_vertex_color_meshes", ConfigValue::Boolean(true)).unwrap();
            (path.to_owned(), t)
        };
        let vc = Usage { vertex_colour: true, vegetation: false };
        let mut templates = BTreeMap::from([("alpha_test_two_sided_vc".to_owned(), vc_template("tiled/window/window_brokengl_vc"))]);
        let c = convert_material(&donor, vc, &templates, Gloss::Scaled(0.2), "editor/default_nmap").unwrap();
        assert_eq!(c.category, Category::AlphaTestTwoSided);
        assert!(c.notes.iter().any(|n| n.contains("vertex_blend_alpha_test_two_sided")));
        templates.insert("vertex_blend_alpha_test_two_sided".to_owned(), vc_template("tiled/stucco/stucco_wood_stucco_04_vc"));
        let c = convert_material(&donor, vc, &templates, Gloss::Scaled(0.2), "editor/default_nmap").unwrap();
        assert_eq!(c.category, Category::VertexBlend { two_sided: true, alpha_test: true });
        assert_eq!(c.template, "tiled/stucco/stucco_wood_stucco_04_vc");
        let e = c.root.named("material").unwrap().named("g_stage").unwrap().named("effect").unwrap();
        assert_eq!(text(e, "texture_vertex_blended_diffuse"), Some("tiled/b"));
        assert!(c.notes.is_empty() || !c.notes.iter().any(|n| n.contains("names no")));
    }

    #[test]
    fn neutral_resupply_becomes_one_zone_per_team_and_spawns_follow_the_folder() {
        let obj = |fields: Vec<(&str, ConfigValue)>| named(fields);
        let tf = |p: [f32; 3]| vec![("position", ConfigValue::Float3(p)), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3([1.0; 3]))];
        let with = |mut base: Vec<(&'static str, ConfigValue)>, more: Vec<(&'static str, ConfigValue)>| { base.extend(more); obj(base) };
        let template = obj(vec![
            ("project_name", ConfigValue::String("level_03".into())),
            ("levelmap_min", ConfigValue::Float3([1.0; 3])),
            ("victory_item_spawn_points", obj(vec![])),
            ("temporary_render_visuals", obj(vec![])),
            ("client_objects", ConfigValue::Indexed(vec![
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("environment".into())), ("properties", obj(vec![("sun_angle", ConfigValue::Float(1.0)), ("sun_position_azimut", ConfigValue::Float(2.0))]))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("environment_probe".into())), ("geometry", ConfigValue::Integer(0)), ("radius", ConfigValue::Float(600.0)), ("texture", ConfigValue::String("environment_probes/level_03/global".into()))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("ambient_light".into())), ("color", ConfigValue::Integer(0)), ("intensity", ConfigValue::Integer(1))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("decal".into()))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("light".into())), ("light_type", ConfigValue::Integer(1)), ("intensity", ConfigValue::Float(1.0))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("resupply_zone".into())), ("team", ConfigValue::Integer(0)), ("resupply_time_in_ms", ConfigValue::Integer(1))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("collision_geometry".into())), ("meshes", ConfigValue::Indexed(vec![obj(vec![("type", ConfigValue::Integer(1)), ("position", ConfigValue::Float3([0.0; 3])), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3([1.0; 3]))])]))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("vegetation".into())), ("layers", ConfigValue::Indexed(vec![obj(vec![
                    ("name", ConfigValue::String("a_high".into())), ("wind_factor", ConfigValue::Integer(1)), ("model_def", ConfigValue::Indexed(vec![obj(vec![("name", ConfigValue::String("level/03/flora/a".into()))])])),
                ])]))]),
            ])),
            ("server_objects", obj(vec![("respawn_points", ConfigValue::Indexed(vec![with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("respawn_point".into())), ("team", ConfigValue::Integer(0)), ("invulnerability_time", ConfigValue::Integer(6))])]))])),
        ]);
        let spawn = |team: i32, folder: &str, x: f32| with(tf([x, 0.0, 0.0]), vec![("game_object_type", ConfigValue::String("respawn_point".into())), ("team", ConfigValue::Integer(team)), ("full_name", ConfigValue::String(format!("{folder}/respawn_point({x})")))]);
        let donor = obj(vec![
            ("render_visuals", ConfigValue::Indexed(vec![])),
            ("collision_objects", ConfigValue::Indexed(vec![])),
            ("client_objects", ConfigValue::Indexed(vec![
                with(tf([5.0, 0.0, 5.0]), vec![("game_object_type", ConfigValue::String("resupply_zone".into())), ("team", ConfigValue::Integer(2)), ("full_name", ConfigValue::String("logic/resupply/a/resupply_zone".into())),
                    ("collision_geometries", obj(vec![("<g>", obj(vec![("resolved_path", ConfigValue::String("logic/resupply/a/resupply_collision".into()))]))]))]),
                with(tf([5.0, 0.0, 5.0]), vec![("game_object_type", ConfigValue::String("collision_geometry".into())), ("full_name", ConfigValue::String("logic/resupply/a/resupply_collision".into())),
                    ("meshes", ConfigValue::Indexed(vec![obj(vec![("type", ConfigValue::Integer(1)), ("position", ConfigValue::Float3([0.0; 3])), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3([2.0; 3]))])]))]),
                with(tf([9.0; 3]), vec![("game_object_type", ConfigValue::String("winner_point".into()))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("vegetation".into())), ("full_name", ConfigValue::String("env/vegetation".into())), ("layers", ConfigValue::Indexed(vec![obj(vec![
                    ("name", ConfigValue::String("green".into())), ("filename", ConfigValue::String("vegetation/green.veg".into())),
                    ("model_def", ConfigValue::Indexed(vec![obj(vec![("name", ConfigValue::String("flora/v2/grass".into()))])])),
                ])]))]),
            ])),
            ("server_objects", obj(vec![
                ("logic_objects", ConfigValue::Indexed(vec![obj(vec![("game_object_type", ConfigValue::String("environment".into())), ("sun_elevation", ConfigValue::Integer(35)), ("sun_azimuth", ConfigValue::Integer(20))])])),
                ("respawn_points", ConfigValue::Indexed(vec![spawn(0, "logic/modes/tdm/spawns/team1", 1.0), spawn(1, "logic/modes/tdm/spawns/team2", 2.0), spawn(0, "logic/modes/br/spawns", 3.0)])),
            ])),
        ]);
        let spec = MapSpec {
            id: 205, level: "level_11".into(), donor_project: "p".into(), template_project: "t".into(), template_mode: "m".into(),
            output_project: "v069d_level_11/day_4".into(), mode_name: "x.options".into(), global_probe_position: Some([0.0; 3]),
            global_probe_radius: Some(300.0), spawn_folder: "logic/modes/tdm/spawns/".into(),
            probes: MapProbes::Native { classes: Vec::new(), matte_water: None, ambient_lights: false }, environment: BTreeMap::new(),
            donor_mode: "d".into(), loading_screen_id: None, level_id: None, map_name: None,
            native_objects: None, modes: Vec::new(), published_patches: Vec::new(),
        };
        let scene = convert_scene(&donor, &template, &Port::Map(spec.clone()), true, &BTreeMap::new(), None).unwrap();
        let objects = array(scene.project.named("client_objects").unwrap()).unwrap();
        let zones: Vec<_> = objects.iter().filter(|o| kind(o) == "resupply_zone").collect();
        assert_eq!(zones.iter().map(|z| integer(z, "team").unwrap()).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(objects.iter().filter(|o| kind(o) == "collision_geometry").count(), 1);
        assert!(!objects.iter().any(|o| kind(o) == "winner_point"));
        let env = objects.iter().find(|o| kind(o) == "environment").unwrap();
        assert_eq!(real(env.named("properties").unwrap(), "sun_angle"), Some(35.0));
        let spawns = array(scene.project.named("server_objects").unwrap().named("respawn_points").unwrap()).unwrap();
        assert_eq!(spawns.len(), 2, "only the TDM folder");
        assert_eq!(integer(&spawns[0], "invulnerability_time"), Some(6), "native rule kept where the donor has none");
        assert_eq!(float3(&spawns[1], "position").unwrap(), [2.0, 0.0, 0.0]);
        let veg = objects.iter().find(|o| kind(o) == "vegetation").unwrap();
        let layer = &array(veg.named("layers").unwrap()).unwrap()[0];
        assert_eq!(integer(layer, "wind_factor"), Some(1), "native layer keys the donor lacks are filled");
        assert_eq!(array(layer.named("model_def").unwrap()).unwrap().len(), 1, "the donor's models, not the template's");
        assert!(scene.vegetation_models.contains("flora/v2/grass"));
        // Native groups present and empty; the HUD key is the donor's; scalars not copied.
        assert_eq!(string(&scene.project, "project_name"), Some("level_11"), "the donor's HUD key");
        assert!(matches!(scene.project.named("victory_item_spawn_points"), Some(ConfigValue::Named(v)) if v.is_empty()));
        assert!(matches!(scene.project.named("temporary_render_visuals"), Some(ConfigValue::Named(v)) if v.is_empty()));
        assert!(scene.project.named("levelmap_min").is_none());

        // The donor's own sound emitters (the playable ones) and a particle
        // 0.26 ships, each on the template's object of its kind.
        let text = |v: &str| ConfigValue::String(v.into());
        let add = |project: &ConfigValue, more: Vec<ConfigValue>| {
            let mut project = project.clone();
            if let Some(ConfigValue::Indexed(objects)) = project.named_mut("client_objects") {
                objects.extend(more);
            }
            project
        };
        let template = add(&template, vec![
            with(tf([0.0; 3]), vec![("game_object_type", text("object_sound")), ("sound_name", text("native/sound")), ("sound_type", ConfigValue::Integer(0)), ("layer", text("default"))]),
            with(tf([0.0; 3]), vec![("game_object_type", text("particle")), ("lib_name", text("native/particle"))]),
        ]);
        let sound = |name: &str, x: f32| with(tf([x, 0.0, 0.0]), vec![("game_object_type", text("object_sound")), ("full_name", text(&format!("sounds/{x}"))), ("sound_name", text(name)), ("sound_type", ConfigValue::Integer(1)), ("resource_id", ConfigValue::Integer(258)), ("fade_in_time", ConfigValue::Integer(0))]);
        let donor = add(&donor, vec![
            sound("scapes/a", 1.0),
            sound("scapes/nowhere", 2.0),
            with(tf([3.0, 0.0, 0.0]), vec![("game_object_type", text("particle")), ("full_name", text("fx/fly")), ("particle_name", text("fx/environment/fly"))]),
            // a composite's flame, written disabled as 0.69d writes every part, and a particle switched off
            with(tf([4.0, 0.0, 0.0]), vec![("game_object_type", text("particle")), ("full_name", text("fire/bonfire/bonfire")), ("particle_name", text("fx/environment/fly")), ("__type", text("subobject")), ("is_enabled", ConfigValue::Boolean(false))]),
            with(tf([5.0, 0.0, 0.0]), vec![("game_object_type", text("particle")), ("full_name", text("fx/off")), ("particle_name", text("fx/environment/fly")), ("is_enabled", ConfigValue::Boolean(false))]),
        ]);
        let particles = BTreeMap::from([("fx/environment/fly".to_owned(), "fx/environment/fly".to_owned())]);
        // The collection the donor's emitters play (258) is supplied; a single of the name would not be.
        let scene = convert_scene(&donor, &template, &Port::Map(spec.clone()), true, &particles, Some(&BTreeSet::from([("scapes/a".to_owned(), SoundForm::Single)]))).unwrap();
        assert!(!array(scene.project.named("client_objects").unwrap()).unwrap().iter().any(|o| kind(o) == "object_sound"), "a single does not stand in for the collection the emitter plays");
        let playable = BTreeSet::from([("scapes/a".to_owned(), SoundForm::Collection)]);
        let scene = convert_scene(&donor, &template, &Port::Map(spec.clone()), true, &particles, Some(&playable)).unwrap();
        let objects = array(scene.project.named("client_objects").unwrap()).unwrap();
        let sounds: Vec<_> = objects.iter().filter(|o| kind(o) == "object_sound").collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!((string(sounds[0], "sound_name"), integer(sounds[0], "sound_type"), string(sounds[0], "layer")), (Some("scapes/a"), Some(1), Some("default")));
        assert_eq!(float3(sounds[0], "position").unwrap(), [1.0, 0.0, 0.0]);
        assert!(sounds[0].named("fade_in_time").is_none(), "only fields 0.26's emitter has");
        assert_eq!(scene.sounds, playable);
        assert!(scene.notes.iter().any(|n| n.contains("object_sound scapes/nowhere")), "{:?}", scene.notes);
        let particles: Vec<_> = objects.iter().filter(|o| kind(o) == "particle").collect();
        assert_eq!(particles.iter().map(|p| float3(p, "position").unwrap()[0]).collect::<Vec<_>>(), [3.0, 4.0], "the composite's flame drawn, the particle switched off not");
        assert_eq!(string(particles[0], "lib_name"), Some("fx/environment/fly"));
        // Without the donor's sounds (a manifest that takes a native map's) none is made.
        let scene = convert_scene(&donor, &template, &Port::Map(spec), true, &BTreeMap::new(), None).unwrap();
        assert!(!array(scene.project.named("client_objects").unwrap()).unwrap().iter().any(|o| matches!(kind(o), "object_sound" | "particle")));
    }

    #[test]
    fn a_0_46c2_mesh_keeps_its_basis_and_loses_its_statistics() {
        // 0.46c2 packs the basis as 0.26 does: bytes z, y, x, alpha.
        let mesh = static_mesh([0x7f80_0080, 0xff7f_8000, 0xffff_807f], 28, &[(110, vec![0; 4]), (113, vec![0; 72])]);
        let out = geometry(&mesh, SourceBuild::V046c2).unwrap();
        assert_eq!(&out[12..8 + 4 + 28], &mesh[12..8 + 4 + 28], "vertices untouched");
        assert_eq!(out.len(), 8 + 4 + 28 + 8 + 10, "vertex and index chunks only");
        assert!(geometry(&static_mesh([0; 3], 28, &[(77, vec![0; 4])]), SourceBuild::V046c2).is_err());
    }

    #[test]
    fn a_0_46c2_material_reads_with_the_0_69d_names() {
        let field = |v: ConfigValue| named(vec![("value", v), ("is_model_parameter", ConfigValue::Boolean(true))]);
        let mut root = named(vec![("material", named(vec![("g_stage", named(vec![("effect", named(vec![
            ("effect_id", ConfigValue::String("g_stage_default".into())),
            ("texture_diffuse", field(ConfigValue::String("tiled/metal/metal_truba".into()))),
            ("texture_normal", field(ConfigValue::String("tiled/metal/metal_truba_nmap".into()))),
            ("use_nmap", field(ConfigValue::Boolean(true))),
            ("texture_roughness", field(ConfigValue::String("tiled/metal/metal_truba_spec".into()))),
            ("use_troughness", field(ConfigValue::Boolean(true))),
            ("constant_roughness_max", field(ConfigValue::Float(0.6))),
        ]))]))]))]);
        vocabulary_046(&mut root);
        let effect = g_stage(&root).unwrap().named("effect").unwrap();
        assert_eq!(text(effect, "t_albedo"), Some("tiled/metal/metal_truba"));
        assert_eq!(text(effect, "t_normal"), Some("tiled/metal/metal_truba_nmap"));
        assert!(flag(effect, "use_t_normal") && flag(effect, "use_t_smoothness"));
        assert_eq!(text(effect, "t_smoothness"), Some("tiled/metal/metal_truba_spec"));
        assert_eq!(number(effect, "max_smoothness"), Some(0.6));
        assert_eq!(text(effect, "texture_diffuse"), Some("tiled/metal/metal_truba"), "0.26 names kept");
    }

    #[test]
    fn surface_folders_and_names_lose_spaces_and_signs() {
        assert_eq!(plain_surface("lod1_material #25"), "lod1_material_25");
        assert_eq!(plain_surface("metal_truba"), "metal_truba");
        assert_eq!(
            plain_render_path("models/x/notebook.model/render/material #25/converted_model"),
            "models/x/notebook.model/render/material_25/converted_model"
        );
        assert_eq!(plain_render_path("models/x/a.model/settings"), "models/x/a.model/settings");
        let mut settings = named(vec![
            ("material_settings", named(vec![("material #25", named(vec![("material_name", ConfigValue::String("m".into()))]))])),
            ("lod_hierrarchy", named(vec![("LOD0", named(vec![("surfaces", ConfigValue::Indexed(vec![ConfigValue::String("material #25".into())]))]))])),
        ]);
        plain_surfaces(&mut settings);
        assert!(settings.named("material_settings").unwrap().named("material_25").is_some());
        assert_eq!(surface_lods(&settings), BTreeMap::from([("material_25".to_owned(), 0)]));
    }

    #[test]
    fn a_0_46c2_lod_table_becomes_a_list() {
        let mut settings = named(vec![("lod_hierrarchy", named(vec![
            ("LOD0", named(vec![("surfaces", named(vec![("bushsg", ConfigValue::String(String::new()))]))])),
            ("LOD1", named(vec![("surfaces", ConfigValue::Indexed(vec![ConfigValue::String("lod1_bushsg".into())]))])),
        ]))]);
        lod_lists(&mut settings);
        assert_eq!(surface_lods(&settings), BTreeMap::from([("bushsg".to_owned(), 0), ("lod1_bushsg".to_owned(), 1)]));
    }

    /// A native lobby project as the converter reads it: one object of each
    /// kind it takes a template from.
    fn lobby_template() -> ConfigValue {
        let obj = |fields: Vec<(&str, ConfigValue)>| named(fields);
        let tf = |p: [f32; 3]| vec![("position", ConfigValue::Float3(p)), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3([1.0; 3]))];
        let with = |mut base: Vec<(&'static str, ConfigValue)>, more: Vec<(&'static str, ConfigValue)>| { base.extend(more); obj(base) };
        obj(vec![
            ("project_name", ConfigValue::String("lobby_scene".into())),
            ("client_objects", ConfigValue::Indexed(vec![
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("environment".into())), ("properties", obj(vec![("sun_angle", ConfigValue::Float(90.0)), ("sun_position_azimut", ConfigValue::Float(1.0))]))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("environment_probe".into())), ("geometry", ConfigValue::Integer(0)), ("radius", ConfigValue::Float(15.3)), ("diffuse_multiplier", ConfigValue::Float(2.6)), ("texture", ConfigValue::String("environment_probes/lobby_scene/probe_day".into()))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("ambient_light".into())), ("color", ConfigValue::Integer(0)), ("intensity", ConfigValue::Integer(1)), ("radius", ConfigValue::Float(3.0))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("decal".into()))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("light".into())), ("light_type", ConfigValue::Integer(1)), ("intensity", ConfigValue::Integer(2))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("vegetation".into())), ("layers", ConfigValue::Indexed(vec![obj(vec![
                    ("name", ConfigValue::String("default".into())), ("wind_factor", ConfigValue::Integer(1)), ("model_def", ConfigValue::Indexed(vec![])),
                ])]))]),
                with(tf([0.988, 0.0, -0.605]), vec![("game_object_type", ConfigValue::String("track".into())), ("cyclic", ConfigValue::Boolean(true))]),
            ])),
        ])
    }

    #[test]
    fn a_lobby_is_a_client_project_with_its_own_vegetation_folder() {
        let obj = |fields: Vec<(&str, ConfigValue)>| named(fields);
        let tf = |p: [f32; 3]| vec![("position", ConfigValue::Float3(p)), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3([1.0; 3]))];
        let with = |mut base: Vec<(&'static str, ConfigValue)>, more: Vec<(&'static str, ConfigValue)>| { base.extend(more); obj(base) };
        let model = |name: &str, p: [f32; 3]| with(tf(p), vec![("model_name", ConfigValue::String(name.into()))]);
        let template = lobby_template();
        let donor = obj(vec![
            ("render_visuals", ConfigValue::Indexed(vec![model("level/lobby/hangar_lobby", [0.0; 3]), model("level/new_year_event/snow_event_level1", [1.0; 3])])),
            ("collision_objects", ConfigValue::Indexed(vec![])),
            ("client_objects", ConfigValue::Indexed(vec![
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("environment".into())), ("sun_elevation", ConfigValue::Integer(55)), ("sun_azimuth", ConfigValue::Integer(150))]),
                with(tf([1.3, 3.0, 3.5]), vec![("game_object_type", ConfigValue::String("environment_probe".into())), ("full_name", ConfigValue::String("environment_and_lights/environment_probe".into())),
                    ("geometry", ConfigValue::Integer(1)), ("radius", ConfigValue::Integer(9)), ("diffuse_multiplier", ConfigValue::Integer(1)),
                    ("texture", ConfigValue::String("environment_probes/lobby_scene/probe_day_default_1".into()))]),
                with(tf([2.0, 2.6, 0.0]), vec![("game_object_type", ConfigValue::String("ambient_light".into())), ("full_name", ConfigValue::String("lights/ambient_light(38)".into())), ("intensity", ConfigValue::Float(1.3)), ("color", ConfigValue::Float3([1.0, 0.5, 0.0]))]),
                with(tf([0.0, 1.8, 0.0]), vec![("game_object_type", ConfigValue::String("light".into())), ("full_name", ConfigValue::String("lights/point_light(6)".into())), ("intensity", ConfigValue::Float(0.8))]),
                with(tf([0.0; 3]), vec![("game_object_type", ConfigValue::String("vegetation".into())), ("full_name", ConfigValue::String("vegetation".into())), ("layers", ConfigValue::Indexed(vec![obj(vec![
                    ("name", ConfigValue::String("green".into())), ("filename", ConfigValue::String("vegetation/green.veg".into())),
                    ("model_def", ConfigValue::Indexed(vec![obj(vec![("name", ConfigValue::String("level/03/flora/pra_big_01".into()))])])),
                ])]))]),
            ])),
        ]);
        let lobby = LobbySpec {
            donor_project: "projects/lobby_scene/day/client_project".into(), template_project: "projects/lobby_scene/day/client_project".into(),
            output_project: "lobby_scene/hangar_046".into(), vegetation_folder: "hangar_046".into(), probes: LobbyProbes::Donor,
            exclude_models: vec!["level/new_year_event/".into()], weapon: [-9.9, 1.3, 6.95], weapon_view: 0.6545,
            camera_walls: vec![CameraWall { centre: [0.0, 1.4, -1.9], half_extents: [2.0, 1.4, 0.05] }],
            native_props: Vec::new(),
            native_scenery: Vec::new(), instance_rotations: BTreeMap::new(),
            environment_overrides: BTreeMap::new(),
            glowing_surfaces: Vec::new(),
            removed_parts: Vec::new(),
        };
        let scene = convert_scene(&donor, &template, &Port::Lobby(lobby), false, &BTreeMap::new(), None).unwrap();
        assert!(scene.project.named("server_objects").is_none(), "no server project");
        let srp = scene.project.named("srp_lobby").unwrap();
        assert_eq!(float3(srp, "weapon").unwrap(), [-9.9, 1.3, 6.95]);
        assert_eq!(real(srp, "weapon_view"), Some(0.6545));
        let walls = array(scene.project.named("collision_objects").unwrap()).unwrap();
        assert_eq!(string(&walls[0], "lib_name"), Some("resources/models/editor/walker_collision.model/collision#[2.00][1.40][0.05]"));
        assert_eq!(float3(&walls[0], "scale").unwrap(), [2.0, 1.4, 0.05]);
        assert_eq!(string(&scene.project, "project_name"), Some("lobby_scene"));
        assert_eq!(scene.models, BTreeSet::from(["level/lobby/hangar_lobby".to_owned()]), "the excluded model is left out");
        assert_eq!(scene.vegetation_files, BTreeMap::from([("vegetation/green.veg".to_owned(), "vegetation/hangar_046/green.veg".to_owned())]));
        let objects = array(scene.project.named("client_objects").unwrap()).unwrap();
        let veg = objects.iter().find(|o| kind(o) == "vegetation").unwrap();
        assert_eq!(string(&array(veg.named("layers").unwrap()).unwrap()[0], "filename"), Some("vegetation/hangar_046/green.veg"));
        assert_eq!(objects.iter().filter(|o| kind(o) == "track").count(), 1, "the template's camera track");
        let probes: Vec<_> = objects.iter().filter(|o| kind(o) == "environment_probe").collect();
        assert_eq!(probes.len(), 1, "the donor's volumes only, no global probe");
        assert_eq!(string(probes[0], "texture"), Some("environment_probes/lobby_scene/probe_day_default_1"));
        assert_eq!(integer(probes[0], "geometry"), Some(1));
        assert_eq!(real(probes[0], "diffuse_multiplier"), Some(1.0), "the donor's multiplier");
        assert!(scene.probe_textures.contains("environment_probes/lobby_scene/probe_day_default_1"));
        let ambient = objects.iter().find(|o| kind(o) == "ambient_light").unwrap();
        assert_eq!(real(ambient, "intensity"), Some(1.3), "0.46c2 intensities are 0.26's");
        assert_eq!(integer(ambient, "color"), Some(packed_colour([1.0, 0.5, 0.0])));
        assert_eq!(packed_colour([1.0, 0.5, 0.0]), 0xff00_80ff_u32 as i32, "red in the low byte");
        let light = objects.iter().find(|o| kind(o) == "light").unwrap();
        assert_eq!(real(light, "intensity"), Some(0.8));
        let env = objects.iter().find(|o| kind(o) == "environment").unwrap();
        assert_eq!(real(env.named("properties").unwrap(), "sun_angle"), Some(55.0));
    }

    #[test]
    fn an_outdoor_probe_draws_first_in_its_own_box() {
        let tf = |p: [f32; 3], s: [f32; 3]| vec![("position", ConfigValue::Float3(p)), ("rotation", ConfigValue::Float3([0.0; 3])), ("scale", ConfigValue::Float3(s))];
        let probe = |name: &str, p: [f32; 3], s: [f32; 3]| {
            let mut f = tf(p, s);
            f.extend(vec![
                ("game_object_type", ConfigValue::String("environment_probe".into())),
                ("full_name", ConfigValue::String(name.into())),
                ("geometry", ConfigValue::Integer(1)),
                ("texture", ConfigValue::String("environment_probes/lobby_scene/probe".into())),
            ]);
            named(f)
        };
        let template = lobby_template();
        let donor = named(vec![
            ("render_visuals", ConfigValue::Indexed(vec![])),
            ("collision_objects", ConfigValue::Indexed(vec![])),
            ("client_objects", ConfigValue::Indexed(vec![
                named(vec![("game_object_type", ConfigValue::String("environment".into())), ("sun_elevation", ConfigValue::Integer(50)), ("sun_azimuth", ConfigValue::Integer(25))]),
                probe("room_probe", [0.0, 1.4, 2.0], [2.2, 1.5, 4.2]),
                probe("outdoor/environment_probe", [-18.8, 0.8, 25.7], [127.0, 25.0, 127.0]),
                probe("window_probe", [-2.0, 1.4, 2.0], [0.5, 1.0, 4.2]),
            ])),
        ]);
        let lobby = LobbySpec {
            donor_project: "d".into(), template_project: "t".into(), output_project: "lobby_scene/camp".into(), vegetation_folder: "camp".into(),
            probes: LobbyProbes::Donor, exclude_models: Vec::new(), weapon: [0.0; 3], weapon_view: 0.0, camera_walls: Vec::new(),
            native_props: Vec::new(), native_scenery: Vec::new(), instance_rotations: BTreeMap::new(), environment_overrides: BTreeMap::new(),
            glowing_surfaces: Vec::new(), removed_parts: Vec::new(),
        };
        let scene = convert_scene(&donor, &template, &Port::Lobby(lobby), false, &BTreeMap::new(), None).unwrap();
        let objects = array(scene.project.named("client_objects").unwrap()).unwrap();
        let probes: Vec<_> = objects.iter().filter(|o| kind(o) == "environment_probe").collect();
        assert_eq!(probes.iter().map(|p| string(p, "full_name").unwrap()).collect::<Vec<_>>(), ["outdoor/environment_probe", "room_probe", "window_probe"], "the room's probes draw over the outdoor box");
        assert_eq!(float3(probes[1], "scale").unwrap(), [2.2, 1.5, 4.2], "the donor's volume");
        // 0.26g sorts by radius alone: equal radii would draw in a different order each run.
        assert_eq!(real(probes[0], "radius"), Some(0.75 * 127.0), "0.75 x the largest half-extent");
        assert_eq!(real(probes[1], "radius"), Some(0.75 * 4.2));
        assert_eq!(real(probes[2], "radius"), Some((0.75f32 * 4.2).next_down()), "a tie goes just below, in the donor's order");
    }

    #[test]
    fn a_turned_model_takes_its_rotation_and_the_others_keep_the_donors() {
        let spec = |turned: BTreeMap<String, [f32; 3]>| LobbySpec {
            donor_project: "d".into(), template_project: "t".into(), output_project: "lobby_scene/camp".into(), vegetation_folder: "camp".into(),
            probes: LobbyProbes::Donor, exclude_models: Vec::new(), weapon: [0.0; 3], weapon_view: 0.0, camera_walls: Vec::new(),
            native_props: Vec::new(), native_scenery: Vec::new(), instance_rotations: turned, environment_overrides: BTreeMap::new(),
            glowing_surfaces: Vec::new(), removed_parts: Vec::new(),
        };
        let donor = [-3.1411853, -1.4530003, -3.1411853];
        let port = Port::Lobby(spec(BTreeMap::from([("props/door/wood_door_02".to_owned(), [0.0, 1.6885923, 0.0])])));
        assert_eq!(port.rotation("props/door/wood_door_02", donor), [0.0, 1.6885923, 0.0]);
        assert_eq!(port.rotation("props/door/wood_door_01", donor), donor);
        assert_eq!(model_of_reference("resources/models/props/door/wood_door_02.model/collision"), "props/door/wood_door_02");
        assert_eq!(Port::Lobby(spec(BTreeMap::new())).rotation("props/door/wood_door_02", donor), donor);
    }

    #[test]
    fn native_scenery_is_drawn_without_collision() {
        let mut project = named(vec![("render_visuals", ConfigValue::Indexed(vec![])), ("collision_objects", ConfigValue::Indexed(vec![]))]);
        let tree = NativeScenery { lib: "flora/poplar_04".into(), position: [-16.0, -22.673, 4.0], yaw: 1.0, scale: 1.8 };
        let exists = |p: &str| p == "models/flora/poplar_04.model/settings";
        let note = place_native_scenery(&mut project, std::slice::from_ref(&tree), exists).unwrap();
        assert!(note.contains("1 instances of 1"));
        let visuals = array(project.named("render_visuals").unwrap()).unwrap();
        assert_eq!(string(&visuals[0], "lib_name"), Some("flora/poplar_04"));
        assert_eq!(float3(&visuals[0], "rotation").unwrap(), [0.0, 1.0, 0.0]);
        assert_eq!(float3(&visuals[0], "scale").unwrap(), [1.8; 3]);
        assert!(array(project.named("collision_objects").unwrap()).unwrap().is_empty());
        let missing = NativeScenery { lib: "flora/nothing".into(), ..tree.clone() };
        assert!(place_native_scenery(&mut project, &[missing], exists).is_err());
        let flat = NativeScenery { scale: 0.0, ..tree };
        assert!(place_native_scenery(&mut project, &[flat], exists).is_err());
    }

    #[test]
    fn a_manifest_ports_one_map_or_one_lobby() {
        let lobby = r#""lobby": {"donor_project": "d", "template_project": "t", "output_project": "lobby_scene/x", "vegetation_folder": "x", "probes": {"template": {"native": "p"}}, "weapon": [0, 1, 0], "weapon_view": 0}"#;
        let manifest = |body: &str| format!(r#"{{"source_build": "0.69d", "donor_fingerprint": "f", "target_sha256": "t", {body}"game_material_names": {{}}, "material_templates": {{}}, "roughness_scale": 0.2}}"#);
        let m: Manifest = serde_json::from_str(&manifest(&format!("{lobby}, "))).unwrap();
        assert!(matches!(m.port().unwrap(), Port::Lobby(LobbySpec { probes: LobbyProbes::Template { .. }, .. })));
        assert_eq!(m.namespace(), "ported/v069d");
        let none: Manifest = serde_json::from_str(&manifest("")).unwrap();
        assert!(none.port().is_err());
    }

    #[test]
    fn a_mode_is_the_scene_with_the_native_mode_layout() {
        let at = |p: [f32; 3]| ConfigValue::Float3(p);
        let text = |t: &str| ConfigValue::String(t.into());
        let prop = |lib: &str, p: [f32; 3]| named(vec![("lib_name", text(lib)), ("position", at(p))]);
        let object = |name: &str| named(vec![("full_name", text(name)), ("game_object_type", text("wire_set")), ("position", at([0.0; 3]))]);
        let project = |objects: Vec<ConfigValue>, visuals: Vec<ConfigValue>, server: ConfigValue| {
            named(vec![
                ("client_objects", ConfigValue::Indexed(objects)),
                ("render_visuals", ConfigValue::Indexed(visuals)),
                ("server_objects", server),
            ])
        };
        let spawner = named(vec![
            ("full_name", text("logic/vip/spawner")),
            ("position", at([1.0, 2.0, 3.0])),
            ("spawned_item", named(vec![("position", at([1.0, 2.5, 3.0]))])),
        ]);
        let tdm = named(vec![("respawn_points", ConfigValue::Indexed(vec![object("tdm spawn")]))]);
        let battery = named(vec![
            ("respawn_points", ConfigValue::Indexed(vec![object("battery spawn")])),
            ("victory_item_spawners", ConfigValue::Indexed(vec![spawner])),
        ]);
        let scene = project(vec![object("donor/wire")], vec![prop("donor/house", [5.0; 3])], tdm.clone());
        let template = project(vec![object("shared/wire")], vec![prop("cover", [0.0; 3])], tdm);
        let native = project(
            vec![object("shared/wire"), object("mode/wire"), object("mode/cable")],
            vec![prop("cover", [0.0; 3]), prop("stand", [1.0; 3]), prop("transmitter", [2.0; 3])],
            battery,
        );
        let mode = ModeSpec {
            id: 206,
            native_project: "n".into(),
            native_mode: "m".into(),
            output_project: "o/day_2".into(),
            mode_name: "o.options".into(),
            drop: vec![PlacedModel { model: "transmitter".into(), position: [2.0; 3], why: "floats".into() }],
            drop_objects: vec![NamedObject { full_name: "mode/cable".into(), why: "hung from it".into() }],
            moves: vec![Move { full_name: "logic/vip/spawner".into(), by: [0.0, 0.25, 0.0], why: "buried".into() }],
        };
        let mut notes = Vec::new();
        let made = mode_project(&scene, &native, &template, &mode, &mut notes).unwrap();
        let names = |list: &str| -> Vec<String> {
            array(made.named(list).unwrap()).unwrap().iter().map(|o| string(o, "full_name").or(string(o, "lib_name")).unwrap().to_owned()).collect()
        };
        assert_eq!(names("client_objects"), ["donor/wire", "mode/wire"], "the template's objects and the dropped one stay out");
        assert_eq!(names("render_visuals"), ["donor/house", "stand"]);
        let server = made.named("server_objects").unwrap();
        assert_eq!(string(&array(server.named("respawn_points").unwrap()).unwrap()[0], "full_name"), Some("battery spawn"));
        let spawner = &array(server.named("victory_item_spawners").unwrap()).unwrap()[0];
        assert_eq!(float3(spawner, "position").unwrap(), [1.0, 2.25, 3.0]);
        assert_eq!(float3(spawner.named("spawned_item").unwrap(), "position").unwrap(), [1.0, 2.75, 3.0]);
        let missing = ModeSpec { drop: vec![PlacedModel { model: "transmitter".into(), position: [9.0; 3], why: String::new() }], ..mode };
        assert!(mode_project(&scene, &native, &template, &missing, &mut notes).is_err(), "a drop that matches nothing is an error");
    }

    #[test]
    fn grass_scales_are_what_0_26g_draws_as_0_69d_does() {
        let model = |s: f32, p: f32| named(vec![("scale", ConfigValue::Float(s)), ("probability", ConfigValue::Float(p))]);
        let layer = |spread: f32, models: Vec<ConfigValue>| {
            named(vec![("random_scale", ConfigValue::Float(spread)), ("model_def", ConfigValue::Indexed(models))])
        };
        let mut project = named(vec![(
            "client_objects",
            ConfigValue::Indexed(vec![named(vec![
                ("game_object_type", ConfigValue::String("vegetation".into())),
                (
                    "layers",
                    ConfigValue::Indexed(vec![
                        // Cologne's moss_: grass_1_14 at 0.6 ± 0.1.
                        layer(0.1, vec![model(0.6, 1.0)]),
                        // A far layer above 1: 0.26g draws it s tall already.
                        layer(0.2, vec![model(5.0, 0.5)]),
                        // Two models, one never drawn: the spread follows the drawn one.
                        layer(0.2, vec![model(1.75, 0.0), model(0.36, 0.5)]),
                    ]),
                ),
            ])]),
        )]);
        assert_eq!(grass_scales_026(&mut project).unwrap(), 2, "the layer above 1 is left as it is");
        let layers = array(array(project.named("client_objects").unwrap()).unwrap()[0].named("layers").unwrap()).unwrap();
        let scale = |l: usize, m: usize| real(&array(layers[l].named("model_def").unwrap()).unwrap()[m], "scale").unwrap();
        let spread = |l: usize| real(&layers[l], "random_scale").unwrap();
        // 0.26g draws s²: the range 0.5..0.7 becomes √0.5..√0.7.
        assert!((scale(0, 0) - (0.5f32.sqrt() + 0.7f32.sqrt()) / 2.0).abs() < 1e-6);
        assert!((spread(0) - (0.7f32.sqrt() - 0.5f32.sqrt()) / 2.0).abs() < 1e-6);
        let (low, high) = (scale(0, 0) - spread(0), scale(0, 0) + spread(0));
        assert!((low * low - 0.5).abs() < 1e-5 && (high * high - 0.7).abs() < 1e-5);
        assert_eq!((scale(1, 0), spread(1)), (5.0, 0.2));
        assert!((scale(2, 1) - (0.16f32.sqrt() + 0.56f32.sqrt()) / 2.0).abs() < 1e-6);
        // 1.55..1.95 is drawn as it is; its mapped ends keep the same middle.
        assert!((spread(2) - (0.56f32.sqrt() - 0.16f32.sqrt()) / 2.0).abs() < 1e-6);
        assert!((scale(2, 0) - 1.75).abs() < 1e-6);
    }
}

#[cfg(test)]
mod donor_water_tests {
    use super::*;

    #[test]
    fn the_fog_is_the_linear_scattering_colour_under_the_sun() {
        let sun = [10.0, 5.0, 2.0];
        let (fog, density) = donor_water_look([0.5, 1.0, 0.0], 2.0, sun);
        let e = std::f32::consts::PI * WATER_SCATTER_SHARE;
        assert!((fog[0] - 0.5f32.powf(2.2) * 10.0 * e).abs() < 1e-5);
        assert!((fog[1] - 5.0 * e).abs() < 1e-5);
        assert_eq!(fog[2], 0.0);
        assert_eq!(fog[3], 1.0);
        assert!((density - 2.0 * WATER_DENSITY_PER_EXTINCTION).abs() < 1e-6);
        assert_eq!(donor_water_look([0.2; 3], -1.0, sun).1, 0.0);
    }
}

#[cfg(test)]
mod probe_tier_tests {
    use super::*;

    fn boxed(half: [f32; 3]) -> Volume {
        Volume { centre: [0.0; 3], rotation: [0.0; 3], shape: Shape::Box { half }, side_width: 0.3 }
    }

    const PLAIN: ProbeFalloff = ProbeFalloff { twentieths: 20, gradient: false };

    /// What patch 203 reads back: the render probe holds the radius plus a tie-breaker of 0 to
    /// 0.1 (f32, set_properties), the patch takes the tie off and the code from the fraction
    /// (skhid `probe_tiers.rs` `Falloff::of_radius`) and sends it to the programs.
    fn decoded(radius: f32, tie: f32) -> (u32, bool, f32) {
        let held = radius + tie;
        let units = -(f64::from(held) - f64::from(tie)) * 1024.0;
        let code = (units as u32) % 1024;
        (code % 4, (code / 4) % 2 == 1, (code / 8) as f32 * 0.05)
    }

    #[test]
    fn a_tiered_probes_radius_marks_it_its_tier_and_falloff_and_keeps_the_order() {
        let small = tiered_probe_radius(&boxed([1.0, 1.0, 1.0]), TierLayer::Local, PLAIN).unwrap();
        let large = tiered_probe_radius(&boxed([4.0, 3.0, 5.0]), TierLayer::Local, PLAIN).unwrap();
        let cylinder = Volume { shape: Shape::Cylinder { radius: 2.0, half_height: 2.6 }, ..boxed([1.0; 3]) };
        assert!(small < 0.0 && large < 0.0);
        // largest first, as 0.26 sorts; every detail probe after every local one
        assert!(large > small);
        let tiny_detail = tiered_probe_radius(&boxed([0.01; 3]), TierLayer::Detail, ProbeFalloff { twentieths: 127, gradient: true }).unwrap();
        let huge_detail = tiered_probe_radius(&boxed([500.0; 3]), TierLayer::Detail, PLAIN).unwrap();
        let tiny_local = tiered_probe_radius(&boxed([0.01; 3]), TierLayer::Local, ProbeFalloff { twentieths: 127, gradient: true }).unwrap();
        assert!(huge_detail <= DETAIL_RADIUS && tiny_detail < huge_detail);
        assert!(tiny_local > DETAIL_RADIUS);
        // the programs read the shape, the gradient and the power back, whatever the size
        let sphere = Volume { shape: Shape::Sphere { radius: 6.147 }, ..boxed([1.0; 3]) };
        for (volume, layer) in [(boxed([0.01; 3]), TierLayer::Detail), (boxed([3.0; 3]), TierLayer::Local), (cylinder, TierLayer::Detail), (sphere, TierLayer::Local), (boxed([90.0; 3]), TierLayer::Local)] {
            for twentieths in [1u8, 2, 20, 40, 120, 127] {
                for gradient in [false, true] {
                    let r = tiered_probe_radius(&volume, layer, ProbeFalloff { twentieths, gradient }).unwrap();
                    let shape = match volume.shape {
                        Shape::Box { .. } => 0,
                        Shape::Cylinder { .. } => 1,
                        Shape::Sphere { .. } => 2,
                    };
                    for tie in [0.0, 0.0326, 0.0999] {
                        assert_eq!(decoded(r, tie), (shape, gradient, f32::from(twentieths) as f32 * 0.05), "{r} {tie}");
                    }
                }
            }
        }
        assert!(tiered_probe_radius(&boxed([1.0; 3]), TierLayer::Local, ProbeFalloff { twentieths: 128, gradient: false }).is_err());
    }

    #[test]
    fn a_probes_tier_and_falloff_are_its_layer_attenuation_power_and_gradient() {
        let probe = |fields: Vec<(&str, ConfigValue)>| ConfigValue::Named(fields.into_iter().map(|(name, value)| NamedValue { name: name.into(), value }).collect());
        assert_eq!(ProbeTier::of(&probe(vec![("layer", ConfigValue::Integer(0))]), "g").unwrap(), ProbeTier::Global);
        assert_eq!(ProbeTier::of(&probe(vec![("layer", ConfigValue::Integer(1))]), "l").unwrap(), ProbeTier::Tiered { layer: TierLayer::Local, falloff: PLAIN });
        // School's insidefloor2_3(7)
        let detail = probe(vec![("layer", ConfigValue::Integer(2)), ("attenuation_power", ConfigValue::Integer(1)), ("gradient_attenuation", ConfigValue::Boolean(true))]);
        assert_eq!(ProbeTier::of(&detail, "d").unwrap(), ProbeTier::Tiered { layer: TierLayer::Detail, falloff: ProbeFalloff { twentieths: 20, gradient: true } });
        let six = probe(vec![("layer", ConfigValue::Integer(1)), ("attenuation_power", ConfigValue::Integer(6))]);
        assert_eq!(ProbeTier::of(&six, "s").unwrap(), ProbeTier::Tiered { layer: TierLayer::Local, falloff: ProbeFalloff { twentieths: 120, gradient: false } });
        // Cologne's 0.1
        let tenth = probe(vec![("layer", ConfigValue::Integer(1)), ("attenuation_power", ConfigValue::Float(0.1))]);
        assert_eq!(ProbeTier::of(&tenth, "t").unwrap(), ProbeTier::Tiered { layer: TierLayer::Local, falloff: ProbeFalloff { twentieths: 2, gradient: false } });
        assert!(ProbeTier::of(&probe(vec![("layer", ConfigValue::Integer(1)), ("attenuation_power", ConfigValue::Float(0.33))]), "o").is_err());
        assert!(ProbeTier::of(&probe(vec![("layer", ConfigValue::Integer(1)), ("attenuation_power", ConfigValue::Float(6.4))]), "o").is_err());
        assert!(ProbeTier::of(&probe(vec![("layer", ConfigValue::Integer(3))]), "x").is_err());
    }
}
