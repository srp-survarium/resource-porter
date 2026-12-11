//! 0.25c's atmosphere behind its scenes' marker: the sky with its sun-coloured
//! gradient, the haze that starts at the camera (on geometry and in the
//! clouds) and the clouds' lighting pass, each 0.25c's own program run in
//! place of 0.26g's on a scene whose `mie_fog_base_height` is the marker.
//!
//! The two builds' programs of these families declare the same inputs,
//! outputs, textures, samplers and constant buffers, and their executables
//! fill the constants the same way but for one row: `set_static_frame_parameters`
//! (0.26g 0x149EC0, 0.25c 0xFA70F) writes `atmosphere_parameters3` as
//! 0.25c (mie_far, 1 / height_falloff, 0, 0) and 0.26g (mie_near, mie_far,
//! 1 / falloff_height, base_height). So 0.25c's body reads that row's x and y
//! at 0.26g's y and z; everything else is bound as it is. The environment
//! settings behind those slots are renamed by the map's port
//! (resource-porter `near_build`, `environment_renames`).
use super::{assemble, bytes, checksum, chunks, instructions, u32_at, words};
use anyhow::{Context, Result, bail, ensure};

/// The families whose 0.25c program a marked scene draws, by prefix: the sky,
/// the haze, the clouds, and the forward programs of this pack (water, the
/// lit particles' vertex fog) whose fog is 0.25c's own; of these last two only
/// the programs that read the fog (`reads_fog`).
pub const FAMILIES: [&str; 6] = [
    "shaders/sm_4_0/atmosphere.ps/",
    "shaders/sm_4_0/atmospheric_scattering_on_geometry_temporary.ps/",
    "shaders/sm_4_0/atmosphere_clouds.ps/",
    "shaders/sm_4_0/atmosphere_clouds_lighting.ps/",
    "shaders/sm_4_0/forward_water.ps/",
    "shaders/sm_4_0/vertex_base_offscreen_particle_lighting.vs/",
];

/// Whether 0.26g's program reads the fog row (`atmosphere_parameters3` used).
pub fn reads_fog(target: &[u8]) -> Result<bool> {
    let (_, code) = code(target)?;
    let items = chunks(code)?;
    let data = chunk(&items, b"RDEF")?;
    let r = rdef(data)?;
    for (buffer, name, _, _, flags) in &r.variables {
        if buffer == "static_globals" && name == "atmosphere_parameters3" {
            return Ok(u32_at(data, *flags)? & 2 != 0);
        }
    }
    Ok(false)
}

/// The static-globals row 0.25c's `set_static_frame_parameters` writes
/// otherwise, and where 0.26g has each of its components (x and y only:
/// 0.25c's z and w are 0 and none of its programs reads them).
const PARAMETERS3_ROW: u32 = 18;
const PARAMETERS3_COMPONENTS: [Option<u32>; 4] = [Some(1), Some(2), None, None];
/// The constant buffer of the static globals in these families.
const STATIC_GLOBALS: u32 = 1;

fn code(blob: &[u8]) -> Result<(usize, &[u8])> {
    let offset = 4 + u32_at(blob, 0)? as usize * 264;
    let code = blob.get(offset..).context("truncated shader header")?;
    ensure!(checksum(code)? == code[4..20], "DXBC checksum mismatch");
    Ok((offset, code))
}

fn chunk<'a>(items: &'a [([u8; 4], Vec<u8>)], tag: &[u8; 4]) -> Result<&'a [u8]> {
    Ok(&items.iter().find(|(t, _)| t == tag).with_context(|| format!("no {} chunk", String::from_utf8_lossy(tag)))?.1)
}

/// The body after the declarations (`dcl_temps` is the last of them in these
/// programs), and the declarations.
fn split(ops: &[Vec<u32>]) -> Result<(usize, u32)> {
    let at = ops.iter().position(|i| i[0] & 2047 == 104).context("no dcl_temps")?;
    Ok((at, ops[at][1]))
}

/// 0.25c's instruction with its `atmosphere_parameters3` operands read where
/// 0.26g keeps the same values. Returns how many operands moved.
fn rebind(ins: &[u32]) -> Result<(Vec<u32>, usize)> {
    rebind_reading(ins, &mut Vec::new())
}

/// `rebind`, also noting each constant read: (buffer, row, the highest
/// component read), as 0.26g's slots have it.
fn rebind_reading(ins: &[u32], reads: &mut Vec<(u32, u32, u32)>) -> Result<(Vec<u32>, usize)> {
    let mut out = vec![ins[0]];
    let mut at = 1;
    // extended opcode tokens
    let mut extended = ins[0] & 0x8000_0000 != 0;
    while extended {
        let t = *ins.get(at).context("truncated extended opcode")?;
        out.push(t);
        at += 1;
        extended = t & 0x8000_0000 != 0;
    }
    let mut moved = 0;
    while at < ins.len() {
        let mut token = ins[at];
        at += 1;
        let mut ext = Vec::new();
        let mut more = token & 0x8000_0000 != 0;
        while more {
            let t = *ins.get(at).context("truncated extended operand")?;
            ext.push(t);
            at += 1;
            more = t & 0x8000_0000 != 0;
        }
        let kind = (token >> 12) & 255;
        let dims = ((token >> 20) & 3) as usize;
        if kind == 4 || kind == 5 {
            ensure!(dims == 0, "an immediate with indices");
            let n = match token & 3 { 1 => 1, 2 => 4, _ => 0 } * if kind == 5 { 2 } else { 1 };
            out.push(token);
            out.extend(&ext);
            out.extend(ins.get(at..at + n).context("truncated immediate")?);
            at += n;
            continue;
        }
        for d in 0..dims {
            ensure!((token >> (22 + 3 * d)) & 7 == 0, "an operand index that is not an immediate");
        }
        let indices = ins.get(at..at + dims).context("truncated operand indices")?.to_vec();
        at += dims;
        if kind == 8 && indices == [STATIC_GLOBALS, PARAMETERS3_ROW] {
            ensure!(token & 3 == 2, "atmosphere_parameters3 read as other than four components");
            let map = |c: u32| PARAMETERS3_COMPONENTS[c as usize].with_context(|| format!("0.25c reads atmosphere_parameters3's component {c}"));
            match (token >> 2) & 3 {
                // select one
                2 => {
                    let c = map((token >> 4) & 3)?;
                    token = (token & !(3 << 4)) | c << 4;
                }
                // swizzle
                1 => {
                    let mut swizzle = 0;
                    for i in 0..4 {
                        swizzle |= map((token >> (4 + 2 * i)) & 3)? << (2 * i);
                    }
                    token = (token & !(0xff << 4)) | swizzle << 4;
                }
                _ => bail!("atmosphere_parameters3 read through a mask"),
            }
            moved += 1;
        }
        if kind == 8 && dims == 2 {
            let highest = match ((token >> 2) & 3, token & 3) {
                (_, c) if c != 2 => 3,
                (2, _) => (token >> 4) & 3,
                (1, _) => (0..4).map(|i| (token >> (4 + 2 * i)) & 3).max().unwrap_or(3),
                _ => 3,
            };
            reads.push((indices[0], indices[1], highest));
        }
        out.push(token);
        out.extend(ext);
        out.extend(indices);
    }
    Ok((out, moved))
}

struct Rdef {
    /// (buffer name, variable name, start, size, flags offset in the chunk)
    variables: Vec<(String, String, u32, u32, usize)>,
    /// (name, type, bind point, count)
    bindings: Vec<(String, u32, u32, u32)>,
}

fn rdef(data: &[u8]) -> Result<Rdef> {
    let string = |at: usize| -> Result<String> {
        let tail = data.get(at..).context("reflection string")?;
        let len = tail.iter().position(|b| *b == 0).context("unterminated reflection string")?;
        Ok(std::str::from_utf8(&tail[..len])?.to_owned())
    };
    let (buffers, buffers_at) = (u32_at(data, 0)? as usize, u32_at(data, 4)? as usize);
    let (bound, bound_at) = (u32_at(data, 8)? as usize, u32_at(data, 12)? as usize);
    let mut variables = Vec::new();
    for i in 0..buffers {
        let at = buffers_at + i * 24;
        let name = string(u32_at(data, at)? as usize)?;
        let (count, vars_at) = (u32_at(data, at + 4)? as usize, u32_at(data, at + 8)? as usize);
        for j in 0..count {
            let v = vars_at + j * 24;
            variables.push((name.clone(), string(u32_at(data, v)? as usize)?, u32_at(data, v + 4)?, u32_at(data, v + 8)?, v + 12));
        }
    }
    let mut bindings = Vec::new();
    for i in 0..bound {
        let at = bound_at + i * 32;
        bindings.push((string(u32_at(data, at)? as usize)?, u32_at(data, at + 4)?, u32_at(data, at + 20)?, u32_at(data, at + 24)?));
    }
    Ok(Rdef { variables, bindings })
}

/// `target` (0.26g's program, or one an earlier adapter already changed) with
/// `donor` (0.25c's program of the same family and key) run first on a scene
/// whose marker (`mie_fog_base_height`, static globals row 18 .w) is one of
/// `markers`. The native body, its declarations and every unmarked scene stay
/// as they are.
pub fn build(donor: &[u8], target: &[u8], markers: &[f32]) -> Result<Vec<u8>> {
    ensure!(!markers.is_empty(), "no 0.25c markers");
    let mut seen = std::collections::BTreeSet::new();
    for m in markers {
        ensure!(m.is_finite() && m.fract() == 0.0 && seen.insert(m.to_bits()), "invalid or duplicate 0.25c marker");
    }
    let (_, donor_code) = code(donor)?;
    let (offset, native) = code(target)?;
    let original = chunks(donor_code)?;
    let mut entries = chunks(native)?;
    for tag in [b"ISGN", b"OSGN"] {
        ensure!(chunk(&original, tag)? == chunk(&entries, tag)?, "the two builds' {} differ", String::from_utf8_lossy(tag));
    }
    let donor_ops = instructions(&words(chunk(&original, b"SHDR")?)?)?;
    let index = entries.iter().position(|(t, _)| t == b"SHDR").context("no SHDR")?;
    let native_words = words(&entries[index].1)?;
    let native_ops = instructions(&native_words)?;
    let (donor_temps_at, donor_temps) = split(&donor_ops)?;
    let (native_temps_at, native_temps) = split(&native_ops)?;
    // The same declarations: inputs, outputs, buffers and their sizes, textures, samplers.
    ensure!(donor_ops[..donor_temps_at] == native_ops[..native_temps_at], "the two builds' declarations differ");
    ensure!(native_words[0] == words(chunk(&original, b"SHDR")?)?[0], "the two builds' shader models differ");
    let mut moved = 0;
    let mut body = Vec::new();
    let mut reads = Vec::new();
    for ins in &donor_ops[donor_temps_at + 1..] {
        let (fixed, n) = rebind_reading(ins, &mut reads)?;
        moved += n;
        body.push(fixed);
    }
    ensure!(body.last() == Some(&vec![0x0100_003e]), "0.25c's body does not end in ret");
    let temps = donor_temps.max(native_temps);
    let mut updated = native_words[..2].to_vec();
    for (i, ins) in native_ops[..=native_temps_at].iter().enumerate() {
        if i == native_temps_at {
            updated.extend([ins[0], temps]);
        } else {
            updated.extend(ins);
        }
    }
    for marker in markers {
        // eq r0.w, cb1[18].w, l(marker); if_nz r0.w; <0.25c's body, ending in ret>; endif
        updated.extend([0x0800_0018, 0x0010_0082, 0, 0x0020_803a, STATIC_GLOBALS, PARAMETERS3_ROW, 0x0000_4001, marker.to_bits()]);
        updated.extend([0x0304_001f, 0x0010_003a, 0]);
        updated.extend(body.iter().flatten());
        updated.push(0x0100_0015);
    }
    let native_at = updated.len();
    updated.extend(native_ops[native_temps_at + 1..].iter().flatten());
    updated[1] = updated.len() as u32;
    instructions(&updated)?;
    ensure!(updated[native_at..] == native_ops[native_temps_at + 1..].concat()[..], "native body changed");
    entries[index].1 = bytes(&updated);

    // Reflection: what 0.25c's body reads is bound (the engine fills a
    // constant a program marks used), and the marker's row with it.
    let donor_rdef = rdef(chunk(&original, b"RDEF")?)?;
    let at = entries.iter().position(|(t, _)| t == b"RDEF").context("no RDEF")?;
    let native_rdef = rdef(&entries[at].1)?;
    ensure!(donor_rdef.bindings == native_rdef.bindings, "the two builds bind other textures, samplers or buffers");
    let rdef_data = &mut entries[at].1;
    // A buffer's register number is its order among the bound buffers.
    let register = |buffer: &str| -> Option<u32> {
        // D3D_SIT_CBUFFER is 0; its bind point is the buffer's register.
        native_rdef.bindings.iter().find(|(name, kind, _, _)| *kind == 0 && name == buffer).map(|(_, _, point, _)| *point)
    };
    let mut mark = |buffer: &str, start: u32, size: u32| -> Result<()> {
        let (_, name, _, native_size, flags) = native_rdef
            .variables
            .iter()
            .find(|(b, _, s, _, _)| b == buffer && *s == start)
            .with_context(|| format!("0.26g's {buffer} has no constant at {start}"))?;
        // What 0.25c's body reads of it must be within 0.26g's constant (0.25c's
        // s_eye_ray_corner is a float4, 0.26g's a float3; 0.25c reads its xyz).
        let cb = register(buffer).with_context(|| format!("{buffer} is not bound"))?;
        let needed = reads
            .iter()
            .filter(|(b, row, _)| *b == cb && row * 16 + 16 > start && row * 16 < start + size)
            .map(|(_, row, c)| row * 16 + (c + 1) * 4 - start)
            .max()
            .unwrap_or(0);
        ensure!(needed <= *native_size, "0.25c reads {needed} bytes of {name}, 0.26g's has {native_size}");
        let f = u32_at(rdef_data, *flags)? | 2;
        rdef_data[*flags..*flags + 4].copy_from_slice(&f.to_le_bytes());
        Ok(())
    };
    for (buffer, _, start, size, flags) in &donor_rdef.variables {
        if u32_at(chunk(&original, b"RDEF")?, *flags)? & 2 != 0 {
            mark(buffer, *start, *size)?;
        }
    }
    mark("static_globals", PARAMETERS3_ROW * 16, 16)?;
    ensure!(moved == 0 || donor_rdef.variables.iter().any(|(b, n, _, _, _)| b == "static_globals" && n == "atmosphere_parameters3"), "0.25c reads a row it does not declare");
    let result = assemble(native, &entries)?;
    let mut blob = target[..offset].to_vec();
    blob.extend(result);
    Ok(blob)
}

/// How many of 0.25c's operands `build` reads at 0.26g's slots, for the
/// builder's report: (operands moved, instructions).
pub fn rebound(donor: &[u8]) -> Result<(usize, usize)> {
    let (_, donor_code) = code(donor)?;
    let ops = instructions(&words(chunk(&chunks(donor_code)?, b"SHDR")?)?)?;
    let (at, _) = split(&ops)?;
    let mut moved = 0;
    for ins in &ops[at + 1..] {
        moved += rebind(ins)?.1;
    }
    Ok((moved, ops.len() - at - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters3_components_move_to_026g_slots() {
        // mul r0.y, r0.y, cb1[18].y  (select one: y -> z)
        let ins = [0x0800_0038, 0x0010_0022, 0, 0x0010_001a, 0, 0x0020_801a, 1, 18];
        let (out, n) = rebind(&ins).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out[5], 0x0020_802a);
        // div r0.z, l(1,1,1,1), cb1[18].x  (x -> y)
        let ins = [0x0b00_000e, 0x0010_0042, 0, 0x0000_4002, 1, 1, 1, 1, 0x0020_800a, 1, 18];
        let (out, n) = rebind(&ins).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out[8], 0x0020_801a);
        // mul r1.w, -cb1[18].y, cb1[20].y  (extended operand: negate)
        let ins = [0x0900_0038, 0x0010_0082, 1, 0x8020_801a, 0x41, 1, 18, 0x0020_801a, 1, 20];
        let (out, n) = rebind(&ins).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out[3], 0x8020_802a);
        assert_eq!(out[7..], [0x0020_801a, 1, 20]);
    }

    #[test]
    fn a_component_0_25c_never_reads_stops() {
        let ins = [0x0800_0038, 0x0010_0022, 0, 0x0010_001a, 0, 0x0020_802a, 1, 18];
        assert!(rebind(&ins).is_err());
    }
}
