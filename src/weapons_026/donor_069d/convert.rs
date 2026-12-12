// SPDX-License-Identifier: GPL-3.0-or-later
//! Byte-level conversions of 0.69d0's meshes and textures to 0.26g's layouts
//! (its clips' event headers are the core's [`super::super::clips`]), each
//! established against the AK-12, which both builds ship
//! (`docs/weapons-069d-026.md`):
//!
//! * **Skinned meshes** (type 44, one bone a vertex): 0.69d stores 32-byte
//!   vertices (position, bone, three basis floats, half2 UV) and 0.26g 36
//!   bytes (position, bone, three packed basis words, float2 UV). The basis
//!   float is `(x << 16 | y << 8 | z) / 2^24`, the bytes 0.26g packs.
//!   0.69d's chunks 5/6 (used bones and their boxes) and 110/114 (mesh
//!   statistics) have no 0.26g counterpart.
//! * **Static meshes** (the attachment modules) become skinned surfaces of
//!   the weapon, bound to one bone and moved to their socket.
//! * **Textures**: the same DDS layout. 0.69d's maps are PBR (albedo,
//!   smoothness, metalness); [`diffuse_from_albedo`], [`gloss_from_smoothness`]
//!   and [`fresnel_from_albedo`] map each pixel onto 0.26g's diffuse, gloss
//!   and Fresnel, and the map is encoded again (DXT1, the source's mips).

use anyhow::{Context, Result, bail, ensure};

pub(crate) fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4).context("truncated u32")?.try_into()?,
    ))
}
pub(crate) fn f32_at(b: &[u8], at: usize) -> Result<f32> {
    Ok(f32::from_bits(u32_at(b, at)?))
}

// ---------------------------------------------------------------------------
// Meshes
// ---------------------------------------------------------------------------

/// A 0.26g type-44 vertex: position, bone, normal/tangent/binormal words,
/// float2 UV.
pub const SKINNED_026: usize = 36;
const SKINNED_069: usize = 32;
const SKINNED_069_TWO_BONES: usize = 36;

/// The 0.26g word of a 0.69d basis float. The normal's top byte is 127 on
/// every stock 0.26g weapon; tangent and binormal top bytes vary there
/// without a pattern and 0.69d stores none, so they take the static 255.
pub(crate) fn basis_word(value: f32, alpha: u32) -> Result<u32> {
    ensure!(
        value.is_finite() && (0.0..1.0).contains(&value),
        "basis value {value} is not a 0.69d packed float"
    );
    let packed = (f64::from(value) * 16_777_216.0).round() as u32;
    ensure!(packed <= 0xff_ffff, "packed basis overflow");
    Ok(alpha << 24 | packed)
}

pub(crate) fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((bits >> 10) & 0x1f);
    let frac = f32::from(bits & 0x3ff);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// A mesh: vertices in 0.26g's skinned layout and triangle indices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skinned {
    pub vertices: Vec<[u8; SKINNED_026]>,
    pub indices: Vec<u16>,
}

impl Skinned {
    pub fn position(&self, i: usize) -> [f32; 3] {
        let v = &self.vertices[i];
        [0, 4, 8].map(|o| f32::from_le_bytes(v[o..o + 4].try_into().unwrap()))
    }
    pub fn bone(&self, i: usize) -> u32 {
        u32::from_le_bytes(self.vertices[i][12..16].try_into().unwrap())
    }
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for i in 0..self.vertices.len() {
            let p = self.position(i);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo, hi)
    }
    /// The 0.26g `converted_model`: vertex chunk 3, index chunk 4.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        ensure!(!self.vertices.is_empty(), "empty mesh");
        ensure!(
            self.vertices.len() <= 65_536,
            "too many vertices for u16 indices"
        );
        ensure!(
            self.indices.len().is_multiple_of(3),
            "indices are not triangles"
        );
        let mut out = vec![];
        out.extend(3u32.to_le_bytes());
        out.extend(u32::try_from(4 + self.vertices.len() * SKINNED_026)?.to_le_bytes());
        out.extend(u32::try_from(self.vertices.len())?.to_le_bytes());
        for v in &self.vertices {
            out.extend_from_slice(v);
        }
        out.extend(4u32.to_le_bytes());
        out.extend(u32::try_from(4 + self.indices.len() * 2)?.to_le_bytes());
        out.extend(u32::try_from(self.indices.len())?.to_le_bytes());
        for i in &self.indices {
            out.extend(i.to_le_bytes());
        }
        Ok(out)
    }
    /// Reads a 0.26g skinned `converted_model`.
    pub fn parse_026(b: &[u8]) -> Result<Self> {
        let chunks = chunks(b)?;
        let (vertices, stride) = vertex_chunk(&chunks)?;
        ensure!(
            stride == SKINNED_026,
            "not a 0.26g skinned mesh (stride {stride})"
        );
        Ok(Self {
            vertices: vertices
                .chunks_exact(SKINNED_026)
                .map(|v| v.try_into().unwrap())
                .collect(),
            indices: index_chunk(&chunks, vertices.len() / SKINNED_026)?,
        })
    }
    /// Appends `other`, renumbering its indices.
    pub fn append(&mut self, other: &Skinned) -> Result<()> {
        let base = u16::try_from(self.vertices.len()).context("mesh too large to merge")?;
        ensure!(
            self.vertices.len() + other.vertices.len() <= 65_536,
            "merged mesh exceeds u16 indices"
        );
        self.vertices.extend_from_slice(&other.vertices);
        self.indices.extend(other.indices.iter().map(|i| i + base));
        Ok(())
    }
}

pub(crate) fn chunks(b: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    let mut out = vec![];
    let mut at = 0;
    while at < b.len() {
        let id = u32_at(b, at)?;
        let size = u32_at(b, at + 4)? as usize;
        let body = b
            .get(at + 8..at + 8 + size)
            .with_context(|| format!("truncated chunk {id}"))?;
        out.push((id, body));
        at += 8 + size;
    }
    Ok(out)
}

pub(crate) fn vertex_chunk<'a>(chunks: &[(u32, &'a [u8])]) -> Result<(&'a [u8], usize)> {
    let [(3, body), ..] = chunks else {
        bail!("mesh does not start with a vertex chunk");
    };
    let n = u32_at(body, 0)? as usize;
    ensure!(n > 0, "mesh has no vertices");
    let stride = (body.len() - 4) / n;
    ensure!(
        4 + stride * n == body.len(),
        "vertex chunk size is not a stride"
    );
    Ok((&body[4..], stride))
}

pub(crate) fn index_chunk(chunks: &[(u32, &[u8])], vertices: usize) -> Result<Vec<u16>> {
    let body = chunks
        .iter()
        .find(|(id, _)| *id == 4)
        .context("mesh has no index chunk")?
        .1;
    let n = u32_at(body, 0)? as usize;
    ensure!(
        body.len() == 4 + n * 2 && n.is_multiple_of(3),
        "invalid index chunk"
    );
    let indices: Vec<u16> = body[4..]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    ensure!(
        indices.iter().all(|i| usize::from(*i) < vertices),
        "index outside the vertex array"
    );
    Ok(indices)
}

/// Converts a 0.69d skinned `converted_model` to 0.26g's (type 44, one bone
/// a vertex). 0.69d has two layouts: 32 bytes (position, `u32` bone, three
/// basis floats, half2 UV) and 36 bytes (position, two `u8` bones and two
/// unused, the first bone's `f32` weight, the basis and UV as before). A
/// two-bone vertex goes wholly to its heavier bone: 0.26g's weapon meshes
/// carry one (the AKMSU's recoil spring is the one blended part met).
pub fn skinned_069_to_026(b: &[u8], bones: usize) -> Result<Skinned> {
    let chunks = chunks(b)?;
    for (id, _) in &chunks {
        ensure!(
            matches!(id, 3 | 4 | 5 | 6 | 110 | 114),
            "unknown 0.69d skinned chunk {id}"
        );
    }
    let (vertices, stride) = vertex_chunk(&chunks)?;
    let (basis_at, uv_at) = match stride {
        SKINNED_069 => (16, 28),
        SKINNED_069_TWO_BONES => (20, 32),
        other => bail!("not a 0.69d skinned mesh (stride {other})"),
    };
    let mut out = Skinned::default();
    for v in vertices.chunks_exact(stride) {
        let mut w = [0u8; SKINNED_026];
        for k in 0..3 {
            ensure!(f32_at(v, k * 4)?.is_finite(), "non-finite position");
        }
        w[..12].copy_from_slice(&v[..12]);
        let bone = if stride == SKINNED_069 {
            u32_at(v, 12)?
        } else {
            let weight = f32_at(v, 16)?;
            ensure!((0.0..=1.0).contains(&weight), "bone weight {weight}");
            u32::from(if weight >= 0.5 { v[12] } else { v[13] })
        };
        ensure!((bone as usize) < bones, "vertex bone outside the skeleton");
        w[12..16].copy_from_slice(&bone.to_le_bytes());
        for (k, alpha) in [0x7f, 0xff, 0xff].into_iter().enumerate() {
            let word = basis_word(f32_at(v, basis_at + 4 * k)?, alpha)?;
            w[16 + 4 * k..20 + 4 * k].copy_from_slice(&word.to_le_bytes());
        }
        for k in 0..2 {
            let uv = half(u16::from_le_bytes([v[uv_at + 2 * k], v[uv_at + 1 + 2 * k]]));
            ensure!(uv.is_finite(), "non-finite UV");
            w[28 + 4 * k..32 + 4 * k].copy_from_slice(&uv.to_le_bytes());
        }
        out.vertices.push(w);
    }
    out.indices = index_chunk(&chunks, out.vertices.len())?;
    Ok(out)
}

/// A 0.69d static `converted_model` (an attachment module, authored in the
/// weapon mesh's orientation around its socket) as a skinned surface: turned
/// by `rotation` (a 3x3 matrix, rows), moved by `offset` and bound wholly
/// to `bone`.
pub fn static_069_to_skinned(
    b: &[u8],
    rotation: [[f32; 3]; 3],
    offset: [f32; 3],
    bone: u32,
) -> Result<Skinned> {
    let chunks = chunks(b)?;
    for (id, _) in &chunks {
        ensure!(
            matches!(id, 3 | 4 | 110 | 114),
            "unknown 0.69d static chunk {id}"
        );
    }
    let (vertices, stride) = vertex_chunk(&chunks)?;
    ensure!(
        matches!(stride, 28 | 32),
        "not a 0.69d static mesh (stride {stride})"
    );
    let turn = |v: [f32; 3]| -> [f32; 3] {
        std::array::from_fn(|r| {
            rotation[r][0] * v[0] + rotation[r][1] * v[1] + rotation[r][2] * v[2]
        })
    };
    let mut out = Skinned::default();
    for v in vertices.chunks_exact(stride) {
        let mut w = [0u8; SKINNED_026];
        let p = turn([f32_at(v, 0)?, f32_at(v, 4)?, f32_at(v, 8)?]);
        for k in 0..3 {
            let p = p[k] + offset[k];
            ensure!(p.is_finite(), "non-finite position");
            w[4 * k..4 * k + 4].copy_from_slice(&p.to_le_bytes());
        }
        w[12..16].copy_from_slice(&bone.to_le_bytes());
        for (k, alpha) in [0x7f, 0xff, 0xff].into_iter().enumerate() {
            let value = turn_basis(f32_at(v, 12 + 4 * k)?, &turn)?;
            let word = basis_word(value, alpha)?;
            w[16 + 4 * k..20 + 4 * k].copy_from_slice(&word.to_le_bytes());
        }
        for k in 0..2 {
            let uv = half(u16::from_le_bytes([v[24 + 2 * k], v[25 + 2 * k]]));
            ensure!(uv.is_finite(), "non-finite UV");
            w[28 + 4 * k..32 + 4 * k].copy_from_slice(&uv.to_le_bytes());
        }
        out.vertices.push(w);
    }
    out.indices = index_chunk(&chunks, out.vertices.len())?;
    Ok(out)
}

/// Moves a 0.26g skinned vertex through a rigid frame (row vectors: `p x rotation +
/// translation`), its packed basis turned with it and each word's top byte kept.
pub fn move_vertex(v: &mut [u8; SKINNED_026], rotation: &[[f64; 3]; 3], translation: [f64; 3]) {
    let turn = |p: [f64; 3]| -> [f64; 3] { std::array::from_fn(|c| (0..3).map(|r| p[r] * rotation[r][c]).sum()) };
    let p = turn([0, 4, 8].map(|o| f64::from(f32::from_le_bytes(v[o..o + 4].try_into().unwrap()))));
    for k in 0..3 {
        v[4 * k..4 * k + 4].copy_from_slice(&((p[k] + translation[k]) as f32).to_le_bytes());
    }
    for at in [16, 20, 24] {
        let word = u32::from_le_bytes(v[at..at + 4].try_into().unwrap());
        let unpack = |shift: u32| f64::from((word >> shift) & 0xff) / 127.5 - 1.0;
        let n = turn([unpack(16), unpack(8), unpack(0)]);
        let pack = |c: f64| (((c.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u32).min(255);
        let word = (word & 0xff00_0000) | pack(n[0]) << 16 | pack(n[1]) << 8 | pack(n[2]);
        v[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// A packed basis float (`(x << 16 | y << 8 | z) / 2^24`, each byte a
/// component in `[-1, 1]` as `127.5 * (c + 1)`) turned by `turn`.
fn turn_basis(value: f32, turn: &impl Fn([f32; 3]) -> [f32; 3]) -> Result<f32> {
    ensure!(
        value.is_finite() && (0.0..1.0).contains(&value),
        "basis value {value} is not a 0.69d packed float"
    );
    let packed = (f64::from(value) * 16_777_216.0).round() as u32;
    let unpack = |shift: u32| f32::from(((packed >> shift) & 0xff) as u8) / 127.5 - 1.0;
    let v = turn([unpack(16), unpack(8), unpack(0)]);
    let pack = |c: f32| (((c.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u32).min(255);
    let packed = pack(v[0]) << 16 | pack(v[1]) << 8 | pack(v[2]);
    Ok((f64::from(packed) / 16_777_216.0) as f32)
}

// ---------------------------------------------------------------------------
// Textures
// ---------------------------------------------------------------------------

/// The top mip of a DXT1 DDS as RGB pixels, row by row: `(width, height,
/// pixels)`.
pub fn decode_dxt1(bytes: &[u8]) -> Result<(usize, usize, Vec<[u8; 3]>)> {
    ensure!(bytes.len() >= 128 && &bytes[..4] == b"DDS ", "not a DDS");
    ensure!(&bytes[84..88] == b"DXT1", "not DXT1");
    let h = u32_at(bytes, 12)? as usize;
    let w = u32_at(bytes, 16)? as usize;
    ensure!(
        w.is_multiple_of(4) && h.is_multiple_of(4) && w > 0 && h > 0,
        "odd DDS size {w}x{h}"
    );
    let mut px = vec![[0u8; 3]; w * h];
    let rgb = |c: u16| {
        [
            (u32::from(c >> 11) * 255 / 31) as u8,
            (u32::from((c >> 5) & 63) * 255 / 63) as u8,
            (u32::from(c & 31) * 255 / 31) as u8,
        ]
    };
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let at = 128 + (by * (w / 4) + bx) * 8;
            let block = bytes
                .get(at..at + 8)
                .context("DDS shorter than its top mip")?;
            let c0 = u16::from_le_bytes([block[0], block[1]]);
            let c1 = u16::from_le_bytes([block[2], block[3]]);
            let (p0, p1) = (rgb(c0), rgb(c1));
            let mix = |a: u8, b: u8, wa: u32, wb: u32| {
                ((u32::from(a) * wa + u32::from(b) * wb) / (wa + wb)) as u8
            };
            let palette = if c0 > c1 {
                [
                    p0,
                    p1,
                    [0, 1, 2].map(|k| mix(p0[k], p1[k], 2, 1)),
                    [0, 1, 2].map(|k| mix(p0[k], p1[k], 1, 2)),
                ]
            } else {
                [
                    p0,
                    p1,
                    [0, 1, 2].map(|k| mix(p0[k], p1[k], 1, 1)),
                    [0, 0, 0],
                ]
            };
            let bits = u32::from_le_bytes(block[4..8].try_into().unwrap());
            for k in 0..16 {
                let (x, y) = (bx * 4 + k % 4, by * 4 + k / 4);
                px[y * w + x] = palette[((bits >> (2 * k)) & 3) as usize];
            }
        }
    }
    Ok((w, h, px))
}

/// The calibration, fitted on the ten texture sets both builds ship with the
/// same layout (their normal maps match: the A-545, AK-12, AK-74M, AK-74N,
/// AKMN, ASh-12, PPSh, ACOG, Cobra and CompM4). The gloss and Fresnel are
/// fitted per pixel; the diffuse to each set's mean, contrast and saturation
/// (the PPSh: stock 34.5, 20.9, 7.0 of 255; made 32.2, 16.4, 5.4).
///
/// Before, the gloss and Fresnel curves were applied to the DXT colour
/// endpoints and a block whose endpoints the curve made equal was left as it
/// was: raw metalness as Fresnel in up to 63 % of a map's blocks (the AK-74M's;
/// the A-545's 38 %), so the guns came out 2 to 3 times as metallic as the
/// stock ones (Fresnel 0.26 to 0.38 against 0.10 to 0.18). The Fresnel was 0
/// where the metalness is 0, where 0.26g gives every surface some (median
/// 21/255). And the diffuse, `0.514 * (albedo * (1 - 0.8 m)) ^ 0.75`, was right
/// on average but had half the stock contrast and saturation.
///
/// 0.26g diffuse from a 0.69d albedo and metalness, per pixel (sRGB values):
/// `0.76 * albedo * (1 - 0.5 * metalness)`. A metalness workflow paints bare
/// metal bright in the albedo (its reflectance there); 0.26g draws the
/// diffuse map as diffuse, so metal goes darker.
pub fn diffuse_from_albedo(albedo: [u8; 3], metalness: u8) -> [u8; 3] {
    let m = f32::from(metalness) / 255.0;
    albedo.map(|a| {
        (0.76 * f32::from(a) * (1.0 - 0.5 * m))
            .round()
            .clamp(0.0, 255.0) as u8
    })
}

/// 0.26g gloss (the `texture_roughness` slot: 0.26g's g-buffer pass reads it
/// as smoothness, `1 - (min + (max - min) g)` the GGX roughness) from a 0.69d
/// smoothness, with 0.69d's GGX alpha: 0.69d draws `max((1 - s)^2, 0.001)`
/// (`g_stage_default.ps`), 0.26g `0.5 r^6 + 0.1 r` of `r = 1 - gloss`
/// (`composition.ps`), so the gloss is the one whose alpha is 0.69d's; 0 where
/// 0.69d is rougher than 0.26g can draw (alpha 0.6). As resource-porter's
/// `survarium_026::surface::gloss_of` draws a 0.69d map's statics.
///
/// Before, `0.36 * smoothness` and `0.08 + 0.09 * sqrt(metalness)`, fitted
/// per pixel to stock's maps of the guns both builds ship: their means, at
/// 0.41 and 0.40 of stock's spread, so a gun reflected evenly all over (the
/// AK-74N's Fresnel 5 of 255 against stock's 24): smooth and shiny under a
/// bright probe. With 0.69d's own formulas, over the 21 guns with a stock
/// twin, the gloss has stock's spread (the AK-74N 0.129 against 0.111) and
/// the Fresnel 0.69d's, lower than stock's (0.050 against 0.126).
pub fn gloss_from_smoothness(smoothness: u8) -> u8 {
    let want = (1.0 - f32::from(smoothness) / 255.0).powi(2).max(0.001);
    let alpha = |gloss: f32| {
        let r = 1.0 - gloss;
        0.5 * r.powi(6) + 0.1 * r
    };
    if want >= alpha(0.0) {
        return 0;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if alpha(mid) > want { lo = mid } else { hi = mid }
    }
    (255.0 * 0.5 * (lo + hi)).round() as u8
}

/// 0.26g Fresnel from a 0.69d albedo (sRGB) and metalness: the luminance of
/// 0.69d's F0 `0.04 + m (A - 0.04)` (`sun_lighting.ps`), which 0.26g draws
/// as its specular at normal incidence while its Fresnel is at most 0.1;
/// above, 0.26g tints the specular towards the albedo's hue
/// (`lerp(1.3 hue, 1, sat(1.04 - 4 f^2))`), and the Fresnel is the one whose
/// tinted luminance is 0.69d's (as `survarium_026::surface::metal_texel`).
pub fn fresnel_from_albedo(albedo: [u8; 3], metalness: u8) -> u8 {
    let linear = albedo.map(|c| {
        let v = f32::from(c) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    });
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let tint = |a: [f32; 3]| {
        let norm = a.iter().map(|c| c.powi(4)).sum::<f32>().sqrt().max(1e-4).sqrt();
        a.map(|c| 1.3 * c / norm)
    };
    let m = f32::from(metalness) / 255.0;
    let f0 = linear.map(|a| 0.04 + m * (a - 0.04));
    let y = lum(f0).clamp(0.0, 1.0);
    let f = if y <= 0.1 {
        y
    } else {
        let body: [f32; 3] = std::array::from_fn(|c| linear[c] * (1.0 - m) * (1.0 - f0[c]));
        let floor = tint(linear).map(|c| c * 0.012 / 1.3);
        let hue = lum(tint(std::array::from_fn(|c| body[c].max(floor[c]))));
        let shown = |f: f32| {
            let t = (1.04 - 4.0 * f * f).clamp(0.0, 1.0);
            f * (t + (1.0 - t) * hue)
        };
        let (mut lo, mut hi) = (y, 1.0f32);
        for _ in 0..24 {
            let mid = 0.5 * (lo + hi);
            if shown(mid) < y { lo = mid } else { hi = mid }
        }
        (0.5 * (lo + hi)).min(0.98)
    };
    (255.0 * f).round() as u8
}

/// An uncompressed 24-bit TGA, top row first, for the DDS encoder.
pub fn tga(w: usize, h: usize, px: &[[u8; 3]]) -> Result<Vec<u8>> {
    ensure!(px.len() == w * h, "pixel count");
    let mut out = vec![0u8; 18];
    out[2] = 2;
    out[12..14].copy_from_slice(&u16::try_from(w)?.to_le_bytes());
    out[14..16].copy_from_slice(&u16::try_from(h)?.to_le_bytes());
    out[16] = 24;
    out[17] = 0x20; // origin top-left
    for p in px {
        out.extend([p[2], p[1], p[0]]);
    }
    Ok(out)
}

/// Pixels with alpha as a 32-bit TGA (top-left origin).
pub fn tga_rgba(w: usize, h: usize, px: &[[u8; 4]]) -> Result<Vec<u8>> {
    ensure!(px.len() == w * h, "pixel count");
    let mut out = vec![0u8; 18];
    out[2] = 2;
    out[12..14].copy_from_slice(&u16::try_from(w)?.to_le_bytes());
    out[14..16].copy_from_slice(&u16::try_from(h)?.to_le_bytes());
    out[16] = 32;
    out[17] = 0x28; // origin top-left, eight alpha bits
    for p in px {
        out.extend([p[2], p[1], p[0], p[3]]);
    }
    Ok(out)
}

/// A DDS pixel format's flag: uncompressed RGB.
const DDPF_RGB: u32 = 0x40;

/// Pixels as an uncompressed 32-bit DDS (B, G, R, A in memory; no mips): a map made here, read
/// back by [`decode_dds`] where a donor's DXT map would be.
pub fn rgba_dds(w: usize, h: usize, px: &[[u8; 4]]) -> Vec<u8> {
    let mut out = vec![0u8; 128];
    out[..4].copy_from_slice(b"DDS ");
    let put = |out: &mut Vec<u8>, at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut out, 4, 124);
    put(&mut out, 8, 0x100f); // caps, height, width, pitch, pixel format
    put(&mut out, 12, h as u32);
    put(&mut out, 16, w as u32);
    put(&mut out, 20, 4 * w as u32);
    put(&mut out, 76, 32);
    put(&mut out, 80, DDPF_RGB | 0x1); // and alpha pixels
    put(&mut out, 88, 32);
    put(&mut out, 92, 0x00ff_0000);
    put(&mut out, 96, 0x0000_ff00);
    put(&mut out, 100, 0x0000_00ff);
    put(&mut out, 104, 0xff00_0000);
    put(&mut out, 108, 0x1000);
    out.extend(px.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]));
    out
}

/// The top mip of a DXT1 or DXT5 DDS (or of [`rgba_dds`]'s) as RGBA pixels (DXT1's alpha 255; a DXT5 block's colour as
/// DXT1's four-colour mode, its alpha from the interpolated alpha block): `(width, height, pixels)`.
pub fn decode_dds(bytes: &[u8]) -> Result<(usize, usize, Vec<[u8; 4]>)> {
    ensure!(bytes.len() >= 128 && &bytes[..4] == b"DDS ", "not a DDS");
    if u32_at(bytes, 80)? & DDPF_RGB != 0 && u32_at(bytes, 88)? == 32 {
        let (h, w) = (u32_at(bytes, 12)? as usize, u32_at(bytes, 16)? as usize);
        let top = bytes.get(128..128 + 4 * w * h).context("DDS shorter than its pixels")?;
        return Ok((w, h, top.chunks_exact(4).map(|p| [p[2], p[1], p[0], p[3]]).collect()));
    }
    let four = &bytes[84..88];
    if four == b"DXT1" {
        let (w, h, px) = decode_dxt1(bytes)?;
        return Ok((
            w,
            h,
            px.into_iter().map(|p| [p[0], p[1], p[2], 255]).collect(),
        ));
    }
    ensure!(
        four == b"DXT5",
        "not DXT1 or DXT5 ({})",
        String::from_utf8_lossy(four)
    );
    let h = u32_at(bytes, 12)? as usize;
    let w = u32_at(bytes, 16)? as usize;
    ensure!(
        w.is_multiple_of(4) && h.is_multiple_of(4) && w > 0 && h > 0,
        "odd DDS size {w}x{h}"
    );
    let rgb = |c: u16| {
        [
            (u32::from(c >> 11) * 255 / 31) as u8,
            (u32::from((c >> 5) & 63) * 255 / 63) as u8,
            (u32::from(c & 31) * 255 / 31) as u8,
        ]
    };
    let mut px = vec![[0u8; 4]; w * h];
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let at = 128 + (by * (w / 4) + bx) * 16;
            let block = bytes
                .get(at..at + 16)
                .context("DDS shorter than its top mip")?;
            let (a0, a1) = (u32::from(block[0]), u32::from(block[1]));
            let alphas: [u32; 8] = if a0 > a1 {
                [
                    a0,
                    a1,
                    (6 * a0 + a1) / 7,
                    (5 * a0 + 2 * a1) / 7,
                    (4 * a0 + 3 * a1) / 7,
                    (3 * a0 + 4 * a1) / 7,
                    (2 * a0 + 5 * a1) / 7,
                    (a0 + 6 * a1) / 7,
                ]
            } else {
                [
                    a0,
                    a1,
                    (4 * a0 + a1) / 5,
                    (3 * a0 + 2 * a1) / 5,
                    (2 * a0 + 3 * a1) / 5,
                    (a0 + 4 * a1) / 5,
                    0,
                    255,
                ]
            };
            let mut abits = 0u64;
            for (k, b) in block[2..8].iter().enumerate() {
                abits |= u64::from(*b) << (8 * k);
            }
            let c0 = u16::from_le_bytes([block[8], block[9]]);
            let c1 = u16::from_le_bytes([block[10], block[11]]);
            let (p0, p1) = (rgb(c0), rgb(c1));
            let mix = |a: u8, b: u8, wa: u32, wb: u32| {
                ((u32::from(a) * wa + u32::from(b) * wb) / (wa + wb)) as u8
            };
            let palette = [
                p0,
                p1,
                [0, 1, 2].map(|k| mix(p0[k], p1[k], 2, 1)),
                [0, 1, 2].map(|k| mix(p0[k], p1[k], 1, 2)),
            ];
            let bits = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
            for i in 0..16 {
                let c = palette[((bits >> (2 * i)) & 3) as usize];
                let a = alphas[((abits >> (3 * i)) & 7) as usize] as u8;
                px[(by * 4 + i / 4) * w + bx * 4 + i % 4] = [c[0], c[1], c[2], a];
            }
        }
    }
    Ok((w, h, px))
}

/// Sets the values of the event channel `name` of a clip in 0.26g's layout
/// (the knots' times, then a byte value each: a `sound_events` channel's
/// indices in its state's sound list), one for each knot.
pub fn set_event_values(clip: &mut [u8], name: &str, values: &[u8]) -> Result<()> {
    use crate::weapons_026::clips::{BONE_RECORD, EVENT_HEADER_026, clip_header, event_names};
    let h = clip_header(clip)?;
    let index = event_names(clip)?
        .iter()
        .position(|n| n == name)
        .with_context(|| format!("no event channel {name}"))?;
    let header = 4 + h.bones * BONE_RECORD + index * EVENT_HEADER_026;
    let knots = usize::from(clip[header + 8]);
    ensure!(
        knots == values.len(),
        "{name} has {knots} knots, {} values given",
        values.len()
    );
    let at = header + u32_at(clip, header)? as usize + 4 * knots;
    clip.get_mut(at..at + knots)
        .context("event values outside the clip")?
        .copy_from_slice(values);
    Ok(())
}

// ---------------------------------------------------------------------------
// Lobby icons
// ---------------------------------------------------------------------------

/// A 0.69d0 lobby icon (`weapon_<y>_<x>.png`: a 128x128 square, the gun
/// drawn diagonally, muzzle up and to the left) as 0.26g draws its cells:
/// level and muzzle right. Mirrored, then turned clockwise by the art's own
/// angle (its principal axis, about 45 degrees), sampled bilinearly, and
/// cropped to the art; the core's `cell_png` fits it into the cell.
pub fn level_lobby_icon(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    ensure!(info.bit_depth == png::BitDepth::Eight, "icon is not 8-bit");
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        other => bail!("icon colour type {other:?} after expansion"),
    };
    let (w, h) = (info.width as usize, info.height as usize);
    // Premultiplied, mirrored.
    let src: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let (x, y) = (w - 1 - i % w, i / w);
            let p = &buf[(y * w + x) * channels..(y * w + x + 1) * channels];
            let a = if channels == 4 {
                f32::from(p[3]) / 255.0
            } else {
                1.0
            };
            [
                f32::from(p[0]) * a,
                f32::from(p[1]) * a,
                f32::from(p[2]) * a,
                a,
            ]
        })
        .collect();
    // The art's principal axis (alpha-weighted).
    let (mut sw, mut mx, mut my) = (0f64, 0f64, 0f64);
    for (i, p) in src.iter().enumerate() {
        let a = f64::from(p[3]);
        sw += a;
        mx += a * (i % w) as f64;
        my += a * (i / w) as f64;
    }
    ensure!(sw > 0.0, "an empty icon");
    let (mx, my) = (mx / sw, my / sw);
    let (mut sxx, mut syy, mut sxy) = (0f64, 0f64, 0f64);
    for (i, p) in src.iter().enumerate() {
        let a = f64::from(p[3]);
        let (dx, dy) = ((i % w) as f64 - mx, (i / w) as f64 - my);
        sxx += a * dx * dx;
        syy += a * dy * dy;
        sxy += a * dx * dy;
    }
    // Screen coordinates (y down): the axis rises to the right at `-angle`.
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    ensure!(
        (-60f64.to_radians()..=-30f64.to_radians()).contains(&angle),
        "the icon's art lies at {:.0} degrees, not diagonally",
        angle.to_degrees()
    );
    let turn = -angle; // clockwise on screen
    let (s, c) = (turn.sin() as f32, turn.cos() as f32);
    let side = ((w.max(h) as f32) * std::f32::consts::SQRT_2).ceil() as usize;
    let (ox, oy) = (side as f32 / 2.0, side as f32 / 2.0);
    let sample = |x: f32, y: f32| -> [f32; 4] {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let mut out = [0f32; 4];
        for (dx, dy, k) in [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ] {
            let (xi, yi) = (x0 as i64 + dx, y0 as i64 + dy);
            if xi < 0 || yi < 0 || xi >= w as i64 || yi >= h as i64 {
                continue;
            }
            let p = src[yi as usize * w + xi as usize];
            for (o, c) in out.iter_mut().zip(p) {
                *o += c * k;
            }
        }
        out
    };
    let mut turned = vec![[0f32; 4]; side * side];
    for v in 0..side {
        for u in 0..side {
            // Inverse of the clockwise turn about the art's centre.
            let (du, dv) = (u as f32 + 0.5 - ox, v as f32 + 0.5 - oy);
            let x = du * c + dv * s + mx as f32;
            let y = -du * s + dv * c + my as f32;
            turned[v * side + u] = sample(x - 0.5, y - 0.5);
        }
    }
    // Cropped to the art.
    let opaque = |p: &[f32; 4]| p[3] > 2.0 / 255.0;
    let rows: Vec<usize> = (0..side)
        .filter(|&v| (0..side).any(|u| opaque(&turned[v * side + u])))
        .collect();
    let cols: Vec<usize> = (0..side)
        .filter(|&u| (0..side).any(|v| opaque(&turned[v * side + u])))
        .collect();
    let (top, bottom) = (rows[0], rows[rows.len() - 1] + 1);
    let (left, right) = (cols[0], cols[cols.len() - 1] + 1);
    let (cw, ch) = (right - left, bottom - top);
    let mut out_px = Vec::with_capacity(cw * ch * 4);
    for v in top..bottom {
        for u in left..right {
            let p = turned[v * side + u];
            let a = p[3].clamp(0.0, 1.0);
            for c in &p[..3] {
                let straight = if a > 0.0 { c / a } else { 0.0 };
                out_px.push(straight.round().clamp(0.0, 255.0) as u8);
            }
            out_px.push((a * 255.0).round() as u8);
        }
    }
    let mut out = vec![];
    {
        let mut encoder = png::Encoder::new(&mut out, cw as u32, ch as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&out_px)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clip of `bones` constant bones and the given event channels, in the
    /// 0.69d layout (12-byte event headers), with the curves laid out in
    /// slot order and the events after them.
    fn half_bits(v: f32) -> u16 {
        // Exact for the values the tests use.
        if v == 0.0 {
            return 0;
        }
        let e = v.abs().log2().floor() as i32;
        let frac = ((v.abs() / 2f32.powi(e) - 1.0) * 1024.0).round() as u16;
        ((e + 15) as u16) << 10 | frac
    }

    #[test]
    fn skinned_vertices_widen_to_36_bytes_and_drop_bone_boxes() {
        let mut v = vec![];
        v.extend(3u32.to_le_bytes());
        v.extend((4u32 + 32).to_le_bytes());
        v.extend(1u32.to_le_bytes());
        for p in [0.5f32, -0.25, 2.0] {
            v.extend(p.to_le_bytes());
        }
        v.extend(2u32.to_le_bytes());
        for packed in [0x7f80ffu32, 0x0ab07f, 0x252580] {
            v.extend((packed as f32 / 16_777_216.0).to_le_bytes());
        }
        v.extend(half_bits(0.75).to_le_bytes());
        v.extend(half_bits(0.125).to_le_bytes());
        let mut b = v;
        for (id, body) in [(5u32, vec![1u8, 2]), (6, vec![0; 24])] {
            b.extend(id.to_le_bytes());
            b.extend((body.len() as u32).to_le_bytes());
            b.extend(body);
        }
        b.extend(4u32.to_le_bytes());
        b.extend(10u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0u8; 6]);
        let mesh = skinned_069_to_026(&b, 3).unwrap();
        assert_eq!(mesh.position(0), [0.5, -0.25, 2.0]);
        assert_eq!(mesh.bone(0), 2);
        let words: Vec<u32> = (0..3)
            .map(|k| {
                u32::from_le_bytes(mesh.vertices[0][16 + 4 * k..20 + 4 * k].try_into().unwrap())
            })
            .collect();
        assert_eq!(words, [0x7f7f80ff, 0xff0ab07f, 0xff252580]);
        let uv: Vec<f32> = (0..2)
            .map(|k| {
                f32::from_le_bytes(mesh.vertices[0][28 + 4 * k..32 + 4 * k].try_into().unwrap())
            })
            .collect();
        assert_eq!(uv, [0.75, 0.125]);
        let bytes = mesh.to_bytes().unwrap();
        assert_eq!(Skinned::parse_026(&bytes).unwrap(), mesh);
        assert!(
            skinned_069_to_026(&b, 2).is_err(),
            "bone 2 of a two-bone skeleton"
        );
    }

    #[test]
    fn a_static_module_moves_to_its_socket_on_one_bone() {
        let mut b = vec![];
        b.extend(3u32.to_le_bytes());
        b.extend((4u32 + 28).to_le_bytes());
        b.extend(1u32.to_le_bytes());
        for p in [0.0f32, 0.01, 0.02] {
            b.extend(p.to_le_bytes());
        }
        for packed in [0x7f80ffu32, 0x0ab07f, 0x252580] {
            b.extend((packed as f32 / 16_777_216.0).to_le_bytes());
        }
        b.extend(half_bits(0.5).to_le_bytes());
        b.extend(half_bits(0.25).to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend(10u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0u8; 6]);
        const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mesh = static_069_to_skinned(&b, IDENTITY, [0.0, 0.0645, 0.5522], 1).unwrap();
        let p = mesh.position(0);
        assert!((p[1] - 0.0745).abs() < 1e-6 && (p[2] - 0.5722).abs() < 1e-6);
        assert_eq!(mesh.bone(0), 1);
        // A quarter turn about y takes +z to +x, the normal with it.
        let quarter = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];
        let turned = static_069_to_skinned(&b, quarter, [0.0; 3], 1).unwrap();
        let p = turned.position(0);
        assert!(
            (p[0] - 0.02).abs() < 1e-6 && (p[1] - 0.01).abs() < 1e-6 && p[2].abs() < 1e-6,
            "{p:?}"
        );
        let normal = u32::from_le_bytes(turned.vertices[0][16..20].try_into().unwrap());
        // 0x7f80ff: (0, 0.004, 1) turns to (1, 0.004, 0): x byte 255, z byte 127 or 128.
        assert_eq!(normal >> 16 & 0xff, 0xff);
        assert!(matches!(normal & 0xff, 0x7f | 0x80), "{normal:#x}");
    }

    #[test]
    fn a_two_bone_vertex_goes_to_its_heavier_bone() {
        let vertex = |b0: u8, b1: u8, weight: f32| {
            let mut v = vec![];
            for p in [0.0f32, 0.01, 0.02] {
                v.extend(p.to_le_bytes());
            }
            v.extend([b0, b1, 0, 0]);
            v.extend(weight.to_le_bytes());
            for packed in [0x7f80ffu32, 0x0ab07f, 0x252580] {
                v.extend((packed as f32 / 16_777_216.0).to_le_bytes());
            }
            v.extend(half_bits(0.5).to_le_bytes());
            v.extend(half_bits(0.25).to_le_bytes());
            v
        };
        let mut b = vec![];
        b.extend(3u32.to_le_bytes());
        b.extend((4u32 + 3 * 36).to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend(vertex(1, 1, 1.0));
        b.extend(vertex(1, 2, 0.75));
        b.extend(vertex(1, 2, 0.25));
        b.extend(4u32.to_le_bytes());
        b.extend(10u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0u8, 0, 1, 0, 2, 0]);
        let mesh = skinned_069_to_026(&b, 3).unwrap();
        assert_eq!([mesh.bone(0), mesh.bone(1), mesh.bone(2)], [1, 1, 2]);
        let uv: Vec<f32> = (0..2)
            .map(|k| {
                f32::from_le_bytes(mesh.vertices[0][28 + 4 * k..32 + 4 * k].try_into().unwrap())
            })
            .collect();
        assert_eq!(uv, [0.5, 0.25]);
        assert!(
            skinned_069_to_026(&b, 2).is_err(),
            "bone 2 of a two-bone skeleton"
        );
    }

    #[test]
    fn metal_goes_dark_in_the_diffuse_and_paint_keeps_its_shade() {
        let paint = diffuse_from_albedo([140, 120, 90], 0);
        let metal = diffuse_from_albedo([230, 230, 230], 255);
        assert!(metal[0] < paint[0], "{metal:?} {paint:?}");
        assert_eq!(diffuse_from_albedo([0, 0, 0], 0), [0, 0, 0]);
        assert_eq!(paint, [106, 91, 68], "the albedo's contrast and hue kept");
    }

    #[test]
    fn gloss_and_fresnel_are_069ds() {
        assert_eq!(gloss_from_smoothness(0), 0, "rougher than 0.26g draws");
        assert_eq!(gloss_from_smoothness(255), 252);
        assert!((0..255).all(|s| gloss_from_smoothness(s) <= gloss_from_smoothness(s + 1)));
        assert_eq!(fresnel_from_albedo([0, 0, 0], 0), 10, "0.69d's dielectric F0 0.04");
        assert_eq!(fresnel_from_albedo([200, 200, 200], 0), 10);
        assert!((0..255).all(|m| fresnel_from_albedo([150, 150, 150], m) <= fresnel_from_albedo([150, 150, 150], m + 1)));
    }

    #[test]
    fn a_dxt1_block_decodes_to_its_palette() {
        let mut dds = vec![0u8; 128];
        dds[..4].copy_from_slice(b"DDS ");
        dds[12..16].copy_from_slice(&4u32.to_le_bytes());
        dds[16..20].copy_from_slice(&4u32.to_le_bytes());
        dds[84..88].copy_from_slice(b"DXT1");
        dds.extend(0xf800u16.to_le_bytes()); // red
        dds.extend(0x001fu16.to_le_bytes()); // blue
        dds.extend(0b01u32.to_le_bytes()); // texel 0 = c1, the rest c0
        let (w, h, px) = decode_dxt1(&dds).unwrap();
        assert_eq!((w, h), (4, 4));
        assert_eq!(px[0], [0, 0, 255]);
        assert_eq!(px[1], [255, 0, 0]);
        let t = tga(4, 4, &px).unwrap();
        assert_eq!(t.len(), 18 + 48);
        assert_eq!(&t[18..21], &[255, 0, 0], "BGR");
    }
}

/// 0.26g's static vertex: position, normal/tangent/binormal words, half2 UV.
const STATIC_026: usize = 28;

/// A 0.69d0 static `converted_model` (28- or 32-byte vertices: position,
/// three packed basis floats, half2 UV, then a second UV pair 0.26g has no
/// use for; chunks 110/114 its statistics) in 0.26g's static layout (the
/// basis as words: the normal's top byte 127, the others' 255, as 0.26g's
/// static meshes). Positions and UVs as they are: a module keeps its own
/// space, whose origin is its slot's frame.
pub fn static_069_to_026(b: &[u8]) -> Result<Vec<u8>> {
    let chunks = chunks(b)?;
    for (id, _) in &chunks {
        ensure!(
            matches!(id, 3 | 4 | 110 | 114),
            "unknown 0.69d static chunk {id}"
        );
    }
    let (vertices, stride) = vertex_chunk(&chunks)?;
    ensure!(
        matches!(stride, 28 | 32),
        "not a 0.69d static mesh (stride {stride})"
    );
    let n = vertices.len() / stride;
    ensure!(n > 0 && n <= 65_536, "{n} vertices");
    let indices = index_chunk(&chunks, n)?;
    let mut body = Vec::with_capacity(4 + n * STATIC_026);
    body.extend(u32::try_from(n)?.to_le_bytes());
    for v in vertices.chunks_exact(stride) {
        for k in 0..3 {
            ensure!(f32_at(v, 4 * k)?.is_finite(), "non-finite position");
        }
        body.extend_from_slice(&v[0..12]);
        for (k, alpha) in [0x7f, 0xff, 0xff].into_iter().enumerate() {
            let word = basis_word(f32_at(v, 12 + 4 * k)?, alpha)?;
            body.extend(word.to_le_bytes());
        }
        body.extend_from_slice(&v[24..28]);
    }
    let mut out = vec![];
    out.extend(3u32.to_le_bytes());
    out.extend(u32::try_from(body.len())?.to_le_bytes());
    out.extend(body);
    out.extend(4u32.to_le_bytes());
    out.extend(u32::try_from(4 + indices.len() * 2)?.to_le_bytes());
    out.extend(u32::try_from(indices.len())?.to_le_bytes());
    for i in indices {
        out.extend(i.to_le_bytes());
    }
    Ok(out)
}

/// A 0.69d0 static mesh's first UV pair (the half2 at bytes 24..28 of a
/// vertex, as [`static_069_to_026`] reads it), as its file has it.
pub fn static_uvs_069(b: &[u8]) -> Result<Vec<[f32; 2]>> {
    let chunks = chunks(b)?;
    let (vertices, stride) = vertex_chunk(&chunks)?;
    ensure!(stride >= 28, "not a 0.69d static mesh (stride {stride})");
    Ok(vertices
        .chunks_exact(stride)
        .map(|v| [half(u16::from_le_bytes([v[24], v[25]])), half(u16::from_le_bytes([v[26], v[27]]))])
        .collect())
}

/// A 0.69d0 static mesh's vertex positions, as its file has them.
pub fn static_positions_069(b: &[u8]) -> Result<Vec<[f32; 3]>> {
    let chunks = chunks(b)?;
    let (vertices, stride) = vertex_chunk(&chunks)?;
    vertices
        .chunks_exact(stride)
        .map(|v| Ok([f32_at(v, 0)?, f32_at(v, 4)?, f32_at(v, 8)?]))
        .collect()
}
