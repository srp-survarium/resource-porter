# Weapons of later builds for v0.26g

`vostok-port port-weapons` ports guns from a later Survarium build to 0.26g from a port manifest
(`ports/weapons-*.json`); `pack from-bundle` makes the content pack of its bundle;
`compare-weapons` checks a bundle against a patch players have; `render-weapon` draws a model's
side view. The code: `src/weapons_026/` (its module docs say each rule and why).

## What a port does

| part | how |
|---|---|
| files | everything a gun's config names (model, skeleton, clips, sounds, materials, textures), carried from the donor unless the target (the stock db and the players' patches) has the path |
| clips | the later builds write an event channel's header in 12 bytes, 0.26g in 16 (`clips.rs`) |
| hands clips | made to put the hands where the donor's first view does: a clip whose hands are off the gun's contact bones on 0.26g's first-person stance (0.31a2+ draw them on a third-person stance and rely on the hand IK) has that IK baked in; a pistol's clips are first re-based onto 0.26g's stance from the donor's first-person one (0.46c2's holds pistols 22 cm further out), and such a pistol plays its own copies of the template's 0.26g melee and grenade clips (`<clip>_<gun>`) with the `Weapon` bone moved so its grip is where the template's gun's is (`hands::regrip`: those states play the idle's gun clip, and 0.46c2's pistols hang the gun 20 cm back of 0.26g's) (`hands.rs`; `vostok-port hand-contact` measures each hand against the gun's contact bones) |
| meshes | 0.31's statistics chunk 110 dropped; otherwise 0.26g's layout |
| materials | the donor's on a native material of the same base material's effect keys |
| sound options | the donor's, less the keys 0.26g's exe does not read (`pitch`, `add_rms`) |
| firing sounds | the reverb layer `weapons/environments/weapons_<view>_view*` (per-location reverbs 0.26g's maps have no zones for) becomes its Rudnya outdoor item (patch 19's choice): the first view's collection, or the third view's composite (near tail and distant shot) nested into the gun's composite, each layer ending where its loudness curve does (`reverb.rs`) |
| item config | the donor's on a native template's keys and the natives' schema (a key some native weapon has is kept); the build's state types, renamed and rescaled keys (`donor.rs` `Rules`); a state or part that plays the later builds' shared `weapons/base` clips is the template's; durability, repair, modification mask and melee are 0.26g's (`config.rs` `NATIVE_PATHS`); then the manifest's `set`, icons and the card |
| reload | a two-clip reload (0.31's and 0.69's 313, 0.26g's 314: its `user_animations` `[tactical, empty]` by view and crouch, as the engine picks them, `ammo_in_magazine == 0` the empty slot; not a workaround) gets `parameters.tactical_reload_time`, timed apart by skhid-srp's exe patch 90 (`docs/notes/tactical-reload.md` there): the manifest's `set`, or its `reload_time` (now the empty magazine's) x the donor's `tactical_reload_time / reload_time` (0.46c2, 0.69d0), x 0.75 (0.69d0's median) for a donor without one (0.29a3, 0.31a2); a one-clip reload (303) has none (`config.rs` `tactical_reload_time`) |
| dictionary | a row like the template's (id, name, config, price), an `items_compatibility` row `compatibility_<gun>_<round>` a round |
| icons | the lobby cell (`icons/`, `atlas_icons_add`) and the kill feed image (`kill-feed/CombatLogWeapon<n>.png`, RGBA) for skhid-srp's hud |
| texts | `texts.tsv`: the keys the configs name with the live and donor texts; the texts themselves go into skhid-srp's localization tables |

## Adding a gun

1. **The donor:** a `resources.db`, or a split build's volumes listed in a `.split` file (one path
   a line, relative to the list). A build in 0.26g's formats with configs as files (0.29a3,
   0.31a2) is `ArchiveDonor`; another build is an `impl Donor` of its own (its readers apart from
   the core) and a `DonorBuild` variant with its `Rules`.
2. **The ids and cells:** a free dict id, a free `LobbyMenu_WeaponIcons` cell (the donor's own if
   free) and the kill feed icon number (the donor's: skhid-srp's hud keeps a bitmap a number).
   Claim them beside the other ports.
3. **The template:** a stock config of the same class (Val, AK-12, RPD, ...): its keys, its
   dictionary row, its native systems.
4. **The balance:** `scripts/weapons/peer_scale.py` scales the donor's stats by a peer both builds
   ship (live peer x donor / donor peer); add `faction`, `item_level`, `match_making_level` and
   `drop_weight` by the live peers of the class and calibre; put the result in `set`.
5. **The manifest:** a `weapons` entry (see `ports/weapons-031a2-batch1.json`): `name`, `dict_id`,
   `donor_item`, `config` (`gameplay/items/weapons/wpn_<name>.options`), `template`, `base_cost`,
   `ammo` (0.26g ids), `set`, `lobby_icon` (`row`, `col`, `donor_png`), `kill_feed` (`icon`,
   `donor_png`), `notes`. `copy_of_template` for a skin of a stock weapon (keeps the stock states);
   `file_values` to fix a donor file (a material's key, a model's empty material, an aim
   locator's `position` / `rotation`: a list of numbers stays the file's float3). A new round
   is an `ammo_items` entry on a native round's config; its card's bullets in a pack (prop 16)
   and weight (prop 15) are written from its own `clip_size` and `clip_weight`.
6. **Build, pack, look:**

```sh
vostok-port port-weapons --manifest ports/weapons-X.json --donor DONOR.split \
  --target-db STOCK/resources.db --target-patch resources.db.patch_12 ... --output BUNDLE
vostok-port pack from-bundle --base-db STOCK/resources.db --base-patch ... \
  --bundle BUNDLE --output PACK --id weapons-X --version 1
vostok-port render-weapon --model BUNDLE/overlay/models/weapons/G/G.skinned_model --output G.png
```

The build prints what it left out or kept native per config; read it.

## Modules (scopes, flash hiders, muzzle brakes, grips)

`modules.rs`: a module's item config from a native template of its kind (a scope's idle and
aimed models; a muzzle device's and a grip's kit keys, `data.srp_<slot>_model` and
`data.srp_locator`), its placement at the gun's locator of its kind (`muzzle_point`,
`picatinny_grip_point`, `picatinny_scope_point`: the donor's own, 0.69d0's where our mesh is
retail's), the removal rule for a device built into a gun's mesh (`cut_builtin`: our triangles
missing from the 0.69d0 base mesh inside the placed stock module), and a side render for checking.
No suppressors: a module whose model names one is refused. Muzzle devices themselves are
`muzzles_069d`'s (`docs/muzzles-069d-026.md`): a device's modification adds `data.srp_muzzle_model`
to the gun, which client patch 90 reads.

## Tactical reloads of live guns

`vostok-port port-tactical-reload` (`tactical.rs`; `ports/tactical-reload-029a3.json`, then
`ports/tactical-reload-069d.json` for the guns 0.29a3 lacks): live configs whose reload is 0.26g's
one-clip one (303) take a donor's two-clip reload (314), as the live vz. 58 and the other 0.29a3
ports reload: the donor's tactical and empty clips (a pair one build made; the engine plays both at
the tactical clip's speed over `reload_time`, which stays), its sound lists, the clips at
`<path>_<donor>` where 0.26g has another clip of that name. No exe change. A gun is refused unless
its clips drive 0.26g's rigs and start and end with the gun's parts where 0.26g has them (0.69d0
moved some guns in the hands: its hands' `Weapon` bone carries what 0.26g's clips keep in the gun's
`offset` bone). The 0.69d0 donor: the reload states' files, `scripts/weapons-069d-donor.py
--reload`. skhid's packs: `tactical-clips-029`, `tactical-clips-069`.

`ports/tactical-reload-069d-rebased.json` (pack `tactical-clips-rebased-069`) is the guns 0.69d0
moved in the hands, with `"placement": "live_rest"`: the hands' `Weapon` bone is held as the live
reload holds it and the gun's `offset` curve is rebased to start where the live reload's does, so
the gun stays where 0.26g has it and moves as the donor's. The rebased curve is fitted on the
donor's knots (a triple knot at each frame) and checked every quarter frame (0.1 mm, 0.001 rad).
It is run over the files players have (every released patch), not the base patches alone: the
SVU-A is a gun of pack weapons-046, and its live reload is the two-clip one with one clip in both
slots.

## Newer animations of a live gun

`vostok-port port-animation-set` (`animation_set.rs`, `ports/animations-*.json`): a live config's
listed states take a later build's clips of the same rig, under a renamed weapon folder, and its
models the donor model's listed hand points (`*_idle`, bone index by our bind pose). Refused unless
the clips drive 0.26g's rigs, the sound lists their events index are ours (or none live), and the
new idle holds the gun where ours does. skhid's pack: `pkp-animations-069` (the PKP, 0.69d0).

## The check against patch 19

`ports/weapons-029a3-patch19.json` is patch 19's 33 weapons read back as a manifest
(`scripts/weapons/patch19_manifest.py`: the porter's decisions, its ids, prices and balance, from
patch 19); the tool ports them again from the 0.29a3 donor and `compare-weapons` compares the
bundle with patch 19 file by file. Result (2026-11-01): 0 unexplained; of 2,451 files 2,086 identical,
150 equivalent (102 clips differ only in the words the engine overwrites on load: patch 19 left the
12-byte offsets unshifted; 48 configs hold the same values encoded otherwise), and 215 differ, each
explained in
`ports/weapons-029a3-patch19.known.tsv` with the side that is right. Where the tool is right:
0.26g's melee (patch 19 wrote k_damage 2 for the natives' 1.5). Where patch 19 is right: a bolt
action's card rate, the Saiga skin's missing material, the shotguns' template. The rest are
choices or invisible (sound keys 0.26g does not read, int against float, rounding).
Since the reverb layers (2026-11-05) the tool also differs, rightly, in the seven third-view
composites and the MP7 SD's 55 ms tail start, and ships the 130 files of the distant layers patch 19
left out.

The test `the_tool_gives_patch_19s_weapons` runs it with `VOSTOK_029A3_DONOR` (the donor's
`.split`), `VOSTOK_026G_DB` and `VOSTOK_026G_PATCHES` set (the 0.29a3 donor: `Survarium29a` of
the owner's `Survarium_archives.zip`).

## The earlier ports' reverb layers

Patch 19 and the packs weapons-031, -046 and -069 were made when the port collapsed a reverb item
into one outdoor collection: in the third view only the near tail (0.31 and later: to 21 m) stayed,
at 0-2000 m, and the distant shot was lost (other players' shots fell silent at 19-50 m).
`vostok-port relayer-weapons` lays the donors' reverb layers into those composites as a port now
makes them, and leaves every other item as it is:

```sh
vostok-port relayer-weapons --list ports/weapons-reverb-layers.tsv \
  --build 0.29a3=v029a3.split --build 0.31a2=v031a2.split --build 0.46c2=v046c2.split \
  --build 0.69d0=composites-069d0.db --files-donor v029a3.split \
  --target-db STOCK/resources.db --target-patch ... --output BUNDLE
vostok-port pack from-bundle --base-db STOCK/resources.db --base-patch ... --bundle BUNDLE \
  --output PACK --id weapons-reverb-layers --version 1 \
  --requires weapons-031 --requires weapons-046 --requires weapons-069
```

The list names each composite, its donor build and the donor composite (0.69d0 renamed five).
The tool refuses a composite whose reverb item is not the donor's (another window, or not one of
its layers). The new layers' files come from 0.29a3 (`--files-donor`), patch 19's source of the
outdoor collections: the four builds' configs of them are the same values, and 0.69d0's own
recordings of them would need paths of their own. 0.69d0's volumes are compressed, so its
composites are a small archive: `extract-bundle` of `sounds/composite/weapons/` with the weapon
survey's vostok-port, then `examples/pack-donor-tree`. The first view changes only where the donor
starts its tail late (the KS-23M 80 ms, the MP7 SD 55 ms).
