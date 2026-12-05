//! One immutable model per local/SSH preview. Parsing and depth rendering run
//! on workers; coalesced camera requests cannot replace newer views.
use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::sync::Arc;
use wisp_app::molecules::{
    self, Structure,
    raster::{self, Camera, Style},
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Request {
    camera: Camera,
    style: Style,
    size: (u32, u32),
}
#[derive(Default)]
struct Queue {
    wanted: Option<Request>,
    running: Option<Request>,
    settled: Option<Request>,
}
impl Queue {
    fn begin(&mut self) -> Option<Request> {
        if self.running.is_some() || self.wanted == self.settled {
            return None;
        }
        self.running = self.wanted;
        self.running
    }
    fn finish(&mut self, request: Request) -> bool {
        if self.running != Some(request) {
            return false;
        }
        self.running = None;
        if self.wanted != Some(request) {
            return false;
        }
        self.settled = Some(request);
        true
    }
}
pub(super) fn supported(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "mol" | "sdf" | "mol2" | "pdb" | "cif" | "mmcif" | "smi" | "smiles"
    )
}
fn read_model(path: &str, text: &str, truncated: bool) -> Result<Arc<Structure>, String> {
    if truncated {
        return Err("Incomplete file: open the full source before rendering".into());
    }
    molecules::parse(path, text).map(Arc::new).ok_or_else(|| {
        "This molecular file is invalid, unsupported, or exceeds the preview limits.".into()
    })
}
pub(super) struct Reader {
    model: Option<Arc<Structure>>,
    camera: Camera,
    style: Style,
    bounds: Option<Bounds<Pixels>>,
    size: Option<(u32, u32)>,
    dragging: Option<Point<Pixels>>,
    queue: Queue,
    image: Option<Arc<RenderImage>>,
    error: Option<String>,
}
impl Reader {
    pub fn open(path: String, text: String, truncated: bool, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            cx.on_release(|this: &mut Self, cx| {
                if let Some(image) = this.image.take() {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            })
            .detach();
            let task = cx.background_spawn(async move { read_model(&path, &text, truncated) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this: &mut Self, cx| {
                    match result {
                        Ok(model) => {
                            this.style = Style::initial(&model);
                            this.model = Some(model);
                        }
                        Err(error) => this.error = Some(error),
                    }
                    this.request(cx);
                    cx.notify();
                });
            })
            .detach();
            Self {
                model: None,
                camera: Camera::default(),
                style: Style::BallAndStick,
                bounds: None,
                size: None,
                dragging: None,
                queue: Queue::default(),
                image: None,
                error: None,
            }
        })
    }
    fn request(&mut self, cx: &mut Context<Self>) {
        self.queue.wanted = self.size.map(|size| Request {
            camera: self.camera,
            style: self.style,
            size,
        });
        self.start(cx);
    }
    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.model.clone() else {
            return;
        };
        let Some(request) = self.queue.begin() else {
            return;
        };
        let renderer = cx.svg_renderer();
        let task = cx.background_spawn(async move {
            let png = raster::render_png(
                &model,
                request.camera,
                request.style,
                request.size.0,
                request.size.1,
            )?;
            Image::from_bytes(ImageFormat::Png, png).to_image_data(renderer)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.queue.finish(request) {
                    match result {
                        Ok(image) => {
                            if let Some(old) = this.image.replace(image) {
                                cx.defer(move |cx| cx.drop_image(old, None));
                            }
                            this.error = None;
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                }
                this.start(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn viewport(&self) -> [f32; 2] {
        self.bounds
            .map(|b| [f32::from(b.size.width), f32::from(b.size.height)])
            .unwrap_or([1.; 2])
    }
    fn zoom(&mut self, factor: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let viewport = self.viewport();
        let anchor = anchor
            .zip(self.bounds)
            .map(|(p, b)| [f32::from(p.x - b.origin.x), f32::from(p.y - b.origin.y)])
            .unwrap_or([viewport[0] / 2., viewport[1] / 2.]);
        self.camera.zoom_by(factor, anchor, viewport);
        self.request(cx);
        cx.notify();
    }
}
impl Render for Reader {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_backbone = self.model.as_ref().is_some_and(|m| m.trace);
        let note = self
            .model
            .as_ref()
            .map(|model| {
                if self.style == Style::Diagram {
                    crate::molecules::diagram_note(model)
                } else if self.style == Style::Backbone {
                    crate::molecules::note(model)
                } else {
                    crate::molecules::spatial_note(model)
                }
            })
            .unwrap_or_else(|| {
                tr(if self.error.is_some() {
                    "Molecular preview"
                } else {
                    "Loading molecular model…"
                })
                .into()
            });
        let mut bar = div()
            .h_flex()
            .flex_wrap()
            .gap_1()
            .px_3()
            .py_1()
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(note),
            )
            .child(
                Button::new("molecule-zoom-out")
                    .label("−")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(1. / 1.25, None, cx))),
            )
            .child(
                Button::new("molecule-fit")
                    .label(format!("{:.0}%", self.camera.zoom * 100.))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.camera = Camera::default();
                        this.request(cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("molecule-zoom-in")
                    .label("+")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(1.25, None, cx))),
            );
        let has_diagram = self
            .model
            .as_ref()
            .is_some_and(|m| molecules::diagram::available(m));
        if has_backbone || has_diagram {
            let has_cartoon = self
                .model
                .as_ref()
                .is_some_and(|m| m.polymer.is_some() && !m.bonds.is_empty());
            for (id, style, label) in [
                ("molecule-atoms", Style::BallAndStick, tr("All atoms")),
                ("molecule-diagram", Style::Diagram, tr("Chemical diagram")),
                ("molecule-cartoon", Style::Cartoon, tr("Cartoon + atoms")),
                ("molecule-backbone", Style::Backbone, tr("Backbone")),
            ] {
                if (style == Style::Cartoon && !has_cartoon)
                    || (style == Style::Backbone && !has_backbone)
                    || (style == Style::Diagram && !has_diagram)
                {
                    continue;
                }
                bar = bar.child(
                    Button::new(id)
                        .label(label)
                        .xsmall()
                        .ghost()
                        .selected(self.style == style)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.style = style;
                            this.request(cx);
                            cx.notify();
                        })),
                );
            }
        }
        let weak = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, window, cx| {
                let scale = window.scale_factor();
                let size = raster::preview_size(
                    f32::from(bounds.size.width) * scale,
                    f32::from(bounds.size.height) * scale,
                );
                let _ = weak.update(cx, |this, cx| {
                    this.bounds = Some(bounds);
                    if this.size != size {
                        this.size = size;
                        this.request(cx);
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let mut view = div()
            .id("molecular-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .m_3()
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    this.dragging = Some(event.position)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = None),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.dragging = None;
                    return;
                }
                if let Some(last) = this.dragging {
                    let (dx, dy) = (
                        f32::from(event.position.x - last.x),
                        f32::from(event.position.y - last.y),
                    );
                    if event.modifiers.shift || this.style == Style::Diagram {
                        this.camera.move_by(dx, dy, this.viewport());
                    } else {
                        this.camera.rotate(dx, dy);
                    }
                    this.request(cx);
                    cx.notify();
                }
                this.dragging = Some(event.position);
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
                if delta.is_finite() {
                    this.zoom(
                        (delta * 0.01).clamp(-2., 2.).exp(),
                        Some(event.position),
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .child(measure);
        if let Some(image) = self.image.clone() {
            view = view.child(
                img(ImageSource::Render(image))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(bar)
            .when(self.style == Style::Diagram, |view| {
                view.children(self.model.iter().map(|model| {
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::molecules::diagram_details_note(model))
                }))
            })
            .when(self.style == Style::Cartoon, |view| {
                view.children(
                    self.model
                        .iter()
                        .filter_map(|model| crate::molecules::cartoon_note(model))
                        .map(|note| {
                            div()
                                .px_3()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(note)
                        }),
                )
            })
            .children(self.model.iter().flat_map(|model| {
                model
                    .notices
                    .iter()
                    .filter(|notice| {
                        model
                            .chemistry
                            .as_ref()
                            .is_none_or(|c| c.notice_needed(**notice, self.style == Style::Diagram))
                    })
                    .map(|notice| {
                        div()
                            .px_3()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(crate::molecules::notice_text(*notice))
                    })
            }))
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .px_3()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(&error)),
                )
            })
            .child(view)
    }
}

#[cfg(test)]
mod tests {
    use super::{Camera, Queue, Request, Style, read_model, supported};
    #[test]
    fn native_structure_attachment_orders_local_and_ssh_keep_all_neighbour_site_mappings() {
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/attachment-orders-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/attachment-orders-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\orders.mol", "/remote/orders.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                let c = m.chemistry.as_ref().unwrap();
                assert_eq!(c.attachment_orders[0].sites, [(0, 2), (2, 1)]);
                assert_eq!(c.attachment_orders[1].sites, [(2, 1), (4, 2)]);
                assert_eq!(m.atoms.len(), 5);
                assert_eq!(m.orders, [1; 4]);
                assert_eq!(
                    m.spatial.as_ref().unwrap().atoms[1].position,
                    [-1.5, 0., 1.]
                );
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_attachment_points_local_and_ssh_preserve_sites_and_space() {
        use wisp_app::molecules::chemistry::AttachmentPoint::{Both, First, Second};
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/attachment-points-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/attachment-points-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\sites.mol", "/remote/sites.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(
                    m.chemistry
                        .as_ref()
                        .unwrap()
                        .atoms
                        .iter()
                        .map(|a| a.attachment_point)
                        .collect::<Vec<_>>(),
                    [Some(First), None, None, Some(Both), Some(Second)]
                );
                assert_eq!(m.atoms.len(), 5);
                assert_eq!(m.bonds.len(), 4);
                assert_eq!(
                    m.spatial.as_ref().unwrap().atoms[3].position,
                    [1.5, 0., -1.]
                );
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_link_nodes_local_and_ssh_preserve_all_records_and_space() {
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/link-nodes-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/link-nodes-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\links.mol", "/remote/links.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                let c = m.chemistry.as_ref().unwrap();
                assert_eq!(c.link_nodes.len(), 2);
                assert_eq!(c.link_nodes[0].outside, [0, 2]);
                assert_eq!(c.link_nodes[1].outside, [2, 4]);
                assert_eq!(m.atoms.len(), 5);
                assert_eq!(m.bonds.len(), 4);
                assert_eq!(
                    m.spatial.as_ref().unwrap().atoms[1].position,
                    [-1.5, 0., 1.]
                );
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_multi_attachment_local_and_ssh_preserve_membership_and_space() {
        use wisp_app::molecules::chemistry::AttachmentMode::{All, Any};
        let source = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/multi-attachment-v3000.mol"
        );
        for path in ["C:\\models\\multi.mol", "/remote/multi.sdf"] {
            let m = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&m), Style::Diagram);
            assert_eq!(m.bonds.len(), 6);
            let c = m.chemistry.as_ref().unwrap();
            assert_eq!(c.attachments[0].mode, All);
            assert_eq!(c.attachments[0].atoms, [2, 3, 4]);
            assert_eq!(c.attachments[1].mode, Any);
            assert_eq!(c.attachments[1].atoms, [7, 8, 9]);
            assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [-3., 3., 1.]);
            assert_eq!(m.spatial.as_ref().unwrap().orders, m.orders);
            assert!(read_model(path, source, true).is_err());
        }
    }
    #[test]
    fn native_structure_hydrogen_bonds_local_and_ssh_keep_type_options_and_original_space() {
        use wisp_app::molecules::chemistry::BondDisplay;
        let source = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/hydrogen-bonds-v3000.mol"
        );
        for path in [
            "C:\\models\\hydrogen-bonds.mol",
            "/remote/hydrogen-bonds.sdf",
        ] {
            let m = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&m), Style::Diagram);
            assert_eq!(m.orders, [10, 10, 10]);
            assert_eq!(m.spatial.as_ref().unwrap().orders, m.orders);
            assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [2., 2., 1.]);
            let c = m.chemistry.as_ref().unwrap();
            assert_eq!(
                c.bond_display,
                [
                    BondDisplay::Default,
                    BondDisplay::Hydrogen1,
                    BondDisplay::Hydrogen2
                ]
            );
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.displayed_hydrogens())
                    .collect::<Vec<_>>(),
                [Some(3), Some(2), Some(3), Some(2), Some(3), Some(2)]
            );
            assert!(read_model(path, source, true).is_err());
        }
    }
    #[test]
    fn native_structure_bond_topology_local_and_ssh_keep_constraints_and_space() {
        use wisp_app::molecules::chemistry::BondTopology::{Chain, Ring};
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/bond-topology-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/bond-topology-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\topology.mol", "/remote/topology.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(m.orders, [5, 6, 7, 8, 1]);
                assert_eq!(
                    m.chemistry.as_ref().unwrap().bond_topology,
                    [Ring, Chain, Ring, Chain, Ring]
                );
                assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [2., 3., 1.]);
                assert_eq!(m.spatial.as_ref().unwrap().bonds.len(), 5);
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_query_bonds_local_and_ssh_keep_predicates_and_source_geometry() {
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/query-bonds-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/query-bonds-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\query-bonds.mol", "/remote/query-bonds.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(m.orders, [5, 6, 7, 8, 1]);
                let spatial = m.spatial.as_ref().unwrap();
                assert_eq!(spatial.orders, m.orders);
                assert_eq!(spatial.atoms[1].position, [2., 3., 1.]);
                let c = m.chemistry.as_ref().unwrap();
                assert!(
                    c.atoms[..8]
                        .iter()
                        .all(|a| a.displayed_hydrogens().is_none())
                );
                assert!(
                    c.atoms[8..]
                        .iter()
                        .all(|a| a.displayed_hydrogens() == Some(3))
                );
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_atom_lists_local_and_ssh_use_native_diagrams() {
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/atom-list-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/atom-list-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\lists.mol", "/remote/lists.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [1., 1., 1.]);
                let c = m.chemistry.as_ref().unwrap();
                assert_eq!(c.atoms[1].atom_list.as_ref().unwrap().elements, [6, 7]);
                assert!(c.atoms[2].atom_list.as_ref().unwrap().exclude);
                assert!(
                    c.atoms[1..]
                        .iter()
                        .all(|a| a.displayed_hydrogens().is_none())
                );
                assert!(read_model(path, source, true).is_err());
            }
        }
    }
    #[test]
    fn native_structure_rgroups_local_and_ssh_keep_members_and_source_geometry() {
        for source in [
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/rgroup-v2000.mol"),
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/rgroup-v3000.mol"),
        ] {
            for path in ["C:\\models\\groups.mol", "/remote/groups.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [1., 1., 1.]);
                let c = m.chemistry.as_ref().unwrap();
                assert_eq!(c.atoms[1].r_groups, [7]);
                assert_eq!(c.atoms[2].r_groups.last(), Some(&12));
                assert_eq!(c.atoms[4].r_groups, [7]);
                assert!(c.atoms[1..].iter().all(|a| a.isotope.is_none()));
                assert!(read_model(path, source, true).is_err());
                let invalid =
                    source.replace("M  END", "M  V30 BEGIN RGROUP 1\nM  V30 END RGROUP\nM  END");
                assert!(read_model(path, &invalid, false).is_err());
            }
        }
    }
    #[test]
    fn native_structure_query_atoms_local_and_ssh_keep_symbols_and_original_space() {
        use wisp_app::molecules::Notice;
        for source in [
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/query-atoms-v2000.mol"
            ),
            include_str!(
                "../../../../crates/wisp-app/tests/fixtures/molecules/query-atoms-v3000.mol"
            ),
        ] {
            for path in ["C:\\models\\query.mol", "/remote/query.sdf"] {
                let m = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&m), Style::Diagram);
                assert_eq!(m.spatial.as_ref().unwrap().atoms[1].position, [1., 1., 1.]);
                let c = m.chemistry.as_ref().unwrap();
                assert_eq!(
                    c.atoms
                        .iter()
                        .filter_map(|a| a.query.map(|q| q.symbol()))
                        .collect::<Vec<_>>(),
                    ["*", "A", "Q", "R"]
                );
                assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
                assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
                assert!(read_model(path, source, true).is_err());
            }
        }
        for path in ["C:\\models\\wildcard.smi", "/remote/wildcard.smiles"] {
            let m = read_model(path, "*[C@H](F)Cl", false).unwrap();
            assert_eq!(Style::initial(&m), Style::Diagram);
            assert!(!m.notices.contains(&Notice::ApproximateLayout));
            assert!(
                !m.chemistry
                    .as_ref()
                    .unwrap()
                    .notice_needed(Notice::Stereochemistry, true)
            );
        }
    }
    #[test]
    fn native_structure_ctfile_text_local_and_ssh_keep_metadata_without_display_aliases() {
        use wisp_app::molecules::Notice;
        let source = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/atom-metadata-v2000.mol"
        );
        let plain =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/tetrahedral-3d.mol");
        for path in ["C:\\models\\metadata.mol", "/remote/metadata.sdf"] {
            let model = read_model(path, &format!("{source}$$$$\n{plain}"), false).unwrap();
            let baseline = read_model(path, plain, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            assert_eq!(model.records, 2);
            assert_eq!(model.atoms, baseline.atoms);
            assert_eq!(model.bonds, baseline.bonds);
            assert_eq!(model.spatial, baseline.spatial);
            assert!(model.spatial.is_some());
            let c = model.chemistry.as_ref().unwrap();
            assert!(c.generated_layout);
            assert_eq!(c.atoms[0].ctfile_alias.as_deref(), Some("M  END"));
            assert_eq!(c.atoms[0].value.as_deref(), Some("original atom note"));
            assert!(c.atoms.iter().all(|a| a.alias.is_none()));
            assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
            assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
            assert_eq!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::diagram_details_note(&baseline)
            );
            assert!(read_model(path, source, true).is_err());
            let incomplete = plain.replace("M  END\n", "A    1\n");
            assert!(read_model(path, &format!("{incomplete}$$$$\n{plain}"), false).is_err());
        }
    }
    #[test]
    fn native_structure_cx_labels_local_and_ssh_keep_metadata_and_translated_explanation() {
        use wisp_app::molecules::Notice;
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/cx-atom-labels.smi");
        for path in ["C:\\models\\labels.smi", "/remote/labels.smiles"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            assert_eq!(model.name.as_deref(), Some("labelled stereocentre"));
            assert_eq!(model.atoms[0].element, "N");
            let c = model.chemistry.as_ref().unwrap();
            assert_eq!(c.atoms[0].alias.as_deref(), Some("N<sub>donor</sub>"));
            assert_eq!(c.atoms[0].value.as_deref(), Some("isotope 15"));
            assert_eq!(c.atoms[0].displayed_hydrogens(), Some(3));
            assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
            assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
            assert!(!c.notice_needed(Notice::Stereochemistry, true));
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(read_model(path, source, true).is_err());
            assert!(read_model(path, "CC |$Q_e;$|", false).is_err());
        }
        let caption = "Custom atom labels replace chemical symbols; use Show as text for the underlying chemical details.";
        assert_ne!(
            crate::i18n::in_locale(crate::i18n::Locale::Zh, caption),
            caption
        );
    }
    #[test]
    fn native_structure_cx_coordinates_keep_supplied_and_generated_views_distinct() {
        use wisp_app::molecules::Notice;
        for path in ["C:\\models\\positions.smi", "/remote/positions.smiles"] {
            for (source, generated) in [
                (
                    include_str!(
                        "../../../../crates/wisp-app/tests/fixtures/molecules/cx-coordinates-planar.smi"
                    ),
                    false,
                ),
                (
                    include_str!(
                        "../../../../crates/wisp-app/tests/fixtures/molecules/cx-coordinates-spatial.smi"
                    ),
                    true,
                ),
            ] {
                let model = read_model(path, source, false).unwrap();
                assert_eq!(Style::initial(&model), Style::Diagram);
                assert_eq!(model.spatial.is_some(), generated);
                assert_eq!(
                    model.chemistry.as_ref().unwrap().generated_layout,
                    generated
                );
                assert_eq!(model.chemistry.as_ref().unwrap().square_planar_centres, [1]);
                assert!(!model.notices.contains(&Notice::DiagramUnavailable));
                let original = model.spatial.as_ref().map_or(&model.atoms, |s| &s.atoms);
                assert_eq!(
                    original[0].position,
                    [-1., -1., if generated { -0.5 } else { 0. }]
                );
                assert_eq!(
                    original[4].position,
                    [1., -1., if generated { -0.5 } else { 0. }]
                );
                assert!(read_model(path, source, true).is_err());
            }
            assert!(read_model(path, "N[Cu] |(NaN,,;1,,)|", false).is_err());
            let multiple = read_model(path, "N[Cu] |(0,,;1,,),(0,,;2,,)|", false).unwrap();
            assert_eq!(multiple.atoms[1].position, [1., 0., 0.]);
            assert!(read_model(path, "N[Cu] |(0,,;1,,),(0,,;2,,;3,,)|", false).is_err());
        }
    }
    #[test]
    fn native_structure_cx_dative_local_and_ssh_previews_keep_source_indices() {
        use wisp_app::molecules::{Notice, chemistry::DATIVE};
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/cisplatin-cx.smi");
        for path in ["C:\\models\\cx.smi", "/remote/cx.smiles"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            assert_eq!(model.name.as_deref(), Some("cisplatin CXSMILES"));
            assert_eq!(model.orders, [1, 1, DATIVE, DATIVE]);
            assert_eq!(&model.bonds[2..], [(3, 1), (4, 1)]);
            assert!(!model.notices.contains(&Notice::ApproximateLayout));
            let chemistry = model.chemistry.as_ref().unwrap();
            assert_eq!(chemistry.square_planar_centres, [1]);
            assert_eq!(chemistry.atoms[3].displayed_hydrogens(), Some(3));
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(read_model(path, source, true).is_err());
            assert!(read_model(path, "N1CC1[Cu] |C:0.3|", false).is_err());
            assert!(read_model(path, "N[Cu] |C:0.0,1.0|", false).is_err());
        }
    }
    #[test]
    fn native_structure_dative_local_and_ssh_previews_preserve_arrows_and_hydrogens() {
        use wisp_app::molecules::chemistry::DATIVE;
        let smiles = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/cisplatin-dative.smi"
        );
        let mol = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/cisplatin-dative-v3000.mol"
        );
        for (path, source) in [
            ("C:\\models\\platin.smi", smiles),
            ("/remote/platin.smiles", smiles),
            ("C:\\models\\platin.mol", mol),
            ("/remote/platin.sdf", mol),
        ] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            assert_eq!(model.orders, [1, 1, DATIVE, DATIVE]);
            assert_eq!(&model.bonds[2..], [(3, 1), (4, 1)]);
            assert_eq!(
                model.chemistry.as_ref().unwrap().atoms[3].displayed_hydrogens(),
                Some(3)
            );
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(read_model(path, source, true).is_err());
        }
        assert!(read_model("/remote/invalid.smi", "N->[Cu]1", false).is_err());
        let text = "Coordinate-bond arrows point from donor to acceptor.";
        assert_ne!(crate::i18n::in_locale(crate::i18n::Locale::Zh, text), text);
    }
    #[test]
    fn native_structure_square_planar_local_and_ssh_views_report_only_verified_centres() {
        use wisp_app::molecules::Notice;
        let smiles =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/square-planar.smi");
        let ctfile = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/square-planar-3d.mol"
        );
        for (path, source) in [
            ("C:\\models\\planar.smi", smiles),
            ("/remote/planar.smiles", smiles),
            ("C:\\models\\planar.mol", ctfile),
            ("/remote/planar.sdf", ctfile),
        ] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            let chemistry = model.chemistry.as_ref().unwrap();
            assert_eq!(chemistry.square_planar_centres, [0]);
            assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
            assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(read_model(path, source, true).is_err());
        }
        let partial = read_model("/remote/partial.smi", "C[Pt@SP1H](Cl)F", false).unwrap();
        assert!(
            partial
                .chemistry
                .as_ref()
                .unwrap()
                .square_planar_centres
                .is_empty()
        );
        assert!(
            partial
                .chemistry
                .as_ref()
                .unwrap()
                .notice_needed(Notice::Stereochemistry, true)
        );
        let text = "{} square-planar centres are shown by their ligand arrangement; wedges are not needed.";
        assert_ne!(crate::i18n::in_locale(crate::i18n::Locale::Zh, text), text);
    }
    #[test]
    fn native_structure_enhanced_stereo_local_and_ssh_previews_keep_labels_and_notices() {
        use wisp_app::molecules::{Notice, chemistry::StereoKind};
        let source = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/enhanced-stereo-v3000.mol"
        );
        for (path, text) in [
            ("C:\\models\\groups.mol", source),
            ("/remote/groups.sdf", source),
            ("C:\\models\\groups.smi", "C[C@H](O)[C@@H](C)F |&1:1,3|"),
            ("/remote/groups.smiles", "C[C@H](O)[C@@H](C)F |&1:1,3|"),
        ] {
            let model = read_model(path, text, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            let chemistry = model.chemistry.as_ref().unwrap();
            assert_eq!(chemistry.stereo_groups[0].kind, StereoKind::And);
            assert_eq!(chemistry.stereo_groups[0].atoms, [1, 3]);
            assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
            assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(read_model(path, text, true).is_err());
        }
        assert!(read_model("/remote/unsupported.smi", "CC |$Q_e;b$|", false).is_err());
    }
    #[test]
    fn native_structure_local_and_ssh_aromatic_hydrogen_labels_keep_the_source_and_notices() {
        use wisp_app::molecules::Notice;
        let source = include_str!(
            "../../../../crates/wisp-app/tests/fixtures/molecules/aromatic-pyridinium-v3000.mol"
        );
        for path in ["C:\\models\\pyridinium.mol", "/remote/pyridinium.sdf"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            let chemistry = model.chemistry.as_ref().unwrap();
            assert_eq!(chemistry.atoms[0].displayed_hydrogens(), Some(1));
            assert_eq!(chemistry.unresolved_hydrogens(), 0);
            assert!(!chemistry.notice_needed(Notice::ChemicalAnnotations, true));
            assert!(chemistry.notice_needed(Notice::ChemicalAnnotations, false));
            assert!(!chemistry.generated_layout);
            assert_eq!(model.atoms[0].position, [1.5, 0., 0.]);
            let query = read_model(path, &source.replace("VAL=4", "HCOUNT=1"), false).unwrap();
            assert_eq!(
                query.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
                None
            );
            assert_ne!(
                crate::molecules::hydrogen_note(&model),
                crate::molecules::hydrogen_note(&query)
            );
            assert!(read_model(path, source, true).is_err());
        }
    }

    #[test]
    fn native_structure_ctfile_diagrams_keep_original_local_and_ssh_coordinates() {
        use wisp_app::molecules::Notice;
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/tetrahedral-3d.mol");
        for path in ["C:\\models\\tetrahedron.mol", "/remote/tetrahedron.sdf"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Diagram);
            assert!(model.chemistry.as_ref().unwrap().generated_layout);
            assert!(model.atoms.iter().all(|a| a.position[2] == 0.));
            assert_eq!(model.geometry().0[1].position, [1., 1., 1.]);
            assert_eq!(model.spatial.as_ref().unwrap().orders, [1; 4]);
            assert_ne!(
                crate::molecules::diagram_details_note(&model),
                crate::molecules::hydrogen_note(&model)
            );
            assert!(model.notices.contains(&Notice::Stereochemistry));
            let bad = source.replace("  1  2  1  0", "  1  2  2  0");
            let original = read_model(path, &bad, false).unwrap();
            assert_eq!(Style::initial(&original), Style::BallAndStick);
            assert!(original.notices.contains(&Notice::DiagramUnavailable));
            assert!(read_model(path, source, true).is_err());
        }
    }
    #[test]
    fn native_structure_smiles_stereo_and_fallback_are_shared_by_local_and_ssh_readers() {
        use wisp_app::molecules::{Notice, chemistry::BondMark};
        for path in ["C:\\models\\alanine.smi", "/remote/alanine.smiles"] {
            let model = read_model(path, "N[C@@H](C)C(=O)O", false).unwrap();
            let chemistry = model.chemistry.as_ref().unwrap();
            assert!(chemistry.generated_layout);
            assert!(chemistry.bonds.contains(&BondMark::Down));
            assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
            assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
            let fallback = read_model(path, "C(C)(C)(C)(C)C", false).unwrap();
            assert!(fallback.notices.contains(&Notice::ApproximateLayout));
            assert!(read_model(path, "N[C@@H](C)C(=O)O", true).is_err());
        }
    }
    #[test]
    fn native_structure_local_and_ssh_hydrogen_labels_use_shared_valence_rules() {
        for path in ["C:\\models\\ethanol.smi", "/remote/ethanol.smi"] {
            let m = read_model(path, "CCO", false).unwrap();
            assert_eq!(Style::initial(&m), Style::Diagram);
            let chem = m.chemistry.as_ref().unwrap();
            assert_eq!(
                chem.atoms
                    .iter()
                    .map(|a| a.displayed_hydrogens())
                    .collect::<Vec<_>>(),
                [Some(3), Some(2), Some(1)]
            );
            assert_eq!(m.atoms.len(), 3);
            assert_eq!(m.bonds.len(), 2);
            assert_eq!(chem.unresolved_hydrogens(), 0);
            assert!(!chem.notice_needed(wisp_app::molecules::Notice::ChemicalAnnotations, true));
            assert!(chem.notice_needed(wisp_app::molecules::Notice::ChemicalAnnotations, false));
        }
    }

    #[test]
    fn native_structure_chemical_diagram_keeps_local_and_ssh_labels_and_notices() {
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/labels-v2000.mol");
        for path in ["C:\\models\\labels.mol", "/remote/labels.sdf"] {
            let m = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&m), Style::Diagram);
            let chem = m.chemistry.as_ref().unwrap();
            assert_eq!(chem.atoms[1].charge, -1);
            assert_eq!(chem.atoms[0].isotope, Some(13.));
            assert!(m.notices.iter().all(|n| !chem.notice_needed(*n, true)));
            assert!(m.notices.iter().all(|n| chem.notice_needed(*n, false)));
            assert!(read_model(path, source, true).is_err());
        }
        let m = read_model("chiral.smi", "N[C@@H](C)O", false).unwrap();
        assert!(m.chemistry.as_ref().unwrap().generated_layout);
        assert!(
            !m.chemistry
                .as_ref()
                .unwrap()
                .notice_needed(wisp_app::molecules::Notice::Stereochemistry, true)
        );
        assert!(
            m.chemistry
                .as_ref()
                .unwrap()
                .notice_needed(wisp_app::molecules::Notice::Stereochemistry, false)
        );
    }

    #[test]
    fn native_structure_reader_selects_cartoon_only_for_a_connected_polymer() {
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/cartoon.pdb");
        for path in ["protein.pdb", "/remote/protein.pdb"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(Style::initial(&model), Style::Cartoon);
            assert_eq!(model.polymer.as_ref().unwrap().residues.len(), 22);
        }
        let small = read_model("drug.smi", "CCO", false).unwrap();
        assert_eq!(Style::initial(&small), Style::Diagram);
        let mut disconnected = (*read_model("protein.pdb", source, false).unwrap()).clone();
        disconnected.bonds.clear();
        assert_eq!(Style::initial(&disconnected), Style::BallAndStick);
    }

    #[test]
    fn native_structure_reader_opens_v3000_from_local_and_ssh_paths_with_source_notices() {
        let source =
            include_str!("../../../../crates/wisp-app/tests/fixtures/molecules/acetate-v3000.mol");
        for path in ["C:\\models\\acetate.mol", "/remote/acetate.sdf"] {
            let model = read_model(path, source, false).unwrap();
            assert_eq!(model.geometry().0.len(), 4);
            assert_eq!(model.orders, [1, 2, 1]);
            assert_eq!(
                model.name.as_deref(),
                Some("acetate (native preview fixture)")
            );
            assert_eq!(
                model.notices,
                [wisp_app::molecules::Notice::ChemicalAnnotations]
            );
            assert!(read_model(path, source, true).is_err());
        }
    }
    #[test]
    fn native_structure_camera_queue_coalesces_changes_and_refuses_stale_pixels() {
        let first = Request {
            camera: Camera::default(),
            style: Style::BallAndStick,
            size: (100, 100),
        };
        let mut queue = Queue {
            wanted: Some(first),
            ..Queue::default()
        };
        assert_eq!(queue.begin(), Some(first));
        let latest = Request {
            camera: Camera {
                yaw: 1.,
                zoom: 2.,
                ..Camera::default()
            },
            style: Style::Backbone,
            size: (200, 150),
        };
        queue.wanted = Some(latest);
        assert_eq!(queue.begin(), None);
        assert!(!queue.finish(first));
        assert_eq!(queue.begin(), Some(latest));
        assert!(!queue.finish(first));
        assert!(queue.finish(latest));
        assert_eq!(queue.begin(), None);
    }
    #[test]
    fn native_structure_local_and_ssh_paths_use_the_same_file_kinds() {
        for path in [
            "protein.PDB",
            "/remote/a.mmcif",
            "C:\\models\\drug.mol2",
            "sample.sdf",
            "sample.smi",
        ] {
            assert!(supported(path));
        }
        for path in ["sample.pdb.txt", "notes.md", "sample.png"] {
            assert!(!supported(path));
        }
    }
    #[test]
    fn native_structure_reader_rejects_incomplete_sources_and_keeps_independent_models() {
        let first = read_model("drug.smi", "CCO first", false).unwrap();
        let second = read_model("drug.smi", "C second", false).unwrap();
        assert_eq!(first.atoms.len(), 3);
        assert_eq!(second.atoms.len(), 1);
        assert_eq!(first.name.as_deref(), Some("first"));
        assert!(
            read_model("drug.smi", "CCO first", true)
                .unwrap_err()
                .starts_with("Incomplete file")
        );
        assert!(read_model("bad.pdb", "not a structure", false).is_err());
    }
}
