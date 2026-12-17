// SPDX-License-Identifier: GPL-3.0-or-later
//! 0.69d0 as a [`Donor`] of the shared core (`docs/weapons-069d-026.md`).
//!
//! 0.69d0 keeps its item configs in `gameplay/game.options`
//! (`weapons.<item>`, `weapon_modules.<id>`), writes 16-byte configs and
//! 12-byte clip event headers, draws weapons as a rig of modules placed at
//! locators, and shades them with PBR maps. This donor answers the core in
//! 0.26g's layouts:
//!
//! * configs re-encoded in 24-byte records; clips with 16-byte event headers
//!   (the core's [`clips::events_12_to_16`]);
//! * each gun's model ([`Gun069`], the port's donor sidecar
//!   `ports/donor-weapons-*.json`) composed at 0.69d0's own model path: its
//!   skinned surfaces widened to 0.26g's 36-byte vertices and its
//!   **structural** modules baked in (receiver parts, stocks, pistol grips,
//!   magazines, bolts, the bare barrel). Muzzle devices, foregrips, scopes and
//!   suppressors are never baked: [`Donor069::attach_points`] records where
//!   each gun takes them. On a live rig ([`Rig::Live`]) the model takes the
//!   live model's bind pose, skeleton file and hand locators, so the live
//!   clips play on it;
//! * each material the models draw on the native AK-12 material with the
//!   four maps fitted from PBR ([`convert`]), and those maps;
//! * an item config without what 0.26g cannot take: suppressed sounds and
//!   0.69d0-only clips (aimed shots, the pump's empty-chamber start).
//!
//! What a port decides (template, balance, which states stay the
//! template's) is the core manifest's, as for any donor.

pub mod catalog;
pub mod convert;
pub mod fit;
pub mod modules;
pub mod plan;
pub mod render;
pub mod renames;
pub mod repaint;
pub mod socket;

pub use renames::Renames;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::clips;
use super::donor::{Donor, DonorBuild, is_config};
use super::{field, get, s};
use crate::weapon::parse_config;
use crate::{BinaryConfig, ConfigValue as V, ResourceDb};
use convert::Skinned;

const MATERIAL_TEMPLATE: &str = "material_instances/weapons/ak_12.material";
const SETTINGS_TEMPLATE: &str = "models/weapons/ak_12/ak_12.skinned_model/settings";
/// A native weapon's hands clip: the 0.26g player rig every hands clip drives.
pub const NATIVE_HANDS_CLIP: &str =
    "animations/single/weapons/ak_12/player/stand/3rd_view/on_site/hands_only/reload.bones_names";

/// 0.69d weapon rigs keep their meshes rotated half a turn about Y from the
/// frame their bind pose and locators are written in (x and z negated).
fn mesh_from_bind(p: [f32; 3]) -> [f32; 3] {
    [-p[0], p[1], -p[2]]
}

/// Whose skeleton and clips a gun uses.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Rig {
    /// A live weapon's (`models/....skinned_model`): the donor rig is that
    /// skeleton bone for bone (checked); the model takes its bind pose,
    /// skeleton file and hand locators.
    Live(String),
    /// The donor's own skeleton and clips.
    Donor,
}

/// What 0.69d0 needs to know of a gun beyond the core manifest: its rig and
/// the modules left out.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gun069 {
    pub rig: Rig,
    /// Bundled or default modules (`weapon_modules.<id>`) that are **not**
    /// baked: muzzle devices (the weapon kit's), and any foregrip, scope or
    /// suppressor. Every other one is structural and baked.
    #[serde(default)]
    pub separable: Vec<String>,
    /// The model's path (`models/<path>.skinned_model`), new to the target:
    /// a live gun remodelled (`remodel_069d`) keeps its old model and its
    /// item points here. Else 0.69d0's own path.
    #[serde(default)]
    pub model_path: Option<String>,
    /// On a live rig: a donor bone whose live bone is named otherwise (the VSS's `magazin3`,
    /// ours `magazin2`). Bones of the same name are each other's, the roots are; a donor bone
    /// the live rig lacks rides on `offset` (the body; our clips do not move it).
    #[serde(default)]
    pub bone_map: BTreeMap<String, String>,
    /// Attachments baked all the same: a remodelled live gun's own default muzzle device or
    /// bipod, which it shows today, as surfaces of its own (`<module>_<surface>`) that a later
    /// attachment leaves out by name.
    #[serde(default)]
    pub bake: Vec<String>,
    /// A remodel's shift in mesh space (metres): where 0.69d0 placed its model otherwise on the
    /// same rig (the MP-153 2.2 cm higher), the shift that lays it on the live model, so the
    /// live hands, sights and points fit it. The mesh, the baked modules and 0.69d0's locators move.
    #[serde(default)]
    pub offset: [f32; 3],
    /// A remodel's aim on 0.69d0's own sight line (its height and side, shifted with `offset`),
    /// the live aim's distance along the bore: where 0.69d0's iron sights stand otherwise than the
    /// live gun's (the Uzi's taller rear sight). Else the live aim.
    #[serde(default)]
    pub aim_069: bool,
    /// The live gun carries an optic by default (its config's rifle scope, not 0.69d0's): it is
    /// drawn as 0.69d0 draws it under an optic: each module in a slot 0.69d0's optics swap
    /// (`attach_params.slots_to_change_param`, param 1) at its `model_param1` (folded), none in a
    /// slot they take (the M4A1's rear sight).
    #[serde(default)]
    pub optic: bool,
    /// A remodel's second model, the same with `optic` (its iron sights folded): what the gun's
    /// scope variants draw, as 0.69d0 folds the sights under any optic.
    #[serde(default)]
    pub optic_model_path: Option<String>,
    /// Modules that the live gun has built in, each with its slot: 0.69d0 only links them to
    /// the gun, or bundles them with a premium item (the VSK-94's suppressor; the SR-3M's and
    /// the OTs-14's own foregrips). `port-modules` finds them by laying each linked suppressor
    /// and grip on the live mesh (`modules::built_in`); the sidecar names a suppressor the
    /// live gun fires with that 0.69d0 links only in another shape, off the live mesh (the
    /// 9A-91's, the KRISS Vector's, the MP7A1's), each checked a suppressor linked to the gun
    /// in that slot (`modules::check_fixed`). Baked as the gun's own, once, whatever
    /// `separable` or 0.69d0's own entries say of them; no fit takes a suppressor's place.
    #[serde(default)]
    pub fixed: Vec<(String, String)>,
    /// The factory suppressor removed when a different muzzle device occupies its slot.
    #[serde(default)]
    pub replaceable_suppressor: Option<String>,
    /// The sidecar's named built-in parts bring 0.69d0's slots on this gun (the VSK can's rails,
    /// where grips and short-rail optics go). Without it they bring none: the live gun's own
    /// part has no rail, and the gun takes what it took without it.
    #[serde(default)]
    pub fixed_rails: bool,
    /// A weapon's own camouflage on the plain gun's parts, each taking the look of the paint's part
    /// it stands for ([`repaint`]).
    #[serde(default)]
    pub plain: Option<repaint::Plain>,
    /// Modules the gun takes beyond 0.69d0's `module_to_item_links` of it ([`Gun069::linked`]):
    /// the owner's, where two 0.69d0 items are one gun of ours (the PPSh takes the drum magazine
    /// 0.69d0 links to its PPSh "Drum" alone).
    #[serde(default)]
    pub links: Vec<String>,
}

/// Which of a gun's bodies is composed.
pub enum Body<'a> {
    /// The gun with every own part its body shows: drawn when nothing is
    /// fitted.
    Whole,
    /// Without the own parts a fit can displace, each by its module and the
    /// locator it stands at: drawn with those as parts once anything is
    /// fitted. At `<model_path>_bare`, with the whole body's skeleton and
    /// locators.
    Bare(&'a BTreeSet<(String, String)>),
    /// The whole body's vertices alone, nothing written: to measure where
    /// it lies against the live model ([`fit`]).
    Measure,
}

impl Body<'_> {
    fn leaves_out(&self, module: &str, locator: &str) -> bool {
        match self {
            Body::Bare(out) => out.iter().any(|(m, l)| m == module && l == locator),
            Body::Whole | Body::Measure => false,
        }
    }
}

/// A body's model path: the whole body's, or the bare one's beside it.
pub fn body_path(model_path: &str, body: &Body) -> String {
    match body {
        Body::Bare(_) => format!("{model_path}_bare"),
        Body::Whole | Body::Measure => model_path.to_owned(),
    }
}

/// What composing a body leaves for the modules table.
#[derive(Default)]
pub struct Composed {
    /// 0.69d0's bind pose of the gun.
    donor_bind: Vec<(String, BindFrame)>,
    /// The bind pose shipped (the live rig's on a live rig).
    ship_bind: Vec<(String, BindFrame)>,
    /// 0.69d0's locators as its model has them.
    donor_locators: Vec<Locator>,
    /// The shipped model's locators.
    locators: Vec<Locator>,
    /// 0.69d0's own locators on the shipped rig, seated: where its slots are. (The shipped
    /// model's `barrel_point` and `handguard_point` are 0.26g's contract points, the live
    /// model's; 0.69d0 has slot locators of those names on the Glock, the Neostead and the
    /// OTs-14.)
    slots: Vec<Locator>,
    /// [`Body::Measure`]: the body's vertices (mesh space, no shift).
    points: Vec<[f32; 3]>,
    /// A remodel's bones bound otherwise on the live rig than in 0.69d0, each with the seat
    /// its locators took.
    seats: Vec<Seat>,
}

/// Where the locators and the body's own vertices of one bone are seated on a remodel's live
/// rig, when the live rig binds the bone otherwise than 0.69d0 (over 0.5 mm at a locator, or
/// at 10 cm from a bone that carries vertices of the body).
///
/// A remodel's mesh is 0.69d0's, laid on the live mesh by the gun's shift, and a part must
/// sit on it as on the live gun. 0.69d0's place for a part is `locator x its bone`, and the
/// two rigs disagree on where that bone rests: 0.69d0 binds the AK's magazine bone 15 cm
/// from the well, where its clips never leave it, while our Glock's barrel bone rests 9.5 cm
/// ahead of 0.69d0's. Neither rig is right for every bone, so the live mesh decides: the
/// gun's own parts on that bone are laid on the live mesh both ways, and the seat under
/// which they lie closer is the bone's (the median distance from their vertices). A bone
/// with no module of the gun's own is decided by the body's vertices it carries: they take
/// the live seat, at their place from the live bone as 0.69d0 has them from its own, when
/// they land there on the live model's own part on that bone ([`ON_LIVE_PART_MM`]) and at
/// least twice as close as at 0.69d0's (the Vityaz's magazine, which
/// 0.69d0 binds 15 cm ahead of the well and its clips take back; our clips leave the bone at
/// its bind place, so it hung under the handguard). A bone with neither keeps 0.69d0's seat,
/// as the mesh around it does.
#[derive(Clone, Debug, Serialize)]
pub struct Seat {
    /// The bone, by its live name.
    pub bone: String,
    /// The live rig's bind frame of the bone (true), or 0.69d0's with the gun's shift.
    pub live: bool,
    /// The own parts' median gap to the live mesh at 0.69d0's seat and at the live one,
    /// mm; none when no own part stands on the bone.
    pub gaps_mm: Option<(f32, f32)>,
    /// How far apart the two seats put the bone's locators, mm (the largest).
    pub apart_mm: f32,
}

/// How close the body's own part must come to the live model's part on the same bone, at the
/// live seat, to take it (median gap, mm): the parts the rule moves land on 0.69d0's copy of
/// the live part (0.00002 mm) or a shell of another shape (7 mm); a part 0.69d0 made otherwise
/// stays 0.1 m off either way.
const ON_LIVE_PART_MM: f32 = 10.0;

/// A remodel's body as 0.69d0 skins it, for its seats: its surfaces' vertices on 0.69d0's
/// bones, and each donor bone's live bone.
struct BodyBones<'a> {
    meshes: &'a [(String, Skinned, String)],
    bone_of: &'a [u32],
    /// Whether a donor bone has a live bone of its own (by name or `bone_map`) that the live rig
    /// binds otherwise (over 0.5 mm at 10 cm from it, before the gun's shift).
    rebinds: &'a [bool],
}

impl BodyBones<'_> {
    /// The donor bones the live rig binds otherwise that carry vertices of the body.
    fn carried(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.bone_of.len()).filter(|&d| self.rebinds[d] && self.positions(d).next().is_some())
    }

    fn live_name<'s>(&self, d: usize, ship: &'s [(String, BindFrame)]) -> &'s str {
        &ship[self.bone_of[d] as usize].0
    }

    /// The bone's bind frame in 0.69d0's rig and its live bone's.
    fn frames(&self, d: usize, bind: &[(String, BindFrame)], ship: &[(String, BindFrame)]) -> (modules::Frame, modules::Frame) {
        let frame = |f: &BindFrame| modules::Frame::of(f.rotation, f.translation);
        (frame(&bind[d].1), frame(&ship[self.bone_of[d] as usize].1))
    }

    /// The body's vertices on donor bone `d`, at 0.69d0's place (mesh space, no shift).
    fn positions(&self, d: usize) -> impl Iterator<Item = [f64; 3]> + '_ {
        self.meshes.iter().flat_map(move |(_, mesh, _)| {
            (0..mesh.vertices.len())
                .filter(move |&i| mesh.bone(i) as usize == d)
                .map(move |i| mesh.position(i).map(f64::from))
        })
    }
}

/// The donor sidecar of a 0.69d0 port (`ports/donor-weapons-*.json`).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Spec069 {
    pub format_version: u32,
    /// By the core manifest's `donor_item` (0.69d0's item name).
    pub guns: BTreeMap<String, Gun069>,
    /// 0.69d0's clips and sounds moved to names of their own where 0.26g
    /// has an older file of the same name ([`Renames`]).
    #[serde(default)]
    pub renames: Renames,
    /// Event channels of a donor clip set anew, by the clip's donor name
    /// (no extension): channel to the knots' values (a `sound_events`
    /// channel's: the indices in its state's sound list).
    #[serde(default)]
    pub clip_events: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

impl Spec069 {
    pub fn load(path: &Path) -> Result<Self> {
        let spec: Self = serde_json::from_slice(
            &fs::read(path).with_context(|| format!("reading {}", path.display()))?,
        )
        .with_context(|| format!("parsing {}", path.display()))?;
        ensure!(
            spec.format_version == 1,
            "{}: format_version 1",
            path.display()
        );
        Ok(spec)
    }
}

/// A point the weapon kit may attach to: a donor locator (its bone and its
/// bind-frame position from that bone) and the donor module left out there.
#[derive(Clone, Debug, Serialize)]
pub struct AttachPoint {
    pub locator: String,
    pub bone: String,
    pub position: [f32; 3],
    pub module: Option<String>,
}

/// One of the donor's bundled or default modules, resolved to its model and
/// the rig locator it sits at.
#[derive(Clone, Debug, Serialize)]
pub struct PlacedModule {
    pub id: String,
    pub model: String,
    pub locator: String,
    pub baked: bool,
}

/// 0.69d0's files for the core: the archive's, re-encoded, and the
/// composed models, materials and textures.
pub struct Donor069 {
    db: ResourceDb,
    game: V,
    files: BTreeMap<String, Vec<u8>>,
    attach_points: BTreeMap<String, Vec<AttachPoint>>,
    modules: BTreeMap<String, Vec<PlacedModule>>,
    renames: Renames,
    clip_events: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    /// Each donor material's and texture's final name (compose_material).
    material_names: BTreeMap<String, String>,
    texture_names: BTreeMap<String, String>,
    /// Each donor emission map's final name ([`Donor069::emission_map`]).
    emission_names: BTreeMap<String, String>,
    /// Module surfaces left out, `<model>:<surface>`: their material is none this port makes
    /// and the players have none of its name (`modules::module_model`).
    left_out: BTreeSet<String>,
    /// A paint on its plain gun's parts (`Gun069::plain`): where each plain part takes its look.
    looks: BTreeMap<String, repaint::Looks>,
    /// The materials made for a plain part in a paint's look: the plain part's donor material
    /// and the maps carried over ([`repaint::transfer`]), by the made material's name.
    repainted: BTreeMap<String, Repainted>,
}

/// A material made for a plain part in a paint's look: the part's own donor material with the
/// paint's albedo, metalness and smoothness carried onto its UVs (its normal map its own).
struct Repainted {
    base: String,
    maps: repaint::Maps,
}

/// The donor map roles a repaint makes, and the made texture's name's end.
const REPAINTED_ROLES: [(&str, &str); 3] = [("t_albedo", "albedo"), ("t_metalness", "metalness"), ("t_smoothness", "smoothness")];

/// Whether the target has `path` with other bytes than `bytes`.
fn differs(target: &mut ResourceDb, path: &str, bytes: &[u8]) -> Result<bool> {
    Ok(target.contains(path) && target.read(path)? != bytes)
}

fn string_of(v: Option<&V>) -> Result<&str> {
    match v {
        Some(V::String(s)) => Ok(s),
        other => bail!("expected a string, found {other:?}"),
    }
}
fn int_of(v: Option<&V>) -> Result<i32> {
    match v {
        Some(V::Integer(i)) => Ok(*i),
        other => bail!("expected an integer, found {other:?}"),
    }
}
fn float3(v: Option<&V>) -> Result<[f32; 3]> {
    match v {
        Some(V::Float3(f)) => Ok(*f),
        other => bail!("expected a float3, found {other:?}"),
    }
}
/// The texture a material effect binds for `role`, if any.
fn map_name(effect: &V, role: &str) -> Option<String> {
    match get(effect, &format!("{role}.value")) {
        Some(V::String(t)) if !t.is_empty() => Some(t.clone()),
        _ => None,
    }
}

fn list(v: Option<&V>) -> &[V] {
    match v {
        Some(V::Indexed(items)) => items,
        _ => &[],
    }
}

fn db_config(db: &mut ResourceDb, path: &str) -> Result<V> {
    let bytes = db
        .read(path)
        .with_context(|| format!("reading donor {path}"))?;
    Ok(BinaryConfig::parse(&bytes)
        .with_context(|| format!("parsing donor {path}"))?
        .root)
}

fn encode(root: V) -> Result<Vec<u8>> {
    BinaryConfig { root }.to_bytes()
}

/// A bone's bind frame: its translation and its rotation (the engine's
/// Euler angles, radians). Its scale is 1 (checked).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BindFrame {
    pub translation: [f32; 3],
    pub rotation: [f32; 3],
}

/// A bind pose: per bone its name and bind frame.
pub fn bind_pose(b: &[u8]) -> Result<Vec<(String, BindFrame)>> {
    ensure!(b.len() >= 2, "bind pose shorter than its count");
    let n = usize::from(u16::from_le_bytes([b[0], b[1]]));
    let mut at = 2;
    let mut out = vec![];
    for _ in 0..n {
        let end = b[at..]
            .iter()
            .position(|c| *c == 0)
            .context("unterminated bone name")?;
        let name = String::from_utf8(b[at..at + end].to_vec())?;
        at += end + 1;
        let f: Vec<f32> = b
            .get(at..at + 36)
            .context("truncated bind frame")?
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        at += 36;
        ensure!(
            f[6..9].iter().all(|s| (s - 1.0).abs() < 1e-4),
            "bone {name} is scaled"
        );
        out.push((
            name,
            BindFrame {
                translation: [f[0], f[1], f[2]],
                rotation: [f[3], f[4], f[5]],
            },
        ));
    }
    ensure!(at == b.len(), "bind pose has trailing bytes");
    Ok(out)
}

/// `bones_names` of a clip.
pub fn clip_bones(bytes: &[u8]) -> Result<Vec<String>> {
    let config = BinaryConfig::parse(bytes)?;
    list(config.root.named("bones_names"))
        .iter()
        .map(|n| match n {
            V::String(s) => Ok(s.clone()),
            _ => bail!("bones_names holds a non-string"),
        })
        .collect()
}

/// Muzzle devices, suppressors, foregrips and optics: never baked.
pub fn is_attachment(id: &str, model: &str) -> bool {
    const KINDS: [&str; 7] = [
        "muzzlebrake",
        "flashhider",
        "silencer",
        "suppressor",
        "foregrip",
        "scope",
        "collimator",
    ];
    KINDS
        .iter()
        .any(|k| id.contains(k) || model.contains(&format!("/{k}")))
}

/// Clips of 0.69d0-only states, left out of an item config: the aimed shots
/// (`_calim`) and the pump's start of a reload into an empty chamber
/// (`reload_finalround`; 0.26g's pumps start every reload alike).
pub fn drops_clip(reference: &str) -> bool {
    reference.ends_with("_calim") || reference.ends_with("/reload_finalround")
}

/// An item config without what 0.26g cannot take: suppressed sounds (no
/// suppressors, the owner) and clips of 0.69d0-only states.
pub fn without_069d_only(v: &V) -> V {
    match v {
        V::Named(fields) => V::Named(
            fields
                .iter()
                .map(|f| field(&f.name, without_069d_only(&f.value)))
                .collect(),
        ),
        V::Indexed(items) => {
            let mut kept: Vec<V> = items
                .iter()
                .filter(|item| match item {
                    V::String(s) => !drops_clip(s),
                    V::Indexed(pair) => !matches!(
                        pair.as_slice(),
                        [V::Integer(_), V::String(name)] if name.contains("silencer")
                    ),
                    _ => true,
                })
                .map(without_069d_only)
                .collect();
            // A fire state's sound list is two halves, unsuppressed then
            // suppressed; a gun without a suppressed sound repeats the
            // first (the KS-23M's eight). 0.26g has no suppressors: the
            // first half, as the live Remington 870's four. Every entry of
            // an item config counts against the 16 KB the client rebuilds
            // it in (srp's MAX_CONFIG_ENTRIES).
            let half = kept.len() / 2;
            if half > 0
                && kept.len().is_multiple_of(2)
                && kept.iter().all(|i| matches!(i, V::Indexed(p) if matches!(p.as_slice(), [V::Integer(_), V::String(_)])))
                && kept[..half] == kept[half..]
            {
                kept.truncate(half);
            }
            V::Indexed(kept)
        }
        other => other.clone(),
    }
}

#[derive(Clone)]
struct Locator {
    name: String,
    bone: String,
    bone_idx: i32,
    position: [f32; 3],
    rotation: [f32; 3],
}

fn locators(properties: &V) -> Result<Vec<Locator>> {
    list(properties.named("locators"))
        .iter()
        .map(|l| {
            Ok(Locator {
                name: string_of(l.named("name"))?.into(),
                bone: string_of(l.named("bone_name"))?.into(),
                bone_idx: int_of(l.named("bone_idx"))?,
                position: float3(l.named("position"))?,
                rotation: float3(l.named("rotation"))?,
            })
        })
        .collect()
}

fn locator_value(l: &Locator) -> V {
    // Native field order (the AK-12's).
    V::Named(vec![
        field("rotation", V::Float3(l.rotation)),
        field("position", V::Float3(l.position)),
        field("name", s(&l.name)),
        field("bone_idx", V::Integer(l.bone_idx)),
        field("bone_name", s(&l.bone)),
    ])
}

/// Where a module at `loc` lands in mesh space: at the locator's frame in
/// its bone's bind frame, by the engine's own arithmetic
/// ([`socket::placement`]).
fn socket(loc: &Locator, bind: &[(String, BindFrame)]) -> Result<socket::Placement> {
    let (_, frame) = bind
        .iter()
        .find(|(n, _)| *n == loc.bone)
        .with_context(|| format!("{} names an unknown bone {}", loc.name, loc.bone))?;
    Ok(socket::placement(loc.rotation, loc.position, frame))
}

/// `loc` on the gun's body bone (`offset`, where every gun's rails hang),
/// which must be bound as its own bone, so it stays where it was.
fn on_body(loc: &Locator, bind: &[(String, BindFrame)]) -> Result<Locator> {
    let index = |name: &str| {
        bind.iter()
            .position(|(n, _)| n == name)
            .with_context(|| format!("{} names an unknown bone {name}", loc.name))
    };
    let (body, own) = (index("offset")?, index(&loc.bone)?);
    ensure!(
        bind[body].1 == bind[own].1,
        "{} hangs on {}, bound otherwise than offset",
        loc.name,
        loc.bone
    );
    Ok(Locator {
        bone: "offset".into(),
        bone_idx: i32::try_from(body)?,
        ..loc.clone()
    })
}

/// Locator names of the 0.26g contract that are made, not copied.
const CONTRACT: [&str; 4] = ["aim", "barrel_point", "scope_point", "handguard_point"];
/// Donor locators a kit attachment can use.
const ATTACH_LOCATORS: [&str; 6] = [
    "muzzle_point",
    "fire_point",
    "scope_picatinnyrail_point",
    "picatinny_scope_point",
    "grip_picatinnyrail_point",
    "tactical_picatinnyrail_point",
];

fn is_hand_locator(name: &str) -> bool {
    ["_idle", "_lobby", "_reload", "_reload_pivot"]
        .iter()
        .any(|k| name.ends_with(k))
}

/// A static model's LOD0 surfaces and their materials.
fn lod0_surfaces(settings: &V, path: &str) -> Result<Vec<(String, String)>> {
    let surfaces = list(get(settings, "lod_hierrarchy.LOD0.surfaces"));
    ensure!(!surfaces.is_empty(), "{path} has no LOD0 surface");
    surfaces
        .iter()
        .map(|surface| {
            let surface = string_of(Some(surface))?.to_owned();
            let material = string_of(get(
                settings,
                &format!("material_settings.{surface}.material_name"),
            ))?
            .to_owned();
            Ok((surface, material))
        })
        .collect()
}

/// What a donor map becomes in 0.26g (see [`convert::diffuse_from_albedo`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapRole {
    /// The albedo, with the metalness, the diffuse (sRGB).
    Diffuse,
    /// The normal map as it is (both builds' layout: x in alpha, y in green).
    Normal,
    /// The smoothness, the gloss ([`convert::gloss_from_smoothness`]).
    Gloss,
    /// The metalness, with the albedo, the Fresnel ([`convert::fresnel_from_albedo`]).
    Fresnel,
}

/// The donor map slots, the 0.26g ones they feed and how.
const MAP_ROLES: [(&str, &str, MapRole); 4] = [
    ("t_albedo", "texture_diffuse", MapRole::Diffuse),
    ("t_normal", "texture_normal", MapRole::Normal),
    ("t_smoothness", "texture_roughness", MapRole::Gloss),
    ("t_metalness", "texture_fresnel", MapRole::Fresnel),
];

/// The options of a 0.26g emission map: the Bulwark mask's (its diode), the stock skinned
/// surface that lights a map. Its `srgb` becomes the donor map's own.
const EMISSION_OPTIONS: &str = "textures/character/human/edge_assault_05/edge_assault_05_mask_emap.options";
/// A flat normal map in 0.26g's layout, for a light's surface: 0.69d0 gives it none.
const FLAT_NORMAL: &str = "editor/default_nmap";
/// How strongly 0.26g draws a 0.69d0 emission (`constant_emissive_multiplier`; 0.26g adds
/// it to the composed HDR colour before eye adaptation, `renderer-026g.md` 3.3). A glow
/// over a painted surface is lit gear, as the stock Pilgrim's backpack (0.5) and the
/// Bulwark mask's diode (0.3); a surface that is the light itself is a bulb, between that
/// and the stock New Year garland's stars (5).
const GLOW_STRENGTH: f32 = 0.5;
const LIGHT_STRENGTH: f32 = 2.0;

/// What 0.69d0 draws of a material, read once from its config ([`Look069::of`]).
enum Look069 {
    /// Its deferred stage (on the native AK-12's material) and what its forward stage adds
    /// over it, `complex_emission`'s glow (the Rem 700 "Soot"'s embers, the "NY 2017" guns'
    /// heat).
    Lit { effect: V, emission: Option<Emission> },
    /// A forward stage alone that is a light (the A-545 "NY 2018" garland's lamp glass, drawn
    /// added over the scene): a deferred surface whose albedo and emission are its map.
    Light(Emission),
    /// A forward stage alone that is no light (glass): none of ours.
    Unlit,
}

/// A 0.69d0 forward stage's emission, as 0.26g's G-buffer emission draws it: its map, or its
/// colour alone (the MP7's green glow).
struct Emission {
    texture: Option<String>,
    colour: [f32; 4],
    flicker: Option<Flicker>,
    strength: f32,
}

/// 0.69d0's `emission_flicker_*`, 0.26g's `constant_emissive_flickering_*` (0.26g: the
/// colour times `(1 + 0.5 sin(2 pi frequency t)) amplitude`).
struct Flicker {
    frequency: f32,
    amplitude: f32,
}

fn number_of(v: Option<&V>) -> Result<f32> {
    match v {
        Some(V::Float(f)) => Ok(*f),
        #[allow(clippy::cast_precision_loss)]
        Some(V::Integer(i)) => Ok(*i as f32),
        other => bail!("expected a number, found {other:?}"),
    }
}

impl Look069 {
    fn of(source: &V, path: &str) -> Result<Self> {
        let forward = |key: &str| get(source, &format!("material.forward.effect.{key}.value"));
        let on = |key: &str| forward(key) == Some(&V::Boolean(true));
        let emission = |strength: f32| -> Result<Option<Emission>> {
            if !on("use_emission") {
                return Ok(None);
            }
            let texture = string_of(forward("t_emission")).unwrap_or_default();
            let texture = (on("use_t_emission") && !texture.is_empty()).then(|| texture.to_owned());
            let colour = match forward("emission_color") {
                Some(V::Float4(c)) => *c,
                other => bail!("{path}: emission_color {other:?}"),
            };
            let flicker = if on("use_emission_flicker") {
                Some(Flicker {
                    frequency: number_of(forward("emission_flicker_frequency"))?,
                    amplitude: number_of(forward("emission_flicker_intensity"))?,
                })
            } else {
                None
            };
            Ok(Some(Emission { texture, colour, flicker, strength }))
        };
        Ok(match get(source, "material.g_stage.effect") {
            Some(effect) => Look069::Lit { effect: effect.clone(), emission: emission(GLOW_STRENGTH)? },
            None => match emission(LIGHT_STRENGTH)? {
                Some(Emission { texture: None, .. }) => bail!("{path}: a light of no map, which this port does not draw"),
                Some(light) => Look069::Light(light),
                None => Look069::Unlit,
            },
        })
    }
}

/// `material`'s G-buffer emission: `map` lit as `emission` says, or its colour alone.
fn set_emission(material: &mut V, map: Option<&str>, emission: &Emission) -> Result<()> {
    let mut keys = vec![
        ("use_emissive", V::Boolean(true)),
        ("use_emissive_map", V::Boolean(map.is_some())),
        ("constant_emissive", V::Float4(emission.colour)),
        ("constant_emissive_multiplier", V::Float(emission.strength)),
        ("use_emissive_flickering", V::Boolean(emission.flicker.is_some())),
    ];
    if let Some(map) = map {
        keys.push(("texture_emissive", s(map)));
    }
    if let Some(flicker) = &emission.flicker {
        keys.push(("constant_emissive_flickering_frequency", V::Float(flicker.frequency)));
        keys.push(("constant_emissive_flickering_intensity", V::Float(flicker.amplitude)));
    }
    for (key, value) in keys {
        let path = format!("material.g_stage.effect.{key}.value");
        ensure!(get(material, &path).is_some(), "the native material has no {path}");
        material.set_path(&path, value)?;
    }
    Ok(())
}

/// The 0.26g diffuse of a 0.69d albedo and metalness pair (see
/// [`convert::diffuse_from_albedo`]), DXT1 with mips like a native weapon's.
/// A 4x4 black DXT1 (a metalness map of nothing metal), for an albedo with none.
fn black_dxt1(_albedo: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0u8; 128 + 8];
    out[..4].copy_from_slice(b"DDS ");
    out[4..8].copy_from_slice(&124u32.to_le_bytes());
    out[12..16].copy_from_slice(&4u32.to_le_bytes());
    out[16..20].copy_from_slice(&4u32.to_le_bytes());
    out[84..88].copy_from_slice(b"DXT1");
    Ok(out)
}

fn diffuse_dds(albedo: &[u8], metalness: &[u8], name: &str, work: &Path) -> Result<Vec<u8>> {
    let (w, h, a) = convert::decode_dds(albedo)?;
    let (mw, mh, m) = convert::decode_dds(metalness)?;
    let px: Vec<[u8; 4]> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let metal = m[(y * mh / h) * mw + x * mw / w][0];
            let c = convert::diffuse_from_albedo([a[i][0], a[i][1], a[i][2]], metal);
            [c[0], c[1], c[2], a[i][3]]
        })
        .collect();
    if px.iter().all(|p| p[3] == 255) {
        let rgb: Vec<[u8; 3]> = px.iter().map(|p| [p[0], p[1], p[2]]).collect();
        return encode_dxt1(w, h, &rgb, name, true, work);
    }
    // An albedo with cut-outs (DXT5, alpha below 255: the SV-98's netting) keeps its alpha.
    fs::create_dir_all(work)?;
    let stem = name.replace('/', "_");
    let tga = work.join(format!("{stem}.tga"));
    let dds = work.join(format!("{stem}.dds"));
    fs::write(&tga, convert::tga_rgba(w, h, &px)?)?;
    crate::armor::convert_texture(&tga, &dds, crate::manifest::TextureCompression::Dxt5)?;
    let out = crate::duty_026::texture_dds(&fs::read(&dds)?, name, true)?;
    fs::remove_file(&tga)?;
    fs::remove_file(&dds)?;
    Ok(out)
}

/// A 0.69d smoothness map as 0.26g's gloss ([`convert::gloss_from_smoothness`]),
/// DXT1 with mips like a native weapon's, read linear.
fn gloss_dds(smoothness: &[u8], name: &str, work: &Path) -> Result<Vec<u8>> {
    let (w, h, px) = convert::decode_dds(smoothness)?;
    let px: Vec<[u8; 3]> = px.iter().map(|p| [convert::gloss_from_smoothness(p[0]); 3]).collect();
    encode_dxt1(w, h, &px, name, false, work)
}

/// A 0.69d metalness map with its albedo as 0.26g's Fresnel
/// ([`convert::fresnel_from_albedo`]), at the metalness map's size, DXT1 with
/// mips like a native weapon's, read linear.
fn fresnel_dds(metalness: &[u8], albedo: &[u8], name: &str, work: &Path) -> Result<Vec<u8>> {
    let (w, h, m) = convert::decode_dds(metalness)?;
    let (aw, ah, a) = convert::decode_dds(albedo)?;
    let px: Vec<[u8; 3]> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let c = a[(y * ah / h) * aw + x * aw / w];
            [convert::fresnel_from_albedo([c[0], c[1], c[2]], m[i][0]); 3]
        })
        .collect();
    encode_dxt1(w, h, &px, name, false, work)
}

/// Pixels as a game DXT1 .dds: its mips and the sRGB byte 0.26g reads at
/// its end (`srgb` for a diffuse).
fn encode_dxt1(
    w: usize,
    h: usize,
    px: &[[u8; 3]],
    name: &str,
    srgb: bool,
    work: &Path,
) -> Result<Vec<u8>> {
    fs::create_dir_all(work)?;
    let stem = name.replace('/', "_");
    let tga = work.join(format!("{stem}.tga"));
    let dds = work.join(format!("{stem}.dds"));
    fs::write(&tga, convert::tga(w, h, px)?)?;
    crate::armor::convert_texture(&tga, &dds, crate::manifest::TextureCompression::Dxt1)?;
    let out = crate::duty_026::texture_dds(&fs::read(&dds)?, name, srgb)?;
    fs::remove_file(&tga)?;
    fs::remove_file(&dds)?;
    Ok(out)
}

impl Donor069 {
    /// The donor archive (0.69d0's files the guns draw, with
    /// `gameplay/game.options`), composed for `spec`'s guns over `target`
    /// (the stock database and the patches players have; the live rigs and
    /// the native templates). `work` holds the texture encoder's scratch.
    pub fn open(db: &Path, spec: &Spec069, target_layers: &[PathBuf], work: &Path) -> Result<Self> {
        let mut target = ResourceDb::open_layers(target_layers)?;
        let mut donor = Self::empty(db, spec)?;
        for (item, gun) in &spec.guns {
            // The folded model first: the gun's own model's modules and attach points are kept.
            if let Some(path) = &gun.optic_model_path {
                ensure!(
                    !gun.optic,
                    "{item}: its sights are folded already; no optic_model_path"
                );
                let folded = Gun069 {
                    optic: true,
                    model_path: Some(path.clone()),
                    optic_model_path: None,
                    ..gun.clone()
                };
                donor
                    .compose_model(item, &folded, &Body::Whole, &mut target, work)
                    .with_context(|| format!("{item}: folded model"))?;
            }
            donor
                .compose_model(item, gun, &Body::Whole, &mut target, work)
                .with_context(|| format!("{item}: model"))?;
        }
        if work.exists() {
            fs::remove_dir(work).context("the texture encoder left files behind")?;
        }
        // A path the target has is fine only with the same bytes: an earlier port's (the AKMSU's
        // magazine and grip, which the AKMN's 0.69d0 model draws too), served again unchanged.
        let mut clashes = Vec::new();
        for (path, bytes) in &donor.files {
            if target.contains(path) && target.read(path)? != *bytes {
                clashes.push(path.as_str());
            }
        }
        ensure!(
            clashes.is_empty(),
            "the target has these, otherwise; 0.69d0's paths must be new:\n  {}",
            clashes.join("\n  ")
        );
        Ok(donor)
    }

    /// The donor archive with nothing composed yet.
    fn empty(db: &Path, spec: &Spec069) -> Result<Self> {
        let mut db = ResourceDb::open(db)?;
        let mut game = db_config(&mut db, "gameplay/game.options")?;
        let mut looks = BTreeMap::new();
        for (item, gun) in &spec.guns {
            if let Some(plain) = &gun.plain {
                looks.insert(item.clone(), repaint::apply(&mut game, item, plain)?);
            }
        }
        Ok(Self {
            db,
            game,
            files: BTreeMap::new(),
            attach_points: BTreeMap::new(),
            modules: BTreeMap::new(),
            renames: spec.renames.clone(),
            clip_events: spec.clip_events.clone(),
            material_names: BTreeMap::new(),
            texture_names: BTreeMap::new(),
            emission_names: BTreeMap::new(),
            left_out: BTreeSet::new(),
            looks,
            repainted: BTreeMap::new(),
        })
    }

    /// Seats a remodel's 0.69d0 locators (`all`, already on the live bones; `donor`, the same
    /// as 0.69d0 has them) and its body's own vertices (`body`) on the live rig: see [`Seat`].
    /// Returns the bones the rigs bind otherwise.
    #[allow(clippy::too_many_arguments)]
    fn seat(
        &mut self,
        gun: &Gun069,
        modules: &[PlacedModule],
        donor: &[Locator],
        all: &mut [Locator],
        body: &BodyBones,
        bind: &[(String, BindFrame)],
        ship: &[(String, BindFrame)],
        live_model: &str,
        target: &mut ResourceDb,
    ) -> Result<Vec<Seat>> {
        use modules::Frame;
        let frame_of = |frames: &[(String, BindFrame)], bone: &str| {
            frames.iter().find(|(n, _)| n == bone).map(|(_, f)| Frame::of(f.rotation, f.translation))
        };
        let shift = Frame::translation(gun.offset);
        // Each locator's frame in mesh space at 0.69d0's seat and at the live one. A locator
        // on no bone of 0.69d0's (a hand's) is the live model's anyway.
        let mut both: Vec<Option<(Frame, Frame, Frame)>> = vec![];
        for (l, d) in all.iter().zip(donor) {
            let own = Frame::of(d.rotation, d.position);
            both.push(match (frame_of(bind, &d.bone), frame_of(ship, &l.bone)) {
                (Some(theirs), Some(ours)) => Some((own.then(&theirs).then(&shift), own.then(&ours), ours)),
                _ => None,
            });
        }
        // The bones the rigs bind otherwise: a locator's (over 0.5 mm at it, the shift with it),
        // or a live bone that a donor bone carrying the body's own vertices is bound otherwise
        // than ([`BodyBones`]; a bone only 0.69d0 has rides on the body where 0.69d0 places it).
        let mut apart: Vec<(String, f32)> = vec![];
        let mut widen = |bone: &str, mm: f32| match apart.iter_mut().find(|(b, _)| b == bone) {
            Some((_, at)) => *at = at.max(mm),
            None => apart.push((bone.to_owned(), mm)),
        };
        for (at, l) in all.iter().enumerate() {
            if let Some((theirs, ours, _)) = &both[at] {
                let mm = (theirs.apart(ours) * 1000.0) as f32;
                if mm > 0.5 {
                    widen(&l.bone, mm);
                }
            }
        }
        for d in body.carried() {
            let (theirs, ours) = body.frames(d, bind, ship);
            widen(body.live_name(d, ship), (theirs.apart(&ours) * 1000.0) as f32);
        }
        let mut seats: Vec<Seat> = vec![];
        let live_mesh = modules::live_points(target, live_model)?;
        let gaps = |at_theirs: &[[f32; 3]], at_ours: &[[f32; 3]]| {
            (!at_theirs.is_empty()).then(|| {
                (
                    fit::median_gap_mm(at_theirs, &live_mesh),
                    fit::median_gap_mm(at_ours, &live_mesh),
                )
            })
        };
        for (bone, apart_mm) in apart {
            // The gun's own parts on this bone, laid on the live mesh both ways: its baked
            // modules decide; with none, the body's vertices the bone carries, against the live
            // model's own part on that bone: they take the live seat only where they land on it
            // there (median within ON_LIVE_PART_MM) and at least twice as close as at 0.69d0's
            // (a part 0.69d0 shaped otherwise, the Uzi's magazine or the SPAS-12's tube cap,
            // keeps 0.69d0's; so does one the live model has none of, the SPAS-12's loose shell,
            // which our clips would carry to where the MP-153's hides).
            let (mut at_theirs, mut at_ours) = (vec![], vec![]);
            for module in modules.iter().filter(|m| m.baked) {
                let Some(place) = all.iter().position(|x| x.name == module.locator && x.bone == bone) else {
                    continue;
                };
                let Some((theirs, ours, _)) = &both[place] else {
                    continue;
                };
                for mesh in self.donor_meshes(&module.model)? {
                    for p in &mesh.positions {
                        let p = Frame::HALF_TURN.apply(p.map(f64::from));
                        at_theirs.push(theirs.apply(p).map(|c| c as f32));
                        at_ours.push(ours.apply(p).map(|c| c as f32));
                    }
                }
            }
            let mut gaps_mm = gaps(&at_theirs, &at_ours);
            let mut live = gaps_mm.is_some_and(|(theirs, ours)| ours < theirs);
            let index = u8::try_from(ship.iter().position(|(n, _)| *n == bone).context("seat bone")?)?;
            let live_part = modules::live_bone_points(target, live_model, index)?;
            if gaps_mm.is_none() && !live_part.is_empty() {
                for d in body.carried().filter(|d| body.live_name(*d, ship) == bone) {
                    let (theirs, ours) = body.frames(d, bind, ship);
                    let rebound = theirs.inverse().then(&ours);
                    for p in body.positions(d) {
                        at_theirs.push(shift.apply(p).map(|c| c as f32));
                        at_ours.push(rebound.apply(p).map(|c| c as f32));
                    }
                }
                gaps_mm = (!at_theirs.is_empty()).then(|| {
                    (fit::median_gap_mm(&at_theirs, &live_part), fit::median_gap_mm(&at_ours, &live_part))
                });
                live = gaps_mm.is_some_and(|(theirs, ours)| ours < ON_LIVE_PART_MM && 2.0 * ours < theirs);
            }
            seats.push(Seat {
                bone,
                live,
                gaps_mm,
                apart_mm,
            });
        }
        // Each locator rewritten on its live bone for its seat: 0.69d0's with the shift,
        // unless its bone takes the live one.
        for (l, frames) in all.iter_mut().zip(&both) {
            let Some((theirs, ours, ours_bone)) = frames else {
                continue;
            };
            // (Where the rigs agree to the bit, the locator stands as 0.69d0 wrote it.)
            if theirs == ours || seats.iter().any(|s| s.bone == l.bone && s.live) {
                continue;
            }
            let seated = theirs.then(&ours_bone.inverse());
            l.position = seated.t.map(|c| c as f32);
            l.rotation = crate::skeleton_animation::basis_to_euler(&seated.r.map(|row| row.map(|c| c as f32)));
        }
        Ok(seats)
    }

    /// Each gun's attach points for the weapon kit, by 0.69d0 item.
    pub fn attach_points(&self) -> &BTreeMap<String, Vec<AttachPoint>> {
        &self.attach_points
    }

    /// Each gun's bundled and default modules, baked or left out.
    pub fn modules(&self) -> &BTreeMap<String, Vec<PlacedModule>> {
        &self.modules
    }

    /// The donor archive's path for `path`: its own, or the one a rename
    /// moved to it.
    fn source(&self, path: &str) -> String {
        match self.renames.donor_path(path) {
            Some(old) if !self.db.contains(path) => old,
            _ => path.to_owned(),
        }
    }

    /// `v` with the clips and sounds it names moved as [`Renames`] says.
    fn renamed(&self, v: &mut V) {
        let db = &self.db;
        self.renames.apply(v, &|path: &str| db.contains(path));
    }

    fn weapon(&self, item: &str) -> Result<&V> {
        get(&self.game, &format!("weapons.{item}"))
            .with_context(|| format!("0.69d0 has no weapons.{item}"))
    }

    fn put(&mut self, path: String, bytes: Vec<u8>) -> Result<()> {
        ensure!(
            self.files.insert(path.clone(), bytes).is_none(),
            "{path} made twice"
        );
        Ok(())
    }

    /// The gun's modules in their attach order (bundled, then default), each
    /// at the locator its slot names after the slot overrides of the baked
    /// modules before it.
    /// What 0.69d0's optics (its `_scope` and `_collimator` modules; a rail adapter and the A-545's
    /// brake change slots too) do to the gun they attach to, every optic the same: the slots they
    /// swap to their modules' `model_param1` (`slots_to_change_param`, param 1: the iron sights
    /// folded) and the slots they take (`slots_to_attach_to`: a module there, the M4A1's rear
    /// sight, makes way).
    fn optic_slots(&self) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
        let Some(V::Named(modules)) = get(&self.game, "weapon_modules") else {
            bail!("0.69d0's game.options has no weapon_modules");
        };
        let (mut folded, mut taken) = (BTreeSet::new(), BTreeSet::new());
        for m in modules {
            if !(m.name.ends_with("_scope") || m.name.ends_with("_collimator")) {
                continue;
            }
            let changes = list(get(&m.value, "attach_params.slots_to_change_param"));
            for c in changes {
                if int_of(c.named("param"))? == 1 {
                    folded.insert(string_of(c.named("id"))?.to_owned());
                }
            }
            if !changes.is_empty() {
                for a in list(m.value.named("slots_to_attach_to")) {
                    taken.insert(string_of(a.named("slot"))?.to_owned());
                }
            }
        }
        Ok((folded, taken))
    }

    fn placed_modules(&self, item: &str, gun: &Gun069) -> Result<Vec<PlacedModule>> {
        let w = self.weapon(item)?;
        let mut slots: BTreeMap<String, String> = BTreeMap::new();
        for slot in list(w.named("slots")) {
            slots.insert(
                string_of(slot.named("id"))?.into(),
                string_of(slot.named("locator"))?.into(),
            );
        }
        // Each module with the slot its entry names, if it names one (the A-545's two magazines:
        // `mag1` and `mag2`).
        let mut entries: Vec<(String, Option<String>)> = vec![];
        for kind in ["bundled_modules", "default_modules"] {
            for m in list(w.named(kind)) {
                let slot = match m.named("slot") {
                    Some(v) => Some(string_of(Some(v))?.to_owned()),
                    None => None,
                };
                entries.push((string_of(m.named("module"))?.to_owned(), slot));
            }
        }
        for id in &gun.separable {
            ensure!(
                entries.iter().any(|(e, _)| e == id),
                "{item}: {id} is none of its modules"
            );
        }
        entries.retain(|(id, _)| !gun.is_fixed(id));
        for (id, slot) in &gun.fixed {
            entries.push((id.clone(), Some(slot.clone())));
        }
        let (folded, taken) = if gun.optic {
            self.optic_slots()?
        } else {
            Default::default()
        };
        let mut out = vec![];
        for (id, named_slot) in entries {
            let module = get(&self.game, &format!("weapon_modules.{id}"))
                .with_context(|| format!("0.69d0 has no weapon_modules.{id}"))?;
            let model_of = |key: &str| -> Result<Option<String>> {
                Ok(
                    match get(module, &format!("exceptions.{item}.{key}")).or(module.named(key)) {
                        Some(v) => Some(string_of(Some(v))?.to_owned()),
                        None => None,
                    },
                )
            };
            let model = model_of("model")?.with_context(|| format!("{id} has no model"))?;
            // The first of its slots the gun has (an AK magazine fits three, an optic up to nine);
            // a separable module none of whose slots the gun has is left out (the VSK-94
            // Premium's foregrip).
            let candidates = list(module.named("slots_to_attach_to"))
                .iter()
                .map(|a| string_of(a.named("slot")).map(str::to_owned))
                .collect::<Result<Vec<_>>>()?;
            ensure!(!candidates.is_empty(), "{id} attaches to no slot");
            // A premium can bundle a part which is also the live gun's fixed muzzle.
            // Leave it off during measurement, then draw it at the explicit fixed slot.
            let baked = gun.is_fixed(&id) || !gun.separable.contains(&id);
            let Some(slot) = named_slot
                .as_ref()
                .filter(|s| slots.contains_key(*s))
                .or_else(|| candidates.iter().find(|s| slots.contains_key(*s)))
            else {
                ensure!(
                    !baked,
                    "{item}: {id}: none of its slots {candidates:?} has a locator"
                );
                continue;
            };
            if baked && taken.contains(slot) {
                continue;
            }
            let locator = slots[slot].clone();
            let model = match model_of("model_param1")? {
                Some(folded_model) if baked && folded.contains(slot) => folded_model,
                _ => model,
            };
            ensure!(
                !(baked
                    && is_attachment(&id, &model)
                    && !gun.bake.contains(&id)
                    && !gun.is_fixed(&id)),
                "{item}: {id} ({model}) is an attachment, not structural; list it as separable"
            );
            if baked {
                for key in ["slots_to_override", "slots_to_add"] {
                    for o in list(get(module, &format!("attach_params.{key}"))) {
                        slots.insert(
                            string_of(o.named("id"))?.into(),
                            string_of(o.named("locator"))?.into(),
                        );
                    }
                }
            }
            out.push(PlacedModule {
                id,
                model,
                locator,
                baked,
            });
        }
        Ok(out)
    }

    /// The gun's model at 0.69d0's model path; returns the materials it draws.
    #[allow(clippy::too_many_lines)]
    fn compose_model(
        &mut self,
        item: &str,
        gun: &Gun069,
        body: &Body,
        target: &mut ResourceDb,
        work: &Path,
    ) -> Result<Composed> {
        let w = self.weapon(item)?.clone();
        let root = format!(
            "models/{}.skinned_model",
            string_of(get(&w, "object.model"))?
        );
        // Where the model is written: 0.69d0's path, or a remodel's own (new to the target).
        let out = match &gun.model_path {
            Some(path) => {
                let out = format!("models/{}.skinned_model", body_path(path, body));
                ensure!(
                    !target.contains(&format!("{out}/settings")),
                    "{out}: the target has it; a remodel's model path must be new"
                );
                out
            }
            None => {
                ensure!(
                    !matches!(body, Body::Bare(_)),
                    "{item}: a bare body needs a model_path of its own"
                );
                root.clone()
            }
        };
        let bind_bytes = self.db.read(&format!("{root}/render/bind_pose"))?;
        let bind = bind_pose(&bind_bytes)?;
        let properties = db_config(&mut self.db, &format!("{root}/render/export_properties"))?;
        let mut all = locators(&properties)?;
        let donor_locators = all.clone();
        // On a live rig, each donor bone's live bone (`Gun069::bone_map`); else each its own.
        let mut bone_of: Vec<u32> = (0..bind.len() as u32).collect();
        // Whether a donor bone has a live bone of its own; one that has none rides on the body.
        let mut own_bone = vec![true; bind.len()];
        if let Rig::Live(model) = &gun.rig {
            let live: Vec<String> = bind_pose(&target.read(&format!("{model}/render/bind_pose"))?)?
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            let offset = live
                .iter()
                .position(|n| n == "offset")
                .context("the live rig has no offset bone")?;
            for (i, (name, _)) in bind.iter().enumerate() {
                let want = gun.bone_map.get(name).unwrap_or(name);
                let found = live.iter().position(|n| n == want);
                own_bone[i] = i == 0 || found.is_some();
                bone_of[i] = if i == 0 { 0 } else { found.unwrap_or(offset) as u32 };
            }
            // (a locator on no donor bone, the AK-12's hand locators', is the live model's anyway)
            for l in &mut all {
                if let Some(i) = bind.iter().position(|(n, _)| *n == l.bone) {
                    l.bone_idx = bone_of[i] as i32;
                    l.bone = live[bone_of[i] as usize].clone();
                }
            }
        }
        // The bind pose shipped: the live model's for a live rig (its clips
        // are written for it), else the donor's.
        let (ship_bind, live_props, skeleton_file) = match &gun.rig {
            Rig::Live(model) => {
                let live = target.read(&format!("{model}/render/bind_pose"))?;
                let props = parse_config(
                    target,
                    &format!("{model}/render/export_properties"),
                    "live rig",
                )?
                .root;
                let skeleton =
                    parse_config(target, &format!("{model}/skeleton"), "live skeleton")?.root;
                (live, Some(props), skeleton)
            }
            Rig::Donor => (
                bind_bytes.clone(),
                None,
                db_config(&mut self.db, &format!("{root}/skeleton"))?,
            ),
        };
        let ship_bones = bind_pose(&ship_bind)?;
        let modules = self.placed_modules(item, gun)?;
        // The body's own surfaces, on 0.69d0's bones and at 0.69d0's place until seated.
        let settings = db_config(&mut self.db, &format!("{root}/settings"))?;
        let mut surfaces: Vec<(String, Skinned, String)> = vec![];
        for surface in list(get(&settings, "lod_hierrarchy.LOD0.surfaces")) {
            let surface = string_of(Some(surface))?;
            let material = string_of(get(
                &settings,
                &format!("material_settings.{surface}.material_name"),
            ))?;
            let bytes = self
                .db
                .read(&format!("{root}/render/{surface}/converted_model"))?;
            let mesh = convert::skinned_069_to_026(&bytes, bind.len())?;
            surfaces.push((surface.into(), mesh, material.into()));
        }
        let frame = |f: &BindFrame| modules::Frame::of(f.rotation, f.translation);
        let rebinds: Vec<bool> = (0..bind.len())
            .map(|d| own_bone[d] && frame(&bind[d].1).apart(&frame(&ship_bones[bone_of[d] as usize].1)) > 0.0005)
            .collect();
        // A remodel's locators and the body's vertices are seated on the live rig by what lies
        // on the live mesh (`seat`); a port's stay as they are (its shift is none).
        let seats = match (&gun.rig, &gun.model_path) {
            (Rig::Live(live), Some(_)) => {
                let body = BodyBones {
                    meshes: &surfaces,
                    bone_of: &bone_of,
                    rebinds: &rebinds,
                };
                self.seat(gun, &modules, &donor_locators, &mut all, &body, &bind, &ship_bones, live, target)?
            }
            _ => {
                let shift = mesh_from_bind(gun.offset);
                for l in &mut all {
                    for (p, s) in l.position.iter_mut().zip(shift) {
                        *p += s;
                    }
                }
                vec![]
            }
        };
        let all = all;
        let find = |name: &str| {
            all.iter()
                .find(|l| l.name == name)
                .with_context(|| format!("{item} has no {name} locator"))
        };
        // Each vertex on its live bone: laid on the live mesh by the gun's shift, or, on a bone
        // whose seat is the live one, at its place from that bone as 0.69d0 has it from its own
        // (the Vityaz's magazine, which 0.69d0 binds 15 cm ahead of the well, its clips taking
        // it back). The body measured for the shift is 0.69d0's as it is.
        let measure = matches!(body, Body::Measure);
        let rebound: Vec<Option<modules::Frame>> = (0..bind.len())
            .map(|d| {
                let seat = seats.iter().find(|s| s.live && s.bone == ship_bones[bone_of[d] as usize].0);
                (!measure && rebinds[d] && seat.is_some()).then(|| frame(&bind[d].1).inverse().then(&frame(&ship_bones[bone_of[d] as usize].1)))
            })
            .collect();
        for (_, mesh, _) in &mut surfaces {
            for v in &mut mesh.vertices {
                let d = u32::from_le_bytes(v[12..16].try_into()?) as usize;
                match &rebound[d] {
                    Some(frame) => convert::move_vertex(v, &frame.r, frame.t),
                    None => {
                        for k in 0..3 {
                            let at = 4 * k;
                            let p = f32::from_le_bytes(v[at..at + 4].try_into()?) + gun.offset[k];
                            v[at..at + 4].copy_from_slice(&p.to_le_bytes());
                        }
                    }
                }
                v[12..16].copy_from_slice(&bone_of[d].to_le_bytes());
            }
        }
        // A paint on the plain gun's model: each surface in the look of the paint's model, moved as
        // the body is, and of the modules that covered it, placed at their slots.
        if let Some(looks) = self.looks.get(item).cloned()
            && let Some(own) = &looks.model
        {
            let mut sources: Vec<(Skinned, String, bool)> = vec![];
            for (mut mesh, material) in self.model_surfaces(own)? {
                for v in &mut mesh.vertices {
                    let d = u32::from_le_bytes(v[12..16].try_into()?) as usize;
                    match rebound.get(d).with_context(|| format!("{own}: a vertex on bone {d}, past {item}'s"))? {
                        Some(frame) => convert::move_vertex(v, &frame.r, frame.t),
                        None => {
                            for k in 0..3 {
                                let at = 4 * k;
                                let p = f32::from_le_bytes(v[at..at + 4].try_into()?) + gun.offset[k];
                                v[at..at + 4].copy_from_slice(&p.to_le_bytes());
                            }
                        }
                    }
                }
                sources.push((mesh, material, false));
            }
            let slots: BTreeMap<String, String> = list(w.named("slots"))
                .iter()
                .map(|slot| Ok((string_of(slot.named("id"))?.to_owned(), string_of(slot.named("locator"))?.to_owned())))
                .collect::<Result<_>>()?;
            // A covering or tucking module's surfaces, placed at its slot as a baked one is.
            let mut placed = |id: &str, named: &Option<String>| -> Result<Vec<(Skinned, String)>> {
                let module = get(&self.game, &format!("weapon_modules.{id}")).with_context(|| format!("0.69d0 has no weapon_modules.{id}"))?;
                let candidates = list(module.named("slots_to_attach_to")).iter().map(|a| string_of(a.named("slot")).map(str::to_owned)).collect::<Result<Vec<_>>>()?;
                let slot = named.iter().chain(&candidates).find(|s| slots.contains_key(*s)).with_context(|| format!("{item}: no slot of {id} has a locator"))?;
                let loc = find(&slots[slot])?;
                let at = socket(loc, &ship_bones)?;
                let bone = ship_bones.iter().position(|(n, _)| *n == loc.bone).context("socket bone")? as u32;
                self.module_surfaces(item, id, at.rotation, at.origin, bone)
            };
            for (id, named) in &looks.covers {
                sources.extend(placed(id, named)?.into_iter().map(|(m, material)| (m, material, true)));
            }
            let mut shells = vec![];
            for (id, named) in &looks.tucks {
                shells.extend(placed(id, named)?.into_iter().map(|(m, _)| m));
            }
            for (name, mesh, material) in &mut surfaces {
                *material = self.look(item, name, mesh, material, &sources)?;
            }
            // The plain model beneath the modules over it that stay (after its look: the UVs are
            // what the look is made on, the place only where it shows).
            if !shells.is_empty() {
                let under: Vec<&Skinned> = shells.iter().collect();
                let own: Vec<&Skinned> = sources.iter().filter(|(_, _, cover)| !cover).map(|(m, _, _)| m).collect();
                for (_, mesh, _) in &mut surfaces {
                    repaint::tuck(mesh, &under, &own);
                }
            }
        }
        let mut attach: Vec<AttachPoint> = vec![];
        for module in &modules {
            let loc = find(&module.locator)?;
            if !module.baked {
                attach.push(AttachPoint {
                    locator: loc.name.clone(),
                    bone: loc.bone.clone(),
                    position: loc.position,
                    module: Some(module.id.clone()),
                });
                continue;
            }
            if body.leaves_out(&module.id, &module.locator) {
                continue;
            }
            let path = format!("models/{}.model", module.model);
            let msettings = db_config(&mut self.db, &format!("{path}/settings"))?;
            // In the game a bone's vertices are drawn at clip * bind^-1 of
            // the shipped rig; 0.69d0 drew the module at clip * locator. So
            // the module sits at the shipped bind frame of its bone (the live
            // rig's on a live rig: the AKMSU's magazine bone rests 15 cm off
            // in 0.69d0's bind pose, where the AK clips never take it).
            // Every module of a slot is authored in the slot's frame (the
            // PPSh's 30-round box and 71-round drum alike: rounds along the
            // bore, the neck in the well), so none is turned beyond it; the
            // slot's own turn and its bone's are the engine's (`socket`).
            let at = socket(loc, &ship_bones)?;
            let bone = ship_bones
                .iter()
                .position(|(n, _)| *n == loc.bone)
                .context("socket bone")? as u32;
            // A plain module standing for the paint's: that one's surfaces at the same place.
            let paints = match self.looks.get(item).and_then(|l| l.modules.get(&module.id)).cloned() {
                Some(theirs) => Some(self.module_surfaces(item, &theirs, at.rotation, at.origin, bone)?.into_iter().map(|(m, material)| (m, material, false)).collect::<Vec<_>>()),
                None => None,
            };
            for (surface, material) in lod0_surfaces(&msettings, &path)? {
                let bytes = self
                    .db
                    .read(&format!("{path}/render/{surface}/converted_model"))?;
                let mesh = convert::static_069_to_skinned(&bytes, at.rotation, at.origin, bone)?;
                let module_name = module.model.rsplit('/').next().unwrap();
                // The same module twice (the A-545's magazines) is named by its locator too.
                let mut name = format!("{module_name}_{surface}");
                if surfaces.iter().any(|(n, _, _)| *n == name) {
                    name = format!("{module_name}_{}_{surface}", module.locator);
                }
                ensure!(
                    !surfaces.iter().any(|(n, _, _)| *n == name),
                    "{item}: two surfaces {name}"
                );
                let material = match &paints {
                    Some(sources) => self.look(item, &name, &mesh, &material, sources)?,
                    None => material,
                };
                surfaces.push((name, mesh, material));
            }
        }
        if matches!(body, Body::Measure) {
            let points = surfaces
                .iter()
                .flat_map(|(_, mesh, _)| (0..mesh.vertices.len()).map(|i| mesh.position(i)))
                .collect();
            return Ok(Composed {
                points,
                donor_bind: bind,
                donor_locators,
                seats,
                ..Composed::default()
            });
        }
        for name in ATTACH_LOCATORS {
            if let Ok(loc) = find(name)
                && !attach.iter().any(|a| a.locator == name)
            {
                attach.push(AttachPoint {
                    locator: loc.name.clone(),
                    bone: loc.bone.clone(),
                    position: loc.position,
                    module: None,
                });
            }
        }

        // Locators: 0.26g's contract made from the donor's geometry (the
        // bare barrel's end is `muzzle_point`, where 0.69d0 mounts its
        // devices; a gun with no device slot, the PPSh's compensator jacket,
        // fires from its `fire_point`), and the hand locators (the live
        // model's on a live rig).
        let live_has = |name: &str| -> Result<bool> {
            Ok(match &live_props {
                Some(live) => locators(live)?.iter().any(|l| l.name == name),
                None => false,
            })
        };
        let muzzle = find("muzzle_point").or_else(|_| find("fire_point"))?;
        let aim = find("aim")?;
        // A gun with no scope rail draws its scope at the eye, on the gun's
        // body: 0.69d0's aim hangs on the root bone, which the clips leave
        // behind when they move the gun (the AKMSU's reload, 2026-11-16).
        let scope = match ["scope_picatinnyrail_point", "picatinny_scope_point"]
            .iter()
            .find_map(|n| find(n).ok())
        {
            Some(rail) => rail.clone(),
            // (A remodel whose live model has a scope point takes that one below: the
            // eye will do until then, whatever bone it hangs on.)
            None => match on_body(aim, &ship_bones) {
                Ok(on_body) => on_body,
                Err(_) if gun.model_path.is_some() && live_has("scope_point")? => aim.clone(),
                Err(e) => return Err(e),
            },
        };
        let handguard = ["handguard_point", "forend_point", "LeftHand_idle"]
            .iter()
            .find_map(|n| find(n).ok())
            .context("no handguard locator")?;
        let mut locs = vec![
            Locator {
                name: "aim".into(),
                ..aim.clone()
            },
            Locator {
                name: "barrel_point".into(),
                rotation: [0.0; 3],
                ..muzzle.clone()
            },
            Locator {
                name: "scope_point".into(),
                rotation: [0.0; 3],
                ..scope
            },
            Locator {
                name: "handguard_point".into(),
                rotation: [0.0; 3],
                ..handguard.clone()
            },
        ];
        match &live_props {
            Some(live) => locs.extend(
                locators(live)?
                    .into_iter()
                    .filter(|l| !CONTRACT.contains(&l.name.as_str())),
            ),
            None => locs.extend(all.iter().filter(|l| is_hand_locator(&l.name)).cloned()),
        }
        ensure!(
            locs.iter().filter(|l| l.name.ends_with("_idle")).count() == 32,
            "{item}: not 32 idle hand locators"
        );
        // A remodelled live gun keeps the live model's aim, scope, barrel and handguard points: its
        // scope items and variants (their eyes too), its muzzle flash and kit devices are placed at
        // them, for our clips' pose. 0.69d0's aim is the eye itself for 0.69d0's own pose (0.69d0 has
        // no aim_offset; its pistols' sits 40 cm behind the grip; the UMP-45's body is posed 3 cm
        // aside from its aim bone by our clip). Where the live model has none of a point (a pistol's
        // handguard point, the Kedr's scope point), 0.69d0's stays.
        if let (Some(_), Some(live)) = (&gun.model_path, &live_props) {
            for theirs in locators(live)? {
                if let Some(ours) = locs
                    .iter_mut()
                    .find(|l| l.name == theirs.name && CONTRACT.contains(&l.name.as_str()))
                {
                    if ours.name == "aim" && gun.aim_069 {
                        ensure!(
                            ours.bone == theirs.bone,
                            "{item}: 0.69d0's aim is on {}, the live one on {}",
                            ours.bone,
                            theirs.bone
                        );
                        ours.position[2] = theirs.position[2];
                    } else {
                        *ours = theirs;
                    }
                }
            }
        }
        // A remodelled live gun keeps 0.69d0's slot locators as well (its rails, muzzle and grip
        // points, at 0.69d0's names), for the attachments made for it later.
        if gun.model_path.is_some() {
            for l in &all {
                if !is_hand_locator(&l.name) && !locs.iter().any(|x| x.name == l.name) {
                    locs.push(l.clone());
                }
            }
        }
        // A surface 0.69d0 draws in its forward stage alone that is no light has no material of
        // ours (a weapon's is the AK-12's deferred one): left out of both bodies, named in the
        // record's `left_out`. One that is a light (the A-545 "NY 2018" garland's lamp glass)
        // stays, a deferred surface that emits its map ([`Look069::Light`]).
        let mut kept = Vec::with_capacity(surfaces.len());
        for (surface, mesh, material) in surfaces {
            // (a repainted part's material is its own plain part's, made)
            let read = self.repainted.get(&material).map_or(&material, |r| &r.base).clone();
            let path = format!("material_instances/{read}.material");
            let source = db_config(&mut self.db, &path)?;
            if matches!(Look069::of(&source, &path)?, Look069::Unlit) {
                self.left_out.insert(format!("{item}:{surface}"));
                continue;
            }
            kept.push((surface, mesh, material));
        }
        let mut surfaces = kept;
        // The materials, each at its final name (compose_material: 0.69d0's, or its own where
        // 0.26g has another file at that path).
        for (_, _, material) in &mut surfaces {
            let name = material.clone();
            *material = self
                .compose_material(&name, target, work)
                .with_context(|| format!("material {name}"))?;
        }

        // Files.
        let mut native = parse_config(target, SETTINGS_TEMPLATE, "native rifle settings")?.root;
        native.set_path(
            "lod_hierrarchy",
            V::Named(vec![field(
                "LOD0",
                V::Named(vec![field(
                    "surfaces",
                    V::Indexed(surfaces.iter().map(|(n, _, _)| s(n)).collect()),
                )]),
            )]),
        )?;
        native.set_path(
            "material_settings",
            V::Named(
                surfaces
                    .iter()
                    .map(|(n, _, m)| {
                        field(
                            n,
                            V::Named(vec![
                                field("material_name", s(m)),
                                field("used_in_portals", V::Boolean(false)),
                            ]),
                        )
                    })
                    .collect(),
            ),
        )?;
        self.put(format!("{out}/settings"), encode(native)?)?;
        self.put(format!("{out}/skeleton"), encode(skeleton_file)?)?;
        self.put(format!("{out}/render/bind_pose"), ship_bind)?;
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for (name, mesh, _) in &surfaces {
            let (a, b) = mesh.bounds();
            // Boxes are written in the bind frame, as the rig's (and native) ones.
            let (a, b) = (mesh_from_bind(a), mesh_from_bind(b));
            let (a, b) = (
                [a[0].min(b[0]), a[1], a[2].min(b[2])],
                [a[0].max(b[0]), b[1], a[2].max(b[2])],
            );
            for k in 0..3 {
                lo[k] = lo[k].min(a[k]);
                hi[k] = hi[k].max(b[k]);
            }
            let props = V::Named(vec![
                field(
                    "source",
                    V::Named(vec![
                        field("indices", V::Integer(i32::try_from(mesh.indices.len())?)),
                        field(
                            "primitives",
                            V::Integer(i32::try_from(mesh.indices.len() / 3)?),
                        ),
                        field("mesh_name", s(format!("|{item}|0.69d0|{name}"))),
                        field("texture_name", s("")),
                        field("vertices", V::Integer(i32::try_from(mesh.vertices.len())?)),
                    ]),
                ),
                field("type", V::Integer(44)),
                field("version", V::Integer(0)),
                field(
                    "bounding_box",
                    V::Named(vec![field("max", V::Float3(b)), field("min", V::Float3(a))]),
                ),
            ]);
            self.put(
                format!("{out}/render/{name}/export_properties"),
                encode(props)?,
            )?;
            self.put(
                format!("{out}/render/{name}/converted_model"),
                mesh.to_bytes()?,
            )?;
        }
        let props = V::Named(vec![
            field("src_filename", s(format!("Survarium 0.69d0: {root}"))),
            field("type", V::Integer(40)),
            field("version", V::Integer(0)),
            field(
                "locators",
                V::Indexed(locs.iter().map(locator_value).collect()),
            ),
            field(
                "bounding_box",
                V::Named(vec![
                    field("max", V::Float3(hi)),
                    field("min", V::Float3(lo)),
                ]),
            ),
        ]);
        self.put(format!("{out}/render/export_properties"), encode(props)?)?;
        if matches!(body, Body::Whole) {
            self.attach_points.insert(item.into(), attach);
            self.modules.insert(item.into(), modules);
        }
        Ok(Composed {
            donor_bind: bind,
            ship_bind: ship_bones,
            donor_locators,
            slots: all.clone(),
            locators: locs,
            points: vec![],
            seats,
        })
    }

    /// A 0.69d0 skinned model's LOD0 surfaces and their materials, as 0.69d0 has them.
    fn model_surfaces(&mut self, model: &str) -> Result<Vec<(Skinned, String)>> {
        let root = format!("models/{model}.skinned_model");
        let settings = db_config(&mut self.db, &format!("{root}/settings"))?;
        let bones = bind_pose(&self.db.read(&format!("{root}/render/bind_pose"))?)?.len();
        let mut out = vec![];
        for surface in list(get(&settings, "lod_hierrarchy.LOD0.surfaces")) {
            let surface = string_of(Some(surface))?;
            let material = string_of(get(&settings, &format!("material_settings.{surface}.material_name")))?.to_owned();
            let bytes = self.db.read(&format!("{root}/render/{surface}/converted_model"))?;
            out.push((convert::skinned_069_to_026(&bytes, bones)?, material));
        }
        Ok(out)
    }

    /// Module `id`'s surfaces (its model on `item`) and their materials, placed as a baked one is.
    fn module_surfaces(
        &mut self,
        item: &str,
        id: &str,
        rotation: [[f32; 3]; 3],
        origin: [f32; 3],
        bone: u32,
    ) -> Result<Vec<(Skinned, String)>> {
        let module = get(&self.game, &format!("weapon_modules.{id}")).with_context(|| format!("0.69d0 has no weapon_modules.{id}"))?;
        let model = string_of(get(module, &format!("exceptions.{item}.model")).or(module.named("model")))?.to_owned();
        let path = format!("models/{model}.model");
        let settings = db_config(&mut self.db, &format!("{path}/settings"))?;
        let mut out = vec![];
        for (surface, material) in lod0_surfaces(&settings, &path)? {
            let bytes = self.db.read(&format!("{path}/render/{surface}/converted_model"))?;
            out.push((convert::static_069_to_skinned(&bytes, rotation, origin, bone)?, material));
        }
        Ok(out)
    }

    /// The material a plain part's surface `name` of paint `item` draws: the material of the
    /// paint's surface that is the same (`repaint::same`), its own when every surface of the paint's
    /// part draws that one too, else one made in the look of the
    /// paint's surfaces where they lie ([`repaint::transfer`]), at `weapons/remodel_069/<item>/<name>`.
    fn look(&mut self, item: &str, name: &str, mesh: &Skinned, material: &str, sources: &[(Skinned, String, bool)]) -> Result<String> {
        if let Some((_, theirs, _)) = sources.iter().find(|(m, _, cover)| !cover && repaint::same(m, mesh)) {
            return Ok(theirs.clone());
        }
        // The paint's surfaces in the plain part's own material: the same paint (the TOZ-122
        // "Leather"'s model, which differs from the plain one only under its leather).
        if sources.iter().all(|(_, theirs, cover)| *cover || theirs == material) {
            return Ok(material.to_owned());
        }
        let made = format!("weapons/remodel_069/{item}/{name}");
        if !self.repainted.contains_key(&made) {
            let base = self.maps_of(material)?;
            let mut looks: BTreeMap<String, repaint::Maps> = BTreeMap::new();
            for (_, m, _) in sources {
                if !looks.contains_key(m) {
                    looks.insert(m.clone(), self.maps_of(m)?);
                }
            }
            let painted: Vec<repaint::Painted> = sources.iter().map(|(mesh, m, cover)| repaint::Painted { mesh, maps: &looks[m], cover: *cover }).collect();
            let maps = repaint::transfer(mesh, &base, &painted).with_context(|| format!("{item}: {name} in the paint's look"))?;
            self.repainted.insert(made.clone(), Repainted { base: material.to_owned(), maps });
        }
        Ok(made)
    }

    /// A donor material's effect.
    fn effect_of(&mut self, material: &str) -> Result<V> {
        let path = format!("material_instances/{material}.material");
        let source = db_config(&mut self.db, &path)?;
        get(&source, "material.g_stage.effect").cloned().with_context(|| format!("{path} has no g_stage effect"))
    }

    /// A donor material's albedo, metalness (none: not metal) and smoothness (none: half) maps.
    fn maps_of(&mut self, material: &str) -> Result<repaint::Maps> {
        let effect = self.effect_of(material)?;
        let mut image = |role: &str, none: u8| -> Result<repaint::Image> {
            match map_name(&effect, role) {
                Some(t) if self.db.contains(&format!("textures/{t}.dds")) => {
                    let (w, h, px) = convert::decode_dds(&self.db.read(&format!("textures/{t}.dds"))?)?;
                    Ok(repaint::Image { w, h, px })
                }
                _ => {
                    ensure!(role != "t_albedo", "{material} binds no albedo");
                    Ok(repaint::Image::filled(4, 4, [none, none, none, 255]))
                }
            }
        };
        Ok(repaint::Maps { albedo: image("t_albedo", 0)?, metalness: image("t_metalness", 0)?, smoothness: image("t_smoothness", 128)? })
    }

    /// A texture a repainted material binds (`<material>_<role's end>`): its made map, and the
    /// part's own texture of that role (else its albedo) whose options it takes.
    fn repainted_texture(&mut self, texture: &str) -> Result<Option<(repaint::Image, String)>> {
        for (role, end) in REPAINTED_ROLES {
            let Some(name) = texture.strip_suffix(&format!("_{end}")) else { continue };
            let Some(made) = self.repainted.get(name) else { continue };
            let image = match role {
                "t_albedo" => made.maps.albedo.clone(),
                "t_metalness" => made.maps.metalness.clone(),
                _ => made.maps.smoothness.clone(),
            };
            let base = made.base.clone();
            let effect = self.effect_of(&base)?;
            let own = map_name(&effect, role)
                .filter(|t| self.db.contains(&format!("textures/{t}.options")))
                .or_else(|| map_name(&effect, "t_albedo"))
                .with_context(|| format!("{base} binds no albedo"))?;
            return Ok(Some((image, own)));
        }
        Ok(None)
    }

    fn texture_exists(&mut self, texture: &str) -> Result<bool> {
        Ok(self.repainted_texture(texture)?.is_some() || self.db.contains(&format!("textures/{texture}.dds")))
    }

    fn texture_dds(&mut self, texture: &str) -> Result<Vec<u8>> {
        match self.repainted_texture(texture)? {
            Some((image, _)) => Ok(convert::rgba_dds(image.w, image.h, &image.px)),
            None => self.db.read(&format!("textures/{texture}.dds")),
        }
    }

    fn texture_options(&mut self, texture: &str) -> Result<V> {
        let from = match self.repainted_texture(texture)? {
            Some((_, own)) => own,
            None => texture.to_owned(),
        };
        db_config(&mut self.db, &format!("textures/{from}.options"))
    }

    /// A donor emission map as 0.26g's G-buffer emission reads it: the donor's texels (both
    /// builds' DXT1), its own sRGB, the Bulwark mask's emission options. At the donor's name,
    /// `<name>_emission` where a map of another role has that name (a light's albedo), and
    /// `_069` after it where the target has another file there.
    fn emission_map(&mut self, texture: &str, target: &mut ResourceDb) -> Result<String> {
        if let Some(done) = self.emission_names.get(texture) {
            return Ok(done.clone());
        }
        let srgb = match get(&self.texture_options(texture)?, "options.srgb") {
            Some(V::Integer(0)) => false,
            Some(V::Integer(1)) => true,
            other => bail!("{texture}: srgb {other:?}"),
        };
        let bytes = crate::duty_026::texture_dds(&self.texture_dds(texture)?, texture, srgb)?;
        let mut options = parse_config(target, EMISSION_OPTIONS, "the Bulwark mask's emission options")?.root;
        ensure!(get(&options, "options.srgb").is_some(), "{EMISSION_OPTIONS}: no options.srgb");
        options.set_path("options.srgb", V::Integer(i32::from(srgb)))?;
        let options = encode(options)?;
        let name = if self.texture_names.contains_key(texture) {
            format!("{texture}_emission")
        } else {
            texture.to_owned()
        };
        let own = differs(target, &format!("textures/{name}.dds"), &bytes)?
            || differs(target, &format!("textures/{name}.options"), &options)?;
        let final_name = if own { format!("{name}_069") } else { name };
        self.put(format!("textures/{final_name}.dds"), bytes)?;
        self.put(format!("textures/{final_name}.options"), options)?;
        self.emission_names.insert(texture.to_owned(), final_name.clone());
        Ok(final_name)
    }

    /// A donor material on the native AK-12's, its four PBR maps fitted to
    /// 0.26g's diffuse, normal, gloss and Fresnel (at the donor's paths). The
    /// detail normal stays the template's (`det/weap_nmap`, the one 0.69d0's
    /// weapons name too; the cartridges name another). Returns its name: the
    /// donor's, or `<name>_069` where the target has another file there (a
    /// live gun remodelled: 0.26g's older material of the same name); a
    /// texture likewise. The same bytes (an earlier port's) keep the name.
    fn compose_material(
        &mut self,
        name: &str,
        target: &mut ResourceDb,
        work: &Path,
    ) -> Result<String> {
        if let Some(done) = self.material_names.get(name) {
            return Ok(done.clone());
        }
        let path = format!("material_instances/{name}.material");
        let source = match self.repainted.get(name).map(|r| r.base.clone()) {
            // A plain part in a paint's look: its own material, the made maps bound.
            Some(base) => {
                let mut source = db_config(&mut self.db, &format!("material_instances/{base}.material"))?;
                for (role, end) in REPAINTED_ROLES {
                    source.set_path(&format!("material.g_stage.effect.{role}.value"), s(&format!("{name}_{end}")))?;
                }
                source
            }
            None => db_config(&mut self.db, &path)?,
        };
        let (effect, emission, light) = match Look069::of(&source, &path)? {
            Look069::Lit { effect, emission } => (effect, emission, false),
            // A light's albedo is its own map: by day a coloured bead, in the dark its glow.
            Look069::Light(emission) => {
                let map = emission.texture.as_deref().context("a light has its map (Look069::of)")?;
                let albedo = V::Named(vec![field("value", s(map))]);
                (V::Named(vec![field("t_albedo", albedo)]), Some(emission), true)
            }
            Look069::Unlit => bail!("{path}: no g_stage effect, and no light"),
        };
        let mut material = parse_config(target, MATERIAL_TEMPLATE, "native rifle material")?.root;
        // A role the material binds no map for (the MP7's glow material: no smoothness) keeps
        // the template's map; an albedo with no metalness map is taken as non-metal.
        let mut names = BTreeMap::new();
        for (role, native, _) in MAP_ROLES {
            let texture = match get(&effect, &format!("{role}.value")) {
                Some(v) => string_of(Some(v))?.to_owned(),
                None => String::new(),
            };
            // A map the material names, has switched off and the archive lacks is none (a
            // forend's metalness map that was never made).
            let off = get(&effect, &format!("use_{role}.value")) == Some(&V::Boolean(false));
            let texture = if off && !self.texture_exists(&texture)? {
                String::new()
            } else {
                texture
            };
            if texture.is_empty() {
                ensure!(role != "t_albedo", "{path} binds no {role}");
                continue;
            }
            material.set_path(
                &format!("material.g_stage.effect.{native}.value"),
                s(&texture),
            )?;
            names.insert(role, texture);
        }
        for (role, native, map) in MAP_ROLES {
            let Some(texture) = names.get(role).cloned() else {
                continue;
            };
            if let Some(done) = self.texture_names.get(&texture) {
                material.set_path(&format!("material.g_stage.effect.{native}.value"), s(done))?;
                continue;
            }
            ensure!(
                !self.emission_names.contains_key(&texture),
                "{texture}: an emission map already, at its own name"
            );
            let dds = format!("textures/{texture}.dds");
            let bytes = self.texture_dds(&texture)?;
            let bytes = match map {
                MapRole::Diffuse => {
                    let metalness = match names.get("t_metalness") {
                        Some(m) => self.texture_dds(m)?,
                        None => black_dxt1(&bytes)?,
                    };
                    diffuse_dds(&bytes, &metalness, &dds, work)?
                }
                MapRole::Normal => bytes,
                MapRole::Gloss => gloss_dds(&bytes, &dds, work)?,
                // The albedo is always bound (checked above). A metalness map shared by
                // two albedos takes the first one's (the made maps are kept by name).
                MapRole::Fresnel => {
                    let albedo = self.texture_dds(&names["t_albedo"])?;
                    fresnel_dds(&bytes, &albedo, &dds, work)?
                }
            };
            let options = encode(self.texture_options(&texture)?)?;
            let own = differs(target, &dds, &bytes)?
                || differs(target, &format!("textures/{texture}.options"), &options)?;
            let final_name = if own {
                format!("{texture}_069")
            } else {
                texture.clone()
            };
            self.put(format!("textures/{final_name}.dds"), bytes)?;
            self.put(format!("textures/{final_name}.options"), options)?;
            material.set_path(
                &format!("material.g_stage.effect.{native}.value"),
                s(&final_name),
            )?;
            self.texture_names.insert(texture, final_name);
        }
        if light {
            material.set_path("material.g_stage.effect.texture_normal.value", s(FLAT_NORMAL))?;
        }
        if let Some(emission) = &emission {
            let map = emission.texture.as_deref().map(|texture| self.emission_map(texture, target)).transpose()?;
            set_emission(&mut material, map.as_deref(), emission).with_context(|| format!("{path}: its emission"))?;
        }
        let bytes = encode(material)?;
        let final_name = if differs(target, &path, &bytes)? {
            format!("{name}_069")
        } else {
            name.to_owned()
        };
        self.put(format!("material_instances/{final_name}.material"), bytes)?;
        self.material_names
            .insert(name.to_owned(), final_name.clone());
        Ok(final_name)
    }
}

impl Donor for Donor069 {
    fn build(&self) -> DonorBuild {
        DonorBuild::V069d0
    }
    fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.db.contains(&self.source(path))
    }
    fn is_file(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.db.is_file(&self.source(path))
    }
    fn paths_with_prefix(&self, prefix: &str) -> Vec<String> {
        let mut out: BTreeSet<String> = self
            .files
            .keys()
            .filter(|p| p.starts_with(prefix))
            .cloned()
            .collect();
        // A composed model replaces the donor's folder whole.
        if out.is_empty() {
            out.extend(
                self.db
                    .paths_with_prefix(prefix)
                    .filter(|p| self.db.is_file(p))
                    .map(str::to_owned),
            );
        }
        out.into_iter().collect()
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        if let Some(bytes) = self.files.get(path) {
            return Ok(bytes.clone());
        }
        let source = self.source(path);
        let bytes = self
            .db
            .read(&source)
            .with_context(|| format!("reading donor {source}"))?;
        // 0.69d0 draws its lobby icons diagonally; 0.26g's cells are level.
        if path.starts_with("flash_movies/textures/ui_icons/items/weapons/") {
            return convert::level_lobby_icon(&bytes)
                .with_context(|| format!("levelling {source}"));
        }
        if path.ends_with(".b-spline") {
            let mut clip =
                clips::events_12_to_16(&bytes).with_context(|| format!("converting {source}"))?;
            if let Some(channels) = self.clip_events.get(source.trim_end_matches(".b-spline")) {
                for (channel, values) in channels {
                    convert::set_event_values(&mut clip, channel, values)
                        .with_context(|| format!("{source}: {channel}"))?;
                }
            }
            return Ok(clip);
        }
        ensure!(
            !path.ends_with("/converted_model") && !path.ends_with("/bind_pose"),
            "{path}: 0.69d0's meshes are served only as composed models"
        );
        if is_config(path) {
            let parsed = BinaryConfig::parse(&bytes)
                .with_context(|| format!("parsing donor {source}"))?
                .root;
            let mut root = parsed.clone();
            self.renamed(&mut root);
            if root != parsed || BinaryConfig::is_compact(&bytes) {
                return encode(root);
            }
        }
        Ok(bytes)
    }
    fn item_config(&mut self, item: &str) -> Result<V> {
        let mut cfg = without_069d_only(self.weapon(item)?);
        self.renamed(&mut cfg);
        Ok(cfg)
    }
    fn dictionary(&mut self) -> Result<V> {
        bail!("0.69d0 keeps its dictionary on its server")
    }
}

// ---------------------------------------------------------------------------
// A 0.69d0 port: the core's bundle, and what only 0.69d0 needs
// ---------------------------------------------------------------------------

/// Builds a 0.69d0 port: the core's bundle ([`super::build`]) from
/// [`Donor069`] (new rounds are the core manifest's `ammo_items`), then
/// `donor-069d.json` (each gun's modules, baked or left out, and its attach
/// points for the weapon kit, its model), `equipment.json`, and the check that every
/// carried clip drives its rig's bones.
pub fn build_069d(
    port: &super::manifest::WeaponPort,
    spec: &Spec069,
    donor_db: &Path,
    target_layers: &[PathBuf],
    output: &Path,
) -> Result<super::BuildReport> {
    ensure!(
        port.donor_build == DonorBuild::V069d0,
        "{} is not a 0.69d0 port",
        port.id
    );
    for w in &port.weapons {
        ensure!(
            spec.guns.contains_key(&w.donor_item),
            "{}: the donor sidecar has no {}",
            w.name,
            w.donor_item
        );
    }
    let work = output.with_extension("work");
    let mut donor = Donor069::open(donor_db, spec, target_layers, &work)?;
    let report = super::build(port, &mut donor, target_layers, output)?;
    let overlay = output.join("overlay");
    let mut target = ResourceDb::open_layers(target_layers)?;

    // The record.
    let mut guns = serde_json::Map::new();
    for w in &port.weapons {
        let cfg =
            BinaryConfig::parse(&fs::read(crate::archive::safe_join(&overlay, &w.config)?)?)?.root;
        let model = string_of(get(&cfg, "object.model"))?;
        guns.insert(
            w.name.clone(),
            serde_json::json!({
                "donor_item": w.donor_item,
                "model_root": format!("models/{model}.skinned_model"),
                "modules": donor.modules().get(&w.donor_item),
                "attach_points": donor.attach_points().get(&w.donor_item),
            }),
        );
        check_clips(&cfg, &overlay, &mut target).with_context(|| w.name.clone())?;
        check_kit_ammo(w, &cfg, &dict_after(&overlay)?, &overlay, &mut target)
            .with_context(|| w.name.clone())?;
    }
    fs::write(
        output.join("donor-069d.json"),
        serde_json::to_vec_pretty(&guns)?,
    )?;
    let ids: Vec<serde_json::Value> = port
        .weapons
        .iter()
        .map(|w| w.dict_id)
        .chain(port.ammo_items.iter().map(|a| a.dict_id))
        .map(|id| serde_json::json!({"dict_id": id}))
        .collect();
    fs::write(
        output.join("equipment.json"),
        serde_json::to_vec_pretty(&ids)?,
    )?;
    Ok(report)
}

/// The ammunition bags a default kit carries (the player's
/// `ammo_bags_count`): a stack of a round fills `bags / required_bags`
/// clips of it.
pub const DEFAULT_AMMO_BAGS: i32 = 3;

fn dict_after(overlay: &Path) -> Result<V> {
    let path = crate::archive::safe_join(overlay, "gameplay/db_static_dictionaries")?;
    Ok(BinaryConfig::parse(&fs::read(path)?)?.root)
}

/// A default kit carries at least a magazine and a reload's worth of each
/// round the gun takes: `DEFAULT_AMMO_BAGS / required_bags x clip_size`
/// rounds of it, at least twice the magazine.
fn check_kit_ammo(
    w: &super::manifest::Weapon,
    cfg: &V,
    dict: &V,
    overlay: &Path,
    target: &mut ResourceDb,
) -> Result<()> {
    let num = |v: Option<&V>| -> Result<i32> {
        match v {
            Some(V::Integer(i)) => Ok(*i),
            Some(V::Float(f)) => Ok(*f as i32),
            other => bail!("expected a number, found {other:?}"),
        }
    };
    let magazine = num(get(cfg, "parameters.magazine_capacity"))?;
    for ammo in &w.ammo {
        let row = list(dict.named("items_dict"))
            .iter()
            .find(|v| v.named("dict_id") == Some(&V::Integer(*ammo)))
            .with_context(|| format!("no item {ammo}"))?;
        let path = string_of(row.named("cfg_name"))?;
        let local = crate::archive::safe_join(overlay, path)?;
        let round = if local.is_file() {
            BinaryConfig::parse(&fs::read(local)?)?.root
        } else {
            parse_config(target, path, "round")?.root
        };
        let clip = num(get(&round, "parameters.clip_size"))?;
        let bags = num(get(&round, "parameters.required_bags"))?.max(1);
        let carried = DEFAULT_AMMO_BAGS / bags * clip;
        ensure!(
            carried >= 2 * magazine,
            "a default kit carries {carried} rounds of {path} (clip {clip}, {bags} bags a clip): \
             under a magazine of {magazine} and a reload"
        );
    }
    Ok(())
}

/// Every clip an item config names that the bundle carries drives its rig's
/// bones: a hands clip 0.26g's player rig, an item clip the gun's model.
fn check_clips(cfg: &V, overlay: &Path, target: &mut ResourceDb) -> Result<()> {
    let read = |path: &str, target: &mut ResourceDb| -> Result<Vec<u8>> {
        let p = crate::archive::safe_join(overlay, path)?;
        if p.is_file() {
            Ok(fs::read(p)?)
        } else {
            target.read(path)
        }
    };
    let hands = clip_bones(&target.read(NATIVE_HANDS_CLIP)?)?;
    let model = string_of(get(cfg, "object.model"))?;
    let bind = bind_pose(&read(
        &format!("models/{model}.skinned_model/render/bind_pose"),
        target,
    )?)?;
    let mut item: BTreeSet<String> = bind.into_iter().map(|(n, _)| n).collect();
    item.insert("object_movement".into());
    let mut strings = vec![];
    cfg.collect_strings(&mut strings);
    for clip in strings
        .into_iter()
        .filter(|c| c.starts_with("resources/animations/"))
    {
        let path = clip.trim_start_matches("resources/");
        if !crate::archive::safe_join(overlay, &format!("{path}.b-spline"))?.is_file() {
            continue;
        }
        let bones = clip_bones(&read(&format!("{path}.bones_names"), target)?)?;
        if path.contains("/player/") {
            ensure!(
                bones == hands,
                "{path} drives other bones than 0.26g's player rig"
            );
        } else {
            let set: BTreeSet<String> = bones.iter().cloned().collect();
            ensure!(
                set == item,
                "{path} drives {bones:?}, not the gun's {item:?}"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

/// Live guns remodelled on 0.69d0's (`remodel-weapons-069d`, `ports/remodel-*.json`): each
/// sidecar gun's model composed as for a port (its structural modules baked, the separable ones
/// left for the kit; a live rig keeps the gun's clips and hand points) at its `model_path`, new to
/// the target, with its materials and textures (0.69d0's names, or `_069` ones where 0.26g has
/// other files there). No item config, dictionary row or icon: the live items keep theirs and
/// point at the new models (skhid-srp's edit list). Writes `overlay/`, `port-manifest.json` (for
/// `pack from-bundle`) and `donor-069d.json` (each gun's model, modules and attach points).
pub fn remodel_069d(
    id: &str,
    spec: &Spec069,
    donor_db: &Path,
    target_layers: &[PathBuf],
    output: &Path,
) -> Result<usize> {
    ensure!(!output.exists(), "{} is already there", output.display());
    for (item, gun) in &spec.guns {
        ensure!(
            gun.model_path.is_some(),
            "{item}: a remodel names its model_path"
        );
    }
    let work = output.with_extension("work");
    let donor = Donor069::open(donor_db, spec, target_layers, &work)?;
    let overlay = output.join("overlay");
    let mut files = vec![];
    for (path, bytes) in &donor.files {
        let dest = crate::archive::safe_join(&overlay, path)?;
        fs::create_dir_all(dest.parent().context("a file without a folder")?)?;
        fs::write(&dest, bytes)?;
        files.push(crate::weapon::record_file(path, "0.69d0", bytes));
    }
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "format_version": 1,
            "asset_id": id,
            "donor_build": DonorBuild::V069d0,
            "files": files,
            "target": target_layers,
            "items": [],
            "compatibility": [],
            "icons": [],
            "reused_from_target": [],
            "notes": {},
        }))?,
    )?;
    let mut guns = serde_json::Map::new();
    for (item, gun) in &spec.guns {
        guns.insert(
            item.clone(),
            serde_json::json!({
                "model_root": format!("models/{}.skinned_model", gun.model_path.as_deref().unwrap_or_default()),
                "modules": donor.modules().get(item),
                "attach_points": donor.attach_points().get(item),
            }),
        );
    }
    fs::write(
        output.join("donor-069d.json"),
        serde_json::to_vec_pretty(&guns)?,
    )?;
    Ok(files.len())
}

impl Gun069 {
    /// What the gun takes: 0.69d0's links of `item` ([`catalog::Catalog::linked`]), then the sidecar's own.
    pub fn linked<'a>(&'a self, catalog: &'a catalog::Catalog, item: &str) -> Vec<&'a str> {
        let mut out = catalog.linked(item);
        for module in &self.links {
            if !out.contains(&module.as_str()) {
                out.push(module);
            }
        }
        out
    }

    fn is_fixed(&self, module: &str) -> bool {
        self.fixed.iter().any(|(m, _)| m == module)
    }

    /// The modules the gun's body has, in 0.69d0's attach order (bundled,
    /// then default), each with the slot its entry names: every one of its
    /// own but those left to the kit (`separable`); then the live gun's
    /// built-in ones (`fixed`).
    pub fn own(&self, gun: &catalog::GunDef) -> Vec<(String, Option<String>)> {
        gun.bundled
            .iter()
            .chain(&gun.defaults)
            .filter(|e| !self.separable.contains(&e.module) && !self.is_fixed(&e.module))
            .map(|e| (e.module.clone(), e.slot.clone()))
            .chain(self.fixed.iter().map(|(m, slot)| (m.clone(), Some(slot.clone()))))
            .collect()
    }
}
