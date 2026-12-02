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

The hinge discs turn with the visor; their old place stays as a hub under
them, with the discs' own texels, so the stem the raised visor's arm stood on
is painted out of them (the hinge disc continued around the screw, the slot
past its edge). The texture is twice as high: the turned discs draw the
native texels from its lower half.

The grille's 32 holes are open: alpha 0 in each hole on the plate's outer
face, and on the plate's inner face behind them all (the material
alpha-tests). Every other texel
is the native one, opaque. Writes an RGBA PNG for
`examples/build-keeper-closed-026.rs --diffuse` and its mip levels beside it
(`<name>-mip<k>.png`, the grille kept open at each), and the helmet's own
normal (TGA, X in red and Y in green, for DXT5nm), roughness and fresnel maps
(PNG), the native ones with the stems and slots done the same way (the native
maps keep the stem's bevels and shine, so the stem would still show in the
light), the native maps below.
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
SIZE = (1024, 512)
# The grille's panel (texels) and its holes: dark round spots.
GRILLE = (55, 160, 142, 350)
HOLE_LUMA = 0.055
HOLES = 32
# The inner face's window behind them: points this far apart (texels).
WINDOW_STEP = 3
# The visor: the vertices above the brow and in front (src/keeper_026.rs).
VISOR_MIN_Y = 1.735
# The raised visor's shadow on the rest of the shell: rays per texel, how
# far they look (m), and how far the lit level is taken from (texels).
# A texel this occluded is lifted fully, by at most UNSHADE_GAIN.
OCCLUSION_RAYS = 24
OCCLUSION_REACH = 0.12
UNSHADE_REACH = 24
UNSHADE_FULL = 0.15
UNSHADE_GAIN = 6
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


def texel_points(faces, uv, p, keep, size):
    """(y, x, point, normal) of every texel of the triangles in `keep`: where
    it is on the surface (the left half's mirrored charts fold onto the
    right's texels, so a texel can be on two triangles: both listed)."""
    w, h = size
    ys, xs, points, normals = [], [], [], []
    for f in faces:
        if not keep[f].all():
            continue
        q = uv[f] * [w, h]
        if q[:, 0].max() > w:
            q[:, 0] -= w
        x0, y0 = np.maximum(np.floor(q.min(0)).astype(int), 0)
        x1, y1 = np.minimum(np.ceil(q.max(0)).astype(int), [w - 1, h - 1])
        gy, gx = np.mgrid[y0:y1 + 1, x0:x1 + 1]
        c = np.stack([gx.ravel() + 0.5, gy.ravel() + 0.5], 1)
        e1, e2, d = q[1] - q[0], q[2] - q[0], c - q[0]
        det = e1[0] * e2[1] - e1[1] * e2[0]
        if abs(det) < 1e-9:
            continue
        l1 = (d[:, 0] * e2[1] - d[:, 1] * e2[0]) / det
        l2 = (e1[0] * d[:, 1] - e1[1] * d[:, 0]) / det
        inside = (l1 >= 0) & (l2 >= 0) & (l1 + l2 <= 1)
        if not inside.any():
            continue
        l1, l2 = l1[inside], l2[inside]
        pts = p[f[0]] + l1[:, None] * (p[f[1]] - p[f[0]]) + l2[:, None] * (p[f[2]] - p[f[0]])
        n = np.cross(p[f[1]] - p[f[0]], p[f[2]] - p[f[0]])
        ys.append(gy.ravel()[inside]); xs.append(gx.ravel()[inside]); points.append(pts)
        normals.append(np.repeat((n / np.linalg.norm(n))[None], len(pts), 0))
    return np.concatenate(ys), np.concatenate(xs), np.concatenate(points), np.concatenate(normals)


def visor_occlusion(faces, uv, p, island, size):
    """How much of each shell texel's sky the raised visor blocked (0 to 1):
    the share of OCCLUSION_RAYS rays about its normal, out to OCCLUSION_REACH,
    that meet a visor triangle. Every map baked that darkness in (the
    diffuse, and the roughness and fresnel at half their level)."""
    below = {island[i] for i in range(len(p)) if p[i, 1] <= VISOR_MIN_Y or p[i, 2] <= 0}
    visor = np.array([island[i] not in below for i in range(len(p))])
    in_visor = visor[faces[:, 0]]
    shell = ~visor
    ys, xs, pts, nrm = texel_points(faces, uv, p, shell, size)
    tris = p[faces[in_visor]]
    # Directions about +z, cosine-weighted (a golden spiral), turned onto
    # each normal.
    k = np.arange(OCCLUSION_RAYS) + 0.5
    r, a = np.sqrt(k / OCCLUSION_RAYS), k * np.pi * (3 - np.sqrt(5))
    local = np.stack([r * np.cos(a), r * np.sin(a), np.sqrt(1 - r * r)], 1)
    helper = np.where(np.abs(nrm[:, :1]) < 0.9, [[1.0, 0, 0]], [[0, 1.0, 0]])
    t1 = np.cross(nrm, helper); t1 /= np.linalg.norm(t1, axis=1)[:, None]
    t2 = np.cross(nrm, t1)
    hit = np.zeros(len(pts))
    origin = pts + nrm * 1e-4
    for d in local:
        ray = d[0] * t1 + d[1] * t2 + d[2] * nrm
        blocked = np.zeros(len(pts), bool)
        for a0, a1, a2 in tris:
            e1, e2 = a1 - a0, a2 - a0
            pv = np.cross(ray, e2)
            det = pv @ e1
            ok = np.abs(det) > 1e-12
            inv = np.where(ok, 1 / np.where(ok, det, 1), 0)
            tv = origin - a0
            u = np.einsum('ij,ij->i', tv, pv) * inv
            qv = np.cross(tv, e1)
            v = np.einsum('ij,ij->i', ray, qv) * inv
            t = (qv @ e2) * inv
            blocked |= ok & (u >= 0) & (v >= 0) & (u + v <= 1) & (t > 0) & (t < OCCLUSION_REACH)
        hit += blocked
    occlusion = np.zeros((size[1], size[0]))
    np.maximum.at(occlusion, (ys, xs), hit / OCCLUSION_RAYS)
    return occlusion


def unshade(image, occlusion, label):
    """The raised visor's darkness out of one map: each occluded texel
    lifted by the gain that brings the occluded texels around it to the
    level of the same island's open texels around it, or of all its open
    texels where none is near (an island the visor covered nearly whole, as
    the brow wedge, takes the level of every island's open texels)."""
    lum = image @ LUMA
    out = image.copy()
    keys = np.unique(label[occlusion > 0])
    everywhere = np.isin(label, keys) & (occlusion == 0)
    for key in keys:
        m = label == key
        clear, shaded = m & (occlusion == 0), m & (occlusion > 0)
        if clear.sum() < shaded.sum():
            target = np.full(lum.shape, lum[everywhere].mean())
        else:
            # Far from any open texel: the island's open level.
            near = blur(clear.astype(float), UNSHADE_REACH)
            target = np.where(near > 0.02, masked_blur(lum, clear, UNSHADE_REACH), lum[clear].mean())
        level = masked_blur(lum, shaded, 6)
        gain = np.clip(target / np.maximum(level, 1e-3), 1, UNSHADE_GAIN)
        weight = np.clip(occlusion / UNSHADE_FULL, 0, 1)
        lift = 1 + (gain - 1) * weight
        out[shaded] = np.clip(image[shaded] * lift[shaded][:, None], 0, 1)
    return out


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
    disc's edge (the stem's tip), the nearest clear texel of its row towards
    the band (the slot the stem lay in); else the nearest clear texel. The fill and the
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
        # Past the disc: the nearest clear texel of the same row on the
        # band's side (the side the stem leans to: the bands above the disc
        # run across; the other is the dome's edge), else on the other. The
        # left tab's texels mirror the right's.
        side = 1 if uv[tab[1]][0] > uv[tab[SCREW]][0] else -1
        for k in np.nonzero(todo & ~inside)[0]:
            row = clear[ys[k]]
            for x in [xs[k] + side * step for step in range(1, 64)] + [xs[k] - side * step for step in range(1, 64)]:
                if 0 <= x < SIZE[0] and row[x]:
                    src[k] = (x + 0.5, ys[k] + 0.5, np.nan)
                    todo[k] = False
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


def inner_window(holes, faces, uv, p):
    """The plate's inner face behind the holes, as circles (x, y, radius in
    texels): the plate is a hollow box 2.3 to 2.6 cm thick, so a hole only
    cut straight through shows the inner face at any slant. Points every
    WINDOW_STEP texels over the holes' area grown by one spacing, through to
    the inner face as the holes are."""
    centres = np.array([(x, y) for x, y, _ in holes])
    spacing = np.median([np.sort(np.hypot(*(centres - c).T))[1] for c in centres])
    x0, y0 = np.maximum(centres.min(0) - spacing, GRILLE[:2])
    x1, y1 = np.minimum(centres.max(0) + spacing, GRILLE[2:])
    points = [(x, y, WINDOW_STEP * 0.75) for y in np.arange(y0, y1, WINDOW_STEP) for x in np.arange(x0, x1, WINDOW_STEP)]
    return through_holes(points, faces, uv, p)


def mip_chain(rgb, holes, window):
    """The texture's mip levels, down to 1 x 1: colour averaged; alpha (0 or
    1, alpha-tested) clear where the window covers half a texel, and at as
    many texels as keep the holes' share, those whose blocks held the most of
    them, so the grille stays open at a distance (an average would close its
    holes from the fourth level)."""
    share = holes.mean()
    levels = [np.dstack([rgb, 1.0 - (holes | window)])]
    colour, hole, open_ = rgb, holes.astype(float), window.astype(float)
    half = lambda a: a.reshape(a.shape[0] // 2, 2, a.shape[1] // 2, 2, *a.shape[2:]).mean((1, 3))
    while colour.shape[0] > 1 or colour.shape[1] > 1:
        colour, hole, open_ = half(colour), half(hole), half(open_)
        clear = open_ >= 0.5
        n = int(round(share * hole.size))
        if n:
            clear.flat[np.argsort(-hole, axis=None, kind='stable')[:n]] = True
        levels.append(np.dstack([colour, 1.0 - clear]))
    return levels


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
    # The rest of the shell under the raised visor (the islands above are
    # lifted whole).
    occlusion = visor_occlusion(faces, uv, p, island, (w, h))
    relit = np.isin(label, [island[v] for v, _ in ISLANDS.values()])
    rest = np.where(relit, 0, occlusion)
    shaded = rest > 0
    before = out.copy()
    out = unshade(out, rest, label)
    print(f'the rest of the shell under the raised visor: {shaded.sum()} texels, luminance '
          f'{np.mean(before[shaded] @ LUMA):.3f} -> {np.mean(out[shaded] @ LUMA):.3f}')
    # The other maps: the stems and slots out of them the same way; each
    # map's lower half is its native texels (relit), for the turned discs.
    nmap = np.asarray(Image.open(a.normal_map).convert('RGBA'), float) / 255
    normal = np.dstack([nmap[..., 3] * 2 - 1, nmap[..., 1] * 2 - 1])
    rough = np.asarray(Image.open(a.roughness_map).convert('RGB'), float) / 255
    fres = np.asarray(Image.open(a.fresnel_map).convert('RGB'), float) / 255
    shaded = occlusion > 0
    for name, image in (('roughness', rough), ('fresnel', fres)):
        before = image[shaded] @ LUMA
        image[:] = unshade(image, occlusion, label)
        print(f'{name} under the raised visor: {shaded.sum()} texels, {before.mean():.3f} -> {np.mean(image[shaded] @ LUMA):.3f}')
    maps = [(out, False), (normal, True), (rough, False), (fres, False)]
    assert all(m.shape[:2] == (h, w) for m, _ in maps), 'the maps are not all of one size'
    plan = plan_stems(faces, uv, slot_walls(faces, p, island))
    below = [image.copy() for image, _ in maps]
    for image, is_normal in maps:
        apply_plan(image, plan, normal=is_normal)
    print(f'tab stems and slots painted out: {len(plan[0])} texels of each map')
    out, normal, rough, fres = (np.concatenate([image, b]) for (image, _), b in zip(maps, below))
    holes = grille_holes(rgb)
    window = inner_window(holes, faces, uv, p)
    hole_alpha, window_alpha = np.ones((2 * h, w)), np.ones((2 * h, w))
    open_holes(hole_alpha, holes)
    open_holes(window_alpha, window)
    print(f'grille: {len(holes)} holes open on the outer face (radius {np.mean([r for *_, r in holes]):.1f} texels, '
          f'{int((hole_alpha == 0).sum())} texels), the inner face open behind them ({int((window_alpha == 0).sum())} texels)')
    a.output.parent.mkdir(parents=True, exist_ok=True)
    chain = mip_chain(out, hole_alpha == 0, window_alpha == 0)
    for k, level in enumerate(chain):
        path = a.output if k == 0 else a.output.with_name(f'{a.output.stem}-mip{k}{a.output.suffix}')
        Image.fromarray((np.clip(level, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGBA').save(path)
    xy = np.clip(normal, -1, 1)
    z = np.sqrt(np.clip(1 - (xy ** 2).sum(-1), 0, 1))
    rgb_n = np.dstack([xy[..., 0] * 0.5 + 0.5, xy[..., 1] * 0.5 + 0.5, z * 0.5 + 0.5])
    Image.fromarray((rgb_n * 255 + 0.5).astype(np.uint8), 'RGB').save(a.normal_output, compression=None)
    Image.fromarray((np.clip(rough, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGB').save(a.roughness_output)
    Image.fromarray((np.clip(fres, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGB').save(a.fresnel_output)
    if a.compare:
        Image.fromarray((np.vstack([rgb, (out * chain[0][..., 3:])[:h]]) * 255 + 0.5).astype(np.uint8)).save(a.compare)
    print('wrote', a.output, a.normal_output, a.roughness_output, a.fresnel_output)


if __name__ == '__main__':
    main()
