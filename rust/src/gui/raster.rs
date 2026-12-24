//! Draws egui's triangles on the CPU, so that the window needs no OpenGL.

use std::collections::HashMap;
use std::ops::Range;

use egui::epaint::{ImageDelta, Mesh, Primitive, Vertex};
use egui::{ClippedPrimitive, Color32, Pos2, TextureFilter, TextureId, TexturesDelta, pos2};

/// A window's pixels as `0x00RRGGBB`.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
}

struct Texture {
    width: usize,
    height: usize,
    pixels: Vec<Color32>,
    linear: bool,
}

#[derive(Default)]
pub struct Renderer {
    textures: HashMap<TextureId, Texture>,
}

/// The pixels whose centres lie in `from..to`, limited to `within`.
fn centres(from: f32, to: f32, within: &Range<usize>) -> Range<usize> {
    // Float casts saturate, so nothing here can overflow.
    let start = ((from - 0.5).ceil().max(0.0) as usize).max(within.start);
    let end = ((to - 0.5).ceil().max(0.0) as usize).min(within.end);
    // An empty range must stay within the limits too.
    start.min(end)..end
}

/// Blends a colour with premultiplied alpha, the way egui expects: in gamma
/// space.
fn blend(pixel: &mut u32, color: [u32; 4]) {
    let [r, g, b, a] = color;
    if a == 255 {
        *pixel = r << 16 | g << 8 | b;
        return;
    }
    let mix = |shift: u32, add: u32| {
        let old = (*pixel >> shift & 255) * (255 - a);
        // Exact division by 255 with rounding, for values below 65536.
        ((old + 128 + ((old + 128) >> 8)) >> 8).wrapping_add(add).min(255) << shift
    };
    *pixel = mix(16, r) | mix(8, g) | mix(0, b);
}

fn channels(color: Color32) -> [f32; 4] {
    color.to_array().map(f32::from)
}

/// Multiplies a vertex colour with a texture sample, both `0.0..=255.0`.
fn modulate(color: [f32; 4], sample: [f32; 4]) -> [u32; 4] {
    std::array::from_fn(|i| ((color[i] * sample[i] / 255.0 + 0.5) as u32).min(255))
}

impl Texture {
    fn at(&self, x: usize, y: usize) -> [f32; 4] {
        channels(self.pixels[y.min(self.height - 1) * self.width + x.min(self.width - 1)])
    }

    /// `uv` is in texels.
    fn sample(&self, uv: Pos2) -> [f32; 4] {
        if !self.linear {
            return self.at(uv.x as usize, uv.y as usize);
        }
        let (x, y) = ((uv.x - 0.5).max(0.0), (uv.y - 0.5).max(0.0));
        let (left, top) = (x as usize, y as usize);
        let (fx, fy) = (x.fract(), y.fract());
        // Text is aligned to the pixels, which makes this the common case.
        if fx < 0.004 && fy < 0.004 {
            return self.at(left, top);
        }
        let corners = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| self.at(left + x, top + y));
        std::array::from_fn(|i| {
            let row = |a: usize| corners[a][i] + (corners[a + 1][i] - corners[a][i]) * fx;
            row(0) + (row(2) - row(0)) * fy
        })
    }
}

impl Renderer {
    /// Applies new and changed textures. Must precede [`Self::paint`].
    pub fn update(&mut self, delta: &mut TexturesDelta) {
        for (id, images) in std::mem::take(&mut delta.set) {
            for image in images {
                self.set(id, &image);
            }
        }
    }

    /// Frees textures. Must follow [`Self::paint`].
    pub fn free(&mut self, delta: &mut TexturesDelta) {
        for id in std::mem::take(&mut delta.free) {
            self.textures.remove(&id);
        }
    }

    fn set(&mut self, id: TextureId, delta: &ImageDelta) {
        let egui::ImageData::Color(image) = &delta.image;
        let [width, height] = image.resolution();
        let Some([left, top]) = delta.pos else {
            let linear = delta.options.magnification == TextureFilter::Linear;
            let texture = Texture { width, height, pixels: image.pixels().to_vec(), linear };
            self.textures.insert(id, texture);
            return;
        };
        let Some(texture) = self.textures.get_mut(&id) else { return };
        for (y, row) in image.pixels().chunks_exact(width).enumerate() {
            let start = (top + y) * texture.width + left;
            texture.pixels[start..start + width].copy_from_slice(row);
        }
    }

    pub fn paint(&self, canvas: &mut Canvas, scale: f32, primitives: &[ClippedPrimitive]) {
        for ClippedPrimitive { clip_rect, primitive } in primitives {
            // Paint callbacks need a graphics API; this program has none.
            let Primitive::Mesh(mesh) = primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let edge = |value: f32, limit: usize| ((value * scale).round() as usize).min(limit);
            let columns = edge(clip_rect.min.x, canvas.width)..edge(clip_rect.max.x, canvas.width);
            let rows = edge(clip_rect.min.y, canvas.height)..edge(clip_rect.max.y, canvas.height);
            if !columns.is_empty() && !rows.is_empty() {
                draw(canvas, scale, mesh, texture, &columns, &rows);
            }
        }
    }
}

fn draw(
    canvas: &mut Canvas,
    scale: f32,
    mesh: &Mesh,
    texture: &Texture,
    columns: &Range<usize>,
    rows: &Range<usize>,
) {
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let mut corners = [0, 1, 2].map(|i| {
            let vertex = mesh.vertices[triangle[i] as usize];
            Vertex { pos: vertex.pos * scale, ..vertex }
        });
        corners.sort_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
        let [a, b, c] = corners;
        let (ab, ac) = (b.pos - a.pos, c.pos - a.pos);
        let area = ab.x * ac.y - ab.y * ac.x;
        let lines = centres(a.pos.y, c.pos.y, rows);
        if area == 0.0 || !area.is_finite() || lines.is_empty() {
            continue;
        }

        let texels =
            |v: &Vertex| pos2(v.uv.x * texture.width as f32, v.uv.y * texture.height as f32);
        let flat_color = a.color == b.color && b.color == c.color;
        let flat_uv = a.uv == b.uv && b.uv == c.uv;
        let base = channels(a.color);
        let (color_b, color_c) = (channels(b.color), channels(c.color));
        let (uv_a, uv_b, uv_c) = (texels(&a), texels(&b), texels(&c));
        let sample = texture.sample(uv_a);
        let solid = (flat_color && flat_uv).then(|| modulate(base, sample));
        if solid.is_some_and(|color| color == [0; 4]) {
            continue;
        }

        // Neighbouring triangles share an edge with the same end points in the
        // same order, so each pixel on it belongs to exactly one of them.
        let cross = |from: Pos2, to: Pos2, y: f32| {
            from.x + (y - from.y) * (to.x - from.x) / (to.y - from.y)
        };
        for row in lines {
            let y = row as f32 + 0.5;
            let long = cross(a.pos, c.pos, y);
            let short = if y < b.pos.y { cross(a.pos, b.pos, y) } else { cross(b.pos, c.pos, y) };
            let span = centres(long.min(short), long.max(short), columns);
            let start = row * canvas.width;
            let pixels = &mut canvas.pixels[start + span.start..start + span.end];
            match solid {
                Some([r, g, b, 255]) => pixels.fill(r << 16 | g << 8 | b),
                Some(color) => pixels.iter_mut().for_each(|pixel| blend(pixel, color)),
                None => {
                    for (pixel, column) in pixels.iter_mut().zip(span) {
                        // Barycentric weights of the corners b and c.
                        let p = pos2(column as f32 + 0.5, y) - a.pos;
                        let v = (p.x * ac.y - p.y * ac.x) / area;
                        let w = (ab.x * p.y - ab.y * p.x) / area;
                        let color = if flat_color {
                            base
                        } else {
                            std::array::from_fn(|i| {
                                base[i] + (color_b[i] - base[i]) * v + (color_c[i] - base[i]) * w
                            })
                        };
                        let sample = if flat_uv {
                            sample
                        } else {
                            texture.sample(uv_a + (uv_b - uv_a) * v + (uv_c - uv_a) * w)
                        };
                        let color = modulate(color, sample);
                        if color != [0; 4] {
                            blend(pixel, color);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{ColorImage, Rect, TextureOptions};

    const ID: TextureId = TextureId::Managed(0);

    fn renderer(size: [usize; 2], pixels: Vec<Color32>, options: TextureOptions) -> Renderer {
        let mut renderer = Renderer::default();
        renderer.set(ID, &ImageDelta::full(ColorImage::new(size, pixels), options));
        renderer
    }

    fn paint(renderer: &Renderer, scale: f32, clip_rect: Rect, mesh: Mesh) -> Vec<u32> {
        let mut pixels = vec![0; 64];
        let mut canvas = Canvas { pixels: &mut pixels, width: 8, height: 8 };
        let primitive = Primitive::Mesh(mesh);
        renderer.paint(&mut canvas, scale, &[ClippedPrimitive { clip_rect, primitive }]);
        pixels
    }

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    /// A fan around a point covers every pixel of the square exactly once:
    /// gaps would stay black and overlaps would be brighter.
    #[test]
    fn shared_edges_have_no_gaps_and_no_overlap() {
        let renderer = renderer([1, 1], vec![Color32::WHITE], TextureOptions::LINEAR);
        let half = Color32::from_rgba_premultiplied(100, 100, 100, 128);
        for centre in [pos2(4.0, 4.0), pos2(3.3, 4.7), pos2(4.5, 2.5), pos2(1.1, 6.9)] {
            let mut mesh = Mesh::with_texture(ID);
            for pos in [centre, pos2(0.0, 0.0), pos2(8.0, 0.0), pos2(8.0, 8.0), pos2(0.0, 8.0)] {
                mesh.colored_vertex(pos, half);
            }
            for (from, to) in [(1, 2), (2, 3), (4, 3), (4, 1)] {
                mesh.add_triangle(0, from, to);
            }
            assert_eq!(paint(&renderer, 1.0, Rect::EVERYTHING, mesh), vec![0x646464; 64]);
        }
    }

    #[test]
    fn drawing_stays_inside_the_clip_rectangle_and_the_window() {
        let renderer = renderer([1, 1], vec![Color32::WHITE], TextureOptions::LINEAR);
        for color in [Color32::RED, Color32::from_rgba_premultiplied(255, 0, 0, 254)] {
            let mut mesh = Mesh::with_texture(ID);
            mesh.add_colored_rect(rect(-1e9, -50.0, 1e9, 50.0), color);
            // Scaled by two: columns 2 to 5 and rows 4 to 7, cut at the border.
            let pixels = paint(&renderer, 2.0, rect(1.0, 2.0, 3.0, 90.0), mesh);
            for (index, pixel) in pixels.iter().enumerate() {
                let inside = (2..6).contains(&(index % 8)) && index / 8 >= 4;
                assert_eq!(*pixel, if inside { 0xff0000 } else { 0 }, "pixel {index}");
            }
        }
    }

    #[test]
    fn shapes_beyond_the_window_are_not_drawn() {
        let renderer = renderer([1, 1], vec![Color32::WHITE], TextureOptions::LINEAR);
        for (x, y) in [(20.0, 0.0), (-20.0, 0.0), (0.0, 20.0), (0.0, -20.0)] {
            let mut mesh = Mesh::with_texture(ID);
            mesh.add_colored_rect(rect(x, y, x + 9.0, y + 9.0), Color32::RED);
            assert_eq!(paint(&renderer, 1.0, Rect::EVERYTHING, mesh), vec![0; 64]);
        }
    }

    #[test]
    fn textures_are_mapped_and_patched() {
        let (r, g, b, w) = (Color32::RED, Color32::GREEN, Color32::BLUE, Color32::WHITE);
        let mut renderer = renderer([2, 2], vec![r, g, b, r], TextureOptions::NEAREST);
        let patch = ColorImage::new([1, 1], vec![w]);
        renderer.set(ID, &ImageDelta::partial([1, 1], patch, TextureOptions::NEAREST));
        let mut mesh = Mesh::with_texture(ID);
        mesh.add_rect_with_uv(rect(0.0, 0.0, 8.0, 8.0), rect(0.0, 0.0, 1.0, 1.0), w);
        let pixels = paint(&renderer, 1.0, Rect::EVERYTHING, mesh);
        assert_eq!([pixels[0], pixels[7]], [0xff0000, 0x00ff00]);
        assert_eq!([pixels[56], pixels[63], pixels[36]], [0x0000ff, 0xffffff, 0xffffff]);
    }

    #[test]
    fn linear_textures_are_interpolated() {
        let pixels = vec![Color32::BLACK, Color32::WHITE];
        let renderer = renderer([2, 1], pixels, TextureOptions::LINEAR);
        let mut mesh = Mesh::with_texture(ID);
        mesh.add_rect_with_uv(rect(0.0, 0.0, 8.0, 8.0), rect(0.0, 0.0, 1.0, 1.0), Color32::WHITE);
        let row: Vec<u32> = paint(&renderer, 1.0, Rect::EVERYTHING, mesh)[..8]
            .iter()
            .map(|pixel| pixel & 255)
            .collect();
        assert_eq!(row, [0, 0, 32, 96, 159, 223, 255, 255]);
    }
}
