// SPDX-License-Identifier: GPL-3.0-or-later
//! Armour models only Survarium 0.69d has, as v0.26g equipment models.
//!
//! A piece of 0.69d armour is a skinned model on the player's rig with a
//! physically based material. This builder turns each piece of a manifest
//! (`ports/survarium-069d-*-to-026g.json`) into the files a v0.26g item
//! config can draw, at the donor's own paths:
//!
//! - **Surfaces.** The LOD0 surfaces in the v0.26g four-bone layout
//!   ([`crate::v069d_skinned`]); 0.26g's skinned models draw LOD0 only. The
//!   bones a surface is skinned to must bind where the native rig binds them
//!   ([`same_rig_for`]), so the vertices carry over unmoved.
//!   A piece may leave out surfaces (`left_out`) that 0.69d itself drops at
//!   LOD1 and LOD2.
//! - **Model folder.** The bind pose, skeleton, settings and properties of a
//!   native model of the same slot (`template_model`), with the piece's
//!   surfaces and materials, LOD1 and LOD2 empty, and bounds of the converted
//!   vertices. The properties store bounds turned half a turn about the up
//!   axis (`-x, y, -z`), as every native and 0.69d model does.
//! - **Materials.** A native character material (`template_material`) with
//!   the donor's four maps: albedo as diffuse, normal map, smoothness as the
//!   `texture_roughness` channel (which 0.26g reads as gloss) and metalness
//!   as the Fresnel map. 0.69d's smoothness and metalness are no 0.26g gloss
//!   and Fresnel maps, so the material's ranges ([`GLOSS`], [`FRESNEL`]) map
//!   them onto native values. The donor's fuzziness and detail normal map
//!   carry over; the result must be a switch combination a released
//!   character material draws (0.26g ships a compiled shader per
//!   combination).
//! - **Textures.** The donor's DDS in the native container
//!   ([`crate::duty_026::texture_dds`]), larger maps down to
//!   `max_texture_size` by their own mips, a DXT5 colour map as DXT1 (0.26g's
//!   character colour maps carry no alpha), the options of the template's
//!   map of the same role.
//! - **Camouflage maps.** The maps the game derives from a diffuse map's
//!   name for a camouflage ([`CAMOUFLAGE_MAPS`]: the bake's mask `_aoac` and
//!   the part's own `_camo`, `_camo_nmap`, `_camo_smap`): no material names
//!   them, so each one the donor's albedo has goes beside the converted
//!   diffuse, in the same conversion. Without its `_aoac` a vest or trousers
//!   take no camouflage at all (the bake leaves the surface plain).
//! - **Fit.** A back piece is measured against every stock torso that leaves
//!   the back slot free ([`fit_back`]) and must sink into none of them more
//!   than the native back pieces do. A recoloured piece of a 0.69d set (the
//!   Snow-20 is the Sniper set in snow) must have the very vertices and
//!   triangles of the 0.69d model it recolours ([`same_geometry`]). A mask is
//!   fitted onto the native head as the face-wear masks are
//!   ([`crate::face_items_069d::fit_surface`]).
//!
//! What the item is (its config, level, price, texts, icon) is not this
//! builder's: the pack that ships the models writes it.
use crate::face_items_069d::{Fitting, fit_surface, same_rig_for};
use crate::manifest::BuiltFile;
use crate::mask_fit::{Mesh, closest_on_triangle, cross, dot, parse_mesh, read_u32, sub};
use crate::outfit_026::Writer;
use crate::soc::source::parse_dds;
use crate::v069d_skinned::{parse_069d, to_026_four_bone};
use crate::weapon::parse_config;
use crate::{BinaryConfig, ConfigValue as V, NamedValue, ResourceDb};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// The pieces to build.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub asset_id: String,
    /// Maps larger than this edge lose their top mips down to it (native
    /// character maps are 1024).
    pub max_texture_size: u32,
    pub pieces: Vec<Piece>,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(&fs::read(path)?)
            .with_context(|| format!("reading {}", path.display()))?;
        ensure!(!manifest.pieces.is_empty(), "{}: no pieces", path.display());
        ensure!(
            manifest.max_texture_size.is_power_of_two() && manifest.max_texture_size >= 64,
            "max_texture_size must be a power of two"
        );
        Ok(manifest)
    }
}

/// One 0.69d model of a piece (an item may draw several: a vest's three
/// lengths).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    /// The 0.69d item, for provenance.
    pub item: String,
    /// The 0.69d model, under `models/`, without `.skinned_model`.
    pub model: String,
    /// A native model of the same slot, under `models/`.
    pub template_model: String,
    /// Each 0.69d material the model draws, under `material_instances/`
    /// without `.material`, and the native material it starts from. Pieces
    /// sharing a material give it the same template.
    pub materials: BTreeMap<String, String>,
    /// LOD0 surfaces not converted, which 0.69d's own LOD1 and LOD2 draw
    /// without (the Universal Tank's alpha-tested net: this builder has no
    /// conversion for its material).
    #[serde(default)]
    pub left_out: BTreeSet<String>,
    pub fit: Fit,
}

/// What a piece is measured against.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Fit {
    /// Worn on the back: against the stock torsos ([`fit_back`]).
    Back,
    /// A recolour of another 0.69d model (`model`, under `models/`): the
    /// same surfaces with the same vertices and triangles
    /// ([`same_geometry`]).
    SameAs { model: String },
    /// A mask, fitted onto the native head
    /// ([`crate::face_items_069d::fit_surface`]); `covers_helmet` when a
    /// rigid part over the skull keeps it from going under a helmet.
    Mask { covers_helmet: bool },
}

/// The gloss range a 0.69d smoothness map is drawn in: the G-buffer writes
/// `min + (max - min) * texel`. The medians of per-texel linear fits of the
/// native `_smap` against 0.69d's over seven backpacks both builds ship
/// (sniper 06, assault 05, combat, scout 07, hunter 01, VDV, Marodeur):
/// native = 0.07 + 0.20 x 0.69d.
pub const GLOSS: (f32, f32) = (0.07, 0.27);
/// The Fresnel range a 0.69d metalness map is drawn in, from the same fits
/// of the native `_fmap`: native = 0.11 + 0.48 x 0.69d (cloth keeps a
/// dielectric's reflectance, bare metal about half the scale).
pub const FRESNEL: (f32, f32) = (0.11, 0.59);

/// A map of a material, by role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Map {
    Albedo,
    Normal,
    Smoothness,
    Metalness,
}

impl Map {
    const ALL: [Self; 4] = [
        Self::Albedo,
        Self::Normal,
        Self::Smoothness,
        Self::Metalness,
    ];

    /// The 0.69d texture field and its switch.
    fn donor(self) -> (&'static str, &'static str) {
        match self {
            Self::Albedo => ("t_albedo", "use_t_albedo"),
            Self::Normal => ("t_normal", "use_t_normal"),
            Self::Smoothness => ("t_smoothness", "use_t_smoothness"),
            Self::Metalness => ("t_metalness", "use_t_metalness"),
        }
    }

    /// The v0.26g texture field and its switch.
    fn native(self) -> (&'static str, &'static str) {
        match self {
            Self::Albedo => ("texture_diffuse", "use_tdiffuse"),
            Self::Normal => ("texture_normal", "use_nmap"),
            Self::Smoothness => ("texture_roughness", "use_troughness"),
            Self::Metalness => ("texture_fresnel", "use_tfresnel"),
        }
    }

    /// How 0.26g's character maps of this role are stored.
    fn format(self) -> Format {
        match self {
            Self::Albedo => Format::COLOUR,
            Self::Normal => Format::NORMAL,
            Self::Smoothness | Self::Metalness => Format::LINEAR,
        }
    }
}

/// A map's block format and colour space in 0.26g.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    four_cc: &'static [u8; 4],
    srgb: bool,
}

impl Format {
    const COLOUR: Self = Self {
        four_cc: b"DXT1",
        srgb: true,
    };
    const LINEAR: Self = Self {
        four_cc: b"DXT1",
        srgb: false,
    };
    const NORMAL: Self = Self {
        four_cc: b"DXT5",
        srgb: false,
    };
}

/// The maps the game derives from a diffuse map's name for a camouflage
/// (`camouflage_decal_texture_type_baker_cook`, 0.26g): the bake's mask, and
/// the part's own camouflage colours, normal and gloss that a camouflage
/// layer without a name of its own takes. Their formats are those of the
/// released vests' maps (`renesance_combat_torso_aoac` and the others).
const CAMOUFLAGE_MAPS: [(&str, Format); 4] = [
    ("_aoac", Format::LINEAR),
    ("_camo", Format::COLOUR),
    ("_camo_nmap", Format::NORMAL),
    ("_camo_smap", Format::LINEAR),
];

const STAGE: &str = "material.g_stage.effect";
/// The 0.69d fuzziness and the matching 0.26g fields (the same names).
const FUZZINESS: [&str; 3] = [
    "fuzziness_multiplier",
    "fuzziness_power",
    "fuzziness_saturation",
];
/// The 0.69d detail normal map's fields and their 0.26g names.
const DETAIL_NORMAL: [(&str, &str); 3] = [
    ("t_normal_detail", "texture_detail_normal"),
    ("tile_detail_normal", "tile_detail_normal"),
    ("scale_detail_normal", "scale_detail_normal"),
];

fn field<'a>(effect: &'a V, key: &str) -> Option<&'a V> {
    effect.named(key)?.named("value")
}

fn flag(effect: &V, key: &str) -> bool {
    field(effect, key) == Some(&V::Boolean(true))
}

fn text(effect: &V, key: &str) -> Option<String> {
    match field(effect, key) {
        Some(V::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn effect(material: &BinaryConfig) -> Result<&V> {
    material
        .root
        .named("material")
        .and_then(|m| m.named("g_stage"))
        .and_then(|g| g.named("effect"))
        .context("material without a g_stage effect")
}

/// The g_stage switches a material turns on.
fn switches(material: &BinaryConfig) -> Result<BTreeSet<String>> {
    let V::Named(fields) = effect(material)? else {
        bail!("g_stage effect is not a table");
    };
    Ok(fields
        .iter()
        .filter(|f| f.name.starts_with("use_") && f.value.named("value") == Some(&V::Boolean(true)))
        .map(|f| f.name.clone())
        .collect())
}

/// The g_stage switch combinations the released character materials draw.
fn released_combinations(target: &mut ResourceDb) -> Result<BTreeSet<BTreeSet<String>>> {
    let paths: Vec<String> = target
        .paths_with_prefix("material_instances/characters/")
        .filter(|p| p.ends_with(".material"))
        .map(str::to_owned)
        .collect();
    let mut out = BTreeSet::new();
    for path in paths {
        let material = parse_config(target, &path, "material")?;
        if effect(&material).is_ok() {
            out.insert(switches(&material)?);
        }
    }
    ensure!(!out.is_empty(), "no released character material");
    Ok(out)
}

fn set(c: &mut BinaryConfig, path: &str, value: V) -> Result<()> {
    c.root.set_path(path, value)
}

fn source_config(source: &Path, path: &str) -> Result<BinaryConfig> {
    let bytes = fs::read(source.join(path)).with_context(|| format!("0.69d {path}"))?;
    BinaryConfig::parse(&bytes).with_context(|| format!("parsing 0.69d {path}"))
}

/// Bytes per 4x4 block of the colour formats a material map may use.
fn block_bytes(four_cc: &[u8; 4]) -> Result<usize> {
    Ok(match four_cc {
        b"DXT1" => 8,
        b"DXT5" => 16,
        other => bail!("map format {:?}", String::from_utf8_lossy(other)),
    })
}

fn blocks(width: u32, height: u32) -> usize {
    (width as usize).div_ceil(4) * (height as usize).div_ceil(4)
}

/// A DXT5 payload's colour blocks as DXT1. DXT5 always decodes its colour
/// block in four-colour mode; DXT1 does only when the first endpoint is the
/// greater, so a block with them the other way round has its endpoints and
/// indices swapped (0 <-> 1, 2 <-> 3), and one with equal endpoints takes
/// index 0 everywhere. The decoded colours are the same.
fn dxt5_to_dxt1(payload: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        payload.len().is_multiple_of(16),
        "DXT5 payload is not whole blocks"
    );
    let mut out = Vec::with_capacity(payload.len() / 2);
    for block in payload.chunks_exact(16) {
        let mut colour: [u8; 8] = block[8..16].try_into()?;
        let c0 = u16::from_le_bytes([colour[0], colour[1]]);
        let c1 = u16::from_le_bytes([colour[2], colour[3]]);
        if c0 == c1 {
            colour[4..8].fill(0);
        } else if c0 < c1 {
            colour.swap(0, 2);
            colour.swap(1, 3);
            let indices = u32::from_le_bytes(colour[4..8].try_into()?) ^ 0x5555_5555;
            colour[4..8].copy_from_slice(&indices.to_le_bytes());
        }
        out.extend_from_slice(&colour);
    }
    Ok(out)
}

/// A donor map in the native container: down to `max` by its mips, in the
/// role's format.
fn convert_texture(bytes: &[u8], label: &str, format: Format, max: u32) -> Result<Vec<u8>> {
    let mut info = parse_dds(bytes, label)?;
    let block = block_bytes(&info.four_cc)?;
    let mut at = 128;
    while info.width > max || info.height > max {
        ensure!(info.mip_levels > 1, "{label}: no mip to shrink to");
        at += blocks(info.width, info.height) * block;
        info.width /= 2;
        info.height /= 2;
        info.mip_levels -= 1;
    }
    let chain: usize = (0..info.mip_levels)
        .map(|level| blocks((info.width >> level).max(1), (info.height >> level).max(1)) * block)
        .sum();
    let payload = bytes
        .get(at..at + chain)
        .with_context(|| format!("{label}: shorter than its mips"))?;
    let (four_cc, payload) = match (&info.four_cc, format.four_cc) {
        (have, want) if have == want => (*want, payload.to_vec()),
        (b"DXT5", b"DXT1") => (*b"DXT1", dxt5_to_dxt1(payload)?),
        (have, want) => bail!(
            "{label}: {} where 0.26g has {}",
            String::from_utf8_lossy(have),
            String::from_utf8_lossy(want)
        ),
    };
    let mut out = bytes[..128].to_vec();
    out[12..16].copy_from_slice(&info.height.to_le_bytes());
    out[16..20].copy_from_slice(&info.width.to_le_bytes());
    out[28..32].copy_from_slice(&info.mip_levels.to_le_bytes());
    out[84..88].copy_from_slice(&four_cc);
    out.extend_from_slice(&payload);
    crate::duty_026::texture_dds(&out, label, format.srgb)
}

/// 0.26g's diffuse of a 0.69d albedo: albedo x (1 - metalness), in DXT1 at
/// the albedo's size. 0.69d draws a metallic texel's albedo as the colour of
/// its reflection and gives it no diffuse light; drawn as 0.26g's diffuse,
/// metal came out as bright as the albedo (the Snow-20 vest's plates white,
/// where 0.69d shows them dark). ImageMagick (`magick`) composites and encodes.
fn diffuse_from_albedo(albedo: &Path, metalness: &Path, work: &Path, label: &str) -> Result<Vec<u8>> {
    let info = parse_dds(
        &fs::read(albedo).with_context(|| format!("0.69d {label}"))?,
        label,
    )?;
    fs::create_dir_all(work)?;
    let out = work.join("diffuse.dds");
    let result = std::process::Command::new("magick")
        .arg(albedo)
        // A DXT5 albedo's alpha is no transparency 0.26g draws: composited
        // with it, the colour under its clear texels was lost (white straps).
        .args(["-alpha", "off"])
        .arg("(")
        .arg(metalness)
        .args(["-resize", &format!("{}x{}!", info.width, info.height)])
        .args(["-channel", "R", "-separate", "+channel", "-negate"])
        .arg(")")
        .args(["-compose", "Multiply", "-composite", "-alpha", "off"])
        .args(["-define", "dds:compression=dxt1"])
        .arg(&out)
        .output()
        .context("starting ImageMagick; install `magick` or enter the repository Nix shell")?;
    ensure!(
        result.status.success(),
        "{label}: ImageMagick failed with {}: {}",
        result.status,
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let bytes = fs::read(&out)?;
    fs::remove_file(&out)?;
    Ok(bytes)
}

/// Native-convention bounds of converted vertices: half a turn about the up
/// axis (`-x, y, -z`).
fn stored_bounds(min: [f32; 3], max: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    ([-max[0], min[1], -max[2]], [-min[0], max[1], -min[2]])
}

fn vertex_bounds(surface: &[u8]) -> Result<([f32; 3], [f32; 3])> {
    crate::outfit_026::converted_bounds(surface)
}

/// A converted surface and the material it is drawn with.
struct Surface {
    name: String,
    bytes: Vec<u8>,
    material: String,
    /// The donor's surface properties (mesh name, texture name).
    donor_properties: BinaryConfig,
}

/// A 0.69d model's LOD0 surfaces: each name and its material's.
fn lod0_surfaces(source: &Path, model: &str) -> Result<Vec<(String, String)>> {
    let settings = source_config(source, &format!("models/{model}.skinned_model/settings"))?;
    let Some(V::Indexed(lod0)) = settings
        .root
        .named("lod_hierrarchy")
        .and_then(|l| l.named("LOD0"))
        .and_then(|l| l.named("surfaces"))
    else {
        bail!("{model}: no LOD0 surfaces");
    };
    let mut out = vec![];
    for name in lod0 {
        let V::String(name) = name else {
            bail!("{model}: a LOD0 surface is not a name");
        };
        let Some(V::String(material)) = settings
            .root
            .named("material_settings")
            .and_then(|m| m.named(name))
            .and_then(|m| m.named("material_name"))
        else {
            bail!("{model}: surface {name} has no material");
        };
        out.push((name.clone(), material.clone()));
    }
    ensure!(!out.is_empty(), "{model}: no LOD0 surface");
    Ok(out)
}

fn donor_surface(source: &Path, model: &str, name: &str) -> Result<crate::v069d_skinned::Surface> {
    let label = format!("{model} {name}");
    let raw = fs::read(source.join(format!(
        "models/{model}.skinned_model/render/{name}/converted_model"
    )))
    .with_context(|| label.clone())?;
    parse_069d(&raw, &label)
}

/// Whether `model` has the surfaces of `reference` (two 0.69d models) with
/// the same vertices (position, skin, basis, UV) and triangles: a recolour,
/// which only its materials tell apart. Returns the vertex count.
pub fn same_geometry(source: &Path, model: &str, reference: &str) -> Result<usize> {
    let names = |m: &str| -> Result<Vec<String>> {
        Ok(lod0_surfaces(source, m)?.into_iter().map(|(n, _)| n).collect())
    };
    let surfaces = names(model)?;
    ensure!(
        surfaces == names(reference)?,
        "{model}: LOD0 surfaces {surfaces:?}, {reference} has others"
    );
    let mut vertices = 0;
    for name in &surfaces {
        let (a, b) = (donor_surface(source, model, name)?, donor_surface(source, reference, name)?);
        ensure!(
            a.vertices == b.vertices && a.indices == b.indices,
            "{model} {name}: not the vertices and triangles of {reference}"
        );
        vertices += a.vertices.len();
    }
    Ok(vertices)
}

/// The piece's LOD0 surfaces in the four-bone layout; each may be skinned
/// only to bones that bind where `native_pose` binds them. A mask's is
/// fitted onto the native head.
fn convert_surfaces(
    target: &mut ResourceDb,
    source: &Path,
    piece: &Piece,
    native_pose: &[u8],
) -> Result<Vec<Surface>> {
    let root = format!("models/{}.skinned_model", piece.model);
    let donor_pose = fs::read(source.join(format!("{root}/render/bind_pose")))?;
    let mut lod0 = lod0_surfaces(source, &piece.model)?;
    for name in &piece.left_out {
        ensure!(
            lod0.iter().any(|(n, _)| n == name),
            "{}: no LOD0 surface {name} to leave out",
            piece.model
        );
    }
    lod0.retain(|(name, _)| !piece.left_out.contains(name));
    ensure!(!lod0.is_empty(), "{}: every LOD0 surface left out", piece.model);
    if let Fit::Mask { .. } = piece.fit {
        ensure!(lod0.len() == 1, "{}: a mask draws one surface", piece.model);
    }
    let mut out = vec![];
    for (name, material) in lod0 {
        let label = format!("{} {name}", piece.model);
        let parsed = donor_surface(source, &piece.model, &name)?;
        let used: BTreeSet<usize> = parsed
            .vertices
            .iter()
            .flat_map(|v| v.bones.iter().zip(v.weights))
            .filter(|(_, w)| *w > 0.0)
            .map(|(&b, _)| usize::from(b))
            .collect();
        same_rig_for(&donor_pose, native_pose, &label, Some(&used))?;
        let bytes = match piece.fit {
            Fit::Mask { covers_helmet } => fit_surface(
                target,
                source,
                &Fitting {
                    label: &piece.item,
                    model: &piece.model,
                    surface: &name,
                    dark_rim: None,
                    covers_helmet,
                },
                None,
            )?,
            Fit::Back | Fit::SameAs { .. } => to_026_four_bone(&parsed)?,
        };
        out.push(Surface {
            name: name.clone(),
            bytes,
            material,
            donor_properties: source_config(
                source,
                &format!("{root}/render/{name}/export_properties"),
            )?,
        });
    }
    Ok(out)
}

/// The donor's camouflage maps of its albedo `texture` ([`CAMOUFLAGE_MAPS`]),
/// converted beside the diffuse at the same size, each with the options of
/// the template diffuse's map of the same suffix. The names that are none of
/// the donor's are left out; a donor map the template has no options for
/// stops the build (no released map of that role to copy them from).
fn camouflage_maps(
    out: &Writer<'_>,
    target: &mut ResourceDb,
    inputs: &MaterialInputs<'_>,
    texture: &str,
    template_texture: &str,
    files: &mut Vec<BuiltFile>,
) -> Result<Vec<String>> {
    let mut written = vec![];
    for (suffix, format) in CAMOUFLAGE_MAPS {
        let name = format!("{texture}{suffix}");
        let dds = format!("textures/{name}.dds");
        let source = inputs.source.join(&dds);
        if !source.exists() {
            continue;
        }
        ensure!(!target.contains(&dds), "{dds} is in the released game");
        let bytes = fs::read(&source).with_context(|| format!("0.69d {dds}"))?;
        out.raw(
            &dds,
            &convert_texture(&bytes, &dds, format, inputs.max_texture_size)?,
            files,
        )?;
        let template = format!("textures/{template_texture}{suffix}.options");
        ensure!(
            target.contains(&template),
            "{dds}: the template's diffuse {template_texture} has no {suffix} map to take options from"
        );
        let options = parse_config(target, &template, "template camouflage map options")?;
        out.config(&format!("textures/{name}.options"), &options, files)?;
        written.push(name);
    }
    Ok(written)
}

/// What a material conversion did, for the record.
#[derive(Clone, Debug, Serialize)]
pub struct MaterialRecord {
    pub material: String,
    pub template: String,
    pub switches: Vec<String>,
    pub textures: Vec<String>,
}

/// What every material conversion reads: the donor's files, the size
/// limit, and the switch combinations the released characters draw.
struct MaterialInputs<'a> {
    source: &'a Path,
    max_texture_size: u32,
    released: &'a BTreeSet<BTreeSet<String>>,
}

/// One donor material as a native one (from `template`), its maps written
/// beside it.
fn convert_material(
    out: &Writer<'_>,
    target: &mut ResourceDb,
    inputs: &MaterialInputs<'_>,
    name: &str,
    template: &str,
    files: &mut Vec<BuiltFile>,
) -> Result<MaterialRecord> {
    let MaterialInputs {
        source,
        max_texture_size,
        released,
    } = *inputs;
    let path = format!("material_instances/{name}.material");
    ensure!(!target.contains(&path), "{path} is in the released game");
    let donor = source_config(source, &path)?;
    let donor_effect = effect(&donor)?.clone();
    let template_path = format!("material_instances/{template}.material");
    let mut material = parse_config(target, &template_path, "template material")?;
    let template_effect = effect(&material)?.clone();
    let metalness = text(&donor_effect, Map::Metalness.donor().0)
        .with_context(|| format!("{name}: no {}", Map::Metalness.donor().0))?;
    let work = out
        .overlay
        .parent()
        .context("an overlay without a folder above it")?
        .join("work");
    let mut textures = vec![];
    for map in Map::ALL {
        let (donor_key, donor_switch) = map.donor();
        let (native_key, native_switch) = map.native();
        ensure!(
            flag(&donor_effect, donor_switch),
            "{name}: {donor_switch} is off; the template draws {native_key}"
        );
        ensure!(
            flag(&template_effect, native_switch),
            "{template_path}: {native_switch} is off"
        );
        let texture =
            text(&donor_effect, donor_key).with_context(|| format!("{name}: no {donor_key}"))?;
        let template_texture = text(&template_effect, native_key)
            .with_context(|| format!("{template_path}: no {native_key}"))?;
        let dds = format!("textures/{texture}.dds");
        ensure!(!target.contains(&dds), "{dds} is in the released game");
        let bytes = if map == Map::Albedo {
            diffuse_from_albedo(
                &source.join(&dds),
                &source.join(format!("textures/{metalness}.dds")),
                &work,
                &dds,
            )?
        } else {
            fs::read(source.join(&dds)).with_context(|| format!("0.69d {dds}"))?
        };
        out.raw(
            &dds,
            &convert_texture(&bytes, &dds, map.format(), max_texture_size)?,
            files,
        )?;
        let options = parse_config(
            target,
            &format!("textures/{template_texture}.options"),
            "template texture options",
        )?;
        out.config(&format!("textures/{texture}.options"), &options, files)?;
        set(
            &mut material,
            &format!("{STAGE}.{native_key}.value"),
            V::String(texture.clone()),
        )?;
        let camouflage = if map == Map::Albedo {
            camouflage_maps(out, target, inputs, &texture, &template_texture, files)?
        } else {
            vec![]
        };
        textures.push(texture);
        textures.extend(camouflage);
    }
    for (key, value) in [
        ("constant_roughness_min", GLOSS.0),
        ("constant_roughness_max", GLOSS.1),
        ("constant_fresnel_min", FRESNEL.0),
        ("constant_fresnel_max", FRESNEL.1),
    ] {
        set(
            &mut material,
            &format!("{STAGE}.{key}.value"),
            V::Float(value),
        )?;
    }
    // Drawn from both sides as the donor is (a net of shreds): 0.69d says so
    // on its g_stage or its effect, 0.26g on the effect.
    let two_sided = flag(&donor_effect, "two_sided")
        || donor
            .root
            .named("material")
            .and_then(|m| m.named("g_stage"))
            .is_some_and(|g| flag(g, "two_sided"));
    set(
        &mut material,
        &format!("{STAGE}.two_sided.value"),
        V::Boolean(two_sided),
    )?;
    let fuzzy = flag(&donor_effect, "use_fuzziness");
    set(
        &mut material,
        &format!("{STAGE}.use_fuzziness.value"),
        V::Boolean(fuzzy),
    )?;
    if fuzzy {
        for key in FUZZINESS {
            let value = field(&donor_effect, key)
                .with_context(|| format!("{name}: fuzziness without {key}"))?
                .clone();
            set(&mut material, &format!("{STAGE}.{key}.value"), value)?;
        }
    }
    let detail = flag(&donor_effect, "use_t_normal_detail");
    set(
        &mut material,
        &format!("{STAGE}.use_detail_nmap.value"),
        V::Boolean(detail),
    )?;
    if detail {
        for (donor_key, native_key) in DETAIL_NORMAL {
            let value = field(&donor_effect, donor_key)
                .with_context(|| format!("{name}: detail normal map without {donor_key}"))?
                .clone();
            if let V::String(texture) = &value {
                ensure!(
                    target.contains(&format!("textures/{texture}.dds")),
                    "{name}: detail normal map {texture} is not in the released game"
                );
            }
            set(&mut material, &format!("{STAGE}.{native_key}.value"), value)?;
        }
    }
    let on = switches(&material)?;
    ensure!(
        released.contains(&on),
        "{name}: no released character material draws {on:?} (no shader for it)"
    );
    out.config(&path, &material, files)?;
    Ok(MaterialRecord {
        material: name.to_owned(),
        template: template.to_owned(),
        switches: on.into_iter().collect(),
        textures,
    })
}

fn named(entries: Vec<(String, V)>) -> V {
    V::Named(
        entries
            .into_iter()
            .map(|(name, value)| NamedValue { name, value })
            .collect(),
    )
}

/// The model folder: the template's bind pose, skeleton, settings and
/// properties around the piece's surfaces.
fn model_files(
    out: &Writer<'_>,
    target: &mut ResourceDb,
    source: &Path,
    piece: &Piece,
    surfaces: &[Surface],
    files: &mut Vec<BuiltFile>,
) -> Result<()> {
    let root = format!("models/{}.skinned_model", piece.model);
    let template = format!("models/{}.skinned_model", piece.template_model);
    ensure!(
        target
            .paths_with_prefix(&format!("{root}/"))
            .next()
            .is_none(),
        "{root} is in the released game"
    );
    out.raw(
        &format!("{root}/render/bind_pose"),
        &target.read(&format!("{template}/render/bind_pose"))?,
        files,
    )?;
    out.raw(
        &format!("{root}/skeleton"),
        &target.read(&format!("{template}/skeleton"))?,
        files,
    )?;
    let mut settings = parse_config(target, &format!("{template}/settings"), "template settings")?;
    let Some(V::String(template_surface)) = settings
        .root
        .named("lod_hierrarchy")
        .and_then(|l| l.named("LOD0"))
        .and_then(|l| l.named("surfaces"))
        .and_then(|s| match s {
            V::Indexed(list) => list.first(),
            _ => None,
        })
        .cloned()
    else {
        bail!("{template}: no LOD0 surface");
    };
    set(
        &mut settings,
        "material_settings",
        named(
            surfaces
                .iter()
                .map(|s| {
                    (
                        s.name.clone(),
                        named(vec![(
                            "material_name".to_owned(),
                            V::String(s.material.clone()),
                        )]),
                    )
                })
                .collect(),
        ),
    )?;
    set(
        &mut settings,
        "lod_hierrarchy.LOD0.surfaces",
        V::Indexed(surfaces.iter().map(|s| V::String(s.name.clone())).collect()),
    )?;
    for lod in ["LOD1", "LOD2"] {
        set(
            &mut settings,
            &format!("lod_hierrarchy.{lod}"),
            V::Named(vec![]),
        )?;
    }
    out.config(&format!("{root}/settings"), &settings, files)?;

    let (mut all_min, mut all_max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for surface in surfaces {
        let (min, max) = vertex_bounds(&surface.bytes)?;
        for k in 0..3 {
            all_min[k] = all_min[k].min(min[k]);
            all_max[k] = all_max[k].max(max[k]);
        }
        let (stored_min, stored_max) = stored_bounds(min, max);
        let vertices = read_u32(&surface.bytes, 8)?;
        let indices = read_u32(&surface.bytes, 12 + vertices * 48 + 8)?;
        out.raw(
            &format!("{root}/render/{}/converted_model", surface.name),
            &surface.bytes,
            files,
        )?;
        let mut props = parse_config(
            target,
            &format!("{template}/render/{template_surface}/export_properties"),
            "template surface properties",
        )?;
        for (key, value) in [
            ("source.vertices", vertices),
            ("source.indices", indices),
            ("source.primitives", indices / 3),
        ] {
            set(&mut props, key, V::Integer(i32::try_from(value)?))?;
        }
        // 43 + bones a vertex: the four-bone layout.
        set(&mut props, "type", V::Integer(47))?;
        for key in ["mesh_name", "texture_name"] {
            if let Some(value) = surface
                .donor_properties
                .root
                .named("source")
                .and_then(|s| s.named(key))
            {
                set(&mut props, &format!("source.{key}"), value.clone())?;
            }
        }
        set(&mut props, "bounding_box.min", V::Float3(stored_min))?;
        set(&mut props, "bounding_box.max", V::Float3(stored_max))?;
        out.config(
            &format!("{root}/render/{}/export_properties", surface.name),
            &props,
            files,
        )?;
    }
    let mut render = parse_config(
        target,
        &format!("{template}/render/export_properties"),
        "template render properties",
    )?;
    let donor_render = source_config(source, &format!("{root}/render/export_properties"))?;
    if let Some(value) = donor_render.root.named("src_filename") {
        set(&mut render, "src_filename", value.clone())?;
    }
    let (stored_min, stored_max) = stored_bounds(all_min, all_max);
    set(&mut render, "bounding_box.min", V::Float3(stored_min))?;
    set(&mut render, "bounding_box.max", V::Float3(stored_max))?;
    out.config(&format!("{root}/render/export_properties"), &render, files)
}

/// Within this of a torso's surface a back piece's vertex counts (m).
pub const NEAR: f64 = 0.05;
/// Deeper than this under it, the vertex is sunk into the torso (m).
pub const SUNK: f64 = 0.005;

/// A mesh's triangles by cubes of [`NEAR`]: every triangle within `NEAR` of
/// a point is listed in one of the 27 cubes around it.
struct Grid {
    mesh: Mesh,
    normals: Vec<[f64; 3]>,
    cells: HashMap<[i64; 3], Vec<usize>>,
}

fn cell_of(p: [f64; 3]) -> [i64; 3] {
    p.map(|v| (v / NEAR).floor() as i64)
}

impl Grid {
    fn new(mesh: Mesh) -> Self {
        let mut cells: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        let mut normals = Vec::with_capacity(mesh.triangles.len());
        for (index, tri) in mesh.triangles.iter().enumerate() {
            let [a, b, c] = tri.map(|v| mesh.positions[v]);
            normals.push(cross(sub(b, a), sub(c, a)));
            let lo = cell_of([0, 1, 2].map(|k| a[k].min(b[k]).min(c[k])));
            let hi = cell_of([0, 1, 2].map(|k| a[k].max(b[k]).max(c[k])));
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        cells.entry([x, y, z]).or_default().push(index);
                    }
                }
            }
        }
        Self {
            mesh,
            normals,
            cells,
        }
    }

    /// The distance to the closest surface point within [`NEAR`], negative
    /// behind it (by that triangle's facing).
    fn signed_distance(&self, p: [f64; 3]) -> Option<f64> {
        let centre = cell_of(p);
        let mut best: Option<(f64, f64)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let key = [centre[0] + dx, centre[1] + dy, centre[2] + dz];
                    for &t in self.cells.get(&key).into_iter().flatten() {
                        let [a, b, c] = self.mesh.triangles[t].map(|v| self.mesh.positions[v]);
                        let w = closest_on_triangle(p, a, b, c);
                        let q = [0, 1, 2].map(|k| w[0] * a[k] + w[1] * b[k] + w[2] * c[k]);
                        let d = sub(p, q);
                        let squared = dot(d, d);
                        if best.is_none_or(|(s, _)| squared < s) {
                            best = Some((squared, dot(d, self.normals[t])));
                        }
                    }
                }
            }
        }
        best.filter(|(s, _)| s.sqrt() <= NEAR)
            .map(|(s, facing)| if facing < 0.0 { -s.sqrt() } else { s.sqrt() })
    }

    /// The share of `points` sunk into the mesh: within [`NEAR`] of it and
    /// more than [`SUNK`] behind it.
    fn sunk_share(&self, points: &[[f64; 3]]) -> f64 {
        let sunk = points
            .iter()
            .filter(|&&p| self.signed_distance(p).is_some_and(|d| d < -SUNK))
            .count();
        sunk as f64 / points.len().max(1) as f64
    }
}

fn stride(surface: &[u8]) -> Result<usize> {
    let count = read_u32(surface, 8)?;
    ensure!(count > 0, "a surface without vertices");
    Ok((read_u32(surface, 4)? - 4) / count)
}

fn surface_mesh(bytes: &[u8], label: &str) -> Result<Mesh> {
    parse_mesh(bytes, stride(bytes)?, label)
}

/// The surfaces an item config draws (its model and additional models).
fn item_meshes(
    target: &mut ResourceDb,
    config: &BinaryConfig,
    label: &str,
) -> Result<Vec<(String, Mesh)>> {
    let data = config
        .root
        .named("data")
        .with_context(|| format!("{label}: no data"))?;
    let mut parts = vec![data.clone()];
    if let Some(V::Indexed(extra)) = data.named("additional_models") {
        parts.extend(extra.iter().cloned());
    }
    let mut out = vec![];
    for part in parts {
        let (Some(V::String(model)), Some(V::String(surface))) =
            (part.named("base_model"), part.named("part_name"))
        else {
            bail!("{label}: a model part without base_model and part_name");
        };
        let path = format!("models/{model}.skinned_model/render/{surface}/converted_model");
        out.push((
            format!("{model} {surface}"),
            surface_mesh(&target.read(&path)?, &path)?,
        ));
    }
    Ok(out)
}

fn configs_in(target: &mut ResourceDb, folder: &str) -> Result<Vec<(String, BinaryConfig)>> {
    let paths: Vec<String> = target
        .paths_with_prefix(folder)
        .filter(|p| p.ends_with(".options"))
        .map(str::to_owned)
        .collect();
    paths
        .into_iter()
        .map(|p| Ok((p.clone(), parse_config(target, &p, "item config")?)))
        .collect()
}

fn covers_back(config: &BinaryConfig) -> bool {
    matches!(
        config.root.named("data").and_then(|d| d.named("additional_model_slots")),
        Some(V::Indexed(slots)) if slots.contains(&V::String("back".to_owned()))
    )
}

/// One torso of the fit measure.
#[derive(Debug, Serialize)]
pub struct TorsoFit {
    pub torso: String,
    /// The share of the piece's vertices sunk into it.
    pub share: f64,
    /// The same of the native back pieces: their median and the largest.
    pub native_median: f64,
    pub native_max: f64,
    pub native_max_piece: String,
}

/// The stock torsos a back piece is measured against, and the native back
/// pieces' vertices.
pub struct BackReference {
    torsos: Vec<(String, Grid)>,
    natives: Vec<(String, Vec<[f64; 3]>)>,
}

impl BackReference {
    /// Every torso item's surfaces whose item leaves the back slot free (the
    /// exoskeletons take it), and every back item's.
    pub fn new(target: &mut ResourceDb) -> Result<Self> {
        let mut seen = BTreeSet::new();
        let mut torsos = vec![];
        for (path, config) in configs_in(target, "gameplay/items/armour/torso/")? {
            if covers_back(&config) {
                continue;
            }
            for (label, mesh) in item_meshes(target, &config, &path)? {
                if seen.insert(label.clone()) {
                    torsos.push((label, Grid::new(mesh)));
                }
            }
        }
        let mut natives = vec![];
        for (path, config) in configs_in(target, "gameplay/items/armour/back/")? {
            let points = item_meshes(target, &config, &path)?
                .into_iter()
                .flat_map(|(_, mesh)| mesh.positions)
                .collect();
            natives.push((path, points));
        }
        ensure!(
            !torsos.is_empty() && !natives.is_empty(),
            "no stock torsos or back pieces"
        );
        Ok(Self { torsos, natives })
    }
}

/// The back piece against every torso, beside the native back pieces; the
/// piece may sink into no torso more than the deepest native one does.
pub fn fit_back(
    reference: &BackReference,
    label: &str,
    points: &[[f64; 3]],
) -> Result<Vec<TorsoFit>> {
    let mut out = vec![];
    for (torso, grid) in &reference.torsos {
        let mut natives: Vec<(f64, &str)> = reference
            .natives
            .iter()
            .map(|(name, p)| (grid.sunk_share(p), name.as_str()))
            .collect();
        natives.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (native_max, native_max_piece) = *natives.last().context("no native back piece")?;
        let fit = TorsoFit {
            torso: torso.clone(),
            share: grid.sunk_share(points),
            native_median: natives[natives.len() / 2].0,
            native_max,
            native_max_piece: native_max_piece.to_owned(),
        };
        ensure!(
            fit.share <= fit.native_max,
            "{label} sinks into {torso} deeper than any native back piece: {:.1} % of its vertices (native at most {:.1} %, {})",
            fit.share * 100.0,
            fit.native_max * 100.0,
            fit.native_max_piece
        );
        out.push(fit);
    }
    Ok(out)
}

/// What a piece was measured against, and how it did.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FitRecord {
    Back { torsos: Vec<TorsoFit> },
    /// The same vertices and triangles as this 0.69d model.
    SameAs { model: String },
    /// Fitted onto the native head, and through the game's poses.
    Mask { covers_helmet: bool },
}

/// What the builder made of a piece.
#[derive(Debug, Serialize)]
pub struct PieceRecord {
    pub item: String,
    pub model: String,
    pub surfaces: Vec<String>,
    pub vertices: usize,
    pub materials: Vec<MaterialRecord>,
    pub fit: FitRecord,
}

/// Builds the manifest's pieces into `output` (`overlay/`,
/// `port-manifest.json`, `fit-report.json`). `patches`: the released
/// `resources.db.patch_<n>` over `db`, as players have them.
pub fn build(
    manifest: &Manifest,
    source: &Path,
    db: &Path,
    patches: &[PathBuf],
    output: &Path,
) -> Result<Vec<PieceRecord>> {
    crate::weapon::prepare_empty_output(output)?;
    let overlay = output.join("overlay");
    let out = Writer {
        overlay: &overlay,
        tag: "Armour-069d",
    };
    let mut target = crate::novice_026::game_view(db, patches)?;
    let released = released_combinations(&mut target)?;
    let reference = BackReference::new(&mut target)?;
    let inputs = MaterialInputs {
        source,
        max_texture_size: manifest.max_texture_size,
        released: &released,
    };
    let mut files = vec![];
    let mut records = vec![];
    // Each material converted once, from its one template.
    let mut materials: BTreeMap<String, MaterialRecord> = BTreeMap::new();
    for piece in &manifest.pieces {
        let native_pose = target.read(&format!(
            "models/{}.skinned_model/render/bind_pose",
            piece.template_model
        ))?;
        let surfaces = convert_surfaces(&mut target, source, piece, &native_pose)?;
        let drawn: BTreeSet<&String> = surfaces.iter().map(|s| &s.material).collect();
        ensure!(
            drawn == piece.materials.keys().collect(),
            "{}: draws {drawn:?}, the manifest names {:?}",
            piece.model,
            piece.materials.keys()
        );
        let mut piece_materials = vec![];
        for (name, template) in &piece.materials {
            if let Some(done) = materials.get(name) {
                ensure!(
                    &done.template == template,
                    "material {name} has two templates: {} and {template}",
                    done.template
                );
            } else {
                let record =
                    convert_material(&out, &mut target, &inputs, name, template, &mut files)?;
                materials.insert(name.clone(), record);
            }
            piece_materials.push(materials[name].clone());
        }
        model_files(&out, &mut target, source, piece, &surfaces, &mut files)?;
        let mut points = vec![];
        for surface in &surfaces {
            points.extend(surface_mesh(&surface.bytes, &surface.name)?.positions);
        }
        let fit = match &piece.fit {
            Fit::Back => {
                let torsos = fit_back(&reference, &piece.item, &points)?;
                let above_median = torsos.iter().filter(|f| f.share > f.native_median).count();
                let worst = torsos
                    .iter()
                    .max_by(|a, b| a.share.total_cmp(&b.share))
                    .context("no torso measured")?;
                println!(
                    "{} ({}): {} surfaces, {} vertices; sunk into {} torsos above the native median, at most {:.1} % ({}; native up to {:.1} %)",
                    piece.item,
                    piece.model,
                    surfaces.len(),
                    points.len(),
                    above_median,
                    worst.share * 100.0,
                    worst.torso,
                    worst.native_max * 100.0
                );
                FitRecord::Back { torsos }
            }
            Fit::SameAs { model } => {
                let vertices = same_geometry(source, &piece.model, model)?;
                println!(
                    "{} ({}): {} surfaces, {vertices} vertices, the vertices and triangles of {model}",
                    piece.item,
                    piece.model,
                    surfaces.len()
                );
                FitRecord::SameAs {
                    model: model.clone(),
                }
            }
            &Fit::Mask { covers_helmet } => FitRecord::Mask { covers_helmet },
        };
        records.push(PieceRecord {
            item: piece.item.clone(),
            model: piece.model.clone(),
            surfaces: surfaces.iter().map(|s| s.name.clone()).collect(),
            vertices: points.len(),
            materials: piece_materials,
            fit,
        });
    }
    // The diffuse maps' intermediate files (diffuse_from_albedo).
    if output.join("work").exists() {
        fs::remove_dir_all(output.join("work"))?;
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    crate::weapon::reject_duplicate_outputs(&files)?;
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "asset_id": manifest.asset_id,
            "donor_build": "0.69d",
            "target_build": "0.26g",
            "gloss_range": [GLOSS.0, GLOSS.1],
            "fresnel_range": [FRESNEL.0, FRESNEL.1],
            "files": files,
        }))?,
    )?;
    fs::write(
        output.join("fit-report.json"),
        serde_json::to_vec_pretty(&records)?,
    )?;
    crate::model_validation::validate_overlay_on(&mut target, &overlay)?;
    println!(
        "Built {} 0.69d pieces: {} resources",
        records.len(),
        files.len()
    );
    Ok(records)
}

/// The camouflage maps of released vests and trousers whose donor had none
/// (`ports/survarium-069d-camo-maps-to-026g.json`): each names a diffuse map
/// the released game has and 0.69d ships with its camouflage maps at the same
/// path, a surface that draws it in both builds (whose UVs must be the same:
/// the mask then fits, however the two paintings differ), and the native
/// diffuse whose maps' options they take.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CamouflageManifest {
    pub asset_id: String,
    pub textures: Vec<CamouflageTexture>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CamouflageTexture {
    /// The diffuse map, under `textures/`, without `.dds`.
    pub texture: String,
    /// A model under `models/` (without `.skinned_model`) that both builds
    /// ship, and its surface that draws the map.
    pub model: String,
    pub surface: String,
    /// A native diffuse whose camouflage maps' options these take.
    pub template: String,
}

impl CamouflageManifest {
    pub fn load(path: &Path) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(&fs::read(path)?)
            .with_context(|| format!("reading {}", path.display()))?;
        ensure!(!manifest.textures.is_empty(), "{}: no textures", path.display());
        Ok(manifest)
    }
}

/// A 0.26g skinned surface's UVs (the last 8 bytes of each vertex) and
/// indices.
fn uvs_026(raw: &[u8], label: &str) -> Result<(Vec<[f32; 2]>, Vec<u8>)> {
    let read = |at: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(
            raw.get(at..at + 4).with_context(|| format!("{label}: truncated"))?.try_into()?,
        ))
    };
    ensure!(read(0)? == 3, "{label}: no vertex chunk");
    let (size, count) = (read(4)? as usize, read(8)? as usize);
    ensure!(count > 0 && (size - 4) % count == 0, "{label}: odd vertex chunk");
    let stride = (size - 4) / count;
    let mut uv = Vec::with_capacity(count);
    for v in 0..count {
        let at = 12 + v * stride + stride - 8;
        uv.push([f32::from_bits(read(at)?), f32::from_bits(read(at + 4)?)]);
    }
    let at = 8 + size;
    ensure!(read(at)? == 4, "{label}: no index chunk");
    let indices = raw
        .get(at + 12..at + 12 + 2 * read(at + 8)? as usize)
        .with_context(|| format!("{label}: truncated indices"))?
        .to_vec();
    Ok((uv, indices))
}

/// The largest UV difference between the released surface and 0.69d's of
/// the same model, which must have the same vertices in the same triangles.
fn uv_difference(released: &[u8], donor: &crate::v069d_skinned::Surface, label: &str) -> Result<f32> {
    let (ours, our_indices) = uvs_026(released, label)?;
    let (theirs, their_indices) = uvs_026(&to_026_four_bone(donor)?, label)?;
    ensure!(
        ours.len() == theirs.len() && our_indices == their_indices,
        "{label}: the released surface and 0.69d's are other meshes"
    );
    Ok(ours
        .iter()
        .zip(&theirs)
        .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()))
        .fold(0.0, f32::max))
}

/// How far a UV may move for 0.69d's mask to fit: a texel of the 1024 maps
/// 0.26g's characters draw (the builds store UVs at different precisions).
pub const SAME_UV: f32 = 1.0 / 1024.0;

/// What [`build_camouflage_maps`] made of one texture.
#[derive(Debug, Serialize)]
pub struct CamouflageRecord {
    pub texture: String,
    pub template: String,
    /// The surface checked, and its largest UV difference (see [`SAME_UV`]).
    pub surface: String,
    pub uv_difference: f32,
    pub maps: Vec<String>,
}

/// The camouflage maps 0.69d ships beside each manifest texture, converted to
/// the released diffuse's size as [`camouflage_maps`] converts a ported
/// piece's: for the released vests and trousers whose donor had no maps (a
/// camouflage on them showed nothing). `source` holds 0.69d's maps and the
/// manifest's surfaces at their archive paths.
pub fn build_camouflage_maps(
    manifest: &CamouflageManifest,
    source: &Path,
    db: &Path,
    patches: &[PathBuf],
    output: &Path,
) -> Result<Vec<CamouflageRecord>> {
    crate::weapon::prepare_empty_output(output)?;
    let overlay = output.join("overlay");
    let out = Writer {
        overlay: &overlay,
        tag: "Camouflage-069d",
    };
    let mut target = crate::novice_026::game_view(db, patches)?;
    let mut files = vec![];
    let mut records = vec![];
    for entry in &manifest.textures {
        let dds = format!("textures/{}.dds", entry.texture);
        let released = target.read(&dds).with_context(|| format!("{dds}: not in the released game"))?;
        let size = parse_dds(&released, &dds)?;
        let surface = format!(
            "models/{}.skinned_model/render/{}/converted_model",
            entry.model, entry.surface
        );
        let label = format!("{} {}", entry.model, entry.surface);
        let ours = target.read(&surface).with_context(|| format!("{surface}: not in the released game"))?;
        let difference = uv_difference(&ours, &donor_surface(source, &entry.model, &entry.surface)?, &label)?;
        ensure!(
            difference <= SAME_UV,
            "{label}: UVs {difference} away from 0.69d's: its mask does not fit {dds}"
        );
        let inputs = MaterialInputs {
            source,
            max_texture_size: size.width.max(size.height),
            released: &BTreeSet::new(),
        };
        let maps = camouflage_maps(&out, &mut target, &inputs, &entry.texture, &entry.template, &mut files)?;
        ensure!(maps.iter().any(|m| m.ends_with("_aoac")), "{dds}: 0.69d has no _aoac beside it");
        println!("{}: {} (UVs within {difference})", entry.texture, maps.join(", "));
        records.push(CamouflageRecord {
            texture: entry.texture.clone(),
            template: entry.template.clone(),
            surface: label,
            uv_difference: difference,
            maps,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    crate::weapon::reject_duplicate_outputs(&files)?;
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "asset_id": manifest.asset_id,
            "donor_build": "0.69d",
            "target_build": "0.26g",
            "files": files,
        }))?,
    )?;
    fs::write(output.join("camouflage-report.json"), serde_json::to_vec_pretty(&records)?)?;
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dxt5_block(c0: u16, c1: u16, indices: u32) -> Vec<u8> {
        let mut b = vec![0xff, 0xff, 0, 0, 0, 0, 0, 0];
        b.extend_from_slice(&c0.to_le_bytes());
        b.extend_from_slice(&c1.to_le_bytes());
        b.extend_from_slice(&indices.to_le_bytes());
        b
    }

    #[test]
    fn dxt5_colour_blocks_decode_the_same_as_dxt1() {
        // In order: kept as it is.
        let kept = dxt5_to_dxt1(&dxt5_block(0xf800, 0x001f, 0x1b1b_1b1b)).unwrap();
        assert_eq!(kept, [0x00, 0xf8, 0x1f, 0x00, 0x1b, 0x1b, 0x1b, 0x1b]);
        // The other way round: endpoints and indices swapped, 0 <-> 1, 2 <-> 3.
        let swapped = dxt5_to_dxt1(&dxt5_block(0x001f, 0xf800, 0b11_10_01_00)).unwrap();
        assert_eq!(&swapped[..4], &[0x00, 0xf8, 0x1f, 0x00]);
        assert_eq!(
            u32::from_le_bytes(swapped[4..8].try_into().unwrap()) & 0xff,
            0b10_11_00_01
        );
        // Equal endpoints: one colour, index 0 (index 3 would be transparent).
        let flat = dxt5_to_dxt1(&dxt5_block(0x1234, 0x1234, 0xffff_ffff)).unwrap();
        assert_eq!(&flat[4..], &[0, 0, 0, 0]);
        assert!(dxt5_to_dxt1(&[0; 15]).is_err());
    }

    fn dds(width: u32, height: u32, mips: u32, four_cc: &[u8; 4]) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..4].copy_from_slice(b"DDS ");
        b[4..8].copy_from_slice(&124u32.to_le_bytes());
        b[12..16].copy_from_slice(&height.to_le_bytes());
        b[16..20].copy_from_slice(&width.to_le_bytes());
        b[28..32].copy_from_slice(&mips.to_le_bytes());
        b[76..80].copy_from_slice(&32u32.to_le_bytes());
        b[80..84].copy_from_slice(&4u32.to_le_bytes());
        b[84..88].copy_from_slice(four_cc);
        let block = block_bytes(four_cc).unwrap();
        for level in 0..mips {
            let n = blocks((width >> level).max(1), (height >> level).max(1));
            // Each level filled with its own number, to see which ones stay.
            b.extend(std::iter::repeat_n(level as u8 + 1, n * block));
        }
        b.push(1);
        b
    }

    #[test]
    fn large_maps_shrink_by_their_own_mips() {
        let source = dds(64, 64, 5, b"DXT1");
        let out = convert_texture(&source, "test", Map::Smoothness.format(), 32).unwrap();
        let info = parse_dds(&out, "out").unwrap();
        assert_eq!((info.width, info.height), (32, 32));
        // 32 down to 4: four levels; the first is the source's second.
        assert_eq!(info.mip_levels, 4);
        assert_eq!(out[128], 2);
        assert_eq!(out.len(), 128 + (64 + 16 + 4 + 1) * 8 + 1);
        // Linear data: the trailing colour-space byte is 0.
        assert_eq!(*out.last().unwrap(), 0);
    }

    #[test]
    fn a_dxt5_colour_map_becomes_dxt1_and_a_normal_map_must_be_dxt5() {
        let source = dds(16, 16, 3, b"DXT5");
        let out = convert_texture(&source, "test", Map::Albedo.format(), 1024).unwrap();
        assert_eq!(&out[84..88], b"DXT1");
        assert_eq!(out.len(), 128 + (16 + 4 + 1) * 8 + 1);
        assert_eq!(*out.last().unwrap(), 1);
        assert!(convert_texture(&dds(16, 16, 3, b"DXT1"), "test", Map::Normal.format(), 1024).is_err());
    }

    #[test]
    fn a_surfaces_uvs_are_its_vertices_last_eight_bytes() {
        let mut raw = vec![];
        for v in [3u32, 4 + 2 * 16, 2] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for (u, v) in [(0.25f32, 0.5f32), (1.0, 0.0)] {
            raw.extend_from_slice(&[0; 8]);
            raw.extend_from_slice(&u.to_le_bytes());
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for v in [4u32, 4 + 4, 2] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&[0, 0, 1, 0]);
        let (uv, indices) = uvs_026(&raw, "test").unwrap();
        assert_eq!(uv, [[0.25, 0.5], [1.0, 0.0]]);
        assert_eq!(indices, [0, 0, 1, 0]);
    }

    #[test]
    fn camouflage_maps_keep_the_released_formats() {
        // A 0.69d vest's mask at 1024x2048 goes down to the diffuse's 512x1024.
        let mask = convert_texture(&dds(1024, 2048, 3, b"DXT1"), "aoac", CAMOUFLAGE_MAPS[0].1, 1024).unwrap();
        let info = parse_dds(&mask, "aoac").unwrap();
        assert_eq!((info.width, info.height, &info.four_cc), (512, 1024, b"DXT1"));
        // The part's camouflage normal stays a normal map's DXT5; a DXT1 one is refused.
        assert!(convert_texture(&dds(16, 16, 3, b"DXT5"), "camo_nmap", CAMOUFLAGE_MAPS[2].1, 1024).is_ok());
        assert!(convert_texture(&dds(16, 16, 3, b"DXT1"), "camo_nmap", CAMOUFLAGE_MAPS[2].1, 1024).is_err());
        assert_eq!(CAMOUFLAGE_MAPS.map(|(suffix, _)| suffix), ["_aoac", "_camo", "_camo_nmap", "_camo_smap"]);
    }

    #[test]
    fn stored_bounds_turn_half_about_the_up_axis() {
        // The native Wanderer container: vertices x -0.179..0.074, z -0.315..-0.125;
        // stored x -0.074..0.179, z 0.125..0.315.
        let (min, max) = stored_bounds([-0.179, 1.056, -0.315], [0.074, 1.476, -0.125]);
        assert_eq!(min, [-0.074, 1.056, 0.125]);
        assert_eq!(max, [0.179, 1.476, 0.315]);
    }

    #[test]
    fn sunk_vertices_are_the_near_ones_behind_the_surface() {
        // A square in z = 0 facing +z, cut in two triangles.
        let mesh = Mesh {
            positions: vec![
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [1.0, 1.0, 0.0],
                [-1.0, 1.0, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        };
        let grid = Grid::new(mesh);
        assert!(grid.signed_distance([0.2, 0.1, 0.01]).unwrap() > 0.0);
        assert!(grid.signed_distance([0.2, 0.1, -0.01]).unwrap() < 0.0);
        // Beyond NEAR: not measured.
        assert_eq!(grid.signed_distance([0.2, 0.1, -0.2]), None);
        let points = [
            [0.0, 0.0, 0.01],
            [0.0, 0.0, -0.002],
            [0.0, 0.0, -0.02],
            [0.0, 0.0, -0.3],
        ];
        assert_eq!(grid.sunk_share(&points), 0.25);
    }

    #[test]
    fn a_manifest_names_its_fit() {
        let piece = |fit: &str| {
            serde_json::from_str::<Manifest>(&format!(
                r#"{{"asset_id": "a", "max_texture_size": 1024, "pieces": [{{"item": "i", "model": "m",
                   "template_model": "t", "materials": {{"dm": "tm"}}, "fit": {fit}}}]}}"#
            ))
            .map(|m| m.pieces.into_iter().next().unwrap().fit)
        };
        assert_eq!(piece(r#"{"kind": "back"}"#).unwrap(), Fit::Back);
        assert_eq!(
            piece(r#"{"kind": "same_as", "model": "r"}"#).unwrap(),
            Fit::SameAs { model: "r".into() }
        );
        assert_eq!(
            piece(r#"{"kind": "mask", "covers_helmet": true}"#).unwrap(),
            Fit::Mask { covers_helmet: true }
        );
        // A recolour names what it recolours; a mask says whether it covers
        // the helmet; no other kind.
        assert!(piece(r#"{"kind": "same_as"}"#).is_err());
        assert!(piece(r#"{"kind": "mask"}"#).is_err());
        assert!(piece(r#"{"kind": "head"}"#).is_err());
    }
}
