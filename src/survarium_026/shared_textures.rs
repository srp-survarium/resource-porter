//! Textures an earlier 0.69d pack already ships: a map's texture whose bytes and options equal a
//! file of a pack listed before it (skhid-srp's release/content.tsv order: Rudnya, Vostok, School,
//! Cologne) is drawn from that pack's file, not copied again under the map's namespace; the map's
//! pack then requires that pack.
//!
//! The earlier packs are the folders the maps are built into, in order, so a reference always
//! names bytes that ship: when a rebuild changes a file a later map referenced, the later map's
//! build compares against the new file and copies its own again. Only textures bound by the
//! map's materials are shared (the build stops if any other file it writes names one).

use super::{BinaryConfig, ConfigValue};
use crate::manifest::BuiltFile;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The textures of the packs a map may draw from, in their order (the first that has the bytes
/// is the one drawn from).
#[derive(Default)]
pub struct SharedTextures {
    packs: Vec<(String, PathBuf)>,
    /// sha256 of a .dds -> (pack, texture name without `textures/` and `.dds`), in pack order.
    by_hash: BTreeMap<String, Vec<(usize, String)>>,
}

impl SharedTextures {
    /// Each `dir` is a built pack (`pack.json` with its `id`, its files under `files/`).
    pub fn load(dirs: &[PathBuf]) -> Result<Self> {
        let mut shared = Self::default();
        for dir in dirs {
            let pack: serde_json::Value = serde_json::from_slice(
                &fs::read(dir.join("pack.json"))
                    .with_context(|| format!("reading {}/pack.json", dir.display()))?,
            )?;
            let id = pack
                .get("id")
                .and_then(|v| v.as_str())
                .with_context(|| format!("{}/pack.json has no id", dir.display()))?
                .to_owned();
            let index = shared.packs.len();
            let root = dir.join("files");
            let mut todo = vec![root.join("textures")];
            while let Some(d) = todo.pop() {
                if !d.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(&d)? {
                    let path = entry?.path();
                    if path.is_dir() {
                        todo.push(path);
                    } else if path.extension().is_some_and(|e| e == "dds") {
                        let rel = path
                            .strip_prefix(&root)?
                            .to_string_lossy()
                            .replace('\\', "/");
                        let name = rel
                            .strip_prefix("textures/")
                            .and_then(|r| r.strip_suffix(".dds"))
                            .context("texture path")?
                            .to_owned();
                        let sha = hex(&Sha256::digest(fs::read(&path)?));
                        shared.by_hash.entry(sha).or_default().push((index, name));
                    }
                }
            }
            shared.packs.push((id, root));
        }
        Ok(shared)
    }

    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// The earliest shared texture with these .dds bytes and the same options file (or none on
    /// both sides): its pack's id and its name.
    pub fn find(&self, dds_sha256: &str, options: Option<&[u8]>) -> Result<Option<(&str, &str)>> {
        for (pack, name) in self.by_hash.get(dds_sha256).into_iter().flatten() {
            let (id, root) = &self.packs[*pack];
            let theirs = root.join(format!("textures/{name}.options"));
            let theirs = if theirs.is_file() {
                Some(fs::read(&theirs)?)
            } else {
                None
            };
            if theirs.as_deref() == options {
                return Ok(Some((id, name)));
            }
        }
        Ok(None)
    }
}

/// What a map draws from earlier packs: its own texture name -> the shared one.
#[derive(Default, Serialize)]
pub struct Shared {
    pub requires: BTreeSet<String>,
    pub textures: BTreeMap<String, String>,
    pub bytes: u64,
}

impl Shared {
    /// Drops from `files` (and the bundle's overlay) every texture under `textures/<ns>/` that
    /// `referenced` names and an earlier pack ships with the same bytes and options.
    pub fn take(
        shared: &SharedTextures,
        overlay: &Path,
        ns: &str,
        referenced: &BTreeSet<String>,
        files: &mut Vec<BuiltFile>,
    ) -> Result<Self> {
        let mut result = Self::default();
        if shared.is_empty() {
            return Ok(result);
        }
        let prefix = format!("textures/{ns}/");
        let candidates: Vec<BuiltFile> = files
            .iter()
            .filter(|f| f.path.starts_with(&prefix) && f.path.ends_with(".dds"))
            .cloned()
            .collect();
        for dds in candidates {
            let name = &dds.path["textures/".len()..dds.path.len() - ".dds".len()];
            if !referenced.contains(name) {
                continue;
            }
            let options_path = format!("textures/{name}.options");
            let options = match files.iter().any(|f| f.path == options_path) {
                true => Some(
                    fs::read(overlay.join(&options_path))
                        .with_context(|| format!("reading {options_path}"))?,
                ),
                false => None,
            };
            let Some((id, theirs)) = shared.find(&dds.sha256, options.as_deref())? else {
                continue;
            };
            for path in [&dds.path, &options_path] {
                let file = overlay.join(path);
                if file.is_file() {
                    fs::remove_file(&file)?;
                }
            }
            result.bytes += dds.size + options.as_ref().map_or(0, |o| o.len() as u64);
            files.retain(|f| f.path != dds.path && f.path != options_path);
            result.requires.insert(id.to_owned());
            result.textures.insert(name.to_owned(), theirs.to_owned());
        }
        Ok(result)
    }

    /// A material's texture fields that name a shared texture now name the earlier pack's.
    pub fn redirect(&self, root: &mut ConfigValue) {
        match root {
            ConfigValue::Named(fields) => {
                for field in fields {
                    if field.name.starts_with("texture_") || field.name.ends_with("_texture") {
                        let slot = if let ConfigValue::Named(_) = field.value {
                            field.value.named_mut("value")
                        } else {
                            Some(&mut field.value)
                        };
                        if let Some(ConfigValue::String(s)) = slot {
                            if let Some(theirs) = self.textures.get(&s.replace('\\', "/")) {
                                *s = theirs.clone();
                            }
                        }
                    } else {
                        self.redirect(&mut field.value);
                    }
                }
            }
            ConfigValue::Indexed(values) => values.iter_mut().for_each(|v| self.redirect(v)),
            _ => {}
        }
    }

    /// Stops the build if a file other than a material names a texture that is no longer the
    /// map's own (its reference would point at nothing).
    pub fn check(&self, overlay: &Path, files: &[BuiltFile]) -> Result<()> {
        if self.textures.is_empty() {
            return Ok(());
        }
        for f in files.iter().filter(|f| {
            !f.path.starts_with("material_instances/")
                && !f.path.ends_with(".dds")
                && !f.path.ends_with("/converted_model")
        }) {
            let Ok(config) = BinaryConfig::parse(&fs::read(overlay.join(&f.path))?) else {
                continue;
            };
            let mut named = Vec::new();
            texture_fields(&config.root, false, &mut named);
            if let Some(s) = named
                .iter()
                .find(|s| self.textures.contains_key(&s.replace('\\', "/")))
            {
                bail!(
                    "{} names {s}, a texture drawn from an earlier pack: only materials may",
                    f.path
                );
            }
        }
        Ok(())
    }
}

/// The strings of texture fields (`texture_*`, `*_texture`, a probe's `texture` and `textures`, and
/// everything under one): a material and its texture often share a name, and a `material_name`
/// is no texture.
fn texture_fields<'a>(value: &'a ConfigValue, texture: bool, out: &mut Vec<&'a str>) {
    match value {
        ConfigValue::String(s) if texture => out.push(s),
        ConfigValue::Named(fields) => fields.iter().for_each(|f| {
            let field = texture
                || f.name == "texture"
                || f.name == "textures"
                || f.name.starts_with("texture_")
                || f.name.ends_with("_texture");
            texture_fields(&f.value, field, out)
        }),
        ConfigValue::Indexed(values) => values.iter().for_each(|v| texture_fields(v, texture, out)),
        _ => {}
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(dir: &Path, id: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let root = dir.join(id);
        for (path, bytes) in files {
            let p = root.join("files").join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, bytes).unwrap();
        }
        fs::write(root.join("pack.json"), format!("{{\"id\": \"{id}\"}}")).unwrap();
        root
    }

    fn built(overlay: &Path, path: &str, bytes: &[u8]) -> BuiltFile {
        let p = overlay.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        crate::weapon::record_file(path, "test", bytes)
    }

    #[test]
    fn a_texture_an_earlier_pack_ships_with_the_same_options_is_drawn_from_it() {
        let tmp = tempfile::tempdir().unwrap();
        let first = pack(
            tmp.path(),
            "first",
            &[
                ("textures/v069d_a/wall.dds", b"wall"),
                ("textures/v069d_a/wall.options", b"srgb"),
                ("textures/v069d_a/roof.dds", b"roof"),
            ],
        );
        let second = pack(
            tmp.path(),
            "second",
            &[
                ("textures/v069d_b/wall.dds", b"wall"),
                ("textures/v069d_b/roof.dds", b"roof"),
            ],
        );
        let shared = SharedTextures::load(&[first, second]).unwrap();
        let overlay = tmp.path().join("overlay");
        let mut files = vec![
            built(&overlay, "textures/v069d_c/wall.dds", b"wall"),
            built(&overlay, "textures/v069d_c/wall.options", b"srgb"),
            // the same image with other options: its own
            built(&overlay, "textures/v069d_c/wall2.dds", b"wall"),
            built(&overlay, "textures/v069d_c/wall2.options", b"linear"),
            // no options on either side: the first pack's
            built(&overlay, "textures/v069d_c/roof.dds", b"roof"),
            // no material binds it: its own
            built(&overlay, "textures/v069d_c/sky.dds", b"roof"),
        ];
        let referenced: BTreeSet<String> = ["v069d_c/wall", "v069d_c/wall2", "v069d_c/roof"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let taken = Shared::take(&shared, &overlay, "v069d_c", &referenced, &mut files).unwrap();
        assert_eq!(
            taken.textures.get("v069d_c/wall").map(String::as_str),
            Some("v069d_a/wall")
        );
        assert_eq!(
            taken.textures.get("v069d_c/roof").map(String::as_str),
            Some("v069d_a/roof")
        );
        assert!(
            !taken.textures.contains_key("v069d_c/wall2")
                && !taken.textures.contains_key("v069d_c/sky")
        );
        assert_eq!(
            taken
                .requires
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["first"]
        );
        let left: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            left,
            [
                "textures/v069d_c/wall2.dds",
                "textures/v069d_c/wall2.options",
                "textures/v069d_c/sky.dds"
            ]
        );
        assert!(!overlay.join("textures/v069d_c/wall.options").exists());
        let mut material = ConfigValue::Named(vec![super::super::NamedValue {
            name: "texture_diffuse".into(),
            value: ConfigValue::String("v069d_c\\wall".into()),
        }]);
        taken.redirect(&mut material);
        assert!(
            matches!(&material, ConfigValue::Named(f) if matches!(&f[0].value, ConfigValue::String(s) if s == "v069d_a/wall"))
        );
    }

    #[test]
    fn a_material_name_is_no_texture_but_a_probe_texture_is() {
        use super::super::NamedValue;
        let field = |name: &str, value: ConfigValue| NamedValue {
            name: name.into(),
            value,
        };
        let s = |v: &str| ConfigValue::String(v.into());
        let root = ConfigValue::Named(vec![
            field(
                "material_settings",
                ConfigValue::Named(vec![field(
                    "wall",
                    ConfigValue::Named(vec![field("material_name", s("v069d_c/wall"))]),
                )]),
            ),
            field(
                "probe",
                ConfigValue::Named(vec![
                    field("texture", s("v069d_c/cube")),
                    field(
                        "textures",
                        ConfigValue::Named(vec![field("day_2", s("v069d_c/cube2"))]),
                    ),
                ]),
            ),
            field(
                "sky_texture",
                ConfigValue::Named(vec![field("value", s("v069d_c/sky"))]),
            ),
        ]);
        let mut out = Vec::new();
        texture_fields(&root, false, &mut out);
        assert_eq!(out, ["v069d_c/cube", "v069d_c/cube2", "v069d_c/sky"]);
    }

    #[test]
    fn no_earlier_pack_takes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = tmp.path().join("overlay");
        let mut files = vec![built(&overlay, "textures/v069d_c/wall.dds", b"wall")];
        let referenced: BTreeSet<String> = ["v069d_c/wall".to_string()].into();
        let taken = Shared::take(
            &SharedTextures::default(),
            &overlay,
            "v069d_c",
            &referenced,
            &mut files,
        )
        .unwrap();
        assert!(taken.textures.is_empty() && files.len() == 1);
    }
}
