# Duty exoskeleton for v0.26g

The v19 build is a **set of four items**, like the native level 15
exoskeleton sets (Zubr UM-4, Pilgrim): 0.26g has no set ID or set bonus,
so a set is separate items of one faction and level. The gloves and boots
are not part of the exoskeleton (owner, 2026-10-17): they are pieces of
their own, as Zubr UM-4's are.

| Item | ID | Slot | Covers (linked cells) | Model | Icon |
| --- | --- | --- | --- | --- | --- |
| Duty exoskeleton | 1805 | torso (2), category 3 | back, legs | torso, frame, back unit, legs | [1, 6] |
| Duty exoskeleton helmet | 1800 | helmet (0), category 1 | mask | the original combined helmet and mask | [3, 6] |
| Duty gloves | 1803 | gloves (5), category 6 | — | the hands, with their first-person model | [6, 6] |
| Duty boots | 1804 | boots (6), category 7 | — | the boots | [7, 6] |

The gloves carry `base_model_hud`/`part_name_hud` as native gloves do: the
cook draws the first-person hands from the gloves slot. They name
`model_type` `data_full` (the long sleeves the STK2 hands were made for);
the boots keep their template's `data_long`. 1803 and 1804 are inside
Duty's range (1800–1806, the old split's gloves and boots ids) and free in
stock and patches 12 and 14.

Profile slots are helmet 0, mask 1, torso 2, back 3, legs 4, gloves 5 and
boots 6. Each piece lists its covered slots in `data.additional_model_slots`,
the mechanism Zubr's and Pilgrim's helmets use for the mask. The client maps
those names through the table at 0xA79870 (`back` is 3). srp reads the same
list (`item_params::covered_slots`): equipping a piece takes off what it
covers; equipping a covered slot's item takes the piece off. The two pieces
cover disjoint slots, so they are worn together.

Up to v15 the suit was one item in the **back** slot (category 4, cloned from
`ren_back_1`) covering the other six slots. Players saw it as a backpack.
The reason was oxygen: 0.100b's `player.cpp` activates oxygen with
`inventory.action(back_slot, true)`. 0.26g does not. Its quick-bar keys
(`0x4000 << n`, n = 0..5) act on the n-th usable item found by 0x2FE7F0.
That function walks quick slots 13 to 18, then armour slots 3, 0, 1, 2, 4, 5
and 6 (table 0x925FD8; caller 0x2D8D88). Up to duty-exo v20 and
freedom-exo v4 the body kept native oxygen data (`data.type = 1`;
`amount_time_sec = 30`; `influences` from `scavenger_oxygen_1`;
`parameters.oxygen_amount` 30 and the card's "Oxygen capacity" line, prop
11), so its oxygen was found in the torso slot.

That made the body an oxygen tank, not armour. The item factory (0x31F660)
switches on `data.type`: 1 builds an `oxygen_tank`, which reads only
`amount_time_sec` and `influences`; 4 builds armour, which reads
`hit_params` and turns `default_modifications` and the `*_modifier`
parameters into the wearer's modifiers. So the body's protection and its
modifiers, the artefact slot 1040 among them, did nothing. Owner's
decision (2026-10-19): the body is armour (`data.type` from its torso
template, 4, as the stock torsos `renesanse_torso_6`, `edge_torso_6` and
`scavenger_torso_2` with 1040 are), without oxygen, and keeps its
artefact slot (duty-exo v21, freedom-exo v5). The skin cook below never
reads `data.type`.

### How the client draws the body (v17)

0.26g's `profile_skin_visual_cook::on_configs_loaded` (0x204560) walks the
slots in the order of 0xA79870: gloves, torso, boots, pants, helmet, mask,
back. A slot another worn item covers is skipped whole (0x204a35). For the
torso it reads the table the gloves' `data.model_type` names
(`data_full`, `data_long` or `data_short`, the sleeve variants), `data` while
no gloves were read (0x20470b), and for the pants the boots' likewise.
Wherever a part's table has `base_model_hud` and `part_name_hud`, the cook
draws that model in place of `base_model` (0x205336), as it does for every
native gloves item; additional models follow the same rule (0x205546).

Up to v16 the body's `data` carried the hands' `base_model_hud`, left from
the one-item suit (whose base model went to the head part through
`remove_head_model`, 0x2051cb, so it was never replaced). In the torso slot
the hud hands took the suit's place: the user saw the helmet, the frame,
the back unit, the legs, boots and gloves, but no jacket or sleeves. Since
v17 the hud pair is on the hands' additional model, as on native gloves,
and the body has all three sleeve tables, each the whole suit, for a gloves
item whose `model_type` picks one (the body covers the gloves, so the cook
reads `data`).

The helmet is the v10 split helmet: same ID, config path, internal name and
name string, and the original combined head surface (byte-identical to
v10/v13), with `remove_head_model`. Unlike v10, it also covers the mask
slot. Zubr's `additional_models` balaclava head is not used: the Duty head
covers the face. The body does not hide the native head.

Accounts saved with the v15 suit in the back slot lose it from that slot at
load (srp `Account::repair`: the item no longer fits slot 3). It stays in
the inventory and is re-equipped in the torso slot.

### A neck under the helmet (pack exo-helmet-neck, 2026-12-02)

With `remove_head_model` the helmet hides the native neck too, which every
stock collar is made around; STK2 put the neck on the exoskeleton's body.
Over any other torso nothing was between the helmet's rim (1.523 m at the
throat, 1.56-1.59 m at the sides and back) and the collar: a hole under the
chin, at the throat's sides and, from below, into the helmet. The owner
(2026-12-02) asked for a proper neck, in cloth if one exists.

Zubr's balaclava head (`renesanse_novice_combat_head`) is that cloth: the
stock helmets that hide the head (`renesanse_helmet_4`, `_6`) bring it as
their neck. `src/exo_helmet_neck_026.rs` (`cargo run --release --example
build-exo-helmet-neck-026 -- --base-db … --base-patch … --output
packs/exo-helmet-neck-1`, the base rows of skhid-srp's
`release/content.tsv`) takes its triangles up to 4 cm above the helmet's rim
(the lowest point of the helmet in each 5-degree sector about the native
neck's axis), which leaves the knit neck and the jaw's underside, not the
face; every vertex the shell is within 5 mm of, or outside, moves in along
the horizontal ray from the axis to 5 mm inside the shell (14 of 88). The
vertices keep their skin (Neck, Head), normals and UVs, the model the head's
material, bind pose and skeleton: `ported/<suit>_026/exo_helmet_knit_neck`,
which each helmet item draws as an additional model (hidden in first person
with the helmet). It reaches 1.435 m at the throat, as under Zubr.

Nothing of the exoskeleton's pieces changes. On the full exoskeleton the
neck is inside the body's collar: renders of both suits from 48 directions
(above to 60 degrees below) differ in no pixel. Over the 59 other torsos,
rays from the neck's axis (horizontal, 20 and 40 degrees down, 1 cm and 10
degrees apart) that passed through everything on 40 of them pass through
none.

## Statistics

| Property | Body | Helmet | Gloves | Boots | Set |
| --- | --- | --- | --- | --- | --- |
| Weight | 26.4 kg | 5 kg | 0.6 kg | 3 kg | 35 kg |
| Armour (ballistic) | 87 (front, back, forearms, hips) | 72 (brain, face) | 87 (arms) | 87 (feet) | |
| Isolation | 70 | 70 | 70 | 70 | |
| Price | 172 500 | 75 000 | 26 250 | 26 250 | 300 000 |
| Drop weight | 10 | 10 | 10 | 10 | |
| Oxygen | none (30 seconds up to v20) | | | | |
| Default modifiers | 1030, 1050, 1170, 1040 | none | none | none | |

The gloves and boots weigh and cost what Zubr UM-4's do, drop as theirs
(10), and have no modifications, as theirs; the body is the rest of the
owner's set totals.

The set keeps the v15 suit's totals: weight, price, armour per region,
isolation and modifiers (and, up to v20, its oxygen). The split follows the native sets. The
helmet costs the average of the Zubr and Pilgrim helmets (77 500 and
72 500). Its weight is between their 6 and 5 kg. The modifiers add a pocket,
an ammo bag, pocket capacity and an artefact slot. They sit on the body, as
native torso modifiers do. Each of the player's 12 hit regions
(`base_character_full` `hit_targets`) is protected once, on one piece, with
all seven hit types, as the native pieces split them: the helmet brain and
face, the gloves both arms, the boots both feet, and the body the native
torso's and trousers' regions (front, back, both forearms and hips), all at
the set's armour. The build stops if a region is left out or protected
twice (`check_coverage`). Every piece has Renaissance faction, item and
matchmaking level 15. Since v18 all drop from matches (owner, 2026-10-16).
Every piece drops as the native piece of its tier it is made from: its
template's `drop_weight`, Zubr UM-4's and Pilgrim's 10. The body, which no
longer covers the gloves and boots, drops as the native torso (owner,
2026-10-17; before the split it had half). srp's roll (`v026g::drops`) takes
a category group, a category of it evenly, an item level from the match
level's row, then an item of that category and level by weight, so each
piece shares its category's level-15 roll with Zubr's and Pilgrim's piece:
each of the four level-15 torsos (or helmets, gloves, boots) gets 10/40 of
it (a native one had 10/20 before these sets). In a generic match drop that
is 0.10 (armour) x 1/7 (the category) x the row's level-15 share (10 % at
match level 15, 50 % at 20) x 1/4: 0.036 % to 0.18 % per match for each
piece, native or not. 0.26g has no way for
a player to throw an item away; "droppable" is the match drop.
Camouflage remains disabled: imported textures have no customization
masks. The body takes decals as a stock vest does (`src/decals_026.rs`,
`docs/stk2-outfits-026.md`, Decals): on its first surface, `torso_s`; the
frame, the back unit, the chest disc and the legs are additional models and
take none. The helmet, gloves and boots take none, as stock ones. `torso_s`
is the model's largest surface (1.44 m2), its UVs are inside its 2048x2048
map, and about 3.6 % of its texels are shared by two places (measured on the
released model; `decals_026::check_surface`'s limit is 5 %).
The game names an item's baked textures after its model's file name
alone, so each variant's body model has a file name of its own
(`Variant::body_model`): Duty's `duty_03_torso_s1`, Freedom's
`freedom_exo_torso_s1`. Under one name in two folders the suit seen
second would wear the other's bakes. The released Freedom pack has the
old name; skhid-srp's pack `exo-decals@1` adds the model under the new
one.

## Icons and gallery

The lobby atlas gains a sixth column. The body is cell [1, 6], the Bandit
balaclava [2, 6] and the helmet [3, 6]. Both icons reuse earlier renders
(`--icon`). The body uses `.work/duty-026/thumbnails-v7/torso.png`, the
torso without legs, frame or back unit. The helmet uses
`thumbnails-v7/helmet.png` of the combined head. Bundle v10 used these
icons. `--gallery DIR` also renders `body-without-helmet.png`, `helmet.png`
and `full-set.png`.

## Inputs and conversion

Source models: `~/Downloads/___surva_char`, six native 69-bone model archives.
Textures were recovered from `/mnt/toshiba/surv-builds/stk_2.7z` into
`.work/duty-026-inputs/resources/sources/textures/character/human/dolg`.
The current map-preserving baseline is
`.work/duty-026/resources-v10-base.db` (SHA-256
`06ceeec5e32bc03ab3bedf779ebc6a4d7d98dc082530fe66123f786d87f516df`).
The earlier `.work/early-to-026/rollback-010b/resources.db` was deleted during
cleanup; the retained v10 baseline replaces it for this update.

* Editor configs reverse name/data pointers in 24-byte nodes; decode this
  before serialization.
* Rotate positions and packed tangent bases 180 degrees about Y to match
  native coordinates. Preserve four bone weights, UVs and triangle winding.
* The original combined head surface is copied intact after that rotation.
  It is byte-identical to v10. The rejected v11/v12 independent helmet/mask
  fit adjustments are not used.
* Frame and back-unit components remain separate render surfaces of the
  same suit. Their union preserves all 10,003 original attachment triangles.
  Whole welded components are selected across UV seams; reviewed anchors
  are guarded by the source hash.
* v0.26g DDS headers require both `DDSD_PITCH` and `DDSD_LINEARSIZE`; the size
  includes the trailing color-space byte. Head/legs use their own textures,
  boots use the leg atlas, and hands use the torso atlas.
* Materials keep the native template's shader permutation with a constant
  finish (`outfit_026::Finish`): `constant_roughness` is gloss in 0.26g (the
  G-buffer stores one minus it as smoothness), so the suit, legs and patch
  take stock cloth's 0.1 (Fresnel 0.03) and the helmet and frame stock
  exo armour's 0.12 (Fresnel 0.12), specular colour 1. The earlier 0.98
  (with Fresnel 0.008, specular 0.025) was a mirror: on high and ultra
  lighting quality it showed a sheen with sliding glints. Identical
  installed materials are reused by updates.
* Existing Duty IDs may be replaced only when their config path and internal
  name match an earlier Duty row (`check_reused_id`): a split preview item
  1800–1806, the v13–v15 back-slot suit, or a piece of this set. The builder
  removes those rows and installs the body at 1805 and the helmet at 1800.
  Existing matching modifier/localized strings are reusable; conflicting
  definitions fail closed.
* Every original atlas pixel and every other SWF tag is preserved.

## Rebuild

The renderer needs NumPy and Pillow.
Use new output directories rather than overwriting a running client's database.

```sh
cargo build --release --locked --example build-duty-026
target/release/examples/build-duty-026 \
  --source-root "$HOME/Downloads/___surva_char" \
  --texture-dir .work/duty-026-inputs/resources/sources/textures/character/human/dolg \
  --target-db .work/duty-026/resources-v10-base.db \
  --output .work/duty-026/new-geometry
python3 scripts/render-duty-026-icons.py \
  --bundle .work/duty-026/new-geometry \
  --textures .work/duty-026-inputs/resources/sources/textures/character/human/dolg \
  --lobby-swf .work/duty-026/lobby-mod.swf \
  --icon body=.work/duty-026/thumbnails-v7/torso.png \
  --icon helmet=.work/duty-026/thumbnails-v7/helmet.png \
  --gallery .work/duty-026/new-gallery \
  --output .work/duty-026/new-thumbnails
# Repeat the builder with a new output and:
# --icons-swf .work/duty-026/new-thumbnails/lobby_menu.swf
vostok-port pack from-bundle \
  --base-db <0.26g>/game/resources.db \
  --build-base-db .work/duty-026/resources-v10-base.db \
  --bundle <bundle> --output <pack> --id duty-exo --version <n>
```

The bundle has 72 resources. The pack has 69 `add_file` operations,
including the five materials it carries from the build base, plus two atlas
icons, two dictionary rows and four strings. It composes over the stock
database (with the Bandit pack), not over an earlier patch holding 1805.

## Local server

```sh
python3 scripts/prepare-duty-026-lobby.py \
  --srp-root ../skhid-srp/srp-026g \
  --bundle <bundle> \
  --output .work/duty-026/new-lobby-server
```

Both staging scripts predate srp's data-driven equipment and need review
against current srp. srp itself needs no Duty-specific code: the shop,
slots and covered slots come from the dictionary row (`item_category`,
`base_cost`) and the item configs (`faction`, `item_level`,
`data.additional_model_slots`). The direct-match staging script equips
1805 in the torso slot and 1800 in the helmet slot.

## Validation

Builder tests: `duty_body_is_torso_armour_without_oxygen`,
`duty_helmet_covers_the_mask_like_zubrs`,
`duty_set_splits_the_suit_without_overlap` and
`only_earlier_duty_rows_are_replaced`. The set has not yet been seen in
the lobby or a match. Check there that the back, legs, gloves, boots and
mask cells are locked, that no oxygen is on the quick bar, and that the
body gives its artefact slot (1040).

Earlier, v13 (one item in the back slot) was checked in the native lobby:
`.work/duty-026/duty-v13-equipped.png` and `duty-v13-removed.png`.
