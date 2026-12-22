use std::collections::BTreeMap;

use nyatidraw_api::{
    CanvasSpec, ContentRootId, FrameId, GroupId, LayerBlendMode, LayerId, MaskId, TileCoordinate,
};
use nyatidraw_document::{
    AnimationTimeline, GroupNode, LayerNode, LayerStack, LayerTree, LayerTreeNode, layer_stacks,
};
use nyatidraw_tiles::{ObjectHash, TILE_BYTE_LEN, TILE_EDGE, TileKey, TileObject, TileSnapshot};

pub struct FrameDisplay {
    pub tree: LayerTree,
    pub tiles: TileSnapshot,
}

/// Disposable page-cropped onion rasters never enter the authoritative artwork.
/// # Errors
/// Rejects unknown frames and bounded scratch/overlay allocations before compositing.
#[allow(clippy::too_many_arguments)]
pub fn build_frame_display(
    tree: &LayerTree,
    tiles: &TileSnapshot,
    timeline: Option<&AnimationTimeline>,
    frame: Option<FrameId>,
    canvas: CanvasSpec,
    onion_skin: bool,
    max_overlay_bytes: u64,
) -> Result<FrameDisplay, String> {
    let Some(timeline) = timeline else {
        return Ok(FrameDisplay {
            tree: tree.clone(),
            tiles: tiles.clone(),
        });
    };
    let frame = frame.unwrap_or(timeline.frames()[0].id);
    let active_tree = timeline
        .resolve_frame_tree(tree, frame)
        .map_err(|error| format!("frame: {error:?}"))?;
    let ids = crate::layer_edit::raster_layer_ids(&active_tree);
    let mut objects: Vec<_> = tiles
        .iter()
        .filter(|(key, _)| ids.contains(&key.layer))
        .map(|(key, tile)| (key, tile.clone()))
        .collect();
    let mut root = active_tree.root().clone();
    if onion_skin {
        add_onions(
            timeline,
            frame,
            tree,
            tiles,
            canvas,
            max_overlay_bytes,
            &mut root,
            &mut objects,
        )?;
    }
    let masks = active_tree.mask_ids();
    Ok(FrameDisplay {
        tree: LayerTree::new(root).map_err(|error| format!("frame: {error:?}"))?,
        tiles: TileSnapshot::from_planes(
            objects,
            tiles
                .coverage_iter()
                .filter(|(key, _)| masks.contains(&key.mask))
                .map(|(key, tile)| (key, tile.clone())),
        )
        .map_err(|error| format!("frame tiles: {error:?}"))?,
    })
}

#[allow(clippy::too_many_arguments)]
fn add_onions(
    timeline: &AnimationTimeline,
    frame: FrameId,
    source: &LayerTree,
    tiles: &TileSnapshot,
    canvas: CanvasSpec,
    budget: u64,
    root: &mut GroupNode,
    objects: &mut Vec<(TileKey, TileObject)>,
) -> Result<(), String> {
    let frames = timeline.frames();
    let index = frames
        .iter()
        .position(|entry| entry.id == frame)
        .ok_or("없는 프레임입니다.")?;
    let current = frames[index].cel;
    let neighbors = [index.checked_sub(1), index.checked_add(1)].map(|index| {
        index
            .and_then(|index| frames.get(index))
            .filter(|neighbor| neighbor.cel != current)
            .map(|neighbor| {
                let cel = timeline
                    .cel_for_frame(neighbor.id)
                    .expect("validated neighbor cel");
                source
                    .root()
                    .children
                    .iter()
                    .find_map(|node| match node {
                        LayerTreeNode::Group(group) if group.id == cel.root_group => Some(group),
                        _ => None,
                    })
                    .expect("validated neighbor cel group")
            })
    });
    if neighbors.iter().all(Option::is_none) {
        return Ok(());
    }
    let LayerTreeNode::Group(active) = &root.children[0] else {
        unreachable!("a resolved frame has one cel group");
    };
    let appearance = Appearance::new(
        tiles,
        canvas,
        std::iter::once(active).chain(neighbors.into_iter().flatten()),
    );
    let first_id = crate::layer_edit::next_layer_node_id(source)?;
    let mut insertions = Vec::new();
    for (direction, neighbor) in neighbors.into_iter().enumerate() {
        let Some(neighbor) = neighbor else {
            continue;
        };
        let Some(plan) = plan_ghost(active, neighbor, timeline, &appearance) else {
            continue;
        };
        validate_onion_budget(canvas, budget)?;
        let mut surface = flatten_ghost(tiles, source.root(), plan.changed, canvas)?;
        if !plan.context.children.is_empty() {
            let context = flatten_ghost(tiles, source.root(), plan.context, canvas)?;
            for (pixel, stable) in surface
                .pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(context.pixels.as_chunks::<4>().0)
            {
                if pixel == stable {
                    pixel[3] = 0;
                }
            }
        }
        let id = LayerId(
            first_id
                .checked_add(direction as u128)
                .ok_or("ID가 소진되었습니다.")?,
        );
        let previous = direction == 0;
        let tinted = onion_tiles(&surface, id, previous)?;
        if !tinted.is_empty() {
            objects.extend(tinted);
            insertions.push((plan.anchor, onion_layer(id, previous, plan.anchor.clip)));
        }
    }
    // Insert topmost first so two placements in the same group keep their original offsets.
    insertions.sort_by_key(|(anchor, _)| (anchor.group, anchor.slot, !anchor.clip));
    for (anchor, layer) in insertions.into_iter().rev() {
        find_group_mut(root, anchor.group)
            .expect("ghost anchor belongs to the active frame")
            .children
            .insert(anchor.slot, LayerTreeNode::Raster(layer));
    }
    Ok(())
}

fn flatten_ghost(
    tiles: &TileSnapshot,
    source: &GroupNode,
    group: GroupNode,
    canvas: CanvasSpec,
) -> Result<nyatidraw_tiles::FlattenedRgba8, String> {
    let tree = LayerTree::new(group_with(source, vec![LayerTreeNode::Group(group)]))
        .map_err(|error| format!("frame: {error:?}"))?;
    nyatidraw_paint_cpu::flatten_layer_tree_rgba8(tiles, &tree, canvas)
        .map_err(|error| format!("어니언 합성: {error:?}"))
}

fn group_with(group: &GroupNode, children: Vec<LayerTreeNode>) -> GroupNode {
    GroupNode {
        id: group.id,
        name: group.name.clone(),
        visible: group.visible,
        opacity_u16: group.opacity_u16,
        clip_to_below: group.clip_to_below,
        blend_mode: group.blend_mode,
        children,
    }
}

fn find_group_mut(group: &mut GroupNode, target: GroupId) -> Option<&mut GroupNode> {
    if group.id == target {
        return Some(group);
    }
    group.children.iter_mut().find_map(|node| match node {
        LayerTreeNode::Group(child) => find_group_mut(child, target),
        LayerTreeNode::Raster(_) => None,
    })
}

type Plane = Vec<(TileCoordinate, ObjectHash)>;

#[derive(Default)]
struct Appearance {
    rasters: BTreeMap<LayerId, Plane>,
    masks: BTreeMap<MaskId, Plane>,
}

impl Appearance {
    fn new<'a>(
        tiles: &TileSnapshot,
        canvas: CanvasSpec,
        groups: impl Iterator<Item = &'a GroupNode>,
    ) -> Self {
        let mut index = Self::default();
        for group in groups {
            index.include_group(group);
        }
        let on_page = |(x, y)| {
            x >= 0 && y >= 0 && x < i64::from(canvas.width_px) && y < i64::from(canvas.height_px)
        };
        for (key, tile) in tiles.iter() {
            if let Some(plane) = index.rasters.get_mut(&key.layer)
                && on_page(key.pixel_origin())
            {
                plane.push((key.coordinate(), tile.hash()));
            }
        }
        for (key, tile) in tiles.coverage_iter() {
            if let Some(plane) = index.masks.get_mut(&key.mask)
                && on_page(key.pixel_origin())
            {
                plane.push((key.coordinate(), tile.hash()));
            }
        }
        index
    }

    fn include_group(&mut self, group: &GroupNode) {
        for node in &group.children {
            match node {
                LayerTreeNode::Group(group) => self.include_group(group),
                LayerTreeNode::Raster(layer) => {
                    self.rasters.entry(layer.id).or_default();
                    if let Some(mask) = layer.mask.filter(|mask| mask.enabled) {
                        self.masks.entry(mask.id).or_default();
                    }
                }
            }
        }
    }

    fn same_node(&self, active: &LayerTreeNode, neighbor: &LayerTreeNode) -> bool {
        match (active, neighbor) {
            (LayerTreeNode::Raster(a), LayerTreeNode::Raster(b)) => {
                let masks = match (
                    a.mask.filter(|mask| mask.enabled),
                    b.mask.filter(|mask| mask.enabled),
                ) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        a.default_coverage == b.default_coverage
                            && self.masks.get(&a.id) == self.masks.get(&b.id)
                    }
                    _ => false,
                };
                a.visible == b.visible
                    && a.opacity_u16 == b.opacity_u16
                    && a.blend_mode == b.blend_mode
                    && a.clip_to_below == b.clip_to_below
                    && a.color_effect == b.color_effect
                    && masks
                    && self.rasters.get(&a.id) == self.rasters.get(&b.id)
            }
            (LayerTreeNode::Group(a), LayerTreeNode::Group(b)) => {
                same_group_composition(a, b)
                    && a.children.len() == b.children.len()
                    && a.children
                        .iter()
                        .zip(&b.children)
                        .all(|(a, b)| self.same_node(a, b))
            }
            _ => false,
        }
    }

    fn same_stack(&self, a: &LayerStack<'_>, b: &LayerStack<'_>) -> bool {
        self.same_node(a.base, b.base)
            && a.clips.len() == b.clips.len()
            && a.clips
                .iter()
                .zip(b.clips)
                .all(|(a, b)| self.same_node(a, b))
    }
}

fn same_group_composition(a: &GroupNode, b: &GroupNode) -> bool {
    a.visible == b.visible
        && a.opacity_u16 == b.opacity_u16
        && a.clip_to_below == b.clip_to_below
        && a.blend_mode == b.blend_mode
}

fn clip(node: &LayerTreeNode) -> bool {
    match node {
        LayerTreeNode::Raster(layer) => layer.clip_to_below,
        LayerTreeNode::Group(group) => group.clip_to_below,
    }
}

#[derive(Clone, Copy)]
struct GhostAnchor {
    group: GroupId,
    slot: usize,
    clip: bool,
}

struct GhostPlan {
    changed: GroupNode,
    context: GroupNode,
    anchor: GhostAnchor,
}

fn plan_ghost(
    active: &GroupNode,
    neighbor: &GroupNode,
    timeline: &AnimationTimeline,
    appearance: &Appearance,
) -> Option<GhostPlan> {
    let current: Vec<_> = layer_stacks(active).collect();
    let mut slot = active.children.iter().take_while(|node| clip(node)).count();
    let mut anchor = None;
    let mut changed = Vec::new();
    let mut context = Vec::new();
    let mut local_anchor = None;
    let mut changed_stacks = 0;
    for (index, stack) in layer_stacks(neighbor).enumerate() {
        let matched = current.get(index);
        let same = matched.is_some_and(|candidate| appearance.same_stack(candidate, &stack));
        let start = slot;
        if !same {
            anchor.get_or_insert(start);
        }
        slot += matched.map_or(0, |stack| 1 + stack.clips.len());
        if same {
            continue;
        }
        if stack.clips.is_empty() {
            if let LayerTreeNode::Raster(layer) = stack.base
                && let Some(track) = timeline.track_of_layer(layer.id)
                && current.iter().any(|candidate| {
                    candidate.clips.is_empty()
                        && matches!(candidate.base, LayerTreeNode::Raster(layer)
                            if timeline.track_of_layer(layer.id) == Some(track))
                        && appearance.same_node(candidate.base, stack.base)
                })
            {
                continue;
            }
            if let Some(matched) = matched
                && matched.clips.is_empty()
                && let (LayerTreeNode::Group(a), LayerTreeNode::Group(b)) =
                    (matched.base, stack.base)
                && a.visible
                && a.opacity_u16 == u16::MAX
                && a.blend_mode == LayerBlendMode::Normal
                && same_group_composition(a, b)
            {
                if let Some(plan) = plan_ghost(a, b, timeline, appearance) {
                    changed_stacks += 1;
                    local_anchor = Some(plan.anchor);
                    changed.push(LayerTreeNode::Group(plan.changed));
                    if !plan.context.children.is_empty() {
                        context.push(LayerTreeNode::Group(plan.context));
                    }
                }
                continue;
            }
        }
        // The original base must remain for any changed clip; use its stable
        // contribution to suppress tint where no clipped mark actually changed.
        if let Some(matched) = matched
            && !stack.clips.is_empty()
            && appearance.same_node(matched.base, stack.base)
        {
            context.push(stack.base.clone());
            context.extend(
                stack
                    .clips
                    .iter()
                    .filter(|clip| matched.clips.iter().any(|a| appearance.same_node(a, clip)))
                    .cloned(),
            );
            local_anchor = Some(GhostAnchor {
                group: active.id,
                slot: start + 1,
                clip: true,
            });
        }
        changed_stacks += 1;
        changed.push(stack.base.clone());
        changed.extend_from_slice(stack.clips);
    }
    if changed.is_empty() {
        return None;
    }
    // In a single changing subgroup/clip stack, keep the ghost over its paper
    // without moving it over the active ink or rebinding the original clips.
    let anchor = local_anchor
        .filter(|_| changed_stacks == 1)
        .unwrap_or(GhostAnchor {
            group: active.id,
            slot: anchor.unwrap_or(slot),
            clip: false,
        });
    Some(GhostPlan {
        changed: group_with(neighbor, changed),
        context: group_with(neighbor, context),
        anchor,
    })
}

fn validate_onion_budget(canvas: CanvasSpec, limit: u64) -> Result<(), String> {
    let canvas_bytes = u64::from(canvas.width_px)
        .checked_mul(u64::from(canvas.height_px))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("어니언 스킨의 이미지가 너무 큽니다.")?;
    let padded = u64::from(canvas.width_px.div_ceil(TILE_EDGE))
        .checked_mul(u64::from(canvas.height_px.div_ceil(TILE_EDGE)))
        .and_then(|tiles| tiles.checked_mul(TILE_BYTE_LEN as u64))
        .and_then(|bytes| bytes.checked_mul(3))
        .and_then(|bytes| bytes.checked_add(canvas_bytes));
    if canvas.width_px == 0 || canvas.height_px == 0 || padded.is_none_or(|bytes| bytes > limit) {
        return Err("어니언 스킨의 메모리 한도를 넘었습니다.".into());
    }
    Ok(())
}

fn onion_layer(id: LayerId, previous: bool, clip_to_below: bool) -> LayerNode {
    LayerNode {
        mask: None,
        id,
        name: if previous {
            "이전 프레임"
        } else {
            "다음 프레임"
        }
        .into(),
        visible: true,
        locked: true,
        alpha_locked: true,
        clip_to_below,
        blend_mode: LayerBlendMode::Normal,
        opacity_u16: u16::MAX,
        reference: false,
        content_root: ContentRootId(0),
        color_effect: None,
    }
}

fn onion_tiles(
    surface: &nyatidraw_tiles::FlattenedRgba8,
    layer: LayerId,
    previous: bool,
) -> Result<Vec<(TileKey, TileObject)>, String> {
    let mut tiles = Vec::new();
    for y in 0..surface.height.div_ceil(TILE_EDGE) {
        for x in 0..surface.width.div_ceil(TILE_EDGE) {
            let mut pixels = None;
            for row in 0..TILE_EDGE.min(surface.height - y * TILE_EDGE) {
                for col in 0..TILE_EDGE.min(surface.width - x * TILE_EDGE) {
                    let source = (((y * TILE_EDGE + row) as usize * surface.width as usize
                        + (x * TILE_EDGE + col) as usize)
                        * 4)
                        + 3;
                    let alpha = (u16::from(surface.pixels[source]) + 2) / 4;
                    let alpha = u8::try_from(alpha).expect("quarter alpha fits byte");
                    if alpha == 0 {
                        continue;
                    }
                    let destination = ((row * TILE_EDGE + col) * 4) as usize;
                    let color = if previous {
                        [alpha, alpha / 4, alpha / 4, alpha]
                    } else {
                        [alpha / 4, alpha / 2, alpha, alpha]
                    };
                    let pixels = pixels.get_or_insert_with(|| vec![0; TILE_BYTE_LEN]);
                    pixels[destination..destination + 4].copy_from_slice(&color);
                }
            }
            if let Some(pixels) = pixels {
                tiles.push((
                    TileKey {
                        layer,
                        mip: 0,
                        x: i32::try_from(x).map_err(|_| "어니언 너비 초과")?,
                        y: i32::try_from(y).map_err(|_| "어니언 높이 초과")?,
                    },
                    TileObject::new(pixels).map_err(|error| format!("onion tile: {error:?}"))?,
                ));
            }
        }
    }
    Ok(tiles)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_api::{AnimationCommand, CelId, TrackId};
    use nyatidraw_document::{AnimationCel, AnimationExposure, AnimationFrame};

    fn three_ink_cels_on_paper() -> (LayerTree, AnimationTimeline, TileSnapshot) {
        let mut root = GroupNode {
            id: GroupId(0),
            name: "Root".into(),
            visible: true,
            opacity_u16: u16::MAX,
            clip_to_below: false,
            blend_mode: LayerBlendMode::Normal,
            children: Vec::new(),
        };
        let mut objects = Vec::new();
        let mut frames = Vec::new();
        let mut cels = Vec::new();
        for frame_index in 0..3_u8 {
            let paper = LayerId(1 + u128::from(frame_index) * 2);
            let ink = LayerId(2 + u128::from(frame_index) * 2);
            let group = GroupId(10 + u128::from(frame_index));
            root.children.push(LayerTreeNode::Group(GroupNode {
                id: group,
                name: "Cel".into(),
                visible: true,
                opacity_u16: u16::MAX,
                clip_to_below: false,
                blend_mode: LayerBlendMode::Normal,
                children: vec![
                    LayerTreeNode::Raster(crate::layer_edit::empty_raster(paper, "White".into())),
                    LayerTreeNode::Raster(crate::layer_edit::empty_raster(ink, "Ink".into())),
                ],
            }));
            let key = |layer| TileKey {
                layer,
                mip: 0,
                x: 0,
                y: 0,
            };
            objects.push((key(paper), vec![255; TILE_BYTE_LEN]));
            let mut pixels = vec![0; TILE_BYTE_LEN];
            let offset = (usize::from(frame_index) + 1) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[0, 0, 0, 255]);
            pixels[8..12].copy_from_slice(&[0, 0, 0, 255]);
            objects.push((key(ink), pixels));
            frames.push(AnimationFrame {
                id: FrameId(20 + u128::from(frame_index)),
                cel: CelId(30 + u128::from(frame_index)),
                duration_ms: 100,
            });
            cels.push(AnimationCel {
                id: CelId(30 + u128::from(frame_index)),
                root_group: group,
            });
        }
        let tree = LayerTree::new(root).unwrap();
        let timeline = AnimationTimeline::new(frames, cels, &tree).unwrap();
        let tiles = TileSnapshot::from_tiles(objects).unwrap();
        (tree, timeline, tiles)
    }

    #[test]
    fn onion_keeps_white_paper_and_current_ink_above_distinct_neighbors() {
        let (tree, timeline, tiles) = three_ink_cels_on_paper();
        let canvas = CanvasSpec {
            width_px: 16,
            height_px: 16,
            pixels_per_inch: 96,
        };
        let display = build_frame_display(
            &tree,
            &tiles,
            Some(&timeline),
            Some(FrameId(21)),
            canvas,
            true,
            1_048_576,
        )
        .unwrap();
        let image =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&display.tiles, &display.tree, canvas)
                .unwrap();
        let pixel = |x: usize| &image.pixels[x * 4..x * 4 + 4];
        assert_eq!(pixel(0), &[255, 255, 255, 255]);
        assert!(pixel(1)[0] > pixel(1)[1]);
        assert_eq!(pixel(2), &[0, 0, 0, 255]);
        assert!(pixel(3)[2] > pixel(3)[0]);
        let clean = build_frame_display(
            &tree,
            &tiles,
            Some(&timeline),
            Some(FrameId(21)),
            canvas,
            false,
            0,
        )
        .unwrap();
        let exported =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&tiles, &clean.tree, canvas).unwrap();
        assert_eq!(&exported.pixels[4..8], &[255, 255, 255, 255]);
        assert_eq!(&exported.pixels[12..16], &[255, 255, 255, 255]);

        let backdrop = [32, 96, 32, 255];
        let colored_tiles = tiles
            .with_replacements((0..3_u128).map(|i| {
                (
                    TileKey {
                        layer: LayerId(1 + i * 2),
                        mip: 0,
                        x: 0,
                        y: 0,
                    },
                    backdrop.repeat(TILE_BYTE_LEN / 4),
                )
            }))
            .unwrap();
        let colored = build_frame_display(
            &tree,
            &colored_tiles,
            Some(&timeline),
            Some(FrameId(21)),
            canvas,
            true,
            1_048_576,
        )
        .unwrap();
        let image =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&colored.tiles, &colored.tree, canvas)
                .unwrap();
        assert_eq!(&image.pixels[..4], &backdrop);
        assert!(image.pixels[4] > backdrop[0]);
        assert_eq!(&image.pixels[8..12], &[0, 0, 0, 255]);
        assert!(image.pixels[14] > backdrop[2]);
    }

    #[test]
    fn onion_keeps_reordered_held_track_pixels_out_of_transparent_ghosts() {
        let (tree, legacy, tiles) = three_ink_cels_on_paper();
        let mut root = tree.root().clone();
        let LayerTreeNode::Group(previous) = &mut root.children[0] else {
            unreachable!();
        };
        previous.children.swap(0, 1);
        let tree = LayerTree::new(root).unwrap();
        let exposures = legacy
            .cels()
            .iter()
            .enumerate()
            .flat_map(|(index, cel)| {
                [TrackId(1), TrackId(2)].map(|track| AnimationExposure {
                    cel: cel.id,
                    layer: LayerId(index as u128 * 2 + track.0),
                    track,
                })
            })
            .collect();
        let timeline = AnimationTimeline::with_exposures(
            legacy.frames().to_vec(),
            legacy.cels().to_vec(),
            exposures,
            &tree,
        )
        .unwrap();
        let held = [12, 24, 32, 64];
        let tiles = tiles
            .with_replacements((0..3_u128).map(|index| {
                let mut pixels = vec![0; TILE_BYTE_LEN];
                pixels[..4].copy_from_slice(&held);
                (
                    TileKey {
                        layer: LayerId(1 + index * 2),
                        mip: 0,
                        x: 0,
                        y: 0,
                    },
                    pixels,
                )
            }))
            .unwrap();
        let canvas = CanvasSpec {
            width_px: 5,
            height_px: 1,
            pixels_per_inch: 96,
        };
        let display = build_frame_display(
            &tree,
            &tiles,
            Some(&timeline),
            Some(FrameId(21)),
            canvas,
            true,
            1_048_576,
        )
        .unwrap();
        let image =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&display.tiles, &display.tree, canvas)
                .unwrap();
        assert_eq!(
            image.pixels,
            [
                held,
                [64, 16, 16, 64],
                [0, 0, 0, 255],
                [16, 32, 64, 64],
                [0; 4],
            ]
            .concat()
        );
    }

    #[test]
    fn onion_preserves_opaque_clipping_bases_without_tinting_the_entire_paper() {
        let (tree, timeline, tiles) = three_ink_cels_on_paper();
        let mut root = tree.root().clone();
        for node in &mut root.children {
            let LayerTreeNode::Group(cel) = node else {
                unreachable!();
            };
            let LayerTreeNode::Raster(ink) = &mut cel.children[1] else {
                unreachable!();
            };
            ink.clip_to_below = true;
        }
        let tree = LayerTree::new(root).unwrap();
        let canvas = CanvasSpec {
            width_px: 5,
            height_px: 1,
            pixels_per_inch: 96,
        };
        let display = build_frame_display(
            &tree,
            &tiles,
            Some(&timeline),
            Some(FrameId(21)),
            canvas,
            true,
            1_048_576,
        )
        .unwrap();
        let image =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&display.tiles, &display.tree, canvas)
                .unwrap();
        assert_eq!(
            image.pixels,
            [
                [255; 4],
                [255, 207, 207, 255],
                [0, 0, 0, 255],
                [207, 223, 255, 255],
                [255; 4],
            ]
            .concat()
        );
    }

    #[test]
    fn onion_display_never_changes_stored_pixels_or_allocates_inactive_layer_scenes() {
        let canvas = CanvasSpec {
            width_px: 16,
            height_px: 16,
            pixels_per_inch: 96,
        };
        let tree = LayerTree::new(GroupNode {
            id: GroupId(0),
            name: "Root".into(),
            visible: true,
            opacity_u16: u16::MAX,
            clip_to_below: false,
            blend_mode: LayerBlendMode::Normal,
            children: vec![LayerTreeNode::Raster(crate::layer_edit::empty_raster(
                LayerId(1),
                "Ink".into(),
            ))],
        })
        .unwrap();
        let key = TileKey {
            layer: LayerId(1),
            mip: 0,
            x: 0,
            y: 0,
        };
        let original =
            TileSnapshot::from_tiles([(key, [0, 0, 0, 255].repeat(TILE_BYTE_LEN / 4))]).unwrap();
        let enabled = crate::animation::prepare_animation_edit(
            AnimationCommand::Enable,
            &tree,
            &original,
            None,
            None,
            LayerId(1),
            canvas,
            2,
        )
        .unwrap();
        let second = crate::animation::prepare_animation_edit(
            AnimationCommand::InsertBlank {
                after: enabled.active_frame.unwrap(),
            },
            &enabled.tree,
            &enabled.tiles,
            enabled.timeline.as_ref(),
            enabled.active_frame,
            enabled.active_layer,
            canvas,
            1,
        )
        .unwrap();
        let display = build_frame_display(
            &second.tree,
            &second.tiles,
            second.timeline.as_ref(),
            second.active_frame,
            canvas,
            true,
            1_048_576,
        )
        .unwrap();
        assert_eq!(second.tiles, original);
        assert!(display.tree.raster(key.layer).is_none());
        assert_eq!(display.tiles.len(), 1);
        assert!(display.tiles.iter().all(|(key, _)| key.layer != LayerId(1)));
        let pixel = display.tiles.iter().next().unwrap().1.pixels();
        assert_eq!(&pixel[..4], &[64, 16, 16, 64]);
        assert_eq!(&pixel[16 * 4..17 * 4], &[0; 4]);
        assert!(
            build_frame_display(
                &second.tree,
                &second.tiles,
                second.timeline.as_ref(),
                second.active_frame,
                canvas,
                true,
                1024
            )
            .is_err()
        );
        let clean = build_frame_display(
            &second.tree,
            &second.tiles,
            second.timeline.as_ref(),
            second.active_frame,
            canvas,
            false,
            0,
        )
        .unwrap();
        assert!(clean.tiles.is_empty());
        let export =
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(&second.tiles, &clean.tree, canvas)
                .unwrap();
        assert!(export.pixels.iter().all(|pixel| *pixel == 0));
    }
}
