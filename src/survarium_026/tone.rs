// SPDX-License-Identifier: GPL-3.0-or-later
//! 0.69d's exposure, tone curve and colour grading for a 0.26g scene.
//!
//! 0.69d (exe and `tone_mapping.ps`, read from both):
//! * Exposure. Lights are drawn pre-exposed by `E = 1 / (1.2 * 2^EV)`; each
//!   frame `EV = clamp(log2(L) + 3 + bias, min, max)` of the view's metered
//!   luminance `L` (cd/m^2, a weighted log-average), so a view inside the
//!   range is exposed to a mean of `1 / (1.2 * 8)` and one outside it keeps
//!   the exposure of the range's end.
//! * Colour grading (`use_color_grading`), on the exposed colour in AP1:
//!   shadows, midtones and highlights each take saturation about the luma,
//!   contrast and gamma about 0.18, gain and offset, and are mixed by the
//!   luma (`shadows_max`, `highlights_min`).
//! * The curve `y = x^a / (x^d * b + c)` (`Curve`), then the sRGB encode.
//!
//! 0.26g (`complex_post_process_blend.ps`): the curve `1 - 2^(-x * A)` of
//! the colour times `(k / L)^0.2` to the power 1.2, `A = 4.5 / (10 clamp(L,
//! 0.05, 2) + 1)`, then a 16^3 colour grading texture looked up by the sRGB
//! encoded result. The curve's `exp` is the shader model's (sm_4_0 `exp` is
//! `2^x`, `log` is `log2`): no `log2(e)` scales its argument.
//!
//! So a 0.69d scene takes two things. An exposure profile (`Exposure`): the
//! native tone block with the mean clamped to 0.69d's range, which
//! resource-porter's lighting pack puts behind the scene's marker (its
//! `mie_fog_base_height`). And its own grading texture (`Tone::lut`): for
//! each colour 0.26g's curve can show, what 0.69d's grading and curve show
//! for the light that gives it.
use crate::ConfigValue;
use anyhow::{Context, Result, ensure};

/// `y = x^a / (x^d * b + c)`, 0.69d's tone curve (`tone_mapping.ps`
/// constants `m_material_parameters_0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub a: f32,
    pub d: f32,
    pub b: f32,
    pub c: f32,
}

impl Curve {
    /// From the environment's `tone_mapping_*` properties, as the exe packs
    /// them (0x200556ac0): with `white_clip` 0 the curve takes `mid_in` to
    /// `mid_out` and `white_point` to 1; `white_clip` moves `b`.
    pub fn new(contrast: f32, shoulder: f32, mid_in: f32, mid_out: f32, white_point: f32, white_clip: f32) -> Self {
        let a = contrast.clamp(0.5, 2.0);
        let d = a * (0.9 + 0.1 * shoulder.clamp(0.0, 1.0));
        let (mi, mo, hm) = (mid_in.clamp(0.001, 10.0), mid_out.clamp(0.001, 10.0), white_point.clamp(1.0, 50.0));
        let den = (hm.powf(d) - mi.powf(d)) * mo;
        Self {
            a,
            d,
            b: (hm.powf(a) * mo - mi.powf(a)) / den - white_clip.clamp(-5.0, 0.5),
            c: (mi.powf(a) * hm.powf(d) - hm.powf(a) * mo * mi.powf(d)) / den,
        }
    }

    pub fn shown(&self, x: f32) -> f32 {
        let x = x.max(0.0);
        x.powf(self.a) / (x.powf(self.d) * self.b + self.c)
    }

    /// The light the curve shows as white (1), at most `limit`; for a curve whose white clip
    /// keeps it below 1 (`a == d`: it rises to `1 / b`, School's and Vostok's 0.668), the light
    /// where it reaches `TOP_SHARE` of its top. Taken as `limit` there, as until school-069d@8,
    /// the exposure key put every light 0.69d shows darker than about 0.3 of its display in the
    /// grading texture's first interval (0.26g's curve below 1/15 encoded), where the 16 texels
    /// draw a straight line from black under 0.69d's toe: School's dark rooms showed at half
    /// 0.69d's grey (stairs 33 -> 20 for the same light, by the two programs).
    fn white(&self, limit: f32) -> f32 {
        let top = if self.shown(limit) >= 1.0 {
            1.0
        } else if self.a == self.d {
            TOP_SHARE / self.b
        } else {
            return limit;
        };
        let (mut lo, mut hi) = (0.0, limit);
        for _ in 0..48 {
            let mid = 0.5 * (lo + hi);
            if self.shown(mid) < top { lo = mid } else { hi = mid }
        }
        hi
    }
}

/// The share of its top at which a curve that never reaches 1 counts as white: with that light
/// at 0.98 of 0.26g's curve, the grading texture's 16 texels, looked up as the program does,
/// stay within 1.5 levels of 0.69d's display from black to the top for School's curve (0.93:
/// 2.7, 0.98: 4.1 in the toe; the search limit 16 it took before: 15).
const TOP_SHARE: f32 = 0.96;

/// Keys tried above the white's, in steps of a twentieth of an octave up to two octaves (`Tone::exposure`).
const KEY_STEPS: u32 = 40;
const KEY_STEPS_PER_OCTAVE: f32 = 20.0;

/// One range's grading constants per channel (`tone_mapping.ps`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub saturation: [f32; 3],
    pub contrast: [f32; 3],
    /// The exponent the shader applies (the reciprocal of the gamma).
    pub gamma: [f32; 3],
    pub gain: [f32; 3],
    pub offset: f32,
}

impl Range {
    fn graded(&self, luma: f32, chroma: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| {
            let v = (luma + chroma[i] * self.saturation[i]).max(0.0) * 5.555_555_5;
            (v.powf(self.contrast[i]) * 0.18).powf(self.gamma[i]) * self.gain[i] + self.offset
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grading {
    pub shadows: Range,
    pub midtones: Range,
    pub highlights: Range,
    pub shadows_max: f32,
    pub highlights_min: f32,
}

const SRGB_TO_AP1: [[f32; 3]; 3] = [[0.613_191, 0.339_512, 0.047_366], [0.070_207, 0.916_336, 0.013_450], [0.020_619, 0.109_567, 0.869_607]];
const AP1_TO_SRGB: [[f32; 3]; 3] = [[1.699_52, -0.621_791, -0.083_258], [-0.129_817, 1.140_8, -0.010_549], [-0.011_258, -0.128_969, 1.152_97]];
const AP1_LUMA: [f32; 3] = [0.272_229, 0.674_082, 0.053_690];

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Grading {
    pub fn graded(&self, rgb: [f32; 3]) -> [f32; 3] {
        let ap1 = SRGB_TO_AP1.map(|row| dot(row, rgb));
        let luma = dot(ap1, AP1_LUMA);
        let chroma = ap1.map(|v| v - luma);
        let in_shadows = 1.0 - smoothstep(luma / self.shadows_max);
        let in_highlights = smoothstep((luma - self.highlights_min) / (1.0 - self.highlights_min));
        let in_midtones = 1.0 - in_shadows - in_highlights;
        let (s, m, h) = (self.shadows.graded(luma, chroma), self.midtones.graded(luma, chroma), self.highlights.graded(luma, chroma));
        let mixed: [f32; 3] = std::array::from_fn(|i| s[i] * in_shadows + h[i] * in_highlights + m[i] * in_midtones);
        AP1_TO_SRGB.map(|row| dot(row, mixed))
    }
}

/// A 0.69d environment's exposure range, grading and curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    pub min_ev: f32,
    pub max_ev: f32,
    /// `auto_exposure_bias` (EV added: positive is darker).
    pub bias: f32,
    pub grading: Option<Grading>,
    /// `use_white_balance`'s matrix, applied to the exposed colour before the grading
    /// (`tone_mapping.ps`: `cb4[3..5].xyz` when `cb4[12].w` is set).
    pub white_balance: Option<WhiteBalance>,
    pub curve: Curve,
}

/// 0.69d's white balance (Unreal's, ported to the exe: 0x200557070 builds it from
/// `white_balance_temperature` and `white_balance_tint`): the source white is the daylight
/// (Planckian below 4000 K) chromaticity of the temperature, moved along the isotherm by
/// `tint * 0.05` in uv (the direction `normalize(u, v)`, as the exe has it), adapted to D65 by
/// Bradford, in linear sRGB. Every 0.69d day map balances 6500 K with a tint of -0.07 to -0.1,
/// which turns its light a little green.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WhiteBalance(pub [[f32; 3]; 3]);

impl WhiteBalance {
    pub fn new(temperature: f32, tint: f32) -> Self {
        let t = temperature;
        let daylight = {
            // Planck's law's revised constant: 6500 is D65.
            let t = t * (1.4388 / 1.438);
            let x = if t <= 7000.0 {
                0.244_063 + (99.11 + (2_967_800.0 - 4_607_000_000.0 / t) / t) / t
            } else {
                0.237_04 + (247.48 + (1_901_800.0 - 2_006_400_000.0 / t) / t) / t
            };
            [x, -3.0 * x * x + 2.87 * x - 0.275]
        };
        let u = (0.860_117_757 + 1.541_182_54e-4 * t + 1.286_412_12e-7 * t * t) / (1.0 + 8.424_202_35e-4 * t + 7.081_451_63e-7 * t * t);
        let v = (0.317_398_726 + 4.228_062_45e-5 * t + 4.204_816_91e-8 * t * t) / (1.0 - 2.897_418_16e-5 * t + 1.614_560_53e-7 * t * t);
        let xy = |u: f32, v: f32| [3.0 * u / (2.0 * u - 8.0 * v + 4.0), 2.0 * v / (2.0 * u - 8.0 * v + 4.0)];
        let planck = xy(u, v);
        let len = (u * u + v * v).sqrt();
        let isothermal = xy(u - v / len * tint * 0.05, v + u / len * tint * 0.05);
        let base = if t < 4000.0 { planck } else { daylight };
        let source = [base[0] + isothermal[0] - planck[0], base[1] + isothermal[1] - planck[1]];
        let adapt = chromatic_adaptation(source, [0.3127, 0.329]);
        Self(mul3(XYZ_TO_SRGB, mul3(adapt, SRGB_TO_XYZ)))
    }

    pub fn balanced(&self, rgb: [f32; 3]) -> [f32; 3] {
        self.0.map(|row| dot(row, rgb))
    }
}

const SRGB_TO_XYZ: [[f32; 3]; 3] = [[0.412_456_4, 0.357_576_1, 0.180_437_5], [0.212_672_9, 0.715_152_2, 0.072_175], [0.019_333_9, 0.119_192, 0.950_304_1]];
const XYZ_TO_SRGB: [[f32; 3]; 3] = [[3.240_97, -1.537_383_2, -0.498_610_76], [-0.969_243_65, 1.875_967_5, 0.041_555_06], [0.055_630_08, -0.203_976_96, 1.056_971_5]];
const BRADFORD: [[f32; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
const BRADFORD_INVERSE: [[f32; 3]; 3] = [[0.986_992_9, -0.147_054_3, 0.159_962_7], [0.432_305_3, 0.518_360_3, 0.049_291_2], [-0.008_528_7, 0.040_042_8, 0.968_486_7]];

fn mul3(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// Bradford's adaptation from the white `from` to `to` (CIE xy; the exe's 0x200556d20).
fn chromatic_adaptation(from: [f32; 2], to: [f32; 2]) -> [[f32; 3]; 3] {
    let xyz = |c: [f32; 2]| [c[0] / c[1].max(1e-10), 1.0, (1.0 - c[0] - c[1]) / c[1].max(1e-10)];
    let (src, dst) = (BRADFORD.map(|row| dot(row, xyz(from))), BRADFORD.map(|row| dot(row, xyz(to))));
    let scale: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| if i == j { dst[i] / src[i] } else { 0.0 }));
    mul3(BRADFORD_INVERSE, mul3(scale, BRADFORD))
}

/// The native tone block's constants for a 0.69d scene (resource-porter's
/// lighting pack, `ExposureProfile`), in 0.26 values at the light scale of
/// the scene's maximum exposure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Exposure {
    /// The scene's `mie_fog_base_height`, which selects the profile.
    pub marker: f32,
    /// The adapted mean below which the exposure stays (0.69d's minimum EV).
    pub floor: f32,
    /// The mean above which it stays (its maximum EV).
    pub ceiling: f32,
    /// The exposure key: the light 0.69d shows as white lands at 0.98 of
    /// 0.26g's curve, so every colour below it keeps a place in the grading
    /// texture.
    pub key: f32,
}

/// 0.26g's `k(L) = 1.03 - 0.1 / (2 + log10(L + 1))`.
fn native_k(mean: f32) -> f32 {
    1.03 - 0.1 / (2.0 + (mean + 1.0).log10())
}

impl Exposure {
    /// The profile's gain on a colour at an adapted mean at or above the
    /// ceiling, and its curve's `A` there.
    fn at_ceiling(&self) -> (f32, f32) {
        ((native_k(self.ceiling) / self.ceiling).powf(0.2), self.key / (10.0 * self.ceiling))
    }

    /// What 0.26g's curve shows (linear, before the grading texture) for a
    /// light `x` at the ceiling: `1 - 2^(-(x * gain)^1.2 * a)`.
    pub fn shown(&self, x: f32) -> f32 {
        let (gain, a) = self.at_ceiling();
        1.0 - (-(x.max(0.0) * gain).powf(1.2) * a).exp2()
    }

    /// The light that 0.26g's curve shows as `shown`.
    fn light(&self, shown: f32) -> f32 {
        let (gain, a) = self.at_ceiling();
        (-(1.0 - shown.clamp(0.0, 0.9999)).log2() / a).powf(1.0 / 1.2) / gain
    }
}

/// A float4 property and its master slider (`.w`), or the engine's default.
fn slider(environment: &ConfigValue, name: &str, default_w: f32) -> [f32; 4] {
    match environment.named(name).map(|v| v.named("value").unwrap_or(v)) {
        Some(ConfigValue::Float4(v)) => *v,
        _ => [1.0, 1.0, 1.0, default_w],
    }
}

fn number(environment: &ConfigValue, name: &str) -> Option<f32> {
    match environment.named(name).map(|v| v.named("value").unwrap_or(v)) {
        Some(ConfigValue::Float(v)) => Some(*v),
        Some(ConfigValue::Integer(v)) => Some(*v as f32),
        _ => None,
    }
}

impl Tone {
    /// From a 0.69d `environment` object. Absent properties take the engine's
    /// defaults (its constructor, 0x20017bd50).
    pub fn read(environment: &ConfigValue) -> Result<Self> {
        let n = |name: &str, default: f32| number(environment, name).unwrap_or(default);
        let grading = matches!(environment.named("use_color_grading"), Some(ConfigValue::Boolean(true))).then(|| {
            // The exe multiplies each range's property by the global one
            // (0x20051fd00): saturation and gain as 2 w rgb, contrast as
            // (w + 0.5) rgb, gamma as (w + 1) rgb and then its reciprocal.
            let range = |name: &str| {
                let both = |what: &str, default_w: f32, f: fn(f32) -> f32| -> [f32; 3] {
                    let (g, r) = (slider(environment, &format!("global_{what}"), default_w), slider(environment, &format!("{name}_{what}"), default_w));
                    std::array::from_fn(|i| f(g[3]) * g[i] * f(r[3]) * r[i])
                };
                Range {
                    saturation: both("saturation", 0.5, |w| 2.0 * w),
                    contrast: both("contrast", 0.5, |w| w + 0.5),
                    gamma: both("gamma", 0.0, |w| w + 1.0).map(|v| 1.0 / v),
                    gain: both("gain", 0.5, |w| 2.0 * w),
                    offset: n("global_offset", 0.0) + n(&format!("{name}_offset"), 0.0),
                }
            };
            Grading { shadows: range("shadows"), midtones: range("midtones"), highlights: range("highlights"), shadows_max: n("shadows_max", 0.05), highlights_min: n("highlights_min", 0.75) }
        });
        let tone = Self {
            min_ev: number(environment, "min_auto_exposure_value").context("min_auto_exposure_value")?,
            max_ev: number(environment, "max_auto_exposure_value").context("max_auto_exposure_value")?,
            bias: n("auto_exposure_bias", 0.0),
            grading,
            white_balance: matches!(environment.named("use_white_balance"), Some(ConfigValue::Boolean(true)))
                .then(|| WhiteBalance::new(n("white_balance_temperature", 6500.0), n("white_balance_tint", 0.0))),
            curve: Curve::new(
                n("tone_mapping_contrast", 1.2),
                n("tone_mapping_shoulder", 1.0),
                n("tone_mapping_mid_in", 0.18),
                n("tone_mapping_mid_out", 0.18),
                n("tone_mapping_white_point", 20.0),
                n("tone_mapping_white_clip", 0.0),
            ),
        };
        // Equal ends are a fixed exposure (0.69d's lobby: EV 9.5).
        ensure!(tone.min_ev <= tone.max_ev, "the exposure range is empty");
        Ok(tone)
    }

    /// What 0.69d shows (linear, before its sRGB encode) for an exposed
    /// colour.
    pub fn shown(&self, rgb: [f32; 3]) -> [f32; 3] {
        let rgb = self.white_balance.map_or(rgb, |w| w.balanced(rgb));
        self.grading.map_or(rgb, |g| g.graded(rgb)).map(|v| self.curve.shown(v))
    }

    /// The exposure profile of the scene. 0.26 values are 0.69d's exposed
    /// values at its maximum EV (`LightScale`), where a view of mean
    /// luminance `2^(max - 3 - bias)` sits: its mean there is
    /// `2^(-3 - bias) / 1.2`, the ceiling; the floor is the same mean at the
    /// minimum EV.
    pub fn exposure(&self, marker: f32) -> Exposure {
        let ceiling = 2f32.powf(-3.0 - self.bias) / 1.2;
        let floor = ceiling * 2f32.powf(self.min_ev - self.max_ev);
        let mut exposure = Exposure { marker, floor, ceiling, key: 1.0 };
        let (gain, _) = exposure.at_ceiling();
        let white = self.curve.white(16.0);
        exposure.key = -(0.02f32).log2() * 10.0 * ceiling / (white * gain).powf(1.2);
        // A curve that never reaches 1 (its white taken at `TOP_SHARE` of its top) can still
        // leave its toe in the texture's first interval: 0.26g's encode before the lookup
        // (`pow(c, 1/2.4) * 1.055 - 0.055`, no linear segment) is 0 for every colour its curve
        // shows below 0.0008, and the 16 texels draw a straight line from black to the first.
        // Cologne's (contrast 1.3, white point 2) drew the light 0.69d shows at 11 levels at 5
        // and at 18 at 14 with the white's key (0.2132): its shade under the bridge near black.
        // So above the white's key, the key whose texture draws 0.69d's grey nearest
        // (`texture_error`); never below it, which keeps the whites their places.
        if self.curve.a == self.curve.d && self.curve.shown(16.0) < 1.0 {
            let white_key = exposure.key;
            let mut best = (self.texture_error(&exposure), white_key);
            for step in 1..=KEY_STEPS {
                let key = white_key * 2f32.powf(step as f32 / KEY_STEPS_PER_OCTAVE);
                let error = self.texture_error(&Exposure { key, ..exposure });
                if error < best.0 {
                    best = (error, key);
                }
            }
            exposure.key = best.1;
        }
        exposure
    }

    /// What the program shows for a grey light `x` (0.26g's scale at the ceiling) through the
    /// grading texture made for `e`, in 8-bit levels: 0.26g's curve, encoded as the program
    /// encodes it, looked up at `c * 15/16 + 1/32` between the 16 texels of the grey diagonal
    /// (linear filtering), each texel 0.69d's curve for the light that gives it.
    fn through_texture(&self, e: &Exposure, x: f32) -> f32 {
        let encode = |v: f32| (v.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055).clamp(0.0, 1.0);
        let decode = |v: f32| ((v + 0.055) / 1.055).max(0.0).powf(2.4);
        let texel = |i: usize| if i == 0 { 0.0 } else { encode(self.curve.shown(e.light(decode(i as f32 / 15.0)))) };
        let u = ((encode(e.shown(x)) * 15.0 / 16.0 + 1.0 / 32.0) * 16.0 - 0.5).clamp(0.0, 15.0);
        let i = u.floor() as usize;
        let f = u - i as f32;
        (texel(i) * (1.0 - f) + texel((i + 1).min(15)) * f) * 255.0
    }

    /// The most the texture made for `e` misses 0.69d's display of a grey light by, in 8-bit
    /// levels, over every light 0.69d shows at 8 levels or more (10^-3 to 20 of the scale).
    fn texture_error(&self, e: &Exposure) -> f32 {
        let encode = |v: f32| (v.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055).clamp(0.0, 1.0);
        (0..=400)
            .map(|k| 10f32.powf(-3.0 + 4.3 * k as f32 / 400.0))
            .map(|x| (x, encode(self.curve.shown(x)) * 255.0))
            .filter(|(_, shown)| *shown >= 8.0)
            .map(|(x, shown)| (self.through_texture(e, x) - shown).abs())
            .fold(0.0, f32::max)
    }

    /// The scene's colour grading texture, on a native one's header
    /// (`like`: 16^3 BGRA with two more levels, as every 0.26g one). Texel
    /// (r, g, b) is what 0.69d shows for the light 0.26g's curve shows as
    /// that colour under `exposure`, both sRGB encoded as
    /// `complex_post_process_blend.ps` reads and writes them.
    pub fn lut(&self, exposure: &Exposure, like: &[u8]) -> Result<Vec<u8>> {
        const SIDE: usize = 16;
        const LEVELS: [usize; 3] = [16, 8, 4];
        let texels: usize = LEVELS.iter().map(|s| s * s * SIDE * 4).sum();
        let le = |at: usize| u32::from_le_bytes(like[at..at + 4].try_into().unwrap());
        ensure!(
            like.len() == 128 + texels + 1 && &like[..4] == b"DDS " && le(12) == 16 && le(16) == 16 && le(24) == 16 && le(28) == 3 && le(88) == 32 && le(92) == 0x00ff_0000,
            "the native colour grading texture is not 16^3 BGRA with three levels"
        );
        let decode = |v: f32| ((v + 0.055) / 1.055).max(0.0).powf(2.4);
        let encode = |v: f32| (v.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055).clamp(0.0, 1.0);
        // Black stays black: texel 0 also holds everything darker than it.
        let light = |i: usize| if i == 0 { 0.0 } else { exposure.light(decode(i as f32 / (SIDE - 1) as f32)) };
        let mut top = vec![[0f32; 3]; SIDE * SIDE * SIDE];
        for b in 0..SIDE {
            for g in 0..SIDE {
                for r in 0..SIDE {
                    top[(b * SIDE + g) * SIDE + r] = self.shown([light(r), light(g), light(b)]).map(encode);
                }
            }
        }
        let mut out = like[..128].to_vec();
        for side in LEVELS {
            // A smaller level averages the texels of the top one over red
            // and green; blue keeps its 16 slices, as the native textures.
            let step = SIDE / side;
            for b in 0..SIDE {
                for g in 0..side {
                    for r in 0..side {
                        let mut sum = [0f32; 3];
                        for dg in 0..step {
                            for dr in 0..step {
                                let t = top[(b * SIDE + g * step + dg) * SIDE + r * step + dr];
                                (0..3).for_each(|c| sum[c] += t[c]);
                            }
                        }
                        let byte = |c: usize| (sum[c] / (step * step) as f32 * 255.0).round() as u8;
                        out.extend([byte(2), byte(1), byte(0), 255]);
                    }
                }
            }
        }
        out.push(like[like.len() - 1]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rudnya() -> Tone {
        // 0.69d level_01's environment.
        let range = |sat: f32, con: f32, gam: [f32; 3], gain: f32| Range { saturation: [sat; 3], contrast: [con; 3], gamma: gam, gain: [gain; 3], offset: 0.0 };
        Tone {
            min_ev: 6.0,
            max_ev: 12.5,
            bias: 0.0,
            grading: Some(Grading {
                shadows: range(0.969, 0.946_725, [1.142_857, 1.084_599, 1.0], 0.9918),
                midtones: range(1.02, 0.971, [1.044_932, 1.027_749, 1.0], 0.95),
                highlights: range(1.02, 0.971, [1.0; 3], 0.95),
                shadows_max: 0.02,
                highlights_min: 0.75,
            }),
            white_balance: None,
            curve: Curve::new(1.3, 0.0, 0.28, 0.18, 2.0, -0.5),
        }
    }

    #[test]
    fn the_curve_is_packed_as_the_exe_packs_it() {
        let c = rudnya().curve;
        for (got, want) in [c.a, c.d, c.b, c.c].iter().zip([1.3, 1.17, 1.191_747, 0.905_777]) {
            assert!((got - want).abs() < 2e-4, "{c:?}");
        }
        assert!((c.shown(0.28) - 0.1627).abs() < 2e-4 && (c.shown(1.0) - 0.4768).abs() < 2e-4 && (c.shown(2.0) - 0.6864).abs() < 2e-4);
        // Without a white clip the curve takes mid_in to mid_out and the white point to 1.
        let plain = Curve::new(1.2, 1.0, 0.18, 0.18, 20.0, 0.0);
        assert!((plain.shown(0.18) - 0.18).abs() < 1e-5 && (plain.shown(20.0) - 1.0).abs() < 1e-4);
        assert!((c.shown(c.white(16.0)) - 1.0).abs() < 1e-4 && (6.0..9.0).contains(&c.white(16.0)));
    }

    #[test]
    fn grading_constants_come_from_the_environment_as_the_exe_combines_them() {
        use crate::binary_config::NamedValue;
        let f4 = |name: &str, v: [f32; 4]| NamedValue { name: name.into(), value: ConfigValue::Float4(v) };
        let f = |name: &str, v: f32| NamedValue { name: name.into(), value: ConfigValue::Float(v) };
        let environment = ConfigValue::Named(vec![
            NamedValue { name: "use_color_grading".into(), value: ConfigValue::Boolean(true) },
            f4("global_saturation", [1.0, 1.0, 1.0, 0.51]),
            f4("global_contrast", [1.0, 1.0, 1.0, 0.471]),
            f4("global_gain", [1.0, 1.0, 1.0, 0.475]),
            f4("shadows_saturation", [1.0, 1.0, 1.0, 0.475]),
            f4("shadows_contrast", [1.0, 1.0, 1.0, 0.475]),
            f4("shadows_gamma", [0.875, 0.922, 1.0, 0.0]),
            f4("shadows_gain", [1.0, 1.0, 1.0, 0.522]),
            f4("midtones_gamma", [0.957, 0.973, 1.0, 0.0]),
            f("shadows_max", 0.02),
            f("min_auto_exposure_value", 6.0),
            f("max_auto_exposure_value", 12.5),
            f("tone_mapping_contrast", 1.3),
            f("tone_mapping_shoulder", 0.0),
            f("tone_mapping_mid_in", 0.28),
            f("tone_mapping_mid_out", 0.18),
            f("tone_mapping_white_point", 2.0),
            f("tone_mapping_white_clip", -0.5),
        ]);
        let (read, want) = (Tone::read(&environment).unwrap(), rudnya());
        let (g, w) = (read.grading.unwrap(), want.grading.unwrap());
        for (a, b) in [(g.shadows, w.shadows), (g.midtones, w.midtones), (g.highlights, w.highlights)] {
            for i in 0..3 {
                assert!((a.saturation[i] - b.saturation[i]).abs() < 1e-3 && (a.contrast[i] - b.contrast[i]).abs() < 1e-3, "{a:?} {b:?}");
                assert!((a.gamma[i] - b.gamma[i]).abs() < 1e-3 && (a.gain[i] - b.gain[i]).abs() < 1e-3, "{a:?} {b:?}");
            }
        }
        assert_eq!((g.shadows_max, g.highlights_min, read.curve), (0.02, 0.75, want.curve));
        // No grading without the switch.
        assert!(Tone::read(&ConfigValue::Named(vec![f("min_auto_exposure_value", 6.0), f("max_auto_exposure_value", 12.5)])).unwrap().grading.is_none());
    }

    #[test]
    fn the_exposure_profile_spans_the_environments_range() {
        let e = rudnya().exposure(33001.0);
        assert!((e.ceiling - 0.104_167).abs() < 1e-5 && (e.floor - e.ceiling / 90.51).abs() < 1e-5, "{e:?}");
        // 0.69d's white lands at 0.98 of 0.26g's curve; light and shown invert each other.
        let white = rudnya().curve.white(16.0);
        assert!((e.shown(white) - 0.98).abs() < 1e-3, "{e:?}");
        for x in [0.01, 0.28, 2.0] {
            assert!((e.light(e.shown(x)) / x - 1.0).abs() < 1e-3);
        }
        // A positive bias darkens: the same mean sits one stop lower.
        let biased = Tone { bias: 1.0, ..rudnya() }.exposure(33001.0);
        assert!((biased.ceiling / e.ceiling - 0.5).abs() < 1e-5);
    }

    /// What the program shows for a grey light `x` through the grading texture: the curve's
    /// output sRGB encoded, looked up at `c * 15/16 + 1/32` between the 16 texels of the grey
    /// diagonal (linear filtering), each texel as `lut` makes it, in 8-bit levels.
    fn through_texture(tone: &Tone, e: &Exposure, x: f32) -> f32 {
        let encode = |v: f32| (v.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055).clamp(0.0, 1.0);
        let decode = |v: f32| ((v + 0.055) / 1.055).max(0.0).powf(2.4);
        let texel = |i: usize| if i == 0 { 0.0 } else { encode(tone.curve.shown(e.light(decode(i as f32 / 15.0)))) };
        let u = ((encode(e.shown(x)) * 15.0 / 16.0 + 1.0 / 32.0) * 16.0 - 0.5).clamp(0.0, 15.0);
        let i = u.floor() as usize;
        let f = u - i as f32;
        (texel(i) * (1.0 - f) + texel((i + 1).min(15)) * f) * 255.0
    }

    #[test]
    fn a_white_clipped_curve_keeps_its_toe_in_the_grading_texture() {
        // 0.69d level_02's (School's) curve: white clip -0.5 keeps it below 1 (its top 1 / b).
        let school = Tone { min_ev: 11.5, max_ev: 14.0, bias: 0.0, grading: None, white_balance: None, curve: Curve::new(1.4, 1.0, 0.18, 0.28, 20.0, -0.5) };
        let c = school.curve;
        assert!(c.shown(1e4) < 0.67 && (c.shown(school.curve.white(16.0)) - TOP_SHARE / c.b).abs() < 1e-4);
        let e = school.exposure(33002.0);
        assert!((e.key - 1.107).abs() < 2e-3, "{e:?}");
        let encode = |v: f32| (v.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055).clamp(0.0, 1.0);
        let worst = |e: &Exposure| {
            (0..=200)
                .map(|k| 10f32.powf(-3.0 + 4.3 * k as f32 / 200.0))
                .filter(|x| encode(c.shown(*x)) * 255.0 >= 8.0)
                .map(|x| (through_texture(&school, e, x) - encode(c.shown(x)) * 255.0).abs())
                .fold(0.0, f32::max)
        };
        assert!(worst(&e) < 2.0, "{}", worst(&e));
        // The key the search limit gave (white taken as 16) drew the toe up to 15 levels dark.
        let old = Exposure { key: 0.1232, ..e };
        assert!(worst(&old) > 10.0, "{}", worst(&old));
        // Rudnya's curve reaches 1: its key stays.
        assert!((rudnya().exposure(33001.0).key - 0.3367).abs() < 5e-4);
    }

    #[test]
    fn a_white_clipped_curve_with_a_steep_toe_takes_a_higher_key() {
        // 0.69d level_08's (Cologne's) curve: contrast 1.3, white point 2, white clip -0.5:
        // it rises to 1 / b = 0.896 only.
        let cologne = Tone { min_ev: 5.0, max_ev: 11.0, bias: 0.0, grading: None, white_balance: None, curve: Curve::new(1.3, 1.0, 0.28, 0.18, 2.0, -0.5) };
        assert!(cologne.curve.shown(1e4) < 0.9);
        let e = cologne.exposure(33008.0);
        // The white's key (0.2132) left the toe up to 6.9 levels dark (the light 0.69d shows
        // at 11 drawn at 5); the key the texture draws best with misses by 2.7 at most, in the
        // highlights as much as in the toe.
        let white = Exposure { key: 0.2132, ..e };
        assert!(cologne.texture_error(&white) > 6.5, "{}", cologne.texture_error(&white));
        assert!((e.key - 0.3346).abs() < 1e-3, "{e:?}");
        assert!(cologne.texture_error(&e) < 2.8, "{}", cologne.texture_error(&e));
        assert!((cologne.through_texture(&e, 0.0119) - 10.9).abs() < 3.0);
        // School's key stays the white's: no key above it draws its texture nearer.
        let school = Tone { min_ev: 11.5, max_ev: 14.0, bias: 0.0, grading: None, white_balance: None, curve: Curve::new(1.4, 1.0, 0.18, 0.28, 20.0, -0.5) };
        assert!((school.exposure(33002.0).key - 1.107).abs() < 2e-3);
    }

    #[test]
    fn the_curve_is_the_programs_with_its_exp_base_two() {
        // The profile's last three instructions of complex_post_process_blend.ps:
        //   mul r0.xyz, r0.xyzx, -r1.xxxx   (r1.x = key / (10 Lc))
        //   exp r0.xyz, r0.xyzx             (sm_4_0 `exp`: 2^x)
        //   add r0.xyz, -r0.xyzx, l(1.0)
        // on (x * gain)^1.2, evaluated as the shader model defines them.
        let sm4_exp = |v: f32| 2f32.powf(v);
        let e = rudnya().exposure(33001.0);
        let (gain, a) = e.at_ceiling();
        for x in [0.05, 0.28, 1.0, 4.0] {
            let program = 1.0 - sm4_exp(-(x * gain).powf(1.2) * a);
            assert!((e.shown(x) - program).abs() < 1e-6, "{x}");
        }
        // Rudnya v0.69's key (the lighting pack's exposure_profiles row).
        assert!((e.key - 0.3367).abs() < 5e-4, "{e:?}");
    }

    #[test]
    fn the_grading_texture_shows_what_the_donor_shows() {
        let tone = rudnya();
        let e = tone.exposure(33001.0);
        let mut like = vec![0u8; 128];
        like[..4].copy_from_slice(b"DDS ");
        for (at, v) in [(12, 16u32), (16, 16), (24, 16), (28, 3), (88, 32), (92, 0x00ff_0000)] {
            like[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        like.resize(128 + 16 * 16 * 16 * 4 + 8 * 8 * 16 * 4 + 4 * 4 * 16 * 4, 0);
        like.push(7);
        let lut = tone.lut(&e, &like).unwrap();
        assert_eq!((lut.len(), lut[lut.len() - 1], &lut[..128]), (like.len(), 7, &like[..128]));
        let texel = |r: usize, g: usize, b: usize| -> [f32; 3] {
            let at = 128 + ((b * 16 + g) * 16 + r) * 4;
            [lut[at + 2], lut[at + 1], lut[at]].map(|v| v as f32 / 255.0)
        };
        assert_eq!(texel(0, 0, 0), [0.0; 3]);
        // A grey texel: decode as the shader does, and compare with 0.69d's own pipeline for that light.
        let decode = |v: f32| ((v + 0.055) / 1.055).powf(2.4);
        for i in [3usize, 8, 12, 15] {
            let x = e.light(decode(i as f32 / 15.0));
            let want = tone.shown([x; 3]);
            let got = texel(i, i, i).map(decode);
            for c in 0..3 {
                assert!((got[c] - want[c].min(1.0)).abs() < 0.01, "{i}: {got:?} {want:?}");
            }
        }
        // A header of another shape is refused.
        like[12] = 32;
        assert!(tone.lut(&e, &like).is_err());
    }
}
#[cfg(test)]
mod wb_tests {
    use super::*;

    #[test]
    fn white_balance_at_d65_without_tint_is_nearly_none_and_a_negative_tint_turns_grey_green() {
        let none = WhiteBalance::new(6500.0, 0.0);
        for i in 0..3 {
            for j in 0..3 {
                assert!((none.0[i][j] - if i == j { 1.0 } else { 0.0 }).abs() < 0.01, "{:?}", none.0);
            }
        }
        for tint in [-0.07f32, -0.1] {
            let grey = WhiteBalance::new(6500.0, tint).balanced([1.0, 1.0, 1.0]);
            eprintln!("tint {tint}: grey -> {grey:?}, r/g {:.4} b/g {:.4}", grey[0] / grey[1], grey[2] / grey[1]);
            assert!(grey[1] > grey[0] && grey[1] > grey[2], "{grey:?}");
        }
    }
}
