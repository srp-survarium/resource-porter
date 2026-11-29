// SPDX-License-Identifier: GPL-3.0-or-later
//! 0.69d's eye adaptation for a scene with an exposure profile: the exposure moves toward
//! the view's own as 0.69d's does, where 0.26g's adapted luminance moves by its own rule.
//!
//! 0.26g (`stage_postprocess::compute_per_pixel_eye_adaptated_luminance`, 0x1B1400 of the
//! 0.26g exe) draws `eye_adaptation.ps`, `L = max(lerp(L_prev, L_cur, f), 0)` on the metered
//! luminance, with `f = dt / eye_adaptation_speed` (dt clamped to 1/30 s, 0x1B142D..0x1B147F)
//! and the tone block clamping `L` to the profile's range after it. Every 0.69d port's
//! environment has `eye_adaptation_speed` 1, so `f` is the frame's time. 0.69d (the retail
//! exe, 0x2005041A0..0x20050462A) keeps the exposure `E = 1 / (1.2 * 2^EV)` of the clamped
//! EV instead and moves it toward the view's by `1 - e^(-dt / T)` a frame, `T` the
//! environment's `eye_adaptation_time_light` where the view is brighter (the exposure
//! falls) and `eye_adaptation_time_darkness` where it is darker (Cologne v0.69: 0.2 s and
//! 1 s). Two differences follow:
//!
//! - 0.26g moves the luminance itself by equal steps of it, so a view going dark falls by a
//!   share of the bright light a frame: from Cologne's sunlit street (above the ceiling)
//!   into a room below its floor its exposure took 1.6 s to start changing and 5 to 6 s to
//!   come within two times of the room's; 0.69d's is there in about 0.7 s.
//! - 0.26g's adapted luminance has no range: after a room far darker than the floor it
//!   starts back from there.
//!
//! For a marked scene the program writes into x, after the native instructions, the mean
//! whose exposure 0.69d would have after this frame: with `p` and `c` the previous and the
//! metered mean clamped to the profile's range,
//!
//! ```text
//! e = 2^(-dt log2(e) / T)          T = light time where c > p, else darkness time
//! L = 1 / (e / p + (1 - e) / c)     the exposure 1 / L moved as 0.69d moves it
//! ```
//!
//! y and z (the frame's least and greatest luminance) and every other scene keep the
//! native arithmetic.
use super::tone_map::{MIN_KEY_MARKER, add_marker_buffer};
use super::{assemble, bytes, chunks, instructions, pinned_code, words};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;

pub const EYE_ADAPTATION_PATH: &str =
    "shaders/sm_4_0/eye_adaptation.ps/___________________________________________________________________";
const EYE_ADAPTATION_HASH: &str = "bba7948914bcc1645c40eb4d94674ea57ddad38fa3f8951a1d0000406af96235";

/// The mean metered at 0.69d's floor of the moment into r2.y, from the three means the
/// metering programs give in r0.xyz (`metering::pixel_floors`: at the floors of the range's
/// floor, middle and ceiling) and the last adapted mean `p` in r2.x. 0.69d meters a frame
/// pre-exposed with the last frame's exposure, which is `p`'s: its floor is that of `p`.
/// With `t = log2(p / floor) / log2(sqrt(ceiling / floor))` (0 to 2) the logarithm of the
/// mean is interpolated linearly in the logarithm of the floor between the two knots round
/// it (r3, r4 scratch):
///
/// ```text
/// log r4.x, r2.x
/// mad r4.x, r4.x, l(1 / h), l(-log2(floor) / h)       t; h = log2(sqrt(ceiling / floor))
/// mov_sat r4.y, r4.x                                  between the first two knots
/// add_sat r4.z, r4.x, l(-1)                           between the last two
/// log r3.xyz, r0.xyzx
/// add r3.w, r3.y, -r3.x
/// add r3.z, r3.z, -r3.y
/// mad r3.x, r4.y, r3.w, r3.x
/// mad r3.x, r4.z, r3.z, r3.x
/// exp r2.y, r3.x
/// ```
///
/// A fixed exposure (floor = ceiling) has one knot: `1 / h` is 0 there.
fn metered_at_floor(p: &AdaptationProfile) -> [Vec<u32>; 10] {
    let bits = |v: f32| v.to_bits();
    let h = 0.5 * (p.ceiling / p.floor).log2();
    let inv = if h > 0.0 { 1.0 / h } else { 0.0 };
    [
        vec![0x0500002f, 0x00100012, 4, 0x0010000a, 2],
        vec![0x09000032, 0x00100012, 4, 0x0010000a, 4, 0x00004001, bits(inv), 0x00004001, bits(-p.floor.log2() * inv)],
        vec![0x05002036, 0x00100022, 4, 0x0010000a, 4],
        vec![0x07002000, 0x00100042, 4, 0x0010000a, 4, 0x00004001, bits(-1.0)],
        vec![0x0500002f, 0x00100072, 3, 0x00100246, 0],
        vec![0x08000000, 0x00100082, 3, 0x0010001a, 3, 0x8010000a, 0x41, 3],
        vec![0x08000000, 0x00100042, 3, 0x0010002a, 3, 0x8010001a, 0x41, 3],
        vec![0x09000032, 0x00100012, 3, 0x0010001a, 4, 0x0010003a, 3, 0x0010000a, 3],
        vec![0x09000032, 0x00100012, 3, 0x0010002a, 4, 0x0010002a, 3, 0x0010000a, 3],
        vec![0x05000019, 0x00100022, 2, 0x0010000a, 3],
    ]
}

/// A 0.69d scene's eye adaptation: its exposure profile's marker and range, and the
/// environment's two times (seconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptationProfile {
    pub marker: f32,
    pub floor: f32,
    pub ceiling: f32,
    /// `eye_adaptation_time_light`: toward a brighter view.
    pub light_time: f32,
    /// `eye_adaptation_time_darkness`: toward a darker view.
    pub dark_time: f32,
}

fn check(profiles: &[AdaptationProfile]) -> Result<()> {
    ensure!(!profiles.is_empty(), "no adaptation profiles");
    let mut seen = BTreeSet::new();
    for p in profiles {
        ensure!(
            p.marker.is_finite()
                && p.marker >= MIN_KEY_MARKER
                && p.marker.fract() == 0.0
                && seen.insert(p.marker.to_bits())
                && [p.floor, p.ceiling, p.light_time, p.dark_time].iter().all(|v| v.is_finite() && *v > 0.0)
                && p.floor <= p.ceiling,
            "invalid or duplicate adaptation profile"
        );
    }
    Ok(())
}

/// The native program, pinned instruction for instruction after its declarations:
///
/// ```text
/// sample r0.xyzw, v1.xyxx, t1.xyzw, s0       the metered luminance
/// sample r1.xyzw, v1.xyxx, t0.xyzw, s0       the previous adapted one
/// add r0.xyz, r0.xyzx, -r1.xyzx
/// mad r0.xyz, r0.xyzx, cb0[0].xxxx, r1.xyzx  adaptation_factor
/// max o0.xyz, r0.xyzx, l(0, 0, 0, 0)
/// mov o0.w, l(1)
/// ret
/// ```
const NATIVE_BODY: [&[u32]; 7] = [
    &[0x09000045, 0x001000f2, 0, 0x00101046, 1, 0x00107e46, 1, 0x00106000, 0],
    &[0x09000045, 0x001000f2, 1, 0x00101046, 1, 0x00107e46, 0, 0x00106000, 0],
    &[0x08000000, 0x00100072, 0, 0x00100246, 0, 0x80100246, 0x41, 1],
    &[0x0a000032, 0x00100072, 0, 0x00100246, 0, 0x00208006, 0, 0, 0x00100246, 1],
    &[0x0a000034, 0x00102072, 0, 0x00100246, 0, 0x00004002, 0, 0, 0, 0],
    &[0x05000036, 0x00102082, 0, 0x00004001, 0x3f800000],
    &[0x0100003e],
];

fn adapt(ops: &[Vec<u32>], slot: u32, profiles: &[AdaptationProfile]) -> Result<Vec<Vec<u32>>> {
    let n = ops.len();
    ensure!(n == 14, "the native eye adaptation program changed");
    // Declarations: its $Globals at b0, the sampler, the two textures, the input, the
    // output and two temporaries.
    ensure!(
        ops[0] == [0x04000059, 0x00208e46, 0, 1] && ops[6] == [0x02000068, 2],
        "the native eye adaptation declarations changed"
    );
    ensure!(
        ops[7..].iter().zip(NATIVE_BODY).all(|(op, native)| op.as_slice() == native),
        "the native eye adaptation program changed"
    );
    ensure!(slot != 0, "the marker buffer cannot take the program's own slot");
    let bits = |v: f32| v.to_bits();
    let mut out = ops[..6].to_vec();
    out.push(vec![0x04000059, 0x00208e46, slot, 19]); // static_globals
    out.push(vec![0x02000068, 5]);
    // The two samples; each profile's exposure into r3.x while r0 and r1 still hold them.
    out.extend_from_slice(&ops[7..9]);
    for p in profiles {
        let rate = |t: f32| bits(-std::f32::consts::LOG2_E / t);
        out.extend([
            // eq r2.x, cbS[18].w, l(marker); if_nz r2.x
            vec![0x08000018, 0x00100012, 2, 0x0020803a, slot, 18, 0x00004001, bits(p.marker)],
            vec![0x0304001f, 0x0010000a, 2],
            // p = clamp(previous, floor, ceiling) in r2.x
            vec![0x07000034, 0x00100012, 2, 0x0010000a, 1, 0x00004001, bits(p.floor)],
            vec![0x07000033, 0x00100012, 2, 0x0010000a, 2, 0x00004001, bits(p.ceiling)],
        ]);
        out.extend(metered_at_floor(p));
        out.extend([
            // c = clamp(the mean at 0.69d's floor, floor, ceiling) in r2.y
            vec![0x07000034, 0x00100022, 2, 0x0010001a, 2, 0x00004001, bits(p.floor)],
            vec![0x07000033, 0x00100022, 2, 0x0010001a, 2, 0x00004001, bits(p.ceiling)],
            // brighter: lt r2.z, p, c; the rate -log2(e) / T by it; times dt; e = 2^(.)
            vec![0x07000031, 0x00100042, 2, 0x0010000a, 2, 0x0010001a, 2],
            vec![0x09000037, 0x00100042, 2, 0x0010002a, 2, 0x00004001, rate(p.light_time), 0x00004001, rate(p.dark_time)],
            vec![0x08000038, 0x00100042, 2, 0x0010002a, 2, 0x0020800a, 0, 0],
            vec![0x05000019, 0x00100042, 2, 0x0010002a, 2],
            // 1 / p and 1 / c in r2.xy
            vec![0x0a00000e, 0x00100032, 2, 0x00004002, bits(1.0), bits(1.0), bits(1.0), bits(1.0), 0x00100046, 2],
            // r3.x = e / p; r3.y = 1 - e; r3.x += (1 - e) / c; r3.x = 1 / r3.x
            vec![0x07000038, 0x00100012, 3, 0x0010000a, 2, 0x0010002a, 2],
            vec![0x09000032, 0x00100022, 3, 0x0010002a, 2, 0x00004001, bits(-1.0), 0x00004001, bits(1.0)],
            vec![0x09000032, 0x00100012, 3, 0x0010001a, 2, 0x0010001a, 3, 0x0010000a, 3],
            vec![0x0700000e, 0x00100012, 3, 0x00004001, bits(1.0), 0x0010000a, 3],
            vec![0x01000015],
        ]);
    }
    // The native arithmetic (r0 and r1 only), then x for each profile.
    out.extend_from_slice(&ops[9..n - 1]);
    for p in profiles {
        out.extend([
            vec![0x08000018, 0x00100012, 2, 0x0020803a, slot, 18, 0x00004001, bits(p.marker)],
            vec![0x0304001f, 0x0010000a, 2],
            vec![0x05000036, 0x00102012, 0, 0x0010000a, 3],
            vec![0x01000015],
        ]);
    }
    out.push(ops[n - 1].clone());
    Ok(out)
}

/// The native `eye_adaptation.ps` moving each adaptation profile's scene's exposure as
/// 0.69d moves it.
pub fn build_eye_adaptation(target: &[u8], profiles: &[AdaptationProfile]) -> Result<Vec<u8>> {
    check(profiles)?;
    let (offset, native) = pinned_code(target, EYE_ADAPTATION_HASH)?;
    let mut entries = chunks(native)?;
    let reflection = entries
        .iter_mut()
        .find(|(t, _)| t == b"RDEF")
        .context("missing eye adaptation reflection")?;
    let (with_marker, slot) = add_marker_buffer(&reflection.1)?;
    reflection.1 = with_marker;
    let program = entries
        .iter_mut()
        .find(|(t, _)| t == b"SHDR")
        .context("missing eye adaptation program")?;
    let native_words = words(&program.1)?;
    let mut updated = native_words[..2].to_vec();
    updated.extend(adapt(&instructions(&native_words)?, slot, profiles)?.iter().flatten());
    updated[1] = updated.len() as u32;
    instructions(&updated)?;
    program.1 = bytes(&updated);
    let mut output = target[..offset].to_vec();
    output.extend(assemble(native, &entries)?);
    Ok(output)
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;

    const COLOGNE: AdaptationProfile =
        AdaptationProfile { marker: 33008.0, floor: 0.001628, ceiling: 0.104167, light_time: 0.2, dark_time: 1.0 };

    /// The native program's instructions (`fxc /dumpbin` of the stock program).
    fn native() -> Vec<Vec<u32>> {
        let mut ops = vec![
            vec![0x04000059, 0x00208e46, 0, 1],
            vec![0x0300005a, 0x00106000, 0],
            vec![0x04001858, 0x00107000, 0, 0x00005555],
            vec![0x04001858, 0x00107000, 1, 0x00005555],
            vec![0x03001062, 0x00101032, 1],
            vec![0x03000065, 0x001020f2, 0],
            vec![0x02000068, 2],
        ];
        ops.extend(NATIVE_BODY.iter().map(|op| op.to_vec()));
        ops
    }

    /// What a program writes: the instructions these programs have, on four-component
    /// registers. `metered` and `previous` are what the two samples return (in that order),
    /// `factor` is cb0[0].x and `marker` cb[slot][18].w.
    fn run(ops: &[Vec<u32>], metered: [f32; 4], previous: [f32; 4], factor: f32, marker: f32) -> [f32; 4] {
        let mut temps = [[0f32; 4]; 5];
        let mut output = [f32::NAN; 4];
        let mut texels = [metered, previous].into_iter();
        let mut blocks: Vec<bool> = Vec::new();
        for op in ops {
            let code = op[0] & 2047;
            let live = blocks.iter().all(|taken| *taken);
            match code {
                88 | 89 | 90 | 98 | 101 | 104 => continue,
                21 => {
                    blocks.pop().unwrap();
                    continue;
                }
                _ if !live => {
                    if code == 31 {
                        blocks.push(false);
                    }
                    continue;
                }
                _ => {}
            }
            let mut at = 1;
            let mut operands = Vec::new();
            while at < op.len() {
                let token = op[at];
                let negate = token >> 31 != 0 && {
                    at += 1;
                    assert_eq!(op[at], 0x41, "only the negate modifier is used here");
                    true
                };
                let kind = (token >> 12) & 255;
                let dimension = ((token >> 20) & 3) as usize;
                let select: [usize; 4] = match (token & 3, (token >> 2) & 3) {
                    (2, 1) => std::array::from_fn(|i| ((token >> (4 + 2 * i)) & 3) as usize),
                    (2, 2) => [((token >> 4) & 3) as usize; 4],
                    _ => [0, 1, 2, 3],
                };
                let mask = (token >> 4) & 15;
                at += 1;
                let mut value: [f32; 4] = match kind {
                    0 => select.map(|c| temps[op[at] as usize][c]),
                    4 if token & 3 == 1 => [f32::from_bits(op[at]); 4],
                    4 => std::array::from_fn(|i| f32::from_bits(op[at + i])),
                    8 if op[at] == 0 => {
                        assert_eq!(op[at + 1], 0);
                        [factor; 4]
                    }
                    8 => {
                        assert_eq!((op[at + 1], select), (18, [3; 4]));
                        [marker; 4]
                    }
                    _ => [0.0; 4],
                };
                if negate {
                    value = value.map(|v| -v);
                }
                let register = op[at];
                at += if kind == 4 { if token & 3 == 1 { 1 } else { 4 } } else { dimension };
                operands.push((kind, register, mask, value));
            }
            let source = |i: usize| operands[i].3;
            let bits = |b: bool| f32::from_bits(if b { u32::MAX } else { 0 });
            let result: [f32; 4] = match code {
                0 => std::array::from_fn(|i| source(1)[i] + source(2)[i]),
                14 => std::array::from_fn(|i| source(1)[i] / source(2)[i]),
                24 => std::array::from_fn(|i| bits(source(1)[i] == source(2)[i])),
                25 => source(1).map(f32::exp2),
                31 => {
                    blocks.push(source(0)[0].to_bits() != 0);
                    continue;
                }
                47 => source(1).map(f32::log2),
                49 => std::array::from_fn(|i| bits(source(1)[i] < source(2)[i])),
                50 => std::array::from_fn(|i| source(1)[i] * source(2)[i] + source(3)[i]),
                51 => std::array::from_fn(|i| source(1)[i].min(source(2)[i])),
                52 => std::array::from_fn(|i| source(1)[i].max(source(2)[i])),
                54 => source(1),
                55 => std::array::from_fn(|i| if source(1)[i].to_bits() != 0 { source(2)[i] } else { source(3)[i] }),
                56 => std::array::from_fn(|i| source(1)[i] * source(2)[i]),
                62 => break,
                69 => texels.next().unwrap(),
                other => panic!("instruction {other} is not in these programs"),
            };
            // _sat
            let result = if op[0] & 0x2000 != 0 { result.map(|v| v.clamp(0.0, 1.0)) } else { result };
            let (kind, register, mask, _) = operands[0];
            let target = if kind == 2 { &mut output } else { &mut temps[register as usize] };
            for i in 0..4 {
                if mask & (1 << i) != 0 {
                    target[i] = result[i];
                }
            }
        }
        assert!(blocks.is_empty());
        output
    }

    #[test]
    fn profiles_and_programs_are_checked() {
        for bad in [
            vec![],
            vec![AdaptationProfile { marker: 60.0, ..COLOGNE }],
            vec![AdaptationProfile { light_time: 0.0, ..COLOGNE }],
            vec![AdaptationProfile { floor: 0.2, ..COLOGNE }],
            vec![COLOGNE; 2],
        ] {
            assert!(build_eye_adaptation(&[], &bad).is_err());
        }
        assert!(build_eye_adaptation(&[0; 400], &[COLOGNE]).is_err());
        let mut other = native();
        other[10][6] = 1;
        assert!(adapt(&other, 1, &[COLOGNE]).is_err());
        assert!(adapt(&native(), 0, &[COLOGNE]).is_err());
    }

    #[test]
    fn an_unmarked_scene_keeps_the_native_arithmetic() {
        let two = [COLOGNE, AdaptationProfile { marker: 33002.0, ..COLOGNE }];
        let native = native();
        for profiles in [&two[..1], &two[..]] {
            let adapted = adapt(&native, 1, profiles).unwrap();
            assert_eq!(adapted[..6], native[..6]);
            assert_eq!(adapted[6], [0x04000059, 0x00208e46, 1, 19]);
            assert_eq!(adapted[7], [0x02000068, 5]);
            assert_eq!(adapted[8..10], native[7..9]);
            let tail = adapted.len() - 1 - 4 * profiles.len();
            assert_eq!(adapted[tail - 4..tail], native[9..13]);
            assert_eq!(adapted.last(), native.last());
            for (metered, previous) in [([0.3, 0.001, 2.0, 0.0], [0.01, 0.002, 1.0, 1.0]), ([0.0; 4], [5.0, 0.0, 0.0, 1.0])] {
                for factor in [0.0, 1.0 / 60.0, 1.0 / 30.0] {
                    let expected = run(&native, metered, previous, factor, 0.0).map(f32::to_bits);
                    for marker in [0.0, 60.0, -32198.0, 33003.0] {
                        assert_eq!(run(&adapted, metered, previous, factor, marker).map(f32::to_bits), expected);
                    }
                }
            }
        }
    }

    /// The exposure 0.69d has after `seconds` at `fps` going from a mean `from` to `to`
    /// (both clamped to the profile's range), as the mean it is the exposure of.
    fn retail(p: &AdaptationProfile, from: f32, to: f32, seconds: f32, fps: f32) -> f32 {
        let (mut e, target) = (1.0 / from.clamp(p.floor, p.ceiling), 1.0 / to.clamp(p.floor, p.ceiling));
        for _ in 0..(seconds * fps).round() as usize {
            let t = if target < e { p.light_time } else { p.dark_time };
            e += (target - e) * (1.0 - (-1.0 / fps / t).exp());
        }
        1.0 / e
    }

    fn adapted(ops: &[Vec<u32>], from: f32, to: f32, seconds: f32, fps: f32, marker: f32) -> f32 {
        let mut l = from;
        for _ in 0..(seconds * fps).round() as usize {
            l = run(ops, [to, to, to, 0.0], [l, 0.0, 0.0, 1.0], 1.0 / fps, marker)[0];
        }
        l
    }

    #[test]
    fn a_marked_scene_adapts_as_0_69d_does() {
        let native = native();
        let ops = adapt(&native, 1, &[COLOGNE]).unwrap();
        let p = COLOGNE;
        // y, z and w as the native program writes them.
        let (metered, previous) = ([0.05, 0.001, 2.0, 0.0], [0.002, 0.004, 1.0, 1.0]);
        let (marked, plain) = (run(&ops, metered, previous, 1.0 / 60.0, 33008.0), run(&native, metered, previous, 1.0 / 60.0, 33008.0));
        assert_eq!(marked.map(f32::to_bits)[1..], plain.map(f32::to_bits)[1..]);
        // A street above the ceiling into a room below the floor, and back, at 60 frames
        // a second: within 0.1 % of the retail exposure at every step of the way.
        for (from, to) in [(0.5, 0.0003), (0.0003, 0.5), (0.003, 0.05), (0.05, 0.003)] {
            for seconds in [0.1, 0.25, 0.5, 1.0, 2.0, 4.0] {
                let (ours, theirs) = (adapted(&ops, from, to, seconds, 60.0, 33008.0), retail(&p, from, to, seconds, 60.0));
                assert!((ours / theirs - 1.0).abs() < 1e-3, "{from} -> {to} at {seconds} s: {ours} for {theirs}");
            }
        }
        // Into the dark, 0.69d's exposure is within two times of the room's in under a second;
        // the native adapted luminance has not reached the ceiling after one.
        let room = p.floor;
        assert!(adapted(&ops, 0.5, 0.0003, 0.8, 60.0, 33008.0) < 2.0 * room);
        assert!(adapted(&native, 0.5, 0.0003, 1.0, 60.0, 33008.0) > p.ceiling);
        // Toward a brighter view the light time: a fifth of a second.
        let half_way = |seconds| adapted(&ops, 0.003, 0.03, seconds, 60.0, 33008.0);
        assert!(half_way(0.2) > 0.006 && half_way(0.2) < 0.008);
        // Settled, it is the metered mean within the range, and the range's end outside it.
        for (to, settled) in [(0.01, 0.01), (0.0001, p.floor), (3.0, p.ceiling)] {
            assert!((adapted(&ops, 0.02, to, 20.0, 60.0, 33008.0) / settled - 1.0).abs() < 1e-4, "{to}");
        }
    }

    /// The metered mean at 0.69d's floor of the moment, as `metered_at_floor` computes it
    /// (the last adapted mean `p` and the three means of the metering programs), settled.
    fn settled_at_floor(ops: &[Vec<u32>], metered: [f32; 3], p: f32) -> f32 {
        // A settled step: dt 0 leaves the exposure where it was, so feed a long step
        // instead and read the clamped target back.
        run(ops, [metered[0], metered[1], metered[2], 0.0], [p, 0.0, 0.0, 1.0], 1000.0, 33008.0)[0]
    }

    #[test]
    fn the_metered_mean_is_taken_at_the_floor_of_the_last_exposure() {
        let ops = adapt(&native(), 1, &[COLOGNE]).unwrap();
        let p = COLOGNE;
        let mid = (p.floor * p.ceiling).sqrt();
        // Three means a decade apart (the darkest points at the three floors): at an
        // exposure at the range's floor, middle and ceiling the mean is that knot's.
        let metered = [0.002, 0.02, 0.09];
        for (last, want) in [(p.floor, metered[0]), (mid, metered[1]), (p.ceiling, metered[2])] {
            let got = settled_at_floor(&ops, metered, last);
            assert!((got / want - 1.0).abs() < 1e-4, "{last}: {got} for {want}");
        }
        // Between knots, linear in the logarithms: a quarter of the way up the range is
        // half way between the first two knots.
        let quarter = p.floor * (p.ceiling / p.floor).powf(0.25);
        let got = settled_at_floor(&ops, metered, quarter);
        assert!((got / (metered[0] * metered[1]).sqrt() - 1.0).abs() < 1e-4, "{got}");
        // Outside the range the exposure is the range's end, and so is the floor.
        assert!((settled_at_floor(&ops, metered, 1e-6) / metered[0] - 1.0).abs() < 1e-4);
        assert!((settled_at_floor(&ops, metered, 5.0) / metered[2].min(p.ceiling) - 1.0).abs() < 1e-4);
        // A fixed exposure (floor = ceiling) has one knot.
        let fixed = AdaptationProfile { marker: 33100.0, floor: 0.104167, ceiling: 0.104167, light_time: 0.1, dark_time: 1.0 };
        let ops = adapt(&native(), 1, &[fixed]).unwrap();
        let got = run(&ops, [0.05, 0.06, 0.07, 0.0], [0.104167, 0.0, 0.0, 1.0], 1000.0, 33100.0)[0];
        assert!((got / 0.104167 - 1.0).abs() < 1e-4 && got.is_finite());
    }
}
