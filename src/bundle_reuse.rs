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
}

pub struct Report {
    /// The bundle's texture name and the name players have, each reused texture.
    pub reused: BTreeMap<String, String>,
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

fn rewrite(value: &mut ConfigValue, names: &BTreeMap<String, String>) -> bool {
    match value {
        ConfigValue::String(text) => match names.get(text.as_str()) {
            Some(target) => {
                *text = target.clone();
                true
            }
            None => false,
        },
        ConfigValue::Named(entries) => {
            let mut changed = false;
            for entry in entries {
                changed |= rewrite(&mut entry.value, names);
            }
            changed
        }
        ConfigValue::Indexed(entries) => {
            let mut changed = false;
            for entry in entries {
                changed |= rewrite(entry, names);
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
    // Write the new overlay: the configs that name a reused texture rewritten, the reused ones gone.
    let new_overlay = options.output.join("overlay");
    let mut rewritten_configs = 0;
    let mut listed = Vec::new();
    for path in &files {
        if dropped.contains(path) {
            continue;
        }
        let mut bytes = fs::read(safe_join(&overlay, path)?)?;
        if is_config(path) && !path.starts_with("textures/")
            && let Ok(mut config) = BinaryConfig::parse(&bytes)
        {
            if rewrite(&mut config.root, &reused) {
                bytes = config.to_bytes()?;
                rewritten_configs += 1;
            }
            let mut names = Vec::new();
            strings(&config.root, &mut names);
            for text in names {
                if let Some(gone) = reused.keys().find(|gone| names_texture(text, gone)) {
                    bail!("{path}: the string {text:?} still names the reused texture {gone}");
                }
            }
        }
        let target = safe_join(&new_overlay, path)?;
        fs::create_dir_all(target.parent().context("overlay path")?)?;
        fs::write(&target, &bytes)?;
        listed.push((path.clone(), bytes.len(), sha256_hex(&bytes)));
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
    fs::write(options.output.join("port-manifest.json"), serde_json::to_vec_pretty(&record)?)?;
    Ok(Report { reused, dropped_bytes, rewritten_configs })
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
    use super::{names_texture, relative};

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
