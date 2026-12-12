// SPDX-License-Identifier: GPL-3.0-or-later
use crate::weapons_026::donor_069d::convert::{self, u32_at};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::manifest::BuiltFile;
use crate::weapon::{parse_config, record_file, write_generated_config};
use crate::{BinaryConfig, ConfigValue as V, NamedValue, ResourceDb};
use anyhow::{Context, Result, bail, ensure};

pub(super) const DICT: &str = "gameplay/db_static_dictionaries";
const MATERIAL_TEMPLATE: &str = "material_instances/weapons/ak_12.material";
pub(super) const SOURCE: &str = "converted:0.69d0";
/// The folder every new file goes under, after its kind's root.
pub const NS: &str = "v069d";

/// 0.69d weapon rigs keep their meshes rotated half a turn about Y from the
/// frame their bind pose and locators are written in (x and z negated).
pub(super) fn mesh_from_bind(p: [f32; 3]) -> [f32; 3] {
    [-p[0], p[1], -p[2]]
}

pub(super) fn field(name: &str, value: V) -> NamedValue {
    NamedValue {
        name: name.into(),
        value,
    }
}
pub(super) fn s(v: impl Into<String>) -> V {
    V::String(v.into())
}
pub(super) fn float3(v: Option<&V>) -> Result<[f32; 3]> {
    match v {
        Some(V::Float3(f)) => Ok(*f),
        other => bail!("expected a float3, found {other:?}"),
    }
}
pub(super) fn string_of(v: Option<&V>) -> Result<&str> {
    match v {
        Some(V::String(s)) => Ok(s),
        other => bail!("expected a string, found {other:?}"),
    }
}
pub(super) fn int_of(v: Option<&V>) -> Result<i32> {
    match v {
        Some(V::Integer(i)) => Ok(*i),
        other => bail!("expected an integer, found {other:?}"),
    }
}
pub(super) fn at<'v>(root: &'v V, path: &str) -> Option<&'v V> {
    path.split('.').try_fold(root, |v, k| v.named(k))
}
pub(super) fn list(v: Option<&V>) -> &[V] {
    match v {
        Some(V::Indexed(items)) => items,
        _ => &[],
    }
}

/// `weapons/<rest>` -> `weapons/v069d/<rest>`: a donor resource name in this
/// port's own folder.
pub fn ns_name(name: &str) -> Result<String> {
    let rest = name
        .strip_prefix("weapons/")
        .with_context(|| format!("{name} is not under weapons/"))?;
    Ok(format!("weapons/{NS}/{rest}"))
}

pub(super) struct Out<'a> {
    pub(super) overlay: &'a Path,
    pub(super) work: &'a Path,
    pub(super) files: Vec<BuiltFile>,
    pub(super) written: BTreeSet<String>,
}

impl Out<'_> {
    pub(super) fn raw(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        ensure!(self.written.insert(path.into()), "{path} written twice");
        let dest = crate::archive::safe_join(self.overlay, path)?;
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::write(dest, bytes)?;
        self.files.push(record_file(path, SOURCE, bytes));
        Ok(())
    }
    pub(super) fn config(&mut self, path: &str, root: V) -> Result<()> {
        ensure!(self.written.insert(path.into()), "{path} written twice");
        write_generated_config(
            self.overlay,
            path,
            &BinaryConfig { root },
            SOURCE,
            &mut self.files,
        )
    }
    pub(super) fn has(&self, path: &str) -> bool {
        self.written.contains(path)
    }
    pub(super) fn read(&self, path: &str) -> Result<Vec<u8>> {
        Ok(fs::read(crate::archive::safe_join(self.overlay, path)?)?)
    }
}

pub(super) fn donor_config(donor: &mut ResourceDb, path: &str) -> Result<BinaryConfig> {
    let bytes = donor
        .read(path)
        .with_context(|| format!("reading donor {path}"))?;
    BinaryConfig::parse(&bytes).with_context(|| format!("parsing donor {path}"))
}

/// A bind pose: per bone its name and translation.
pub(super) fn bind_pose(b: &[u8]) -> Result<Vec<(String, [f32; 3])>> {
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
        out.push((name, [f[0], f[1], f[2]]));
    }
    ensure!(at == b.len(), "bind pose has trailing bytes");
    Ok(out)
}

/// 0.69d's item configs: `gameplay/game.options`.
pub struct Game {
    pub(super) root: V,
}

impl Game {
    pub fn load(donor: &mut ResourceDb) -> Result<Self> {
        Ok(Self {
            root: donor_config(donor, "gameplay/game.options")?.root,
        })
    }
    pub(super) fn weapon(&self, key: &str) -> Result<&V> {
        at(&self.root, &format!("weapons.{key}"))
            .with_context(|| format!("0.69d has no weapons.{key}"))
    }
    pub(super) fn module(&self, id: &str) -> Result<&V> {
        at(&self.root, &format!("weapon_modules.{id}"))
            .with_context(|| format!("0.69d has no weapon_modules.{id}"))
    }
}

#[derive(Clone)]
pub(super) struct Locator {
    pub(super) name: String,
    pub(super) bone: String,
    pub(super) bone_idx: i32,
    pub(super) position: [f32; 3],
    pub(super) rotation: [f32; 3],
}

pub(super) fn locators(properties: &V) -> Result<Vec<Locator>> {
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

pub(super) fn locator_value(l: &Locator) -> V {
    // Native field order (the AK-12's).
    V::Named(vec![
        field("rotation", V::Float3(l.rotation)),
        field("position", V::Float3(l.position)),
        field("name", s(&l.name)),
        field("bone_idx", V::Integer(l.bone_idx)),
        field("bone_name", s(&l.bone)),
    ])
}

/// A static model's LOD0 surfaces and their materials.
pub(super) fn lod0_surfaces(settings: &V, path: &str) -> Result<Vec<(String, String)>> {
    let surfaces = list(at(settings, "lod_hierrarchy.LOD0.surfaces"));
    ensure!(!surfaces.is_empty(), "{path} has no LOD0 surface");
    surfaces
        .iter()
        .map(|surface| {
            let surface = string_of(Some(surface))?.to_owned();
            let material = string_of(at(
                settings,
                &format!("material_settings.{surface}.material_name"),
            ))?
            .to_owned();
            Ok((surface, material))
        })
        .collect()
}

/// The donor map roles and the 0.26g ones they feed.
const MAP_ROLES: [(&str, &str, Option<ToneCurve>); 4] = [
    ("t_albedo", "texture_diffuse", Some(ALBEDO)),
    ("t_normal", "texture_normal", None),
    (
        "t_smoothness",
        "texture_roughness",
        Some(SMOOTHNESS_TO_GLOSS),
    ),
    ("t_metalness", "texture_fresnel", Some(METALNESS_TO_FRESNEL)),
];

pub(super) fn build_material(
    name: &str,
    donor: &mut ResourceDb,
    target: &mut ResourceDb,
    out: &mut Out,
) -> Result<()> {
    let ours = format!("material_instances/{}.material", ns_name(name)?);
    if out.has(&ours) {
        return Ok(());
    }
    ensure!(!target.contains(&ours), "{ours} exists in the target");
    let path = format!("material_instances/{name}.material");
    let source = donor_config(donor, &path)?;
    let effect = at(&source.root, "material.g_stage.effect")
        .with_context(|| format!("{path} has no g_stage effect"))?;
    let mut material = parse_config(target, MATERIAL_TEMPLATE, "native rifle material")?;
    let mut names = BTreeMap::new();
    for (role, native, _) in MAP_ROLES {
        let texture = string_of(at(effect, &format!("{role}.value")))
            .with_context(|| format!("{path}: {role}"))?
            .to_owned();
        ensure!(!texture.is_empty(), "{path} binds no {role}");
        material.root.set_path(
            &format!("material.g_stage.effect.{native}.value"),
            s(ns_name(&texture)?),
        )?;
        names.insert(role, texture);
    }
    for (role, _, curve) in MAP_ROLES {
        let texture = &names[role];
        let dds = format!("textures/{}.dds", ns_name(texture)?);
        if out.has(&dds) {
            continue;
        }
        let bytes = donor.read(&format!("textures/{texture}.dds"))?;
        let bytes = if role == "t_albedo" {
            let metalness = donor.read(&format!("textures/{}.dds", names["t_metalness"]))?;
            diffuse_dds(&bytes, &metalness, &dds, out.work)?
        } else {
            match curve {
                Some(curve) => remap_dds(&bytes, curve)?,
                None => bytes,
            }
        };
        out.raw(&dds, &bytes)?;
        let options = donor_config(donor, &format!("textures/{texture}.options"))?;
        out.config(
            &format!("textures/{}.options", ns_name(texture)?),
            options.root,
        )?;
    }
    // The detail normal stays the template's (`det/weap_nmap`, the one the
    // 0.69d weapons name too; the cartridges name another, not ported).
    out.config(&ours, material.root)
}

/// The 0.26g diffuse of a 0.69d albedo and metalness pair (see
/// [`convert::diffuse_from_albedo`]), DXT1 with mips like a native weapon's.
fn diffuse_dds(albedo: &[u8], metalness: &[u8], name: &str, work: &Path) -> Result<Vec<u8>> {
    let (w, h, a) = convert::decode_dxt1(albedo)?;
    let (mw, mh, m) = convert::decode_dxt1(metalness)?;
    let px: Vec<[u8; 3]> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let metal = m[(y * mh / h) * mw + x * mw / w][0];
            convert::diffuse_from_albedo(a[i], metal)
        })
        .collect();
    fs::create_dir_all(work)?;
    let stem = name.replace('/', "_");
    let tga = work.join(format!("{stem}.tga"));
    let dds = work.join(format!("{stem}.dds"));
    fs::write(&tga, convert::tga(w, h, &px)?)?;
    crate::armor::convert_texture(&tga, &dds, crate::manifest::TextureCompression::Dxt1)?;
    let out = crate::duty_026::texture_dds(&fs::read(&dds)?, name, true)?;
    fs::remove_file(&tga)?;
    fs::remove_file(&dds)?;
    Ok(out)
}

// Keep the tone curves used by the original icon and material export.
#[derive(Clone, Copy, Debug)]
pub struct ToneCurve(pub &'static [(u8, u8)]);

impl ToneCurve {
    pub fn apply(&self, v: u8) -> u8 {
        let knots = self.0;
        let x = f32::from(v);
        for pair in knots.windows(2) {
            let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
            if v <= x1 {
                let t = (x - f32::from(x0)) / f32::from(x1 - x0).max(1.0);
                return (f32::from(y0) + t * (f32::from(y1) - f32::from(y0)))
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
        knots.last().map_or(v, |k| k.1)
    }
}

/// 0.69d -> 0.26g calibration, fitted on the seven assault-rifle texture sets
/// both builds ship (AK-74N, AK-12, A-545, AKMN, Vepr main/second, SR-3M):
/// quantiles of each 0.69d map against its 0.26g counterpart (mip 3), pooled.
/// Smoothness is 0.36 x (power 0.98, kept linear); metalness to Fresnel
/// follows 0.162 x m^0.388 (normalised). Per-pixel fits do no better for
/// these two (RMS 0.100 against 0.103, 0.082 against 0.093), so they are
/// remapped losslessly in the DXT endpoints. [`ALBEDO`] alone (about half as
/// bright from 32 up) leaves bare metal bright: the diffuse uses
/// [`diffuse_from_albedo`] instead; the curve stays for reference.
pub const ALBEDO: ToneCurve = ToneCurve(&[
    (0, 4),
    (16, 15),
    (32, 20),
    (48, 25),
    (64, 32),
    (80, 37),
    (96, 43),
    (112, 51),
    (128, 63),
    (144, 75),
    (160, 83),
    (255, 134),
]);
pub const SMOOTHNESS_TO_GLOSS: ToneCurve = ToneCurve(&[(0, 0), (255, 91)]);
pub const METALNESS_TO_FRESNEL: ToneCurve = ToneCurve(&[
    (0, 0),
    (4, 8),
    (16, 14),
    (32, 18),
    (64, 24),
    (96, 28),
    (128, 32),
    (160, 34),
    (192, 37),
    (224, 39),
    (255, 41),
]);

fn remap_565(c: u16, curve: ToneCurve) -> u16 {
    let r = u32::from(c >> 11) * 255 / 31;
    let g = u32::from((c >> 5) & 63) * 255 / 63;
    let b = u32::from(c & 31) * 255 / 31;
    let [r, g, b] = [r, g, b].map(|v| u32::from(curve.apply(v as u8)));
    let pack = |v: u32, max: u32| ((v * max + 127) / 255) as u16;
    (pack(r, 31) << 11) | (pack(g, 63) << 5) | pack(b, 31)
}

/// Applies `curve` to every colour endpoint of a DXT1 or DXT5 DDS, every
/// mip. Blocks keep their indices; DXT1 blocks keep their mode (an endpoint
/// pair that the curve would make equal or reorder is left as it is, so a
/// transparent-black block cannot appear).
pub fn remap_dds(bytes: &[u8], curve: ToneCurve) -> Result<Vec<u8>> {
    ensure!(bytes.len() >= 128 && &bytes[..4] == b"DDS ", "not a DDS");
    let h = u32_at(bytes, 12)? as usize;
    let w = u32_at(bytes, 16)? as usize;
    let mips = (u32_at(bytes, 28)? as usize).max(1);
    let block = match &bytes[84..88] {
        b"DXT1" => 8,
        b"DXT5" => 16,
        other => bail!(
            "unsupported DDS format {:?}",
            String::from_utf8_lossy(other)
        ),
    };
    let mut out = bytes.to_vec();
    let mut at = 128;
    for mip in 0..mips {
        let blocks = (w >> mip).max(1).div_ceil(4) * (h >> mip).max(1).div_ceil(4);
        for _ in 0..blocks {
            let c = at + block - 8;
            ensure!(c + 8 <= out.len(), "DDS shorter than its mips");
            let c0 = u16::from_le_bytes([out[c], out[c + 1]]);
            let c1 = u16::from_le_bytes([out[c + 2], out[c + 3]]);
            let (n0, n1) = (remap_565(c0, curve), remap_565(c1, curve));
            // DXT1 picks its mode by c0 > c1; DXT5 colour is always 4-colour.
            let keeps_mode = block == 16 || (c0 > c1) == (n0 > n1) && (c0 == c1) == (n0 == n1);
            if keeps_mode {
                out[c..c + 2].copy_from_slice(&n0.to_le_bytes());
                out[c + 2..c + 4].copy_from_slice(&n1.to_le_bytes());
            }
            at += block;
        }
    }
    Ok(out)
}
