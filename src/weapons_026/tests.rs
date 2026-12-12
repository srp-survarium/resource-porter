// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::{Path, PathBuf};

use super::clips::{EVENT_HEADER_026, clip_header, engine_words_cleared, events_12_to_16};
use super::config::{conform_schema, schema, weapon_config};
use super::donor::{RULES_029A3, RULES_031A2};
use super::manifest::{KillFeed, Weapon, WeaponPort};
use super::*;

fn t(fields: Vec<(&str, V)>) -> V {
    V::Named(fields.into_iter().map(|(n, v)| field(n, v)).collect())
}
fn list(items: Vec<V>) -> V {
    V::Indexed(items)
}

#[test]
fn conform_keeps_the_templates_keys_with_the_donors_values() {
    let template = t(vec![
        ("a", V::Float(0.5)),
        ("b", t(vec![("c", V::Integer(1)), ("d", V::Integer(2))])),
        ("only_026", V::Boolean(true)),
    ]);
    let donor = t(vec![
        ("a", V::Integer(3)),
        ("b", t(vec![("c", V::Integer(9)), ("extra", V::Integer(7))])),
        ("only_031", V::Boolean(false)),
    ]);
    assert_eq!(
        conform(&donor, &template),
        t(vec![
            ("a", V::Float(3.0)),
            ("b", t(vec![("c", V::Integer(9)), ("d", V::Integer(2))])),
            ("only_026", V::Boolean(true)),
        ])
    );
    // A float stays a float where the template has an integer (1.98 recoil).
    assert_eq!(conform(&V::Float(1.98), &V::Integer(2)), V::Float(1.98));
}

#[test]
fn a_key_some_native_weapon_reads_is_kept_though_the_template_lacks_it() {
    let template = t(vec![("parameters", t(vec![("weight", V::Float(3.0))]))]);
    let other = t(vec![("parameters", t(vec![("aim_offset", V::Float(0.1))]))]);
    let schema = schema([&template, &other]);
    let donor = t(vec![(
        "parameters",
        t(vec![
            ("weight", V::Float(2.5)),
            ("aim_offset", V::Float(0.06)),
            ("faction_data", V::Integer(2)),
        ]),
    )]);
    assert_eq!(
        conform_schema(&donor, &template, &schema),
        t(vec![(
            "parameters",
            t(vec![
                ("weight", V::Float(2.5)),
                ("aim_offset", V::Float(0.06))
            ])
        )])
    );
}

fn chunk(id: u32, body: &[u8]) -> Vec<u8> {
    let mut b = id.to_le_bytes().to_vec();
    b.extend((body.len() as u32).to_le_bytes());
    b.extend_from_slice(body);
    b
}

#[test]
fn mesh_statistics_go_and_anything_else_unknown_is_refused() {
    let native = [chunk(3, &[1; 40]), chunk(4, &[2; 10])].concat();
    let donor = [native.clone(), chunk(110, &[0; 4])].concat();
    assert_eq!(strip_mesh_statistics(&donor).unwrap(), native);
    assert_eq!(strip_mesh_statistics(&native).unwrap(), native);
    assert!(strip_mesh_statistics(&[native.clone(), chunk(5, &[0; 4])].concat()).is_err());
}

/// A clip of one bone (nine curves of one pair each) and `events` event
/// channels in the later builds' 12-byte layout.
fn clip_12(events: usize) -> Vec<u8> {
    let bones = 1;
    let mut b = vec![bones as u8, 0, events as u8, 1];
    let base = 4 + bones * 0x48;
    let data = base + events * 12;
    for slot in 0..9 {
        let at = 4 + slot * 8;
        let target = data + slot * 12;
        b.extend(((target - at) as u32).to_le_bytes());
        b.extend(0u32.to_le_bytes());
    }
    let events_at = data + 9 * 12;
    let mut curves = vec![];
    for _ in 0..9 {
        curves.extend(1u32.to_le_bytes());
        curves.extend(0.0f32.to_le_bytes());
        curves.extend(1.0f32.to_le_bytes());
    }
    let mut channel_at = vec![];
    let mut channels = vec![];
    for e in 0..events {
        channel_at.push(events_at + channels.len());
        channels.extend(0.5f32.to_le_bytes());
        channels.push(e as u8);
        channels.extend(format!("ch{e}\0").as_bytes());
        while channels.len() % 4 != 0 {
            channels.push(0);
        }
    }
    for (e, at) in channel_at.iter().enumerate() {
        let header = base + e * 12;
        b.extend(((at - header) as u32).to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend([1u8, 0, 1, 2]);
    }
    b.extend(curves);
    b.extend(channels);
    b
}

#[test]
fn clip_event_headers_grow_to_16_bytes_and_every_slot_keeps_its_data() {
    for events in [0, 1, 3] {
        let later = clip_12(events);
        let ours = events_12_to_16(&later).unwrap();
        let h = clip_header(&ours).unwrap();
        assert_eq!(ours.len(), later.len() + 4 * events, "{events}");
        let names = clips::event_names(&ours).unwrap();
        assert_eq!(names.len(), h.events);
        for (e, name) in names.iter().enumerate() {
            assert_eq!(name, &format!("ch{e}"));
        }
        let base = 4 + 0x48;
        for e in 0..events {
            let at = base + e * EVENT_HEADER_026;
            assert_eq!(&ours[at + 8..at + 12], &[1, 0, 1, 2]);
            assert_eq!(&ours[at + 12..at + 16], &[0; 4]);
        }
    }
}

#[test]
fn two_clips_that_differ_only_in_engine_words_compare_equal() {
    let a = events_12_to_16(&clip_12(2)).unwrap();
    let mut b = a.clone();
    // Patch 19's clips keep the 12-byte offsets unshifted.
    b[4] ^= 0x08;
    b[4 + 0x48 + 4] = 0x35;
    assert_eq!(
        engine_words_cleared(&a).unwrap(),
        engine_words_cleared(&b).unwrap()
    );
    let mut c = a.clone();
    let last = c.len() - 8;
    c[last] ^= 1;
    assert_ne!(
        engine_words_cleared(&a).unwrap(),
        engine_words_cleared(&c).unwrap()
    );
}

#[test]
fn state_types_map_by_build() {
    assert_eq!(RULES_031A2.state_type(313).unwrap(), 314);
    assert_eq!(RULES_031A2.state_type(315).unwrap(), 316);
    assert_eq!(RULES_031A2.state_type(320).unwrap(), 321);
    assert_eq!(RULES_031A2.state_type(305).unwrap(), 305);
    assert_eq!(RULES_029A3.state_type(314).unwrap(), 314);
    assert!(RULES_031A2.state_type(399).is_err());
}

// --- Reverb layers ---------------------------------------------------------

/// A composite item: name, resource type, start offset, window, enabled.
fn sound_item(name: &str, kind: i32, start: i32, window: (i32, i32), enabled: bool) -> V {
    t(vec![
        ("filename", s(name)),
        ("enabled", V::Boolean(enabled)),
        ("max_distance", V::Integer(window.1)),
        ("resource_type", V::Integer(kind)),
        ("start_offset", V::Integer(start)),
        ("start_offset_max", V::Integer(start)),
        ("min_distance", V::Integer(window.0)),
    ])
}

fn composite(items: Vec<V>) -> V {
    t(vec![(
        "composite_sound",
        t(vec![
            ("master_layer_index", V::Integer(0)),
            ("use_master_layer_index", V::Boolean(false)),
            ("sound_items", list(items)),
        ]),
    )])
}

fn located(mut item: V, environment: &str) -> V {
    item.set_path("sound_environment", s(environment)).unwrap();
    item
}

/// An SPL preset whose volume falls to 0 at `end` metres.
fn spl(end: f32) -> V {
    let key = |x: f32, y: f32| t(vec![("position", V::Float2([x, y]))]);
    t(vec![(
        "volume",
        t(vec![("key1", key(end, 0.0)), ("key0", key(0.0, 1.0))]),
    )])
}

fn raw_options(preset: &str) -> V {
    t(vec![("options", t(vec![("spl_preset", s(preset))]))])
}

/// A donor's reverb composites and sounds, as `reverb::layers_of` reads them.
fn reverb_files(path: &str) -> anyhow::Result<Option<V>> {
    use reverb::composite_file;
    let env = "weapons/environments";
    Ok(Some(
        if path == composite_file(&format!("{env}/weapons_3rd_view")) {
            composite(vec![
                located(
                    sound_item(&format!("{env}/school_3rd"), 257, 0, (0, 2000), true),
                    "school_outdoor",
                ),
                located(
                    sound_item(&format!("{env}/rudnya_3rd"), 257, 0, (0, 2000), true),
                    "rudnya_outdoor",
                ),
            ])
        } else if path == composite_file(&format!("{env}/rudnya_3rd")) {
            composite(vec![
                sound_item("distant", 258, 0, (0, 2000), true),
                sound_item("core", 256, 10, (0, 2000), false),
                sound_item("near", 258, 0, (0, 21), true),
                sound_item("far_only", 256, 0, (300, 2000), true),
                sound_item("unknown_reach", 258, 0, (0, 2000), true),
            ])
        } else if path == composite_file(&format!("{env}/weapons_1st_view_one_shot")) {
            composite(vec![located(
                sound_item("own_tail", 258, 80, (0, 2000), true),
                "rudnya_outdoor",
            )])
        } else {
            match path {
                "sounds/collections/distant.sound_collection" => t(vec![(
                    "collection",
                    t(vec![(
                        "sound_items",
                        list(vec![
                            t(vec![("filename", s("d1"))]),
                            t(vec![("filename", s("d2"))]),
                        ]),
                    )]),
                )]),
                "sounds/collections/near.sound_collection" => t(vec![(
                    "collection",
                    t(vec![(
                        "sound_items",
                        list(vec![t(vec![("filename", s("n1"))])]),
                    )]),
                )]),
                "sounds/collections/unknown_reach.sound_collection" => t(vec![(
                    "collection",
                    t(vec![(
                        "sound_items",
                        list(vec![t(vec![("filename", s("plain"))])]),
                    )]),
                )]),
                "sounds/single/d1.raw_options" | "sounds/single/d2.raw_options" => {
                    raw_options("main_distant")
                }
                "sounds/single/core.raw_options" => raw_options("core_distant"),
                "sounds/single/n1.raw_options" => raw_options("main_3rd_view"),
                "sounds/single/plain.raw_options" => raw_options("default"),
                "sounds/spl/main_distant.spl" => spl(200.0),
                "sounds/spl/core_distant.spl" => spl(240.0),
                "sounds/spl/main_3rd_view.spl" => spl(19.293),
                "sounds/spl/default.spl" => spl(80.0),
                _ => return Ok(None),
            }
        },
    ))
}

fn windows(composite: &V) -> Vec<(String, i32, (i32, i32), bool)> {
    reverb::items(composite)
        .unwrap()
        .iter()
        .map(|i| {
            let i = reverb::Item::parse(i).unwrap();
            (
                i.name,
                i.play.start_offset,
                (i.play.min_distance, i.play.max_distance),
                i.play.enabled,
            )
        })
        .collect()
}

#[test]
fn a_third_view_reverb_is_its_rudnya_composites_layers_in_the_guns_composite() {
    let gun = composite(vec![
        sound_item("weapons/gun/loud_m", 258, 0, (0, 21), true),
        sound_item(
            "weapons/environments/weapons_3rd_view",
            257,
            5,
            (0, 250),
            true,
        ),
    ]);
    let out = reverb::with_reverb_layers(&gun, &mut reverb_files).unwrap();
    let w = |n: &str, start, window, enabled| (n.to_owned(), start, window, enabled);
    assert_eq!(
        windows(&out),
        vec![
            w("weapons/gun/loud_m", 0, (0, 21), true),
            // The gun's window, ended where the curve is silent (200 m).
            w("distant", 5, (0, 200), true),
            // Offsets add up; disabled in the donor stays disabled.
            w("core", 15, (0, 240), false),
            // The donor's own window, inside the curve's 19.3 m reach.
            w("near", 5, (0, 20), true),
            // A preset `default` (2/d, never silent) keeps the window.
            w("unknown_reach", 5, (0, 250), true),
        ],
        "far_only (300-2000) never meets the gun's 0-250"
    );
    // The item keeps the 0.26g template's keys, none of the donor's.
    let item = &reverb::items(&out).unwrap()[1];
    assert!(item.named("sound_environment").is_none());
}

#[test]
fn a_first_view_reverb_is_its_rudnya_collection_with_its_offset() {
    let gun = composite(vec![sound_item(
        "weapons/environments/weapons_1st_view_one_shot",
        257,
        0,
        (0, 2000),
        true,
    )]);
    let out = reverb::with_reverb_layers(&gun, &mut reverb_files).unwrap();
    assert_eq!(
        windows(&out),
        vec![("own_tail".to_owned(), 80, (0, 2000), true)]
    );
}

#[test]
fn relayer_replaces_an_earlier_ports_outdoor_collection_only() {
    let donor = composite(vec![
        sound_item("weapons/akm_n/loud_m", 258, 0, (0, 21), true),
        sound_item(
            "weapons/environments/weapons_3rd_view",
            257,
            0,
            (0, 250),
            true,
        ),
    ]);
    let live = composite(vec![
        sound_item("weapons/akm_n_069/loud_m", 258, 0, (0, 21), true),
        sound_item("near", 258, 0, (0, 250), true),
    ]);
    let out = reverb::relayer(&live, &donor, &mut reverb_files).unwrap();
    let names: Vec<String> = windows(&out).into_iter().map(|w| w.0).collect();
    assert_eq!(
        names,
        [
            "weapons/akm_n_069/loud_m",
            "distant",
            "core",
            "near",
            "unknown_reach"
        ]
    );
    // A live item of another window is not the donor's: refused.
    let other = composite(vec![
        sound_item("weapons/akm_n_069/loud_m", 258, 0, (0, 21), true),
        sound_item("near", 258, 0, (0, 2000), true),
    ]);
    assert!(reverb::relayer(&other, &donor, &mut reverb_files).is_err());
    // Under a master layer the layers' own curves do not apply: refused.
    let mut master = live.clone();
    master
        .set_path("composite_sound.use_master_layer_index", V::Boolean(true))
        .unwrap();
    assert!(reverb::relayer(&master, &donor, &mut reverb_files).is_err());
}

#[test]
fn globs() {
    use super::compare::glob;
    assert!(glob("a/*/c", "a/b/c"));
    assert!(glob("*.material", "x/y.material"));
    assert!(glob("wpn_*.options", "wpn_ak.options"));
    assert!(!glob("wpn_*.options", "wpn_ak.material"));
    assert!(glob("*", "anything"));
}

fn rifle_state(kind: i32, clip: &str) -> V {
    t(vec![
        ("state_type", V::Integer(kind)),
        (
            "animations",
            list(vec![s(format!(
                "resources/animations/single/weapons/{clip}"
            ))]),
        ),
    ])
}

fn template() -> V {
    t(vec![
        (
            "parameters",
            t(vec![
                ("bullet_damage", V::Float(0.5)),
                ("bullet_pierce", V::Float(0.3)),
                ("stopping_power", V::Float(0.2)),
                ("aim_time", V::Float(0.3)),
                ("base_dispersion", V::Float(0.2)),
                ("min_damage_distance", V::Integer(50)),
                ("rounds_per_minute", V::Integer(650)),
                ("weight", V::Float(3.4)),
                ("magazine_capacity", V::Integer(30)),
                ("stamina_damage", V::Integer(20)),
                ("pain_health_modifier", V::Integer(0)),
                ("degrade_per_match", V::Float(0.01)),
                ("degrade_per_use", V::Float(0.0005)),
                ("repair_cost_ratio", V::Float(0.1)),
                ("available_modifications_mask", s("111")),
                ("min_damage_amount", V::Float(0.6)),
                ("aim_offset", V::Float(0.028)),
            ]),
        ),
        (
            "states",
            t(vec![
                ("reload", rifle_state(303, "ak/item/stand/3rd_view/reload")),
                ("melee", rifle_state(321, "ak/player/kick")),
            ]),
        ),
        ("melee", t(vec![("k_damage", V::Float(1.5))])),
        ("particles", t(vec![("shoot_pfx_count", V::Integer(3))])),
        (
            "ui_desc",
            t(vec![
                ("icon", list(vec![V::Integer(1), V::Integer(1)])),
                ("combat_log_icon", V::Integer(49)),
                ("props_list", list(vec![])),
            ]),
        ),
    ])
}

fn donor() -> V {
    let mut reload = rifle_state(313, "ots14/item/stand/3rd_view/reload_tactic");
    reload
        .set_path("emotion_animations", list(vec![s("x")]))
        .unwrap();
    t(vec![
        (
            "parameters",
            t(vec![
                ("bullet_damage", V::Float(0.35)),
                ("bullet_pierce", V::Float(0.45)),
                ("stopping_power", V::Float(0.3)),
                ("aim_time", V::Float(0.2)),
                ("base_dispersion", V::Float(0.2)),
                ("min_damage_distance", V::Integer(65)),
                ("rounds_per_minute", V::Integer(700)),
                ("weight", V::Float(2.75)),
                ("magazine_capacity", V::Integer(20)),
                ("stamina_damage", V::Float(0.3)),
                ("health_modifier", V::Integer(4)),
                ("degrade_per_match", V::Float(0.03)),
                ("faction_data", t(vec![("faction_id", V::Integer(2))])),
            ]),
        ),
        (
            "states",
            t(vec![
                ("reload", reload),
                (
                    "melee",
                    rifle_state(320, "base/player/1st_view/melee/kick_grip1"),
                ),
                ("emote", rifle_state(330, "ots14/emote")),
            ]),
        ),
        ("melee", t(vec![("k_damage", V::Integer(5))])),
        ("compatible_ammo", list(vec![V::Integer(300)])),
        (
            "ui_desc",
            t(vec![
                ("icon", list(vec![V::Integer(6), V::Integer(5)])),
                ("combat_log_icon", V::Integer(72)),
                ("props_list", list(vec![])),
            ]),
        ),
    ])
}

fn weapon() -> Weapon {
    serde_json::from_value(serde_json::json!({
        "name": "ots14", "dict_id": 2261,
        "donor_item": "gameplay/items/weapons/assault/ots14.options",
        "config": "gameplay/items/weapons/wpn_ots14.options",
        "template": "gameplay/items/weapons/wpn_val.options",
        "base_cost": 50000, "ammo": [300],
        "set": {"parameters.bullet_damage": 0.5, "parameters.weight": 2.7},
        "lobby_icon": {"row": 6, "col": 5, "donor_png": "x.png"},
        "kill_feed": {"icon": 72, "donor_png": null}
    }))
    .unwrap()
}

#[test]
fn a_gun_takes_the_donors_states_on_026gs_types_and_keys() {
    let template = template();
    let schema = schema([&template]);
    let (cfg, notes) = weapon_config(
        &RULES_031A2,
        &weapon(),
        &donor(),
        &template,
        &schema,
        &|_| false,
    )
    .unwrap();
    // The donor's reload, on 0.26g's type, less the keys no native state has.
    assert_eq!(
        get(&cfg, "states.reload.state_type"),
        Some(&V::Integer(314))
    );
    assert_eq!(
        string_of(get(&cfg, "states.reload.animations.0")),
        Some("resources/animations/single/weapons/ots14/item/stand/3rd_view/reload_tactic")
    );
    assert!(get(&cfg, "states.reload.emotion_animations").is_none());
    // The melee plays weapons/base: the template's, and 0.26g's melee values.
    assert_eq!(get(&cfg, "states.melee.state_type"), Some(&V::Integer(321)));
    assert_eq!(get(&cfg, "melee.k_damage"), Some(&V::Float(1.5)));
    assert!(get(&cfg, "states.emote").is_none());
    assert!(notes.iter().any(|n| n.contains("states.emote")));
    // Renamed and rescaled keys; the native systems' values; the balance.
    assert_eq!(
        get(&cfg, "parameters.pain_health_modifier"),
        Some(&V::Integer(4))
    );
    assert_eq!(
        get(&cfg, "parameters.stamina_damage"),
        Some(&V::Integer(30))
    );
    assert_eq!(
        get(&cfg, "parameters.degrade_per_match"),
        Some(&V::Float(0.01))
    );
    assert!(get(&cfg, "parameters.faction_data").is_none());
    // The template's aim offset fits its model, not the donor's.
    assert!(get(&cfg, "parameters.aim_offset").is_none());
    assert!(get(&cfg, "compatible_ammo").is_none());
    assert_eq!(get(&cfg, "parameters.bullet_damage"), Some(&V::Float(0.5)));
    // Icons and the card from the final values.
    assert_eq!(get(&cfg, "ui_desc.icon.0"), Some(&V::Integer(6)));
    assert_eq!(get(&cfg, "ui_desc.combat_log_icon"), Some(&V::Integer(72)));
    let Some(V::Indexed(rows)) = get(&cfg, "ui_desc.props_list") else {
        panic!("no card");
    };
    let card: Vec<(i32, String)> = rows
        .iter()
        .map(|r| match (r.named("prop_id"), r.named("prop_value")) {
            (Some(V::Integer(i)), Some(V::String(v))) => (*i, v.clone()),
            _ => panic!("card row {r:?}"),
        })
        .collect();
    assert_eq!(card[0], (1, "50".into()));
    assert_eq!(card[1], (3, "45".into()));
    // The magazine row the live cards have (134, after the rate of fire).
    assert_eq!(card[6], (4, "700".into()));
    assert_eq!(card[7], (134, "20".into()));
    assert_eq!(card[8], (15, "2.7".into()));
}

#[test]
fn a_copy_of_a_native_weapon_keeps_the_native_states() {
    let template = template();
    let schema = schema([&template]);
    let mut w = weapon();
    w.copy_of_template = true;
    let (cfg, _) =
        weapon_config(&RULES_031A2, &w, &donor(), &template, &schema, &|_| false).unwrap();
    assert_eq!(get(&cfg, "states"), get(&template, "states"));
}

#[test]
fn a_manifest_refuses_twice_used_ids_and_cells() {
    let mut port = WeaponPort {
        format_version: 1,
        id: "x".into(),
        donor_build: donor::DonorBuild::V031a2,
        weapons: vec![weapon()],
        modules: vec![],
        external_ammo: vec![],
        ammo_items: vec![],
        dir: PathBuf::new(),
    };
    port.check().unwrap();
    let mut second = weapon();
    second.name = "other".into();
    second.config = "gameplay/items/weapons/wpn_other.options".into();
    port.weapons.push(second.clone());
    assert!(port.check().unwrap_err().to_string().contains("2261"));
    second.dict_id = 2262;
    port.weapons[1] = second.clone();
    assert!(port.check().unwrap_err().to_string().contains("lobby cell"));
    second.lobby_icon = None;
    second.kill_feed = KillFeed {
        icon: 71,
        donor_png: None,
    };
    port.weapons[1] = second;
    port.check().unwrap();
}

#[test]
fn every_shipped_port_manifest_parses() {
    let ports = Path::new(env!("CARGO_MANIFEST_DIR")).join("ports");
    let mut seen = 0;
    for entry in std::fs::read_dir(ports).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("weapons-") && name.ends_with(".json") {
            WeaponPort::load(&path).unwrap();
            seen += 1;
        }
    }
    assert!(seen >= 1);
}

/// Patch 19's 0.29a3 weapons, ported again by the tool from the same donor
/// and compared with patch 19's files: every difference explained
/// (`ports/weapons-029a3-patch19.known.tsv`). Needs the donor
/// (`VOSTOK_029A3_DONOR`: its `.split` list), the stock database
/// (`VOSTOK_026G_DB`) and the patches (`VOSTOK_026G_PATCHES`: the folder of
/// `resources.db.patch_<n>`); skipped without them.
#[test]
fn the_tool_gives_patch_19s_weapons() {
    let (Some(donor), Some(stock), Some(patches)) = (
        std::env::var_os("VOSTOK_029A3_DONOR"),
        std::env::var_os("VOSTOK_026G_DB"),
        std::env::var_os("VOSTOK_026G_PATCHES"),
    ) else {
        eprintln!("skipped: set VOSTOK_029A3_DONOR, VOSTOK_026G_DB and VOSTOK_026G_PATCHES");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("ports");
    let port = WeaponPort::load(&root.join("weapons-029a3-patch19.json")).unwrap();
    let patches = PathBuf::from(patches);
    let mut layers = vec![PathBuf::from(stock)];
    for n in [12, 14, 17] {
        layers.push(patches.join(format!("resources.db.patch_{n}")));
    }
    let mut donor = donor::ArchiveDonor::open(Path::new(&donor), port.donor_build).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("bundle");
    build(&port, &mut donor, &layers, &out).unwrap();
    let known = compare::load_known(&root.join("weapons-029a3-patch19.known.tsv")).unwrap();
    let mut reference = crate::ResourceDb::open(patches.join("resources.db.patch_19")).unwrap();
    let report = compare::compare(&out.join("overlay"), &mut reference, &known).unwrap();
    assert_eq!(report.unexplained().count(), 0, "{}", report.summary());
}

// --- Modules -------------------------------------------------------------

/// A 0.26g mesh of `quads` (each two triangles), 36-byte vertices.
fn mesh_bytes(quads: &[[[f32; 3]; 4]]) -> Vec<u8> {
    let mut vertices = ((quads.len() * 4) as u32).to_le_bytes().to_vec();
    let mut indices = ((quads.len() * 6) as u32).to_le_bytes().to_vec();
    for (q, quad) in quads.iter().enumerate() {
        for p in quad {
            for c in p {
                vertices.extend(c.to_le_bytes());
            }
            vertices.extend([0u8; 24]);
        }
        let b = (q * 4) as u16;
        for i in [b, b + 1, b + 2, b, b + 2, b + 3] {
            indices.extend(i.to_le_bytes());
        }
    }
    [chunk(3, &vertices), chunk(4, &indices)].concat()
}

/// A quad across the barrel (x, y) at length `z`, `r` wide.
fn ring(z: f32, r: f32) -> [[f32; 3]; 4] {
    [[-r, -r, z], [r, -r, z], [r, r, z], [-r, r, z]]
}

fn module(kind: &str, name: &str, donor_model: &str) -> manifest::Module {
    serde_json::from_value(serde_json::json!({
        "name": name, "kind": kind, "dict_id": 2900,
        "donor_model": donor_model, "model": format!("weapons/attach/{name}"),
        "config": format!("gameplay/items/scopes/{name}.options"),
        "template": "gameplay/items/scopes/scope_pso1.options", "base_cost": 9000,
        "locator": null, "set": {}
    }))
    .unwrap()
}

#[test]
fn a_built_in_brake_is_cut_and_a_device_placed_at_the_muzzle() {
    use super::modules::{Mesh, cut_builtin, placed, placement};
    // Our gun: a barrel (base) and a brake past it (z 0.50..0.58), as a
    // 0.31a2 mesh with the device built in.
    let barrel = [ring(0.0, 0.01), ring(0.25, 0.01), ring(0.5, 0.01)];
    let brake = [ring(0.52, 0.015), ring(0.56, 0.015)];
    let ours = Mesh::parse(&mesh_bytes(&[barrel.as_slice(), brake.as_slice()].concat())).unwrap();
    let base = Mesh::parse(&mesh_bytes(&barrel)).unwrap();
    // 0.69d0's stock brake module, origin at its rear, placed at muzzle_point.
    let device = Mesh::parse(&mesh_bytes(&[ring(0.02, 0.015), ring(0.06, 0.015)])).unwrap();
    let at = placement([0.0, 0.0, 0.5], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
    let (kept, cut) = cut_builtin(&ours, &base.positions, &placed(&device, at));
    assert_eq!(cut, 4, "the brake's two quads");
    assert_eq!(kept.len(), 6, "the barrel stays");
    // A device elsewhere cuts nothing.
    let (kept, cut) = cut_builtin(&ours, &base.positions, &placed(&device, [0.0, 0.3, 0.0]));
    assert_eq!((kept.len(), cut), (10, 0));
    // Written back: the same vertices, the kept triangles.
    let bare = Mesh::parse(&ours.with_triangles(&kept)).unwrap();
    assert_eq!(bare.positions, ours.positions);
    assert_eq!(bare.triangles.len(), 10);
}

#[test]
fn a_render_shows_the_gun_and_its_module() {
    use super::modules::{Mesh, png, render_side};
    let gun = Mesh::parse(&mesh_bytes(&[[
        [0.0, -0.02, 0.0],
        [0.0, -0.02, 0.5],
        [0.0, 0.02, 0.5],
        [0.0, 0.02, 0.0],
    ]]))
    .unwrap();
    let (w, h, rgba) =
        render_side(&[(&gun.positions, &gun.triangles, [200, 200, 200])], 200).unwrap();
    assert_eq!(w, 200);
    let lit = rgba.chunks(4).filter(|p| p[3] == 255).count();
    assert!(lit > w * h / 2, "{lit} of {}", w * h);
    assert!(png(w, h, &rgba).unwrap().starts_with(b"\x89PNG"));
}

fn scope_template() -> V {
    t(vec![
        ("parameters", t(vec![("type", s("scope"))])),
        (
            "data",
            t(vec![
                ("idle_model", s("weapons/attach/pso1")),
                ("aimed_model", s("weapons/attach/pso1_aim")),
                ("fov_factor", V::Float(0.6)),
            ]),
        ),
    ])
}

#[test]
fn one_module_of_each_kind_gets_its_item_config() {
    use super::modules::module_config;
    // A scope: its views.
    let mut scope = module("scope", "srp_scope_x", "weapons/modules/scopes/x");
    scope
        .set
        .insert("data.fov_factor".into(), serde_json::json!(0.5));
    let cfg = module_config(&scope, &scope_template()).unwrap();
    assert_eq!(
        string_of(get(&cfg, "data.idle_model")),
        Some("weapons/attach/srp_scope_x")
    );
    assert_eq!(get(&cfg, "data.fov_factor"), Some(&V::Float(0.5)));
    // A muzzle brake: the kit's keys, at muzzle_point.
    let brake = module(
        "muzzle_brake",
        "srp_brake_x",
        "weapons/modules/muzzle_brakes/x_muzzlebrake",
    );
    let cfg = module_config(&brake, &scope_template()).unwrap();
    assert_eq!(
        string_of(get(&cfg, "data.srp_muzzle_model")),
        Some("weapons/attach/srp_brake_x")
    );
    assert_eq!(
        string_of(get(&cfg, "data.srp_locator")),
        Some("muzzle_point")
    );
    assert_eq!(string_of(get(&cfg, "parameters.type")), Some("srp_muzl"));
    // A grip.
    let grip = module("grip", "srp_grip_x", "weapons/modules/foregrips/x");
    let cfg = module_config(&grip, &scope_template()).unwrap();
    assert_eq!(
        string_of(get(&cfg, "data.srp_grip_model")),
        Some("weapons/attach/srp_grip_x")
    );
    assert_eq!(
        string_of(get(&cfg, "data.srp_locator")),
        Some("picatinny_grip_point")
    );
    // No suppressors.
    let can = module("muzzle_brake", "srp_can", "weapons/modules/silencers/pbs_1");
    assert!(module_config(&can, &scope_template()).is_err());
}

// --- Resources a config names ------------------------------------------

#[test]
fn a_config_naming_a_missing_resource_is_refused() {
    use super::resources::{check_resources, resource_files};
    let cfg = t(vec![
        (
            "object",
            t(vec![
                ("model", s("weapons/g/g")),
                ("skeleton", s("weapons/g/g")),
            ]),
        ),
        (
            "particles",
            t(vec![
                ("shoot", s("fx/weapons/m4a1")),
                ("bullet_shells", s("shells/5_45x040")),
            ]),
        ),
        (
            "states",
            t(vec![(
                "fire",
                t(vec![
                    (
                        "animations",
                        list(vec![s("resources/animations/single/weapons/g/shoot")]),
                    ),
                    (
                        "sounds",
                        t(vec![(
                            "first_view",
                            list(vec![list(vec![V::Integer(257), s("weapons/g")])]),
                        )]),
                    ),
                ]),
            )]),
        ),
        (
            "user_animations",
            s("gameplay/items/weapons/common/rifles.user_animations"),
        ),
        (
            "ui_desc",
            t(vec![(
                "text_descriptions",
                t(vec![("name", s("st_g_name"))]),
            )]),
        ),
    ]);
    let files: Vec<String> = resource_files(&cfg)
        .unwrap()
        .into_iter()
        .map(|(_, f)| f)
        .collect();
    assert_eq!(
        files,
        [
            "models/weapons/g/g.skinned_model/settings",
            "animations/skeletons/weapons/g/g.skeleton",
            "particles/fx/weapons/m4a1.particle",
            "animations/single/weapons/g/shoot.b-spline",
            "sounds/composite/weapons/g.composite_sound",
            "gameplay/items/weapons/common/rifles.user_animations",
        ]
    );
    let none = std::collections::BTreeSet::new();
    let all_but_fx = |f: &str| f != "particles/fx/weapons/m4a1.particle";
    let error = check_resources("wpn_g", &cfg, &all_but_fx, &none)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("particles.shoot: particles/fx/weapons/m4a1.particle"),
        "{error}"
    );
    check_resources("wpn_g", &cfg, &|_| true, &none).unwrap();
    // A reference the native configs already carry (missing in 0.26g too) is
    // 0.26g's own: allowed; only a new missing one is refused.
    let native = super::resources::native_references([&cfg]);
    check_resources("wpn_g", &cfg, &|_| false, &native).unwrap();
    // A path under a key of no known kind is refused, not let through.
    let odd = t(vec![("data", t(vec![("strange", s("some/where"))]))]);
    assert!(resource_files(&odd).is_err());
}

#[test]
fn a_new_rounds_card_shows_its_own_pack_and_weight() {
    let row = |id: i32, v: &str| t(vec![("prop_value", s(v)), ("prop_id", V::Integer(id))]);
    let mut cfg = t(vec![
        (
            "parameters",
            t(vec![
                ("clip_size", V::Integer(100)),
                ("clip_weight", V::Float(1.0)),
            ]),
        ),
        (
            "ui_desc",
            t(vec![(
                "props_list",
                list(vec![
                    row(21, "100"),
                    row(22, "100"),
                    row(16, "30"),
                    row(15, "0.3"),
                ]),
            )]),
        ),
    ]);
    config::ammo_card(&mut cfg).unwrap();
    assert_eq!(
        string_of(get(&cfg, "ui_desc.props_list.2.prop_value")),
        Some("100")
    );
    assert_eq!(
        string_of(get(&cfg, "ui_desc.props_list.3.prop_value")),
        Some("1.0")
    );
    assert_eq!(
        string_of(get(&cfg, "ui_desc.props_list.0.prop_value")),
        Some("100")
    );
}

#[test]
fn a_vector_set_stays_a_vector() {
    let mut cfg = t(vec![("p", V::Float3([0.0, 0.0868, 0.178]))]);
    config::set_typed(&mut cfg, "p", &serde_json::json!([0.0, 0.0824, 0.178])).unwrap();
    assert_eq!(get(&cfg, "p"), Some(&V::Float3([0.0, 0.0824, 0.178])));
    assert!(config::set_typed(&mut cfg, "p", &serde_json::json!([0.0, 1.0])).is_err());
}

/// The lobby's `preview_item` is the gun's own idle, not the template's
/// gun's (the PKP's lobby idle on the Fort-401 crashed the lobby).
#[test]
fn preview_item_is_the_guns_own_idle() {
    let mut cfg = t(vec![
        (
            "states",
            t(vec![(
                "idle",
                t(vec![(
                    "animations",
                    list(vec![
                        s("resources/animations/single/weapons/g/item/stand/3rd_view/idle"),
                        s("resources/animations/single/weapons/g/item/stand/3rd_view/idle_empty"),
                    ]),
                )]),
            )]),
        ),
        (
            "user_animations_in_place",
            t(vec![(
                "preview_item",
                s("resources/animations/single/weapons/pkp/item/stand/3rd_view/idle"),
            )]),
        ),
    ]);
    let mut notes = vec![];
    super::config::own_preview_item(&mut cfg, &mut notes).unwrap();
    assert_eq!(
        get(&cfg, "user_animations_in_place.preview_item"),
        Some(&s(
            "resources/animations/single/weapons/g/item/stand/3rd_view/idle"
        ))
    );
    assert_eq!(notes.len(), 1);
    // The gun's own lobby pose stays.
    cfg.set_path(
        "user_animations_in_place.preview_item",
        s("resources/animations/single/weapons/g/item/stand/3rd_view/preview"),
    )
    .unwrap();
    super::config::own_preview_item(&mut cfg, &mut notes).unwrap();
    assert_eq!(
        get(&cfg, "user_animations_in_place.preview_item"),
        Some(&s(
            "resources/animations/single/weapons/g/item/stand/3rd_view/preview"
        ))
    );
    assert_eq!(notes.len(), 1);
    // A config without the key (no lobby pose) is left alone.
    let mut bare = t(vec![]);
    super::config::own_preview_item(&mut bare, &mut notes).unwrap();
    assert_eq!(bare, t(vec![]));
}

/// A clip is checked against the skeleton it is played on: the gun's for a
/// state's `animations` and `preview_item`, the player's for the rest.
#[test]
fn clips_of_another_skeleton_are_refused() {
    use super::resources::{ClipOwner, check_clip_skeletons};
    use std::collections::{BTreeMap, BTreeSet};
    assert_eq!(ClipOwner::of("states.idle.animations"), ClipOwner::Gun);
    assert_eq!(
        ClipOwner::of("user_animations_in_place.preview_item"),
        ClipOwner::Gun
    );
    assert_eq!(
        ClipOwner::of("states.idle.user_animations"),
        ClipOwner::Player
    );
    assert_eq!(
        ClipOwner::of("user_animations_in_place.preview"),
        ClipOwner::Player
    );
    assert_eq!(ClipOwner::of("recoil_animations"), ClipOwner::Player);
    let set = |b: &[&str]| b.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let gun = set(&["wpn_g", "offset", "bn_g_slide"]);
    let player = set(&["bip01", "bip01_r_hand"]);
    let clips: BTreeMap<&str, BTreeSet<String>> = BTreeMap::from([
        (
            "animations/g/idle.bones_names",
            set(&["object_movement", "wpn_g", "offset", "bn_g_slide"]),
        ),
        (
            "animations/pkp/idle.bones_names",
            set(&["object_movement", "wpn_pkp", "offset", "bn_pkp_belt"]),
        ),
        (
            "animations/hands/idle.bones_names",
            set(&["object_movement", "bip01", "bip01_r_hand"]),
        ),
    ]);
    let mut bones_of = |path: &str| Ok(clips.get(path).cloned());
    let cfg = |preview: &str, hands: &str| {
        t(vec![
            (
                "states",
                t(vec![(
                    "idle",
                    t(vec![
                        ("animations", list(vec![s("resources/animations/g/idle")])),
                        ("user_animations", list(vec![s(hands)])),
                    ]),
                )]),
            ),
            (
                "user_animations_in_place",
                t(vec![("preview_item", s(preview))]),
            ),
        ])
    };
    check_clip_skeletons(
        "wpn_g",
        &cfg(
            "resources/animations/g/idle",
            "resources/animations/hands/idle",
        ),
        &gun,
        &player,
        &mut bones_of,
    )
    .unwrap();
    let error = check_clip_skeletons(
        "wpn_g",
        &cfg(
            "resources/animations/pkp/idle",
            "resources/animations/hands/idle",
        ),
        &gun,
        &player,
        &mut bones_of,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("preview_item: animations/pkp/idle"),
        "{error}"
    );
    assert!(error.contains("bn_pkp_belt, wpn_pkp"), "{error}");
    // A gun clip played on the character is refused as well.
    let error = check_clip_skeletons(
        "wpn_g",
        &cfg("resources/animations/g/idle", "resources/animations/g/idle"),
        &gun,
        &player,
        &mut bones_of,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("user_animations: animations/g/idle"),
        "{error}"
    );
    // A clip no archive has is the missing-resource check's.
    check_clip_skeletons(
        "wpn_g",
        &cfg(
            "resources/animations/g/idle",
            "resources/animations/gone/idle",
        ),
        &gun,
        &player,
        &mut bones_of,
    )
    .unwrap();
}

/// A resource key naming nothing is refused.
#[test]
fn an_empty_resource_name_is_refused() {
    use super::resources::{resource_file, sound_file};
    assert!(resource_file("object.model", "").is_err());
    assert!(resource_file("particles.shoot", "").is_err());
    assert!(resource_file("states.idle.animations", "").is_err());
    assert!(sound_file(257, "").is_err());
    // An empty string under a key that names no resource is no reference.
    assert_eq!(
        resource_file("ui_desc.text_descriptions.name", "").unwrap(),
        None
    );
}

/// A sound's SPL preset is a file it needs (0.46c2's
/// `main_3rd_view_suppressed`, which 0.26g lacks, crashed matches).
#[test]
fn a_sounds_spl_preset_is_a_file_it_needs() {
    use super::resources::{spl_file, spl_preset};
    let options = |p: &str| t(vec![("options", t(vec![("spl_preset", s(p))]))]);
    assert_eq!(
        spl_preset(&options("main_3rd_view_suppressed")),
        Some("main_3rd_view_suppressed")
    );
    assert_eq!(spl_file("default"), "sounds/spl/default.spl");
    assert_eq!(spl_preset(&options("")), None);
    assert_eq!(spl_preset(&t(vec![])), None);
}

/// Screen shake is the template's (the live class's), not the donor's: a
/// 0.31a2 gun on 0.2/0.4 gets the live 0.8/1.0 x8.
#[test]
fn screen_shake_is_the_templates() {
    let recoil = |min: f32, max: f32, ts: i32| {
        t(vec![(
            "recoil",
            t(vec![
                ("min_shake_recoil", V::Float(min)),
                ("max_shake_recoil", V::Float(max)),
                ("shake_time_scale", V::Integer(ts)),
                ("recoil_power", V::Float(0.8)),
            ]),
        )])
    };
    let template = recoil(0.8, 1.0, 8);
    let mut cfg = recoil(2.4, 3.0, 8);
    let mut notes = vec![];
    config::template_shake(&mut cfg, &template, &mut notes).unwrap();
    assert_eq!(cfg, template);
    assert_eq!(notes.len(), 2);
}

/// Kill feed icons: a new number belongs to one gun, an image of its own
/// never replaces a live gun's, and a variant may share a live icon.
#[test]
fn kill_feed_icons_do_not_clash() {
    use super::icons::check_kill_feed;
    use std::collections::BTreeMap;
    let feed = |icon: i32, png: Option<&str>| KillFeed {
        icon,
        donor_png: png.map(str::to_owned),
    };
    let live = BTreeMap::from([(33, vec!["wpn_ppsh.options".to_owned()])]);
    let (cz, colt, drum) = (
        feed(82, Some("icon_83.png")),
        feed(99, None),
        feed(33, None),
    );
    check_kill_feed(
        &[("cz_75", &cz), ("colt_m1911", &colt), ("ppsh_drum", &drum)],
        &live,
    )
    .unwrap();
    let shared = feed(82, Some("icon_83.png"));
    let error = check_kill_feed(&[("cz_75", &cz), ("colt_m1911", &shared)], &live)
        .unwrap_err()
        .to_string();
    assert!(error.contains("82 is cz_75's too"), "{error}");
    let own_over_live = feed(33, Some("icon_34.png"));
    assert!(check_kill_feed(&[("ppsh_drum", &own_over_live)], &live).is_err());
    let twice = feed(99, None);
    assert!(check_kill_feed(&[("colt_m1911", &colt), ("other", &twice)], &live).is_err());
}

/// The card's dispersion is the one the game reads (dispersion/): the live
/// guns lost their parameters/ copy (skhid-srp's dead-keys-1).
#[test]
fn the_cards_dispersion_is_the_one_the_game_reads() {
    let p = |v: f32| V::Float(v);
    let cfg = t(vec![
        (
            "parameters",
            t(vec![
                ("bullet_damage", p(0.5)),
                ("bullet_pierce", p(0.3)),
                ("aim_time", p(0.25)),
                ("stopping_power", p(0.2)),
                ("min_damage_distance", V::Integer(20)),
                ("rounds_per_minute", V::Integer(700)),
                ("magazine_capacity", V::Integer(30)),
                ("weight", p(3.4)),
            ]),
        ),
        ("dispersion", t(vec![("base_dispersion", p(0.25))])),
    ]);
    let props = config::card_props(&cfg).unwrap();
    assert!(props.contains(&(2, "0.25".to_owned())), "{props:?}");
}

/// The test gun's config with `reload_time` in the template and the donor,
/// the donor's tactical time `tactical`, the manifest's `set` extra.
fn reload_config(
    tactical: Option<f32>,
    set: serde_json::Value,
    reload_kind: i32,
) -> anyhow::Result<V> {
    let mut template = template();
    template
        .set_path("parameters.reload_time", V::Float(3.17))
        .unwrap();
    let mut donor = donor();
    donor
        .set_path("parameters.reload_time", V::Float(4.0))
        .unwrap();
    donor
        .set_path(
            "states.reload",
            rifle_state(reload_kind, "ots14/item/stand/3rd_view/reload_tactic"),
        )
        .unwrap();
    if let Some(t) = tactical {
        donor
            .set_path("parameters.tactical_reload_time", V::Float(t))
            .unwrap();
    }
    let mut weapon = weapon();
    for (k, v) in set.as_object().unwrap() {
        weapon.set.insert(k.clone(), v.clone());
    }
    let schema = schema([&template]);
    weapon_config(&RULES_031A2, &weapon, &donor, &template, &schema, &|_| {
        false
    })
    .map(|(cfg, _)| cfg)
}

#[test]
fn a_two_clip_reload_takes_the_donors_tactical_ratio_on_its_own_reload_time() {
    // A 0.69d0-like donor, 4.0 full and 3.0 tactical: its reload_time is the port's.
    let cfg = reload_config(Some(3.0), serde_json::json!({}), 313).unwrap();
    assert_eq!(
        get(&cfg, "states.reload.state_type"),
        Some(&V::Integer(314))
    );
    assert_eq!(get(&cfg, "parameters.reload_time"), Some(&V::Float(4.0)));
    assert_eq!(
        get(&cfg, "parameters.tactical_reload_time"),
        Some(&V::Float(3.0))
    );
    // A balance that sets reload_time scales the tactical one with it: 3.17 x 0.75.
    let cfg = reload_config(
        Some(3.0),
        serde_json::json!({"parameters.reload_time": 3.17}),
        313,
    )
    .unwrap();
    assert_eq!(
        get(&cfg, "parameters.tactical_reload_time"),
        Some(&V::Float(2.38))
    );
}

#[test]
fn a_donor_without_a_tactical_time_takes_retails_median_ratio() {
    let cfg = reload_config(None, serde_json::json!({}), 313).unwrap();
    assert_eq!(
        get(&cfg, "parameters.tactical_reload_time"),
        Some(&V::Float(3.0))
    );
    let cfg = reload_config(
        None,
        serde_json::json!({"parameters.reload_time": 2.0}),
        313,
    )
    .unwrap();
    assert_eq!(
        get(&cfg, "parameters.tactical_reload_time"),
        Some(&V::Float(1.5))
    );
}

#[test]
fn the_manifest_may_set_the_tactical_time() {
    let cfg = reload_config(
        Some(3.0),
        serde_json::json!({"parameters.tactical_reload_time": 2.2}),
        313,
    )
    .unwrap();
    assert_eq!(
        get(&cfg, "parameters.tactical_reload_time"),
        Some(&V::Float(2.2))
    );
}

#[test]
fn a_one_clip_reload_has_no_tactical_time() {
    // 0.31's 303 is 0.26g's 303: one clip.
    let cfg = reload_config(Some(3.0), serde_json::json!({}), 303).unwrap();
    assert_eq!(
        get(&cfg, "states.reload.state_type"),
        Some(&V::Integer(303))
    );
    assert!(get(&cfg, "parameters.tactical_reload_time").is_none());
    assert!(
        reload_config(
            None,
            serde_json::json!({"parameters.tactical_reload_time": 2.0}),
            303
        )
        .is_err()
    );
}
