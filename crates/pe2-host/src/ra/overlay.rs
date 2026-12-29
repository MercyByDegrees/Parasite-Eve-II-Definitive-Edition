//! Session notices and unlocked badges. Workers rasterize the complete card,
//! including the lettering. Presentation never waits for artwork or touches guest pixels.

use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Instant;

use ab_glyph::{Font, FontRef, ScaleFont};

use crate::gfx::Gfx;

mod jade;
pub(crate) mod grid;

struct Card {
    bubble: bool,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

// A session can finish connecting before the window has even opened.
// Only the presenter reads the channel. Sending doesn't take its lock.
struct Notices {
    sender: mpsc::Sender<Card>,
    receiver: Mutex<mpsc::Receiver<Card>>,
}

static NOTICES: OnceLock<Notices> = OnceLock::new();

/// Called on the RA worker. Preserve each award even if several unlock together.
pub fn show(title: &str, detail: &str, success: bool) {
    let Some(card) = jade::status(title, detail, success) else { return };
    enqueue(card);
}

pub(super) fn award(title: &str, detail: &str, points: u32, badge: Option<&crate::mods::Picture>) {
    if let Some(card) = jade::render(title, detail, points, badge) {
        enqueue(card);
    }
}

fn enqueue(card: Card) {
    let notices = NOTICES.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        Notices { sender, receiver: Mutex::new(receiver) }
    });
    let _ = notices.sender.send(card);
}

fn next_card() -> Option<Card> {
    NOTICES.get()?.receiver.try_lock().ok()?.try_recv().ok()
}

// Two texture pixels per layout unit, for native lettering at 2160p.
const SCALE: u32 = 2;

fn fit_line<'a>(font: &FontRef<'_>, text: &'a str, size: f32, limit: u32) -> (&'a str, &'a str, u32) {
    let scaled = font.as_scaled(size);
    let mut width = 0.0;
    let mut space = None;
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            space = Some((index, width));
        }
        let next = width + scaled.h_advance(font.glyph_id(ch));
        if next > (limit * SCALE) as f32 || ch == '\n' {
            let (end, width) = space.unwrap_or((index, width));
            return (&text[..end], text[end..].trim_start(), width.ceil() as u32);
        }
        width = next;
    }
    (text, "", width.ceil() as u32)
}

fn paint(pixel: &mut [u8], color: [u8; 3], coverage: f32) {
    for (dst, src) in pixel.iter_mut().zip([color[0], color[1], color[2], 255]) {
        *dst = (*dst as f32 + (src as f32 - *dst as f32) * coverage) as u8;
    }
}

const SHADER: &str = r#"
struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0), vec2<f32>(xy.x, 1.0 - xy.y));
}
@group(0) @binding(0) var card: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<uniform> fade: vec4<f32>;
@fragment
fn fs(input: Out) -> @location(0) vec4<f32> {
    let c = textureSample(card, smp, input.uv);
    return vec4<f32>(c.rgb, c.a * fade.x);
}
"#;

struct Visible {
    bind: wgpu::BindGroup,
    width: u32,
    height: u32,
    since: Instant,
}

pub(crate) struct Overlay {
    pipeline: wgpu::RenderPipeline,
    fade: wgpu::Buffer,
    opacity: f32,
    visible: Option<Visible>,
}

fn opacity(seconds: f32, duration: f32) -> f32 {
    (seconds / 0.18).min((duration - seconds) / 0.45).clamp(0.0, 1.0)
}

/// Align to the window, including any pillarbox space outside the game's HUD.
fn placement(w: u32, h: u32, width: u32, height: u32, corner: &str) -> (f32, f32, f32, f32) {
    let (w, h) = (w as f32, h as f32);
    // At 16:9 the default corner follows the top edge of the HP/MP display.
    let mx = (w * 0.039).round();
    let my = (h * 0.084).round();
    let scale =
        ((h / 1080.0).max(0.80) / SCALE as f32).min((w - 2.0 * mx) / width as f32).min((h - 2.0 * my) / height as f32);
    let width = (width as f32 * scale).round().max(1.0);
    let height = (height as f32 * scale).round().max(1.0);
    let x = if matches!(corner, "top-left" | "bottom-left") { mx } else { w - mx - width };
    let y = if matches!(corner, "bottom-left" | "bottom-right") { h - my - height } else { my };
    (x, y, width, height)
}

impl Overlay {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let label = Some("RA notice");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label,
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label,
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
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let fade = device.create_buffer(&wgpu::BufferDescriptor {
            label,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { pipeline, fade, opacity: 0.0, visible: None }
    }

    fn upload(&self, gfx: &Gfx, sampler: &wgpu::Sampler, card: Card) -> Visible {
        let Card { width, height, pixels, bubble } = card;
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let texture = gfx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("RA notice"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        gfx.queue.write_texture(
            texture.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            size,
        );
        let view = texture.create_view(&Default::default());
        let bind = gfx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RA notice"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: self.fade.as_entire_binding() },
            ],
        });
        // Fire once as its plate enters presentation, even after a queue delay.
        if bubble {
            super::cue::play();
        }
        Visible { bind, width, height, since: Instant::now() }
    }

    pub(crate) fn draw(&mut self, gfx: &Gfx, pass: &mut wgpu::RenderPass<'_>, sampler: &wgpu::Sampler, w: u32, h: u32) {
        if self.visible.is_none()
            && let Some(card) = next_card()
        {
            self.visible = Some(self.upload(gfx, sampler, card));
        }
        let Some(visible) = &self.visible else { return };
        let elapsed = visible.since.elapsed().as_secs_f32();
        let settings = &crate::config::get().general;
        let duration = match settings.ra_popup_seconds {
            Some(s @ (3 | 9)) => s as f32,
            _ => 6.0,
        };
        if elapsed >= duration {
            self.visible = None;
            return;
        }
        let alpha = opacity(elapsed, duration);
        if self.opacity != alpha {
            gfx.queue.write_buffer(&self.fade, 0, &alpha.to_le_bytes());
            self.opacity = alpha;
        }
        let corner = settings.ra_popup_corner.as_deref().unwrap_or("top-right");
        let (x, y, width, height) = placement(w, h, visible.width, visible.height, corner);
        pass.set_viewport(x, y, width, height, 0.0, 1.0);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &visible.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_shader_is_valid() {
        use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = wgpu::naga::front::wgsl::parse_str(SHADER).unwrap();
        Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module).unwrap();
    }

    #[test]
    fn fade_and_placement() {
        for duration in [3.0, 6.0, 9.0] {
            assert_eq!(opacity(0.0, duration), 0.0);
            assert_eq!(opacity(0.09, duration), 0.5);
            assert_eq!(opacity(duration - 0.5, duration), 1.0);
            assert!((opacity(duration - 0.225, duration) - 0.5).abs() < 0.001);
            assert_eq!(opacity(duration, duration), 0.0);
        }
        for (w, h) in [(1, 1), (320, 240), (640, 480), (1920, 1080), (3840, 2160)] {
            let (x, y, width, height) = placement(w, h, 804, 152, "top-right");
            assert!(x >= 0.0 && y >= 0.0 && width >= 1.0 && height >= 1.0);
            assert!(x + width <= w as f32 && y + height <= h as f32);
            let left = (w as f32 * 0.039).round();
            assert_eq!(w as f32 - (x + width), left);
            assert_eq!(y, (h as f32 * 0.084).round());
            let bottom = h as f32 - y - height;
            assert_eq!(placement(w, h, 804, 152, "top-left"), (left, y, width, height));
            assert_eq!(placement(w, h, 804, 152, "bottom-left"), (left, bottom, width, height));
            assert_eq!(placement(w, h, 804, 152, "bottom-right"), (x, bottom, width, height));
        }
    }

    #[test]
    fn status_and_guidance_are_legible() {
        let text = "Casual  •  Disc 1  •  12 / 77 earned";
        let font = FontRef::try_from_slice(crate::mods::capfont::BUILT_IN).unwrap();
        assert!(text.chars().chain(['✓', '!']).all(|ch| font.glyph_id(ch).0 != 0));
        let ready = jade::status("Parasite Eve II", text, true).unwrap();
        assert_eq!((ready.width, ready.height), (960, 240));
        let detail = "Sign in from the launcher to start tracking achievements.";
        let warning = jade::status("Tracking unavailable", detail, false).unwrap();
        assert!(warning.height > ready.height);
        assert!(!ready.bubble && !warning.bubble);
        show("Parasite Eve II", text, true);
        show("Tracking unavailable", detail, false);
        award("Title", "Description", 5, None);
        let connected = next_card().unwrap();
        let unavailable = next_card().unwrap();
        assert_eq!(connected.pixels, ready.pixels);
        assert_eq!(unavailable.pixels, warning.pixels);
        assert!(!connected.bubble && !unavailable.bubble);
        let earned = next_card().unwrap();
        assert!(earned.bubble);
        assert_eq!(earned.pixels, jade::render("Title", "Description", 5, None).unwrap().pixels);
        assert!(next_card().is_none());
        for card in [ready, warning] {
            assert_eq!(card.pixels.len(), (card.width * card.height * 4) as usize);
            assert!(card.pixels.chunks_exact(4).any(|p| p[0] > 230 && p[1] > 230));
        }
    }
}
