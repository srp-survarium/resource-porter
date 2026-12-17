# 0.69d0's modules for 0.26g's guns (`port-modules`)

`vostok-port port-modules` makes, from 0.69d0's `gameplay/game.options` and models, what skhid-srp's
weapon attachments need of content (its `srp-026g/docs/notes/attachments.md`): each gun on 0.69d0's
model in two bodies, 0.69d0's modules as static models, the modules table, and a check of all of it
against 0.69d0 itself. It takes the place of `remodel-weapons-069d` (which makes the whole bodies
alone) and of the parked `port-muzzles`.

```text
vostok-port port-modules --id weapon-modules \
    --donor-spec <skhid-srp>/srp-026g/scripts/remodel-069/remodel-069d.json \
    --items <skhid-srp>/srp-026g/scripts/remodel-069/items.tsv \
    --ids <skhid-srp>/srp-026g/scripts/weapon-modules/ids.tsv \
    --donor donor.db --target-db resources.db --target-patch resources.db.patch_12 ... \
    --output bundle [--only <0.69d0 item>]... [--renders <folder>]
```

`donor.db` is 0.69d0's weapon models, materials and textures with `gameplay/game.options` (skhid-srp's
`scripts/weapon-modules/make_pack.sh` makes it). The bundle is one for `pack from-bundle`;
`bundle/modules-069d.json` is the record: each gun's plan, its measured shift, its look against the
live gun, and every row of the check.

## What 0.69d0's data says (`donor_069d/catalog.rs`, `plan.rs`)

A gun is a base mesh with slots; every other part is a module in a slot, its own parts too
(`default_modules`). No gun is named in the code: everything below is read from the tables.

- **Own parts.** The gun's modules attach in 0.69d0's order, each in the slot its entry names; its
  `slots_to_add` and `slots_to_override` then hold for the next. Which of them the body shows is the
  sidecar's (`separable` leaves optics and a premium item's extras to the kit).
- **Kinds.** A grip carries the left hand's sixteen locators (and is no forend); a muzzle device goes
  in muzzle threads only and brings no slot; an optic moves the eye and is of 0.69d0's scope groups.
  A suppressor is none of them and is never ported. Any other module of 0.69d0's forends_handguards,
  pistolgrips, mags, charging handles (bolts or buttstocks in the `charging_handle` slot) or
  buttstocks folders is a **part** a weapon wears for its look (kind `part`, its kind of part in the
  record; table version 5, role `Look`): it stands in a slot of the gun as it is, in place of the
  gun's own part there (none: a refusal with its reason), and a part of the same model as that own
  part is none (refused, said why). A tactical forend is a part and still a carrier of a grip's
  rail. skhid-srp's `docs/notes/weapon-parts.md` says what the game makes of them.
- **Fits.** A module `module_to_item_links` gives the gun, of a kind, with an item of ours (`--ids`).
  It goes in the first slot it names that the gun with its own parts has; else in the first it names
  that carriers bring: linked modules of no kind (a rail bracket, a tactical forend, a barrel, a
  dovetail mount), the shortest chain, and among equals the one 0.69d0 links first. Neither: a
  refusal with its reason in the record.
- **Second sights** (table version 4, the weapon kit's slot 6). An optic of the fits whose slots name
  `angled_collim_short_l` or `_r` (0.69d0's DeltaPoint Pro and RSA-S) is a second sight too, a fit
  a side: on each side the gun has that slot or carriers bring it, by the same chain rule (the NcStar
  MPR45 offset rail on the gun's `angled_picatinnyrail_l` or `_r`; on the M4A1 and the L85A2 their
  tactical forend first, which brings the angled rails). A gun 0.69d0 links such a carrier and that
  has none of its slots (the FAMAS and the MPR45) is refused one, with the reason. Its row is the
  optic's dict id as a second sight, with its side slots alone; its eye there is the aim point the
  slot adds (`aim_3`, `aim_4`, at the gun's eye plane: `plane_slot: body_aim`), its reticle's slot
  (`reticle_2`, `reticle_3`) an add; the same optic's scope row keeps its other slots. Its aimed
  model is the scope's (one an optic, the reticle at the optic's `aim`). The second sights' rows and
  their carriers come after every other row of the table.
- **A premium or camouflage item** whose own links fit nothing takes the fits of its base gun: the
  item of the longest prefix of its name 0.69d0 links modules to.
- **Exceptions.** `exceptions.<item>` gives a module other models on that gun, and other slots: its
  `slots_to_attach_to` entries lie over the module's own, place by place, and a module in a slot
  brings what every entry naming that slot says. LIKELY, read so because 0.69d0 links the PKP its
  own foregrip, which has a slot there only if the rail bracket still brings `picatinny_grip` on
  the PKP and the RPD.
- **Stock parts.** An own part a fit or a part can displace: a fit, a part or a carrier goes in its slot, closes it
  (`slots_to_disable`), folds it (`slots_to_change_param` 1, and the part has a `model_param1`), or
  it stands on a slot such a part brings.

`cargo run --example plan-modules-069d -- <game.options> <sidecar>` prints every gun's plan.

## Paints (`--paints`)

`--paints <camouflages.tsv>` (skhid-srp's `scripts/weapon-own-camo`, a header `id name weapon body`)
gives camouflage items that dress a live weapon as one of 0.69d0's paints of it (the `body`, a gun of
the sidecar). Each gets a gun record of its own, keyed by the camouflage's dict id (the players'
dictionary need not have it), after the live items': the body's bare model, its stock parts, the
weapon's config (its aimed pose) and the weapon's released scope pairs, and the weapon's record's
fits (`fits_of`) when the sets are the same. A paint's body that no weapon item draws and whose own
links give other fits than its weapon's is planned with the weapon's links (the game draws a fit by
the paint's record; skhid-srp accepts it by the weapon's). The record lists them under `paints`, apart
from `items`. A body surface whose material has no deferred stage and emits nothing is left out of
both bodies and named in `left_out`.

### Emission (`Look069`, `donor_069d.rs`)

0.69d0 draws a glow in a material's forward stage (`material.forward.effect`: `use_emission`,
`t_emission`, `emission_color`, `use_emission_flicker` with `emission_flicker_frequency` and
`_intensity`), added over the scene. 0.26g draws one in its G-buffer emission pass (added to the
composed colour), from the deferred material's `use_emissive`, `use_emissive_map`, `texture_emissive`,
`constant_emissive` (times `constant_emissive_multiplier`) and `use_emissive_flickering` with
`constant_emissive_flickering_frequency` and `_intensity`, as the stock Bulwark mask's diode and
Pilgrim backpack. A body's material gets those from 0.69d0's:

- a `complex_emission` material (a deferred stage and a glow over it: the Rem 700 "Soot"'s embers,
  the "NY 2017" paints' heat, the MP5 "Bloodlust"'s runes): the AK-12 material as any, with its
  emission, strength 0.5 (`GLOW_STRENGTH`);
- a forward stage alone that glows (the A-545 "NY 2018" garland's lamp glass): a deferred surface
  whose albedo and emission are its map, its normal flat (`editor/default_nmap`), strength 2
  (`LIGHT_STRENGTH`); before, it was left out;
- an emission with no map stops the port.

The emission map is the donor's texels with its own sRGB, under the Bulwark mask's emission options
(`edge_assault_05_mask_emap.options`), at the donor's name (`<name>_emission` where a map of another
role has that name: the lamp's albedo). The emission pass's program for the weapons' vertex type with a
map is shipped (`gbuffer_emissive_pass.ps`, CONFIG_EMISSIVE 2, CONFIG_VERTEX_INPUT_TYPE 6); the
G-buffer pass's key has no emission flag, so a body's other programs are those it drew before.

### A paint on the plain gun's parts (`plain`, `donor_069d/repaint.rs`)

A sidecar gun's `plain` (`item`: the plain gun's 0.69d0 item; `swap`, `drop`, `add`, `model`,
`cover`, `tuck`) rewrites the paint's item in the parsed `game.options` once, so the bodies, the catalog and
the table all read the same gun: a paint module swapped for the plain item's in its slot, dropped,
or one of the plain item's added; with `model` the plain item's object model; a `cover` module (one
made to sit over the paint's own model, the TOZ-122 "Leather"'s leather) left out. Each plain
surface that is no surface of the paint (same triangles, vertices within 1 mm, same UVs) gets a
material of its own, `weapons/remodel_069/<paint>/<surface>`: the plain part's material with its
albedo, metalness and smoothness made anew on its UVs, each texel the look at the nearest point of
the paint's part it stands for (the swapped module, or the paint's model moved as the body is; a
triangle facing away counts 1 cm farther; a cover wins within 15 mm where it is nearer than the
paint's model or covers the point of it that is nearest), grown 8 pixels past the UV islands. Its
normal map stays the plain part's. A `tuck` module (a decoration made to sit over the paint's own
model, the TOZ-122 "Leather"'s leather) stays, and the plain model's vertices that would show through
it, within 15 mm and where the paint's own model lies under it (4 mm), are moved 0.8 mm beneath it.

## The two bodies (`donor_069d.rs`, `Body`)

- `whole`, at the sidecar's `model_path`: the gun with every own part its body shows, as
  `remodel-weapons-069d` made it. Drawn when nothing is fitted.
- `bare`, at `<model_path>_bare`: the same without the stock parts. The same skeleton, bind pose and
  locators.

Both lie on the live model's mesh by one **measured shift** (`fit.rs`): a trimmed nearest-point fit
of the remodel's vertices on the live model's; under 1 mm it is none, else it is applied to 0.1 mm.
The sidecar carries no offset (a typed one is refused). The record has the shift, the gap before and
after, and what each body has that the other lacks.

## Module models and the table (`modules.rs`)

- A module's model is 0.69d0's static model as it is (positions and UVs untouched, 0.26g's vertex
  layout), at `models/weapons/modules_069/<path under weapons/modules/>.model`; its materials are
  made as the guns' (the same files where a gun bakes the same module). A part's origin is the frame
  of the slot it goes in.
- The table is `weapon_modules::encode`'s bytes (skhid-srp's crate, by git revision in
  `Cargo.toml`), at `gameplay/weapon_modules.srpm`: a gun record for every live item of `--items`
  (its dict id from the players' dictionary), its slots, its aimed idle pose (its config's
  `aimed_idle` clip, else `idle`'s, at its start), its stock parts, carriers and fits, its bare
  body's path; a row a module and role, a row of its own for an exception's models or rules.
- **Locators.** A gun's slot is its locator as it is: the game evaluates a record as `half turn x
  offset x bone`, and 0.69d0 draws a module at a gun's locator the same way (`socket.rs`). A
  module's own slot, eye and fire-point locators are written plainly in its model's space (a
  forend's rails lie on its mesh at their positions, the left one at -x); the table's rule for a
  part on a part is `locator x half turn x parent`, so such a locator `L` is written as `half turn x
  L`. A grip's hand locators are written as a gun rig's (the left hand at +x, as on a gun's
  half-turned bones) and go in as `L x half turn`: the wrist's record is then `L x the grip's
  offset`, what the gun's own hand locator would be there.

## The check

For every gun and every fit alone, `weapon_modules::resolve` on the written table and the bundle's
models, against 0.69d0: its own base model in its own bind pose, each module at 0.69d0's locator by
the engine's arithmetic, a module on a module at that one's locator. Compared in mesh space, ours
less the gun's shift: every vertex of every part drawn, the optic's frame and eye, the fire point,
the wrist; that the same parts are drawn; limit 0.5 mm. A second sight is checked on each side
(`second_sight` names it in the record): its parts, its frame (`second sight`), that the gun's own
eye stays the eye, and its eye (`second eye`) against 0.69d0's `aim_3`/`aim_4` slot after
`get_slot_transform`'s plane rule (the origin along its line to the plane of the gun's `body_aim`), both slots on their bones in the gun's aimed idle pose as the rule runs on the live bones,
with `second eye line` its line alone; its reticle's centre is a row of `centres` with its side. A failure is a row of the record and a
`FAIL` line; nothing is fixed per gun. With `--renders`, each comparison is also a picture
(`<item>/<module>.png`: 0.69d0 left, ours right, from the side and from above), and each gun
against its live model is `<item>/_look.png`.
