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

## The closed pose (pack version 4)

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
* **The hinge.** The tabs turn with the visor (a copy, 1 mm outside), drawn
  with the right tab's texels scaled (0.64) into texels no triangle reads
  (`FREE_UV`, 898, 462, 40 x 50 of the 1024 x 512 texture). Their old place
  becomes a round hub. The hinge disc is a cone about the screw, from the
  tab's round part (11.4 mm out) down to the shell at its rim (about 33 mm
  from the screw); the stem the raised visor's arm stood on (the tab's
  outline points beyond 19 mm, 4.3 cm out at the tip), the slot's walls it
  lay between (the shell points within 30.5 mm standing above the cone) and
  the arm's root that lay in the slot (turned with the visor) stand above
  it, and are lowered onto it: only how far out they stand changes, so
  nothing opens (version 3 pulled the stem in to the round part and cut a
  hole: the shell does not reach under the stem). The slot's opening the
  arm went in by (the shell's open edges there, a loop of 9 through the
  slot's points and the stem's tip, which the arm's root closed) is capped
  by a fan of triangles on the shell's points and texels. The native tabs'
  triangles stay as the fill of their old footprint, on copies of their
  vertices, with their own texels, in which the stem and the slot's notch
  are painted out (below); the turned copy covers the round part. The
  owner's reviews: version 2 left the stem standing where the raised visor
  had it, version 3 a hole, and the hinge has to be a symmetric hub.
* **The baked darkness.** The helmet has its own diffuse texture,
  `textures/character/human/edge_assault_05/edge_assault_05_helmet_closed`
  (DXT5, the native options but the format), and its own material naming
  it. `scripts/keeper-closed-026-texture.py` makes it from the native one:
  the dome, the brow wedge, the visor's underside and the arms' inner faces
  are lifted to the shell's lit level (lit metal cloned from the dome's
  middle where they were dark, a gain elsewhere); the stems' and the slot
  walls' texels are the hinge disc continued around the screw (from the
  other side of it, the disc's rings being round; past its rim, the slot's
  paint softened), and the free texels hold the turned tabs' copy. The
  helmet has its own normal, roughness and fresnel maps too
  (`..._closed_nmap`, `_smap`, `_fmap`, the native options), the native ones
  with the same changes: their stem's bevels and shine would show it in the
  light. A normal taken from a turned texel is turned back by that angle
  (the native normal map's X runs along +u, Y along -v, as its rim shows);
  past the rim it is flat.
* **The grille, open.** The grille's 32 holes (3.7 texels across on the
  plate's outer face) have alpha 0 there and where each goes through to the
  inner face, along the outer face's normal (the plate is a hollow box 2.3 to
  2.6 cm thick; 2.4 texels there). The material alpha-tests at 0.5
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
# ImageMagick runs sandboxed in the working folder: run from a folder that
# holds both the texture and the pack.
cargo run --release --example build-keeper-closed-026 -- \
    --base-db RETAIL/resources.db --base-patch …patch_12 … --base-patch …patch_24 \
    --diffuse work/diffuse.png --normal work/normal.tga --roughness work/roughness.png \
    --fresnel work/fresnel.png --output packs/keeper-closed-4
python3 -I scripts/render-keeper-closed-026-icon.py \
    --open-model <native edge_assault_05_helmet_s/converted_model> \
    --closed-model packs/keeper-closed-4/files/models/character/human/edge/edge_assault_05_helmet_closed.skinned_model/render/edge_assault_05_helmet_s/converted_model \
    --texture …/edge_assault_05_helmet.dds --normal-map …_nmap.dds --specular-map …_smap.dds \
    --closed-texture packs/keeper-closed-4/files/textures/character/human/edge_assault_05/edge_assault_05_helmet_closed.dds \
    --lobby-swf <flash_movies/lobby_menu.swf players have> \
    --output packs/keeper-closed-4/icons/r14c06.png --work icon-work
vostok-port pack check --pack packs/keeper-closed-4 --base-db … --base-patch …
```

The base patches are skhid-srp's `base` rows of `release/content.tsv` (12, 14, 17, 19
to 24). The pack copies the native item config as the base has it: patch 21
spells `stamina_regeneration_speed_modifier` right. The Python scripts need
numpy and Pillow; the porter's dev shell has no Python.

The icon script finds the camera of the native helmet's icon (`[15, 3]`) by
its silhouette, grades its render of the open helmet to that icon's
colours, and renders the closed one the same way.
