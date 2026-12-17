// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use vostok_resource_porter::armor;
use vostok_resource_porter::armour_069d;
use vostok_resource_porter::config_patch;
use vostok_resource_porter::dependency;
use vostok_resource_porter::map_compare;
use vostok_resource_porter::map_port;
use vostok_resource_porter::material_conversion::MaterialCatalog;
use vostok_resource_porter::material_patch;
use vostok_resource_porter::maya_binary;
use vostok_resource_porter::resource_copy_patch;
use vostok_resource_porter::soc;
use vostok_resource_porter::soc_addon;
use vostok_resource_porter::static_basis_patch;
use vostok_resource_porter::stk2_content;
use vostok_resource_porter::target_native_map;
use vostok_resource_porter::terrain_surface_patch;
use vostok_resource_porter::weapon;
use vostok_resource_porter::{
    ArmorPortManifest, BinaryConfig, ConfigValue, MapPortManifest, PlayableLobbyManifest,
    PortManifest, ResourceDb, Stk2ContentManifest, Stk2MapSliceManifest, TargetNativeMapManifest,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print a stable summary of a resources.db archive.
    Inventory {
        #[arg(long)]
        db: PathBuf,
    },
    /// List virtual resource paths, optionally restricted to a prefix.
    List {
        #[arg(long)]
        db: PathBuf,
        #[arg(long, default_value = "")]
        prefix: String,
        /// Also each file's size and stored CRC-32, tab-separated.
        #[arg(long)]
        long: bool,
    },
    /// Print archive metadata for one virtual resource path.
    Stat {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        path: String,
    },
    /// Decode a self-describing binary config for investigation.
    DumpConfig {
        #[arg(long)]
        file: PathBuf,
        /// Print one stable path/value pair per scalar leaf.
        #[arg(long)]
        leaves: bool,
    },
    /// Decode a self-describing binary config directly from a resources.db.
    DumpDbConfig {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        path: String,
        /// Print one stable path/value pair per scalar leaf.
        #[arg(long)]
        leaves: bool,
    },
    /// Compare decoded project trees and independently resolved resource graphs.
    CompareMapStructures {
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_project: String,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        donor_project: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Rank target-build material templates for one donor material.
    RankMaterialTemplates {
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        donor_path: String,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// One static model of the surfaces of several, each moved by its own
    /// translation: an optic on a weapon's mount with the mount's rail, or a
    /// separate reticle model baked into an aimed model as a surface.
    ComposeModel {
        /// A model directory with its translation and the surfaces taken:
        /// DIR[=TX,TY,TZ][:SURFACE,...] (all of LOD0 without a list).
        #[arg(long = "part", required = true)]
        parts: Vec<String>,
        /// A material name renamed in the composed settings: FROM=TO.
        #[arg(long = "material")]
        materials: Vec<String>,
        /// The composed model's directory (a new one).
        #[arg(long)]
        output: PathBuf,
    },
    /// Rebuild selected materials through explicit target-build templates.
    BuildMaterialPatch {
        /// Database containing the effective materials to convert.
        #[arg(long)]
        source_db: PathBuf,
        /// Target-build database containing the shader-compatible templates.
        #[arg(long)]
        target_db: PathBuf,
        /// Material mapping in RESOURCE_PATH=TEMPLATE_PATH form.
        #[arg(long = "material", required = true)]
        materials: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Patch existing boolean leaves in one self-describing binary config.
    BuildConfigPatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        resource: String,
        /// Boolean patch in CONFIG_PATH=true|false form.
        #[arg(long = "set-bool")]
        boolean_patches: Vec<String>,
        /// Retain only the last COUNT entries of an indexed config table.
        #[arg(long = "retain-indexed-suffix")]
        retained_indexed_suffixes: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Replace packed static-model vertex bases below a prefix with a flat diagnostic basis.
    BuildFlatStaticBasisPatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Flatten static-model vertex heights below a prefix for depth diagnostics.
    BuildFlatStaticHeightPatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Restore the native v0.100b alpha contract in packed static vertex bases.
    BuildCanonicalStaticBasisAlphaPatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Scale packed static-model UVs below a prefix for sampling diagnostics.
    BuildStaticUvScalePatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        scale: f32,
        #[arg(long)]
        output: PathBuf,
    },
    /// Merge every terrain cell into one surface and apply the native model contract.
    BuildSingleSurfaceTerrainPatch {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        source_prefix: String,
        #[arg(long)]
        target_prefix: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        material: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Copy exact resources from one database to new virtual paths.
    BuildResourceCopyPatch {
        #[arg(long)]
        source_db: PathBuf,
        /// Exact resource copy in SOURCE=DESTINATION form.
        #[arg(long = "copy", required = true)]
        copies: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Hold bones of retail clips at another clip's pose, as a content pack:
    /// their constant curves are rewritten in place (anything else is refused),
    /// and with --inside-model the held bones must stay inside one bone's box.
    BuildClipPosePatch {
        /// The stock resources.db.
        #[arg(long)]
        base_db: PathBuf,
        /// An earlier `resources.db.patch_<n>` over it (repeatable).
        #[arg(long = "base-patch")]
        base_patches: Vec<PathBuf>,
        /// A clip to rewrite, without extension (repeatable).
        #[arg(long = "clip", required = true)]
        clips: Vec<String>,
        /// A bone to hold (repeatable).
        #[arg(long = "bone", required = true)]
        bones: Vec<String>,
        /// The clip, without extension, whose pose the bones take.
        #[arg(long)]
        reference: String,
        /// The reference clip's time (frames) to take the pose at.
        #[arg(long, default_value_t = 0.0)]
        time: f32,
        /// A rigid `.skinned_model` folder to pose the rewritten clips on.
        #[arg(long, requires = "inside_bone")]
        inside_model: Option<String>,
        /// The model bone whose vertices must bound the held bones' vertices.
        #[arg(long, requires = "inside_model")]
        inside_bone: Option<String>,
        /// The pack folder to write (`pack.json`, `files/`).
        #[arg(long)]
        pack_dir: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        version: String,
        #[arg(long)]
        force: bool,
    },
    /// Inspect a Maya Binary scene's skin-cluster influences and weights.
    InspectMayaSkin {
        #[arg(long)]
        scene: PathBuf,
        /// Compiled static model archive used to measure vertex correspondence.
        #[arg(long)]
        static_model: Option<PathBuf>,
    },
    /// Extract one virtual file from a resource archive.
    Extract {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        path: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Produce a recursive best-effort dependency report for resource roots.
    Scan {
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long = "donor-patch")]
        donor_patches: Vec<PathBuf>,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long = "target-patch")]
        target_patches: Vec<PathBuf>,
        #[arg(long = "root", required = true)]
        roots: Vec<String>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Port later builds' weapons to v0.26g from a port manifest
    /// (`ports/weapons-*.json`; docs/weapons-026.md): a bundle for
    /// `pack from-bundle`.
    PortWeapons {
        #[arg(long)]
        manifest: PathBuf,
        /// The donor build: a resources.db or a `.split` list of volumes.
        #[arg(long)]
        donor: PathBuf,
        /// The stock 0.26g resources.db.
        #[arg(long)]
        target_db: PathBuf,
        /// The patches players have, in mount order.
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// A 0.69d0 weapon port: `port-weapons` with 0.69d0 as the donor (its
    /// guns' composed models, PBR materials) and its sidecar
    /// (`ports/donor-weapons-*.json`: rigs, modules left out, new rounds).
    #[command(name = "port-weapons-069d")]
    PortWeapons069d {
        #[arg(long)]
        manifest: PathBuf,
        /// The donor sidecar.
        #[arg(long)]
        donor_spec: PathBuf,
        /// An archive of the 0.69d0 files the guns draw, with
        /// `gameplay/game.options` (`scripts/weapons-069d-donor.py`).
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// 0.69d0's module system for 0.26g's guns (docs/modules-069d-026.md): each sidecar gun's
    /// whole and bare bodies, every module as a static model, the modules table and the check
    /// against 0.69d0.
    PortModules {
        /// The bundle's id (the pack's).
        #[arg(long)]
        id: String,
        /// The remodel sidecar (skhid-srp's scripts/remodel-069/remodel-069d.json).
        #[arg(long)]
        donor_spec: PathBuf,
        /// The live items of the sidecar's guns (items.tsv beside it).
        #[arg(long)]
        items: PathBuf,
        /// Camouflage items that dress a live weapon as one of 0.69d0's paints of it (skhid-srp's
        /// scripts/weapon-own-camo/camouflages.tsv): a gun record each, keyed by its own dict id,
        /// after the live items'.
        #[arg(long)]
        paints: Option<PathBuf>,
        /// The fitted modules' dict ids (skhid-srp's scripts/weapon-modules/ids.tsv).
        #[arg(long)]
        ids: PathBuf,
        /// Only these 0.69d0 items (a quick build).
        #[arg(long)]
        only: Vec<String>,
        /// The scope pairs released before the modules table (skhid-srp's
        /// scripts/scope-fits/released-pairs.tsv): one 0.69d0 does not give is a legacy row.
        #[arg(long)]
        released: Option<PathBuf>,
        /// A folder for the check's pictures: each gun and fit as 0.69d0 places it (left) and
        /// as the table and the bundle draw it (right), <item>/<module>.png.
        #[arg(long)]
        renders: Option<PathBuf>,
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Live guns remodelled on 0.69d0's models (`donor_069d::remodel_069d`):
    /// the sidecar's guns, each at its `model_path`; models, materials and
    /// textures only, for `pack from-bundle`.
    #[command(name = "remodel-weapons-069d")]
    RemodelWeapons069d {
        /// The bundle's id (the pack's).
        #[arg(long)]
        id: String,
        /// The sidecar (`ports/remodel-*.json`).
        #[arg(long)]
        donor_spec: PathBuf,
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Live guns' one-clip reloads (0.26g's state 303) as two-clip ones
    /// (314) with a donor's tactical clips, from a
    /// `ports/tactical-reload-*.json`: a bundle for `pack from-bundle`.
    #[command(name = "port-tactical-reload")]
    PortTacticalReload {
        #[arg(long)]
        manifest: PathBuf,
        /// The port's donor build: 0.29a3's `.split` or `resources.db`;
        /// 0.69d0's archive of the files the reloads name, with
        /// `gameplay/game.options` (`scripts/weapons-069d-donor.py --reload`).
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// A live gun's animations of the listed states from a later build, the
    /// same rig (`ports/animations-*.json`): a bundle for `pack from-bundle`.
    #[command(name = "port-animation-set")]
    PortAnimationSet {
        #[arg(long)]
        manifest: PathBuf,
        /// The donor build: 0.29a3's `.split`; 0.69d0's archive of the files
        /// the states and models name, with `gameplay/game.options`.
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Port 0.69d0's muzzle devices (flash hiders, brakes) and fit them to
    /// our guns from a manifest (`ports/muzzle-devices-069d.json`;
    /// docs/muzzles-069d-026.md): a bundle for `pack from-bundle`, the guns'
    /// edit list, the device texts and per-gun renders.
    PortMuzzles {
        #[arg(long)]
        manifest: PathBuf,
        /// 0.69d0's files: a resources.db of them (the build's split
        /// volumes extracted, `pack-donor-tree`).
        #[arg(long)]
        donor: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Lay the donors' reverb layers into the firing composites an earlier
    /// port made (a list like `ports/weapons-reverb-layers.tsv`;
    /// docs/weapons-026.md): a bundle for `pack from-bundle`.
    RelayerWeapons {
        /// `<composite>\t<build>\t<donor composite>` rows.
        #[arg(long)]
        list: PathBuf,
        /// A donor build's archive, `<build>=<resources.db or .split>`
        /// (repeatable): its composites are read from it.
        #[arg(long = "build", required = true)]
        builds: Vec<String>,
        /// The donor the new layers' files come from (0.29a3: patch 19's).
        #[arg(long)]
        files_donor: PathBuf,
        /// The stock 0.26g resources.db.
        #[arg(long)]
        target_db: PathBuf,
        /// The patches players have, in mount order.
        #[arg(long)]
        target_patch: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// A side view of a model's meshes (`<model>/render/*/converted_model`
    /// of a folder): a weapon's verification render.
    RenderWeapon {
        /// The model folder (`.../<name>.skinned_model` or `.model`).
        #[arg(long)]
        model: PathBuf,
        #[arg(long, default_value_t = 1200)]
        width: usize,
        #[arg(long)]
        output: PathBuf,
    },
    /// Where a weapon's hands are against its gun, as 0.26g composes them:
    /// per hands clip, each hand's distance from the gun's contact bone of
    /// that hand (`weapons_026::hands`), on the first-person stance of the
    /// gun's `user_animations` set or on `--stance`.
    HandContact {
        /// The stock resources.db, then patches over it, in order.
        #[arg(long = "db", required = true)]
        dbs: Vec<PathBuf>,
        /// Folders of loose files over the archives (a pack's `files`, a
        /// bundle's `overlay`); the first that has a file serves it.
        #[arg(long = "files")]
        files: Vec<PathBuf>,
        /// The weapon config (`gameplay/items/weapons/wpn_<name>.options`).
        #[arg(long)]
        config: String,
        /// A body clip (no extension) to stand on instead.
        #[arg(long)]
        stance: Option<String>,
    },
    /// Compare a weapon bundle with files players have (a patch), file by
    /// file; exits non-zero on an unexplained difference.
    CompareWeapons {
        #[arg(long)]
        bundle: PathBuf,
        /// The archive (or archives, laid over one another) to compare with.
        #[arg(long, required = true)]
        reference: Vec<PathBuf>,
        /// Known differences (`ports/*.known.tsv`).
        #[arg(long)]
        known: Option<PathBuf>,
        /// Writes every row here (TSV).
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Build a new-weapon overlay bundle from a declarative manifest.
    BuildWeapon {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Build an old-schema armor bundle around a converted STK2 skinned model.
    BuildArmor {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_model_archive: PathBuf,
        /// Maya Binary scene supplying skin weights for a static donor model.
        #[arg(long)]
        donor_maya_scene: Option<PathBuf>,
        /// Directory containing source TGA files declared by the armor manifest.
        #[arg(long)]
        donor_texture_dir: Option<PathBuf>,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Bring 0.69d armour pieces (models, materials, textures) to the native
    /// 0.26g player, at the donor's paths, measuring their fit (a manifest of
    /// `ports/survarium-069d-*-to-026g.json`).
    #[command(name = "build-armour-069d")]
    BuildArmour069d {
        #[arg(long)]
        manifest: PathBuf,
        /// The 0.69d resources the pieces use, extracted at their archive paths.
        #[arg(long)]
        source_root: PathBuf,
        /// The stock 0.26g resources.db.
        #[arg(long)]
        target_db: PathBuf,
        /// Released `resources.db.patch_<n>` over it (repeatable).
        #[arg(long = "patch")]
        patches: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// The camouflage maps 0.69d ships for released vests and trousers whose
    /// donor had none (`_aoac`, `_camo`, `_camo_nmap`, `_camo_smap`; a manifest
    /// `ports/survarium-069d-camo-maps-to-026g.json`).
    #[command(name = "build-camo-maps-069d")]
    BuildCamoMaps069d {
        #[arg(long)]
        manifest: PathBuf,
        /// 0.69d's diffuse maps and their camouflage maps, extracted at their archive paths.
        #[arg(long)]
        source_root: PathBuf,
        /// The stock 0.26g resources.db.
        #[arg(long)]
        target_db: PathBuf,
        /// Released `resources.db.patch_<n>` over it (repeatable).
        #[arg(long = "patch")]
        patches: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Build three rigid STK2 weapon items and optionally replace the v0.100b lobby scene.
    BuildStk2Content {
        #[arg(long)]
        manifest: PathBuf,
        /// Root containing the extracted STK2 `exported/` and `sources/` trees.
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Build only the weapon content and leave the target lobby project unchanged.
        #[arg(long)]
        preserve_lobby: bool,
    },
    /// Build the STK2 lobby scene as a 0.26g lobby project, a content pack
    /// (pack.json and files/) in a new folder.
    #[command(name = "build-stk2-lobby-026")]
    BuildStk2Lobby026 {
        #[arg(long)]
        manifest: PathBuf,
        /// The folder holding the extracted `STK2/xr2-*/resources` trees the
        /// manifest names.
        #[arg(long)]
        stk2_root: PathBuf,
        /// The 0.26g resources.db (templates; the pack's paths must be new).
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Scratch space for the texture conversions.
        #[arg(long)]
        work: PathBuf,
        /// Only write the STK2 textures needed to this file (nothing made).
        #[arg(long)]
        list_textures: Option<PathBuf>,
    },
    /// Add reviewed retail Survarium maps to 0.26g using native shaders, with
    /// optional original fog compatibility for 0.21d maps.
    #[command(name = "build-survarium-maps-026", alias = "build-survarium021-maps")]
    BuildSurvarium021Maps {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        server_donor_db: Option<PathBuf>,
        #[arg(long)]
        target_db: PathBuf,
        /// A `resources.db.patch_<n>` players have over the target
        /// (repeatable): the weather shaders are converted over the bytes
        /// the game loads.
        #[arg(long = "shader-base-patch")]
        shader_base_patches: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Bring a 0.69d map, or a 0.69d or 0.46c2 lobby scene, down to 0.26g
    /// (donor: a `.split` volume list; the manifest's `map` or `lobby` says which).
    #[command(name = "build-survarium-069d-map", visible_alias = "build-survarium-later-scene")]
    BuildSurvarium069dMap {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        /// A published resources.db patch mounted over the target for the
        /// manifest's `modes` (repeatable, in the manifest's order).
        #[arg(long = "published-patch")]
        published_patches: Vec<PathBuf>,
        /// A built 0.69d pack listed before this map (repeatable, in skhid-srp's
        /// release/content.tsv order): a texture it ships with the same bytes and options is
        /// drawn from it, and the bundle's shared-packs.json says the map requires it.
        #[arg(long = "shared-pack")]
        shared_packs: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Print the fingerprint of a `.split` volume list.
    SplitFingerprint {
        #[arg(long)]
        split: PathBuf,
    },
    /// A map of a build near 0.26g (0.29 to 0.45) as a content pack, from the
    /// donor's own projects (one manifest per map).
    BuildSurvariumNearMap {
        #[arg(long)]
        manifest: PathBuf,
        /// A file naming the donor build's archives, one a line, bottom first.
        #[arg(long)]
        donor: PathBuf,
        /// A file naming what players have: the stock resources.db, then
        /// every offered patch in order.
        #[arg(long)]
        shipped: PathBuf,
        /// The pack folder to write (must be new).
        #[arg(long)]
        output: PathBuf,
        /// Materials keep switch sets players' materials do not use, instead
        /// of taking the nearest set with shader programs: a build for
        /// finding the programs the game then asks for, not one to ship.
        #[arg(long)]
        keep_switch_sets: bool,
        /// A file naming shader programs the game asked for and lacks (the
        /// asserts of a headless load): each is supplied from the donor's
        /// own blobs where 0.26g can feed it.
        #[arg(long)]
        programs: Option<PathBuf>,
        /// Supply every shader program of the donor's that players lack and
        /// 0.26g can feed, at its 0.26g key: whatever 0.26g computes for the
        /// donor's own materials and meshes, the donor computed too.
        #[arg(long)]
        donor_programs: bool,
    },
    /// Shader macros a client patch makes 0.26g set, as a content pack: the
    /// families' masks read them, players' programs under their wider keys,
    /// the donors' programs players lack where 0.26g feeds them (one
    /// manifest; two donors must agree byte for byte on a key both have).
    BuildShaderMacroPack {
        #[arg(long)]
        manifest: PathBuf,
        /// A file naming a donor build's archives, one a line, bottom first;
        /// once for each of the manifest's donor key orders.
        #[arg(long, required = true)]
        donor: Vec<PathBuf>,
        /// A file naming what players have: the stock resources.db, then
        /// every offered patch in order.
        #[arg(long)]
        shipped: PathBuf,
        /// The pack folder to write (must be new).
        #[arg(long)]
        output: PathBuf,
    },
    /// Add Team Deathmatch (mode 4) variants of a 0.21 maps pack's battery
    /// maps to the pack, in place: the battery project without the battery
    /// game (as 0.26g's own TDM projects are), the native TDM options with
    /// the port's substitutions, their maps_dict ids.
    #[command(name = "add-021d-deathmatch")]
    Add021dDeathmatch {
        /// The pack folder (pack.json, files/), changed in place.
        #[arg(long)]
        pack: PathBuf,
        /// The stock 0.26g resources.db (the native TDM projects and options).
        #[arg(long)]
        target_db: PathBuf,
        /// `<level>:<weather>:<maps_dict id>` (repeatable), e.g. level_03:day:152.
        #[arg(long = "variant", required = true)]
        variants: Vec<vostok_resource_porter::deathmatch_021d::Variant>,
        /// The pack's new version.
        #[arg(long)]
        version: String,
    },
    /// Another weather of a shipped 0.21 map as a content pack: the shipped
    /// day projects with the donor weather's environment, weather objects and
    /// lighting, its 0.21 conversions (weather_021d.rs).
    #[command(name = "build-021d-weather")]
    Build021dWeather {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        /// The stock 0.26g resources.db.
        #[arg(long)]
        target_db: PathBuf,
        /// A patch the packs are composed over (repeatable; release/content.tsv's base rows).
        #[arg(long = "base-patch")]
        base_patches: Vec<PathBuf>,
        /// Every patch players have (repeatable).
        #[arg(long = "live-patch", required = true)]
        live_patches: Vec<PathBuf>,
        /// A new folder for the importer's bundle and the checks.
        #[arg(long)]
        work: PathBuf,
        /// The new pack folder.
        #[arg(long)]
        output: PathBuf,
        /// Day projects/options rebuilt from the content source manifest.
        #[arg(long)]
        project_source: Option<PathBuf>,
    },
    /// An earlier build's effects (particles with their materials and textures)
    /// as 0.26g resources under ported/<build>, a bundle for `pack from-bundle`.
    PortEffects {
        #[arg(long)]
        donor_db: PathBuf,
        /// The stock 0.26g resources.db: the templates and particle defaults.
        #[arg(long)]
        target_db: PathBuf,
        /// The donor build, as a map manifest names it (0.11e, 0.21d, ...).
        #[arg(long)]
        source_build: String,
        /// A donor particle path (repeatable).
        #[arg(long = "particle", required = true)]
        particles: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Give native 0.26g School an overcast environment and map-wide volume fog.
    BuildSurvarium026Fog {
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Build a complete cross-version map overlay from a dependency closure.
    BuildMap {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Move the client project's camera onto the spawn, where the
        /// offline client inserts the player.
        #[arg(long)]
        camera_at_spawn: bool,
    },
    /// List the models a donor client project references under a prefix that
    /// the target ships differently (or not at all): candidates for a map
    /// manifest's `relocated_donor_models`.
    ListRelocatableModels {
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        client_project: String,
        #[arg(long, default_value = "level/")]
        prefix: String,
    },
    /// Reconstruct a newer map through explicit v0.100b ABI adapters.
    BuildTargetNativeMap {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        donor_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        compatibility_db: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Clone the presentation lobby into a separate multiplayer map and generate server logic.
    BuildPlayableLobby {
        #[arg(long)]
        manifest: PathBuf,
        /// Database containing the already ported lobby visuals.
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Build a playable, explicitly derived map slice around converted STK2 static models.
    BuildStk2MapSlice {
        #[arg(long)]
        manifest: PathBuf,
        /// Root containing the extracted STK2 `exported/` tree.
        #[arg(long)]
        source_root: PathBuf,
        /// Optional Survarium database supplying ambient OGG payloads declared
        /// by the map manifest.
        #[arg(long)]
        sound_donor_db: Option<PathBuf>,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Summarise a packed retail X-Ray installation.
    SocInventory {
        /// Installation holding root `gamedata.db*` or split archive directories.
        #[arg(long)]
        install_root: PathBuf,
        /// Restrict the listing to names starting with this prefix.
        #[arg(long, default_value = "")]
        prefix: String,
        /// Print every matching name instead of a count.
        #[arg(long)]
        list: bool,
        /// List gamemtl.xr materials with their behaviour flags.
        #[arg(long)]
        list_game_materials: bool,
        /// Write each archive's decoded file table here for inspection.
        #[arg(long)]
        dump_tables: Option<PathBuf>,
    },
    /// Decode one X-Ray level and report what a port would contain.
    ///
    /// Needs no target database, so it can run against a bare installation.
    SocProbeLevel {
        /// A retail installation, or an unpacked `gamedata` tree.
        #[arg(long)]
        source_root: PathBuf,
        /// Level directory name, or `all` to probe every level.
        #[arg(long)]
        level: String,
        /// Write the full report here as JSON.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Report places on a level's collision mesh where a player can stand.
    ///
    /// A converted map inherits no spawn points, and the centre of its
    /// bounding box is not ground -- for `mp_pool` it is the bottom of the
    /// pool. Ranked widest-ground first.
    SocSpawnCandidates {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
        /// Grid resolution in world units.
        #[arg(long, default_value_t = 2.0)]
        cell: f32,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// List the collision under one point, in the order a falling player meets it.
    ///
    /// The question every "I fell through the map" report actually asks: is
    /// there a floor here, what is it made of, and does the port keep it?
    /// Each triangle whose footprint covers the point is reported with the
    /// height it sits at, its source material, and whether that material is
    /// passable -- because a passable triangle is dropped from the converted
    /// collision, and a spawn standing on one has nothing to stand on.
    SocProbeGround {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
        /// World x of the point to look under.
        #[arg(long, allow_hyphen_values = true)]
        x: f32,
        /// World z of the point to look under.
        #[arg(long, allow_hyphen_values = true)]
        z: f32,
    },
    /// Measure one level's merged surfaces: extent, UV range, facing.
    ///
    /// Turns "the texture tiles wrong" into numbers: the UV range says how
    /// many times a texture repeats, and the facing histogram says whether a
    /// surface is a flat plane or the walls of a volume.
    SocSurfaceStats {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
        /// Only report surfaces whose shader name contains this.
        #[arg(long)]
        shader: Option<String>,
        /// Only report surfaces whose triangles cover this world X coordinate.
        #[arg(long, requires = "z", allow_hyphen_values = true)]
        x: Option<f32>,
        /// Only report surfaces whose triangles cover this world Z coordinate.
        #[arg(long, requires = "x", allow_hyphen_values = true)]
        z: Option<f32>,
    },
    /// Report each shared vertex buffer.s declaration.
    SocAuditBuffers {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
    },
    /// Report which OGF chunks each visual kind carries.
    ///
    /// A visual the converter declines may be a grouping node that loses
    /// nothing, or may hold its geometry in embedded children. This says which.
    SocAuditVisuals {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
    },
    /// Extract one file from a Shadow of Chernobyl installation or gamedata tree.
    SocExtract {
        #[arg(long)]
        source_root: PathBuf,
        /// Archive-relative path, e.g. `levels/l01_escape/level.spawn`.
        #[arg(long)]
        path: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Decode a motion bank and report the motions and bones it carries.
    ///
    /// The bank names its own bones, so this needs no actor model: it answers
    /// "does this animation exist, on which bones, for how long" directly.
    SocProbeMotions {
        #[arg(long)]
        source_root: PathBuf,
        /// Archive-relative bank path, e.g. `meshes/actors/mp_stalker.omf`.
        #[arg(long)]
        bank: String,
        /// Restrict the motion listing to names starting with this prefix.
        #[arg(long, default_value = "")]
        prefix: String,
        /// Report this motion's per-bone tracks instead of the listing.
        #[arg(long)]
        motion: Option<String>,
    },
    /// Retarget one Shadow of Chernobyl motion onto the v0.100b character rig.
    ///
    /// Writes `<output>.b-spline` and `<output>.bones_names`, the pair the
    /// engine loads as one `animation_class` resource.
    SocRetargetMotion {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        /// Motion bank, e.g. `meshes/actors/mp_stalker.omf`.
        #[arg(long)]
        bank: String,
        /// An actor model bound to that bank, for its rest pose.
        #[arg(long)]
        model: String,
        /// Motion name, e.g. `cl_run_fwd_0`.
        #[arg(long)]
        motion: String,
        /// Target rest pose.
        #[arg(
            long,
            default_value = "models/character/human/base/base_character_boot.skinned_model/render/bind_pose"
        )]
        bind_pose: String,
        /// Target bone hierarchy.
        #[arg(long, default_value = "animations/skeletons/scavengers_01.skeleton")]
        skeleton: String,
        /// Output path without an extension.
        #[arg(long)]
        output: PathBuf,
        /// Also report where this frame's pose lands in both rigs.
        #[arg(long)]
        compare_frame: Option<u32>,
    },
    /// Report an actor model's bone hierarchy and rest pose.
    ///
    /// The rest pose is what a retarget measures against: a motion key
    /// replaces a bone's local frame, so the difference between two rigs is
    /// the difference between the poses they were bound in.
    SocProbeSkeleton {
        #[arg(long)]
        source_root: PathBuf,
        /// Archive-relative model path, e.g. `meshes/actors/mp_stalker.ogf`.
        #[arg(long)]
        model: String,
        /// Also report which of this bank's bones the model carries.
        #[arg(long)]
        bank: Option<String>,
    },
    /// Report which blender class every shader a level binds resolves to.
    ///
    /// Cross-checks the converter's reviewed render-family table against what
    /// `shaders.xr` actually records.
    SocAuditShaders {
        #[arg(long)]
        source_root: PathBuf,
        /// Level directory name, or `all`.
        #[arg(long, default_value = "all")]
        level: String,
    },
    /// Convert a compiled Shadow of Chernobyl level into a v0.100b bundle.
    BuildSocMap {
        #[arg(long)]
        manifest: PathBuf,
        /// Root of an unpacked Shadow of Chernobyl `gamedata` tree.
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Move the client project's camera onto the spawn, where the
        /// offline client inserts the player.
        #[arg(long)]
        camera_at_spawn: bool,
    },
    /// Build an optional meadow, flower-island, lighting and victory-item layer for an X-Ray map.
    BuildSocMapAddon {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        level: String,
        /// Effective converted map database to patch.
        #[arg(long)]
        base_db: PathBuf,
        #[arg(long)]
        flower_png: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// About 2.2 tufts per square metre over the Training Camp bowl, its
        /// slopes and the fade into the forest: v2's density over the
        /// whole meadow rather than the fenced rectangle.
        #[arg(long, default_value_t = 50000)]
        grass_limit: usize,
        #[arg(long, default_value_t = 32400)]
        conifer_limit: usize,
        /// Centre of the wildflower island. The retail Steam Training Camp
        /// has only four standable cells around the earlier [-40, 189]; the
        /// nearest island with room for a full meadow is [-12, 138].
        #[arg(long, default_value_t = -12.0, allow_hyphen_values = true)]
        flower_center_x: f32,
        #[arg(long, default_value_t = 138.0, allow_hyphen_values = true)]
        flower_center_z: f32,
        #[arg(long, default_value_t = 30.0)]
        flower_radius: f32,
        #[arg(long, default_value_t = 900)]
        flower_limit: usize,
        #[arg(long, default_value_t = 10)]
        victory_item_count: usize,
        #[arg(long, default_value_t = 0.8)]
        skylight_multiplier: f32,
        #[arg(long, default_value_t = 0.18)]
        skylight_power: f32,
        /// Emit the meadow as vegetation layers and the conifers as LOD'd
        /// instances plus a thinned far forest, instead of merged batches.
        #[arg(long)]
        native_foliage: bool,
        /// Individual LOD'd conifers kept nearest the fence (native foliage).
        #[arg(long, default_value_t = 1200)]
        near_tree_limit: usize,
        /// Conifers kept beyond the near belt as merged lowest-LOD tiles.
        #[arg(long, default_value_t = 3000)]
        far_tree_limit: usize,
        #[arg(long, default_value_t = 50.0)]
        far_tile: f32,
        /// Deathmatch only: no victory items, base containers or server changes.
        #[arg(long)]
        deathmatch: bool,
    },
    /// Summarise an installed F.E.A.R. archive set.
    LilithInventory {
        /// The install root holding `Default.archcfg`; expansions in `FEARXP`
        /// and `FEARXP2` are mounted over it when present.
        #[arg(long)]
        install_root: PathBuf,
        /// Restrict the listing to normalized paths starting with this prefix.
        #[arg(long, default_value = "")]
        prefix: String,
        /// Print every matching path instead of a count.
        #[arg(long)]
        list: bool,
        /// List the multiplayer worlds with the archive each resolves to.
        #[arg(long)]
        list_worlds: bool,
    },
    /// Decode one F.E.A.R. world and report what a port would contain.
    ///
    /// Needs no target database, so it can run against a bare installation.
    LilithProbeWorld {
        #[arg(long)]
        source_root: PathBuf,
        /// A world path, a bare multiplayer world name, or `all`.
        #[arg(long)]
        world: String,
    },
    /// Extract one file from an installed F.E.A.R. archive set.
    LilithExtract {
        #[arg(long)]
        source_root: PathBuf,
        /// Archive-relative path, case-insensitive, either separator.
        #[arg(long)]
        path: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// List the collision under one point of a F.E.A.R. world, in metres.
    ///
    /// Reports both candidate sources -- the converted physics shapes and the
    /// brush BSP polygons -- so "I fell through the map" answers which source
    /// actually carries the floor.
    LilithProbeGround {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        world: String,
        #[arg(long, allow_hyphen_values = true)]
        x: f32,
        #[arg(long, allow_hyphen_values = true)]
        z: f32,
        /// Also list raw brush polygons over the column with their surface
        /// flags, for reverse-engineering what a flag bit means.
        #[arg(long)]
        bsp_flags: bool,
    },
    /// Judge every authored start point of a F.E.A.R. world for spawn use.
    ///
    /// The engine resolves a spawn onto the topmost collision over its
    /// column, so only a point whose column is open to the sky spawns where
    /// it was authored. Usable points print first.
    LilithSpawnCandidates {
        #[arg(long)]
        source_root: PathBuf,
        /// A world name, or `all` for every multiplayer world.
        #[arg(long, default_value = "all")]
        world: String,
    },
    /// Report every shader the multiplayer worlds' materials render with.
    ///
    /// The FEAR analogue of `soc-audit-shaders`: the `.fx` path is what the
    /// port's family classification keys on.
    LilithAuditShaders {
        #[arg(long)]
        source_root: PathBuf,
        /// A world name, or `all` for every multiplayer world.
        #[arg(long, default_value = "all")]
        world: String,
    },
    /// Dump one world's render geometry as Wavefront OBJ, for inspection.
    ///
    /// Positions are scaled to metres; surfaces become OBJ groups named by
    /// their material, so a viewer answers "which material is that wall".
    LilithDumpObj {
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        world: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Convert a compiled F.E.A.R. multiplayer world into a v0.100b bundle.
    BuildLilithMap {
        #[arg(long)]
        manifest: PathBuf,
        /// The F.E.A.R. install root holding `Default.archcfg`.
        #[arg(long)]
        source_root: PathBuf,
        #[arg(long)]
        target_db: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Move the client project's camera onto the spawn, where the
        /// offline client inserts the player.
        #[arg(long)]
        camera_at_spawn: bool,
    },
    /// Compose overlays in priority order; earlier bundles supersede shared paths.
    Compose {
        #[arg(long = "bundle", required = true)]
        bundles: Vec<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Drop project collision objects whose collision cannot cook against the
    /// base database; rewrites the bundle in place and writes collision-report.json.
    PruneCollision {
        #[arg(long)]
        base_db: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
    },
    /// Copy every file under the given prefixes out of a packed database as a bundle.
    ExtractBundle {
        #[arg(long)]
        db: PathBuf,
        #[arg(long = "prefix", required = true)]
        prefixes: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// List project collision objects in a packed database that cannot cook.
    AuditCollision {
        #[arg(long)]
        db: PathBuf,
    },
    /// Write a whole target archive with a bundle over it (for a build that
    /// mounts no patches) and verify every emitted resource.
    Apply {
        #[arg(long)]
        base_db: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
        #[arg(long)]
        output_db: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Verify a previously packed database against a bundle manifest.
    Verify {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
    },
    /// Validate every rendered model surface against its settings contract.
    ValidateModels {
        #[arg(long)]
        db: PathBuf,
    },
    /// Validate an additive overlay against the exact effective target view.
    ValidateOverlay {
        #[arg(long)]
        base_db: PathBuf,
        #[arg(long)]
        overlay: PathBuf,
    },
    /// Content packs: check, make a patch, compose, verify and convert legacy bundles.
    Pack {
        #[command(subcommand)]
        command: PackCommand,
    },
}

#[derive(Subcommand)]
enum PackCommand {
    /// Validate pack manifests, files and cross-pack conflicts; with
    /// --base-db also every base precondition (drift, ids, cells).
    Check {
        #[arg(long = "pack", required = true)]
        packs: Vec<PathBuf>,
        #[arg(long)]
        base_db: Option<PathBuf>,
        /// An earlier `resources.db.patch_<n>` over the base (repeatable).
        #[arg(long = "base-patch", requires = "base_db")]
        base_patches: Vec<PathBuf>,
    },
    /// Make a patch for 0.26g: compose the packs (in the given order) and
    /// the replacements over the stock database and its earlier patches, and
    /// write into --out-dir every file that is new or differs from that base;
    /// with --archive also pack it, `resources.db.patch_<n>`. Writes
    /// `<out-dir>.json`, the patch's record.
    Patch {
        /// The stock resources.db.
        #[arg(long)]
        base_db: PathBuf,
        /// An earlier `resources.db.patch_<n>` over it (repeatable; the game
        /// mounts them in ascending n, a later one's file wins).
        #[arg(long = "base-patch")]
        base_patches: Vec<PathBuf>,
        #[arg(long = "pack")]
        packs: Vec<PathBuf>,
        /// `ARCHIVE_PATH=FILE`: the bytes players have now for a base file
        /// (e.g. the server's own menus); the packs' edits apply on top.
        #[arg(long = "replace")]
        replace: Vec<String>,
        #[arg(long)]
        out_dir: PathBuf,
        /// Pack the folder into this `resources.db.patch_<n>`.
        #[arg(long)]
        archive: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Resolve packs (in the given order) into one overlay and write a whole
    /// database with it (local runs; players take `pack patch`).
    Compose {
        #[arg(long)]
        base_db: PathBuf,
        #[arg(long = "pack", required = true)]
        packs: Vec<PathBuf>,
        #[arg(long)]
        work_dir: PathBuf,
        #[arg(long)]
        output_db: PathBuf,
        /// Write the effective server-relevant resources and content.json here.
        #[arg(long)]
        server_export: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// List every project's environment probe cubemap the files lack (the
    /// database with its patches over it, as the game mounts them).
    Probes {
        #[arg(long)]
        db: PathBuf,
        /// A `resources.db.patch_<n>` over it (repeatable).
        #[arg(long = "patch")]
        patches: Vec<PathBuf>,
    },
    /// Confirm a database carries every operation of the given packs.
    Verify {
        #[arg(long)]
        db: PathBuf,
        /// A `resources.db.patch_<n>` over it (repeatable).
        #[arg(long = "patch")]
        patches: Vec<PathBuf>,
        #[arg(long = "pack", required = true)]
        packs: Vec<PathBuf>,
    },
    /// A bundle without the textures players already have byte for byte (with their options):
    /// its configs name players' files instead (src/bundle_reuse.rs). Run before `from-bundle`.
    ReuseTextures {
        /// The stock resources.db.
        #[arg(long)]
        base_db: PathBuf,
        /// A published `resources.db.patch_<n>` over it (repeatable), as players have it.
        #[arg(long = "base-patch")]
        base_patches: Vec<PathBuf>,
        #[arg(long)]
        bundle: PathBuf,
        /// The new bundle (a folder that does not exist).
        #[arg(long)]
        output: PathBuf,
        /// A published port of the same donor build (`ported/<build>`, repeatable): the bundle's models
        /// and materials it has by the same relative name are taken from it.
        #[arg(long = "share-port")]
        share_ports: Vec<String>,
    },
    /// Convert a legacy whole-file bundle into a pack against --base-db.
    FromBundle {
        /// The base the pack will be composed onto.
        #[arg(long)]
        base_db: PathBuf,
        /// A `resources.db.patch_<n>` over it (repeatable), as players have it.
        #[arg(long = "base-patch")]
        base_patches: Vec<PathBuf>,
        /// The database the bundle was built on; drops inherited entries
        /// and carries reused files the base lacks.
        #[arg(long)]
        build_base_db: Option<PathBuf>,
        /// A pack the new one builds on: it edits a file that pack adds (repeatable).
        #[arg(long)]
        requires: Vec<String>,
        #[arg(long)]
        bundle: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        version: String,
    },
}

fn print_config(root: &ConfigValue, leaves: bool) -> Result<()> {
    if leaves {
        print_config_leaves(root, "")?;
    } else {
        println!("{root:#?}");
    }
    Ok(())
}

fn print_config_leaves(value: &ConfigValue, path: &str) -> Result<()> {
    match value {
        ConfigValue::Named(values) => {
            for entry in values {
                let child_path = if path.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{path}.{}", entry.name)
                };
                print_config_leaves(&entry.value, &child_path)?;
            }
        }
        ConfigValue::Indexed(values) => {
            for (index, entry) in values.iter().enumerate() {
                print_config_leaves(entry, &format!("{path}[{index}]"))?;
            }
        }
        ConfigValue::Boolean(value) => println!("{path}\tbool:{value}"),
        ConfigValue::Integer(value) => println!("{path}\ti32:{value}"),
        ConfigValue::Float(value) => println!("{path}\tf32:{value:?}"),
        ConfigValue::String(value) => {
            println!("{path}\tstring:{}", serde_json::to_string(value)?)
        }
        ConfigValue::Float2(value) => {
            println!("{path}\tfloat2:{}", serde_json::to_string(value)?)
        }
        ConfigValue::Float3(value) => {
            println!("{path}\tfloat3:{}", serde_json::to_string(value)?)
        }
        ConfigValue::Float4(value) => {
            println!("{path}\tfloat4:{}", serde_json::to_string(value)?)
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Inventory { db } => {
            let archive = ResourceDb::open(db)?;
            let stored_bytes: u64 = archive
                .paths()
                .filter_map(|path| archive.entry(path))
                .map(|(_, entry)| u64::from(entry.size))
                .sum();
            println!("files={}", archive.file_count());
            println!("unique_paths={}", archive.paths().count());
            println!("stored_bytes={stored_bytes}");
        }
        Command::List { db, prefix, long } => {
            let archive = ResourceDb::open(db)?;
            for path in archive.paths_with_prefix(&prefix) {
                match archive.entry(path).filter(|_| long) {
                    Some((_, entry)) => println!("{path}\t{}\t{:08x}", entry.size, entry.hash),
                    None => println!("{path}"),
                }
            }
        }
        Command::Stat { db, path } => {
            let archive = ResourceDb::open(db)?;
            println!("path={path}");
            if archive.is_empty_folder(&path) {
                println!("kind=empty_folder");
            } else {
                let (_, entry) = archive
                    .entry(&path)
                    .ok_or_else(|| anyhow::anyhow!("resource does not exist: {path}"))?;
                println!("kind=file");
                println!("size={}", entry.size);
                println!("offset={}", entry.offset);
                println!("crc32={:08x}", entry.hash);
            }
        }
        Command::DumpConfig { file, leaves } => {
            let config = BinaryConfig::parse(&std::fs::read(file)?)?;
            print_config(&config.root, leaves)?;
        }
        Command::DumpDbConfig { db, path, leaves } => {
            let mut archive = ResourceDb::open(db)?;
            let config = BinaryConfig::parse(&archive.read(&path)?)?;
            print_config(&config.root, leaves)?;
        }
        Command::CompareMapStructures {
            target_db,
            target_project,
            donor_db,
            donor_project,
            output,
        } => {
            let report =
                map_compare::compare(&target_db, &target_project, &donor_db, &donor_project)?;
            map_compare::write_report(&report, &output)?;
            println!(
                "project_shape_differences={}",
                report.counts.project_shape_differences
            );
            println!("target_graph_nodes={}", report.counts.target_graph_nodes);
            println!("donor_graph_nodes={}", report.counts.donor_graph_nodes);
            println!("identical_resources={}", report.counts.identical_resources);
            println!(
                "changed_same_schema_resources={}",
                report.counts.changed_same_schema_resources
            );
            println!(
                "changed_schema_resources={}",
                report.counts.changed_schema_resources
            );
            println!(
                "changed_opaque_resources={}",
                report.counts.changed_opaque_resources
            );
            println!(
                "target_only_resources={}",
                report.counts.target_only_resources
            );
            println!(
                "donor_only_resources={}",
                report.counts.donor_only_resources
            );
            println!(
                "changed_resource_families={}",
                report.counts.changed_resource_families
            );
            println!("report={}", output.display());
        }
        Command::RankMaterialTemplates {
            donor_db,
            donor_path,
            target_db,
            limit,
        } => {
            let mut donor = ResourceDb::open(donor_db)?;
            let mut target = ResourceDb::open(target_db)?;
            let catalog = MaterialCatalog::load(&mut target)?;
            let donor_bytes = donor.read(&donor_path)?;
            for candidate in catalog
                .rank_templates(&donor_path, &donor_bytes)?
                .into_iter()
                .take(limit)
            {
                println!(
                    "{}\t{}\tstage_contract={}\tdomain_rank={:?}\tmismatches={}\tshared_path_tokens={}\teffects={}\tdonor_stages={}\ttarget_stages={}\ttarget_features={}",
                    candidate.path,
                    candidate.effect_match,
                    candidate.stage_contract_match,
                    candidate.semantic_domain_rank,
                    candidate.feature_mismatches,
                    candidate.shared_path_tokens,
                    serde_json::to_string(&candidate.effect_contract)?,
                    serde_json::to_string(&candidate.donor_stage_selectors)?,
                    serde_json::to_string(&candidate.target_stage_selectors)?,
                    serde_json::to_string(&candidate.target_features)?
                );
            }
        }
        Command::ComposeModel {
            parts,
            materials,
            output,
        } => {
            let parts = parts
                .iter()
                .map(|p| vostok_resource_porter::model_compose::Part::parse(p))
                .collect::<Result<Vec<_>>>()?;
            let mut renames = std::collections::BTreeMap::new();
            for m in &materials {
                let (from, to) = m
                    .split_once('=')
                    .with_context(|| format!("--material {m}: not FROM=TO"))?;
                renames.insert(from.to_owned(), to.to_owned());
            }
            vostok_resource_porter::model_compose::compose(&parts, &renames, &output)?;
            println!("parts={}", parts.len());
            println!("model={}", output.display());
        }
        Command::BuildMaterialPatch {
            source_db,
            target_db,
            materials,
            output,
        } => {
            material_patch::build_bundle(&source_db, &target_db, &materials, &output)?;
            println!("materials={}", materials.len());
            println!("bundle={}", output.display());
        }
        Command::BuildConfigPatch {
            source_db,
            resource,
            boolean_patches,
            retained_indexed_suffixes,
            output,
        } => {
            config_patch::build_bundle(
                &source_db,
                &resource,
                &boolean_patches,
                &retained_indexed_suffixes,
                &output,
            )?;
            println!("resource={resource}");
            println!("boolean_patches={}", boolean_patches.len());
            println!(
                "retained_indexed_suffixes={}",
                retained_indexed_suffixes.len()
            );
            println!("bundle={}", output.display());
        }
        Command::BuildFlatStaticBasisPatch {
            source_db,
            prefix,
            output,
        } => {
            static_basis_patch::build_flat_basis_bundle(&source_db, &prefix, &output)?;
            println!("prefix={prefix}");
            println!("bundle={}", output.display());
        }
        Command::BuildFlatStaticHeightPatch {
            source_db,
            prefix,
            output,
        } => {
            static_basis_patch::build_flat_height_bundle(&source_db, &prefix, &output)?;
            println!("prefix={prefix}");
            println!("bundle={}", output.display());
        }
        Command::BuildCanonicalStaticBasisAlphaPatch {
            source_db,
            prefix,
            output,
        } => {
            static_basis_patch::build_canonical_alpha_bundle(&source_db, &prefix, &output)?;
            println!("prefix={prefix}");
            println!("bundle={}", output.display());
        }
        Command::BuildStaticUvScalePatch {
            source_db,
            prefix,
            scale,
            output,
        } => {
            static_basis_patch::build_uv_scale_bundle(&source_db, &prefix, scale, &output)?;
            println!("prefix={prefix}");
            println!("scale={scale}");
            println!("bundle={}", output.display());
        }
        Command::BuildSingleSurfaceTerrainPatch {
            source_db,
            source_prefix,
            target_prefix,
            project,
            material,
            output,
        } => {
            terrain_surface_patch::build_single_surface_bundle(
                &source_db,
                &source_prefix,
                &target_prefix,
                &project,
                &material,
                &output,
            )?;
            println!("source_prefix={source_prefix}");
            println!("target_prefix={target_prefix}");
            println!("project={project}");
            println!("bundle={}", output.display());
        }
        Command::BuildResourceCopyPatch {
            source_db,
            copies,
            output,
        } => {
            resource_copy_patch::build_bundle(&source_db, &copies, &output)?;
            println!("copies={}", copies.len());
            println!("bundle={}", output.display());
        }
        Command::BuildClipPosePatch {
            base_db,
            base_patches,
            clips,
            bones,
            reference,
            time,
            inside_model,
            inside_bone,
            pack_dir,
            id,
            version,
            force,
        } => {
            use vostok_resource_porter::clip_pose_patch::{self, BoundsCheck, ClipPoseOptions};
            let bounds = inside_model
                .zip(inside_bone)
                .map(|(model, inside_bone)| BoundsCheck { model, inside_bone });
            let reports = clip_pose_patch::build(&ClipPoseOptions {
                base_db: &base_db,
                base_patches: &base_patches,
                clips: &clips,
                bones: &bones,
                reference: &reference,
                time,
                bounds: bounds.as_ref(),
                pack_dir: &pack_dir,
                id: &id,
                version: &version,
                force,
            })?;
            for report in &reports {
                let outside = |gap: Option<f32>| gap.map_or("-".to_owned(), |g| format!("{g:.3}"));
                println!(
                    "clip={} bytes={} changed_bytes={} base_sha256={} sha256={} outside_before_m={} outside_after_m={}",
                    report.path,
                    report.bytes,
                    report.changed_bytes,
                    report.base_sha256,
                    report.sha256,
                    outside(report.outside_before),
                    outside(report.outside_after)
                );
            }
            println!("pack={}", pack_dir.display());
        }
        Command::InspectMayaSkin {
            scene,
            static_model,
        } => {
            maya_binary::inspect_skin(&scene, static_model.as_deref())?;
        }
        Command::Extract { db, path, output } => {
            let mut archive = ResourceDb::open(db)?;
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&output, archive.read(&path)?)?;
            println!("extracted={}", output.display());
        }
        Command::Scan {
            donor_db,
            donor_patches,
            target_db,
            target_patches,
            roots,
            output,
        } => {
            // Without patches a database opens as itself (a `.split` list too).
            let open = |db: PathBuf, patches: Vec<PathBuf>| {
                if patches.is_empty() {
                    ResourceDb::open(db)
                } else {
                    ResourceDb::open_layers(&[vec![db], patches].concat())
                }
            };
            let mut donor = open(donor_db, donor_patches)?;
            let mut target = open(target_db, target_patches)?;
            let plan = dependency::scan(&mut donor, &mut target, roots)?;
            let json = serde_json::to_string_pretty(&plan)?;
            if let Some(output) = output {
                if let Some(parent) = output.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(output, json)?;
            } else {
                println!("{json}");
            }
        }
        Command::PortWeapons {
            manifest,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::{
                build,
                donor::{ArchiveDonor, DonorBuild},
                donor_046::Donor046,
                manifest::WeaponPort,
            };
            let port = WeaponPort::load(&manifest)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let report = match port.donor_build {
                DonorBuild::V046c2 => build(&port, &mut Donor046::open(&donor)?, &layers, &output)?,
                other => build(
                    &port,
                    &mut ArchiveDonor::open(&donor, other)?,
                    &layers,
                    &output,
                )?,
            };
            for (config, notes) in &report.notes {
                for note in notes {
                    println!("{config}: {note}");
                }
            }
            println!(
                "Built {}: {} files, {} reused from the target",
                port.id, report.files, report.reused
            );
        }
        Command::PortWeapons069d {
            manifest,
            donor_spec,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::{donor_069d, manifest::WeaponPort};
            let port = WeaponPort::load(&manifest)?;
            let spec = donor_069d::Spec069::load(&donor_spec)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let report = donor_069d::build_069d(&port, &spec, &donor, &layers, &output)?;
            for (config, notes) in &report.notes {
                for note in notes {
                    println!("{config}: {note}");
                }
            }
            println!(
                "Built {}: {} files, {} reused from the target",
                port.id, report.files, report.reused
            );
        }
        Command::PortModules {
            id,
            donor_spec,
            items,
            paints,
            ids,
            only,
            released,
            renders,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::donor_069d::{self, modules};
            let released = released.map(|path| modules::read_released(&path)).transpose()?.unwrap_or_default();
            let spec = donor_069d::Spec069::load(&donor_spec)?;
            modules::refuse_typed_offsets(&spec)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let mut items = modules::read_items(&items)?;
            if let Some(paints) = paints {
                items.extend(modules::read_paints(&paints)?);
            }
            let report = modules::port_modules(
                &id,
                &spec,
                &items,
                &modules::read_ids(&ids)?,
                &only,
                &released,
                renders.as_deref(),
                &donor,
                &layers,
                &output,
            )?;
            let failures: Vec<_> = report.failures().collect();
            for c in &failures {
                println!("FAIL {} + {}: {} {} mm {}", c.gun, c.fit, c.what, c.mm, c.note);
            }
            for module in &report.without_item {
                println!("no item: {module}");
            }
            for l in &report.lost {
                println!("LOST {} + scope {}: {}", l.gun, l.scope, l.why);
            }
            let worst = |nth: usize| report.centres.iter().map(|c| c.off_mrad[nth]).fold(0.0, f64::max);
            println!(
                "Scopes: {} optics, {} legacy rows, {} released pairs lost; {} reticles, off the eye's line at most {} mrad at rest, {} and {} through the idle clip",
                report.optics.len(),
                report.legacy.len(),
                report.lost.len(),
                report.centres.len(),
                worst(0),
                worst(1),
                worst(2)
            );
            let second: Vec<_> = report.centres.iter().filter(|c| c.second_sight.is_some()).collect();
            let sides = report.guns.values().flat_map(|g| &g.plan.fits).filter(|f| f.kind == donor_069d::plan::Kind::SecondSight).count();
            println!(
                "Second sights: {sides} fits a side on {} guns; {} reticles, off the second eye's line at most {} mrad at rest",
                report.guns.values().filter(|g| g.plan.fits.iter().any(|f| f.kind == donor_069d::plan::Kind::SecondSight)).count(),
                second.len(),
                second.iter().map(|c| c.off_mrad[0]).fold(0.0, f64::max)
            );
            println!(
                "Built {id}: {} guns ({} items), {} module rows, a table of {} bytes, {} files; {} checks, {} over {} mm",
                report.guns.len(),
                report.items.len(),
                report.modules,
                report.table_bytes,
                report.files,
                report.checks.len(),
                failures.len(),
                modules::LIMIT * 1000.0
            );
        }
        Command::RemodelWeapons069d {
            id,
            donor_spec,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::donor_069d;
            let spec = donor_069d::Spec069::load(&donor_spec)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let files = donor_069d::remodel_069d(&id, &spec, &donor, &layers, &output)?;
            println!(
                "Built {id}: {} guns remodelled, {files} files",
                spec.guns.len()
            );
        }
        Command::PortTacticalReload {
            manifest,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::tactical;
            let port = tactical::TacticalPort::load(&manifest)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let guns = tactical::build(&port, &donor, &layers, &output)?;
            for g in &guns {
                println!(
                    "{} ({}): hands {:?}, item {:?}, donor sounds {}, rest {:.4} m {:.4} rad",
                    g.config,
                    g.donor_item,
                    g.clips[0],
                    g.clips[1],
                    g.donor_sounds,
                    g.rest[0],
                    g.rest[1]
                );
                for note in &g.notes {
                    println!("  note: {note}");
                }
            }
            println!("Built {}: {} guns", port.id, guns.len());
        }
        Command::PortAnimationSet {
            manifest,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::animation_set;
            let port = animation_set::AnimationPort::load(&manifest)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let report = animation_set::build(&port, &donor, &layers, &output)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::PortMuzzles {
            manifest,
            donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::muzzles_069d::{MuzzlePort, build};
            let port = MuzzlePort::load(&manifest)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            build(&port, &donor, &layers, &output)?;
        }
        Command::HandContact {
            dbs,
            files,
            config,
            stance,
        } => {
            let mut db = vostok_resource_porter::ResourceDb::open_layers(&dbs)?;
            let mut read = |path: &str| -> Result<Vec<u8>> {
                for dir in &files {
                    let file = dir.join(path);
                    if file.is_file() {
                        return Ok(std::fs::read(file)?);
                    }
                }
                db.read(path)
            };
            let cfg = vostok_resource_porter::BinaryConfig::parse(&read(&config)?)?.root;
            let rows = vostok_resource_porter::weapons_026::hands::gun_contact(
                &mut read,
                &cfg,
                stance.as_deref(),
            )?;
            println!("hands clip\tleft median mm\tleft worst mm\tright median mm\tright worst mm");
            for (clip, c) in rows {
                let stats = |v: &[f32]| {
                    let mut s = v.to_vec();
                    s.sort_by(f32::total_cmp);
                    (s[s.len() / 2] * 1000.0, s[s.len() - 1] * 1000.0)
                };
                let ((lm, lw), (rm, rw)) = (stats(&c.left), stats(&c.right));
                println!("{clip}\t{lm:.1}\t{lw:.1}\t{rm:.1}\t{rw:.1}");
            }
        }
        Command::RelayerWeapons {
            list,
            builds,
            files_donor,
            target_db,
            target_patch,
            output,
        } => {
            use vostok_resource_porter::weapons_026::{
                donor::{ArchiveDonor, DonorBuild},
                relayer_bundle,
                reverb::load_relayers,
            };
            let rows = load_relayers(&std::fs::read_to_string(&list)?)?;
            let mut archives = std::collections::BTreeMap::new();
            for b in &builds {
                let (name, path) = b
                    .split_once('=')
                    .with_context(|| format!("--build {b}: not <build>=<path>"))?;
                archives.insert(name.to_owned(), ResourceDb::open(path)?);
            }
            let mut files = ArchiveDonor::open(&files_donor, DonorBuild::V029a3)?;
            let mut layers = vec![target_db];
            layers.extend(target_patch);
            let report = relayer_bundle(&rows, &mut archives, &mut files, &layers, &output)?;
            for (what, notes) in &report.notes {
                for note in notes {
                    println!("{what}: {note}");
                }
            }
            println!(
                "Relayered {} composites: {} files, {} reused from the target",
                rows.len()
                    - report
                        .notes
                        .get("unchanged")
                        .map_or(0, |unchanged| unchanged.len()),
                report.files,
                report.reused
            );
        }
        Command::RenderWeapon {
            model,
            width,
            output,
        } => {
            use vostok_resource_porter::weapons_026::modules::{Mesh, png, render_side};
            let mut meshes = vec![];
            for entry in std::fs::read_dir(model.join("render"))? {
                let path = entry?.path().join("converted_model");
                if path.is_file() {
                    meshes.push(Mesh::parse(&std::fs::read(&path)?)?);
                }
            }
            anyhow::ensure!(!meshes.is_empty(), "{} has no meshes", model.display());
            let parts: Vec<_> = meshes
                .iter()
                .map(|m| {
                    (
                        m.positions.as_slice(),
                        m.triangles.as_slice(),
                        [190u8, 190, 180],
                    )
                })
                .collect();
            let (w, h, rgba) = render_side(&parts, width)?;
            std::fs::write(&output, png(w, h, &rgba)?)?;
            println!("{}: {w}x{h}", output.display());
        }
        Command::CompareWeapons {
            bundle,
            reference,
            known,
            report,
        } => {
            use vostok_resource_porter::weapons_026::compare;
            let known = match known {
                Some(path) => compare::load_known(&path)?,
                None => Vec::new(),
            };
            let mut reference = ResourceDb::open_layers(&reference)?;
            let result = compare::compare(&bundle.join("overlay"), &mut reference, &known)?;
            if let Some(path) = report {
                std::fs::write(path, result.tsv())?;
            }
            print!("{}", result.summary());
            let unexplained = result.unexplained().count();
            if unexplained > 0 {
                anyhow::bail!("{unexplained} unexplained differences");
            }
        }
        Command::BuildWeapon {
            manifest,
            donor_db,
            target_db,
            output,
        } => {
            let manifest = PortManifest::load(manifest)?;
            let record = weapon::build_bundle(&manifest, &target_db, &donor_db, &output)?;
            println!("asset={}", record.asset_id);
            println!("files={}", record.files.len());
            println!("weapon_dict_id={}", record.weapon_dict_id);
            println!("ammo_dict_id={}", record.ammo_dict_id);
            println!("bundle={}", output.display());
        }
        Command::BuildArmor {
            manifest,
            donor_model_archive,
            donor_maya_scene,
            donor_texture_dir,
            target_db,
            output,
        } => {
            let manifest = ArmorPortManifest::load(manifest)?;
            let record = armor::build_bundle(
                &manifest,
                &target_db,
                &donor_model_archive,
                donor_maya_scene.as_deref(),
                donor_texture_dir.as_deref(),
                &output,
            )?;
            println!("asset={}", record.asset_id);
            println!("files={}", record.files.len());
            println!("armor_dict_ids={:?}", record.armor_dict_ids);
            println!("bundle={}", output.display());
        }
        Command::BuildArmour069d {
            manifest,
            source_root,
            target_db,
            patches,
            output,
        } => {
            let manifest = armour_069d::Manifest::load(&manifest)?;
            armour_069d::build(&manifest, &source_root, &target_db, &patches, &output)?;
            println!("bundle={}", output.display());
        }
        Command::BuildCamoMaps069d {
            manifest,
            source_root,
            target_db,
            patches,
            output,
        } => {
            let manifest = armour_069d::CamouflageManifest::load(&manifest)?;
            let records = armour_069d::build_camouflage_maps(&manifest, &source_root, &target_db, &patches, &output)?;
            println!("textures={}", records.len());
            println!("bundle={}", output.display());
        }
        Command::BuildStk2Lobby026 {
            manifest,
            stk2_root,
            target_db,
            output,
            work,
            list_textures,
        } => {
            let report = vostok_resource_porter::stk2_lobby_026::build(
                &vostok_resource_porter::stk2_lobby_026::BuildOptions {
                    manifest: &manifest,
                    stk2_root: &stk2_root,
                    target_db: &target_db,
                    output: &output,
                    work: &work,
                    list_textures: list_textures.as_deref(),
                },
            )?;
            println!("files={}", report.files);
            for (name, p) in &report.spots {
                println!("spot {name} {:.3} {:.3} {:.3}", p[0], p[1], p[2]);
            }
            println!("pack.json sha256={}", report.manifest_sha256);
        }
        Command::BuildStk2Content {
            manifest,
            source_root,
            target_db,
            output,
            preserve_lobby,
        } => {
            let manifest = Stk2ContentManifest::load(manifest)?;
            let record = stk2_content::build_bundle(
                &manifest,
                &source_root,
                &target_db,
                &output,
                preserve_lobby,
            )?;
            println!("asset={}", record.asset_id);
            println!("files={}", record.files.len());
            println!("weapon_dict_ids={:?}", record.weapon_dict_ids);
            println!("replaced_project={}", record.replaced_project);
            println!("bundle={}", output.display());
        }
        Command::BuildSurvariumNearMap { manifest, donor, shipped, output, keep_switch_sets, programs, donor_programs } => {
            use vostok_resource_porter::near_build::files::UnknownSwitches;
            let unknown = if keep_switch_sets { UnknownSwitches::Keep } else { UnknownSwitches::Nearest };
            vostok_resource_porter::near_build::build(&manifest, &donor, &shipped, &output, unknown, programs.as_deref(), donor_programs)?;
            println!("pack={}", output.display());
        }
        Command::BuildShaderMacroPack { manifest, donor, shipped, output } => {
            vostok_resource_porter::near_build::macro_pack::build(&manifest, &donor, &shipped, &output)?;
            println!("pack={}", output.display());
        }
        Command::BuildSurvarium021Maps {
            manifest,
            donor_db,
            server_donor_db,
            target_db,
            shader_base_patches,
            output,
        } => {
            let record = vostok_resource_porter::survarium_026::build(
                &manifest,
                &donor_db,
                &target_db,
                &shader_base_patches,
                &output,
                server_donor_db.as_deref(),
            )?;
            println!(
                "maps={} files={} materials={}",
                record.maps.len(),
                record.files.len(),
                record.converted_materials.len()
            );
            println!("bundle={}", output.display());
        }
        Command::BuildSurvarium069dMap {
            manifest,
            donor_db,
            target_db,
            published_patches,
            shared_packs,
            output,
        } => {
            let record = vostok_resource_porter::survarium_026::later::build(
                &manifest, &donor_db, &target_db, &published_patches, &shared_packs, &output,
            )?;
            println!(
                "files={} materials={}",
                record.files.len(),
                record.converted_materials.len()
            );
            println!("bundle={}", output.display());
        }
        Command::SplitFingerprint { split } => {
            println!("{}", vostok_resource_porter::archive::split_fingerprint(&split)?);
        }
        Command::Add021dDeathmatch {
            pack,
            target_db,
            variants,
            version,
        } => {
            for s in vostok_resource_porter::deathmatch_021d::add(
                &pack, &target_db, &variants, &version,
            )? {
                println!(
                    "map {}: {} ({} respawn points), {}; removed server groups {:?}, {} visuals, {} collision objects, {} effect zones, zones {:?}",
                    s.id,
                    s.project,
                    s.respawn_points,
                    s.options,
                    s.removed_server_groups,
                    s.removed_visuals,
                    s.removed_collision_objects,
                    s.removed_effect_zones,
                    s.removed_zones
                );
                for change in &s.options_changes {
                    println!("  options {change}");
                }
            }
        }
        Command::Build021dWeather {
            manifest,
            donor_db,
            target_db,
            base_patches,
            live_patches,
            work,
            output,
            project_source,
        } => {
            anyhow::ensure!(
                !work.exists(),
                "{}: exists; give a new folder",
                work.display()
            );
            vostok_resource_porter::weather_021d::build(
                &manifest,
                &vostok_resource_porter::weather_021d::Inputs {
                    donor_db: &donor_db,
                    target_db: &target_db,
                    base_patches: &base_patches,
                    live_patches: &live_patches,
                    work: &work,
                    output: &output,
                    project_source: project_source.as_deref(),
                },
            )?;
            println!("pack={}", output.display());
        }
        Command::PortEffects {
            donor_db,
            target_db,
            source_build,
            particles,
            output,
        } => {
            let source = serde_json::from_value(serde_json::Value::String(source_build.clone()))
                .with_context(|| format!("unknown source build {source_build}"))?;
            vostok_resource_porter::survarium_026::port_effects(
                &donor_db, &target_db, source, &particles, &output,
            )?;
            println!("particles={}", particles.len());
            println!("bundle={}", output.display());
        }
        Command::BuildSurvarium026Fog { target_db, output } => {
            vostok_resource_porter::survarium_026::build_native_fog(&target_db, &output)?;
            println!("bundle={} map=67", output.display());
        }
        Command::BuildMap {
            manifest,
            donor_db,
            target_db,
            output,
            camera_at_spawn,
        } => {
            let mut manifest = MapPortManifest::load(manifest)?;
            manifest.camera_at_spawn = camera_at_spawn;
            let record = map_port::build_bundle(&manifest, &donor_db, &target_db, &output)?;
            println!("asset={}", record.asset_id);
            println!("map_name={}", record.map_name);
            println!("files={}", record.files.len());
            println!("shared_dependencies={}", record.shared_dependencies.len());
            println!("bundle={}", output.display());
        }
        Command::ListRelocatableModels {
            donor_db,
            target_db,
            client_project,
            prefix,
        } => {
            let mut donor = ResourceDb::open(&donor_db)?;
            let mut target = ResourceDb::open(&target_db)?;
            let relocations = vostok_resource_porter::model_relocation::list_relocations(
                &mut donor,
                &mut target,
                &client_project,
                &prefix,
            )?;
            for (model, reason) in &relocations {
                println!("{model}\t{reason}");
            }
            println!("relocatable={}", relocations.len());
        }
        Command::BuildTargetNativeMap {
            manifest,
            donor_db,
            target_db,
            compatibility_db,
            output,
        } => {
            let manifest = TargetNativeMapManifest::load(manifest)?;
            let record = target_native_map::build_bundle(
                &manifest,
                &donor_db,
                &target_db,
                compatibility_db.as_deref(),
                &output,
            )?;
            println!("asset={}", record.asset_id);
            println!("map_name={}", record.map_name);
            println!("models={}", record.converted_models.len());
            println!("files={}", record.files.len());
            println!("bundle={}", output.display());
        }
        Command::BuildPlayableLobby {
            manifest,
            source_db,
            target_db,
            output,
        } => {
            let manifest = PlayableLobbyManifest::load(manifest)?;
            let record =
                map_port::build_playable_lobby_bundle(&manifest, &source_db, &target_db, &output)?;
            println!("asset={}", record.asset_id);
            println!("map_name={}", record.map_name);
            println!("files={}", record.files.len());
            println!("shared_dependencies={}", record.shared_dependencies.len());
            println!("bundle={}", output.display());
        }
        Command::BuildStk2MapSlice {
            manifest,
            source_root,
            sound_donor_db,
            target_db,
            output,
        } => {
            let manifest = Stk2MapSliceManifest::load(manifest)?;
            let record = map_port::build_stk2_map_slice_bundle(
                &manifest,
                &source_root,
                sound_donor_db.as_deref(),
                &target_db,
                &output,
            )?;
            println!("asset={}", record.asset_id);
            println!("map_name={}", record.map_name);
            println!("files={}", record.files.len());
            println!("bundle={}", output.display());
        }
        Command::SocInventory {
            install_root,
            prefix,
            list,
            dump_tables,
            list_game_materials,
        } => {
            if let Some(directory) = &dump_tables {
                std::fs::create_dir_all(directory)?;
                let mut archives: Vec<PathBuf> = std::fs::read_dir(&install_root)?
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| {
                                name.to_ascii_lowercase().starts_with("gamedata.db")
                            })
                    })
                    .collect();
                archives.sort();
                for archive in archives {
                    let table = soc::codec::archive::decoded_file_table(&archive)?;
                    let name = archive.file_name().unwrap().to_string_lossy().into_owned();
                    let output = directory.join(format!("{name}.table"));
                    std::fs::write(&output, &table)?;
                    println!("table={} bytes={}", output.display(), table.len());
                }
                return Ok(());
            }
            let set = soc::codec::archive::SocArchiveSet::open_installation(&install_root)?;
            for archive in set.archives() {
                println!(
                    "archive={} files={} key={:?} header={}",
                    archive.path().display(),
                    archive.entries().len(),
                    archive.key,
                    archive.header.is_some()
                );
            }
            println!("unique_paths={}", set.len());
            if list_game_materials {
                let mut source = soc::source::SocSource::open(&install_root)?;
                let library = vostok_resource_porter::soc::codec::gamemtl::parse_library(
                    &source.read_game_materials()?,
                )?;
                println!("game_materials={}", library.len());
                for (id, material) in &library {
                    println!("  {id:3} {:32} {:?}", material.name, material.flag_names());
                }
                return Ok(());
            }
            let prefix = prefix.replace('\\', "/").to_ascii_lowercase();
            let matching: Vec<&str> = set
                .names()
                .filter(|name| name.starts_with(&prefix))
                .collect();
            println!("matching={}", matching.len());
            if list {
                for name in matching {
                    println!("{name}");
                }
            }
        }
        Command::SocSpawnCandidates {
            source_root,
            level,
            cell,
            limit,
        } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            // The level's own multiplayer points come first: they are authored,
            // and the collision heuristic can land outside the arena.
            match source.read_level_file(&level, "level.spawn") {
                Ok(bytes) => {
                    for base in soc::codec::spawn::team_bases(&bytes) {
                        println!(
                            "team_base=[{:.2}, {:.2}, {:.2}] name={}",
                            base.position[0], base.position[1], base.position[2], base.name
                        );
                    }
                }
                Err(error) => println!("team_bases_unavailable: {error:#}"),
            }
            match source.read_level_file(&level, "level.game") {
                Ok(bytes) => match soc::codec::spawn::actor_respawns(&bytes) {
                    Ok(respawns) => {
                        for point in respawns {
                            println!(
                                "actor_respawn=[{:.2}, {:.2}, {:.2}] team={} game_type={:#06x}",
                                point.position[0],
                                point.position[1],
                                point.position[2],
                                point.team,
                                point.game_type
                            );
                        }
                    }
                    Err(error) => println!("actor_respawns_unavailable: {error:#}"),
                },
                Err(error) => println!("actor_respawns_unavailable: {error:#}"),
            }
            let cform = soc::build::decode_level(&mut source, &level)?.cform;
            let (min, max) = cform.header.bounding_box;
            println!(
                "extent x={:.2}..{:.2} y={:.2}..{:.2} z={:.2}..{:.2}",
                min[0], max[0], min[1], max[1], min[2], max[2]
            );
            for candidate in soc::convert::spawn::standable(&cform, cell, limit) {
                println!(
                    "spawn=[{:.2}, {:.2}, {:.2}] area={:.1} headroom={:.2}",
                    candidate.position[0],
                    candidate.position[1],
                    candidate.position[2],
                    candidate.area,
                    candidate.headroom
                );
            }
        }
        Command::SocProbeGround {
            source_root,
            level,
            x,
            z,
        } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let library = soc::codec::gamemtl::parse_library(&source.read_game_materials()?)?;
            let cform = soc::build::decode_level(&mut source, &level)?.cform;

            // A triangle is under the point when the point is inside its
            // horizontal projection. Barycentric signs, so the winding does not
            // matter -- the source is not consistent about it.
            let mut hits = Vec::new();
            for face in &cform.faces {
                let [a, b, c] = face.vertices.map(|index| cform.vertices[index as usize]);
                let side = |p: [f32; 3], q: [f32; 3]| {
                    (q[0] - p[0]) * (z - p[2]) - (q[2] - p[2]) * (x - p[0])
                };
                let (ab, bc, ca) = (side(a, b), side(b, c), side(c, a));
                let inside =
                    (ab >= 0.0 && bc >= 0.0 && ca >= 0.0) || (ab <= 0.0 && bc <= 0.0 && ca <= 0.0);
                if !inside {
                    continue;
                }
                // Interpolate the height rather than averaging the corners: on
                // a ramp the difference is the whole answer.
                let area = (b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2]);
                let height = if area.abs() < f32::EPSILON {
                    (a[1] + b[1] + c[1]) / 3.0
                } else {
                    (bc * a[1] + ca * b[1] + ab * c[1]) / (ab + bc + ca)
                };
                // Upward-facing means standable; the same triangle seen from
                // below is a ceiling.
                let normal_y = (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2]);
                hits.push((height, face.material, normal_y));
            }
            hits.sort_by(|left, right| {
                right
                    .0
                    .partial_cmp(&left.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            println!("probe=[{x:.2}, ?, {z:.2}] triangles={}", hits.len());
            for (height, material_id, normal_y) in &hits {
                let material = library.get(material_id);
                let name = material.map_or("<unknown>", |material| material.name.as_str());
                let kept = material.is_none_or(soc::codec::gamemtl::GameMaterial::blocks_movement);
                println!(
                    "  y={height:8.2} material={name:<28} facing={:<7} converted={}",
                    if *normal_y >= 0.0 { "up" } else { "down" },
                    if kept { "yes" } else { "no (passable)" },
                );
            }
            if hits.is_empty() {
                println!("  nothing: the level has no collision over or under this point");
            }
        }
        Command::SocSurfaceStats {
            source_root,
            level,
            shader,
            x,
            z,
        } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let decoded = soc::build::decode_level(&mut source, &level)?;
            let (surfaces, _) =
                soc::convert::surface::merge_visuals(&decoded.visuals, &decoded.buffers)?;
            for merged in &surfaces {
                let name = decoded
                    .shader_table
                    .get(merged.shader_id)
                    .map(|entry| entry.shader.as_str())
                    .unwrap_or("<unknown>");
                if shader
                    .as_ref()
                    .is_some_and(|want| !name.contains(want.as_str()))
                {
                    continue;
                }

                let mut point_hits = Vec::new();
                if let (Some(x), Some(z)) = (x, z) {
                    for triangle in merged.indices.chunks_exact(3) {
                        let at = |index: u16| merged.vertices[usize::from(index)].position;
                        let (a, b, c) = (at(triangle[0]), at(triangle[1]), at(triangle[2]));
                        let side = |p: [f32; 3], q: [f32; 3]| {
                            (q[0] - p[0]) * (z - p[2]) - (q[2] - p[2]) * (x - p[0])
                        };
                        let (ab, bc, ca) = (side(a, b), side(b, c), side(c, a));
                        if !((ab >= 0.0 && bc >= 0.0 && ca >= 0.0)
                            || (ab <= 0.0 && bc <= 0.0 && ca <= 0.0))
                        {
                            continue;
                        }
                        let denominator = ab + bc + ca;
                        let height = if denominator.abs() < f32::EPSILON {
                            (a[1] + b[1] + c[1]) / 3.0
                        } else {
                            (bc * a[1] + ca * b[1] + ab * c[1]) / denominator
                        };
                        point_hits.push(height);
                    }
                    if point_hits.is_empty() {
                        continue;
                    }
                }

                let mut min = [f32::INFINITY; 3];
                let mut max = [f32::NEG_INFINITY; 3];
                let mut uv_min = [f32::INFINITY; 2];
                let mut uv_max = [f32::NEG_INFINITY; 2];
                for vertex in &merged.vertices {
                    for axis in 0..3 {
                        min[axis] = min[axis].min(vertex.position[axis]);
                        max[axis] = max[axis].max(vertex.position[axis]);
                    }
                    for axis in 0..2 {
                        uv_min[axis] = uv_min[axis].min(vertex.uv[axis]);
                        uv_max[axis] = uv_max[axis].max(vertex.uv[axis]);
                    }
                }

                // Facing is taken from the winding, not from the stored normal:
                // a flat plane is all `up`, the walls of a volume are `side`.
                let (mut up, mut down, mut side) = (0_usize, 0_usize, 0_usize);
                for triangle in merged.indices.chunks_exact(3) {
                    let at = |index: u16| merged.vertices[usize::from(index)].position;
                    let (a, b, c) = (at(triangle[0]), at(triangle[1]), at(triangle[2]));
                    let edge0 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    let edge1 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                    let normal = [
                        edge0[1] * edge1[2] - edge0[2] * edge1[1],
                        edge0[2] * edge1[0] - edge0[0] * edge1[2],
                        edge0[0] * edge1[1] - edge0[1] * edge1[0],
                    ];
                    let length =
                        (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                            .sqrt();
                    if !length.is_normal() {
                        continue;
                    }
                    match normal[1] / length {
                        cosine if cosine > 0.7 => up += 1,
                        cosine if cosine < -0.7 => down += 1,
                        _ => side += 1,
                    }
                }

                println!(
                    "{} shader={name} visuals={}/{} tris={} x={:.1}..{:.1} y={:.2}..{:.2} z={:.1}..{:.1} u={:.1}..{:.1} v={:.1}..{:.1} \
                     up={up} down={down} side={side} hits={point_hits:?}",
                    merged.name(),
                    merged.tree_visual_count,
                    merged.visual_count,
                    merged.indices.len() / 3,
                    min[0],
                    max[0],
                    min[1],
                    max[1],
                    min[2],
                    max[2],
                    uv_min[0],
                    uv_max[0],
                    uv_min[1],
                    uv_max[1],
                );
            }
        }
        Command::SocAuditBuffers { source_root, level } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let geom = source.read_level_file(&level, "level.geom")?;
            let buffers = soc::codec::level::parse_geometry(&geom)?;
            println!("sliding_window_records={}", buffers.sliding_windows.len());
            for (index, vb) in buffers.vertex_buffers.iter().enumerate() {
                println!(
                    "vertex_buffer[{index}] vertices={} stride={} texcoord={:?}",
                    vb.count,
                    vb.layout.stride,
                    vb.layout.texcoord_kind()
                );
            }
        }
        Command::SocAuditVisuals { source_root, level } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let bytes = source.read_level_file(&level, "level")?;
            let visuals = soc::codec::level::visual_payloads(&bytes)?;
            let mut by_kind: std::collections::BTreeMap<
                String,
                (usize, std::collections::BTreeSet<u32>),
            > = std::collections::BTreeMap::new();
            for payload in &visuals {
                let kind = match soc::codec::ogf::parse_visual(payload, 0) {
                    Ok(visual) => visual.kind.label(),
                    Err(_) => "<unparsed>".to_owned(),
                };
                let entry = by_kind.entry(kind).or_default();
                entry.0 += 1;
                entry.1.extend(soc::codec::ogf::visual_chunk_ids(payload));
            }
            println!("visuals={}", visuals.len());
            for (kind, (count, chunks)) in by_kind {
                let named: Vec<String> = chunks
                    .iter()
                    .map(|id| match id {
                        1 => "HEADER(1)".to_owned(),
                        9 => "CHILDREN(9)".to_owned(),
                        10 => "CHILDREN_L(10)".to_owned(),
                        11 => "LODDEF2(11)".to_owned(),
                        12 => "TREEDEF2(12)".to_owned(),
                        21 => "GCONTAINER(21)".to_owned(),
                        other => format!("chunk_{other}"),
                    })
                    .collect();
                println!("{kind}: count={count} chunks=[{}]", named.join(", "));
            }
        }
        Command::SocProbeLevel {
            source_root,
            level,
            output,
        } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let levels = if level == "all" {
                source.levels()
            } else {
                vec![level]
            };
            let mut reports = Vec::with_capacity(levels.len());
            for name in &levels {
                match soc::build::probe_level(&mut source, name) {
                    Ok(report) => {
                        println!(
                            "{name}: visuals={} rendered={} trees={} surfaces={} triangles={} \
                             (tree_tris={} static_tris={} distinct_tris={} covered_tris={} ranges={}) shaders={} textures={} \
                             missing_textures={} collision={}v/{}t \
                             collision_materials={} size={:.0}x{:.0}x{:.0} y=[{:.1}..{:.1}] \
                             unclassified={:?} dropped={:?}",
                            report.visuals,
                            report.rendered_surfaces,
                            report.tree_surfaces,
                            report.converted_surfaces,
                            report.rendered_triangles,
                            report.tree_triangles,
                            report.rendered_triangles - report.tree_triangles,
                            report.distinct_source_triangles,
                            report.covered_source_triangles,
                            report.distinct_source_ranges,
                            report.bound_shaders,
                            report.source_textures,
                            report.missing_textures.len(),
                            report.collision_vertices,
                            report.collision_triangles,
                            report.collision_materials.len(),
                            report.world_size[0],
                            report.world_size[1],
                            report.world_size[2],
                            report.world_bounds.0[1],
                            report.world_bounds.1[1],
                            report.unclassified_shaders,
                            report.dropped_by_kind,
                        );
                        reports.push(report);
                    }
                    Err(error) => println!("{name}: FAILED {error:#}"),
                }
            }
            if let Some(output) = output {
                std::fs::write(&output, serde_json::to_vec_pretty(&reports)?)?;
                println!("report={}", output.display());
            }
        }
        Command::SocExtract {
            source_root,
            path,
            output,
        } => {
            let mut source = soc::source::SocSource::open(&source_root)?;
            let bytes = source.read(&path)?;
            std::fs::write(&output, &bytes)?;
            println!("path={path}");
            println!("bytes={}", bytes.len());
            println!("output={}", output.display());
        }
        Command::SocProbeMotions {
            source_root,
            bank,
            prefix,
            motion,
        } => {
            use vostok_resource_porter::soc::codec::omf;
            let mut source = soc::source::SocSource::open(&source_root)?;
            let bytes = source.read(&bank)?;
            let decoded = omf::parse(&bytes, &bank)?;
            println!("bank={bank}");
            println!("version={}", decoded.version);
            println!("bones={}", decoded.bones.len());
            for partition in &decoded.partitions {
                println!(
                    "partition={} bones={}",
                    partition.name,
                    partition.bones.len()
                );
            }
            println!("motions={}", decoded.motions.len());

            match motion {
                Some(name) => {
                    let motion = decoded
                        .motion(&name)
                        .with_context(|| format!("{bank}: no motion named {name}"))?;
                    println!(
                        "motion={} frames={} seconds={:.3} speed={:.3}",
                        motion.name,
                        motion.frames,
                        motion.duration(),
                        motion.speed
                    );
                    let animated = motion
                        .tracks
                        .iter()
                        .filter(|track| !track.is_static())
                        .count();
                    println!(
                        "animated_bones={animated} static_bones={}",
                        motion.tracks.len() - animated
                    );
                    for (index, track) in motion.tracks.iter().enumerate() {
                        println!(
                            "  {:<24} rotations={:<4} translations={:<4}{}",
                            decoded.bones[index],
                            track.rotations.len(),
                            track.translations.len(),
                            if track.is_static() { " static" } else { "" }
                        );
                    }
                }
                None => {
                    for motion in &decoded.motions {
                        if !motion.name.starts_with(&prefix) {
                            continue;
                        }
                        println!(
                            "motion={} frames={} seconds={:.3}",
                            motion.name,
                            motion.frames,
                            motion.duration()
                        );
                    }
                }
            }
        }
        Command::SocRetargetMotion {
            source_root,
            target_db,
            bank,
            model,
            motion,
            bind_pose,
            skeleton,
            output,
            compare_frame,
        } => {
            use vostok_resource_porter::skeleton_animation::Rig;
            use vostok_resource_porter::soc::codec::{omf, skeleton as soc_skeleton};
            use vostok_resource_porter::soc::convert::animation;

            let mut source = soc::source::SocSource::open(&source_root)?;
            let bank_bytes = source.read(&bank)?;
            let decoded = omf::parse(&bank_bytes, &bank)?;
            let model_bytes = source.read(&model)?;
            let source_skeleton = soc_skeleton::parse(&model_bytes, &model)?;

            let mut target = ResourceDb::open(&target_db)?;
            let rig = Rig::parse(&target.read(&bind_pose)?, &target.read(&skeleton)?)?;

            let motion = decoded
                .motion(&motion)
                .with_context(|| format!("{bank}: no motion named {motion}"))?;
            let (clip, report) = animation::retarget(motion, &decoded, &source_skeleton, &rig)?;

            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let spline = output.with_extension("b-spline");
            let names = output.with_extension("bones_names");
            std::fs::write(&spline, clip.to_bspline()?)?;
            std::fs::write(&names, clip.to_bones_names()?)?;

            println!("motion={}", report.motion);
            println!("samples={}", report.samples);
            println!("driven_bones={} held_bones={}", report.driven, report.held);
            println!("max_residual={:.6}", report.max_residual);
            println!(
                "alignment_yaw_degrees={:.2} alignment_residual={:.4}",
                report.alignment.yaw.to_degrees(),
                report.alignment.residual
            );
            println!("bones={}", clip.bones.len());
            println!(
                "b_spline={} bytes={}",
                spline.display(),
                std::fs::metadata(&spline)?.len()
            );
            println!(
                "bones_names={} bytes={}",
                names.display(),
                std::fs::metadata(&names)?.len()
            );

            if let Some(frame) = compare_frame {
                let samples = animation::compare_pose(
                    &clip,
                    &rig,
                    motion,
                    &decoded,
                    &source_skeleton,
                    frame,
                )?;
                println!("compare_frame={frame}");
                for sample in samples {
                    println!(
                        "  {:<16} -> {:<14} soc=[{:7.3},{:7.3},{:7.3}] target=[{:7.3},{:7.3},{:7.3}]",
                        sample.source_bone,
                        sample.target_bone,
                        sample.source[0],
                        sample.source[1],
                        sample.source[2],
                        sample.target[0],
                        sample.target[1],
                        sample.target[2],
                    );
                }
            }
        }
        Command::SocProbeSkeleton {
            source_root,
            model,
            bank,
        } => {
            use vostok_resource_porter::soc::codec::{omf, skeleton};
            let mut source = soc::source::SocSource::open(&source_root)?;
            let bytes = source.read(&model)?;
            let decoded = skeleton::parse(&bytes, &model)?;
            println!("model={model}");
            println!("bones={}", decoded.bones.len());
            let model_rest = decoded.model_rest();
            for (index, bone) in decoded.bones.iter().enumerate() {
                let parent = bone
                    .parent
                    .map(|parent| decoded.bones[parent].name.as_str())
                    .unwrap_or("-");
                let position = model_rest[index].translation();
                println!(
                    "  {:<20} parent={:<20} rest=[{:.4}, {:.4}, {:.4}] model=[{:.4}, {:.4}, {:.4}]",
                    bone.name,
                    parent,
                    bone.rest_translation[0],
                    bone.rest_translation[1],
                    bone.rest_translation[2],
                    position[0],
                    position[1],
                    position[2],
                );
            }
            if let Some(bank) = bank {
                let bytes = source.read(&bank)?;
                let bank_data = omf::parse(&bytes, &bank)?;
                let missing: Vec<&str> = bank_data
                    .bones
                    .iter()
                    .filter(|bone| decoded.index(bone).is_none())
                    .map(String::as_str)
                    .collect();
                println!("bank={bank} bank_bones={}", bank_data.bones.len());
                println!("bones_missing_from_model={}", missing.len());
                for bone in missing {
                    println!("  missing={bone}");
                }
            }
        }
        Command::SocAuditShaders { source_root, level } => {
            use vostok_resource_porter::soc::codec::{blender, level as soc_level};
            let mut source = soc::source::SocSource::open(&source_root)?;
            let library = blender::parse_library(&source.read_shaders()?)?;
            println!("shaders.xr blenders={}", library.len());

            let levels = if level == "all" {
                source.levels()
            } else {
                vec![level]
            };
            // shader name -> (class id tag, levels binding it)
            let mut bound: std::collections::BTreeMap<String, (String, Vec<String>)> =
                Default::default();
            let mut missing: std::collections::BTreeSet<String> = Default::default();
            for name in &levels {
                let Ok(bytes) = source.read_level_file(name, "level") else {
                    continue;
                };
                let Ok(table) = soc_level::parse_shaders(&bytes) else {
                    continue;
                };
                for id in 0..table.len() {
                    let Ok(entry) = table.get(id as u16) else {
                        continue;
                    };
                    match library.get(&entry.shader) {
                        Some(found) => bound
                            .entry(entry.shader.clone())
                            .or_insert_with(|| (found.class_id.tag(), Vec::new()))
                            .1
                            .push(name.clone()),
                        None => {
                            missing.insert(entry.shader.clone());
                        }
                    }
                }
            }

            let mut by_class: std::collections::BTreeMap<String, Vec<&String>> = Default::default();
            for (shader, (tag, _)) in &bound {
                by_class.entry(tag.clone()).or_default().push(shader);
            }
            println!("bound_shaders={} classes={}", bound.len(), by_class.len());
            for (tag, shaders) in &by_class {
                println!("class {tag}: {} shaders", shaders.len());
                for shader in shaders {
                    let levels = &bound[*shader].1;
                    let b = &library[*shader];
                    let p = b.common.as_ref();
                    println!(
                        "    {shader}  uses={} priority={} strict_sorting={} texture={:?}",
                        levels.len(),
                        p.map(|c| c.priority).unwrap_or(-1),
                        p.map(|c| c.strict_sorting).unwrap_or(false),
                        p.map(|c| c.texture.as_str()).unwrap_or("?"),
                    );
                }
            }
            if !missing.is_empty() {
                println!("NOT IN shaders.xr: {missing:?}");
            }
        }
        Command::BuildSocMap {
            manifest,
            source_root,
            target_db,
            output,
            camera_at_spawn,
        } => {
            let mut manifest = soc::SocMapManifest::load(manifest)?;
            manifest.camera_at_spawn = camera_at_spawn;
            let record = soc::build_bundle(&manifest, &source_root, &target_db, &output)?;
            println!("asset={}", record.asset_id);
            println!("source_level={}", record.source_level);
            println!("project={}", record.project_name);
            println!("models={}", record.models.len());
            println!("rendered_surfaces={}", record.rendered_surfaces);
            println!("converted_surfaces={}", record.converted_surfaces);
            println!("rendered_triangles={}", record.rendered_triangles);
            println!("tree_surfaces={}", record.tree_surfaces);
            println!("materials={}", record.materials);
            println!("textures={}", record.textures);
            println!("dropped_lightmaps={}", record.dropped_lightmaps);
            println!("collision_vertices={}", record.collision_vertices);
            println!("collision_triangles={}", record.collision_triangles);
            println!("collision_materials={}", record.collision_materials.len());
            for (kind, count) in &record.merge_report.dropped_by_kind {
                println!("dropped_visuals[{kind}]={count}");
            }
            println!("files={}", record.files.len());
            println!("bundle={}", output.display());
        }
        Command::BuildSocMapAddon {
            source_root,
            level,
            base_db,
            flower_png,
            output,
            grass_limit,
            conifer_limit,
            flower_center_x,
            flower_center_z,
            flower_radius,
            flower_limit,
            victory_item_count,
            skylight_multiplier,
            skylight_power,
            native_foliage,
            near_tree_limit,
            far_tree_limit,
            far_tile,
            deathmatch,
        } => {
            let options = soc_addon::AddonOptions {
                native_foliage: native_foliage.then_some(soc_addon::NativeFoliage {
                    near_tree_limit,
                    far_tree_limit,
                    far_tile,
                }),
                deathmatch,
            };
            let record = soc_addon::build_bundle(
                &source_root,
                &level,
                &base_db,
                &flower_png,
                &output,
                grass_limit,
                conifer_limit,
                [flower_center_x, flower_center_z],
                flower_radius,
                flower_limit,
                victory_item_count,
                skylight_multiplier,
                skylight_power,
                &options,
            )?;
            println!("grass_instances={}", record.grass_instances);
            println!("grass_fade_instances={}", record.grass_fade_instances);
            println!("grass_batches={}", record.grass_batches);
            println!("conifer_instances={}", record.conifer_instances);
            println!("conifer_batches={}", record.conifer_batches);
            println!("flower_instances={}", record.flower_instances);
            for (index, position) in record.victory_item_spawners.iter().enumerate() {
                println!(
                    "victory_item[{index}]=[{:.2}, {:.2}, {:.2}]",
                    position[0], position[1], position[2]
                );
            }
            for (index, position) in record.victory_item_containers.iter().enumerate() {
                println!(
                    "victory_item_container[{index}]=[{:.2}, {:.2}, {:.2}]",
                    position[0], position[1], position[2]
                );
            }
            println!("bundle={}", output.display());
        }
        Command::LilithInventory {
            install_root,
            prefix,
            list,
            list_worlds,
        } => {
            use vostok_resource_porter::lilith::source::LilithSource;
            let source = LilithSource::open(&install_root)?;
            for archive in source.archives() {
                println!(
                    "archive={} files={}",
                    archive.path().display(),
                    archive.entries().len()
                );
            }
            let prefix = vostok_resource_porter::lilith::codec::arch::normalize(&prefix);
            let matching = source
                .paths()
                .filter(|(path, _)| path.starts_with(prefix.as_str()));
            if list {
                for (path, entry) in matching {
                    println!("{path}\t{}", entry.size);
                }
            } else {
                println!("paths={}", matching.count());
            }
            if list_worlds {
                for world in source.multiplayer_worlds() {
                    let archive = source
                        .winning_archive(&world)
                        .map(|path| path.display().to_string())
                        .unwrap_or_default();
                    let size = source.entry(&world).map(|entry| entry.size).unwrap_or(0);
                    println!("world={world}\tbytes={size}\tarchive={archive}");
                }
            }
        }
        Command::LilithProbeWorld { source_root, world } => {
            use vostok_resource_porter::lilith::{probe, source::LilithSource};
            let mut source = LilithSource::open(&source_root)?;
            let worlds = if world == "all" {
                source.multiplayer_worlds()
            } else {
                vec![probe::resolve_world(&source, &world)?]
            };
            for path in worlds {
                println!("== {path}");
                let report = match probe::probe_world(&mut source, &path) {
                    Ok(report) => report,
                    Err(error) => {
                        println!("error={error:#}");
                        continue;
                    }
                };
                println!(
                    "bounds_m=[{:.1},{:.1},{:.1}]..[{:.1},{:.1},{:.1}]",
                    report.min[0],
                    report.min[1],
                    report.min[2],
                    report.max[0],
                    report.max[1],
                    report.max[2]
                );
                println!("world_models={}", report.world_models);
                for (kind, count) in &report.physics_shapes {
                    println!("physics[{kind}]={count}");
                }
                println!("physics_triangles={}", report.physics_triangles);
                println!(
                    "render surfaces={} materials={} vertices={} triangles={}",
                    report.render_surfaces,
                    report.render_materials,
                    report.render_vertices,
                    report.render_triangles
                );
                for (index, layout) in report.layouts.iter().enumerate() {
                    println!("layout[{index}]={layout}");
                }
                for (class, count) in &report.objects_by_class {
                    println!("object[{class}]={count}");
                }
                for (name, position) in &report.start_points {
                    println!(
                        "start_point=[{:.2}, {:.2}, {:.2}] name={}",
                        position[0],
                        position[1],
                        position[2],
                        name.as_deref().unwrap_or("?")
                    );
                }
                println!("streaming_assets={}", report.streaming_assets);
            }
        }
        Command::LilithExtract {
            source_root,
            path,
            output,
        } => {
            use vostok_resource_porter::lilith::source::LilithSource;
            let mut source = LilithSource::open(&source_root)?;
            let bytes = source.read(&path)?;
            std::fs::write(&output, &bytes)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("extracted={} bytes={}", output.display(), bytes.len());
        }
        Command::LilithProbeGround {
            source_root,
            world,
            x,
            z,
            bsp_flags,
        } => {
            use vostok_resource_porter::lilith::{probe, source::LilithSource};
            let mut source = LilithSource::open(&source_root)?;
            let path = probe::resolve_world(&source, &world)?;
            let layers = probe::probe_ground(&mut source, &path, x, z)?;
            if layers.is_empty() {
                println!("no collision over [{x}, {z}] from either source");
            }
            for layer in &layers {
                println!(
                    "y={:8.2}  {}  {}",
                    layer.y,
                    if layer.upward { "up  " } else { "down" },
                    layer.source
                );
            }
            if bsp_flags {
                for (y, flags, bsp) in probe::probe_bsp_flags(&mut source, &path, x, z)? {
                    println!("bsp_poly y={y:8.2} flags={flags:#06x} bsp={bsp}");
                }
            }
        }
        Command::LilithSpawnCandidates { source_root, world } => {
            use vostok_resource_porter::lilith::{probe, source::LilithSource};
            let mut source = LilithSource::open(&source_root)?;
            let worlds = if world == "all" {
                source.multiplayer_worlds()
            } else {
                vec![probe::resolve_world(&source, &world)?]
            };
            for path in worlds {
                println!("== {path}");
                match probe::spawn_candidates(&mut source, &path) {
                    Ok(candidates) => {
                        let usable = candidates.iter().filter(|c| c.usable).count();
                        println!("start_points={} usable={usable}", candidates.len());
                        for candidate in &candidates {
                            let height = |value: Option<f32>| {
                                value
                                    .map(|value| format!("{value:.2}"))
                                    .unwrap_or_else(|| "none".to_owned())
                            };
                            println!(
                                "{} [{:.2}, {:.2}, {:.2}] floor={} ceiling={} spawn_y={} name={}",
                                if candidate.usable {
                                    "usable "
                                } else {
                                    "no-fit "
                                },
                                candidate.position[0],
                                candidate.position[1],
                                candidate.position[2],
                                height(candidate.floor),
                                height(candidate.ceiling),
                                height(candidate.adjusted.map(|adjusted| adjusted[1])),
                                candidate.name.as_deref().unwrap_or("?"),
                            );
                        }
                    }
                    Err(error) => println!("error={error:#}"),
                }
            }
        }
        Command::LilithAuditShaders { source_root, world } => {
            use vostok_resource_porter::lilith::{probe, source::LilithSource};
            let mut source = LilithSource::open(&source_root)?;
            let worlds = if world == "all" {
                source.multiplayer_worlds()
            } else {
                vec![probe::resolve_world(&source, &world)?]
            };
            let census = probe::audit_shaders(&mut source, &worlds)?;
            for (shader, usage) in &census {
                println!(
                    "{shader}\tmaterials={} diffuse={} normal={} specular={}\te.g. {}",
                    usage.materials,
                    usage.with_diffuse,
                    usage.with_normal,
                    usage.with_specular,
                    usage.example
                );
            }
        }
        Command::LilithDumpObj {
            source_root,
            world,
            output,
        } => {
            use vostok_resource_porter::lilith::{probe, source::LilithSource};
            let mut source = LilithSource::open(&source_root)?;
            let path = probe::resolve_world(&source, &world)?;
            let (surfaces, vertices, triangles) = probe::dump_obj(&mut source, &path, &output)?;
            println!("world={path}");
            println!("surfaces={surfaces} vertices={vertices} triangles={triangles}");
            println!("obj={}", output.display());
        }
        Command::BuildLilithMap {
            manifest,
            source_root,
            target_db,
            output,
            camera_at_spawn,
        } => {
            let mut manifest = soc::SocMapManifest::load(manifest)?;
            manifest.camera_at_spawn = camera_at_spawn;
            let record = vostok_resource_porter::lilith::build::build_bundle(
                &manifest,
                &source_root,
                &target_db,
                &output,
            )?;
            println!("asset={}", record.asset_id);
            println!("source_world={}", record.source_world);
            println!("project={}", record.project_name);
            println!("models={}", record.models.len());
            println!("converted_surfaces={}", record.converted_surfaces);
            println!("rendered_triangles={}", record.rendered_triangles);
            println!("materials={}", record.materials);
            println!("textures={}", record.textures);
            println!("bound_normal_maps={}", record.bound_normal_maps);
            println!("collision_pieces={}", record.collision_pieces);
            println!("collision_vertices={}", record.collision_vertices);
            println!("collision_triangles={}", record.collision_triangles);
            for (shader, surfaces) in &record.dropped_materials {
                println!("dropped_surfaces[{shader}]={surfaces}");
            }
            println!(
                "collision render={} bsp={} blockers={} passable_surfaces={} empty_models={}",
                record.collision_report.render_triangles,
                record.collision_report.bsp_triangles,
                record.collision_report.blocker_triangles,
                record.collision_report.passable_surfaces,
                record.collision_report.empty_models
            );
            println!("start_points={}", record.start_points.len());
            println!("files={}", record.files.len());
            println!("bundle={}", output.display());
        }
        Command::Compose { bundles, output } => {
            let record = weapon::compose_bundles(&bundles, &output)?;
            println!("asset={}", record.asset_id);
            println!("bundles={}", record.bundles.len());
            println!("files={}", record.files.len());
            println!("overwritten_paths={}", record.overwritten_paths.len());
            println!("bundle={}", output.display());
        }
        Command::ExtractBundle {
            db,
            prefixes,
            output,
        } => {
            let count = weapon::extract_bundle(&db, &prefixes, &output)?;
            println!("files={count}");
            println!("bundle={}", output.display());
        }
        Command::AuditCollision { db } => {
            let report = vostok_resource_porter::collision_check::audit_database(&db)?;
            for (project, checked) in &report.checked {
                let dropped = report.dropped.get(project).map_or(&[][..], Vec::as_slice);
                println!("{project} checked={checked} uncookable={}", dropped.len());
                for name in dropped {
                    println!("  {name}");
                }
            }
            for (model, wrong) in &report.game_material_mismatches {
                println!("game-material mismatch {model}: {}", wrong.join(", "));
            }
            println!(
                "game_material_mismatches={}",
                report.game_material_mismatches.len()
            );
        }
        Command::PruneCollision { base_db, bundle } => {
            let report = vostok_resource_porter::collision_check::prune_uncookable_collision(
                &base_db, &bundle,
            )?;
            for (project, checked) in &report.checked {
                let dropped = report.dropped.get(project).map_or(0, Vec::len);
                println!("{project} checked={checked} dropped={dropped}");
            }
        }
        Command::Apply {
            base_db,
            bundle,
            output_db,
            force,
        } => {
            let sha = weapon::apply_bundle(&base_db, &bundle, &output_db, force)?;
            println!("output={}", output_db.display());
            println!("sha256={sha}");
        }
        Command::Verify { db, bundle } => {
            weapon::verify_bundle(&db, &bundle)?;
            println!("verified={}", db.display());
        }
        Command::ValidateModels { db } => {
            let report = vostok_resource_porter::model_validation::validate_database(&db)?;
            println!("validated_models={}", report.models);
        }
        Command::ValidateOverlay { base_db, overlay } => {
            let report = vostok_resource_porter::model_validation::validate_effective_overlay(
                &base_db, &overlay,
            )?;
            println!("validated_models={}", report.models);
            println!("validated_overlay_configs={}", report.overlay_configs);
        }
        Command::Pack { command } => run_pack_command(command)?,
    }
    Ok(())
}

fn run_pack_command(command: PackCommand) -> Result<()> {
    use vostok_resource_porter::content_pack;
    match command {
        PackCommand::Check {
            packs,
            base_db,
            base_patches,
        } => {
            let report = content_pack::check(&packs, base_db.as_deref(), &base_patches)?;
            for note in &report.notes {
                println!("note: {note}");
            }
            println!("packs={}", report.packs);
            println!("operations={}", report.operations);
            if base_db.is_some() {
                println!("effective_files={}", report.effective_files);
            }
            println!("ok");
        }
        PackCommand::Compose {
            base_db,
            packs,
            work_dir,
            output_db,
            server_export,
            force,
        } => {
            let record = content_pack::compose(&content_pack::ComposeOptions {
                base_db: &base_db,
                packs: &packs,
                work_dir: &work_dir,
                output_db: &output_db,
                server_export: server_export.as_deref(),
                force,
            })?;
            for note in &record.notes {
                println!("note: {note}");
            }
            for pack in &record.packs {
                println!("pack={} version={}", pack.id, pack.version);
            }
            println!("added_files={}", record.added_files.len());
            println!("replaced_files={}", record.replaced_files.len());
            println!("edited_files={}", record.edited_files.len());
            println!(
                "install_record={}",
                content_pack::install_record_path(&output_db).display()
            );
            if let Some(export) = &server_export {
                println!("server_export={}", export.display());
            }
            println!("output={}", output_db.display());
            println!("sha256={}", record.output_db.sha256);
        }
        PackCommand::Patch {
            base_db,
            base_patches,
            packs,
            replace,
            out_dir,
            archive,
            force,
        } => {
            let replace = replace
                .iter()
                .map(|item| {
                    let (path, file) = item
                        .split_once('=')
                        .with_context(|| format!("--replace {item}: ARCHIVE_PATH=FILE"))?;
                    Ok((path.to_owned(), PathBuf::from(file)))
                })
                .collect::<Result<Vec<_>>>()?;
            let record = content_pack::patch::patch(&content_pack::patch::PatchOptions {
                base_db: &base_db,
                base_patches: &base_patches,
                packs: &packs,
                replace: &replace,
                out_dir: &out_dir,
                archive: archive.as_deref(),
                force,
            })?;
            for note in &record.notes {
                println!("note: {note}");
            }
            for pack in &record.packs {
                println!("pack={} version={}", pack.id, pack.version);
            }
            for file in &record.files {
                println!(
                    "{}\t{}\t{}\t{}",
                    file.path, file.size, file.sha256, file.kind
                );
            }
            for path in &record.unchanged {
                println!("unchanged={path}");
            }
            println!("files={}", record.files.len());
            println!("out_dir={}", out_dir.display());
            println!(
                "record={}",
                content_pack::patch::record_path(&out_dir).display()
            );
            if let Some(archive) = &record.archive {
                println!(
                    "archive={} size={} sha256={}",
                    archive.path, archive.size, archive.sha256
                );
            }
        }
        PackCommand::Probes { db, patches } => {
            let mut layers = vec![db.clone()];
            layers.extend(patches.iter().cloned());
            let mut layered = ResourceDb::open_layers(&layers)?;
            let missing = content_pack::probes::missing_in_db(&mut layered)?;
            for m in &missing {
                println!(
                    "{}\tclient_objects[{}]\t{}\t{}\t{}\t{}",
                    m.project,
                    m.index,
                    m.name,
                    m.field,
                    m.texture,
                    m.missing.join(" ")
                );
            }
            println!("missing_probe_references={}", missing.len());
        }
        PackCommand::Verify { db, patches, packs } => {
            let operations = content_pack::verify(&db, &patches, &packs)?;
            println!("verified_operations={operations}");
            println!("verified={}", db.display());
        }
        PackCommand::ReuseTextures { base_db, base_patches, bundle, output, share_ports } => {
            let report = vostok_resource_porter::bundle_reuse::reuse(&vostok_resource_porter::bundle_reuse::Options {
                base_db: &base_db,
                base_patches: &base_patches,
                bundle: &bundle,
                output: &output,
                share_ports: &share_ports,
            })?;
            for (from, to) in &report.reused {
                println!("reused: {from} -> {to}");
            }
            for (from, to) in &report.shared {
                println!("shared: {from} -> {to}");
            }
            println!(
                "reused_textures={} shared={} unnamed_textures={} dropped_bytes={} rewritten_configs={}",
                report.reused.len(),
                report.shared.len(),
                report.unnamed_textures,
                report.dropped_bytes,
                report.rewritten_configs
            );
        }
        PackCommand::FromBundle {
            base_db,
            base_patches,
            build_base_db,
            requires,
            bundle,
            output,
            id,
            version,
        } => {
            let manifest = content_pack::from_bundle::from_bundle(
                &content_pack::from_bundle::FromBundleOptions {
                    base_db: &base_db,
                    base_patches: &base_patches,
                    build_base_db: build_base_db.as_deref(),
                    requires: &requires,
                    bundle: &bundle,
                    output: &output,
                    id: &id,
                    version: &version,
                },
            )?;
            for note in &manifest.notes {
                println!("note: {note}");
            }
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for operation in &manifest.operations {
                let kind = serde_json::to_value(operation)?["op"]
                    .as_str()
                    .unwrap_or("?")
                    .to_owned();
                *counts.entry(kind).or_default() += 1;
            }
            for (kind, count) in counts {
                println!("{kind}={count}");
            }
            println!("pack={}", output.display());
        }
    }
    Ok(())
}
