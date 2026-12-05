//! Native chemical labels and directed bond marks, using existing 2D coordinates.
//! This is a depiction, not a valence/stereochemistry inference engine.
use super::{
    chemistry::{BondMark, BondQuery, Label, DATIVE, HYDROGEN},
    raster::Camera,
    Structure,
};
use anyhow::{ensure, Result};
use std::fmt::Write;

pub const MAX_ATOMS: usize = 2000;
pub fn available(model: &Structure) -> bool {
    let Some(chem) = &model.chemistry else {
        return false;
    };
    let Some(first) = model.atoms.first() else {
        return false;
    };
    !model.trace
        && model.atoms.len() <= MAX_ATOMS
        && model.bonds.len() <= 6000
        && model.atoms.len() == chem.atoms.len()
        && (model.atoms.len() == 1
            || model.atoms.iter().any(|a| {
                (a.position[0] - first.position[0]).hypot(a.position[1] - first.position[1])
                    > 0.0001
            }))
        && model.bonds.len() == chem.bonds.len()
        && model.bonds.len() == model.orders.len()
        && model.atoms.iter().all(|a| {
            a.position
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
                && (a.position[2] - first.position[2]).abs() < 0.001
        })
        && model.bonds.iter().all(|&(a, b)| {
            a < model.atoms.len() && b < model.atoms.len() && a != b && {
                let (a, b) = (model.atoms[a].position, model.atoms[b].position);
                (a[0] - b[0]).hypot(a[1] - b[1]) > 0.0001
            }
        })
}

#[derive(Debug)]
struct Part {
    text: String,
    scale: f32,
    dy: f32,
}
fn parts(element: &str, label: &Label) -> Vec<Part> {
    if let Some(alias) = &label.alias {
        return alias_parts(alias);
    }
    let mut out = Vec::new();
    let mut add = |text, scale, dy| out.push(Part { text, scale, dy });
    if let Some(mass) = label.isotope {
        add(format!("{mass}"), 0.7, -0.4);
    }
    if let Some(list) = &label.atom_list {
        add(list.text(), 1., 0.);
    } else if label.r_groups.is_empty() {
        add(
            label.query.map_or(element, |q| q.symbol()).to_owned(),
            1.,
            0.,
        );
    } else {
        for (i, number) in label.r_groups.iter().enumerate() {
            if i > 0 {
                add(",".into(), 1., 0.);
            }
            add("R".into(), 1., 0.);
            add(number.to_string(), 0.7, 0.25);
        }
    }
    if let Some(h) = label.displayed_hydrogens().filter(|h| *h > 0) {
        if element == "H" && label.isotope.is_none() {
            add((h + 1).to_string(), 0.7, 0.25);
        } else {
            add("H".into(), 1., 0.);
            if h > 1 {
                add(h.to_string(), 0.7, 0.25);
            }
        }
    }
    if label.charge != 0 {
        let sign = if label.charge > 0 { "+" } else { "−" };
        add(
            if label.charge.abs() == 1 {
                sign.into()
            } else {
                format!("{}{sign}", label.charge.abs())
            },
            0.7,
            -0.4,
        );
    }
    if label.radical != 0 {
        add(
            match label.radical {
                1 => ":",
                2 => "•",
                _ => "••",
            }
            .into(),
            0.7,
            -0.4,
        );
    }
    if label.mapping != 0 {
        add(format!(":{}", label.mapping), 0.65, 0.3);
    }
    out
}
/// Chemical sub/superscripts need no HTML renderer. Unrecognized or unbalanced
/// markup remains literal escaped text, rather than disappearing.
fn alias_parts(text: &str) -> Vec<Part> {
    let literal = || {
        vec![Part {
            text: text.to_owned(),
            scale: 1.,
            dy: 0.,
        }]
    };
    let (mut rest, mut out) = (text, Vec::new());
    while let Some(index) = rest.find('<') {
        if index > 0 {
            out.push(Part {
                text: rest[..index].into(),
                scale: 1.,
                dy: 0.,
            });
        }
        rest = &rest[index..];
        let (open, close, dy) = if rest.starts_with("<sub>") {
            ("<sub>", "</sub>", 0.25)
        } else if rest.starts_with("<sup>") {
            ("<sup>", "</sup>", -0.4)
        } else {
            return literal();
        };
        let Some(end) = rest[open.len()..].find(close).map(|i| i + open.len()) else {
            return literal();
        };
        if rest[open.len()..end].contains(['<', '>']) {
            return literal();
        }
        out.push(Part {
            text: rest[open.len()..end].into(),
            scale: 0.7,
            dy,
        });
        rest = &rest[end + close.len()..];
    }
    if !rest.is_empty() {
        out.push(Part {
            text: rest.into(),
            scale: 1.,
            dy: 0.,
        });
    }
    out
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn width(parts: &[Part]) -> f32 {
    parts.iter().map(|p| text_units(&p.text) * p.scale).sum()
}
fn text_units(text: &str) -> f32 {
    text.chars()
        .map(|c| if c.is_ascii() { 0.62 } else { 1. })
        .sum()
}
fn line(svg: &mut String, a: [f32; 2], b: [f32; 2], dash: bool) {
    let _ = write!(
        svg,
        "<path d=\"M {:.3} {:.3} L {:.3} {:.3}\"{} />",
        a[0],
        a[1],
        b[0],
        b[1],
        if dash {
            " stroke-dasharray=\"3 3\""
        } else {
            ""
        }
    );
}

/// Inert SVG generated only from parsed numeric fields and escaped symbols.
/// Pan/zoom are 2D; yaw and pitch never reverse the meaning of a wedge.
pub fn svg(model: &Structure, camera: Camera, w: u32, h: u32) -> Result<String> {
    ensure!(
        available(model),
        "Chemical diagram requires complete, bounded 2D coordinates"
    );
    ensure!(
        w > 0 && h > 0 && w <= 2048 && h <= 2048 && u64::from(w) * u64::from(h) <= 2 * 1024 * 1024,
        "Invalid chemical diagram size"
    );
    ensure!(
        (0.1..=20.).contains(&camera.zoom)
            && camera.pan.iter().all(|v| v.is_finite() && v.abs() <= 4.),
        "Invalid chemical diagram camera"
    );
    let chem = model.chemistry.as_ref().unwrap();
    ensure!(
        chem.valid_attachment_orders(model.atoms.len(), &model.bonds),
        "Invalid attachment-order annotations"
    );
    ensure!(
        chem.valid_attachment_points(model.atoms.len()),
        "Invalid attachment-point annotations"
    );
    ensure!(
        chem.valid_link_nodes(model.atoms.len(), &model.bonds),
        "Invalid link node annotations"
    );
    ensure!(
        chem.valid_attachments(model.atoms.len(), model.bonds.len()),
        "Invalid multi-endpoint annotations"
    );
    ensure!(
        chem.valid_bond_display(&model.orders),
        "Invalid bond display options"
    );
    ensure!(
        chem.valid_bond_topology(model.bonds.len()),
        "Invalid bond topology labels"
    );
    ensure!(
        model
            .atoms
            .iter()
            .zip(&chem.atoms)
            .all(|(a, l)| l.query.is_none() || a.element == "*"),
        "A query atom cannot have an elemental identity"
    );
    let mut stereo = chem
        .stereo_atom_labels()
        .ok_or_else(|| anyhow::anyhow!("Invalid enhanced stereo groups"))?;
    for node in &chem.link_nodes {
        let label = node.label();
        stereo[node.atom] = Some(
            stereo[node.atom]
                .as_ref()
                .map_or(label.clone(), |s| format!("{s}; {label}")),
        );
    }
    ensure!(
        chem.atoms.iter().all(|a| a
            .isotope
            .is_none_or(|n| n.is_finite() && (0. ..=1_000_000.).contains(&n))
            && (-15..=15).contains(&a.charge)
            && a.radical <= 3
            && a.hydrogens.is_none_or(|h| h <= 9)
            && a.inferred_hydrogens.is_none_or(|h| h <= 14)
            && a.valid_r_groups()
            && a.valid_atom_list()
            && [&a.alias, &a.value, &a.ctfile_alias]
                .into_iter()
                .all(|s| s.as_deref().is_none_or(super::chemistry::valid_atom_text)))
            && chem
                .atoms
                .iter()
                .map(|a| a.alias.as_ref().map_or(0, String::len)
                    + a.value.as_ref().map_or(0, String::len)
                    + a.ctfile_alias.as_ref().map_or(0, String::len))
                .sum::<usize>()
                <= 32 * 1024,
        "Invalid chemical labels"
    );
    ensure!(
        model.orders.iter().zip(&chem.bonds).all(|(o, m)| match m {
            BondMark::None => matches!(*o, 1..=10),
            BondMark::Crossed => *o == 2,
            _ => *o == 1,
        }),
        "Invalid chemical bond marks"
    );
    let mut low = [f32::INFINITY; 2];
    let mut high = [f32::NEG_INFINITY; 2];
    for atom in &model.atoms {
        for i in 0..2 {
            low[i] = low[i].min(atom.position[i]);
            high[i] = high[i].max(atom.position[i]);
        }
    }
    let size = [w as f32, h as f32];
    let span = size[0].min(size[1]);
    let mut lengths: Vec<_> = model
        .bonds
        .iter()
        .map(|&(a, b)| {
            let a = model.atoms[a].position;
            let b = model.atoms[b].position;
            (a[0] - b[0]).hypot(a[1] - b[1])
        })
        .collect();
    lengths.sort_by(f32::total_cmp);
    let bond = lengths
        .get(lengths.len() / 2)
        .copied()
        .unwrap_or(1.)
        .max(0.001);
    let mut scale = ((size[0] - 64.).max(1.) / (high[0] - low[0] + bond * 2.))
        .min((size[1] - 64.).max(1.) / (high[1] - low[1] + bond * 2.))
        * camera.zoom;
    let font = (scale * bond * 0.24).clamp(8., 24.) * camera.zoom.sqrt().clamp(0.6, 2.);
    let mut labels: Vec<_> = model
        .atoms
        .iter()
        .zip(&chem.atoms)
        .map(|(a, l)| parts(&a.element, l))
        .collect();
    if !chem.link_nodes.is_empty()
        || !chem.attachment_orders.is_empty()
        || chem.atoms.iter().any(|a| {
            a.alias.is_some()
                || !a.r_groups.is_empty()
                || a.atom_list.is_some()
                || a.attachment_point.is_some()
        })
    {
        // Aliases can be wider than element symbols. Reserve room at Fit and
        // bound each label's width without discarding its text.
        for parts in &mut labels {
            let factor = ((size[0] - 24.).max(1.) * 0.5 / (width(parts) * font).max(1.)).min(1.);
            for part in parts {
                part.scale *= factor;
                part.dy *= factor;
            }
        }
        let padding = labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                (width(l) * font)
                    .max(
                        chem.atoms[i]
                            .attachment_point
                            .map_or(0., |p| text_units(p.label()) * font * 0.65),
                    )
                    .max(
                        stereo[i]
                            .as_ref()
                            .map_or(0., |s| s.chars().count() as f32 * font * 0.65 * 0.62),
                    )
                    / 2.
                    + 12.
            })
            .fold(32., f32::max)
            .max(
                chem.attachment_orders
                    .iter()
                    .flat_map(|g| &g.sites)
                    .map(|(_, n)| {
                        text_units(&super::chemistry::AttachmentOrder::label(*n)) * font * 0.65 / 2.
                            + font * 1.5
                    })
                    .fold(0., f32::max),
            );
        scale = scale
            .min((size[0] - 2. * padding).max(1.) / (high[0] - low[0] + bond * 2.) * camera.zoom);
    }
    let points: Vec<[f32; 2]> = model
        .atoms
        .iter()
        .map(|a| {
            [
                size[0] / 2.
                    + camera.pan[0] * span
                    + (a.position[0] - (low[0] + high[0]) / 2.) * scale,
                size[1] / 2. + camera.pan[1] * span
                    - (a.position[1] - (low[1] + high[1]) / 2.) * scale,
            ]
        })
        .collect();
    let half: Vec<_> = labels
        .iter()
        .map(|l| [width(l) * font / 2. + 3., font * 0.85])
        .collect();
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><rect width=\"100%\" height=\"100%\" fill=\"white\"/><g stroke=\"#253044\" stroke-width=\"{:.3}\" stroke-linecap=\"round\" fill=\"none\">",(font*0.09).clamp(1.,3.));
    for group in &chem.attachments {
        let (a, b) = model.bonds[group.bond];
        let centre = [
            (points[a][0] + points[b][0]) / 2.,
            (points[a][1] + points[b][1]) / 2.,
        ];
        let delta = [points[b][0] - points[a][0], points[b][1] - points[a][1]];
        let length = delta[0].hypot(delta[1]).max(0.001);
        let badge = [
            centre[0] - delta[1] / length * font * 1.6,
            centre[1] + delta[0] / length * font * 1.6,
        ];
        let [r, g, b] = group.mode.colour();
        let colour = format!("#{r:02x}{g:02x}{b:02x}");
        let dash = if group.mode.dashed() {
            " stroke-dasharray=\"4 3\""
        } else {
            ""
        };
        let _ = write!(
            svg,
            "<g stroke=\"{colour}\" stroke-width=\"{:.3}\"{dash}>",
            (font * 0.045).max(0.7)
        );
        for &atom in &group.atoms {
            let p = points[atom];
            line(&mut svg, centre, p, false);
            let _ = write!(
                svg,
                "<ellipse cx=\"{:.3}\" cy=\"{:.3}\" rx=\"{:.3}\" ry=\"{:.3}\"/>",
                p[0],
                p[1],
                half[atom][0] + font * 0.3,
                half[atom][1] + font * 0.2
            );
        }
        svg.push_str("</g>");
        let _ = write!(svg, "<text x=\"{:.3}\" y=\"{:.3}\" stroke=\"none\" fill=\"{colour}\" font-family=\"sans-serif\" font-size=\"{:.3}\" text-anchor=\"middle\">{}</text>", badge[0], badge[1], (font * 0.7).max(8.), group.mode.label());
    }
    for (index, &(a, b)) in model.bonds.iter().enumerate() {
        let (pa, pb) = (points[a], points[b]);
        let delta = [pb[0] - pa[0], pb[1] - pa[1]];
        let length = delta[0].hypot(delta[1]);
        if length < 0.001 {
            continue;
        }
        let unit = [delta[0] / length, delta[1] / length];
        let normal = [-unit[1], unit[0]];
        let edge = |i: usize| {
            (half[i][0] / unit[0].abs())
                .min(half[i][1] / unit[1].abs())
                .min(length * 0.4)
        };
        let start = [pa[0] + unit[0] * edge(a), pa[1] + unit[1] * edge(a)];
        let end = [pb[0] - unit[0] * edge(b), pb[1] - unit[1] * edge(b)];
        let at = |t: f32, offset: f32| {
            [
                start[0] + (end[0] - start[0]) * t + normal[0] * offset,
                start[1] + (end[1] - start[1]) * t + normal[1] * offset,
            ]
        };
        let gap = (font * 0.18).max(1.5);
        let badge = at(0.5, font * 0.75);
        for outline in chem.topology(index).outlines() {
            let _ = write!(
                svg,
                "<path stroke=\"#6b7280\" stroke-width=\"{:.3}\" d=\"",
                (font * 0.06).max(0.8)
            );
            for (i, point) in outline.iter().enumerate() {
                let _ = write!(
                    svg,
                    "{} {:.3} {:.3} ",
                    if i == 0 { "M" } else { "L" },
                    badge[0] + point[0] * font * 0.32,
                    badge[1] + point[1] * font * 0.32
                );
            }
            svg.push_str("Z\"/>");
        }
        if let Some(query) = BondQuery::from_order(model.orders[index]) {
            svg.push_str("<g stroke=\"#6b7280\">");
            for &(from, to, offset, dashed) in query.strokes() {
                line(
                    &mut svg,
                    at(from, offset * gap),
                    at(to, offset * gap),
                    dashed,
                );
            }
            svg.push_str("</g>");
            continue;
        }
        match chem.bonds[index] {
            BondMark::Up => {
                let p = at(1., gap * 1.5);
                let q = at(1., -gap * 1.5);
                let _ = write!(
                    svg,
                    "<path fill=\"#253044\" d=\"M {:.3} {:.3} L {:.3} {:.3} L {:.3} {:.3} Z\"/>",
                    start[0], start[1], p[0], p[1], q[0], q[1]
                );
            }
            BondMark::Down => {
                for i in 1..=7 {
                    let t = i as f32 / 8.;
                    line(&mut svg, at(t, gap * 1.5 * t), at(t, -gap * 1.5 * t), false);
                }
            }
            BondMark::Either => {
                let mut before = start;
                for i in 1..=12 {
                    let p = at(
                        i as f32 / 12.,
                        if i == 12 {
                            0.
                        } else if i % 2 == 0 {
                            -gap
                        } else {
                            gap
                        },
                    );
                    line(&mut svg, before, p, false);
                    before = p;
                }
            }
            BondMark::Crossed => {
                line(&mut svg, at(0., gap), at(1., -gap), false);
                line(&mut svg, at(0., -gap), at(1., gap), false);
            }
            BondMark::None => match model.orders[index] {
                HYDROGEN => {
                    let _ = write!(svg, "<path stroke=\"#47788d\" stroke-dasharray=\"1 5\" d=\"M {:.3} {:.3} L {:.3} {:.3}\"/>", start[0], start[1], end[0], end[1]);
                }
                DATIVE => {
                    line(&mut svg, start, end, false);
                    let head = (font * 0.5).min((end[0] - start[0]).hypot(end[1] - start[1]) * 0.4);
                    let base = [end[0] - unit[0] * head, end[1] - unit[1] * head];
                    line(
                        &mut svg,
                        [
                            base[0] + normal[0] * head * 0.45,
                            base[1] + normal[1] * head * 0.45,
                        ],
                        end,
                        false,
                    );
                    line(
                        &mut svg,
                        [
                            base[0] - normal[0] * head * 0.45,
                            base[1] - normal[1] * head * 0.45,
                        ],
                        end,
                        false,
                    );
                }
                2 => {
                    line(&mut svg, at(0., gap), at(1., gap), false);
                    line(&mut svg, at(0., -gap), at(1., -gap), false);
                }
                3 => {
                    for offset in [-gap * 1.4, 0., gap * 1.4] {
                        line(&mut svg, at(0., offset), at(1., offset), false);
                    }
                }
                4 => {
                    line(&mut svg, at(0., gap), at(1., gap), false);
                    line(&mut svg, at(0., -gap), at(1., -gap), true);
                }
                _ => line(&mut svg, start, end, false),
            },
        }
    }
    for node in &chem.link_nodes {
        for &out in &node.outside {
            if let Some(bracket) =
                super::chemistry::LinkNode::bracket(points[node.atom], points[out], font * 0.65)
            {
                svg.push_str("<g stroke=\"#604091\">");
                for pair in bracket.windows(2) {
                    line(&mut svg, pair[0], pair[1], false);
                }
                svg.push_str("</g>");
            }
        }
    }
    for group in &chem.attachment_orders {
        for &(neighbour, number) in &group.sites {
            let (a, b) = (points[group.atom], points[neighbour]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let length = d[0].hypot(d[1]).max(0.001);
            let p = [
                a[0] + d[0] * 0.35 - d[1] / length * font * 1.2,
                a[1] + d[1] * 0.35 + d[0] / length * font * 1.2,
            ];
            let label = super::chemistry::AttachmentOrder::label(number);
            let width = text_units(&label) * font * 0.65 + 4.;
            let _ = write!(svg,"<g stroke=\"none\"><rect x=\"{:.3}\" y=\"{:.3}\" width=\"{width:.3}\" height=\"{:.3}\" fill=\"white\"/><text x=\"{:.3}\" y=\"{:.3}\" text-anchor=\"middle\" font-family=\"DejaVu Sans Mono,Consolas,monospace\" font-size=\"{:.3}\" fill=\"#aa4164\">{label}</text></g>",p[0]-width/2.,p[1]-font*0.55,font*0.85,p[0],p[1]+font*0.2,font*0.65);
        }
    }
    svg.push_str("</g><g font-family=\"DejaVu Sans Mono,Consolas,monospace\" fill=\"#182438\">");
    for (index, parts) in labels.iter().enumerate() {
        let [x, y] = points[index];
        let [hw, hh] = half[index];
        let _ = write!(
            svg,
            "<rect x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" fill=\"white\"/>",
            x - hw,
            y - hh,
            hw * 2.,
            hh * 2.
        );
        let mut left = x - width(parts) * font / 2.;
        for part in parts {
            let _ = write!(
                svg,
                "<text x=\"{left:.3}\" y=\"{:.3}\" font-size=\"{:.3}\">{}</text>",
                y + font * 0.32 + part.dy * font,
                part.scale * font,
                escape(&part.text)
            );
            left += text_units(&part.text) * part.scale * font;
        }
        if let Some(group) = &stereo[index] {
            // The annotation sits below the atom. Its width must not erase
            // adjacent bonds or neighbouring atom labels at the atom baseline.
            let annotation_width = text_units(group) * font * 0.65 + 4.;
            let _ = write!(svg, "<rect x=\"{:.3}\" y=\"{:.3}\" width=\"{annotation_width:.3}\" height=\"{:.3}\" fill=\"white\"/>", x - annotation_width / 2., y + font * 0.8, font * 0.75);
            let _ = write!(svg, "<text x=\"{x:.3}\" y=\"{:.3}\" font-size=\"{:.3}\" text-anchor=\"middle\" fill=\"#604091\">{}</text>", y + font * 1.35, font * 0.65, escape(group));
        }
        if let Some(point) = chem.atoms[index].attachment_point {
            let label = point.label();
            let aw = text_units(label) * font * 0.65 + 4.;
            let _ = write!(svg, "<rect x=\"{:.3}\" y=\"{:.3}\" width=\"{aw:.3}\" height=\"{:.3}\" fill=\"white\"/><text x=\"{x:.3}\" y=\"{:.3}\" font-size=\"{:.3}\" text-anchor=\"middle\" fill=\"#aa4164\">{label}</text>", x - aw / 2., y - font * 1.8, font * 0.85, y - font * 1.1, font * 0.65);
        }
    }
    svg.push_str("</g></svg>");
    Ok(svg)
}

#[cfg(feature = "svg")]
pub fn png(model: &Structure, camera: Camera, w: u32, h: u32) -> Result<Vec<u8>> {
    crate::svg::Document::parse(svg(model, camera, w, h)?.as_bytes())?.render(w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_orders_diagram_marks_member_site_numbers_without_changing_bond_order() {
        let mut m = crate::molecules::molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-orders-v3000.mol"
        ))
        .unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        let before = m.clone();
        let text = svg(&m, Camera::default(), 320, 240).unwrap();
        assert_eq!(text.matches(">AP1</text>").count(), 2);
        assert_eq!(text.matches(">AP2</text>").count(), 2);
        assert_eq!(text.matches("<path d=").count(), 4);
        assert_eq!(m, before);
        let mut changed = m.clone();
        changed.chemistry.as_mut().unwrap().attachment_orders[0].sites[0].1 = 3;
        assert_ne!(text, svg(&changed, Camera::default(), 320, 240).unwrap());
        changed.chemistry.as_mut().unwrap().attachment_orders[0].sites[0].0 = 4;
        assert!(svg(&changed, Camera::default(), 320, 240).is_err());
    }
    #[test]
    fn attachment_points_diagram_distinguishes_sites_without_changing_atoms_or_bonds() {
        let mut m = crate::molecules::molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-points-v3000.mol"
        ))
        .unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        let before = m.clone();
        let text = svg(&m, Camera::default(), 320, 240).unwrap();
        for label in ["AP1", "AP2", "AP1,2"] {
            assert!(text.contains(&format!(">{label}</text>")));
        }
        assert_eq!(m, before);
        assert_eq!(text.matches("<path d=").count(), 4);
        assert_eq!(m.chemistry.as_ref().unwrap().unresolved_hydrogens(), 3);
    }
    #[test]
    fn link_nodes_diagram_draws_ranges_and_rejects_invalid_boundary_metadata() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        let mut m = crate::molecules::molfile(source).unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        let before = m.clone();
        let text = svg(&m, Camera::default(), 320, 240).unwrap();
        assert!(text.contains(">1–4</text>") && text.contains(">2–3</text>"));
        assert_eq!(text.matches("<g stroke=\"#604091\">").count(), 4);
        assert_eq!(m, before);
        for mutation in 0..3 {
            let mut bad = m.clone();
            let node = &mut bad.chemistry.as_mut().unwrap().link_nodes[0];
            match mutation {
                0 => node.atom = 5,
                1 => node.outside[0] = 4,
                _ => node.max = 0,
            }
            assert!(svg(&bad, Camera::default(), 320, 240).is_err());
        }
    }
    #[test]
    fn multi_attachment_diagram_distinguishes_modes_without_expanding_edges() {
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        let mut m = crate::molecules::molfile(source).unwrap();
        for atom in &mut m.atoms {
            atom.position[2] = 0.;
        }
        let original = m.clone();
        let text = svg(&m, Camera::default(), 640, 480).unwrap();
        assert!(text.contains(">ALL</text>") && text.contains(">ANY</text>"));
        assert_eq!(text.matches("<ellipse ").count(), 6);
        assert_eq!(m, original);
        let mut plain = m.clone();
        plain.chemistry.as_mut().unwrap().attachments.clear();
        assert_ne!(text, svg(&plain, Camera::default(), 640, 480).unwrap());
        for mutation in 0..4 {
            let mut bad = m.clone();
            let c = bad.chemistry.as_mut().unwrap();
            match mutation {
                0 => c.attachments[0].atoms[0] = 11,
                1 => c.attachments[0].bond = 6,
                2 => c.attachments[0].atoms.clear(),
                _ => c.bonds[3] = BondMark::Up,
            }
            assert!(svg(&bad, Camera::default(), 640, 480).is_err());
        }
    }
    #[test]
    fn hydrogen_bonds_diagrams_use_dots_and_reject_invalid_display_and_stereo() {
        use crate::molecules::chemistry::BondDisplay;
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        let mut m = crate::molecules::molfile(source).unwrap();
        for atom in &mut m.atoms {
            atom.position[2] = 0.;
        }
        let text = svg(&m, Camera::default(), 320, 240).unwrap();
        assert_eq!(
            text.matches("stroke=\"#47788d\" stroke-dasharray=\"1 5\"")
                .count(),
            3
        );
        let mut default = m.clone();
        default.chemistry.as_mut().unwrap().bond_display.clear();
        assert_eq!(text, svg(&default, Camera::default(), 320, 240).unwrap());
        for mutation in 0..3 {
            let mut bad = m.clone();
            match mutation {
                0 => bad.chemistry.as_mut().unwrap().bond_display = vec![BondDisplay::Hydrogen1; 2],
                1 => bad.orders[1] = 1,
                _ => bad.chemistry.as_mut().unwrap().bonds[0] = BondMark::Up,
            }
            assert!(svg(&bad, Camera::default(), 320, 240).is_err());
        }
    }
    #[test]
    fn bond_topology_diagrams_distinguish_constraints_and_validate_external_labels() {
        use crate::molecules::chemistry::BondTopology;
        let mut m = parse("plain.smi", "CC").unwrap();
        let base = svg(&m, Camera::default(), 320, 180).unwrap();
        let mut images = vec![base];
        for topology in [BondTopology::Ring, BondTopology::Chain] {
            m.chemistry.as_mut().unwrap().bond_topology = vec![topology];
            let text = svg(&m, Camera::default(), 320, 180).unwrap();
            assert!(!images.contains(&text));
            images.push(text);
            assert_eq!(m.bonds, [(0, 1)]);
            let c = m.chemistry.as_ref().unwrap();
            assert!(!c.notice_needed(crate::molecules::Notice::ChemicalAnnotations, true));
            assert!(c.notice_needed(crate::molecules::Notice::ChemicalAnnotations, false));
        }
        m.chemistry.as_mut().unwrap().bond_topology = vec![BondTopology::Ring; 2];
        assert!(svg(&m, Camera::default(), 320, 180).is_err());
    }
    #[test]
    fn query_bonds_diagrams_keep_distinct_strokes_and_reject_false_stereo() {
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol");
        let mut m = crate::molecules::molfile(source).unwrap();
        m.atoms.truncate(2);
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        m.bonds.truncate(1);
        m.orders.truncate(1);
        let c = m.chemistry.as_mut().unwrap();
        c.atoms.truncate(2);
        c.bonds.truncate(1);
        c.bond_topology.truncate(1);
        c.bond_display.truncate(1);
        let mut outputs = Vec::new();
        for (order, paths, dashed) in [(5, 3, 0), (6, 3, 1), (7, 3, 1), (8, 1, 1)] {
            m.orders[0] = order;
            let text = svg(&m, Camera::default(), 320, 180).unwrap();
            assert!(text.contains("<g stroke=\"#6b7280\">"));
            assert_eq!(text.matches("<path ").count(), paths);
            assert_eq!(text.matches("stroke-dasharray").count(), dashed);
            assert!(!outputs.contains(&text));
            outputs.push(text);
            for mark in [
                BondMark::Up,
                BondMark::Down,
                BondMark::Either,
                BondMark::Crossed,
            ] {
                m.chemistry.as_mut().unwrap().bonds[0] = mark;
                assert!(svg(&m, Camera::default(), 320, 180).is_err());
            }
            m.chemistry.as_mut().unwrap().bonds[0] = BondMark::None;
        }
    }
    #[test]
    fn atom_list_diagram_preserves_members_and_refuses_invalid_external_labels() {
        use crate::molecules::chemistry::{AtomList, AtomQuery};
        let mut m = parse("list.smi", "*C").unwrap();
        let a = &mut m.chemistry.as_mut().unwrap().atoms[0];
        a.query = Some(AtomQuery::ElementList);
        a.atom_list = Some(AtomList {
            elements: vec![6, 7],
            exclude: true,
        });
        a.hydrogens = None;
        a.inferred_hydrogens = None;
        let svg_text = svg(&m, Camera::default(), 320, 240).unwrap();
        assert!(svg_text.contains(">NOT [C,N]</text>"));
        for bad in [
            None,
            Some(vec![]),
            Some(vec![0]),
            Some(vec![119]),
            Some(vec![6; 65]),
        ] {
            m.chemistry.as_mut().unwrap().atoms[0].atom_list = bad.map(|elements| AtomList {
                elements,
                exclude: false,
            });
            assert!(svg(&m, Camera::default(), 320, 240).is_err());
        }
        let a = &mut m.chemistry.as_mut().unwrap().atoms[0];
        a.atom_list = Some(AtomList {
            elements: vec![6, 7],
            exclude: false,
        });
        a.query = Some(AtomQuery::Any);
        assert!(svg(&m, Camera::default(), 320, 240).is_err());
    }
    #[test]
    fn rgroup_diagram_numbers_are_subscripts_and_external_inputs_are_bounded() {
        use crate::molecules::chemistry::AtomQuery;
        let mut m = parse("groups.smi", "*C").unwrap();
        let a = &mut m.chemistry.as_mut().unwrap().atoms[0];
        a.query = Some(AtomQuery::RGroup);
        a.r_groups = vec![3, 12];
        a.hydrogens = None;
        a.inferred_hydrogens = None;
        let label = parts("*", a);
        assert_eq!(
            label.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
            ["R", "3", ",", "R", "12"]
        );
        assert!(label[1].dy > 0. && label[1].scale < 1.);
        assert!(label[4].dy > 0. && label[4].scale < 1.);
        let svg_text = svg(&m, Camera::default(), 320, 240).unwrap();
        assert!(svg_text.contains(">12</text>"));
        for bad in [vec![0], vec![1; 65], vec![u32::MAX; 64]] {
            m.chemistry.as_mut().unwrap().atoms[0].r_groups = bad;
            assert!(svg(&m, Camera::default(), 320, 240).is_err());
        }
        let a = &mut m.chemistry.as_mut().unwrap().atoms[0];
        a.r_groups = vec![7];
        a.query = Some(AtomQuery::Any);
        assert!(svg(&m, Camera::default(), 320, 240).is_err());
    }
    #[test]
    fn query_atoms_diagram_keeps_distinct_query_labels_and_rejects_false_elements() {
        use crate::molecules::chemistry::AtomQuery;
        for q in [
            AtomQuery::Any,
            AtomQuery::NonHydrogen,
            AtomQuery::Hetero,
            AtomQuery::UnspecifiedR,
            AtomQuery::RGroup,
        ] {
            let mut m = parse("query.smi", "*C").unwrap();
            let label = &mut m.chemistry.as_mut().unwrap().atoms[0];
            label.query = Some(q);
            label.hydrogens = None;
            label.inferred_hydrogens = None;
            let p = parts("*", label);
            assert_eq!(
                p.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
                [q.symbol()]
            );
            let s = svg(&m, Camera::default(), 320, 240).unwrap();
            assert!(s.contains(&format!(">{}</text>", q.symbol())));
            m.atoms[0].element = "C".into();
            assert!(svg(&m, Camera::default(), 320, 240).is_err());
        }
    }
    #[test]
    fn cx_labels_diagram_alias_replaces_whole_label_and_escapes_literal_markup() {
        let model = crate::molecules::parse(
            "labels.smi",
            "[15NH3+:7]C |$R<sub>1</sub>;&#60;script&#62;A&#38;B&#60;/script&#62;$|",
        )
        .unwrap();
        let chem = model.chemistry.as_ref().unwrap();
        let p = parts("N", &chem.atoms[0]);
        assert_eq!(
            p.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
            ["R", "1"]
        );
        assert!(p[1].scale < 1. && p[1].dy > 0.);
        let superscript = alias_parts("R<sup>2</sup>");
        assert!(superscript[1].dy < 0.);
        let text = svg(&model, Camera::default(), 640, 480).unwrap();
        assert!(text.contains("&lt;script&gt;A&amp;B&lt;/script&gt;"));
        assert!(!text.contains("<script>"));
        for raw in ["R<sub>1", "R<sub><sup>1</sup></sub>", "<img src=x>"] {
            assert_eq!(alias_parts(raw)[0].text, raw);
        }
        assert!(chem.notice_needed(super::super::Notice::ChemicalAnnotations, false));
    }
    #[test]
    fn cx_labels_diagram_bounds_external_text_and_fits_long_unicode_aliases() {
        let mut model = crate::molecules::parse("labels.smi", "CC |$left;right$|").unwrap();
        model.chemistry.as_mut().unwrap().atoms[0].alias = Some("标签".repeat(30));
        let text = svg(&model, Camera::default(), 320, 240).unwrap();
        assert!(text.contains(&"标签".repeat(30)));
        for raw in ["x".repeat(257), "bad\nline".into()] {
            model.chemistry.as_mut().unwrap().atoms[0].alias = Some(raw);
            assert!(svg(&model, Camera::default(), 320, 240).is_err());
        }
        model.chemistry.as_mut().unwrap().atoms[0].alias = Some("ok".into());
        model.chemistry.as_mut().unwrap().atoms[0].value = Some("x".repeat(257));
        assert!(svg(&model, Camera::default(), 320, 240).is_err());
    }
    #[test]
    fn dative_diagram_arrowhead_points_to_the_acceptor_and_cannot_be_a_wedge() {
        let source = include_str!("../../tests/fixtures/molecules/dative-v2000.mol");
        let original = crate::molecules::parse("dative.mol", source).unwrap();
        for reverse in [false, true] {
            let mut model = original.clone();
            if reverse {
                model.bonds[0] = (1, 0);
            }
            let text = svg(&model, Camera::default(), 640, 480).unwrap();
            let paths = text
                .split("d=\"M ")
                .skip(1)
                .map(|s| {
                    s.split('"')
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .filter_map(|part| part.parse::<f32>().ok())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            assert_eq!(paths.len(), 3);
            assert_eq!(paths[0].len(), 4);
            assert_eq!(&paths[1][2..], &paths[0][2..]);
            assert_eq!(&paths[2][2..], &paths[0][2..]);
            assert_eq!(paths[0][2] > paths[0][0], !reverse);
            assert_eq!(paths[1][2] > paths[1][0], !reverse);
            assert_ne!(paths[1][1], paths[2][1]);
            model.chemistry.as_mut().unwrap().bonds[0] = BondMark::Up;
            assert!(svg(&model, Camera::default(), 640, 480).is_err());
        }
    }
    use crate::molecules::{
        parse,
        raster::{self, Style},
    };
    const FILE: &str = include_str!("../../tests/fixtures/molecules/labels-v2000.mol");

    #[cfg(feature = "svg")]
    #[test]
    fn ctfile_text_metadata_keeps_chemical_and_spatial_pixels_unchanged() {
        let source = FILE.replace(
            "M  END",
            "A    1\nM  END\nV    2 <script>source note</script>\nM  END",
        );
        let model = parse("metadata.mol", &source).unwrap();
        let plain = parse("plain.mol", FILE).unwrap();
        assert_eq!(model.atoms, plain.atoms);
        assert_eq!(model.bonds, plain.bonds);
        assert_eq!(model.orders, plain.orders);
        assert_eq!(model.spatial, plain.spatial);
        for (width, height) in [(320, 240), (640, 480)] {
            let text = svg(&model, Camera::default(), width, height).unwrap();
            assert_eq!(text, svg(&plain, Camera::default(), width, height).unwrap());
            assert!(!text.contains("source note") && !text.contains("M  END"));
            for style in [Style::Diagram, Style::BallAndStick] {
                let png =
                    raster::render_png(&model, Camera::default(), style, width, height).unwrap();
                assert_eq!(
                    png,
                    raster::render_png(&plain, Camera::default(), style, width, height).unwrap()
                );
                let pixels = image::load_from_memory(&png).unwrap().into_rgba8();
                assert_eq!(pixels.dimensions(), (width, height));
                assert!(pixels.pixels().any(|p| p.0[..3].iter().any(|&v| v < 150)));
            }
        }
        let mut invalid = model;
        invalid.chemistry.as_mut().unwrap().atoms[0].ctfile_alias = Some("x".repeat(257));
        assert!(svg(&invalid, Camera::default(), 320, 240).is_err());
    }

    #[test]
    fn enhanced_stereo_diagram_labels_distinguish_groups_and_reject_invalid_models() {
        use crate::molecules::chemistry::{StereoGroup, StereoKind};
        let source = include_str!("../../tests/fixtures/molecules/enhanced-stereo-v3000.mol");
        let and = parse("groups.mol", source).unwrap();
        let mut previous = String::new();
        for (name, label) in [
            ("STERAC1", "AND1"),
            ("STEREL1", "OR1"),
            ("STEABS", "ABS"),
            ("STERAC4294967295", "AND4294967295"),
        ] {
            let model = parse("groups.mol", &source.replace("STERAC1", name)).unwrap();
            assert_eq!(model.atoms, and.atoms);
            assert_eq!(model.bonds, and.bonds);
            let text = svg(&model, Camera::default(), 320, 240).unwrap();
            assert_eq!(text.matches(&format!(">{label}</text>")).count(), 2);
            assert_ne!(text, previous);
            previous = text;
        }
        for mutation in 0..4 {
            let mut model = and.clone();
            let groups = &mut model.chemistry.as_mut().unwrap().stereo_groups;
            match mutation {
                0 => groups[0].atoms.push(99),
                1 => groups[0].atoms.push(1),
                2 => groups[0].atoms.clear(),
                _ => groups.push(StereoGroup {
                    kind: StereoKind::Absolute,
                    number: 5,
                    atoms: vec![0],
                }),
            }
            assert!(svg(&model, Camera::default(), 320, 240).is_err());
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn enhanced_stereo_native_pixels_keep_group_labels_at_preview_sizes() {
        let source = include_str!("../../tests/fixtures/molecules/enhanced-stereo-v3000.mol");
        for (width, height) in [(320, 240), (640, 480)] {
            let mut previous = Vec::new();
            for (kind, label) in [("STERAC1", "and"), ("STEREL1", "or"), ("STEABS", "abs")] {
                let model = parse("groups.mol", &source.replace("STERAC1", kind)).unwrap();
                let png =
                    raster::render_png(&model, Camera::default(), Style::Diagram, width, height)
                        .unwrap();
                let image = image::load_from_memory(&png).unwrap().into_rgba8();
                assert_eq!(image.dimensions(), (width, height));
                assert!(image
                    .pixels()
                    .any(|p| p[0] < 150 && p[2] > p[0] && p[0] > p[1]));
                let mut plain = model.clone();
                plain.chemistry.as_mut().unwrap().stereo_groups.clear();
                assert_ne!(
                    png,
                    raster::render_png(&plain, Camera::default(), Style::Diagram, width, height)
                        .unwrap()
                );
                assert_ne!(png, previous);
                if std::env::var_os("WISP_ENHANCED_STEREO_PREVIEW").is_some() {
                    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                        "../../target/native-enhanced-stereo-{label}-{width}.png"
                    ));
                    std::fs::write(path, &png).unwrap();
                }
                previous = png;
            }
        }
    }
    #[test]
    fn chemical_diagram_retains_labels_and_all_native_bond_marks() {
        let m = parse("labels.mol", FILE).unwrap();
        let text = svg(&m, Camera::default(), 640, 480).unwrap();
        for label in [
            ">13</text>",
            ">−</text>",
            ">•</text>",
            ">:7</text>",
            ">N</text>",
            ">O</text>",
        ] {
            assert!(text.contains(label), "{label}");
        }
        assert!(text.contains(" Z\"/>")); // directed solid wedge
        assert!(text.matches("<path ").count() > 20); // hashes, wavy and crossed bonds survive.
        let m = parse("brackets.smi", "[13CH3:27][NH2+].[Cl-]").unwrap();
        let text = svg(&m, Camera::default(), 640, 480).unwrap();
        for label in [
            ">13</text>",
            ">3</text>",
            ">H</text>",
            ">+</text>",
            ">Cl</text>",
            ">:27</text>",
        ] {
            assert!(text.contains(label));
        }
        let mut m = m;
        m.atoms[0].element = "<script>&\"".into();
        let text = svg(&m, Camera::default(), 640, 480).unwrap();
        assert!(!text.contains("<script>"));
        assert!(text.contains("&lt;script&gt;&amp;&quot;"));
    }
    #[test]
    fn chemical_diagram_preserves_wedge_orientation_under_2d_navigation() {
        let m = parse("labels.mol", FILE).unwrap();
        let initial = svg(&m, Camera::default(), 640, 480).unwrap();
        let mut c = Camera::default();
        c.rotate(300., 100.);
        assert_eq!(svg(&m, c, 640, 480).unwrap(), initial);
        c.move_by(50., 20., [640., 480.]);
        assert_ne!(svg(&m, c, 640, 480).unwrap(), initial);
        let moved = svg(&m, c, 640, 480).unwrap();
        c.zoom_by(1.5, [320., 240.], [640., 480.]);
        assert_ne!(svg(&m, c, 640, 480).unwrap(), moved);
        assert!(raster::render(&m, c, Style::Diagram, 640, 480).is_err());
    }
    #[test]
    fn chemical_diagram_bounds_malformed_metadata_and_3d_inputs() {
        let m = parse("labels.mol", FILE).unwrap();
        assert!(available(&m));
        assert_eq!(Style::initial(&m), Style::Diagram);
        let mut bad = m.clone();
        bad.atoms[0].position[2] = 1.;
        assert!(!available(&bad));
        assert_eq!(Style::initial(&bad), Style::BallAndStick);
        let mut bad = m.clone();
        bad.atoms[0].position[0] = f32::NAN;
        assert!(svg(&bad, Camera::default(), 640, 480).is_err());
        let mut bad = m.clone();
        bad.chemistry.as_mut().unwrap().atoms.clear();
        assert!(!available(&bad));
        let mut bad = m.clone();
        bad.atoms.resize(MAX_ATOMS + 1, bad.atoms[0].clone());
        assert!(!available(&bad));
        let mut bad = m.clone();
        bad.chemistry.as_mut().unwrap().atoms[0].charge = i8::MIN;
        assert!(svg(&bad, Camera::default(), 640, 480).is_err());
        let mut bad = m.clone();
        bad.orders[0] = 2;
        assert!(svg(&bad, Camera::default(), 640, 480).is_err());
        let mut bad = m.clone();
        bad.bonds[0].1 = 99999;
        assert!(!available(&bad));
        for (w, h) in [(0, 300), (4096, 100), (2048, 2048)] {
            assert!(svg(&m, Camera::default(), w, h).is_err());
        }
        let c = Camera {
            zoom: f32::NAN,
            ..Default::default()
        };
        assert!(svg(&m, c, 640, 480).is_err());
    }
    #[cfg(feature = "svg")]
    #[test]
    fn chemical_diagram_uses_the_native_png_pipeline_without_a_window() {
        for (name, model) in [
            ("bonds", parse("labels.mol", FILE).unwrap()),
            (
                "labels",
                parse("labels.smi", "[13CH3:27][NH2+].[Cl-].[2H]").unwrap(),
            ),
        ] {
            let png =
                raster::render_png(&model, Camera::default(), Style::Diagram, 640, 480).unwrap();
            let image = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!(image.dimensions(), (640, 480));
            assert!(image.pixels().filter(|p| p.0[0] < 150).count() > 200);
            if std::env::var_os("WISP_CHEMICAL_PREVIEW").is_some() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../../target/native-chemical-{name}.png"));
                std::fs::write(path, png).unwrap();
            }
        }
    }
}
