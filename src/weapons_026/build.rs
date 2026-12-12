// SPDX-License-Identifier: GPL-3.0-or-later
//! A port's bundle: every file its guns name, in 0.26g's layouts, over the
//! target (the stock database and the patches players have).
//!
//! A file the target has is not shipped (it is reused); a file only the
//! donor has is carried, by kind:
//!
//! * clips, meshes, textures, sounds: as the donor serves them (its layout
//!   conversions, [`super::donor`]);
//! * materials: on the native material of the same base material, the
//!   effect keys 0.26g's shaders do not take left out ([`conform_material`]);
//! * sound options (`raw_options`): on a native one's keys (0.31 adds
//!   `pitch`);
//! * firing sounds (`composite_sound`): the later builds' reverb layer,
//!   `weapons/environments/weapons_<view>_view*` (a composite of per-location
//!   reverbs, which 0.26g's maps have no zones for), becomes its Rudnya
//!   outdoor item's layers ([`super::reverb`]);
//! * any other config: as it is, and what it names is carried in turn.
//!
//! The item configs are [`super::config::weapon_config`]'s, on templates
//! read from the stock database (the patches' configs carry edit lists'
//! keys, which the edit lists add again).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;

use super::config::weapon_config;
use super::donor::{Donor, is_config};
use super::hands::{
    CHEST, Gun, HEAD, HandsClip, Skeleton, Stance, Target, bake_ik, contact, drift, grip_apart,
    hands_pairs, rebase, regrip,
};
use super::icons::{cell_png, erase_rects, kill_feed_name, kill_feed_png};
use super::manifest::{Weapon, WeaponPort};
use super::{field, get, s, string_of};
use crate::manifest::BuiltFile;
use crate::skeleton_animation::Clip;
use crate::weapon::{parse_config, prepare_empty_output, record_file, write_generated_config};
use crate::{BinaryConfig, ConfigValue as V, ResourceDb};

const DICT: &str = "gameplay/db_static_dictionaries";

/// A native material of each base material the donors use.
const MATERIAL_TEMPLATES: [(&str, &str); 2] = [
    ("complex", "material_instances/weapons/ak_12.material"),
    (
        "forward_default",
        "material_instances/weapons/1p_69_giperon_grid.material",
    ),
];
const RAW_OPTIONS_TEMPLATE: &str =
    "sounds/single/weapons/ak_12/layers/ak_12_shutter_01.raw_options";

/// What a build made, besides the bundle's files.
#[derive(Debug, Default)]
pub struct BuildReport {
    pub files: usize,
    pub reused: usize,
    /// Per item config, what the build left out or kept native.
    pub notes: BTreeMap<String, Vec<String>>,
}

/// Carries files from a donor into a bundle's overlay (the rules above);
/// what [`build`] and the reload port ([`super::tactical_069d`]) share.
pub(crate) struct Carry<'a, D: Donor> {
    donor: &'a mut D,
    target: &'a mut ResourceDb,
    overlay: &'a Path,
    files: Vec<BuiltFile>,
    written: BTreeSet<String>,
    reused: BTreeSet<String>,
    source: String,
    file_values: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    warnings: Vec<String>,
    material_templates: BTreeMap<String, V>,
    /// Hands clips as [`Carry::hands`] makes them, by path (a `.b-spline`,
    /// and a gun's own copy's `.bones_names`): what [`Carry::file`] ships.
    rebased: BTreeMap<String, Vec<u8>>,
    /// Each carried hands clip as it ships (`.b-spline` path), and the gun
    /// config whose gun made it so: another gun playing it must agree.
    hands_made: BTreeMap<String, (String, Clip)>,
}

impl<'a, D: Donor> Carry<'a, D> {
    pub(crate) fn new(
        donor: &'a mut D,
        target: &'a mut ResourceDb,
        overlay: &'a Path,
        source: String,
    ) -> Self {
        Self {
            donor,
            target,
            overlay,
            files: vec![],
            written: BTreeSet::new(),
            reused: BTreeSet::new(),
            source,
            file_values: BTreeMap::new(),
            warnings: vec![],
            material_templates: BTreeMap::new(),
            rebased: BTreeMap::new(),
            hands_made: BTreeMap::new(),
        }
    }

    /// The files written, the target's files reused, the warnings.
    pub(crate) fn finish(self) -> (Vec<BuiltFile>, BTreeSet<String>, Vec<String>) {
        let mut files = self.files;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        (files, self.reused, self.warnings)
    }

    pub(crate) fn donor(&mut self) -> &mut D {
        self.donor
    }

    pub(crate) fn target(&mut self) -> &mut ResourceDb {
        self.target
    }

    /// A native material of base material `base`: the listed one, or the
    /// first native weapon material of that base.
    fn material_template(&mut self, base: &str) -> Result<V> {
        if let Some(t) = self.material_templates.get(base) {
            return Ok(t.clone());
        }
        let listed = MATERIAL_TEMPLATES
            .iter()
            .find(|(b, _)| *b == base)
            .map(|(_, p)| vec![(*p).to_owned()]);
        let candidates = match listed {
            Some(l) => l,
            None => self
                .target
                .paths_with_prefix("material_instances/weapons/")
                .filter(|p| p.ends_with(".material"))
                .map(str::to_owned)
                .collect(),
        };
        for c in candidates {
            let t = parse_config(self.target, &c, "native material")?.root;
            if string_of(get(&t, "material.instance.base_material")) == Some(base) {
                self.material_templates.insert(base.into(), t.clone());
                return Ok(t);
            }
        }
        bail!("the target has no weapon material of base {base}")
    }

    pub(crate) fn raw(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        ensure!(self.written.insert(path.into()), "{path} written twice");
        let dest = crate::archive::safe_join(self.overlay, path)?;
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::write(dest, bytes)?;
        self.files.push(record_file(path, &self.source, bytes));
        Ok(())
    }

    pub(crate) fn config(&mut self, path: &str, root: V) -> Result<()> {
        ensure!(self.written.insert(path.into()), "{path} written twice");
        write_generated_config(
            self.overlay,
            path,
            &BinaryConfig { root },
            &self.source,
            &mut self.files,
        )
    }

    /// Ships `path` from the donor, in 0.26g's layout, unless the target has
    /// it, and everything it names.
    pub(crate) fn file(&mut self, path: &str) -> Result<()> {
        if self.written.contains(path) || self.reused.contains(path) {
            return Ok(());
        }
        if self.target.contains(path) {
            self.reused.insert(path.into());
            return Ok(());
        }
        if let Some(bytes) = self.rebased.remove(path) {
            return self.raw(path, &bytes);
        }
        ensure!(
            self.donor.contains(path),
            "{path} is in neither the target nor the donor"
        );
        if !is_config(path) {
            let bytes = self.donor.read(path)?;
            return self.raw(path, &bytes);
        }
        let bytes = self.donor.read(path)?;
        let root = BinaryConfig::parse(&bytes)
            .with_context(|| format!("parsing donor {path}"))?
            .root;
        let mut root = if path.ends_with(".material") {
            let base = string_of(get(&root, "material.instance.base_material"))
                .context("material without a base")?
                .to_owned();
            let template = self
                .material_template(&base)
                .with_context(|| path.to_owned())?;
            conform_material(&root, &template)?
        } else if path.ends_with(".raw_options") {
            let template = parse_config(self.target, RAW_OPTIONS_TEMPLATE, "native raw_options")?;
            known_keys_only(&root, &template.root)
        } else if path.ends_with(".composite_sound") {
            self.reverb_layers(&root)?
        } else {
            root
        };
        if let Some(values) = self.file_values.get(path) {
            for (key, value) in values {
                super::config::set_typed(&mut root, key, value)
                    .with_context(|| format!("{path}: {key}"))?;
            }
        }
        self.follow(path, &root)?;
        if BinaryConfig::parse(&bytes)?.root == root {
            return self.raw(path, &bytes);
        }
        self.config(path, root)
    }

    /// A config as the port reads it: the target's, else the donor's.
    fn read_config(&mut self, path: &str) -> Result<Option<V>> {
        if self.target.contains(path) {
            return Ok(Some(parse_config(self.target, path, "target config")?.root));
        }
        if self.donor.contains(path) {
            return Ok(Some(self.donor.config(path)?));
        }
        Ok(None)
    }

    /// A donor firing composite with its reverb items' layers in place.
    fn reverb_layers(&mut self, root: &V) -> Result<V> {
        super::reverb::with_reverb_layers(root, &mut |path| self.read_config(path))
    }

    /// Every file under `prefix` (a model folder), unless the target has
    /// one of them.
    fn folder(&mut self, prefix: &str) -> Result<()> {
        if self
            .target
            .paths_with_prefix(&format!("{prefix}/"))
            .next()
            .is_some()
        {
            self.reused.insert(prefix.into());
            return Ok(());
        }
        let paths = self.donor.paths_with_prefix(&format!("{prefix}/"));
        ensure!(!paths.is_empty(), "the donor has no {prefix}");
        for p in paths {
            self.file(&p)?;
        }
        Ok(())
    }

    pub(crate) fn clip(&mut self, name: &str) -> Result<()> {
        let name = name.trim_start_matches("resources/");
        self.file(&format!("{name}.b-spline"))?;
        self.file(&format!("{name}.bones_names"))
    }

    pub(crate) fn sound(&mut self, kind: i32, name: &str) -> Result<()> {
        match kind {
            256 => {
                for ext in ["high.ogg", "high.rms", "raw_options"] {
                    let path = format!("sounds/single/{name}.{ext}");
                    // A sound without options plays with the defaults.
                    if ext == "raw_options"
                        && !self.target.contains(&path)
                        && !self.donor.contains(&path)
                    {
                        continue;
                    }
                    self.file(&path)?;
                }
                Ok(())
            }
            257 => self.file(&format!("sounds/composite/{name}.composite_sound")),
            258 => self.file(&format!("sounds/collections/{name}.sound_collection")),
            other => bail!("unknown sound resource type {other} for {name}"),
        }
    }

    /// The resources a carried config names.
    fn follow(&mut self, path: &str, root: &V) -> Result<()> {
        if path.ends_with(".material") {
            let mut strings = vec![];
            root.collect_strings(&mut strings);
            let textures: Vec<String> = strings
                .into_iter()
                .filter(|t| t.contains('/'))
                .map(str::to_owned)
                .collect();
            for t in textures {
                let dds = format!("textures/{t}.dds");
                if self.target.contains(&dds) || self.donor.contains(&dds) {
                    self.file(&dds)?;
                    let options = format!("textures/{t}.options");
                    if self.target.contains(&options) || self.donor.contains(&options) {
                        self.file(&options)?;
                    }
                } else if !t.starts_with("editor/") {
                    // A dangling name draws nothing; the donor shipped it so.
                    self.warnings
                        .push(format!("{path} names {t}, which neither archive has"));
                }
            }
        } else if path.ends_with("/settings") {
            if let Some(V::Named(materials)) = root.named("material_settings") {
                let names: Vec<String> = materials
                    .iter()
                    .filter_map(|m| string_of(m.value.named("material_name")).map(str::to_owned))
                    .filter(|n| !n.is_empty())
                    .collect();
                for name in names {
                    self.file(&format!("material_instances/{name}.material"))?;
                }
            }
        } else if path.ends_with("/skeleton") {
            if let Some(skeleton) = string_of(root.named("skeleton")) {
                let name = skeleton.trim_start_matches("resources/").to_owned();
                self.file(&format!("{name}.skeleton"))?;
            }
        } else if path.ends_with(".raw_options") {
            // The sound's loudness curve: a preset 0.26g lacks (0.46c2's
            // `main_3rd_view_suppressed`, on the Beretta's and Glock's
            // shutters) left the sound cook a null config, read at
            // exe+0x62731 (`sound_spl`, `spl`, `volume`): every match with
            // the CZ 75, Beretta, Glock or Colt crashed at load. It ships
            // from the donor, or the port stops.
            if let Some(preset) = super::resources::spl_preset(root) {
                self.file(&super::resources::spl_file(preset))
                    .with_context(|| format!("{path}: its SPL preset {preset}"))?;
            }
        } else if path.ends_with(".composite_sound") || path.ends_with(".sound_collection") {
            let items =
                get(root, "composite_sound.sound_items").or(get(root, "collection.sound_items"));
            if let Some(V::Indexed(items)) = items {
                for item in items.clone() {
                    let kind = match item.named("resource_type") {
                        Some(V::Integer(k)) => *k,
                        None => 256,
                        other => bail!("{path}: resource type {other:?}"),
                    };
                    let name =
                        string_of(item.named("filename")).context("sound item without a file")?;
                    self.sound(kind, name)?;
                }
            }
        }
        Ok(())
    }

    /// A file as the bundle will have it: the target's, else the donor's.
    fn read_any(&mut self, path: &str) -> Result<Vec<u8>> {
        if self.target.contains(path) {
            self.target.read(path)
        } else {
            self.donor.read(path)
        }
    }

    fn read_clip(&mut self, name: &str) -> Result<Clip> {
        let name = name.trim_start_matches("resources/");
        Clip::parse(
            &self.read_any(&format!("{name}.b-spline"))?,
            &self.read_any(&format!("{name}.bones_names"))?,
        )
        .with_context(|| name.to_owned())
    }

    /// The first-person stance of a gun's `user_animations` set (its
    /// `stand_hud[0]`), in `cfg`'s build: the body the hands clips play on
    /// in the first view.
    fn stance(&mut self, cfg: &V, skeleton: &Skeleton, donor: bool) -> Result<(String, Stance)> {
        let set = string_of(cfg.named("user_animations"))
            .context("user_animations")?
            .to_owned();
        let set_cfg = if donor {
            self.donor.config(&set)?
        } else {
            parse_config(self.target, &set, "native user animations")?.root
        };
        let clip = string_of(get(&set_cfg, "stand_hud.0"))
            .with_context(|| format!("{set} has no stand_hud[0]"))?
            .to_owned();
        let body = if donor {
            let name = clip.trim_start_matches("resources/");
            Clip::parse(
                &self.donor.read(&format!("{name}.b-spline"))?,
                &self.donor.read(&format!("{name}.bones_names"))?,
            )
            .with_context(|| name.to_owned())?
        } else {
            self.read_clip(&clip)?
        };
        let stance = Stance::of(skeleton, &body).with_context(|| clip.clone())?;
        Ok((clip, stance))
    }

    /// The gun's hands clips the bundle carries, each made to put the hands
    /// where the donor's first view shows them ([`super::hands`]): where the
    /// donor's first-person stance holds the gun elsewhere in the view than
    /// 0.26g's ([`SAME_STANCE`]; 0.46c2's pistols: 22 cm further out), the
    /// clip is re-based onto 0.26g's first; then, unless its hands are on
    /// the gun's contact bones all through ([`ON_THE_GUN`]), what the hand
    /// IK does to it is baked in ([`bake_ik`]): 0.26g's first view shows the
    /// clip's own hands. A clip the two change by less than 1 mm (a hand or
    /// the gun) ships as the donor has it. Where the stances differ (the
    /// pistols), 0.26g's own clips the gun plays from its `template` (the
    /// melee, the grenade) are made to hold it as they hold the template's
    /// gun ([`Carry::regripped`]).
    #[allow(clippy::too_many_arguments)]
    fn hands(
        &mut self,
        config: &str,
        cfg: &mut V,
        donor_cfg: &V,
        template: &V,
        model: &str,
        skeleton: &str,
        notes: &mut Vec<String>,
    ) -> Result<()> {
        let player = Skeleton::parse(&self.read_any(super::resources::PLAYER_SKELETON)?)?;
        let gun = Gun::read(&mut |p| self.read_any(p), model, skeleton)?;
        let pairs = cfg.named("states").map(hands_pairs).unwrap_or_default();
        let ((theirs_clip, theirs), (ours_clip, ours)) = (
            self.stance(donor_cfg, &player, true)?,
            self.stance(cfg, &player, false)?,
        );
        let (apart, turned) = theirs.gun_apart(&ours, &player)?;
        let same_stance = apart < SAME_STANCE.0 && turned < SAME_STANCE.1;
        let mut done = BTreeSet::new();
        let mut copies: Vec<(String, String)> = vec![];
        for HandsClip { state, user, item } in pairs {
            let name = user.trim_start_matches("resources/").to_owned();
            let path = format!("{name}.b-spline");
            if !done.insert(path.clone()) {
                continue;
            }
            if self.target.contains(&path) {
                // 0.26g's own clip (the template's melee, grenade): the
                // later builds' pistols hang the gun elsewhere on the
                // `Weapon` bone than 0.26g's pistol clips (as their stances
                // hold it elsewhere); their rifles as 0.26g's, the grips
                // apart by the guns' shapes, for the IK.
                if !same_stance {
                    copies.extend(
                        self.regripped(
                            config, template, &name, &gun, &item, &ours, &player, notes,
                        )?
                        .map(|c| (name.clone(), c)),
                    );
                }
                continue;
            }
            let hands = self.read_clip(&user)?;
            if hands.animation_type != super::hands::ADDITIVE {
                continue;
            }
            let item = self.read_clip(&item)?;
            let (theirs, ours) = (&theirs, &ours);
            let rebased = if same_stance {
                None
            } else {
                let rebased = rebase(&player, &hands, theirs, ours)?;
                let exact = drift(&player, (theirs, &hands), (ours, &rebased), CHEST)?;
                ensure!(
                    exact < 1e-3,
                    "{name}: re-based, the arms and the gun are {:.1} mm off the donor's pose",
                    exact * 1000.0
                );
                Some(rebased)
            };
            let played = rebased.as_ref().unwrap_or(&hands);
            let held = contact(&player, ours, played, &gun, &item)?;
            let bytes = self.donor.read(&path)?;
            if held.worst() <= ON_THE_GUN {
                // Its hands are on the gun's contact bones all through: the IK
                // has nothing to put right (patch 19's 0.29a3 clips).
                if rebased.is_some() {
                    notes.push(format!(
                        "{name}: re-based from the donor's first-person stance {theirs_clip} \
                         onto 0.26g's {ours_clip}; the hands on the gun's contact bones within \
                         {:.1} mm",
                        held.worst() * 1000.0
                    ));
                }
                self.made(
                    config,
                    &path,
                    &bytes,
                    &hands,
                    played.clone(),
                    ours,
                    &player,
                    notes,
                )?;
                continue;
            }
            let events = [
                super::clips::event_channel(&bytes, "left_hand_ik")?.unwrap_or_default(),
                super::clips::event_channel(&bytes, "right_hand_ik")?.unwrap_or_default(),
            ];
            let (milliseconds, start) = state_playback(cfg, &state, &name, &hands)?;
            let (baked, short) = bake_ik(
                &player,
                ours,
                played,
                [&events[0], &events[1]],
                &gun,
                &item,
                milliseconds,
                start,
            )
            .with_context(|| format!("{name}: the hand IK"))?;
            let moved = drift(&player, (ours, &hands), (ours, &baked), HEAD)?;
            if moved < 1e-3 {
                self.made(
                    config,
                    &path,
                    &bytes,
                    &hands,
                    hands.clone(),
                    ours,
                    &player,
                    notes,
                )?;
                continue;
            }
            let mm = |c: f32| c * 1000.0;
            let (before, after) = (
                contact(&player, ours, &hands, &gun, &item)?,
                contact(&player, ours, &baked, &gun, &item)?,
            );
            let from = match &rebased {
                Some(_) => format!(
                    "re-based from the donor's first-person stance {theirs_clip} onto 0.26g's \
                     {ours_clip}, "
                ),
                None => String::new(),
            };
            notes.push(format!(
                "{name}: {from}the hand IK baked in ({state}, {milliseconds:.1} ms a frame): \
                 the hands move up to {:.1} mm in the view; off the \
                 gun's contact bones {:.1} mm (worst {:.1} mm), before {:.1} mm (worst {:.1} \
                 mm); a hand short of its target at worst {:.1} mm",
                mm(moved),
                mm(after.median()),
                mm(after.worst()),
                mm(before.median()),
                mm(before.worst()),
                mm(short)
            ));
            copies.extend(
                self.made(config, &path, &bytes, &hands, baked, ours, &player, notes)?
                    .map(|c| (name.clone(), c)),
            );
        }
        for (from, to) in copies {
            rename_clip(
                cfg,
                &format!("resources/{from}"),
                &format!("resources/{to}"),
            );
        }
        Ok(())
    }

    /// 0.26g's own hands clip `name` (no extension), which `config`'s gun
    /// plays with its clip `item` as its `template` plays it, made to hold
    /// the gun by its grip where it holds the template's ([`regrip`]), as
    /// this gun's own copy `<clip>_<gun>`; returns that name. None where the
    /// two guns' grips are within [`ON_THE_GUN`] and a degree of each other
    /// (the clip holds this gun as it is), or the template does not play the
    /// clip.
    #[allow(clippy::too_many_arguments)]
    fn regripped(
        &mut self,
        config: &str,
        template: &V,
        name: &str,
        gun: &Gun,
        item: &str,
        stance: &Stance,
        player: &Skeleton,
        notes: &mut Vec<String>,
    ) -> Result<Option<String>> {
        let user = format!("resources/{name}");
        let Some(theirs) = template
            .named("states")
            .map(hands_pairs)
            .unwrap_or_default()
            .into_iter()
            .find(|p| p.user == user)
        else {
            return Ok(None);
        };
        let drawn = Gun::read(
            &mut |p| self.read_any(p),
            string_of(get(template, "object.model")).context("the template's object.model")?,
            string_of(get(template, "object.skeleton"))
                .context("the template's object.skeleton")?,
        )?;
        let (drawn_item, item) = (self.read_clip(&theirs.item)?, self.read_clip(item)?);
        let (apart, turned) = grip_apart((&drawn, &drawn_item), (gun, &item));
        if apart <= ON_THE_GUN && turned <= REGRIP_TURN {
            return Ok(None);
        }
        let hands = self.read_clip(&user)?;
        let held = regrip(player, stance, &hands, (&drawn, &drawn_item), (gun, &item))
            .with_context(|| format!("{name}: re-gripped"))?;
        let mm = |c: f32| c * 1000.0;
        let (theirs_on, before, after) = (
            contact(player, stance, &hands, &drawn, &drawn_item)?,
            contact(player, stance, &hands, gun, &item)?,
            contact(player, stance, &held, gun, &item)?,
        );
        let median = |v: &[f32]| {
            let mut s = v.to_vec();
            s.sort_by(f32::total_cmp);
            mm(s[s.len() / 2])
        };
        let copy = format!("{name}_{}", gun_name(config)?);
        notes.push(format!(
            "{name}: 0.26g's, held by this gun's grip where it holds the template's \
             ({:.1} mm and {:.1} degrees from it in the gun), as {copy}: the hands off this \
             gun's contact bones left/right {:.1}/{:.1} mm (median), before {:.1}/{:.1} mm; \
             the template's gun {:.1}/{:.1} mm",
            mm(apart),
            turned.to_degrees(),
            median(&after.left),
            median(&after.right),
            median(&before.left),
            median(&before.right),
            median(&theirs_on.left),
            median(&theirs_on.right),
        ));
        let bytes = self.target.read(&format!("{name}.b-spline"))?;
        let names = self.target.read(&format!("{name}.bones_names"))?;
        self.rebased.insert(
            format!("{copy}.b-spline"),
            super::clips::with_curves(&bytes, &held)?,
        );
        self.rebased.insert(format!("{copy}.bones_names"), names);
        Ok(Some(copy))
    }

    /// `config`'s gun makes the hands clip at `path` (the donor's `bytes`,
    /// `donor` parsed) `made`: shipped so. Where another gun made it first
    /// and needs its hands more than [`SHARED_HANDS`] elsewhere (two guns
    /// reloading at other speeds take the IK's blends at other frames), this
    /// gun gets a copy of its own, `<clip>_<gun>`; returns its name (no
    /// extension) for `config` to play.
    #[allow(clippy::too_many_arguments)]
    fn made(
        &mut self,
        config: &str,
        path: &str,
        bytes: &[u8],
        donor: &Clip,
        made: Clip,
        stance: &Stance,
        player: &Skeleton,
        notes: &mut Vec<String>,
    ) -> Result<Option<String>> {
        if let Some((first, theirs)) = self.hands_made.get(path) {
            let apart = drift(player, (stance, theirs), (stance, &made), HEAD)?;
            if apart <= SHARED_HANDS {
                notes.push(format!(
                    "{path}: as {first} makes it ({:.1} mm from what this gun would make)",
                    apart * 1000.0
                ));
                return Ok(None);
            }
            let gun = gun_name(config)?;
            let name = path.trim_end_matches(".b-spline");
            let copy = format!("{name}_{gun}");
            notes.push(format!(
                "{path}: {first} makes it otherwise ({:.1} mm apart): this gun plays its own \
                 copy, {copy}",
                apart * 1000.0
            ));
            let names = self.donor.read(&format!("{name}.bones_names"))?;
            self.rebased.insert(
                format!("{copy}.b-spline"),
                super::clips::with_curves(bytes, &made)?,
            );
            self.rebased.insert(format!("{copy}.bones_names"), names);
            self.hands_made
                .insert(format!("{copy}.b-spline"), (config.to_owned(), made));
            return Ok(Some(copy));
        }
        if drift(player, (stance, donor), (stance, &made), HEAD)? > 0.0 {
            self.rebased
                .insert(path.to_owned(), super::clips::with_curves(bytes, &made)?);
        }
        self.hands_made
            .insert(path.to_owned(), (config.to_owned(), made));
        Ok(None)
    }

    /// The clips and sounds an item config names.
    /// The clips and sounds `cfg` names. A clip the template names that no
    /// archive has (the stock pistols' `on_site/death_fwd`) stays named, as
    /// in the stock config, and is noted.
    fn states(&mut self, cfg: &V, template: &V, notes: &mut Vec<String>) -> Result<()> {
        let mut strings = vec![];
        cfg.collect_strings(&mut strings);
        let mut theirs = vec![];
        template.collect_strings(&mut theirs);
        let clips: Vec<String> = strings
            .into_iter()
            .filter(|c| c.starts_with("resources/animations/"))
            .map(str::to_owned)
            .collect();
        for c in clips {
            let path = format!("{}.b-spline", c.trim_start_matches("resources/"));
            if theirs.contains(&c.as_str())
                && !self.target.contains(&path)
                && !self.donor.contains(&path)
            {
                notes.push(format!("{c}: the template's, which no archive has"));
                continue;
            }
            self.clip(&c)?;
        }
        let mut lists = vec![];
        if let Some(states) = cfg.named("states") {
            collect_sound_lists(states, &mut lists);
        }
        for (kind, name) in lists {
            self.sound(kind, &name)?;
        }
        Ok(())
    }
}

/// How a state plays its hands clip: a frame's length (milliseconds: 30
/// frames a second, the reload in `reload_time`, the draw in `show_time`,
/// the holster in `hide_time`, as `computed_*_animation_time_scale`) and
/// the hands' IK target as it starts (the draw from the hands' own place,
/// as a holster leaves them; anything else from the idle's locator).
fn state_playback(cfg: &V, state: &str, hands_name: &str, hands: &Clip) -> Result<(f32, Target)> {
    let frame = 1000.0 / 30.0;
    let length = |key: &str| -> Result<Option<f32>> {
        Ok(match get(cfg, &format!("parameters.{key}")) {
            Some(V::Float(t)) => Some(*t),
            Some(V::Integer(t)) => Some(*t as f32),
            None => None,
            Some(other) => bail!("parameters.{key} is {other:?}"),
        })
    };
    let lasting = match state {
        "reload" if hands_is_tactical(hands_name) => length("tactical_reload_time")?
            .map(Some)
            .unwrap_or(length("reload_time")?),
        "reload" => length("reload_time")?,
        "show" => length("show_time")?,
        "hide" => length("hide_time")?,
        _ => None,
    };
    let milliseconds = match lasting {
        Some(seconds) => seconds * 1000.0 / hands.duration(),
        None => frame,
    };
    let start = if state == "show" {
        Target::Own
    } else {
        Target::Locator(super::hands::Locator::Idle)
    };
    Ok((milliseconds, start))
}

/// `gameplay/items/weapons/wpn_<name>.options`'s `<name>`.
fn gun_name(config: &str) -> Result<&str> {
    config
        .rsplit('/')
        .next()
        .and_then(|f| f.strip_suffix(".options"))
        .and_then(|f| f.strip_prefix("wpn_"))
        .with_context(|| format!("{config} is not a wpn_<name>.options"))
}

/// Two guns whose grips are turned this far apart (radians) or more, or
/// further apart than [`ON_THE_GUN`], are held otherwise by one clip: one
/// degree.
const REGRIP_TURN: f32 = 0.0175;

/// Two guns that play one hands clip may need its hands this far apart
/// (metres) at most: the clip ships as the first makes it.
const SHARED_HANDS: f32 = 0.005;

/// A hands clip whose hands are never further than this from the gun's
/// contact bones (metres) holds the gun as it is: 0.26g's own clips and
/// patch 19's 0.29a3 ones keep them within 0.1 mm.
const ON_THE_GUN: f32 = 0.001;

/// Two first-person stances that hold the gun within this of each other in
/// the view (metres, radians) are one: the later builds' rifle stance is
/// 0.26g's there (to 1 mm and 0.1 degrees), their pistol stance 22 cm off.
const SAME_STANCE: (f32, f32) = (0.01, 0.0175);

fn collect_sound_lists(v: &V, out: &mut Vec<(i32, String)>) {
    if let V::Named(fields) = v {
        for f in fields {
            if f.name == "sounds" {
                for view in ["first_view", "third_view"] {
                    if let Some(V::Indexed(list)) = f.value.named(view) {
                        for pair in list {
                            if let V::Indexed(p) = pair
                                && let [V::Integer(k), V::String(n)] = p.as_slice()
                            {
                                out.push((*k, n.clone()));
                            }
                        }
                    }
                }
            } else {
                collect_sound_lists(&f.value, out);
            }
        }
    }
}

/// `donor` without the keys `template`'s tables lack (0.31's `pitch`,
/// 0.29's `add_rms`: 0.26g's exe reads neither), the rest as it is.
pub fn known_keys_only(donor: &V, template: &V) -> V {
    match (donor, template) {
        (V::Named(d), V::Named(t)) => V::Named(
            d.iter()
                .filter_map(|f| {
                    let tf = t.iter().find(|x| x.name == f.name)?;
                    Some(field(&f.name, known_keys_only(&f.value, &tf.value)))
                })
                .collect(),
        ),
        (d, _) => d.clone(),
    }
}

/// A later build's material on 0.26g's effect keys (the extra ones left
/// out), for each stage it has; the native template has the same base
/// material and stages.
pub fn conform_material(donor: &V, template: &V) -> Result<V> {
    let mut out = donor.clone();
    let mut stages = 0;
    for stage in ["g_stage", "forward", "lighting"] {
        let Some(d) = get(donor, &format!("material.{stage}.effect")) else {
            continue;
        };
        stages += 1;
        let (V::Named(dk), Some(V::Named(tk))) =
            (d, get(template, &format!("material.{stage}.effect")))
        else {
            bail!("the native template has no {stage} effect");
        };
        for f in dk {
            if f.name.starts_with("texture_")
                && string_of(get(&f.value, "value")).is_some_and(|v| !v.is_empty())
            {
                ensure!(
                    tk.iter().any(|k| k.name == f.name),
                    "0.26g has no {stage} {}",
                    f.name
                );
            }
        }
        // The template's switches: 0.26g draws only the switch combinations
        // its own materials compile (a later build's combination hung the
        // lobby, skhid-srp's equipment-046), so a donor material takes the
        // native one's `use_*` values and keeps its own maps and constants.
        let effect = V::Named(
            dk.iter()
                .filter_map(|f| {
                    let native = tk.iter().find(|k| k.name == f.name)?;
                    let mut f = f.clone();
                    if let (Some(V::Boolean(_)), Some(own @ V::Boolean(_))) =
                        (f.value.named("value"), native.value.named("value"))
                    {
                        f.value.set_path("value", own.clone()).ok()?;
                    }
                    Some(f)
                })
                .collect(),
        );
        out.set_path(&format!("material.{stage}.effect"), effect)?;
    }
    ensure!(stages > 0, "material without an effect stage");
    Ok(out)
}

/// Keys skhid-srp's edit lists add to every weapon config (`weapon-camo-1`,
/// `weapon-decals-1`; the card's properties are written anew): a template
/// from the players' patches without them.
const EDIT_KEYS: [(&str, &str); 3] = [
    ("parameters", "camo_available"),
    ("parameters", "decal_available"),
    ("", "data"),
];

fn without_edit_keys(mut root: V) -> V {
    for (table, key) in EDIT_KEYS {
        let fields = if table.is_empty() {
            Some(&mut root)
        } else {
            root.named_mut(table)
        };
        if let Some(V::Named(fields)) = fields {
            fields.retain(|f| f.name != key);
        }
    }
    root
}

/// The port's rows in `items_dict` (each its template's row with the gun's
/// config, name, id and price) and one `items_compatibility` row a gun and
/// round, `compatibility_<gun>_<round>` (srp and the game take any name).
fn dictionary(dict: &mut V, port: &WeaponPort) -> Result<Vec<String>> {
    let V::Indexed(items) = dict.named_mut("items_dict").context("items_dict")? else {
        bail!("items_dict is not indexed");
    };
    for w in &port.weapons {
        let mut row = items
            .iter()
            .find(|v| string_of(v.named("cfg_name")) == Some(w.template.as_str()))
            .with_context(|| format!("no dictionary row for the template {}", w.template))?
            .clone();
        ensure!(
            !items
                .iter()
                .any(|v| v.named("dict_id") == Some(&V::Integer(w.dict_id))
                    || string_of(v.named("cfg_name")) == Some(w.config.as_str())
                    || string_of(v.named("name")) == Some(w.name.as_str())),
            "item {} ({}) is taken",
            w.dict_id,
            w.name
        );
        row.set_path("cfg_name", s(&w.config))?;
        row.set_path("name", s(&w.name))?;
        row.set_path("dict_id", V::Integer(w.dict_id))?;
        row.set_path("base_cost", V::Integer(w.base_cost))?;
        if row.named("is_premium").is_some() {
            row.set_path("is_premium", V::Boolean(w.premium))?;
        }
        items.push(row);
    }
    for a in &port.ammo_items {
        let mut row = items
            .iter()
            .find(|v| string_of(v.named("cfg_name")) == Some(a.template.as_str()))
            .with_context(|| format!("no dictionary row for the template {}", a.template))?
            .clone();
        ensure!(
            !items
                .iter()
                .any(|v| v.named("dict_id") == Some(&V::Integer(a.dict_id))
                    || string_of(v.named("cfg_name")) == Some(a.config.as_str())
                    || string_of(v.named("name")) == Some(a.name.as_str())),
            "item {} ({}) is taken",
            a.dict_id,
            a.name
        );
        row.set_path("cfg_name", s(&a.config))?;
        row.set_path("name", s(&a.name))?;
        row.set_path("dict_id", V::Integer(a.dict_id))?;
        row.set_path("base_cost", V::Integer(a.base_cost))?;
        if let Some(category) = a.category {
            row.set_path("item_category", V::Integer(category))?;
        }
        items.push(row);
    }
    let ids: BTreeSet<i32> = items
        .iter()
        .filter_map(|v| match v.named("dict_id") {
            Some(V::Integer(i)) => Some(*i),
            _ => None,
        })
        .collect();
    let V::Named(compat) = dict
        .named_mut("items_compatibility")
        .context("items_compatibility")?
    else {
        bail!("items_compatibility is not a table");
    };
    // Each row named by its pair, not the next free number: packs made
    // apart (each weapon batch its own) never take the same name.
    let mut added = vec![];
    for w in &port.weapons {
        for ammo in &w.ammo {
            ensure!(
                ids.contains(ammo) || port.external_ammo.contains(ammo),
                "{}: no ammunition item {ammo}",
                w.name
            );
            let name = format!("compatibility_{}_{ammo}", w.dict_id);
            ensure!(!compat.iter().any(|c| c.name == name), "{name} is taken");
            compat.push(field(
                &name,
                V::Named(vec![
                    field("second_item", V::Integer(*ammo)),
                    field("first_item", V::Integer(w.dict_id)),
                ]),
            ));
            added.push(name);
        }
    }
    Ok(added)
}

/// The text keys an item config names.
fn text_keys(cfg: &V) -> Vec<String> {
    [
        "ui_desc.text_descriptions.name",
        "ui_desc.text_descriptions.description",
    ]
    .iter()
    .filter_map(|k| string_of(get(cfg, k)).map(str::to_owned))
    .collect()
}

/// The languages a donor may have dictionaries for.
const DONOR_LANGUAGES: [&str; 6] = [
    "english",
    "russian",
    "ukrainian",
    "german",
    "polish",
    "original",
];

/// Builds `port`'s bundle at `output` from `donor` over `target_layers`
/// (the stock database first, then the patches players have):
/// `overlay/`, `port-manifest.json`, `icons/icons.json` and the lobby
/// cells, `kill-feed/` (the hud's images), `texts.tsv` (the keys the
/// configs name and the donor's texts: skhid-srp's localization tables
/// carry the texts).
pub fn build<D: Donor>(
    port: &WeaponPort,
    donor: &mut D,
    target_layers: &[PathBuf],
    output: &Path,
) -> Result<BuildReport> {
    port.check()?;
    ensure!(
        donor.build() == port.donor_build,
        "the donor is {:?}, the port's {:?}",
        donor.build(),
        port.donor_build
    );
    ensure!(
        port.modules.is_empty(),
        "modules are ported by `port-modules` (modules.rs)"
    );
    prepare_empty_output(output)?;
    let overlay = output.join("overlay");
    fs::create_dir_all(&overlay)?;
    let mut target = ResourceDb::open_layers(target_layers)?;
    let mut stock = ResourceDb::open(&target_layers[0])?;
    let file_values = port
        .weapons
        .iter()
        .flat_map(|w| w.file_values.clone())
        .collect();
    let mut carry = Carry::new(
        donor,
        &mut target,
        &overlay,
        format!(
            "converted:{}",
            serde_json::to_value(port.donor_build)?
                .as_str()
                .unwrap_or("?")
        ),
    );
    carry.file_values = file_values;
    let mut report = BuildReport::default();
    let natives: Vec<V> = stock
        .paths_with_prefix("gameplay/items/weapons/wpn_")
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into_iter()
        .map(|p| Ok(parse_config(&mut stock, &p, "native weapon")?.root))
        .collect::<Result<_>>()?;
    let schema = super::config::schema(&natives);
    let mut native_refs = super::resources::native_references(&natives);
    // Every weapon the players' files have (the stock database, the
    // patches, the packs built under this one): their kill feed icons.
    let mut live_icons: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    let target_weapons: Vec<String> = carry
        .target
        .paths_with_prefix("gameplay/items/weapons/wpn_")
        .filter(|p| p.ends_with(".options"))
        .map(str::to_owned)
        .collect();
    for path in target_weapons {
        let cfg = parse_config(carry.target, &path, "weapon")?.root;
        if let Some(V::Integer(icon)) = get(&cfg, "ui_desc.combat_log_icon") {
            live_icons.entry(*icon).or_default().push(path);
        }
    }
    super::icons::check_kill_feed(
        &port
            .weapons
            .iter()
            .map(|w| (w.name.as_str(), &w.kill_feed))
            .collect::<Vec<_>>(),
        &live_icons,
    )?;
    let mut configs: Vec<(&Weapon, V)> = vec![];
    for w in &port.weapons {
        ensure!(!carry.target.contains(&w.config), "{} exists", w.config);
        let donor_cfg = carry.donor.item_config(&w.donor_item)?;
        let template = if stock.contains(&w.template) {
            parse_config(&mut stock, &w.template, "native template")?.root
        } else {
            // A gun only the patches have (patch 19's Saiga-12K, the one
            // box-magazine wpn_asgn; its PKP and M4A1): its config without the
            // keys skhid-srp's edit lists add to every weapon (they add them
            // again).
            without_edit_keys(parse_config(carry.target, &w.template, "template")?.root)
        };
        let target: &ResourceDb = carry.target;
        let foreign = |clip: &str| -> bool {
            let path = clip.trim_start_matches("resources/");
            let set: Vec<&str> = path.splitn(5, '/').take(4).collect();
            set.len() == 4
                && target
                    .paths_with_prefix(&format!("{}/", set.join("/")))
                    .next()
                    .is_some()
                && !target.contains(&format!("{path}.b-spline"))
        };
        let (mut cfg, mut notes) = weapon_config(
            carry.donor.rules(),
            w,
            &donor_cfg,
            &template,
            &schema,
            &foreign,
        )
        .with_context(|| w.name.clone())?;
        let model = string_of(get(&cfg, "object.model"))
            .context("object.model")?
            .to_owned();
        carry.folder(&format!("models/{model}.skinned_model"))?;
        let skeleton = string_of(get(&cfg, "object.skeleton"))
            .context("object.skeleton")?
            .to_owned();
        carry.file(&format!("animations/skeletons/{skeleton}.skeleton"))?;
        carry
            .hands(
                &w.config, &mut cfg, &donor_cfg, &template, &model, &skeleton, &mut notes,
            )
            .with_context(|| format!("{}: the hands", w.name))?;
        carry
            .states(&cfg, &template, &mut notes)
            .with_context(|| w.name.clone())?;
        report.notes.insert(w.config.clone(), notes);
        configs.push((w, cfg));
    }
    let mut ammo_configs: Vec<(String, V)> = vec![];
    for a in &port.ammo_items {
        ensure!(!carry.target.contains(&a.config), "{} exists", a.config);
        let mut cfg = parse_config(carry.target, &a.template, "native round")?.root;
        native_refs.extend(super::resources::native_references([&cfg]));
        for (path, value) in &a.set {
            super::config::set_typed(&mut cfg, path, value).with_context(|| a.name.clone())?;
        }
        super::config::ammo_card(&mut cfg).with_context(|| a.name.clone())?;
        if let Some(icon) = &a.lobby_icon {
            cfg.set_path(
                "ui_desc.icon",
                V::Indexed(vec![
                    V::Integer(icon.row as i32),
                    V::Integer(icon.col as i32),
                ]),
            )?;
        }
        ammo_configs.push((a.config.clone(), cfg));
    }
    // Every resource a config names exists, in the target or the bundle.
    for (w, cfg) in &configs {
        let (target, written) = (&*carry.target, &carry.written);
        let exists = |file: &str| target.contains(file) || written.contains(file);
        super::resources::check_resources(&w.config, cfg, &exists, &native_refs)?;
    }
    // Every clip a config names animates the skeleton it is played on.
    {
        let overlay = carry.overlay;
        let target = &mut *carry.target;
        let mut read = |path: &str| -> Result<Option<Vec<u8>>> {
            let local = overlay.join(path);
            if local.is_file() {
                Ok(Some(fs::read(local)?))
            } else if target.contains(path) {
                Ok(Some(target.read(path)?))
            } else {
                Ok(None)
            }
        };
        let player = super::resources::skeleton_bones(
            &read(super::resources::PLAYER_SKELETON)?.context("the player's skeleton")?,
        )?;
        for (w, cfg) in &configs {
            let skeleton = format!(
                "animations/skeletons/{}.skeleton",
                string_of(get(cfg, "object.skeleton")).context("object.skeleton")?
            );
            let gun = super::resources::skeleton_bones(
                &read(&skeleton)?.with_context(|| skeleton.clone())?,
            )
            .with_context(|| skeleton.clone())?;
            let mut bones_of = |path: &str| -> Result<Option<BTreeSet<String>>> {
                read(path)?
                    .map(|b| super::resources::clip_bones(&b))
                    .transpose()
            };
            super::resources::check_clip_skeletons(&w.config, cfg, &gun, &player, &mut bones_of)?;
        }
    }
    let mut texts = BTreeSet::new();
    for (w, cfg) in &configs {
        texts.extend(text_keys(cfg));
        carry.config(&w.config, cfg.clone())?;
    }
    for (path, cfg) in &ammo_configs {
        let (target, written) = (&*carry.target, &carry.written);
        let exists = |file: &str| target.contains(file) || written.contains(file);
        super::resources::check_resources(path, cfg, &exists, &native_refs)?;
        texts.extend(text_keys(cfg));
        if let Some(key) = string_of(get(cfg, "ui_desc.ammo_indicator_name")) {
            texts.insert(key.to_owned());
        }
        carry.config(path, cfg.clone())?;
    }
    let mut dict = parse_config(carry.target, DICT, "0.26g dictionary")?;
    let compat = dictionary(&mut dict.root, port)?;
    carry.config(DICT, dict.root)?;

    // Texts: the keys, 0.26g's text where it has one, the donor's.
    let mut tsv = String::from("key\tlanguage\tlive\tdonor\n");
    for lang in DONOR_LANGUAGES {
        let path = format!("localization/{lang}/localization");
        let live = parse_config(carry.target, &path, "localization")
            .ok()
            .map(|c| c.root);
        let theirs = if carry.donor.contains(&path) {
            Some(carry.donor.config(&path)?)
        } else {
            None
        };
        for key in &texts {
            let find = |root: &Option<V>| -> Result<String> {
                Ok(match root {
                    Some(r) => crate::localization_026::string_of(r, key)?.unwrap_or_default(),
                    None => String::new(),
                })
            };
            let (l, d) = (find(&live)?, find(&theirs)?);
            tsv.push_str(&format!(
                "{key}\t{lang}\t{}\t{}\n",
                l.replace(['\t', '\n'], " "),
                d.replace(['\t', '\n'], " ")
            ));
        }
    }
    fs::write(output.join("texts.tsv"), tsv)?;

    // Icons.
    let icons_dir = output.join("icons");
    fs::create_dir_all(&icons_dir)?;
    let mut icons = vec![];
    for w in &port.weapons {
        if let Some(icon) = &w.lobby_icon {
            let symbol = "LobbyMenu_WeaponIcons";
            let name = format!("{symbol}-r{:02}c{:02}.png", icon.row, icon.col);
            fs::write(
                icons_dir.join(&name),
                erase_rects(
                    &carry
                        .donor
                        .lobby_cell(&icon.donor_png, icon.angle)
                        .with_context(|| icon.donor_png.clone())?,
                    &icon.erase,
                )
                .with_context(|| icon.donor_png.clone())?,
            )?;
            icons.push(json!({"symbol": symbol, "row": icon.row, "col": icon.col, "source": format!("icons/{name}"), "donor": icon.donor_png}));
        }
        if let Some(png) = &w.kill_feed.donor_png {
            let dest = output.join(kill_feed_name(w.kill_feed.icon));
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::write(
                dest,
                kill_feed_png(&carry.donor.read(png)?).with_context(|| png.clone())?,
            )?;
        }
    }
    for a in &port.ammo_items {
        if let Some(icon) = &a.lobby_icon {
            let symbol = "LobbyMenu_AmmoIcons";
            let name = format!("{symbol}-r{:02}c{:02}.png", icon.row, icon.col);
            let image = match &icon.file {
                Some(file) => {
                    fs::read(port.dir.join(file)).with_context(|| format!("reading {file}"))?
                }
                None => carry.donor.read(&icon.donor_png)?,
            };
            fs::write(
                icons_dir.join(&name),
                cell_png(&image).with_context(|| icon.donor_png.clone())?,
            )?;
            icons.push(json!({"symbol": symbol, "row": icon.row, "col": icon.col, "source": format!("icons/{name}"), "donor": icon.donor_png}));
        }
    }
    fs::write(
        icons_dir.join("icons.json"),
        serde_json::to_vec_pretty(&icons)?,
    )?;
    let Carry {
        mut files,
        reused,
        warnings,
        ..
    } = carry;
    report.notes.insert("files".into(), warnings);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "asset_id": port.id,
            "donor_build": port.donor_build,
            "files": files,
            "target": target_layers,
            "items": configs.iter().map(|(w, _)| w.config.clone()).chain(ammo_configs.iter().map(|(p, _)| p.clone())).collect::<Vec<_>>(),
            "compatibility": compat,
            "icons": icons,
            "reused_from_target": reused,
            "notes": report.notes,
        }))?,
    )?;
    crate::model_validation::validate_overlay_on(&mut target, &overlay)?;
    report.files = files.len();
    report.reused = reused.len();
    Ok(report)
}

/// Every string `from` of `v` made `to`.
fn rename_clip(v: &mut V, from: &str, to: &str) {
    match v {
        V::String(s) if s == from => *s = to.to_owned(),
        V::Named(fields) => fields
            .iter_mut()
            .for_each(|f| rename_clip(&mut f.value, from, to)),
        V::Indexed(items) => items.iter_mut().for_each(|i| rename_clip(i, from, to)),
        _ => {}
    }
}

/// A two-clip reload's tactical clip (`reload_tactic`), which plays in
/// `tactical_reload_time` where the gun has one (skhid-srp's exe patch 90).
fn hands_is_tactical(name: &str) -> bool {
    name.rsplit('/')
        .next()
        .is_some_and(|stem| stem.contains("tactic"))
}

/// A bundle of the firing composites an earlier port made (each reverb item
/// one outdoor collection, as patch 19 made them) with their donors' reverb
/// layers in place ([`super::reverb::relayer`]), and the files the new
/// layers name that the target lacks. `builds` are the donor builds'
/// archives, by the rows' build names (their composites are read from
/// them); `files` is the donor the carried files come from. A composite the
/// layers leave as it is is not shipped.
pub fn relayer_bundle<D: Donor>(
    rows: &[super::reverb::Relayer],
    builds: &mut BTreeMap<String, ResourceDb>,
    files: &mut D,
    target_layers: &[PathBuf],
    output: &Path,
) -> Result<BuildReport> {
    use super::reverb::{composite_file, relayer};
    prepare_empty_output(output)?;
    let overlay = output.join("overlay");
    fs::create_dir_all(&overlay)?;
    let mut target = ResourceDb::open_layers(target_layers)?;
    let files_build = files.build();
    let mut carry = Carry::new(
        files,
        &mut target,
        &overlay,
        format!(
            "converted:{}",
            serde_json::to_value(files_build)?.as_str().unwrap_or("?")
        ),
    );
    let mut report = BuildReport::default();
    let mut relayered = vec![];
    for row in rows {
        let path = composite_file(&row.composite);
        let live = parse_config(carry.target, &path, "the players' composite")?.root;
        let build = builds
            .get_mut(&row.build)
            .with_context(|| format!("{}: no build {}", row.composite, row.build))?;
        let donor_path = composite_file(&row.donor_composite);
        let donor = BinaryConfig::parse(&build.read(&donor_path)?)
            .with_context(|| format!("{} {donor_path}", row.build))?
            .root;
        // The reverb composites are the row's build's; the sounds' files
        // the target's, else the carried donor's.
        let mut read = |p: &str| -> Result<Option<V>> {
            if p.starts_with("sounds/composite/") {
                return match build.contains(p) {
                    true => Ok(Some(BinaryConfig::parse(&build.read(p)?)?.root)),
                    false => Ok(None),
                };
            }
            carry.read_config(p)
        };
        let new = relayer(&live, &donor, &mut read).with_context(|| row.composite.clone())?;
        if new == live {
            report
                .notes
                .entry("unchanged".into())
                .or_default()
                .push(row.composite.clone());
            continue;
        }
        carry.follow(&path, &new)?;
        carry.config(&path, new)?;
        relayered.push(path);
    }
    let Carry {
        mut files,
        reused,
        warnings,
        ..
    } = carry;
    report.notes.insert("files".into(), warnings);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    fs::write(
        output.join("port-manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "asset_id": "reverb-layers",
            "donor_build": files_build,
            "files": files,
            "target": target_layers,
            "items": [],
            "relayered": relayered,
            "reused_from_target": reused,
            "notes": report.notes,
        }))?,
    )?;
    crate::model_validation::validate_overlay_on(&mut target, &overlay)?;
    report.files = files.len();
    report.reused = reused.len();
    Ok(report)
}
