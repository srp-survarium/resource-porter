#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The closed Keeper helmet's own diffuse texture: the native one without the
darkness baked under the raised visor.

Requires numpy and Pillow. With the visor down, the parts it covered show:
the front of the dome, the brow wedge, the visor's underside and the arms'
inner faces. Their texels carry the occlusion of the raised visor (near
black), so each of those UV islands is lifted to the lit level of the shell:
where a texel's surroundings are dark, lit metal cloned from the dome's lit
middle (mirror-tiled, softened) takes over; brighter features (rims, edges)
keep their own texels, lifted by a gain.

The hinge tabs turn with the visor; their old place stays as the fill, with
the tabs' own texels, so the stem the raised visor's arm stood on is painted
out of them (the hinge disc continued around the screw, the slot past its
edge). The turned tabs draw a scaled copy of the native right tab from free
texels (`FREE`, the mapping of `src/keeper_026.rs`'s `FREE_UV`).

The grille's 32 holes are open: alpha 0 in each hole on the plate's outer
face and where the hole goes through to its inner face (the material
alpha-tests). Every other texel is the native one, opaque. Writes an RGBA
PNG for `examples/build-keeper-closed-026.rs --diffuse`, and the helmet's own
normal (TGA, X in red and Y in green, for DXT5nm), roughness and fresnel maps
(PNG), the native ones with the stems, slots and the turned tabs' copy done
the same way: the native maps keep the stem's bevels and shine, so the stem
would still show in the light.
"""
import argparse
import struct
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

# Native vertex in each island to relight, and the luminance it is lifted to
# (the lit level of the dome's middle and of the shell around it).
ISLANDS = {
    'dome': (67, 0.19),
    'brow wedge': (203, 0.18),
    'visor underside': (40, 0.16),
    'right arm inner face': (44, 0.16),
    'left arm inner face': (386, 0.16),
}
# The tabs, as src/keeper_026.rs lists them: the outline (10), then the
# inside; the screw is the 14th.
TABS = (
    (155, 153, 146, 148, 150, 152, 158, 160, 161, 173, 154, 168, 165, 163, 164, 166, 167, 169),
    (481, 480, 473, 474, 476, 478, 484, 487, 485, 498, 479, 495, 490, 492, 491, 493, 494, 496),
)
SCREW = 13
TAB_OUTLINE = 10
# How far the tabs' paint reaches past their triangles (texels).
RIM = 3
# As src/keeper_026.rs: a tab's stem points, and the hinge disc's rim (m).
STEM_FROM = 0.019
RIM_FROM = 0.0305
RIM_TO = 0.035
# The hinge disc's radius around a screw (texels; its dark ring's black edge).
DISC = 48
# Texels no triangle reads (x, y, w, h of the 1024x512 texture): the turned
# tabs' copy of the right tab, scaled to fit (src/keeper_026.rs FREE).
FREE = (898, 462, 40, 50)
SIZE = (1024, 512)
# The grille's panel (texels) and its holes: dark round spots.
GRILLE = (55, 160, 142, 350)
HOLE_LUMA = 0.055
HOLES = 32
# The visor: the vertices above the brow and in front (src/keeper_026.rs).
VISOR_MIN_Y = 1.735
# The dome's lit middle, below its three triangles: the metal cloned in.
SOURCE_UV = (0.385, 0.725, 0.585, 0.86)
LUMA = np.array([0.299, 0.587, 0.114])


def mesh(path):
    b = Path(path).read_bytes()
    n = struct.unpack_from('<I', b, 8)[0]
    stride = (struct.unpack_from('<I', b, 4)[0] - 4) // n
    assert stride == 36, stride
    raw = np.frombuffer(b[12:12 + n * stride], np.uint8).reshape(n, stride)
    at = 12 + n * stride
    count = struct.unpack_from('<I', b, at + 8)[0]
    faces = np.frombuffer(b, '<u2', count, at + 12).reshape(-1, 3).astype(int)
    uv = raw[:, 28:36].copy().view('<f4').reshape(n, 2).astype(float)
    p = raw[:, :12].copy().view('<f4').reshape(n, 3).astype(float)
    return n, faces, uv, p


def islands(n, faces):
    parent = list(range(n))

    def root(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i
    for f in faces:
        a = root(f[0])
        for v in f[1:]:
            parent[root(v)] = a
    return np.array([root(i) for i in range(n)])


def labels(faces, uv, island, size):
    """Each texel's island (the root vertex), -1 where no triangle is."""
    w, h = size
    image = Image.new('I', size, -1)
    draw = ImageDraw.Draw(image)
    for f in faces:
        u = uv[f, 0]
        u = u - 1 if u.max() > 1 else u  # the left half's mirrored charts
        draw.polygon([(u[k] * w, uv[f[k], 1] * h) for k in range(3)], fill=int(island[f[0]]))
    return np.asarray(image)


def blur(a, r):
    out = a.astype(float)
    for _ in range(3):
        c = np.cumsum(np.pad(out, ((r + 1, r), (0, 0)), mode='edge'), 0)
        out = (c[2 * r + 1:] - c[:-2 * r - 1]) / (2 * r + 1)
        c = np.cumsum(np.pad(out, ((0, 0), (r + 1, r)), mode='edge'), 1)
        out = (c[:, 2 * r + 1:] - c[:, :-2 * r - 1]) / (2 * r + 1)
    return out


def masked_blur(v, mask, r):
    return blur(v * mask, r) / np.maximum(blur(mask.astype(float), r), 1e-6)


def mirror_tile(src, shape, origin):
    h, w = src.shape[:2]

    def fold(i, n):
        i = i % (2 * n)
        return np.where(i >= n, 2 * n - 1 - i, i)
    return src[fold(np.arange(shape[0]) - origin[0], h)][:, fold(np.arange(shape[1]) - origin[1], w)]


def relight(rgb, label, targets, box, radius=10, grow=3):
    lum = rgb @ LUMA
    out = rgb.copy()
    x0, y0, x1, y1 = box
    tile = mirror_tile(rgb[y0:y1, x0:x1], rgb.shape[:2], (y0, x0))
    tile = 0.55 * tile + 0.45 * np.dstack([blur(tile[..., c], 6) for c in range(3)])
    scale_base = np.mean(tile[y0:y1, x0:x1] @ LUMA)
    for key, target in targets:
        m = label == key
        assert m.any(), key
        low = masked_blur(lum, m, radius)
        weight = masked_blur(np.clip((target - low) / (0.5 * target), 0, 1), m, 2)
        gain = np.clip(target / np.maximum(low, 1e-3), 1, 2.0)
        metal = np.clip(tile * (target / scale_base), 0, 1)
        inside = (1 - weight)[..., None] * np.clip(rgb * gain[..., None], 0, 1) + weight[..., None] * metal
        # The rim of unused texels around the island (DXT blocks and mip
        # filtering read them) gets the island's values.
        zone = (blur(m.astype(float), grow) > 0.01) & ((label == key) | (label < 0))
        rim_w, rim_g = masked_blur(weight, m, grow + 1), masked_blur(gain, m, grow + 1)
        rim = (1 - rim_w)[..., None] * np.clip(rgb * rim_g[..., None], 0, 1) + rim_w[..., None] * metal
        out[zone] = np.where(m[zone][:, None], inside[zone], rim[zone])
    return np.clip(out, 0, 1)


def polygon_mask(faces, uv, keep, size):
    """The texels of the triangles whose vertices are all in `keep`."""
    image = Image.new('L', size, 0)
    draw = ImageDraw.Draw(image)
    for f in faces:
        if all(v in keep for v in f):
            draw.polygon([(uv[v, 0] * size[0], uv[v, 1] * size[1]) for v in f], fill=1, outline=1)
    return np.asarray(image) > 0


def grow(mask, r):
    """The mask and every texel within r texels of it (a square)."""
    out = mask.copy()
    for dy in range(-r, r + 1):
        for dx in range(-r, r + 1):
            out |= np.roll(np.roll(mask, dy, 0), dx, 1)
    return out


def sample(rgb, x, y):
    """Bilinear texels at texel coordinates (centres at +0.5)."""
    h, w = rgb.shape[:2]
    assert (w, h) == SIZE, f'the texture is {w}x{h}, not {SIZE[0]}x{SIZE[1]}'
    x = np.clip(x - 0.5, 0, w - 1.001)
    y = np.clip(y - 0.5, 0, h - 1.001)
    x0, y0 = np.floor(x).astype(int), np.floor(y).astype(int)
    fx, fy = (x - x0)[..., None], (y - y0)[..., None]
    return ((1 - fx) * (1 - fy) * rgb[y0, x0] + fx * (1 - fy) * rgb[y0, x0 + 1]
            + (1 - fx) * fy * rgb[y0 + 1, x0] + fx * fy * rgb[y0 + 1, x0 + 1])


def slot_walls(faces, p, island):
    """Per tab, the shell's triangles around its stem: those on a stem point
    (an outline point beyond STEM_FROM of the screw) or on a slot point (a
    shell point within RIM_FROM of the screw standing above the hinge's cone),
    as src/keeper_026.rs lowers them. Their texels hold the disc's notch."""
    outside = {island[i] for i in range(len(p)) if p[i, 1] <= VISOR_MIN_Y or p[i, 2] <= 0}
    visor = np.array([island[i] not in outside for i in range(len(p))])
    walls = []
    for tab in TABS:
        sp = p[tab[SCREW]]
        d = np.hypot(p[:, 1] - sp[1], p[:, 2] - sp[2])
        side = p[:, 0] * sp[0] > 0
        outline = list(tab[:TAB_OUTLINE])
        round_ = [v for v in outline if d[v] <= STEM_FROM]
        r0, x0 = d[round_].mean(), np.abs(p[round_, 0]).mean()
        rim = side & ~visor & (d >= RIM_FROM) & (d < RIM_TO) & (np.abs(p[:, 0]) > 0.095)
        rim[list(tab)] = False
        r1, x1 = d[rim].mean(), np.abs(p[rim, 0]).mean()
        cone = x0 + (x1 - x0) * np.clip((d - r0) / (r1 - r0), 0, 1)
        lowered = {v for v in outline if d[v] > STEM_FROM}
        slot = side & ~visor & (d < RIM_FROM) & (np.abs(p[:, 0]) > cone)
        slot[list(tab)] = False
        lowered |= set(np.nonzero(slot)[0])
        assert len(lowered) == 7, f'{len(lowered)} lowered points, not 7'
        walls.append({v for f in faces if set(f) & lowered and not set(f) <= set(tab) for v in f} and
                     [f for f in faces if set(f) & lowered and not set(f) <= set(tab)])
    return walls


def plan_stems(faces, uv, walls):
    """Where each texel the stems and slots held takes its paint from: the
    hinge disc around the screw. The tab's paint reaches past its triangles
    (its bright rim), so those texels are repainted too, from texels clear of
    it. Texels well inside the tab's round part keep theirs: the turned tab's
    round part covers them. A texel takes the one at the same distance from
    the screw: on the disc, on the other side of the screw, else turned from
    there the least that is clear (the disc's rings are round); past the
    disc's edge (the stem's tip), the nearest clear texel of its row (the
    slot the stem lay in); else the nearest clear texel. The fill and the
    slot's walls draw these texels where the stem was. Returns (y, x, source
    x, source y, turn) arrays: the turn the source is at, about the screw,
    NaN for a texel past the disc (copied, not turned)."""
    plan = []
    for tab, wall in zip(TABS, walls):
        tab_mask = polygon_mask(faces, uv, set(tab), SIZE)
        wall_mask = polygon_mask(np.array(wall), uv, {v for f in wall for v in f}, SIZE)
        clear = ~grow(tab_mask | wall_mask, 2 * RIM)
        cx, cy = uv[tab[SCREW]] * SIZE
        # The round part: the outline's points nearest the screw.
        round_r = min(np.hypot(*((uv[v] * SIZE) - (cx, cy))) for v in tab[:TAB_OUTLINE])
        ys, xs = np.nonzero(grow(tab_mask | wall_mask, RIM))
        dx, dy = xs + 0.5 - cx, ys + 0.5 - cy
        todo = ~(tab_mask[ys, xs] & (np.hypot(dx, dy) < 0.9 * round_r))
        inside = np.hypot(dx, dy) < DISC + RIM
        src = np.zeros((len(xs), 3))
        for turn in np.radians([180 + k * sign for k in range(0, 181, 10) for sign in (1, -1)]):
            c, s_ = np.cos(turn), np.sin(turn)
            sx, sy = cx + c * dx - s_ * dy, cy + s_ * dx + c * dy
            ix = np.clip(sx.astype(int), 0, SIZE[0] - 1)
            iy = np.clip(sy.astype(int), 0, SIZE[1] - 1)
            take = todo & inside & clear[iy, ix]
            src[take] = np.stack([sx[take], sy[take], np.full(take.sum(), turn)], 1)
            todo &= ~take
        # Past the disc: the nearest clear texel of the same row (the bands
        # above the disc run across).
        for k in np.nonzero(todo & ~inside)[0]:
            row = clear[ys[k]]
            for step in range(1, 64):
                for x in (xs[k] + step, xs[k] - step):
                    if 0 <= x < SIZE[0] and row[x] and todo[k]:
                        src[k] = (x + 0.5, ys[k] + 0.5, np.nan)
                        todo[k] = False
                if not todo[k]:
                    break
        offsets = sorted(((ox, oy) for oy in range(-64, 65) for ox in range(-64, 65)),
                         key=lambda o: o[0] ** 2 + o[1] ** 2)
        for k in np.nonzero(todo)[0]:
            for ox, oy in offsets:
                x, y = xs[k] + ox, ys[k] + oy
                if 0 <= x < SIZE[0] and 0 <= y < SIZE[1] and clear[y, x]:
                    src[k] = (x + 0.5, y + 0.5, np.nan)
                    todo[k] = False
                    break
        assert not todo.any(), f'{todo.sum()} texels of a tab found no clear texel'
        kept = tab_mask[ys, xs] & (np.hypot(dx, dy) < 0.9 * round_r)
        plan.append((ys[~kept], xs[~kept], src[~kept, 0], src[~kept, 1], src[~kept, 2]))
    return tuple(np.concatenate(a) for a in zip(*plan))


def apply_plan(image, plan, normal=False):
    """The plan on one map. On the disc, a normal map (X, Y along +u and -v,
    as the native one's rim shows) has each normal's direction on the surface
    turned back by its source's turn. Past the disc, the copies are of the
    map softened (a texel copied along its row would streak) and the normal
    is flat (the slot's bevels are not there any more)."""
    ys, xs, sx, sy, turn = plan
    past = np.isnan(turn)
    soft = np.dstack([blur(image[..., c], 2) for c in range(image.shape[2])])
    values = np.where(past[:, None], sample(soft, sx, sy), sample(image, sx, sy))
    if normal:
        vx, vy = values[:, 0], -values[:, 1]
        c, s_ = np.cos(np.nan_to_num(turn)), np.sin(np.nan_to_num(turn))
        values = np.stack([c * vx + s_ * vy, -(-s_ * vx + c * vy)], 1)
        values[past] = 0
    image[ys, xs] = values


def tab_copy_uv(uv):
    """The mapping of the right tab's texels into FREE: (origin, scale) in UV,
    as src/keeper_026.rs computes it."""
    t = uv[list(TABS[0])]
    low, span = t.min(0), t.max(0) - t.min(0)
    room = np.array([FREE[2] / SIZE[0], FREE[3] / SIZE[1]])
    scale = float(np.min(room / span))
    return low, scale


def copy_tab(out, native, uv):
    """The native right tab, scaled into FREE (every texel of it, the margins
    beyond the tab included, for DXT blocks and mip levels)."""
    low, scale = tab_copy_uv(uv)
    x0, y0, w, h = FREE
    ys, xs = np.mgrid[y0:y0 + h, x0:x0 + w]
    u = ((xs + 0.5) / SIZE[0] - x0 / SIZE[0]) / scale + low[0]
    v = ((ys + 0.5) / SIZE[1] - y0 / SIZE[1]) / scale + low[1]
    out[y0:y0 + h, x0:x0 + w] = sample(native, u * SIZE[0], v * SIZE[1])


def components(mask):
    lab = np.zeros(mask.shape, int)
    found = []
    for y, x in zip(*np.nonzero(mask)):
        if lab[y, x]:
            continue
        lab[y, x] = len(found) + 1
        stack, pixels = [(y, x)], []
        while stack:
            a, b = stack.pop()
            pixels.append((a, b))
            for c, d in ((a + 1, b), (a - 1, b), (a, b + 1), (a, b - 1)):
                if 0 <= c < mask.shape[0] and 0 <= d < mask.shape[1] and mask[c, d] and not lab[c, d]:
                    lab[c, d] = len(found) + 1
                    stack.append((c, d))
        found.append(np.array(pixels))
    return found


def grille_holes(rgb):
    """(x, y, radius) in texels of the grille's holes: its dark round spots."""
    x0, y0, x1, y1 = GRILLE
    holes = []
    for px in components((rgb[y0:y1, x0:x1] @ LUMA) < HOLE_LUMA):
        hgt, wid = np.ptp(px, 0) + 1
        if 25 <= len(px) <= 90 and 5 <= wid <= 11 and 5 <= hgt <= 11 and 0.7 <= wid / hgt <= 1.4:
            y, x = px.mean(0)
            holes.append((x + x0 + 0.5, y + y0 + 0.5, np.sqrt(len(px) / np.pi)))
    assert len(holes) == HOLES, f'{len(holes)} grille holes found, not {HOLES}'
    return holes


def barycentric(q, a, b, c):
    v0, v1, v2 = b - a, c - a, q - a
    d = v0[0] * v1[1] - v1[0] * v0[1]
    if abs(d) < 1e-12:
        return None
    l1 = (v2[0] * v1[1] - v1[0] * v2[1]) / d
    l2 = (v0[0] * v2[1] - v2[0] * v0[1]) / d
    return np.array([1 - l1 - l2, l1, l2])


def through_holes(holes, faces, uv, p):
    """Each hole where it comes out on the plate's inner face: the hole's
    point on the outer face, along that face's normal to the nearest other
    visor triangle (within 3 cm), its texel there and the hole's radius
    in that triangle's texels."""
    visor = (p[:, 1] > VISOR_MIN_Y) & (p[:, 2] > 0)
    tris = [f for f in faces if visor[f].all()]
    size = np.array(SIZE, float)
    def density(f):
        """Texels per metre of a triangle."""
        a, b = (uv[f[1:]] - uv[f[0]]) * size
        return np.sqrt(abs(a[0] * b[1] - a[1] * b[0]) /
                       np.linalg.norm(np.cross(p[f[1]] - p[f[0]], p[f[2]] - p[f[0]])))
    out = []
    for x, y, r in holes:
        q = np.array([x, y]) / size
        hit = None
        for f in tris:
            w = barycentric(q, *uv[f])
            if w is not None and (w >= -1e-6).all():
                hit = (f, w)
                break
        assert hit, f'hole at texel {x:.1f}, {y:.1f} is on no visor triangle'
        f, w = hit
        point = w @ p[f]
        normal = np.cross(p[f[1]] - p[f[0]], p[f[2]] - p[f[0]])
        normal /= np.linalg.norm(normal)
        best = None
        for g in tris:
            if set(g) & set(f):
                continue
            n = np.cross(p[g[1]] - p[g[0]], p[g[2]] - p[g[0]])
            den = n @ normal
            if abs(den) < 1e-9:
                continue
            t = n @ (p[g[0]] - point) / den
            if abs(t) > 0.03 or (best and abs(t) >= abs(best[0])):
                continue
            at = point + t * normal
            # barycentric in 3D
            v0, v1, v2 = p[g[1]] - p[g[0]], p[g[2]] - p[g[0]], at - p[g[0]]
            d00, d01, d11, d20, d21 = v0 @ v0, v0 @ v1, v1 @ v1, v2 @ v0, v2 @ v1
            den2 = d00 * d11 - d01 * d01
            l1 = (d11 * d20 - d01 * d21) / den2
            l2 = (d00 * d21 - d01 * d20) / den2
            bw = np.array([1 - l1 - l2, l1, l2])
            if (bw >= -1e-6).all():
                best = (t, g, bw)
        assert best, f'hole at texel {x:.1f}, {y:.1f} goes through to no inner face'
        _, g, bw = best
        tx, ty = (bw @ uv[g]) * size
        out.append((tx, ty, r * density(g) / density(f)))
    return out


def open_holes(alpha, holes):
    ys, xs = np.mgrid[0:alpha.shape[0], 0:alpha.shape[1]] + 0.5
    for x, y, r in holes:
        alpha[(xs - x) ** 2 + (ys - y) ** 2 <= r * r] = 0


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--model', type=Path, required=True,
                    help="the native edge_assault_05_helmet_s converted_model")
    ap.add_argument('--texture', type=Path, required=True, help='the native edge_assault_05_helmet.dds')
    ap.add_argument('--normal-map', type=Path, required=True, help='the native edge_assault_05_helmet_nmap.dds')
    ap.add_argument('--roughness-map', type=Path, required=True, help='the native edge_assault_05_helmet_smap.dds')
    ap.add_argument('--fresnel-map', type=Path, required=True, help='the native edge_assault_05_helmet_fmap.dds')
    ap.add_argument('--output', type=Path, required=True, help='the diffuse PNG to write (RGBA)')
    ap.add_argument('--normal-output', type=Path, required=True,
                    help='the normal map TGA to write (X in red, Y in green)')
    ap.add_argument('--roughness-output', type=Path, required=True, help='the roughness PNG to write')
    ap.add_argument('--fresnel-output', type=Path, required=True, help='the fresnel PNG to write')
    ap.add_argument('--compare', type=Path, help='also a native-above-new comparison here')
    a = ap.parse_args()
    n, faces, uv, p = mesh(a.model)
    island = islands(n, faces)
    rgb = np.asarray(Image.open(a.texture).convert('RGB'), float) / 255
    h, w = rgb.shape[:2]
    assert (w, h) == SIZE, f'the texture is {w}x{h}, not {SIZE[0]}x{SIZE[1]}'
    label = labels(faces, uv, island, (w, h))
    targets = [(int(island[v]), lum) for v, lum in ISLANDS.values()]
    box = (int(SOURCE_UV[0] * w), int(SOURCE_UV[1] * h), int(SOURCE_UV[2] * w), int(SOURCE_UV[3] * h))
    out = relight(rgb, label, targets, box)
    for name, (v, _) in ISLANDS.items():
        m = label == island[v]
        print(f'{name}: {m.sum()} texels, luminance {np.mean(rgb[m] @ LUMA):.3f} -> {np.mean(out[m] @ LUMA):.3f}')
    # The other maps: the stems and slots out of them the same way, the
    # turned tabs' copy in the free texels.
    nmap = np.asarray(Image.open(a.normal_map).convert('RGBA'), float) / 255
    normal = np.dstack([nmap[..., 3] * 2 - 1, nmap[..., 1] * 2 - 1])
    native_normal = normal.copy()
    rough = np.asarray(Image.open(a.roughness_map).convert('RGB'), float) / 255
    fres = np.asarray(Image.open(a.fresnel_map).convert('RGB'), float) / 255
    maps = [(out, rgb, False), (normal, native_normal, True), (rough, rough.copy(), False), (fres, fres.copy(), False)]
    assert all(m.shape[:2] == (h, w) for m, _, _ in maps), 'the maps are not all of one size'
    plan = plan_stems(faces, uv, slot_walls(faces, p, island))
    for image, native, is_normal in maps:
        apply_plan(image, plan, normal=is_normal)
        copy_tab(image, native, uv)
    print(f'tab stems and slots painted out: {len(plan[0])} texels of each map')
    low, scale = tab_copy_uv(uv)
    print(f'turned tabs: the right tab at {scale:.3f} of its size in texels {FREE}')
    holes = grille_holes(rgb)
    inner = through_holes(holes, faces, uv, p)
    alpha = np.ones((h, w))
    open_holes(alpha, holes + inner)
    print(f'grille: {len(holes)} holes open on the outer face (radius {np.mean([r for *_, r in holes]):.1f} texels) '
          f'and on the inner face (radius {np.mean([r for *_, r in inner]):.1f}); {int((alpha == 0).sum())} texels clear')
    a.output.parent.mkdir(parents=True, exist_ok=True)
    rgba = np.dstack([out, alpha])
    Image.fromarray((rgba * 255 + 0.5).astype(np.uint8), 'RGBA').save(a.output)
    xy = np.clip(normal, -1, 1)
    z = np.sqrt(np.clip(1 - (xy ** 2).sum(-1), 0, 1))
    rgb_n = np.dstack([xy[..., 0] * 0.5 + 0.5, xy[..., 1] * 0.5 + 0.5, z * 0.5 + 0.5])
    Image.fromarray((rgb_n * 255 + 0.5).astype(np.uint8), 'RGB').save(a.normal_output, compression=None)
    Image.fromarray((np.clip(rough, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGB').save(a.roughness_output)
    Image.fromarray((np.clip(fres, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGB').save(a.fresnel_output)
    if a.compare:
        Image.fromarray((np.vstack([rgb, out * alpha[..., None]]) * 255 + 0.5).astype(np.uint8)).save(a.compare)
    print('wrote', a.output, a.normal_output, a.roughness_output, a.fresnel_output)


if __name__ == '__main__':
    main()
