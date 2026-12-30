//! The renderer, on the graphics card: the VRAM drawn with wgpu into a
//! texture `scale` times its size, which holds the whole VRAM as the
//! console would (everything the game draws, loads, fills and copies).
//!
//! Operations are recorded in order (draws as vertices, uploads as data,
//! copies) and run on the card at each `flush`. Textures and CLUTs are
//! sampled, in the shader, from a copy of the CPU's VRAM (vram.rs: what the
//! game sent from the CPU): it is sent again before a primitive samples an
//! area the CPU's VRAM changed since the last copy, and before the CPU's
//! VRAM changes an area that recorded primitives sample, so each primitive
//! sees the VRAM as it was when the game drew it.
//!
//! What only the card drew is tracked by 16x16 tiles: `stale`, where the
//! CPU's VRAM lacks it, and `hires`, where the card has it finer than the
//! CPU's VRAM can. The CPU's VRAM gets the card's pixels back (`sync`, one
//! console pixel per `scale` x `scale` block) when the game reads an area
//! (StoreImage) or uses one as a 4 or 8-bit texture or as a palette;
//! 15-bit textures in `hires` areas are sampled from the card itself, at
//! its resolution (a copy of the area in the scratch texture, as it was
//! when the primitive was drawn). The mask bit is kept in the alpha
//! channel.
//!
//! With frame interpolation, everything run for a frame is also kept, so
//! the frame can be drawn again with its model vertices moved (interp.rs):
//! the operations, and the native VRAM sent before each flush, so that the
//! drawing again samples textures as each part of the frame did (the game
//! may load other glyphs into the same place between two lines of text).
//!
//! The game never tests the mask bit when drawing (it only sets it): the
//! card sets it, and does not test it.

use std::sync::atomic::{AtomicU64, Ordering};

use super::aya::Material;
use super::interp;
use super::textures;
use super::vram::{DrawState, Shading, VRAM_HEIGHT, VRAM_WIDTH, Vertex as NativeVertex, Vram};
use crate::gfx::Gfx;
#[path = "plans.rs"]
mod plans;
#[path = "interface.rs"]
mod interface;
#[path = "energy.rs"]
mod energy;
#[path = "keyitems.rs"]
mod keyitems;

/// The key a screen image read back is kept by among the pictures: not
/// its hash, which a mod's picture of the same image is known by (the game
/// reads back screens that are a background as it is).
fn kept_key(hash: u64) -> u64 {
    hash.rotate_left(17) ^ 0x6B65_7074_5F73_6372
}

/// PE2_TRACE=cpu: flushes, and native VRAM halfwords sent to the card.
pub static FLUSHES: AtomicU64 = AtomicU64::new(0);
pub static VRAM_SENT: AtomicU64 = AtomicU64::new(0);
/// PE2_TRACE=cpu: console pixels read back from the card.
pub static SYNCED: AtomicU64 = AtomicU64::new(0);
/// PE2_TRACE=cpu: draw calls, render passes and vertices sent.
pub static DRAWS: AtomicU64 = AtomicU64::new(0);
pub static PASSES: AtomicU64 = AtomicU64::new(0);
pub static CAPTURE_SNAPSHOTS: AtomicU64 = AtomicU64::new(0);
pub static SCRATCH_COPIES: AtomicU64 = AtomicU64::new(0);
pub static VERTICES: AtomicU64 = AtomicU64::new(0);

/// Native-frame queue backpressure, adapted from PE2PC v0.13.0.
/// Never wait indefinitely on a stalled or lost device.
const PACE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
pub static PACED_NS: AtomicU64 = AtomicU64::new(0);
pub static PACE_WAITS: AtomicU64 = AtomicU64::new(0);
pub static PACE_ERRORS: AtomicU64 = AtomicU64::new(0);

const SHADER: &str = r#"
struct Uniforms { size: vec2<f32>, scale: f32, _pad: f32 };
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var vram: texture_2d<u32>;
@group(0) @binding(2) var<storage, read> uploads: array<u32>;
@group(0) @binding(3) var scratch: texture_2d<f32>;
// Mods' textures (atlas.rs): the layers they are packed in, and per
// texture its place (x | y << 16), size (w | h << 16), layer, and the
// texels it replaces (w | h << 16).
@group(1) @binding(0) var atlas: texture_2d_array<f32>;
@group(1) @binding(1) var<storage, read> atlas_table: array<vec4<u32>>;
// Pages primitives draw: per page column, the texture replacing its sheet
// (table index + 1, 0: none), then the VRAM row the sheet's top is at.
@group(1) @binding(2) var<storage, read> atlas_pages: array<vec4<u32>>;
// Indexed replacements' values (a table entry's layer with bit 31 set):
// palette indices, read as stored and looked up in the primitive's CLUT.
@group(1) @binding(3) var atlas_indices: texture_2d_array<u32>;

struct In {
    @location(0) pos: vec2<f32>,
    @location(1) color: u32,
    @location(2) uv: vec2<f32>,
    @location(3) mode: u32,
    @location(4) clut: u32,
    @location(5) window: u32,
    @location(6) w: f32,
    @location(7) limits: u32,
    @location(8) repl: u32,
};
struct Out {
    @builtin(position) pos: vec4<f32>,
    // Perspective-correct with the vertices' depths in w; with w = 1 (no
    // depths), plain linear interpolation as on the console.
    @location(0) color: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) mode: u32,
    @location(3) @interpolate(flat) clut: u32,
    @location(4) @interpolate(flat) window: u32,
    @location(5) @interpolate(flat) limits: u32,
    @location(6) @interpolate(flat) repl: u32,
};

@vertex
fn vs(i: In) -> Out {
    var o: Out;
    // Pixel (x, y) is covered when its integer position is inside, as in
    // the console's GPU: shift by half a pixel to the card's centres.
    let p = (i.pos + vec2<f32>(0.5, 0.5)) / u.size * 2.0 - 1.0;
    let w = select(1.0, i.w, i.w > 0.0);
    o.pos = vec4<f32>(p.x * w, -p.y * w, 0.0, w);
    o.color = vec3<f32>(f32(i.color & 0xFFu), f32((i.color >> 8u) & 0xFFu), f32((i.color >> 16u) & 0xFFu));
    o.uv = i.uv;
    o.mode = i.mode;
    o.clut = i.clut;
    o.window = i.window;
    o.limits = i.limits;
    o.repl = i.repl;
    return o;
}

fn vram_at(x: u32, y: u32) -> u32 {
    return textureLoad(vram, vec2<u32>(x & 1023u, y & 511u), 0).r;
}

// mode: bits 0-9 texture page x, 10-18 page y, 19 a 15-bit texture read
// from the scratch texture (the card's own pixels), 20-21 depth, 22
// textured, 23 raw texture, 24-25 pass (0 all texels, 1 those without bit
// 15, 2 those with it), 26-27 kind (0 primitive, 1 upload, 2 copy, 3
// clearing: nothing drawn, the interface layer's empty), 28
// bilinear filtering (a copy: the game's grey negative of it), 29 texel
// clamping (limits: the polygon's u, v minimum and maximum, a byte each),
// 30 set the mask bit, 31 drawn into the interface layer (layers.rs).
// Alpha is the mask bit written. In the interface layer, which has no mask
// bit, 1, or with bit 30 (subtracting) the colour's brightest channel: how
// much it darkens a scene under nothing of the interface (see
// Blend::layer_state).
@fragment
fn fs(o: Out) -> @location(0) vec4<f32> {
    let kind = (o.mode >> 26u) & 3u;
    if (kind == 3u) {
        return vec4<f32>(0.0);
    }
    // A polygon's texel as the console takes it: the coordinate at the
    // console pixel's integer position, rounded to the nearest (plus half a
    // texel, then truncated), so a quad squeezing 7 texels into 8 pixels (a
    // menu's separator) shows them where the console does. Its fixed point
    // lands exactly on whole numbers where floating point can fall just
    // short and take the texel before (icons and frames, a texel a pixel,
    // shifted by one): a little more than half a texel. Above the console's
    // resolution, the same about each pixel's centre: the interpolation runs
    // at this pixel's top-left (vs), so step to half a console pixel before
    // its centre.
    let to_console = 0.5 - 0.5 * u.scale;
    let du = dpdx(o.uv);
    let dv = dpdy(o.uv);
    let console_uv = o.uv + (du + dv) * to_console + vec2<f32>(0.5 + 1.0 / 512.0);
    let uv = select(o.uv, console_uv, ((o.mode >> 29u) & 1u) != 0u);
    if (kind == 1u) {
        // Upload: clut = first halfword in `uploads`, window = row width,
        // limits = rows; bit 28: smoothed (bicubic) rather than blocks.
        let n = vec2<u32>(floor(o.uv));
        let index = o.clut + n.y * o.window + n.x;
        let word = uploads[index >> 1u];
        let px = (word >> ((index & 1u) * 16u)) & 0xFFFFu;
        let mask = f32(px >> 15u);
        if (((o.mode >> 28u) & 1u) != 0u) {
            return vec4<f32>(upload_bicubic(o.clut, o.window, o.limits, o.uv), mask);
        }
        return vec4<f32>(rgb15(px), mask);
    }
    if (kind == 2u) {
        let c = textureLoad(scratch, vec2<u32>(floor(o.uv)), 0);
        if (((o.mode >> 28u) & 1u) != 0u) {
            // As the game's screen negative: 31 - (3R + 4G + B) / 8 in
            // 5-bit colour, grey (shared/screen_negative_filter.inc.c).
            let v = c.rgb * 255.0 / 8.0;
            let grey = 31.0 - floor((3.0 * v.r + 4.0 * v.g + v.b) / 8.0);
            return vec4<f32>(vec3<f32>(max(grey, 0.0) * 8.0 / 255.0), 0.0);
        }
        return c;
    }
    // Bit 31 of the host CLUT field marks just the shared lamp flare cells.
    // Keep both the palette tint and any shaped detail in the original sprite.
    if (kind == 0u && (o.clut & 0x80000000u) != 0u) {
        if (((o.mode >> 24u) & 3u) != 2u) { discard; }
        let origin = vec2<i32>(i32(o.limits & 255u), 0);
        let local = clamp(o.uv - vec2<f32>(origin), vec2<f32>(0.0), vec2<f32>(39.0));
        let p = vec2<i32>(floor(local));
        let f = fract(local);
        var original = vec3<f32>(0.0);
        for (var k = 0u; k < 4u; k++) {
            let d = vec2<i32>(i32(k & 1u), i32(k >> 1u));
            let at = origin + min(p+d,vec2<i32>(39));
            let weight = select(1.0-f.x,f.x,d.x==1)*select(1.0-f.y,f.y,d.y==1);
            original += weight*texel_rgb(texel(o.mode,o.clut,o.window,at.x,at.y));
        }
        let centre = texel_rgb(texel(o.mode,o.clut,o.window,origin.x+20,20));
        let q = local/19.5 - vec2<f32>(1.0);
        let r2 = dot(q,q);
        let falloff = (0.56*exp(-10.0*r2)+0.44*exp(-3.3*r2));
        let glow = (original*0.67 + centre*falloff*0.52) * (1.0-smoothstep(0.62,1.0,r2));
        return vec4<f32>(glow*o.color/(128.0*255.0),1.0);
    }
    var c = floor(o.color);
    var written_mask = (o.mode >> 30u) & 1u;
    let from_layer = ((o.mode >> 19u) & 1u) != 0u && ((o.mode >> 20u) & 3u) >= 2u;
    if (((o.mode >> 22u) & 1u) != 0u) {
        var t: u32;
        var tc: vec3<f32>;
        // A mod's texture for the sheet this texel is of, if any (repl:
        // the page's index + 1 in atlas_pages).
        var texture = 0u;
        var sheet_texel = vec2<f32>(0.0);
        if (o.repl != 0u) {
            let per = 4u >> ((o.mode >> 20u) & 3u);
            let width = f32(64u * per);
            // The texel the game reads (the polygon's clamp, the texture
            // window), and where in it this pixel is: the finer texels of a
            // larger replacement keep the game's texel coordinates.
            let at = texel_at(uv, o.mode, o.limits);
            let within = clamp(uv - floor(uv), vec2<f32>(0.0), vec2<f32>(0.999));
            let page_uv = vec2<f32>(windowed(o.window, at)) + within;
            let column = min(u32(page_uv.x / width), 3u);
            texture = atlas_pages[(o.repl - 1u) * 2u][column];
            let top = atlas_pages[(o.repl - 1u) * 2u + 1u][column];
            sheet_texel = vec2<f32>(page_uv.x - f32(column) * width, f32((o.mode >> 10u) & 511u) + page_uv.y - f32(top));
        }
        let d = atlas_table[max(texture, 1u) - 1u];
        let texels = vec2<f32>(f32(d.w & 0xFFFFu), f32(d.w >> 16u));
        let size = vec2<u32>(max(d.y & 0xFFFFu, 1u), max(d.y >> 16u, 1u));
        var q: vec2<u32>;
        // Indexed sprites (including the HUD font) are 1:1 rectangles.
        // Their pixel centres lie on a half-step grid. Restore that grid
        // before truncating to HD texels so interpolation roundoff on the
        // two display pages cannot select different sides of a glyph edge.
        // Polygons have UV_CLAMP and keep their continuous coordinates.
        if (texture != 0u && (d.z & 0x80000000u) != 0u && (o.mode & (1u << 29u)) == 0u) {
            // Indexed sheets always scale both axes by the same integer.
            // Divide last, in integers, even at non-power-of-two scales.
            let grid = 2.0 * u.scale;
            let steps = vec2<u32>(max(round(sheet_texel * grid), vec2<f32>(0.0)));
            q = steps * (size.x / (d.w & 0xFFFFu)) / u32(grid);
        } else {
            q = vec2<u32>(max(sheet_texel / texels * vec2<f32>(size), vec2<f32>(0.0)));
        }
        q = min(q, size - vec2<u32>(1u));
        let place = vec2<u32>(d.x & 0xFFFFu, d.x >> 16u) + q;
        let panorama = (o.clut & 0xff800000u) == 0x01000000u;
        if (panorama || (o.clut & 0xff800000u) == 0x00800000u) {
            // Continuous artwork across page boundaries. The game still
            // determines the camera, transparency and map tint passes.
            var pos = uv;
            var start = vec2<f32>(1.,32.);
            var extent = vec2<f32>(254.,208.);
            if (panorama) {
                pos.x += f32(((o.mode & 1023u) - 448u) * 2u);
                start = vec2<f32>(0.);
                extent = vec2<f32>(640.,240.);
                t = square_texel(vec2<i32>(floor(pos)));
            } else {
                let at = texel_at(uv, o.mode, o.limits);
                t = texel(o.mode, o.clut, o.window, at.x, at.y);
            }
            if (t == 0u) { discard; }
            if (texture != 0u) {
                let source = (pos - start) * vec2<f32>(size) / extent - 0.5;
                let origin = vec2<i32>(i32(d.x & 65535u),i32(d.x >> 16u));
                var coverage = 0.0;
                tc = vec3<f32>(0.0);
                for (var j = 0; j < 4; j++) {
                    let offset = vec2<i32>(j & 1, j >> 1);
                    let p = clamp(vec2<i32>(floor(source))+offset, vec2<i32>(0),vec2<i32>(size)-1);
                    let w = vec2<f32>(1.0) - abs(fract(source)-vec2<f32>(offset));
                    let tap = textureLoad(atlas,origin+p,i32(d.z),0);
                    tc += 255.0*w.x*w.y*tap.rgb;
                    coverage += w.x*w.y*tap.a;
                }
                // Only the enemy tint is stencilled. Keep the live exploration
                // fills, icons, panorama and missing-art fallback untouched.
                if (!panorama && o.color.r > 200.0 && o.color.g < 100.0 && coverage < 0.5) {
                    discard;
                }
            } else {
                tc = map_color(o, pos - vec2<f32>(0.5), t, panorama);
            }
        } else if ((o.clut & 0x40000000u) != 0u && o.repl != 0u) {
            // Retain the original palette and material shading in the blend.
            // Fractional UVs cross the new edges without per-triangle rounding.
            let detail = select(0.68, 0.76, (o.clut & 0x10000000u) != 0u);
            let coord = clamp(o.uv, vec2<f32>(0.0), vec2<f32>(127.0,255.0));
            let hd = (coord + 0.5) * vec2<f32>(size) / vec2<f32>(128.0,256.0) - 0.5;
            let origin = vec2<i32>(i32(d.x & 65535u),i32(d.x >> 16u));
            let at = vec2<i32>(round(coord));
            t = texel(o.mode,o.clut,o.window,at.x,at.y);
            let npc = (o.clut & 0x02000000u) != 0u;
            if (npc && t == 0u) { discard; }
            var reconstructed = vec3<f32>(0.0);
            var missing = 0.0;
            var live = vec3<f32>(0.0);
            for (var j = 0; j < 4; j++) {
                let delta = vec2<i32>(j & 1, j >> 1);
                let sign = vec2<f32>(delta);
                let p = clamp(vec2<i32>(floor(hd)) + delta, vec2<i32>(0), vec2<i32>(size)-1);
                let wh = vec2<f32>(1.0) - abs(fract(hd) - sign);
                let ws = vec2<f32>(1.0) - abs(fract(coord) - sign);
                let q0 = min(vec2<i32>(floor(coord)) + delta, vec2<i32>(127,255));
                let tap = textureLoad(atlas,origin+p,i32(d.z),0);
                let opacity = select(1.0, tap.a, npc);
                reconstructed += 255.0 * wh.x * wh.y * opacity * tap.rgb;
                missing += wh.x * wh.y * (1.0 - opacity);
                live += ws.x * ws.y * texel_rgb(texel(o.mode,o.clut,o.window,q0.x,q0.y));
            }
            // Empty HD gutters reveal the game color. Only the console
            // texture may cut holes or change the semi-transparent pass.
            reconstructed += missing * live;
            // Reject high-contrast mismatches around UV seams or live
            // expression changes. Keep the accepted leather blend intact.
            var weight = detail;
            if ((o.clut & 0x04000000u) != 0u) {
                let diff = abs(reconstructed-live);
                weight *= 1.0 - 0.92 * smoothstep(48.0,116.0,max(diff.x,max(diff.y,diff.z)));
            }
            tc = mix(live,reconstructed,weight);
        } else if ((o.clut & 0x20000000u) != 0u && texture != 0u) {
            // Only the console decides weapon coverage and mask bits.
            let at = texel_at(uv, o.mode, o.limits);
            t = texel(o.mode, o.clut, o.window, at.x, at.y);
            if (t == 0u) { discard; }
            let bit = (o.clut >> 20u) & 31u;
            let hd = textureLoad(atlas, place, d.z, 0);
            var use_hd = hd.a >= 0.5;
            if (bit != 0u) {
                let origin = vec2<u32>(d.x & 65535u,d.x >> 16u);
                let variants = textureLoad(atlas_indices,origin+vec2<u32>(at),d.z,0).r;
                use_hd = use_hd && (variants & bit) != 0u;
            }
            tc = select(texel_rgb(t),hd.rgb * 255.0,use_hd);
        } else if (texture != 0u && (d.z & 0x80000000u) != 0u) {
            // An indexed replacement: its value is the texel's palette
            // index, looked up in the CLUT the game set for this
            // primitive, as the console looks the game's own up (colour 0
            // transparent, the colour's bit 15 its mask bit).
            let depth = (o.mode >> 20u) & 3u;
            let index = textureLoad(atlas_indices, place, d.z & 0x7FFFFFFFu, 0).r & select(0xFFu, 0xFu, depth == 0u);
            t = vram_at((o.clut & 1023u) + index, (o.clut >> 10u) & 511u);
            if (t == 0u) {
                discard;
            }
            tc = texel_rgb(t);
        } else if (texture != 0u) {
            // Its colours and transparency are drawn; the game's own texel
            // still decides the mask bit.
            let s = textureLoad(atlas, place, d.z, 0);
            if (s.a < 0.5) {
                discard;
            }
            tc = floor(s.rgb * 255.0);
            let at = texel_at(uv, o.mode, o.limits);
            t = texel(o.mode, o.clut, o.window, at.x, at.y);
        } else if ((o.clut & 0x00080000u) != 0u && !from_layer) {
            // Verified STP-only glows fade through transparent neighbours.
            if (((o.mode >> 24u) & 3u) == 1u) { discard; }
            let p = uv - vec2<f32>(0.5);
            let base = vec2<i32>(floor(p));
            let f = fract(p);
            let a = actor_texel(o, base);
            let b = actor_texel(o, base + vec2<i32>(1,0));
            let c0 = actor_texel(o, base + vec2<i32>(0,1));
            let d0 = actor_texel(o, base + vec2<i32>(1,1));
            if ((a | b | c0 | d0) == 0u) { discard; }
            tc = mix(mix(texel_rgb(a), texel_rgb(b), f.x), mix(texel_rgb(c0), texel_rgb(d0), f.x), f.y);
            t = 0x8000u;
        } else if ((o.clut & 0x09000000u) == 0x09000000u && !from_layer) {
            // Same PSX alpha and mask as bilinear. Fall back smoothly at
            // distance, where magnification detail would instead shimmer.
            let actor = actor_sample(o, uv, max(dot(du,du),dot(dv,dv)));
            if (actor.word == 0u) { discard; }
            t = actor.word;
            tc = actor.rgb;
        } else if (((o.mode >> 28u) & 1u) != 0u && !from_layer) {
            // Bilinear: the four texels around the sample point, kept inside
            // the polygon's own texture rectangle (`limits`, so neighbours
            // in the texture page do not bleed in). Transparent texels
            // (value 0) weigh nothing: colour is premultiplied by coverage,
            // and a pixel less than half covered is not drawn.
            let lo = limits_lo(o.limits);
            let hi = limits_hi(o.limits);
            let p = uv - vec2<f32>(0.5, 0.5);
            let base = vec2<i32>(floor(p));
            let f = p - floor(p);
            var sum = vec3<f32>(0.0);
            var cover = 0.0;
            var best = 0.0;
            t = 0u;
            for (var k = 0u; k < 4u; k++) {
                let d = vec2<i32>(i32(k & 1u), i32(k >> 1u));
                let at = clamp(base + d, lo, hi);
                let w = select(1.0 - f.x, f.x, d.x == 1) * select(1.0 - f.y, f.y, d.y == 1);
                let s = texel(o.mode, o.clut, o.window, at.x, at.y);
                if (s != 0u) {
                    sum += w * texel_rgb(s);
                    cover += w;
                    // The heaviest opaque texel decides the mask bit.
                    if (w > best) {
                        best = w;
                        t = s;
                    }
                }
            }
            if (cover < 0.5) {
                discard;
            }
            tc = sum / cover;
            // Other weapons retain alpha and PSX mask decisions,
            // then reconstruct edges with a bounded cubic kernel.
            if ((o.clut & 0x08000000u) != 0u) {
                let wx = catmull_rom(f.x);
                let wy = catmull_rom(f.y);
                var sharp = vec3<f32>(0.0);
                var low = tc;
                var high = tc;
                for (var j = 0; j < 4; j++) {
                    for (var i = 0; i < 4; i++) {
                        let loc = clamp(base + vec2<i32>(i-1,j-1), lo, hi);
                        let value = texel(o.mode,o.clut,o.window,loc.x,loc.y);
                        let col = select(tc, texel_rgb(value), value != 0u);
                        sharp += wx[i] * wy[j] * col;
                        if (i >= 1 && i <= 2 && j >= 1 && j <= 2) {
                            low = min(low,col);
                            high = max(high,col);
                        }
                    }
                }
                tc = clamp(tc + 1.35 * (sharp - tc), low, high);
            }
        } else {
            let at = texel_at(uv, o.mode, o.limits);
            if (from_layer) {
                // The card's pixel under this point of the texel: finer
                // than the console's.
                let w = windowed(o.window, at);
                let base = vec2<f32>(f32(((o.mode & 1023u) + w.x) & 1023u), f32((((o.mode >> 10u) & 511u) + w.y) & 511u));
                let within = clamp(uv - floor(uv), vec2<f32>(0.0), vec2<f32>(0.999));
                let s = textureLoad(scratch, vec2<u32>((base + within) * u.scale), 0);
                t = word15(s);
                tc = floor(s.rgb * 255.0);
            } else {
                t = texel(o.mode, o.clut, o.window, at.x, at.y);
                tc = texel_rgb(t);
            }
            if (t == 0u) {
                discard;
            }
        }
        let pass_ = (o.mode >> 24u) & 3u;
        let mask = (t >> 15u) & 1u;
        if ((pass_ == 1u && mask == 1u) || (pass_ == 2u && mask == 0u)) {
            discard;
        }
        written_mask = written_mask | mask;
        if (((o.mode >> 23u) & 1u) != 0u) {
            c = tc;
        } else {
            c = floor(tc * c / 128.0);
        }
    }
    let darkens = max(c.r, max(c.g, c.b)) / 255.0;
    let in_layer = select(1.0, darkens, ((o.mode >> 30u) & 1u) != 0u);
    let alpha = select(f32(written_mask), in_layer, (o.mode >> 31u) != 0u);
    return vec4<f32>(min(c, vec3<f32>(255.0)) / 255.0, alpha);
}

// A pixel of the card as the console's 15-bit value (5 bits a channel,
// the mask bit from alpha).
fn word15(s: vec4<f32>) -> u32 {
    let c = vec3<u32>(s.rgb * 255.0 + 0.5) >> vec3<u32>(3u);
    return c.r | (c.g << 5u) | (c.b << 10u) | select(0u, 0x8000u, s.a > 0.5);
}

// The polygon's texel rectangle (limits: u, v minimum and maximum, a byte
// each), its lower and upper corners.
fn limits_lo(limits: u32) -> vec2<i32> {
    return vec2<i32>(i32(limits & 0xFFu), i32((limits >> 8u) & 0xFFu));
}

fn limits_hi(limits: u32) -> vec2<i32> {
    return vec2<i32>(i32((limits >> 16u) & 0xFFu), i32((limits >> 24u) & 0xFFu));
}

// The texel at `uv`, kept inside the polygon's rectangle when mode bit 29
// asks for it.
fn texel_at(uv: vec2<f32>, mode: u32, limits: u32) -> vec2<i32> {
    let at = vec2<i32>(floor(uv));
    if (((mode >> 29u) & 1u) != 0u) {
        return clamp(at, limits_lo(limits), limits_hi(limits));
    }
    return at;
}

// Texel coordinates (u, v) through the texture window.
fn windowed(window: u32, at: vec2<i32>) -> vec2<u32> {
    let mx = window & 31u;
    let my = (window >> 5u) & 31u;
    let ox = (window >> 10u) & 31u;
    let oy = (window >> 15u) & 31u;
    return vec2<u32>(
        ((u32(at.x) & ~(mx * 8u)) | ((ox & mx) * 8u)) & 0xFFu,
        ((u32(at.y) & ~(my * 8u)) | ((oy & my) * 8u)) & 0xFFu,
    );
}

// The 15-bit texel at (u, v) of the primitive's texture page, through its
// texture window and CLUT.
fn texel(mode: u32, clut: u32, window: u32, u_in: i32, v_in: i32) -> u32 {
    let w = windowed(window, vec2<i32>(u_in, v_in));
    let tu = w.x;
    let tv = w.y;
    let px = mode & 1023u;
    let py = (mode >> 10u) & 511u;
    let depth = (mode >> 20u) & 3u;
    let cx = clut & 1023u;
    let cy = (clut >> 10u) & 511u;
    if (depth == 0u) {
        let word = vram_at(px + tu / 4u, py + tv);
        return vram_at(cx + ((word >> ((tu & 3u) * 4u)) & 0xFu), cy);
    }
    if (depth == 1u) {
        let word = vram_at(px + tu / 2u, py + tv);
        return vram_at(cx + ((word >> ((tu & 1u) * 8u)) & 0xFFu), cy);
    }
    if (((mode >> 19u) & 1u) != 0u) {
        let at = vec2<f32>(f32((px + tu) & 1023u), f32((py + tv) & 511u));
        return word15(textureLoad(scratch, vec2<u32>(at * u.scale), 0));
    }
    return vram_at(px + tu, py + tv);
}

// Pixel (x, y) of an upload `w` x `h` starting at halfword `first`, the
// nearest one inside it.
fn upload_px(first: u32, w: u32, h: u32, x: i32, y: i32) -> vec3<f32> {
    let cx = u32(clamp(x, 0, i32(w) - 1));
    let cy = u32(clamp(y, 0, i32(h) - 1));
    let index = first + cy * w + cx;
    let word = uploads[index >> 1u];
    return rgb15((word >> ((index & 1u) * 16u)) & 0xFFFFu);
}

// The Square's 640x240 arrival panorama spans three sprites. Read across
// the two joins instead of wrapping at each sprite's 8-bit U boundary.
fn square_texel(at: vec2<i32>) -> u32 {
    let p = vec2<u32>(clamp(at, vec2<i32>(0), vec2<i32>(639,239)));
    let packed = vram_at(448u + p.x / 2u, 256u + p.y);
    return vram_at((packed >> ((p.x & 1u) * 8u)) & 255u, 255u);
}

// The map spans two adjacent indexed pages. Clamp to the full plan, not to
// individual rooms or either half of the image. Leave the icon strip above it
// out of the kernel. Limit sharpening to the nearest four colors so the
// narrow walls, text, and colored door marks can't develop bright halos.
fn map_color(o: Out, uv: vec2<f32>, center: u32, panorama: bool) -> vec3<f32> {
    let f = fract(uv);
    let p = vec2<i32>(floor(uv));
    let wx = catmull_rom(f.x);
    let wy = catmull_rom(f.y);
    var cubic = vec3<f32>(0.0);
    var lower = vec3<f32>(255.0);
    var upper = vec3<f32>(0.0);
    var linear = vec3<f32>(0.0);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let tap = p + vec2<i32>(x-1,y-1);
            var s: u32;
            if (panorama) {
                s = square_texel(tap);
            } else {
                let pt = clamp(tap, vec2<i32>(1,32), vec2<i32>(254,239));
                s = texel(o.mode, o.clut, o.window, pt.x, pt.y);
            }
            let valid = s != 0u && ((s ^ center) & 0x8000u) == 0u;
            let col = texel_rgb(select(center, s, valid));
            cubic += col * wx[x] * wy[y];
            if (x >= 1 && x <= 2 && y >= 1 && y <= 2) {
                let w = vec2<f32>(1.0) - abs(f - vec2<f32>(f32(x-1), f32(y-1)));
                linear += col * w.x * w.y;
                lower = min(lower, col);
                upper = max(upper, col);
            }
        }
    }
    return clamp(linear + 1.5 * (cubic - linear), lower, upper);
}

fn catmull_rom(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    );
}

// An upload sampled bicubically at `uv` (in its pixels), its edges
// extended: pre-rendered backgrounds enlarged smoothly instead of in blocks.
fn upload_bicubic(first: u32, w: u32, h: u32, uv: vec2<f32>) -> vec3<f32> {
    let p = uv - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let wx = catmull_rom(f.x);
    let wy = catmull_rom(f.y);
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        var row = vec3<f32>(0.0);
        for (var i = 0; i < 4; i++) {
            row += wx[i] * upload_px(first, w, h, base.x + i - 1, base.y + j - 1);
        }
        sum += wy[j] * row;
    }
    return clamp(sum, vec3<f32>(0.0), vec3<f32>(1.0));
}

// Test 12 live actor reconstruction.
// Colors stay in the convex hull of the four central palette colors.
// Eight additional luma taps steer interpolation, never supply new colors.
struct ActorSample {
    word: u32,
    rgb: vec3<f32>,
};

fn actor_texel(o: Out, at: vec2<i32>) -> u32 {
    let loc = clamp(at, limits_lo(o.limits), limits_hi(o.limits));
    return texel(o.mode, o.clut, o.window, loc.x, loc.y);
}

fn actor_luma(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.25, 0.625, 0.125));
}

// Do not let a cutout or a different blending pass steer an edge.
fn actor_neighbor(o: Out, at: vec2<i32>, mask: u32, fallback: f32) -> f32 {
    let sample = actor_texel(o, at);
    return select(fallback, actor_luma(texel_rgb(sample)), sample != 0u && (sample >> 15u) == mask);
}

fn actor_sample(o: Out, uv: vec2<f32>, footprint2: f32) -> ActorSample {
    let p = uv - vec2<f32>(0.5);
    let base = vec2<i32>(floor(p));
    let f = fract(p);
    let ix = 1.0 - f.x;
    let iy = 1.0 - f.y;
    let a = actor_texel(o, base);
    let b = actor_texel(o, base + vec2<i32>(1,0));
    let c = actor_texel(o, base + vec2<i32>(0,1));
    let d = actor_texel(o, base + vec2<i32>(1,1));
    let words = vec4<u32>(a,b,c,d);
    let linear = vec4<f32>(ix*iy, f.x*iy, ix*f.y, f.x*f.y);
    let w = select(vec4<f32>(0.0), linear, words != vec4<u32>(0u));
    let coverage = w.x + w.y + w.z + w.w;
    if (coverage < 0.5) { return ActorSample(0u, vec3<f32>(0.0)); }
    // Keep the renderer's tie break: first heaviest nonzero texel.
    let top = select(a,b,w.y>w.x);
    let bottom = select(c,d,w.w>w.z);
    let word = select(top,bottom,max(w.z,w.w)>max(w.x,w.y));
    let ca = texel_rgb(a);
    let cb = texel_rgb(b);
    let cc = texel_rgb(c);
    let cd = texel_rgb(d);
    let rgb = (ca*w.x + cb*w.y + cc*w.z + cd*w.w) / coverage;
    let mask = word >> 15u;
    let mixed = any(words == vec4<u32>(0u)) || any((words >> vec4<u32>(15u)) != vec4<u32>(mask));
    if (mixed || footprint2 >= 1.21) { return ActorSample(word, rgb); }

    // Four parallel 1D cubic corrections: two rows followed by two columns.
    // The regularized slope fades out around one-palette-step differences.
    let y = vec4<f32>(actor_luma(ca),actor_luma(cb),actor_luma(cc),actor_luma(cd));
    let left = y.xzxy;
    let right = y.ywzw;
    let before = vec4<f32>(
        actor_neighbor(o,base+vec2<i32>(-1,0),mask,y.x),
        actor_neighbor(o,base+vec2<i32>(-1,1),mask,y.z),
        actor_neighbor(o,base+vec2<i32>(0,-1),mask,y.x),
        actor_neighbor(o,base+vec2<i32>(1,-1),mask,y.y));
    let after = vec4<f32>(
        actor_neighbor(o,base+vec2<i32>(2,0),mask,y.y),
        actor_neighbor(o,base+vec2<i32>(2,1),mask,y.w),
        actor_neighbor(o,base+vec2<i32>(0,2),mask,y.z),
        actor_neighbor(o,base+vec2<i32>(1,2),mask,y.w));
    let t = f.xxyy;
    let it = vec4<f32>(1.0)-t;
    let slope = right-left;
    let curvature = it*(left-before-slope) - t*(after-right-slope);
    let shift = 0.62*t*it*clamp(curvature*slope/(slope*slope+vec4<f32>(100.0)),vec4<f32>(-1.3),vec4<f32>(1.3));
    let h = shift.xy*vec2<f32>(iy,f.y);
    let v = shift.zw*vec2<f32>(ix,f.x);
    let cubic = vec4<f32>(-h.x-v.x,h.x-v.y,-h.y+v.x,h.y+v.y);

    // If samples along one diagonal agree, prefer its triangle blend.
    // An isolated dot or checkerboard leaves the two directions tied.
    let err_ad = 2.0*abs(y.x-y.w) + abs(before.x-y.z) + abs(after.w-y.z)
                + abs(before.z-y.y) + abs(after.y-y.y);
    let err_bc = 2.0*abs(y.y-y.z) + abs(before.y-y.x) + abs(before.w-y.x)
                + abs(after.x-y.w) + abs(after.z-y.w);
    let confidence = smoothstep(0.12,0.85,abs(err_bc-err_ad)/(err_ad+err_bc+48.0));
    let delta = select(-min(f.x*f.y,ix*iy),min(f.x*iy,ix*f.y),err_bc>err_ad);
    let diag = vec4<f32>(1.0,-1.0,-1.0,1.0)*(0.68*confidence*delta);
    let refined = max(linear + cubic + diag,vec4<f32>(0.0));
    let sharp = (ca*refined.x + cb*refined.y + cc*refined.z + cd*refined.w)
              / (refined.x + refined.y + refined.z + refined.w);
    return ActorSample(word, mix(sharp,rgb,smoothstep(0.25,1.21,footprint2)));
}

fn texel_rgb(t: u32) -> vec3<f32> {
    return vec3<f32>(f32((t & 31u) << 3u), f32(((t >> 5u) & 31u) << 3u), f32(((t >> 10u) & 31u) << 3u));
}

fn rgb15(px: u32) -> vec3<f32> {
    return vec3<f32>(f32((px & 31u) << 3u), f32(((px >> 5u) & 31u) << 3u), f32(((px >> 10u) & 31u) << 3u)) / 255.0;
}
"#;

/// The card's pixels read back as the console's: one per `scale` x
/// `scale` block, its top-left one (where the console samples coverage).
const DOWN_SHADER: &str = r#"
struct Uniforms { size: vec2<f32>, scale: f32, _pad: f32 };
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var card: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(card, vec2<u32>(floor(pos.xy)) * u32(u.scale), 0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GpuVertex {
    pos: [f32; 2],
    color: u32,
    uv: [f32; 2],
    mode: u32,
    clut: u32,
    window: u32,
    /// Depth for perspective-correct interpolation (0: none).
    w: f32,
    /// Bilinear filtering: the polygon's texture rectangle (u0, v0, u1, v1).
    limits: u32,
    /// Mods' textures: the page's index + 1 in the atlas's page table (0:
    /// none).
    repl: u32,
}

const FILTER_BILINEAR: u32 = 1 << 28;
const UV_CLAMP: u32 = 1 << 29;
/// A 15-bit texture sampled from the card's pixels (in the scratch texture).
const FROM_CARD: u32 = 1 << 19;
const SET_MASK: u32 = 1 << 30;
/// Drawn into the interface layer.
const UI_LAYER: u32 = 1 << 31;
/// The interface layer's format: channels kept within 0 and 1 by each
/// blend, as the console's are (the HUD's figures subtract their outline
/// from the panel, then add their face over it).
const UI_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Whether 3D polygons' textures are filtered: PE2_TEXTURE_FILTER, else the
/// setting (pe2.toml's [video] texture_filter, "nearest", the default, or
/// "bilinear"; the pause menu's Options). Only 3D polygons are: sprites and
/// the interface's polygons (text, menus) never are.
fn bilinear() -> bool {
    static FORCED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    FORCED
        .get_or_init(|| std::env::var("PE2_TEXTURE_FILTER").ok().map(|v| v.trim() == "bilinear"))
        .unwrap_or_else(|| crate::settings::word(crate::settings::Id::TextureFilter) == "bilinear")
}

/// Whether image transfers (the pre-rendered backgrounds, full-screen
/// pictures) are enlarged smoothly: PE2_BACKGROUND_FILTER, else the setting
/// (pe2.toml's [video] background_filter, "nearest", the default: blocks
/// of whole console pixels, or "bicubic"; the pause menu's Options).
fn smooth_uploads() -> bool {
    static FORCED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    FORCED
        .get_or_init(|| std::env::var("PE2_BACKGROUND_FILTER").ok().map(|v| v.trim() == "bicubic"))
        .unwrap_or_else(|| crate::settings::word(crate::settings::Id::BackgroundFilter) == "bicubic")
}

/// Smaller transfers stay in blocks: bits of interface, not pictures.
const SMOOTH_UPLOAD_MIN: i32 = 64;

const KIND_UPLOAD: u32 = 1 << 26;
/// The atlas key's palette for indexed replacements, less the depth (no
/// palette's hash).
const INDEXED_KEY: u64 = u64::MAX;
const UPLOAD_SMOOTH: u32 = 1 << 28;
const KIND_COPY: u32 = 2 << 26;
const KIND_CLEAR: u32 = 3 << 26;
/// A copy drawn as the game's grey screen negative of what it copies.
const COPY_NEGATIVE: u32 = 1 << 28;

/// Fixed-function blending for the four semi-transparency modes, or none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blend {
    None,
    Average,
    Add,
    Subtract,
    AddQuarter,
}

impl Blend {
    fn index(self) -> usize {
        self as usize
    }

    fn constant(self) -> f64 {
        match self {
            Blend::Average => 0.5,
            Blend::AddQuarter => 0.25,
            _ => 1.0,
        }
    }

    fn state(self) -> Option<wgpu::BlendState> {
        use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
        let color = match self {
            Blend::None => return None,
            Blend::Average => BlendComponent { src_factor: F::Constant, dst_factor: F::Constant, operation: Op::Add },
            Blend::Add => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::Add },
            Blend::Subtract => {
                BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::ReverseSubtract }
            }
            Blend::AddQuarter => BlendComponent { src_factor: F::Constant, dst_factor: F::One, operation: Op::Add },
        };
        Some(wgpu::BlendState { color, alpha: BlendComponent::REPLACE })
    }

    /// In the interface layer, drawn apart from the scene under it: each
    /// pixel holds what the interface does to the scene, `scene * (1 - a) +
    /// rgb` (premultiplied, starting at 0, 0 where nothing is drawn).
    /// Opaque pixels write (colour, 1); averaging halves both what is there
    /// and its alpha's complement; adding leaves the alpha. Over the
    /// interface (alpha 1), the four modes do what the console's do,
    /// channels clamped at each step. Subtracting from a scene with nothing
    /// of the interface over it would need channels below 0: the scene is
    /// darkened instead, by the colour's brightest channel (the fragment's
    /// alpha, added to the layer's).
    fn layer_state(self) -> Option<wgpu::BlendState> {
        use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
        let mut state = self.state()?;
        state.alpha = match self {
            Blend::Average => state.color,
            Blend::Subtract => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::Add },
            _ => BlendComponent { src_factor: F::Zero, dst_factor: F::One, operation: Op::Add },
        };
        Some(state)
    }

    /// The blend for a fade drawn over the interface layer as well as the
    /// scene (a tint): the layer's colour is changed where the layer covers
    /// (weighted by its alpha: the colours are premultiplied), its alpha is
    /// kept, so the scene under it, faded by itself, is not faded twice.
    fn tint_state(self) -> Option<wgpu::BlendState> {
        use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
        let color = match self {
            Blend::Subtract => {
                BlendComponent { src_factor: F::DstAlpha, dst_factor: F::One, operation: Op::ReverseSubtract }
            }
            Blend::Add => BlendComponent { src_factor: F::DstAlpha, dst_factor: F::One, operation: Op::Add },
            _ => return self.layer_state(),
        };
        let alpha = BlendComponent { src_factor: F::Zero, dst_factor: F::One, operation: Op::Add };
        Some(wgpu::BlendState { color, alpha })
    }
}

/// A recorded operation.
#[derive(Clone, Copy)]
enum Op {
    /// Vertices `first..first + count` with one blend mode and scissor.
    /// `ui`: into the interface layer; `tint`: there, as a fade's tint
    /// (Blend::tint_state).
    Draw { blend: Blend, scissor: [u32; 4], first: u32, count: u32, ui: bool, tint: bool },
    /// Copies a rectangle of the target to the same place in the scratch
    /// texture (for a VRAM-to-VRAM copy drawn by the next Draw).
    ToScratch { x: u32, y: u32, w: u32, h: u32 },
    /// Copies a mod's picture (by its screen image's hash) to (x, y).
    Picture { hash: u64, x: u32, y: u32, src_y: u32, height: u32 },
    /// Copies a picture to (x, y) of the scratch texture (for the Draw
    /// after it).
    PictureToScratch { hash: u64, x: u32, y: u32 },
}

/// A native VRAM rectangle, inclusive.
#[derive(Clone, Copy)]
struct Area {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Area {
    const EMPTY: Area = Area { x0: i32::MAX, y0: i32::MAX, x1: i32::MIN, y1: i32::MIN };

    fn new(x: i32, y: i32, w: i32, h: i32) -> Area {
        Area { x0: x, y0: y, x1: x + w - 1, y1: y + h - 1 }
    }

    fn union(self, o: Area) -> Area {
        Area { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    fn hits(self, o: Area) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }

    fn contains(self, o: Area) -> bool {
        self.x0 <= o.x0 && o.x1 <= self.x1 && self.y0 <= o.y0 && o.y1 <= self.y1
    }
}

/// A few rectangles: texture pages and CLUTs lie far apart, and one
/// bounding box of them would cover the framebuffers too.
#[derive(Default)]
struct Areas(Vec<Area>);

impl Areas {
    const MAX: usize = 32;

    fn add(&mut self, a: Area) {
        if a.x0 > a.x1 || a.y0 > a.y1 || self.0.iter().any(|b| b.contains(a)) {
            return;
        }
        self.0.retain(|b| !a.contains(*b));
        if self.0.len() == Self::MAX {
            // Too many: merge everything (correct, if coarse).
            let all = self.0.iter().fold(a, |u, b| u.union(*b));
            self.0.clear();
            self.0.push(all);
        } else {
            self.0.push(a);
        }
    }

    /// Adds `a` to a set that must not claim more than was added (what the
    /// scratch texture holds): when full, it forgets the others instead.
    fn add_exact(&mut self, a: Area) {
        if self.0.len() == Self::MAX {
            self.0.clear();
        }
        self.add(a);
    }

    fn hits(&self, a: Area) -> bool {
        self.0.iter().any(|b| b.hits(a))
    }

    fn covers(&self, a: Area) -> bool {
        self.0.iter().any(|b| b.contains(a))
    }

    fn remove_hits(&mut self, a: Area) {
        self.0.retain(|b| !b.hits(a));
    }

    fn bounds(&self) -> Area {
        self.0.iter().fold(Area::EMPTY, |u, b| u.union(*b))
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

/// 16x16 tiles of the VRAM, one bit each (a row of 64 tiles per word).
#[derive(Clone, Default)]
struct Tiles([u64; VRAM_HEIGHT / 16]);

impl Tiles {
    /// The tiles `a` touches, clipped to the VRAM: rows, and the column
    /// mask.
    fn touched(a: Area) -> Option<(std::ops::RangeInclusive<usize>, u64)> {
        let (x0, y0) = (a.x0.max(0), a.y0.max(0));
        let (x1, y1) = (a.x1.min(VRAM_WIDTH as i32 - 1), a.y1.min(VRAM_HEIGHT as i32 - 1));
        if x0 > x1 || y0 > y1 {
            return None;
        }
        Some(((y0 >> 4) as usize..=(y1 >> 4) as usize, columns(x0 >> 4, x1 >> 4)))
    }

    fn mark(&mut self, a: Area) {
        if let Some((rows, mask)) = Self::touched(a) {
            for r in rows {
                self.0[r] |= mask;
            }
        }
    }

    fn hits(&self, a: Area) -> bool {
        Self::touched(a).is_some_and(|(rows, mask)| rows.into_iter().any(|r| self.0[r] & mask != 0))
    }

    /// The tiles set in the tile rows `a` touches, as one rectangle of
    /// whole tiles (None: none set).
    fn bounds_in_rows(&self, a: Area) -> Option<Area> {
        let (rows, _) = Self::touched(a)?;
        let (r0, r1) = (*rows.start(), *rows.end());
        let mask = self.0[r0..=r1].iter().fold(0u64, |m, r| m | r);
        if mask == 0 {
            return None;
        }
        let (c0, c1) = (mask.trailing_zeros() as i32, 63 - mask.leading_zeros() as i32);
        Some(Area { x0: c0 * 16, y0: r0 as i32 * 16, x1: c1 * 16 + 15, y1: r1 as i32 * 16 + 15 })
    }

    fn get(&self, x: i32, y: i32) -> bool {
        self.0[(y as usize >> 4) % self.0.len()] >> ((x as u32 >> 4) & 63) & 1 != 0
    }

    /// Clears the tiles `a` covers whole.
    fn clear_covered(&mut self, a: Area) {
        let (x0, y0) = ((a.x0.max(0) + 15) >> 4, (a.y0.max(0) + 15) >> 4);
        let (x1, y1) = ((a.x1.min(VRAM_WIDTH as i32 - 1) + 1) >> 4, (a.y1.min(VRAM_HEIGHT as i32 - 1) + 1) >> 4);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let mask = columns(x0, x1 - 1);
        for r in y0 as usize..y1 as usize {
            self.0[r] &= !mask;
        }
    }
}

/// Tile columns `c0..=c1` as a mask.
fn columns(c0: i32, c1: i32) -> u64 {
    let n = (c1 - c0 + 1) as u32;
    if n >= 64 { u64::MAX } else { ((1u64 << n) - 1) << c0 }
}

/// Native VRAM sent to the card: x, y, width, height and the halfwords.
struct VramUpdate {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rows: Vec<u16>,
}

/// Work run on the card in one flush, kept to draw the frame again.
pub struct Chunk {
    // Replacement page indices refer to the atlas at submission time.
    atlas_generation: u64,
    /// The native VRAM the flush sent first.
    vram: Option<VramUpdate>,
    ops: Vec<Op>,
    vertices: Vec<GpuVertex>,
    /// Each vertex's key (Vertex::key; 0: none).
    keys: Vec<u32>,
    uploads: Vec<u16>,
}

/// The positions of a frame's keyed vertices, in this layer's pixels.
pub fn positions(frame: &[Chunk], origin: [f32; 2], out: &mut std::collections::HashMap<u32, [f32; 2]>) {
    out.clear();
    for c in frame {
        for (v, &k) in c.vertices.iter().zip(&c.keys) {
            if k != 0 {
                out.entry(k).or_insert([v.pos[0] - origin[0], v.pos[1] - origin[1]]);
            }
        }
    }
}

pub struct Hw {
    gfx: &'static Gfx,
    reuse_capture: bool,
    pub scale: i32,
    width: u32,
    height: u32,
    pub target: wgpu::Texture,
    scratch: wgpu::Texture,
    vram: wgpu::Texture,
    uniforms: wgpu::Buffer,
    vertex_buffer: Option<wgpu::Buffer>,
    upload_buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<wgpu::RenderPipeline>,
    /// The same, drawing into the interface layer.
    ui_pipelines: Vec<wgpu::RenderPipeline>,
    tint_pipelines: Vec<wgpu::RenderPipeline>,
    /// The packets being drawn are the interface's (layers.rs): they go
    /// into `ui_layer`, a texture the size of the layer created when first
    /// needed, instead of the layer.
    pub ui: bool,
    /// What is drawn into the interface layer is a fade's tint
    /// (Blend::tint_state).
    pub tint: bool,
    pub ui_layer: Option<wgpu::Texture>,
    vertices: Vec<GpuVertex>,
    keys: Vec<u32>,
    uploads: Vec<u16>,
    ops: Vec<Op>,
    /// The flushes of the frame being drawn, when frames are kept.
    frame: Option<Vec<Chunk>>,
    /// Where frames are drawn again (created when first needed).
    pub between: Option<wgpu::Texture>,
    /// The framebuffer the next frame is drawn into, as the last frame left
    /// it (where it is in the layer): what the next frame starts from.
    before: Option<(wgpu::Texture, interp::Region)>,
    /// Mods' pictures at this layer's scale, by screen image hash, with
    /// when each was last used (the least recent go beyond PICTURES_KEPT).
    pictures: std::collections::HashMap<u64, (wgpu::Texture, u64)>,
    pictures_used: u64,
    /// The native VRAM copy as the last frame left it, and the copy frames
    /// are drawn again with (rebuilt from it flush by flush), with its bind
    /// group.
    vram_before: Option<wgpu::Texture>,
    vram_replay: Option<(wgpu::Texture, wgpu::BindGroup)>,
    gpu_pacing: bool,
    last_frame: Option<wgpu::SubmissionIndex>,
    /// Native VRAM written since the last copy sent to the card, and the
    /// native VRAM recorded primitives sample.
    dirty: Areas,
    sampled: Areas,
    /// What only the card drew (see the top of this file), and the areas
    /// the scratch texture holds a copy of the card's pixels of, for
    /// primitives sampling them.
    stale: Tiles,
    hires: Tiles,
    snapped: Areas,
    /// Reading the card back: the downscaling pass and what it draws into.
    down: (wgpu::RenderPipeline, wgpu::BindGroup, wgpu::Texture),
    /// Mods' textures: what primitives draw from, and the replacements on
    /// the card.
    tracker: super::textures::Tracker,
    atlas: super::atlas::Atlas,
}

impl Hw {
    pub fn new(gfx: &'static Gfx, scale: i32) -> Hw {
        crate::mods::backgrounds::preload::init(scale);
        let device = &gfx.device;
        let (width, height) = (VRAM_WIDTH as u32 * scale as u32, VRAM_HEIGHT as u32 * scale as u32);
        let texture = |label, w, h, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureUsages as U;
        let target = texture(
            "hw target",
            width,
            height,
            wgpu::TextureFormat::Rgba8Unorm,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST,
        );
        let scratch =
            texture("hw scratch", width, height, wgpu::TextureFormat::Rgba8Unorm, U::TEXTURE_BINDING | U::COPY_DST);
        let vram = texture(
            "hw vram",
            VRAM_WIDTH as u32,
            VRAM_HEIGHT as u32,
            wgpu::TextureFormat::R16Uint,
            U::TEXTURE_BINDING | U::COPY_DST | U::COPY_SRC,
        );
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hw uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let u: [f32; 4] = [width as f32, height as f32, scale as f32, 0.0];
        gfx.queue.write_buffer(&uniforms, 0, bytes(&u));
        let upload_buffer = Self::make_upload_buffer(device, 1 << 20);

        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::VERTEX,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hw"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    3,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hw"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        super::aya::warm_cast();
        let atlas = super::atlas::Atlas::new(gfx, true);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hw"),
            bind_group_layouts: &[Some(&layout), Some(&atlas.layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x2, 1 => Uint32, 2 => Float32x2, 3 => Uint32, 4 => Uint32, 5 => Uint32, 6 => Float32, 7 => Uint32, 8 => Uint32];
        let blends = [Blend::None, Blend::Average, Blend::Add, Blend::Subtract, Blend::AddQuarter];
        let pipeline = |format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("hw"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<GpuVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = blends.iter().map(|b| pipeline(wgpu::TextureFormat::Rgba8Unorm, b.state())).collect();
        let ui_pipelines = blends.iter().map(|b| pipeline(UI_FORMAT, b.layer_state())).collect();
        let tint_pipelines = blends.iter().map(|b| pipeline(UI_FORMAT, b.tint_state())).collect();
        let bind = Self::make_bind(device, &layout, &uniforms, &vram, &upload_buffer, &scratch);
        let down = Self::make_down(device, &uniforms, &target);
        Hw {
            gfx,
            reuse_capture: std::env::var("PE2_REUSE_CAPTURE").as_deref() != Ok("0"),
            scale,
            width,
            height,
            target,
            scratch,
            vram,
            uniforms,
            vertex_buffer: None,
            upload_buffer,
            bind,
            layout,
            pipelines,
            ui_pipelines,
            tint_pipelines,
            tint: false,
            ui: false,
            ui_layer: None,
            vertices: Vec::new(),
            keys: Vec::new(),
            uploads: Vec::new(),
            ops: Vec::new(),
            frame: None,
            between: None,
            before: None,
            pictures: std::collections::HashMap::new(),
            pictures_used: 0,
            vram_before: None,
            vram_replay: None,
            gpu_pacing: std::env::var("PE2_GPU_PACING").as_deref() != Ok("0"),
            last_frame: None,
            dirty: Areas(vec![Area::new(0, 0, VRAM_WIDTH as i32, VRAM_HEIGHT as i32)]),
            sampled: Areas::default(),
            stale: Tiles::default(),
            hires: Tiles::default(),
            snapped: Areas::default(),
            down,
            tracker: Default::default(),
            atlas,
        }
    }

    /// The pass reading the card back at the console's resolution.
    fn make_down(
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        target: &wgpu::Texture,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroup, wgpu::Texture) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hw down"),
            source: wgpu::ShaderSource::Wgsl(DOWN_SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hw down"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hw down"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&target.create_view(&Default::default())),
                },
            ],
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hw down"),
            size: wgpu::Extent3d { width: VRAM_WIDTH as u32, height: VRAM_HEIGHT as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        (pipeline, bind, texture)
    }

    fn make_upload_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hw uploads"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn make_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniforms: &wgpu::Buffer,
        vram: &wgpu::Texture,
        uploads: &wgpu::Buffer,
        scratch: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        let vram_view = vram.create_view(&Default::default());
        let scratch_view = scratch.create_view(&Default::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hw"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&vram_view) },
                wgpu::BindGroupEntry { binding: 2, resource: uploads.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&scratch_view) },
            ],
        })
    }

    // ---- ordering with the CPU's VRAM -----------------------------------

    /// Before the CPU's VRAM changes `x, y, w, h`: recorded primitives that
    /// sample it must run first.
    pub fn before_cpu_write(&mut self, vram: &Vram, x: i32, y: i32, w: i32, h: i32) {
        if self.sampled.hits(Area::new(x, y, w, h)) {
            self.flush(vram);
        }
    }

    /// After the CPU's VRAM changed `x, y, w, h` (the same is recorded for
    /// the card): it has what the card will draw there.
    pub fn after_cpu_write(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let a = Area::new(x, y, w, h);
        self.dirty.add(a);
        self.stale.clear_covered(a);
        self.hires.clear_covered(a);
        self.snapped.remove_hits(a);
        self.tracker.write(x, y, w, h);
    }

    /// A primitive recorded for the card changes `x, y, w, h`, which the
    /// CPU's VRAM does not get.
    pub fn drew(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let a = Area::new(x, y, w, h);
        self.stale.mark(a);
        self.hires.mark(a);
        self.snapped.remove_hits(a);
        self.tracker.write(x, y, w, h);
    }

    /// A VRAM-to-VRAM copy (after `after_cpu_write` of its destination):
    /// what only the card had in the source, it has in the destination.
    pub fn copied(&mut self, sx: i32, sy: i32, dx: i32, dy: i32, w: i32, h: i32) {
        let (from, to) = (Area::new(sx, sy, w, h), Area::new(dx, dy, w, h));
        if self.stale.hits(from) {
            self.stale.mark(to);
        }
        if self.hires.hits(from) {
            self.hires.mark(to);
        }
    }

    /// MoveImage normally makes a texture ineligible. Only recheck the two
    /// Brahman orb replacements and Eve's recovery, after copied() marks
    /// GPU-only sources. The recovery copy also touches an unrelated column.
    #[allow(clippy::too_many_arguments)]
    pub fn refresh_actor_strips(&mut self, vram: &Vram, sx: i32, sy: i32, dx: i32, dy: i32, w: i32, h: i32) {
        match (sx, sy, dx, dy, w, h) {
            (640, 256, 448, 256, 64, 256) | (704, 256, 576, 256, 64, 256) | (448, 128, 384, 384, 128, 128) => {}
            _ => return,
        }
        let page = Area::new(dx, 256, 64, 256);
        if !self.stale.hits(page) && !self.hires.hits(page) {
            self.tracker.record_boss_repaint(vram, dx);
        }
    }

    /// The card shows `x, y, w, h` finer than the CPU's VRAM has it (a
    /// mod's picture, a screen kept at this resolution), though the CPU's
    /// VRAM has the game's own pixels.
    fn finer(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.hires.mark(Area::new(x, y, w, h));
    }

    /// Gives the CPU's VRAM the card's pixels in `x, y, w, h` where only
    /// the card has them (one per `scale` x `scale` block): the game reads
    /// them, or uses them as indexed texels or palettes.
    pub fn sync(&mut self, vram: &mut Vram, x: i32, y: i32, w: i32, h: i32) {
        let a =
            Area::new(x.max(0), y.max(0), w.min(VRAM_WIDTH as i32 - x.max(0)), h.min(VRAM_HEIGHT as i32 - y.max(0)));
        if a.x1 < a.x0 || a.y1 < a.y0 || !self.stale.hits(a) {
            return;
        }
        // Everything only the card has in these rows, at once: the game
        // reads a picture back in narrow strips (a screen effect reads 20 a
        // frame), and each read waits for the card.
        let Some(a) = self.stale.bounds_in_rows(a) else { return };
        self.flush(vram);
        let Some(pixels) = self.read_down(a) else { return };
        let w = (a.x1 - a.x0 + 1) as usize;
        for (i, &px) in pixels.iter().enumerate() {
            let (px_x, px_y) = (a.x0 + (i % w) as i32, a.y0 + (i / w) as i32);
            if self.stale.get(px_x, px_y) {
                vram.set(px_x, px_y, px);
            }
        }
        SYNCED.fetch_add(pixels.len() as u64, Ordering::Relaxed);
        self.stale.clear_covered(a);
        self.dirty.add(a);
        self.tracker.write(a.x0, a.y0, a.x1 - a.x0 + 1, a.y1 - a.y0 + 1);
    }

    /// The card's pixels in `a`, at the console's resolution (waits for
    /// the card).
    fn read_down(&self, a: Area) -> Option<Vec<u16>> {
        let gfx = self.gfx;
        let (x, y, w, h) = (a.x0 as u32, a.y0 as u32, (a.x1 - a.x0 + 1) as u32, (a.y1 - a.y0 + 1) as u32);
        let (pipeline, bind, texture) = &self.down;
        let row = (w * 4).next_multiple_of(256);
        let buffer = gfx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hw read back"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gfx.device.create_command_encoder(&Default::default());
        {
            let view = texture.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hw down"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.set_scissor_rect(x, y, w, h);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            origin_at(texture, x, y),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        gfx.queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |_| {});
        gfx.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).ok()?;
        let data = buffer.get_mapped_range(..).ok()?;
        let mut out = Vec::with_capacity((w * h) as usize);
        for line in data.chunks(row as usize).take(h as usize) {
            out.extend(line[..w as usize * 4].as_chunks::<4>().0.iter().map(|p| {
                let c = |v: u8| u16::from(v >> 3);
                c(p[0]) | (c(p[1]) << 5) | (c(p[2]) << 10) | if p[3] >= 128 { 0x8000 } else { 0 }
            }));
        }
        Some(out)
    }

    /// The mods' textures a textured primitive with texel rectangle `uv`
    /// draws instead of its sheets, as its vertices' `repl` (0: none).
    fn replacement(&mut self, vram: &Vram, st: &DrawState, sh: &Shading, uv: (i32, i32, i32, i32)) -> u32 {
        if !sh.textured || !(crate::mods::wants_textures() || crate::mods::capfont::active()) {
            return 0;
        }
        let Some(f) = self.tracker.find(vram, st, sh, uv) else { return 0 };
        // An insertion can flush and recycle slots while we assemble a multi-column
        // page. Rebuild all columns once against the fresh atlas in that case.
        for _ in 0..2 {
            let generation = self.atlas.generation;
            let page = self.replacement_parts(vram, &f);
            if generation == self.atlas.generation {
                return page;
            }
        }
        0
    }

    fn replacement_parts(&mut self, vram: &Vram, f: &textures::Found) -> u32 {
        // The catalog its sheets were found in (a fuller one may have come since).
        let catalog = crate::mods::sheets::catalog().filter(|(g, _)| *g == f.generation).map(|(_, c)| c);
        let per = [4, 2, 1][f.depth as usize];
        let mut page = [0u32; 8];
        for part in &f.parts {
            if part.sheet & textures::HOSTED != 0 {
                if let Some(i) = self.hosted(vram, part.sheet & !textures::HOSTED, f.depth) {
                    page[part.column] = i;
                    page[4 + part.column] = part.top as u32;
                }
                continue;
            }
            let Some(sheet) = catalog.as_ref().and_then(|c| c.sheets.get(part.sheet as usize)) else { continue };
            let (width, height) = (64 * per, sheet.rows.len() as i32);
            // An indexed replacement of the sheet (whatever its palette),
            // else this palette's picture of it, else the one for any.
            let mut texture = self.indexed(vram, sheet.hash, f.depth, (width as u32, height as u32));
            for key in [(sheet.hash, f.palette), (sheet.hash, 0)] {
                if texture.is_some() {
                    break;
                }
                let original=key;
                let key=crate::mods::variant(original);
                let Some(picture) = crate::mods::texture(key) else { continue };
                // Exported at the wrong texel depth, a sheet has half/twice
                // the correct width. Do not stretch it onto this primitive.
                if !crate::mods::texture_dimensions_match(picture.width, picture.height, width, height) {
                    static WARNED: std::sync::Mutex<Option<std::collections::HashSet<crate::mods::TextureKey>>> =
                        std::sync::Mutex::new(None);
                    if WARNED.lock().unwrap().get_or_insert_with(Default::default).insert(key) {
                        eprintln!(
                            "pe2: mods: ignored texture {}: {}x{} does not match {}x{} sheet ({}-bit); check extraction depth",
                            crate::mods::texture_name(key),
                            picture.width,
                            picture.height,
                            width,
                            height,
                            [4, 8, 15][f.depth as usize]
                        );
                    }
                    continue;
                }
                if let Some(i) = self.atlas.index(key) {
                    texture = Some(i);
                    break;
                }
                if key!=original || matches!(key.0,0x0044fab58cb6be7a|0x1d103d57376aa1e5|0xcf85140e81f0cecb){
                    eprintln!("pe2: asset4: uploading {} as {}",crate::mods::texture_name(original),crate::mods::texture_name(key));
                }
                texture = match self.atlas.add(key, &picture, width, height) {
                    Some(i) => Some(i),
                    None => {
                        // Full: what was recorded runs with the textures it
                        // uses, then the atlas starts over.
                        self.flush(vram);
                        self.atlas.clear();
                        self.atlas.add(key, &picture, width, height)
                    }
                };
                break;
            }
            if let Some(i) = texture {
                page[part.column] = i;
                page[4 + part.column] = part.top as u32;
            }
        }
        if page[..4].iter().all(|&i| i == 0) {
            return 0;
        }
        self.atlas.page(page).unwrap_or(0)
    }

    /// The atlas entry (index + 1) of the indexed replacement of `sheet`, if
    /// a mod has one that fits how the game draws it: at `depth` (0: 4
    /// bits, 1: 8), `native` texels.
    fn indexed(&mut self, vram: &Vram, sheet: u64, depth: u32, native: (u32, u32)) -> Option<u32> {
        if depth > 1 {
            return None;
        }
        let (replacement, from_mod) = crate::mods::indexed_texture(sheet, depth)?;
        if replacement.depth != depth || replacement.native != native {
            static WARNED: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);
            if WARNED.lock().unwrap().get_or_insert_with(Default::default).insert(sheet) {
                eprintln!(
                    "pe2: mods: ignored indexed texture {sheet:016x}: {}-bit {}x{}, but the game draws it {}-bit {}x{}",
                    [4, 8][replacement.depth as usize],
                    replacement.native.0,
                    replacement.native.1,
                    [4, 8][depth as usize],
                    native.0,
                    native.1
                );
            }
            return None;
        }
        self.atlas_indexed(vram, &replacement, !from_mod)
    }

    /// The atlas entry (index + 1) of hosted texture `id` (textures.rs
    /// `host`), drawn at `depth` (only 4 bits are hosted).
    fn hosted(&mut self, vram: &Vram, id: u32, depth: u32) -> Option<u32> {
        let replacement = textures::hosted(id)?;
        if depth != replacement.depth {
            return None;
        }
        self.atlas_indexed(vram, &replacement, false)
    }

    /// The atlas entry (index + 1) of `replacement`, added if not there yet;
    /// `built_in` when redrawn from the built-in fonts (a mod's replacement
    /// of the same sheet, loaded later, has a key of its own and wins).
    fn atlas_indexed(
        &mut self,
        vram: &Vram,
        replacement: &crate::mods::indexed::Indexed,
        built_in: bool,
    ) -> Option<u32> {
        // Its own key: one replacement serves every palette.
        let key = (replacement.sheet, INDEXED_KEY - u64::from(replacement.depth) - if built_in { 2 } else { 0 });
        if let Some(i) = self.atlas.index(key) {
            return Some(i);
        }
        match self.atlas.add_indexed(key, replacement) {
            Some(i) => Some(i),
            None => {
                // Full: what was recorded runs with the textures it uses,
                // then the atlas starts over.
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add_indexed(key, replacement)
            }
        }
    }

    /// A textured primitive samples `page` and `clut`: they must be
    /// current. True when its 15-bit texels are the card's own pixels. `uv`:
    /// the texel rectangle it reads (u0, v0, u1, v1, inclusive), if known.
    fn sample(&mut self, vram: &mut Vram, st: &DrawState, sh: &Shading, uv: Option<(i32, i32, i32, i32)>) -> bool {
        let page_w = match st.tex_depth {
            0 => 64,
            1 => 128,
            _ => 256,
        };
        let page = Area::new(st.tex_x, st.tex_y, page_w, 256);
        let clut_w = if st.tex_depth == 0 { 16 } else { 256 };
        let clut = Area::new(sh.clut_x, sh.clut_y, clut_w, 1);
        if st.tex_depth < 2 {
            self.sync(vram, st.tex_x, st.tex_y, page_w, 256);
            self.sync(vram, sh.clut_x, sh.clut_y, clut_w, 1);
        }
        if self.dirty.hits(page) || (st.tex_depth < 2 && self.dirty.hits(clut)) {
            self.flush(vram);
        }
        self.sampled.add(page);
        if st.tex_depth < 2 {
            self.sampled.add(clut);
            return false;
        }
        // What it reads: its own texel rectangle, unless a texture window
        // folds its coordinates (then the whole page).
        let read = match uv {
            Some((u0, v0, u1, v1)) if st.win_mask_x == 0 && st.win_mask_y == 0 => {
                let (u0, v0) = (u0.clamp(0, 255), v0.clamp(0, 255));
                let (u1, v1) = (u1.clamp(u0, 255), v1.clamp(v0, 255));
                Area::new(st.tex_x + u0, st.tex_y + v0, u1 - u0 + 1, v1 - v0 + 1)
            }
            _ => page,
        };
        if !self.hires.hits(read) {
            return false;
        }
        // The card's pixels as they are now, for this primitive: only what
        // it reads (a screen effect draws hundreds of strips a frame, each
        // reading the screen where the one before drew).
        if !self.snapped.covers(read) {
            let s = self.scale;
            // frame_capture.inc.c draws the scene into a fixed 320x240 off-screen
            // image. The Golem's environment polygons sample overlapping pages
            // of that image. Snapshot it once, keeping the actual texel bounds
            // for the hires decision above. Any write invalidates it via snapped.
            // Never enlarge a read across run()'s replay source boundary.
            let capture = Area::new(448, 256, 320, 240);
            let read = if self.reuse_capture
                && matches!(st.tex_x, 448 | 576) && st.tex_y == 256
                && st.area_x2 < capture.x0 && capture.contains(read)
                && self.before.as_ref().is_none_or(|(_, (x, _, w, _))| x + w <= (capture.x0 * s) as u32)
            {
                CAPTURE_SNAPSHOTS.fetch_add(1, Ordering::Relaxed);
                capture
            } else {
                read
            };
            let (x0, y0) = ((read.x0 * s).min(self.width as i32), (read.y0 * s).min(self.height as i32));
            let (x1, y1) = (((read.x1 + 1) * s).min(self.width as i32), ((read.y1 + 1) * s).min(self.height as i32));
            if x1 > x0 && y1 > y0 {
                self.ops.push(Op::ToScratch { x: x0 as u32, y: y0 as u32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 });
            }
            self.snapped.add_exact(read);
        }
        true
    }

    // ---- recording ----------------------------------------------------------

    /// Recorded work beyond this runs at once (the card's buffers have
    /// size limits, and nothing is gained by waiting).
    const PENDING_LIMIT: usize = 8 << 20;

    fn too_much(&self) -> bool {
        self.uploads.len() * 2 + self.vertices.len() * std::mem::size_of::<GpuVertex>() > Self::PENDING_LIMIT
    }

    /// Records vertices drawn with one blend mode and scissor; `keys`, when
    /// not empty, has each vertex's key.
    fn push_draw(&mut self, blend: Blend, scissor: [u32; 4], verts: &[GpuVertex], keys: &[u32]) {
        let first = self.vertices.len() as u32;
        let ui = self.ui;
        let tint = ui && self.tint;
        if ui {
            if self.ui_layer.is_none() {
                self.ui_layer = Some(self.make_ui_layer());
            }
            // The layer has no mask bit: bit 30 says subtracting instead.
            let sub = if blend == Blend::Subtract { SET_MASK } else { 0 };
            self.vertices.extend(verts.iter().map(|v| GpuVertex { mode: (v.mode & !SET_MASK) | UI_LAYER | sub, ..*v }));
        } else {
            self.vertices.extend_from_slice(verts);
        }
        if keys.len() == verts.len() {
            self.keys.extend_from_slice(keys);
        } else {
            self.keys.resize(self.vertices.len(), 0);
        }
        if let Some(Op::Draw { blend: b, scissor: s, count, ui: u, tint: t, .. }) = self.ops.last_mut()
            && *b == blend
            && *s == scissor
            && *u == ui
            && *t == tint
        {
            *count += verts.len() as u32;
            return;
        }
        self.ops.push(Op::Draw { blend, scissor, first, count: verts.len() as u32, ui, tint });
    }

    /// Clears a framebuffer (console pixels) of the interface layer, in
    /// order with what is drawn: the game is about to draw a frame there.
    pub fn clear_ui(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if self.ui_layer.is_none() {
            return;
        }
        let s = self.scale as f32;
        let template = GpuVertex { mode: KIND_CLEAR, ..Default::default() };
        let (x0, y0, x1, y1) = (x as f32 * s, y as f32 * s, (x + w) as f32 * s, (y + h) as f32 * s);
        let verts = Self::quad(x0, y0, x1, y1, [0.0; 2], [0.0; 2], template);
        let ui = std::mem::replace(&mut self.ui, true);
        self.push_draw(Blend::None, self.full(), &verts, &[]);
        self.ui = ui;
    }

    /// The interface layer: a texture the size of the layer, the place
    /// each packet of the interface would be drawn in the VRAM.
    fn make_ui_layer(&self) -> wgpu::Texture {
        use wgpu::TextureUsages as U;
        self.gfx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hw interface"),
            size: self.target.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: UI_FORMAT,
            usage: U::RENDER_ATTACHMENT | U::COPY_SRC | U::COPY_DST,
            view_formats: &[],
        })
    }

    fn full(&self) -> [u32; 4] {
        [0, 0, self.width, self.height]
    }

    /// The drawing area as a scissor rectangle.
    fn scissor(&self, st: &DrawState) -> [u32; 4] {
        let s = self.scale;
        let x0 = (st.area_x1 * s).clamp(0, self.width as i32);
        let y0 = (st.area_y1 * s).clamp(0, self.height as i32);
        let x1 = ((st.area_x2 + 1) * s).clamp(x0, self.width as i32);
        let y1 = ((st.area_y2 + 1) * s).clamp(y0, self.height as i32);
        [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32]
    }

    /// A rectangle in this layer's pixels as two triangles; `uv` at its
    /// top-left and bottom-right corners.
    fn quad(x0: f32, y0: f32, x1: f32, y1: f32, u0: [f32; 2], u1: [f32; 2], template: GpuVertex) -> [GpuVertex; 6] {
        let v = |x, y, u, v| GpuVertex { pos: [x, y], uv: [u, v], ..template };
        let (a, b, c, d) =
            (v(x0, y0, u0[0], u0[1]), v(x1, y0, u1[0], u0[1]), v(x0, y1, u0[0], u1[1]), v(x1, y1, u1[0], u1[1]));
        [a, b, c, b, d, c]
    }

    /// The vertex fields a primitive's shading selects.
    fn template(&self, st: &DrawState, sh: &Shading, pass: u32) -> GpuVertex {
        let mut mode = 0;
        if sh.textured {
            mode = (st.tex_x as u32 & 1023)
                | ((st.tex_y as u32 & 511) << 10)
                | ((st.tex_depth & 3) << 20)
                | (1 << 22)
                | (u32::from(sh.raw_texture) << 23)
                | (pass << 24);
        }
        if st.set_mask {
            mode |= SET_MASK;
        }
        GpuVertex {
            mode,
            clut: (sh.clut_x as u32 & 1023) | ((sh.clut_y as u32 & 511) << 10),
            window: (st.win_mask_x as u32 & 31)
                | ((st.win_mask_y as u32 & 31) << 5)
                | ((st.win_off_x as u32 & 31) << 10)
                | ((st.win_off_y as u32 & 31) << 15),
            ..Default::default()
        }
    }

    fn semi_blend(st: &DrawState) -> Blend {
        match st.semi_mode {
            0 => Blend::Average,
            1 => Blend::Add,
            2 => Blend::Subtract,
            _ => Blend::AddQuarter,
        }
    }

    /// Records a shaded primitive: textured semi-transparent ones in two
    /// passes, since only texels with bit 15 set are blended.
    fn shaded(
        &mut self,
        vram: &mut Vram,
        st: &DrawState,
        sh: &Shading,
        uv: Option<(i32, i32, i32, i32)>,
        keys: &[u32],
        make: impl Fn(GpuVertex) -> Vec<GpuVertex>,
    ) {
        if self.too_much() {
            self.flush(vram);
        }
        let from_card = sh.textured && self.sample(vram, st, sh, uv);
        let template = |pass| {
            let t = self.template(st, sh, pass);
            GpuVertex { mode: t.mode | if from_card { FROM_CARD } else { 0 }, ..t }
        };
        let (t0, t1, t2) = (template(0), template(1), template(2));
        let scissor = self.scissor(st);
        if !sh.semi_transparent {
            let verts = make(t0);
            self.push_draw(Blend::None, scissor, &verts, keys);
        } else if !sh.textured {
            let verts = make(t0);
            self.push_draw(Self::semi_blend(st), scissor, &verts, keys);
        } else {
            let opaque = make(t1);
            self.push_draw(Blend::None, scissor, &opaque, keys);
            let blended = make(t2);
            self.push_draw(Self::semi_blend(st), scissor, &blended, keys);
        }
    }

    pub(super) fn triangle(
        &mut self,
        vram: &mut Vram,
        st: &DrawState,
        sh: &Shading,
        v: [NativeVertex; 3],
        precise_uv: Option<[[f32; 2]; 3]>,
        material: Option<Material>,
    ) {
        // The GPU skips polygons larger than 1023x511.
        let (min_x, max_x) = (v[0].x.min(v[1].x).min(v[2].x), v[0].x.max(v[1].x).max(v[2].x));
        let (min_y, max_y) = (v[0].y.min(v[1].y).min(v[2].y), v[0].y.max(v[1].y).max(v[2].y));
        if max_x - min_x > 1023 || max_y - min_y > 511 {
            return;
        }
        let s = self.scale as f32;
        let gouraud = sh.gouraud;
        // Texels are kept inside the polygon's own rectangle (see
        // Shading::uv_limits), and filtered when asked: 3D polygons only,
        // known by the projection's exact positions or depths. The
        // interface's (a menu bar's middle, a window's frame) stay sharp,
        // as sprites do: filtered, their one-texel edges blur.
        // Keep tracking uploads even while F6 is off, so toggling in a room
        // can restore the exact live sheet without a scene reload.
        let can_be_actor = material.is_none();
        let material = match material {
            Some(Material::Weapon(id)) if st.win_mask_x == 0 && st.win_mask_y == 0 => {
                // Check before atlas lookup even on cache hits. Bring any
                // GPU-only edits into the CPU copy before hashing the page.
                self.sync(vram, 448, 0, 64, 64);
                self.sync(vram, 0, 243, 16, 1);
                Some(if self.stale.hits(Area::new(448, 0, 64, 64)) || self.stale.hits(Area::new(0, 243, 16, 1)) {
                    Material::NativeDetail
                } else {
                    super::aya::weapons::resolve(id, self.tracker.weapon_key(vram))
                })
            }
            Some(Material::Weapon(_)) => Some(Material::NativeDetail),
            other => other,
        };
        let material = material.or_else(|| {
            if !super::aya::enabled() { return None; }
            self.tracker.actor_sheet(vram, st, sh, || {
                let page = Area::new(st.tex_x, st.tex_y, 64, 256);
                let palette = Area::new(sh.clut_x, sh.clut_y, 256, 1);
                !self.stale.hits(page) && !self.stale.hits(palette)
                    && !self.hires.hits(page) && !self.hires.hits(palette)
            }).map(super::aya::npc)
        });
        let projected = v.iter().any(|q| q.exact.is_some() || q.w > 0.0);
        let (filter, limits) = match sh.uv_limits {
            Some((u0, v0, u1, v1)) if sh.textured => {
                let byte = |n: i32| n.clamp(0, 255) as u32;
                let flags = UV_CLAMP | if (bilinear() && projected) || matches!(material, Some(Material::NativeDetail)) { FILTER_BILINEAR } else { 0 };
                (flags, byte(u0) | (byte(v0) << 8) | (byte(u1) << 16) | (byte(v1) << 24))
            }
            _ => (0, 0),
        };
        // glowDrawFlareClipped: page 0x2b, CLUT 0x4380..2, 40x40 cells.
        let lamp = if sh.textured && sh.semi_transparent && !sh.raw_texture && !gouraud
            && (st.tex_x,st.tex_y,st.tex_depth,st.semi_mode)==(704,0,0,1)
            && sh.clut_y==270 && matches!((sh.clut_x,sh.uv_limits),
                (0,Some((0,0,38,38))) | (16,Some((40,0,78,38))) | (32,Some((80,0,118,38)))) {
            crate::lighting::intensity(min_x,min_y)
        } else {None};
        let keys = v.map(|q| q.key);
        let custom_page = material.and_then(|sheet| {
            let (key,w,h) = match sheet {
                Material::Aya(i) => ((0x4159415f48445f00 | u64::from(i), 0),128,256),
                Material::Npc(i) => ((0x4e50435f48440000 | u64::from(i), 0),128,256),
                Material::Rifle(_) => (super::aya::m4::TEXTURE_KEY,256,64),
                Material::Weapon(i) => (super::aya::weapons::atlas_key(i),256,64),
                Material::NativeDetail => return None,
            };
            let index = match self.atlas.index(key) {
                Some(i) => i,
                None => {
                    let pic = sheet.picture()?;
                    let i = self.atlas.add(key, pic, w, h).or_else(|| {
                        self.flush(vram);
                        self.atlas.clear();
                        self.atlas.add(key, pic, w, h)
                    })?;
                    eprintln!("[aya] uploaded {sheet:?} {}x{}",pic.width,pic.height);
                    i
                }
            };
            self.atlas.page([index,0,0,0,st.tex_y as u32,0,0,0])
        });
        let menu = if material.is_none() && interface::demo(st, sh, (max_x - min_x, max_y - min_y)) {
            self.interface_page(vram, interface::Art::Demo)
        } else if material.is_none() && !projected && self.scale > 1 && super::aya::enabled() {
            interface::panel(st,sh,(max_x-min_x,max_y-min_y)).and_then(|art| self.interface_page(vram,art))
                .or_else(|| self.energy_panel(vram,st,sh,(max_x-min_x,max_y-min_y)))
                .or_else(|| self.keyitem_page(vram,st,sh))
        } else { None };
        let mut repl = custom_page.or(menu).unwrap_or_else(|| match sh.uv_limits {
            Some(uv) => self.replacement(vram, st, sh, uv),
            None => 0,
        });
        let flags = match material {
            Some(m) if custom_page.is_some() => m.flag(),
            // The NPC lookup only runs when there was no player or weapon
            // material. Bit 24 is free on this non-rifle path.
            Some(Material::NativeDetail) if repl == 0 && can_be_actor => Material::NativeDetail.flag() | (1 << 24),
            Some(Material::NativeDetail) if repl == 0 => Material::NativeDetail.flag(),
            None if repl == 0 && self.scale > 1 && super::aya::enabled()
                && map_draw(st, sh, (v[0].r, v[0].g, v[0].b), (max_x-min_x, max_y-min_y)) => {
                repl = self.plan_page(vram, false).unwrap_or(0);
                1 << 23
            }
            _ if lamp.is_some() => 1<<31,
            None if repl == 0 && self.scale > 1 && super::aya::enabled()
                && sh.semi_transparent && (265..=269).contains(&sh.clut_y)
                && !self.stale.hits(Area::new(sh.clut_x, sh.clut_y, 16, 1))
                && self.tracker.battle_effect(vram, st, sh) => 1 << 19,
            _ => 0,
        };
        self.shaded(vram, st, sh, sh.uv_limits, &keys, |t| {
            v.iter().enumerate()
                .map(|(corner,q)| {
                    let c = if gouraud { q } else { &v[0] };
                    let (x, y) = q.exact.unwrap_or((q.x as f32, q.y as f32));
                    GpuVertex {
                        pos: [x * s, y * s],
                        clut: t.clut | flags,
                        color: lamp.map_or_else(||rgb(c.r,c.g,c.b),|a|rgb(a,a,a)),
                        uv: precise_uv.map_or([q.u as f32, q.v as f32], |coords| coords[corner]),
                        w: if v.iter().all(|p| p.w > 0.0) { q.w } else { 0.0 },
                        mode: t.mode | filter,
                        limits,
                        repl,
                        ..t
                    }
                })
                .collect()
        });
    }

    fn square_page(&mut self, vram: &Vram) -> Option<u32> {
        let key = (0x5351_5541_5245_4844, 0);
        let index = if let Some(i) = self.atlas.index(key) {
            i
        } else {
            static ART: std::sync::OnceLock<Option<crate::mods::Picture>> = std::sync::OnceLock::new();
            let pic = ART.get_or_init(|| {
                let path = crate::mods::installed().into_iter().filter(|m| m.enabled)
                    .map(|m| m.dir.join("panoramas/square.png")).find(|p| crate::pack_store::is_file(p))?;
                let pic = crate::mods::read_png(&path, false).ok()?;
                (pic.width >= 640 && pic.width <= 4096 && pic.height * 8 == pic.width * 3).then_some(pic)
            }).as_ref()?;
            let i = self.atlas.add(key, pic, 640, 240).or_else(|| {
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add(key, pic, 640, 240)
            })?;
            eprintln!("[square] loaded panorama {}x{}", pic.width, pic.height);
            i
        };
        self.atlas.page([index, index, 0, 0, 0, 0, 0, 0])
    }

    /// A sprite: each texel covers `scale` x `scale` pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn rectangle(
        &mut self,
        vram: &mut Vram,
        st: &DrawState,
        sh: &Shading,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: (i32, i32, i32),
        u: i32,
        v: i32,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let s = self.scale as f32;
        // Texel coordinates at the corners: with a flip, counting down from
        // just below the next texel keeps whole texels per native pixel.
        const EDGE: f32 = 1.0 / 4096.0;
        let (u0, u1) = if st.rect_flip_x {
            (u as f32 + 1.0 - EDGE, (u - w) as f32 + 1.0 - EDGE)
        } else {
            (u as f32, (u + w) as f32)
        };
        let (v0, v1) = if st.rect_flip_y {
            (v as f32 + 1.0 - EDGE, (v - h) as f32 + 1.0 - EDGE)
        } else {
            (v as f32, (v + h) as f32)
        };
        let (x0, y0, x1, y1) = (x as f32 * s, y as f32 * s, (x + w) as f32 * s, (y + h) as f32 * s);
        // The quad's far edges sit on pixel boundaries: pull them in by a
        // half pixel so the last row and column are covered exactly once.
        let c = rgb(color.0, color.1, color.2);
        let uv = (
            if st.rect_flip_x { u - w + 1 } else { u },
            if st.rect_flip_y { v - h + 1 } else { v },
            if st.rect_flip_x { u } else { u + w - 1 },
            if st.rect_flip_y { v } else { v + h - 1 },
        );
        // Only the three unmodulated strips with the captured Square palette.
        let panorama = self.scale > 1 && (u, v, h) == (0, 0, 240)
            && matches!((st.tex_x, w), (448 | 576, 256) | (704, 128))
            && (st.tex_y, st.tex_depth, sh.clut_x, sh.clut_y) == (256, 1, 0, 255)
            && sh.textured && sh.raw_texture && !sh.semi_transparent && !st.tex_disable
            && !st.rect_flip_x && !st.rect_flip_y && (st.win_mask_x, st.win_mask_y) == (0, 0)
            && vram.pixels[255*1024..255*1024+6] == [0x0009, 0x1468, 0x398e, 0x6f5b, 0x41cf, 0x5233]
            && crate::mods::enabled();
        let label = if self.scale > 1 && super::aya::enabled() {
            if interface::label(st,sh,(u,v,w,h)) {
                self.interface_page(vram,interface::Art::Labels)
            } else {
                self.energy_label(vram,st,sh,(u,v,w,h))
            }
        } else { None };
        let mut repl = if panorama {
            self.square_page(vram).unwrap_or(0)
        } else {
            label.unwrap_or_else(|| self.replacement(vram, st, sh, uv))
        };
        if repl == 0 && self.scale > 1 && super::aya::enabled()
            && plans::marker(st, sh, (u, v, w, h))
        {
            repl = self.plan_page(vram, true).unwrap_or(0);
        }
        self.shaded(vram, st, sh, Some(uv), &[], |mut t| {
            if panorama {
                t.clut |= 0x0100_0000;
            }
            Self::quad(x0, y0, x1 - 0.0, y1 - 0.0, [u0, v0], [u1, v1], GpuVertex { color: c, repl, ..t })
                .iter()
                .map(|q| GpuVertex { pos: [q.pos[0] - 0.5, q.pos[1] - 0.5], ..*q })
                .collect()
        });
    }

    /// A line: the console's pixels, each a `scale` x `scale` block.
    pub fn line(&mut self, vram: &mut Vram, st: &DrawState, sh: &Shading, a: NativeVertex, b: NativeVertex) {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        if dx.abs() > 1023 || dy.abs() > 511 {
            return;
        }
        let steps = dx.abs().max(dy.abs());
        let s = self.scale as f32;
        let gouraud = sh.gouraud;
        self.shaded(vram, st, sh, None, &[], |t| {
            let mut out = Vec::with_capacity(6 * (steps as usize + 1));
            for i in 0..=steps {
                let lerp = |p: i32, q: i32| if steps == 0 { p } else { p + (q - p) * i / steps };
                let (x, y) = (lerp(a.x, b.x) as f32 * s, lerp(a.y, b.y) as f32 * s);
                let c = if gouraud { rgb(lerp(a.r, b.r), lerp(a.g, b.g), lerp(a.b, b.b)) } else { rgb(a.r, a.g, a.b) };
                for q in Self::quad(
                    x - 0.5,
                    y - 0.5,
                    x + s - 0.5,
                    y + s - 0.5,
                    [0.0; 2],
                    [0.0; 2],
                    GpuVertex { color: c, ..t },
                ) {
                    out.push(q);
                }
            }
            out
        });
    }

    /// GP0(02h) fill, with the native command's coordinate rounding.
    pub fn fill_command(&mut self, x: i32, y: i32, w: i32, h: i32, rgb24: u32) {
        let w = ((w & 0x3FF) + 0xF) & !0xF;
        self.fill(x & 0x3F0, y & 0x1FF, w, h & 0x1FF, rgb24);
    }

    /// A rectangle of native pixels set to one colour (ClearImage).
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, rgb24: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let s = self.scale as f32;
        let c = rgb((rgb24 & 0xFF) as i32, ((rgb24 >> 8) & 0xFF) as i32, ((rgb24 >> 16) & 0xFF) as i32);
        let verts = Self::quad(
            x as f32 * s - 0.5,
            y as f32 * s - 0.5,
            (x + w) as f32 * s - 0.5,
            (y + h) as f32 * s - 0.5,
            [0.0; 2],
            [0.0; 2],
            GpuVertex { color: c, ..Default::default() },
        );
        let full = self.full();
        self.push_draw(Blend::None, full, &verts, &[]);
    }

    /// An image transfer of `w` x `h` native pixels (the native VRAM
    /// already has them: `vram` is only for flushing early).
    pub fn upload_rect(&mut self, vram: &Vram, x: i32, y: i32, w: i32, h: i32, pixels: &[u16]) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.tracker.upload(x, y, w, h, pixels);
        if self.too_much() {
            self.flush(vram);
        }
        let n = (w * h) as usize;
        let first = self.uploads.len() as u32;
        self.uploads.extend_from_slice(&pixels[..n.min(pixels.len())]);
        self.uploads.resize(first as usize + n, 0);
        let s = self.scale as f32;
        let smooth = smooth_uploads() && w >= SMOOTH_UPLOAD_MIN && h >= SMOOTH_UPLOAD_MIN;
        let template = GpuVertex {
            mode: KIND_UPLOAD | if smooth { UPLOAD_SMOOTH } else { 0 },
            clut: first,
            window: w as u32,
            limits: h as u32,
            ..Default::default()
        };
        let verts = Self::quad(
            x as f32 * s - 0.5,
            y as f32 * s - 0.5,
            (x + w) as f32 * s - 0.5,
            (y + h) as f32 * s - 0.5,
            [0.0, 0.0],
            [w as f32, h as f32],
            template,
        );
        let full = self.full();
        self.push_draw(Blend::None, full, &verts, &[]);
    }

    /// A screen image (`w` x `h` native pixels at x, y) shown as a mod's
    /// `picture` instead, enlarged or reduced to this layer's scale (the
    /// native VRAM has the game's own: `vram` is only for flushing early).
    #[allow(clippy::too_many_arguments)]
    pub fn upload_picture(
        &mut self,
        vram: &Vram,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        hash: u64,
        picture: &crate::mods::Picture,
    ) {
        self.upload_picture_shifted(vram, (x, y, w, h), hash, picture, 0);
    }

    /// Keep the texture at its full size for every shake phase. Only the
    /// copy into the framebuffer moves, leaving the uncovered rows alone.
    pub(super) fn upload_picture_shifted(
        &mut self, vram: &Vram, (x, y, w, h): (i32, i32, i32, i32),
        hash: u64, picture: &crate::mods::Picture, shift: i32,
    ) {
        let Some((px, py, pw, ph)) = self.screen_rect(x, y, w, h) else { return };
        let (source, dest, rows) = super::picture_rows(h, shift);
        if self.too_much() {
            self.flush(vram);
        }
        self.finer(x, y + dest, w, rows);
        if !self.pictures.contains_key(&hash) {
            let texture = self.picture_texture(pw, ph);
            let start = std::time::Instant::now();
            let prepared = crate::mods::backgrounds::preload::prepared(hash, pw, ph, picture);
            let fallback;
            let pixels = if let Some(p) = &prepared {
                &p.rgba
            } else {
                fallback = crate::mods::resize(picture, pw, ph);
                &fallback
            };
            let resize_us = start.elapsed().as_micros();
            self.gfx.queue.write_texture(
                texture.as_image_copy(),
                pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pw * 4), rows_per_image: Some(ph) },
                wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
            );
            if crate::mods::backgrounds::preload::profile() {
                eprintln!("[preload] upload={hash:016x} prepared={} resize_us={resize_us} total_us={}",
                    prepared.is_some(), start.elapsed().as_micros());
            }
            self.keep_picture(hash, texture);
        }
        let s = self.scale as u32;
        self.show_picture(hash, px, py + dest as u32 * s, source as u32 * s, rows as u32 * s);
    }

    /// The game read the screen image at `x, y, w, h` back (StoreImage), to
    /// load it again later (the frozen picture behind its menus): this
    /// layer keeps it as it has it, by the hash of what was read.
    pub fn keep_screen(&mut self, vram: &Vram, x: i32, y: i32, w: i32, h: i32, hash: u64) {
        let Some((px, py, pw, ph)) = self.screen_rect(x, y, w, h) else { return };
        // What was recorded first, so the layer holds what the game read.
        self.flush(vram);
        let texture = self.picture_texture(pw, ph);
        let mut encoder =
            self.gfx.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("hw keep") });
        encoder.copy_texture_to_texture(
            origin_at(&self.target, px, py),
            texture.as_image_copy(),
            wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        );
        self.gfx.queue.submit([encoder.finish()]);
        self.keep_picture(kept_key(hash), texture);
    }

    /// A screen image the game loads (`hash` of its pixels) that this layer
    /// kept when the game read it back: drawn as kept. False when not kept.
    #[allow(clippy::too_many_arguments)]
    pub fn load_kept(&mut self, vram: &Vram, x: i32, y: i32, w: i32, h: i32, pixels: &[u16], hash: u64) -> bool {
        let Some((px, py, pw, ph)) = self.screen_rect(x, y, w, h) else { return false };
        match self.pictures.get(&kept_key(hash)) {
            Some((t, _)) if t.width() == pw && t.height() == ph => {}
            _ => return false,
        }
        self.tracker.upload(x, y, w, h, pixels);
        if self.too_much() {
            self.flush(vram);
        }
        self.finer(x, y, w, h);
        self.show_picture(kept_key(hash), px, py, 0, ph);
        true
    }

    /// A screen image the game loads that is its grey negative (the screen
    /// negative effect) of one this layer kept when the game read it back
    /// (`hash`, of what was read): drawn so from the kept one. False when
    /// not kept.
    #[allow(clippy::too_many_arguments)]
    pub fn load_kept_negative(
        &mut self,
        vram: &Vram,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        pixels: &[u16],
        hash: u64,
    ) -> bool {
        let Some((px, py, pw, ph)) = self.screen_rect(x, y, w, h) else { return false };
        let key = kept_key(hash);
        match self.pictures.get(&key) {
            Some((t, _)) if t.width() == pw && t.height() == ph => {}
            _ => return false,
        }
        self.tracker.upload(x, y, w, h, pixels);
        if self.too_much() {
            self.flush(vram);
        }
        self.finer(x, y, w, h);
        // The scratch texture gets the picture, not the card's pixels.
        self.snapped.remove_hits(Area::new(x, y, w, h));
        self.pictures_used += 1;
        if let Some(entry) = self.pictures.get_mut(&key) {
            entry.1 = self.pictures_used;
        }
        self.ops.push(Op::PictureToScratch { hash: key, x: px, y: py });
        let (x0, y0) = (px as f32 - 0.5, py as f32 - 0.5);
        let verts = Self::quad(
            x0,
            y0,
            x0 + pw as f32,
            y0 + ph as f32,
            [px as f32, py as f32],
            [(px + pw) as f32, (py + ph) as f32],
            GpuVertex { mode: KIND_COPY | COPY_NEGATIVE, ..Default::default() },
        );
        let full = self.full();
        let first = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&verts);
        self.keys.resize(self.vertices.len(), 0);
        // Never merged with a previous draw: the scratch copy comes between.
        self.ops.push(Op::Draw { blend: Blend::None, scissor: full, first, count: 6, ui: false, tint: false });
        true
    }

    /// `x, y, w, h` of the VRAM in this layer's texels, if inside it.
    fn screen_rect(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(u32, u32, u32, u32)> {
        let s = self.scale;
        let (px, py) = ((x * s).max(0) as u32, (y * s).max(0) as u32);
        let (pw, ph) = ((w * s) as u32, (h * s) as u32);
        (w > 0 && h > 0 && px + pw <= self.width && py + ph <= self.height).then_some((px, py, pw, ph))
    }

    fn picture_texture(&self, w: u32, h: u32) -> wgpu::Texture {
        self.gfx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hw picture"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    /// Keeps `texture` as the picture of `hash` (the least recently shown
    /// go beyond PICTURES_KEPT).
    fn keep_picture(&mut self, hash: u64, texture: wgpu::Texture) {
        const PICTURES_KEPT: usize = 24;
        if !self.pictures.contains_key(&hash)
            && self.pictures.len() >= PICTURES_KEPT
            && let Some(oldest) = self.pictures.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| *k)
        {
            self.pictures.remove(&oldest);
        }
        self.pictures_used += 1;
        self.pictures.insert(hash, (texture, self.pictures_used));
        crate::mods::backgrounds::preload::resident(self.pictures.keys().copied());
    }

    fn show_picture(&mut self, hash: u64, px: u32, py: u32, src_y: u32, height: u32) {
        self.pictures_used += 1;
        if let Some(entry) = self.pictures.get_mut(&hash) {
            entry.1 = self.pictures_used;
        }
        self.ops.push(Op::Picture { hash, x: px, y: py, src_y, height });
    }

    /// A VRAM-to-VRAM copy (no wrapping at the VRAM's edges).
    pub fn copy(&mut self, sx: i32, sy: i32, dx: i32, dy: i32, w: i32, h: i32) {
        let s = self.scale;
        let clip = |p: i32, len: i32, max: i32| (p.clamp(0, max), (p + len).clamp(0, max));
        let (sx0, sx1) = clip(sx * s, w * s, self.width as i32);
        let (sy0, sy1) = clip(sy * s, h * s, self.height as i32);
        if sx1 <= sx0 || sy1 <= sy0 {
            return;
        }
        self.ops.push(Op::ToScratch { x: sx0 as u32, y: sy0 as u32, w: (sx1 - sx0) as u32, h: (sy1 - sy0) as u32 });
        let (cw, ch) = ((sx1 - sx0) as f32, (sy1 - sy0) as f32);
        let (x0, y0) = ((dx * s) as f32 - 0.5, (dy * s) as f32 - 0.5);
        let verts = Self::quad(
            x0,
            y0,
            x0 + cw,
            y0 + ch,
            [sx0 as f32, sy0 as f32],
            [sx1 as f32, sy1 as f32],
            GpuVertex { mode: KIND_COPY, ..Default::default() },
        );
        let full = self.full();
        let first = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&verts);
        self.keys.resize(self.vertices.len(), 0);
        // Never merged with a previous draw: the scratch copy comes between.
        self.ops.push(Op::Draw { blend: Blend::None, scissor: full, first, count: 6, ui: false, tint: false });
    }

    // ---- running --------------------------------------------------------------

    /// Runs everything recorded on the card.
    pub fn flush(&mut self, vram: &Vram) {
        let gfx = self.gfx;
        // The part of the native VRAM that changed since the last copy.
        let d = self.dirty.bounds();
        let (x0, y0) = (d.x0.max(0), d.y0.max(0));
        let (x1, y1) = (d.x1.min(VRAM_WIDTH as i32 - 1), d.y1.min(VRAM_HEIGHT as i32 - 1));
        let mut sent = None;
        if x0 <= x1 && y0 <= y1 {
            let (w, h) = ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize);
            let mut rows = Vec::with_capacity(w * h);
            for y in y0 as usize..=y1 as usize {
                rows.extend_from_slice(&vram.pixels[y * VRAM_WIDTH + x0 as usize..][..w]);
            }
            let update = VramUpdate { x: x0 as u32, y: y0 as u32, w: w as u32, h: h as u32, rows };
            write_vram(gfx, &self.vram, &update);
            VRAM_SENT.fetch_add((w * h) as u64, Ordering::Relaxed);
            sent = Some(update);
        }
        self.dirty.clear();
        self.sampled.clear();
        self.snapped.clear();
        if self.ops.is_empty() {
            // Kept even without work: later flushes of the frame sample it.
            if let (Some(frame), Some(update)) = (self.frame.as_mut(), sent) {
                frame.push(Chunk {
                    atlas_generation: self.atlas.generation,
                    vram: Some(update),
                    ops: Vec::new(),
                    vertices: Vec::new(),
                    keys: Vec::new(),
                    uploads: Vec::new(),
                });
            }
            return;
        }
        FLUSHES.fetch_add(1, Ordering::Relaxed);
        let target = self.target.clone();
        let (ops, vertices, mut uploads) =
            (std::mem::take(&mut self.ops), std::mem::take(&mut self.vertices), std::mem::take(&mut self.uploads));
        let keys = std::mem::take(&mut self.keys);
        // Whole words for the shader's storage buffer.
        if uploads.len() % 2 == 1 {
            uploads.push(0);
        }
        self.run(&ops, &vertices, &uploads, &target, false);
        match self.frame.as_mut() {
            Some(frame) => frame.push(Chunk {
                atlas_generation: self.atlas.generation, vram: sent, ops, vertices, keys, uploads,
            }),
            None => {
                // Keep the allocations.
                (self.ops, self.vertices, self.uploads, self.keys) = (ops, vertices, uploads, keys);
                self.ops.clear();
                self.vertices.clear();
                self.uploads.clear();
                self.keys.clear();
            }
        }
    }

    /// Runs recorded operations on the card, drawing into `into`, with
    /// textures from the CPU's VRAM copy (`replay`: the one frames are drawn
    /// again with). Copies read what is being drawn (`into`): a frame drawn
    /// again reads the screen it draws as it goes (the water refracting it
    /// row by row), not the finished frame. Outside that screen, which
    /// `into` does not keep, they read the layer.
    fn run(&mut self, ops: &[Op], vertices: &[GpuVertex], uploads: &[u16], into: &wgpu::Texture, replay: bool) {
        let gfx = self.gfx;
        let device = &gfx.device;
        let vbytes = bytes(vertices);
        if self.vertex_buffer.as_ref().is_none_or(|b| b.size() < vbytes.len() as u64) {
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hw vertices"),
                size: (vbytes.len() as u64).next_power_of_two().max(1 << 16),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let vertex_buffer = self.vertex_buffer.as_ref().unwrap();
        gfx.queue.write_buffer(vertex_buffer, 0, vbytes);
        if !uploads.is_empty() {
            let ubytes = bytes(uploads);
            if self.upload_buffer.size() < ubytes.len() as u64 {
                self.upload_buffer = Self::make_upload_buffer(device, (ubytes.len() as u64).next_power_of_two());
                self.bind = Self::make_bind(
                    device, &self.layout, &self.uniforms, &self.vram, &self.upload_buffer, &self.scratch,
                );
                if let Some((texture, bind)) = self.vram_replay.as_mut() {
                    *bind = Self::make_bind(
                        device, &self.layout, &self.uniforms, texture, &self.upload_buffer, &self.scratch,
                    );
                }
            }
            gfx.queue.write_buffer(&self.upload_buffer, 0, ubytes);
        }

        let vertex_buffer = self.vertex_buffer.as_ref().unwrap();
        let view = into.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut i = 0;
        while i < ops.len() {
            if let Op::ToScratch { x, y, w, h } = ops[i] {
                SCRATCH_COPIES.fetch_add(1, Ordering::Relaxed);
                let on_screen = match (&self.before, replay) {
                    (Some((_, (rx, ry, rw, rh))), true) => x >= *rx && y >= *ry && x + w <= rx + rw && y + h <= ry + rh,
                    _ => true,
                };
                let from = if on_screen { into } else { &self.target };
                encoder.copy_texture_to_texture(
                    origin_at(from, x, y),
                    origin_at(&self.scratch, x, y),
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
                i += 1;
                continue;
            }
            if let Op::PictureToScratch { hash, x, y } = ops[i] {
                if let Some((picture, _)) = self.pictures.get(&hash) {
                    encoder.copy_texture_to_texture(
                        picture.as_image_copy(),
                        origin_at(&self.scratch, x, y),
                        picture.size(),
                    );
                }
                i += 1;
                continue;
            }
            if let Op::Picture { hash, x, y, src_y, height } = ops[i] {
                if let Some((picture, _)) = self.pictures.get(&hash) {
                    let size = wgpu::Extent3d { height, ..picture.size() };
                    encoder.copy_texture_to_texture(origin_at(picture, 0, src_y), origin_at(into, x, y), size);
                }
                i += 1;
                continue;
            }
            // A render pass over the run of draws up to the next copy, into
            // the layer or into the interface layer. A frame drawn again
            // leaves the interface out: the interface layer keeps it.
            let Some(&Op::Draw { ui, tint, .. }) = ops.get(i) else { unreachable!() };
            if ui && replay {
                while let Some(Op::Draw { ui: true, .. }) = ops.get(i) {
                    i += 1;
                }
                continue;
            }
            let ui_view;
            let (view, pipelines) = match (&self.ui_layer, ui) {
                (Some(layer), true) => {
                    ui_view = layer.create_view(&Default::default());
                    (&ui_view, if tint { &self.tint_pipelines } else { &self.ui_pipelines })
                }
                _ => (&view, &self.pipelines),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hw"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_vertex_buffer(0, vertex_buffer.slice(..));
            let bind = match (&self.vram_replay, replay) {
                (Some((_, bind)), true) => bind,
                _ => &self.bind,
            };
            pass.set_bind_group(0, bind, &[]);
            pass.set_bind_group(1, &self.atlas.bind, &[]);
            PASSES.fetch_add(1, Ordering::Relaxed);
            // State is set only when it changes (draws mostly share it).
            let (mut blend_now, mut scissor_now) = (None, None);
            while let Some(Op::Draw { blend, scissor, first, count, ui: u, tint: t }) = ops.get(i)
                && *u == ui
                && *t == tint
            {
                if scissor[2] > 0 && scissor[3] > 0 {
                    DRAWS.fetch_add(1, Ordering::Relaxed);
                    VERTICES.fetch_add(u64::from(*count), Ordering::Relaxed);
                    if blend_now != Some(*blend) {
                        pass.set_pipeline(&pipelines[blend.index()]);
                        let k = blend.constant();
                        pass.set_blend_constant(wgpu::Color { r: k, g: k, b: k, a: k });
                        blend_now = Some(*blend);
                    }
                    if scissor_now != Some(*scissor) {
                        pass.set_scissor_rect(scissor[0], scissor[1], scissor[2], scissor[3]);
                        scissor_now = Some(*scissor);
                    }
                    pass.draw(*first..*first + *count, 0..1);
                }
                i += 1;
            }
        }
        gfx.queue.submit([encoder.finish()]);
    }

    /// Bound the native render queue independently of window presentation.
    /// Wait only for the previous native flush. Newer submissions (including
    /// spare-blank interpolation) may still be running when the wait returns.
    pub fn wait_previous_frame(&mut self) {
        let Some(index) = self.last_frame.take() else { return };
        let start = std::time::Instant::now();
        let result = self.gfx.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: Some(PACE_TIMEOUT),
        });
        PACED_NS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        PACE_WAITS.fetch_add(1, Ordering::Relaxed);
        if let Err(err) = result {
            let errors = PACE_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
            if errors.is_power_of_two() {
                eprintln!("pe2: GPU frame wait failed ({errors}): {err:?}");
            }
        }
    }

    pub fn mark_native_frame(&mut self) {
        if self.gpu_pacing {
            debug_assert!(self.last_frame.is_none());
            // Include pending VRAM writes even when flush had no draw calls.
            self.last_frame = Some(self.gfx.queue.submit([]));
        }
    }

    // ---- frames in between ------------------------------------------------

    /// Keeps what each frame runs, from now on (see `take_frame`).
    pub fn keep_frames(&mut self) {
        self.frame.get_or_insert_with(Vec::new);
    }

    pub fn keeping_frames(&self) -> bool {
        self.frame.is_some()
    }

    // Retain allocated GPU textures across short periods at native cadence.
    pub fn pause_recording(&mut self) {
        self.frame = None;
    }

    pub fn stop_keeping_frames(&mut self) {
        self.frame = None;
        self.before = None;
        self.between = None;
        self.vram_before = None;
        self.vram_replay = None;
    }

    /// What was run since the last call (flush first).
    pub fn take_frame(&mut self) -> Vec<Chunk> {
        self.frame.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// A texture the size of the layer.
    fn layer_texture(&self, label: &str, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.gfx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: self.target.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage,
            view_formats: &[],
        })
    }

    /// Copies a region of one layer-sized texture to the same place in
    /// another (clipped to the layer).
    fn copy_region(&self, from: &wgpu::Texture, to: &wgpu::Texture, (x, y, w, h): interp::Region) {
        let (w, h) = (w.min(self.width.saturating_sub(x)), h.min(self.height.saturating_sub(y)));
        if w == 0 || h == 0 {
            return;
        }
        let mut encoder = self.gfx.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            origin_at(from, x, y),
            origin_at(to, x, y),
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.gfx.queue.submit([encoder.finish()]);
    }

    /// Keeps `region` of the layer, where the next frame is drawn, as that
    /// frame starts from it (flush first).
    pub fn keep_before(&mut self, region: interp::Region) {
        let texture = match self.before.take() {
            Some((t, _)) => t,
            None => self.layer_texture("hw before", wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST),
        };
        self.copy_region(&self.target, &texture, region);
        self.before = Some((texture, region));
    }

    /// Keeps the native VRAM copy as the next frame starts from it (flush
    /// first).
    pub fn keep_vram(&mut self) {
        let texture = self.vram_before.get_or_insert_with(|| {
            self.gfx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("hw vram before"),
                size: self.vram.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R16Uint,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        let mut encoder = self.gfx.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(self.vram.as_image_copy(), texture.as_image_copy(), self.vram.size());
        self.gfx.queue.submit([encoder.finish()]);
    }

    /// The texture frames are drawn again with, set to the native VRAM as
    /// the last frame left it.
    fn start_vram_replay(&mut self) {
        if self.vram_replay.is_none() {
            let texture = self.gfx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("hw vram replay"),
                size: self.vram.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R16Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let bind = Self::make_bind(
                &self.gfx.device, &self.layout, &self.uniforms, &texture, &self.upload_buffer, &self.scratch,
            );
            self.vram_replay = Some((texture, bind));
        }
        let (texture, _) = self.vram_replay.as_ref().unwrap();
        // Without a copy yet (the first frame), the current VRAM.
        let from = self.vram_before.as_ref().unwrap_or(&self.vram);
        let mut encoder = self.gfx.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(from.as_image_copy(), texture.as_image_copy(), self.vram.size());
        self.gfx.queue.submit([encoder.finish()]);
    }

    /// A reset can reuse page indices between flushes. Native-only chunks do
    /// not sample the atlas. A stale HD draw makes this one replay unsafe.
    pub(super) fn replay_safe(&self, frame: &[Chunk]) -> bool {
        frame.iter().all(|c| c.atlas_generation == self.atlas.generation
            || c.vertices.iter().all(|v| v.repl == 0))
    }

    /// Draws `frame` again into `between`, its keyed vertices `t` of the
    /// way from their positions in `before` (0, relative to `origin`) to
    /// their own (1). A vertex that moved further than `limit` pixels is
    /// left where it is: the camera cut away.
    pub fn draw_between(
        &mut self,
        frame: &[Chunk],
        before: &std::collections::HashMap<u32, [f32; 2]>,
        origin: [f32; 2],
        t: f32,
        limit: f32,
    ) {
        if self.between.is_none() {
            use wgpu::TextureUsages as U;
            self.between = Some(self.layer_texture("hw between", U::RENDER_ATTACHMENT | U::COPY_SRC | U::COPY_DST));
        }
        let into = self.between.clone().unwrap();
        // Start from what the frame started from (effects blend over it),
        // with the textures as they were then.
        if let Some((before, region)) = self.before.as_ref() {
            self.copy_region(before, &into, *region);
        }
        self.start_vram_replay();
        for c in frame {
            if let (Some(update), Some((texture, _))) = (&c.vram, &self.vram_replay) {
                write_vram(self.gfx, texture, update);
            }
            if c.ops.is_empty() {
                continue;
            }
            if c.keys.iter().all(|&k| k == 0) {
                self.run(&c.ops, &c.vertices, &c.uploads, &into, true);
                continue;
            }
            let pos: Vec<[f32; 2]> = c.vertices.iter().map(|v| v.pos).collect();
            let ways = ways_back(&pos, &c.keys, before, origin, limit);
            let mut vertices = c.vertices.clone();
            for (v, w) in vertices.iter_mut().zip(&ways) {
                v.pos = [v.pos[0] + w[0] * (1.0 - t), v.pos[1] + w[1] * (1.0 - t)];
            }
            self.run(&c.ops, &vertices, &c.uploads, &into, true);
        }
    }
}

/// How far back toward the last frame each vertex of a chunk goes (all the
/// way: the frame in between takes 1 - t of it), its vertices' positions
/// `pos` and `keys` in triangles. A keyed vertex the last frame had goes
/// back to where it was there (unless further than `limit`: a cut). One it
/// had not belongs to polygons just come into view, as the thin ones
/// filling a model's joints do turn by turn: it goes back as the vertices
/// it shares triangles with do, on average, so its polygons move with the
/// model instead of stretching from where those were to where it is.
fn ways_back(
    pos: &[[f32; 2]],
    keys: &[u32],
    before: &std::collections::HashMap<u32, [f32; 2]>,
    origin: [f32; 2],
    limit: f32,
) -> Vec<[f32; 2]> {
    #[derive(Clone, Copy)]
    enum Way {
        Known([f32; 2]),
        Stays,
        Unknown,
    }
    let mut ways: Vec<Way> = pos
        .iter()
        .zip(keys)
        .map(|(p, &k)| if k == 0 { Way::Stays } else { match before.get(&k) {
            Some(q) => {
                let d = [q[0] + origin[0] - p[0], q[1] + origin[1] - p[1]];
                if d[0].abs() <= limit && d[1].abs() <= limit { Way::Known(d) } else { Way::Stays }
            }
            None => Way::Unknown,
        }})
        .collect();
    // Twice: a polygon all of whose vertices are new may share one with a
    // polygon the first round settled.
    for _ in 0..2 {
        let mut sums: std::collections::HashMap<u32, ([f32; 2], f32)> = std::collections::HashMap::new();
        for (tri, tri_keys) in ways.as_chunks::<3>().0.iter().zip(keys.as_chunks::<3>().0) {
            let mut sum = [0.0; 2];
            let mut n = 0;
            for w in tri {
                if let Way::Known(d) = w {
                    sum[0] += d[0];
                    sum[1] += d[1];
                    n += 1;
                }
            }
            if n == 0 || n == 3 {
                continue;
            }
            let mean = [sum[0] / n as f32, sum[1] / n as f32];
            for (w, &k) in tri.iter().zip(tri_keys) {
                if matches!(w, Way::Unknown) {
                    let e = sums.entry(k).or_insert(([0.0; 2], 0.0));
                    e.0 = [e.0[0] + mean[0], e.0[1] + mean[1]];
                    e.1 += 1.0;
                }
            }
        }
        if sums.is_empty() {
            break;
        }
        for (w, k) in ways.iter_mut().zip(keys) {
            if let (Way::Unknown, Some((s, n))) = (*w, sums.get(k)) {
                *w = Way::Known([s[0] / n, s[1] / n]);
            }
        }
    }
    ways.into_iter().map(|w| if let Way::Known(d) = w { d } else { [0.0; 2] }).collect()
}

/// Where a copy reads or writes `texture`: from (x, y).
fn origin_at(texture: &wgpu::Texture, x: u32, y: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    }
}

/// Sends native VRAM halfwords to a VRAM-sized texture.
fn write_vram(gfx: &Gfx, texture: &wgpu::Texture, u: &VramUpdate) {
    gfx.queue.write_texture(
        origin_at(texture, u.x, u.y),
        bytes(&u.rows),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(u.w * 2), rows_per_image: Some(u.h) },
        wgpu::Extent3d { width: u.w, height: u.h, depth_or_array_layers: 1 },
    );
}

// menu_actions.c: _menuMapDrawPicture and its dim/blue/red room polygons.
// The cover pattern and cursor use different palettes and remain native.
fn map_draw(st: &DrawState, sh: &Shading, rgb: (i32,i32,i32), size: (i32,i32)) -> bool {
    if !sh.textured || sh.gouraud || sh.raw_texture || st.tex_disable
        || (st.tex_x, st.tex_y, st.tex_depth) != (896, 0, 1)
        || (sh.clut_x, sh.clut_y) != (0, 256)
        || (st.win_mask_x, st.win_mask_y) != (0, 0)
    {
        return false;
    }
    let Some((u,v,r,b)) = sh.uv_limits else { return false };
    match (st.semi_mode, sh.semi_transparent) {
        (0, true) => size == (254,208) && rgb == (128,128,128) && (u,v,r,b) == (1,32,254,239),
        (1, false) => u >= 1 && v >= 32 && r <= 254 && b <= 239
            && matches!(rgb, (32,32,32) | (64,64,255) | (255,64,64)),
        _ => false,
    }
}

fn rgb(r: i32, g: i32, b: i32) -> u32 {
    (r.clamp(0, 255) as u32) | ((g.clamp(0, 255) as u32) << 8) | ((b.clamp(0, 255) as u32) << 16)
}

fn bytes<T: Copy>(v: &[T]) -> &[u8] {
    // SAFETY: plain-old-data slices (u16, u32, f32, GpuVertex: repr(C),
    // no padding) viewed as bytes.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GPU, run alone"]
    fn dependent_strips_bound_gpu_queue() {
        use crate::runtime::gpu;
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        assert!(g.hw.gpu_pacing);
        let st = DrawState { area_x2: 319, area_y2: 239, tex_depth: 2, ..Default::default() };
        let sh = Shading { textured: true, raw_texture: true, gouraud: false, semi_transparent: false,
            clut_x: 0, clut_y: 0, uv_limits: None };
        let waits = PACE_WAITS.load(Ordering::Relaxed);
        let errors = PACE_ERRORS.load(Ordering::Relaxed);
        let passes = PASSES.load(Ordering::Relaxed);
        g.hw.stop_keeping_frames();
        for n in 0..48 {
            // Each row samples the previous one's output. The Knight Golem
            // snapshot optimization cannot combine these dependent copies.
            g.state = st;
            g.command(&[0x60000080 + n, 160 << 16, (1 << 16) | 160]);
            for row in (1..=160).rev() {
                g.hw.rectangle(&mut g.vram, &st, &sh, 0, row-1, 160, 1, (128,128,128), 0, row);
                g.hw.drew(0, row-1, 160, 1);
            }
            g.hw.wait_previous_frame();
            g.hw.flush(&g.vram);
            g.hw.mark_native_frame();
        }
        g.hw.wait_previous_frame();
        assert_eq!(PACE_WAITS.load(Ordering::Relaxed) - waits, 48);
        assert_eq!(PACE_ERRORS.load(Ordering::Relaxed), errors);
        let total = PASSES.load(Ordering::Relaxed) - passes;
        assert!(total >= 48 * 160);
        eprintln!("48 dependent frames, {total} passes, {} us waiting", PACED_NS.load(Ordering::Relaxed)/1000);
    }

    #[test]
    #[ignore = "requires a GPU, run alone"]
    fn offscreen_capture_is_snapshotted_once() {
        use crate::runtime::gpu;
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        let s = g.hw.scale as u32;
        let region = (0, 0, 256*s, 160*s);
        assert_eq!(g.hw.reuse_capture, std::env::var("PE2_REUSE_CAPTURE").as_deref() != Ok("0"));
        eprintln!("initial capture reuse={}", g.hw.reuse_capture);
        g.hw.keep_frames();
        let mut run = |reuse: bool, rewrite: bool, timed: bool| {
            g.hw.reuse_capture = reuse;
            g.state = DrawState { area_x2: 319, area_y2: 239, ..Default::default() };
            g.command(&[0x60000000, 0, (240 << 16) | 320]);
            g.hw.flush(&g.vram);
            g.hw.take_frame();
            g.hw.keep_before(region);
            // Two overlapping direct-colour pages, blended GT4s with
            // distinct UVs and opaque bases, just like the environment map.
            for i in 0..160u32 {
                if i == 0 || (rewrite && i == 80) {
                    g.state.area_x2 = 767;
                    g.state.area_y2 = 495;
                    g.state.set_mask = true;
                    let color = if i == 0 { 0x600000c0 } else { 0x6000d000 };
                    g.command(&[color, (256 << 16) | 448, (240 << 16) | 320]);
                    // Unequal colours and mask bits across page boundaries.
                    g.state.set_mask = false;
                    for band in 1..16 {
                        let xy = (448 + band * 19) | ((256 + band * 5) << 16);
                        g.command(&[0x60800000 | (band * 13 << 8), xy, (144 << 16) | 9]);
                    }
                    g.state.area_x2 = 319;
                    g.state.area_y2 = 239;
                    g.state.set_mask = false;
                }
                let xy = (i % 16) * 16 + ((i / 16) * 16 << 16);
                let uv = (i % 10) * 16 + ((i / 10) * 12 << 8);
                let page = (0x130 + 7 + (i % 2)*2) << 16;
                let col = 0x808080;
                g.command(&[0x60202020, xy, 0x00100010]);
                g.command(&[0x3e808080, xy, uv, col, xy+16, page | (uv+16),
                    col, xy+0x100000, uv+0x1000, col, xy+0x100010, uv+0x1010]);
            }
            let copies = g.hw.ops.iter().filter(|op| matches!(op, Op::ToScratch { .. })).count();
            assert_eq!(copies, if reuse { 1 + usize::from(rewrite) } else { 160 });
            g.hw.flush(&g.vram);
            let frame = g.hw.take_frame();
            let native = gpu::read_card_region(&g.hw.target, region).unwrap();
            g.hw.draw_between(&frame, &Default::default(), [0.0; 2], 1.0, 32.0);
            let replay = gpu::read_card_region(g.hw.between.as_ref().unwrap(), region).unwrap();
            assert!(native[0] > 128);
            if rewrite { assert!(native[(80*s*region.2*3+1) as usize] > 128); }
            // Compare the same submitted work through completion, including
            // driver overhead. No wall-clock threshold on a shared machine.
            if timed {
                let start = std::time::Instant::now();
                let passes = PASSES.load(Ordering::Relaxed);
                // Match a short presentation queue. Unbounded submissions can
                // exhaust a 32-bit host on the original 161-pass path at 8x.
                for i in 0..30 {
                    g.hw.draw_between(&frame, &Default::default(), [0.0; 2], 1.0, 32.0);
                    if i % 2 == 1 {
                        g.hw.gfx.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
                    }
                }
                eprintln!("capture reuse={reuse} copies={copies} passes={} mean={:.3} ms",
                    (PASSES.load(Ordering::Relaxed)-passes)/30, start.elapsed().as_secs_f64()*1000.0/30.0);
            }
            (native, replay)
        };
        for round in 0..10 {
            let rewrite = round == 0;
            let timed = round >= 2;
            let first = run(round % 2 == 1, rewrite, timed);
            let second = run(round % 2 == 0, rewrite, timed);
            let (reference, optimized) = if round % 2 == 1 { (second, first) } else { (first, second) };
            assert!(reference.0 == optimized.0, "native mismatch");
            assert!(reference.1 == optimized.1, "replay mismatch");
        }
        // A dependent framebuffer effect must keep its one-row reads.
        let st = DrawState { area_x2: 319, area_y2: 239, tex_depth: 2, ..Default::default() };
        let sh = Shading { textured: true, raw_texture: true, gouraud: false, semi_transparent: false,
            clut_x: 0, clut_y: 0, uv_limits: None };
        for row in (1..16).rev() {
            g.hw.rectangle(&mut g.vram, &st, &sh, 0, row-1, 16, 1, (128,128,128), 0, row);
            g.hw.drew(0, row-1, 16, 1);
        }
        assert_eq!(g.hw.ops.iter().filter(|op| matches!(op, Op::ToScratch { h, .. } if *h == s)).count(), 15);
    }

    #[test]
    #[ignore = "requires a GPU and split motion, run alone"]
    fn split_latch_handles_heavy_native_and_spare_blanks() {
        check_split_latch(false);
    }

    #[test]
    #[ignore = "requires a GPU and Windows split motion, run alone"]
    fn split_latch_preserves_motion_during_movie_staging() {
        check_split_latch(true);
    }

    fn check_split_latch(staging: bool) {
        use crate::runtime::{gpu, vsync::FIELD};
        use std::time::Instant;
        gpu::start();
        let mut count = 0;
        let waits = PACE_WAITS.load(Ordering::Relaxed);
        let errors = PACE_ERRORS.load(Ordering::Relaxed);
        let mut rebuilding = true;
        let mut late = 0;
        let last = if staging { 121 } else { 120 };
        // Optional real-time run. By default the stress loop submits as fast
        // as possible to expose a queue that can grow without bound.
        let realtime = std::env::var_os("PE2_TEST_REALTIME").is_some();
        let mut next = Instant::now();
        for n in 0..=last {
            {
                let mut guard = gpu::GPU.lock().unwrap();
                let g = guard.as_mut().unwrap();
                assert!(g.split_motion);
                let y = (n % 2) * 240;
                g.generation += 1;
                g.display.enabled = true;
                g.display.y = 240 - y;
                let st = DrawState { area_y1: y, area_x2: 319, area_y2: y + 239, ..Default::default() };
                g.state = st;
                let sh = Shading { textured: false, raw_texture: false, gouraud: false, semi_transparent: false,
                    clut_x: 0, clut_y: 0, uv_limits: None };
                let hw = &mut g.hw;
                hw.rectangle(&mut g.vram, &st, &sh, 0, y, 320, 240, (0,0,0), 0, 0);
                hw.flush(&g.vram);
                hw.rectangle(&mut g.vram, &st, &sh, 4 + n, y + 4, 4, 4, (224,0,0), 0, 0);
                for (i, k) in hw.keys.iter_mut().enumerate() { *k = i as u32 + 1; }
            }
            let spare = if realtime {
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
                let due = Instant::now();
                next = due + FIELD * 2;
                due + FIELD
            } else {
                Instant::now()
            };
            let native = gpu::latch(spare - FIELD);
            if staging && n == 121 {
                // A normal upload to the very same address, a visible
                // column and presenting the texture all remain barriers.
                let src = gpu::Rect::new(384, 256, 16, 32);
                let data = [1u16; 16 * 32];
                let generation = || gpu::GPU.lock().unwrap().as_ref().unwrap().generation;
                let before = generation();
                gpu::pcrt_LoadImage(&src, data.as_ptr());
                assert_eq!(generation(), before + 1);
                gpu::pc_stage_movie_column(&gpu::Rect::new(0, 0, 16, 32), data.as_ptr());
                assert_eq!(generation(), before + 2);
                gpu::pcrt_MoveImage(&src, 0, 0);
                assert!(generation() > before + 2);
                let cut = gpu::latch(spare);
                assert!(!matches!(cut, Some(crate::video::Timing::Picture(p)) if p.midpoint));
                break;
            }
            if staging && n % 2 == 0 {
                // Alternate Fountain camera sizes. Verify the last word of
                // each frame really arrives before the intervening blank.
                let (w, h) = if n % 4 == 0 { (48, 32) } else { (176, 144) };
                let strip = vec![n as u16 + 1; 16 * h as usize];
                for x in (384..384 + w).step_by(16) {
                    gpu::pc_stage_movie_column(&gpu::Rect::new(x, 256, 16, h), strip.as_ptr());
                }
                let guard = gpu::GPU.lock().unwrap();
                let g = guard.as_ref().unwrap();
                assert_eq!(g.generation, g.latched);
                assert_eq!(g.vram.get(383 + i32::from(w), 255 + i32::from(h)), strip[0]);
            }
            if realtime {
                std::thread::sleep(spare.saturating_duration_since(Instant::now()));
            }
            let midpoint = gpu::latch(spare);
            if staging {
                assert!(matches!(native, Some(crate::video::Timing::Picture(p)) if !p.midpoint));
                // A late spare deliberately discards history. Require a real
                // midpoint at every eligible blank, including after recovery.
                let elapsed = spare.elapsed();
                match midpoint {
                    Some(crate::video::Timing::Picture(p)) if p.midpoint => rebuilding = false,
                    None if elapsed >= FIELD => {
                        late += 1;
                        eprintln!("blank {n} missed field deadline ({elapsed:?})");
                        rebuilding = true;
                    }
                    None if rebuilding => rebuilding = false,
                    _ => panic!("missing or superseded midpoint at blank {n} ({elapsed:?})"),
                }
            }
            if let Some(crate::video::Timing::Picture(frame)) = native {
                assert!(!frame.midpoint);
                if let Some(crate::video::Timing::Picture(next)) = midpoint {
                    assert!(next.midpoint);
                } else {
                    assert!(midpoint.is_none());
                }
            }
            if midpoint.is_some() { count += 1; }
        }
        if staging {
            eprintln!("late blanks including warmup: {late}");
            assert!(count + 2 * late >= 120);
        }
        // One marker per native frame, none for the intervening blanks.
        let expected = if std::env::var("PE2_GPU_PACING").as_deref() == Ok("0") {
            0
        } else {
            last as u64 + u64::from(staging) // final visible transfer is also native
        };
        assert_eq!(PACE_WAITS.load(Ordering::Relaxed) - waits, expected);
        assert_eq!(PACE_ERRORS.load(Ordering::Relaxed), errors);
        eprintln!("native GPU waits: {expected}, time: {} us", PACED_NS.load(Ordering::Relaxed) / 1000);
        eprintln!("split latch returned {count}/120 intermediate pictures");
        assert!(count >= 110);
    }

    #[test]
    #[ignore = "requires a GPU, run alone with default interpolation fraction"]
    fn split_motion_replays_once_and_discards_superseded_frames() {
        check_split_motion(true);
    }

    #[test]
    #[ignore = "requires a GPU, run alone with default interpolation fraction"]
    fn windows_split_motion_replays_once_and_discards_superseded_frames() {
        check_split_motion(false);
    }

    fn check_split_motion(adaptive: bool) {
        use crate::runtime::{gpu, vsync::FIELD};
        use std::time::Instant;
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        g.set_motion(false);
        g.adaptive_motion = adaptive;
        g.set_motion(true);
        let s = g.hw.scale as u32;
        let region = (0, 0, 64*s, 16*s);
        let st = DrawState { area_x2: 319, area_y2: 239, ..Default::default() };
        let sh = Shading { textured: false, raw_texture: false, gouraud: false, semi_transparent: false,
            clut_x: 0, clut_y: 0, uv_limits: None };
        for (n, x) in [4, 16, 28, 32, 36, 44, 48, 52].into_iter().enumerate() {
            let hw = &mut g.hw;
            let motion = g.interp.as_mut().unwrap();
            motion.blank();
            motion.cancel_deferred();
            hw.rectangle(&mut g.vram, &st, &sh, 0, 0, 64, 16, (0,0,0), 0, 0);
            hw.flush(&g.vram);
            hw.rectangle(&mut g.vram, &st, &sh, x, 4, 4, 4, (224,0,0), 0, 0);
            for (i, k) in hw.keys.iter_mut().enumerate() { *k = i as u32 + 1; }
            hw.flush(&g.vram);
            let spare = Instant::now();
            motion.defer(hw.take_frame(), region, region, n == 4, spare - FIELD);
            assert!(motion.take_pending().is_none());
            if n == 2 { continue; } // Next blank has new GPU writes.
            motion.blank();
            let at = if n == 6 { spare + FIELD } else { spare };
            let result = motion.finish_deferred(hw, at);
            assert_eq!(result.is_some(), matches!(n, 1 | 5), "frame {n}");
            assert!(motion.finish_deferred(hw, at).is_none());
            if let Some((r, _, deadline)) = result {
                assert_eq!(r, region);
                assert!(deadline > spare && deadline < spare + FIELD);
                let rgb = gpu::read_card_region(hw.between.as_ref().unwrap(), region).unwrap();
                let red = |px: u32| rgb[((5*s * region.2 + px*s) * 3) as usize];
                assert!(red(if n == 1 { 11 } else { 41 }) > 128);
                assert_eq!(red(x as u32 + 1), 0);
            }
        }
    }

    #[test]
    #[ignore = "requires a GPU, run alone with default interpolation fraction"]
    fn motion_tracks_skipped_frames_and_resets_on_toggle() {
        use crate::runtime::gpu;
        use std::time::{Instant, Duration};
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        g.set_motion(false);
        g.adaptive_motion = true;
        g.set_motion(true);
        let s = g.hw.scale as u32;
        let region = (0, 0, 64*s, 16*s);
        let st = DrawState { area_x2: 319, area_y2: 239, ..Default::default() };
        let sh = Shading { textured: false, raw_texture: false, gouraud: false, semi_transparent: false,
            clut_x: 0, clut_y: 0, uv_limits: None };
        let frames = [(4, false, false), (16, true, false), (28, false, true),
                      (32, true, false), (36, true, false)];
        for (i, (x, late, expected)) in frames.into_iter()
            .chain(std::iter::repeat_n((40, false, false), 30))
            .chain([(16, false, false), (28, false, true)]).enumerate()
        {
            let hw = &mut g.hw;
            assert_eq!(hw.keeping_frames(), !(5..35).contains(&i));
            hw.rectangle(&mut g.vram, &st, &sh, 0, 0, 64, 16, (0,0,0), 0, 0);
            hw.flush(&g.vram);
            hw.rectangle(&mut g.vram, &st, &sh, x, 4, 4, 4, (224,0,0), 0, 0);
            for (i, k) in hw.keys.iter_mut().enumerate() { *k = i as u32 + 1; }
            hw.flush(&g.vram);
            let frame = hw.take_frame();
            let motion = g.interp.as_mut().unwrap();
            motion.blank();
            motion.blank();
            let due = if late { Instant::now() - Duration::from_millis(100) } else { Instant::now() };
            assert_eq!(motion.new_frame(hw, &frame, Some(region), region, false, due), expected);
            if hw.keeping_frames() {
                hw.keep_vram();
            }
            if expected {
                let rgb = gpu::read_card_region(hw.between.as_ref().unwrap(), region).unwrap();
                assert!(rgb[((5*s * region.2 + 23*s) * 3) as usize] > 128);
            }
        }
        // Halfway between 16 and 28, not 4 and 28.
        let rgb = gpu::read_card_region(g.hw.between.as_ref().unwrap(), region).unwrap();
        let red = |x: u32| rgb[((5*s * region.2 + x*s) * 3) as usize];
        assert!(red(23) > 128);
        assert_eq!(red(17), 0);
        assert_eq!(red(29), 0);
        g.set_motion(false);
        assert!(g.interp.is_none() && g.hw.frame.is_none() && g.hw.before.is_none());
        assert!(g.hw.between.is_none() && g.hw.vram_before.is_none() && g.hw.vram_replay.is_none());
        g.set_motion(true);
        assert!(g.interp.as_mut().unwrap().take_pending().is_none());
        assert!(g.hw.take_frame().is_empty());
    }

    #[test]
    #[ignore = "requires a GPU; run with PE2_SCALE=2 through 8"]
    fn hud_sprite_is_stable_across_display_buffers() {
        use crate::runtime::gpu;
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        let s = g.hw.scale as u32;
        // Exercise every sampling boundary with a contrasting 8x indexed
        // sheet at the same UVs and dimensions as the HP digits.
        let sheet = crate::mods::indexed::Indexed {
            sheet: 1, depth: 0, native: (256, 64), size: (2048, 512),
            indices: (0..2048 * 512).map(|i| 1 + ((i + i / 2048 * 3) % 15) as u8).collect(),
        };
        let index = g.hw.atlas.add_indexed((1, 0), &sheet).unwrap();
        let page = g.hw.atlas.page([index, 0, 0, 0, 256, 0, 0, 0]).unwrap();
        for i in 1..16 {
            g.vram.pixels[511 * 1024 + 976 + i] = i as u16;
        }
        g.hw.after_cpu_write(976, 511, 16, 1);
        let st = DrawState { tex_x: 960, tex_y: 256, area_x2: 319, area_y2: 511, ..Default::default() };
        let sh = Shading { textured: true, raw_texture: true, gouraud: false, semi_transparent: false,
            clut_x: 976, clut_y: 511, uv_limits: None };
        for y in [23, 295] {
            g.hw.rectangle(&mut g.vram, &st, &sh, 29, y, 8, 9, (128, 128, 128), 24, 39);
            for vertex in &mut g.hw.vertices {
                vertex.repl = page;
                // Simulate interpolation rounding in opposite directions
                // on the two pages, even on GPUs where both happen to agree.
                for uv in &mut vertex.uv {
                    *uv = if y == 23 { uv.next_up() } else { uv.next_down() };
                }
            }
            g.hw.flush(&g.vram);
            let rgb = gpu::read_card_region(&g.hw.target, (29*s, y as u32*s, 8*s, 9*s)).unwrap();
            let errors = rgb.chunks_exact(3).enumerate().filter(|&(i, px)| {
                let x = i as u32 % (8*s);
                let y = i as u32 / (8*s);
                let u = 24*8 + (2*x+1)*4/s;
                let v = 39*8 + (2*y+1)*4/s;
                px[0] != sheet.indices[(v*2048+u) as usize]*8
            }).count();
            assert_eq!(errors, 0, "scale {s}, y {y}");
        }
    }

    #[test]
    fn map_panel_and_room_draws_are_isolated() {
        let mut st = DrawState { tex_x: 896, tex_depth: 1, ..Default::default() };
        let mut sh = Shading { textured: true, raw_texture: false, gouraud: false, semi_transparent: true,
            clut_x: 0, clut_y: 256, uv_limits: Some((1,32,254,239)) };
        let gray = (128,128,128);
        assert!(map_draw(&st, &sh, gray, (254,208)));
        assert!(!map_draw(&st, &sh, gray, (253,208)));
        sh.uv_limits = Some((0,0,15,15));
        assert!(!map_draw(&st, &sh, gray, (254,208)));
        st.semi_mode = 1;
        sh.semi_transparent = false;
        sh.uv_limits = Some((120,35,136,50));
        for tint in [(32,32,32), (64,64,255), (255,64,64)] {
            assert!(map_draw(&st, &sh, tint, (17,16)));
            for row in [255,257] {
                assert!(!map_draw(&st, &Shading { clut_y:row, ..sh }, tint, (17,16)));
            }
            assert!(!map_draw(&st, &Shading { gouraud:true, ..sh }, tint, (17,16)));
            assert!(!map_draw(&DrawState { tex_x:832, ..st }, &sh, tint, (17,16)));
        }
    }

    /// Past its size, a set of areas merges them (it may claim more), but
    /// the exact set (what the scratch texture holds) never claims an area
    /// that was not added.
    #[test]
    fn exact_areas_never_claim_more() {
        let (mut coarse, mut exact) = (Areas::default(), Areas::default());
        let strip = |i: i32| Area::new(448 + 4 * i, 256 + 2 * i, 2, 2);
        for i in 0..40 {
            coarse.add(strip(i));
            exact.add_exact(strip(i));
        }
        let between = Area::new(450, 256, 2, 2);
        assert!(coarse.covers(between));
        assert!(!exact.covers(between));
        assert!(exact.covers(strip(39)));
    }

    /// The shaders parse and validate (the card only reports otherwise
    /// when the game starts).
    #[test]
    fn shaders_are_valid() {
        use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
        for (name, source) in [("SHADER", SHADER), ("DOWN_SHADER", DOWN_SHADER)] {
            let module = wgpu::naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name}: {e}"));
            Validator::new(ValidationFlags::all(), Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    /// A vertex the last frame had goes back to where it was; a new one goes
    /// back with the vertices of its triangles; a cut and an unkeyed vertex
    /// stay.
    #[test]
    fn new_vertices_go_back_with_their_polygons() {
        let before = std::collections::HashMap::from([(1, [0.0, 0.0]), (2, [10.0, 0.0]), (5, [0.0, 0.0])]);
        // Triangle (1, 2, 3): 3 is new. Triangle (3, 4, 1): 4 is new too.
        // Triangle (5, 0, 6): 5 moved too far (a cut), 0 has no key.
        let pos = [
            [4.0, 2.0],
            [14.0, 2.0],
            [9.0, 7.0],
            [9.0, 7.0],
            [5.0, 9.0],
            [4.0, 2.0],
            [500.0, 0.0],
            [1.0, 1.0],
            [2.0, 2.0],
        ];
        let keys = [1, 2, 3, 3, 4, 1, 5, 0, 6];
        let ways = ways_back(&pos, &keys, &before, [0.0; 2], 32.0);
        assert_eq!(ways[0], [-4.0, -2.0]);
        assert_eq!(ways[2], [-4.0, -2.0]);
        assert_eq!(ways[4], [-4.0, -2.0]);
        assert_eq!(&ways[6..], &[[0.0; 2]; 3]);
    }
}

#[cfg(test)] #[path="effects_replay.rs"] mod effects_replay;
#[cfg(test)] #[path="brahman_replay.rs"] mod brahman_replay;

#[test]
#[ignore = "requires a Square PE2_CAPTURE GPU dump and PE2_SCALE >= 2"]
fn replay_square_pan() {
    use crate::runtime::gpu;
    let dir = std::path::PathBuf::from(std::env::var_os("PE2_CAPTURE").unwrap());
    let raw = std::fs::read(dir.join("pe2-vram-before.bin")).unwrap();
    let dump = std::fs::read_to_string(dir.join("pe2-gpudump.txt")).unwrap();
    let packets: Vec<Vec<u32>> = dump.lines().filter_map(|l| {
        let text = l.split_once(" words [")?.1.split_once(']')?.0;
        Some(text.split(", ").map(|s| u32::from_str_radix(s,16).unwrap()).collect())
    }).collect();
    gpu::start();
    let mut guard = gpu::GPU.lock().unwrap();
    let g = guard.as_mut().unwrap();
    for (dst, pair) in g.vram.pixels.iter_mut().zip(raw.chunks_exact(2)) {
        *dst = u16::from_le_bytes([pair[0], pair[1]]);
    }
    g.hw.after_cpu_write(0,0,1024,512);
    g.state.area_x2 = 319;
    g.state.area_y1 = 272;
    g.state.area_y2 = 511;
    g.state.offset_x = 160;
    g.state.offset_y = 392;
    let scale = g.hw.scale as u32;
    let region = (0,272*scale,320*scale,240*scale);
    let mut previous = None;
    for shift in [0,1] {
        for packet in &packets[packets.len()-6..] {
            let mut p = packet.clone();
            if p[0] >> 24 == 0x65 {
                p[1] = (p[1] & 0xffff0000) | ((p[1]+shift) & 65535);
            }
            g.command(&p);
        }
        assert_eq!(g.hw.vertices.iter().filter(|v| v.clut & 0x0100_0000 != 0).count(), 18);
        if let Ok(hd) = std::env::var("PE2_EXPECT_SQUARE_HD") {
            assert!(g.hw.vertices.iter().all(|v| (v.repl != 0) == (hd == "1")));
        }
        g.hw.flush(&g.vram);
        let rgb = gpu::read_card_region(&g.hw.target, region).unwrap();
        if let Some(old) = previous.as_ref() {
            let step = 3 * scale as usize;
            let row = step*320;
            let old: &Vec<u8> = old;
            let mismatch = rgb.chunks_exact(row).zip(old.chunks_exact(row))
                .flat_map(|(a,b)| a[step..].iter().zip(&b[..row-step]))
                .filter(|(a,b)| a.abs_diff(**b)>1).count();
            assert_eq!(mismatch,0);
        } else {
            let mut png = png::Encoder::new(std::fs::File::create(dir.join("square-replay.png")).unwrap(),region.2,region.3);
            png.set_color(png::ColorType::Rgb);
            png.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
        previous = Some(rgb);
    }
}

#[test]
#[ignore = "needs PE2_CAPTURE for A8.4, DISC_ROOT, MOTION_ROOT and the HD fountain mod"]
fn replay_poseidon() {
    use crate::{mods, runtime::gpu};
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var_os("PE2_CAPTURE").unwrap());
    let root = PathBuf::from(std::env::var_os("DISC_ROOT").unwrap());
    mods::start(&[1, 2].map(|n| root.join(format!("Parasite Eve II (USA) (Disc {n}).chd"))));
    // A dump has no loading screen to hide the disc catalog scan.
    for _ in 0..600 {
        if mods::sheets::catalog().is_some_and(|(_, c)| c.complete) { break; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (_, catalog) = mods::sheets::catalog().unwrap();
    assert!(catalog.complete);
    let raw = std::fs::read(dir.join("pe2-vram-before.bin")).unwrap();
    let list = std::fs::read_to_string(dir.join("pe2-gpudump.txt")).unwrap();
    let packets: Vec<Vec<u32>> = list.lines().filter_map(|l| {
        let text = l.split_once(" words [")?.1.split_once(']')?.0;
        Some(text.split(", ").map(|s| u32::from_str_radix(s,16).unwrap()).collect())
    }).collect();
    gpu::start();
    let mut guard = gpu::GPU.lock().unwrap();
    let g = guard.as_mut().unwrap();
    g.state.area_x2 = 319;
    g.state.area_y1 = 272;
    g.state.area_y2 = 511;
    g.state.offset_x = 160;
    g.state.offset_y = 392;
    for (dst, v) in g.vram.pixels.iter_mut().zip(raw.chunks_exact(2)) {
        *dst = u16::from_le_bytes([v[0], v[1]]);
    }
    g.hw.after_cpu_write(0, 0, 1024, 512);
    for y in [0, 256] {
        for x in (320..1024).step_by(64) {
            let mut col = vec![0; 64 * 256];
            g.vram.read_rect(x, y, 64, 256, &mut col);
            g.hw.tracker.upload(x, y, 64, 256, &col);
        }
    }
    let hash = 0xf6d46ad31d4c32f1;
    for sheet in &catalog.sheets {
        if matches!(sheet.hash, 0x2625385ef08ef2c1 | 0x6ebf29dc7e18737e | 0xdc0a1f93e29cff0b) {
            g.hw.tracker.upload(sheet.place.0 as i32, sheet.place.1 as i32, 64,
                sheet.rows.len() as i32, sheet.rows.as_flattened());
        }
    }
    mods::backgrounds::prepare_view(hash, "fountain test");
    let bg = mods::background_wait(hash, std::time::Duration::from_secs(5)).unwrap();
    let layers = [0x87ed3ade7072644e, 0x9ad06ef769cf9ffb, 0x11c3546a0514c5c0]
        .map(|k| (k, 0x656288388177903a));
    for key in layers {
        for _ in 0..500 {
            if mods::texture(key).is_some() { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(mods::texture(key).is_some());
    }
    let s = g.hw.scale as u32;
    let region = (0,272*s,320*s,240*s);
    let mut last: Option<Vec<u8>> = None;
    for (name, id) in [("low",0xab646246d81ae650), ("high",0x7ee832338b502e7e)] {
        let water = mods::stream_art::fountain_sample(id);
        g.hw.upload_picture(&g.vram, 0, 272, 320, 240, hash, &bg);
        g.hw.upload_picture(&g.vram, 384, 256, 176, 144, id, &water);
        g.hw.copy(384,256,77,272+17,176,144);
        for packet in &packets { g.command(packet); }
        for key in layers {
            assert!(g.hw.atlas.index(key).is_some(), "missing foreground {key:x?}");
        }
        g.hw.flush(&g.vram);
        let rgb = gpu::read_card_region(&g.hw.target, region).unwrap();
        let file = dir.join(format!("poseidon-{name}.png"));
        let mut png = png::Encoder::new(std::fs::File::create(file).unwrap(),region.2,region.3);
        png.set_color(png::ColorType::Rgb);
        png.write_header().unwrap().write_image_data(&rgb).unwrap();
        if let Some(prev) = last {
            let mut changed = 0;
            for (i, (a, b)) in rgb.chunks_exact(3).zip(prev.chunks_exact(3)).enumerate() {
                if a != b {
                    let x = (i as u32 % region.2)/s;
                    let y = (i as u32 / region.2)/s;
                    assert!((77..253).contains(&x) && (17..161).contains(&y), "{x} {y}");
                    changed += 1;
                }
            }
            assert!(changed > 1000);
            eprintln!("moving pixels: {changed}");
        }
        last = Some(rgb);
    }
}
