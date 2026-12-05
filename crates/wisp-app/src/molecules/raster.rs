//! Window-independent orthographic 3D rendering. Analytic spheres/capsules
//! share a per-pixel depth buffer, so bonds and atoms occlude one another in
//! actual depth order. Radii are display choices, not chemical measurements.
use super::{
    chemistry::{BondQuery, DATIVE, HYDROGEN},
    Atom, Structure,
};
use anyhow::{ensure, Result};
mod cartoon;

const MAX_PIXELS: usize = 2 * 1024 * 1024;
const MAX_FRAGMENTS: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// Translation in shares of the shorter viewport dimension.
    pub pan: [f32; 2],
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.,
            pitch: 0.,
            zoom: 1.,
            pan: [0.; 2],
        }
    }
}
impl Camera {
    pub fn rotate(&mut self, dx: f32, dy: f32) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.yaw = (self.yaw + dx * 0.01).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + dy * 0.01).rem_euclid(std::f32::consts::TAU);
    }
    pub fn move_by(&mut self, dx: f32, dy: f32, viewport: [f32; 2]) {
        let span = viewport[0].min(viewport[1]);
        if !span.is_finite() || span <= 0. || !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.pan[0] = (self.pan[0] + dx / span).clamp(-4., 4.);
        self.pan[1] = (self.pan[1] + dy / span).clamp(-4., 4.);
    }
    pub fn zoom_by(&mut self, factor: f32, anchor: [f32; 2], viewport: [f32; 2]) {
        let span = viewport[0].min(viewport[1]);
        if !factor.is_finite()
            || factor <= 0.
            || !span.is_finite()
            || span <= 0.
            || anchor.iter().any(|v| !v.is_finite())
        {
            return;
        }
        let next = (self.zoom * factor).clamp(0.1, 20.);
        let ratio = next / self.zoom;
        for i in 0..2 {
            let at = (anchor[i] - viewport[i] / 2.) / span;
            self.pan[i] = (at - (at - self.pan[i]) * ratio).clamp(-4., 4.);
        }
        self.zoom = next;
    }
    fn valid(self) -> bool {
        self.yaw.is_finite()
            && self.pitch.is_finite()
            && (0.1..=20.).contains(&self.zoom)
            && self.pan.iter().all(|v| v.is_finite() && v.abs() <= 4.)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    BallAndStick,
    Backbone,
    Cartoon,
    Diagram,
}
impl Style {
    pub fn initial(model: &Structure) -> Self {
        if model.polymer.is_some() && !model.bonds.is_empty() {
            Self::Cartoon
        } else if super::diagram::available(model) {
            Self::Diagram
        } else {
            Self::BallAndStick
        }
    }
}

#[cfg(feature = "svg")]
pub fn render_png(
    model: &Structure,
    camera: Camera,
    style: Style,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    if style == Style::Diagram {
        super::diagram::png(model, camera, width, height)
    } else {
        render(model, camera, style, width, height)?.png()
    }
}

pub fn preview_size(width: f32, height: f32) -> Option<(u32, u32)> {
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return None;
    }
    let scale = (2048. / width.max(height))
        .min((MAX_PIXELS as f32 / (width * height)).sqrt())
        .min(1.);
    Some((
        (width * scale).floor().max(1.) as u32,
        (height * scale).floor().max(1.) as u32,
    ))
}

pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
impl Raster {
    #[cfg(feature = "svg")]
    pub fn png(self) -> Result<Vec<u8>> {
        let image = image::RgbaImage::from_raw(self.width, self.height, self.rgba)
            .ok_or_else(|| anyhow::anyhow!("Invalid molecular image"))?;
        let mut output = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image).write_to(&mut output, image::ImageFormat::Png)?;
        Ok(output.into_inner())
    }
}

struct Surface {
    image: Raster,
    depth: Vec<f32>,
    fragments: usize,
}
impl Surface {
    fn triangle(
        &mut self,
        p: [[f32; 3]; 3],
        normals: [[f32; 3]; 3],
        colour: [u8; 3],
    ) -> Result<()> {
        let edge = |a: [f32; 3], b: [f32; 3], x: f32, y: f32| {
            (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])
        };
        let area = edge(p[0], p[1], p[2][0], p[2][1]);
        if area.abs() < 0.000001 {
            return Ok(());
        }
        let low = std::array::from_fn(|i| p.iter().map(|p| p[i]).fold(f32::INFINITY, f32::min));
        let high =
            std::array::from_fn(|i| p.iter().map(|p| p[i]).fold(f32::NEG_INFINITY, f32::max));
        let (x0, y0, x1, y1) = self.bounds(low, high)?;
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let weights = [
                    edge(p[1], p[2], px, py) / area,
                    edge(p[2], p[0], px, py) / area,
                    edge(p[0], p[1], px, py) / area,
                ];
                if weights.iter().any(|w| *w < -0.00001) {
                    continue;
                }
                let depth = (0..3).map(|i| weights[i] * p[i][2]).sum();
                let mut normal = cartoon::unit(std::array::from_fn(|axis| {
                    (0..3).map(|i| weights[i] * normals[i][axis]).sum()
                }))
                .unwrap_or([0., 0., 1.]);
                if normal[2] < 0. {
                    normal = normal.map(|v| -v);
                }
                self.pixel(x, y, depth, normal, colour);
            }
        }
        Ok(())
    }
    fn bounds(&mut self, low: [f32; 2], high: [f32; 2]) -> Result<(usize, usize, usize, usize)> {
        let (w, h) = (self.image.width as usize, self.image.height as usize);
        let (x0, y0, x1, y1) = (
            low[0].floor().clamp(0., w as f32) as usize,
            low[1].floor().clamp(0., h as f32) as usize,
            high[0].ceil().clamp(0., w as f32) as usize,
            high[1].ceil().clamp(0., h as f32) as usize,
        );
        self.fragments = self
            .fragments
            .saturating_add(x1.saturating_sub(x0) * y1.saturating_sub(y0));
        ensure!(
            self.fragments <= MAX_FRAGMENTS,
            "Molecular view exceeds the rendering budget; zoom out or use the backbone view"
        );
        Ok((x0, y0, x1, y1))
    }
    fn pixel(&mut self, x: usize, y: usize, depth: f32, normal: [f32; 3], colour: [u8; 3]) {
        let index = y * self.image.width as usize + x;
        if depth <= self.depth[index] {
            return;
        }
        self.depth[index] = depth;
        // View-space light; ambient light keeps back-facing side contours visible.
        let diffuse = (-0.30 * normal[0] - 0.40 * normal[1] + 0.8660254 * normal[2]).max(0.);
        let intensity = 0.30 + 0.70 * diffuse;
        let out = &mut self.image.rgba[index * 4..][..4];
        for c in 0..3 {
            out[c] = (colour[c] as f32 * intensity).round() as u8;
        }
        out[3] = 255;
    }
    fn sphere(&mut self, p: [f32; 3], radius: f32, colour: [u8; 3]) -> Result<()> {
        let (x0, y0, x1, y1) = self.bounds(
            [p[0] - radius, p[1] - radius],
            [p[0] + radius, p[1] + radius],
        )?;
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = (x as f32 + 0.5 - p[0], y as f32 + 0.5 - p[1]);
                let squared = radius * radius - dx * dx - dy * dy;
                if squared < 0. {
                    continue;
                }
                let dz = squared.sqrt();
                self.pixel(
                    x,
                    y,
                    p[2] + dz,
                    [dx / radius, dy / radius, dz / radius],
                    colour,
                );
            }
        }
        Ok(())
    }
    fn capsule(
        &mut self,
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
        colours: [[u8; 3]; 2],
    ) -> Result<()> {
        let delta = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let length = delta.iter().map(|v| v * v).sum::<f32>().sqrt();
        if length < 0.0001 {
            return self.sphere(a, radius, colours[0]);
        }
        let u = delta.map(|v| v / length);
        let (x0, y0, x1, y1) = self.bounds(
            [a[0].min(b[0]) - radius, a[1].min(b[1]) - radius],
            [a[0].max(b[0]) + radius, a[1].max(b[1]) + radius],
        )?;
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = (x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]);
                let dot = dx * u[0] + dy * u[1];
                // Solve |q|² - (q·u)² = radius² for the closest (largest-z)
                // intersection of this orthographic camera ray with the cylinder.
                let aa = 1. - u[2] * u[2];
                if aa > 0.000001 {
                    let bb = dot * u[2];
                    let cc = dx * dx + dy * dy - dot * dot - radius * radius;
                    let disc = bb * bb - aa * cc;
                    if disc >= 0. {
                        let dz = (bb + disc.sqrt()) / aa;
                        let along = dot + dz * u[2];
                        if (0.0..=length).contains(&along) {
                            let normal = [
                                (dx - u[0] * along) / radius,
                                (dy - u[1] * along) / radius,
                                (dz - u[2] * along) / radius,
                            ];
                            self.pixel(
                                x,
                                y,
                                a[2] + dz,
                                normal,
                                colours[usize::from(along > length / 2.)],
                            );
                        }
                    }
                }
                // Rounded end caps also cover bonds seen straight down their axis.
                for (end, colour) in [(a, colours[0]), (b, colours[1])] {
                    let (dx, dy) = (x as f32 + 0.5 - end[0], y as f32 + 0.5 - end[1]);
                    let squared = radius * radius - dx * dx - dy * dy;
                    if squared >= 0. {
                        let dz = squared.sqrt();
                        self.pixel(
                            x,
                            y,
                            end[2] + dz,
                            [dx / radius, dy / radius, dz / radius],
                            colour,
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

fn colour(atom: &Atom) -> [u8; 3] {
    match atom.element.to_ascii_uppercase().as_str() {
        "H" => [235, 235, 235],
        "N" => [65, 100, 235],
        "O" => [235, 55, 55],
        "S" => [235, 210, 50],
        "P" => [240, 145, 40],
        "F" | "CL" => [65, 200, 90],
        "BR" => [175, 80, 55],
        "I" => [150, 90, 190],
        _ => [145, 160, 180],
    }
}
fn chain_colour(chain: &str) -> [u8; 3] {
    let index = chain
        .bytes()
        .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize))
        % 6;
    [
        [80, 170, 230],
        [230, 130, 70],
        [150, 200, 75],
        [190, 100, 220],
        [220, 80, 130],
        [70, 205, 180],
    ][index]
}

/// A transparent raster suitable for a native image layer. All geometry is
/// supplied by the caller; this function performs no IO or network access.
pub fn render(
    model: &Structure,
    camera: Camera,
    style: Style,
    width: u32,
    height: u32,
) -> Result<Raster> {
    ensure!(
        style != Style::Diagram,
        "Use the chemical diagram renderer for 2D labels"
    );
    let count = width as usize * height as usize;
    ensure!(
        width > 0
            && height > 0
            && width <= 2048
            && height <= 2048
            && count <= MAX_PIXELS
            && camera.valid(),
        "Invalid molecular viewport"
    );
    let (full, full_bonds) = model.geometry();
    ensure!(
        !full.is_empty()
            && full.len() <= super::MAX_SPATIAL_ATOMS
            && full.iter().all(|a| a
                .position
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1_000_000.)),
        "Invalid molecular geometry"
    );
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for atom in full {
        for i in 0..3 {
            low[i] = low[i].min(atom.position[i]);
            high[i] = high[i].max(atom.position[i]);
        }
    }
    let centre = std::array::from_fn::<_, 3, _>(|i| (low[i] + high[i]) / 2.);
    let extent = full
        .iter()
        .map(|a| {
            (0..3)
                .map(|i| (a.position[i] - centre[i]).powi(2))
                .sum::<f32>()
                .sqrt()
        })
        .fold(0., f32::max)
        + 0.6;
    let span = width.min(height) as f32;
    let mut fit = span * 0.45 / extent.max(1.);
    if let Some(chemistry) = &model.chemistry {
        ensure!(
            chemistry.valid_attachment_orders(full.len(), full_bonds),
            "Invalid attachment-order annotations"
        );
        for group in &chemistry.attachment_orders {
            for &(neighbour, number) in &group.sites {
                let (a, b) = (full[group.atom].position, full[neighbour].position);
                let radius = (0..3)
                    .map(|i| (a[i] + (b[i] - a[i]) * 0.35 - centre[i]).powi(2))
                    .sum::<f32>()
                    .sqrt()
                    + 0.4;
                fit = fit
                    .min(
                        (width as f32 * 0.45
                            - super::chemistry::AttachmentOrder::width(number) * 6.
                            - 16.)
                            .max(1.)
                            / radius,
                    )
                    .min((height as f32 * 0.45 - 24.).max(1.) / radius);
            }
        }
        ensure!(
            chemistry.valid_attachment_points(full.len()),
            "Invalid attachment-point annotations"
        );
        for (label, atom) in chemistry.atoms.iter().zip(full) {
            if label.attachment_point.is_none() {
                continue;
            }
            let radius = (0..3)
                .map(|i| (atom.position[i] - centre[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            fit = fit.min((height as f32 * 0.45 - 24.).max(1.) / (radius + 0.4));
        }
        for node in chemistry.link_nodes.iter().take(129) {
            let Some(atom) = full.get(node.atom) else {
                continue;
            };
            // A rotation-independent bound around this annotated atom. Reserve
            // the maximum billboard size, without shrinking unrelated models.
            let radius = (0..3)
                .map(|i| (atom.position[i] - centre[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            fit = fit
                .min((width as f32 * 0.45 - node.range_width() * 6. - 2.).max(1.) / radius.max(0.1))
                .min((height as f32 * 0.45 - 16.).max(1.) / (radius + 0.5));
        }
    }
    let scale = fit * camera.zoom;
    let (sy, cy, sp, cp) = (
        camera.yaw.sin(),
        camera.yaw.cos(),
        camera.pitch.sin(),
        camera.pitch.cos(),
    );
    let project = |p: [f32; 3]| {
        let [x, y, z] = std::array::from_fn(|i| p[i] - centre[i]);
        let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
        let (y, z) = (y * cp - z * sp, y * sp + z * cp);
        [
            width as f32 / 2. + camera.pan[0] * span + x * scale,
            height as f32 / 2. + camera.pan[1] * span - y * scale,
            z * scale,
        ]
    };
    let backbone = style == Style::Backbone && model.trace;
    let (atoms, bonds) = if backbone {
        (model.atoms.as_slice(), model.bonds.as_slice())
    } else {
        model.geometry()
    };
    ensure!(
        bonds.len() <= 500_000
            && bonds
                .iter()
                .all(|(a, b)| *a < atoms.len() && *b < atoms.len()),
        "Invalid molecular bonds"
    );
    let points: Vec<_> = atoms.iter().map(|a| project(a.position)).collect();
    ensure!(
        model
            .chemistry
            .as_ref()
            .is_none_or(|c| c.valid_link_nodes(atoms.len(), bonds)),
        "Invalid link node annotations"
    );
    ensure!(
        model
            .chemistry
            .as_ref()
            .is_none_or(|c| c.valid_attachments(atoms.len(), bonds.len())),
        "Invalid multi-endpoint annotations"
    );
    ensure!(
        model
            .chemistry
            .as_ref()
            .is_none_or(|c| c.valid_bond_display(&model.orders)),
        "Invalid bond display options"
    );
    ensure!(
        model
            .chemistry
            .as_ref()
            .is_none_or(|c| c.valid_bond_topology(model.bonds.len())),
        "Invalid bond topology labels"
    );
    let mut surface = Surface {
        image: Raster {
            width,
            height,
            rgba: vec![0; count * 4],
        },
        depth: vec![f32::NEG_INFINITY; count],
        fragments: 0,
    };
    if !backbone {
        if let Some(chemistry) = &model.chemistry {
            for group in &chemistry.attachments {
                let (a, b) = bonds[group.bond];
                let centre =
                    std::array::from_fn::<_, 3, _>(|axis| (points[a][axis] + points[b][axis]) / 2.);
                let radius = (scale * 0.02).max(0.45);
                let colours = [group.mode.colour(); 2];
                for &atom in &group.atoms {
                    let p = points[atom];
                    let at = |t: f32| {
                        std::array::from_fn::<_, 3, _>(|axis| {
                            centre[axis] + (p[axis] - centre[axis]) * t
                        })
                    };
                    if group.mode.dashed() {
                        for i in 0..6 {
                            surface.capsule(
                                at(i as f32 / 6.),
                                at((i as f32 + 0.6) / 6.),
                                radius,
                                colours,
                            )?;
                        }
                    } else {
                        surface.capsule(centre, p, radius, colours)?;
                    }
                    let ring = |i: usize| {
                        let angle = std::f32::consts::TAU * i as f32 / 32.;
                        [
                            p[0] + angle.cos() * scale * 0.42,
                            p[1] + angle.sin() * scale * 0.42,
                            p[2],
                        ]
                    };
                    for i in 0..32 {
                        if !group.mode.dashed() || i % 4 < 2 {
                            surface.capsule(ring(i), ring(i + 1), radius, colours)?;
                        }
                    }
                }
            }
        }
    }
    for (index, &(a, b)) in bonds.iter().enumerate() {
        let colours = if backbone {
            [chain_colour(&atoms[a].chain), chain_colour(&atoms[b].chain)]
        } else {
            [colour(&atoms[a]), colour(&atoms[b])]
        };
        let order = if backbone {
            1
        } else if let Some(spatial) = &model.spatial {
            spatial.orders.get(index).copied().unwrap_or(1)
        } else {
            model.orders.get(index).copied().unwrap_or(1)
        };
        let dx = points[b][0] - points[a][0];
        let dy = points[b][1] - points[a][1];
        let length = (dx * dx + dy * dy).sqrt();
        let perpendicular = if length > 0.001 {
            [-dy / length, dx / length]
        } else {
            [1., 0.]
        };
        if !backbone {
            if let Some(chem) = &model.chemistry {
                let middle =
                    std::array::from_fn::<_, 3, _>(|axis| (points[a][axis] + points[b][axis]) / 2.);
                let at = |p: [f32; 2]| {
                    [
                        middle[0] + perpendicular[0] * scale * 0.5 + p[0] * scale * 0.18,
                        middle[1] + perpendicular[1] * scale * 0.5 + p[1] * scale * 0.18,
                        middle[2],
                    ]
                };
                for outline in chem.topology(index).outlines() {
                    for pair in outline.windows(2) {
                        surface.capsule(
                            at(pair[0]),
                            at(pair[1]),
                            (scale * 0.025).max(0.5),
                            [[107, 114, 128]; 2],
                        )?;
                    }
                }
            }
        }
        if order == HYDROGEN {
            for i in 0..10 {
                let t = (i as f32 + 0.5) / 10.;
                let point = std::array::from_fn::<_, 3, _>(|axis| {
                    points[a][axis] + (points[b][axis] - points[a][axis]) * t
                });
                surface.sphere(point, (scale * 0.045).max(0.65), [71, 120, 141])?;
            }
            continue;
        }
        if let Some(query) = BondQuery::from_order(order) {
            let at = |t: f32, offset: f32| {
                let mut p = std::array::from_fn::<_, 3, _>(|axis| {
                    points[a][axis] + (points[b][axis] - points[a][axis]) * t
                });
                p[0] += perpendicular[0] * offset * scale * 0.16;
                p[1] += perpendicular[1] * offset * scale * 0.16;
                p
            };
            let radius = (scale * 0.07).max(0.6);
            for &(from, to, offset, dashed) in query.strokes() {
                if dashed {
                    for i in 0..5 {
                        let start = from + (to - from) * (i as f32 + 0.1) / 5.;
                        let end = from + (to - from) * (i as f32 + 0.6) / 5.;
                        surface.capsule(
                            at(start, offset),
                            at(end, offset),
                            radius,
                            [[107, 114, 128]; 2],
                        )?;
                    }
                } else {
                    surface.capsule(
                        at(from, offset),
                        at(to, offset),
                        radius,
                        [[107, 114, 128]; 2],
                    )?;
                }
            }
            continue;
        }
        let offsets: &[f32] = match order {
            2 | 4 => &[-0.16, 0.16],
            3 => &[-0.25, 0., 0.25],
            _ => &[0.],
        };
        for (line, offset) in offsets.iter().enumerate() {
            let shift = |p: [f32; 3]| {
                [
                    p[0] + perpendicular[0] * offset * scale,
                    p[1] + perpendicular[1] * offset * scale,
                    p[2],
                ]
            };
            let (from, to) = (shift(points[a]), shift(points[b]));
            let radius = (scale
                * if backbone {
                    0.22
                } else if matches!(order, 2..=4) {
                    0.08
                } else {
                    0.12
                })
            .max(0.6);
            if order == 4 && line == 1 {
                for (start, end) in [(0.15, 0.30), (0.425, 0.575), (0.70, 0.85)] {
                    let at = |fraction: f32| {
                        std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * fraction)
                    };
                    surface.capsule(at(start), at(end), radius, colours)?;
                }
            } else {
                surface.capsule(from, to, radius, colours)?;
            }
            if order == DATIVE && length > 1. {
                // A projected arrowhead remains outside the acceptor sphere.
                // Its depth follows the bond so foreground atoms still occlude it.
                let atom_radius = scale
                    * if atoms[b].element.eq_ignore_ascii_case("H") {
                        0.18
                    } else {
                        0.30
                    };
                let tip_fraction = (1. - (atom_radius + radius * 1.5) / length).clamp(0.5, 0.85);
                let head = (scale * 0.4).min(length * 0.22);
                let at = |t: f32| {
                    std::array::from_fn::<_, 3, _>(|axis| from[axis] + (to[axis] - from[axis]) * t)
                };
                let tip = at(tip_fraction);
                let base = at(tip_fraction - head / length);
                for sign in [-1., 1.] {
                    let start = [
                        base[0] + perpendicular[0] * head * 0.5 * sign,
                        base[1] + perpendicular[1] * head * 0.5 * sign,
                        base[2],
                    ];
                    surface.capsule(start, tip, radius, [colours[1]; 2])?;
                }
            }
        }
    }
    for (atom, p) in atoms.iter().zip(points) {
        let radius = scale
            * if backbone {
                0.24
            } else if atom.element.eq_ignore_ascii_case("H") {
                0.18
            } else {
                0.30
            };
        surface.sphere(
            p,
            radius.max(0.75),
            if backbone {
                chain_colour(&atom.chain)
            } else {
                colour(atom)
            },
        )?;
    }
    if !backbone {
        if let Some(chemistry) = &model.chemistry {
            for group in &chemistry.attachment_orders {
                for &(neighbour, number) in &group.sites {
                    let (a, b) = (
                        project(atoms[group.atom].position),
                        project(atoms[neighbour].position),
                    );
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let length = d[0].hypot(d[1]).max(0.001);
                    let font = (scale * 0.25).clamp(9., 12.);
                    let width = super::chemistry::AttachmentOrder::width(number);
                    let offset = scale * 0.4 + font * 0.9;
                    let p = [
                        a[0] + d[0] * 0.35 - d[1] / length * offset,
                        a[1] + d[1] * 0.35 + d[0] / length * offset,
                        // A screen annotation must remain legible when a long
                        // site number overlaps another atom in the projection.
                        (extent + 1.) * scale + 16.,
                    ];
                    let at = |q: [f32; 2]| {
                        [
                            p[0] + (q[0] - width / 2.) * font,
                            p[1] + (q[1] - 0.5) * font,
                            p[2],
                        ]
                    };
                    for stroke in super::chemistry::AttachmentOrder::strokes(number) {
                        surface.capsule(at(stroke[0]), at(stroke[1]), 0.55, [[170, 65, 100]; 2])?;
                    }
                    let outline = [
                        [-0.25, -0.25],
                        [width + 0.25, -0.25],
                        [width + 0.25, 1.25],
                        [-0.25, 1.25],
                        [-0.25, -0.25],
                    ];
                    for edge in outline.windows(2) {
                        surface.capsule(at(edge[0]), at(edge[1]), 0.65, [[170, 65, 100]; 2])?;
                    }
                }
            }
            for (label, atom) in chemistry.atoms.iter().zip(atoms) {
                let Some(point) = label.attachment_point else {
                    continue;
                };
                let p = project(atom.position);
                let size = (scale * 0.22).clamp(5., 9.);
                let at = |q: [f32; 2]| {
                    [
                        p[0] + q[0] * size,
                        p[1] - scale * 0.4 - size * 1.5 + q[1] * size,
                        p[2],
                    ]
                };
                for outline in point.outlines() {
                    for edge in outline.windows(2) {
                        surface.capsule(at(edge[0]), at(edge[1]), 0.65, [[170, 65, 100]; 2])?;
                    }
                }
            }
            for node in &chemistry.link_nodes {
                let inside = project(atoms[node.atom].position);
                for &out in &node.outside {
                    let outside = project(atoms[out].position);
                    if let Some(bracket) = super::chemistry::LinkNode::bracket(
                        [inside[0], inside[1]],
                        [outside[0], outside[1]],
                        (scale * 0.25).max(3.),
                    ) {
                        let at =
                            |p: [f32; 2]| [p[0], p[1], inside[2] + (outside[2] - inside[2]) / 3.];
                        for pair in bracket.windows(2) {
                            surface.capsule(at(pair[0]), at(pair[1]), 0.7, [[96, 64, 145]; 2])?;
                        }
                    }
                }
                let (width, strokes) = node.range_strokes();
                let font = (scale * 0.3).clamp(8., 12.);
                let at = |p: [f32; 2]| {
                    [
                        inside[0] + (p[0] - width / 2.) * font,
                        inside[1] + scale * 0.5 + 3. + p[1] * font,
                        inside[2],
                    ]
                };
                for stroke in strokes {
                    surface.capsule(at(stroke[0]), at(stroke[1]), 0.55, [[96, 64, 145]; 2])?;
                }
            }
        }
    }
    if style == Style::Cartoon {
        cartoon::draw(&mut surface, model, &project)?;
    }
    Ok(surface.image)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_orders_spatial_boxes_stay_closed_after_fractional_panning() {
        let mut m = super::super::molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-orders-v3000.mol"
        ))
        .unwrap();
        m.atoms.truncate(2);
        m.bonds.truncate(1);
        m.orders.truncate(1);
        let c = m.chemistry.as_mut().unwrap();
        c.atoms.truncate(2);
        c.bonds.truncate(1);
        c.bond_topology.truncate(1);
        c.bond_display.truncate(1);
        c.attachment_orders.truncate(1);
        c.attachment_orders[0].sites = vec![(0, 1)];
        for shift in [0., 0.25, 0.5, 0.75] {
            let image = render(
                &m,
                Camera {
                    pan: [shift / 240., shift / 240.],
                    ..Default::default()
                },
                Style::BallAndStick,
                320,
                240,
            )
            .unwrap();
            let rose = |x: usize, y: usize| {
                let p = &image.rgba[(y * 320 + x) * 4..][..4];
                p[3] > 20 && p[0] > p[2] && p[2] > p[1]
            };
            let pixels: Vec<_> = (0..240)
                .flat_map(|y| (0..320).filter_map(move |x| rose(x, y).then_some((x, y))))
                .collect();
            let x0 = pixels.iter().map(|p| p.0).min().unwrap();
            let x1 = pixels.iter().map(|p| p.0).max().unwrap();
            let y0 = pixels.iter().map(|p| p.1).min().unwrap();
            let y1 = pixels.iter().map(|p| p.1).max().unwrap();
            assert!(x1 - x0 >= 6 && y1 - y0 >= 9);
            for y in y0 + 1..y1 {
                assert!(
                    (x0..=x0 + 1).any(|x| rose(x, y)),
                    "missing left box edge at pan {shift}"
                );
                assert!(
                    (x1 - 1..=x1).any(|x| rose(x, y)),
                    "missing right box edge at pan {shift}"
                );
            }
            for x in x0 + 1..x1 {
                assert!(
                    (y0..=y0 + 1).any(|y| rose(x, y)),
                    "missing top box edge at pan {shift}"
                );
                assert!(
                    (y1 - 1..=y1).any(|y| rose(x, y)),
                    "missing bottom box edge at pan {shift}"
                );
            }
        }
    }
    #[test]
    fn attachment_orders_spatial_member_numbers_change_without_mutating_geometry() {
        let mut m = super::super::molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-orders-v3000.mol"
        ))
        .unwrap();
        let before = m.clone();
        let original = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
            .unwrap()
            .rgba;
        assert_eq!(m, before);
        m.chemistry.as_mut().unwrap().attachment_orders[0].sites[0].1 = 3;
        assert_ne!(
            original,
            render(&m, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba
        );
        assert_eq!(m.atoms, before.atoms);
        assert_eq!(m.bonds, before.bonds);
        m.chemistry.as_mut().unwrap().attachment_orders[0].sites[0].0 = 4;
        assert!(render(&m, Camera::default(), Style::BallAndStick, 320, 240).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn attachment_orders_native_pngs_keep_short_and_long_site_numbers_visible() {
        let source = include_str!("../../tests/fixtures/molecules/attachment-orders-v3000.mol");
        let mut flat = super::super::molfile(source).unwrap();
        for a in &mut flat.atoms {
            a.position[2] = 0.;
        }
        let mut long = flat.clone();
        long.chemistry.as_mut().unwrap().attachment_orders[0].sites[0].1 = u32::MAX;
        let mut cases = vec![("source", flat), ("long", long)];
        #[cfg(feature = "native-chemistry")]
        cases.push((
            "generated",
            super::super::parse("orders.mol", source).unwrap(),
        ));
        for (case, m) in cases.drain(..) {
            for (width, height) in [(320, 240), (640, 480)] {
                for (name, style) in [
                    ("diagram", Style::Diagram),
                    ("spatial", Style::BallAndStick),
                ] {
                    let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                    let image = image::load_from_memory(&png).unwrap().to_rgba8();
                    let mut rose = 0;
                    for (x, y, p) in image.enumerate_pixels() {
                        if p[3] > 20 && p[0] > p[2] && p[2] > p[1] && p[0] < 230 {
                            rose += 1;
                            assert!(
                                x > 1 && x < width - 2 && y > 1 && y < height - 2,
                                "clipped {case}/{name} at {x},{y}"
                            );
                        }
                    }
                    assert!(rose > 15, "missing {case}/{name} member-site labels");
                    if std::env::var_os("WISP_ATTACHMENT_ORDERS_PREVIEW").is_some() {
                        std::fs::write(
                            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                                "../../target/native-attachment-orders-{case}-{name}-{width}.png"
                            )),
                            png,
                        )
                        .unwrap();
                    }
                }
            }
        }
    }
    #[test]
    fn attachment_points_spatial_badges_distinguish_first_second_and_both() {
        use super::super::chemistry::AttachmentPoint::{Both, First, Second};
        let mut m = super::super::molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-points-v3000.mol"
        ))
        .unwrap();
        let mut images = Vec::new();
        for point in [First, Second, Both] {
            m.chemistry.as_mut().unwrap().atoms[0].attachment_point = Some(point);
            let before = m.clone();
            let pixels = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba;
            assert!(!images.contains(&pixels));
            images.push(pixels);
            assert_eq!(m, before);
        }
    }

    #[test]
    fn attachment_points_limits_apply_to_parsers_and_external_renderer_models() {
        let input = |count| {
            let mut text = format!("Attachment sites\nWisp\n\n  0  0  0  0  0  0  0  0  0  0999 V3000\nM  V30 BEGIN CTAB\nM  V30 COUNTS {count} 0 0 0 0\nM  V30 BEGIN ATOM\n");
            for i in 0..count {
                text.push_str(&format!(
                    "M  V30 {} C {} {} 0 0 ATTCHPT=1\n",
                    i + 1,
                    i % 16,
                    i / 16
                ));
            }
            text.push_str("M  V30 END ATOM\nM  V30 END CTAB\nM  END\n");
            text
        };
        let mut m = super::super::molfile(&input(128)).unwrap();
        assert!(super::super::molfile(&input(129)).is_none());
        m.atoms.push(m.atoms[0].clone());
        let c = m.chemistry.as_mut().unwrap();
        c.atoms.push(c.atoms[0].clone());
        assert!(render(&m, Camera::default(), Style::BallAndStick, 320, 240).is_err());
        assert!(super::super::diagram::svg(&m, Camera::default(), 320, 240).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn attachment_points_native_pngs_keep_site_labels_and_bonds_visible() {
        let source = include_str!("../../tests/fixtures/molecules/attachment-points-v3000.mol");
        let mut flat = super::super::molfile(source).unwrap();
        for a in &mut flat.atoms {
            a.position[2] = 0.;
        }
        let mut cases = vec![("source", flat)];
        #[cfg(feature = "native-chemistry")]
        cases.push((
            "generated",
            super::super::parse("sites.mol", source).unwrap(),
        ));
        for (case, m) in cases.drain(..) {
            for (width, height) in [(320, 240), (640, 480)] {
                for (name, style) in [
                    ("diagram", Style::Diagram),
                    ("spatial", Style::BallAndStick),
                ] {
                    let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                    let image = image::load_from_memory(&png).unwrap().to_rgba8();
                    let mut rose = 0;
                    for (x, y, p) in image.enumerate_pixels() {
                        if p[3] > 20 && p[0] > p[2] && p[2] > p[1] && p[0] < 230 {
                            rose += 1;
                            assert!(
                                x > 1 && x < width - 2 && y > 1 && y < height - 2,
                                "clipped {case}/{name} at {x},{y}"
                            );
                        }
                    }
                    assert!(rose > 15, "missing {case}/{name} site marks");
                    if std::env::var_os("WISP_ATTACHMENT_POINTS_PREVIEW").is_some() {
                        std::fs::write(
                            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                                "../../target/native-attachment-points-{case}-{name}-{width}.png"
                            )),
                            png,
                        )
                        .unwrap();
                    }
                }
            }
        }
    }
    #[test]
    fn dative_spatial_arrowheads_preserve_direction_and_original_geometry() {
        let source = include_str!("../../tests/fixtures/molecules/dative-v2000.mol");
        let model = crate::molecules::parse("dative.mol", source).unwrap();
        let mut reverse = model.clone();
        reverse.bonds[0] = (1, 0);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let forward = render(&model, camera, Style::BallAndStick, 320, 240).unwrap();
        let back = render(&reverse, camera, Style::BallAndStick, 320, 240).unwrap();
        assert_ne!(forward.rgba, back.rgba);
        let mut spatial = model.clone();
        spatial.spatial = Some(crate::molecules::Geometry {
            atoms: reverse.atoms.clone(),
            bonds: reverse.bonds.clone(),
            orders: reverse.orders.clone(),
        });
        assert_eq!(
            render(&spatial, camera, Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba,
            back.rgba
        );
        let mut ordinary = model.clone();
        ordinary.orders[0] = 1;
        assert_ne!(
            forward.rgba,
            render(&ordinary, camera, Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn dative_native_pngs_keep_arrows_labels_and_distinct_platin_isomers() {
        let source = include_str!("../../tests/fixtures/molecules/cisplatin-dative-v3000.mol");
        let model = crate::molecules::parse("cis.mol", source).unwrap();
        // Supplied trans geometry also works in SVG-only headless builds;
        // perception/generation from SMILES is tested at the native boundary.
        let mut trans = model.clone();
        let point = trans.atoms[2].position;
        trans.atoms[2].position = trans.atoms[3].position;
        trans.atoms[3].position = point;
        for (width, height) in [(320, 240), (640, 480)] {
            for (name, style) in [("diagram", Style::Diagram), ("space", Style::BallAndStick)] {
                let png = render_png(&model, Camera::default(), style, width, height).unwrap();
                assert_ne!(
                    png,
                    render_png(&trans, Camera::default(), style, width, height).unwrap()
                );
                assert_eq!(image::load_from_memory(&png).unwrap().width(), width);
                if std::env::var_os("WISP_DATIVE_PREVIEW").is_some() {
                    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-dative-{name}-{width}.png"));
                    std::fs::write(path, png).unwrap();
                }
            }
        }
    }
    #[cfg(all(feature = "svg", feature = "native-chemistry"))]
    #[test]
    fn cx_dative_native_pngs_match_explicit_arrows_in_both_views() {
        let cx = super::super::parse(
            "cx.smi",
            include_str!("../../tests/fixtures/molecules/cisplatin-cx.smi"),
        )
        .unwrap();
        let arrows = super::super::parse(
            "arrows.smi",
            include_str!("../../tests/fixtures/molecules/cisplatin-dative.smi"),
        )
        .unwrap();
        for (width, height) in [(320, 240), (640, 480)] {
            for (name, style) in [("diagram", Style::Diagram), ("space", Style::BallAndStick)] {
                let png = render_png(&cx, Camera::default(), style, width, height).unwrap();
                assert_eq!(
                    png,
                    render_png(&arrows, Camera::default(), style, width, height).unwrap()
                );
                assert_eq!(image::load_from_memory(&png).unwrap().width(), width);
                if std::env::var_os("WISP_CX_DATIVE_PREVIEW").is_some() {
                    std::fs::write(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join(format!("../../target/native-cx-dative-{name}-{width}.png")),
                        png,
                    )
                    .unwrap();
                }
            }
        }
    }
    #[cfg(all(feature = "svg", feature = "native-chemistry"))]
    #[test]
    fn cx_coordinates_native_pngs_keep_supplied_orientation_and_original_space() {
        let planar = super::super::parse(
            "p.smi",
            include_str!("../../tests/fixtures/molecules/cx-coordinates-planar.smi"),
        )
        .unwrap();
        let spatial = super::super::parse(
            "s.smi",
            include_str!("../../tests/fixtures/molecules/cx-coordinates-spatial.smi"),
        )
        .unwrap();
        let mut rotated = planar.clone();
        for atom in &mut rotated.atoms {
            let [x, y, z] = atom.position;
            atom.position = [-y, x, z];
        }
        let mut original = spatial.clone();
        let geometry = original.spatial.take().unwrap();
        original.atoms = geometry.atoms;
        original.bonds = geometry.bonds;
        original.orders = geometry.orders;
        for (width, height) in [(320, 240), (640, 480)] {
            let png =
                render_png(&planar, Camera::default(), Style::Diagram, width, height).unwrap();
            assert_ne!(
                png,
                render_png(&rotated, Camera::default(), Style::Diagram, width, height).unwrap()
            );
            let space = render_png(
                &spatial,
                Camera::default(),
                Style::BallAndStick,
                width,
                height,
            )
            .unwrap();
            assert_eq!(
                space,
                render_png(
                    &original,
                    Camera::default(),
                    Style::BallAndStick,
                    width,
                    height
                )
                .unwrap()
            );
            if std::env::var_os("WISP_CX_COORDINATES_PREVIEW").is_some() {
                for (name, bytes) in [("diagram", png), ("space", space)] {
                    std::fs::write(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                            "../../target/native-cx-coordinates-{name}-{width}.png"
                        )),
                        bytes,
                    )
                    .unwrap();
                }
            }
        }
    }
    #[cfg(feature = "svg")]
    #[test]
    fn cx_labels_native_pngs_show_aliases_only_in_chemical_diagrams() {
        let model = super::super::parse(
            "labels.smi",
            include_str!("../../tests/fixtures/molecules/cx-atom-labels.smi"),
        )
        .unwrap();
        let mut plain = model.clone();
        for atom in &mut plain.chemistry.as_mut().unwrap().atoms {
            atom.alias = None;
        }
        let mut no_values = model.clone();
        for atom in &mut no_values.chemistry.as_mut().unwrap().atoms {
            atom.value = None;
        }
        for (width, height) in [(320, 240), (640, 480)] {
            let png = render_png(&model, Camera::default(), Style::Diagram, width, height).unwrap();
            assert_ne!(
                png,
                render_png(&plain, Camera::default(), Style::Diagram, width, height).unwrap()
            );
            assert_eq!(
                png,
                render_png(&no_values, Camera::default(), Style::Diagram, width, height).unwrap()
            );
            assert_eq!(
                render_png(
                    &model,
                    Camera::default(),
                    Style::BallAndStick,
                    width,
                    height
                )
                .unwrap(),
                render_png(
                    &plain,
                    Camera::default(),
                    Style::BallAndStick,
                    width,
                    height
                )
                .unwrap()
            );
            if std::env::var_os("WISP_CX_LABELS_PREVIEW").is_some() {
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-cx-labels-{width}.png")),
                    png,
                )
                .unwrap();
            }
        }
        let long =
            super::super::parse("long.smi", &format!("CC |${};R$|", "标签".repeat(30))).unwrap();
        let png = render_png(&long, Camera::default(), Style::Diagram, 320, 240).unwrap();
        let pixels = image::load_from_memory(&png).unwrap().to_rgba8();
        let mut ink = 0;
        for (x, y, pixel) in pixels.enumerate_pixels() {
            if pixel.0[..3].iter().any(|&v| v < 245) {
                ink += 1;
                assert!(
                    x > 1 && x < 318 && y > 1 && y < 238,
                    "clipped label at {x},{y}"
                );
            }
        }
        assert!(ink > 20);
    }

    #[test]
    fn link_nodes_spatial_brackets_and_ranges_do_not_expand_geometry() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        let before = m.clone();
        let pixels = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
            .unwrap()
            .rgba;
        assert_eq!(m, before);
        m.chemistry.as_mut().unwrap().link_nodes[0].max = 5;
        assert_ne!(
            pixels,
            render(&m, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba
        );
        m.chemistry.as_mut().unwrap().link_nodes[0].outside[0] = 4;
        assert!(render(&m, Camera::default(), Style::BallAndStick, 320, 240).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn link_nodes_native_pngs_keep_ranges_visible_at_preview_sizes() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        let mut flat = super::super::molfile(source).unwrap();
        for a in &mut flat.atoms {
            a.position[2] = 0.;
        }
        let mut long = flat.clone();
        long.chemistry.as_mut().unwrap().link_nodes[0].max = u32::MAX;
        let mut cases = vec![("source", flat), ("long", long)];
        #[cfg(feature = "native-chemistry")]
        cases.push((
            "generated",
            super::super::parse("links.mol", source).unwrap(),
        ));
        for (case, m) in cases.drain(..) {
            for (width, height) in [(320, 240), (640, 480)] {
                for (name, style) in [
                    ("diagram", Style::Diagram),
                    ("spatial", Style::BallAndStick),
                ] {
                    let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                    let image = image::load_from_memory(&png).unwrap().to_rgba8();
                    if style == Style::Diagram {
                        let svg = super::super::diagram::svg(&m, Camera::default(), width, height)
                            .unwrap();
                        // A long range used to erase the neighbouring bonds
                        // through an over-wide atom-label background.
                        for path in svg.split("<path d=\"").skip(1).take(m.bonds.len()) {
                            let values: Vec<f32> = path
                                .split('"')
                                .next()
                                .unwrap()
                                .split_whitespace()
                                .filter_map(|s| s.parse().ok())
                                .collect();
                            assert_eq!(values.len(), 4);
                            let x = ((values[0] + values[2]) / 2.).round() as u32;
                            let y = ((values[1] + values[3]) / 2.).round() as u32;
                            assert!(
                                (x.saturating_sub(1)..=(x + 1).min(width - 1)).any(|px| {
                                    (y.saturating_sub(1)..=(y + 1).min(height - 1)).any(|py| {
                                        let p = image.get_pixel(px, py);
                                        p[3] > 200 && p.0[..3].iter().all(|c| *c < 115)
                                    })
                                }),
                                "hidden bond in {case}/{width} near {x},{y}"
                            );
                        }
                    }
                    let mut purple = 0;
                    for (x, y, p) in image.enumerate_pixels() {
                        if p[3] > 20 && p[0] > p[1] && p[2] > p[0] && p[0] < 180 {
                            purple += 1;
                            assert!(
                                x > 1 && x < width - 2 && y > 1 && y < height - 2,
                                "clipped {case}/{name} at {x},{y}"
                            );
                        }
                    }
                    assert!(purple > 15, "missing {case}/{name} brackets or range");
                    if std::env::var_os("WISP_LINK_NODES_PREVIEW").is_some() {
                        std::fs::write(
                            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                                "../../target/native-link-nodes-{case}-{name}-{width}.png"
                            )),
                            png,
                        )
                        .unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn multi_attachment_spatial_modes_are_distinct_and_invalid_members_are_refused() {
        use crate::molecules::chemistry::AttachmentMode::{All, Any};
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        let mut images = Vec::new();
        for mode in [All, Any] {
            for group in &mut m.chemistry.as_mut().unwrap().attachments {
                group.mode = mode;
            }
            let before = m.clone();
            let image = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba;
            assert!(!images.contains(&image));
            images.push(image);
            assert_eq!(m, before);
        }
        m.chemistry.as_mut().unwrap().attachments[0].atoms[0] = 11;
        assert!(render(&m, Camera::default(), Style::BallAndStick, 320, 240).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn multi_attachment_native_pngs_show_guides_at_narrow_and_wide_sizes() {
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        let mut flat = super::super::molfile(source).unwrap();
        for a in &mut flat.atoms {
            a.position[2] = 0.;
        }
        let mut cases = vec![("source", flat)];
        #[cfg(feature = "native-chemistry")]
        cases.push((
            "generated",
            super::super::parse("multi.mol", source).unwrap(),
        ));
        for (case, m) in cases.drain(..) {
            let original = m.clone();
            let mut plain = m.clone();
            plain.chemistry.as_mut().unwrap().attachments.clear();
            for (width, height) in [(320, 240), (640, 480)] {
                for (name, style) in [
                    ("diagram", Style::Diagram),
                    ("spatial", Style::BallAndStick),
                ] {
                    let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                    assert_ne!(
                        png,
                        render_png(&plain, Camera::default(), style, width, height).unwrap()
                    );
                    let image = image::load_from_memory(&png).unwrap().to_rgba8();
                    let mut ink = 0;
                    for (x, y, p) in image.enumerate_pixels() {
                        if p[3] > 20 && p.0[..3].iter().any(|&v| v < 245) {
                            ink += 1;
                            assert!(
                                x > 1 && x < width - 2 && y > 1 && y < height - 2,
                                "clipped {case}/{name} at {x},{y}"
                            );
                        }
                    }
                    assert!(ink > 20);
                    if std::env::var_os("WISP_MULTI_ATTACHMENT_PREVIEW").is_some() {
                        std::fs::write(
                            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                                "../../target/native-multi-attachment-{case}-{name}-{width}.png"
                            )),
                            png,
                        )
                        .unwrap();
                    }
                }
            }
            assert_eq!(m, original);
        }
    }

    #[test]
    fn hydrogen_bonds_spatial_dots_validate_options_and_preserve_source_geometry() {
        use crate::molecules::chemistry::BondDisplay;
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        let m = super::super::molfile(source).unwrap();
        let image = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
            .unwrap()
            .rgba;
        let mut default = m.clone();
        default.chemistry.as_mut().unwrap().bond_display.clear();
        assert_eq!(
            image,
            render(&default, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba
        );
        let mut projected = m.clone();
        projected.spatial = Some(super::super::Geometry {
            atoms: m.atoms.clone(),
            bonds: m.bonds.clone(),
            orders: m.orders.clone(),
        });
        for a in &mut projected.atoms {
            a.position[2] = 0.;
        }
        assert_eq!(
            image,
            render(&projected, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba
        );
        for mutation in 0..2 {
            let mut bad = m.clone();
            match mutation {
                0 => bad.chemistry.as_mut().unwrap().bond_display = vec![BondDisplay::Hydrogen2; 2],
                _ => bad.orders[1] = 1,
            }
            assert!(render(&bad, Camera::default(), Style::BallAndStick, 320, 240).is_err());
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn hydrogen_bonds_native_pngs_keep_dots_distinct_from_covalent_query_and_coordinate_bonds() {
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        for (width, height) in [(320, 240), (640, 480)] {
            for (name, style) in [
                ("diagram", Style::Diagram),
                ("spatial", Style::BallAndStick),
            ] {
                let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                let mut default = m.clone();
                default.chemistry.as_mut().unwrap().bond_display.clear();
                assert_eq!(
                    png,
                    render_png(&default, Camera::default(), style, width, height).unwrap()
                );
                for order in [1, 8, 9] {
                    default.orders.fill(order);
                    assert_ne!(
                        png,
                        render_png(&default, Camera::default(), style, width, height).unwrap()
                    );
                }
                let image = image::load_from_memory(&png).unwrap().to_rgba8();
                let mut blue = 0;
                for (x, y, p) in image.enumerate_pixels() {
                    if p[3] > 20 && p[0] < p[1] && p[1] < p[2] && p[0] < 150 {
                        blue += 1;
                        assert!(x > 1 && x < width - 2 && y > 1 && y < height - 2);
                    }
                }
                assert!(blue > 20, "missing hydrogen dots in {name}");
                if std::env::var_os("WISP_HYDROGEN_BONDS_PREVIEW").is_some() {
                    std::fs::write(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                            "../../target/native-hydrogen-bonds-{name}-{width}.png"
                        )),
                        png,
                    )
                    .unwrap();
                }
            }
        }
    }

    #[test]
    fn bond_topology_spatial_badges_preserve_geometry_and_validate_metadata() {
        use crate::molecules::chemistry::BondTopology;
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        let atoms = m.atoms.clone();
        let bonds = m.bonds.clone();
        let mut images = Vec::new();
        for t in [BondTopology::Any, BondTopology::Ring, BondTopology::Chain] {
            m.chemistry.as_mut().unwrap().bond_topology = vec![t; 5];
            let image = render(&m, Camera::default(), Style::BallAndStick, 320, 240)
                .unwrap()
                .rgba;
            assert!(!images.contains(&image));
            images.push(image);
        }
        assert_eq!(m.atoms, atoms);
        assert_eq!(m.bonds, bonds);
        m.chemistry.as_mut().unwrap().bond_topology = vec![BondTopology::Ring; 4];
        assert!(render(&m, Camera::default(), Style::BallAndStick, 320, 240).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn bond_topology_native_pngs_show_constraints_without_rewriting_order_or_geometry() {
        let source = include_str!("../../tests/fixtures/molecules/bond-topology-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        let mut plain = m.clone();
        plain.chemistry.as_mut().unwrap().bond_topology.clear();
        for (width, height) in [(320, 240), (640, 480)] {
            for (name, style) in [
                ("diagram", Style::Diagram),
                ("spatial", Style::BallAndStick),
            ] {
                let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                assert_ne!(
                    png,
                    render_png(&plain, Camera::default(), style, width, height).unwrap()
                );
                let image = image::load_from_memory(&png).unwrap().to_rgba8();
                let mut ink = 0;
                for (x, y, p) in image.enumerate_pixels() {
                    if p[3] > 20 && p.0[..3].iter().any(|&v| v < 245) {
                        ink += 1;
                        assert!(
                            x > 1 && x < width - 2 && y > 1 && y < height - 2,
                            "clipped {name} at {x},{y}"
                        );
                    }
                }
                assert!(ink > 20);
                if std::env::var_os("WISP_BOND_TOPOLOGY_PREVIEW").is_some() {
                    std::fs::write(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                            "../../target/native-bond-topology-{name}-{width}.png"
                        )),
                        png,
                    )
                    .unwrap();
                }
            }
        }
        assert_eq!(m.atoms, plain.atoms);
        assert_eq!(m.bonds, plain.bonds);
        assert_eq!(m.orders, plain.orders);
    }

    #[test]
    fn query_bonds_spatial_pixels_distinguish_predicates_and_preserve_original_types() {
        let mut m = model(
            vec![atom([-2., 0., 0.], "C"), atom([2., 0., 0.], "O")],
            vec![(0, 1)],
        );
        let mut images = Vec::new();
        for order in 1..=10 {
            m.orders[0] = order;
            let image = render(&m, Camera::default(), Style::BallAndStick, 320, 180)
                .unwrap()
                .rgba;
            assert!(
                !images.contains(&image),
                "order {order} must remain distinguishable"
            );
            images.push(image.clone());
            m.spatial = Some(super::super::Geometry {
                atoms: m.atoms.clone(),
                bonds: m.bonds.clone(),
                orders: vec![order],
            });
            m.orders[0] = 1;
            assert_eq!(
                render(&m, Camera::default(), Style::BallAndStick, 320, 180)
                    .unwrap()
                    .rgba,
                image
            );
            m.spatial = None;
        }
        m.orders[0] = 8;
        let camera = Camera {
            yaw: 0.8,
            pitch: 0.35,
            zoom: 1.5,
            ..Camera::default()
        };
        assert_ne!(
            render(&m, camera, Style::BallAndStick, 320, 180)
                .unwrap()
                .rgba,
            images[7]
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn query_bonds_native_pngs_show_all_alternatives_in_both_views() {
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol");
        let mut m = super::super::molfile(source).unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        let mut ordinary = m.clone();
        ordinary.orders.fill(1);
        for (width, height) in [(320, 240), (640, 480)] {
            for (name, style) in [
                ("diagram", Style::Diagram),
                ("spatial", Style::BallAndStick),
            ] {
                let png = render_png(&m, Camera::default(), style, width, height).unwrap();
                assert_ne!(
                    png,
                    render_png(&ordinary, Camera::default(), style, width, height).unwrap()
                );
                let image = image::load_from_memory(&png).unwrap().to_rgba8();
                assert_eq!(image.dimensions(), (width, height));
                let mut ink = 0;
                for (x, y, p) in image.enumerate_pixels() {
                    if p[3] > 20 && p.0[..3].iter().any(|&v| v < 245) {
                        ink += 1;
                        assert!(
                            x > 1 && x < width - 2 && y > 1 && y < height - 2,
                            "clipped {name} at {x},{y}"
                        );
                    }
                }
                assert!(ink > 20);
                if std::env::var_os("WISP_QUERY_BONDS_PREVIEW").is_some() {
                    std::fs::write(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                            "../../target/native-query-bonds-{name}-{width}.png"
                        )),
                        png,
                    )
                    .unwrap();
                }
            }
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn atom_list_native_pngs_draw_lists_without_changing_spatial_atoms() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v3000.mol")
            .replace("[C,N] 1 1 1 0", "[C,N] 1 1 0 0")
            .replace("\"NOT [N,O]\" -1 -1 1 0", "\"NOT [N,O]\" -1 -1 0 0")
            .replace("[Cl] -1 1 -1 0", "[Cl] -1 1 0 0")
            .replace("\"NOT [F]\" 1 -1 -1 0", "\"NOT [F]\" 1 -1 0 0");
        let m = super::super::parse("lists.mol", &source).unwrap();
        let mut bare = m.clone();
        for a in &mut bare.chemistry.as_mut().unwrap().atoms[1..] {
            a.atom_list = None;
            a.query = Some(super::super::chemistry::AtomQuery::Any);
        }
        for (width, height) in [(320, 240), (640, 480)] {
            let camera = Camera::default();
            let svg = super::super::diagram::svg(&m, camera, width, height).unwrap();
            for label in ["[C,N]", "NOT [N,O]", "[Cl]", "NOT [F]"] {
                assert!(svg.contains(&format!(">{label}</text>")), "{label}");
            }
            let png = render_png(&m, camera, Style::Diagram, width, height).unwrap();
            assert_ne!(
                png,
                render_png(&bare, camera, Style::Diagram, width, height).unwrap()
            );
            assert_eq!(
                render_png(&m, camera, Style::BallAndStick, width, height).unwrap(),
                render_png(&bare, camera, Style::BallAndStick, width, height).unwrap()
            );
            let image = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(image.dimensions(), (width, height));
            let mut ink = 0;
            for (x, y, p) in image.enumerate_pixels() {
                if p.0[..3].iter().any(|&v| v < 245) {
                    ink += 1;
                    assert!(
                        x > 1 && x < width - 2 && y > 1 && y < height - 2,
                        "clipped at {x},{y}"
                    );
                }
            }
            assert!(ink > 20);
            if std::env::var_os("WISP_ATOM_LIST_PREVIEW").is_some() {
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-atom-list-{width}.png")),
                    png,
                )
                .unwrap();
            }
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn rgroup_native_pngs_show_all_usage_numbers_without_changing_spatial_atoms() {
        let source = include_str!("../../tests/fixtures/molecules/rgroup-v3000.mol")
            .replace("R# 1 1 1 0", "R# 1 1 0 0")
            .replace("R# -1 -1 1 0", "R# -1 -1 0 0")
            .replace("R# -1 1 -1 0", "R# -1 1 0 0")
            .replace("R7 1 -1 -1 0", "R7 1 -1 0 0");
        let model = super::super::parse("groups.mol", &source).unwrap();
        let mut bare = model.clone();
        for a in &mut bare.chemistry.as_mut().unwrap().atoms {
            a.r_groups.clear();
        }
        for (width, height) in [(320, 240), (640, 480)] {
            let camera = Camera::default();
            let svg = super::super::diagram::svg(&model, camera, width, height).unwrap();
            for label in ["R", "3", "7", "12", "R#"] {
                assert!(svg.contains(&format!(">{label}</text>")), "{label}");
            }
            let png = render_png(&model, camera, Style::Diagram, width, height).unwrap();
            assert_ne!(
                png,
                render_png(&bare, camera, Style::Diagram, width, height).unwrap()
            );
            assert_eq!(
                render_png(&model, camera, Style::BallAndStick, width, height).unwrap(),
                render_png(&bare, camera, Style::BallAndStick, width, height).unwrap()
            );
            assert_eq!(
                image::load_from_memory(&png)
                    .unwrap()
                    .to_rgba8()
                    .dimensions(),
                (width, height)
            );
            if std::env::var_os("WISP_RGROUP_PREVIEW").is_some() {
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-rgroup-{width}.png")),
                    png,
                )
                .unwrap();
            }
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn query_atoms_native_pngs_keep_query_labels_distinct_from_spatial_spheres() {
        use crate::molecules::chemistry::AtomQuery;
        let source = include_str!("../../tests/fixtures/molecules/query-atoms-v3000.mol")
            .replace("20 * 1 1 1 0", "20 * 1 1 0 0")
            .replace("30 A -1 -1 1 0", "30 A -1 -1 0 0")
            .replace("40 Q -1 1 -1 0", "40 Q -1 1 0 0")
            .replace("50 R 1 -1 -1 0", "50 R 1 -1 0 0");
        let model = super::super::parse("query.mol", &source).unwrap();
        let mut unlabelled = model.clone();
        for label in &mut unlabelled.chemistry.as_mut().unwrap().atoms[1..] {
            label.query = Some(AtomQuery::Any);
        }
        for (width, height) in [(320, 240), (640, 480)] {
            let mut camera = Camera::default();
            camera.zoom_by(
                1.2,
                [width as f32 / 2., height as f32 / 2.],
                [width as f32, height as f32],
            );
            let svg = super::super::diagram::svg(&model, camera, width, height).unwrap();
            for symbol in ["*", "A", "Q", "R"] {
                assert!(svg.contains(&format!(">{symbol}</text>")));
            }
            let png = render_png(&model, camera, Style::Diagram, width, height).unwrap();
            assert_ne!(
                png,
                render_png(&unlabelled, camera, Style::Diagram, width, height).unwrap()
            );
            let pixels = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!(pixels.dimensions(), (width, height));
            assert!(pixels.pixels().any(|p| p.0[..3].iter().any(|&v| v < 150)));
            assert_eq!(
                render_png(&model, camera, Style::BallAndStick, width, height).unwrap(),
                render_png(&unlabelled, camera, Style::BallAndStick, width, height).unwrap()
            );
            if std::env::var_os("WISP_QUERY_ATOMS_PREVIEW").is_some() {
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-query-atoms-{width}.png")),
                    png,
                )
                .unwrap();
            }
        }
    }
    #[test]
    fn native_cartoon_triangles_and_atoms_share_depth_independent_of_draw_order() {
        let surface = || Surface {
            image: Raster {
                width: 100,
                height: 100,
                rgba: vec![0; 40_000],
            },
            depth: vec![f32::NEG_INFINITY; 10_000],
            fragments: 0,
        };
        let face = |z| [[20., 20., z], [80., 20., z], [50., 80., z]];
        for z in [-8., 8.] {
            let mut first = surface();
            first
                .triangle(face(z), [[0., 0., 1.]; 3], [240, 50, 50])
                .unwrap();
            first.sphere([50., 45., 0.], 4., [40, 60, 240]).unwrap();
            let mut second = surface();
            second.sphere([50., 45., 0.], 4., [40, 60, 240]).unwrap();
            second
                .triangle(face(z), [[0., 0., 1.]; 3], [240, 50, 50])
                .unwrap();
            assert_eq!(first.image.rgba, second.image.rgba);
            let centre = pixel(&first.image, 50, 45);
            assert_eq!(centre[0] > centre[2], z > 0.);
            let mut reversed = surface();
            let mut points = face(z);
            points.swap(0, 2);
            reversed
                .triangle(points, [[0., 0., -1.]; 3], [240, 50, 50])
                .unwrap();
            reversed.sphere([50., 45., 0.], 4., [40, 60, 240]).unwrap();
            assert_eq!(pixel(&first.image, 50, 45), pixel(&reversed.image, 50, 45));
        }
    }
    fn atom(p: [f32; 3], e: &str) -> Atom {
        Atom {
            position: p,
            element: e.into(),
            chain: "A".into(),
        }
    }
    fn model(atoms: Vec<Atom>, bonds: Vec<(usize, usize)>) -> Structure {
        let n = atoms.len();
        Structure::plain(atoms, bonds, false, n)
    }
    fn pixel(image: &Raster, x: usize, y: usize) -> &[u8] {
        &image.rgba[(y * image.width as usize + x) * 4..][..4]
    }
    #[test]
    fn native_structure_depth_is_independent_of_atom_order_and_changes_when_rotated() {
        let atoms = vec![atom([0., 0., -1.], "O"), atom([0., 0., 1.], "N")];
        let first = render(
            &model(atoms.clone(), vec![]),
            Camera::default(),
            Style::BallAndStick,
            120,
            120,
        )
        .unwrap();
        let opposite = render(
            &model(atoms.iter().cloned().rev().collect(), vec![]),
            Camera::default(),
            Style::BallAndStick,
            120,
            120,
        )
        .unwrap();
        assert_eq!(first.rgba, opposite.rgba);
        let p = pixel(&first, 60, 60);
        assert!(p[2] > p[0] && p[3] == 255);
        let turned = render(
            &model(atoms, vec![]),
            Camera {
                yaw: std::f32::consts::PI,
                ..Camera::default()
            },
            Style::BallAndStick,
            120,
            120,
        )
        .unwrap();
        let p = pixel(&turned, 60, 60);
        assert!(p[0] > p[2]);
    }
    #[test]
    fn native_structure_bonds_and_atoms_share_depth_and_capsules_cover_axial_views() {
        let mut surface = Surface {
            image: Raster {
                width: 80,
                height: 80,
                rgba: vec![0; 80 * 80 * 4],
            },
            depth: vec![f32::NEG_INFINITY; 80 * 80],
            fragments: 0,
        };
        surface.sphere([40., 40., 0.], 10., [255, 0, 0]).unwrap();
        surface
            .capsule([20., 40., 20.], [60., 40., 20.], 3., [[0, 0, 255]; 2])
            .unwrap();
        assert!(pixel(&surface.image, 40, 40)[2] > 0 && pixel(&surface.image, 40, 40)[0] == 0);
        surface
            .capsule([40., 40., -20.], [40., 40., 30.], 3., [[0, 255, 0]; 2])
            .unwrap();
        assert!(pixel(&surface.image, 40, 40)[1] > 0);
    }
    #[test]
    fn native_structure_camera_keeps_rotation_scale_and_zoom_anchor_stable() {
        let mut camera = Camera::default();
        camera.zoom_by(2., [75., 50.], [100., 100.]);
        assert_eq!(camera.zoom, 2.);
        assert_eq!(camera.pan, [-0.25, 0.]);
        camera.zoom_by(0.5, [75., 50.], [100., 100.]);
        assert_eq!(camera, Camera::default());
        camera.rotate(0., 400.);
        assert!(camera.pitch > 1.5);
        camera.move_by(10., -20., [100., 200.]);
        assert_eq!(camera.pan, [0.1, -0.2]);
        let saved = camera;
        camera.rotate(f32::NAN, 0.);
        camera.zoom_by(f32::INFINITY, [0.; 2], [100.; 2]);
        assert_eq!(camera, saved);
        assert_eq!(preview_size(4000., 2000.), Some((2048, 1024)));
        assert!(preview_size(f32::NAN, 50.).is_none());
    }
    #[test]
    fn native_structure_renderer_bounds_corrupt_geometry_and_expensive_views() {
        let mut m = model(vec![atom([0.; 3], "C")], vec![]);
        assert!(render(&m, Camera::default(), Style::BallAndStick, 4096, 4096).is_err());
        m.bonds.push((0, 4));
        assert!(render(&m, Camera::default(), Style::BallAndStick, 50, 50).is_err());
        m.bonds.clear();
        m.atoms[0].position[1] = f32::NAN;
        assert!(render(&m, Camera::default(), Style::BallAndStick, 50, 50).is_err());
        let m = model(vec![atom([0.; 3], "C"); 100], vec![]);
        assert!(render(
            &m,
            Camera {
                zoom: 20.,
                ..Camera::default()
            },
            Style::BallAndStick,
            800,
            800
        )
        .is_err());
    }
    #[test]
    fn native_structure_backbone_is_an_explicit_view_not_a_replacement_for_full_atoms() {
        let mut m = model(
            vec![atom([-1., 0., 0.], "C"), atom([1., 0., 0.], "C")],
            vec![(0, 1)],
        );
        m.trace = true;
        m.spatial = Some(super::super::Geometry {
            atoms: vec![
                atom([-1., 0., 0.], "C"),
                atom([1., 0., 0.], "C"),
                atom([0., 1., 0.], "O"),
            ],
            bonds: vec![(0, 1), (0, 2)],
            orders: vec![1, 1],
        });
        let full = render(&m, Camera::default(), Style::BallAndStick, 240, 180).unwrap();
        let trace = render(&m, Camera::default(), Style::Backbone, 240, 180).unwrap();
        assert_ne!(full.rgba, trace.rgba);
        assert!(full
            .rgba
            .chunks_exact(4)
            .any(|p| p[0] > 100 && u16::from(p[0]) > u16::from(p[2]) * 2));
        #[cfg(feature = "svg")]
        if std::env::var_os("WISP_STRUCTURE_PREVIEW").is_some() {
            std::fs::write(
                "../../target/native-structure-full.png",
                full.png().unwrap(),
            )
            .unwrap();
            std::fs::write(
                "../../target/native-structure-backbone.png",
                trace.png().unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn native_structure_explicit_double_triple_and_aromatic_bonds_stay_distinct() {
        let mut m = model(
            vec![atom([-1., 0., 0.], "C"), atom([1., 0., 0.], "O")],
            vec![(0, 1)],
        );
        let mut images = Vec::new();
        for order in 1..=4 {
            m.orders[0] = order;
            images.push(
                render(&m, Camera::default(), Style::BallAndStick, 240, 180)
                    .unwrap()
                    .rgba,
            );
            // A generated diagram must not turn the original 3D double/triple
            // bonds into single bonds when its geometry is stored separately.
            m.spatial = Some(super::super::Geometry {
                atoms: m.atoms.clone(),
                bonds: m.bonds.clone(),
                orders: m.orders.clone(),
            });
            assert_eq!(
                render(&m, Camera::default(), Style::BallAndStick, 240, 180)
                    .unwrap()
                    .rgba,
                *images.last().unwrap()
            );
            m.spatial = None;
        }
        for a in 0..4 {
            for b in a + 1..4 {
                assert_ne!(images[a], images[b]);
            }
        }
    }
}
