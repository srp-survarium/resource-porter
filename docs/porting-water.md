# Porting water

Water is the clearest case in this pipeline of a surface whose appearance does
not live in its data. Everything the converter normally relies on — the mesh,
the UVs, the texture — is present and correct for X-Ray water, and reproducing
all three faithfully still produces something that does not look like water.
This is what was wrong, how it was established, and what replaced it.

## What the source actually contains

`mp_pool`'s water, measured with `soc-surface-stats`:

```
shader_0016_part_000  shader=effects\water  tris=7296
  y = -2.63..-2.63          one flat height
  up=6933  down=38  side=0  no vertical faces at all
  u = -1.0..2.0  v = -0.9..1.9
```

Three facts follow.

**It is a flat plane, not a volume.** There are no side faces. Any theory that
the "sides" of a water box were being drawn as its top is ruled out by the
geometry: there are no sides to draw.

**It is finely tessellated.** 7,296 triangles for a flat quad is absurd for a
static surface, and that is the first clue about the original renderer: the
mesh is subdivided because something moved it.

**Its UVs are nearly meaningless.** Three UV units across 42 world units is one
texture repeat every fourteen metres. No level artist chooses that for a
surface whose texture is meant to be seen.

The texture itself is fine. `water\water_studen` ("studen" — jelly, aspic) is
1024×1024 DXT5, `caps2 = 0` so a plain 2D image, not a cubemap: murky green
algae water, tileable, with a real alpha channel (0–255, mean 216) that is
opaque where the algae is and clear between. Nothing about it is wrong.

## Why it looked wrong anyway

X-Ray's water does not get its appearance from any of that. From
`res/gamedata/shaders/r2/water.vs`:

```hlsl
float4 P = v.P;
P = watermove(P);                                    // displace the vertices
o.tbase  = unpack_tc_base(v.uv, v.T.w, v.B.w);
o.tnorm0 = watermove_tc(o.tbase * W_DISTORT_BASE_TILE_0, P.xz, W_DISTORT_AMP_0);
o.tnorm1 = watermove_tc(o.tbase * W_DISTORT_BASE_TILE_1, P.xz, W_DISTORT_AMP_1);
```

The vertices are displaced as waves — which is what the 7,296 triangles are
for — and the visible detail comes from *two normal maps whose coordinates are
offset by world position and animated per frame*. The base texture supplies a
colour wash underneath. That is why a repeat every fourteen metres was
acceptable: nobody was ever meant to see the base texture's structure.

Port that faithfully and the motion is gone, leaving the colour wash magnified
fourteenfold. It reads as a few smooth green lobes, or — once tiled up to
compensate — as a regular grid of algae bands. Neither is water.

## What was tried first, and why it was wrong

Two attempts, both recorded because they are the tempting ones.

**Scaling the UVs.** A `family_uv_scale` manifest setting multiplying the
texture coordinates, set to 8 for the translucent family. This does exactly
what it says and does not help: it trades a texture too large to read for one
that visibly repeats. The field remains in the manifest because a genuinely
mis-tiled surface is a real defect class, but water is not one — using it here
was substituting a fudge factor for a missing feature.

**Choosing a better glass.** Water was classified `Translucent` and given the
`tiled/window/glass_tile` template, which pushes the *window pane* image into
seven texture roles at once — normals, fresnel, roughness, specular and
transparency. Switching to plain `tiled/window/glass` was a genuine improvement
and is kept for real glass, since that material uses `editor/default_nmap` and
`editor/default_spec` neutrals for the roles it does not want. But no glass
template makes a static texture look like water.

## The fix

v0.100b has its own water shader, unused by any converted map:
`material_instances/water/water_green.material`.

```
material.instance.base_material              forward_simple_water
material.forward.effect.effect_id            forward_default_simpe_water
material.forward.effect.wave_power           0.05
material.forward.effect.wave_fog_density     0.9
material.forward.effect.water_fog_color      [0.193, 0.239, 0.136, 1.0]
material.forward.effect.use_local_reflections true
material.forward.effect.texture_reflection   environment_probes/untitled_project/probe_50043953794066488
```

It animates, fogs by depth and reflects locally — the target's equivalent of
everything `water.vs` was doing. So the port stops converting water's
appearance and hands the geometry to the engine instead.

A `Water` render family now exists, with three properties worth understanding:

**It is selected by name, not by state.** The three X-Ray water shaders —
`effects\water`, `effects\waterstuden`, `effects\waterryaska` — are class
`S_SET`, priority 2, strict sorting: identical to every other blended overlay,
including `effects\wallmarkblend`. No recorded state separates them, so they
are lifted out by name in `default_name_overrides`, exactly as the wallmark is.
This is the second entry to earn a place in that deliberately tiny table.

**It binds nothing from the source.** No diffuse, no normal, no tiling. The
target material has no `g_stage` at all — it is forward-rendered — so there is
no diffuse slot to write into even if we wanted one. The source contributes
only the plane.

**Its reflection probe has to be repointed.** The material references a probe
from a project the shipped database does not contain, and a material sampling
a missing texture renders the engine's visible `missing texture` fallback. The
`water_reflection_probe` manifest setting supplies one that exists, defaulting
to `environment_probes/environment_probe`.

## Water is not solid

Rendering water correctly exposed the next defect immediately: the player
walked on its surface.

`level.cform` is a collision mesh for *everything* in the level, including
surfaces X-Ray never blocks movement with. It marks them with a flag:

```
materials\water   ["passable"]
materials\bush    ["passable", "suppress_shadows", "suppress_wallmarks"]
materials\fake    ["passable", "suppress_shadows", "suppress_wallmarks", "actor_obstacle"]
materials\death   ["passable", "suppress_shadows", "suppress_wallmarks", "injurious"]
```

Converting every triangle makes all of them solid. `mp_pool` gets two water
triangles the player stands on; Cordon gets **114,080 bush triangles**, turning
every bush into a wall.

`GameMaterial::blocks_movement` is X-Ray's own rule, with one exception:

```rust
!self.has(flags::PASSABLE) || self.has(flags::ACTOR_OBSTACLE)
```

`ACTOR_OBSTACLE` marks surfaces passable to the AI but not to the player, which
is how `materials\fake` implements an invisible wall — those stay solid. The
faces are dropped from the `cform` before anything downstream sees them, so the
material bindings and the split both operate on real collision only.

## Footstep sound: why it cannot be fixed from the map

Wading through the pool sounds like walking on tile, and the obvious fix does
not work. Recorded because it looks so plausible.

The sound exists and is wired. `game_materials/material.pairs` entry 46 is a
genuine actor footstep pair, and its collection ships:

```
pairs[46].mtrl_1 = "actor"   mtrl_1_id = 10
pairs[46].mtrl_2 = "water"   mtrl_2_id = 27
pairs[46].sound  = "material/water/step/water_steps_m"
```

So the tempting move is to give the submerged floor the `water` game material
through `game_material_settings`, and it was tried: 2,023 triangles in
`mp_pool`, correctly emitted, present in four of the nine archives. It changed
nothing, and `game/sources/step_manager.cpp` says why:

```cpp
physics::closest_ray_result ray_result = world.get_physics_world( )->ray_test( ... );
u16 const triangle_material_id  = ray_result.object->get_collision_group( );
material_pair const* const pair = world.get_game_material_manager( )
                                       .get_pair( triangle_material_id, foot_material_id );
```

Despite the variable's name, the material is taken from
`get_collision_group()`, which is the Bullet broadphase filter group:

```cpp
u16 bt_static_rigid_body::get_collision_group( ) const {
    return m_bt_body->getBroadphaseHandle( )->m_collisionFilterGroup;
}
```

The same class exposes `get_triangle_material(triangle_id, ...)` immediately
above, and `step_manager` does not call it. Footstep material is therefore a
property of the collision *object*, not of the surface under the foot, and
`game_material_settings` cannot influence it. Retail agrees: across
`level_03`'s 1,858 collision objects the only `cgroup` values are 8, 2 and 10,
with `cmask` 16, 4 and 20 — powers of two, physics filter categories, not
material identifiers.

This is a gap in build 802, not a design. The engine has exactly two `get_pair`
callers, handed the same `closest_ray_result`, and they disagree:

```cpp
// bullet.cpp:448 -- reads the triangle the ray actually hit
u16 game_material_id = body->get_triangle_material( ray_result.triangle_index, ray_result.is_shape_index );
// bullet.cpp:527
get_pair( m_bullet_material->id( ), m_collided_material->id( ) );

// step_manager.cpp:66 -- ignores the triangle index in the same struct
get_pair( ray_result.object->get_collision_group( ), foot_material_id );
```

`closest_ray_result` carries `triangle_index` and `is_shape_index`; bullets use
them, footsteps do not. `step_manager::on_step` is the only footstep emitter in
the tree, so there is no other path. The engine fix is two lines -- read the
triangle material the way `bullet.cpp` does -- and it would light up the whole
material table for footsteps, water included.

Nor does the collision group rescue it: `m_pairs` is built as
`m_pairs[actor][surface]` and water appears only ever as `mtrl_2`, so setting an
object.s `cgroup` to 27 would look up `m_pairs[27][..]`, which does not exist,
and would corrupt Bullet.s broadphase filtering besides.

What `game_material_settings` *does* drive is everything that resolves a
material per triangle: bullet impact sounds, decals and particles go through
`get_triangle_material`. Impacts on water will behave correctly already. Those are worth binding correctly, and are. Footsteps
are not reachable from map data in this build, and the reason is sharper than
"the group is not a material": `get_pair` is asymmetric --
`m_pairs[first][second]` -- and pair 46 is stored at `m_pairs[10=actor][27=water]`.
It fires only when the collision group is 10 *and* the player.s foot material
is 27. That foot material is a constant read once at creation
(`player_cook.cpp`: `root["foot_1st_view_material_id"]`) and never updated from
the world, so the only lever is the player config -- which would make every
footstep in every map a splash.

## What is still missing

The water plane is the target's, so it looks and behaves like the target's
water — which is not the same as S.T.A.L.K.E.R.'s. In particular the source's
own `water_studen` colour is discarded entirely: `water_fog_color` comes from
the donor material, so every ported map's water is the same green. Binding a
per-map fog colour sampled from the source texture would be a faithful
improvement and has not been done.

Reflections use one shared probe rather than a probe placed in the map, because
converted maps author no environment probes at all.

The water is a plane, not a volume, and that is visible from inside the pool:
the first-person model is drawn forward and never fogged, and it occludes the
water surface behind it, leaving an unfogged halo around a submerged boot.

This cannot be fixed from map data, and modelling the water as a box -- the
shape v0.1.1e uses -- would not fix it either. **The engine has no concept of
being underwater at all**: `swim`, `submerg`, `water_level`, `water_height`,
`underwater` and `in_water` appear nowhere in the source except one NPC
`die_in_water` sound collection. There is no water volume object, no water
level, and no camera-in-water test, so nothing exists to trigger a submerged
view. A box would also most likely be back-face culled from the inside; the
material instance exposes no cull flag, since that belongs to the base effect.

Underwater rendering is an engine change, not a resource change.

## 0.69d water on 0.26g (`donor_water`)

0.69d maps name their water by the same material names 0.26g ships
(`water/water_l08_boloto`, `water_l1_poison`, `water_l04_shallow`), so the
0.69d builder drew a namesake with 0.26's own material as it is. For
Cologne (v0.69) that hid the river: 0.26's `water_l08_boloto` is native
Cologne's swamp (fog colour `[0.040, 0.075, 0.034]`, density 0.4, one-sided,
a night probe that ships nowhere), on the same plane (`level/08/moss/back_niz1`,
surface `do2sg`, y 14.743) that native Cologne mostly keeps under its ground.
0.69d lowered the riverbed under it, and the plane drew a thin dark film over
the stones: no colour, no reflection. A test with the fog set red showed the
plane drawn over the whole river.

The two shaders (disassembled; 0.69d `forward_water_stage_default.ps`, 0.26g
`forward_water.ps`):

- **0.69d** blends over the scene by the depth `d` under the surface with
  alpha `(1 - e^-ad) + (1 - e^-bd)` and adds `scattering_color * E * (1 - e^-ad)`,
  `E` the sun's illuminance (`sun colour * SOLAR`): the water is lit by the
  sun. It adds the sun's GGX highlight (`a = max((1 - smoothness)^2, 0.001)`)
  on its normal-mapped waves and a probe's reflection by a split-sum Fresnel.
- **0.26g** draws `lerp(fog colour, scene, T)`,
  `T = min(1, e^(2 - 15 density min(20 sqrt(d / 1000), 1)))` (`d` in metres,
  the curve flat past 2.5 m), and adds `texture_reflection` (or the
  screen-space reflection) times `0.02 + 0.98 (1 - N.V)^5`. The fog colour is
  drawn as it is, unlit, and there is no sun term at all.

With `donor_water` (a manifest switch; the ports made before it keep the
native water they were checked with) a 0.69d water on a donor-lit map takes
its 0.26 namesake (or the `water` template) with:

- `water_fog_color` = linear `scattering_color` x the scene's sun illuminance
  (`pi * sun`, the light scale) x `WATER_SCATTER_SHARE` (0.14);
- `wave_fog_density` = `extinction_coefficient` x `WATER_DENSITY_PER_EXTINCTION` (0.47);
- `texture_reflection` = the map-wide probe (0.69d's largest, re-encoded):
  the namesake's own probe ships nowhere.

0.26's water has no sun term and its built-in waves tilt the normal by
at most about 27 degrees (`(n.xy * 2/3 - 1) / 2`), so 0.69d's sun glints
under a high sun (Cologne's, 80 degrees) cannot be drawn: a reflection cube
with the sun's GGX highlight in it (tried) changed no frame of the river,
and looking straight down at the sun's side both draw the same small sparkle,
not the cube's.

The two constants are fitted on Cologne's river against 0.69d's own frames
(ground_03: the deep water's colour, the shallows' bed); 0.26's curve cannot
be clear at 1.3 m and opaque at 5 m as 0.69d's is, so the shallows are a
little more tinted than 0.69d's and the deep water a little less opaque.

## 0.69d's water program (`forward_water_069d.ps`, with skhid-srp exe patch 221)

The owner wanted 0.69d's water itself, not 0.26g's fitted to look like it ("it doesn't let light
through as easily and tints it and doesn't have on the surface the same detail"). 0.26g's water
pass cannot do it with any material: its fog is unlit and capped at 2.5 m, its waves are its own
256^2 map at fixed tiling, and it has no sun term in the permutations without shadows. So the
port ships a program of its own and the exe draws it for the materials that name it.

**The program** (`shaders/forward_water_069d.ps`, HLSL): 0.26g's `forward_water.ps` of the
permutation the river drew with (vertex input type 1, shadow map quality 3, shading 2,
reconstructed from fxc's listing: its inputs, the refraction offset, the rain ripples, the foam,
the sun's cascaded shadow and the atmosphere) with 0.69d's `forward_water_stage_default.ps` in
place of the water itself:

- the waves: two layers of the material's own normal map (0.69d's `t_normal`, DXT5nm), each
  scrolled by its own tiling and scroll with its scroll time modulated by a sine along x, the
  second's xy scaled by `-detail_factor`, blended by reoriented normal mapping;
- the medium: alpha `(1 - e^-ad) + (1 - e^-bd)` over the scene behind (`d` the metres under the
  surface, a the scattering and b the extinction coefficient) and in-scattered sunlight
  `scattering_color * E * (1 - e^-ad) * k` (E the sun's illuminance, pi times 0.26g's
  `sun_color`; k `WATER_069D_IN_SCATTERING`, fitted: 0.69d's bytecode does not say which of its
  material fields scales that constant);
- the sun: GGX with `a = max((1 - smoothness)^2, 0.001)`, Smith visibility with k = a / 2,
  Schlick from 0.04, times E and N.L, in the cascaded shadow;
- the reflection: the probe alone at its top level (0.69d's `sample_l 0`; no screen-space
  reflection, which 0.69d's water does not have) times the split-sum environment BRDF of F0 0.04
  (Karis's analytic fit in place of 0.69d's lookup texture);
- everything faded in over the first `fade_depth` metres.

Its parameters are float4 constants of its own in `$Globals` after 0.26g's (`water_069d_layer0`,
`_layer1`, `_sine0`, `_sine1`, `_scattering`, `_medium`); 0.26g binds a material's constants by
name, so the material sends them.

**How a material gets it** (skhid-srp exe patch 221, `material_shaders`; its notes section 3.116).
The converter (`water_069d_program`, with `donor_water`) writes three keys into the material's
`material.forward.effect`:

- `srp_pixel_shader = { from = "forward_water", to = "forward_water_069d" }`;
- `srp_textures = [ { slot = "t_normal_map", texture_path = "<ns>/tiled/water/water_nmap" } ]`
  (a `texture_*` field, so the build's texture rewrite names it; the texture is imported);
- `srp_constants = [ { name = "water_069d_layer0", value = [...] }, ... ]`.

The patch swaps the pass's family at compile_begin's begin_pass, sends the constants at its end
and binds the texture where the water binds its own. A material without the keys, every native
one, compiles as before.

An exe without patch 221 ignores the keys: the material then draws with 0.26g's water and the
fog colour and density fitted above, as before the program.

**The build** (`scripts/build_water_069d_shader.py`): fxc 9.29.952.3111 with D3DCompiler_43 (the
June 2010 DirectX SDK, the compiler 0.26g's blobs were made with: the vostok flake's
`dxsdk-shader-compiler`) under Wine, `/Zpr /O3 /T ps_4_0 /E main`, into a content pack
`water-069d` of one blob, `shaders/sm_4_0/forward_water_069d.ps/` + 67 `_`: a family
`shaders/masks` does not list is asked for with every define `_`, so one blob serves every
pass (as skhid-srp patch 130's twins). Its dependency table is copied from 0.26g's blob of the
same permutation.

    python3 scripts/build_water_069d_shader.py --target-db <0.26g resources.db> \
        --fxc <dxsdk-shader-compiler>/bin --porter <vostok-port> --out <packs>/water-069d-<v> --version <v>

**The same route for another material class** (grass, foliage, terrain): write the program
against 0.26g's inputs of the class's permutation (its fxc listing names every constant and
texture by name and slot), build it the same way under its own family name, and have the
converter write `srp_pixel_shader` for the class's family and `srp_constants` for its
parameters. A texture the class binds itself needs that class's texture site in the patch
(`texture_for`); the shader and constant hooks already see every material effect.

**Cost**: 398 instruction slots against 381 of 0.26g's water program at that permutation.
