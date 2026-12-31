use std::{fmt, sync::Arc};

use nyatidraw_api::{
    ContentRootId, GroupId, HistoryNodeId, LayerBlendMode, LayerColorEffect, LayerId, MaskId,
    SnapshotId,
};
use nyatidraw_brush::{BrushPreset, BrushPresetId, BrushSnapshot, RecordedStroke};
use nyatidraw_document::{GroupNode, LayerMask, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_history::{HistoryNode, OperationRecord};
use nyatidraw_input::{PenButtons, Point, PointerPhase, StylusSample};
use nyatidraw_stroke::{
    MAX_SAMPLES_PER_STROKE, MaterializedStroke, StrokeColor, StrokeCommit, StrokeCommitError,
    StrokeCommitId, StrokeSelection,
};
use nyatidraw_tiles::{
    COVERAGE_TILE_BYTE_LEN, ContentRoot, CoverageTileKey, ObjectHash, TILE_BYTE_LEN, TILE_EDGE,
    TileBounds, TileKey, TileSnapshot, TileSnapshotError,
};

const RECORD_MAGIC: [u8; 8] = *b"NYREC001";
const RECORD_SCHEMA_VERSION: u16 = 1;
const ROOT_ENTRY_ENCODED_LEN: usize = 57;
const SAMPLE_MIN_ENCODED_LEN: usize = 61;
const SELECTION_EXTENSION: [u8; 8] = *b"NYSEL001";
const SIGNED_SELECTION_EXTENSION: [u8; 8] = *b"NYSEL002";
const FRACTIONAL_SELECTION_EXTENSION: [u8; 8] = *b"NYSEL003";
const ALPHA_LOCK_EXTENSION: [u8; 8] = *b"NYALP001";
const LAYER_TREE_WIRE_VERSION: u16 = 5;
const MAX_LAYER_TREE_NODES: usize = 4_096;
const MAX_LAYER_TREE_DEPTH: usize = 64;
const MAX_LAYER_NAME_BYTES: usize = 1_024;
/// Upper bound for one encoded layer-tree envelope, including record header.
/// The exact v1 maximum is lower; this leaves format-header slack without
/// permitting hostile projects to force an arbitrary payload allocation.
pub const MAX_LAYER_TREE_RECORD_BYTES: usize = 5 * 1_024 * 1_024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RecordKind {
    Tile = 1,
    ContentRoot = 2,
    StrokeCommit = 3,
    HistoryNode = 4,
    SnapshotHead = 5,
    HistoryCursor = 6,
    InitialHistoryCursor = 7,
    LayerTree = 8,
    CanvasSpec = 9,
    AnimationTimeline = 10,
    CoverageTile = 11,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Envelope {
    pub kind: RecordKind,
    pub schema_version: u16,
    pub uncompressed_len: u64,
    pub checksum: ObjectHash,
    pub payload: Vec<u8>,
}

impl Envelope {
    #[must_use]
    pub fn new(kind: RecordKind, payload: Vec<u8>) -> Self {
        let checksum =
            ObjectHash::digest_tagged(b"nyatidraw-project-envelope-payload-v1", &payload);
        Self {
            kind,
            schema_version: RECORD_SCHEMA_VERSION,
            uncompressed_len: payload.len() as u64,
            checksum,
            payload,
        }
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.encode_payload(0, &self.payload)
    }

    /// Losslessly encodes a tile for storage, falling back to raw if compression
    /// fails or does not reduce size. Hashes always describe original bytes.
    #[must_use]
    pub fn encode_for_storage(&self) -> Vec<u8> {
        if matches!(self.kind, RecordKind::Tile | RecordKind::CoverageTile)
            && self.payload.len()
                == if self.kind == RecordKind::Tile {
                    TILE_BYTE_LEN
                } else {
                    COVERAGE_TILE_BYTE_LEN
                }
            && let Ok(compressed) = zstd::bulk::compress(&self.payload, 1)
            && compressed.len() < self.payload.len()
        {
            return self.encode_payload(1, &compressed);
        }
        self.encode()
    }

    fn encode_payload(&self, codec: u8, payload: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(payload.len().saturating_add(52));
        output.extend_from_slice(&RECORD_MAGIC);
        output.push(self.kind as u8);
        output.extend_from_slice(&self.schema_version.to_le_bytes());
        output.push(codec);
        output.extend_from_slice(&self.uncompressed_len.to_le_bytes());
        output.extend_from_slice(&self.checksum.0);
        output.extend_from_slice(payload);
        output
    }

    /// # Errors
    /// Accepts only the explicit RGBA8 and R8 object kinds, with their full checksum validation.
    pub fn decode_tile_object(bytes: &[u8]) -> Result<Self, WireError> {
        match bytes.get(8) {
            Some(1) => Self::decode(bytes, RecordKind::Tile),
            Some(11) => Self::decode(bytes, RecordKind::CoverageTile),
            _ => Err(WireError::InvalidEnum),
        }
    }

    /// Decodes and verifies a project record envelope.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid magic, schema, codec, length, kind, or checksum.
    pub fn decode(bytes: &[u8], expected_kind: RecordKind) -> Result<Self, WireError> {
        let mut decoder = Decoder::new(bytes);
        if decoder.array::<8>()? != RECORD_MAGIC {
            return Err(WireError::BadMagic);
        }
        let kind = RecordKind::try_from(decoder.u8()?)?;
        if kind != expected_kind {
            return Err(WireError::UnexpectedRecordKind {
                expected: expected_kind,
                actual: kind,
            });
        }
        let schema_version = decoder.u16()?;
        if schema_version != RECORD_SCHEMA_VERSION {
            return Err(WireError::UnsupportedSchema(schema_version));
        }
        let codec = decoder.u8()?;
        if codec > 1
            || (codec == 1 && !matches!(expected_kind, RecordKind::Tile | RecordKind::CoverageTile))
        {
            return Err(WireError::UnsupportedCodec(codec));
        }
        let uncompressed_len = decoder.u64()?;
        let checksum = ObjectHash(decoder.array()?);
        if expected_kind == RecordKind::CoverageTile
            && uncompressed_len != COVERAGE_TILE_BYTE_LEN as u64
        {
            return Err(WireError::LengthMismatch);
        }
        let stored = decoder.remaining();
        if codec == 0
            && expected_kind == RecordKind::CoverageTile
            && stored.len() != COVERAGE_TILE_BYTE_LEN
        {
            return Err(WireError::LengthMismatch);
        }
        let payload = if codec == 1 {
            // Never allocate from an untrusted declared length or frame size.
            let tile_bytes = if expected_kind == RecordKind::Tile {
                TILE_BYTE_LEN
            } else {
                COVERAGE_TILE_BYTE_LEN
            };
            if uncompressed_len != tile_bytes as u64 || stored.len() >= tile_bytes {
                return Err(WireError::LengthMismatch);
            }
            let frame_len = zstd::zstd_safe::find_frame_compressed_size(stored)
                .map_err(|_| WireError::LengthMismatch)?;
            if frame_len != stored.len() {
                return Err(WireError::TrailingBytes);
            }
            let mut pixels = vec![0; tile_bytes];
            let written = zstd::bulk::decompress_to_buffer(stored, &mut pixels[..])
                .map_err(|_| WireError::LengthMismatch)?;
            if written != tile_bytes {
                return Err(WireError::LengthMismatch);
            }
            pixels
        } else {
            stored.to_vec()
        };
        if u64::try_from(payload.len()).ok() != Some(uncompressed_len) {
            return Err(WireError::LengthMismatch);
        }
        let actual = ObjectHash::digest_tagged(b"nyatidraw-project-envelope-payload-v1", &payload);
        if actual != checksum {
            return Err(WireError::ChecksumMismatch);
        }
        Ok(Self {
            kind,
            schema_version,
            uncompressed_len,
            checksum,
            payload,
        })
    }
}

impl TryFrom<u8> for RecordKind {
    type Error = WireError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Tile),
            2 => Ok(Self::ContentRoot),
            3 => Ok(Self::StrokeCommit),
            4 => Ok(Self::HistoryNode),
            5 => Ok(Self::SnapshotHead),
            6 => Ok(Self::HistoryCursor),
            7 => Ok(Self::InitialHistoryCursor),
            8 => Ok(Self::LayerTree),
            9 => Ok(Self::CanvasSpec),
            10 => Ok(Self::AnimationTimeline),
            11 => Ok(Self::CoverageTile),
            _ => Err(WireError::InvalidEnum),
        }
    }
}

#[cfg(test)]
mod tile_codec_tests {
    use super::*;

    #[test]
    fn coverage_objects_and_root_planes_reject_type_confusion_and_preserve_image_only_roots() {
        let image = TileSnapshot::from_tiles([(
            TileKey::from_pixel(LayerId(1), 128, -1, 0),
            vec![127; TILE_BYTE_LEN],
        )])
        .unwrap();
        let key = CoverageTileKey::from_pixel(MaskId(2), 128, -1, 0);
        let masked = image
            .with_coverage_replacements([(key, vec![64; COVERAGE_TILE_BYTE_LEN])])
            .unwrap();
        let bytes = encode_root_manifest(&masked);
        let manifest = decode_root_manifest(&bytes).unwrap();
        assert_eq!(manifest.coverage[0].0, key);
        assert_eq!(manifest.root, masked.root());
        assert_eq!(
            encode_root_manifest(&masked.without_masks([MaskId(2)])),
            encode_root_manifest(&image)
        );
        let record = Envelope::new(RecordKind::CoverageTile, vec![64; COVERAGE_TILE_BYTE_LEN]);
        for encoded in [record.encode(), record.encode_for_storage()] {
            assert_eq!(Envelope::decode_tile_object(&encoded).unwrap(), record);
            assert!(Envelope::decode(&encoded, RecordKind::Tile).is_err());
        }
        for index in [48, bytes.len() - 1] {
            let mut damaged = bytes.clone();
            damaged[index] ^= 1;
            assert!(decode_root_manifest(&damaged).is_err());
        }
        assert!(decode_root_manifest(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn forged_manifest_cannot_redirect_reclamation_to_unrelated_artwork() {
        let snapshot = TileSnapshot::from_tiles([(
            TileKey::from_pixel(LayerId(1), 128, -128, 0),
            vec![127; TILE_BYTE_LEN],
        )])
        .unwrap();
        let mut bytes = encode_root_manifest(&snapshot);
        assert!(decode_root_manifest(&bytes).is_ok());
        *bytes.last_mut().unwrap() ^= 1;
        assert!(matches!(
            decode_root_manifest(&bytes),
            Err(WireError::RootMismatch)
        ));
    }

    #[test]
    fn tile_codec_preserves_exact_artwork_and_rejects_unbounded_or_corrupt_frames() {
        // Product risk: compression must preserve every channel, including RGB
        // under zero alpha, and hostile frames must not allocate arbitrary RAM.
        let mut random = vec![0; TILE_BYTE_LEN];
        let mut seed = 123_456_789_u32;
        for byte in &mut random {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed.to_le_bytes()[0];
        }
        for pixels in [vec![0; TILE_BYTE_LEN], vec![127; TILE_BYTE_LEN], random] {
            let envelope = Envelope::new(RecordKind::Tile, pixels.clone());
            for bytes in [envelope.encode(), envelope.encode_for_storage()] {
                let decoded = Envelope::decode(&bytes, RecordKind::Tile).unwrap();
                assert_eq!(decoded.payload, pixels);
                assert_eq!(decoded.checksum, envelope.checksum);
                assert!(bytes.len() <= pixels.len() + 52);
            }
        }
        let valid = Envelope::new(RecordKind::Tile, vec![127; TILE_BYTE_LEN]).encode_for_storage();
        assert_eq!(valid[11], 1);
        let mut cases = Vec::new();
        let mut bytes = valid.clone();
        bytes[12..20].copy_from_slice(&u64::MAX.to_le_bytes());
        cases.push(bytes);
        let mut bytes = valid.clone();
        bytes[20] ^= 1;
        cases.push(bytes);
        let mut bytes = valid.clone();
        bytes.push(0);
        cases.push(bytes);
        cases.push(valid[..valid.len() - 1].to_vec());
        let mut bytes = valid.clone();
        bytes[11] = 255;
        cases.push(bytes);
        let mut bytes = valid;
        bytes.truncate(52);
        bytes.extend(zstd::bulk::compress(&vec![1; TILE_BYTE_LEN + 1], 1).unwrap());
        cases.push(bytes);
        for bytes in cases {
            assert!(Envelope::decode(&bytes, RecordKind::Tile).is_err());
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommitBatchError {
    CommitMaterializationMismatch,
    BeforeSnapshotMismatch,
    HistoryOperationMismatch,
    HistoryRootMismatch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectCommitBatch {
    pub snapshot_id: SnapshotId,
    pub before: TileSnapshot,
    pub stroke: StrokeCommit,
    pub materialized: MaterializedStroke,
    pub history_node: HistoryNode,
}

impl ProjectCommitBatch {
    /// Builds the immutable unit accepted by a project writer.
    ///
    /// # Errors
    ///
    /// Returns an error when the stroke, tile roots, or history operation do
    /// not describe the same materialized transition.
    pub fn new(
        snapshot_id: SnapshotId,
        before: TileSnapshot,
        stroke: StrokeCommit,
        materialized: MaterializedStroke,
        history_node: HistoryNode,
    ) -> Result<Self, CommitBatchError> {
        if stroke.id != materialized.commit_id || stroke.before_root != materialized.before_root {
            return Err(CommitBatchError::CommitMaterializationMismatch);
        }
        if before.root() != stroke.before_root {
            return Err(CommitBatchError::BeforeSnapshotMismatch);
        }
        if history_node.before_root != stroke.before_root.id
            || history_node.after_root != materialized.after.root().id
        {
            return Err(CommitBatchError::HistoryRootMismatch);
        }
        match &history_node.operation {
            OperationRecord::Stroke {
                commit_id,
                recorded,
            } if *commit_id == stroke.id && *recorded == stroke.recorded => {}
            _ => return Err(CommitBatchError::HistoryOperationMismatch),
        }
        Ok(Self {
            snapshot_id,
            before,
            stroke,
            materialized,
            history_node,
        })
    }

    #[must_use]
    pub fn head(&self) -> ProjectHead {
        ProjectHead {
            snapshot_id: self.snapshot_id,
            before_root: self.before.root(),
            after_root: self.materialized.after.root(),
            history_head: self.history_node.id,
            stroke_commit: Some(self.stroke.id),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectHead {
    pub snapshot_id: SnapshotId,
    pub before_root: ContentRoot,
    pub after_root: ContentRoot,
    pub history_head: HistoryNodeId,
    pub stroke_commit: Option<StrokeCommitId>,
}

/// A durable content-root transition whose semantics are structural rather
/// than a replayable pen stroke (for example, materializing a white base
/// raster). The exact after-root remains the durable artwork authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectStructuralBatch {
    pub snapshot_id: SnapshotId,
    pub before: TileSnapshot,
    pub after: TileSnapshot,
    pub history_node: HistoryNode,
}

impl ProjectStructuralBatch {
    /// # Errors
    ///
    /// Returns an error when the node does not describe the supplied content
    /// root transition as a structural operation.
    pub fn new(
        snapshot_id: SnapshotId,
        before: TileSnapshot,
        after: TileSnapshot,
        history_node: HistoryNode,
    ) -> Result<Self, CommitBatchError> {
        if history_node.before_root != before.root().id
            || history_node.after_root != after.root().id
        {
            return Err(CommitBatchError::HistoryRootMismatch);
        }
        if !matches!(history_node.operation, OperationRecord::StructuralChange) {
            return Err(CommitBatchError::HistoryOperationMismatch);
        }
        Ok(Self {
            snapshot_id,
            before,
            after,
            history_node,
        })
    }

    #[must_use]
    pub fn head(&self) -> ProjectHead {
        ProjectHead {
            snapshot_id: self.snapshot_id,
            before_root: self.before.root(),
            after_root: self.after.root(),
            history_head: self.history_node.id,
            stroke_commit: None,
        }
    }
}

#[must_use]
pub fn encode_history_cursor(
    snapshot_id: SnapshotId,
    history_head: HistoryNodeId,
    root: ContentRoot,
) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(&snapshot_id.0.to_le_bytes());
    output.extend_from_slice(&history_head.0.to_le_bytes());
    encode_content_root(&mut output, root);
    output
}

/// # Errors
///
/// Returns an error when the cursor payload is malformed.
pub fn decode_history_cursor(bytes: &[u8]) -> Result<crate::ProjectHistoryCursor, WireError> {
    let mut decoder = Decoder::new(bytes);
    let cursor = crate::ProjectHistoryCursor {
        snapshot_id: SnapshotId(decoder.u128()?),
        history_head: Some(HistoryNodeId(decoder.u128()?)),
        root: decode_content_root(&mut decoder)?,
    };
    decoder.finish()?;
    Ok(cursor)
}

#[must_use]
pub fn encode_initial_history_cursor(snapshot_id: SnapshotId, root: ContentRoot) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(&snapshot_id.0.to_le_bytes());
    encode_content_root(&mut output, root);
    output
}

/// # Errors
///
/// Returns an error when the initial cursor payload is malformed.
pub fn decode_initial_history_cursor(
    bytes: &[u8],
) -> Result<crate::ProjectHistoryCursor, WireError> {
    let mut decoder = Decoder::new(bytes);
    let cursor = crate::ProjectHistoryCursor {
        snapshot_id: SnapshotId(decoder.u128()?),
        history_head: None,
        root: decode_content_root(&mut decoder)?,
    };
    decoder.finish()?;
    Ok(cursor)
}

/// Encodes the validated layer hierarchy in a bounded, versioned wire format.
///
/// This is deliberately not a memory-layout serialization of the Rust domain
/// types. Every enum tag, integer width, string length, and collection bound
/// is part of the project format contract.
///
/// # Errors
///
/// Returns an error when a layer name or total node count exceeds the project
/// format limits.
pub fn encode_layer_tree(tree: &LayerTree) -> Result<Vec<u8>, WireError> {
    fn has_color_effect(group: &GroupNode) -> bool {
        group.children.iter().any(|node| match node {
            LayerTreeNode::Raster(layer) => layer.color_effect.is_some(),
            LayerTreeNode::Group(child) => has_color_effect(child),
        })
    }
    let mut output = Vec::new();
    let version = if tree.has_masks() {
        5_u16
    } else if has_color_effect(tree.root()) {
        4_u16
    } else {
        3_u16
    };
    output.extend_from_slice(&version.to_le_bytes());
    let mut node_count = 0_usize;
    encode_group_node(&mut output, tree.root(), 0, &mut node_count, version)?;
    Ok(output)
}

/// Decodes and validates a bounded layer hierarchy.
///
/// # Errors
///
/// Returns an error for unsupported versions, malformed UTF-8, excessive
/// depth/count/name length, invalid tags, duplicate IDs, or mutable root
/// properties.
pub fn decode_layer_tree(bytes: &[u8]) -> Result<LayerTree, WireError> {
    let mut decoder = Decoder::new(bytes);
    let version = decoder.u16()?;
    if !(1..=LAYER_TREE_WIRE_VERSION).contains(&version) {
        return Err(WireError::InvalidData("unsupported layer tree version"));
    }
    let mut node_count = 0_usize;
    let root = decode_group_node(&mut decoder, 0, &mut node_count, version)?;
    decoder.finish()?;
    LayerTree::new(root).map_err(|_| WireError::InvalidData("invalid layer tree hierarchy"))
}

fn encode_group_node(
    output: &mut Vec<u8>,
    group: &GroupNode,
    depth: usize,
    node_count: &mut usize,
    version: u16,
) -> Result<(), WireError> {
    if depth > MAX_LAYER_TREE_DEPTH {
        return Err(WireError::InvalidData("layer tree exceeds depth limit"));
    }
    count_layer_node(node_count)?;
    output.push(2);
    output.extend_from_slice(&group.id.0.to_le_bytes());
    encode_layer_name(output, &group.name)?;
    output.push(u8::from(group.visible));
    output.extend_from_slice(&group.opacity_u16.to_le_bytes());
    output.push(u8::from(group.clip_to_below));
    output.push(group.blend_mode.tag());
    let child_count = u64::try_from(group.children.len())
        .map_err(|_| WireError::InvalidData("layer child count exceeds format"))?;
    output.extend_from_slice(&child_count.to_le_bytes());
    for child in &group.children {
        match child {
            LayerTreeNode::Raster(layer) => encode_raster_node(output, layer, node_count, version)?,
            LayerTreeNode::Group(child) => {
                encode_group_node(output, child, depth + 1, node_count, version)?;
            }
        }
    }
    Ok(())
}

fn encode_raster_node(
    output: &mut Vec<u8>,
    layer: &LayerNode,
    node_count: &mut usize,
    version: u16,
) -> Result<(), WireError> {
    count_layer_node(node_count)?;
    output.push(1);
    output.extend_from_slice(&layer.id.0.to_le_bytes());
    encode_layer_name(output, &layer.name)?;
    output.push(u8::from(layer.visible));
    output.push(u8::from(layer.locked));
    output.push(u8::from(layer.reference));
    output.extend_from_slice(&layer.opacity_u16.to_le_bytes());
    output.extend_from_slice(&layer.content_root.0.to_le_bytes());
    output.push(u8::from(layer.alpha_locked));
    output.push(u8::from(layer.clip_to_below));
    output.push(layer.blend_mode.tag());
    if version >= 4 {
        output.push(u8::from(layer.color_effect.is_some()));
        if let Some(effect) = layer.color_effect {
            output.push(u8::from(effect.enabled));
            output.extend_from_slice(&effect.dark_rgb);
            output.extend_from_slice(&effect.light_rgb);
        }
    }
    if version >= 5 {
        output.push(u8::from(layer.mask.is_some()));
        if let Some(mask) = layer.mask {
            output.extend_from_slice(&mask.id.0.to_le_bytes());
            output.push(u8::from(mask.enabled));
            output.push(mask.default_coverage);
        }
    }
    Ok(())
}

fn count_layer_node(node_count: &mut usize) -> Result<(), WireError> {
    *node_count = node_count
        .checked_add(1)
        .ok_or(WireError::InvalidData("layer node count overflow"))?;
    if *node_count > MAX_LAYER_TREE_NODES {
        return Err(WireError::InvalidData("layer tree exceeds node limit"));
    }
    Ok(())
}

fn decode_blend_mode(decoder: &mut Decoder<'_>) -> Result<LayerBlendMode, WireError> {
    LayerBlendMode::from_tag(decoder.u8()?).ok_or(WireError::InvalidEnum)
}

fn encode_layer_name(output: &mut Vec<u8>, name: &str) -> Result<(), WireError> {
    if name.len() > MAX_LAYER_NAME_BYTES {
        return Err(WireError::InvalidData("layer name exceeds byte limit"));
    }
    output.extend_from_slice(&(name.len() as u64).to_le_bytes());
    output.extend_from_slice(name.as_bytes());
    Ok(())
}

fn decode_group_node(
    decoder: &mut Decoder<'_>,
    depth: usize,
    node_count: &mut usize,
    version: u16,
) -> Result<GroupNode, WireError> {
    if depth > MAX_LAYER_TREE_DEPTH {
        return Err(WireError::InvalidData("layer tree exceeds depth limit"));
    }
    count_layer_node(node_count)?;
    if decoder.u8()? != 2 {
        return Err(WireError::InvalidData(
            "layer tree root/child is not a group",
        ));
    }
    let id = GroupId(decoder.u128()?);
    let name = decoder.bounded_string(MAX_LAYER_NAME_BYTES, "layer name exceeds byte limit")?;
    let visible = decoder.boolean()?;
    let opacity_u16 = decoder.u16()?;
    let clip_to_below = version >= 3 && decoder.boolean()?;
    let blend_mode = if version >= 3 {
        decode_blend_mode(decoder)?
    } else {
        LayerBlendMode::Normal
    };
    let remaining_nodes = MAX_LAYER_TREE_NODES - *node_count;
    let child_count = decoder.bounded_len(remaining_nodes, "layer child count exceeds limit")?;
    let mut children = Vec::with_capacity(child_count);
    for _ in 0..child_count {
        match decoder.peek_u8()? {
            1 => children.push(LayerTreeNode::Raster(decode_raster_node(
                decoder, node_count, version,
            )?)),
            2 => children.push(LayerTreeNode::Group(decode_group_node(
                decoder,
                depth + 1,
                node_count,
                version,
            )?)),
            _ => return Err(WireError::InvalidEnum),
        }
    }
    Ok(GroupNode {
        clip_to_below,
        blend_mode,
        id,
        name,
        visible,
        opacity_u16,
        children,
    })
}

fn decode_raster_node(
    decoder: &mut Decoder<'_>,
    node_count: &mut usize,
    version: u16,
) -> Result<LayerNode, WireError> {
    count_layer_node(node_count)?;
    if decoder.u8()? != 1 {
        return Err(WireError::InvalidData("layer child is not raster"));
    }
    Ok(LayerNode {
        id: LayerId(decoder.u128()?),
        name: decoder.bounded_string(MAX_LAYER_NAME_BYTES, "layer name exceeds byte limit")?,
        visible: decoder.boolean()?,
        locked: decoder.boolean()?,
        reference: version >= 2 && decoder.boolean()?,
        opacity_u16: decoder.u16()?,
        content_root: ContentRootId(decoder.u128()?),
        alpha_locked: version >= 3 && decoder.boolean()?,
        clip_to_below: version >= 3 && decoder.boolean()?,
        blend_mode: if version >= 3 {
            decode_blend_mode(decoder)?
        } else {
            LayerBlendMode::Normal
        },
        color_effect: if version >= 4 && decoder.boolean()? {
            Some(LayerColorEffect {
                enabled: decoder.boolean()?,
                dark_rgb: [decoder.u8()?, decoder.u8()?, decoder.u8()?],
                light_rgb: [decoder.u8()?, decoder.u8()?, decoder.u8()?],
            })
        } else {
            None
        },
        mask: if version >= 5 && decoder.boolean()? {
            Some(LayerMask {
                id: MaskId(decoder.u128()?),
                enabled: decoder.boolean()?,
                default_coverage: decoder.u8()?,
            })
        } else {
            None
        },
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootManifest {
    pub root: ContentRoot,
    pub tiles: Vec<(TileKey, ObjectHash)>,
    pub coverage: Vec<(CoverageTileKey, ObjectHash)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WireError {
    UnexpectedEof,
    TrailingBytes,
    BadMagic,
    UnexpectedRecordKind {
        expected: RecordKind,
        actual: RecordKind,
    },
    UnsupportedSchema(u16),
    UnsupportedCodec(u8),
    LengthMismatch,
    ChecksumMismatch,
    InvalidEnum,
    InvalidData(&'static str),
    RootMismatch,
    CommitMismatch,
    HistoryMismatch,
    TileSnapshot(TileSnapshotError),
    StrokeCommit(StrokeCommitError),
}

impl fmt::Display for WireError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for WireError {}

#[must_use]
pub fn encode_root_manifest(snapshot: &TileSnapshot) -> Vec<u8> {
    let mut output = Vec::new();
    encode_content_root(&mut output, snapshot.root());
    output.extend_from_slice(&TILE_EDGE.to_le_bytes());
    output.extend_from_slice(&(snapshot.len() as u64).to_le_bytes());
    for (key, tile) in snapshot.iter() {
        encode_tile_key(&mut output, key);
        output.extend_from_slice(&tile.hash().0);
    }
    if snapshot.coverage_len() != 0 {
        output.extend_from_slice(b"NYMASK01");
        output.extend_from_slice(&(snapshot.coverage_len() as u64).to_le_bytes());
        for (key, tile) in snapshot.coverage_iter() {
            output.extend_from_slice(&key.mask.0.to_le_bytes());
            output.push(key.mip);
            output.extend_from_slice(&key.x.to_le_bytes());
            output.extend_from_slice(&key.y.to_le_bytes());
            output.extend_from_slice(&tile.hash().0);
        }
    }
    output
}

/// # Errors
/// Rejects unknown planes, malformed or noncanonical keys, and wrong content roots.
pub fn decode_root_manifest(bytes: &[u8]) -> Result<RootManifest, WireError> {
    let mut decoder = Decoder::new(bytes);
    let root = decode_content_root(&mut decoder)?;
    if decoder.u32()? != TILE_EDGE {
        return Err(WireError::InvalidData("unsupported tile edge"));
    }
    let count = decoder.bounded_len(
        decoder.remaining_len() / ROOT_ENTRY_ENCODED_LEN,
        "root entry count exceeds payload",
    )?;
    let mut tiles = Vec::with_capacity(count);
    for _ in 0..count {
        tiles.push((decode_tile_key(&mut decoder)?, ObjectHash(decoder.array()?)));
    }
    let mut coverage = Vec::new();
    if decoder.remaining_len() != 0 {
        if decoder.array::<8>()? != *b"NYMASK01" {
            return Err(WireError::InvalidData("unsupported root plane"));
        }
        let count = decoder.bounded_len(
            decoder.remaining_len() / ROOT_ENTRY_ENCODED_LEN,
            "coverage count exceeds payload",
        )?;
        if count == 0 {
            return Err(WireError::InvalidData("noncanonical empty coverage plane"));
        }
        coverage.reserve(count);
        for _ in 0..count {
            let key = CoverageTileKey {
                mask: MaskId(decoder.u128()?),
                mip: decoder.u8()?,
                x: decoder.i32()?,
                y: decoder.i32()?,
            };
            if key.mask.0 == 0 || key.mip != 0 {
                return Err(WireError::InvalidData("invalid coverage key"));
            }
            coverage.push((key, ObjectHash(decoder.array()?)));
        }
    }
    decoder.finish()?;
    if tiles.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        || coverage.windows(2).any(|pair| pair[0].0 >= pair[1].0)
    {
        return Err(WireError::InvalidData("root entries not canonical"));
    }
    let tag = if coverage.is_empty() {
        b"nyatidraw-content-root-v1".as_slice()
    } else {
        b"nyatidraw-content-root-planes-v2".as_slice()
    };
    if ObjectHash::digest_tagged(tag, &bytes[48..]) != root.hash {
        return Err(WireError::RootMismatch);
    }
    Ok(RootManifest {
        root,
        tiles,
        coverage,
    })
}

#[must_use]
pub fn encode_stroke_commit(commit: &StrokeCommit) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(&(commit.id.0).0);
    output.extend_from_slice(&commit.parent_snapshot.0.to_le_bytes());
    output.extend_from_slice(&commit.layer.0.to_le_bytes());
    encode_content_root(&mut output, commit.before_root);
    encode_bounds(&mut output, commit.affected_tiles);
    encode_brush_preset(&mut output, commit.brush.preset);
    encode_recorded_stroke(&mut output, &commit.recorded);
    output.extend_from_slice(&commit.color.0);
    output.extend_from_slice(
        &u64::try_from(commit.samples().len())
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    for sample in commit.samples() {
        encode_sample(&mut output, sample);
    }
    // This marker must precede selection: historical selection formats consume
    // all remaining bytes as packed coverage. Unlocked bytes remain unchanged.
    if commit.alpha_locked() {
        output.extend_from_slice(&ALPHA_LOCK_EXTENSION);
    }
    if let Some(selection) = commit.selection() {
        let origin = selection.origin();
        if !selection.is_binary() {
            output.extend_from_slice(&FRACTIONAL_SELECTION_EXTENSION);
            output.extend_from_slice(&origin[0].to_le_bytes());
            output.extend_from_slice(&origin[1].to_le_bytes());
        } else if origin == [0, 0] {
            output.extend_from_slice(&SELECTION_EXTENSION);
        } else {
            output.extend_from_slice(&SIGNED_SELECTION_EXTENSION);
            output.extend_from_slice(&origin[0].to_le_bytes());
            output.extend_from_slice(&origin[1].to_le_bytes());
        }
        let [width, height] = selection.dimensions();
        output.extend_from_slice(&width.to_le_bytes());
        output.extend_from_slice(&height.to_le_bytes());
        if selection.is_binary() {
            output.extend_from_slice(&selection.packed_bits());
        } else {
            output.extend_from_slice(selection.coverage_bytes());
        }
    }
    output
}

/// Decodes and re-seals a semantic stroke against its stored before snapshot.
///
/// # Errors
///
/// Returns an error when the payload is malformed or deterministic sealing no
/// longer produces the stored commit identifier and bounds.
pub fn decode_stroke_commit(
    bytes: &[u8],
    before: &TileSnapshot,
) -> Result<StrokeCommit, WireError> {
    let mut decoder = Decoder::new(bytes);
    let expected_id = StrokeCommitId(ObjectHash(decoder.array()?));
    let parent_snapshot = SnapshotId(decoder.u128()?);
    let layer = LayerId(decoder.u128()?);
    let before_root = decode_content_root(&mut decoder)?;
    let affected_tiles = decode_bounds(&mut decoder)?;
    let brush = BrushSnapshot {
        preset: decode_brush_preset(&mut decoder)?,
    };
    let recorded = decode_recorded_stroke(&mut decoder)?;
    let color = StrokeColor::new(decoder.array()?).map_err(WireError::StrokeCommit)?;
    let sample_count = decoder.bounded_len(
        MAX_SAMPLES_PER_STROKE.min(decoder.remaining_len() / SAMPLE_MIN_ENCODED_LEN),
        "sample count exceeds bounded payload",
    )?;
    let mut samples = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        samples.push(decode_sample(&mut decoder)?);
    }
    let alpha_locked = decoder.bytes[decoder.position..].starts_with(&ALPHA_LOCK_EXTENSION);
    if alpha_locked {
        let _ = decoder.array::<8>()?;
    }
    let selection = if decoder.remaining_len() == 0 {
        None
    } else {
        let extension = decoder.array::<8>()?;
        let origin = match extension {
            FRACTIONAL_SELECTION_EXTENSION => [decoder.i32()?, decoder.i32()?],
            SELECTION_EXTENSION => [0, 0],
            SIGNED_SELECTION_EXTENSION => {
                let origin = [decoder.i32()?, decoder.i32()?];
                if origin == [0, 0] {
                    return Err(WireError::InvalidData(
                        "noncanonical signed selection origin",
                    ));
                }
                origin
            }
            _ => {
                return Err(WireError::InvalidData(
                    "unsupported stroke selection extension",
                ));
            }
        };
        let width = decoder.u32()?;
        let height = decoder.u32()?;
        let packed = &decoder.bytes[decoder.position..];
        decoder.position = decoder.bytes.len();
        let selection = if extension == FRACTIONAL_SELECTION_EXTENSION {
            let selection = StrokeSelection::from_coverage_at(origin, [width, height], packed)
                .map_err(|_| WireError::InvalidData("invalid fractional selection coverage"))?;
            if selection.is_binary() {
                return Err(WireError::InvalidData("noncanonical fractional selection"));
            }
            selection
        } else {
            StrokeSelection::from_packed_bits_at(origin, [width, height], packed)
                .map_err(|_| WireError::InvalidData("invalid stroke selection coverage"))?
        };
        Some(Arc::new(selection))
    };
    decoder.finish()?;
    if before.root() != before_root {
        return Err(WireError::RootMismatch);
    }
    let commit = StrokeCommit::seal_with_options(
        parent_snapshot,
        layer,
        before,
        brush,
        recorded,
        color,
        samples,
        selection,
        alpha_locked,
    )
    .map_err(WireError::StrokeCommit)?;
    if commit.id != expected_id || commit.affected_tiles != affected_tiles {
        return Err(WireError::CommitMismatch);
    }
    Ok(commit)
}

/// Bounds replay and selection expansion before decoding an untrusted stroke.
/// This is a conservative resource gate, not a replacement for deterministic
/// commit validation. Native decoding remains unchanged.
///
/// # Errors
/// Returns an error for malformed input or strokes exceeding the import budget.
pub fn preflight_stroke_decode(bytes: &[u8], max_affected_tiles: usize) -> Result<(), WireError> {
    let mut decoder = Decoder::new(bytes);
    let _id = decoder.array::<32>()?;
    let _parent_snapshot = decoder.u128()?;
    let _layer = decoder.u128()?;
    let _before_root = decode_content_root(&mut decoder)?;
    let bounds = decode_bounds(&mut decoder)?;
    let max_tiles = u32::try_from(max_affected_tiles)
        .map_err(|_| WireError::InvalidData("invalid stroke import tile budget"))?;
    let width = i64::from(bounds.max_x_exclusive) - i64::from(bounds.min_x);
    let height = i64::from(bounds.max_y_exclusive) - i64::from(bounds.min_y);
    if width
        .checked_mul(height)
        .is_none_or(|area| area > i64::from(max_tiles))
    {
        return Err(WireError::InvalidData("stroke bounds exceed import budget"));
    }
    let preset = decode_brush_preset(&mut decoder)?;
    let mut budget = StrokeReplayBudget::new(preset, max_tiles)?;
    let _recorded = decode_recorded_stroke(&mut decoder)?;
    let _color = decoder.array::<4>()?;
    let sample_count = decoder.bounded_len(
        MAX_SAMPLES_PER_STROKE.min(decoder.remaining_len() / SAMPLE_MIN_ENCODED_LEN),
        "sample count exceeds bounded payload",
    )?;
    if sample_count == 0 {
        return Err(WireError::InvalidData("empty stroke sample stream"));
    }
    for _ in 0..sample_count {
        budget.push(decode_sample(&mut decoder)?)?;
    }
    preflight_stroke_selection(&mut decoder, max_tiles)?;
    decoder.finish()
}

const IMPORT_RASTER_WORK: f64 = 134_217_728.0;

struct StrokeReplayBudget {
    preset: BrushPreset,
    radius: f64,
    min: Point,
    max: Point,
    previous: Option<StylusSample>,
    estimated_dabs: f64,
    wide: Option<(
        nyatidraw_brush::RoundBrushStroke,
        Vec<nyatidraw_brush::BrushDab>,
    )>,
    max_tiles: u32,
}

impl StrokeReplayBudget {
    fn new(preset: BrushPreset, max_tiles: u32) -> Result<Self, WireError> {
        if !matches!(
            preset.engine_version,
            1..=nyatidraw_brush::MAX_BRUSH_ENGINE_VERSION
        ) || !preset.size_px.is_finite()
            || !preset.spacing_ratio.is_finite()
        {
            return Err(WireError::InvalidData("unsupported stroke import preset"));
        }
        Ok(Self {
            preset,
            // v3 rounds both dab centers and radii to 1/16 document pixels.
            radius: f64::from(preset.size_px.max(0.0))
                * 0.5
                * (1. + f64::from(preset.material.scatter) / 100.)
                + 0.125,
            min: Point {
                x: f64::INFINITY,
                y: f64::INFINITY,
            },
            max: Point {
                x: f64::NEG_INFINITY,
                y: f64::NEG_INFINITY,
            },
            previous: None,
            estimated_dabs: if preset.engine_version >= 4 { 2.0 } else { 1.0 },
            wide: None,
            max_tiles,
        })
    }

    fn push(&mut self, sample: StylusSample) -> Result<(), WireError> {
        let point = sample.position_document;
        if !point.x.is_finite() || !point.y.is_finite() || !sample.pressure.is_finite() {
            return Err(WireError::InvalidData("nonfinite stroke import sample"));
        }
        self.min.x = self.min.x.min(point.x - self.radius);
        self.min.y = self.min.y.min(point.y - self.radius);
        self.max.x = self.max.x.max(point.x + self.radius);
        self.max.y = self.max.y.max(point.y + self.radius);
        let edge = f64::from(TILE_EDGE);
        let tile_width = (self.max.x / edge).floor() - (self.min.x / edge).floor() + 1.0;
        let tile_height = (self.max.y / edge).floor() - (self.min.y / edge).floor() + 1.0;
        let tile_area = tile_width * tile_height;
        if self.min.x < f64::from(i32::MIN)
            || self.min.y < f64::from(i32::MIN)
            || self.max.x > f64::from(i32::MAX)
            || self.max.y > f64::from(i32::MAX)
            || !tile_area.is_finite()
            || tile_area > f64::from(self.max_tiles)
        {
            return Err(WireError::InvalidData(
                "stroke samples exceed import tile budget",
            ));
        }
        let dab_edge = (self.radius * 2.0).ceil() + 2.0;
        if self.preset.wide_contact() || self.preset.material.taper.active() {
            // A broad stamp spans many tiles. Counting one for every input
            // packet would reject even short, slowly drawn strokes on reopen.
            let mut evaluator = nyatidraw_brush::RoundBrushEvaluator::default();
            if let Some((token, scratch)) = &mut self.wide {
                scratch.clear();
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let max_dabs = (IMPORT_RASTER_WORK / (dab_edge * dab_edge)).min(65_536.0) as u64;
                evaluator.push_live(
                    token,
                    &[sample],
                    scratch,
                    nyatidraw_brush::LiveDabLimits {
                        per_segment: max_dabs,
                        per_stroke: max_dabs,
                    },
                );
                if token.is_discontinuous() {
                    return Err(WireError::InvalidData(
                        "wide stroke replay exceeds dab budget",
                    ));
                }
                self.estimated_dabs +=
                    f64::from(u32::try_from(scratch.len()).expect("bounded dabs"));
            } else {
                let mut scratch = Vec::new();
                let token = nyatidraw_brush::begin_round_stroke(
                    &mut evaluator,
                    &self.preset,
                    sample,
                    &mut scratch,
                );
                self.wide = Some((token, scratch));
                self.estimated_dabs = if self.preset.material.taper.active() {
                    0.
                } else {
                    1.
                };
            }
        } else if let Some(previous) = self.previous {
            let distance = (point.x - previous.position_document.x)
                .hypot(point.y - previous.position_document.y);
            let spacing = f64::from(nyatidraw_brush::segment_spacing_px(
                &self.preset,
                previous,
                sample,
            ));
            self.estimated_dabs += (distance / spacing).ceil() + 1.0;
        }
        self.previous = Some(sample);
        let pending = self
            .wide
            .as_ref()
            .map_or(0, |(token, _)| token.pending_dabs());
        let total = self.estimated_dabs + f64::from(u32::try_from(pending).expect("bounded tip"));
        if total > 65_536.0
            || total * dab_edge * dab_edge > IMPORT_RASTER_WORK
            || total * tile_area > 16_777_216.0
        {
            return Err(WireError::InvalidData(
                "stroke replay exceeds import work budget",
            ));
        }
        Ok(())
    }
}

fn preflight_stroke_selection(decoder: &mut Decoder<'_>, max_tiles: u32) -> Result<(), WireError> {
    if decoder.bytes[decoder.position..].starts_with(&ALPHA_LOCK_EXTENSION) {
        let _ = decoder.array::<8>()?;
    }
    if decoder.remaining_len() == 0 {
        return Ok(());
    }
    let extension = decoder.array::<8>()?;
    match extension {
        FRACTIONAL_SELECTION_EXTENSION => {
            let _origin = [decoder.i32()?, decoder.i32()?];
        }
        SELECTION_EXTENSION => {}
        SIGNED_SELECTION_EXTENSION => {
            if [decoder.i32()?, decoder.i32()?] == [0, 0] {
                return Err(WireError::InvalidData(
                    "noncanonical signed selection origin",
                ));
            }
        }
        _ => {
            return Err(WireError::InvalidData(
                "unsupported stroke selection extension",
            ));
        }
    }
    let width = u64::from(decoder.u32()?);
    let height = u64::from(decoder.u32()?);
    let pixels = width * height;
    let pixel_budget = u64::from(max_tiles) * u64::from(TILE_EDGE).pow(2);
    if pixels == 0 || pixels > pixel_budget {
        return Err(WireError::InvalidData(
            "stroke selection exceeds import pixel budget",
        ));
    }
    if u64::try_from(decoder.remaining_len()).ok()
        != Some(if extension == FRACTIONAL_SELECTION_EXTENSION {
            pixels
        } else {
            pixels.div_ceil(8)
        })
    {
        return Err(WireError::InvalidData("invalid stroke selection coverage"));
    }
    decoder.position = decoder.bytes.len();
    Ok(())
}

#[must_use]
pub fn encode_history_node(node: &HistoryNode) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(&node.id.0.to_le_bytes());
    encode_optional_u128(&mut output, node.parent.map(|id| id.0));
    output.extend_from_slice(&node.timestamp_ns.to_le_bytes());
    let origin = if node.origin == nyatidraw_api::HistoryOrigin::Assistant {
        0x80
    } else {
        0
    };
    match &node.operation {
        OperationRecord::Stroke {
            commit_id,
            recorded,
        } => {
            output.push(1 | origin);
            output.extend_from_slice(&(commit_id.0).0);
            encode_recorded_stroke(&mut output, recorded);
        }
        OperationRecord::StructuralChange => output.push(2 | origin),
    }
    output.extend_from_slice(&node.before_root.0.to_le_bytes());
    output.extend_from_slice(&node.after_root.0.to_le_bytes());
    output
}

/// # Errors
///
/// Returns an error when a history node payload is malformed.
pub fn decode_history_node(bytes: &[u8]) -> Result<HistoryNode, WireError> {
    let mut decoder = Decoder::new(bytes);
    let id = HistoryNodeId(decoder.u128()?);
    let parent = decode_optional_u128(&mut decoder)?.map(HistoryNodeId);
    let timestamp_ns = decoder.u64()?;
    let tag = decoder.u8()?;
    let origin = if tag & 0x80 != 0 {
        nyatidraw_api::HistoryOrigin::Assistant
    } else {
        nyatidraw_api::HistoryOrigin::Editor
    };
    let operation = match tag & 0x7f {
        1 => OperationRecord::Stroke {
            commit_id: StrokeCommitId(ObjectHash(decoder.array()?)),
            recorded: decode_recorded_stroke(&mut decoder)?,
        },
        2 => OperationRecord::StructuralChange,
        _ => return Err(WireError::InvalidEnum),
    };
    let before_root = ContentRootId(decoder.u128()?);
    let after_root = ContentRootId(decoder.u128()?);
    decoder.finish()?;
    Ok(HistoryNode {
        origin,
        id,
        parent,
        timestamp_ns,
        operation,
        before_root,
        after_root,
    })
}

#[must_use]
pub fn encode_project_head(head: ProjectHead) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(&head.snapshot_id.0.to_le_bytes());
    encode_content_root(&mut output, head.before_root);
    encode_content_root(&mut output, head.after_root);
    output.extend_from_slice(&head.history_head.0.to_le_bytes());
    match head.stroke_commit {
        Some(commit) => {
            output.push(1);
            output.extend_from_slice(&(commit.0).0);
        }
        None => output.push(0),
    }
    output
}

/// # Errors
///
/// Returns an error when a snapshot head payload is malformed.
pub fn decode_project_head(bytes: &[u8]) -> Result<ProjectHead, WireError> {
    let mut decoder = Decoder::new(bytes);
    let snapshot_id = SnapshotId(decoder.u128()?);
    let before_root = decode_content_root(&mut decoder)?;
    let after_root = decode_content_root(&mut decoder)?;
    let history_head = HistoryNodeId(decoder.u128()?);
    // The original Sprint 2 payload ended with the 32-byte stroke ID. Sprint 3
    // added an explicit option tag so structural heads can omit it. Accept the
    // old fixed-width tail without weakening the strict lengths of either new
    // representation.
    let stroke_commit = match decoder.remaining_len() {
        32 => Some(StrokeCommitId(ObjectHash(decoder.array()?))),
        1 | 33 => match decoder.u8()? {
            0 => None,
            1 => Some(StrokeCommitId(ObjectHash(decoder.array()?))),
            _ => return Err(WireError::InvalidEnum),
        },
        _ => return Err(WireError::LengthMismatch),
    };
    let head = ProjectHead {
        snapshot_id,
        before_root,
        after_root,
        history_head,
        stroke_commit,
    };
    decoder.finish()?;
    Ok(head)
}

fn encode_content_root(output: &mut Vec<u8>, root: ContentRoot) {
    output.extend_from_slice(&root.id.0.to_le_bytes());
    output.extend_from_slice(&root.hash.0);
}

fn decode_content_root(decoder: &mut Decoder<'_>) -> Result<ContentRoot, WireError> {
    let root = ContentRoot {
        id: ContentRootId(decoder.u128()?),
        hash: ObjectHash(decoder.array()?),
    };
    if root.hash.content_root_id() != root.id {
        return Err(WireError::RootMismatch);
    }
    Ok(root)
}

fn encode_bounds(output: &mut Vec<u8>, bounds: TileBounds) {
    output.extend_from_slice(&bounds.min_x.to_le_bytes());
    output.extend_from_slice(&bounds.min_y.to_le_bytes());
    output.extend_from_slice(&bounds.max_x_exclusive.to_le_bytes());
    output.extend_from_slice(&bounds.max_y_exclusive.to_le_bytes());
}

fn decode_bounds(decoder: &mut Decoder<'_>) -> Result<TileBounds, WireError> {
    let bounds = TileBounds {
        min_x: decoder.i32()?,
        min_y: decoder.i32()?,
        max_x_exclusive: decoder.i32()?,
        max_y_exclusive: decoder.i32()?,
    };
    if bounds.min_x >= bounds.max_x_exclusive || bounds.min_y >= bounds.max_y_exclusive {
        return Err(WireError::InvalidData("invalid tile bounds"));
    }
    Ok(bounds)
}

fn encode_brush_preset(output: &mut Vec<u8>, preset: BrushPreset) {
    output.extend_from_slice(&preset.id.0.to_le_bytes());
    output.extend_from_slice(&preset.schema_version.to_le_bytes());
    output.extend_from_slice(&preset.engine_version.to_le_bytes());
    output.extend_from_slice(&preset.size_px.to_bits().to_le_bytes());
    output.extend_from_slice(&preset.opacity.to_bits().to_le_bytes());
    output.extend_from_slice(&preset.flow.to_bits().to_le_bytes());
    output.extend_from_slice(&preset.spacing_ratio.to_bits().to_le_bytes());
    if preset.engine_version >= 2 {
        output.extend_from_slice(&[
            u8::from(preset.size_pressure),
            u8::from(preset.opacity_pressure),
        ]);
        for value in [
            preset.size_min_ratio,
            preset.opacity_min_ratio,
            preset.hardness,
        ] {
            output.extend_from_slice(&value.to_bits().to_le_bytes());
        }
    }
    if nyatidraw_brush::records_material(preset.engine_version) {
        output.extend_from_slice(&preset.material.encode());
    }
    if let Some(grain_version) = nyatidraw_brush::pencil_grain_version(preset.engine_version) {
        output.push(grain_version);
        output.extend_from_slice(&nyatidraw_brush::PENCIL_PAPER_SEED.to_le_bytes());
    }
}

fn decode_brush_preset(decoder: &mut Decoder<'_>) -> Result<BrushPreset, WireError> {
    let mut preset = BrushPreset {
        material: nyatidraw_brush::BrushMaterial::PLAIN,
        id: BrushPresetId(decoder.u128()?),
        schema_version: decoder.u32()?,
        engine_version: decoder.u32()?,
        size_px: f32::from_bits(decoder.u32()?),
        opacity: f32::from_bits(decoder.u32()?),
        flow: f32::from_bits(decoder.u32()?),
        spacing_ratio: f32::from_bits(decoder.u32()?),
        size_pressure: true,
        opacity_pressure: true,
        size_min_ratio: 0.0,
        opacity_min_ratio: 0.0,
        hardness: 1.0,
    };
    if !matches!(
        preset.engine_version,
        1..=nyatidraw_brush::MAX_BRUSH_ENGINE_VERSION
    ) {
        return Err(WireError::InvalidData("unsupported brush engine version"));
    }
    if preset.engine_version >= 2 {
        preset.size_pressure = match decoder.array::<1>()?[0] {
            0 => false,
            1 => true,
            _ => return Err(WireError::InvalidData("invalid pressure switch")),
        };
        preset.opacity_pressure = match decoder.array::<1>()?[0] {
            0 => false,
            1 => true,
            _ => return Err(WireError::InvalidData("invalid pressure switch")),
        };
        preset.size_min_ratio = f32::from_bits(decoder.u32()?);
        preset.opacity_min_ratio = f32::from_bits(decoder.u32()?);
        preset.hardness = f32::from_bits(decoder.u32()?);
    }
    if nyatidraw_brush::records_material(preset.engine_version) {
        let bytes = decoder.array::<{ nyatidraw_api::BrushMaterial::BYTES }>()?;
        preset.material = nyatidraw_api::BrushMaterial::decode(&bytes)
            .ok_or(WireError::InvalidData("invalid brush material"))?;
        if !preset.material_matches_engine() {
            return Err(WireError::InvalidData(
                "material does not match brush engine",
            ));
        }
    }
    if let Some(grain_version) = nyatidraw_brush::pencil_grain_version(preset.engine_version)
        && (decoder.u8()? != grain_version || decoder.u32()? != nyatidraw_brush::PENCIL_PAPER_SEED)
    {
        return Err(WireError::InvalidData("unsupported pencil paper contract"));
    }
    Ok(preset)
}

fn encode_recorded_stroke(output: &mut Vec<u8>, recorded: &RecordedStroke) {
    output.extend_from_slice(&recorded.brush_engine_version.to_le_bytes());
    output.extend_from_slice(&recorded.preset_id.0.to_le_bytes());
    output.extend_from_slice(&recorded.preset_schema_version.to_le_bytes());
    output.extend_from_slice(&recorded.random_seed.to_le_bytes());
    output.extend_from_slice(&recorded.sample_count.to_le_bytes());
    output.extend_from_slice(&recorded.first_sample_sequence.to_le_bytes());
    output.extend_from_slice(&recorded.last_sample_sequence.to_le_bytes());
    if nyatidraw_brush::records_taper_scale(recorded.brush_engine_version) {
        output.extend_from_slice(&recorded.taper_scale_milli.to_le_bytes());
    }
}

fn decode_recorded_stroke(decoder: &mut Decoder<'_>) -> Result<RecordedStroke, WireError> {
    let brush_engine_version = decoder.u32()?;
    Ok(RecordedStroke {
        brush_engine_version,
        preset_id: BrushPresetId(decoder.u128()?),
        preset_schema_version: decoder.u32()?,
        random_seed: decoder.u64()?,
        sample_count: decoder.u64()?,
        first_sample_sequence: decoder.u64()?,
        last_sample_sequence: decoder.u64()?,
        taper_scale_milli: if nyatidraw_brush::records_taper_scale(brush_engine_version) {
            let scale = decoder.u32()?;
            if scale == 0 {
                return Err(WireError::InvalidData("invalid taper scale"));
            }
            scale
        } else {
            0
        },
    })
}

fn encode_tile_key(output: &mut Vec<u8>, key: TileKey) {
    output.extend_from_slice(&key.layer.0.to_le_bytes());
    output.push(key.mip);
    output.extend_from_slice(&key.x.to_le_bytes());
    output.extend_from_slice(&key.y.to_le_bytes());
}

fn decode_tile_key(decoder: &mut Decoder<'_>) -> Result<TileKey, WireError> {
    Ok(TileKey {
        layer: LayerId(decoder.u128()?),
        mip: decoder.u8()?,
        x: decoder.i32()?,
        y: decoder.i32()?,
    })
}

fn encode_sample(output: &mut Vec<u8>, sample: &StylusSample) {
    output.extend_from_slice(&sample.sequence.to_le_bytes());
    output.extend_from_slice(&sample.timestamp_ns.to_le_bytes());
    output.extend_from_slice(&sample.device_id.to_le_bytes());
    output.push(match sample.phase {
        PointerPhase::Begin => 0,
        PointerPhase::Move => 1,
        PointerPhase::End => 2,
        PointerPhase::Cancel => 3,
    });
    output.extend_from_slice(&sample.position_document.x.to_bits().to_le_bytes());
    output.extend_from_slice(&sample.position_document.y.to_bits().to_le_bytes());
    output.extend_from_slice(&sample.pressure.to_bits().to_le_bytes());
    encode_optional_pair(output, sample.tilt);
    encode_optional_f32(output, sample.twist_radians);
    encode_optional_f32(output, sample.tangential_pressure);
    output.extend_from_slice(&sample.buttons.0.to_le_bytes());
    output.push(u8::from(sample.eraser));
    output.extend_from_slice(&sample.viewport_revision.to_le_bytes());
}

fn decode_sample(decoder: &mut Decoder<'_>) -> Result<StylusSample, WireError> {
    let sequence = decoder.u64()?;
    let timestamp_ns = decoder.u64()?;
    let device_id = decoder.u64()?;
    let phase = match decoder.u8()? {
        0 => PointerPhase::Begin,
        1 => PointerPhase::Move,
        2 => PointerPhase::End,
        3 => PointerPhase::Cancel,
        _ => return Err(WireError::InvalidEnum),
    };
    let position_document = Point {
        x: f64::from_bits(decoder.u64()?),
        y: f64::from_bits(decoder.u64()?),
    };
    let pressure = f32::from_bits(decoder.u32()?);
    let tilt = decode_optional_pair(decoder)?;
    let twist_radians = decode_optional_f32(decoder)?;
    let tangential_pressure = decode_optional_f32(decoder)?;
    let buttons = PenButtons(decoder.u32()?);
    let eraser = match decoder.u8()? {
        0 => false,
        1 => true,
        _ => return Err(WireError::InvalidEnum),
    };
    let viewport_revision = decoder.u64()?;
    Ok(StylusSample {
        sequence,
        timestamp_ns,
        device_id,
        phase,
        position_document,
        pressure,
        tilt,
        twist_radians,
        tangential_pressure,
        buttons,
        eraser,
        viewport_revision,
    })
}

fn encode_optional_u128(output: &mut Vec<u8>, value: Option<u128>) {
    match value {
        Some(value) => {
            output.push(1);
            output.extend_from_slice(&value.to_le_bytes());
        }
        None => output.push(0),
    }
}

fn decode_optional_u128(decoder: &mut Decoder<'_>) -> Result<Option<u128>, WireError> {
    match decoder.u8()? {
        0 => Ok(None),
        1 => Ok(Some(decoder.u128()?)),
        _ => Err(WireError::InvalidEnum),
    }
}

fn encode_optional_pair(output: &mut Vec<u8>, value: Option<[f32; 2]>) {
    match value {
        Some([x, y]) => {
            output.push(1);
            output.extend_from_slice(&x.to_bits().to_le_bytes());
            output.extend_from_slice(&y.to_bits().to_le_bytes());
        }
        None => output.push(0),
    }
}

fn decode_optional_pair(decoder: &mut Decoder<'_>) -> Result<Option<[f32; 2]>, WireError> {
    match decoder.u8()? {
        0 => Ok(None),
        1 => Ok(Some([
            f32::from_bits(decoder.u32()?),
            f32::from_bits(decoder.u32()?),
        ])),
        _ => Err(WireError::InvalidEnum),
    }
}

fn encode_optional_f32(output: &mut Vec<u8>, value: Option<f32>) {
    match value {
        Some(value) => {
            output.push(1);
            output.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        None => output.push(0),
    }
}

fn decode_optional_f32(decoder: &mut Decoder<'_>) -> Result<Option<f32>, WireError> {
    match decoder.u8()? {
        0 => Ok(None),
        1 => Ok(Some(f32::from_bits(decoder.u32()?))),
        _ => Err(WireError::InvalidEnum),
    }
}

struct Decoder<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Decoder<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let end = self
            .position
            .checked_add(N)
            .ok_or(WireError::UnexpectedEof)?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or(WireError::UnexpectedEof)?;
        self.position = end;
        bytes.try_into().map_err(|_| WireError::UnexpectedEof)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.array::<1>()?[0])
    }

    fn peek_u8(&self) -> Result<u8, WireError> {
        self.bytes
            .get(self.position)
            .copied()
            .ok_or(WireError::UnexpectedEof)
    }

    fn boolean(&mut self) -> Result<bool, WireError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::InvalidEnum),
        }
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32, WireError> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn u128(&mut self) -> Result<u128, WireError> {
        Ok(u128::from_le_bytes(self.array()?))
    }

    fn bounded_len(&mut self, maximum: usize, message: &'static str) -> Result<usize, WireError> {
        let length = usize::try_from(self.u64()?).map_err(|_| WireError::LengthMismatch)?;
        if length > maximum {
            return Err(WireError::InvalidData(message));
        }
        Ok(length)
    }

    fn bounded_string(
        &mut self,
        maximum: usize,
        message: &'static str,
    ) -> Result<String, WireError> {
        let length = self.bounded_len(maximum, message)?;
        let end = self
            .position
            .checked_add(length)
            .ok_or(WireError::UnexpectedEof)?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or(WireError::UnexpectedEof)?;
        self.position = end;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| WireError::InvalidData("layer name is not UTF-8"))
    }

    const fn remaining_len(&self) -> usize {
        self.bytes.len() - self.position
    }

    fn remaining(&mut self) -> &'a [u8] {
        let remaining = &self.bytes[self.position..];
        self.position = self.bytes.len();
        remaining
    }

    fn finish(self) -> Result<(), WireError> {
        if self.position == self.bytes.len() {
            Ok(())
        } else {
            Err(WireError::TrailingBytes)
        }
    }
}

#[cfg(test)]
mod project_head_compatibility_tests {
    use super::*;
    use nyatidraw_brush::{BrushEvaluator, RoundBrushEvaluator, begin_round_stroke};
    use nyatidraw_stroke::StrokeMaterializer;

    #[test]
    fn fractional_selection_wire_preserves_coverage_hash_and_replay_without_changing_binary_format()
    {
        let preset = BrushPreset {
            material: nyatidraw_brush::BrushMaterial::PLAIN,
            id: BrushPresetId(1),
            schema_version: 1,
            engine_version: 1,
            size_px: 4.0,
            opacity: 1.0,
            flow: 1.0,
            spacing_ratio: 0.2,
            size_pressure: false,
            opacity_pressure: false,
            size_min_ratio: 0.0,
            opacity_min_ratio: 0.0,
            hardness: 1.0,
        };
        let sample = StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            phase: PointerPhase::Begin,
            position_document: Point { x: 0.0, y: 0.0 },
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        };
        let samples = vec![
            sample,
            StylusSample {
                sequence: 2,
                timestamp_ns: 2,
                phase: PointerPhase::End,
                ..sample
            },
        ];
        let mut evaluator = RoundBrushEvaluator::default();
        let mut dabs = Vec::new();
        let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
        evaluator.push(&mut token, &samples[1..], &mut dabs);
        let recorded = evaluator.end(token, &mut dabs);
        let before = TileSnapshot::empty();
        for (origin, coverage, extension) in [
            ([0, 0], [0, 255, 255, 0], SELECTION_EXTENSION),
            ([-1, -1], [255, 0, 0, 255], SIGNED_SELECTION_EXTENSION),
            ([0, 0], [0, 64, 128, 255], FRACTIONAL_SELECTION_EXTENSION),
            ([-1, -1], [1, 64, 128, 254], FRACTIONAL_SELECTION_EXTENSION),
        ] {
            let selection =
                Arc::new(StrokeSelection::from_coverage_at(origin, [2, 2], &coverage).unwrap());
            let commit = StrokeCommit::seal_with_selection(
                SnapshotId(1),
                LayerId(1),
                &before,
                BrushSnapshot { preset },
                recorded.clone(),
                StrokeColor::new([255; 4]).unwrap(),
                samples.clone(),
                Some(selection),
            )
            .unwrap();
            let bytes = encode_stroke_commit(&commit);
            assert!(bytes.windows(8).any(|window| window == extension));
            assert!(preflight_stroke_decode(&bytes, 1024).is_ok());
            let restored = decode_stroke_commit(&bytes, &before).unwrap();
            assert_eq!(restored.id, commit.id);
            assert_eq!(restored.selection().unwrap().coverage_bytes(), coverage);
            assert_eq!(
                nyatidraw_paint_gpu::HeadlessInk
                    .materialize(&restored, &before)
                    .unwrap()
                    .after,
                nyatidraw_paint_gpu::HeadlessInk
                    .materialize(&commit, &before)
                    .unwrap()
                    .after
            );
            if extension == FRACTIONAL_SELECTION_EXTENSION {
                assert!(decode_stroke_commit(&bytes[..bytes.len() - 1], &before).is_err());
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, clippy::float_cmp)] // Exact legacy replay constants.
    fn legacy_and_configurable_brush_records_preserve_replay_and_content_roots() {
        // Risk: adding pressure switches/tip softness must not reinterpret old
        // bytes or drop new settings when artwork is decoded and materialized.
        let mut old_bytes = 7_u128.to_le_bytes().to_vec();
        old_bytes.extend_from_slice(&1_u32.to_le_bytes());
        old_bytes.extend_from_slice(&1_u32.to_le_bytes());
        for value in [10.0_f32, 0.8, 0.5, 0.5] {
            old_bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        let mut decoder = Decoder::new(&old_bytes);
        let legacy = decode_brush_preset(&mut decoder).unwrap();
        decoder.finish().unwrap();
        let mut old_encoded = Vec::new();
        encode_brush_preset(&mut old_encoded, legacy);
        assert_eq!(
            old_encoded, old_bytes,
            "v1 bytes must not acquire v2 fields"
        );
        let current = BrushPreset {
            schema_version: 2,
            engine_version: 2,
            opacity_pressure: false,
            size_min_ratio: 0.2,
            opacity_min_ratio: 0.1,
            hardness: 0.3,
            ..legacy
        };
        let samples = vec![
            StylusSample {
                sequence: 1,
                timestamp_ns: 1,
                device_id: 1,
                phase: PointerPhase::Begin,
                position_document: Point { x: -2.0, y: 2.0 },
                pressure: 0.25,
                tilt: None,
                twist_radians: None,
                tangential_pressure: None,
                buttons: PenButtons::default(),
                eraser: false,
                viewport_revision: 0,
            },
            StylusSample {
                sequence: 2,
                timestamp_ns: 2,
                device_id: 1,
                phase: PointerPhase::End,
                position_document: Point { x: 10.0, y: 2.0 },
                pressure: 1.0,
                tilt: None,
                twist_radians: None,
                tangential_pressure: None,
                buttons: PenButtons::default(),
                eraser: false,
                viewport_revision: 0,
            },
        ];
        let before = TileSnapshot::empty();
        let mut roots = Vec::new();
        let speed_taper = nyatidraw_api::BrushMaterial {
            taper: nyatidraw_api::StrokeTaper {
                start: nyatidraw_api::TaperLength::Off,
                end: nyatidraw_api::TaperLength::Short,
                by_speed: true,
            },
            ..nyatidraw_api::BrushMaterial::PLAIN
        };
        for preset in [
            legacy,
            current,
            current.with_material(speed_taper),
            nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Graphite2B)
                .with_material(speed_taper),
            nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Mechanical2H),
            nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Graphite2B),
            BrushPreset {
                engine_version: 3,
                ..nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Mechanical2H)
            },
            BrushPreset {
                engine_version: 4,
                ..current
            },
            BrushPreset {
                engine_version: 5,
                ..nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Mechanical2H)
            },
            BrushPreset {
                engine_version: nyatidraw_brush::ROUND_BRUSH_ENGINE_VERSION,
                ..current
            },
        ] {
            let mut evaluator = RoundBrushEvaluator::new(12);
            let mut dabs = Vec::new();
            let mut token = nyatidraw_brush::begin_round_stroke_at_scale(
                &mut evaluator,
                &preset,
                samples[0],
                nyatidraw_input::ViewportTransform::MAX_ZOOM,
                &mut dabs,
            );
            evaluator.push(&mut token, &samples[1..], &mut dabs);
            let recorded = evaluator.end(token, &mut dabs);
            if preset.engine_version == 1 {
                assert_eq!(dabs[0].radius_px, 2.5);
                assert_eq!(dabs[0].opacity, 0.2);
                assert_eq!(dabs[0].hardness, 1.0);
            }
            let commit = StrokeCommit::seal(
                SnapshotId(1),
                LayerId(2),
                &before,
                BrushSnapshot { preset },
                recorded,
                StrokeColor::new([255; 4]).unwrap(),
                samples.clone(),
            )
            .unwrap();
            let encoded = encode_stroke_commit(&commit);
            assert_eq!(preflight_stroke_decode(&encoded, 1_024), Ok(()));
            let reopened = decode_stroke_commit(&encoded, &before).unwrap();
            assert_eq!(reopened.brush.preset, preset);
            assert_eq!(
                reopened.recorded.taper_scale_milli,
                if preset.material.taper.by_speed {
                    100_000
                } else {
                    0
                }
            );
            assert_eq!(reopened.id, commit.id);
            let expected = nyatidraw_paint_gpu::HeadlessInk
                .materialize(&commit, &before)
                .unwrap();
            let actual = nyatidraw_paint_gpu::HeadlessInk
                .materialize(&reopened, &before)
                .unwrap();
            assert_eq!(actual.after.root(), expected.after.root());
            roots.push(actual.after.root());
        }
        assert_ne!(roots[0], roots[1], "new controls must change actual pixels");
        let mut current_bytes = Vec::new();
        encode_brush_preset(&mut current_bytes, current);
        let mut invalid_bool = current_bytes.clone();
        invalid_bool[40] = 2;
        assert!(decode_brush_preset(&mut Decoder::new(&invalid_bool)).is_err());
        for end in 40..54 {
            assert!(decode_brush_preset(&mut Decoder::new(&current_bytes[..end])).is_err());
        }
        assert_ne!(
            roots[2], roots[3],
            "2H and 2B must produce different artwork"
        );
        let mut pencil_bytes = Vec::new();
        encode_brush_preset(
            &mut pencil_bytes,
            nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Graphite2B),
        );
        for end in 54..59 {
            assert!(decode_brush_preset(&mut Decoder::new(&pencil_bytes[..end])).is_err());
        }
        pencil_bytes[54] ^= 1;
        assert!(
            decode_brush_preset(&mut Decoder::new(&pencil_bytes)).is_err(),
            "unknown paper algorithm cannot be silently substituted"
        );
    }

    #[test]
    fn stroke_import_budget_prevents_replay_and_selection_allocation_amplification() {
        let sample = StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            phase: PointerPhase::Begin,
            position_document: Point { x: 4.0, y: 4.0 },
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        };
        for engine_version in 1..=nyatidraw_brush::MAX_BRUSH_ENGINE_VERSION {
            let preset = if nyatidraw_brush::pencil_grain_version(engine_version).is_some() {
                BrushPreset {
                    engine_version,
                    ..nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Mechanical2H)
                }
            } else {
                BrushPreset {
                    engine_version,
                    schema_version: engine_version.min(2),
                    size_px: 1.0,
                    ..nyatidraw_brush::pencil_preset(nyatidraw_brush::PencilKind::Mechanical2H)
                }
            };
            let mut preset = preset;
            if engine_version >= nyatidraw_brush::TAPERED_ENGINE_VERSION {
                preset.material.taper.end = nyatidraw_api::TaperLength::Medium;
                preset.material.taper.by_speed =
                    nyatidraw_brush::records_taper_scale(engine_version);
            }
            let ordinary = stroke_budget_payload(preset, &[sample]);
            assert_eq!(preflight_stroke_decode(&ordinary, 1_024), Ok(()));
            if engine_version == nyatidraw_brush::WIDE_ROUND_ENGINE_VERSION {
                let wide = BrushPreset {
                    size_px: 2_000.0,
                    spacing_ratio: 0.18,
                    ..preset
                };
                let stream: Vec<_> = (0..96)
                    .map(|x| StylusSample {
                        position_document: Point {
                            x: f64::from(x) * 4.0,
                            y: 4.0,
                        },
                        pressure: if x == 0 { 0.0 } else { 1.0 },
                        ..sample
                    })
                    .collect();
                assert_eq!(
                    preflight_stroke_decode(&stroke_budget_payload(wide, &stream), 1_024),
                    Ok(()),
                    "recorded input count must not be mistaken for actual wide dabs",
                );
            }
            for x in [f64::NAN, f64::INFINITY, 1.0e30] {
                let distant = StylusSample {
                    position_document: Point { x, y: 4.0 },
                    ..sample
                };
                let payload = stroke_budget_payload(preset, &[sample, distant]);
                let original = payload.clone();
                assert!(preflight_stroke_decode(&payload, 1_024).is_err());
                assert_eq!(
                    payload, original,
                    "failed import must preserve source bytes"
                );
            }
            let repeated: Vec<_> = (0..100)
                .map(|index| StylusSample {
                    position_document: Point {
                        x: if index % 2 == 0 { -2_048.0 } else { 2_048.0 },
                        y: 4.0,
                    },
                    ..sample
                })
                .collect();
            assert!(
                preflight_stroke_decode(&stroke_budget_payload(preset, &repeated), 1_024).is_err()
            );
            let mut huge_selection = ordinary;
            huge_selection.extend_from_slice(&SELECTION_EXTENSION);
            huge_selection.extend_from_slice(&u32::MAX.to_le_bytes());
            huge_selection.extend_from_slice(&u32::MAX.to_le_bytes());
            assert!(preflight_stroke_decode(&huge_selection, 1_024).is_err());
        }
    }

    fn stroke_budget_payload(preset: BrushPreset, samples: &[StylusSample]) -> Vec<u8> {
        let mut output = vec![0; 32 + 16 + 16];
        encode_content_root(&mut output, TileSnapshot::empty().root());
        encode_bounds(
            &mut output,
            TileBounds {
                min_x: 0,
                min_y: 0,
                max_x_exclusive: 1,
                max_y_exclusive: 1,
            },
        );
        encode_brush_preset(&mut output, preset);
        encode_recorded_stroke(
            &mut output,
            &RecordedStroke {
                brush_engine_version: preset.engine_version,
                taper_scale_milli: if preset.material.taper.by_speed {
                    1000
                } else {
                    0
                },
                preset_id: preset.id,
                preset_schema_version: preset.schema_version,
                random_seed: 0,
                sample_count: samples.len() as u64,
                first_sample_sequence: 1,
                last_sample_sequence: 1,
            },
        );
        output.extend_from_slice(&[255; 4]);
        output.extend_from_slice(&(samples.len() as u64).to_le_bytes());
        for sample in samples {
            encode_sample(&mut output, sample);
        }
        output
    }

    #[test]
    fn reference_metadata_preserves_legacy_layers_and_rejects_malformed_membership() {
        // Product risk: a new source flag must not reinterpret existing layer
        // bytes or silently select the wrong pixels in later selection/fill.
        // This v1 fixture uses explicit fields, independently of the encoder.
        let mut legacy = vec![1, 0, 2];
        legacy.extend_from_slice(&100_u128.to_le_bytes());
        legacy.extend_from_slice(&1_u64.to_le_bytes());
        legacy.extend_from_slice(b"R");
        legacy.extend_from_slice(&[1, 255, 255]);
        legacy.extend_from_slice(&1_u64.to_le_bytes());
        legacy.push(1);
        legacy.extend_from_slice(&7_u128.to_le_bytes());
        legacy.extend_from_slice(&1_u64.to_le_bytes());
        legacy.extend_from_slice(b"L");
        legacy.extend_from_slice(&[1, 0, 255, 255]);
        legacy.extend_from_slice(&0_u128.to_le_bytes());
        let mut tree = decode_layer_tree(&legacy).expect("legacy layer remains readable");
        let LayerTreeNode::Raster(layer) = &tree.root().children[0] else {
            panic!("raster fixture")
        };
        assert!(!layer.reference);
        assert!(!layer.alpha_locked && !layer.clip_to_below);
        assert_eq!(layer.blend_mode, LayerBlendMode::Normal);
        assert_eq!(layer.color_effect, None);
        assert_eq!(layer.id, LayerId(7));
        let mut v2 = legacy.clone();
        v2[..2].copy_from_slice(&2_u16.to_le_bytes());
        v2.insert(v2.len() - 18, 1);
        let v2_tree = decode_layer_tree(&v2).expect("independent v2 reference fixture");
        let v2_layer = v2_tree.raster(LayerId(7)).unwrap();
        assert!(v2_layer.reference);
        assert!(!v2_layer.alpha_locked && !v2_layer.clip_to_below);
        assert_eq!(v2_layer.blend_mode, LayerBlendMode::Normal);
        assert_eq!(v2_layer.color_effect, None);
        let prior = tree.clone();
        assert!(tree.set_reference(LayerId(99), true).is_err());
        assert_eq!(tree, prior, "unknown source must preserve artwork metadata");
        tree.set_reference(LayerId(7), true).expect("select source");
        tree.set_alpha_locked(LayerId(7), true).unwrap();
        tree.set_clip_to_below(nyatidraw_api::LayerTreeNodeId::Raster(LayerId(7)), true)
            .unwrap();
        tree.set_blend_mode(
            nyatidraw_api::LayerTreeNodeId::Raster(LayerId(7)),
            LayerBlendMode::Multiply,
        )
        .unwrap();
        let current = encode_layer_tree(&tree).expect("v3 composition encoding");
        assert_eq!(&current[..2], &[3, 0]);
        assert_eq!(
            decode_layer_tree(&current)
                .unwrap()
                .raster(LayerId(7))
                .unwrap()
                .color_effect,
            None
        );
        assert_eq!(decode_layer_tree(&current), Ok(tree));
        let reference_offset = current.len() - 22;
        for invalid in [2, 255] {
            let mut corrupt = current.clone();
            corrupt[reference_offset] = invalid;
            assert_eq!(decode_layer_tree(&corrupt), Err(WireError::InvalidEnum));
        }
        for offset in [current.len() - 3, current.len() - 2] {
            for invalid in [2, 255] {
                let mut corrupt = current.clone();
                corrupt[offset] = invalid;
                assert_eq!(decode_layer_tree(&corrupt), Err(WireError::InvalidEnum));
            }
        }
        for invalid in [5, 255] {
            let mut corrupt = current.clone();
            *corrupt.last_mut().unwrap() = invalid;
            assert_eq!(decode_layer_tree(&corrupt), Err(WireError::InvalidEnum));
        }
        for (tag, mode) in [
            (0, LayerBlendMode::Normal),
            (1, LayerBlendMode::Multiply),
            (2, LayerBlendMode::Screen),
            (3, LayerBlendMode::Add),
            (4, LayerBlendMode::Overlay),
        ] {
            let mut encoded = current.clone();
            *encoded.last_mut().unwrap() = tag;
            let decoded = decode_layer_tree(&encoded).unwrap();
            assert_eq!(decoded.raster(LayerId(7)).unwrap().blend_mode, mode);
            assert_eq!(encode_layer_tree(&decoded).unwrap(), encoded);
        }
        for offset in [31, 32] {
            // Root after visible and opacity, before child count.
            let mut corrupt = current.clone();
            corrupt[offset] = 1;
            assert!(
                decode_layer_tree(&corrupt).is_err(),
                "root cannot clip/multiply"
            );
        }
        let mut unsupported = current;
        unsupported[..2].copy_from_slice(&6_u16.to_le_bytes());
        assert!(decode_layer_tree(&unsupported).is_err());
    }

    #[test]
    fn color_effect_wire_preserves_disabled_settings_and_rejects_invalid_or_future_records() {
        // Product risk: a save must retain display colors while disabled, and
        // malformed effect metadata must never be silently dropped on reopen.
        let mut bytes = vec![4, 0, 2];
        bytes.extend_from_slice(&100_u128.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.extend_from_slice(b"R");
        bytes.extend_from_slice(&[1, 255, 255, 0, 0]);
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&7_u128.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.extend_from_slice(b"L");
        bytes.extend_from_slice(&[1, 0, 1, 255, 255]);
        bytes.extend_from_slice(&0_u128.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 1, 0, 12, 90, 220, 240, 245, 250]);
        let effect = LayerColorEffect {
            enabled: false,
            dark_rgb: [12, 90, 220],
            light_rgb: [240, 245, 250],
        };
        let tree = decode_layer_tree(&bytes).unwrap();
        assert_eq!(tree.raster(LayerId(7)).unwrap().color_effect, Some(effect));
        assert_eq!(encode_layer_tree(&tree).unwrap(), bytes);
        for enabled in [false, true] {
            let mut configured = tree.clone();
            configured
                .set_color_effect(LayerId(7), Some(LayerColorEffect { enabled, ..effect }))
                .unwrap();
            assert_eq!(
                decode_layer_tree(&encode_layer_tree(&configured).unwrap()).unwrap(),
                configured
            );
        }
        for offset in [bytes.len() - 8, bytes.len() - 7] {
            let mut corrupt = bytes.clone();
            corrupt[offset] = 2;
            assert_eq!(decode_layer_tree(&corrupt), Err(WireError::InvalidEnum));
        }
        for length in (bytes.len() - 8)..bytes.len() {
            assert!(decode_layer_tree(&bytes[..length]).is_err());
        }
        let mut future = bytes;
        future[..2].copy_from_slice(&6_u16.to_le_bytes());
        assert!(decode_layer_tree(&future).is_err());
    }

    #[test]
    fn snapshot_head_decoder_preserves_legacy_stroke_and_new_structural_forms() {
        // Product risk: adding structural history must not make an existing
        // stroke-only project look corrupt on its next open.
        let stroke = StrokeCommitId(ObjectHash([0x55; 32]));
        let before_hash = ObjectHash([0x11; 32]);
        let after_hash = ObjectHash([0x22; 32]);
        let stroke_head = ProjectHead {
            snapshot_id: SnapshotId(7),
            before_root: ContentRoot {
                id: before_hash.content_root_id(),
                hash: before_hash,
            },
            after_root: ContentRoot {
                id: after_hash.content_root_id(),
                hash: after_hash,
            },
            history_head: HistoryNodeId(10),
            stroke_commit: Some(stroke),
        };
        let current = encode_project_head(stroke_head);
        let mut legacy = current.clone();
        legacy.remove(current.len() - 33);
        assert_eq!(decode_project_head(&legacy), Ok(stroke_head));
        assert_eq!(decode_project_head(&current), Ok(stroke_head));

        let structural_head = ProjectHead {
            stroke_commit: None,
            ..stroke_head
        };
        assert_eq!(
            decode_project_head(&encode_project_head(structural_head)),
            Ok(structural_head)
        );
    }
}
