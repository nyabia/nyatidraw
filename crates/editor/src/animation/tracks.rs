use std::collections::BTreeMap;

use nyatidraw_api::{AnimationTrackProjection, LayerTreeNodeId};

use super::{
    AnimationCel, AnimationExposure, AnimationTimeline, CanvasSpec, CelId, FrameId, GroupId,
    GroupNode, LayerId, LayerTree, LayerTreeNode, TileSnapshot, TrackId, failure, remove_artwork,
    take_id,
};
use crate::layer_edit::{LayerPixelChange, empty_raster, next_layer_node_id};

#[allow(clippy::too_many_arguments)]
pub(super) fn copy_cel(
    tree: &mut LayerTree,
    tiles: &mut TileSnapshot,
    timeline: &AnimationTimeline,
    source: AnimationCel,
    exposures: &mut Vec<AnimationExposure>,
    next: &mut u128,
    blank: Option<LayerId>,
    canvas: CanvasSpec,
) -> Result<AnimationCel, String> {
    let cel = AnimationCel {
        id: CelId(take_id(next)?),
        root_group: GroupId(take_id(next)?),
    };
    let mapping = tree
        .duplicate_group(source.root_group, cel.root_group.0)
        .map_err(failure)?;
    if tree.root().node_count() > nyatidraw_document::MAX_ANIMATION_LAYER_NODES {
        return Err("레이어 한도를 초과했습니다.".into());
    }
    *next = next_layer_node_id(tree)?.max(*next);
    for &(original, layer) in &mapping {
        let track = timeline
            .track_of_layer(original)
            .ok_or("트랙을 찾지 못했습니다.")?;
        exposures.push(AnimationExposure {
            cel: cel.id,
            track,
            layer,
        });
    }
    *tiles = LayerPixelChange::DuplicateMany(mapping)
        .apply_to_tree_except_image(tiles, canvas, tree, tree, blank)?;
    Ok(cel)
}

pub(super) fn edit_cell(
    track: TrackId,
    cel: AnimationCel,
    delete: bool,
    tree: &mut LayerTree,
    tiles: &mut TileSnapshot,
    exposures: &mut Vec<AnimationExposure>,
    next: &mut u128,
) -> Result<(), String> {
    if delete {
        let index = exposures
            .iter()
            .position(|entry| entry.cel == cel.id && entry.track == track)
            .ok_or("이 프레임에 선택한 트랙이 없습니다.")?;
        if !exposures
            .iter()
            .any(|entry| entry.cel == cel.id && entry.track != track)
        {
            return Err("프레임의 마지막 레이어는 삭제할 수 없습니다.".into());
        }
        *tiles = remove_artwork(tree, tiles, LayerTreeNodeId::Raster(exposures[index].layer))?;
        exposures.swap_remove(index);
    } else {
        let name = exposures
            .iter()
            .find(|entry| entry.track == track)
            .and_then(|entry| tree.raster(entry.layer))
            .ok_or("없는 트랙입니다.")?
            .name
            .clone();
        let parent = tree
            .root()
            .children
            .iter()
            .find_map(|node| match node {
                LayerTreeNode::Group(group) if group.id == cel.root_group => Some(group),
                _ => None,
            })
            .ok_or("없는 셀입니다.")?;
        let layer = LayerId(take_id(next)?);
        tree.insert(
            cel.root_group,
            parent.children.len(),
            LayerTreeNode::Raster(empty_raster(layer, name)),
        )
        .map_err(failure)?;
        exposures.push(AnimationExposure {
            cel: cel.id,
            track,
            layer,
        });
    }
    Ok(())
}

fn collect_stack<'a>(
    timeline: &AnimationTimeline,
    group: &'a GroupNode,
    stack: &mut Vec<(TrackId, &'a str)>,
) {
    for node in group.children.iter().rev() {
        match node {
            LayerTreeNode::Group(group) => collect_stack(timeline, group, stack),
            LayerTreeNode::Raster(layer) => {
                if let Some(track) = timeline.track_of_layer(layer.id) {
                    stack.push((track, &layer.name));
                }
            }
        }
    }
}

/// Older cels anchor the row order. Weave a newly encountered run next to a
/// shared track, even when some exposures are missing from the oldest cel.
fn merge_stack(
    order: &mut Vec<TrackId>,
    rows: &BTreeMap<TrackId, AnimationTrackProjection>,
    stack: &[(TrackId, &str)],
) {
    let mut end = 0;
    while end < stack.len() {
        let start = end;
        while end < stack.len() && !rows.contains_key(&stack[end].0) {
            end += 1;
        }
        if start != end {
            let before = stack.get(end).map(|entry| entry.0);
            let after = start.checked_sub(1).map(|i| stack[i].0);
            let slot = after
                .and_then(|anchor| order.iter().position(|id| *id == anchor).map(|i| i + 1))
                .or_else(|| before.and_then(|anchor| order.iter().position(|id| *id == anchor)))
                .unwrap_or(order.len());
            order.splice(slot..slot, stack[start..end].iter().map(|entry| entry.0));
        }
        end += 1;
    }
}

pub(super) fn project(
    timeline: &AnimationTimeline,
    tree: &LayerTree,
    frame: Option<FrameId>,
) -> Vec<AnimationTrackProjection> {
    let active = frame
        .and_then(|id| timeline.cel_for_frame(id))
        .map(|cel| cel.id);
    let groups: BTreeMap<_, _> = tree
        .root()
        .children
        .iter()
        .filter_map(|node| match node {
            LayerTreeNode::Group(group) => Some((group.id, group)),
            LayerTreeNode::Raster(_) => None,
        })
        .collect();
    let mut order = Vec::new();
    let mut rows = BTreeMap::new();
    let mut stack = Vec::new();
    for cel in timeline.cels() {
        let Some(group) = groups.get(&cel.root_group) else {
            continue;
        };
        stack.clear();
        collect_stack(timeline, group, &mut stack);
        merge_stack(&mut order, &rows, &stack);
        for &(id, name) in &stack {
            let row = rows.entry(id).or_insert_with(|| AnimationTrackProjection {
                id,
                name: name.to_owned(),
                frames: Vec::new(),
            });
            if active == Some(cel.id) && row.name != name {
                name.clone_into(&mut row.name);
            }
        }
    }
    let mut cel_rows = BTreeMap::<_, Vec<TrackId>>::new();
    for entry in timeline.exposures() {
        cel_rows.entry(entry.cel).or_default().push(entry.track);
    }
    for frame in timeline.frames() {
        if let Some(indices) = cel_rows.get(&frame.cel) {
            for track in indices {
                if let Some(row) = rows.get_mut(track) {
                    row.frames.push(frame.id);
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|id| rows.remove(&id))
        .collect()
}
