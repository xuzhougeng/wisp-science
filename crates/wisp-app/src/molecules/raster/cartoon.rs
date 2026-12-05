//! Native smooth ribbons/tubes in the same depth buffer as atoms and bonds.
//! Catmull-Rom interpolation and transported carbonyl/base frames remain in
//! molecular coordinates, so rotating the camera never changes ribbon geometry.
use super::Surface;
use crate::molecules::{
    polymer::{Kind, Secondary},
    Structure,
};
use anyhow::{ensure, Result};
const SIDES: usize = 8;
const MAX_TRIANGLES: usize = 1_000_000;
type V = [f32; 3];
fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V, s: f32) -> V {
    a.map(|x| x * s)
}
fn dot(a: V, b: V) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(super) fn unit(v: V) -> Option<V> {
    let n = dot(v, v).sqrt();
    (n.is_finite() && n > 0.00001).then(|| mul(v, 1. / n))
}
fn mix(a: V, b: V, t: f32) -> V {
    add(mul(a, 1. - t), mul(b, t))
}
fn curve(p: [V; 4], t: f32) -> (V, V) {
    let mut position = [0.; 3];
    let mut tangent = [0.; 3];
    for k in 0..3 {
        let [a, b, c, d] = p.map(|v| v[k]);
        let v1 = c - a;
        let v2 = 2. * a - 5. * b + 4. * c - d;
        let v3 = -a + 3. * b - 3. * c + d;
        position[k] = 0.5 * (2. * b + v1 * t + v2 * t * t + v3 * t * t * t);
        tangent[k] = 0.5 * (v1 + 2. * v2 * t + 3. * v3 * t * t);
    }
    (
        position,
        unit(tangent)
            .or_else(|| unit(sub(p[2], p[1])))
            .unwrap_or([1., 0., 0.]),
    )
}
fn side(tangent: V, guide: Option<V>, previous: Option<V>) -> V {
    let perpendicular = |v| unit(sub(v, mul(tangent, dot(v, tangent))));
    let mut side = guide
        .and_then(perpendicular)
        .or_else(|| previous.and_then(perpendicular))
        .unwrap_or_else(|| {
            let axis = if tangent[2].abs() < 0.8 {
                [0., 0., 1.]
            } else {
                [0., 1., 0.]
            };
            unit(cross(tangent, axis)).unwrap_or([0., 0., 1.])
        });
    if previous.is_some_and(|p| dot(side, p) < 0.) {
        side = mul(side, -1.);
    }
    side
}
fn spectrum(t: f32) -> [u8; 3] {
    let stops = [
        [65., 90., 235.],
        [40., 185., 225.],
        [65., 205., 110.],
        [235., 215., 55.],
        [235., 65., 50.],
    ];
    let x = t.clamp(0., 1.) * 4.;
    let i = (x.floor() as usize).min(3);
    let f = x - i as f32;
    std::array::from_fn(|k| (stops[i][k] * (1. - f) + stops[i + 1][k] * f).round() as u8)
}
struct Ring {
    points: [V; SIDES],
    normals: [V; SIDES],
    centre: V,
    tangent: V,
}
fn ring(p: V, tangent: V, side: V, width: f32, height: f32, project: &impl Fn(V) -> V) -> Ring {
    let up = unit(cross(tangent, side)).unwrap_or([0., 0., 1.]);
    let centre = project(p);
    let mut points = [[0.; 3]; SIDES];
    let mut normals = [[0.; 3]; SIDES];
    for i in 0..SIDES {
        let angle = i as f32 * std::f32::consts::TAU / SIDES as f32;
        let (s, c) = angle.sin_cos();
        points[i] = project(add(p, add(mul(side, c * width), mul(up, s * height))));
        let normal = unit(add(mul(side, c / width), mul(up, s / height))).unwrap_or(up);
        normals[i] = unit(sub(project(add(p, normal)), centre)).unwrap_or([0., 0., 1.]);
    }
    Ring {
        points,
        normals,
        centre,
        tangent: unit(sub(project(add(p, tangent)), centre)).unwrap_or([1., 0., 0.]),
    }
}
fn triangle(
    surface: &mut Surface,
    vertices: [V; 3],
    normals: [V; 3],
    colour: [u8; 3],
    triangles: &mut usize,
) -> Result<()> {
    *triangles += 1;
    ensure!(
        *triangles <= MAX_TRIANGLES,
        "Molecular cartoon exceeds the geometry budget; use the backbone view"
    );
    surface.triangle(vertices, normals, colour)
}
fn cap(
    surface: &mut Surface,
    ring: &Ring,
    forward: bool,
    colour: [u8; 3],
    triangles: &mut usize,
) -> Result<()> {
    let normal = mul(ring.tangent, if forward { 1. } else { -1. });
    for i in 0..SIDES {
        triangle(
            surface,
            [ring.centre, ring.points[i], ring.points[(i + 1) % SIDES]],
            [normal; 3],
            colour,
            triangles,
        )?;
    }
    Ok(())
}
pub(super) fn draw(
    surface: &mut Surface,
    model: &Structure,
    project: &impl Fn(V) -> V,
) -> Result<()> {
    let Some(polymer) = model.polymer.as_ref() else {
        return Ok(());
    };
    let residues = &polymer.residues;
    let atoms = &model.atoms;
    ensure!(
        model.trace
            && atoms.len() == residues.len()
            && atoms.len() <= super::super::MAX_SPATIAL_ATOMS
            && atoms.iter().all(|a| a
                .position
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1_000_000.))
            && residues.iter().all(|r| r
                .guide
                .is_none_or(|v| v.iter().all(|v| v.is_finite() && v.abs() <= 2_000_000.))),
        "Invalid molecular backbone"
    );
    let mut links = vec![false; atoms.len().saturating_sub(1)];
    for &(a, b) in &model.bonds {
        ensure!(
            a < links.len() && b == a + 1 && !links[a] && residues[a].kind == residues[b].kind,
            "Invalid molecular backbone"
        );
        links[a] = true;
    }
    let steps = (500_000usize / (model.bonds.len().max(1) * SIDES * 2)).clamp(1, 8);
    let mut triangles = 0;
    let mut start = 0;
    while start < atoms.len() {
        let mut end = start;
        while end < links.len() && links[end] {
            end += 1;
        }
        if end == start {
            start += 1;
            continue;
        }
        let dimensions = |i: usize| {
            if residues[i].kind == Kind::Nucleic {
                return (0.65, 0.16);
            }
            match residues[i].secondary {
                Secondary::Helix => (0.72, 0.14),
                Secondary::Sheet => (
                    if i == end || residues[i + 1].secondary != Secondary::Sheet {
                        0.03
                    } else {
                        0.85
                    },
                    0.12,
                ),
                Secondary::Coil => (0.20, 0.20),
            }
        };
        let mut previous = None::<Ring>;
        let mut direction = None;
        for a in start..end {
            let b = a + 1;
            let points = [
                atoms[a.saturating_sub(1).max(start)].position,
                atoms[a].position,
                atoms[b].position,
                atoms[(b + 1).min(end)].position,
            ];
            for sample in usize::from(a != start)..=steps {
                let t = sample as f32 / steps as f32;
                let (p, tangent) = curve(points, t);
                let guide = match (residues[a].guide, residues[b].guide) {
                    (Some(x), Some(mut y)) => {
                        if dot(x, y) < 0. {
                            y = mul(y, -1.);
                        }
                        Some(mix(x, y, t))
                    }
                    (x, y) => x.or(y),
                };
                let side = side(tangent, guide, direction);
                direction = Some(side);
                let (w0, h0) = dimensions(a);
                let (w1, h1) = dimensions(b);
                let mut width = w0 * (1. - t) + w1 * t;
                if residues[a].kind == Kind::Protein
                    && residues[a].secondary == Secondary::Sheet
                    && residues[b].secondary == Secondary::Sheet
                    && (b == end || residues[b + 1].secondary != Secondary::Sheet)
                {
                    width = 1.35 * (1. - t) + 0.03 * t;
                }
                let current = ring(p, tangent, side, width, h0 * (1. - t) + h1 * t, project);
                let colour =
                    spectrum((a - start) as f32 / (end - start) as f32 + t / (end - start) as f32);
                if let Some(ref before) = previous {
                    for i in 0..SIDES {
                        let j = (i + 1) % SIDES;
                        triangle(
                            surface,
                            [before.points[i], before.points[j], current.points[j]],
                            [before.normals[i], before.normals[j], current.normals[j]],
                            colour,
                            &mut triangles,
                        )?;
                        triangle(
                            surface,
                            [before.points[i], current.points[j], current.points[i]],
                            [before.normals[i], current.normals[j], current.normals[i]],
                            colour,
                            &mut triangles,
                        )?;
                    }
                } else {
                    cap(surface, &current, false, colour, &mut triangles)?;
                }
                previous = Some(current);
            }
        }
        if let Some(ref last) = previous {
            cap(surface, last, true, spectrum(1.), &mut triangles)?;
        }
        start = end + 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_cartoon_frames_keep_carbonyl_flips_and_straight_segments_stable() {
        let tangent = [1., 0., 0.];
        let initial = side(tangent, Some([0., 1., 0.]), None);
        let reversed = side(tangent, Some([0., -1., 0.]), Some(initial));
        assert!(dot(initial, reversed) > 0.999);
        let parallel = side(tangent, Some(tangent), Some(initial));
        assert!(dot(initial, parallel) > 0.999);
        let fallback = side(tangent, None, None);
        assert!(dot(fallback, tangent).abs() < 0.0001);
        assert!(fallback[1].abs() > 0.999);
        let points = [[-1., 0., 0.], [0., 0., 0.], [1., 0., 0.], [2., 0., 0.]];
        assert_eq!(curve(points, 0.).0, points[1]);
        assert_eq!(curve(points, 1.).0, points[2]);
        for i in 0..=8 {
            let (p, t) = curve(points, i as f32 / 8.);
            assert!((0.0..=1.).contains(&p[0]) && p[1] == 0. && p[2] == 0.);
            assert!(dot(t, tangent) > 0.999);
        }
    }
}
