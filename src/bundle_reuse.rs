// SPDX-License-Identifier: GPL-3.0-or-later
//! A bundle's textures that players already have, byte for byte, are not shipped again: the
//! bundle's configs name the file players have instead, and the bundle drops its copy.
//!
//! "Players have" is the base the pack will be composed onto: the stock `resources.db` with every
//! published `resources.db.patch_<n>` over it, as the game mounts them. A texture is the pair a
//! material names, `textures/<name>.dds` and its `textures/<name>.options`: it is reused when both
//! files are byte-identical to a pair players have (a texture without options when the other has
//! none either), at any path; a pair under the same name relative to another port's namespace
//! (`ported/<build>/<rest>`) is preferred, then any. The bundle's configs (materials, models'
//! settings, projects, particles) are rewritten where a string is exactly a reused name; a string
//! that still names a dropped texture afterwards, whole or as a part, stops the run.
//!
//! With `share_ports` (namespaces such as `ported/v011e`: a published port of the same donor build),
//! the bundle's models and material instances that players have under one of them by the same name
//! relative to the namespace are that port's, with every fix it has had since: the bundle's configs
//! name them there and the bundle drops its own; its textures that nothing kept names any more go too.
//! A string under a texture field (a key with `texture` in it) is a texture; elsewhere a name of a
//! shared model or material is that, even where a texture has the same name. A kept file whose bytes still name a dropped model or material.
//!
//! Sharing is read-only: what players have is not changed. A later edit of a shared file changes
//! every map that names it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value as Json;

use crate::ResourceDb;
use crate::archive::safe_join;
use crate::binary_config::{BinaryConfig, ConfigValue};
use crate::content_pack::sha256_hex;

pub struct Options<'a> {
    pub base_db: &'a Path,
    pub base_patches: &'a [PathBuf],
    pub bundle: &'a Path,
    pub output: &'a Path,
    /// Published ports of the same donor build whose models and materials the bundle takes by name.
    pub share_ports: &'a [String],
}

pub struct Report {
    /// The bundle's texture name and the name players have, each reused texture.
    pub reused: BTreeMap<String, String>,
    /// The bundle's model or material name and the published port's it now names.
    pub shared: BTreeMap<String, String>,
    /// Textures dropped because nothing kept names them once the models and materials are shared.
    pub unnamed_textures: usize,
    pub dropped_bytes: u64,
    pub rewritten_configs: usize,
}

/// A config of the bundle that may name a texture.
fn is_config(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    matches!(leaf, "client_project" | "server_project" | "settings" | "export_properties")
        || [".material", ".particle", ".binary_particle", ".options", ".sound_collection", ".composite_sound"]
            .iter()
            .any(|ext| leaf.ends_with(ext))
}

fn texture_name(dds: &str) -> Option<&str> {
    dds.strip_prefix("textures/")?.strip_suffix(".dds")
}

/// `<rest>` of `ported/<build>/<rest>`, else the name.
fn relative(name: &str) -> &str {
    name.strip_prefix("ported/")
        .and_then(|rest| rest.split_once('/'))
        .map_or(name, |(_, rest)| rest)
}

/// The new names: `textures` for a string under a texture field (a key with `texture` in it), else
/// `resources` (shared models and materials) and then `textures` (a texture named elsewhere).
struct Names<'a> {
    textures: &'a BTreeMap<String, String>,
    resources: &'a BTreeMap<String, String>,
}

fn rewrite(value: &mut ConfigValue, names: &Names<'_>, texture_field: bool) -> bool {
    match value {
        ConfigValue::String(text) => {
            let lookup = |name: &str| {
                if texture_field {
                    names.textures.get(name)
                } else {
                    names.resources.get(name).or_else(|| names.textures.get(name))
                }
            };
            // The whole string, or each `ported/...` name in a path (`resources/models/<name>.model/...`).
            let new = match lookup(text) {
                Some(target) => target.clone(),
                None => {
                    let mut out = String::new();
                    let mut last = 0;
                    for (start, end) in ported_runs(text.as_bytes()) {
                        if let Some(target) = lookup(&text[start..end]) {
                            out.push_str(&text[last..start]);
                            out.push_str(target);
                            last = end;
                        }
                    }
                    if last == 0 {
                        return false;
                    }
                    out.push_str(&text[last..]);
                    out
                }
            };
            *text = new;
            true
        }
        ConfigValue::Named(entries) => {
            let mut changed = false;
            for entry in entries {
                let field = texture_field || entry.name.contains("texture");
                changed |= rewrite(&mut entry.value, names, field);
            }
            changed
        }
        ConfigValue::Indexed(entries) => {
            let mut changed = false;
            for entry in entries {
                changed |= rewrite(entry, names, texture_field);
            }
            changed
        }
        _ => false,
    }
}

fn strings<'a>(value: &'a ConfigValue, out: &mut Vec<&'a str>) {
    match value {
        ConfigValue::String(text) => out.push(text),
        ConfigValue::Named(entries) => entries.iter().for_each(|entry| strings(&entry.value, out)),
        ConfigValue::Indexed(entries) => entries.iter().for_each(|entry| strings(entry, out)),
        _ => {}
    }
}

fn overlay_files(overlay: &Path) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    let mut pending = vec![overlay.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else {
                let path = entry.path();
                let relative = path.strip_prefix(overlay)?.to_str().context("overlay path is not UTF-8")?;
                files.insert(relative.replace('\\', "/"));
            }
        }
    }
    Ok(files)
}

pub fn reuse(options: &Options<'_>) -> Result<Report> {
    ensure!(!options.output.exists(), "{} exists", options.output.display());
    let overlay = options.bundle.join("overlay");
    let mut record: Json = serde_json::from_slice(&fs::read(options.bundle.join("port-manifest.json"))?)
        .context("reading port-manifest.json")?;
    let files = overlay_files(&overlay)?;
    let mut base = ResourceDb::open_layers(&crate::content_pack::patch::base_layers(
        options.base_db,
        options.base_patches,
    )?)?;
    // Players' textures by (size, crc32): a candidate's bytes are read only when both match.
    let mut index: BTreeMap<(u64, u32), Vec<String>> = BTreeMap::new();
    for path in base.paths().filter(|p| p.starts_with("textures/") && p.ends_with(".dds")) {
        if files.contains(path) {
            continue;
        }
        if let Some((_, entry)) = base.entry(path) {
            index.entry((u64::from(entry.size), entry.hash)).or_default().push(path.to_owned());
        }
    }
    let mut reused = BTreeMap::new();
    let mut dropped = BTreeSet::new();
    let mut dropped_bytes = 0u64;
    for dds in files.iter().filter(|p| p.starts_with("textures/") && p.ends_with(".dds")) {
        let Some(name) = texture_name(dds) else { continue };
        let bytes = fs::read(safe_join(&overlay, dds)?)?;
        let key = (bytes.len() as u64, vostok_resources_db::pack::crc32(&bytes));
        let Some(candidates) = index.get(&key) else { continue };
        let options_path = format!("textures/{name}.options");
        let own_options = files
            .contains(&options_path)
            .then(|| -> Result<Vec<u8>> { Ok(fs::read(safe_join(&overlay, &options_path)?)?) })
            .transpose()?;
        let mut ordered: Vec<&String> = candidates.iter().collect();
        ordered.sort_by_key(|candidate| {
            let other = texture_name(candidate).unwrap_or(candidate);
            (relative(other) != relative(name), (*candidate).clone())
        });
        for candidate in ordered {
            let other = texture_name(candidate).context("texture path")?.to_owned();
            if base.read(candidate)? != bytes {
                continue;
            }
            let other_options = format!("textures/{other}.options");
            let theirs = base.is_file(&other_options).then(|| base.read(&other_options)).transpose()?;
            if theirs != own_options {
                continue;
            }
            dropped_bytes += bytes.len() as u64 + own_options.as_ref().map_or(0, |o| o.len() as u64);
            dropped.insert(dds.clone());
            if own_options.is_some() {
                dropped.insert(options_path.clone());
            }
            reused.insert(name.to_owned(), other);
            break;
        }
    }
    // Models and materials of a published port of the same donor, by the name relative to the namespaces.
    let mut shared = BTreeMap::new();
    if !options.share_ports.is_empty() {
        let theirs_models: BTreeSet<String> =
            base.paths().filter_map(|p| Some(p.strip_prefix("models/")?.split_once(".model/")?.0.to_owned())).collect();
        let theirs_materials: BTreeSet<String> = base
            .paths()
            .filter_map(|p| Some(p.strip_prefix("material_instances/")?.strip_suffix(".material")?.to_owned()))
            .collect();
        let own_models: BTreeSet<String> =
            files.iter().filter_map(|p| Some(p.strip_prefix("models/")?.split_once(".model/")?.0.to_owned())).collect();
        let own_materials: BTreeSet<String> = files
            .iter()
            .filter_map(|p| Some(p.strip_prefix("material_instances/")?.strip_suffix(".material")?.to_owned()))
            .collect();
        for (own, theirs) in [(&own_models, &theirs_models), (&own_materials, &theirs_materials)] {
            for name in own.iter().filter(|name| name.starts_with("ported/")) {
                let rest = relative(name);
                if let Some(port) = options.share_ports.iter().find(|port| theirs.contains(&format!("{port}/{rest}"))) {
                    let target = format!("{port}/{rest}");
                    if let Some(previous) = shared.insert(name.clone(), target.clone()) {
                        ensure!(previous == target, "{name}: shared as {previous} and {target}");
                    }
                }
            }
        }
        for path in &files {
            let model = path.strip_prefix("models/").and_then(|p| p.split_once(".model/")).map(|(name, _)| name);
            let material = path.strip_prefix("material_instances/").and_then(|p| p.strip_suffix(".material"));
            if model.or(material).is_some_and(|name| shared.contains_key(name)) {
                dropped_bytes += fs::metadata(safe_join(&overlay, path)?)?.len();
                dropped.insert(path.clone());
            }
        }
    }
    let names = Names { textures: &reused, resources: &shared };
    // The kept files, configs rewritten; then the textures no kept file names any more.
    let mut kept: BTreeMap<String, (Vec<u8>, bool)> = BTreeMap::new();
    let mut rewritten_configs = 0;
    for path in files.iter().filter(|p| !dropped.contains(*p)) {
        let mut bytes = fs::read(safe_join(&overlay, path)?)?;
        let mut changed = false;
        if is_config(path) && !path.starts_with("textures/")
            && let Ok(mut config) = BinaryConfig::parse(&bytes)
        {
            if rewrite(&mut config.root, &names, false) {
                bytes = config.to_bytes()?;
                rewritten_configs += 1;
                changed = true;
            }
            let mut strings_of = Vec::new();
            strings(&config.root, &mut strings_of);
            for text in strings_of {
                if let Some(gone) = reused.keys().find(|gone| names_texture(text, gone)) {
                    bail!("{path}: the string {text:?} still names the reused texture {gone}");
                }
            }
        }
        kept.insert(path.clone(), (bytes, changed));
    }
    let mut unnamed_textures = 0;
    if !shared.is_empty() {
        let mut named = BTreeSet::new();
        for (path, (bytes, _)) in &kept {
            if path.starts_with("textures/") {
                continue;
            }
            for run in ported_names(bytes) {
                // A name of a shared resource left is a texture of the same name (a texture field), or a fault.
                ensure!(
                    !shared.contains_key(&run) || files.contains(&format!("textures/{run}.dds")),
                    "{path} still names {run}, now shared"
                );
                named.insert(run);
            }
        }
        let own_textures: Vec<String> = kept
            .keys()
            .filter_map(|p| texture_name(p).map(str::to_owned))
            .filter(|name| name.starts_with("ported/") && !is_named(name, &named))
            .collect();
        for name in own_textures {
            for path in [format!("textures/{name}.dds"), format!("textures/{name}.options")] {
                if let Some((bytes, _)) = kept.remove(&path) {
                    dropped_bytes += bytes.len() as u64;
                }
            }
            unnamed_textures += 1;
        }
    }
    let new_overlay = options.output.join("overlay");
    let mut listed = Vec::new();
    for (path, (bytes, _)) in &kept {
        let target = safe_join(&new_overlay, path)?;
        fs::create_dir_all(target.parent().context("overlay path")?)?;
        fs::write(&target, bytes)?;
        listed.push((path.clone(), bytes.len(), sha256_hex(bytes)));
    }
    // The bundle's list: each kept file with its (possibly rewritten) size and hash.
    let sources: BTreeMap<String, Json> = record["files"]
        .as_array()
        .context("port-manifest.json has no files list")?
        .iter()
        .filter_map(|file| Some((file.get("path")?.as_str()?.to_owned(), file.get("source").cloned()?)))
        .collect();
    record["files"] = Json::Array(
        listed
            .into_iter()
            .map(|(path, size, sha)| {
                let mut file = serde_json::json!({"path": path, "size": size, "sha256": sha});
                if let Some(source) = sources.get(&path) {
                    file["source"] = source.clone();
                }
                file
            })
            .collect(),
    );
    record["reused_player_textures"] = Json::Object(
        reused.iter().map(|(from, to)| (from.clone(), Json::String(to.clone()))).collect(),
    );
    record["shared_port_resources"] = Json::Object(
        shared.iter().map(|(from, to)| (from.clone(), Json::String(to.clone()))).collect(),
    );
    fs::write(options.output.join("port-manifest.json"), serde_json::to_vec_pretty(&record)?)?;
    Ok(Report { reused, shared, unnamed_textures, dropped_bytes, rewritten_configs })
}

/// Whether a texture is named: by its name, or as a companion the engine finds by a suffix of the
/// name it is given (an environment probe's `<name>_diffuse`, `<name>_specular`).
fn is_named(texture: &str, named: &BTreeSet<String>) -> bool {
    named.contains(texture)
        || texture.char_indices().filter(|&(_, c)| c == '_').any(|(at, _)| named.contains(&texture[..at]))
}

/// Every `ported/...` name in a file's bytes: the run of path characters from `ported/`, without a
/// `textures/`, `models/` or `material_instances/` before it and an extension or `.model/...` after it.
fn ported_names(bytes: &[u8]) -> BTreeSet<String> {
    ported_runs(bytes)
        .into_iter()
        .filter_map(|(start, end)| std::str::from_utf8(&bytes[start..end]).ok().map(str::to_owned))
        .collect()
}

/// Where each `ported/...` name of `ported_names` starts and ends.
fn ported_runs(bytes: &[u8]) -> Vec<(usize, usize)> {
    let path_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'.');
    let mut runs = Vec::new();
    let mut at = 0;
    while let Some(found) = bytes[at..].windows(7).position(|w| w == b"ported/") {
        let start = at + found;
        let mut end = start;
        while end < bytes.len() && path_byte(bytes[end]) {
            end += 1;
        }
        at = end.max(start + 7);
        if start > 0 && path_byte(bytes[start - 1]) && bytes[start - 1] != b'/' {
            continue;
        }
        let run = &bytes[start..end];
        let mut name_end = run.windows(6).position(|w| w == b".model").map_or(end, |at| start + at);
        for ext in [&b".material"[..], b".dds", b".options"] {
            if bytes[start..name_end].ends_with(ext) {
                name_end -= ext.len();
                break;
            }
        }
        runs.push((start, name_end));
    }
    runs
}

/// Whether `text` names the texture `name`: the name itself, or its file (`textures/<name>`, with an
/// extension or none). A model of the same name (`models/<name>.model/...`) is another resource.
fn names_texture(text: &str, name: &str) -> bool {
    let text = text.replace('\\', "/");
    let file = format!("textures/{name}");
    text == name
        || text.match_indices(&file).any(|(at, _)| {
            let rest = &text[at + file.len()..];
            rest.is_empty() || rest.starts_with('.')
        })
}

#[cfg(test)]
mod tests {
    use super::{is_named, names_texture, ported_names, relative};

    #[test]
    fn a_probe_s_companions_are_named_by_its_name() {
        let named = ["ported/v011w/environment_probes/level_03_evn/probe_1".to_owned()].into();
        assert!(is_named("ported/v011w/environment_probes/level_03_evn/probe_1_diffuse", &named));
        assert!(is_named("ported/v011w/environment_probes/level_03_evn/probe_1", &named));
        assert!(!is_named("ported/v011w/environment_probes/level_03_evn/probe_12", &named));
    }

    #[test]
    fn names_in_bytes_lose_their_folder_and_extension() {
        let bytes = b"\x00resources/models/ported/v011w/level/03/house.model/render\x00ported/v011w/fx/cone\x01textures/ported/v011w/a/b.dds";
        let names: Vec<String> = ported_names(bytes).into_iter().collect();
        assert_eq!(names, ["ported/v011w/a/b", "ported/v011w/fx/cone", "ported/v011w/level/03/house"]);
        assert!(ported_names(b"unported/x").is_empty());
    }

    #[test]
    fn a_name_is_whole_and_a_model_of_the_same_name_is_not_it() {
        let name = "ported/v011w/flora/fir";
        assert!(names_texture("ported/v011w/flora/fir", name));
        assert!(names_texture("resources/textures/ported/v011w/flora/fir.dds", name));
        assert!(!names_texture("ported/v011w/flora/fir_nmap", name));
        assert!(!names_texture("resources/models/ported/v011w/flora/fir.model/collision", name));
    }

    #[test]
    fn another_port_s_name_is_compared_without_its_namespace() {
        assert_eq!(relative("ported/v011e/flora/fir"), "flora/fir");
        assert_eq!(relative("flora/fir"), "flora/fir");
    }
}
