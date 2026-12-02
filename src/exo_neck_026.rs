// SPDX-License-Identifier: GPL-3.0-or-later
//! The Duty and Freedom exoskeleton helmets with the collar of their own
//! exoskeleton (owner's request, 2026-12-02). `docs/duty-equipment-026.md`,
//! "The collar on the helmet".
//!
//! STK2 made the exoskeleton one character: its helmet ends at the chin, and
//! the body's `torso_s` carries the neck, a padded ring from the vest up to
//! the helmet's rim (u 0.85-0.93 of the torso texture) and a disc closing it
//! inside (u 0.86, v 0.47): two UV islands, the only ones weighted to the
//! Neck bone (with Chest). Over any other torso the helmet had nothing under
//! its chin. The pack moves both islands, vertex and texel for texel, from
//! the body to a second surface of the helmet's model (`neck_s`, drawn in the
//! body's material), which the helmet item draws as an additional model: the
//! full exoskeleton draws the same triangles as before, once, and the helmet
//! brings its collar to every torso. The bodies keep their vertex buffer and
//! lose the collar's triangles; as a later pack may not replace a file an
//! earlier one added (the Freedom body's, `exo-decals`), each body's model
//! is a new one beside the old.
use crate::content_pack::{Operation, PackManifest, patch::base_layers, value};
use crate::{BinaryConfig, ConfigValue as V, NamedValue, ResourceDb};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const PACK_ID: &str = "exo-neck";
pub const PACK_VERSION: &str = "1";
/// The helmet model's new surface.
pub const SURFACE: &str = "neck_s";

struct Suit {
    ns: &'static str,
    helmet: &'static str,
    torso: &'static str,
    /// The body's model without the collar.
    body_model: &'static str,
}

const SUITS: [Suit; 2] = [
    Suit {
        ns: "duty_026",
        helmet: "gameplay/items/armour/helmet/duty_exo_026.options",
        torso: "gameplay/items/armour/torso/duty_exo_026.options",
        body_model: "duty_exo_torso_s2",
    },
    Suit {
        ns: "freedom_026",
        helmet: "gameplay/items/armour/helmet/freedom_exo_026.options",
        torso: "gameplay/items/armour/torso/freedom_exo_026.options",
        body_model: "freedom_exo_torso_s2",
    },
];

/// Both suits' bodies are one mesh (`duty_03_torso_s1`, `torso_s`).
const TORSO_SHA256: &str = "1b466d0c2d2071b5242bcdab61e7310c0bc84a770ff55e9f1c1dae4ab5a404d1";
const COLLAR_VERTICES: usize = 129;
const COLLAR_TRIANGLES: usize = 184;
const ITEM_TABLES: [&str; 4] = ["data", "data_full", "data_long", "data_short"];

/// Position, four bones, three weights (the fourth is the rest), normal,
/// tangent, binormal, UV.
const STRIDE: usize = 48;

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn u32_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).context("truncated mesh")?.try_into()?) as usize)
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// A four-weight skinned surface: its vertex bytes and triangles.
struct Mesh {
    vertices: Vec<[u8; STRIDE]>,
    triangles: Vec<[u16; 3]>,
}

impl Mesh {
    fn parse(b: &[u8]) -> Result<Self> {
        ensure!(u32_at(b, 0)? == 3, "no vertex chunk");
        let n = u32_at(b, 8)?;
        ensure!(
            u32_at(b, 4)? == 4 + n * STRIDE,
            "not 48-byte four-weight vertices"
        );
        let index_at = 8 + 4 + n * STRIDE;
        ensure!(u32_at(b, index_at)? == 4, "no index chunk");
        let ni = u32_at(b, index_at + 8)?;
        ensure!(
            ni % 3 == 0
                && u32_at(b, index_at + 4)? == 4 + ni * 2
                && b.len() == index_at + 12 + ni * 2,
            "bad index chunk"
        );
        let vertices = b[12..index_at]
            .chunks_exact(STRIDE)
            .map(|v| v.try_into().unwrap())
            .collect();
        let indices: Vec<u16> = b[index_at + 12..]
            .chunks_exact(2)
            .map(|i| u16::from_le_bytes([i[0], i[1]]))
            .collect();
        ensure!(
            indices.iter().all(|&i| usize::from(i) < n),
            "index outside the vertices"
        );
        let triangles = indices
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
            .collect();
        Ok(Self {
            vertices,
            triangles,
        })
    }

    fn to_bytes(&self) -> Vec<u8> {
        let n = self.vertices.len();
        let ni = self.triangles.len() * 3;
        let mut b = Vec::with_capacity(24 + n * STRIDE + ni * 2);
        for v in [3, 4 + n * STRIDE, n] {
            b.extend_from_slice(&(v as u32).to_le_bytes());
        }
        self.vertices.iter().for_each(|v| b.extend_from_slice(v));
        for v in [4, 4 + ni * 2, ni] {
            b.extend_from_slice(&(v as u32).to_le_bytes());
        }
        self.triangles
            .iter()
            .flatten()
            .for_each(|i| b.extend_from_slice(&i.to_le_bytes()));
        b
    }

    /// How much of vertex `v` follows `bone`.
    fn weight(&self, v: usize, bone: u8) -> f32 {
        let b = &self.vertices[v];
        let w: [f32; 3] = std::array::from_fn(|k| f32_at(b, 16 + k * 4));
        let w = [w[0], w[1], w[2], 1.0 - w[0] - w[1] - w[2]];
        (0..4).filter(|&k| b[12 + k] == bone).map(|k| w[k]).sum()
    }

    fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for v in &self.vertices {
            for k in 0..3 {
                min[k] = min[k].min(f32_at(v, k * 4));
                max[k] = max[k].max(f32_at(v, k * 4));
            }
        }
        (min, max)
    }
}

/// The collar's triangles: every triangle of a UV island (triangles joined
/// by shared vertices) with a vertex on `bone`.
fn collar_triangles(mesh: &Mesh, bone: u8) -> Vec<bool> {
    let mut parent: Vec<usize> = (0..mesh.vertices.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for t in &mesh.triangles {
        for k in 1..3 {
            let (a, b) = (
                root(&mut parent, usize::from(t[0])),
                root(&mut parent, usize::from(t[k])),
            );
            parent[a] = b;
        }
    }
    let on_bone: BTreeSet<usize> = (0..mesh.vertices.len())
        .filter(|&v| mesh.weight(v, bone) > 0.0)
        .map(|v| root(&mut parent, v))
        .collect();
    mesh.triangles
        .iter()
        .map(|t| on_bone.contains(&root(&mut parent, usize::from(t[0]))))
        .collect()
}

/// The body without its collar (the same vertices) and the collar (its own
/// vertices, in the body's order, and triangles).
fn split_collar(body: &Mesh, bone: u8) -> Result<(Mesh, Mesh)> {
    let collar = collar_triangles(body, bone);
    let mut in_collar = vec![false; body.vertices.len()];
    for (t, _) in body.triangles.iter().zip(&collar).filter(|(_, c)| **c) {
        t.iter().for_each(|&v| in_collar[usize::from(v)] = true);
    }
    let mut used = vec![None; body.vertices.len()];
    let mut vertices = vec![];
    for (v, slot) in used.iter_mut().enumerate().filter(|(v, _)| in_collar[*v]) {
        *slot = Some(u16::try_from(vertices.len())?);
        vertices.push(body.vertices[v]);
    }
    let mut kept = vec![];
    let mut moved = vec![];
    for (t, &c) in body.triangles.iter().zip(&collar) {
        if c {
            moved.push(t.map(|v| used[usize::from(v)].unwrap()));
        } else {
            ensure!(
                t.iter().all(|&v| used[usize::from(v)].is_none()),
                "a triangle outside the collar shares its vertices"
            );
            kept.push(*t);
        }
    }
    ensure!(
        vertices.len() == COLLAR_VERTICES && moved.len() == COLLAR_TRIANGLES,
        "the collar is {} vertices and {} triangles, not {COLLAR_VERTICES} and {COLLAR_TRIANGLES}",
        vertices.len(),
        moved.len()
    );
    Ok((
        Mesh {
            vertices: body.vertices.clone(),
            triangles: kept,
        },
        Mesh {
            vertices,
            triangles: moved,
        },
    ))
}

fn bone_index(bind_pose: &[u8], name: &str) -> Result<u8> {
    let count = u16::from_le_bytes(bind_pose.get(..2).context("empty bind pose")?.try_into()?);
    let mut at = 2;
    for i in 0..count {
        let end = at
            + bind_pose[at..]
                .iter()
                .position(|&c| c == 0)
                .context("bone name")?;
        if &bind_pose[at..end] == name.as_bytes() {
            return Ok(u8::try_from(i)?);
        }
        at = end + 1 + 36;
    }
    bail!("no {name} bone")
}

fn surface_properties(native: &[u8], mesh: &Mesh) -> Result<Vec<u8>> {
    let mut config = BinaryConfig::parse(native)?;
    let (min, max) = mesh.bounds();
    let root = &mut config.root;
    root.set_path("source.vertices", V::Integer(mesh.vertices.len() as i32))?;
    root.set_path(
        "source.indices",
        V::Integer(mesh.triangles.len() as i32 * 3),
    )?;
    root.set_path("source.primitives", V::Integer(mesh.triangles.len() as i32))?;
    root.set_path("bounding_box.min", V::Float3(min))?;
    root.set_path("bounding_box.max", V::Float3(max))?;
    config.to_bytes()
}

fn file(files: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    let target = crate::archive::safe_join(&files.join("files"), path)?;
    fs::create_dir_all(target.parent().context("no parent")?)?;
    Ok(fs::write(&target, bytes)?)
}

fn add_file(files: &Path, path: &str, bytes: &[u8], operations: &mut Vec<Operation>) -> Result<()> {
    file(files, path, bytes)?;
    operations.push(Operation::AddFile {
        path: path.into(),
        source: None,
    });
    Ok(())
}

fn replace_file(
    files: &Path,
    path: &str,
    base: &[u8],
    bytes: &[u8],
    operations: &mut Vec<Operation>,
) -> Result<()> {
    file(files, path, bytes)?;
    operations.push(Operation::ReplaceFile {
        path: path.into(),
        source: None,
        base_sha256: sha256_hex(base),
    });
    Ok(())
}

/// Writes the pack to `output` (`pack.json`, `files/`).
pub fn build(base_db: &Path, base_patches: &[PathBuf], output: &Path) -> Result<()> {
    ensure!(
        !output.join("pack.json").exists(),
        "{} already holds a pack",
        output.display()
    );
    let mut db = ResourceDb::open_layers(&base_layers(base_db, base_patches)?)?;
    let mut operations = vec![];
    for suit in &SUITS {
        let ns = suit.ns;
        let old_body = format!("ported/{ns}/duty_03_torso_s1");
        let new_body = format!("ported/{ns}/{}", suit.body_model);
        let head = format!("ported/{ns}/duty_03_head");
        let model = |name: &str, file: &str| format!("models/{name}.skinned_model/{file}");

        let torso = db.read(&model(&old_body, "render/torso_s/converted_model"))?;
        ensure!(
            sha256_hex(&torso) == TORSO_SHA256,
            "{old_body}: torso_s is not the ported mesh"
        );
        let neck = bone_index(&db.read(&model(&old_body, "render/bind_pose"))?, "Neck")?;
        let (body, collar) = split_collar(&Mesh::parse(&torso)?, neck)?;

        // The body's model again, every file of it, without the collar's triangles.
        let prefix = model(&old_body, "");
        let names: Vec<String> = db
            .paths_with_prefix(&prefix)
            .filter(|p| db.is_file(p))
            .map(|p| p[prefix.len()..].to_owned())
            .collect();
        for name in &names {
            let bytes = db.read(&model(&old_body, name))?;
            let bytes = match name.as_str() {
                "render/torso_s/converted_model" => body.to_bytes(),
                "render/torso_s/export_properties" => {
                    let mut config = BinaryConfig::parse(&bytes)?;
                    let n = body.triangles.len() as i32;
                    config.root.set_path("source.indices", V::Integer(n * 3))?;
                    config.root.set_path("source.primitives", V::Integer(n))?;
                    config.to_bytes()?
                }
                _ => bytes,
            };
            add_file(output, &model(&new_body, name), &bytes, &mut operations)?;
        }

        // The collar as the helmet model's second surface, in the body's material.
        let torso_props = db.read(&model(&old_body, "render/torso_s/export_properties"))?;
        add_file(
            output,
            &model(&head, &format!("render/{SURFACE}/converted_model")),
            &collar.to_bytes(),
            &mut operations,
        )?;
        add_file(
            output,
            &model(&head, &format!("render/{SURFACE}/export_properties")),
            &surface_properties(&torso_props, &collar)?,
            &mut operations,
        )?;
        let path = model(&head, "settings");
        let base = db.read(&path)?;
        let mut settings = BinaryConfig::parse(&base)?;
        let body_settings = BinaryConfig::parse(&db.read(&model(&old_body, "settings"))?)?;
        let material = value::value_at(&body_settings.root, "material_settings.torso_s")
            .context("the body's torso_s has no material")?
            .clone();
        let Some(V::Indexed(surfaces)) =
            value::value_at_mut(&mut settings.root, "lod_hierrarchy.LOD0.surfaces")
        else {
            bail!("{path}: no LOD0 surfaces");
        };
        ensure!(
            surfaces == &[V::String("helmet_s".into())],
            "{path}: not the helmet alone"
        );
        surfaces.push(V::String(SURFACE.into()));
        let Some(V::Named(materials)) = settings.root.named_mut("material_settings") else {
            bail!("{path}: no material_settings");
        };
        materials.push(NamedValue {
            name: SURFACE.into(),
            value: material,
        });
        replace_file(output, &path, &base, &settings.to_bytes()?, &mut operations)?;

        let path = model(&head, "render/export_properties");
        let base = db.read(&path)?;
        let mut properties = BinaryConfig::parse(&base)?;
        let (cmin, cmax) = collar.bounds();
        for (key, extreme, pick) in [
            ("bounding_box.min", cmin, f32::min as fn(f32, f32) -> f32),
            ("bounding_box.max", cmax, f32::max),
        ] {
            let Some(V::Float3(b)) = value::value_at(&properties.root, key) else {
                bail!("{path}: no {key}");
            };
            let b: [f32; 3] = std::array::from_fn(|k| pick(b[k], extreme[k]));
            properties.root.set_path(key, V::Float3(b))?;
        }
        replace_file(
            output,
            &path,
            &base,
            &properties.to_bytes()?,
            &mut operations,
        )?;

        // The helmet draws its collar; the body draws its new model.
        let helmet = BinaryConfig::parse(&db.read(suit.helmet)?)?;
        ensure!(
            value::value_at(&helmet.root, "data.base_model") == Some(&V::String(head.clone()))
                && value::value_at(&helmet.root, "data.additional_models").is_none(),
            "{}: not the exoskeleton helmet alone",
            suit.helmet
        );
        operations.push(Operation::ConfigSet {
            path: suit.helmet.into(),
            values: BTreeMap::from([(
                "data.additional_models".into(),
                json!([{"table": {"part_name": SURFACE, "base_model": head}}]),
            )]),
        });
        let torso_item = BinaryConfig::parse(&db.read(suit.torso)?)?;
        let mut values = BTreeMap::new();
        for table in ITEM_TABLES {
            let key = format!("{table}.base_model");
            ensure!(
                value::value_at(&torso_item.root, &key) == Some(&V::String(old_body.clone())),
                "{}: {key} is not {old_body}",
                suit.torso
            );
            values.insert(key, json!(new_body));
            let Some(V::Indexed(extra)) =
                value::value_at(&torso_item.root, &format!("{table}.additional_models"))
            else {
                bail!("{}: {table} has no additional models", suit.torso);
            };
            for (i, entry) in extra.iter().enumerate() {
                if entry.named("base_model") == Some(&V::String(old_body.clone())) {
                    values.insert(
                        format!("{table}.additional_models.{i}.base_model"),
                        json!(new_body),
                    );
                }
            }
        }
        operations.push(Operation::ConfigSet {
            path: suit.torso.into(),
            values,
        });
        println!(
            "{ns}: the collar ({} vertices, {} triangles) on {head}, {new_body} without it",
            collar.vertices.len(),
            collar.triangles.len()
        );
    }

    let manifest = PackManifest {
        format_version: 1,
        id: PACK_ID.into(),
        version: PACK_VERSION.into(),
        target_build: "0.26g".into(),
        description: Some(
            "The Duty and Freedom exoskeleton helmets with their exoskeleton's collar, taken off the bodies".into(),
        ),
        requires: vec![],
        base_db_sha256: None,
        operations,
        server: None,
        notes: vec![
            format!("models/ported/<suit>/duty_03_head: a second surface, {SURFACE}: the body's padded collar ring and the disc inside it (its two UV islands on the Neck bone), vertex for vertex, in the body's material; the helmet item draws it as an additional model"),
            "models/ported/<suit>/<suit>_exo_torso_s2: the body's model without the collar's triangles (the same vertices); the torso item draws it".into(),
        ],
    };
    fs::write(
        output.join("pack.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    println!("wrote {}", output.join("pack.json").display());
    Ok(())
}
