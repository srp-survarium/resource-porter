# The "Keeper" helmet, closed (v0.26g)

The Fringe Settlers' "Keeper" helmet (`edge_helmet_5`, dictionary 202) has
its visor raised. The owner asked for a closed one beside it (2026-10-17):
a second item, dictionary **1820**, `edge_helmet_5_closed`. `src/keeper_026.rs`
writes it as a content pack, `keeper-closed`.

## Where a closed visor comes from

No build has one. `edge_assault_05_helmet` is the same model from 0.26g to
0.28d0 (byte for byte); 0.31a2 and 0.46c2 only recompress it, and 0.31a2
gives `edge_helmet_5` another model (`edge_defender_helmet`, a hood). The
model has one surface, `edge_assault_05_helmet_s` (870 vertices of 36 bytes,
all on the head bone), no other LOD, no morph and no sibling model.

The visor is six UV islands of that surface (130 vertices): the plate, its
rim and underside and the two arms, all above the brow (y > 1.735) and in
front (z > 0). Its arms end in the two teardrop tabs of the shell's side
band, each on a screw (vertices 163 and 492, y 1.7235, z 0.0117): the hinge.

## The closed pose (pack version 6)

Version 1 only turned the visor 58 degrees about the screws. The owner saw
three faults: the grille sat over the forehead, not the eyes; the front of
the dome, which the raised visor covers, was near black (darkness baked
into the texture); and the tabs' native copy left the raised arm's stem
standing on the side. Version 2:

* **The grille on the eyes.** The grille's centre is where its texels are on
  the plate (UV 0.095, 0.5). A turn alone cannot put it on the native head's
  eyes (the `LeftEye`/`RightEye` bones, y 1.6743): 86 degrees would, but the
  plate's lower half then cuts the nose. So the visor turns 82 degrees and
  the plate then slides 3.5 cm forward and as far down as puts the grille's
  centre at the eyes' height (0.8 cm). The slide takes the plate whole from
  8 cm from the screws and the arms not at all within 4.5 cm, so the arms
  lengthen between and stay on the screws. The plate is 8.8 mm clear of the
  native player head (`black_market_01_head_s`) at its closest.
  `eye-line-sweep.png` in the gallery: 66 to 90 degrees, each with the slide
  that puts the grille on the eyes at least 6 mm clear.
* **The forehead.** Lowered, the plate's top is under the brow (the shell's
  front edge, y 1.748): a flap of 16 triangles closes the gap from just
  inside the plate's top to under the brow, in the dome's lit metal.
* **The hinge.** Each hinge turns with the visor as one piece: the disc as
  the native model has it (the tab and its stem, the slot's walls the arm's
  root lies between, the cone down to the shell at the disc's rim: the
  shell's points within 35 mm of the screw and more than 95 mm from the
  middle, 49
  triangles a side), turned on the screw and set 1 mm outside its old
  place, drawn with the native texels. The arm's root stays on the turned
  slot's walls, as in the raised pose. The native disc's triangles go; a
  fan from the screw at the shell's level closes what they and the arm's
  root leave open (the loop of 14 open shell edges round the disc's rim
  and the opening the raised arm went into the shell by, above the disc),
  drawn with the disc's texels as the tab maps them, its normal the loop's
  plane's: the turned disc covers it but past the rim. The owner's reviews:
  version 2 left the stem standing where the raised visor had it, version
  3 cut a hole, version 4 (the old disc kept as a hub, the stem and slot
  lowered onto it, the opening capped) left the stem's ragged shape above
  the hub: "shouldn't that hinge just rotate?"
* **The baked darkness.** The helmet has its own diffuse texture,
  `textures/character/human/edge_assault_05/edge_assault_05_helmet_closed`
  (DXT5, the native options but the format), and its own material naming
  it. `scripts/keeper-closed-026-texture.py` makes it from the native one:
  the dome, the brow wedge, the visor's underside and the arms' inner faces
  are lifted to the shell's lit level (lit metal cloned from the dome's
  middle where they were dark, a gain elsewhere); the stems' and the slot
  walls' texels are the hinge disc continued around the screw (from the
  other side of it, the disc's rings being round; past its rim, the slot's
  row softened, from the band's side), for the fan under the turned discs.
  The texture is 1024 x 1024: its lower half is the native texels (relit),
  which the turned discs draw. The helmet has its own normal, roughness and
  fresnel maps too (`..._closed_nmap`, `_smap`, `_fmap`, the native options),
  the native ones with the same changes, the same height: their stem's
  bevels and shine would show it in the light. A normal taken from a turned
  texel is turned back by that angle (the native normal map's X runs along
  +u, Y along -v, as its rim shows); past the rim it is flat.
* **The raised visor's shadow.** Every native map has it baked into what
  the raised visor covered: the diffuse near black, the roughness (gloss)
  and fresnel at half their level (0.064 against 0.132, 0.144 against 0.355
  on the dome), so in the game the uncovered parts looked shadowed even with
  the diffuse lifted. The script finds how much of each shell texel's sky
  the raised visor blocked (24 rays about its normal, out to 12 cm) and
  lifts the occluded texels of each map to the level of the same island's
  open ones around them (the brow wedge, covered nearly whole, to every
  island's open level); the diffuse of the dome, the brow wedge and the
  visor's inner faces is the relight above.
* **The grille, open.** The grille's 32 holes (3.7 texels across on the
  plate's outer face) have alpha 0, and so has the plate's inner face behind
  them all (the plate is a hollow box 2.3 to 2.6 cm thick: holes cut only
  straight through showed the inner face at any slant; owner, in the game).
  The texture's mip levels are the script's: alpha stays 0 or 1 and as many
  texels stay clear at each level as keep the holes' share, those whose
  blocks held the most of them (ImageMagick's averaged levels closed them
  from the fourth, so the grille was shut at a distance), the window
  clear where it covers half a texel. The material alpha-tests at 0.5
  (`use_alpha_test`, `alpha_ref`; the faces pack's hair does the same on a
  character) and draws both sides (`two_sided`): the turned visor shows faces
  the raised one only showed from the front, such as the plate's top rim.

Nothing else changes: and the model's other files are copied as they are but its settings,
which name the new material.

## The item

The native config with its own name, icon and model; price (42 750),
seller (the Fringe Settlers at rank 9, by srp's rule from the item level),
weight, drop weight (20) and armour are the native helmet's. As the native
helmets that close over the face (`edge_helmet_6`, `blackmarket_helmet_5`,
`renesanse_helmet_4`/`6`), it takes the mask slot
(`data.additional_model_slots = ["mask"]`) and protects the face as the head
(`hit_params.face`, the `brain` values). A mask under the closed visor would
show through it (the Keeper mask by 45 mm).

| | |
| --- | --- |
| Name key | `st_edge_helmet_5_closed_name`: the native name and "(closed)" in the six languages |
| Description | the native helmet's (`st_edge_helmet_5_desc`) |
| Icon | `[14, 6]`, rendered by `scripts/render-keeper-closed-026-icon.py` |
| Model | `models/character/human/edge/edge_assault_05_helmet_closed.skinned_model` |

## Building

```
python3 -I scripts/keeper-closed-026-texture.py \
    --model <native edge_assault_05_helmet_s/converted_model> \
    --texture …/edge_assault_05_helmet.dds --normal-map …_nmap.dds \
    --roughness-map …_smap.dds --fresnel-map …_fmap.dds \
    --output work/diffuse.png --normal-output work/normal.tga \
    --roughness-output work/roughness.png --fresnel-output work/fresnel.png
# It also writes work/diffuse-mip1.png to -mip10.png, which the build reads.
# ImageMagick runs sandboxed in the working folder: run from a folder that
# holds both the texture and the pack.
cargo run --release --example build-keeper-closed-026 -- \
    --base-db RETAIL/resources.db --base-patch …patch_12 … --base-patch …patch_24 \
    --diffuse work/diffuse.png --normal work/normal.tga --roughness work/roughness.png \
    --fresnel work/fresnel.png --output packs/keeper-closed-6
python3 -I scripts/render-keeper-closed-026-icon.py \
    --open-model <native edge_assault_05_helmet_s/converted_model> \
    --closed-model packs/keeper-closed-6/files/models/character/human/edge/edge_assault_05_helmet_closed.skinned_model/render/edge_assault_05_helmet_s/converted_model \
    --texture …/edge_assault_05_helmet.dds --normal-map …_nmap.dds --specular-map …_smap.dds \
    --closed-texture packs/keeper-closed-6/files/textures/character/human/edge_assault_05/edge_assault_05_helmet_closed.dds \
    --lobby-swf <flash_movies/lobby_menu.swf players have> \
    --output packs/keeper-closed-6/icons/r14c06.png --work icon-work
vostok-port pack check --pack packs/keeper-closed-6 --base-db … --base-patch …
```

The base patches are skhid-srp's `base` rows of `release/content.tsv` (12, 14, 17, 19
to 24). The pack copies the native item config as the base has it: patch 21
spells `stamina_regeneration_speed_modifier` right. The Python scripts need
numpy and Pillow; the porter's dev shell has no Python.

The icon script finds the camera of the native helmet's icon (`[15, 3]`) by
its silhouette, grades its render of the open helmet to that icon's
colours, and renders the closed one the same way.
