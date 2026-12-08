use std::collections::{BTreeMap, BTreeSet};

pub use nyatidraw_api::{CelId, FrameId, TrackId};
use nyatidraw_api::{GroupId, LayerBlendMode, LayerId};

use crate::{GroupNode, LayerTree, LayerTreeNode};

pub const MAX_ANIMATION_FRAMES: usize = 256;
pub const MAX_FRAME_DURATION_MS: u32 = 60_000;
pub const MAX_ANIMATION_LAYER_NODES: usize = 4_096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnimationFrame {
    pub id: FrameId,
    pub cel: CelId,
    pub duration_ms: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnimationCel {
    pub id: CelId,
    pub root_group: GroupId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnimationExposure {
    pub cel: CelId,
    pub track: TrackId,
    pub layer: LayerId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnimationTimeline {
    frames: Vec<AnimationFrame>,
    cels: Vec<AnimationCel>,
    exposures: Vec<AnimationExposure>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationError {
    FrameLimit,
    InvalidIdentifier,
    InvalidDuration,
    DuplicateFrame,
    DuplicateCel,
    MissingCel,
    UnusedCel,
    InvalidCelGroup,
    InvalidExposure,
    LayerLimit,
    UnknownFrame,
}

impl std::fmt::Display for AnimationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for AnimationError {}

impl AnimationTimeline {
    /// # Errors
    /// Rejects invalid identities, timing, references, or overlapping cel subtrees.
    pub fn new(
        frames: Vec<AnimationFrame>,
        cels: Vec<AnimationCel>,
        tree: &LayerTree,
    ) -> Result<Self, AnimationError> {
        let mut timeline = Self {
            frames,
            cels,
            exposures: Vec::new(),
        };
        timeline.reconcile_layers(tree)?;
        Ok(timeline)
    }

    /// # Errors
    /// Rejects incomplete or ambiguous bindings rather than guessing a track by name or order.
    pub fn with_exposures(
        frames: Vec<AnimationFrame>,
        cels: Vec<AnimationCel>,
        mut exposures: Vec<AnimationExposure>,
        tree: &LayerTree,
    ) -> Result<Self, AnimationError> {
        if exposures.len() > MAX_ANIMATION_LAYER_NODES {
            return Err(AnimationError::LayerLimit);
        }
        exposures.sort_unstable_by_key(|entry| entry.layer);
        let timeline = Self {
            frames,
            cels,
            exposures,
        };
        timeline.validate_against(tree)?;
        Ok(timeline)
    }

    #[must_use]
    pub fn exposures(&self) -> &[AnimationExposure] {
        &self.exposures
    }

    fn exposure(&self, layer: LayerId) -> Option<&AnimationExposure> {
        let index = self
            .exposures
            .binary_search_by_key(&layer, |entry| entry.layer)
            .ok()?;
        Some(&self.exposures[index])
    }

    #[must_use]
    pub fn track_of_layer(&self, layer: LayerId) -> Option<TrackId> {
        self.exposure(layer).map(|entry| entry.track)
    }

    #[must_use]
    pub fn layer_for_track(&self, cel: CelId, track: TrackId) -> Option<LayerId> {
        self.exposures
            .iter()
            .find(|entry| entry.cel == cel && entry.track == track)
            .map(|entry| entry.layer)
    }

    /// Retains existing bindings through ordinary layer edits; a newly inserted or
    /// duplicated layer is a new track, not another exposure of its source.
    /// # Errors
    /// Rejects changed cel ownership, exhausted identities, or broken frame structure.
    pub fn reconcile_layers(&mut self, tree: &LayerTree) -> Result<(), AnimationError> {
        self.validate_structure(tree)?;
        let mut reserved: BTreeSet<_> = self.exposures.iter().map(|entry| entry.track).collect();
        let mut next_free = 0;
        let mut exposures = Vec::with_capacity(self.exposures.len());
        self.visit_layers(tree, |cel, layer| {
            let track = if let Some(entry) = self.exposure(layer) {
                if entry.cel != cel {
                    return Err(AnimationError::InvalidExposure);
                }
                entry.track
            } else if reserved.insert(TrackId(layer.0)) {
                TrackId(layer.0)
            } else {
                while !reserved.insert(TrackId(next_free)) {
                    next_free = next_free
                        .checked_add(1)
                        .ok_or(AnimationError::InvalidIdentifier)?;
                }
                TrackId(next_free)
            };
            exposures.push(AnimationExposure { cel, track, layer });
            Ok(())
        })?;
        exposures.sort_unstable_by_key(|entry| entry.layer);
        self.exposures = exposures;
        Ok(())
    }

    fn visit_layers(
        &self,
        tree: &LayerTree,
        mut visit: impl FnMut(CelId, LayerId) -> Result<(), AnimationError>,
    ) -> Result<(), AnimationError> {
        fn walk(
            group: &GroupNode,
            cel: CelId,
            visit: &mut impl FnMut(CelId, LayerId) -> Result<(), AnimationError>,
        ) -> Result<(), AnimationError> {
            for node in &group.children {
                match node {
                    LayerTreeNode::Group(group) => walk(group, cel, visit)?,
                    LayerTreeNode::Raster(layer) => visit(cel, layer.id)?,
                }
            }
            Ok(())
        }
        let owners: BTreeMap<_, _> = self
            .cels
            .iter()
            .map(|cel| (cel.root_group, cel.id))
            .collect();
        for node in &tree.root().children {
            let LayerTreeNode::Group(group) = node else {
                return Err(AnimationError::InvalidCelGroup);
            };
            let cel = owners
                .get(&group.id)
                .ok_or(AnimationError::InvalidCelGroup)?;
            walk(group, *cel, &mut visit)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn frames(&self) -> &[AnimationFrame] {
        &self.frames
    }

    #[must_use]
    pub fn cels(&self) -> &[AnimationCel] {
        &self.cels
    }

    #[must_use]
    pub fn cel_for_frame(&self, frame: FrameId) -> Option<&AnimationCel> {
        let cel = self.frames.iter().find(|entry| entry.id == frame)?.cel;
        self.cels.iter().find(|entry| entry.id == cel)
    }

    /// Returns a disposable frame composition without changing the full tree.
    /// # Errors
    /// Rejects invalid cel references or an unknown frame.
    pub fn resolve_frame_tree(
        &self,
        tree: &LayerTree,
        frame: FrameId,
    ) -> Result<LayerTree, AnimationError> {
        self.validate_structure(tree)?;
        let cel = self
            .cel_for_frame(frame)
            .ok_or(AnimationError::UnknownFrame)?;
        let source = tree.root();
        let selected = source
            .children
            .iter()
            .find(|node| matches!(node, LayerTreeNode::Group(group) if group.id == cel.root_group))
            .ok_or(AnimationError::InvalidCelGroup)?;
        let root = GroupNode {
            id: source.id,
            name: source.name.clone(),
            visible: source.visible,
            opacity_u16: source.opacity_u16,
            clip_to_below: source.clip_to_below,
            blend_mode: source.blend_mode,
            children: vec![selected.clone()],
        };
        LayerTree::new(root).map_err(|_| AnimationError::InvalidCelGroup)
    }

    /// Every cel owns one direct child group of the authoritative document root.
    /// # Errors
    /// Rejects a changed tree that would orphan, overlap, or remove cel artwork.
    pub fn validate_against(&self, tree: &LayerTree) -> Result<(), AnimationError> {
        self.validate_structure(tree)?;
        let mut cells = BTreeSet::new();
        self.visit_layers(tree, |cel, layer| {
            let entry = self
                .exposure(layer)
                .ok_or(AnimationError::InvalidExposure)?;
            if cel != entry.cel || !cells.insert((cel, entry.track)) {
                return Err(AnimationError::InvalidExposure);
            }
            Ok(())
        })?;
        if cells.len() != self.exposures.len() {
            return Err(AnimationError::InvalidExposure);
        }
        Ok(())
    }

    /// Validates frame/cel ownership without requiring an authoritative raster binding for
    /// provisional layers in a transform preview.
    /// # Errors
    /// Rejects invalid timing, identities and cel roots.
    pub fn validate_structure(&self, tree: &LayerTree) -> Result<(), AnimationError> {
        if tree.root().node_count() > MAX_ANIMATION_LAYER_NODES {
            return Err(AnimationError::LayerLimit);
        }
        if self.frames.is_empty()
            || self.frames.len() > MAX_ANIMATION_FRAMES
            || self.cels.is_empty()
            || self.cels.len() > self.frames.len()
        {
            return Err(AnimationError::FrameLimit);
        }
        let mut frame_ids = BTreeSet::new();
        let mut used_cels = BTreeSet::new();
        for frame in &self.frames {
            if frame.id.0 == 0 || frame.cel.0 == 0 {
                return Err(AnimationError::InvalidIdentifier);
            }
            if frame.duration_ms == 0 || frame.duration_ms > MAX_FRAME_DURATION_MS {
                return Err(AnimationError::InvalidDuration);
            }
            if !frame_ids.insert(frame.id) {
                return Err(AnimationError::DuplicateFrame);
            }
            used_cels.insert(frame.cel);
        }
        let mut cel_ids = BTreeSet::new();
        let mut groups = BTreeSet::new();
        for cel in &self.cels {
            if cel.id.0 == 0 {
                return Err(AnimationError::InvalidIdentifier);
            }
            if !cel_ids.insert(cel.id) {
                return Err(AnimationError::DuplicateCel);
            }
            if !groups.insert(cel.root_group) {
                return Err(AnimationError::InvalidCelGroup);
            }
        }
        if !used_cels.is_subset(&cel_ids) {
            return Err(AnimationError::MissingCel);
        }
        if used_cels != cel_ids {
            return Err(AnimationError::UnusedCel);
        }
        if tree.root().children.len() != groups.len() || tree.root().children.iter().any(|node| {
            !matches!(node, LayerTreeNode::Group(group) if groups.contains(&group.id) && !group.clip_to_below && group.visible && group.opacity_u16 == u16::MAX && group.blend_mode == LayerBlendMode::Normal)
        }) { return Err(AnimationError::InvalidCelGroup); }
        Ok(())
    }
}
