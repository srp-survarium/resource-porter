//! A weapon's own camouflage on its plain gun's parts (`Gun069::plain`): a 0.69d0 paint whose item
//! brings parts of other shapes than the plain gun's (the AK-74N "'82"'s camouflaged magazine, the
//! Glock 17 "Legend"'s 33-round magazine and slide, the TOZ-122 "Leather"'s stock) is composed on the
//! plain gun's parts, and each plain part takes the look of the paint's part it stands for: its
//! maps carried over by where the two surfaces lie (`transfer`).
//!
//! The paint's item is rewritten once, in the parsed `game.options` ([`apply`]), so every reader of
//! it (the bodies, the catalog, the modules table) sees the same gun.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::convert::Skinned;
use crate::ConfigValue as V;
#[cfg(test)]
use crate::NamedValue;

/// A paint on its plain gun's parts.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plain {
    /// The plain gun's 0.69d0 item.
    pub item: String,
    /// The plain item's object model in place of the paint's (the TOZ-122 "Leather"'s stock is in
    /// its model; the VSS "Victory"'s bandages are a surface of its model).
    #[serde(default)]
    pub model: bool,
    /// The paint's modules each in place of the plain item's module of the same slot.
    #[serde(default)]
    pub swap: BTreeMap<String, String>,
    /// The paint's modules the plain gun has none of (the AKMSU "Hot Sun"'s index fire selector).
    #[serde(default)]
    pub drop: Vec<String>,
    /// The plain item's modules the paint lacks (the Glock 17 "The Hallowed Night"'s fire selector).
    #[serde(default)]
    pub add: Vec<String>,
    /// The paint's modules that cover its model (the TOZ-122 "Leather"'s leather, made for its own
    /// stock): left out, their look painted onto the plain model beneath them. Needs `model`.
    #[serde(default)]
    pub cover: Vec<String>,
    /// The paint's modules that sit over its model and stay (the TOZ-122 "Leather"'s leather, a
    /// decoration made for its own stock): the plain model's vertices that would show through them
    /// are moved beneath them ([`tuck`]). Needs `model`.
    #[serde(default)]
    pub tuck: Vec<String>,
}

/// Where each plain part of a paint takes its look from.
#[derive(Clone, Debug, Default)]
pub struct Looks {
    /// The paint's own object model, when the plain one stands in its place.
    pub model: Option<String>,
    /// Each plain module, the paint's module it stands for.
    pub modules: BTreeMap<String, String>,
    /// The paint's modules that cover its model, each with the slot its entry names.
    pub covers: Vec<(String, Option<String>)>,
    /// The paint's modules the plain model is tucked beneath, each with the slot its entry names.
    pub tucks: Vec<(String, Option<String>)>,
}

fn module_of(entry: &V) -> Option<&str> {
    match entry.named("module") {
        Some(V::String(s)) => Some(s),
        _ => None,
    }
}

fn entries(item: &V, kind: &str) -> Vec<V> {
    match item.named(kind) {
        Some(V::Indexed(list)) => list.clone(),
        _ => vec![],
    }
}

/// Rewrites `paint`'s item in `game` as `plain` says; returns where its plain parts take their looks.
pub fn apply(game: &mut V, paint: &str, plain: &Plain) -> Result<Looks> {
    let weapons = game
        .named_mut("weapons")
        .context("0.69d0's game.options has no weapons")?;
    let host = weapons
        .named(&plain.item)
        .with_context(|| format!("{paint}: 0.69d0 has no weapons.{}", plain.item))?
        .clone();
    let item = weapons
        .named_mut(paint)
        .with_context(|| format!("0.69d0 has no weapons.{paint}"))?;
    let host_modules: Vec<(String, V)> = ["bundled_modules", "default_modules"]
        .into_iter()
        .flat_map(|kind| {
            entries(&host, kind)
                .into_iter()
                .map(move |e| (kind.to_owned(), e))
        })
        .collect();
    let host_has = |id: &str| host_modules.iter().any(|(_, e)| module_of(e) == Some(id));
    let own: Vec<String> = ["bundled_modules", "default_modules"]
        .iter()
        .flat_map(|kind| entries(item, kind))
        .filter_map(|e| module_of(&e).map(str::to_owned))
        .collect();
    for id in &plain.add {
        ensure!(
            host_has(id),
            "{paint}: {id} is none of {}'s modules",
            plain.item
        );
        ensure!(!own.contains(id), "{paint}: {id} is its own module already");
    }
    ensure!(
        (plain.cover.is_empty() && plain.tuck.is_empty()) || plain.model,
        "{paint}: a cover or a tuck is about the plain model: `model` too"
    );
    for id in plain
        .drop
        .iter()
        .chain(plain.swap.keys())
        .chain(&plain.cover)
        .chain(&plain.tuck)
    {
        ensure!(own.contains(id), "{paint}: {id} is none of its modules");
    }
    let mut looks = Looks::default();
    if plain.model {
        let model = |v: &V| match v.named("object").and_then(|o| o.named("model")) {
            Some(V::String(s)) => Ok(s.clone()),
            other => bail!("{paint}: no object.model ({other:?})"),
        };
        let (own, theirs) = (model(item)?, model(&host)?);
        ensure!(
            own != theirs,
            "{paint}: its model is the plain gun's already"
        );
        item.set_path("object.model", V::String(theirs))?;
        looks.model = Some(own);
    }
    for kind in ["bundled_modules", "default_modules"] {
        let mut list = entries(item, kind);
        let mut kept = vec![];
        for mut entry in list.drain(..) {
            let id = module_of(&entry)
                .with_context(|| format!("{paint}: a {kind} entry names no module"))?
                .to_owned();
            if plain.drop.contains(&id) {
                continue;
            }
            let slot = match entry.named("slot") {
                Some(V::String(slot)) => Some(slot.clone()),
                _ => None,
            };
            if plain.cover.contains(&id) {
                looks.covers.push((id, slot));
                continue;
            }
            if plain.tuck.contains(&id) {
                looks.tucks.push((id.clone(), slot));
            }
            if let Some(theirs) = plain.swap.get(&id) {
                ensure!(
                    host_has(theirs),
                    "{paint}: {theirs} is none of {}'s modules",
                    plain.item
                );
                entry.set_path("module", V::String(theirs.clone()))?;
                looks.modules.insert(theirs.clone(), id);
            }
            kept.push(entry);
        }
        for id in &plain.add {
            if let Some((_, e)) = host_modules
                .iter()
                .find(|(k, e)| k == kind && module_of(e) == Some(id))
            {
                kept.push(e.clone());
            }
        }
        if !kept.is_empty() || item.named(kind).is_some() {
            item.set_path(kind, V::Indexed(kept))?;
        }
    }
    Ok(looks)
}

/// A map's pixels, rows from the top (the DDS's order), `uv` (0, 0) at the first pixel's corner.
#[derive(Clone, Debug)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

impl Image {
    pub fn filled(w: usize, h: usize, value: [u8; 4]) -> Image {
        Image {
            w,
            h,
            px: vec![value; w * h],
        }
    }

    /// Bilinear, wrapping.
    fn sample(&self, uv: [f32; 2]) -> [u8; 4] {
        let x = uv[0] * self.w as f32 - 0.5;
        let y = uv[1] * self.h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |dx: i64, dy: i64| {
            let xi = (x0 as i64 + dx).rem_euclid(self.w as i64) as usize;
            let yi = (y0 as i64 + dy).rem_euclid(self.h as i64) as usize;
            self.px[yi * self.w + xi]
        };
        let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        std::array::from_fn(|k| {
            let top = f32::from(a[k]) * (1.0 - fx) + f32::from(b[k]) * fx;
            let bottom = f32::from(c[k]) * (1.0 - fx) + f32::from(d[k]) * fx;
            (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8
        })
    }

    /// At another size (nearest).
    pub fn resized(&self, w: usize, h: usize) -> Image {
        if (w, h) == (self.w, self.h) {
            return self.clone();
        }
        let px = (0..w * h)
            .map(|i| self.px[(i / w * self.h / h) * self.w + (i % w) * self.w / w])
            .collect();
        Image { w, h, px }
    }
}

/// The maps a look is made of: 0.69d0's albedo, metalness and smoothness (the normal map is the
/// surface's own, which its shape is).
#[derive(Clone, Debug)]
pub struct Maps {
    pub albedo: Image,
    pub metalness: Image,
    pub smoothness: Image,
}

impl Maps {
    const ROLES: usize = 3;

    fn image(&self, role: usize) -> &Image {
        [&self.albedo, &self.metalness, &self.smoothness][role]
    }
}

/// A surface and its look.
pub struct Painted<'a> {
    pub mesh: &'a Skinned,
    pub maps: &'a Maps,
    /// A covering (`Plain::cover`): its look wins where the nearest point of the rest lies under it
    /// ([`COVERED`]), from its own point nearest the target's.
    pub cover: bool,
}

fn uv(mesh: &Skinned, i: usize) -> [f32; 2] {
    let v = &mesh.vertices[i];
    [28, 32].map(|o| f32::from_le_bytes(v[o..o + 4].try_into().unwrap()))
}

/// Whether two surfaces are the same: the same triangles, vertices within 1 mm and the same UVs.
pub fn same(a: &Skinned, b: &Skinned) -> bool {
    a.indices == b.indices
        && a.vertices.len() == b.vertices.len()
        && (0..a.vertices.len()).all(|i| {
            let (p, q) = (a.position(i), b.position(i));
            let (s, t) = (uv(a, i), uv(b, i));
            (0..3).all(|k| (p[k] - q[k]).abs() < 0.001)
                && (0..2).all(|k| (s[k] - t[k]).abs() < 1e-4)
        })
}

type P3 = [f32; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        a
    }
}

/// The point of triangle `t` nearest `p`, as barycentrics (Ericson, Real-Time Collision Detection 5.1.5).
fn nearest_on(p: P3, t: &[P3; 3]) -> [f32; 3] {
    let (a, b, c) = (t[0], t[1], t[2]);
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [1.0 - v, v, 0.0];
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0.0, 1.0 - w, w];
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    [1.0 - v - w, v, w]
}

struct Tri {
    p: [P3; 3],
    uv: [[f32; 2]; 3],
    normal: P3,
    lo: P3,
    hi: P3,
    source: usize,
    cover: bool,
}

fn tris(mesh: &Skinned, source: usize, cover: bool) -> Vec<Tri> {
    mesh.indices
        .chunks_exact(3)
        .map(|t| {
            let p = [0, 1, 2].map(|k| mesh.position(usize::from(t[k])));
            let uv = [0, 1, 2].map(|k| uv(mesh, usize::from(t[k])));
            let lo = std::array::from_fn(|k| p[0][k].min(p[1][k]).min(p[2][k]));
            let hi = std::array::from_fn(|k| p[0][k].max(p[1][k]).max(p[2][k]));
            Tri {
                normal: unit(cross(sub(p[1], p[0]), sub(p[2], p[0]))),
                p,
                uv,
                lo,
                hi,
                source,
                cover,
            }
        })
        .collect()
}

fn box_distance(p: P3, lo: P3, hi: P3) -> f32 {
    let d: P3 = std::array::from_fn(|k| (lo[k] - p[k]).max(p[k] - hi[k]).max(0.0));
    dot(d, d).sqrt()
}

/// What a source triangle facing away from the point's surface adds to its distance: a thin part's
/// other side is never its look, unless nothing faces the same way within this.
const FACING_AWAY: f32 = 0.01;
/// How far a covering's look reaches the surface beneath it (metres): the TOZ-122 "Leather"'s lies up
/// to 9 mm off the plain stock, its tape included.
const COVER_REACH: f32 = 0.015;
/// How near a point of the paint's own surface a covering lies where it covers it (metres): the
/// TOZ-122 "Leather"'s, made for its own stock, but not its rail or its trigger guard beside.
const COVERED: f32 = 0.004;
/// How far, in pixels, a part's look is grown past its UV islands' edges (its mips blend them).
const BLEED: usize = 8;

/// `target`'s maps (its UVs into `base`'s, which give their size and what lies outside its islands),
/// each of its texels the look of the nearest point of `sources` (a triangle facing the same way
/// first).
pub fn transfer(target: &Skinned, base: &Maps, sources: &[Painted]) -> Result<Maps> {
    ensure!(!sources.is_empty(), "nothing to take a look from");
    let (w, h) = (base.albedo.w, base.albedo.h);
    let mut out = [
        base.albedo.clone(),
        base.metalness.resized(w, h),
        base.smoothness.resized(w, h),
    ];
    let found: Vec<Tri> = sources
        .iter()
        .enumerate()
        .flat_map(|(i, s)| tris(s.mesh, i, s.cover))
        .collect();
    ensure!(!found.is_empty(), "the sources have no triangles");
    let mut covered = vec![false; w * h];
    // The nearest point of the candidates (of the coverings alone, or of the rest), as a score (its
    // distance, and FACING_AWAY for a triangle facing away), the candidate and the barycentrics.
    let nearest_of =
        |p: P3, n: P3, candidates: &[&Tri], covers: bool| -> Option<(f32, usize, [f32; 3])> {
            let mut best: Option<(f32, usize, [f32; 3])> = None;
            for (i, t) in candidates.iter().enumerate() {
                if t.cover != covers {
                    continue;
                }
                let away = if dot(t.normal, n) < 0.0 {
                    FACING_AWAY
                } else {
                    0.0
                };
                if best.is_some_and(|(score, _, _)| box_distance(p, t.lo, t.hi) + away >= score) {
                    continue;
                }
                let b = nearest_on(p, &t.p);
                let q: P3 =
                    std::array::from_fn(|k| b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]);
                let d = sub(p, q);
                let score = dot(d, d).sqrt() + away;
                if best.is_none_or(|(s, _, _)| score < s) {
                    best = Some((score, i, b));
                }
            }
            best
        };
    // A covering within its reach where it is nearer than the rest (where the plain part's shape is
    // not the paint's: the rest lies on the paint's part where it is the same) or where the rest's
    // nearest point lies under it; else the nearest of the rest.
    let nearest = |p: P3, n: P3, candidates: &[&Tri]| -> Option<(f32, usize, [f32; 3])> {
        let rest = nearest_of(p, n, candidates, false);
        let Some(cover) =
            nearest_of(p, n, candidates, true).filter(|(score, _, _)| *score <= COVER_REACH)
        else {
            return rest;
        };
        let Some((score, i, b)) = rest else {
            return Some(cover);
        };
        let t = candidates[i];
        let q: P3 = std::array::from_fn(|k| b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]);
        let under = nearest_of(q, t.normal, candidates, true).is_some_and(|(s, _, _)| s <= COVERED);
        if cover.0 < score || under {
            Some(cover)
        } else {
            rest
        }
    };
    for t in tris(target, 0, false) {
        // The sources that can be nearest some point of `t`: none farther than its centre's
        // nearest plus its own reach.
        let centre: P3 = std::array::from_fn(|k| (t.p[0][k] + t.p[1][k] + t.p[2][k]) / 3.0);
        let reach =
            t.p.iter()
                .map(|q| dot(sub(*q, centre), sub(*q, centre)).sqrt())
                .fold(0.0, f32::max);
        let all: Vec<&Tri> = found.iter().collect();
        let Some((score, _, _)) = nearest_of(centre, t.normal, &all, false) else {
            continue;
        };
        let bound = (score + reach + FACING_AWAY).max(COVER_REACH + reach);
        let candidates: Vec<&Tri> = found
            .iter()
            .filter(|s| box_distance(centre, s.lo, s.hi) <= bound)
            .collect();
        // The triangle's texels: pixel centres inside it in UV space (wrapping).
        let px = t.uv.map(|u| [u[0] * w as f32 - 0.5, u[1] * h as f32 - 0.5]);
        let area = (px[1][0] - px[0][0]) * (px[2][1] - px[0][1])
            - (px[2][0] - px[0][0]) * (px[1][1] - px[0][1]);
        if area.abs() < 1e-6 {
            continue;
        }
        let (x0, x1) = (
            px.iter().map(|p| p[0]).fold(f32::MAX, f32::min).floor() as i64,
            px.iter().map(|p| p[0]).fold(f32::MIN, f32::max).ceil() as i64,
        );
        let (y0, y1) = (
            px.iter().map(|p| p[1]).fold(f32::MAX, f32::min).floor() as i64,
            px.iter().map(|p| p[1]).fold(f32::MIN, f32::max).ceil() as i64,
        );
        ensure!(
            (x1 - x0) as usize <= 4 * w && (y1 - y0) as usize <= 4 * h,
            "a triangle spans its texture over and over"
        );
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (fx, fy) = (x as f32, y as f32);
                let e = |a: [f32; 2], b: [f32; 2]| {
                    (b[0] - a[0]) * (fy - a[1]) - (b[1] - a[1]) * (fx - a[0])
                };
                let b0 = e(px[1], px[2]) / area;
                let b1 = e(px[2], px[0]) / area;
                let b2 = 1.0 - b0 - b1;
                if b0 < -1e-4 || b1 < -1e-4 || b2 < -1e-4 {
                    continue;
                }
                let p: P3 =
                    std::array::from_fn(|k| b0 * t.p[0][k] + b1 * t.p[1][k] + b2 * t.p[2][k]);
                let Some((_, i, b)) = nearest(p, t.normal, &candidates) else {
                    continue;
                };
                let s = candidates[i];
                let at = [0, 1].map(|k| b[0] * s.uv[0][k] + b[1] * s.uv[1][k] + b[2] * s.uv[2][k]);
                let maps = sources[s.source].maps;
                let pixel = y.rem_euclid(h as i64) as usize * w + x.rem_euclid(w as i64) as usize;
                for (role, image) in out.iter_mut().enumerate().take(Maps::ROLES) {
                    image.px[pixel] = maps.image(role).sample(at);
                }
                covered[pixel] = true;
            }
        }
    }
    ensure!(covered.iter().any(|c| *c), "no texel of the surface's UVs");
    // Grown past the islands' edges, a pixel a pass, from its covered neighbours.
    for _ in 0..BLEED {
        let was = covered.clone();
        for y in 0..h {
            for x in 0..w {
                if was[y * w + x] {
                    continue;
                }
                let near: Vec<usize> = [(0i64, -1i64), (0, 1), (-1, 0), (1, 0)]
                    .iter()
                    .map(|(dx, dy)| {
                        (
                            (x as i64 + dx).rem_euclid(w as i64) as usize,
                            (y as i64 + dy).rem_euclid(h as i64) as usize,
                        )
                    })
                    .map(|(nx, ny)| ny * w + nx)
                    .filter(|&i| was[i])
                    .collect();
                if near.is_empty() {
                    continue;
                }
                for image in &mut out {
                    let sum = near.iter().fold([0u32; 4], |s, &i| {
                        std::array::from_fn(|k| s[k] + u32::from(image.px[i][k]))
                    });
                    image.px[y * w + x] = sum.map(|v| (v / near.len() as u32) as u8);
                }
                covered[y * w + x] = true;
            }
        }
    }
    let [albedo, metalness, smoothness] = out;
    Ok(Maps {
        albedo,
        metalness,
        smoothness,
    })
}

/// How far off a covering a vertex is tucked beneath it (metres): the TOZ-122 "Leather"'s leather
/// lies up to 9 mm off the plain stock, its tape included.
const TUCK_REACH: f32 = 0.015;
/// How deep beneath a covering a tucked vertex lies (metres), and how far beneath it a vertex
/// already is to be left alone.
const TUCK_DEPTH: f32 = 0.0008;

/// Moves each vertex of `mesh` that lies above a covering of `under` (or less than [`TUCK_DEPTH`]
/// beneath it), within [`TUCK_REACH`], to [`TUCK_DEPTH`] beneath it along its nearest triangle's
/// normal (its winding's: outwards): so no part of the mesh shows through it. A vertex whose
/// nearest point of the covering is on its rim (an edge no other triangle shares) lies beside it,
/// not under it, and stays; so does one whose nearest point of the paint's own model (`own`) is not
/// under the covering ([`COVERED`]: the rail beside the TOZ-122 "Leather"'s leather). Returns how
/// many moved.
pub fn tuck(mesh: &mut Skinned, under: &[&Skinned], own: &[&Skinned]) -> usize {
    let own: Vec<Tri> = own.iter().flat_map(|m| tris(m, 0, false)).collect();
    let nearest = |p: P3, among: &[Tri]| -> Option<(f32, P3)> {
        let mut best: Option<(f32, P3)> = None;
        for t in among {
            if best.is_some_and(|(d, _)| box_distance(p, t.lo, t.hi) >= d) {
                continue;
            }
            let b = nearest_on(p, &t.p);
            let q: P3 =
                std::array::from_fn(|k| b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]);
            let d = dot(sub(p, q), sub(p, q)).sqrt();
            if best.is_none_or(|(e, _)| d < e) {
                best = Some((d, q));
            }
        }
        best
    };
    let mut shell: Vec<(Tri, [bool; 3])> = vec![];
    for covering in under {
        let mut edges: BTreeMap<(u16, u16), usize> = BTreeMap::new();
        for t in covering.indices.chunks_exact(3) {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        for (t, tri) in covering
            .indices
            .chunks_exact(3)
            .zip(tris(covering, 0, true))
        {
            // rim[k]: the edge opposite corner k (between corners k + 1 and k + 2) is the rim.
            let rim = std::array::from_fn(|k| {
                let (a, b) = (t[(k + 1) % 3], t[(k + 2) % 3]);
                edges[&(a.min(b), a.max(b))] == 1
            });
            shell.push((tri, rim));
        }
    }
    let mut moved = 0;
    for v in &mut mesh.vertices {
        let p: P3 = [0, 4, 8].map(|o| f32::from_le_bytes(v[o..o + 4].try_into().unwrap()));
        let mut best: Option<(f32, usize, [f32; 3])> = None;
        for (i, (t, _)) in shell.iter().enumerate() {
            if best.is_some_and(|(d, _, _)| box_distance(p, t.lo, t.hi) >= d) {
                continue;
            }
            let b = nearest_on(p, &t.p);
            let q: P3 =
                std::array::from_fn(|k| b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]);
            let d = dot(sub(p, q), sub(p, q)).sqrt();
            if best.is_none_or(|(e, _, _)| d < e) {
                best = Some((d, i, b));
            }
        }
        let Some((d, i, b)) = best.filter(|(d, _, _)| *d <= TUCK_REACH) else {
            continue;
        };
        let (t, rim) = &shell[i];
        // On the rim: a corner of the triangle's rim edge, or the edge itself.
        let on_rim = (0..3).any(|k| rim[k] && b[k] < 1e-4);
        if on_rim {
            continue;
        }
        let beneath = nearest(p, &own).is_some_and(|(_, q0)| {
            shell.iter().any(|(t, _)| {
                box_distance(q0, t.lo, t.hi) <= COVERED && {
                    let b = nearest_on(q0, &t.p);
                    let q: P3 = std::array::from_fn(|k| {
                        b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]
                    });
                    dot(sub(q0, q), sub(q0, q)).sqrt() <= COVERED
                }
            })
        });
        if !own.is_empty() && !beneath {
            continue;
        }
        let q: P3 = std::array::from_fn(|k| b[0] * t.p[0][k] + b[1] * t.p[1][k] + b[2] * t.p[2][k]);
        let above = dot(sub(p, q), t.normal);
        if d > 0.0 && above <= -TUCK_DEPTH {
            continue;
        }
        let to: P3 = std::array::from_fn(|k| q[k] - t.normal[k] * TUCK_DEPTH);
        for k in 0..3 {
            v[4 * k..4 * k + 4].copy_from_slice(&to[k].to_le_bytes());
        }
        moved += 1;
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(z: f32, uv0: [f32; 2], uv1: [f32; 2]) -> Skinned {
        let mut mesh = Skinned::default();
        for (p, uv) in [
            ([0.0, 0.0, z], [uv0[0], uv0[1]]),
            ([1.0, 0.0, z], [uv1[0], uv0[1]]),
            ([0.0, 1.0, z], [uv0[0], uv1[1]]),
            ([1.0, 1.0, z], [uv1[0], uv1[1]]),
        ] {
            let mut v = [0u8; super::super::convert::SKINNED_026];
            for k in 0..3 {
                v[4 * k..4 * k + 4].copy_from_slice(&f32::to_le_bytes(p[k]));
            }
            v[28..32].copy_from_slice(&uv[0].to_le_bytes());
            v[32..36].copy_from_slice(&uv[1].to_le_bytes());
            mesh.vertices.push(v);
        }
        mesh.indices = vec![0, 1, 2, 2, 1, 3];
        mesh
    }

    #[test]
    fn a_plain_part_takes_the_paints_look_where_it_lies() {
        // The paint's quad maps the left half of a texture red on its first quarter, blue after; the
        // plain one, the whole of a grey one. The plain one's texels come out red near its x = 0
        // edge, blue towards its x = 1 edge (each the colour at the same place of the paint's quad).
        let mut paint_tex = Image::filled(8, 8, [0, 0, 255, 255]);
        for y in 0..8 {
            for x in 0..2 {
                paint_tex.px[y * 8 + x] = [255, 0, 0, 255];
            }
        }
        let flat = |v| Image::filled(8, 8, [v, v, v, 255]);
        let paint_maps = Maps {
            albedo: paint_tex,
            metalness: flat(0),
            smoothness: flat(128),
        };
        let base = Maps {
            albedo: flat(100),
            metalness: flat(0),
            smoothness: flat(50),
        };
        let paint = quad(0.0005, [0.0, 0.0], [0.5, 1.0]);
        let plain = quad(0.0, [0.0, 0.0], [1.0, 1.0]);
        let out = transfer(
            &plain,
            &base,
            &[Painted {
                mesh: &paint,
                maps: &paint_maps,
                cover: false,
            }],
        )
        .unwrap();
        // A covering over its left half, facing the same way and 5 mm off (3 mm off the paint's own
        // surface beneath), wins there.
        let cover_maps = Maps {
            albedo: Image::filled(8, 8, [0, 255, 0, 255]),
            metalness: flat(0),
            smoothness: flat(10),
        };
        let cover = quad(0.0035, [0.0, 0.0], [1.0, 1.0]);
        let mut half = cover.clone();
        half.indices = vec![0, 1, 2];
        let both = transfer(
            &plain,
            &base,
            &[
                Painted {
                    mesh: &paint,
                    maps: &paint_maps,
                    cover: false,
                },
                Painted {
                    mesh: &half,
                    maps: &cover_maps,
                    cover: true,
                },
            ],
        )
        .unwrap();
        assert_eq!(both.albedo.px[8 + 1], [0, 255, 0, 255]);
        assert_eq!(both.albedo.px[7 * 8 + 6], [0, 0, 255, 255]);
        assert_eq!(out.albedo.px[3 * 8 + 1], [255, 0, 0, 255]);
        assert_eq!(out.albedo.px[3 * 8 + 6], [0, 0, 255, 255]);
        assert_eq!(out.smoothness.px[3 * 8 + 4][0], 128);
        assert!(!same(&paint, &plain));
        assert!(same(&plain, &plain.clone()));
    }

    #[test]
    fn a_part_showing_through_a_covering_is_tucked_beneath_it() {
        // A covering of two triangles (z 0, facing +z) over [0, 1]^2; the plain quad 5 mm above
        // the middle of it goes beneath it, a vertex beside its rim stays.
        let mut cover = Skinned::default();
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ] {
            let mut v = [0u8; super::super::convert::SKINNED_026];
            for k in 0..3 {
                v[4 * k..4 * k + 4].copy_from_slice(&p[k].to_le_bytes());
            }
            cover.vertices.push(v);
        }
        cover.indices = vec![0, 1, 2, 2, 1, 3];
        let mut plain = Skinned::default();
        for p in [[0.5f32, 0.5, 0.005], [0.4, 0.6, -0.003], [1.01, 0.5, 0.004]] {
            let mut v = [0u8; super::super::convert::SKINNED_026];
            for k in 0..3 {
                v[4 * k..4 * k + 4].copy_from_slice(&p[k].to_le_bytes());
            }
            plain.vertices.push(v);
        }
        let mut own = cover.clone();
        for v in &mut own.vertices {
            v[8..12].copy_from_slice(&(-0.002f32).to_le_bytes());
        }
        assert_eq!(tuck(&mut plain.clone(), &[&cover], &[&cover.clone()]), 1);
        // the paint's own surface far beneath the covering there: nothing is under it, nothing moves
        let mut far = own.clone();
        for v in &mut far.vertices {
            v[8..12].copy_from_slice(&(-0.05f32).to_le_bytes());
        }
        assert_eq!(tuck(&mut plain.clone(), &[&cover], &[&far]), 0);
        assert_eq!(tuck(&mut plain, &[&cover], &[&own]), 1);
        assert!((plain.position(0)[2] + TUCK_DEPTH).abs() < 1e-6);
        assert_eq!(plain.position(1)[2], -0.003);
        assert_eq!(plain.position(2)[2], 0.004);
    }

    #[test]
    fn a_paint_item_is_rewritten_on_the_plain_parts() {
        let s = |v: &str| V::String(v.into());
        let entry = |m: &str, slot: &str| {
            V::Named(vec![
                NamedValue {
                    name: "module".into(),
                    value: s(m),
                },
                NamedValue {
                    name: "slot".into(),
                    value: s(slot),
                },
            ])
        };
        let item = |model: &str, defaults: Vec<V>, bundled: Vec<V>| {
            V::Named(vec![
                NamedValue {
                    name: "object".into(),
                    value: V::Named(vec![NamedValue {
                        name: "model".into(),
                        value: s(model),
                    }]),
                },
                NamedValue {
                    name: "default_modules".into(),
                    value: V::Indexed(defaults),
                },
                NamedValue {
                    name: "bundled_modules".into(),
                    value: V::Indexed(bundled),
                },
            ])
        };
        let mut game = V::Named(vec![NamedValue {
            name: "weapons".into(),
            value: V::Named(vec![
                NamedValue {
                    name: "gun".into(),
                    value: item(
                        "m/gun",
                        vec![entry("mag", "mag")],
                        vec![entry("selector", "sel")],
                    ),
                },
                NamedValue {
                    name: "paint".into(),
                    value: item(
                        "m/paint",
                        vec![entry("long_mag", "mag"), entry("extra", "x")],
                        vec![],
                    ),
                },
            ]),
        }]);
        let plain = Plain {
            item: "gun".into(),
            model: true,
            swap: [("long_mag".to_owned(), "mag".to_owned())].into(),
            drop: vec!["extra".into()],
            add: vec!["selector".into()],
            cover: vec![],
            tuck: vec![],
        };
        let looks = apply(&mut game, "paint", &plain).unwrap();
        let paint = game.named("weapons").unwrap().named("paint").unwrap();
        assert_eq!(
            paint.named("object").unwrap().named("model"),
            Some(&s("m/gun"))
        );
        assert_eq!(
            paint.named("default_modules"),
            Some(&V::Indexed(vec![entry("mag", "mag")]))
        );
        assert_eq!(
            paint.named("bundled_modules"),
            Some(&V::Indexed(vec![entry("selector", "sel")]))
        );
        assert_eq!(looks.model.as_deref(), Some("m/paint"));
        assert_eq!(
            looks.modules.get("mag").map(String::as_str),
            Some("long_mag")
        );
        let wrong = Plain {
            swap: [("nothing".to_owned(), "mag".to_owned())].into(),
            ..Plain {
                item: "gun".into(),
                ..Default::default()
            }
        };
        assert!(apply(&mut game.clone(), "paint", &wrong).is_err());
    }
}
