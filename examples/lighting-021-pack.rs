//! Shared original atmosphere, lighting and tone arithmetic, using the existing
//! fingerprinted shader adapters. No geometry, objects or local light edits.
//! lighting-021-pack MANIFEST DONOR_DB STOCK_DB OUT [--donor-025c DB_025C] [LIVE_PATCH ...]
use std::{collections::BTreeSet, fs, path::PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use vostok_resource_porter::content_pack::{Operation, PackManifest, TARGET_BUILD, sha256_hex};
use vostok_resource_porter::survarium_026::check_hash;
use vostok_resource_porter::weather_fog_021 as shaders;
use vostok_resource_porter::{BinaryConfig, ConfigValue, ResourceDb};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    version: String,
    donor_sha256: String,
    target_sha256: String,
    profiles: Vec<Profile>,
    /// Scenes drawn with the native tone curve at their own build's exposure key
    /// (London: 0.31a2's 6.0), one marker per weather.
    #[serde(default)]
    key_profiles: Vec<KeyProfileSpec>,
    /// Scenes whose exposure follows the view as 0.69d's does (`ExposureProfile`): each
    /// 0.69d map's day, with the range and key resource-porter's 0.69d map builder prints
    /// for it. Every 0.69d scene has one: its markers are also the scenes whose ambient
    /// lights draw 0.69d's facing term (`shaders::build_ambient_wrap`).
    #[serde(default)]
    exposure_profiles: Vec<ExposureProfileSpec>,
    /// Scenes whose rain darkens what it does not reach by their own factor (London's rain:
    /// 0.31a2's rain_shadow_diffuse_multiplier 0.7 for 0.26g's fixed 0.85).
    #[serde(default)]
    shelter_profiles: Vec<ShelterProfileSpec>,
    /// 0.25c's atmosphere (`shaders::twin_025c`): its scenes' marker and its
    /// resources.db (`--donor-025c`).
    #[serde(default)]
    v025c: Option<V025c>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct V025c {
    donor_sha256: String,
    /// The `mie_fog_base_height` every 0.25c scene carries.
    markers: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShelterProfileSpec {
    name: String,
    marker: f32,
    rain_shadow_diffuse_multiplier: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyProfileSpec {
    name: String,
    key: f32,
    /// Each weather's `mie_fog_base_height` marker as its projects carry it.
    markers: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExposureProfileSpec {
    name: String,
    /// The scene's `mie_fog_base_height` marker as its projects carry it.
    marker: f32,
    floor: f32,
    ceiling: f32,
    key: f32,
    /// 0.69d's sky over 0.26g's under the port's sun (`shaders::SkyScale`), as the 0.69d map
    /// builder prints it; 1 when absent.
    #[serde(default = "one")]
    sky: f32,
    /// 0.69d's environment `vignette_intensity` (`shaders::ExposureProfile::vignette` is 10x
    /// it); 0 or absent draws none.
    #[serde(default)]
    vignette_intensity: f32,
    /// 0.69d's environment `eye_adaptation_time_light` and `eye_adaptation_time_darkness`
    /// (seconds): how fast its exposure follows a brighter and a darker view
    /// (`shaders::build_eye_adaptation`).
    eye_adaptation_time_light: f32,
    eye_adaptation_time_darkness: f32,
}

fn one() -> f32 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    project: String,
    marker: f32,
}

fn main() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    ensure!(
        args.len() >= 4,
        "MANIFEST DONOR_DB STOCK_DB OUT [LIVE_PATCH ...]"
    );
    let manifest: Manifest = serde_json::from_slice(&fs::read(&args[0])?)?;
    check_hash(&args[1], &manifest.donor_sha256)?;
    check_hash(&args[2], &manifest.target_sha256)?;
    ensure!(!args[3].exists(), "output must be new");
    let mut donor = ResourceDb::open(&args[1])?;
    let mut rest = &args[4..];
    let mut donor_025c = None;
    if rest.first().is_some_and(|a| a == "--donor-025c") {
        let path = rest.get(1).context("--donor-025c needs its resources.db")?;
        let spec = manifest.v025c.as_ref().context("--donor-025c without the manifest's v025c")?;
        check_hash(path, &spec.donor_sha256)?;
        donor_025c = Some(ResourceDb::open(path)?);
        rest = &rest[2..];
    }
    ensure!(manifest.v025c.is_none() || donor_025c.is_some(), "the manifest's v025c needs --donor-025c");
    let mut layers = vec![args[2].clone()];
    layers.extend_from_slice(rest);
    let mut native = ResourceDb::open_layers(&layers)?;
    let mut profiles = Vec::new();
    let mut scattering = Vec::new();
    let mut markers = BTreeSet::new();
    let mut rain_markers = Vec::new();
    for spec in &manifest.profiles {
        ensure!(
            spec.marker.is_finite() && spec.marker < -32021.0 && spec.marker.fract() == 0.0,
            "invalid profile marker"
        );
        ensure!(
            markers.insert(spec.marker as i32),
            "duplicate profile marker"
        );
        if spec.project.contains("/rain/") {
            rain_markers.push(spec.marker);
        }
        let project = BinaryConfig::parse(&donor.read(&spec.project)?)?;
        let Some(ConfigValue::Indexed(objects)) = project.root.named("client_objects") else {
            anyhow::bail!("{} has no client objects", spec.project);
        };
        let mut environments = objects.iter().filter(|o| {
            o.named("game_object_type") == Some(&ConfigValue::String("environment".into()))
        });
        let environment = environments.next().context("missing environment")?;
        ensure!(environments.next().is_none(), "ambiguous environment");
        let properties = environment
            .named("properties")
            .context("missing properties")?;
        let Some(ConfigValue::Float4(rgb)) = properties.named("rayleigh_fog_color") else {
            anyhow::bail!("missing original Rayleigh colour");
        };
        let color = [rgb[0].powf(2.2), rgb[1].powf(2.2), rgb[2].powf(2.2)];
        ensure!(
            color.iter().all(|c| c.is_finite() && *c >= 0.0),
            "invalid fog colour"
        );
        profiles.push(shaders::Profile {
            marker: spec.marker,
            color,
        });
        let rayleigh_sun = match properties.named("atmosphere_rayleighSun_multiplier") {
            Some(ConfigValue::Float(v)) => *v,
            Some(ConfigValue::Integer(v)) => *v as f32,
            _ => anyhow::bail!("missing original Rayleigh sunlight multiplier"),
        };
        ensure!(
            rayleigh_sun.is_finite() && rayleigh_sun >= 0.0,
            "invalid Rayleigh gain"
        );
        scattering.push(shaders::ScatteringProfile {
            marker: spec.marker,
            rayleigh_sun,
        });
        println!(
            "{}: marker {}, original linear Rayleigh RGB {:?}",
            spec.project, spec.marker, color
        );
    }
    ensure!(!profiles.is_empty(), "no original profiles");
    let markers: Vec<f32> = profiles.iter().map(|p| p.marker).collect();
    let keys: Vec<shaders::KeyProfile> = manifest
        .key_profiles
        .iter()
        .flat_map(|p| {
            println!("{}: exposure key {}, markers {:?}", p.name, p.key, p.markers);
            p.markers.iter().map(|&marker| shaders::KeyProfile { marker, key: p.key })
        })
        .collect();
    let exposures: Vec<shaders::ExposureProfile> = manifest
        .exposure_profiles
        .iter()
        .map(|p| {
            println!("{}: marker {}, exposure follows the mean from {} to {}, key {}, vignette {}", p.name, p.marker, p.floor, p.ceiling, p.key, p.vignette_intensity);
            shaders::ExposureProfile { marker: p.marker, floor: p.floor, ceiling: p.ceiling, key: p.key, vignette: 10.0 * p.vignette_intensity }
        })
        .collect();
    let native_fog = native.read(shaders::PATH)?;
    let fog = shaders::build(&donor.read(shaders::PATH)?, &native_fog, &profiles)?;
    let mut converted = vec![(shaders::PATH.to_owned(), native_fog, fog)];
    let source_tone = donor.read(shaders::TONEMAP_SOURCE)?;
    let paths: Vec<String> = native
        .paths_with_prefix(shaders::TONEMAP_PREFIX)
        .map(str::to_owned)
        .collect();
    let tone_start = converted.len();
    for path in paths {
        let before = native.read(&path)?;
        if let Some(after) = shaders::build_tonemap_profiles(&source_tone, &before, &markers, &keys, &exposures)? {
            converted.push((path, before, after));
        }
    }
    // Four programs take every profile; with an exposure profile, the six of post-process
    // quality 0 and 1 take it too. The two depth-of-field programs stay native.
    ensure!(
        converted.len() - tone_start == if exposures.is_empty() { 4 } else { 10 },
        "unexpected tone-map variant count: {}",
        converted.len() - tone_start
    );
    // An exposure profile's scene is metered as 0.69d meters, by the weighted geometric mean
    // of the frame: the three programs of the luminance chain (one variant each).
    if !exposures.is_empty() {
        for (prefix, build) in [
            (
                shaders::LOG_METER_PREFIX,
                shaders::build_log_meter as fn(&[u8], &[shaders::ExposureProfile]) -> Result<Vec<u8>>,
            ),
            (shaders::SUM_METER_PREFIX, shaders::build_sum_meter),
            (shaders::MEAN_METER_PREFIX, shaders::build_mean_meter),
        ] {
            let paths: Vec<String> = native
                .paths_with_prefix(prefix)
                .filter(|p| native.is_file(p))
                .map(str::to_owned)
                .collect();
            ensure!(paths.len() == 1, "unexpected variant count for {prefix}");
            let before = native.read(&paths[0])?;
            let after = build(&before, &exposures).with_context(|| paths[0].clone())?;
            converted.push((paths[0].clone(), before, after));
        }
        // and its exposure follows the view as 0.69d's does (`eye_adaptation.ps`, one variant).
        let adaptation: Vec<shaders::AdaptationProfile> = manifest
            .exposure_profiles
            .iter()
            .map(|p| {
                println!("{}: eye adaptation {} s toward light, {} s toward darkness", p.name, p.eye_adaptation_time_light, p.eye_adaptation_time_darkness);
                shaders::AdaptationProfile {
                    marker: p.marker,
                    floor: p.floor,
                    ceiling: p.ceiling,
                    light_time: p.eye_adaptation_time_light,
                    dark_time: p.eye_adaptation_time_darkness,
                }
            })
            .collect();
        let before = native.read(shaders::EYE_ADAPTATION_PATH)?;
        let after = shaders::build_eye_adaptation(&before, &adaptation).context(shaders::EYE_ADAPTATION_PATH)?;
        converted.push((shaders::EYE_ADAPTATION_PATH.to_owned(), before, after));
    }
    // An exposure profile's scene is a 0.69d scene: its ambient lights converted with
    // dot_normal draw 0.69d's facing term (the 8 dot_normal variants of ambient_light.ps,
    // for the lights whose attenuation_power carries it: `ambient_facing`).
    let facing_markers: Vec<f32> = manifest.exposure_profiles.iter().map(|p| p.marker).collect();
    if !facing_markers.is_empty() {
        println!("0.69d ambient light facing on markers {facing_markers:?}");
        for (variant, _, _) in shaders::DOT_NORMAL_VARIANTS {
            let path = format!("{}{variant}", shaders::AMBIENT_LIGHT_PREFIX);
            let before = native.read(&path)?;
            let after = shaders::build_ambient_wrap(&before, variant, &facing_markers).with_context(|| path.clone())?;
            converted.push((path, before, after));
        }
    }
    let sky = native.read(shaders::SKY_PATH)?;
    let sky_scales: Vec<shaders::SkyScale> = manifest
        .exposure_profiles
        .iter()
        .map(|p| shaders::SkyScale { marker: p.marker, sky: p.sky })
        .collect();
    converted.push((
        shaders::SKY_PATH.into(),
        sky.clone(),
        shaders::scale_sky(
            &shaders::build_sky(&donor.read(shaders::SKY_PATH)?, &sky, &markers)?,
            &sky_scales,
        )?,
    ));
    let before = native.read(shaders::SCATTERING_PATH)?;
    let after = shaders::build_scattering(
        &donor.read(shaders::SCATTERING_PATH)?,
        &before,
        &sky,
        &scattering,
    )?;
    converted.push((shaders::SCATTERING_PATH.into(), before, after));
    let before = native.read(shaders::AO_PATH)?;
    let after =
        shaders::build_ambient_occlusion(&donor.read(shaders::AO_SOURCE)?, &before, &markers)?;
    converted.push((shaders::AO_PATH.into(), before, after));
    for quality in 0..4 {
        let path = shaders::god_rays_path(quality);
        let before = native.read(&path)?;
        let after =
            shaders::build_god_rays_falloff(&donor.read(&path)?, &before, quality, &markers)?;
        converted.push((path, before, after));
    }
    let paths: Vec<String> = native
        .paths_with_prefix(shaders::CLOUD_PREFIX)
        .filter(|p| native.is_file(p))
        .map(str::to_owned)
        .collect();
    ensure!(paths.len() == 8, "unexpected cloud variant count");
    for path in paths {
        let variant = path
            .strip_prefix(shaders::CLOUD_PREFIX)
            .context("cloud prefix")?;
        ensure!(
            variant.len() == 67 && matches!(variant.as_bytes()[31], b'0' | b'1'),
            "cloud key changed"
        );
        let lit = variant.as_bytes()[31] == b'1';
        let before = native.read(&path)?;
        let after = shaders::build_cloud(
            &donor.read(&shaders::cloud_source_path(lit))?,
            &before,
            &markers,
            lit,
        )?;
        converted.push((path, before, after));
    }
    let source = donor.read(shaders::COMPOSITION_SOURCE)?;
    let sun = donor.read(shaders::SUN_COMPOSITION_SOURCE)?;
    let template = native.read(shaders::COMPOSITION_TEMPLATE)?;
    let paths: Vec<String> = native
        .paths_with_prefix(shaders::COMPOSITION_PREFIX)
        .filter(|p| native.is_file(p))
        .map(str::to_owned)
        .collect();
    ensure!(paths.len() == 64, "unexpected composition variant count");
    let start = converted.len();
    for path in paths {
        let before = native.read(&path)?;
        if let Some(after) =
            shaders::build_composition(&source, &sun, &before, &template, &rain_markers, &markers)?
        {
            converted.push((path, before, after));
        }
    }
    ensure!(
        converted.len() - start == 4,
        "unexpected compatible sun variant count"
    );
    let shelters: Vec<shaders::ShelterProfile> = manifest
        .shelter_profiles
        .iter()
        .map(|p| {
            println!("{}: rain shelter {} on marker {}", p.name, p.rain_shadow_diffuse_multiplier, p.marker);
            shaders::ShelterProfile { marker: p.marker, factor: p.rain_shadow_diffuse_multiplier }
        })
        .collect();
    if !shelters.is_empty() {
        for (path, _, after) in &mut converted[start..] {
            *after = shaders::build_shelter(after, &shelters).with_context(|| path.clone())?;
        }
    }
    for (prefix, source_path, template_path, expected, compatible, build) in [
        (
            shaders::PARTICLE_PREFIX,
            shaders::PARTICLE_SOURCE,
            shaders::PARTICLE_TEMPLATE,
            480,
            24,
            shaders::build_particle
                as fn(&[u8], &[u8], &[u8], &[shaders::Profile]) -> Result<Option<Vec<u8>>>,
        ),
        (
            shaders::WATER_PREFIX,
            shaders::WATER_SOURCE,
            shaders::WATER_TEMPLATE,
            120,
            8,
            shaders::build_water,
        ),
    ] {
        let source = donor.read(source_path)?;
        let template = native.read(template_path)?;
        let paths: Vec<String> = native
            .paths_with_prefix(prefix)
            .filter(|p| native.is_file(p))
            .map(str::to_owned)
            .collect();
        ensure!(
            paths.len() == expected,
            "unexpected variant count for {prefix}"
        );
        let start = converted.len();
        for path in paths {
            let before = native.read(&path)?;
            if let Some(after) = build(&source, &before, &template, &profiles)? {
                converted.push((path, before, after));
            }
        }
        ensure!(
            converted.len() - start == compatible,
            "unexpected compatible variant count for {prefix}"
        );
        if prefix == shaders::PARTICLE_PREFIX {
            // The family's other fogged programs: the same fog found by what it
            // computes, in whatever registers; the 24 above keep their bytes.
            use shaders::forward_glass::VertexFog;
            let pinned = [
                native.read(VertexFog::NATIVE[0])?,
                native.read(VertexFog::NATIVE[1])?,
            ];
            let mut fog = VertexFog::new(&donor.read(VertexFog::ORIGINAL)?, [&pinned[0], &pinned[1]])?;
            let done: std::collections::BTreeSet<String> =
                converted[start..].iter().map(|(path, _, _)| path.clone()).collect();
            let paths: Vec<String> = native
                .paths_with_prefix(prefix)
                .filter(|p| native.is_file(p) && !done.contains(*p))
                .map(str::to_owned)
                .collect();
            // Both adaptations of the 24 agree byte for byte.
            for (path, before, after) in &converted[start..] {
                ensure!(
                    fog.build(before, &profiles)?.as_ref() == Some(after),
                    "the two particle fog adaptations differ for {path}"
                );
            }
            let more = converted.len();
            for path in paths {
                let before = native.read(&path)?;
                if let Some(after) = fog.build(&before, &profiles)? {
                    converted.push((path, before, after));
                }
            }
            ensure!(
                converted.len() - more == 40,
                "unexpected count of other fogged particle programs: {}",
                converted.len() - more
            );
        }
    }
    let pairs = shaders::local_light_pairs()?;
    ensure!(pairs.len() == 32, "unexpected local-light variant count");
    for (source_path, path) in pairs {
        let before = native.read(path)?;
        let after = shaders::build_local_light(path, &donor.read(source_path)?, &before, &markers)?;
        converted.push((path.into(), before, after));
    }
    if let (Some(spec), Some(db)) = (&manifest.v025c, donor_025c.as_mut()) {
        // After the 0.21 branches: a 0.25c scene's program is 0.25c's, ahead of them.
        let mut twins = 0;
        let mut skipped = 0;
        for prefix in shaders::twin_025c::FAMILIES {
            let paths: Vec<String> = native.paths_with_prefix(prefix).filter(|p| native.is_file(p)).map(str::to_owned).collect();
            ensure!(!paths.is_empty(), "no native programs of {prefix}");
            for path in paths {
                ensure!(db.is_file(&path), "0.25c has no {path}");
                let native_now = match converted.iter().find(|(p, _, _)| *p == path) {
                    Some((_, _, after)) => after.clone(),
                    None => native.read(&path)?,
                };
                if (prefix.contains("forward_water") || prefix.contains("particle")) && !shaders::twin_025c::reads_fog(&native_now)? {
                    continue;
                }
                let source = db.read(&path)?;
                let forward = prefix.contains("forward_water") || prefix.contains("particle");
                let (moved, count) = match shaders::twin_025c::rebound(&source) {
                    Err(e) if forward => {
                        println!("0.25c {path}: left 0.26g's ({e})");
                        skipped += 1;
                        continue;
                    }
                    other => other?,
                };
                // A forward program 0.25c built over other material constants (water's foam, ...) keeps
                // 0.26g's fog, with 0.25c's values; the atmosphere's own programs must all be twinned.
                let twin = match shaders::twin_025c::build(&source, &native_now, &spec.markers) {
                    Err(e) if forward => {
                        println!("0.25c {path}: left 0.26g's ({e})");
                        skipped += 1;
                        continue;
                    }
                    other => other.with_context(|| path.clone())?,
                };
                match converted.iter_mut().find(|(p, _, _)| *p == path) {
                    Some((_, _, after)) => *after = twin,
                    None => converted.push((path.clone(), native.read(&path)?, twin)),
                }
                println!("0.25c {path}: {count} instructions, {moved} read at 0.26g's atmosphere_parameters3 slots");
                twins += 1;
            }
        }
        println!("0.25c atmosphere on markers {:?}: {twins} programs, {skipped} forward programs left 0.26g's", spec.markers);
    }
    let mut operations = Vec::new();
    for (path, before, after) in converted {
        let file = args[3].join("files").join(&path);
        fs::create_dir_all(file.parent().context("file without parent")?)?;
        fs::write(file, &after)?;
        println!("{path}: {} -> {}", sha256_hex(&before), sha256_hex(&after));
        operations.push(Operation::ReplaceFile {
            path,
            source: None,
            base_sha256: sha256_hex(&before),
        });
    }
    // Patch 203's tier programs: new families at the stock probe family's keys, and their masks.
    for (path, blob) in shaders::probe_tiers::build(&mut native)? {
        let file = args[3].join("files").join(&path);
        fs::create_dir_all(file.parent().context("file without parent")?)?;
        fs::write(file, &blob)?;
        println!("{path}: new {}", sha256_hex(&blob));
        operations.push(Operation::AddFile { path, source: None });
    }
    operations.push(Operation::ConfigSet { path: "shaders/masks".into(), values: shaders::probe_tiers::masks().into_iter().collect() });
    let pack = PackManifest {
        format_version: 1, id: manifest.id, version: manifest.version,
        target_build: TARGET_BUILD.into(),
        description: Some("Original 0.21 atmosphere, direct-sun lighting, quality-1 AO, ray falloff and tone curve for all six 0.21 maps in day, rain and evening; 0.25c's sky, haze, cloud fog and cloud lighting for the 0.25c maps; unchanged native shader fallback for unmarked scenes; the environment_probe_tier_* programs exe patch 203 draws a 0.69d scene's local probes with".into()),
        requires: vec!["maps-021d-school-fort".into(), "maps-021d-rudnya".into()],
        base_db_sha256: Some(manifest.target_sha256), operations, server: None,
        notes: vec!["Built by examples/lighting-021-pack.rs from fingerprinted retail programs. Projects opt in with their explicit mie_fog_base_height marker; authored fog inputs are preserved by the content edit lists.".into()],
    };
    fs::write(args[3].join("pack.json"), serde_json::to_vec_pretty(&pack)?)?;
    Ok(())
}
