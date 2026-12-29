use nyatidraw_api::{BrushMode, CanvasSpec, DrawingTool, LayerId, MaskId};
use nyatidraw_project::{
    decode_animation_timeline, decode_layer_tree, encode_animation_timeline, encode_layer_tree,
};
use nyatidraw_tiles::{
    COVERAGE_TILE_BYTE_LEN, CoverageTileKey, CoverageTileObject, TILE_BYTE_LEN, TileKey,
    TileObject, TileSnapshot,
};
use nyatidraw_web_core::{
    BrushSettings, MAX_RESIDENT_TILE_KEYS, MAX_RESIDENT_TILES, WebDocument, WebPreferences, WebTool,
};

use crate::{MAX_NTDR_BYTES, WebProject, message};

const LEGACY_MAGIC: &[u8; 8] = b"NYWORK03";
const FILL_MAGIC: &[u8; 8] = b"NYWORK04";
const GRADIENT_MAGIC: &[u8; 8] = b"NYWORK05";
const ANIMATION_MAGIC: &[u8; 8] = b"NYWORK06";
const COVERAGE_MAGIC: &[u8; 8] = b"NYWORK07";
const MASK_MAGIC: &[u8; 8] = b"NYWORK08";
const COLORING_MAGIC: &[u8; 8] = b"NYWORK09";
const WET_MAGIC: &[u8; 8] = b"NYWORK10";
const SMUDGE_MAGIC: &[u8; 8] = b"NYWORK11";
const MATERIAL_MAGIC: &[u8; 8] = b"NYWORK12";
const MAGIC: &[u8; 8] = b"NYWORK13";
const MAX_METADATA_BYTES: usize = 128 * 1024;
const MAX_REQUEST_BYTES: usize = MAX_NTDR_BYTES
    + MAX_RESIDENT_TILE_KEYS * (TILE_BYTE_LEN + 25)
    + 2 * MAX_METADATA_BYTES
    + nyatidraw_project::MAX_ANIMATION_RECORD_BYTES
    + 512;
const TOOLS: [DrawingTool; 13] = [
    DrawingTool::Move,
    DrawingTool::MoveSelection,
    DrawingTool::Wand,
    DrawingTool::Lasso,
    DrawingTool::RectangleSelection,
    DrawingTool::Pencil,
    DrawingTool::Pen,
    DrawingTool::Brush,
    DrawingTool::Eraser,
    DrawingTool::Fill,
    DrawingTool::Gradient,
    DrawingTool::Eyedropper,
    DrawingTool::MoveArtwork,
];

pub struct RecoveryCheckpoint {
    epoch: u64,
    revision: u64,
    tiles: TileSnapshot,
}

pub struct RecoveryRequest {
    pub bytes: Vec<u8>,
    pub checkpoint: RecoveryCheckpoint,
}

impl WebProject {
    /// Captures immutable tile differences without compression or opening the database.
    /// # Errors
    /// Rejects live strokes, invalid generations, metadata and resource limits.
    pub fn prepare_recovery(
        &self,
        epoch: u64,
        revision: u64,
        previous: Option<&RecoveryCheckpoint>,
    ) -> Result<RecoveryRequest, String> {
        if self.is_drawing() || epoch == 0 || revision == 0 {
            return Err("Cannot capture an active stroke or invalid recovery revision".into());
        }
        let previous = previous.filter(|previous| previous.epoch == epoch);
        if previous.is_some_and(|previous| revision <= previous.revision) {
            return Err("Recovery revisions must advance".into());
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&epoch.to_le_bytes());
        bytes.extend_from_slice(&revision.to_le_bytes());
        bytes.extend_from_slice(&previous.map_or(0, |old| old.revision).to_le_bytes());
        if previous.is_none() {
            put_blob(&mut bytes, &self.backing, MAX_NTDR_BYTES)?;
        }
        let canvas = self.canvas();
        for value in [canvas.width_px, canvas.height_px, canvas.pixels_per_inch] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        put_blob(
            &mut bytes,
            &encode_layer_tree(self.layers()).map_err(message)?,
            MAX_METADATA_BYTES,
        )?;
        bytes.extend_from_slice(&self.active_layer().0.to_le_bytes());
        put_blob(
            &mut bytes,
            &encode_animation_timeline(self.animation_timeline()).map_err(message)?,
            nyatidraw_project::MAX_ANIMATION_RECORD_BYTES,
        )?;
        bytes.push(u8::from(self.active_frame().is_some()));
        if let Some(frame) = self.active_frame() {
            bytes.extend_from_slice(&frame.0.to_le_bytes());
        }
        put_preferences(&mut bytes, &self.preferences(), self.selected_tool)?;
        bytes.push(match self.pencil_template {
            nyatidraw_api::PencilTemplate::Mechanical2H => 0,
            nyatidraw_api::PencilTemplate::Graphite2B => 1,
        });
        if self.snapshot().total_len() > MAX_RESIDENT_TILE_KEYS
            || self.snapshot().unique_object_len() > MAX_RESIDENT_TILES
        {
            return Err("Recovery planes exceed tile budget".into());
        }
        let count = u32::try_from(self.snapshot().len()).map_err(message)?;
        bytes.extend_from_slice(&count.to_le_bytes());
        for (key, tile) in self.snapshot().iter() {
            if key.mip != 0 {
                return Err("Unsupported recovery tile mip".into());
            }
            bytes.extend_from_slice(&key.layer.0.to_le_bytes());
            bytes.extend_from_slice(&key.x.to_le_bytes());
            bytes.extend_from_slice(&key.y.to_le_bytes());
            let unchanged = previous
                .and_then(|old| old.tiles.get(key))
                .is_some_and(|old| old.hash() == tile.hash());
            bytes.push(u8::from(!unchanged));
            if !unchanged {
                bytes.extend_from_slice(tile.pixels());
            }
        }
        let coverage_count = u32::try_from(self.snapshot().coverage_len()).map_err(message)?;
        bytes.extend_from_slice(&coverage_count.to_le_bytes());
        for (key, tile) in self.snapshot().coverage_iter() {
            bytes.extend_from_slice(&key.mask.0.to_le_bytes());
            bytes.extend_from_slice(&key.x.to_le_bytes());
            bytes.extend_from_slice(&key.y.to_le_bytes());
            let unchanged = previous
                .and_then(|old| old.tiles.get_coverage(key))
                .is_some_and(|old| old.hash() == tile.hash());
            bytes.push(u8::from(!unchanged));
            if !unchanged {
                bytes.extend_from_slice(tile.pixels());
            }
        }
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err("Recovery request too large".into());
        }
        Ok(RecoveryRequest {
            bytes,
            checkpoint: RecoveryCheckpoint {
                epoch,
                revision,
                tiles: self.snapshot().clone(),
            },
        })
    }
}

struct StoredRecovery {
    epoch: u64,
    revision: u64,
    project: WebProject,
}

#[derive(Default)]
pub struct RecoveryWriter {
    accepted: Option<StoredRecovery>,
    staged: Option<StoredRecovery>,
}

impl RecoveryWriter {
    /// Produces native NTDR bytes, but does not accept them before storage acknowledges.
    /// # Errors
    /// Rejects stale bases, malformed packets and failed project serialization atomically.
    pub fn stage(&mut self, packet: &[u8]) -> Result<Vec<u8>, String> {
        if self.staged.is_some() {
            return Err("A recovery write is already staged".into());
        }
        let mut next = read_request(packet, self.accepted.as_ref())?;
        let bytes = next.project.encode_ntdr()?;
        self.staged = Some(next);
        Ok(bytes)
    }

    /// # Errors
    /// Requires a successfully staged and durably written recovery file.
    pub fn accept(&mut self) -> Result<(), String> {
        self.accepted = Some(self.staged.take().ok_or("No staged recovery write")?);
        Ok(())
    }

    pub fn abort(&mut self) {
        self.staged = None;
    }

    /// # Errors
    /// No file exists until the first acknowledged write.
    pub fn file(&self) -> Result<&[u8], String> {
        self.accepted
            .as_ref()
            .map(|state| state.project.backing.as_slice())
            .ok_or_else(|| "No accepted recovery file".into())
    }
}

/// Decodes an independent, complete checkpoint without accepting or storing recovery state.
/// # Errors
/// Rejects incremental checkpoints and malformed or unsupported document data.
pub fn decode_export_checkpoint(packet: &[u8]) -> Result<WebProject, String> {
    read_request(packet, None).map(|state| state.project)
}

#[allow(
    clippy::too_many_lines,
    reason = "packet validation remains one atomic adoption boundary"
)]
fn read_request(
    packet: &[u8],
    accepted: Option<&StoredRecovery>,
) -> Result<StoredRecovery, String> {
    if packet.len() > MAX_REQUEST_BYTES {
        return Err("Recovery request too large".into());
    }
    let mut reader = Reader(packet);
    let version = match reader.take(8)? {
        bytes if bytes == LEGACY_MAGIC => 3,
        bytes if bytes == FILL_MAGIC => 4,
        bytes if bytes == GRADIENT_MAGIC => 5,
        bytes if bytes == ANIMATION_MAGIC => 6,
        bytes if bytes == COVERAGE_MAGIC => 7,
        bytes if bytes == MASK_MAGIC => 8,
        bytes if bytes == COLORING_MAGIC => 9,
        bytes if bytes == WET_MAGIC => 10,
        bytes if bytes == SMUDGE_MAGIC => 11,
        bytes if bytes == MATERIAL_MAGIC => 12,
        bytes if bytes == MAGIC => 13,
        _ => return Err("Unknown recovery protocol".into()),
    };
    let epoch = u64::from_le_bytes(reader.array()?);
    let revision = u64::from_le_bytes(reader.array()?);
    let base = u64::from_le_bytes(reader.array()?);
    if epoch == 0 || revision <= base {
        return Err("Invalid recovery revision".into());
    }
    let source = if base == 0 {
        if accepted.is_some_and(|old| epoch <= old.epoch) {
            return Err("Stale project replacement".into());
        }
        let backing = reader.blob(MAX_NTDR_BYTES)?;
        if backing.is_empty() {
            None
        } else {
            Some(WebProject::decode_ntdr(backing)?)
        }
    } else {
        None
    };
    let previous = if base == 0 {
        source.as_ref()
    } else {
        let old = accepted
            .filter(|old| old.epoch == epoch && old.revision == base)
            .ok_or("Recovery base mismatch")?;
        Some(&old.project)
    };
    let canvas = CanvasSpec {
        width_px: reader.u32()?,
        height_px: reader.u32()?,
        pixels_per_inch: reader.u32()?,
    };
    let layers = decode_layer_tree(reader.blob(MAX_METADATA_BYTES)?).map_err(message)?;
    let active = LayerId(u128::from_le_bytes(reader.array()?));
    let (timeline, active_frame) = read_animation_state(&mut reader, version, &layers, previous)?;
    let (preferences, selected) = read_preferences(&mut reader, version)?;
    let pencil_template = match reader.byte()? {
        0 => nyatidraw_api::PencilTemplate::Mechanical2H,
        1 => nyatidraw_api::PencilTemplate::Graphite2B,
        _ => return Err("Invalid recovery pencil template".into()),
    };
    let count = usize::try_from(reader.u32()?).map_err(message)?;
    if count > MAX_RESIDENT_TILE_KEYS {
        return Err("Too many recovery tiles".into());
    }
    let mut tiles = Vec::with_capacity(count);
    for _ in 0..count {
        let key = TileKey {
            layer: LayerId(u128::from_le_bytes(reader.array()?)),
            mip: 0,
            x: i32::from_le_bytes(reader.array()?),
            y: i32::from_le_bytes(reader.array()?),
        };
        let tile = match reader.byte()? {
            0 if base != 0 => previous
                .and_then(|old| old.snapshot().get(key))
                .cloned()
                .ok_or("Missing unchanged recovery tile")?,
            1 => TileObject::new(reader.take(TILE_BYTE_LEN)?.to_vec())
                .map_err(|error| format!("Invalid recovery tile: {error:?}"))?,
            _ => return Err("Invalid recovery tile encoding".into()),
        };
        tiles.push((key, tile));
    }
    let coverage = read_coverage(&mut reader, version, count, base, &layers, previous)?;
    if !reader.0.is_empty() {
        return Err("Trailing recovery bytes".into());
    }
    let tiles = TileSnapshot::from_planes(tiles, coverage)
        .map_err(|error| format!("Invalid recovery tiles: {error:?}"))?;
    let mut document =
        WebDocument::from_animation_snapshot(canvas, tiles, layers, active, timeline, active_frame)
            .map_err(message)?;
    document.restore_preferences(preferences).map_err(message)?;
    let mut project = WebProject::from_document(document);
    if let Some(previous) = previous {
        project.backing.clone_from(&previous.backing);
        project.saved_preferences = previous.saved_preferences;
        project.saved_selected_tool = previous.saved_selected_tool;
        project.saved_pencil_template = previous.saved_pencil_template;
        project.tool_state_readable = previous.tool_state_readable;
    }
    project.selected_tool = selected;
    project.pencil_template = pencil_template;
    Ok(StoredRecovery {
        epoch,
        revision,
        project,
    })
}

fn read_coverage(
    reader: &mut Reader<'_>,
    version: u8,
    count: usize,
    base: u64,
    layers: &nyatidraw_document::LayerTree,
    previous: Option<&WebProject>,
) -> Result<Vec<(CoverageTileKey, CoverageTileObject)>, String> {
    if version < 7
        && (layers.has_masks()
            || previous.is_some_and(|project| {
                project.layers().has_masks() || project.snapshot().coverage_len() != 0
            }))
    {
        return Err("Old recovery protocol cannot preserve layer masks".into());
    }
    let mut coverage = Vec::new();
    if version >= 7 {
        let coverage_count = usize::try_from(reader.u32()?).map_err(message)?;
        if coverage_count > MAX_RESIDENT_TILE_KEYS.saturating_sub(count) {
            return Err("Recovery planes exceed tile budget".into());
        }
        coverage.reserve(coverage_count);
        for _ in 0..coverage_count {
            let key = CoverageTileKey {
                mask: MaskId(u128::from_le_bytes(reader.array()?)),
                mip: 0,
                x: i32::from_le_bytes(reader.array()?),
                y: i32::from_le_bytes(reader.array()?),
            };
            let tile = match reader.byte()? {
                0 if base != 0 => previous
                    .and_then(|old| old.snapshot().get_coverage(key))
                    .cloned()
                    .ok_or("Missing unchanged coverage tile")?,
                1 => CoverageTileObject::new(reader.take(COVERAGE_TILE_BYTE_LEN)?.to_vec())
                    .map_err(|error| format!("Invalid recovery coverage: {error:?}"))?,
                _ => return Err("Invalid recovery coverage encoding".into()),
            };
            coverage.push((key, tile));
        }
    }
    Ok(coverage)
}

fn read_animation_state(
    reader: &mut Reader<'_>,
    version: u8,
    layers: &nyatidraw_document::LayerTree,
    previous: Option<&WebProject>,
) -> Result<
    (
        Option<nyatidraw_document::AnimationTimeline>,
        Option<nyatidraw_api::FrameId>,
    ),
    String,
> {
    if version < 8 && previous.is_some_and(|old| old.animation_timeline().is_some()) {
        return Err("Animation recovery cannot use an older protocol".into());
    }
    if version >= 6 {
        let bytes = reader.blob(nyatidraw_project::MAX_ANIMATION_RECORD_BYTES)?;
        if version < 8 && bytes.starts_with(&[2, 0]) {
            return Err("Animation tracks require a newer recovery protocol".into());
        }
        let timeline = decode_animation_timeline(bytes, layers).map_err(message)?;
        let active_frame = if reader.boolean()? {
            Some(nyatidraw_api::FrameId(u128::from_le_bytes(reader.array()?)))
        } else {
            None
        };
        if active_frame.is_some_and(|frame| {
            timeline
                .as_ref()
                .is_none_or(|value| value.cel_for_frame(frame).is_none())
        }) {
            return Err("Invalid recovery active frame".into());
        }
        Ok((timeline, active_frame))
    } else {
        Ok((None, None))
    }
}

fn put_blob(bytes: &mut Vec<u8>, value: &[u8], limit: usize) -> Result<(), String> {
    if value.len() > limit {
        return Err("Recovery field too large".into());
    }
    bytes.extend_from_slice(&u32::try_from(value.len()).map_err(message)?.to_le_bytes());
    bytes.extend_from_slice(value);
    Ok(())
}

fn put_preferences(
    bytes: &mut Vec<u8>,
    preferences: &WebPreferences,
    selected: Option<DrawingTool>,
) -> Result<(), String> {
    let selected = match selected {
        None => u8::MAX,
        Some(tool) => u8::try_from(
            TOOLS
                .iter()
                .position(|candidate| *candidate == tool)
                .ok_or("Unsupported recovery tool")?,
        )
        .map_err(message)?,
    };
    bytes.extend_from_slice(&[selected, preferences.tool as u8]);
    bytes.extend_from_slice(&preferences.foreground);
    bytes.extend_from_slice(&preferences.background);
    let edit = preferences.edit_settings;
    bytes.extend_from_slice(&[
        match edit.source {
            nyatidraw_api::EditSource::ActiveLayer => 0,
            nyatidraw_api::EditSource::AllVisible => 1,
            nyatidraw_api::EditSource::ReferenceLayers => 2,
        },
        edit.tolerance,
        match edit.selection_mode {
            nyatidraw_api::SelectionMode::Replace => 0,
            nyatidraw_api::SelectionMode::Add => 1,
            nyatidraw_api::SelectionMode::Subtract => 2,
        },
        edit.fill.gap_close_px,
        edit.fill.expand_px,
        u8::from(edit.fill.antialias),
    ]);
    bytes.extend_from_slice(&[
        match edit.fill_source {
            nyatidraw_api::EditSource::ActiveLayer => 0,
            nyatidraw_api::EditSource::AllVisible => 1,
            nyatidraw_api::EditSource::ReferenceLayers => 2,
        },
        edit.fill_tolerance,
    ]);
    bytes.push(match edit.gradient_mode {
        nyatidraw_api::GradientMode::ForegroundToTransparent => 0,
        nyatidraw_api::GradientMode::ForegroundToBackground => 1,
    });
    for brush in preferences.brushes {
        for value in [brush.size_px, brush.opacity, brush.hardness] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&[
            brush.flags(),
            u8::from(brush.opacity_pressure),
            brush.smoothing,
        ]);
        bytes.extend_from_slice(&brush.size_minimum_u16.to_le_bytes());
        bytes.extend_from_slice(&brush.opacity_minimum_u16.to_le_bytes());
    }
    for brush in &preferences.brushes {
        bytes.extend_from_slice(&brush.material.encode());
    }
    Ok(())
}

fn read_edit_source(reader: &mut Reader<'_>) -> Result<nyatidraw_api::EditSource, String> {
    match reader.byte()? {
        0 => Ok(nyatidraw_api::EditSource::ActiveLayer),
        1 => Ok(nyatidraw_api::EditSource::AllVisible),
        2 => Ok(nyatidraw_api::EditSource::ReferenceLayers),
        _ => Err("Invalid edit source".into()),
    }
}

fn read_materials(reader: &mut Reader<'_>, brushes: &mut [BrushSettings]) -> Result<(), String> {
    use nyatidraw_api::BrushMaterial;
    for (tool, brush) in WebTool::ALL.into_iter().zip(brushes) {
        brush.material = BrushMaterial::decode(reader.take(BrushMaterial::BYTES)?)
            .filter(|m| m.valid_for(tool.drawing_tool(), brush.mode))
            .ok_or("Invalid recovery material")?;
    }
    Ok(())
}

fn read_brushes(
    reader: &mut Reader<'_>,
    version: u8,
    tool_count: usize,
) -> Result<[BrushSettings; WebTool::ALL.len()], String> {
    let mut brushes = WebTool::ALL.map(BrushSettings::for_tool);
    for (web_tool, brush) in WebTool::ALL.into_iter().zip(&mut brushes[..tool_count]) {
        let size_px = f32::from_le_bytes(reader.array()?);
        let opacity = f32::from_le_bytes(reader.array()?);
        let hardness = f32::from_le_bytes(reader.array()?);
        let flags = reader.byte()?;
        let max_flags = match version {
            13.. => 0x7f,
            10.. => 15,
            9 => 3,
            _ => 1,
        };
        let mode = BrushMode::from_tag((flags >> 1) & 3).ok_or("Invalid recovery brush mode")?;
        if flags > max_flags || !mode.is_valid_for(web_tool.drawing_tool()) {
            return Err("Invalid recovery brush flags".into());
        }
        *brush = BrushSettings {
            mode,
            blend_mode: nyatidraw_api::LayerBlendMode::from_tag(flags >> 4)
                .ok_or("Invalid recovery brush blend mode")?,
            legacy_tip: version < 10 || flags & 8 != 0,
            material: nyatidraw_api::BrushMaterial::PLAIN,
            size_px,
            opacity,
            hardness,
            size_pressure: flags & 1 != 0,
            opacity_pressure: reader.boolean()?,
            smoothing: reader.byte()?,
            size_minimum_u16: u16::from_le_bytes(reader.array()?),
            opacity_minimum_u16: u16::from_le_bytes(reader.array()?),
        };
    }
    if version >= 12 {
        read_materials(reader, &mut brushes)?;
    }
    if version < 13 {
        for (tool, brush) in WebTool::ALL.into_iter().zip(&mut brushes[..tool_count]) {
            if !(0.0..=1.0).contains(&brush.hardness) {
                return Err("Invalid recovery brush hardness".into());
            }
            brush.migrate_hardness(tool);
        }
    }
    Ok(brushes)
}

fn read_preferences(
    reader: &mut Reader<'_>,
    version: u8,
) -> Result<(WebPreferences, Option<DrawingTool>), String> {
    let selected = match reader.byte()? {
        u8::MAX => None,
        tag => Some(*TOOLS.get(usize::from(tag)).ok_or("Invalid recovery tool")?),
    };
    let tool_count = WebTool::Smudge as usize + usize::from(version >= 11);
    let tool = *WebTool::ALL[..tool_count]
        .get(usize::from(reader.byte()?))
        .ok_or("Invalid recovery brush")?;
    let foreground = reader.array()?;
    let background = reader.array()?;
    let source = read_edit_source(reader)?;
    let tolerance = reader.byte()?;
    let selection_mode = match reader.byte()? {
        0 => nyatidraw_api::SelectionMode::Replace,
        1 => nyatidraw_api::SelectionMode::Add,
        2 => nyatidraw_api::SelectionMode::Subtract,
        _ => return Err("Invalid selection mode".into()),
    };
    let fill = nyatidraw_api::FillSettings {
        gap_close_px: reader.byte()?,
        expand_px: reader.byte()?,
        antialias: reader.boolean()?,
    };
    if fill.gap_close_px > 8 || fill.expand_px > 64 {
        return Err("Invalid fill settings".into());
    }
    let fill_source = if version == 3 {
        source
    } else {
        read_edit_source(reader)?
    };
    let fill_tolerance = if version == 3 {
        tolerance
    } else {
        reader.byte()?
    };
    let gradient_mode = if version < 5 {
        nyatidraw_api::GradientMode::ForegroundToTransparent
    } else {
        match reader.byte()? {
            0 => nyatidraw_api::GradientMode::ForegroundToTransparent,
            1 => nyatidraw_api::GradientMode::ForegroundToBackground,
            _ => return Err("Invalid gradient mode".into()),
        }
    };
    let edit_settings = nyatidraw_api::EditSettings {
        source,
        tolerance,
        fill_source,
        fill_tolerance,
        selection_mode,
        gradient_mode,
        fill,
    };
    let brushes = read_brushes(reader, version, tool_count)?;
    let mut preferences = WebPreferences {
        edit_settings,
        tool,
        brushes,
        foreground,
        background,
    };
    if version < 11 {
        preferences.split_legacy_wet_brush();
    }
    Ok((preferences, selected))
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let (value, remaining) = self
            .0
            .split_at_checked(count)
            .ok_or("Truncated recovery packet")?;
        self.0 = remaining;
        Ok(value)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?.try_into().map_err(message)
    }
    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn boolean(&mut self) -> Result<bool, String> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("Invalid recovery boolean".into()),
        }
    }
    fn blob(&mut self, limit: usize) -> Result<&'a [u8], String> {
        let length = usize::try_from(self.u32()?).map_err(message)?;
        if length > limit {
            return Err("Recovery field too large".into());
        }
        self.take(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_api::EditSource;

    #[test]
    fn recovery_preferences_migrate_legacy_fill_and_preserve_new_independent_values() {
        // Product risk: a recovered browser session must retain the same fill
        // boundary settings when the worker writes its native project.
        let mut preferences = WebDocument::default().preferences();
        let brush = WebTool::SoftBrush as usize;
        preferences.brushes[brush].mode = BrushMode::Soft;
        preferences.edit_settings.source = EditSource::ReferenceLayers;
        preferences.edit_settings.tolerance = 43;
        preferences.edit_settings.fill_source = EditSource::AllVisible;
        preferences.edit_settings.fill_tolerance = 16;
        preferences.edit_settings.gradient_mode =
            nyatidraw_api::GradientMode::ForegroundToBackground;
        let mut bytes = Vec::new();
        put_preferences(&mut bytes, &preferences, Some(DrawingTool::Fill)).unwrap();
        let (restored, tool) = read_preferences(&mut Reader(&bytes), 5).unwrap();
        assert_eq!(tool, Some(DrawingTool::Fill));
        assert_eq!(restored.edit_settings, preferences.edit_settings);
        let mut invalid = bytes.clone();
        invalid[18] = 2;
        assert!(read_preferences(&mut Reader(&invalid), 5).is_err());

        bytes.remove(18);
        let (fill_version, _) = read_preferences(&mut Reader(&bytes), 4).unwrap();
        assert_eq!(
            fill_version.edit_settings.gradient_mode,
            nyatidraw_api::GradientMode::ForegroundToTransparent
        );
        bytes.drain(16..18);
        let (legacy, _) = read_preferences(&mut Reader(&bytes), 3).unwrap();
        assert_eq!(
            legacy.edit_settings.fill_source,
            EditSource::ReferenceLayers
        );
        assert_eq!(legacy.edit_settings.fill_tolerance, 43);
        assert_eq!(legacy.brushes[brush].mode, BrushMode::Soft);

        preferences.brushes[brush].mode = BrushMode::Coloring;
        bytes.clear();
        put_preferences(&mut bytes, &preferences, Some(DrawingTool::Brush)).unwrap();
        assert!(read_preferences(&mut Reader(&bytes), 8).is_err());
        let (current, _) = read_preferences(&mut Reader(&bytes), 9).unwrap();
        assert_eq!(current.brushes[brush].mode, BrushMode::Coloring);
        assert_eq!(current.edit_settings, preferences.edit_settings);

        for mode in [BrushMode::Smudge, BrushMode::Blur] {
            preferences.tool = WebTool::SoftBrush;
            preferences.brushes[brush].mode = mode;
            preferences.brushes[brush].size_px = 2_000.0;
            preferences.brushes[brush].hardness = 0.12;
            bytes.clear();
            put_preferences(&mut bytes, &preferences, Some(DrawingTool::Brush)).unwrap();
            bytes.truncate(bytes.len() - 19);
            assert!(read_preferences(&mut Reader(&bytes), 9).is_err());
            let (migrated, drawing_tool) = read_preferences(&mut Reader(&bytes), 10).unwrap();
            assert_eq!(drawing_tool, Some(DrawingTool::Brush));
            assert_eq!(migrated.tool, WebTool::Smudge);
            assert_eq!(
                migrated.brushes[WebTool::Smudge as usize],
                BrushSettings {
                    hardness: 0.12 * 0.70,
                    ..preferences.brushes[brush]
                }
            );
            assert_eq!(
                migrated.brushes[brush],
                BrushSettings::for_tool(WebTool::SoftBrush)
            );

            bytes.clear();
            put_preferences(&mut bytes, &migrated, drawing_tool).unwrap();
            let (current, _) = read_preferences(&mut Reader(&bytes), 13).unwrap();
            assert_eq!(current, migrated);
        }
    }
}
