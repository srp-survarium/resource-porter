// SPDX-License-Identifier: GPL-3.0-or-later
//! The Duty and Freedom exoskeleton helmets with a knit neck of their own
//! (owner's request, 2026-12-02). `docs/duty-equipment-026.md`, "A neck
//! under the helmet".
//!
//! Both helmets hide the head (`remove_head_model`) and with it the native
//! neck every stock collar is made around; over any torso but the
//! exoskeleton's own, nothing is between the helmet's rim and the collar.
//! Stock 0.26g's own helmets that hide the head (the Renaissance tank
//! helmets, `renesanse_helmet_4` and `_6`) bring the Renaissance novice's
//! combat head as an additional model: a head and neck in a knit balaclava.
//! Each exo helmet brings that neck: the head's triangles from its bottom up
//! to 4 cm above the helmet's rim (its lowest point in each 5-degree sector
//! about the native neck's axis), every vertex the shell is within 5 mm of,
//! or outside of, drawn in along the horizontal ray from the axis to 5 mm
//! inside the shell. The vertices keep their bytes otherwise (skin, normal,
//! UV), the model its material, bind pose and skeleton. Nothing of the
//! exoskeleton's own pieces changes; on the full exoskeleton the neck is
//! inside the body's collar.
use crate::content_pack::{Operation, PackManifest, patch::base_layers, value};
use crate::{BinaryConfig, ConfigValue as V, ResourceDb};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const PACK_ID: &str = "exo-helmet-neck";
pub const PACK_VERSION: &str = "1";

/// The head whose neck is taken, and its one surface.
const SOURCE: &str = "character/human/renesanse/renesanse_novice_combat_head";
const PART: &str = "renesanse_novice_combat_head_s";
/// The native head: its Neck-weighted vertices give the neck's axis.
const NATIVE: &str = "models/character/human/base/base_character_head.skinned_model/render/black_market_01_head_s/converted_model";
const NECK_BONE: u8 = 21;
const HEAD_BONE: u8 = 44;
/// How far above the helmet's rim the neck goes, and how far inside the
/// shell it stays (metres); the rim's sectors (degrees).
const RISE: f32 = 0.04;
const INSET: f32 = 0.005;
const SECTOR: usize = 5;

struct Suit {
    helmet: &'static str,
    helmet_mesh: &'static str,
    /// The neck's model (`models/<model>.skinned_model`).
    model: &'static str,
}

const SUITS: [Suit; 2] = [
    Suit {
        helmet: "gameplay/items/armour/helmet/duty_exo_026.options",
        helmet_mesh: "models/ported/duty_026/duty_03_head.skinned_model/render/helmet_s/converted_model",
        model: "ported/duty_026/exo_helmet_knit_neck",
    },
    Suit {
        helmet: "gameplay/items/armour/helmet/freedom_exo_026.options",
        helmet_mesh: "models/ported/freedom_026/duty_03_head.skinned_model/render/helmet_s/converted_model",
        model: "ported/freedom_026/exo_helmet_knit_neck",
    },
];

fn u32_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).context("truncated mesh")?.try_into()?) as usize)
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// A skinned surface: position, one to four bones, their weights but the
/// last, the packed basis and the UV, `stride` bytes a vertex.
struct Mesh {
    stride: usize,
    vertices: Vec<Vec<u8>>,
    triangles: Vec<[u16; 3]>,
}

impl Mesh {
    fn parse(b: &[u8]) -> Result<Self> {
        ensure!(u32_at(b, 0)? == 3, "no vertex chunk");
        let n = u32_at(b, 8)?;
        ensure!(n > 0 && (u32_at(b, 4)? - 4) % n == 0, "bad vertex chunk");
        let stride = (u32_at(b, 4)? - 4) / n;
        ensure!(
            matches!(stride, 36 | 40 | 44 | 48),
            "unknown vertex layout {stride}"
        );
        let index_at = 12 + n * stride;
        ensure!(u32_at(b, index_at)? == 4, "no index chunk");
        let ni = u32_at(b, index_at + 8)?;
        ensure!(
            ni % 3 == 0
                && u32_at(b, index_at + 4)? == 4 + ni * 2
                && b.len() == index_at + 12 + ni * 2,
            "bad index chunk"
        );
        let indices: Vec<u16> = b[index_at + 12..]
            .chunks_exact(2)
            .map(|i| u16::from_le_bytes([i[0], i[1]]))
            .collect();
        ensure!(
            indices.iter().all(|&i| usize::from(i) < n),
            "index outside the vertices"
        );
        Ok(Self {
            stride,
            vertices: b[12..index_at]
                .chunks_exact(stride)
                .map(<[u8]>::to_vec)
                .collect(),
            triangles: indices
                .chunks_exact(3)
                .map(|t| [t[0], t[1], t[2]])
                .collect(),
        })
    }

    fn to_bytes(&self) -> Vec<u8> {
        let n = self.vertices.len();
        let ni = self.triangles.len() * 3;
        let mut b = Vec::with_capacity(24 + n * self.stride + ni * 2);
        for v in [3, 4 + n * self.stride, n] {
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

    fn position(&self, v: usize) -> [f32; 3] {
        std::array::from_fn(|k| f32_at(&self.vertices[v], k * 4))
    }

    fn set_position(&mut self, v: usize, p: [f32; 3]) {
        for (k, c) in p.iter().enumerate() {
            self.vertices[v][k * 4..k * 4 + 4].copy_from_slice(&c.to_le_bytes());
        }
    }

    /// The vertex's bones and weights (the last weight is the rest).
    fn influences(&self, v: usize) -> Vec<(u8, f32)> {
        let b = &self.vertices[v];
        let stored = (self.stride - 36) / 4;
        let mut w: Vec<f32> = (0..stored).map(|k| f32_at(b, 16 + k * 4)).collect();
        w.push(1.0 - w.iter().sum::<f32>());
        w.iter().enumerate().map(|(k, &w)| (b[12 + k], w)).collect()
    }

    fn weight(&self, v: usize, bone: u8) -> f32 {
        self.influences(v)
            .iter()
            .filter(|(b, _)| *b == bone)
            .map(|(_, w)| w)
            .sum()
    }

    fn corners(&self) -> Vec<[[f32; 3]; 3]> {
        self.triangles
            .iter()
            .map(|t| t.map(|v| self.position(usize::from(v))))
            .collect()
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The farthest distance along the ray at which it meets a triangle (either
/// face), if any.
fn farthest_hit(triangles: &[[[f32; 3]; 3]], origin: [f32; 3], dir: [f32; 3]) -> Option<f32> {
    let mut far: Option<f32> = None;
    for [a, b, c] in triangles {
        let (e1, e2) = (sub(*b, *a), sub(*c, *a));
        let p = cross(dir, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-12 {
            continue;
        }
        let t0 = sub(origin, *a);
        let u = dot(t0, p) / det;
        let q = cross(t0, e1);
        let v = dot(dir, q) / det;
        let t = dot(e2, q) / det;
        if u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 && t > 1e-6 {
            far = Some(far.map_or(t, |f| f.max(t)));
        }
    }
    far
}

/// Degrees about the axis, 0 the character's front (+z), 90 its +x side.
fn angle_about(p: [f32; 3], axis: [f32; 2]) -> f32 {
    (p[0] - axis[0]).atan2(p[2] - axis[1]).to_degrees()
}

/// The helmet's lowest point in each sector about the axis, the lower of
/// each sector and its two neighbours (a vertex at a sector's edge).
fn rim(helmet: &Mesh, axis: [f32; 2]) -> Vec<f32> {
    let n = 360 / SECTOR;
    let sector = |a: f32| ((a + 180.0) / SECTOR as f32).floor() as usize % n;
    let mut low = vec![f32::INFINITY; n];
    for v in 0..helmet.vertices.len() {
        let p = helmet.position(v);
        let s = sector(angle_about(p, axis));
        low[s] = low[s].min(p[1]);
    }
    (0..n)
        .map(|s| low[s].min(low[(s + 1) % n]).min(low[(s + n - 1) % n]))
        .collect()
}

/// The rim's height at an angle, between the sectors' middles.
fn rim_at(rim: &[f32], angle: f32) -> f32 {
    let n = rim.len();
    let x = (angle + 180.0) / SECTOR as f32 - 0.5;
    let i = x.floor();
    let f = x - i;
    let i = i.rem_euclid(n as f32) as usize;
    rim[i] * (1.0 - f) + rim[(i + 1) % n] * f
}

/// The neck under a helmet: the head's triangles up to RISE above the rim,
/// drawn in to INSET inside the shell; how many vertices were drawn in.
fn neck(head: &Mesh, helmet: &Mesh, axis: [f32; 2]) -> Result<(Mesh, usize)> {
    let rim = rim(helmet, axis);
    let shell = helmet.corners();
    let n = head.vertices.len();
    let keep: Vec<bool> = (0..n)
        .map(|v| {
            let p = head.position(v);
            p[1] <= rim_at(&rim, angle_about(p, axis)) + RISE
        })
        .collect();
    let triangles: Vec<[u16; 3]> = head
        .triangles
        .iter()
        .filter(|t| t.iter().all(|&v| keep[usize::from(v)]))
        .copied()
        .collect();
    let mut used = vec![None; n];
    let mut out = Mesh {
        stride: head.stride,
        vertices: vec![],
        triangles: vec![],
    };
    for t in &triangles {
        for &v in t {
            if used[usize::from(v)].is_none() {
                used[usize::from(v)] = Some(u16::try_from(out.vertices.len())?);
                out.vertices.push(head.vertices[usize::from(v)].clone());
            }
        }
    }
    out.triangles = triangles
        .iter()
        .map(|t| t.map(|v| used[usize::from(v)].unwrap()))
        .collect();
    let mut drawn = 0;
    for v in 0..out.vertices.len() {
        let p = out.position(v);
        let origin = [axis[0], p[1], axis[1]];
        let d = sub(p, origin);
        let r = d[0].hypot(d[2]);
        ensure!(r > 1e-4, "a vertex on the neck's axis");
        let dir = [d[0] / r, 0.0, d[2] / r];
        if let Some(far) = farthest_hit(&shell, origin, dir)
            && r > far - INSET
        {
            let r = far - INSET;
            out.set_position(v, [origin[0] + dir[0] * r, p[1], origin[2] + dir[2] * r]);
            drawn += 1;
        }
    }
    Ok((out, drawn))
}

fn file(output: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    let target = crate::archive::safe_join(&output.join("files"), path)?;
    fs::create_dir_all(target.parent().context("no parent")?)?;
    Ok(fs::write(&target, bytes)?)
}

/// Writes the pack to `output` (`pack.json`, `files/`).
pub fn build(base_db: &Path, base_patches: &[PathBuf], output: &Path) -> Result<()> {
    ensure!(
        !output.join("pack.json").exists(),
        "{} already holds a pack",
        output.display()
    );
    let mut db = ResourceDb::open_layers(&base_layers(base_db, base_patches)?)?;
    let source = |file: &str| format!("models/{SOURCE}.skinned_model/{file}");
    let head = Mesh::parse(&db.read(&source(&format!("render/{PART}/converted_model")))?)?;
    ensure!(
        (0..head.vertices.len()).all(|v| head
            .influences(v)
            .iter()
            .all(|&(b, w)| w == 0.0 || b == NECK_BONE || b == HEAD_BONE)),
        "{SOURCE}: not the head on Neck and Head alone"
    );
    let native = Mesh::parse(&db.read(NATIVE)?)?;
    let on_neck: Vec<[f32; 3]> = (0..native.vertices.len())
        .filter(|&v| native.weight(v, NECK_BONE) > 0.3)
        .map(|v| native.position(v))
        .collect();
    ensure!(!on_neck.is_empty(), "the native head has no neck");
    let axis = [
        on_neck.iter().map(|p| p[0]).sum::<f32>() / on_neck.len() as f32,
        on_neck.iter().map(|p| p[2]).sum::<f32>() / on_neck.len() as f32,
    ];

    let mut operations = vec![];
    for suit in &SUITS {
        let helmet = Mesh::parse(&db.read(suit.helmet_mesh)?)?;
        let (piece, drawn) = neck(&head, &helmet, axis)?;
        let model = |file: &str| format!("models/{}.skinned_model/{file}", suit.model);
        let mut properties =
            BinaryConfig::parse(&db.read(&source(&format!("render/{PART}/export_properties")))?)?;
        let count = |n: usize| V::Integer(i32::try_from(n).unwrap());
        properties
            .root
            .set_path("source.vertices", count(piece.vertices.len()))?;
        properties
            .root
            .set_path("source.indices", count(piece.triangles.len() * 3))?;
        properties
            .root
            .set_path("source.primitives", count(piece.triangles.len()))?;
        let files = [
            ("settings".to_owned(), db.read(&source("settings"))?),
            ("skeleton".to_owned(), db.read(&source("skeleton"))?),
            (
                "render/bind_pose".to_owned(),
                db.read(&source("render/bind_pose"))?,
            ),
            (
                "render/export_properties".to_owned(),
                db.read(&source("render/export_properties"))?,
            ),
            (format!("render/{PART}/converted_model"), piece.to_bytes()),
            (
                format!("render/{PART}/export_properties"),
                properties.to_bytes()?,
            ),
        ];
        for (name, bytes) in &files {
            file(output, &model(name), bytes)?;
            operations.push(Operation::AddFile {
                path: model(name),
                source: None,
            });
        }

        let item = BinaryConfig::parse(&db.read(suit.helmet)?)?;
        ensure!(
            value::value_at(&item.root, "data.remove_head_model") == Some(&V::Boolean(true)),
            "{}: the helmet keeps the head",
            suit.helmet
        );
        match value::value_at(&item.root, "data.additional_models") {
            None => {}
            Some(V::Indexed(models)) if models.is_empty() => {}
            Some(_) => bail!("{}: the helmet has additional models", suit.helmet),
        }
        operations.push(Operation::ConfigSet {
            path: suit.helmet.into(),
            values: BTreeMap::from([(
                "data.additional_models".into(),
                json!([{"table": {"part_name": PART, "base_model": suit.model}}]),
            )]),
        });
        println!(
            "{}: {} vertices, {} triangles ({drawn} drawn into the shell)",
            suit.model,
            piece.vertices.len(),
            piece.triangles.len()
        );
    }

    let manifest = PackManifest {
        format_version: 1,
        id: PACK_ID.into(),
        version: PACK_VERSION.into(),
        target_build: "0.26g".into(),
        description: Some(
            "The Duty and Freedom exoskeleton helmets with a knit neck under them: the neck of the stock Renaissance novice's combat head, as the stock tank helmets bring it".into(),
        ),
        requires: vec![],
        base_db_sha256: None,
        operations,
        server: None,
        notes: vec![format!(
            "models/ported/<suit>_026/exo_helmet_knit_neck: {SOURCE}'s {PART} up to {RISE} m above the helmet's rim, kept {INSET} m inside its shell; the helmet item draws it as an additional model"
        )],
    };
    fs::write(
        output.join("pack.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    println!("wrote {}", output.join("pack.json").display());
    Ok(())
}
